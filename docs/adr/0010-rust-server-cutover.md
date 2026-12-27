# ADR-0010 服务端由 TypeScript 重写为 Rust，并按「并行过渡 → 默认切换 → 稳定后清理」分阶段落地

- 状态：已采纳（2026-12-27，P6 默认切换已执行；TS 回退保留至 72h soak + 一周无回归后清理）
- 相关：[服务端 Rust 整体重构计划书](../design/服务端Rust整体重构-计划书.md) · [01 架构总览](../01-架构总览.md) · [02 服务端内核](../02-服务端内核.md) · [03 契约与接口](../03-契约与接口.md) · [ADR-0001](0001-contract-first.md) · [ADR-0006](0006-version-dir-updater.md) · [ADR-0009](0009-thumb-via-media-sidecar.md)

## 背景

服务端原实现为 TypeScript：Fastify 内核 + 16 个域模块 + Node sidecar，运行于 Electron
`utilityProcess`。经过多轮增量迭代后，暴露出的主要问题：

- Electron ABI 绑定 `better-sqlite3` / `onnxruntime-node` 等原生模块，升级与分发成本高；
- Node 单线程事件循环承载 AI 推理、扫描、转码编排时容易相互拖慢；
- Electron 外壳带来约 1.39 GB 解包体积与一整套 Chromium 运行时；
- 精细的并发/事务/内存行为难以做强约束。

2026-12-26 定案采用**方案 A：Rust 整体重写 + 原 TS 内核作为 oracle 逐接口对照 +
一次性切换**；要求 HTTP 契约、数据库、数据目录、更新器格式与客户端零改动。
P0–P5 已完成 517 个操作的路由与行为对齐、AI 全管线同进程化（`ort` 2.0.0-rc.15
动态加载与侧车完全相同的 `onnxruntime.dll` 1.20）、文件监控/轮询/libWatch、
Rust 托盘壳与自定义签名 NSIS 安装器。

## 决策

1. **Rust 工作区作为服务端唯一主实现**，保留在主仓库 `Rust/` 下（`G:\work\ColaNasOs\Rust`），
   14 个 crate：`colanas-server`（二进制入口）、`colanas-shell`（系统托盘壳）、`colanas-cli`（纯 Rust 产品 CLI 与 AI 接入安装）、
   `colanas-core`（内核基础件）、`colanas-db`（SQLite 单写者 actor + 读池 + 迁移）、
   `colanas-http`（axum 装配、中间件链、静态托管/TLS）、`colanas-contract`（冻结契约）、
   `colanas-domains`（16 域路由与服务）、`colanas-ai`（ort 同进程推理）、
   `colanas-media`、`colanas-indexer`、`colanas-llm`、`colanas-update`、`colanas-sys`。
2. **契约仍以 `contracts/openapi.json` 为唯一规范源**：冻结副本为
   `Rust/parity/openapi.v1.15.0.json`（483 路径 / 517 操作 / 604 schema），Rust
   `GET /openapi.json` 原样输出；`tool/parity/kernel-diff.js` 的 2237 条用例逐条
   对比 TS oracle 与 Rust 的状态码、头、JSON（含归一化动态字段），作为逐路由
   parity 门禁。typify 生成 DTO 暂仅在契约层按需使用，尚未全量替代手写校验。
3. **P5 过渡期隔离命名**：`_Rust` 安装目录/数据目录（`colanas_os_server_rust`）/
   端口 7789/互斥量/自启值/安装包名，与旧版 `ColaNasOsServer`（7788、
   `colanas_os_server`）同机并行互不干扰。
4. **P6 默认切换（2026-12-27）**：Electron 过渡外壳与 `kernel-host.ts` 的
   `KERNEL_MODE` 默认值由 `ts` 改为 `rust`；`COLANAS_KERNEL=ts` 保留为显式回退。
   `autostart.ts` / `versioned.ts` / `kernel-host.ts` 默认数据目录同步为
   `colanas_os_server_rust`；Electron 过渡包通过 `tool/build-pack.js` 暂存并把
   Rust 内核与 `onnxruntime.dll` 随包放到 `resources/rust/`，保证旧外壳默认启动 Rust。
5. **真实产品默认安装包为 Rust 托盘壳自定义 NSIS 包**
   （`ColaNasOs-Server-1.15.0_Rust-Setup.exe`，405.6 MB，自签 `CN=ColaNasOs`，
   解包 782.4 MB，无 Electron）；覆盖升级 `.prev` 回滚、卸载清理保留
   `%APPDATA%\colanas_os_server_rust`。
6. **切换门禁不可跳过**：默认切换后启动 **72h soak + 一周日常使用**（记录开始
   时间），期间保留 `COLANAS_KERNEL=ts` 与 Electron 过渡路径；无回归后再执行
   计划书 §12：停旧服务、备份数据、数据目录切换（`colanas_os_server_rust` →
   `colanas_os_server`）、二进制/安装包/目录/自启/端口去 `_Rust`、删除 `kernel/`、
   `src/modules/`、`sidecars/`、`electron/` 与 `package.json` 服务端依赖、更新
   `docs/01/02/03` 与 `AGENTS.md`、Node `verify` 切到 Rust 版、删旧 TS 门禁与
   阶段脚本、SBOM 重新生成。
7. **P0-B 零 Node 运行时依赖（2026-12-28）**：`colanas-llm` 的 MT/TTS 模型下载器
   重写为纯 Rust（`ureq` 流式 + Range 续传 + `sha2` + `zip`）；`ai-access` 的状态/安装/
   launcher/PATH 逻辑与产品 `colanas` CLI（content 12 + utility 6）新增 `colanas-cli`
   crate；生产安装包只携带 `resources/cli/colanas.exe + SKILL.md`，不再打包 `node.exe`、
   `tool/*.js` 或 JS sidecar；Rust 侧对 Node 的调用点清零（TS 回退与源码仓库 dev/test
   工具保留，不进包）。
8. **SBOM / 许可**：`tool/sbom.js` 同时采集 npm 与 Cargo（`--locked --offline
   --filter-platform x86_64-pc-windows-msvc`），依赖新增 `zip`（+ arbitrary /
   derive_arbitrary / zopfli），当前组件数见计划书 v281；许可未知 0、AGPL 0；workspace
   crate 为 GPL-3.0。

## 后果

**正面**

- 默认运行链路已是 Rust：`kernel-diff` 2237/2237、`verify-rust` 6/6（106.0 s）、
  安装冒烟 24/24、更新冒烟 32/32、`updater-smoke` 10/10、同机并行验收通过。
- 安装包比旧 Electron 版小约 31%（405.6 MB / 590.7 MB 安装器；解包 782.4 MB /
  ~1.39 GB），且安装后无 Chromium / Electron 运行时。
- 默认入口与数据目录已对齐 Rust；显式 `COLANAS_KERNEL=ts` 可回到旧链路，便于
  soak 期间定位回归。

**代价 / 过渡期复杂度**

- 过渡期两套内核与两套打包脚本（Electron 过渡包、Rust 托盘壳包）并存，Electron
  过渡包必须随包携带 `resources/rust/` 才能默认启动 Rust。
- `colanas-contract` 仍以冻结 OpenAPI 与校验器为主，typify DTO 未全量落地；
  `gen.*` 契约生成器与部分 TS-only 门禁要等 §12 删除 TS 时一起收敛。
- 72h soak 与一周日常使用是真实时间门禁，不能以单次验证替代；完成前不得删除
  TS 回退与执行最终改名。

**后续（§12 切换日清单，待 soak 达标后执行）**

1. 停止旧服务端（旧内核与外壳全退），备份 `%APPDATA%\colanas_os_server`。
2. 切换数据目录与 `update_rust/` → `update/`；确认旧库可直接被 Rust 打开。
3. 二进制改名 `colanas-server_Rust` → `colanas-server`，安装器/目录/显示名/appId/
   自启/互斥量/端口去 `_Rust`；归档并删除 TS 内核、域模块、sidecars、Electron。
4. 清理 `package.json` 服务端依赖与 TS-only 门禁；Node `verify` 切到 Rust 版并保留
   SBOM/契约静态检查；更新文档与 ADR 状态；重新打正式版本并验证安装/升级/回滚/卸载。

## 替代方案

| 方案 | 否决理由 |
| --- | --- |
| 继续维护 TypeScript 内核 | Electron ABI、单线程事件循环与包体问题仍在；原生 AI/媒体性能无法收敛 |
| 直接一次性删除 TS 后切换 | 丢失可回退路径与 oracle；一旦夜间/长周期回归无法快速定位，违反方案 A「对照后切换」原则 |
| 双内核长期并存 | 两套打包/测试/文档成本翻倍，数据目录与更新链路长期割裂；只应作为过渡期 |
| 保留 Rust 内核但继续使用 Electron 壳 | 仍背 Chromium/Electron 运行时与 ABI 包袱，P5-T2/T3 已用 tray-icon + winit 壳与自定义 NSIS 验证可替代 |
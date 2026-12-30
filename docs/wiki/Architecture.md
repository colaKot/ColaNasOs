# 架构总览

> 这一页讲「ColaNasOs v2.0.0 是怎么搭起来的」。重点：**服务端已在 2.0.0 整体重写为 Rust，Electron / Node 运行时已从发布包移除。**

## v2.0.0 的核心变化：Rust 服务端

| 维度 | 1.15.x（旧实现，仅保留源码回退） | **2.0.0（当前发布实现）** |
| --- | --- | --- |
| 服务端语言 | TypeScript（strict）+ Node | **Rust（edition 2024，14 个 crate）** |
| 外壳 | Electron 44（Chromium + Node） | **`colanas-shell`：`tray-icon` + `winit` 纯 Rust 托盘壳** |
| 进程模型 | Electron main + `utilityProcess` 内核 + 多个 Node sidecar | **1 个 Rust 服务端进程 `colanas-server` + 1 个托盘壳；AI/媒体/索引/同步在进程内按任务调度** |
| HTTP | Fastify | **axum + tokio + tower 中间件** |
| 数据库 | better-sqlite3 + Kysely | **SQLite（`colanas-db` 单写者 actor + 读池 + 迁移）** |
| AI | onnxruntime-node sidecar | **`colanas-ai`：`ort` 动态加载与旧版相同的 ONNX Runtime 1.20 DLL，同进程推理** |
| 媒体 | media sidecar + ffmpeg | **`colanas-media`：Rust 直接编排 FFmpeg / 抽帧 / HLS 转码** |
| 模型下载 / CLI | Node / Python 脚本 | **`colanas-llm` 纯 Rust 流式下载 + `colanas-cli` 纯 Rust CLI** |
| 契约 | TypeBox → OpenAPI | **冻结 OpenAPI（483 路径 / 517 操作 / 604 schema）→ `colanas-http` / `colanas-contract` 对齐** |
| 安装形态 | Electron NSIS 安装包（约 590 MB） | **Rust 托盘壳 + 自定义 NSIS 安装器（约 431 MB，无 Chromium / Node）** |

> 旧 TS/Electron 代码（`kernel/`、`src/modules/`、`sidecars/`、`electron/`）暂留仓库作为差异对照 oracle 与 `COLANAS_KERNEL=ts` 本地回退，不进入安装包与正式发布链路。

## 进程模型

| 进程 / 模块 | 职责 | 崩溃影响 |
| --- | --- | --- |
| `colanas-shell`（托盘壳） | 单实例、托盘、开机自启、启动 / 守护 `colanas-server`、更新器安装与回滚 | 退出应用，可重启内核 |
| `colanas-server`（服务端） | axum HTTP、鉴权、域路由、SQLite、任务队列、事件流、静态 Web、后台任务 | 托盘壳可重新拉起；任务持久化可恢复 |
| 进程内引擎 | `colanas-ai`（ORT）、`colanas-media`（FFmpeg）、`colanas-indexer`、`colanas-llm`、`colanas-update` | 由 tokio 任务隔离，不阻塞 HTTP 请求线程 |

## 三条主线

1. **内核只做通用能力**：认证、权限、DB、迁移、队列、事件、资源、i18n、契约。
2. **域功能进 Rust 域模块**：`colanas-domains` 下按域拆分（`auth/photo/video/music/...`），每个域自带路由、服务、数据访问与迁移。
3. **重活异步化 / 进程内引擎**：AI 推理、FFmpeg 转码、索引扫描、同步与模型下载走持久化任务队列和专用线程池，不再拉起一堆 Node sidecar。

## 技术选型

| 层 | 选型 | 说明 |
| --- | --- | --- |
| 服务端语言 | **Rust 1.101（edition 2024）** | Cargo workspace：`Rust/`，14 个 crate |
| HTTP | **axum + tokio + tower-http** | 异步、轻量；与冻结路由逐条对齐 |
| 契约 | **冻结 OpenAPI v1.15.0** | 483 路径 / 517 操作 / 604 schema；`tool/parity/kernel-diff.js` 2265 条 TS↔Rust 对照 |
| DB | **SQLite（单写者 actor + 读池）** | 131 张表；迁移版本化；WAL + 读连接池 |
| 向量 | **sqlite-vec** | 人脸 / 语义 ANN 检索 |
| 队列 | **SQLite 持久化任务队列** | 优先级 / 限流 / 暂停 / 进度 / 重试 / 撤销，不引 Redis |
| AI | **`ort` 2.0.0-rc.15 + 动态加载 ORT 1.20 DLL** | 与旧版 onnxruntime-node 同版本，保证量化精度不漂移 |
| 媒体 | **FFmpeg（随包分发）** | 抽帧、缩略图、HLS fMP4 续转、字幕 |
| 模型 / TTS/翻译 | **纯 Rust 下载 + llama.cpp** | 应用内按需下载约 1.4 GB；不再需要 Node / Python |
| 托盘外壳 | **`tray-icon` + `winit`** | 无 Electron、无 Chromium；自定义 NSIS 安装器 |
| 客户端 | **Flutter 单栈** | `packages/nas_core` / `nas_ui` / `nas_media` + `apps/colanas_os` |
| 客户端本地库 | **SQLite + Drift** | 类型安全 ORM + 迁移 |
| 更新目录 | `D<NNN>` | `kernel/colanas-server_Rust.exe + web/ + contracts/locales.json`；manifest 签名 + 回滚 |
| 正式安装包 | `ColaNasOs-Server-<ver>-Setup.exe` | Rust 构建与签名；旧 Electron 服务端不再发布 |

### 版本基线

| 组件 | 基线 | 说明 |
| --- | --- | --- |
| Rust | **1.101.0**（`Rust/rust-toolchain.toml`） | edition 2024，`rustfmt` + `clippy -D warnings` |
| ONNX Runtime | **1.20**（随包 `onnxruntime.dll`） | `ort 2.0.0-rc.15` 动态加载；不要换成 1.31，否则量化算子漂移 |
| Flutter | **3.50.3** | 客户端六端共用；鸿蒙工程配套 |
| Android 构建 | Gradle 8.14 / AGP 8.11.1 / Kotlin 2.2.20 | 三份 Android 包同一工程不同入口 / applicationId |
| Web 构建 | dart2wasm + skwasm（JS 自动回退）；`--wasm --no-wasm-dry-run` | `build-web.bat` 内置预压缩、构建号写入与 wasmAllowList 引导（`docs/design/Web端WASM迁移-设计-2026-12-29.md`） |

## 目录结构（真实仓库）

```
ColaNasOs/
├─ Rust/                    # ★ 服务端主实现（Cargo workspace）
│  ├─ crates/
│  │  ├─ colanas-server/    # 二进制入口：serve / 启动内核
│  │  ├─ colanas-shell/     # 托盘壳：单实例 / 托盘 / 自启 / 内核守护（ColaNasOs_Rust.exe）
│  │  ├─ colanas-cli/       # 纯 Rust 产品 CLI（colanas.exe）
│  │  ├─ colanas-core/      # 配置、路径、日志、状态等基础件
│  │  ├─ colanas-db/        # SQLite 单写者 actor / 读池 / 迁移
│  │  ├─ colanas-http/      # axum 路由装配、中间件、静态 Web、TLS
│  │  ├─ colanas-contract/  # 冻结契约与 DTO 校验
│  │  ├─ colanas-domains/   # 16 个域模块（photo/video/music/files/sync/...）
│  │  ├─ colanas-ai/        # ONNX Runtime 同进程推理（ort 动态加载）
│  │  ├─ colanas-media/     # FFmpeg、抽帧、转码、字幕
│  │  ├─ colanas-indexer/   # 文件监控 / 索引 / 同步扫描
│  │  ├─ colanas-llm/       # llama.cpp / 模型下载（纯 Rust）
│  │  ├─ colanas-update/    # 版本目录更新器、manifest 校验、回滚
│  │  └─ colanas-sys/       # 系统监控 / 进程 / 平台能力
│  ├─ parity/               # 冻结 OpenAPI / schema / 路由清单基线
│  └─ target/               # 构建产物（不入库）
├─ kernel/ src/modules/ sidecars/ electron/   # 旧 TS/Electron 回退源码（不入包、不发布）
├─ contracts/               # OpenAPI / apps / i18n / changelog 单一真源
├─ packages/                # 客户端共享包：nas_core / nas_ui / nas_media
├─ apps/colanas_os/         # Flutter 客户端（main.dart / main_tv.dart / main_photo.dart）
├─ vendor/                  # 第三方二进制与模型（ffmpeg / llama / transmission / geo）
├─ tool/                    # 构建、门禁、发版、契约与差异对照脚本
├─ site/                    # 官网静态站（cola.gexuan.net）
└─ docs/                    # 设计文档、ADR、Wiki 源、SBOM
```

## 标识与命名（发布后不可改）

| 项 | 值 | 说明 |
| --- | --- | --- |
| productName | `ColaNasOs` | 安装包 / 快捷方式显示名 |
| 服务端安装包 | `ColaNasOs-Server-<ver>-Setup.exe` | 2.0.0 起步统一正式名，不再带 `_Rust` |
| 内部安装目录 | `%LOCALAPPDATA%\Programs\ColaNasOsServer_Rust` | 兼容 1.15.x 已有 Rust 安装的原地升级 |
| 服务端数据目录 | `%APPDATA%\colanas_os_server_rust` | 旧 TS 回退数据目录为 `colanas_os_server` |
| 相册独立端 applicationId | `com.colanas.photo` | 与主客户端**并存安装**；更新带 `build=photo` 只回 `apk_photo` |
| 主客户端 applicationId | `com.colanas.os` | Android 手机 / 平板与 TV 共用应用身份 |
| 构建产物目录 | `D<NNN>` | `versions/D<NNN>` + `current.json` 指针，按版本号单调递增选，回滚切回上一目录 |

## 数据流举例：看一部没转过的电影

1. 客户端 `GET /api/v1/video/items/:id` 拿条目 → 发现容器/编码浏览器解不了。
2. 客户端 `POST /api/v1/player/sessions` 建转码会话，Rust 服务端在 `colanas-media` 中调度 FFmpeg，**2 秒一片**往 `hls/pN/` 落盘。
3. 客户端拿到 `index.m3u8`（**静态 VOD 列表 + ENDLIST**，一次列全部分片），交给 media_kit / libmpv 播放。
4. 播放器按需拉分片；快进到还没转出来的位置时，服务端 `GET /player/sessions/:id?pos=` 触发续转信号。
5. 播放进度写回 `POST /player/sessions/:id/progress`，影视首页「最近在看」读取。

## 相关页面

- [服务端内核](Server-Kernel) —— 14 个 Rust crate 与内核子系统
- [客户端](Client) —— 多端怎么共用一套代码
- [契约与 API](Contracts-API) —— 单一真源与生成链
- [功能模块](Modules) —— 各应用与 16 个服务端域
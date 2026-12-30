# 路线图与状态

> 当前公开版本 **v2.2.0**（[GitCode 国内镜像](https://gitcode.com/cocacola23/ColaNasOs/releases/tag/v2.2.0)，Android versionCode 214）。施工进度见仓库 `docs/09-任务清单.md`（待办）与 `docs/10-DoD.md`（完成定义）。

## 当前状态

| 项 | 状态 |
| --- | --- |
| 客户端应用 | 契约注册 **14 个**，其中 **13 个开放**（相册 / 文件 / 影视 / 发现 / 音乐 / AI 播客 / 监控 / 同步 / 传输 / 下载器 / 用户 / 终端 / 设置）；`ai` 入口保留未开放 |
| 服务端内核 | **Rust 2.0.0 转正：14 个 crate（`colanas-server` / `colanas-shell` / `colanas-ai` / `colanas-media` / …）+ 自定义 NSIS 安装器**；旧 TS/Electron 源码仅保留本地回退 |
| 服务端域 | **16 个**（Rust `colanas-domains`：`auth` `blog` `discover` `files` `integrations` `media` `music` `offline-download` `photo` `pt` `rss` `sync` `system` `transfer` `video` `videoPlayer`） |
| 端 | 桌面 / 手机 / Web / Android TV 已发布安装包；v2.0.0 同步发布相册独立端安卓包（鸿蒙包本版未构建，1.7.0 鸿蒙包仍可用）；Apple TV（原生壳）需自行构建 |
| API | 冻结契约 **483 条路径、517 个操作、604 个 schema**；`kernel-diff` 2265 条 TS↔Rust 差异对照 |
| 语言 | 13 种登记，启用 `zh-CN` / `en-US` |
| 冷启动 → `/health` | Rust 单进程，无 Electron 启动开销 |
| 质量门禁 | `flutter analyze lib` 0 error；`verify-rust`（parity 冻结 / fmt / clippy -D warnings / cargo test / kernel-diff / 更新端到端）；`installer.check`；i18n / 契约 / SBOM 生成物一致 |

## 阶段划分

### 服务端（SP0–SP4）

| 阶段 | 目标 | 状态 |
| --- | --- | --- |
| **SP0 骨架** | 新架构端到端闭环：内核 + `files` 一个域 + OpenAPI 导出 | ✅ |
| **SP1 契约链路** | TypeBox → OpenAPI → Dart `ApiClient`；i18n 键骨架（13 语言） | ✅ |
| **SP2 Sidecar 抽取** | `ai-infer` / `media` / `indexer` 独立进程 + 任务队列接管 | ✅ |
| **SP3 域模块迁移** | 34 个旧 api 模块逐域并入 `src/modules/` | ✅（16 个域） |
| **SP4 更新器与发布** | 版本目录式更新器、打包、签名校验、防降级 | ✅（防降级默认开启） |
| **SP5 Rust 整体重写** | 14 个 Rust crate 重写服务端：axum / SQLite 单写者读池 / 任务队列 / 16 域 / 进程内 ONNX（ORT 1.20）/ FFmpeg / 纯 Rust CLI 与模型下载 | ✅（2.0.0 正式转正） |
| **SP6 Rust 托盘壳与安装器** | `colanas-shell`（tray-icon + winit）+ 自定义 NSIS 安装器 + 签名 + Rust 发版链路 | ✅（2.0.0 起唯一发布实现） |

### 客户端（CL0–CL4）

| 阶段 | 目标 | 状态 |
| --- | --- | --- |
| **CL0 拆包骨架** | monorepo：`packages/*` + 各端工程 | ✅ |
| **CL1 契约客户端** | 生成物接入，统一错误处理与鉴权续期 | ✅ |
| **CL2 设计系统** | 主题、组件、选择态基座 | ✅ |
| **CL3 页面实现** | 14 个应用的页面 | ✅ |
| **CL4 多端适配** | TV / 鸿蒙 / Apple TV 适配与验收 | 🔶 TV 已发布；鸿蒙骨架就位；Apple TV 待方案 |

## v2.0.0 已落地（Rust 重构正式版）

| 方向 | 内容 |
| --- | --- |
| **Rust 服务端转正** | Electron + TS/Fastify + Node sidecar 整体替换为 **14 个 Rust crate 单进程服务端**（`colanas-server` + `colanas-domains` + `colanas-db` / `colanas-ai` / `colanas-media` / `colanas-indexer` / `colanas-llm` / `colanas-update` / `colanas-sys`）；冻结 OpenAPI 483 路径 / 517 操作、131 张表与客户端零改动 |
| **Rust 托盘壳与安装器** | `colanas-shell`（`tray-icon` + `winit`）承担托盘 / 单实例 / 开机自启 / 内核守护；自定义 NSIS 安装器签壳、内核、安装包；卸载保留数据目录；安装包约 431 MB，无 Electron / Node |
| **进程内 AI 与媒体** | `colanas-ai` 通过 `ort` 动态加载 ORT 1.20 DLL（同进程推理，默认 CPU，可选 DirectML）；`colanas-media` 直接驱动 FFmpeg；`colanas-llm` 纯 Rust 流式下载模型；`colanas-cli` 纯 Rust CLI |
| **全端 2.0.0** | Windows 服务端、PC 客户端（安装版 / 便携包）、Android 手机 / 平板、Android TV、相册独立端安卓包；服务端跨架构升级需全量安装包 |
| **体验修复** | 歌手热度排行失效与 QQ 音乐兜底；歌单多选误删与添加反馈；AI 播客 / 翻译复用旧模型；大目录同步超时；PC 本地更新与线上版本比较 |

上一版 v1.15.0 的多账号快速切换、5 布局 × 4 风格外观系统，以及更早的旅程回放、缩略图缓存、AI 接入等能力均保留。

## 近期重点

1. **旧 TS/Electron 回退源码清理**：2.0.0 转正后旧实现仅保留作 oracle 对照与本地回退，待完整观察期结束再统一删除并处理内部 `_Rust` 安装目录 / 数据目录改名。
2. **播放器链路**：转码首片速度、AV1 首片时长、拖动与连按边界、停滞自愈覆盖面。
3. **服务端续转唤醒**：会话转完一段停手后自动唤醒更稳。
4. **Apple TV**：Swift 壳 + 桥接方案待验证。
5. **多语言**：13 种语言已登记，其余语言待人工翻译。

## 完成定义（DoD）

一份改动要算「做完」，按 `docs/10-DoD.md` 的四类 DoD 自查：

| 类型 | 要点 |
| --- | --- |
| 内核任务 | 编译 0 error；迁移可前滚可回滚；不破坏单实例与 ABI；错误码登记 |
| 域模块任务 | 端到端回归通过；对照功能覆盖台账逐项打勾；单域故障不影响其它域 |
| 客户端页面 | `flutter analyze lib` 全量 0 error；窄屏/宽屏都验；空态/错误态/加载态齐全；i18n 键齐全 |
| 文档任务 | 同步更新对应分册与 Wiki；命令可复制执行；结论有证据 |

评审清单（PR 模板）在 `docs/10-DoD.md` §5。

## 相关页面

- [开发指南](Development)
- [贡献与许可](Contributing)
- [发版与交付](Release)

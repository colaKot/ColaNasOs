# ColaNasOs Wiki

> 在一台 Windows 主机上自托管的 NAS OS：相册、影视、音乐、文件、下载、同步与本地 AI 收进同一个服务端；桌面 / 手机 / Web / Android TV / Apple TV / 鸿蒙共用一套 Flutter 界面。数据只留在本机。

**当前版本：[v2.0.0](https://github.com/colaKot/ColaNasOs/releases/tag/v2.0.0)**（[GitCode 国内镜像](https://gitcode.com/cocacola23/ColaNasOs/releases/tag/v2.0.0)）　·　[官网](https://cola.gexuan.net/)　·　[源码](https://github.com/colaKot/ColaNasOs)　·　许可 GPL-3.0　·　**QQ 交流群：668590846**

---

## 🔥 v2.0.0：服务端 Rust 重写正式转正

**这是 ColaNasOs 迄今最大的一次底层重构：服务端从 Electron + TypeScript/Fastify + 多个 Node sidecar，整体重写为纯 Rust 单进程服务端 + Rust 托盘壳。**

- **14 个 Rust crate**：`colanas-server`（axum HTTP）、`colanas-core`、`colanas-db`（SQLite 单写者 + 读池）、`colanas-http`、`colanas-contract`、`colanas-domains`（16 个域模块）、`colanas-ai`、`colanas-media`、`colanas-indexer`、`colanas-llm`、`colanas-update`、`colanas-sys`、`colanas-shell`、`colanas-cli`。
- **彻底移除 Electron 与 Node 运行时**：托盘、单实例、开机自启、内核守护与更新器改由 `colanas-shell`（`tray-icon` + `winit`）承担；安装包不再包含 `node.exe`、`app.asar`、Chromium 或 JS sidecar。
- **AI / 媒体 / 下载全部进程内或纯 Rust 化**：ONNX Runtime 通过 `ort` 动态加载与旧版一致的 1.20 DLL，FFmpeg 由 `colanas-media` 直接驱动，翻译 / TTS 模型下载与 `colanas` CLI 均为纯 Rust。
- **契约与数据零破坏**：冻结 OpenAPI（483 路径 / 517 操作 / 604 schema）、SQLite 131 张表、数据目录与客户端协议保持兼容；2265 条 TS↔Rust 差异对照用例通过，客户端零改动。
- **更轻更快更稳**：Windows 服务端安装包约 431 MB（旧 Electron 版约 591 MB），无 Chromium / Node 常驻开销；异步文件 I/O、读池与持久化任务队列避免大目录同步、扫描与推理阻塞请求。
- **全端同步 2.0.0**：Windows 服务端、PC 客户端（安装版 / 便携包）、Android 手机 / 平板、Android TV、相册独立端安卓包统一发布 2.0.0。**服务端跨大版本升级必须使用全量安装包，本版不提供增量包。**

## 这是什么

ColaNasOs 把「一台常开的 Windows 电脑」变成一台 NAS：

- **服务端** = **Rust 托盘壳（`colanas-shell`） + Rust 单进程内核（`colanas-server`，14 crate）**。axum HTTP + SQLite 直接读写本机目录与数据库；ONNX 推理、FFmpeg 转码、索引与同步都在进程内或 Rust 任务队列中完成，不依赖云账号、Docker、Node 或 Electron。
- **客户端** = 一份 Flutter 代码，覆盖 Windows 桌面 / 手机 / Web / Android TV / Apple TV / 鸿蒙六端（Apple TV 用原生壳承载，鸿蒙保留独立工程骨架）；导航、权限域、页面栈完全一致。
- **数据不出本机**：人脸、场景、语义检索、OCR、翻译、TTS 全部由 ONNX Runtime / llama.cpp 在本机推理，图片不上传。
- **保留回退源码**：旧 TS/Electron 实现（`kernel/`、`src/modules/`、`sidecars/`、`electron/`）暂留仓库作差异对照与 `COLANAS_KERNEL=ts` 本地回退，不再进入安装包或发布链路。

## 快速开始

1. 下载并安装 **服务端**（`ColaNasOs-Server-2.0.0-Setup.exe`，约 431 MB；Rust 托盘壳 + 内核 + Web + FFmpeg + 视觉模型）→ 装完右下角只有一个托盘图标。
2. 在「设置」里登记**相册库 / 影视库 / 音乐库**（都是「文件」根下的子目录）。
3. 想在别的电脑上用，装 **客户端**（Windows / Android / Android TV / 相册独立端各一个包），填服务端地址登录。

→ 详见 [快速开始](Getting-Started)

## 最新变化（v2.0.0）

- **Rust 服务端重构**：14 个 crate 整体替换 Electron + TS/Fastify + Node sidecar；axum + tokio + SQLite 单写者读池 + 持久化队列 + 事件流；同进程 ONNX（ORT 1.20 动态加载）/ FFmpeg / 纯 Rust 模型下载与 CLI。
- **Rust 托盘壳与安装器**：自定义 NSIS 安装器 + 签名校验，覆盖升级失败可回滚，卸载保留数据目录；托盘壳负责单实例、开机自启、内核守护与更新器。
- **全端产物**：`ColaNasOs-Server-2.0.0-Setup.exe`、`ColaNasOs-Client-2.0.0-Setup.exe`、`ColaNasOs-Client-2.0.0-windows-x64.zip`、`ColaNasOs-Client-2.0.0-android-arm64.apk`、`ColaNasOs-Client-2.0.0-android-arm64-tv.apk`、`ColaNasOs-Photo-2.0.0-android-arm64.apk`。
- **体验修复进入本版**：歌手热度排行失效与 QQ 音乐兜底、歌单多选误删与加歌刷新、AI 播客 / 翻译沿用旧版已下载模型、大目录同步超时、PC 客户端本地更新与线上版本比较。
- **升级说明**：服务端 1.15.x → 2.0.0 为跨架构升级，**必须使用全量安装包**；Android 手机 / TV / 相册独立端三包沿用正式 release keystore，可直接覆盖安装；相册独立端（`com.colanas.photo`）可与主客户端并存；PC 客户端可直接覆盖安装或使用便携包。

## Wiki 导航

| 页面 | 内容 |
| --- | --- |
| [快速开始](Getting-Started) | 安装、连服务端、首次配置 |
| [架构总览](Architecture) | Rust 服务端、托盘壳、单进程与 Flutter 客户端架构 |
| [服务端内核](Server-Kernel) | 14 个 Rust crate、数据库、任务队列、鉴权、AI 与媒体 |
| [客户端](Client) | 多端一套代码、目录、播放器要点（含相册独立端） |
| [契约与 API](Contracts-API) | 单一真源、代码生成链、错误契约、文件传输协议 |
| [功能模块](Modules) | 14 个注册 / 13 个开放的应用，16 个服务端域分别做什么 |
| [本地 AI 与模型](Local-AI) | 人脸、场景、语义检索、OCR、翻译、TTS |
| [开发指南](Development) | 环境、Rust 常用命令、工程红线 |
| [发版与交付](Release) | 版本号、Rust 打包、产物验收 |
| [运维手册](Operations) | 数据目录、健康检查、备份、更新回滚、安全基线 |
| [常见问题](FAQ) | 用户侧与运维侧的故障排查 |
| [路线图与状态](Roadmap) | 当前进度、阶段划分、DoD |
| [贡献与许可](Contributing) | 怎么参与、PR 规范、第三方组件许可 |

## 一分钟看懂架构（v2.0.0）

```
┌──────────────────────────────────────────────────────────┐
│ Rust 托盘壳 colanas-shell（tray-icon + winit）             │
│ 安装 / 单实例 / 托盘 / 开机自启 / 内核守护 / 更新器        │
├──────────────────────────────────────────────────────────┤
│ Rust 服务端 colanas-server（axum + tokio，单进程）         │
│ colanas-http │ colanas-core │ colanas-db（单写者 + 读池）  │
│ colanas-domains（16 个域，483 路径 / 517 操作）             │
│ 持久化任务队列 │ 事件流 │ 契约导出 │ 静态 Web 托管         │
├──────────────────────────────────────────────────────────┤
│ 进程内能力：colanas-ai（ORT 1.20）｜colanas-media（FFmpeg）│
│ colanas-indexer / sync ｜ colanas-llm（纯 Rust 模型下载）  │
│ colanas-update（版本目录更新/回滚）｜colanas-sys           │
├──────────────────────────────────────────────────────────┤
│ Flutter 单栈客户端（桌面 / 手机 / Web / TV / 鸿蒙 / 相册端）│
│ packages/nas_core · nas_ui · nas_media                    │
├──────────────────────────────────────────────────────────┤
│ 存储：SQLite + sqlite-vec + 本机文件系统（无 Electron/Node）│
└──────────────────────────────────────────────────────────┘
```

三条主线：**内核只做通用能力**（认证、权限、DB、迁移、队列、事件、i18n、契约）；**域功能进 `colanas-domains` 的域模块**；**重活由 Rust 异步任务 / 进程内引擎承担，不再拉起 Node sidecar**。

## 仓库里的文档

Wiki 是给「想用、想改、想知道为什么」的人看的。仓库 `docs/` 里是更底层的施工与设计文档：

| 文档 | 内容 |
| --- | --- |
| `docs/01-架构总览.md` | 架构与目录 |
| `docs/02-服务端内核.md` | Rust 服务端 crate、内核、数据层、队列与 AI/媒体 |
| `docs/03-契约与接口.md` | OpenAPI 单一真源与生成链 |
| `docs/04-客户端.md` | Flutter 客户端与多端 |
| `docs/05-工程与交付.md` | 工程规范、测试、打包、发布 |
| `docs/06-产品与运维.md` | 部署形态、术语表、第三方许可清单 |
| `docs/adr/0010-rust-server-cutover.md` | Rust 服务端切换决策记录 |
| `docs/design/服务端Rust整体重构-计划书.md` | Rust 重构完整计划与验收记录 |

> 本 Wiki 的源文件在仓库 `docs/wiki/` 下，改完用 `node tool/sync-wiki.js` 推送到 GitHub / GitCode Wiki。
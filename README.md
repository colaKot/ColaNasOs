<div align="center">
  <img src="docs/readme/icon.png" width="84" height="84" alt="ColaNasOs" />
  <h1>ColaNasOs</h1>
  <p><b>Windows NAS 系统 · 把一台 Windows 电脑变成你的私有云 NAS</b><br/>
  AI 相册 · 影视库 · 音乐与播客 · 文件与下载 · 多端同步 · 本地 AI</p>
</div>

[![ColaNasOs — 把一台 Windows 电脑变成你的私有云 NAS](docs/readme/hero.png)](https://cola.gexuan.net/)

<p align="center">
  <a href="https://cola.gexuan.net/"><b>官网</b></a> ·
  <a href="https://cola.gexuan.net/#download">在线下载</a> ·
  <a href="https://gitcode.com/cocacola23/ColaNasOs/releases/tag/v2.2.0">GitCode Releases</a> ·
  <a href="https://github.com/colaKot/ColaNasOs/releases/tag/v2.2.0">GitHub Releases</a> ·
  <a href="https://github.com/colaKot/ColaNasOs/wiki">Wiki 文档</a>
</p>

<p align="center">
  <code>Windows 10/11 x64</code> · <code>GPL-3.0</code> · <code>v2.2.0</code> · <code>Rust 服务端</code> · <code>Flutter 客户端</code> · <code>本地 AI</code>
</p>

<p align="center">
  <b>QQ 交流群：<code>668590846</code></b>　欢迎加入交流、反馈问题与获取更新
</p>

> 在一台 Windows 主机上，把照片、影视、音乐、文件、下载、同步与本地 AI 收进同一个自托管 NAS 系统；桌面 / 手机 / Web / Android TV / Apple TV / 鸿蒙六端共用一套 Flutter 界面。独立实现，代码、界面与数据模型均为自有。

## v2.2.0：更稳更快，同步支持忽略规则

**2.2.0 是在 2.0.0 Rust 重构基础上的体验与稳定性版本**，六端产物同步更新：

- **同步忽略规则**：同步任务自动读取 `.gitignore` / `.svnignore` / `svn:ignore` 并转为同步过滤规则，支持合并去重、上限统计与远端镜像；新建任务保存前等待忽略文件导入，避免快速保存漏掉规则。
- **服务端慢接口优化**：资讯接口 300 秒缓存 + 过期后台刷新；系统监控磁盘单次枚举（启动首帧不再被断开的网络盘拖慢）；PT 下载器后台启动非阻塞；RSS 多源并发抓取；更新包 SHA-256 哈希缓存。
- **问题修复**：发现应用补齐「日本榜单」入口（存在日本片库时显示）；相册 AI 队列暂停/恢复仅管理员可调用；日志管道关闭不再导致内核 panic，服务可优雅退出；AI 接入提示文案统一为「AI → AI 接入」。
- **客户端**：接口整数被序列化成小数时按数值取整，不再整页类型报错；Web 端重新构建（WASM + JS 回退）；TV 端补齐相册屏保/相框、时间轴、人物、旅程回放与全屏查看。
- **升级说明**：2.0.x / 2.1.x 可直接升级并保留数据；PC 与安卓客户端可覆盖安装，相册独立端（`com.colanas.photo`）可并存。

## 服务端：Rust 重构（2.0.0 起）

**服务端从 Electron + TypeScript/Fastify + 多个 Node sidecar，整体重写为 纯 Rust 单进程服务端 + Rust 托盘外壳：**

- **14 个 Rust crate**：`colanas-server`（axum HTTP）、`colanas-core`、`colanas-db`（SQLite 单写者读池）、`colanas-http`、`colanas-contract`、`colanas-domains`（16 个域模块 / 483 条路径 / 517 个操作）、`colanas-ai`、`colanas-media`、`colanas-indexer`、`colanas-llm`、`colanas-update`、`colanas-sys`、`colanas-shell`、`colanas-cli`。
- **彻底移除 Electron 与 Node 运行时**：托盘常驻、单实例、开机自启、更新器改由 Rust 托盘壳承担；AI 推理（ONNX Runtime 动态加载）、FFmpeg 媒体能力、翻译 / TTS 下载、`colanas` CLI 全部进程内或纯 Rust 实现，不再打包 `node.exe`、`app.asar` 或 JS sidecar。
- **零客户端改动切换**：冻结 OpenAPI 契约、SQLite schema（131 张表）、数据目录与客户端协议保持兼容；2265 条 TS↔Rust 逐接口差异对照用例通过，Rust 门禁覆盖 parity / fmt / clippy / cargo test / kernel-diff / 更新端到端。
- **更轻、更快、更稳**：安装包约 431 MB（旧 Electron 服务端约 591 MB），解包体积与常驻内存显著下降；异步文件 I/O 与读池避免大库扫描、同步和 AI 推理阻塞请求。
- **发版链路一并转正**：`npm run dist` / `npm run dist:signed` / `release.js` 只构建与发布 Rust 服务端，正式安装包为 `ColaNasOs-Server-2.0.0-Setup.exe`；旧 TS/Electron 源码仅保留作本地对照回退，不再发布旧服务端 exe。

> 2.2.0 服务端可直接覆盖安装并保留数据（2.0.x / 2.1.x 均可升级）；PC 客户端、Android 手机 / 平板、Android TV、相册独立端安卓包同步更新到 2.2.0。

## 界面预览

真实客户端截图，桌面端与 Web 共用同一套界面（相册人物已做打码处理）。点击图片可进入官网查看完整介绍。

| 相册 · 时间轴 | 影视库 |
| :---: | :---: |
| [![相册时间轴](docs/readme/shots/photo-timeline.jpg)](https://cola.gexuan.net/#apps) | [![影视库](docs/readme/shots/video.jpg)](https://cola.gexuan.net/#apps) |
| 时间轴、年份索引、地图与 AI 检索；人脸、场景、OCR 与语义搜索都在本机推理。 | 多影视库与多来源，NFO / TMDB 刮削、剧集、字幕、HLS 续转与下载自动入库。 |

| 相册 · 旅程回放 | 发现 · 影视榜单 |
| :---: | :---: |
| [![相册旅程回放](docs/readme/shots/photo-journey.jpg)](https://cola.gexuan.net/#features) | [![发现](docs/readme/shots/discover.jpg)](https://cola.gexuan.net/#features) |
| 按拍摄时间与定位把出行照片串成旅程，每一趟都能直接回放。 | TMDB / 豆瓣榜单与多维筛选，按评分、年份、类型与地区找片。 |

| 播客 · AI 新闻 | 设置 · 外观 |
| :---: | :---: |
| [![播客 AI 新闻](docs/readme/shots/blog.jpg)](https://cola.gexuan.net/#features) | [![设置外观](docs/readme/shots/settings-appearance.jpg)](https://cola.gexuan.net/#features) |
| 每天聚合新闻、生成文稿并用本地 TTS 朗读，形成自己的音频电台。 | 5 种导航布局 × 4 套视觉风格自由组合，底色、配色、字体与语言一行切换。 |

| 工作台首页 | 系统监控 |
| :---: | :---: |
| [![工作台首页](docs/readme/shots/home.jpg)](https://cola.gexuan.net/) | [![系统监控](docs/readme/shots/monitor.jpg)](https://cola.gexuan.net/#features) |
| 系统状态、硬盘容量与内置应用入口一屏总览，连接本机或局域网里的服务端。 | CPU、显卡、内存与磁盘实时状态，配合任务队列、日志与 Web 终端排障。 |

## 核心亮点

- **为 Windows NAS 而生**：面向单台 Windows 主机设计，装好即用；**Rust 单进程服务端 + Rust 托盘壳**直接读写本机目录与 SQLite，不依赖云账号、Node、Electron、Docker 或额外数据库服务。
- **六端一套代码**：`desktop / mobile / web / tv_android / tv_apple / harmony` 由同一份 Flutter 代码与同一份导航契约驱动，二级侧栏、页面栈、权限域在各端一致；Apple TV 另有原生壳，鸿蒙端保留独立工程骨架。端能力矩阵按 `contracts/apps.json#capabilities` 的 6 类能力 × 6 端档位收敛。
- **本地 AI 全离线**：人脸检测与对齐、人脸聚类与人物关系、365 类场景、CLIP 语义检索、OCR、活动识别、短文本翻译、TTS 朗读，全部由 ONNX Runtime / llama.cpp 在本机推理，图片不上传。
- **媒体链路闭环**：TMDB / 豆瓣评分与刮削、NFO 读写与「用户手改优先」冲突合并、剧集识别、字幕、海报缓存、HLS 分片续转；下载完成经文件监控自动入库并触发「入库即刮」。
- **大规模媒体库也不卡**：日志倒读真分页、图片墙滚到底再加载、记忆列表每页 10 条、人脸结果渐进返回，数万到数十万张照片不会一次全量拉取。
- **契约驱动，改一处生成全链路**：`contracts/openapi.json` / `apps.json` / `i18n.json` 是唯一真源，`build → gen → gen:client → api:doc → sdk → gen:i18n → migrate:verify` 一条链生成 Dart `ApiClient` 与 DTO、TypeScript/Python SDK、API 文档和多语言骨架；另有破坏性变更检测、生成物一致性、迁移清单与菜单双向对账兜底。
- **一套多选交互**：相册、影视、音乐的选中态统一走 `packages/nas_ui` 的选择态基座 —— 工具栏勾选进入、卡片勾选角标、内联操作条（全选 / 业务动作 / 关闭），不再各页各写一套。
- **内置下载器与优雅退出**：随包内置 transmission-daemon 与同源 Web UI 代理，也支持外部 RPC；退出应用前先 `torrent-stop` 发 `stopped` 公告再停进程，内核热重启不打断做种，也不会被 tracker 当成新的做种位置。
- **鉴权与隔离**：JWT 密钥落盘持久化（重启不踢客户端）、自动登录与多端口服务发现、子账号权限域、路径越界拦截、分片上传与 Range 下载。
- **多账号快速切换**：设置页「账号」置顶于「服务端」上方，保存登录成功过的服务器地址与账号并按最近登录时间倒序排列（刚刚登录的排第一）；左下角头像可随时呼出账号浮层切换，切换前二次确认，确认后重建界面并清理影视、图片库、文件夹收藏、音乐、传输、同步等缓存，彻底刷新为新账号内容。
- **外观自由定制**：5 种导航布局（左侧双栏 / 顶部一体栏 / 悬浮二级 / 单列树形 / 底部 Dock）× 4 套视觉风格（气泡 / 墨白 / 书卷 / 夜墨）任意组合，外观页顶部一行切换底色、配色、字体与语言，每个选项带实时缩略预览；手机端只保留配色、字体与语言。
- **电视端按遥控器设计**：TV 独立入口用顶部 tab + D-pad 逐行焦点；返回键先回当前栏目 tab、在 tab 上连按两次才退出；播放器把操作栏与快进/暂停拆成独立键位。大屏按视口等比缩放，4K 电视也能一屏看到多行海报。
- **开发体验与可验证交付**：`dev.bat` 一键起开发内核（7888，改服务端秒级自动重启）+ Flutter 5173 热重载；正式服务端固定 7788，两套互不干扰。错误码登记、i18n 缺键检查、权限域清单、迁移顺序对账、行为用例覆盖矩阵全部纳入本地门禁，数十个定向 smoke 覆盖各模块。

## 最新变化（v2.2.0）

当前公开安装包是 **v2.2.0**，完整更新记录见官网、Wiki 与 Release 页面。本版要点：

- **同步忽略规则**：同步任务支持 `.gitignore` / `.svnignore` / `svn:ignore` 规则导入、合并去重、上限统计与远端镜像，新建任务保存前等待导入完成。
- **服务端性能**：资讯缓存、监控磁盘单次枚举、PT 下载器启动非阻塞、RSS 并发抓取、更新包哈希缓存，慢接口明显提速；日志管道关闭不再 panic。
- **功能与安全修复**：发现应用补齐「日本榜单」入口；相册 AI 队列暂停/恢复仅管理员可调用；AI 接入文案统一为「AI → AI 接入」；接口整数为小数时客户端按数值取整不再报类型错误。
- **全端同步发布**：Windows 服务端、PC 客户端（安装版 / 便携包）、Android 手机 / 平板、Android TV、相册独立端安卓包全部更新到 2.2.0。
- **升级说明**：2.0.x / 2.1.x 均可直接升级并保留数据；Android 三个包沿用正式签名可直接覆盖安装，相册独立端（`com.colanas.photo`）可与主客户端并存；PC 客户端可直接覆盖安装或使用便携包。

## 功能模块

| 模块 | 主要能力 |
| --- | --- |
| **相册** | 时间轴 / 文件夹 / 收藏 / 足迹地图；那年今日（同一个「月-日」，这一天出现的人每人一张卡、逐年照片横排对照）、记忆、每日一帧、人生章节、票根、年度报告；人脸聚类与人物关系、以图搜图与语义检索、智能相册规则、相似与重复清理（原「重复洞察」已并入相似清理，先预演、再执行、按批次撤销）、GPS、动态照片；备份去重（墓碑表）、回收站、本地与 SMB 多来源 |
| **影视** | 多影视库与多来源、NFO / TMDB 刮削与海报、剧集与季集、演员作品与日系榜单、查重、自定义合集（新建 / 重命名 / 合并 / 手排）、观看进度、字幕、进度条缩略图（关键帧抽取 + 按时长分档）、HLS 续转播放、原画直通（DV / HDR 原样保留）与响度归一；下载完成自动入库并刮削 |
| **音乐** | 曲库 / 专辑 / 歌手 / 歌单 / 收藏 / 播放历史、列表与框选多选、播放队列与全屏播放器、LRC 与在线歌词刮削、Last.fm Scrobble、简繁与跳字搜索、目录源与缓存设置 |
| **发现** | 影视榜单与评分（TMDB / 豆瓣）、PT 站点搜索与择种、RSS 订阅与自动下载规则、订阅台账与任务面板 |
| **文件** | 网格 / 列表视图、统一目录选择器（可返回上一层）、分片上传、Range / ETag 下载、回收站、文件操作日志 |
| **传输 / 下载器** | 多端设备传输、内置 transmission 下载器与完整 Web UI、种子与规则管理 |
| **同步** | 多端目录同步计划、冲突策略、定时任务；四步向导（过滤独立成第三步）、基础 / 高级过滤与实时预览、目录树三态勾选；删除远端分批 + 失败重试 |
| **AI 播客** | AI 新闻聚合、文稿生成、TTS 朗读与播放队列 |
| **监控 / 终端 / 账号 / 设置** | 系统状态与任务队列、日志真分页、Web 终端、子账号与权限域、2FA、全局与模块设置、5 布局 × 4 风格外观、多语言 |

服务端按域拆分为 `auth / blog / discover / files / integrations / media / music / offline-download / photo / pt / rss / sync / system / transfer / video / videoPlayer`（16 个域），每个域自带迁移、schema 与路由；文件监控（含 `.nfo` 变更）按库订阅，新增文件增量入库，避免整库重扫。

导航契约当前注册 14 个 App（`photo / files / video / discover / music / blog / ai / monitor / sync / transfer / transmission / accounts / terminal / settings`）。书模块与独立的「智能合集」页已下线：图书不再随包提供，合集改为用户自定义合集，相册的重复洞察并入相似清理。

## 架构与技术栈

**服务端：Rust 2024 单进程内核 + 纯 Rust 托盘壳**（`Rust/` Cargo workspace，14 个 crate）+ Flutter 客户端（6 端）+ Apple TV 原生壳。`kernel/`、`src/modules/`、`sidecars/`、`electron/` 仅保留为旧 TS 实现的本地对照与回退源码，不进入安装包与发布链路。

- **Rust 服务端内核**：`axum` HTTP + `tokio` 异步运行时、`sqlx`/SQLite 单写者 + 读池、持久化任务队列、事件流、JWT 鉴权与权限域、静态 Web 托管；16 个域模块在 `colanas-domains` 内按职责拆分。
- **进程内 AI 与媒体**：`colanas-ai` 通过 `ort` 动态加载与旧版一致的 ONNX Runtime 1.20 DLL，`colanas-media` 直接驱动 FFmpeg，`colanas-llm` 纯 Rust 下载与管理翻译 / TTS 模型，`colanas-indexer` 负责文件监控与增量索引。
- **Rust 托盘壳**：`colanas-shell`（`tray-icon` + `winit`）+ 自定义 NSIS 安装器，负责安装 / 单实例 / 开机自启 / 托盘 / 内核守护与更新器；不再有 Electron / `app.asar`。
- **客户端**：`packages/nas_core`（API / 模型 / i18n）+ `packages/nas_ui`（主题 / 组件）+ `apps/colanas_os`（各功能模块），导航来自 `contracts/apps.json#nav`；Android 手机、Android TV、相册独立端共用同一工程不同入口。
- **契约与生成链**：冻结 OpenAPI（483 路径 / 517 操作 / 604 schema）为唯一规范源，`contracts/apps.json` / `i18n.json` 驱动客户端导航与多语言；`tool/parity/kernel-diff.js` 持续对照旧 TS oracle。

## 下载与安装

当前版本 **v2.2.0**：国内直连 [GitCode Releases](https://gitcode.com/cocacola23/ColaNasOs/releases/tag/v2.2.0)，GitHub 同步 [Releases](https://github.com/colaKot/ColaNasOs/releases/tag/v2.2.0)，官网下载页：<https://cola.gexuan.net/#download>。

| 平台 | 产物 | 说明 |
| --- | --- | --- |
| Windows 服务端（Rust） | `ColaNasOs-Server-2.2.0-Setup.exe` | Rust 托盘壳 + Rust 内核 + Web 界面 + FFmpeg / 本地 AI 运行时；无 Electron / Node |
| Windows 客户端 | `ColaNasOs-Client-2.2.0-Setup.exe` | Flutter 桌面客户端，装完连本机或局域网里的服务端 |
| Windows 客户端便携 | `ColaNasOs-Client-2.2.0-windows-x64.zip` | 解压即用，适合不想安装的场景 |
| Android 客户端 | `ColaNasOs-Client-2.2.0-android-arm64.apk` | arm64 手机 / 平板 |
| Android TV 客户端 | `ColaNasOs-Client-2.2.0-android-arm64-tv.apk` | arm64 电视 / 盒子，遥控器操作（与手机包不是同一个包） |
| Android 相册独立端 | `ColaNasOs-Photo-2.2.0-android-arm64.apk` | 只做相册（`com.colanas.photo`），可与主客户端并存；更新通道与主包分开 |

本版未构建鸿蒙安装包；1.7.0 的相册独立端鸿蒙包仍可继续使用。

服务端与客户端分开打包：服务端负责内核与 Web 界面，客户端是 Flutter 桌面端，可以只装在另一台电脑上连局域网服务端。**2.2.0 服务端可直接覆盖 2.0.x / 2.1.x 安装并保留数据；老版本 1.15.x 跨架构升级仍需使用全量安装包。**

### 从源码运行

服务端主实现是 `Rust/` Cargo workspace（Rust 1.101，edition 2024）。本地开发默认用 `dev.bat`（TS 开发内核 7888 + Flutter 5173 热重载）；Rust 正式内核构建与打包：

```bash
cd Rust && cargo build --release -p colanas-server -p colanas-shell -p colanas-cli
npm run dist:signed    # Rust 托盘壳 + 内核 + NSIS 安装包（产物 dist_installer/ColaNasOs-Server-<ver>-Setup.exe）
node tool/verify-rust.js  # Rust 门禁：parity / fmt / clippy / cargo test / kernel-diff
```

- 开发内核 **7888**（改服务端 1s 内自动重启）+ Flutter 页面 5173（保存即热重载）；正式服务端固定 7788，两套互不干扰。
- 需要验证服务端 Rust 生产形态时使用 `npm run start` 或安装包；旧的 `COLANAS_KERNEL=ts` 仅作本地回退。
- 交付或验收需要刷新 `apps/colanas_os/build/web` 时用 `build-web.bat`。

首次准备与门禁：

```bash
npm install                # 依赖精确锁定（见 package.json）
node tool/verify-rust.js   # Rust 主门禁：parity 冻结 / fmt / clippy / cargo test / kernel-diff
npm run installer.check    # 安装器静态门禁 + 产物结构检查
npm run version:check      # 全仓版本号一致（package.json / pubspec / Cargo / 鸿蒙 / 客户端）
npm run sbom.check         # SBOM 与依赖一致
npm run verify:fast        # 通用快速门禁（契约 / i18n / 生成物 / 定向 smoke）
npm run gen:client         # OpenAPI → Dart ApiClient + DTO（packages/nas_core）
```

> `npm run verify` 仍包含旧 TS 回退链路与 Electron ABI 检查，用于兼容期回归；Rust 服务端改动请以 `node tool/verify-rust.js` 为主门禁。旧 `kernel/`、`src/modules/`、`sidecars/`、`electron/` 源码仅作对照与 `COLANAS_KERNEL=ts` 本地回退，不再进入安装包或发布链路。

## AI 接入（colanas）

设置 → **AI 接入** → **一键接入**：自动生成只读令牌、保存 CLI 连接配置、给本机检测到的 AI 工具（豆包工作 / Trae CN / Codex / Claude Code / Cursor 等）写入 `SKILL.md`，并生成 `%LOCALAPPDATA%\ColaNasOs\bin\colanas.cmd` 加入用户 PATH。之后 AI 工具直接运行命令行即可查询文件 / 相册 / 影视 / 音乐 / 监控，或在源码仓库里做工程诊断与端到端测试：

```bash
colanas status
colanas photo search "生日" --limit 20
colanas dev contract error --q notFound
colanas test kernel-boot --port 7901
```

源码用户也可以双击仓库根目录的 `安装 AI 接入.bat` 或运行 `colanas install-skill --all`；旧 MCP 连接器可以直接删除。命令清单：`colanas schema`（单一真源 `contracts/cli-commands.json`）。

## 文档

Wiki（公开）：**[github.com/colaKot/ColaNasOs/wiki](https://github.com/colaKot/ColaNasOs/wiki)** —— 安装使用、架构、契约、开发、发版、运维。  
Wiki 的源文件在 [`docs/wiki/`](docs/wiki)，改完跑 `node tool/sync-wiki.js` 推送。

主索引：[`docs/00-索引.md`](docs/00-索引.md)

| 册 | 内容 |
| --- | --- |
| 00 | 索引与版本 |
| 01 | 架构总览 |
| 02 | 服务端内核 |
| 03 | 契约与接口 |
| 04 | 客户端 |
| 05 | 工程与交付 |
| 06 | 产品与运维 |
| 07 | 附录（功能需求 / 数据需求 / 页面清单） |
| 08 | **施工手册** |
| 09 | **任务清单** |
| 10 | **完成定义 DoD** |

## 支持与交流

遇到使用问题、想提功能建议，或者想第一时间看到版本更新，欢迎加入 **QQ 交流群：668590846**。也欢迎通过 Issue / PR 反馈问题、补充文档。

如果 ColaNasOs 对你有帮助，欢迎扫码支持这个项目继续维护下去。

<p align="center">
  <img src="docs/assets/donate-wechat.webp" width="220" alt="微信收款码" />
</p>

微信扫码即可（收款码，金额随意）。

## Code signing policy / 代码签名策略

**Free code signing provided by [SignPath.io](https://about.signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).**
免费代码签名由 SignPath.io 提供，证书由 SignPath Foundation 签发。

Windows 安装包（服务端 / PC 客户端）在 GitHub Actions 上从本仓库源码构建后提交签名，签名主体为
`SignPath Foundation`；团队角色、隐私说明与验证方法见 [`CODE_SIGNING.md`](CODE_SIGNING.md)。Android APK 不在此策略内。

## 许可

GPL-3.0。第三方组件见 `docs/06-产品与运维.md` 的「第三方上游与许可清单」。本项目不提供商业版 / 商业双重许可，
所有功能都在 GPL-3.0 下开源。

## 致谢与参考

功能规划阶段参考了以下产品的**产品化思路**：

- **[NasCabOS](https://github.com/nascab/NasCabOS)** —— 跨平台 NAS 软件，覆盖照片、影音、音乐、图书与文件管理。相册、影视、发现等域的功能规划参考了它的产品化思路。
- **[TrailSnap](https://github.com/LC044/TrailSnap)** —— 独立开发的 AI 相册应用（Vue3 + FastAPI + PostgreSQL/pgvector），定位是「把旅行从拍过变成可留念、可展示、可分享」。相册域的功能规划参考了它的产品化思路。

界面图标使用 Flutter 内置的 Material Icons 与 Cupertino Icons。

### 随包分发的第三方二进制

- **Transmission**：`vendor/transmission-win/` 随包分发 Windows 版 `transmission-daemon.exe` 及其运行依赖 DLL，
  取自官方 `transmission-4.1.4-x64.msi`，原样提取、未做修改；`vendor/transmission-web/` 是官方 Web 界面静态文件（3.00）。
  两者均来自 [transmission/transmission](https://github.com/transmission/transmission)，按 **GPL-3.0** 使用，
  版权归 Transmission 项目作者所有（详见两个目录下的 `NOTICE.md`）。内核在用户未配置外部 RPC 时自动拉起该 daemon，
  并同源代理 Web UI —— 应用内称为 **内置 transmission 下载器**，也支持连接用户自己填写的 Transmission RPC。
- **Transmission Web Control**：`vendor/transmission-web-control/` 内置中文 Web UI（v1.6.1，MIT），
  用于「下载器 → 完整界面」。官方 Transmission Web UI 3.00 没有语言机制（整页英文），4.x 官方版也无内置中文，
  因此优先使用该中文前端，缺失时回退官方包。
- **FFmpeg / ffprobe**：`vendor/ffmpeg/`（Jellyfin 定制构建，GPL-2.0+，含 x264/x265），用于转码、抽帧与缩略图；
  分发时按 GPL 提供对应源码获取方式。
- **llama.cpp**：`vendor/llama/` 的 `llama-server` / `llama-tts`，用于本地 GGUF 模型推理。
- 其它随包资源：`vendor/geo/` 的地名库、`vendor/voices/` 的内置参考音色。

完整版本与许可口径见 `docs/06-产品与运维.md` 的「第三方上游与许可清单」。

### 本地推理模型

以下模型全部在用户本机离线推理，位于 `vendor/models/`，随安装包分发（不入库）；
版权归各自作者所有，按各自许可证使用：

| 模型 / 目录 | 用途 | 运行时 |
| --- | --- | --- |
| `faces/faceLandMark` | 人脸检测与 106 点关键点、人脸对齐 | ONNX Runtime |
| `faces/edgeface` | 512 维人脸特征向量（聚类 / 检索） | ONNX Runtime |
| `places365`（ResNet50） | 365 类场景分类 | ONNX Runtime |
| `clip`（视觉塔 + 文本嵌入） | 语义检索、场景打分与图像特征 | ONNX Runtime |
| `ppocrv6`（det / cls / rec） | 图片文字识别 | ONNX Runtime |
| `activity`（零样本视觉编码器 + 候选标签文本嵌入） | 活动 / 事件识别 | ONNX Runtime |
| `mt`（Qwen3-1.7B GGUF） | 本地短文本翻译 | llama.cpp `llama-server` |
| `qwen3-tts`（Qwen3-TTS-12Hz-1.7B GGUF） | 语音合成（配合内置音色） | llama.cpp `llama-tts` |

## 状态

主干功能已成型：13 个应用开放（`ai` 入口保留未开放）、6 端界面、16 个服务端域、458 条 API 路径，契约生成链与定向验收门禁保持全绿。当前迭代重点与待办见 `docs/09-任务清单.md`、`docs/10-DoD.md`。

冷启动 → `/health` 约 1.2 s；`flutter analyze lib` 0 error，服务端 `tsc` / ESLint / 生成物一致性 / 迁移清单 / i18n / 文件监控 / 影视等定向验收通过。

---

<sub><b>检索关键词</b>：Windows NAS · WindowsNas · NAS 系统 · NAS OS · 自托管 NAS · 家庭 NAS · personal NAS · Flutter NAS · Rust NAS · Rust 服务端 · 本地 AI NAS · AI 相册 · 人脸识别 · 人脸聚类 · 场景识别 · OCR 图片文字识别 · CLIP 语义检索 · 以图搜图 · 语音合成 TTS · AI 播客 · ONNX Runtime · llama.cpp · 私有 AI NAS</sub>
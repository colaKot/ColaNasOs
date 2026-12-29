# 服务端内核（Rust）

> **v2.0.0 起，服务端内核是纯 Rust 实现（`Rust/` Cargo workspace，14 个 crate），运行在单进程 `colanas-server` 中。** 旧 TS 内核（`kernel/` + `src/modules/` + `sidecars/`）仅保留作差异对照与本地回退，不进入安装包。
> 历史细节见仓库 `docs/02-服务端内核.md` 与 `docs/design/服务端Rust整体重构-计划书.md`。

## 从 TS/Electron 到 Rust：架构迁移

| 旧实现（1.15.x 及以前） | **Rust 2.0.0** |
| --- | --- |
| Electron `utilityProcess` 运行 Fastify 内核 | **`colanas-server`：axum + tokio 单进程** |
| `better-sqlite3` + Kysely（同步调用阻塞事件循环） | **`colanas-db`：SQLite 单写者 actor + 读连接池 + 版本化迁移** |
| `ai-infer` / `photo-ai` ONNX sidecar | **`colanas-ai`：`ort` 动态加载 ORT 1.20 DLL，同进程推理** |
| `media` / `indexer` Node sidecar | **`colanas-media` / `colanas-indexer`：Rust 直接编排 FFmpeg、文件监控与索引** |
| Node / Python 模型下载脚本 | **`colanas-llm`：纯 Rust 流式下载 + 校验 + 断点续传** |
| Electron 主进程负责托盘 / 单实例 / 更新 | **`colanas-shell`：`tray-icon` + `winit` 纯 Rust 托盘壳 + `colanas-update`** |
| `node` / `app.asar` 随安装包分发 | **完全移除**；`colanas.exe` 纯 Rust CLI 替代 JS CLI |

## 14 个 crate 的职责

| crate | 职责 |
| --- | --- |
| `colanas-server` | 二进制入口；解析配置 → 初始化 DB / 队列 / 域路由 → 启动 axum 服务（`serve`） |
| `colanas-shell` | Windows 托盘外壳（`ColaNasOs_Rust.exe`）：单实例、托盘、开机自启、内核守护、更新器安装 / 回滚 |
| `colanas-cli` | 产品 CLI（`resources/cli/colanas.exe`）：内容查询、相册检索、AI 接入、开发 / 测试命令 |
| `colanas-core` | 配置、数据目录、日志、错误模型、通用工具与状态 |
| `colanas-db` | SQLite 单写者 actor、连接池、迁移执行器、事务封装 |
| `colanas-http` | axum 路由装配、鉴权 / CORS / IP 黑名单中间件、静态 Web 托管、TLS / HTTPS |
| `colanas-contract` | 冻结 OpenAPI 契约（483 路径 / 517 操作 / 604 schema）与请求 / 响应校验 |
| `colanas-domains` | 16 个业务域：`auth / blog / discover / files / integrations / media / music / offline-download / photo / pt / rss / sync / system / transfer / video / videoPlayer` |
| `colanas-ai` | 人脸 / 场景 / CLIP / OCR / 活动识别 ONNX 推理，动态加载 `onnxruntime.dll` |
| `colanas-media` | FFmpeg 探针、缩略图、抽帧、HLS fMP4 续转、字幕与媒体任务 |
| `colanas-indexer` | 文件监控、相册 / 影视 / 音乐库增量索引、同步扫描 |
| `colanas-llm` | llama.cpp 推理接入、翻译 / TTS 模型下载与管理（纯 Rust） |
| `colanas-update` | 版本目录 `D<NNN>`、manifest 校验、签名验证、原子切换与回滚、本地更新目录 |
| `colanas-sys` | 系统监控（CPU / 内存 / 磁盘 / GPU 探测）、进程信息与平台能力 |

## 启动顺序

```
colanas-server serve
  ├─ 解析 COLANAS_DATA_DIR / PORT / 配置
  ├─ 初始化日志与数据目录（%APPDATA%\colanas_os_server_rust）
  ├─ 打开 SQLite（WAL）+ 读池 + 执行版本化迁移
  ├─ 装配 axum 路由（colanas-http + colanas-domains 注册）
  ├─ 播种 / 校验当前版本目录（versions/D<NNN> + current.json）
  ├─ 启动持久化任务队列与后台任务（索引 / 转码 / 同步 / 下载）
  └─ 绑定 HTTP 端口（默认 7788）→ GET /health
```

托盘壳 `colanas-shell` 先完成单实例判定与托盘初始化，再拉起 `colanas-server`；内核退出后由壳按策略重启，日志落到数据目录 `logs/kernel.log` / `logs/shell.log`。

## 数据层

| 方面 | 做法 |
| --- | --- |
| 引擎 | SQLite（WAL），131 张表；Rust `colanas-db` 管理 |
| 写入模型 | **单写者 actor**：所有写请求进队列串行执行，避免 SQLite 锁争用 |
| 读模型 | 多连接读池，后台扫描 / 查询不阻塞写入与 HTTP 请求 |
| 迁移 | 版本化迁移，启动自动前滚；迁移前自动生成 DB 快照 |
| 向量 | `sqlite-vec` ANN 索引（人脸 / 语义检索） |
| 事务 | 短事务；事务内禁止文件 / 网络 IO；大事务拆批 |
| 大目录 / 批量 | 批量 `IN` 分片、日志倒读真分页、同步 ScopeRules 预编译与目录剪枝 |

索引、缩略图、AI 结果都可重建；**用户文件与元数据不可重建**。

## 任务队列与事件

- **SQLite 持久化队列**：优先级、限流、暂停、进度上报、重试、撤销、去重；不依赖 Redis。
- **后台任务**：扫描 / 索引、缩略图、AI 识别与聚类、HLS 转码、同步、RSS / 下载、备份、更新检查。
- **事件流**：WebSocket / SSE 推送任务进度、扫描状态、下载状态与转码会话状态；客户端据此刷新 UI。
- **看门狗与健康**：内核心跳、托盘壳重启策略；`GET /health` 存活、`GET /ready` 就绪（含后台任务状态）。

## 鉴权与权限

- **JWT**：密钥持久化落盘（`<dataDir>/jwt.secret`），优先级 `COLANAS_JWT_SECRET` > 文件 > 首次生成；重启不踢客户端。
- **权限域（scope）**：如 `photo:read`、`video:write`、`transfer:write`，子账号按需分配，鉴权层统一校验。
- **路径安全**：所有路径相对文件根，`..` 越界一律 400；上传分片与 Range 下载有大小 / 分片 / 越界校验。
- **IP 黑名单**：精确 IP 与 IPv4 CIDR，在鉴权前生效。
- **2FA**：TOTP（RFC 6238），敏感值加密存储，明文只在开启时展示一次。
- **自动登录**：客户端记住密码，token 过期后换发。

## 契约与差异对照

- `contracts/openapi.json` 与 `Rust/parity/openapi.v1.15.0.json` 冻结契约：**483 路径 / 517 操作 / 604 schema**。
- `tool/parity/kernel-diff.js`：**2265 条** TS oracle ↔ Rust 逐接口差异对照用例，覆盖状态码、头与 JSON 归一化比较。
- `node tool/verify-rust.js`：Rust 门禁，串起 parity 冻结检查、`cargo fmt --check`、`clippy -D warnings`、`cargo test`、`kernel-diff` 与更新端到端。
- `contracts/locales.json` 随版本目录一起发布；`GET /openapi.json` 原样输出冻结契约。

## AI 与媒体（进程内）

| 能力 | Rust 实现 |
| --- | --- |
| 视觉推理 | `colanas-ai` 通过 `ort 2.0.0-rc.15` 动态加载随包 `onnxruntime.dll`（ORT **1.20**），默认 CPU，可选 DirectML；模型随安装包（`resources/models`） |
| 翻译 / TTS | `colanas-llm` 纯 Rust 流式下载约 1.4 GB 权重（Range 续传 + 校验 + zip 解压）；llama.cpp 推理 |
| 媒体 | `colanas-media` 直接驱动随包 FFmpeg：探测、缩略图、抽帧、HLS fMP4 续转、字幕 |
| 索引与同步 | `colanas-indexer` 文件监控、增量扫描、ScopeRules 预编译、目录剪枝、大目录同步超时保护 |
| 下载器 | 随包内置 transmission-daemon 与同源 Web UI 代理；Rust 侧管理进程与 RPC |
| CLI / AI 接入 | `colanas-cli` 纯 Rust CLI（`resources/cli/colanas.exe`），不再分发 JS CLI / Node |

> ⚠️ `onnxruntime.dll` 版本必须保持 **1.20**：与旧版 onnxruntime-node 对齐，避免量化算子精度漂移；不要跟随 `ort` 默认下载更新版本。

## 资源、代理与日志

- 数据目录：`%APPDATA%\colanas_os_server_rust`（可用 `COLANAS_DATA_DIR` 覆盖）；旧 TS 回退目录为 `%APPDATA%\colanas_os_server`。
- 版本目录：`<dataDir>/versions/D<NNN>` + `current.json`；内核可执行文件位于 `kernel/colanas-server_Rust.exe`。
- 出站代理：系统设置统一管理；刮削、模型下载、外链请求走同一代理层并记录日志。
- 敏感值：2FA 密钥等加密存储；日志对 token 脱敏。
- 监控：`GET /api/v1/system/monitor`（CPU / 内存 / 磁盘 / 负载 / 运行时长）、`GET /api/v1/system/processes`。

## 旧 TS 回退说明

旧实现保留在 `kernel/`、`src/modules/`、`sidecars/`、`electron/`，仅用于：

1. `tool/parity/kernel-diff.js` 的 TS oracle 对照；
2. 本地 `COLANAS_KERNEL=ts` 回退调试（数据目录 `colanas_os_server`，旧端口语义）；
3. 历史文档与问题定位。

**正式 2.0.0 安装包、`npm run dist` / `dist:signed`、`release.js` 与更新清单只包含 Rust 服务端，不再发布旧 TS/Electron exe。**

## 相关页面

- [架构总览](Architecture)
- [运维手册](Operations) —— 数据目录、备份、故障排查
- [本地 AI 与模型](Local-AI)
- [契约与 API](Contracts-API)
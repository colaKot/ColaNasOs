# ColaNasOs Wiki

> 在一台 Windows 主机上自托管的 NAS OS：相册、影视、音乐、文件、下载、同步与本地 AI 收进同一个服务端；桌面 / 手机 / Web / Android TV / Apple TV / 鸿蒙共用一套 Flutter 界面。数据只留在本机。

**当前版本：[v1.10.0](https://github.com/colaKot/ColaNasOs/releases/tag/v1.10.0)**（[GitCode 国内镜像](https://gitcode.com/cocacola23/ColaNasOs/releases/tag/v1.10.0)）　·　[官网](https://cola.gexuan.net/)　·　[源码](https://github.com/colaKot/ColaNasOs)　·　许可 GPL-3.0

---

## 这是什么

ColaNasOs 把「一台常开的 Windows 电脑」变成一台 NAS：

- **服务端** = Electron 外壳 + `utilityProcess` 内核 + 一堆 sidecar。Fastify + SQLite 直接读写本机目录，不依赖云账号，也不需要额外的数据库服务或 Docker。
- **客户端** = 一份 Flutter 代码，覆盖 Windows 桌面 / 手机 / Web / Android TV / Apple TV / 鸿蒙六端（Apple TV 用原生壳承载，鸿蒙保留独立工程骨架）；导航、权限域、页面栈完全一致。
- **数据不出本机**：人脸、场景、语义检索、OCR、翻译、TTS 全部由 ONNX Runtime / llama.cpp 在本机推理，图片不上传。

## 快速开始

1. 下载并安装 **服务端**（`ColaNasOs-Server-1.10.0-Setup.exe`）→ 装完右下角只有一个托盘图标。
2. 在「设置」里登记**相册库 / 影视库 / 音乐库**（都是「文件」根下的子目录）。
3. 想在别的电脑上用，装 **客户端**（Windows / Android / Android TV 各一个包），填服务端地址登录。

→ 详见 [快速开始](Getting-Started)

## 最新变化（v1.10.0）

- **相册「人物」入口前移**：从 AI 分类提到顶部「照片」分组，位于足迹地图与收藏之间。
- **语音合成不再被静音糊弄**：Vulkan 后端坏掉时退出码仍是 0、wav 里却是饱和噪声。现在默认不向合成进程暴露 Vulkan 设备，并在合成后校验 wav 的直流偏置与满幅占比；坏音频按失败降级 CPU 重试。要恢复 GPU 合成需显式 `COLANAS_TTS_VULKAN=1`。
- **局域网原码直推**：手机与 NAS 同局域网时影视自动原码（含 HDR / 杜比）；实测到 NAS ≥10 MB/s 才直推，测不到速度退回网段判定，不达标时把实测数字说出来。
- **图片说明流水线**：外部 VLM 说明通过 SMB 交接到主 PC 生成，源页可导入，库创建 / 根目录变更时自动重建清单，支持 md5 回填导出；短中文词检索也能匹配标签与活动。
- **下载器与影视**：下载器新增「设置」二级菜单（上传端口、自动端口映射）；影视全屏返回逐级退出、横屏不再重建外壳，库管理卡片名称单行，竖屏预览卡缩半。
- **其它**：播客合成兜底、字幕自动补、事件台账分页、发现页任务只显示自己的下载、补齐 72 条缺翻译的键、RSS 添加源弹窗宽度下限、安装目录改 ASCII。
- **升级说明**：服务端本版基线 **1.9.0**，变化 31 个文件、增量约 1.57 MB；但托盘图标改用 32px 品牌图，改动编在 `app.asar` 里，增量包换不掉，要拿到它请装一次全量包。PC / 安卓客户端需重新安装本次产物。本版未构建相册独立端与鸿蒙包；1.8.0 的相册包、1.7.0 的鸿蒙包仍可用。

## Wiki 导航

| 页面 | 内容 |
| --- | --- |
| [快速开始](Getting-Started) | 安装、连服务端、首次配置 |
| [架构总览](Architecture) | 进程模型、技术栈、目录结构 |
| [服务端内核](Server-Kernel) | 模块注册、迁移、任务队列、鉴权、Sidecar |
| [客户端](Client) | 多端一套代码、目录、播放器要点（含相册独立端） |
| [契约与 API](Contracts-API) | 单一真源、代码生成链、错误契约、文件传输协议 |
| [功能模块](Modules) | 14 个注册 / 13 个开放的应用，16 个服务端域分别做什么 |
| [本地 AI 与模型](Local-AI) | 人脸、场景、语义检索、OCR、翻译、TTS |
| [开发指南](Development) | 环境、常用命令、工程红线 |
| [发版与交付](Release) | 版本号、打包、产物验收 |
| [运维手册](Operations) | 数据目录、健康检查、备份、更新回滚、安全基线 |
| [常见问题](FAQ) | 用户侧与运维侧的故障排查 |
| [路线图与状态](Roadmap) | 当前进度、阶段划分、DoD |
| [贡献与许可](Contributing) | 怎么参与、PR 规范、第三方组件许可 |

## 一分钟看懂架构

```
┌──────────────────────────────────────────────────────────┐
│ Electron 外壳：安装 / 单实例 / 托盘 / 更新器 / 自动启动      │
├──────────────────────────────────────────────────────────┤
│ Kernel 内核（TypeScript）                                │
│ ModuleRegistry │ Router(Fastify) │ Auth │ Db+Migration    │
│ TaskQueue │ EventBus │ ContractRegistry │ SidecarSupervisor│
├──────────────────────────────────────────────────────────┤
│ Domain Modules（src/modules/<domain>，目录即模块）          │
│ photo │ video │ music │ files │ discover │ sync │ blog …   │
├──────────────────────────────────────────────────────────┤
│ Sidecars（独立进程，NDJSON over named pipe）               │
│ ai-infer(ONNX) │ media(ffmpeg) │ indexer │ photo-ai │ mcp  │
├──────────────────────────────────────────────────────────┤
│ Flutter 单栈客户端（桌面 / 手机 / Web / TV / 鸿蒙 / 相册独立端）│
│ packages/nas_core · nas_ui · nas_media                    │
├──────────────────────────────────────────────────────────┤
│ 存储：SQLite(better-sqlite3) + sqlite-vec  +  本机文件系统   │
└──────────────────────────────────────────────────────────┘
```

三条主线：**内核只做通用能力**（认证、权限、DB、迁移、队列、事件、i18n、契约、进程守护）；
**域功能一律进域模块**；**重活一律下放 sidecar**。

## 仓库里的文档

Wiki 是给「想用、想改、想知道为什么」的人看的。仓库 `docs/` 里是更底层的施工与设计文档：

| 文档 | 内容 |
| --- | --- |
| `docs/00-索引.md` | 总索引与版本历史 |
| `docs/01-架构总览.md` | 架构蓝图（唯一施工依据） |
| `docs/02-服务端内核.md` | 内核、模块、数据层、Sidecar、队列规范 |
| `docs/03-契约与接口.md` | 契约单一真源、生成链、REST 规范 |
| `docs/04-客户端.md` | 客户端方案与设计系统 |
| `docs/05-工程与交付.md` | 阶段任务卡、工程红线、CI 门禁 |
| `docs/06-产品与运维.md` | 部署形态、术语表、第三方许可清单 |
| `docs/09-任务清单.md` / `docs/10-DoD.md` | 待办与完成定义 |
| `docs/api/api-reference.md` | 458 条路径 / 489 个操作的完整参考 |
| `docs/user/用户手册.md` / `docs/ops/运维手册.md` | 用户与运维视角的精简版 |

> 本 Wiki 的源文件在仓库 `docs/wiki/` 下，改完用 `node tool/sync-wiki.js` 推送。

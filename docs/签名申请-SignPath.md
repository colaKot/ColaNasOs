# SignPath Foundation 免费签名申请材料

> 申请入口：<https://signpath.org/apply>　条件原文：<https://signpath.org/terms.html>
> 本文件把「表单项该填什么」「提交前仓库要补什么」「通过后代码怎么接」全部写成可直接执行的形式。
>
> **状态：2026-12-09 已提交**（表单返回 `Form submitted — Thank you, we'll be in touch soon.`，
> 联系人 cola kot / gexuan25587316@gmail.com，Build System 选的是 `GitHub Actions`）。
> 后续等 SignPath 回信；回信前不要重复提交，重复提交会被当垃圾件。

> ⚠️ 提交过程中的坑（下次改材料重交会再遇到）：这张 HubSpot 表单挂了 **reCAPTCHA v3**，
> 而 `www.google.com` 在国内直连不通 —— 表单一按 Submit 就永远停在「Form is submitting」，
> 或者报「Please complete all required fields」。必须让 Chrome 走代理：
> `chrome.exe --proxy-server=http://127.0.0.1:21578`（Clash Verge 的混合端口），
> reCAPTCHA 才能出 token。另外四个自定义下拉必须**逐个**用「聚焦 + ArrowDown 打开 + 点列表项」，
> 直接给隐藏 input 赋值不算数（React 状态没变，提交时被判为空）。

## 0. 先说结论（诚实版）

**必要条件基本齐，但「声誉」这一项是我们最可能被卡住的地方。**

SignPath 的条款里写着：对「可能被下载并执行」的程序，他们**要求一定的可验证声誉**，并且明确保留了
「有权拒绝、没有申诉机制」的权利（见 terms.html「Common misunderstandings」）。我们现在的公开数据是：

| 指标 | 现值 |
| --- | --- |
| GitHub Star | 2 |
| Fork | 1 |
| Release 累计下载（12 个 Release 合计） | 305 次 |
| 仓库创建时间 | 2026-11-03（约 1 个月前） |

这不是「不符合条件」，是「审核员很难判断有没有人用」。所以有两条路：

1. **现在就交**：材料齐全、成本为零，最坏结果是收到一封拒绝信；被拒不影响以后重新申请。
2. **先攒 2–4 周声誉再交**：让下载量与 Star 上一个量级（比如累计 1000+ 下载、20+ Star）、官网有下载页和文档，
   通过率明显更高。

我的建议：**先按第 1 条交一次**（零成本试一次），同时按第 2 条继续积累。真被拒了，等数据起来再交第二次。

## 1. 硬性条件逐条核对

| 条款 | 要求 | 我们的状态 |
| --- | --- | --- |
| No malware | 不含恶意/流氓软件 | ✅ 自托管、无遥测 |
| OSS License | OSI 认可许可，且**不得有商业双授权** | ✅ `LICENSE` = GPL-3.0，全功能开源，无商业版 |
| No proprietary code | 不得含专有闭源组件 | ✅ 自家代码全开源；Electron / transmission / ONNX Runtime / llama.cpp / 模型是上游 OSS，按 GPL-3.0 §1 属 System Libraries |
| Maintained | 活跃维护 | ✅ 每天在提交 |
| Released | 已经以「要签名的形式」发布过 | ✅ GitHub Release `v1.10.0`（13 个附件）、`v1.9.0` 均为正式 release |
| Documented | 下载页/商店页有功能说明 | ✅ README 全量说明 + 官网 <https://cola.gexuan.net/> |
| 构建可验证 | 必须由其可信构建系统（GitHub Actions）从本仓库构建 | ✅ `.github/workflows/ci.yml` 的 `package` job 在 `windows-latest` 上 `npm run dist:lite` + `installer.check`；新增 `signpath-sign.yml` 专门做签名链路 |
| 签名策略页 | 主页/下载页出现「Code signing policy」字样、固定句式、团队角色、隐私策略 | ✅ 已加 `CODE_SIGNING.md` + README「Code signing policy」小节 |
| 角色分工 | Authors / Reviewers / Approvers | ✅ 个人项目：@colaKot 兼任，每版人工批准 |
| MFA | 参加者全开 2FA | ⬜ 需你确认 GitHub 已开 2FA |
| 元数据约束 | 被签文件 product name = 项目名、version 各构建一致 | ⚠️ 我们的 ProductName 是「ColaNasOs 服务端」/「ColaNasOs 客户端」，需在 SignPath 的 Artifact Configuration 元数据限制里按英文名 `ColaNasOs` 收敛，申请里要先说明这一点 |

## 2. 表单逐字段答案（可直接复制）

只差 **First Name / Last Name / Email** 三项要你给，其余都已填好。

| 字段 | 建议填写 |
| --- | --- |
| Project Name | `ColaNasOs` |
| Repository URL | `https://github.com/colaKot/ColaNasOs` |
| Homepage URL | `https://cola.gexuan.net/` |
| Download URL | `https://cola.gexuan.net/#download`（页面底部已有「Code signing policy」块，2026-12-09 上线） |
| Privacy Policy URL | `https://github.com/colaKot/ColaNasOs/blob/main/CODE_SIGNING.md#隐私--privacy` |
| Wikipedia URL | 留空 |
| Tagline | `Self-hosted Windows NAS OS: photos, movies, music, files, downloads, sync and on-device AI in one Flutter app.` |
| Category | `Productivity` |
| Description | 见下方长文本 |
| Reputation | 见下方声誉说明 |
| Maintainer Type | `Individual maintainer(s)` |
| Build System | `GitHub Actions` |
| Company Name | 留空 |
| Primary Discovery Channel | `AI / LLM tools`（如果你是从别处知道的，按实际改） |
| 勾选项 | 第一个（同意 Code of Conduct、理解证书以 SignPath Foundation 名义签发）**必须勾**；GDPR 存储同意**必须勾**；营销邮件**建议不勾** |

**Description（英文，粘贴用）**

```text
ColaNasOs is a self-hosted NAS operating system for a single Windows host. It bundles photo
management with on-device AI (face detection and clustering, scene classification, OCR, CLIP
semantic search, TTS), a movie/series library with metadata scraping, a music player, file
management, an embedded BitTorrent client, folder sync, and a Flutter UI shared across desktop,
mobile, web, Android TV and HarmonyOS. The kernel is Electron + Fastify + SQLite and reads the
user's own folders directly; there is no cloud account and no telemetry. The project is GPL-3.0
with no commercial edition.
```

**Reputation（英文，粘贴用）**

```text
Public GitHub repository, GPL-3.0, actively developed since 2026-11 (daily commits).
12 published GitHub releases; the latest formal release v1.10.0 ships a Windows server
installer, a Windows client installer, a portable zip and Android APKs, with 305 total asset
downloads across releases. Official site: https://cola.gexuan.net/ . Windows-only self-hosted
NAS is a small niche, so the user base is still small and growing; mirrors are published on
GitCode (gitcode.com/cocacola23/ColaNasOs) as well.
```

## 3. 提交前还要补的小事（当前进度）

1. **GitHub 开 2FA** —— 条款硬要求，只有你能做。
2. ✅ **官网下载页带固定句式** —— 2026-12-09 已改 `site/index.html` 并部署到 `cola.gexuan.net`（备份
   `/srv/cola/www/index.html.bak-20261209-1801`），页面底部新增「代码签名 / Code signing policy」块。
3. ✅ **Release 正文自动带同一句** —— `make_release_notes.py` 末尾已固定追加，以后每版正文都会有，不用手写。

## 4. 通过之后要做的技术接入（我来做）

1. 在 SignPath 里建 Project + Signing Policy（slug 一般是 `release-signing`），装
   [SignPath GitHub App](https://github.com/apps/signpath) 并授权本仓库。
2. 建两个 Artifact Configuration：
   - `server-setup`：根节点 `<file>`（或 `<zip-file>`，取决于上传时是否 `archive: false`），
     对 `<pe-file>` 校验 `ProductName = ColaNasOs`、`ProductVersion = <参数>`；
   - `client-setup`：同上，对应客户端安装包。
3. 仓库里配 6 个变量/密钥（名单已写在 `signpath-sign.yml` 头部注释），工作流就会自动生效；
   四个 `vars` 没配时该工作流整体跳过，不会把每次发版搞红。
4. 每次发版：CI 出未签名安装包 → 提交签名请求 → 你在 SignPath 界面点「批准」→ 签名后的 exe 自动回填到 Release。
   **每版都要人工点一次，这条绕不过去。**
5. 完整包（含 `vendor/models` 本地 AI 模型，约 578 MB）**不进签名链路**：CI 没有模型、体积也超限，
   它继续走自签 `CN=ColaNasOs`；也就是说安装完整包的用户看到的发布者仍是我们自己的名字，
   只有精简包（`-lite-setup.exe`）会是 `SignPath Foundation`。
   要连完整包一起变成「已知发布者」，只能走付费 OV 证书或 Microsoft Store。

## 5. 不花钱的其它两条路

| 方案 | 花费 | 代价 |
| --- | --- | --- |
| **Microsoft Store（MSIX）** | 0（个人开发者账号一次性约 ¥ 60–120，国内可申请） | 微软替你签名，但要走商店上架、沙箱限制多，NAS 这种「读写本机任意目录 + 常驻服务 + 托盘」的应用很难过商店审核 |
| **Azure Trusted Signing**（原 Trusted Signing） | 约 $9.9/月 | 不是免费；个人身份需 3 年企业/身份验证记录，国内主体基本卡住 |
| **继续自签 + 分发 `.cer`** | 0 | 每个用户要手动导入信任，等于没解决 |

所以现实选项就是：**SignPath（免费但看声誉）+ 等**，或者**接受自签**。

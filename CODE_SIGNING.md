# Code signing policy / 代码签名策略

> **Free code signing provided by [SignPath.io](https://about.signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).**
> 免费代码签名由 [SignPath.io](https://about.signpath.io/) 提供，证书由 [SignPath Foundation](https://signpath.org/) 签发。

**当前状态 / Status**：已向 SignPath Foundation 提交申请（审核中）。获批前，Windows 安装包使用项目自签证书
（`CN=ColaNasOs`），只有在导入 `colanas-codesign.cer` 并信任后才会显示发布者名称。
获批后，Release 页面上的 Windows 安装包一律由 SignPath 签名，签名主体为 `SignPath Foundation`。

## 哪些文件会被签名

| 产物 | 是否签名 | 说明 |
| --- | --- | --- |
| `ColaNasOs-Server-<ver>-Setup.exe` | 是 | 服务端安装包（Electron 外壳 + 内核 + Web） |
| `ColaNasOs-Client-<ver>-Setup.exe` | 是 | PC 客户端安装包（Flutter Windows 桌面端） |
| `ColaNasOs-Client-<ver>-windows-x64.zip` 内的 `colanas_os.exe` | 是 | 便携包里的主程序 |
| `ColaNasOs-Client-<ver>-android-arm64.apk` | 否 | Android 由 APK 签名机制负责，不使用 Authenticode |
| 第三方运行时（Electron、transmission-daemon、ONNX Runtime、llama.cpp、模型文件） | 否 | 上游二进制，按 GPL-3.0 第 1 条属 System Libraries，随包分发但不由本项目签名 |

所有签名构建都由本仓库的 GitHub Actions 工作流（`.github/workflows/signpath-sign.yml`）从本仓库源码构建产出，
不签名任何在本仓库之外编译的二进制。

## 团队角色 / Team roles

本项目为个人维护的开源项目，作者同时承担审查与批准职责；每个签名请求都需要人工批准。

- **Committers and reviewers**（可写入代码、审查所有 PR）：
  [仓库成员](https://github.com/colaKot/ColaNasOs/graphs/contributors) — 目前为 [@colaKot](https://github.com/colaKot)
- **Approvers**（每个签名请求的人工批准人）：
  [仓库所有者](https://github.com/colaKot) — [@colaKot](https://github.com/colaKot)

所有参与签名的人员对 SignPath 与源码仓库均启用双因素认证（MFA）。

## 隐私 / Privacy

本项目为自托管软件，不包含遥测、统计或崩溃上报。

**This program will not transfer any information to other networked systems unless specifically requested by the user
or the person installing or operating it.**

以下功能只有在用户主动配置或触发时才会联网，数据只去用户指定的地址：

- 元数据刮削（TMDB / 豆瓣）、字幕与海报下载：只在用户启用对应资料库时请求，可关闭；
- 客户端「检查更新」：只请求用户自己填写的服务端地址或本项目 Release 清单；
- 外部 VLM 图片说明：只在用户配置了外部服务地址后使用；
- 内置下载器（transmission）：由用户自行添加种子 / 磁力链。

安装包不做任何静默系统改动：写注册表仅限卸载项与「开机自启」开关，均可在设置中关闭；卸载程序随安装包提供。

## 如何验证签名 / Verification

```powershell
# Windows（推荐 pwsh；5.1 偶发加载 Security 模块失败会返回空状态）
Get-AuthenticodeSignature .\ColaNasOs-Server-1.10.9-Setup.exe | Format-List Status, SignerCertificate

# 或
signtool verify /pa /v .\ColaNasOs-Server-1.10.9-Setup.exe
```

- 由 SignPath 签名后：`Status` 为 `Valid`，签名主体为 `CN=SignPath Foundation`。
- 自签阶段：`Status` 为 `Valid`，签名主体为 `CN=ColaNasOs`，需要先导入随包发布的 `.cer` 到
  「受信任的根证书颁发机构」。
- 每个 Release 的 `latest.yml` / `update.json` 里记录了产物的 sha512 / sha256，可核对文件未被替换。

## 构建可复现性 / Reproducible builds

签名产物的构建链路完全在仓库内可见：`package.json` 的 `dist` / `dist:lite` / `dist:client`、
`electron-builder.js`、`tool/build-client-installer.js`、`.github/workflows/ci.yml`（`package` job）
与 `.github/workflows/signpath-sign.yml`。CI 在 GitHub 托管的 `windows-latest` 上执行
`npm run dist:lite` + `npm run installer.check`，未签名的中间产物先上传为 workflow artifact，再提交签名请求。

CI 产出的是**精简包**（不含 `vendor/models`，模型文件不入库、由用户自行下载），完整包（含本地 AI 模型）
需要在有模型的构建机上用 `dist.bat` 生成，由于包含大量上游二进制，不作为签名对象。

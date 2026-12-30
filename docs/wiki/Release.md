# 发版与交付

> 一轮发版的完整动作。细节见仓库 `docs/05-工程与交付.md` §33。

## 版本号

语义化 `MAJOR.MINOR.PATCH`。**patch = 0 是正式版，patch > 0 是预览版**（例如正式 `1.12.0` 之后的预览为 `1.12.1`、`1.12.2`）；GitHub 只接 `X.Y.0`。当前公开版 **v2.2.0**（Android versionCode 214）。

```bash
node tool/version.js --set=1.12.0   # 新增包一律先 --bump；升正式版用 --set
npm run sbom                        # ⚠️ 改完版本号必须跑，否则 sbom.check 会红
npm run version:check
```

它会一次同步：`package.json` / 四个 pubspec 的 `X.Y.Z+B`（build 号同时 +1）/ 鸿蒙 `versionCode` / `lib/core/app_version.dart`（客户端「关于」页显示的 `kAppVersion` / `kAppVersionCode`）。**单一真源是 `package.json.version`**，`app_version.dart` 由 `tool/version.js` 同步，勿手改。

正式大版本（`X.Y.0`）还要生成客户端「设置 → 关于 → 更新日志」条目（单一真源 `contracts/changelog.json`，仅正式版本）：

```bash
node tool/gen-changelog.js --bump   # 从上一个 vX.Y.0 之后的提交生成草稿，人工微调分类 / 标题 / 说明（每版 ≤ 300 字）
npm run changelog:gen               # 生成 changelog_data.g.dart
npm run changelog:check
```

产物目录 `D<NNN>` 单调递增；更新器按版本号选目录，回滚 = 指针切回上一目录。

## 打包（v2.0.0 起：服务端只发 Rust）

| 产物 | 命令 |
| --- | --- |
| Web（服务端内置界面） | `build-web.bat`（底层 `flutter build web --release --no-wasm-dry-run` + `tool/stamp-web.js`） |
| 服务端安装器（Rust） | `npm run dist:signed`（正式发版，Rust 托盘壳 + 内核 + 自定义 NSIS，签名并校验 Authenticode）；`npm run dist` 为未签名包 |
| PC 客户端 | `node tool/build-client-installer.js`（→ 安装版 + 便携 zip） |
| 安卓（手机 / 平板） | `flutter build apk --release --target-platform android-arm64`（构建后立即复制为 `ColaNasOs-Client-<ver>-android-arm64.apk`） |
| Android TV | `flutter build apk --release --target-platform android-arm64 --target lib/main_tv.dart --dart-define=COLANAS_TV=true`（复制为 `...-android-arm64-tv.apk`；`bool.fromEnvironment` 只认 `true`） |
| 相册独立端 | `flutter build apk --release --target-platform android-arm64 --target lib/main_photo.dart --android-project-arg=nasApp=photo`（复制为 `ColaNasOs-Photo-<ver>-android-arm64.apk`；applicationId `com.colanas.photo`） |

> 服务端发布链路约定（2026-12-29 转正）：`npm run dist` / `npm run dist:signed` / `tool/release/release.js` 只产出 Rust 服务端；旧 TS/Electron 源码保留作本地回退（`node tool/build-pack.js --legacy-ts`），**不再发布旧服务端 exe**。版本目录布局为 `kernel/colanas-server_Rust.exe + web/ + contracts/locales.json`。

产物统一落在 `dist_installer/`：

```
ColaNasOs-Server-<ver>-Setup.exe           服务端安装器（Rust 托盘壳 + 内核 + Web + FFmpeg / llama / transmission / 模型）
ColaNasOs-Client-<ver>-Setup.exe           桌面客户端安装版
ColaNasOs-Client-<ver>-windows-x64.zip     桌面客户端便携包
ColaNasOs-Client-<ver>-android-arm64.apk   手机 / 平板
ColaNasOs-Client-<ver>-android-arm64-tv.apk 电视 / 盒子
ColaNasOs-Photo-<ver>-android-arm64.apk    相册独立端（安卓）
ColaNasOs-Photo-<ver>-harmony-arm64.hap    相册独立端（鸿蒙，按需出包；v2.0.0 未构建）
```

**2.0.0 是跨大版本 / 跨架构版本**：服务端从 1.15.x 升级必须走全量安装包（`release.js --no-delta --min-shell=2.0.0` 生成清单），旧 Electron 外壳无法增量切到 Rust 托盘壳。

⚠️ 三份安卓包 `apk` / `apk_tv` / `apk_photo` 身份不同、**绝不互通**：客户端检查更新分别带 `build=phone|tv|photo`，服务端只回对应身份的包（本地调试可用 `COLANAS_LOCAL_PHOTO_APK_DIR` 指向相册包）。它们**体积可能一样**但 AOT 快照/applicationId 不同 —— 校验要用 `libapp.so` 的哈希与 manifest，不是看大小。

## 验收

### 结构校验

```bash
node tool/check/installer.js         # 安装器静态门禁 + 产物结构检查（Rust 包检查 kernel/ort/cli/无 Electron）
node tool/dist-signed.js --verify-only  # 校验 Rust 安装包 / 托盘壳 / 内核 Authenticode 签名与指纹
node tool/verify-rust.js             # Rust 门禁：parity / fmt / clippy / cargo test / kernel-diff
```

### 内容级验收（不能只看大小/哈希）

| 产物 | 看哪里 | 指纹 |
| --- | --- | --- |
| 服务端（Rust） | 安装包 / `dist_installer/win-unpacked/resources/rust/colanas-server_Rust.exe` + `resources/web/index.html` + `resources/contracts/locales.json`；无 `app.asar` / Node | Authenticode `Valid` 且指纹 `CN=ColaNasOs`；`resources/cli/colanas.exe` 存在 |
| PC 客户端 | `data/app.so`（exe 只有 ~196 KB 启动壳，Dart AOT 在这） | `github.com/colaKot/ColaNasOs`、`player.stall/` |
| APK | `lib/arm64-v8a/libapp.so` | 版本串（如 `2.0.0`）、页面地址；相册包再核对 applicationId `com.colanas.photo` |
| Web | `build/web/main.dart.js` | ASCII 指纹 |

⚠️ **中文串在 dart2js / AOT 产物里会被转义**，用中文 grep 验证恒为 0 —— 必须用 ASCII 指纹。

### 门禁

```bash
npm run verify:fast      # 发版前
npm run verify:full      # 发版全量
```

### SHA256

```bash
cd dist_installer && sha256sum *<ver>*
```

校验值要写进 release 说明与官网。

## 双平台 Release（v2.0.0 起 GitHub + GitCode）

```bash
git tag -a v2.0.0 -m "ColaNasOs 2.0.0"
git push gitcode main v2.0.0
git push origin main v2.0.0
```

**先推 tag 再建 Release**：顺序反了 GitCode 会把 Release 弄丢、GitHub 会降成 draft。

release 说明按主题分组（Rust 重构 / 新增 / 修复 / 升级说明 / 校验），资产挂当前产物（v2.0.0 共 6 个：Rust 服务端 + PC 安装版 / 便携包 + Android 手机 / Android TV / 相册独立端三份 APK；鸿蒙本版未构建）。双平台都要上传全部 6 个附件；服务端更新清单 `release/update.json`（`channel=stable`、`minShell=2.0.0`）最后上传并提交到仓库。

> 上传大文件（服务端 551 MB）：GitHub 用 `curl --http1.1` 直连 `uploads.github.com` 可达 3~5 MB/s；本机 21578 代理对大 POST 慢且会 SSL 中断，python urllib 走代理只有约 0.2 MB/s。GitCode 直连传 551 MB 约 9 分钟。上传后必须用 `GET /releases/{id}/assets` 核对 `state=uploaded` 与 size —— `starter` 状态的假附件下载会 404，要先 `DELETE /releases/assets/{id}` 再重传；上传脚本只按「名字 + size」判重、不看 `state`，容易误报「已存在」。release 对象里的 assets 数组有缓存，也不可信。

## 官网

官网源码在 `site/`，部署到 `cola.gexuan.net`（Nginx `root /srv/cola/www`）。

发版时要同步的内容：

1. 版本号（页面里所有 `1.12.x`）；
2. 下载表的**文件名、体积、链接**（新增产物就加一行）；
3. SHA256 清单；
4. 「已知限制 / 需要自行构建」这类描述（例如 Android TV 从「需自行构建」改成「已发布」）。

部署后用公网地址回读校验：文件 sha 必须与本地一致。

## 发布检查单

- [ ] `smoke:abi` 4/4
- [ ] 契约 diff 绿（`gen.check`）
- [ ] i18n 缺键 0
- [ ] 各端构建通过
- [ ] `installer.check` 全绿
- [ ] 内容级验收（ASCII 指纹）通过
- [ ] SHA256 已记录
- [ ] release 说明写好
- [ ] 官网同步并公网回读校验

## 相关页面

- [开发指南](Development)
- [运维手册](Operations) —— 更新与回滚
- [贡献与许可](Contributing)

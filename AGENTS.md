# ColaNasOs 项目约定（给 AI 助手与协作者）

> 本文件是长期约定，改动前先读；新约定按「一句话 + 为什么」补在对应小节。

## 1. 本地起服务端：默认用 `dev.bat`（不要再手敲 `npm run dev` / `npm start`）

```bat
dev.bat
```

- 开两个窗口：`tool/dev/watch-kernel.js`（`tsc --watch` + 自动重启内核，**7888**）+ `tool/dev/flutter-dev.js`（托管 `flutter run -d chrome --web-port 5173`，Dart 热重载）。
- 改服务端 1s 内自动重启，改 Flutter 保存即热重载，不需要反复 release 构建。
- `dev.bat` 会显式设置 `COLANAS_DEV_TOKEN=1` 与开发期 CORS；测试联调就用它。
- ⚠️ **服务端主实现为 Rust（2026-12-27，P6 / ADR-0010）**：`dev.bat` 里的 `watch-kernel.js`
  仍是旧 TS 内核（`COLANAS_KERNEL=ts` 回退链路）；Electron 过渡外壳与 `electron/kernel-host.ts`
  默认 `KERNEL_MODE=rust`（数据目录 `%APPDATA%\colanas_os_server`、端口 **7788**），
  只有显式 `COLANAS_KERNEL=ts` 才回退 TS 内核。
  **2026-12-30（2.0.3 起）已完成去过渡期 `_Rust` 命名**：安装包 `dist_installer\ColaNasOs-Server-<版本>-Setup.exe`、产品/快捷方式/卸载显示名 `ColaNasOs 服务端`、安装目录 `%LOCALAPPDATA%\Programs\ColaNasOsServer`、托盘壳 `ColaNasOs.exe`、内核 `colanas-server.exe`、数据目录 `%APPDATA%\colanas_os_server`、注册表/自启/互斥量 `ColaNasOs`；旧 `_Rust` 安装目录/注册表/快捷方式/自启由新安装器清理，旧版本目录里的 `colanas-server_Rust.exe` 仍可由 boot 识别回滚。旧 TS/Electron 服务端源码暂留仓库作回退（`node tool/build-pack.js --legacy-ts`），不发布。

### 1.2 Rust 服务端常用命令（主实现）

```bash
cd Rust && cargo build                    # debug 内核：Rust/target/debug/colanas-server.exe
node tool/verify-rust.js                  # Rust 门禁：parity 冻结 / fmt / clippy -D warnings / cargo test / kernel-diff
node tool/parity/kernel-diff.js --verbose # TS oracle ↔ Rust 逐接口对照（2237 条，mock 端口 45917）
npm run dist                           # Rust 服务端安装包（默认，产物 ColaNasOs-Server-<版本>-Setup.exe）
npm run dist:signed                    # 正式发版：自签 Rust 托盘壳 + 内核 + 自定义 NSIS 安装包并校验 Authenticode
npm run smoke:install:rust             # Rust 安装包静默安装 / 覆盖升级 / 回滚 / 卸载冒烟
COLANAS_KERNEL=ts npm run dev           # soak 期紧急回退到旧 TS 内核
```

- Rust workspace 在 `Rust/`（14 个 crate：`colanas-server`/`colanas-shell`/`colanas-cli`/`colanas-core`/`colanas-db`/`colanas-http`/`colanas-contract`/`colanas-domains`/`colanas-ai`/`colanas-media`/`colanas-indexer`/`colanas-llm`/`colanas-update`/`colanas-sys`）。
- `colanas-ai` 动态加载与旧侧车相同的 `onnxruntime.dll`（ORT 1.20，`ort 2.0.0-rc.15` `load-dynamic + api-20`），**不要**换成默认下载的 ORT 1.31，否则量化算子精度会漂移。
- 去 `_Rust` 改名已于 2026-12-30 随 2.0.3 完成（安装器显示名 / 安装目录 `ColaNasOsServer` / 二进制 `ColaNasOs.exe` + `colanas-server.exe` / 数据目录 `colanas_os_server` / 自启与互斥量 `ColaNasOs`）；旧 TS 回退源码（`kernel/`、`src/modules/`、`sidecars/`、`electron/`）仍保留在仓库，暂不删除。
- 迁移/架构现状文档：`docs/01-架构总览.md` §4.2、`docs/02-服务端内核.md` §5.0、`docs/03-契约与接口.md` §9.0、`docs/adr/0010-rust-server-cutover.md`。

### 1.1 「按 R」不用人敲（`tool/dev/flutter-dev.js`）

`flutter run` 的命令（`r`/`R`/`q`）只从**它自己的 stdin** 读，所以以前改完 `packages/**`
（`nas_core` / `nas_ui` 这类 path 依赖）必须人到窗口里敲 R，否则一直跑着上一次的构建 ——
表现成「前端还是旧的」。现在由 `flutter-dev.js` 接管 flutter 的 stdin：

- **自动**：监听 `packages/**` 与 `apps/colanas_os/pubspec.yaml`，变化后 1.2s 去抖自动发 `R`；
- **手动（给助手 / 脚本用）**：控制口 `http://127.0.0.1:5174`，只绑 loopback + 校验 token：

```bash
curl -s http://127.0.0.1:5174/status                   # 状态 / 已重启次数 / 最后原因
curl -s -X POST "http://127.0.0.1:5174/hot-restart?token=colanas-dev-ctl"   # 等价 R
curl -s -X POST "http://127.0.0.1:5174/hot-reload?token=colanas-dev-ctl"    # 等价 r
```

> 原理（读过 flutter_tools 源码，别改成猜的）：`TerminalHandler.setupTerminal()` 只要
> `stayResident` 就装 stdin 监听、**不检查 stdin 是不是终端**；`terminal.keystrokes`
> 直接读 `_stdio.stdin` 原始字节；`singleCharMode` 的 setter 里有
> `if (!_stdio.stdinHasTerminal) return;`，所以管道下不抛异常。
> ⇒ 写入 `R`（**不带换行**，它读原始字节）就是一次热重启。
>
> `apps/colanas_os/lib/**` 不在此监视范围：flutter 自己会热重载，多余的 R 会白丢状态。
>
> ⚠️ 包装器是**原样透传**参数的，命令行里 `run` 子命令不能省：
> 少了它会报 `Could not find an option named "--web-port"` 并以 64 退出，
> 窗口一闪而过、浏览器也不会开。排查这类「窗口没了」先看 `.devdata/flutter-dev.log`。

其它脚本的定位（**只需记住这三行，不要再手写它们的命令**）：

| 脚本            | 它做什么                                                                                                                                          | 什么时候用                                                                             |
| --------------- | ------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------- |
| `dev.bat`       | 双窗口：`tool/dev/watch-kernel.js` + `tool/dev/flutter-dev.js`（托管 flutter，带 5174 控制口）                                                    | **默认**：本地调试、联调、跑手工验收                                                   |
| `start.bat`     | `npm start` → Electron 外壳 + 内核（默认 Rust，端口 7789；`COLANAS_KERNEL=ts` 回退 TS 7788）；窗口直接加载 `http://127.0.0.1:<port>/`（不再是 `/health`）；TS 回退缺 `dist/kernel/index.js` 会先自动 `npm run build`；Rust 需先有 `Rust/target/{release,debug}` 内核 | 只在需要验证「桌面形态 / 生产配置（无 dev-token、无 CORS）」时用 |
| `build-web.bat` | `flutter build web --release --wasm --no-wasm-dry-run` → `apps/colanas_os/build/web`（dart2wasm + skwasm 与 JS 回退双构建）                                                                    | **只在交付 / 打包 / 验收**需要刷新 7788 的正式产物时用；`dev.bat` 在跑时**不要**跑它（冷构建 ~95s，开发循环靠 5173 热重载） |
| `pack.bat`      | `npm run pack` → `dist_installer/win-unpacked`，随后跑 `installer.check`                                                                          | 只需验证打包形态、做安装前自检时用                                                     |
| `dist.bat`      | `npm run dist` → `dist_installer/ColaNasOs-Server-<版本>-Setup.exe`（**Rust 服务端**：托盘 + 内核 + Web，含本地模型；2026-12-29 起默认且唯一发布链路），随后跑 `installer.check` | 交付服务端安装器时用；出包前先跑 `build-web.bat`，正式发版用 `npm run dist:signed` |
| （精简包）      | `npm run dist:lite` → `dist_installer/ColaNasOs-Server-<版本>-x64-lite-setup.exe`（Rust，不含 `vendor/models`）                            | 不需要本地 AI / 体积敏感时用                                                           |
| （PC 客户端）   | `build-pc.bat`（= `npm run dist:client`）→ `dist_installer/ColaNasOs-Client-<版本>-Setup.exe` + 同名便携 zip（Flutter Windows 桌面端）          | 客户端与服务端分开安装；客户端也能连局域网里的服务端                                   |
| （安卓客户端）  | `build-android.bat` → `dist_installer/ColaNasOs-Client-<版本>-android-arm64.apk`（Flutter Android 客户端）                                        | 出手机包时用；**安卓包是客户端**，连服务端                                              |
| （相册独立端）  | `build-photo.bat` → `dist_installer/ColaNasOs-Photo-<版本>-android-arm64.apk`（相册 App，applicationId `com.colanas.photo`，可与主客户端并存）        | 出相册包时用；与主客户端**同一工程同一版本**，只换 applicationId / 桌面名称 / 入口 `lib/main_photo.dart` |

**产物一律落在 `dist_installer/`，文件名带 `Server` / `Client` 前缀**：装完分不清装的是哪个是踩过的坑。

**每次出包前必须先 `node tool/version.js --bump`（= 产品版本末位 +1、各 app 构建号 +1）。**
不要复用同一个版本号重出包：服务端内核目录按 semver 生成（`D<major*10000+minor*100+patch>`），
重号会让新包落回同一个内核目录，装完仍跑旧内核却看不出差别。版本号不值钱，别省。
**相册独立端的更新走同一份 `update.json` 的 `client_android.assets.apk_photo`**：检查更新时客户端带
`build=photo`，服务端只回相册包 —— `apk`（主客户端手机）/ `apk_tv` / `apk_photo` 三份包身份不同，绝不互通。
客户端另有「开机自动启动」开关（托盘右键 + 设置 → 外观），落地为
`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`（值名 `ColaNasOs 客户端`）。

打包冒烟：`npm run smoke:packaged`（独立端口 7799 + 隔离数据目录，校验 health / Web 首页 / 未登录 401 / 首启数据初始化）。
**排查"安装包点了没反应"先看 `ELECTRON_RUN_AS_NODE`**：该变量为 `1` 时 Electron 会退化成 Node，无脚本参数直接 exit 0。

## 2. 构建：release 构建必须带 `--no-wasm-dry-run`，Web 走 `--wasm` 双构建

`flutter build web --release --wasm --no-wasm-dry-run`（`build-web.bat` 已内置，出正式包就跑脚本，别手敲 `flutter build web`）。

- `--wasm` 产出 dart2wasm + skwasm（wasm 路径）与 JS 回退（`main.dart.js`）双构建，冷构建约 95s；`--no-wasm-dry-run` 抑制多余的 wasm 演练检查。手敲容易漏参数，脚本还负责定位 flutter 可执行文件与失败时报错。
- 脚本跑完会调 `tool/stamp-web.js`（`npm run web:stamp`）写构建号：`main.dart.wasm?v=<buildId>`、`main.dart.mjs?v=<buildId>`、`main.dart.js?v=<buildId>`、
  `canvaskit/<hash>/skwasm*.wasm`、`canvaskit/<hash>/…` 这些 URL 是内核给 `immutable` 长缓存的前提，手敲 `flutter build web` 会漏掉，
  结果就是每次打开都全量重下并重新编译约 14MB（`docs/进度与下一步.md` §161）。
- 同一个脚本还给可压资源（含 `.wasm` / `.mjs` / `.ttf`）生成 `.br` / `.gz`（brotli q9，幂等）：内核只按
  `Accept-Encoding` 选预压件并加 `vary`，运行期不压。手敲构建会丢掉这些东西 ——
  `main.dart.wasm` 会从 1.9MB 退回 6.2MB（§162）。新增可压扩展名要同步改
  `kernel/static-web.ts` 的 `COMPRESSIBLE` 与 `tool/stamp-web.js` 的同名集合。
- 现在 Web 用 `--wasm` 主动产出 dart2wasm + skwasm 与 JS 回退双构建（冷构建约 95s）；`--no-wasm-dry-run` 继续保留，用于抑制多余的 wasm 演练检查（3.47 引入演练编译时实测白花 25~30s）。
- 实测基线与说明见 `docs/进度与下一步.md` §66。

### 2.1 Kotlin / AGP：现在**不要**开 `android.builtInKotlin=true`

Flutter **3.47.8** 的 Gradle 校验会读 AGP 内置 Kotlin 的版本，而 AGP 9.x（含 9.4）
把它固定绑在 **2.2.10**，低于 Flutter 要求的 2.2.20 → 构建在
`dev.flutter.flutter-gradle-plugin` 应用阶段直接失败，且**无法单独升级**
（flutter#192167；修复 PR #192206 进 3.50）。

- 现状：`android.builtInKotlin=false` + `org.jetbrains.kotlin.android 2.4.21`（legacy KGP）。
  构建会打一条「plugin applies KGP」警告，**只是警告**，不影响产物。
- 已经做好的准备：`photo_manager ^3.12.0`（不再强制 apply KGP）、app 级
  `build.gradle.kts` 早已是 `kotlin { compilerOptions {} }` 写法。
- Flutter 升到 **3.50+** 后再切：删掉 settings 里的 KGP 声明、把
  `android.builtInKotlin=true`，然后 `flutter build apk` 验证。
- ⛔ 不要用 `skipDependencyChecks=true`（写进 gradle.properties）来“绕过”：
  它等于关掉 Gradle / AGP / Java / Kotlin 全部版本校验，CI 会静默带上不兼容组合。

## 3. 端口与同源

- **Rust 默认内核（P6 起）**：端口 **7788**（`PORT` 可改），数据目录 `%APPDATA%\colanas_os_server`（2.0.3 起去 `_Rust` 后与旧 TS 数据目录同名；旧 TS 数据已备份为 `colanas_os_server.bak-ts-*`）；`GET /health` 探活；`http://127.0.0.1:7788/` 由内核托管 `apps/colanas_os/build/web`。
- **零 Node 运行时（P0-B）**：Rust 服务端与 `colanas` CLI 不再调用 Node；模型下载（MT/TTS）在 `colanas-llm` 内纯 Rust 实现，AI 接入/CLI 在 `colanas-cli` crate（`colanas.exe`）。Rust 安装包不含 `resources/node`、`tool/*.js`、JS sidecar；源码仓库 `tool/cli` 的 dev/test 组仅作研发工具。
- **开发内核与 TV 预览（7888）**：`dev.bat` / `TV.bat` 走 7888 开发内核，默认 Rust 内核（`COLANAS_KERNEL=ts` 仅开发/回退用），数据目录与正式服务端共用 `%APPDATA%\colanas_os_server`，看到的是真实媒体库；`COLANAS_DEV_INSTANCE=1` 时跳过与正式版重复的后台任务。
- 开发期页面在 **5173**，客户端默认服务地址取「页面同源」；`dev.bat` 用 `--dart-define=COLANAS_API_BASE=http://127.0.0.1:7888` 把 API 固定到开发内核（正式服务端仍是 7788，两套可同时开）。

### 3.1 客户端本地日志与卡死看门狗（2026-11-30 起）

`%LOCALAPPDATA%\com.colanas\ColaNasOs\logs\`

- `client.log`：`ClientLogger` 去重之后的每一条都同步落盘（1 MiB 环形，旧的改名 `.1` 只留一代）。
  **服务端日志只能看到"最后一个请求"**，客户端自己这边必须有记录 —— 排查「界面卡死 / 断网」先看这里。
- `hang.log`：看门狗写的。主 isolate 每 1 s 打点，**独立 isolate** 每 1 s 检查；
  超 5 s 没打点记一行「UI 卡死 + 最后一条日志」，恢复后补一行「恢复（卡死 Ns）」。
  只覆盖「UI 线程被同步阻塞」；GPU/光栅卡住表现为帧率掉底，看 `perf.frame` 报表。
- 同一份 `main.cpp` 里的单实例判定也改过：互斥量被占时先 `WM_NULL` 探活（3 次 × 1.2 s），
  **不响应就直接结束旧进程再启动**，不再静默 `return`（以前卡死一次就只能去任务管理器杀进程）。

## 4. 改完必须跑的验证

> **CI 只在发布时跑**（打 `v*` tag 或手动 `workflow_dispatch`），日常提交不触发、不等 CI。
> 开发循环用 `dev.bat`（保存即热重载）；改完一个功能跑 `verify:fast`；提交前跑 `verify`。
> **P6 过渡说明**：Rust 主实现改动跑 `node tool/verify-rust.js`；`npm run verify` 仍是旧 TS 全量门禁
> （内部已包含 `verify:rust` 一步），待 72h soak + 一周无回归后执行计划书 §12 时再切换为 Rust 版 `verify`。

> **给 AI 助手：不要每个功能都跑 `verify` / `verify:full`，更不要跑 CI。**
> 一个功能改完 → `npm run verify:fast`；跨域改动或用户说要提交 → 才 `npm run verify`。
> 编译只有两步：服务端 `npm run build`（tsc），Web 产物 `build-web.bat`。

> ⛔ **`dev.bat` 在跑的时候，禁止跑 `build-web.bat`。** 那是 `flutter build web --release`，
> dart2js **全量**编译（实测 30s，Web release 没有增量编译），而开发循环用的是 5173 的
> `flutter run`（DDC 增量：改 `apps/**` 保存即热重载 <1s，改 `packages/**` 自动发 `R` 约 2~4s）。
> `build/web` 只在内核 7788 要对外提供正式产物时才需要刷新 —— 即**交付 / 打包 / 验收**，
> 不是改完一个功能就刷。同理，日常改代码也不需要 `flutter test`（提交门禁才跑）。
>
> 判断口诀：**能靠刷新 5173 看到效果 → 一个编译命令都不敲。**

```bash
npm run build            # tsc（增量，1~2s）
flutter analyze          # 在 apps/colanas_os 下
flutter test             # 在 apps/colanas_os 下
npm run verify:fast      # 按 git 改动选步（本地日常，实测 ~23s）
npm run verify           # 全量并行门禁（76 项，实测 77s；串行基线 570s）
npm run verify:full      # 全量 + media 500 张基准（发版 / 每周）
npm run gen:template     # 重建内核迁移模板（迁移改了会自动失效，一般不用手动跑）
```

**日常节奏（16 核 / 24 GB 实测；其他 AI 工具的规则文件都以本表为准）**：

| 场景 | 用什么 | 耗时 |
| --- | --- | --- |
| 写代码 / 看页面 | `dev.bat`（一次启动，之后热重载） | 保存后 <1 s（Flutter）/ 1~2 s（内核重启） |
| 单个功能改完 | `npm run verify:fast` | ~23 s（只跑改动域） |
| 提交前 | `npm run verify` | ~77 s（全量） |
| 发布打包 | `git tag v1.x.x; git push origin v1.x.x` | CI 约 3~4 分钟（缓存后） |

门禁按改动自动选档，**不要每次再问「要不要跑全量」**：

| 改动 | 跑什么 |
| --- | --- |
| `Rust/**` / `tool/parity/**` / `tool/verify-rust.js` | `node tool/verify-rust.js`（Rust 主实现门禁，~106s） |
| `src/modules/<域>/**`（旧 TS 回退） | `npm run verify:fast`（只跑该域 smoke + 该域 behavior，契约层照跑） |
| `apps/**` `packages/**` `sdk/**` | `npm run verify:fast`（dart-pkgs + dart 契约） |
| `contracts/**` | `npm run verify:fast`（全部 `gen.*.check` + `smoke:dart` / `smoke:i18n`） |
| `kernel/**` `tool/**` `electron/**` `package*.json` | `npm run verify`（全量，选择器会强制退全量） |
| 提交前 / 跨域改动 | `npm run verify` |
| 发版 / 打 tag / 升级依赖 | `npm run verify:full` |

- 选择规则在 `tool/verify.js` 的 `MODULE_RULES`；未识别的路径**退回全量**，不会漏检。
- `--changed` 会打印「按改动选择 N 步」+ 改动文件；`--dry-run` 只打印不执行，`--files=` 可模拟。
- 结果落 `dist/verify-report.json`（每步耗时、慢步 Top8），排查慢点直接看它。
- 并发默认 `min(6, cpus-2)`，可用 `--jobs=N` 调整；behavior / dart-pkgs 内部并行度跟随该值。
- 每个 smoke 复制「已跑完迁移」的空库模板（`COLANAS_KERNEL_TEMPLATE`，缓存 key = 迁移文件内容），省掉重复迁移；生成失败会自动回退逐次迁移。
- 门禁默认 `LOG_LEVEL=warn`（启动 info 日志约占 1~2s I/O），排查问题时加 `--verbose`。

涉及 Web 产物时再跑 `npm run smoke:web`（11 项）与 `npm run fonts:check`（115 项）。

- 内置中文字体 `ColanasSans`（`apps/colanas_os/assets/fonts/`）是 **UI 子集**（界面文案字符 + GB2312 一级常用字 3755 + 源字体全部非 CJK 字符），由 `python tool/subset-fonts.py` 从 `resources/fonts-src/` 的 GB2312 全量版生成（Web 首屏字体 br 3.96 → 2.39 MB，三个字重原始 7.18 → 4.23 MB）。新增界面中文文案后跑一次 `npm run fonts:subset`（`npm run fonts:subset.check` 只查覆盖）；生僻字（GB2312 二级字等）由 Flutter 字体回退兜底（Web 是本地 Noto 镜像 `fonts_fallback/`，桌面/安卓是系统字体）。

### 4.1 安卓 release 现在是正式签名（2026-12-09 起）

`apps/colanas_os/android/app/build.gradle.kts` 不再用 `signingConfigs.debug`：它读
`android/key.properties`（gitignore）里的密码与路径，keystore 在仓库外的
`.devcert/colanas-android.jks`（gitignore，alias `colanas`，RSA 4096，DN `CN=ColaNasOs`）。
`key.properties` 不存在时回退 debug 签名，别人 clone 下来 `flutter run --release` 照旧能跑。

- ⛔ **keystore 与密码永不更换**：换了就等于换了个应用，所有老用户必须卸载重装。
- 备份位置与密码写在 `.devcert/android-signing.md`（同样 gitignore），换机先拷 `.devcert/`。
- 验证：`apksigner verify --print-certs`（要先 `JAVA_HOME=C:\Program Files\Android\Android Studio\jbr`）。
- 背景：此前所有 release APK 是 debug 密钥签名，这正是「未知开发者 / Play Protect 拦截」的根因。
  安卓没有 CA 代码签名体系（SignPath 只管 Windows Authenticode），自签 + 密钥稳定 + 装机量声誉是唯一正路。

## 5. 文案与契约

- UI 禁止硬编码文案：键写 `contracts/i18n.json`，译文写 `contracts/messages/<locale>.json`，然后 `npm run gen:i18n`。
- `web/flutter_bootstrap.js` 里的 `{{flutter_js}}` / `{{flutter_build_config}}` 是构建期占位符，已在 `.prettierignore` + `eslint.config.mjs` 中忽略，不要格式化它。
- `web/index.html` 不要改写 `window._flutter`（会让真正的 loader 永不创建，整页白屏）。

## 6. 发版 / Release / 附件上传（默认只推 GitCode）

统一加载 `.workbuddy/skills/colanas-release/SKILL.md`：里面固化了版本同步、构建顺序、**默认只 push GitCode + tag**、Release 创建、附件上传与强校验。⛔ 不主动推 GitHub、不主动创建 GitHub Release；只有用户明确说「推 GitHub」才额外执行。其他 AI 编程工具没有 Skill 加载机制时，直接把该目录当发版 playbook 读取即可。

## 7. 本地代码签名（自签，只为自己人装包时 UAC 显示名字）

```bash
npm run cert:dev          # 一次性：生成 .devcert/colanas-codesign.pfx + 导入当前用户信任区（不需要管理员）
npm run dist:signed       # 【默认/唯一服务端发布】Rust 托盘壳 + 内核 + 自定义 NSIS 安装器（先签壳/内核→NSIS→签安装器）
npm run smoke:install:rust # Rust 安装包静默安装 / 覆盖升级 / 回滚 / 卸载冒烟
node tool/dist-signed.js --verify-only   # 只校验已有 Rust 服务端安装包签名（可选 --installer=<setup.exe>）
# 旧 TS/Electron 过渡包仅本地回退：node tool/build-pack.js --legacy-ts（不再发布）
```

- **Rust 签名顺序**：`signFile` 在 NSIS 打包前先签 `ColaNasOs.exe` 和 `colanas-server.exe`，NSIS 产出安装器后再签安装器；`tool/dist-signed.js` 用 `pwsh` 读取 Authenticode 状态与指纹，要求全部 `Valid` 且与 `.devcert/sign.json` 的 thumbprint 一致。
- 旧 Electron 过渡包（仅在显式 `--legacy-ts` 时）仍由 electron-builder 内部签名并核对 `latest.yml`，不再用于发布；不要为了转正去改 `electron-builder.js` 的旧配置。
- `.devcert/` 已 gitignore，**私钥绝不入库**；给别人的包要一并发 `colanas-codesign.cer`，对方导入「受信任的根证书颁发机构」后才认这个发布者。
- 想「谁装都认」只能靠公共 CA：开源项目可申请 SignPath Foundation（免费，需审核，签名只能在他们服务里做，本地 `npm run dist` 仍是未签名）。
- 校验签名时用 **`pwsh`**，不要用 `powershell`：这台机器上 5.1 加载 `Microsoft.PowerShell.Security` 会失败，`Get-AuthenticodeSignature` 会返回空状态（看着像没签名）。`tool/dist-signed.js` 已经做了 pwsh → powershell 回退。

## 8. AI 接入 / colanas CLI

- 旧 MCP（sidecars/mcp、相册 HTTP、mcp-dev、mcp-test）已删除，统一用 `colanas`（`tool/cli/`，纯 JS，`node tool/cli/colanas_cli.js`）。
- 命令清单单一真源：`contracts/cli-commands.json`；改了命令先登记，再跑 `npm run cli:commands.check` 与 `npm run cli:smoke`。
- 测试台实例状态落盘 `%LOCALAPPDATA%/ColaNasOs/cli/test-kernels.json`，停实例用 `colanas test kernel-stop --all`。
- 设置页「设置 → AI 接入」的一键接入接口：`GET /api/v1/ai-access/status`、`POST /api/v1/ai-access/install`（管理员 `*`，服务端模块 `src/modules/ai-access`）。
- 内容 / 相册命令走内核 REST + 标准 scoped API 令牌（`cnt_`）；AI 接入安装器在 `tool/cli/ai_install.js`，安装包把 `tool/cli` 放到 `resources/cli`。
- AI 一级菜单（位于「下载」下方）：`AI 记忆` + `AI 接入`（原「设置 → AI 接入」迁入，旧 `ui.settings.tab == 'mcp'` 自动跳转）。设计见 `docs/design/AI一级菜单与AI记忆-设计-2026-12-29.md`。
- AI 记忆 = 独立二进制 sidecar（`ai-memory` 3.8.4，MIT，`vendor/ai-memory-win/` 不入库，用 `node tool/fetch-ai-memory-win.js` 拉取/离线 `AI_MEMORY_ZIP=<zip>`）。内核 crate `colanas-ai-memory` 托管进程（数据 `<dataDir>/ai-memory`，`127.0.0.1:49374` 起，冲突顺延到 49383），仅当 `COLANAS_SHELL_EXE` 非空时随内核自启（测试 `COLANAS_AI_MEMORY_DISABLE=1` 可关）；路由 `/api/v1/ai-memory/{status,config,start,stop,restart,logs,overview,search,page,mcp,proxy/{*path}}`，默认零 LLM（`llmProvider=off`）且不下载 embedding 模型（`embeddingModel=none`，首次启动不联网）。
- 打包：`tool/build-pack-rust.js` 把 `ai-memory.exe/LICENSE/VERSION` 放进服务端 `resources/ai-memory`，`tool/build-client-installer.js` 放进客户端 `ai-memory/`；`colanas-shell` 注入 `COLANAS_AI_MEMORY_BIN_DIR`。
- PC 客户端桥（`apps/colanas_os/lib/features/ai/bridge/`，仅桌面端）：登录态起停，默认只听 `127.0.0.1:47811`（冲突顺延 47820），`/mcp` `/hook*` `/recap` `/api/v1/*` `/web*` → 内核 `/api/v1/ai-memory/proxy/*`；`cbl_` 令牌仅回环、`cbr_` 仅开启远程监听时可用；拒绝 `/admin/*` 与 `..`；令牌存 `%LOCALAPPDATA%/ColaNasOs/ai-memory-bridge/bridge.json`，本机工具一键接入用随包 `ai-memory.exe install-mcp/install-hooks/install-skills`（CLI 数据目录 `%LOCALAPPDATA%/ColaNasOs/ai-memory-client`）。远程工具也可走服务端直连 `POST /api/v1/ai-memory/mcp`（`ai-memory:read` / `ai-memory:write` scoped 令牌，MCP 代理统一补齐 `Accept: application/json, text/event-stream`）。

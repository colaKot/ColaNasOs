# 开发指南

> 给要改 ColaNasOs 代码的人。细节见仓库 `docs/05-工程与交付.md`。
>
> **v2.0.0 起服务端主实现是 `Rust/` Cargo workspace（14 个 crate）；旧 TS/Electron 实现保留在 `kernel/`、`src/modules/`、`sidecars/`、`electron/`，仅用于差异对照 oracle 与 `COLANAS_KERNEL=ts` 本地回退，不再进入安装包与发布链路。**

## 环境

| 依赖 | 版本 |
| --- | --- |
| Rust | **1.101.0**（`Rust/rust-toolchain.toml` 锁定，edition 2024，rustfmt + clippy） |
| Node | 24（仅用于仓库工具 / Flutter 前端生成链；**服务端运行时不需要 Node**） |
| Flutter | 3.47.8（鸿蒙需配套 `flutter_ohos`） |
| Python | 3.13（部分发版 / 工具脚本） |
| 平台 | **Windows**（服务端 / 客户端只面向 Windows 打包；Android 为 arm64 APK） |

```bash
npm install                 # 仓库工具依赖，精确锁定
cd Rust && cargo build      # Rust 服务端 debug 构建
```

## 起服务

```bat
dev.bat
```

- **开发内核 7888**（旧 TS `watch-kernel.js`，改服务端 1 秒内自动重启）+ **Flutter 5173**（保存即热重载）。
- **正式 Rust 服务端固定 7788**，两套互不干扰；正式数据目录 `%APPDATA%\colanas_os_server_rust`。
- `dev.bat isolated` 用独立数据目录，不受正式版影响。
- `dev.bat` 会设置 `COLANAS_DEV_INSTANCE=1`：内核启动时探活 `127.0.0.1:7788/health`，发现另一个实例在跑就只保留界面与接口、跳过后台任务（状态写进 `GET /ready` 的 `background` 字段与 `<dataDir>/dev-overlap.marker`）。

其他入口：

| 脚本 / 命令 | 用途 |
| --- | --- |
| `start.bat` | 生产形态启动（默认 Rust 内核；`COLANAS_KERNEL=ts` 回退旧 TS / Electron） |
| `build-web.bat` | 重建 `apps/colanas_os/build/web`（服务端内置 Web 界面，含 stamp / brotli） |
| `npm run dist:signed` | Rust 托盘壳 + 内核 + 自定义 NSIS 安装包（正式发版，签名校验） |
| `TV.bat` | TV 版面预览（5175 + 控制口 5176） |
| `build-photo.bat` | 相册独立端出包（`main_photo.dart` + `nasApp=photo`，→ `ColaNasOs-Photo-<ver>-android-arm64.apk`） |

⚠️ **5173 的 `flutter run` 在跑时不要构建 web**（抢同一个 build 目录）。

## 常用命令

### 编译与测试（Rust 主门禁）

```bash
cd Rust
cargo build                          # debug：target/debug/colanas-server_Rust.exe
cargo test                           # Rust 单元 / 集成测试
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
cd ..
node tool/verify-rust.js             # Rust 总门禁：parity 冻结 / fmt / clippy / cargo test / kernel-diff
node tool/parity/kernel-diff.js --verbose   # TS oracle ↔ Rust 逐接口对照（2265 条）
node tool/check/installer.js         # 安装器门禁 + 当前产物结构检查
npm run version:check && npm run sbom.check
```

旧 TS 回退代码的 `npm run build` / `npm test` / `npm run verify` 仍保留用于兼容期回归，但**不是 Rust 服务端的主门禁**。

### 契约生成链（顺序不可颠倒）

```bash
npm run gen:client     # OpenAPI → Dart ApiClient + DTO
npm run api:doc        # → docs/api/api-reference.md
npm run sdk            # → sdk/
npm run gen:i18n       # → 多语言文案产物
npm run gen.check      # 契约 / 生成物一致性
```

> 冻结契约：`contracts/openapi.json` 与 `Rust/parity/openapi.v1.15.0.json`（483 路径 / 517 操作 / 604 schema）；Rust 端 `GET /openapi.json` 输出同一份契约。

### 验收（smoke）

```bash
node tool/check/rust-update-e2e.js   # Rust 更新端到端（隔离目录）
npm run smoke:install:rust           # Rust 安装包静默安装 / 覆盖升级 / 回滚 / 卸载
npm run smoke:packaged               # Rust 打包形态运行冒烟
node tool/check/installer.js
```

旧 TS 的定向 smoke（`smoke:api` / `smoke:db` / `smoke:photo` 等）在 `COLANAS_KERNEL=ts` 回退或对照时使用；新功能请补 Rust 测试与 `kernel-diff` 用例。

### 客户端

```bash
cd apps/colanas_os
flutter analyze lib            # 交付/验收必须全量跑
flutter test test/<某文件>.dart
flutter build web --release --no-wasm-dry-run
flutter build apk --release --target-platform android-arm64
flutter build apk --release --target-platform android-arm64 \
  --target lib/main_tv.dart --dart-define=COLANAS_TV=true     # Android TV（只认 true）
flutter build apk --release --target-platform android-arm64 \
  --target lib/main_photo.dart --android-project-arg=nasApp=photo  # 相册独立端
```

⚠️ **安卓三份包不可互通**：`apk` / `apk_tv` / `apk_photo` 身份不同，客户端检查更新分别带 `build=phone|tv|photo`；`release/update.json` 的 `client_android.assets` 必须同时挂三份。

⚠️ **只 analyze 改动过的文件是不够的**：会漏掉被别处引用的库文件；批量改完检查文件字节数。

## 工程红线（违反了按缺陷处理）

1. **Rust 静态门禁**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test` 与 `kernel-diff` 必须全过；不要用 `#[allow(dead_code)]` 掩盖死代码。
2. **ONNX 版本冻结 1.20**：`colanas-ai` 通过 `ort 2.0.0-rc.15` 动态加载与旧版相同的 `onnxruntime.dll`（ORT **1.20**），禁止换成 1.31+；`webgpu` 必须排除。
3. **SQLite 纪律**：写入统一走 `colanas-db` 单写者 actor，读走读池；SQLite 变量上限 999，批量 `IN` 分片（400/批）；事务内禁止文件 / 网络 IO。
4. **旧 TS 源码仅作 oracle / 回退**：不要往 `kernel/`、`src/modules/`、`sidecars/`、`electron/` 加新功能，也不要让它们进入安装包或发版链路（`build-pack.js` 默认只走 Rust）。
5. **契约生成物禁止手写**：`AUTO-GENERATED` 文件由 `gen.*` 工具生成，`gen.check` 卡门禁。
6. **`flutter_ohos` 版本对齐**：禁止单方面升 Flutter 而不升 fork。
7. **批量改文件纪律**：先备份 → 脚本「读→改→校验→通过才落盘」→ 精确替换配 `assert count`。
8. **代码隔离**：禁止复制外部源码、资源或译文；第三方库只能从上游引入，AGPL 默认禁止。
9. **路径安全**：所有文件路径相对文件根，`..` 越界一律 400。

## 提交约定

- 每次改完按本轮相关路径显式 `git add`，别 `git add -A`（工作树长期有在途文件）。
- 提交信息写明改动点；正文含反引号时写进文件后 `git commit -F`。
- 发版提交包含：版本号（`package.json`、pubspec、`Rust/Cargo.toml/lock`、客户端版本）、`contracts/changelog.json`、`release/update.json*` 与文档 / 官网。
- 发版 / 打包 / 签名严格按 `colanas-release` Skill 流程执行。

## 加一个功能的标准流程（Rust）

1. 在 `Rust/crates/colanas-domains` 对应域实现路由 / 服务 / 数据访问（schema 变更走 `colanas-db` 迁移）。
2. 新路由 / 字段保持冻结 OpenAPI 对齐；在 `tool/parity/kernel-diff.js` 增加对照用例。
3. 需要新文案 → 改 `contracts/i18n.json` + `contracts/messages/{zh-CN,en-US}.json` → `npm run gen:i18n`。
4. 需要新页面 → 在 `contracts/apps.json` 登记导航（`app-nav.check` 双向对账）。
5. 跑 `node tool/verify-rust.js`、`flutter analyze lib`、相关 smoke、`node tool/check/installer.js`。
6. 更新版本与 SBOM 后提交 / 发版。

## 相关页面

- [契约与 API](Contracts-API)
- [架构总览](Architecture)
- [服务端内核](Server-Kernel)
- [发版与交付](Release)
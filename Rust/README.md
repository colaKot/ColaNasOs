# ColaNasOs 服务端 · Rust 重构工作区

本目录是 ColaNasOs 服务端的 Rust 重构工程（方案 A：整体重写 + 差异对照 + 一次性切换）。
完整计划见 `../docs/design/服务端Rust整体重构-计划书.md`。

## 过渡期约定

- 所有 Rust 代码放本目录（Cargo workspace）；旧 TS 代码（`../kernel`、`../src/modules`、`../sidecars`）原地保留，仅作开发回退（`COLANAS_KERNEL=ts`）。
- 2026-12-30（2.0.3 起）已完成去 `_Rust` 命名：
  - 二进制：`colanas-server.exe`（内核）、`ColaNasOs.exe`（托盘壳）
  - 产物输出目录：`../dist_installer/`（`ColaNasOs-Server-<版本>-Setup.exe`）
  - 安装目录 `%LOCALAPPDATA%\Programs\ColaNasOsServer`、数据目录 `%APPDATA%\colanas_os_server`、端口 7788、注册表/自启 `ColaNasOs`
  - 旧版 `_Rust` 安装目录/注册表/快捷方式/自启由新安装器自动清理；旧版本目录里的 `colanas-server_Rust.exe` 仍可被 boot 识别用于回滚
- 功能必须完全一致：HTTP 契约 483 路径 / 517 操作 / 604 schema、131 张表、20 类任务、133 个环境变量，客户端零改动。

## 工具链

- Rust 1.101.0（`rust-toolchain.toml` 锁定；edition 2024），rustfmt + clippy
- 当前安装在 `%USERPROFILE%\.cargo\bin`（rustup 用了 `--no-modify-path`，未加入 PATH，命令行走全路径或自行加入 PATH）
- 链接器：Visual Studio 18.10.3（MSVC）

## 常用命令（在 `Rust/` 目录下）

```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo build
cargo test
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
cargo build --release   # 产物 target/release/colanas-server.exe（+ ColaNasOs.exe 托盘壳）→ 复制到 ..\dist_installer\
```

## 目录

- `crates/colanas-server/` —— 内核入口（bin `colanas-server`）
- `crates/colanas-shell/` —— 托盘壳（bin `ColaNasOs`）
- `crates/colanas-*` —— P1 起按计划书 §5.4 增建 12 个 crate
- `parity/` —— P0-T2 冻结基线（openapi.v1.15.0.json / schema_v143.sql / env_vars.txt / task_types.txt / routes_inventory.json / SHA256SUMS）
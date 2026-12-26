# ColaNasOs 服务端 · Rust 重构工作区

本目录是 ColaNasOs 服务端的 Rust 重构工程（方案 A：整体重写 + 差异对照 + 一次性切换）。
完整计划见 `../docs/design/服务端Rust整体重构-计划书.md`。

## 过渡期约定

- 所有 Rust 代码放本目录（Cargo workspace）；旧 TS 代码（`../kernel`、`../src/modules`、`../sidecars`）原地保留，作差异对照的 oracle。
- 生成物带 `_Rust` 后缀，与旧版并存隔离：
  - 二进制：`colanas-server_Rust.exe`（稳定后改回 `colanas-server.exe`）
  - 产物输出目录：`../dist_installer/`（原生成目录，未变）
  - 安装目录 `ColaNasOsServer_Rust`、数据目录 `%APPDATA%\colanas_os_server_rust`、端口 7789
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
cargo build --release   # 产物 target/release/colanas-server_Rust.exe → 复制到 ..\dist_installer\
```

## 目录

- `crates/colanas-server/` —— 入口骨架（bin `colanas-server_Rust`）
- `crates/colanas-*` —— P1 起按计划书 §5.4 增建 12 个 crate
- `parity/` —— P0-T2 冻结基线（openapi.v1.15.0.json / schema_v143.sql / env_vars.txt / task_types.txt / routes_inventory.json / SHA256SUMS）
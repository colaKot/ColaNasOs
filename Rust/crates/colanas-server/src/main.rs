//! ColaNasOs 服务端（Rust 重构版）入口。
//!
//! 过渡期二进制名带 `_Rust` 后缀（`colanas-server_Rust.exe`），
//! 完全稳定后删旧服务端并改回 `colanas-server.exe`。
//! 目标架构见 `docs/design/服务端Rust整体重构-计划书.md`。

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() {
    println!("colanas-server_Rust {VERSION}");
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_non_empty() {
        assert!(!super::VERSION.is_empty());
    }
}
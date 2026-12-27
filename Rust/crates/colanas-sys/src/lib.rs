//! colanas-sys：保留的空壳 crate（早期规划 sysinfo / gpu-probe / PTY 的落点）。
//!
//! 实际实现已落在 `colanas-domains::monitor`（系统监控 + GPU 探针）、`colanas-domains::pty`
//!（交互式终端 WS）与 `colanas-shell`（打包态 GPU 探针调用），本 crate 不再被任何二进制依赖。

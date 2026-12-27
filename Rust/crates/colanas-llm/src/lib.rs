//! colanas-llm：P3-T6 落地（llama-server 客户端 + llama-tts 编排）。
//!
//! 对照 `kernel/llm/*` 与 `kernel/tts/*`（见计划书 §5.5）。

pub mod download;
mod downloader;
pub mod paths;
pub mod server;
pub mod tts;
pub mod voices;

//! `ai-probe`：colanas-ai 的命令行探针，供 `tool/parity/ai-golden.js` 做 TS sidecar ↔ Rust 逐样本对照。
//!
//! 用法：
//!   ai-probe clip <image>   → stdout: {"embedding":[...512 floats...]}
//!   ai-probe places <image> → stdout: {"top":[["家庭影院",6.85], ...]}

use std::path::Path;

use colanas_ai::{config, ffmpeg, vision};

fn fail(msg: impl std::fmt::Display) -> ! {
    eprintln!("ai-probe: {msg}");
    std::process::exit(1);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (cmd, src) = match (args.get(1).map(String::as_str), args.get(2)) {
        (Some(c), Some(s)) => (c, Path::new(s)),
        _ => fail("usage: ai-probe <clip|places> <image>"),
    };
    if !src.is_file() {
        fail(format!("src not found: {}", src.display()));
    }
    match cmd {
        "clip" => match vision::clip_embed_file(src) {
            Ok(emb) => println!("{}", serde_json::json!({ "embedding": emb })),
            Err(e) => fail(e),
        },
        "places" => {
            let ff = config::find_ffmpeg().unwrap_or_else(|| fail("ffmpeg not found"));
            let rgb = ffmpeg::raw_rgb(&ff, src, 224).unwrap_or_else(|e| fail(e));
            let logits = vision::places_logits_rgb(&rgb).unwrap_or_else(|e| fail(e));
            let top = vision::top_places(&logits, 5).unwrap_or_else(|e| fail(e));
            println!("{}", serde_json::json!({ "top": top }));
        }
        other => fail(format!("unknown command: {other}")),
    }
}

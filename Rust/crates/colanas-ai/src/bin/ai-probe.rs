//! `ai-probe`：colanas-ai 的命令行探针，供 `tool/parity/ai-golden.js` 做 TS sidecar ↔ Rust 逐样本对照。
//!
//! 用法：
//!   ai-probe clip <image>        → {"embedding":[...512 floats...]}
//!   ai-probe places <image>      → {"top":[["家庭影院",6.85], ...]}
//!   ai-probe faces <image>       → {"faces":[{score,quality,pose,emb,box,imgWidth,imgHeight}...]}
//!   ai-probe scene <image>       → {"items":[{label,score}...],"gate":{exit,reason,score,margin,scorable}}
//!   ai-probe activity <image>    → {"labels":[{key,label,score}...],"topScore":..,"hasActivity":..}
//!   ai-probe semantic <text> [topTags] → {"ok":..,"normalized":..,"components":[..],"unmatched":[..],"tags":[..]}
//!   ai-probe ocr <image>         → {"text":..,"lines":[{text,score,box:{x,y,w,h}}..]}
//!   ai-probe analyze <image> [--all|--ocr|--activity|--no-faces|--no-scenes|--no-embed]
//!                                → 与侧车 analyze 返回同结构（faces/scenes/sceneGate/embedding/ocr/activity）

use std::path::Path;

use colanas_ai::pipeline::{self, AnalyzeParams};
use colanas_ai::{activity, config, faces, ffmpeg, scene, semantic, vision};

fn fail(msg: impl std::fmt::Display) -> ! {
    eprintln!("ai-probe: {msg}");
    std::process::exit(1);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let cmd = match args.get(1).map(String::as_str) {
        Some(c) => c,
        None => fail("usage: ai-probe <clip|places|faces|scene|activity|semantic> <arg>"),
    };
    if cmd == "ortinfo" {
        let p = config::find_ort_dylib();
        let models = config::model_root();
        println!(
            "{}",
            serde_json::json!({"dylib": p, "models": models, "eps": config::best_eps()})
        );
        return;
    }
    if cmd == "semantic" {
        let text = args.get(2).map(String::as_str).unwrap_or("");
        let top_tags = args.get(3).and_then(|s| s.parse::<usize>().ok());
        match semantic::analyze(text, top_tags) {
            Ok(r) => {
                let tags: Vec<serde_json::Value> = r
                    .tags
                    .iter()
                    .map(|t| serde_json::json!({"label": t.label, "score": t.score, "hits": t.hits, "from": t.from}))
                    .collect();
                let comps: Vec<serde_json::Value> = r
                    .components
                    .iter()
                    .map(|c| serde_json::json!({"key": c.key, "binding": c.binding, "tag": c.tag, "via": c.via}))
                    .collect();
                let mut obj = serde_json::json!({
                    "ok": r.ok,
                    "normalized": r.normalized,
                    "components": comps,
                    "unmatched": r.unmatched,
                    "tags": tags
                });
                // JS 返回对象里 reason 仅在失败分支存在；成功后不带该键
                if let Some(reason) = &r.reason {
                    obj["reason"] = serde_json::json!(reason);
                }
                println!("{obj}");
            }
            Err(e) => fail(e),
        }
        return;
    }
    if cmd == "analyze" {
        let src = match args.get(2) {
            Some(s) => Path::new(s),
            None => fail("usage: ai-probe analyze <image> [flags]"),
        };
        let mut p = AnalyzeParams::default();
        for flag in args.iter().skip(3) {
            match flag.as_str() {
                "--all" => {
                    p.ocr = true;
                    p.activity = true;
                }
                "--ocr" => p.ocr = true,
                "--activity" => p.activity = true,
                "--no-faces" => p.faces = false,
                "--no-scenes" => p.scenes = false,
                "--no-embed" => p.embed = false,
                other => fail(format!("unknown flag: {other}")),
            }
        }
        match pipeline::analyze(src, &p) {
            Ok(r) => println!("{}", r.to_json()),
            Err(e) => fail(e),
        }
        return;
    }
    if cmd == "ocr" {
        let src = match args.get(2) {
            Some(s) => Path::new(s),
            None => fail("usage: ai-probe ocr <image>"),
        };
        let p = AnalyzeParams {
            faces: false,
            scenes: false,
            embed: false,
            ocr: true,
            activity: false,
            threshold: None,
            top_k: None,
        };
        match pipeline::analyze(src, &p) {
            Ok(r) => println!("{}", r.to_json()["ocr"]),
            Err(e) => fail(e),
        }
        return;
    }

    let src = match args.get(2) {
        Some(s) => Path::new(s),
        None => fail(format!("usage: ai-probe {cmd} <image>")),
    };
    if !src.is_file() {
        fail(format!("src not found: {}", src.display()));
    }
    match cmd {
        // 诊断用：rawRgb(src,224) 的长度与 FNV-1a 64 指纹（与 Node 侧对比可区分「解码差异」还是「推理差异」）
        "raw224" => {
            let ff = config::find_ffmpeg().unwrap_or_else(|| fail("ffmpeg not found"));
            match ffmpeg::raw_rgb(&ff, src, 224) {
                Ok(rgb) => {
                    if let Some(outp) = args.get(3) {
                        std::fs::write(outp, &rgb).unwrap_or_else(|e| fail(e));
                    }
                    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
                    for b in &rgb {
                        h ^= *b as u64;
                        h = h.wrapping_mul(0x0000_0100_0000_01b3);
                    }
                    println!(
                        "{}",
                        serde_json::json!({ "len": rgb.len(), "fnv": format!("{h:016x}") })
                    );
                }
                Err(e) => fail(e),
            }
        }
        "clipraw" => {
            let raw = std::fs::read(src).unwrap_or_else(|e| fail(e));
            match vision::clip_embed_rgb(&raw) {
                Ok(emb) => println!("{}", serde_json::json!({ "embedding": emb })),
                Err(e) => fail(e),
            }
        }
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
        "scenetop" => {
            let ff = config::find_ffmpeg().unwrap_or_else(|| fail("ffmpeg not found"));
            let rgb = ffmpeg::raw_rgb(&ff, src, 224).unwrap_or_else(|e| fail(e));
            let emb = vision::clip_embed_rgb(&rgb).unwrap_or_else(|e| fail(e));
            let assets = scene::scene_assets().unwrap_or_else(|e| fail(e));
            let mut cs: Vec<scene::ClipScore> = assets
                .labels
                .iter()
                .map(|x| scene::ClipScore {
                    label: x.label.clone(),
                    score: colanas_ai::preprocess::cosine(&emb, &x.vec) as f64,
                })
                .collect();
            let raw = cs.clone();
            cs.sort_by(|a, b| {
                b.score
                    .partial_cmp(&a.score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            let cd = scene::clip_distribution(&raw, 2.0);
            let mut cd_sorted = cd.clone();
            cd_sorted.sort_by(|a, b| {
                b.score
                    .partial_cmp(&a.score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            let top = |v: &[scene::ClipScore]| -> Vec<serde_json::Value> {
                v.iter()
                    .take(6)
                    .map(|x| serde_json::json!([x.label, x.score]))
                    .collect()
            };
            let logits = vision::places_logits_rgb(&rgb).unwrap_or_else(|e| fail(e));
            let labels = vision::places_labels().unwrap_or_else(|e| fail(e));
            let pl: Vec<scene::PlacesLogit> = (0..logits.len())
                .map(|i| scene::PlacesLogit {
                    label: labels.get(i).cloned().unwrap_or_else(|| format!("#{i}")),
                    logit: logits[i] as f64,
                })
                .collect();
            let pd = scene::places_distribution(&pl, 1.0, 1.0);
            let mut pd_sorted = pd.clone();
            pd_sorted.sort_by(|a, b| {
                b.score
                    .partial_cmp(&a.score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            println!(
                "{}",
                serde_json::json!({"raw": top(&cs), "dist": top(&cd_sorted), "n": raw.len(), "places": top(&pd_sorted), "placesRawTop": pl.iter().map(|x| serde_json::json!([x.label, x.logit])).take(6).collect::<Vec<_>>()})
            );
        }
        "faces" => match faces::faces_from_file(src) {
            Ok(list) => {
                let arr: Vec<serde_json::Value> = list
                    .iter()
                    .map(|f| {
                        let bx = f.box_.as_ref().map(|b| {
                            serde_json::json!({"left": b.left, "top": b.top, "width": b.width, "height": b.height})
                        });
                        serde_json::json!({
                            "score": f.score,
                            "quality": f.quality,
                            "pose": {"yaw": f.pose.yaw, "roll": f.pose.roll, "iod": f.pose.iod},
                            "emb": f.emb,
                            "box": bx,
                            "imgWidth": f.img_width,
                            "imgHeight": f.img_height
                        })
                    })
                    .collect();
                println!("{}", serde_json::json!({ "faces": arr }));
            }
            Err(e) => fail(e),
        },
        "scene" => {
            let ff = config::find_ffmpeg().unwrap_or_else(|| fail("ffmpeg not found"));
            let rgb = ffmpeg::raw_rgb(&ff, src, 224).unwrap_or_else(|e| fail(e));
            let emb = vision::clip_embed_rgb(&rgb).unwrap_or_else(|e| fail(e));
            match scene::classify_scene(&rgb, &emb) {
                Ok((items, gate)) => {
                    let items: Vec<serde_json::Value> = items
                        .iter()
                        .map(|x| serde_json::json!({"label": x.label, "score": x.score}))
                        .collect();
                    println!(
                        "{}",
                        serde_json::json!({
                            "items": items,
                            "gate": {"exit": gate.exit, "reason": gate.reason, "score": gate.score, "margin": gate.margin, "scorable": gate.scorable}
                        })
                    );
                }
                Err(e) => fail(e),
            }
        }
        "activity" => {
            match activity::score_file(src, None, None) {
                Ok(r) => {
                    let labels: Vec<serde_json::Value> =
                    r.labels.iter().map(|l| serde_json::json!({"key": l.key, "label": l.label, "score": l.score})).collect();
                    println!(
                        "{}",
                        serde_json::json!({"labels": labels, "topScore": r.top_score, "hasActivity": r.has_activity})
                    );
                }
                Err(e) => fail(e),
            }
        }
        other => fail(format!("unknown command: {other}")),
    }
}

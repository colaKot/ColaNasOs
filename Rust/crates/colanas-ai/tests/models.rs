//! 真模型冒烟：用仓内真实图片跑 CLIP 特征与 places365 场景分类。
//! 模型或样例图缺失时跳过（打印 skip，不判失败）——便于 CI 无机模型环境。

use std::path::PathBuf;

use colanas_ai::{config, preprocess, vision};

fn manifest_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn sample_image() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("COLANAS_AI_TEST_IMAGE") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    let cand = manifest_root()
        .join("..")
        .join("..")
        .join("..")
        .join(".devdata")
        .join("site-shots")
        .join("crops")
        .join("bottom.png");
    if cand.is_file() { Some(cand) } else { None }
}

#[test]
fn clip_and_places_real_models() {
    let model_root = config::model_root();
    let clip_model = model_root.join("clip").join("vision_model.onnx");
    let places_model = model_root.join("places365").join("resnet50_places365.onnx");
    if !clip_model.is_file() || !places_model.is_file() {
        eprintln!("skip: models not found under {}", model_root.display());
        return;
    }
    let Some(ffmpeg) = config::find_ffmpeg() else {
        eprintln!("skip: ffmpeg not found");
        return;
    };
    if config::find_ort_dylib().is_none() {
        eprintln!("skip: onnxruntime 1.20 dylib not found");
        return;
    }
    let Some(img) = sample_image() else {
        eprintln!("skip: no sample image");
        return;
    };

    // CLIP：512 维、L2 归一化、两次推理一致（余弦 ≥ 0.999999）
    let e1 = vision::clip_embed_file(&img).expect("clip embed");
    assert_eq!(e1.len(), 512, "clip embedding dim");
    let norm: f32 = e1.iter().map(|v| v * v).sum::<f32>().sqrt();
    assert!(
        (norm - 1.0).abs() < 1e-3,
        "clip embedding not unit norm: {norm}"
    );
    let e2 = vision::clip_embed_file(&img).expect("clip embed #2");
    let cos = preprocess::cosine(&e1, &e2);
    assert!(cos >= 0.999_999, "clip repeat cosine {cos}");

    // 可选：把 CLIP 特征落盘，供 tool/parity/ai-golden.js 与 Node 侧车做余弦对照
    if let Ok(dump) = std::env::var("COLANAS_AI_DUMP") {
        let body = format!(
            "[{}]",
            e1.iter()
                .map(|v| format!("{v:?}"))
                .collect::<Vec<_>>()
                .join(",")
        );
        std::fs::write(&dump, body).expect("dump embedding");
    }

    // rawRgb：224² 等比 + pad，恰好 224*224*3 字节
    let rgb = colanas_ai::ffmpeg::raw_rgb(&ffmpeg, &img, 224).expect("raw rgb 224");
    assert_eq!(rgb.len(), 224 * 224 * 3);

    // places365：365 logits + 中文标签
    let logits = vision::places_logits_rgb(&rgb).expect("places logits");
    assert_eq!(logits.len(), 365, "places logits dim");
    let top = vision::top_places(&logits, 3).expect("top places");
    assert_eq!(top.len(), 3);
    assert!(top.iter().all(|(label, _)| !label.is_empty()));
    eprintln!("clip[0..4]={:?} places_top3={:?}", &e1[..4], top);

    // EP 策略：默认 CPU
    assert_eq!(config::best_eps(), vec!["cpu"]);
}

#[test]
fn detect_size_and_affine_match_sidecar() {
    // 对齐 main.js::detectSize / affineOf
    assert_eq!(config::detect_size(4000, 2304), 960); // 上限 960
    assert_eq!(config::detect_size(100, 80), 256); // 下限 256
    assert_eq!(config::detect_size(800, 600), 800); // 已是 32 倍数
    assert_eq!(config::detect_size(1000, 400), 960); // 1024 夹到 960
    assert_eq!(config::detect_size(1280, 2800), 960); // 2816 夹到 960
    let a = config::affine_of(640, 480, 480);
    assert_eq!(a.scale, 0.75);
    assert_eq!(a.pad_x, 0.0);
    assert_eq!(a.pad_y, 60.0);
}

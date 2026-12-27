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

/// 人脸 / 场景 / 活动 / OCR / 语义 / 编排全链路冒烟（真模型；缺模型则跳过）。
#[test]
fn full_pipelines_real_models() {
    let model_root = config::model_root();
    if !model_root.join("clip").join("vision_model.onnx").is_file() {
        eprintln!("skip: models not found under {}", model_root.display());
        return;
    }
    if config::find_ort_dylib().is_none() {
        eprintln!("skip: onnxruntime 1.20 dylib not found");
        return;
    }
    let Some(img) = sample_image() else {
        eprintln!("skip: no sample image");
        return;
    };

    // 语义查询解析：纯词典 + 文本嵌入，不依赖图片
    let sem = colanas_ai::semantic::analyze("海边日落", None).expect("semantic analyze");
    assert!(sem.ok, "semantic should match a query: {:?}", sem.reason);
    assert!(!sem.tags.is_empty());

    // 活动识别：默认阈值 0.078、top3
    let act = colanas_ai::activity::score_file(&img, None, None).expect("activity score");
    assert_eq!(act.labels.len(), 3);
    assert!(act.top_score > 0.0);

    // 人脸：样例图无脸时应为空；有脸时框/pose/emb 字段完整
    let fs = colanas_ai::faces::faces_from_file(&img).expect("faces");
    if let Some(first) = fs.first() {
        assert_eq!(first.emb.len(), 512);
        assert!(first.score > 0.0);
        assert!(first.pose.iod >= 0.0);
    }
    eprintln!("faces={} activity_top={:?}", fs.len(), act.labels[0]);

    // OCR：样例图底部含文字，至少识别出 1 行；text 为各行换行拼接
    if colanas_ai::ocr::available() {
        let ocr = colanas_ai::ocr::recognize(&img, None, None).expect("ocr recognize");
        assert!(!ocr.lines.is_empty(), "sample image should contain text");
        assert_eq!(
            ocr.text,
            ocr.lines
                .iter()
                .map(|l| l.text.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        );
        for l in &ocr.lines {
            assert!(l.box_.w > 0 && l.box_.h > 0);
            assert!(l.score > 0.0 && l.score <= 1.0);
        }
        eprintln!(
            "ocr lines={} first={:?}",
            ocr.lines.len(),
            ocr.lines[0].text
        );
    } else {
        eprintln!("skip: ocr models not available");
    }

    // 编排 analyze：默认 faces/scenes/embed；--ocr/--activity 打开后全字段有值
    let params = colanas_ai::pipeline::AnalyzeParams {
        faces: true,
        scenes: true,
        embed: true,
        ocr: colanas_ai::ocr::available(),
        activity: true,
        threshold: None,
        top_k: None,
    };
    let r = colanas_ai::pipeline::analyze(&img, &params).expect("pipeline analyze");
    assert_eq!(r.embedding.len(), 512);
    assert!(!r.scenes.is_empty());
    let gate = r.scene_gate.as_ref().expect("scene gate");
    assert!(!gate.exit.is_empty());
    if params.ocr {
        assert!(r.ocr.as_ref().is_some_and(|o| !o.lines.is_empty()));
    }
    assert!(r.activity.is_some());
    let j = r.to_json();
    for key in [
        "faces",
        "scenes",
        "sceneGate",
        "embedding",
        "ocr",
        "activity",
    ] {
        assert!(j.get(key).is_some(), "analyze json missing {key}");
    }
}

#[test]
fn ocr_geometry_and_box_helpers() {
    // 对齐 ocr.js::geometry：最长边 ≤960 对齐 32 的倍数
    assert_eq!(colanas_ai::ocr::geometry(1000, 500), (960, 480));
    assert_eq!(colanas_ai::ocr::geometry(100, 60), (96, 64));
    assert_eq!(colanas_ai::ocr::geometry(4000, 100), (960, 32));
    // resize 同尺寸复制：整数像素在 (x+0.5)/(y+0.5) 采样点上保持原值
    let src = vec![10u8, 20, 30, 40, 50, 60, 70, 80, 90];
    let out = colanas_ai::ocr::resize_rgb(&src, 1, 3, 1, 3);
    assert_eq!(out, src);
}

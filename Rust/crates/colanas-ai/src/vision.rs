//! 视觉模型管线（对照 `sidecars/photo-ai/main.js`）：
//! - `clip_embed_rgb`：`clip/vision_model.onnx`，pixel_values 1×3×224×224（CLIP 预处理）→ 512 维 L2 归一化特征；
//! - `places_logits_rgb`：`places365/resnet50_places365.onnx`，ImageNet 归一化 → 365 类 logits；
//! - `places_labels`：`places365/categories_places365.zh.txt` 中文标签（取 `\t` 后中文，否则去前导 `/`）。

use std::path::Path;
use std::sync::OnceLock;

use ort::value::Tensor;

use crate::AiError;
use crate::config;
use crate::ffmpeg;
use crate::onnx;
use crate::preprocess::{l2_normalize, rgb_to_chw};

/// CLIP 预处理均值/方差（OpenAI CLIP / 侧车 `embed()`）。f64 以对齐 JS double 中间运算。
pub const CLIP_MEAN: [f64; 3] = [0.481_454_66, 0.457_827_5, 0.408_210_73];
pub const CLIP_STD: [f64; 3] = [0.268_629_54, 0.261_302_58, 0.275_777_11];

/// places365（ResNet50）ImageNet 归一化参数（侧车 `scenes()`）。
pub const PLACES_MEAN: [f64; 3] = [0.485, 0.456, 0.406];
pub const PLACES_STD: [f64; 3] = [0.229, 0.224, 0.225];

pub const CLIP_SIZE: u32 = 224;

fn ort_err(e: impl std::fmt::Display) -> AiError {
    AiError::Ort(e.to_string())
}

/// CLIP 视觉特征：输入 224² RGB24 raw（`224*224*3` 字节），返回 512 维 L2 归一化向量。
pub fn clip_embed_rgb(rgb224: &[u8]) -> Result<Vec<f32>, AiError> {
    let need = (CLIP_SIZE * CLIP_SIZE * 3) as usize;
    if rgb224.len() < need {
        return Err(AiError::BadParam("rgb224 too short"));
    }
    let model = config::model_root().join("clip").join("vision_model.onnx");
    let sess = onnx::session("clip", &model)?;
    let data = rgb_to_chw(&rgb224[..need], CLIP_SIZE as usize, CLIP_MEAN, CLIP_STD);
    let tensor = Tensor::from_array(([1usize, 3, 224, 224], data)).map_err(ort_err)?;
    let mut guard = sess.lock().unwrap_or_else(|e| e.into_inner());
    let outputs = guard
        .run(ort::inputs!["pixel_values" => tensor])
        .map_err(ort_err)?;
    let (_, emb) = outputs["image_embeds"]
        .try_extract_tensor::<f32>()
        .map_err(ort_err)?;
    Ok(l2_normalize(emb))
}

/// 从文件解码并算 CLIP 特征（`rawRgb(src, 224)` + `embed`）。
pub fn clip_embed_file(src: &Path) -> Result<Vec<f32>, AiError> {
    let ffmpeg = config::find_ffmpeg().ok_or(AiError::NoFfmpeg)?;
    let rgb = ffmpeg::raw_rgb(&ffmpeg, src, CLIP_SIZE)?;
    clip_embed_rgb(&rgb)
}

/// places365 365 类标签（中文优先）。缺文件返回错误。
pub fn places_labels() -> Result<&'static [String], AiError> {
    static LABELS: OnceLock<Result<Vec<String>, String>> = OnceLock::new();
    let res = LABELS.get_or_init(|| {
        let p = config::model_root()
            .join("places365")
            .join("categories_places365.zh.txt");
        let raw = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        let labels: Vec<String> = raw
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|line| {
                let mut it = line.splitn(2, '\t');
                let category = it.next().unwrap_or("");
                match it.next() {
                    Some(zh) if !zh.trim().is_empty() => zh.trim().to_string(),
                    _ => category.trim_start_matches('/').to_string(),
                }
            })
            .collect();
        Ok(labels)
    });
    match res {
        Ok(v) => Ok(v.as_slice()),
        Err(e) => Err(AiError::Model(e.clone())),
    }
}

/// places365 前向：输入 224² RGB24 raw，返回 365（或模型输出维度）个 logits。
pub fn places_logits_rgb(rgb224: &[u8]) -> Result<Vec<f32>, AiError> {
    let need = (CLIP_SIZE * CLIP_SIZE * 3) as usize;
    if rgb224.len() < need {
        return Err(AiError::BadParam("rgb224 too short"));
    }
    let model = config::model_root()
        .join("places365")
        .join("resnet50_places365.onnx");
    let sess = onnx::session("places", &model)?;
    let data = rgb_to_chw(&rgb224[..need], CLIP_SIZE as usize, PLACES_MEAN, PLACES_STD);
    let tensor = Tensor::from_array(([1usize, 3, 224, 224], data)).map_err(ort_err)?;
    let mut guard = sess.lock().unwrap_or_else(|e| e.into_inner());
    let outputs = guard
        .run(ort::inputs!["input" => tensor])
        .map_err(ort_err)?;
    let (_, logits) = outputs["logits"]
        .try_extract_tensor::<f32>()
        .map_err(ort_err)?;
    Ok(logits.to_vec())
}

/// 按 logits 降序取 top-k（标签缺失时用 `#i` 占位，与侧车 `labels[i] || '#'+i` 一致）。
pub fn top_places(logits: &[f32], k: usize) -> Result<Vec<(String, f32)>, AiError> {
    let labels = places_labels()?;
    let mut pairs: Vec<(String, f32)> = logits
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let label = labels.get(i).cloned().unwrap_or_else(|| format!("#{i}"));
            (label, if v.is_finite() { v } else { 0.0 })
        })
        .collect();
    pairs.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    pairs.truncate(k);
    Ok(pairs)
}

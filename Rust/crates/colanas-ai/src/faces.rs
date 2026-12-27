//! 人脸检测 + 特征（对照 `sidecars/photo-ai/main.js::faces` 与 `computePoseFromKps` / `faceBoxAcceptable` / `alignTo112`）。
//!
//! 模型：
//! - `faces/faceLandMark/faceLandMark.onnx`：输入 `input` HWC uint8 `[size,size,3]`（动态尺寸，按原图最长边取 32 倍数夹 256..960），
//!   输出 `scores` f32 `[N]`、`bboxes` i64 `[N,4]`（letterbox 输入空间）、`kpss` i64 `[N,5,2]`、
//!   `align_imgs` u8 `[N,224,224,3]`（已对齐 224² 人脸）；
//! - `faces/edgeface/model.onnx`：输入 `input` f32 `[1,3,112,112]`（对齐 224²→112² 2× 下采样、可选亮度归一化、`(x-127.5)/127.5`），
//!   输出 `embedding` `[1,512]` → L2 归一化。
//!
//! 质量过滤：`score < 0.55` 丢弃；框短边 < 80px 丢弃；框长边/原图宽 < 1.5% 丢弃（低分框 < 0.8 还要求 ≥3%）；
//! 单图命中 > 20 张脸整张丢弃（宁可无脸也不产碎片）。全部阈值可用 `COLANAS_FACE_*` 覆盖（同名同义）。

use std::path::Path;

use ort::value::Tensor;

use crate::AiError;
use crate::config;
use crate::ffmpeg;
use crate::onnx;
use crate::preprocess::{alias_to_112, edgeface_chw, l2_normalize};

#[derive(Debug, Clone)]
pub struct FaceBox {
    pub left: i64,
    pub top: i64,
    pub width: i64,
    pub height: i64,
}

#[derive(Debug, Clone)]
pub struct FacePose {
    pub yaw: Option<f64>,
    pub roll: Option<f64>,
    pub iod: f64,
}

#[derive(Debug, Clone)]
pub struct Face {
    pub score: f64,
    pub quality: i64,
    pub pose: FacePose,
    pub emb: Vec<f32>,
    pub box_: Option<FaceBox>,
    pub img_width: u32,
    pub img_height: u32,
}

/// `Number(process.env.X ?? default)`：未设置用默认；设置了则按 JS `Number()`（空串=0，非法=NaN）。
fn env_num_or(name: &str, default: f64) -> f64 {
    match std::env::var(name) {
        Ok(v) => v
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .unwrap_or(f64::NAN),
        Err(_) => default,
    }
}

/// `String(process.env.COLANAS_FACE_LUMA_NORM ?? '1') !== '0'`
fn luma_norm_enabled() -> bool {
    match std::env::var("COLANAS_FACE_LUMA_NORM") {
        Ok(v) => v != "0",
        Err(_) => true,
    }
}

fn ort_err(e: impl std::fmt::Display) -> AiError {
    AiError::Ort(e.to_string())
}

fn round_to(x: f64, digits: u32) -> f64 {
    let f = 10f64.powi(digits as i32);
    (x * f).round() / f
}

/// 检测框是否可信（对齐 `faceBoxAcceptable`）。
fn face_box_acceptable(box_: Option<&FaceBox>, score: f64, img_width: u32) -> bool {
    let thresh = env_num_or("COLANAS_FACE_DET_SCORE", 0.55);
    if score < thresh {
        return false;
    }
    let Some(b) = box_ else {
        return true;
    };
    let min_box_px = env_num_or("COLANAS_FACE_MIN_BOX_PX", 80.0);
    let min_ratio = env_num_or("COLANAS_FACE_MIN_BOX_RATIO", 0.015);
    let loose = env_num_or("COLANAS_FACE_MIN_BOX_RATIO_LOOSE", 0.03);
    let strict = env_num_or("COLANAS_FACE_DET_STRICT", 0.8);
    let min_side = b.width.min(b.height) as f64;
    if min_box_px > 0.0 && min_side < min_box_px {
        return false;
    }
    let ratio = (b.width.max(b.height) as f64) / (img_width.max(1) as f64);
    if ratio < min_ratio {
        return false;
    }
    if score < strict && ratio < loose {
        return false;
    }
    true
}

/// 从 5 点关键点算姿态代理量（对齐 `computePoseFromKps`）：yaw 无量纲、|yaw|>8 视为跑飞不出值；
/// roll 单位度；iod 取整像素。
fn compute_pose_from_kps(
    kpss: &[i64],
    n: usize,
    face_index: usize,
    affine: &config::Affine,
) -> FacePose {
    let empty = FacePose {
        yaw: None,
        roll: None,
        iod: 0.0,
    };
    if n == 0 || kpss.is_empty() {
        return empty;
    }
    let stride = kpss.len() / n;
    if stride < 6 {
        return empty;
    }
    let base = face_index * stride;
    let scale = if affine.scale > 0.0 {
        affine.scale
    } else {
        1.0
    };
    let at = |k: usize| -> Option<(f64, f64)> {
        if base + k * 2 + 1 >= kpss.len() {
            return None;
        }
        let x = kpss[base + k * 2] as f64;
        let y = kpss[base + k * 2 + 1] as f64;
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        Some(((x - affine.pad_x) / scale, (y - affine.pad_y) / scale))
    };
    let (Some(le), Some(re), Some(nose)) = (at(0), at(1), at(2)) else {
        return empty;
    };
    let iod = (re.0 - le.0).hypot(re.1 - le.1);
    if iod <= 1e-3 {
        return empty;
    }
    let yaw = (nose.0 - (le.0 + re.0) / 2.0) / iod;
    let roll = (re.1 - le.1).atan2(re.0 - le.0) * 180.0 / std::f64::consts::PI;
    if !yaw.is_finite() || yaw.abs() > 8.0 {
        return empty;
    }
    FacePose {
        yaw: Some(round_to(yaw, 4)),
        roll: Some(round_to(roll, 2)),
        iod: iod.round(),
    }
}

/// 用已经解码好的检测尺度 raw RGB 跑人脸管线（`pre.raw` 分支）。
pub fn faces_from_raw(raw: &[u8], size: u32, ow: u32, oh: u32) -> Result<Vec<Face>, AiError> {
    let sz = size as usize;
    let need = sz * sz * 3;
    if raw.len() < need {
        return Err(AiError::BadParam("det raw too short"));
    }
    let affine = config::affine_of(ow, oh, size);
    let lmk_path = config::model_root()
        .join("faces")
        .join("faceLandMark")
        .join("faceLandMark.onnx");
    let lmk = onnx::session("lmk", &lmk_path)?;

    // 检测：HWC uint8，无 batch 维
    let (n, scores, bboxes, kpss, aligns) = {
        let mut guard = lmk.lock().unwrap_or_else(|e| e.into_inner());
        let tensor = Tensor::from_array(([sz, sz, 3], raw[..need].to_vec())).map_err(ort_err)?;
        let outputs = guard
            .run(ort::inputs!["input" => tensor])
            .map_err(ort_err)?;
        let (_, scores) = outputs["scores"]
            .try_extract_tensor::<f32>()
            .map_err(ort_err)?;
        let (_, bboxes) = outputs["bboxes"]
            .try_extract_tensor::<i64>()
            .map_err(ort_err)?;
        let (_, kpss) = outputs["kpss"]
            .try_extract_tensor::<i64>()
            .map_err(ort_err)?;
        let (_, aligns) = outputs["align_imgs"]
            .try_extract_tensor::<u8>()
            .map_err(ort_err)?;
        let n = aligns.len() / (224 * 224 * 3);
        if n == 0 {
            return Ok(Vec::new());
        }
        (
            n,
            scores.to_vec(),
            bboxes.to_vec(),
            kpss.to_vec(),
            aligns.to_vec(),
        )
    };

    let ef_path = config::model_root()
        .join("faces")
        .join("edgeface")
        .join("model.onnx");
    let ef = onnx::session("edgeface", &ef_path)?;
    let luma_norm = luma_norm_enabled();

    let mut result: Vec<Face> = Vec::new();
    for i in 0..n.min(64) {
        let score = scores.get(i).copied().unwrap_or(0.0) as f64;

        // 先算框 / 过质量门，再提特征：低分纹理误检不白跑 EdgeFace
        let box_ = if bboxes.len() >= (i + 1) * 4 {
            let x1 = (bboxes[i * 4] as f64 - affine.pad_x) / affine.scale;
            let y1 = (bboxes[i * 4 + 1] as f64 - affine.pad_y) / affine.scale;
            let x2 = (bboxes[i * 4 + 2] as f64 - affine.pad_x) / affine.scale;
            let y2 = (bboxes[i * 4 + 3] as f64 - affine.pad_y) / affine.scale;
            let left = x1.min(x2).round().clamp(0.0, ow as f64) as i64;
            let top = y1.min(y2).round().clamp(0.0, oh as f64) as i64;
            let right = x1.max(x2).round().clamp(0.0, ow as f64) as i64;
            let bottom = y1.max(y2).round().clamp(0.0, oh as f64) as i64;
            let w = (right - left).max(1);
            let h = (bottom - top).max(1);
            Some(FaceBox {
                left,
                top,
                width: w,
                height: h,
            })
        } else {
            None
        };
        if !face_box_acceptable(box_.as_ref(), score, ow) {
            continue;
        }

        // align_imgs: [N,224,224,3] uint8 → 112² + (x-127.5)/127.5 → EdgeFace 512 维
        let start = i * 224 * 224 * 3;
        let aligned = &aligns[start..(start + 224 * 224 * 3).min(aligns.len())];
        let rgb112 = alias_to_112(aligned, luma_norm);
        let data = edgeface_chw(&rgb112);
        let tensor = Tensor::from_array(([1usize, 3, 112, 112], data)).map_err(ort_err)?;
        let emb = {
            let mut guard = ef.lock().unwrap_or_else(|e| e.into_inner());
            let outputs = guard
                .run(ort::inputs!["input" => tensor])
                .map_err(ort_err)?;
            let (_, e) = outputs["embedding"]
                .try_extract_tensor::<f32>()
                .map_err(ort_err)?;
            l2_normalize(e)
        };

        result.push(Face {
            score,
            quality: (score * 100.0).round() as i64,
            pose: compute_pose_from_kps(&kpss, n, i, &affine),
            emb,
            box_,
            img_width: ow,
            img_height: oh,
        });
    }
    // 整张都是图案 / 海报纹理时候选爆炸：宁可这张不产出人脸，也不制造碎片
    let max_faces = env_num_or("COLANAS_FACE_MAX_PER_IMAGE", 20.0);
    if max_faces > 0.0 && result.len() as f64 > max_faces {
        return Ok(Vec::new());
    }
    Ok(result)
}

/// 文件级人脸管线：ffprobe 取原图尺寸（失败回退 640×640）→ detectSize → ffmpeg raw → [`faces_from_raw`]。
pub fn faces_from_file(src: &Path) -> Result<Vec<Face>, AiError> {
    let ffmpeg = config::find_ffmpeg().ok_or(AiError::NoFfmpeg)?;
    let size0 = config::find_ffprobe().and_then(|p| ffmpeg::probe_size(&p, src));
    let (ow, oh) = size0.unwrap_or((640, 640));
    let size = config::detect_size(ow, oh);
    let raw = ffmpeg::raw_rgb(&ffmpeg, src, size)?;
    faces_from_raw(&raw, size, ow, oh)
}

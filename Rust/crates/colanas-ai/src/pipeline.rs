//! 分析编排（对照 `sidecars/photo-ai/main.js::analyze`）：一次解码多路输出 + 人脸 / CLIP 特征 /
//! 场景融合 / OCR / 活动识别，输出 JSON 结构与侧车逐字段一致。
//!
//! 侧车 `analyze(params)` 的默认开关：`faces/scenes/embed` 默认开，`ocr/activity` 默认关
//! （由调用方显式 `ocr:true` / `activity:true` 打开）。`scene` 推理异常不抛出，按侧车兜底为
//! `scenes=[]` 且 `sceneGate={exit:'unknown',reason:'scene_error',score:0,margin:0,scorable:null}`。

use std::path::Path;

use serde_json::{Value, json};

use crate::AiError;
use crate::activity;
use crate::config;
use crate::faces;
use crate::ffmpeg::{self, DecodeJob};
use crate::ocr;
use crate::scene;
use crate::vision;

#[derive(Debug, Clone)]
pub struct AnalyzeParams {
    pub faces: bool,
    pub scenes: bool,
    pub embed: bool,
    pub ocr: bool,
    pub activity: bool,
    pub threshold: Option<f64>,
    pub top_k: Option<usize>,
}

impl Default for AnalyzeParams {
    fn default() -> Self {
        AnalyzeParams {
            faces: true,
            scenes: true,
            embed: true,
            ocr: false,
            activity: false,
            threshold: None,
            top_k: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AnalyzeResult {
    pub faces: Vec<faces::Face>,
    pub scenes: Vec<scene::SceneItem>,
    pub scene_gate: Option<scene::SceneGate>,
    pub embedding: Vec<f32>,
    pub ocr: Option<ocr::OcrResult>,
    pub activity: Option<activity::ActivityResult>,
}

fn face_json(f: &faces::Face) -> Value {
    let bx = f
        .box_
        .as_ref()
        .map(|b| json!({"left": b.left, "top": b.top, "width": b.width, "height": b.height}));
    json!({
        "score": f.score,
        "quality": f.quality,
        "pose": {"yaw": f.pose.yaw, "roll": f.pose.roll, "iod": f.pose.iod},
        "emb": f.emb,
        "box": bx,
        "imgWidth": f.img_width,
        "imgHeight": f.img_height
    })
}

fn scene_gate_json(g: &scene::SceneGate) -> Value {
    json!({
        "exit": g.exit,
        "reason": g.reason,
        "score": g.score,
        "margin": g.margin,
        "scorable": g.scorable
    })
}

fn ocr_json(r: &ocr::OcrResult) -> Value {
    let lines: Vec<Value> = r
        .lines
        .iter()
        .map(|l| {
            json!({
                "text": l.text,
                "score": l.score,
                "box": {"x": l.box_.x, "y": l.box_.y, "w": l.box_.w, "h": l.box_.h}
            })
        })
        .collect();
    json!({"text": r.text, "lines": lines})
}

fn activity_json(r: &activity::ActivityResult) -> Value {
    let labels: Vec<Value> = r
        .labels
        .iter()
        .map(|l| json!({"key": l.key, "label": l.label, "score": l.score}))
        .collect();
    json!({"labels": labels, "topScore": r.top_score, "hasActivity": r.has_activity})
}

impl AnalyzeResult {
    /// 与侧车 `analyze` 返回值同键名/同结构（faces/scenes/sceneGate/embedding/ocr/activity）。
    pub fn to_json(&self) -> Value {
        json!({
            "faces": self.faces.iter().map(face_json).collect::<Vec<_>>(),
            "scenes": self.scenes.iter().map(|s| json!({"label": s.label, "score": s.score})).collect::<Vec<_>>(),
            "sceneGate": self.scene_gate.as_ref().map(scene_gate_json),
            "embedding": self.embedding,
            "ocr": self.ocr.as_ref().map(ocr_json),
            "activity": self.activity.as_ref().map(activity_json),
        })
    }
}

/// `analyze(params)`。
pub fn analyze(src: &Path, params: &AnalyzeParams) -> Result<AnalyzeResult, AiError> {
    if !src.is_file() {
        return Err(AiError::NoSrc);
    }
    let ffmpeg = config::find_ffmpeg().ok_or(AiError::NoFfmpeg)?;
    let want_faces = params.faces;
    let want_scenes = params.scenes;
    let want_embed = params.embed;
    let want_ocr = params.ocr;
    let want_activity = params.activity;

    let size0: Option<(u32, u32)> =
        config::find_ffprobe().and_then(|p| ffmpeg::probe_size(&p, src));
    let ow = size0.map(|s| s.0).unwrap_or(0);
    let oh = size0.map(|s| s.1).unwrap_or(0);
    let det_size = if want_faces {
        config::detect_size(if ow > 0 { ow } else { 640 }, if oh > 0 { oh } else { 640 })
    } else {
        0
    };
    let ocr_geo = if want_ocr && ow > 0 {
        Some(ocr::geometry(ow, oh))
    } else {
        None
    };

    // ── 一次解码，多路输出 ────────────────────────────────────────────
    let mut jobs: Vec<DecodeJob> = Vec::new();
    if want_faces {
        jobs.push(DecodeJob {
            key: "det".to_string(),
            bytes: (det_size as usize) * (det_size as usize) * 3,
            filter: format!(
                "scale={det_size}:{det_size}:force_original_aspect_ratio=decrease,pad={det_size}:{det_size}:(ow-iw)/2:(oh-ih)/2,format=rgb24"
            ),
        });
    }
    if want_scenes || want_embed {
        jobs.push(DecodeJob {
            key: "clip".to_string(),
            bytes: 224 * 224 * 3,
            filter: "scale=224:224:force_original_aspect_ratio=decrease,pad=224:224:(ow-iw)/2:(oh-ih)/2,format=rgb24".to_string(),
        });
    }
    if want_activity {
        jobs.push(DecodeJob {
            key: "act".to_string(),
            bytes: 224 * 224 * 3,
            filter: "scale=224:224:force_original_aspect_ratio=increase,crop=224:224,format=rgb24"
                .to_string(),
        });
    }
    if want_ocr && let Some((det_w, det_h)) = ocr_geo {
        jobs.push(DecodeJob {
            key: "ocr".to_string(),
            bytes: (det_w as usize) * (det_h as usize) * 3,
            filter: format!("scale={det_w}:{det_h},format=rgb24"),
        });
    }
    // 个别文件的 filtergraph 不兼容（如部分 HEIC）→ 退回逐路解码（与侧车一致）
    let frames: Option<std::collections::HashMap<String, Vec<u8>>> = if jobs.is_empty() {
        None
    } else {
        match ffmpeg::decode_many(&ffmpeg, src, &jobs) {
            Ok(m) => Some(m),
            Err(e) => {
                crate::elog!("[photo-ai] multi-decode failed, fallback: {e}");
                None
            }
        }
    };

    let mut result = AnalyzeResult {
        faces: Vec::new(),
        scenes: Vec::new(),
        scene_gate: None,
        embedding: Vec::new(),
        ocr: None,
        activity: None,
    };

    if want_faces {
        let raw = match frames.as_ref().and_then(|m| m.get("det")) {
            Some(r) if r.len() >= (det_size as usize) * (det_size as usize) * 3 => r.clone(),
            _ => ffmpeg::raw_rgb(&ffmpeg, src, det_size)?,
        };
        let (fow, foh) = size0.unwrap_or((640, 640));
        result.faces = faces::faces_from_raw(&raw, det_size, fow, foh)?;
    }

    let clip_rgb: Option<Vec<u8>> = if want_scenes || want_embed {
        Some(match frames.as_ref().and_then(|m| m.get("clip")) {
            Some(r) => r.clone(),
            None => ffmpeg::raw_rgb(&ffmpeg, src, 224)?,
        })
    } else {
        None
    };

    // 场景与 embedding 共用同一份 CLIP 视觉特征：先算嵌入，再做双路融合
    let img_emb: Vec<f32> = match &clip_rgb {
        Some(rgb) => vision::clip_embed_rgb(rgb)?,
        None => Vec::new(),
    };
    if want_embed {
        result.embedding = img_emb.clone();
    }
    if want_scenes {
        let rgb = clip_rgb.as_deref().unwrap_or(&[]);
        match scene::classify_scene(rgb, &img_emb) {
            Ok((items, gate)) => {
                result.scenes = items;
                result.scene_gate = Some(gate);
            }
            Err(e) => {
                crate::elog!("[photo-ai] scene blend failed: {e}");
                result.scenes = Vec::new();
                result.scene_gate = Some(scene::scene_error_gate());
            }
        }
    }
    if want_ocr {
        let pre = frames
            .as_ref()
            .and_then(|m| m.get("ocr"))
            .map(|v| v.as_slice());
        result.ocr = Some(ocr::recognize(src, size0, pre)?);
    }
    if want_activity {
        let rgb = match frames.as_ref().and_then(|m| m.get("act")) {
            Some(r) => r.clone(),
            None => activity::raw_rgb_cover(&ffmpeg, src)?,
        };
        result.activity = Some(activity::score_rgb(&rgb, params.threshold, params.top_k)?);
    }
    Ok(result)
}

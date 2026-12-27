//! 活动识别（SigLIP2 零样本；对照 `sidecars/photo-ai/activity.js`）。
//!
//! 口径：
//! - 预处理：整图 224×224 **cover**（`scale=224:224:force_original_aspect_ratio=increase,crop=224:224`，注意用 `-vf`），
//!   mean/std = 0.5；
//! - 文本塔离线：`activity/act_text_embeds.bin` 27×768 预计算嵌入，运行时只跑视觉塔（输入 `pixel_values`，
//!   输出取名字含 pooler/image_embeds/embeds 的，否则最后一个）；
//! - 相似度 = 归一化图像嵌入 · 文本嵌入；阈值 τ = `COLANAS_ACTIVITY_THRESHOLD || 0.078`，≥τ 判有活动；
//! - 中文 labels 只用于展示，判定只用英文 key。

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use ort::value::Tensor;

use crate::AiError;
use crate::config;
use crate::onnx;

const INPUT_SIZE: u32 = 224;
const MEAN: f64 = 0.5;
const STD: f64 = 0.5;

#[derive(Debug, Clone)]
pub struct ActivityLabel {
    pub key: String,
    pub label: String,
    pub score: f64,
}

#[derive(Debug, Clone)]
pub struct ActivityResult {
    pub labels: Vec<ActivityLabel>,
    pub top_score: f64,
    pub has_activity: bool,
}

struct ActivityState {
    dim: usize,
    count: usize,
    keys: Vec<String>,
    labels: Vec<String>,
    text_embeds: Vec<f32>,
}

fn dir() -> PathBuf {
    config::model_root().join("activity")
}

fn vision_file() -> Option<PathBuf> {
    [
        "siglip2_vision_q4f16.onnx",
        "siglip2_vision_int8.onnx",
        "siglip2_vision_fp16.onnx",
    ]
    .iter()
    .map(|n| dir().join(n))
    .find(|p| p.is_file())
}

/// `activity.available()`。
pub fn available() -> bool {
    let d = dir();
    vision_file().is_some()
        && d.join("act_text_embeds.bin").is_file()
        && d.join("act_candidates.json").is_file()
}

fn read_f32_le(bytes: &[u8]) -> Vec<f32> {
    {
        let mut out = Vec::with_capacity(bytes.len() / 4);
        let mut i = 0;
        while i + 3 < bytes.len() {
            out.push(f32::from_le_bytes([
                bytes[i],
                bytes[i + 1],
                bytes[i + 2],
                bytes[i + 3],
            ]));
            i += 4;
        }
        out
    }
}

fn state() -> Result<&'static ActivityState, AiError> {
    static STATE: OnceLock<Result<ActivityState, String>> = OnceLock::new();
    let res = STATE.get_or_init(|| {
        if !available() {
            return Err("activity model not available".to_string());
        }
        let d = dir();
        let meta: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(d.join("act_candidates.json"))
                .map_err(|e| format!("act_candidates.json: {e}"))?,
        )
        .map_err(|e| format!("act_candidates.json: {e}"))?;
        let dim = meta.get("dim").and_then(|v| v.as_f64()).unwrap_or(0.0) as usize;
        let count = meta.get("count").and_then(|v| v.as_f64()).unwrap_or(0.0) as usize;
        let bin = std::fs::read(d.join("act_text_embeds.bin"))
            .map_err(|e| format!("act_text_embeds.bin: {e}"))?;
        let text_embeds = read_f32_le(&bin);
        if dim == 0 || count == 0 || text_embeds.len() != dim * count {
            return Err("activity text embeddings size mismatch".to_string());
        }
        let str_list = |key: &str| -> Vec<String> {
            meta.get(key)
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .map(|x| x.as_str().unwrap_or("").to_string())
                        .collect()
                })
                .unwrap_or_default()
        };
        Ok(ActivityState {
            dim,
            count,
            keys: str_list("keys"),
            labels: str_list("labels"),
            text_embeds,
        })
    });
    match res {
        Ok(s) => Ok(s),
        Err(e) => Err(AiError::Model(e.clone())),
    }
}

/// 阈值：`Number(process.env.COLANAS_ACTIVITY_THRESHOLD || 0.078)`（未设置/空串走 0.078）。
pub fn threshold() -> f64 {
    match std::env::var("COLANAS_ACTIVITY_THRESHOLD") {
        Ok(v) if !v.is_empty() => match v.trim().parse::<f64>() {
            Ok(n) if n.is_finite() => n,
            _ => 0.078,
        },
        _ => 0.078,
    }
}

/// cover 224×224 RGB24（对照 `activity.js::rgb224`：`-vf scale=224:224:force_original_aspect_ratio=increase,crop=224:224`）。
pub fn raw_rgb_cover(ffmpeg: &Path, src: &Path) -> Result<Vec<u8>, AiError> {
    use std::process::{Command, Stdio};
    let need = (INPUT_SIZE * INPUT_SIZE * 3) as usize;
    let vf = format!(
        "scale={INPUT_SIZE}:{INPUT_SIZE}:force_original_aspect_ratio=increase,crop={INPUT_SIZE}:{INPUT_SIZE}"
    );
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(src)
        .args([
            "-vf",
            &vf,
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output()?;
    if !out.status.success() || out.stdout.len() < need {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: String = err
            .chars()
            .rev()
            .take(200)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        return Err(AiError::Ffmpeg {
            code: out.status.code(),
            detail: format!("raw failed: {tail}"),
        });
    }
    Ok(out.stdout[..need].to_vec())
}

fn chw_05(rgb: &[u8]) -> Vec<f32> {
    let size = INPUT_SIZE as usize;
    let hw = size * size;
    let mut out = vec![0.0_f32; 3 * hw];
    for i in 0..hw {
        let base = i * 3;
        // f64 中间运算 + 末尾舍入一次，对齐 `activity.js` 写入 Float32Array 的 JS double 语义
        out[i] = ((rgb[base] as f64 / 255.0 - MEAN) / STD) as f32;
        out[hw + i] = ((rgb[base + 1] as f64 / 255.0 - MEAN) / STD) as f32;
        out[2 * hw + i] = ((rgb[base + 2] as f64 / 255.0 - MEAN) / STD) as f32;
    }
    out
}

fn l2(vec: &[f32]) -> Vec<f32> {
    let sum: f32 = vec.iter().map(|v| v * v).sum();
    let n = if sum > 0.0 { sum.sqrt() } else { 1.0 };
    vec.iter().map(|v| v / n).collect()
}

fn round4(x: f64) -> f64 {
    (x * 1e4).round() / 1e4
}

/// 用已解码的 224² cover RGB 做活动打分（`opts.rgb` 分支）。
pub fn score_rgb(
    rgb: &[u8],
    threshold_override: Option<f64>,
    top_k_override: Option<usize>,
) -> Result<ActivityResult, AiError> {
    let need = (INPUT_SIZE * INPUT_SIZE * 3) as usize;
    if rgb.len() < need {
        return Err(AiError::BadParam("activity rgb too short"));
    }
    let st = state()?;
    let vf =
        vision_file().ok_or_else(|| AiError::Model("activity vision model missing".to_string()))?;
    let sess = onnx::session("activity", &vf)?;
    let data = chw_05(&rgb[..need]);
    let tensor = Tensor::from_array(([1usize, 3, 224, 224], data))
        .map_err(|e| AiError::Ort(e.to_string()))?;
    let emb = {
        let mut guard = sess.lock().unwrap_or_else(|e| e.into_inner());
        let out_name: String = {
            let outputs = guard.outputs();
            let names: Vec<&str> = outputs.iter().map(|o| o.name()).collect();
            names
                .iter()
                .find(|n| {
                    let lower = n.to_ascii_lowercase();
                    lower.contains("pooler")
                        || lower.contains("image_embeds")
                        || lower.contains("embeds")
                })
                .map(|s| s.to_string())
                .or_else(|| names.last().map(|s| s.to_string()))
                .ok_or_else(|| AiError::Model("activity model has no outputs".to_string()))?
        };
        let outputs = guard
            .run(ort::inputs!["pixel_values" => tensor])
            .map_err(|e| AiError::Ort(e.to_string()))?;
        let (_, arr) = outputs[out_name.as_str()]
            .try_extract_tensor::<f32>()
            .map_err(|e| AiError::Ort(e.to_string()))?;
        l2(arr)
    };

    let dim = st.dim;
    let count = st.count;
    let mut sims: Vec<(usize, f64)> = (0..count)
        .map(|i| {
            let base = i * dim;
            let mut dot = 0.0_f64;
            for d in 0..dim.min(emb.len()) {
                dot += emb[d] as f64 * st.text_embeds[base + d] as f64;
            }
            (i, dot)
        })
        .collect();
    sims.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    let threshold = threshold_override
        .filter(|t| *t != 0.0 && t.is_finite())
        .unwrap_or_else(threshold);
    let top_k = top_k_override
        .filter(|k| *k > 0)
        .unwrap_or(3)
        .min(count)
        .max(1);
    let labels: Vec<ActivityLabel> = sims
        .iter()
        .take(top_k)
        .map(|(i, sim)| {
            let key = st.keys.get(*i).cloned().unwrap_or_default();
            let label = st.labels.get(*i).cloned().unwrap_or_else(|| key.clone());
            ActivityLabel {
                key,
                label,
                score: round4(*sim),
            }
        })
        .collect();
    let top_score = labels.first().map(|l| l.score).unwrap_or(0.0);
    Ok(ActivityResult {
        labels,
        top_score,
        has_activity: top_score >= threshold,
    })
}

/// 文件级活动打分：内部 cover 解码 224² RGB 再推理（`activity.score(src, ffmpeg)`）。
pub fn score_file(
    src: &Path,
    threshold_override: Option<f64>,
    top_k_override: Option<usize>,
) -> Result<ActivityResult, AiError> {
    let ffmpeg = config::find_ffmpeg().ok_or(AiError::NoFfmpeg)?;
    let rgb = raw_rgb_cover(&ffmpeg, src)?;
    score_rgb(&rgb, threshold_override, top_k_override)
}

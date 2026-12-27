//! 场景识别 v2（对照 `sidecars/photo-ai/scene-blend.js` + `main.js::sceneAssets/scenes`）：
//! CLIP 开放词表 + Places365 闭集「双路融合 + 类先验校正 + 开放集门控」。
//!
//! - `sceneAssets()`：读 `clip/text_embeds.json` + `text_embeds.bin`（按标签存放的 512 维 CLIP 文本嵌入，
//!   加载后 L2 归一化；数量与 labels 不一致直接报错），可选 `clip/scene_scorable_head.json`；
//! - `scorableScore(emb, head)`：`w·x + b`（x 为 L2 归一化图像嵌入）；
//! - `blendScene(...)`：CLIP z-score+温度 softmax、Places logit adjustment+温度 softmax，
//!   两路各取前 `max(20, topK*4)` 合并且按 `clipWeight` 加权后重归一化，再按门控出
//!   confident / ambiguous / unknown 三态与 `gate.reason`。
//!
//! 所有阈值可用 `SCENE_*` 环境变量覆盖（与 JS `DEFAULTS` 同义同默认）。

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use crate::AiError;
use crate::config;
use crate::preprocess::cosine;
use crate::vision;

#[derive(Debug, Clone)]
pub struct SceneLabel {
    pub label: String,
    pub vec: Vec<f32>,
}

#[derive(Debug, Clone)]
pub struct ScorableHead {
    pub w: Vec<f32>,
    pub b: f64,
    pub threshold: f64,
}

#[derive(Debug, Clone)]
pub struct SceneAssets {
    pub labels: Vec<SceneLabel>,
    pub head: Option<ScorableHead>,
}

#[derive(Debug, Clone)]
pub struct ClipScore {
    pub label: String,
    pub score: f64,
}

#[derive(Debug, Clone)]
pub struct PlacesLogit {
    pub label: String,
    pub logit: f64,
}

#[derive(Debug, Clone)]
pub struct SceneItem {
    pub label: String,
    pub score: f64,
}

#[derive(Debug, Clone)]
pub struct SceneGate {
    pub exit: String,
    pub reason: String,
    pub score: f64,
    pub margin: f64,
    pub scorable: Option<bool>,
}

#[derive(Debug, Clone, Copy)]
pub struct SceneParams {
    pub clip_weight: f64,
    pub clip_temp: f64,
    pub places_temp: f64,
    pub places_prior_beta: f64,
    pub high_threshold: f64,
    pub low_threshold: f64,
    pub margin_threshold: f64,
    pub top_k: f64,
    pub alt_ratio: f64,
}

impl Default for SceneParams {
    fn default() -> Self {
        SceneParams {
            clip_weight: 0.55,
            clip_temp: 2.0,
            places_temp: 1.0,
            places_prior_beta: 1.0,
            high_threshold: 0.2,
            low_threshold: 0.1,
            margin_threshold: 0.015,
            top_k: 3.0,
            alt_ratio: 0.3,
        }
    }
}

/// 对齐 `scene-blend.js::num`：`Number(process.env[name])`，非有限数落回默认值。
/// （注意 JS 里未设置 → `Number(undefined)=NaN` → 默认；设置为空串 → `Number('')=0` 也是有限数。）
fn env_num(name: &str, fallback: f64) -> f64 {
    match std::env::var(name) {
        Ok(v) => match v.trim().parse::<f64>() {
            Ok(n) if n.is_finite() => n,
            _ => fallback,
        },
        Err(_) => fallback,
    }
}

impl SceneParams {
    pub fn from_env() -> Self {
        let d = SceneParams::default();
        SceneParams {
            clip_weight: env_num("SCENE_CLIP_WEIGHT", d.clip_weight),
            clip_temp: env_num("SCENE_CLIP_TEMP", d.clip_temp),
            places_temp: env_num("SCENE_PLACES_TEMP", d.places_temp),
            places_prior_beta: env_num("SCENE_PLACES_PRIOR_BETA", d.places_prior_beta),
            high_threshold: env_num("SCENE_HIGH", d.high_threshold),
            low_threshold: env_num("SCENE_LOW", d.low_threshold),
            margin_threshold: env_num("SCENE_MARGIN", d.margin_threshold),
            top_k: env_num("SCENE_TOPK", d.top_k),
            alt_ratio: env_num("SCENE_ALT_RATIO", d.alt_ratio),
        }
    }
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

fn l2_normalize_f32(vec: &[f32]) -> Vec<f32> {
    let n: f32 = vec.iter().map(|v| v * v).sum::<f32>().sqrt();
    let n = if n > 0.0 { n } else { 1.0 };
    vec.iter().map(|v| v / n).collect()
}

/// 加载 CLIP 场景词表资产（`sceneAssets()`）。
pub fn scene_assets() -> Result<&'static SceneAssets, AiError> {
    static ASSETS: OnceLock<Result<SceneAssets, String>> = OnceLock::new();
    let res = ASSETS.get_or_init(|| {
        let dir = config::model_root().join("clip");
        let meta_path = dir.join("text_embeds.json");
        let meta_text = std::fs::read_to_string(&meta_path)
            .map_err(|e| format!("{}: {e}", meta_path.display()))?;
        let meta: serde_json::Value =
            serde_json::from_str(&meta_text).map_err(|e| format!("text_embeds.json: {e}"))?;
        let dim = meta
            .get("dim")
            .and_then(|v| v.as_f64())
            .filter(|d| *d > 0.0)
            .unwrap_or(512.0) as usize;
        let label_list: Vec<String> = meta
            .get("labels")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|x| x.as_str().unwrap_or("").to_string())
                    .collect()
            })
            .unwrap_or_default();
        let bin_path = dir.join("text_embeds.bin");
        let bin = std::fs::read(&bin_path).map_err(|e| format!("{}: {e}", bin_path.display()))?;
        let n = bin.len() / (dim * 4);
        if n != label_list.len() {
            return Err(format!(
                "scene assets mismatch: labels={} embeds={n}",
                label_list.len()
            ));
        }
        let floats = read_f32_le(&bin);
        let mut labels = Vec::with_capacity(label_list.len());
        for (i, label) in label_list.into_iter().enumerate() {
            let raw = &floats[i * dim..(i + 1) * dim];
            labels.push(SceneLabel {
                label,
                vec: l2_normalize_f32(raw),
            });
        }
        // scorable head 可选：缺失退化为「100% 出标签」的老行为
        let head = std::fs::read_to_string(dir.join("scene_scorable_head.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .and_then(|h| {
                let w: Vec<f32> = h
                    .get("w")
                    .and_then(|v| v.as_array())?
                    .iter()
                    .map(|x| x.as_f64().unwrap_or(0.0) as f32)
                    .collect();
                Some(ScorableHead {
                    w,
                    b: h.get("b").and_then(|v| v.as_f64()).unwrap_or(0.0),
                    threshold: h.get("threshold").and_then(|v| v.as_f64()).unwrap_or(0.0),
                })
            });
        Ok(SceneAssets { labels, head })
    });
    match res {
        Ok(a) => Ok(a),
        Err(e) => Err(AiError::Model(e.clone())),
    }
}

/// 可判性 head：`score = w·x + b`，x 为 L2 归一化图像嵌入；维度不匹配返回 None。
pub fn scorable_score(embedding: &[f32], head: &ScorableHead) -> Option<f64> {
    if head.w.len() != embedding.len() {
        return None;
    }
    let mut s = head.b;
    for (i, e) in embedding.iter().enumerate() {
        s += head.w[i] as f64 * *e as f64;
    }
    Some(s)
}

fn zscore(values: &[f64]) -> Vec<f64> {
    let n = if values.is_empty() {
        1.0
    } else {
        values.len() as f64
    };
    let mean = values.iter().sum::<f64>() / n;
    let variance = values.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / n;
    let std = variance.sqrt();
    let std = if std > 0.0 { std } else { 1e-6 };
    values.iter().map(|v| (v - mean) / std).collect()
}

fn softmax(values: &[f64], temp: f64) -> Vec<f64> {
    let t = if temp > 0.0 { temp } else { 1.0 };
    let max = values.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let exps: Vec<f64> = values.iter().map(|v| ((v - max) / t).exp()).collect();
    let sum = exps.iter().sum::<f64>();
    let sum = if sum != 0.0 { sum } else { 1.0 };
    exps.iter().map(|v| v / sum).collect()
}

/// CLIP 侧：相似度 → z-score → 温度 softmax。
pub fn clip_distribution(clip_scores: &[ClipScore], temp: f64) -> Vec<ClipScore> {
    if clip_scores.is_empty() {
        return Vec::new();
    }
    let scores: Vec<f64> = clip_scores
        .iter()
        .map(|x| if x.score.is_finite() { x.score } else { 0.0 })
        .collect();
    let z = zscore(&scores);
    let probs = softmax(&z, temp);
    clip_scores
        .iter()
        .enumerate()
        .map(|(i, x)| ClipScore {
            label: x.label.clone(),
            score: probs[i],
        })
        .collect()
}

/// Places 侧：logit adjustment（减平均 logit）→ 温度 softmax。
pub fn places_distribution(
    places_logits: &[PlacesLogit],
    temp: f64,
    prior_beta: f64,
) -> Vec<ClipScore> {
    if places_logits.is_empty() {
        return Vec::new();
    }
    let logits: Vec<f64> = places_logits
        .iter()
        .map(|x| if x.logit.is_finite() { x.logit } else { 0.0 })
        .collect();
    let mean = logits.iter().sum::<f64>() / logits.len() as f64;
    let adjusted: Vec<f64> = logits.iter().map(|v| v - prior_beta * mean).collect();
    let probs = softmax(&adjusted, temp);
    places_logits
        .iter()
        .enumerate()
        .map(|(i, x)| ClipScore {
            label: x.label.clone(),
            score: probs[i],
        })
        .collect()
}

fn round6(x: f64) -> f64 {
    (x * 1e6).round() / 1e6
}

/// 双路融合 + 门控（对照 `blendScene`）。返回 `(items, gate)`。
pub fn blend_scene(
    clip_scores: &[ClipScore],
    places_logits: &[PlacesLogit],
    scorable: Option<f64>,
    scorable_threshold: Option<f64>,
    params: &SceneParams,
) -> (Vec<SceneItem>, SceneGate) {
    let clip = clip_distribution(clip_scores, params.clip_temp);
    let places = places_distribution(places_logits, params.places_temp, params.places_prior_beta);

    let candidates = ((params.top_k * 4.0).max(20.0)) as usize;
    let mut clip_sorted = clip.clone();
    clip_sorted.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    clip_sorted.truncate(candidates);
    let mut places_sorted = places.clone();
    places_sorted.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    places_sorted.truncate(candidates);

    // JS `new Map(clipTop.map(([l,s]) => [l,s]))` 语义：键的插入顺序取首次出现位置，
    // 但重复标签的**值会被后出现者覆盖**（排序后即较低分）。标签表存在重复中文名，必须照此覆盖。
    let mut clip_map: HashMap<&str, f64> = HashMap::new();
    let mut clip_order: Vec<&str> = Vec::new();
    for x in &clip_sorted {
        if !clip_map.contains_key(x.label.as_str()) {
            clip_order.push(x.label.as_str());
        }
        clip_map.insert(x.label.as_str(), x.score);
    }
    let mut places_map: HashMap<&str, f64> = HashMap::new();
    let mut places_order: Vec<&str> = Vec::new();
    for x in &places_sorted {
        if !places_map.contains_key(x.label.as_str()) {
            places_order.push(x.label.as_str());
        }
        places_map.insert(x.label.as_str(), x.score);
    }
    // JS Set([...clipMap.keys(), ...placesMap.keys()])：先 CLIP 候选顺序，再补 Places 独有的
    let mut labels: Vec<&str> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for l in clip_order.iter().chain(places_order.iter()) {
        if seen.insert(*l) {
            labels.push(*l);
        }
    }

    let w = params.clip_weight;
    let raw_fused: Vec<(&str, f64)> = labels
        .iter()
        .map(|label| {
            let c = clip_map.get(label).copied().unwrap_or(0.0);
            let p = places_map.get(label).copied().unwrap_or(0.0);
            (*label, w * c + (1.0 - w) * p)
        })
        .collect();
    let total_raw: f64 = raw_fused.iter().map(|x| x.1).sum();
    let total = if total_raw != 0.0 { total_raw } else { 1.0 };
    let mut fused: Vec<SceneItem> = raw_fused
        .iter()
        .map(|(label, raw)| SceneItem {
            label: (*label).to_string(),
            score: raw / total,
        })
        .collect();
    fused.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    if fused.is_empty() {
        return (
            Vec::new(),
            SceneGate {
                exit: "unknown".to_string(),
                reason: "no_signal".to_string(),
                score: 0.0,
                margin: 0.0,
                scorable: None,
            },
        );
    }

    let top = fused[0].clone();
    let second = fused.get(1).map(|x| x.score).unwrap_or(0.0);
    let margin = top.score - second;

    let scorable_bool = match (scorable, scorable_threshold) {
        (Some(s), Some(t)) => Some(s >= t),
        _ => None,
    };

    let mut exit = "confident";
    let mut reason = "ok";
    if scorable_bool == Some(false) {
        exit = "unknown";
        reason = "scorable_gate";
    } else if top.score < params.low_threshold {
        exit = "unknown";
        reason = "low_score";
    } else if top.score < params.high_threshold || margin < params.margin_threshold {
        exit = "ambiguous";
        reason = if margin < params.margin_threshold {
            "low_margin"
        } else {
            "mid_score"
        };
    }

    let limit = if params.top_k > 1.0 {
        params.top_k as usize
    } else {
        1
    };
    let items: Vec<SceneItem> = fused
        .iter()
        .take(limit)
        .enumerate()
        .filter(|(i, x)| *i == 0 || x.score >= top.score * params.alt_ratio)
        .map(|(_, x)| SceneItem {
            label: x.label.clone(),
            score: round6(x.score),
        })
        .collect();

    let gate = SceneGate {
        exit: exit.to_string(),
        reason: reason.to_string(),
        score: round6(top.score),
        margin: round6(margin),
        scorable: scorable_bool,
    };
    let items = if exit == "unknown" { Vec::new() } else { items };
    (items, gate)
}

/// `scenes(rgb224, imgEmb)`：Places365 logits + CLIP 词表余弦 → 双路融合与门控。
/// 与 JS 一致：场景资产/推理失败由调用方兜底为 `scenes=[]`、`gate={exit:'unknown', reason:'scene_error', score:0, margin:0, scorable:null}`。
pub fn classify_scene(
    rgb224: &[u8],
    img_emb: &[f32],
) -> Result<(Vec<SceneItem>, SceneGate), AiError> {
    let assets = scene_assets()?;
    let logits = vision::places_logits_rgb(rgb224)?;
    let labels = vision::places_labels()?;
    let places_logits: Vec<PlacesLogit> = (0..logits.len())
        .map(|i| {
            let label = labels.get(i).cloned().unwrap_or_else(|| format!("#{i}"));
            let logit = logits[i];
            PlacesLogit {
                label,
                logit: if logit.is_finite() { logit as f64 } else { 0.0 },
            }
        })
        .collect();
    let clip_scores: Vec<ClipScore> = assets
        .labels
        .iter()
        .map(|x| ClipScore {
            label: x.label.clone(),
            score: cosine(img_emb, &x.vec) as f64,
        })
        .collect();
    let scorable = assets
        .head
        .as_ref()
        .and_then(|h| scorable_score(img_emb, h));
    let threshold = assets.head.as_ref().map(|h| h.threshold);
    Ok(blend_scene(
        &clip_scores,
        &places_logits,
        scorable,
        threshold,
        &SceneParams::from_env(),
    ))
}

/// 场景错误兜底 gate（与 `main.js::analyze` 的 sceneError 出口逐字段一致）。
pub fn scene_error_gate() -> SceneGate {
    SceneGate {
        exit: "unknown".to_string(),
        reason: "scene_error".to_string(),
        score: 0.0,
        margin: 0.0,
        scorable: None,
    }
}

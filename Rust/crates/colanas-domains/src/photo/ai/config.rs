//! photo AI 配置（config 表 `photo.ai`）与运行中任务表。
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use colanas_http::state::KernelState;
use serde_json::{Value, json};

pub const AI_CONFIG_KEY: &str = "photo.ai";
pub const AI_DONE_BASE: i64 = 1;
pub const AI_DONE_OCR: i64 = 2;
pub const AI_DONE_ACTIVITY: i64 = 4;

#[derive(Debug, Clone)]
pub struct FaceTuning {
    pub match_sim: f64,
    pub min_votes: f64,
    pub threads: f64,
}

#[derive(Debug, Clone)]
pub struct PhotoAiConfig {
    pub face_enabled: bool,
    pub place_enabled: bool,
    pub activity_enabled: bool,
    pub ocr_enabled: bool,
    pub similar_enabled: bool,
    pub pet_enabled: bool,
    pub face_min_show_count: i64,
    pub gpu_prefer: bool,
    pub paused: bool,
    pub tuning: FaceTuning,
}

impl Default for PhotoAiConfig {
    fn default() -> Self {
        Self {
            face_enabled: true,
            place_enabled: true,
            activity_enabled: true,
            ocr_enabled: true,
            similar_enabled: false,
            pet_enabled: false,
            face_min_show_count: {
                let v = env_num("COLANAS_FACE_MIN_SHOW_COUNT", 3.0);
                if v != 0.0 { v.trunc() as i64 } else { 3 }
            },
            gpu_prefer: false,
            paused: false,
            tuning: FaceTuning {
                match_sim: {
                    let v = env_num("COLANAS_FACE_MATCH_SIM", 0.45);
                    if v != 0.0 { v } else { 0.45 }
                },
                min_votes: {
                    let v = env_num("COLANAS_FACE_MIN_VOTES", 2.0);
                    if v != 0.0 { v } else { 2.0 }
                },
                threads: 3.0,
            },
        }
    }
}

impl PhotoAiConfig {
    pub fn needed_mask(&self) -> i64 {
        AI_DONE_BASE
            | if self.ocr_enabled { AI_DONE_OCR } else { 0 }
            | if self.activity_enabled {
                AI_DONE_ACTIVITY
            } else {
                0
            }
    }
}

fn get_bool(raw: &Value, key: &str, def: bool) -> bool {
    raw.get(key).and_then(|v| v.as_bool()).unwrap_or(def)
}

fn get_num(raw: &Value, key: &str, def: f64) -> f64 {
    match raw.get(key) {
        Some(Value::Number(n)) => n.as_f64().filter(|x| x.is_finite()).unwrap_or(def),
        Some(Value::String(s)) => s
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|x| x.is_finite())
            .unwrap_or(def),
        _ => def,
    }
}

pub fn ai_config(state: &KernelState) -> PhotoAiConfig {
    let d = PhotoAiConfig::default();
    let Some(raw) = state.config.get(AI_CONFIG_KEY) else {
        return d;
    };
    let tuning = raw.get("tuning").cloned().unwrap_or(Value::Null);
    PhotoAiConfig {
        face_enabled: get_bool(&raw, "faceEnabled", d.face_enabled),
        place_enabled: get_bool(&raw, "placeEnabled", d.place_enabled),
        activity_enabled: get_bool(&raw, "activityEnabled", d.activity_enabled),
        ocr_enabled: get_bool(&raw, "ocrEnabled", d.ocr_enabled),
        similar_enabled: get_bool(&raw, "similarEnabled", d.similar_enabled),
        pet_enabled: get_bool(&raw, "petEnabled", d.pet_enabled),
        face_min_show_count: get_num(&raw, "faceMinShowCount", d.face_min_show_count as f64) as i64,
        gpu_prefer: get_bool(&raw, "gpuPrefer", d.gpu_prefer),
        paused: get_bool(&raw, "paused", d.paused),
        tuning: FaceTuning {
            match_sim: get_num(&tuning, "matchSim", d.tuning.match_sim),
            min_votes: get_num(&tuning, "minVotes", d.tuning.min_votes),
            threads: get_num(&tuning, "threads", d.tuning.threads),
        },
    }
}

pub fn config_json(cfg: &PhotoAiConfig) -> Value {
    json!({
        "faceEnabled": cfg.face_enabled,
        "placeEnabled": cfg.place_enabled,
        "activityEnabled": cfg.activity_enabled,
        "ocrEnabled": cfg.ocr_enabled,
        "similarEnabled": cfg.similar_enabled,
        "petEnabled": cfg.pet_enabled,
        "faceMinShowCount": cfg.face_min_show_count,
        "gpuPrefer": cfg.gpu_prefer,
        "paused": cfg.paused,
        "tuning": {
            "matchSim": cfg.tuning.match_sim,
            // TS 原实现里这两个字段是整数（JSON.stringify(2) => 2）；Rust 用 f64 直接序列化会变成 2.0，
            // 客户端按 int 解析会抛 "type 'double' is not a subtype of type 'int'"。
            "minVotes": cfg.tuning.min_votes.round() as i64,
            "threads": cfg.tuning.threads.round() as i64,
        },
    })
}

/// 对齐 `saveAiConfig`：在现有配置上合并补丁并落 `config` 表。
pub async fn save_ai_config(state: &KernelState, patch: &Value) -> PhotoAiConfig {
    let current = ai_config(state);
    let mut next = config_json(&current);
    if let (Some(p), Some(obj)) = (patch.as_object(), next.as_object_mut()) {
        for key in [
            "faceEnabled",
            "placeEnabled",
            "activityEnabled",
            "ocrEnabled",
            "similarEnabled",
            "petEnabled",
            "gpuPrefer",
            "paused",
        ] {
            if let Some(b) = p.get(key).and_then(|v| v.as_bool()) {
                obj.insert(key.to_string(), json!(b));
            }
        }
        if let Some(n) = p.get("faceMinShowCount").and_then(|v| v.as_f64()) {
            obj.insert("faceMinShowCount".into(), json!(n.round() as i64));
        }
        if let Some(t) = p.get("tuning").and_then(|v| v.as_object()) {
            if let Some(Value::Object(cur_t)) = obj.get_mut("tuning") {
                for key in ["matchSim", "minVotes", "threads"] {
                    if let Some(n) = t.get(key).and_then(|v| v.as_f64()) {
                        let v = if key == "matchSim" {
                            json!(n)
                        } else {
                            json!(n.round() as i64)
                        };
                        cur_t.insert(key.to_string(), v);
                    }
                }
            }
        }
    }
    if let Err(e) = state.config.set(AI_CONFIG_KEY, next).await {
        tracing::warn!(error = %e, "save photo.ai config failed");
    }
    ai_config(state)
}

fn running_map() -> &'static Mutex<HashMap<String, i64>> {
    static MAP: OnceLock<Mutex<HashMap<String, i64>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn note_ai_job(key: &str) {
    if let Ok(mut m) = running_map().lock() {
        m.insert(key.to_string(), now_ms());
    }
}

pub fn clear_ai_job(key: &str) {
    if let Ok(mut m) = running_map().lock() {
        m.remove(key);
    }
}

pub fn ai_job_running(key: &str) -> bool {
    let at = running_map()
        .lock()
        .ok()
        .and_then(|m| m.get(key).copied())
        .unwrap_or(0);
    at > 0 && now_ms() - at < 10 * 60_000
}

pub fn env_num(name: &str, fallback: f64) -> f64 {
    match std::env::var(name) {
        Ok(raw) if !raw.is_empty() => raw
            .parse::<f64>()
            .ok()
            .filter(|x| x.is_finite())
            .unwrap_or(fallback),
        _ => fallback,
    }
}

pub fn face_min_quality() -> f64 {
    env_num("COLANAS_FACE_MIN_QUALITY", 55.0)
}
pub fn face_claim_min_quality() -> f64 {
    env_num("COLANAS_FACE_CLAIM_MIN_QUALITY", 70.0)
}
pub fn face_claim_max_abs_yaw() -> f64 {
    env_num("COLANAS_FACE_CLAIM_MAX_ABS_YAW", 0.4)
}
pub fn face_max_group_faces_hard() -> f64 {
    env_num("COLANAS_FACE_MAX_GROUP_FACES_HARD", 0.0)
}
pub fn face_ambiguity_margin() -> f64 {
    env_num("COLANAS_FACE_AMBIGUITY_MARGIN", 0.04)
}
pub fn face_min_width_ratio() -> f64 {
    let v = env_num("COLANAS_FACE_MIN_WIDTH_RATIO", 0.015);
    if v > 0.0 { v } else { 0.015 }
}
/// 二轮收割（sweep）门槛（对齐 `photo/ai/config.ts`）。
/// 认领一致性门（TS FACE_CONSISTENCY_SIM，可用 COLANAS_FACE_CONSISTENCY_SIM 覆盖）。
pub fn face_consistency_sim() -> f64 {
    let v = env_num("COLANAS_FACE_CONSISTENCY_SIM", 0.58);
    if v != 0.0 { v } else { 0.58 }
}
/// 单张簇冷启动门（TS FACE_COLD_SIM，可用 COLANAS_FACE_COLD_SIM 覆盖；当前仅作调参口径保留）。
pub fn face_cold_sim() -> f64 {
    let v = env_num("COLANAS_FACE_COLD_SIM", 0.52);
    if v != 0.0 { v } else { 0.52 }
}
/// 近邻默认 K（TS FACE_NEIGHBOR_K，可用 COLANAS_FACE_NEIGHBOR_K 覆盖）。
pub fn face_neighbor_k() -> usize {
    let v = env_num("COLANAS_FACE_NEIGHBOR_K", 48.0);
    if v > 0.0 { v.trunc() as usize } else { 48 }
}
pub fn face_sweep_sim() -> f64 {
    env_num("COLANAS_FACE_SWEEP_SIM", 0.52)
}
pub fn face_sweep_margin() -> f64 {
    env_num("COLANAS_FACE_SWEEP_MARGIN", 0.03)
}
pub fn face_sweep_third_sim() -> f64 {
    env_num("COLANAS_FACE_SWEEP_THIRD_SIM", 0.5)
}
pub fn face_sweep_only_named() -> bool {
    env_num("COLANAS_FACE_SWEEP_ONLY_NAMED", 1.0) > 0.0
}
pub fn face_sweep_fragment_max() -> f64 {
    env_num("COLANAS_FACE_SWEEP_FRAGMENT_MAX", 2.0)
}
/// 簇级合并相似度下限（TS `CLUSTER_MERGE_SIM` = 0.76，可用 COLANAS_FACE_MERGE_SIM 覆盖）。
pub fn face_merge_sim() -> f64 {
    env_num("COLANAS_FACE_MERGE_SIM", 0.76)
}

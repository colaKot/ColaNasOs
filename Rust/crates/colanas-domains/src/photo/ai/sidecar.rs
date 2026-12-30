//! photo-ai 进程内引擎桥（P4-T3 接线）。
//!
//! 历史上 photo AI 通过 NDJSON 启动 Node `sidecars/photo-ai/main.js`；Rust 内核现在直接调用
//! `colanas-ai`（ort 同进程 + 模型缓存），保留原 `Sidecar::request(method, params, timeout)`
//! 调用面，避免 photo 域各路由大改。`COLANAS_PHOTO_AI_MOCK=1`（或指向 mock-photo-ai.js 的
//! `COLANAS_PHOTO_AI_SIDECAR`）仅用于 kernel-diff 确定性对照，不启动 Node。
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use colanas_ai::{activity, config, ocr, onnx, pipeline, semantic};
use colanas_http::state::KernelState;
use serde_json::{Map, Value, json};

use super::config::ai_config;

pub struct Sidecar;

fn mock_enabled() -> bool {
    if std::env::var("COLANAS_PHOTO_AI_MOCK").as_deref() == Ok("1") {
        return true;
    }
    match std::env::var("COLANAS_PHOTO_AI_SIDECAR") {
        Ok(p) => p
            .replace('\\', "/")
            .to_ascii_lowercase()
            .ends_with("mock-photo-ai.js"),
        Err(_) => false,
    }
}

pub fn ffmpeg_path() -> Option<String> {
    if let Ok(env) = std::env::var("COLANAS_FFMPEG") {
        let t = env.trim().to_string();
        if !t.is_empty() && Path::new(&t).is_file() {
            return Some(t);
        }
    }
    config::find_ffmpeg()
        .map(|p| p.to_string_lossy().to_string())
        .or_else(|| crate::video::ffmpeg_media::ffmpeg_bin_path())
}

pub fn model_root() -> String {
    config::model_root().to_string_lossy().to_string()
}

/// 与旧 `aiAvailable()` 对齐：禁用开关、ffmpeg、ORT 1.20 动态库、基础模型（人脸/场景/CLIP）。
pub fn ai_available() -> bool {
    if std::env::var("COLANAS_PHOTO_AI_DISABLED").as_deref() == Ok("1") {
        return false;
    }
    if mock_enabled() {
        return true;
    }
    if ffmpeg_path().is_none() || config::find_ort_dylib().is_none() {
        return false;
    }
    let root = config::model_root();
    [
        root.join("faces")
            .join("faceLandMark")
            .join("faceLandMark.onnx"),
        root.join("faces").join("edgeface").join("model.onnx"),
        root.join("places365").join("resnet50_places365.onnx"),
        root.join("places365").join("categories_places365.zh.txt"),
        root.join("clip").join("vision_model.onnx"),
    ]
    .iter()
    .all(|p| p.is_file())
}

static ENGINE: OnceLock<Arc<Sidecar>> = OnceLock::new();

pub async fn ensure_sidecar(state: &KernelState) -> Result<Arc<Sidecar>, String> {
    if !ai_available() {
        return Err("photo AI 不可用：缺少模型、ffmpeg 或 onnxruntime 运行库".to_string());
    }
    let cfg = ai_config(state);
    config::set_gpu_preference(cfg.gpu_prefer);
    Ok(ENGINE.get_or_init(|| Arc::new(Sidecar)).clone())
}

struct GpuInflightGuard(PathBuf);

impl Drop for GpuInflightGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// GPU 推理期间落一个 inflight 标记；若 DirectML 驱动把进程带走，标记会留在磁盘上，
/// 下次内核启动检测到后自动永久切回 CPU（logs/photo-ai-gpu.safe），避免反复崩溃。
fn gpu_inflight_guard(method: &str) -> Option<GpuInflightGuard> {
    if !config::best_eps().iter().any(|e| *e != "cpu") {
        return None;
    }
    let data_dir = std::env::var("COLANAS_DATA_DIR").ok()?;
    if data_dir.trim().is_empty() {
        return None;
    }
    let dir = PathBuf::from(data_dir).join("logs");
    let _ = std::fs::create_dir_all(&dir);
    let p = dir.join("photo-ai-gpu.inflight");
    let _ = std::fs::write(&p, format!("{}\n{}", std::process::id(), method));
    Some(GpuInflightGuard(p))
}

impl Sidecar {
    pub async fn request(
        &self,
        method: &str,
        params: Value,
        timeout_ms: u64,
    ) -> Result<Value, String> {
        if mock_enabled() {
            return mock_request(method, &params);
        }
        let _gpu_guard = gpu_inflight_guard(method);
        let method_s = method.to_string();
        let fut = tokio::task::spawn_blocking(move || dispatch(&method_s, &params));
        match tokio::time::timeout(Duration::from_millis(timeout_ms), fut).await {
            Ok(Ok(res)) => res,
            Ok(Err(e)) => Err(format!("photo-ai 任务失败: {e}")),
            Err(_) => Err(format!("photo-ai {method} 超时 {timeout_ms}ms")),
        }
    }
}

pub async fn stop_sidecar() {
    onnx::clear_sessions();
    config::clear_gpu_preference();
}

fn src_param(params: &Value) -> Result<PathBuf, String> {
    let src = params.get("src").and_then(Value::as_str).unwrap_or("");
    let p = PathBuf::from(src);
    if src.is_empty() || !p.is_file() {
        return Err("src not found".to_string());
    }
    Ok(p)
}

fn bool_param(params: &Value, key: &str, default: bool) -> bool {
    match params.get(key) {
        Some(Value::Bool(b)) => *b,
        _ => default,
    }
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

fn semantic_json(r: &semantic::SemanticResult) -> Value {
    let tags: Vec<Value> = r
        .tags
        .iter()
        .map(|t| json!({"label": t.label, "score": t.score, "hits": t.hits, "from": t.from}))
        .collect();
    let components: Vec<Value> = r
        .components
        .iter()
        .map(|c| json!({"key": c.key, "binding": c.binding, "tag": c.tag, "via": c.via}))
        .collect();
    let mut obj = json!({
        "ok": r.ok,
        "normalized": r.normalized,
        "components": components,
        "unmatched": r.unmatched,
        "tags": tags,
    });
    if let Some(reason) = &r.reason {
        obj["reason"] = json!(reason);
    }
    obj
}

fn dispatch(method: &str, params: &Value) -> Result<Value, String> {
    match method {
        "analyze" => {
            let src = src_param(params)?;
            let mut p = pipeline::AnalyzeParams {
                faces: bool_param(params, "faces", true),
                scenes: bool_param(params, "scenes", true),
                embed: bool_param(params, "embed", true),
                ocr: bool_param(params, "ocr", false),
                activity: bool_param(params, "activity", false),
                threshold: params.get("threshold").and_then(Value::as_f64),
                top_k: params
                    .get("topK")
                    .or_else(|| params.get("top_k"))
                    .and_then(Value::as_u64)
                    .map(|v| v as usize),
            };
            if p.top_k == Some(0) {
                p.top_k = None;
            }
            let out = pipeline::analyze(&src, &p).map_err(|e| e.to_string())?;
            Ok(out.to_json())
        }
        "ocr" => {
            let src = src_param(params)?;
            let out = ocr::recognize(&src, None, None).map_err(|e| e.to_string())?;
            Ok(ocr_json(&out))
        }
        "activity" => {
            let src = src_param(params)?;
            let threshold = params.get("threshold").and_then(Value::as_f64);
            let top_k = params
                .get("topK")
                .or_else(|| params.get("top_k"))
                .and_then(Value::as_u64)
                .map(|v| v as usize);
            let out = activity::score_file(&src, threshold, top_k).map_err(|e| e.to_string())?;
            Ok(activity_json(&out))
        }
        "semantic" => {
            let query = params.get("query").and_then(Value::as_str).unwrap_or("");
            let top_tags = params
                .get("topTags")
                .or_else(|| params.get("top_tags"))
                .and_then(Value::as_u64)
                .map(|v| v as usize);
            let out = semantic::analyze(query, top_tags).map_err(|e| e.to_string())?;
            Ok(semantic_json(&out))
        }
        "stats" => Ok(json!({
            "version": "rust",
            "ffmpeg": ffmpeg_path(),
            "eps": config::best_eps(),
            "models": model_root(),
            "ocr": ocr::available(),
            "activityModel": activity::available(),
            "semantic": semantic::available(),
            "sessions": onnx::cached_keys(),
        })),
        other => Err(format!("unknown method: {other}")),
    }
}

fn mock_emb(a: f64, b: f64) -> Vec<f64> {
    let mut v = vec![0.0_f64; 512];
    v[0] = a;
    v[1] = b;
    v
}

fn mock_gate() -> Value {
    json!({"exit": "confident", "reason": "top1", "score": 0.9, "margin": 0.5, "scorable": true})
}

fn mock_analyze(params: &Value) -> Value {
    let base = params
        .get("src")
        .and_then(Value::as_str)
        .and_then(|s| Path::new(s).file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let want_faces = bool_param(params, "faces", false);
    let want_scenes = bool_param(params, "scenes", false);
    let want_embed = bool_param(params, "embed", false);
    let want_ocr = bool_param(params, "ocr", false);
    let want_activity = bool_param(params, "activity", false);
    let (faces, scenes, embedding, ocr_text, activity) = match base.as_str() {
        "ai1.jpg" => (
            json!([
                {"score":0.9,"quality":80,"pose":{"yaw":0,"roll":0,"iod":0.2},"emb":mock_emb(1.0,0.0),"box":{"left":10,"top":20,"width":40,"height":50},"imgWidth":1000,"imgHeight":1000},
                {"score":0.8,"quality":60,"pose":{"yaw":0,"roll":0,"iod":0.1},"emb":mock_emb(0.5,0.5),"box":{"left":1,"top":1,"width":5,"height":5},"imgWidth":1000,"imgHeight":1000}
            ]),
            json!([{"label":"海滩","score":0.9}]),
            mock_emb(1.0, 0.0),
            "票号 999",
            json!({"labels":[{"key":"swim","label":"游泳","score":0.6}],"topScore":0.6,"hasActivity":true}),
        ),
        "ai2.jpg" => (
            json!([
                {"score":0.88,"quality":85,"pose":{"yaw":0.1,"roll":0,"iod":0.2},"emb":mock_emb(1.0,0.01),"box":{"left":40,"top":20,"width":40,"height":50},"imgWidth":1000,"imgHeight":1000}
            ]),
            json!([{"label":"山","score":0.8}]),
            mock_emb(1.0, 0.01),
            "   ",
            json!({"labels":[],"topScore":0,"hasActivity":false}),
        ),
        "ai3.jpg" => (
            json!([
                {"score":0.9,"quality":80,"pose":{"yaw":0,"roll":0,"iod":0.2},"emb":mock_emb(0.0,1.0),"box":{"left":30,"top":30,"width":40,"height":50},"imgWidth":1000,"imgHeight":1000}
            ]),
            json!([{"label":"海滩","score":0.7}]),
            mock_emb(0.0, 1.0),
            "锁定图",
            json!({"labels":[{"key":"swim","label":"游泳","score":0.6}],"topScore":0.6,"hasActivity":true}),
        ),
        _ => (
            json!([]),
            json!([{"label":"默认","score":0.5}]),
            mock_emb(0.5, 0.5),
            "",
            json!({"labels":[],"topScore":0,"hasActivity":false}),
        ),
    };
    json!({
        "faces": if want_faces { faces } else { json!([]) },
        "scenes": if want_scenes { scenes } else { json!([]) },
        "sceneGate": if want_scenes { mock_gate() } else { Value::Null },
        "embedding": if want_embed { json!(embedding) } else { json!([]) },
        "ocr": if want_ocr { json!({"text": ocr_text, "lines": []}) } else { Value::Null },
        "activity": if want_activity { activity } else { Value::Null },
    })
}

fn mock_semantic(params: &Value) -> Value {
    let raw = params.get("query").and_then(Value::as_str).unwrap_or("");
    let query = raw.trim();
    if query.contains("海滩") {
        return json!({
            "ok": true,
            "normalized": query,
            "tags": [{"label":"海滩","score":0.9,"hits":1,"from":["测试"]}],
            "unmatched": [],
            "components": [{"key":"测试","binding":"海滩","tag":"海滩","via":"binding"}],
        });
    }
    if query == "猫" {
        return json!({
            "ok": true,
            "normalized": query,
            "tags": [{"label":"宠物特写","score":0.9,"hits":1,"from":["猫"]}],
            "unmatched": [],
            "components": [{"key":"猫","binding":"宠物特写","tag":"宠物特写","via":"binding"}],
        });
    }
    json!({
        "ok": false,
        "normalized": query,
        "tags": [],
        "unmatched": if query.is_empty() { json!([]) } else { json!([query]) },
        "components": [],
        "reason": "no_component",
    })
}

fn mock_request(method: &str, params: &Value) -> Result<Value, String> {
    match method {
        "analyze" => Ok(mock_analyze(params)),
        "semantic" => Ok(mock_semantic(params)),
        "ocr" => {
            let name = params
                .get("src")
                .and_then(Value::as_str)
                .and_then(|s| Path::new(s).file_name())
                .and_then(|s| s.to_str())
                .unwrap_or("");
            Ok(json!({"text": format!("OCR:{name}"), "lines": []}))
        }
        "activity" => Ok(json!({
            "labels": [{"key":"swim","label":"游泳","score":0.6}],
            "topScore": 0.6,
            "hasActivity": true,
        })),
        "phash" => Ok(json!({"hash": "0123456789abcdef"})),
        "stats" => Ok(json!({"version": "mock", "models": true})),
        other => Err(format!("unknown method: {other}")),
    }
}

pub fn _json_object(v: &Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

//! 进度条缩略图只读接口与缓存迁移：
//! `GET /api/v1/video/trickplay/index`、`GET /api/v1/video/trickplay/sprite`、
//! `POST /api/v1/video/trickplay/relocate`
//! （迁移自 `routes/trickplay.ts` 与 `trickplay.ts` 的 key/index/relocate 子集）。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, header};
use axum::response::Response;
use axum::routing::{get, post};
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::{js_number, js_string};
use colanas_http::query::parse_query;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use serde_json::{Map, Value, json};
use sha1::{Digest, Sha1};

use crate::files::fs_root::{absolute_input, is_absolute_input, resolve_abs};
use crate::video::settings::{trickplay_enabled, trickplay_root};

const TRICKPLAY_VERSION: i64 = 1;
const TRICKPLAY_INTERVAL_SEC: i64 = 10;
const TRICKPLAY_CELL_W: i64 = 320;
const TRICKPLAY_COLS: i64 = 10;
const TRICKPLAY_ROWS: i64 = 10;
const TRICKPLAY_MIN_DURATION_MS: i64 = 60_000;

fn bad_request(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::BadRequest, msg), rid)
}

fn not_found(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::NotFound, msg), rid)
}

fn thrown_bad_request(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::http(400, msg), rid)
}

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

fn base_name_of(rel_path: &str) -> String {
    let norm = rel_path.replace('\\', "/");
    norm.rsplit('/')
        .find(|s| !s.is_empty())
        .unwrap_or("")
        .to_string()
}

fn js_round(n: f64) -> f64 {
    if n >= 0.0 {
        (n + 0.5).floor()
    } else {
        (n + 0.5).ceil()
    }
}

pub(crate) fn trickplay_key(rel_path: &str, duration_ms: Option<i64>) -> String {
    let name = base_name_of(rel_path);
    let dur_sec = js_round((duration_ms.unwrap_or(0) as f64) / 1000.0);
    let raw = format!(
        "{name}|{dur_sec}|{TRICKPLAY_INTERVAL_SEC}|{TRICKPLAY_CELL_W}|{TRICKPLAY_COLS}x{TRICKPLAY_ROWS}|v{TRICKPLAY_VERSION}"
    );
    let mut h = Sha1::new();
    h.update(raw.as_bytes());
    let hex = hex::encode(h.finalize());
    hex[..32].to_string()
}

/// `trickplay.ts#legacyTrickplayKeys`：历史两代缓存 key（完整路径+size+mtime / size+mtime）。
pub(crate) fn legacy_trickplay_keys(rel_path: &str, size: i64, mtime: i64) -> Vec<String> {
    let rel = rel_path.replace('\\', "/");
    let spec = format!(
        "{TRICKPLAY_INTERVAL_SEC}|{TRICKPLAY_CELL_W}|{TRICKPLAY_COLS}x{TRICKPLAY_ROWS}|v{TRICKPLAY_VERSION}"
    );
    let hash = |s: &str| {
        let mut h = Sha1::new();
        h.update(s.as_bytes());
        hex::encode(h.finalize())[..32].to_string()
    };
    vec![
        hash(&format!("{rel}|{size}|{mtime}|{spec}")),
        hash(&format!("{size}|{mtime}|{spec}")),
    ]
}

fn js_truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => true,
    }
}

struct IndexData {
    fields: Map<String, Value>,
    sprites: f64,
    ext: String,
}

fn read_trickplay_index(dir: &Path) -> Option<IndexData> {
    let raw = fs::read_to_string(dir.join("index.json")).ok()?;
    let value: Value = serde_json::from_str(&raw).ok()?;
    let obj = value.as_object()?;
    let v_ok = match obj.get("v") {
        Some(Value::Number(n)) => n.as_f64() == Some(TRICKPLAY_VERSION as f64),
        _ => false,
    };
    if !v_ok {
        return None;
    }
    for k in ["sprites", "count", "cellW", "cellH"] {
        if !js_truthy(obj.get(k)) {
            return None;
        }
    }
    let sprites = js_number(obj.get("sprites"));
    let ext = match obj.get("ext") {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    Some(IndexData {
        fields: obj.clone(),
        sprites,
        ext,
    })
}

struct AnyItem {
    library_id: String,
    rel_path: String,
    duration: Option<i64>,
    media_type: String,
}

async fn load_any_item(state: &Arc<KernelState>, id: String) -> Result<Option<AnyItem>, String> {
    state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select library_id, rel_path, duration, media_type from video_items where id = ?1",
            )?;
            let mut rows = stmt.query([&id])?;
            if let Some(r) = rows.next()? {
                return Ok(Some(AnyItem {
                    library_id: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    rel_path: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    duration: r.get::<_, Option<i64>>(2)?,
                    media_type: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                }));
            }
            let mut stmt =
                conn.prepare("select library_id, rel_path from image_items where id = ?1")?;
            let mut rows = stmt.query([&id])?;
            if let Some(r) = rows.next()? {
                return Ok(Some(AnyItem {
                    library_id: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    rel_path: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    duration: None,
                    media_type: "image".to_string(),
                }));
            }
            Ok(None)
        })
        .await
        .map_err(|e| e.to_string())
}

fn with_no_store(mut res: Response) -> Response {
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

async fn trickplay_index(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let id = q.get("id").map(|v| js_string(Some(v))).unwrap_or_default();
    if id.is_empty() {
        return with_no_store(json_ok(json!({ "ready": false })));
    }
    let item = match load_any_item(&state, id).await {
        Ok(Some(v)) => v,
        Ok(None) => return with_no_store(json_ok(json!({ "ready": false }))),
        Err(e) => return internal(&rid, e),
    };
    if !trickplay_enabled(&state) {
        return with_no_store(json_ok(json!({ "ready": false })));
    }
    if item.media_type != "video" {
        return with_no_store(json_ok(json!({ "ready": false })));
    }
    if item.duration.unwrap_or(0) < TRICKPLAY_MIN_DURATION_MS {
        return with_no_store(json_ok(json!({ "ready": false })));
    }
    let key = trickplay_key(&item.rel_path, item.duration);
    let dir = Path::new(&trickplay_root(&state))
        .join(&item.library_id)
        .join(&key);
    let Some(index) = read_trickplay_index(&dir) else {
        return with_no_store(json_ok(json!({ "ready": false })));
    };
    let mut out = Map::new();
    out.insert("ready".to_string(), json!(true));
    for k in [
        "intervalMs",
        "cellW",
        "cellH",
        "cols",
        "rows",
        "count",
        "sprites",
        "ext",
        "durationMs",
    ] {
        if let Some(v) = index.fields.get(k) {
            out.insert(k.to_string(), v.clone());
        }
    }
    with_no_store(json_ok(Value::Object(out)))
}

async fn trickplay_sprite(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let id = q.get("id").map(|v| js_string(Some(v))).unwrap_or_default();
    let n_f = js_number(q.get("n")).floor();
    if id.is_empty() || !n_f.is_finite() || n_f < 0.0 {
        return bad_request(&rid, "id/n required");
    }
    let n = n_f as i64;
    let item = match load_any_item(&state, id).await {
        Ok(Some(v)) => v,
        Ok(None) => return not_found(&rid, "item not found"),
        Err(e) => return internal(&rid, e),
    };
    if item.media_type != "video" {
        return not_found(&rid, "item not found");
    }
    if !trickplay_enabled(&state) {
        return not_found(&rid, "trickplay disabled");
    }
    let key = trickplay_key(&item.rel_path, item.duration);
    let dir = Path::new(&trickplay_root(&state))
        .join(&item.library_id)
        .join(&key);
    let Some(index) = read_trickplay_index(&dir) else {
        return not_found(&rid, "sprite not found");
    };
    if (n as f64) >= index.sprites {
        return not_found(&rid, "sprite not found");
    }
    let file = dir.join(format!("s{n:03}.{}", index.ext));
    let Ok(meta) = tokio::fs::metadata(&file).await else {
        return not_found(&rid, "sprite not found");
    };
    let Ok(bytes) = tokio::fs::read(&file).await else {
        return not_found(&rid, "sprite not found");
    };
    let content_type = if index.ext == "jpg" {
        "image/jpeg"
    } else {
        "image/webp"
    };
    let mut res = Response::new(Body::from(bytes));
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    h.insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&meta.len().to_string())
            .unwrap_or_else(|_| HeaderValue::from_static("0")),
    );
    h.insert(
        header::ETAG,
        HeaderValue::from_str(&format!("\"{key}-{n}\""))
            .unwrap_or_else(|_| HeaderValue::from_static("\"\"")),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=604800, immutable"),
    );
    res
}

fn norm_for_cmp(p: &str) -> String {
    let mut s = resolve_abs(p)
        .to_string_lossy()
        .replace('/', "\\")
        .to_lowercase();
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    s
}

fn strictly_inside(child: &str, base: &str) -> bool {
    let c = norm_for_cmp(child);
    let b = norm_for_cmp(base);
    if c == b {
        return false;
    }
    let prefix = if b.ends_with('\\') {
        b
    } else {
        format!("{b}\\")
    };
    c.starts_with(&prefix)
}

async fn trickplay_relocate(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let raw = js_string(body.get("to")).trim().to_string();
    if raw.is_empty() {
        return thrown_bad_request(&rid, "to required");
    }
    if !is_absolute_input(Some(&raw)) {
        return thrown_bad_request(&rid, "to must be an absolute path");
    }
    let abs = absolute_input(&raw);
    let parent_path: PathBuf = resolve_abs(&abs);
    let parent = parent_path.to_string_lossy().to_string();
    let target_path = parent_path.join("trickplay");
    let target = target_path.to_string_lossy().to_string();
    let from = trickplay_root(&state);
    if norm_for_cmp(&target) == norm_for_cmp(&from) {
        return thrown_bad_request(&rid, "trickplay cache dir unchanged");
    }
    if strictly_inside(&target, &from) || strictly_inside(&from, &target) {
        return thrown_bad_request(&rid, "trickplay cache dir overlaps");
    }
    let task_id = match state
        .queue
        .enqueue(
            "video.trickplay.relocate",
            &json!({ "to": parent }),
            None,
            Some(1),
        )
        .await
    {
        Ok(id) => id,
        Err(e) => return internal(&rid, e),
    };
    json_ok(json!({
        "taskId": task_id,
        "from": from,
        "to": target,
    }))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new()
        .route("/api/v1/video/trickplay/index", get(trickplay_index))
        .route("/api/v1/video/trickplay/sprite", get(trickplay_sprite))
        .route("/api/v1/video/trickplay/relocate", post(trickplay_relocate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trickplay_key_stable() {
        let k = trickplay_key("tp/movie.mkv", Some(120_000));
        assert_eq!(k.len(), 32);
        assert_eq!(k, trickplay_key("other\\movie.mkv", Some(120_000)));
        assert_ne!(k, trickplay_key("tp/movie.mkv", Some(119_000)));
    }

    #[test]
    fn base_name_cases() {
        assert_eq!(base_name_of("a/b/c.mkv"), "c.mkv");
        assert_eq!(base_name_of("a\\b\\c.mkv"), "c.mkv");
        assert_eq!(base_name_of("c.mkv"), "c.mkv");
        assert_eq!(base_name_of(""), "");
    }

    #[cfg(windows)]
    #[test]
    fn inside_paths() {
        assert!(strictly_inside(
            "C:\\data\\trickplay\\x",
            "C:\\data\\trickplay"
        ));
        assert!(!strictly_inside(
            "C:\\data\\trickplay",
            "C:\\data\\trickplay"
        ));
        assert!(!strictly_inside("C:\\data", "C:\\data\\trickplay"));
        assert!(strictly_inside(
            "C:\\Data\\Trickplay\\sub",
            "c:\\data\\trickplay"
        ));
        assert!(!strictly_inside(
            "D:\\data\\trickplay\\x",
            "C:\\data\\trickplay"
        ));
    }
}

//! 播放辅助：`GET /api/v1/video/stream-url`、`GET /api/v1/video/poster`、
//! `GET /api/v1/video/audio-tracks`（迁移自 `routes/playback.ts` 对应片段）。

use std::collections::HashSet;
use std::sync::{Arc, LazyLock, Mutex};

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::get;
use colanas_core::auth::sign_token;
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::js_string;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};

use crate::files::fs_root::{files_root, resolve_any_path};
use crate::video::actor_avatars::encode_uri_component;
use crate::video::ffmpeg_media::{probe_audio_tracks, write_poster};
use crate::video::series::load_any_item;
use crate::video::sources::offline_smb_prefixes;
use crate::video::util::MediaRow;

static POSTER_PENDING: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

fn is_offline_path(rel_path: &str, prefixes: &[String]) -> bool {
    let p = rel_path.replace('\\', "/");
    !p.is_empty()
        && prefixes
            .iter()
            .any(|pre| p.starts_with(&pre.replace('\\', "/")))
}

fn is_network_path(rel: &str) -> bool {
    let b = rel.as_bytes();
    b.len() >= 2 && matches!(b[0], b'\\' | b'/') && matches!(b[1], b'\\' | b'/')
}

fn bytes_response(bytes: Vec<u8>, content_type: &str, cache_control: &'static str) -> Response {
    let mut res = Response::new(Body::from(bytes));
    *res.status_mut() = StatusCode::OK;
    let ct = HeaderValue::from_str(content_type)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    res.headers_mut().insert(header::CONTENT_TYPE, ct);
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(cache_control),
    );
    res
}

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

fn not_found(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::NotFound, msg), rid)
}

fn compat_of(row: &MediaRow, audio_normalize: bool) -> Value {
    let vc = row.video_codec.as_deref().unwrap_or("").to_lowercase();
    let ac = row.audio_codec.as_deref().unwrap_or("").to_lowercase();
    let container = {
        let rel = &row.rel_path;
        match rel.rfind('.') {
            Some(dot) if dot > 0 => Some(rel[dot + 1..].to_lowercase()),
            _ => None,
        }
    };
    let dv = row.dolby_vision == 1;
    let hdr10 = row.hdr10 == 1;
    let hdr10plus = row.hdr10plus == 1;
    let hlg = row.hlg == 1;
    let atmos = row.dolby_atmos == 1 || ac.contains("atmos");
    let is4k = row.is_4k == 1
        || row.width.is_some_and(|w| w >= 3840)
        || row.height.is_some_and(|h| h >= 2160);
    let hevc = vc.contains("hevc") || vc.contains("h265");
    let av1 = vc.contains("av1");
    let vp9 = vc.contains("vp9");
    let h264 = vc.contains("h264") || vc.contains("avc");
    let bad_audio = ["eac3", "ac3", "truehd", "dts", "mlp"]
        .iter()
        .any(|x| ac.contains(x));
    let need_transcode = dv
        || hdr10
        || hdr10plus
        || hlg
        || hevc
        || av1
        || vp9
        || (is4k && !vc.is_empty() && !h264)
        || bad_audio
        || atmos;
    let mut reasons: Vec<&str> = Vec::new();
    if dv {
        reasons.push("dolbyVision");
    }
    if hdr10 {
        reasons.push("hdr10");
    }
    if hdr10plus {
        reasons.push("hdr10plus");
    }
    if hlg {
        reasons.push("hlg");
    }
    if hevc {
        reasons.push("hevc");
    }
    if av1 {
        reasons.push("av1");
    }
    if dv || hdr10 || hdr10plus || hlg {
        reasons.push("10bit");
    }
    if ac.contains("eac3") || ac.contains("ac3") {
        reasons.push("eac3");
    }
    if ac.contains("truehd") || ac.contains("mlp") {
        reasons.push("truehd");
    }
    if atmos {
        reasons.push("atmos");
    }
    json!({
        "needTranscode": need_transcode,
        "reasons": reasons,
        "videoCodec": row.video_codec.clone(),
        "audioCodec": row.audio_codec.clone(),
        "container": container,
        "width": row.width,
        "height": row.height,
        "is4k": is4k,
        "audioNormalize": audio_normalize,
    })
}

async fn stream_url(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let id = match q.get("id") {
        Some(v) => js_string(Some(v)),
        None => String::new(),
    };
    let item_res = state
        .db
        .read({
            let id = id.clone();
            move |conn| {
                let mut stmt = conn.prepare("select * from video_items where id = ?1")?;
                let mut rows = stmt.query([&id])?;
                match rows.next()? {
                    Some(r) => Ok(Some(MediaRow::from_row(r)?)),
                    None => Ok(None),
                }
            }
        })
        .await;
    let row = match item_res {
        Ok(Some(r)) => r,
        Ok(None) => return not_found(&rid, "video not found"),
        Err(e) => return internal(&rid, e),
    };
    let audio_res = state
        .db
        .read({
            let lid = row.library_id.clone();
            move |conn| {
                let mut stmt =
                    conn.prepare("select audio_normalize from video_libraries where id = ?1")?;
                let mut rows = stmt.query([&lid])?;
                let val: Option<i64> = match rows.next()? {
                    Some(r) => r.get::<_, Option<i64>>(0)?,
                    None => None,
                };
                Ok(val == Some(1))
            }
        })
        .await;
    let audio_normalize = match audio_res {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    let expires_in = 12 * 3600i64;
    let token = sign_token(
        "video-stream",
        &["video:read".to_string()],
        &state.secret,
        Some(expires_in),
    );
    let url = format!(
        "/api/v1/video/stream?id={}&token={}",
        encode_uri_component(&row.id),
        encode_uri_component(&token)
    );
    let compat = compat_of(&row, audio_normalize);
    json_ok(json!({
        "url": url,
        "expiresInSec": expires_in,
        "compat": compat,
    }))
}

async fn load_any_by_id(state: &Arc<KernelState>, id: String) -> Result<Option<MediaRow>, String> {
    state
        .db
        .read(move |conn| Ok(load_any_item(conn, &id)?))
        .await
        .map_err(|e| e.to_string())
}

async fn offline_prefixes(state: &Arc<KernelState>) -> Result<Vec<String>, String> {
    state
        .db
        .read(|conn| Ok(offline_smb_prefixes(conn)?))
        .await
        .map_err(|e| e.to_string())
}

fn query_id(q: &serde_json::Map<String, Value>) -> String {
    match q.get("id") {
        Some(v) => js_string(Some(v)),
        None => String::new(),
    }
}

async fn poster(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let id = query_id(&q);
    let row = if id.is_empty() {
        None
    } else {
        match load_any_by_id(&state, id).await {
            Ok(r) => r,
            Err(e) => return internal(&rid, e),
        }
    };
    let Some(row) = row else {
        return not_found(&rid, "item not found");
    };
    let prefixes = match offline_prefixes(&state).await {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    if is_offline_path(&row.rel_path, &prefixes) {
        return not_found(&rid, "source offline");
    }
    let abs = match resolve_any_path(&files_root(), Some(&row.rel_path)) {
        Ok(a) => a,
        Err(_) => return not_found(&rid, "source missing"),
    };
    if tokio::fs::metadata(&abs).await.is_err() {
        return not_found(&rid, "source missing");
    }
    if row.media_type.as_deref() == Some("image") {
        let bytes = tokio::fs::read(&abs).await.unwrap_or_default();
        let ct = if row.container.is_empty() {
            "application/octet-stream"
        } else {
            row.container.as_str()
        };
        return bytes_response(bytes, ct, "public, max-age=86400");
    }
    let mut hasher = Sha1::new();
    hasher.update(format!("{}:{}", row.rel_path, row.mtime).as_bytes());
    let digest = hex::encode(hasher.finalize());
    let hash = &digest[..32.min(digest.len())];
    let out_dir = state.data_dir.join("posters");
    let out = out_dir.join(format!("{hash}.jpg"));
    let exists = tokio::fs::try_exists(&out).await.unwrap_or(false);
    if !exists {
        if tokio::fs::create_dir_all(&out_dir).await.is_err() {
            return not_found(&rid, "poster unavailable");
        }
        if is_network_path(&row.rel_path) {
            let out_s = out.to_string_lossy().to_string();
            let first = {
                let mut g = POSTER_PENDING.lock().unwrap_or_else(|e| e.into_inner());
                g.insert(out_s.clone())
            };
            if first {
                let abs2 = abs.clone();
                let out2 = out_s.clone();
                let key2 = out_s;
                let duration = row.duration;
                tokio::spawn(async move {
                    let _ = write_poster(&abs2, &out2, duration, 640).await;
                    let mut g = POSTER_PENDING.lock().unwrap_or_else(|e| e.into_inner());
                    g.remove(&key2);
                });
            }
            return not_found(&rid, "poster generating");
        }
        let ok = write_poster(&abs, &out.to_string_lossy(), row.duration, 640).await;
        if !ok {
            return not_found(&rid, "poster unavailable");
        }
    }
    let bytes = tokio::fs::read(&out).await.unwrap_or_default();
    bytes_response(bytes, "image/jpeg", "public, max-age=86400")
}

async fn audio_tracks(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let id = query_id(&q);
    let row = if id.is_empty() {
        None
    } else {
        match load_any_by_id(&state, id).await {
            Ok(r) => r,
            Err(e) => return internal(&rid, e),
        }
    };
    let Some(row) = row else {
        return not_found(&rid, "item not found");
    };
    let prefixes = match offline_prefixes(&state).await {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    if is_offline_path(&row.rel_path, &prefixes) {
        return not_found(&rid, "source offline");
    }
    let abs = match resolve_any_path(&files_root(), Some(&row.rel_path)) {
        Ok(a) => a,
        Err(_) => return not_found(&rid, "source missing"),
    };
    let items = probe_audio_tracks(&abs, 3000).await;
    json_ok(json!({ "items": items }))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new()
        .route("/api/v1/video/stream-url", get(stream_url))
        .route("/api/v1/video/poster", get(poster))
        .route("/api/v1/video/audio-tracks", get(audio_tracks))
}

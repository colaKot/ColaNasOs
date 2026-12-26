//! 播放辅助：`GET /api/v1/video/stream-url`（迁移自 `routes/playback.ts` 对应片段）。
//! 其余 playback 路由（poster / audio-tracks）与 stream 仍待后续分片。

use std::sync::Arc;

use axum::extract::{Request, State};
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

use crate::video::actor_avatars::encode_uri_component;
use crate::video::util::MediaRow;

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

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new().route("/api/v1/video/stream-url", get(stream_url))
}

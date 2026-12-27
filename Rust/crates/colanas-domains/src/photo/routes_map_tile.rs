//! 地图底图瓦片本地缓存代理 `GET /api/v1/photo/map/tile`（对齐 `photo/routes/map-tile.ts`）。
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use colanas_core::error::{ApiError, ErrorCode};
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use serde_json::Value;

use super::tile_servers::tile_server_by_id;
use super::util::js_num;

const TILE_TTL_MS: u128 = 30 * 24 * 3_600_000;
const FETCH_TIMEOUT_MS: u64 = 8000;
const MAX_TILE_BYTES: usize = 2 * 1024 * 1024;

fn err(req: &Request, e: ApiError) -> Response {
    error_response(&e, &request_id_of(req))
}

fn qs(query: &serde_json::Map<String, Value>, key: &str) -> String {
    match query.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(v) => colanas_core::json_util::js_string(Some(v)),
        None => String::new(),
    }
}

fn q_num(query: &serde_json::Map<String, Value>, key: &str) -> Option<f64> {
    query.get(key).and_then(|v| js_num(Some(v)))
}

fn safe_segment(value: &str) -> String {
    let out: String = value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if out.is_empty() {
        "custom".to_string()
    } else {
        out
    }
}

fn tile_url(template: &str, z: i64, x: i64, y: i64) -> String {
    template
        .replace("{z}", &z.to_string())
        .replace("{x}", &x.to_string())
        .replace("{y}", &y.to_string())
}

fn send_png(buf: Vec<u8>) -> Response {
    let mut res = Response::new(Body::from(buf));
    *res.status_mut() = StatusCode::OK;
    res.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=86400"),
    );
    res
}

fn fetch_tile(url: String) -> Result<Vec<u8>, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_millis(FETCH_TIMEOUT_MS))
        .build();
    let res = agent
        .get(&url)
        .set("user-agent", "ColaNasOs/1.0 (+tile-cache)")
        .call()
        .map_err(|e| e.to_string())?;
    if res.status() >= 400 {
        return Err(format!("upstream HTTP {}", res.status()));
    }
    let mut buf = Vec::new();
    res.into_reader()
        .take(MAX_TILE_BYTES as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    if buf.len() > MAX_TILE_BYTES {
        return Err("tile too large".into());
    }
    Ok(buf)
}

pub async fn map_tile(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let zf = q_num(&query, "z").unwrap_or(f64::NAN);
    let xf = q_num(&query, "x").unwrap_or(f64::NAN);
    let yf = q_num(&query, "y").unwrap_or(f64::NAN);
    if !zf.is_finite()
        || !xf.is_finite()
        || !yf.is_finite()
        || zf.fract() != 0.0
        || xf.fract() != 0.0
        || yf.fract() != 0.0
    {
        return err(&req, ApiError::bad_request("z/x/y required"));
    }
    let (z, x, y) = (zf as i64, xf as i64, yf as i64);
    let max_index = 1i64 << z.max(0).min(62);
    if !(0..=19).contains(&z) || x < 0 || y < 0 || x >= max_index || y >= max_index {
        return err(&req, ApiError::bad_request("tile index out of range"));
    }
    let server_raw = qs(&query, "server");
    let server = if server_raw.is_empty() {
        tile_server_by_id(&state, None)
    } else {
        tile_server_by_id(&state, Some(&server_raw))
    };
    let Some(server) = server else {
        return err(&req, ApiError::not_found("tile server not found"));
    };
    let file = state
        .data_dir
        .join("photo-tiles")
        .join(safe_segment(&server.id))
        .join(z.to_string())
        .join(x.to_string())
        .join(format!("{y}.png"));
    let mut stale: Option<Vec<u8>> = None;
    if let Ok(meta) = tokio::fs::metadata(&file).await
        && let Ok(buf) = tokio::fs::read(&file).await
    {
        let fresh = meta
            .modified()
            .ok()
            .and_then(|m| m.elapsed().ok())
            .map(|d| (d.as_millis() as u128) < TILE_TTL_MS)
            .unwrap_or(false);
        if fresh {
            return send_png(buf);
        }
        stale = Some(buf);
    }
    let url = tile_url(&server.url, z, x, y);
    let fetched = tokio::task::spawn_blocking(move || fetch_tile(url)).await;
    let fetched_ok = matches!(&fetched, Ok(Ok(_)));
    if fetched_ok {
        let buf = match fetched {
            Ok(Ok(b)) => b,
            _ => Vec::new(),
        };
        let write_ok = if let Some(parent) = file.parent() {
            tokio::fs::create_dir_all(parent).await.is_ok()
        } else {
            false
        };
        if write_ok && tokio::fs::write(&file, &buf).await.is_ok() {
            return send_png(buf);
        }
    }
    if let Some(old) = stale {
        return send_png(old);
    }
    let mut e = ApiError::code(ErrorCode::Unavailable, "tile upstream unavailable");
    e.status = 502;
    err(&req, e)
}

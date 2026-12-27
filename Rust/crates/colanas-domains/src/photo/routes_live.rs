//! 动态照片视频流 `GET /api/v1/photo/live`（对齐 `photo/routes/live.ts`）。
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use colanas_core::error::ApiError;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::error_response;
use colanas_http::state::KernelState;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};
use tokio_util::io::ReaderStream;

use super::util::q;
use crate::files::download::{RangeResult, etag_of, matches_etag, parse_range};

fn err(req: &Request, e: ApiError) -> Response {
    error_response(&e, &request_id_of(req))
}

fn set_header(res: &mut Response, name: header::HeaderName, value: &str) {
    if let Ok(v) = HeaderValue::from_str(value) {
        res.headers_mut().insert(name, v);
    }
}

struct LiveRow {
    rel_path: String,
    live_kind: Option<String>,
    live_size: Option<i64>,
    live_offset: Option<i64>,
    live_path: Option<String>,
}

fn query_str(query: &serde_json::Map<String, Value>, key: &str) -> String {
    match query.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(v) => colanas_core::json_util::js_string(Some(v)),
        None => String::new(),
    }
}

pub async fn photo_live(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let id = query_str(&query, "id");
    let uid = crate::video::uid_of(&req);
    let row: Option<LiveRow> = {
        let id_c = id.clone();
        let uid_c = uid.clone();
        state
            .db
            .read(move |conn| {
                let sql = format!(
                    "select id, rel_path, size, mime, live_kind, live_size, live_ms,
                            live_offset, live_vendor, live_path
                       from photo_items
                      where id = {}
                        and library_id in (select id from photo_library_scope where owner_id = {})",
                    q(&id_c),
                    q(&uid_c)
                );
                let mut st = conn.prepare(&sql)?;
                let mut rows = st.query_map([], |r| {
                    Ok(LiveRow {
                        rel_path: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        live_kind: r.get(4)?,
                        live_size: r.get(5)?,
                        live_offset: r.get(7)?,
                        live_path: r.get(9)?,
                    })
                })?;
                match rows.next() {
                    Some(v) => Ok(Some(v?)),
                    None => Ok(None),
                }
            })
            .await
            .unwrap_or(None)
    };
    let Some(row) = row else {
        return err(&req, ApiError::not_found("photo not found"));
    };
    let live_kind = row.live_kind.unwrap_or_default();
    if live_kind.is_empty() {
        return err(&req, ApiError::not_found("not a live photo"));
    }
    let mut abs = match crate::files::fs_root::resolve_any_path(
        &crate::files::fs_root::files_root(),
        Some(&row.rel_path),
    ) {
        Ok(v) => v,
        Err(_) => return err(&req, ApiError::not_found("source missing")),
    };
    let mut meta = match tokio::fs::metadata(&abs).await {
        Ok(m) => m,
        Err(_) => return err(&req, ApiError::not_found("source unreadable")),
    };
    let mut base: i64 = 0;
    let size: i64;
    let mut mime = "video/mp4".to_string();
    if live_kind == "apple" {
        let mut movie: Option<String> = row.live_path.filter(|s| !s.is_empty());
        if let Some(p) = movie.clone() {
            match tokio::fs::metadata(&p).await {
                Ok(m) if m.is_file() => {}
                _ => movie = None,
            }
        }
        if movie.is_none() {
            let p = std::path::Path::new(&abs);
            let dir = p.parent().unwrap_or_else(|| std::path::Path::new(""));
            let stem = p
                .file_stem()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let idx = super::exif::build_pair_index(dir);
            movie = idx.get(&stem).map(|h| h.path.clone());
        }
        let Some(m) = movie else {
            return err(&req, ApiError::not_found("live mov missing"));
        };
        match tokio::fs::metadata(&m).await {
            Ok(mm) if mm.is_file() => {
                abs = m;
                meta = mm;
            }
            _ => return err(&req, ApiError::not_found("live mov missing")),
        }
        size = meta.len() as i64;
        mime = "video/quicktime".to_string();
    } else {
        let live = row.live_size.unwrap_or(0);
        let st_size = meta.len() as i64;
        if live <= 0 || live >= st_size {
            return err(&req, ApiError::not_found("motion photo payload unreadable"));
        }
        let off = row.live_offset;
        base = match off {
            Some(o) if o >= 0 && o + live <= st_size => o,
            _ => st_size - live,
        };
        if base < 0 || base + live > st_size {
            return err(&req, ApiError::not_found("motion photo payload unreadable"));
        }
        size = live;
    }
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0);
    let etag = etag_of(size, mtime_ms);
    let mut res = Response::new(Body::empty());
    set_header(&mut res, header::ETAG, &etag);
    set_header(
        &mut res,
        header::LAST_MODIFIED,
        &colanas_http::static_web::http_date(mtime_ms.floor() as i64),
    );
    set_header(&mut res, header::ACCEPT_RANGES, "bytes");
    set_header(&mut res, header::CACHE_CONTROL, "private, max-age=86400");
    set_header(&mut res, header::CONTENT_TYPE, &mime);
    set_header(&mut res, header::CONTENT_DISPOSITION, "inline");

    let if_none_match = req
        .headers()
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    if let Some(inm) = &if_none_match
        && matches_etag(inm, &etag)
    {
        *res.status_mut() = StatusCode::NOT_MODIFIED;
        return res;
    }
    let mut range_header = req
        .headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let if_range = req
        .headers()
        .get(header::IF_RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    if range_header.is_some() && if_range.as_deref() != Some(etag.as_str()) && if_range.is_some() {
        range_header = None;
    }
    let (start, len) = match parse_range(range_header.as_deref(), size) {
        RangeResult::Unsatisfiable => {
            *res.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
            set_header(&mut res, header::CONTENT_RANGE, &format!("bytes */{size}"));
            set_header(&mut res, header::CONTENT_LENGTH, "0");
            return res;
        }
        RangeResult::None => {
            *res.status_mut() = StatusCode::OK;
            set_header(&mut res, header::CONTENT_LENGTH, &size.to_string());
            (base, size)
        }
        RangeResult::Partial { start, end } => {
            *res.status_mut() = StatusCode::PARTIAL_CONTENT;
            set_header(
                &mut res,
                header::CONTENT_RANGE,
                &format!("bytes {start}-{end}/{size}"),
            );
            set_header(
                &mut res,
                header::CONTENT_LENGTH,
                &(end - start + 1).to_string(),
            );
            (base + start, end - start + 1)
        }
    };
    let Ok(mut file) = tokio::fs::File::open(&abs).await else {
        return err(&req, ApiError::not_found("source unreadable"));
    };
    if start > 0 && file.seek(SeekFrom::Start(start as u64)).await.is_err() {
        return err(&req, ApiError::internal("read failed"));
    }
    let limited = file.take(len.max(0) as u64);
    *res.body_mut() = Body::from_stream(ReaderStream::new(limited));
    res
}

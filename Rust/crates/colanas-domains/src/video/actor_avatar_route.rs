//! 演员头像唯一出口：`GET /api/v1/video/actor/avatar`
//! （迁移自 `routes/actor-avatar.ts` 与 `actor-avatars.ts` 的缓存/即时抓取片段）。

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::get;
use colanas_core::json_util::js_string;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::json_response;
use colanas_http::state::KernelState;
use rusqlite::Connection;
use serde_json::json;
use sha1::{Digest, Sha1};

use crate::video::actor_avatars::{looks_like_image, profile_avatar};
use crate::video::actors::actor_key;
use crate::video::sidecars::js_extname;
use crate::video::util::now_secs;

const SUBDIR: &str = "actor-avatars";
const MAX_BYTES: usize = 6 * 1024 * 1024;
pub(crate) const FETCH_TIMEOUT_MS: u64 = 15_000;
const INLINE_TIMEOUT_MS: u64 = 6_000;
pub(crate) const RETRY_AFTER_MS: i64 = 30 * 60 * 1000;
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36";

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Clone, Default)]
pub(crate) struct AvatarRow {
    pub(crate) thumb_path: Option<String>,
    pub(crate) avatar_file: Option<String>,
    pub(crate) avatar_err: Option<i64>,
    pub(crate) profile: Option<String>,
}

fn load_row(conn: &Connection, id: &str) -> rusqlite::Result<Option<AvatarRow>> {
    let mut stmt = conn.prepare(
        "select thumb_path, avatar_file, avatar_err, profile from jp_actors where id = ?1",
    )?;
    let mut rows = stmt.query([id])?;
    match rows.next()? {
        Some(r) => Ok(Some(AvatarRow {
            thumb_path: r.get(0)?,
            avatar_file: r.get(1)?,
            avatar_err: r.get(2)?,
            profile: r.get(3)?,
        })),
        None => Ok(None),
    }
}

async fn load_row_async(state: &Arc<KernelState>, id: String) -> Result<Option<AvatarRow>, String> {
    state
        .db
        .read(move |conn| Ok(load_row(conn, &id)?))
        .await
        .map_err(|e| e.to_string())
}

pub(crate) fn source_url_of(row: &AvatarRow) -> Option<String> {
    let thumb = row.thumb_path.as_deref().unwrap_or("").trim();
    if looks_like_image(thumb) {
        return Some(thumb.to_string());
    }
    let from_profile = profile_avatar(row.profile.as_deref());
    if looks_like_image(&from_profile) {
        return Some(from_profile);
    }
    None
}

pub(crate) fn local_avatar_path(data_dir: &Path, row: &AvatarRow) -> Option<PathBuf> {
    let file = row.avatar_file.as_deref().unwrap_or("").trim();
    if file.is_empty() {
        return None;
    }
    let base = crate::video::sidecars::js_basename(file);
    let abs = data_dir.join(SUBDIR).join(base);
    let meta = fs::metadata(&abs).ok()?;
    if meta.is_file() && meta.len() > 0 {
        Some(abs)
    } else {
        None
    }
}

fn ext_of(url: &str, content_type: &str) -> String {
    let lower = url.to_lowercase();
    let mut best: Option<(usize, String)> = None;
    for ext in ["jpeg", "jpg", "png", "webp", "gif", "avif"] {
        let pat = format!(".{ext}");
        let mut from = 0usize;
        while let Some(pos) = lower[from..].find(&pat) {
            let end = from + pos + pat.len();
            if end == lower.len() || lower[end..].starts_with('?') || lower[end..].starts_with('#')
            {
                if best.as_ref().is_none_or(|(p, _)| pos < *p) {
                    let e = if ext == "jpeg" { "jpg" } else { ext };
                    best = Some((pos, format!(".{e}")));
                }
                break;
            }
            from += pos + 1;
        }
    }
    if let Some((_, e)) = best {
        return e;
    }
    let ct = content_type.to_lowercase();
    if ct.contains("png") {
        ".png".into()
    } else if ct.contains("webp") {
        ".webp".into()
    } else if ct.contains("gif") {
        ".gif".into()
    } else if ct.contains("avif") {
        ".avif".into()
    } else {
        ".jpg".into()
    }
}

fn file_name_of(key: &str, url: &str, content_type: &str) -> String {
    let mut h = Sha1::new();
    h.update(format!("{key}|{url}").as_bytes());
    let hex = hex::encode(h.finalize());
    format!("{}{}", &hex[..20], ext_of(url, content_type))
}

fn referer_of(url: &str) -> String {
    let lower = url.to_lowercase();
    let Some((scheme, rest)) = lower
        .strip_prefix("https://")
        .map(|r| ("https", r))
        .or_else(|| lower.strip_prefix("http://").map(|r| ("http", r)))
    else {
        return String::new();
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("").trim();
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let hostname = host.split(':').next().unwrap_or(host);
    let is_domain = |h: &str, d: &str| h == d || h.ends_with(&format!(".{d}"));
    if is_domain(hostname, "javbus.com") {
        return "https://www.javbus.com/".to_string();
    }
    if is_domain(hostname, "jdbstatic.com") || is_domain(hostname, "javdb.com") {
        return "https://javdb.com/".to_string();
    }
    format!("{scheme}://{authority}/")
}

fn download_avatar(
    data_dir: &Path,
    id: &str,
    url: &str,
    timeout: Duration,
) -> Result<(Vec<u8>, String, String), String> {
    let agent =
        crate::system::with_outbound_proxy(ureq::AgentBuilder::new().timeout(timeout)).build();
    let resp = agent
        .get(url)
        .set("user-agent", UA)
        .set(
            "accept",
            "image/avif,image/webp,image/apng,image/*,*/*;q=0.8",
        )
        .set("referer", &referer_of(url))
        .call()
        .map_err(|e| e.to_string())?;
    let status = resp.status();
    if !(200..300).contains(&status) {
        return Err(format!("http {status}"));
    }
    let ct = resp.header("content-type").unwrap_or("").to_string();
    if !ct.is_empty() && !ct.to_lowercase().starts_with("image/") {
        return Err(format!("not image: {ct}"));
    }
    let mut buf = Vec::new();
    resp.into_reader()
        .take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    if buf.is_empty() {
        return Err("empty".into());
    }
    if buf.len() > MAX_BYTES {
        return Err("too large".into());
    }
    let name = file_name_of(id, url, &ct);
    let dir = data_dir.join(SUBDIR);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dest = dir.join(&name);
    let tmp = format!(
        "{}.{}.part",
        dest.to_string_lossy(),
        &uuid::Uuid::new_v4().to_string()[..8]
    );
    fs::write(&tmp, &buf).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;
    Ok((buf, ct, dest.to_string_lossy().to_string()))
}

pub(crate) async fn ensure_actor_avatar(
    state: &Arc<KernelState>,
    key: &str,
    force: bool,
    timeout_ms: u64,
) -> Option<String> {
    let id = key.trim().to_string();
    if id.is_empty() {
        return None;
    }
    let row = load_row_async(state, id.clone()).await.ok()??;
    if !force && let Some(local) = local_avatar_path(&state.data_dir, &row) {
        return Some(local.to_string_lossy().to_string());
    }
    let url = source_url_of(&row)?;
    if !force {
        let err_at = row.avatar_err.unwrap_or(0).saturating_mul(1000);
        if err_at > 0 && now_ms() - err_at < RETRY_AFTER_MS {
            return None;
        }
    }
    let data_dir = state.data_dir.clone();
    let id2 = id.clone();
    let url2 = url.clone();
    let timeout = Duration::from_millis(if timeout_ms == 0 {
        FETCH_TIMEOUT_MS
    } else {
        timeout_ms
    });
    let dl = tokio::task::spawn_blocking(move || download_avatar(&data_dir, &id2, &url2, timeout))
        .await
        .ok()
        .and_then(|r| r.ok());
    let Some((_buf, ct, dest)) = dl else {
        let _ = state
            .db
            .write({
                let id = id.clone();
                move |tx| {
                    tx.execute(
                        "update jp_actors set avatar_err = ?1 where id = ?2",
                        rusqlite::params![now_secs(), &id],
                    )?;
                    Ok(())
                }
            })
            .await;
        return None;
    };
    let name = file_name_of(&id, &url, &ct);
    let res = state
        .db
        .write({
            let id = id.clone();
            let url = url.clone();
            let name = name.clone();
            move |tx| {
                tx.execute(
                    "update jp_actors set avatar_file = ?1, avatar_src = ?2, avatar_at = ?3, \
                     avatar_err = null where id = ?4",
                    rusqlite::params![&name, &url, now_secs(), &id],
                )?;
                Ok(())
            }
        })
        .await;
    if res.is_err() {
        let _ = state
            .db
            .write({
                let id = id.clone();
                move |tx| {
                    tx.execute(
                        "update jp_actors set avatar_err = ?1 where id = ?2",
                        rusqlite::params![now_secs(), &id],
                    )?;
                    Ok(())
                }
            })
            .await;
        return None;
    }
    Some(dest)
}

fn error_with_code(status: StatusCode, code: &str, message: &str, rid: &str) -> Response {
    json_response(
        status,
        &json!({
            "error": code,
            "message": message,
            "code": code,
            "traceId": rid,
        }),
    )
}

async fn actor_avatar(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let key_raw = q.get("key").map(|v| js_string(Some(v))).unwrap_or_default();
    let key = if key_raw.trim().is_empty() {
        let name = q
            .get("name")
            .map(|v| js_string(Some(v)))
            .unwrap_or_default();
        actor_key(&name)
    } else {
        key_raw.trim().to_string()
    };
    if key.is_empty() {
        return error_with_code(StatusCode::BAD_REQUEST, "bad_request", "key required", &rid);
    }
    let Some(abs) = ensure_actor_avatar(&state, &key, false, INLINE_TIMEOUT_MS).await else {
        let mut res = error_with_code(StatusCode::NOT_FOUND, "not_found", "no avatar", &rid);
        res.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=300"),
        );
        return res;
    };
    let abs_path = Path::new(&abs);
    let meta = tokio::fs::metadata(abs_path).await.ok();
    let etag = meta.as_ref().map(|m| {
        let size = m.len();
        let mtime_ms = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let base = crate::video::sidecars::js_basename(&abs);
        format!("\"{base}-{size}-{mtime_ms}\"")
    });
    let inm = req
        .headers()
        .get("if-none-match")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if let Some(e) = &etag
        && !inm.is_empty()
        && inm == e
    {
        let mut res = Response::new(Body::empty());
        *res.status_mut() = StatusCode::NOT_MODIFIED;
        return res;
    }
    let ext = js_extname(&abs).to_lowercase();
    let mime = match ext.as_str() {
        ".jpg" | ".jpeg" => "image/jpeg",
        ".png" => "image/png",
        ".webp" => "image/webp",
        ".gif" => "image/gif",
        ".avif" => "image/avif",
        _ => "image/jpeg",
    };
    let bytes = tokio::fs::read(abs_path).await.unwrap_or_default();
    let mut res = Response::new(Body::from(bytes));
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=604800, immutable"),
    );
    if let Some(e) = etag
        && let Ok(v) = HeaderValue::from_str(&e)
    {
        h.insert(header::ETAG, v);
    }
    res
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new().route("/api/v1/video/actor/avatar", get(actor_avatar))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ext_and_referer() {
        assert_eq!(ext_of("https://x/a.JPEG?w=1", ""), ".jpg");
        assert_eq!(ext_of("https://x/a.png", ""), ".png");
        assert_eq!(ext_of("https://x/a", "image/webp"), ".webp");
        assert_eq!(
            referer_of("https://c0.jdbstatic.com/avatars/a.jpg"),
            "https://javdb.com/"
        );
        assert_eq!(
            referer_of("https://pics.javbus.com/a.jpg"),
            "https://www.javbus.com/"
        );
        assert_eq!(
            referer_of("https://img.example/a.jpg"),
            "https://img.example/"
        );
    }

    #[test]
    fn filename_hash_stable() {
        let n1 = file_name_of("k", "https://x/a.jpg", "image/jpeg");
        let n2 = file_name_of("k", "https://x/a.jpg", "image/jpeg");
        assert_eq!(n1, n2);
        assert_eq!(n1.len(), 20 + 4);
    }
}

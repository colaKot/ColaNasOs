//! 刮削海报 / 剧照出口：`GET /api/v1/video/art`
//! （迁移自 `routes/scrape.ts` 的 videoArt 与 `nfo.ts#findLocalPoster/findLocalFanart/findNamedImage`）。

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::get;
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::{js_number, js_string};
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::error_response;
use colanas_http::state::KernelState;
use serde_json::{Map, Value, json};
use sha1::{Digest, Sha1};

use crate::files::fs_root::{files_root, resolve_any_path};
use crate::video::actor_avatars::encode_uri_component;
use crate::video::sidecars::js_stem;
use crate::video::sources::offline_smb_prefixes;
use crate::video::util::opt_str;

fn not_found(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::NotFound, msg), rid)
}

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn is_offline_path(rel_path: &str, prefixes: &[String]) -> bool {
    let p = rel_path.replace('\\', "/");
    !p.is_empty()
        && prefixes
            .iter()
            .any(|pre| p.starts_with(&pre.replace('\\', "/")))
}

fn redirect(location: &str) -> Response {
    let mut res = Response::new(Body::empty());
    *res.status_mut() = StatusCode::FOUND;
    if let Ok(v) = HeaderValue::from_str(location) {
        res.headers_mut().insert(header::LOCATION, v);
    }
    res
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

fn is_still(p: &str) -> bool {
    let base = p
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    base.ends_with("-thumb.jpg")
        || base.ends_with("-thumb.jpeg")
        || base.ends_with("-thumb.png")
        || base.ends_with("-thumb.webp")
}

type DirListing = HashMap<String, String>;
type DirCache = Mutex<HashMap<String, (i64, DirListing)>>;
static DIR_CACHE: LazyLock<DirCache> = LazyLock::new(|| Mutex::new(HashMap::new()));

async fn list_dir_files(dir: &str) -> DirListing {
    let now = now_ms();
    {
        let g = DIR_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, files)) = g.get(dir)
            && now - *at < 15_000
        {
            return files.clone();
        }
    }
    let mut files: DirListing = HashMap::new();
    if let Ok(mut rd) = tokio::fs::read_dir(dir).await {
        while let Ok(Some(entry)) = rd.next_entry().await {
            let Ok(ft) = entry.file_type().await else {
                continue;
            };
            if ft.is_file() {
                let actual = entry.file_name().to_string_lossy().to_string();
                files.insert(actual.to_lowercase(), actual);
            }
        }
    }
    {
        let mut g = DIR_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if g.len() > 128 {
            g.clear();
        }
        g.insert(dir.to_string(), (now, files.clone()));
    }
    files
}

async fn find_named_image(dir: &str, names: &[String]) -> Option<String> {
    let files = list_dir_files(dir).await;
    if files.is_empty() {
        return None;
    }
    for name in names {
        for ext in [".jpg", ".jpeg", ".png", ".webp"] {
            let key = format!("{name}{ext}").to_lowercase();
            if let Some(actual) = files.get(&key) {
                return Some(Path::new(dir).join(actual).to_string_lossy().to_string());
            }
        }
    }
    None
}

async fn find_local_poster(abs: &str) -> Option<String> {
    let p = Path::new(abs);
    let dir = p
        .parent()
        .map(|x| x.to_string_lossy().to_string())
        .unwrap_or_default();
    let base = p
        .file_name()
        .map(|x| x.to_string_lossy().to_string())
        .unwrap_or_default();
    let stem = js_stem(&base);
    let names: Vec<String> = [
        format!("{stem}-poster"),
        format!("{stem}.poster"),
        format!("{stem}-post"),
        format!("{stem}.post"),
        format!("{stem}-cover"),
        format!("{stem}-folder"),
        format!("{stem}-thumb"),
        "poster".to_string(),
        "folder".to_string(),
        "cover".to_string(),
        "thumb".to_string(),
        stem,
    ]
    .to_vec();
    find_named_image(&dir, &names).await
}

async fn find_local_fanart(abs: &str) -> Option<String> {
    let p = Path::new(abs);
    let dir = p
        .parent()
        .map(|x| x.to_string_lossy().to_string())
        .unwrap_or_default();
    let base = p
        .file_name()
        .map(|x| x.to_string_lossy().to_string())
        .unwrap_or_default();
    let stem = js_stem(&base);
    let names: Vec<String> = [
        format!("{stem}-fanart"),
        format!("{stem}.fanart"),
        format!("{stem}-backdrop"),
        format!("{stem}-landscape"),
        format!("{stem}-background"),
        format!("{stem}-thumb"),
        "fanart".to_string(),
        "background".to_string(),
        "backdrop".to_string(),
        "landscape".to_string(),
    ]
    .to_vec();
    find_named_image(&dir, &names).await
}

fn js_num_str(f: f64) -> String {
    if f.fract() == 0.0 && f.abs() < 1e15 {
        format!("{}", f as i64)
    } else {
        format!("{f}")
    }
}

/// 从 `<任意数据目录>/video-art/<size>/<hash>.img` 形式的绝对路径里取出
/// `video-art` 之后的相对子路径（`w500/xxx.img`）；不是这种缓存路径时返回 `None`。
fn video_art_cache_rel(target: &str) -> Option<PathBuf> {
    let p = Path::new(target);
    if !p.is_absolute() {
        return None;
    }
    let comps: Vec<Component<'_>> = p.components().collect();
    let idx = comps.iter().position(
        |c| matches!(c, Component::Normal(seg) if seg.to_string_lossy().eq_ignore_ascii_case("video-art")),
    )?;
    let rest = &comps[idx + 1..];
    if rest.is_empty() || rest.iter().any(|c| !matches!(c, Component::Normal(_))) {
        return None;
    }
    let mut out = PathBuf::new();
    for c in rest {
        out.push(c.as_os_str());
    }
    Some(out)
}

async fn is_nonempty_file(p: &Path) -> bool {
    matches!(tokio::fs::metadata(p).await, Ok(st) if st.is_file() && st.len() > 0)
}

/// 旧内核数据目录留在 `video_items` 里的缓存绝对路径兼容：
/// `%APPDATA%\colanas_os_server\video-art\w500\xxx.img` 指向的旧缓存仍在，
/// 但当前数据目录是 `colanas_os_server_rust`，原样交给缩略图管线会被根校验判成
/// 越界（403 `path outside allowed root`）。这里把这类缓存路径映射到当前数据目录，
/// 旧文件还在就顺手迁入当前缓存（之后直接命中），都拿不到时返回 `None` 让调用方回退首帧。
async fn compat_art_cache_path(state: &Arc<KernelState>, target: &str) -> Option<String> {
    let Some(rel) = video_art_cache_rel(target) else {
        return Some(target.to_string());
    };
    let cur = state.data_dir.join("video-art").join(&rel);
    if is_nonempty_file(&cur).await {
        return Some(cur.to_string_lossy().to_string());
    }
    let old = Path::new(target);
    if !is_nonempty_file(old).await {
        return None;
    }
    if let Some(parent) = cur.parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }
    if tokio::fs::copy(old, &cur).await.is_ok() && is_nonempty_file(&cur).await {
        Some(cur.to_string_lossy().to_string())
    } else {
        None
    }
}

struct VideoArtRow {
    nfo_poster: Option<String>,
    nfo_fanart: Option<String>,
    nfo_thumb: Option<String>,
    rel_path: String,
}

async fn art(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let id = js_string(q.get("id"));
    if id.is_empty() {
        return error_response(&ApiError::code(ErrorCode::BadRequest, "id required"), &rid);
    }
    let video_res = state
        .db
        .read({
            let id = id.clone();
            move |conn| {
                let mut stmt = conn.prepare(
                    "select nfo_poster, nfo_fanart, nfo_thumb, rel_path from video_items where id = ?1",
                )?;
                let mut rows = stmt.query([&id])?;
                match rows.next()? {
                    Some(r) => Ok(Some(VideoArtRow {
                        nfo_poster: opt_str(r, "nfo_poster")?,
                        nfo_fanart: opt_str(r, "nfo_fanart")?,
                        nfo_thumb: opt_str(r, "nfo_thumb")?,
                        rel_path: opt_str(r, "rel_path")?.unwrap_or_default(),
                    })),
                    None => Ok(None),
                }
            }
        })
        .await;
    let vrow = match video_res {
        Ok(r) => r,
        Err(e) => return internal(&rid, e),
    };
    let prefixes = match state.db.read(|conn| Ok(offline_smb_prefixes(conn)?)).await {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };

    if vrow.is_none() {
        let img_res = state
            .db
            .read({
                let id = id.clone();
                move |conn| {
                    let mut stmt =
                        conn.prepare("select rel_path, mime from image_items where id = ?1")?;
                    let mut rows = stmt.query([&id])?;
                    match rows.next()? {
                        Some(r) => Ok(Some((
                            opt_str(r, "rel_path")?.unwrap_or_default(),
                            opt_str(r, "mime")?.unwrap_or_default(),
                        ))),
                        None => Ok(None),
                    }
                }
            })
            .await;
        let img = match img_res {
            Ok(v) => v,
            Err(e) => return internal(&rid, e),
        };
        let Some((rel_path, mime)) = img else {
            return not_found(&rid, "item not found");
        };
        if is_offline_path(&rel_path, &prefixes) {
            return not_found(&rid, "source offline");
        }
        let abs = match resolve_any_path(&files_root(), Some(&rel_path)) {
            Ok(a) => a,
            Err(_) => return not_found(&rid, "source missing"),
        };
        let bytes = tokio::fs::read(&abs).await.unwrap_or_default();
        let ct = if mime.is_empty() {
            "application/octet-stream"
        } else {
            mime.as_str()
        };
        return bytes_response(bytes, ct, "private, max-age=86400");
    }

    let row = vrow.unwrap();
    if is_offline_path(&row.rel_path, &prefixes) {
        return not_found(&rid, "source offline");
    }
    let kind = match q.get("kind") {
        Some(v) => js_string(Some(v)),
        None => "poster".to_string(),
    };
    let is_fanart = kind == "fanart";
    let mut target = if is_fanart {
        row.nfo_fanart.clone().unwrap_or_default()
    } else if !row.nfo_poster.as_deref().unwrap_or("").is_empty() {
        row.nfo_poster.clone().unwrap_or_default()
    } else {
        row.nfo_thumb.clone().unwrap_or_default()
    }
    .trim()
    .to_string();
    if !is_fanart && is_still(&target) {
        target.clear();
    }
    if target.is_empty()
        && let Ok(abs) = resolve_any_path(&files_root(), Some(&row.rel_path))
    {
        let hit = if is_fanart {
            find_local_fanart(&abs).await
        } else {
            find_local_poster(&abs).await
        };
        if let Some(h) = hit
            && (is_fanart || !is_still(&h))
        {
            target = h;
        }
    }
    if target.is_empty() && is_fanart {
        let fallback = if !row.nfo_poster.as_deref().unwrap_or("").is_empty() {
            row.nfo_poster.unwrap_or_default()
        } else {
            row.nfo_thumb.unwrap_or_default()
        };
        target = fallback.trim().to_string();
    }
    if target.is_empty() {
        return not_found(&rid, "no art");
    }
    let lower = target.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return redirect(&target);
    }
    let target = match compat_art_cache_path(&state, &target).await {
        Some(t) => t,
        None => {
            return redirect(&format!(
                "/api/v1/video/poster?id={}",
                encode_uri_component(&id)
            ));
        }
    };
    let meta = match tokio::fs::metadata(&target).await {
        Ok(st) if st.is_file() && st.len() > 0 => st,
        _ => {
            return redirect(&format!(
                "/api/v1/video/poster?id={}",
                encode_uri_component(&id)
            ));
        }
    };
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as f64 * 1000.0 + d.subsec_millis() as f64)
        .unwrap_or(0.0);
    let material = format!("{}:{}:{}", target, js_num_str(mtime_ms), meta.len());
    let mut h = Sha1::new();
    h.update(material.as_bytes());
    let digest = hex::encode(h.finalize());
    let etag = format!("\"{}\"", &digest[..20.min(digest.len())]);
    let want_size = q
        .get("size")
        .map(|v| js_number(Some(v)))
        .filter(|n| n.is_finite() && *n != 0.0)
        .unwrap_or(0.0);
    if want_size > 0.0 {
        let mut tq: Map<String, Value> = Map::new();
        tq.insert("path".into(), Value::String(target.clone()));
        tq.insert("size".into(), json!(want_size));
        tq.insert("scope".into(), Value::String("video".into()));
        let inm = req
            .headers()
            .get("if-none-match")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        return match crate::files::thumb::thumb_response(&state, &tq, inm.as_deref(), &rid).await {
            Ok(res) => res,
            Err(e) => error_response(&e, &rid),
        };
    }
    let inm = req
        .headers()
        .get("if-none-match")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if inm == etag {
        let mut res = Response::new(Body::empty());
        *res.status_mut() = StatusCode::NOT_MODIFIED;
        return res;
    }
    let ext = Path::new(&target)
        .extension()
        .map(|x| x.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let ct = match ext.as_str() {
        "png" => "image/png",
        "webp" => "image/webp",
        _ => "image/jpeg",
    };
    let bytes = tokio::fs::read(&target).await.unwrap_or_default();
    let mut res = bytes_response(bytes, ct, "private, max-age=86400");
    if let Ok(v) = HeaderValue::from_str(&etag) {
        res.headers_mut().insert(header::ETAG, v);
    }
    res
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new().route("/api/v1/video/art", get(art))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn still_detection() {
        assert!(is_still("a/b/movie-thumb.jpg"));
        assert!(is_still("C:\\x\\Movie-THUMB.PNG"));
        assert!(is_still("-thumb.jpeg"));
        assert!(is_still("x-thumb.webp"));
        assert!(!is_still("a/b/movie.jpg"));
        assert!(!is_still("a/b/my-thumb.jpg.bak"));
        assert!(!is_still("a/b/moviesthumb.jpg"));
    }

    #[test]
    fn legacy_video_art_cache_paths() {
        let rel = video_art_cache_rel(
            r"C:\Users\cola\AppData\Roaming\colanas_os_server\video-art\w500\abc.img",
        );
        assert_eq!(rel, Some(PathBuf::from("w500").join("abc.img")));
        // 非缓存路径（影片原图 / 相对路径）不受影响
        assert_eq!(video_art_cache_rel(r"D:\movie\tv\Show\poster.jpg"), None);
        assert_eq!(video_art_cache_rel("video-art/w500/abc.img"), None);
        // 目录穿越不映射
        assert_eq!(
            video_art_cache_rel(r"C:\data\video-art\w500\..\..\secret.txt"),
            None
        );
    }
}

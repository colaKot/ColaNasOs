//! 本地博客目录源 / 浏览 / 播放进度 / 合集（对齐 `src/modules/blog/local.ts`）。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use colanas_core::auth::sign_token;
use colanas_core::error::ApiError;
use colanas_http::body_json;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use rusqlite::params;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};
use tokio_util::io::ReaderStream;

use super::u::{js_str, js_trim, new_id, now};

pub const MEDIA_TOKEN_TTL: i64 = 12 * 3600;

const AUDIO_EXTS: &[&str] = &[
    ".mp3", ".m4a", ".m4b", ".aac", ".wav", ".flac", ".ogg", ".oga", ".opus", ".wma", ".aiff",
    ".aif", ".ape", ".mka",
];
const IMAGE_EXTS: &[&str] = &[".jpg", ".jpeg", ".png", ".webp", ".avif", ".bmp", ".gif"];
const WEB_UNSAFE: &[&str] = &[".ape", ".wma", ".aiff", ".aif", ".alac"];

pub fn uid_of(req: &Request) -> String {
    crate::pt::core::uid_of(req)
}

fn abs_path(input: &str) -> String {
    let raw = crate::files::fs_root::absolute_input(input);
    let p = crate::files::fs_root::resolve_abs(&raw);
    p.to_string_lossy().to_string()
}

pub fn normalize_abs(input: &str) -> String {
    let raw = crate::files::fs_root::absolute_input(input);
    let p = crate::files::fs_root::resolve_abs(&raw);
    crate::files::fs_root::to_posix(&p.to_string_lossy())
}

fn ext_of(name: &str) -> String {
    crate::files::download::ext_lower(name)
}

fn is_audio_name(name: &str) -> bool {
    let e = ext_of(name);
    AUDIO_EXTS.contains(&e.as_str())
}

fn base_name_lower(name: &str) -> String {
    let base = crate::files::download::basename_of(name);
    let ext = ext_of(&base);
    let stem = if !ext.is_empty() && base.len() > ext.len() {
        &base[..base.len() - ext.len()]
    } else {
        &base[..]
    };
    stem.to_lowercase()
}

fn title_of(name: &str) -> String {
    let base = crate::files::download::basename_of(name);
    let ext = ext_of(&base);
    if !ext.is_empty() && base.len() > ext.len() {
        base[..base.len() - ext.len()].to_string()
    } else {
        base
    }
}

fn is_under(root_abs: &str, target_abs: &str) -> bool {
    let root = crate::files::fs_root::resolve_abs(&crate::files::fs_root::absolute_input(root_abs));
    let target =
        crate::files::fs_root::resolve_abs(&crate::files::fs_root::absolute_input(target_abs));
    let rel = crate::files::fs_root::relative_between(&root, &target);
    let s = rel.to_string_lossy();
    s.is_empty() || (!s.starts_with("..") && !rel.is_absolute())
}

pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    // 近似 localeCompare(a, b, undefined, { numeric: true })
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    let (mut i, mut j) = (0usize, 0usize);
    while i < ac.len() && j < bc.len() {
        if ac[i].is_ascii_digit() && bc[j].is_ascii_digit() {
            let si = i;
            while i < ac.len() && ac[i].is_ascii_digit() {
                i += 1;
            }
            let sj = j;
            while j < bc.len() && bc[j].is_ascii_digit() {
                j += 1;
            }
            let na: String = ac[si..i].iter().collect();
            let nb: String = bc[sj..j].iter().collect();
            let va: u128 = na.trim_start_matches('0').parse().unwrap_or(0);
            let vb: u128 = nb.trim_start_matches('0').parse().unwrap_or(0);
            if va != vb {
                return va.cmp(&vb);
            }
            if na.len() != nb.len() {
                return na.len().cmp(&nb.len());
            }
            continue;
        }
        let ca = ac[i].to_lowercase().next().unwrap_or(ac[i]);
        let cb = bc[j].to_lowercase().next().unwrap_or(bc[j]);
        if ca != cb {
            return ca.cmp(&cb);
        }
        i += 1;
        j += 1;
    }
    ac.len().cmp(&bc.len())
}

fn image_priority(ext: &str) -> usize {
    IMAGE_EXTS.iter().position(|e| *e == ext).unwrap_or(99)
}

fn image_index_of_dir(dir: &str) -> HashMap<String, String> {
    let mut out: HashMap<String, String> = HashMap::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    let mut files: Vec<(usize, String)> = Vec::new();
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        if !ft.is_file() {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_string();
        let ext = ext_of(&name);
        if IMAGE_EXTS.contains(&ext.as_str()) {
            files.push((image_priority(&ext), name));
        }
    }
    files.sort_by_key(|(p, _)| *p);
    for (_, name) in files {
        let key = base_name_lower(&name);
        if !out.contains_key(&key) {
            out.insert(
                key,
                Path::new(dir).join(&name).to_string_lossy().to_string(),
            );
        }
    }
    out
}

fn covers_of(audios: &[String]) -> Vec<Option<String>> {
    let mut cache: HashMap<String, HashMap<String, String>> = HashMap::new();
    audios
        .iter()
        .map(|abs| {
            let dir = Path::new(abs)
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            let idx = cache
                .entry(dir.clone())
                .or_insert_with(|| image_index_of_dir(&dir));
            idx.get(&base_name_lower(abs)).cloned()
        })
        .collect()
}

fn audio_files_under(dir: &str, max: usize, max_depth: i64) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    fn walk(dir: &Path, depth: i64, max: usize, max_depth: i64, out: &mut Vec<String>) {
        if out.len() >= max || depth > max_depth {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<(String, PathBuf, bool, bool)> = Vec::new();
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let Ok(ft) = e.file_type() else { continue };
            entries.push((name, e.path(), ft.is_dir(), ft.is_file()));
        }
        entries.sort_by(|a, b| natural_cmp(&a.0, &b.0));
        for (name, path, is_dir, is_file) in entries {
            if out.len() >= max {
                return;
            }
            if is_dir {
                walk(&path, depth + 1, max, max_depth, out);
            } else if is_file && is_audio_name(&name) {
                let abs = path.to_string_lossy().to_string();
                out.push(crate::files::fs_root::to_posix(&abs));
            }
        }
    }
    walk(Path::new(dir), 0, max, max_depth, &mut out);
    out
}

fn header_str(v: &str) -> HeaderValue {
    HeaderValue::from_str(v).unwrap_or_else(|_| HeaderValue::from_static(""))
}

fn set_header(res: &mut Response, name: header::HeaderName, value: &str) {
    res.headers_mut().insert(name, header_str(value));
}

/// 把任意绝对路径文件流给客户端（Range / ETag / If-None-Match / If-Range）。
pub async fn stream_abs_file(
    hdrs: &axum::http::HeaderMap,
    abs: &str,
    cache_seconds: u64,
    disposition_inline: Option<bool>,
    rid: &str,
) -> Response {
    let inm = hdrs
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let mut range_header = hdrs
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let if_range = hdrs
        .get(header::IF_RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let meta = match tokio::fs::metadata(abs).await {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return error_response(&ApiError::not_found("file not found"), rid);
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return error_response(&ApiError::forbidden("permission denied"), rid);
        }
        Err(e) => return error_response(&ApiError::internal(e.to_string()), rid),
    };
    if !meta.is_file() {
        return error_response(&ApiError::bad_request("path is not a file"), rid);
    }
    let size = meta.len() as i64;
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0);
    let etag = crate::files::download::etag_of(size, mtime_ms);
    let mut res = Response::new(Body::empty());
    set_header(&mut res, header::ETAG, &etag);
    set_header(
        &mut res,
        header::LAST_MODIFIED,
        &colanas_http::static_web::http_date(mtime_ms as i64),
    );
    set_header(&mut res, header::ACCEPT_RANGES, "bytes");
    set_header(
        &mut res,
        header::CACHE_CONTROL,
        &if cache_seconds > 0 {
            format!("private, max-age={cache_seconds}")
        } else {
            "private, max-age=0".to_string()
        },
    );
    set_header(
        &mut res,
        header::CONTENT_TYPE,
        &crate::files::download::content_type_of(abs),
    );
    if let Some(inline) = disposition_inline {
        set_header(
            &mut res,
            header::CONTENT_DISPOSITION,
            &crate::files::download::disposition(&crate::files::download::basename_of(abs), inline),
        );
    }
    if let Some(inm) = inm {
        if crate::files::download::matches_etag(&inm, &etag) {
            *res.status_mut() = StatusCode::NOT_MODIFIED;
            return res;
        }
    }
    if let (Some(_), Some(ifr)) = (range_header.as_ref(), if_range) {
        if ifr != etag {
            range_header = None;
        }
    }
    let plan = match range_header.as_deref() {
        None => Ok(None),
        Some(h) => match crate::files::download::parse_range(Some(h), size) {
            crate::files::download::RangeResult::None => Ok(None),
            crate::files::download::RangeResult::Unsatisfiable => Err(size),
            crate::files::download::RangeResult::Partial { start, end } => Ok(Some((start, end))),
        },
    };
    let (start, len) = match plan {
        Err(total) => {
            *res.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
            set_header(&mut res, header::CONTENT_RANGE, &format!("bytes */{total}"));
            return res;
        }
        Ok(None) => {
            *res.status_mut() = StatusCode::OK;
            set_header(&mut res, header::CONTENT_LENGTH, &size.to_string());
            (0i64, size)
        }
        Ok(Some((s, e))) => {
            *res.status_mut() = StatusCode::PARTIAL_CONTENT;
            set_header(
                &mut res,
                header::CONTENT_RANGE,
                &format!("bytes {s}-{e}/{size}"),
            );
            set_header(&mut res, header::CONTENT_LENGTH, &(e - s + 1).to_string());
            (s, e - s + 1)
        }
    };
    let mut file = match tokio::fs::File::open(abs).await {
        Ok(f) => f,
        Err(e) => return error_response(&ApiError::internal(e.to_string()), rid),
    };
    if start > 0 {
        if let Err(e) = file.seek(SeekFrom::Start(start as u64)).await {
            return error_response(&ApiError::internal(e.to_string()), rid);
        }
    }
    let limited = file.take(len.max(0) as u64);
    *res.body_mut() = Body::from_stream(ReaderStream::new(limited));
    res
}

// ---------------------------------------------------------------- DB helpers

async fn all_roots(state: &KernelState) -> Vec<String> {
    let rows: Vec<String> = state
        .db
        .read(|conn| {
            let mut stmt = conn.prepare("select path from blog_local_sources")?;
            let mut rs = stmt.query_map([], |r| r.get::<_, Option<String>>(0))?;
            let mut out = Vec::new();
            while let Some(r) = rs.next() {
                out.push(r?.unwrap_or_default());
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    rows.into_iter()
        .map(|p| normalize_abs(&p))
        .filter(|p| !p.is_empty())
        .collect()
}

async fn owner_roots(state: &KernelState, owner: String) -> Vec<String> {
    let rows: Vec<String> = state
        .db
        .read(move |conn| {
            let mut stmt =
                conn.prepare("select path from blog_local_sources where owner_id = ?1")?;
            let mut rs = stmt.query_map(params![owner], |r| r.get::<_, Option<String>>(0))?;
            let mut out = Vec::new();
            while let Some(r) = rs.next() {
                out.push(r?.unwrap_or_default());
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    rows.into_iter()
        .map(|p| normalize_abs(&p))
        .filter(|p| !p.is_empty())
        .collect()
}

fn under_any(roots: &[String], abs: &str) -> bool {
    roots.iter().any(|r| is_under(r, abs))
}

fn cover_url_of(audio_abs: &str, token: &str) -> String {
    let enc = crate::music::net::encode_uri_component;
    format!(
        "/api/v1/blog/local/cover?path={}&token={}",
        enc(&crate::files::fs_root::to_posix(audio_abs)),
        enc(token)
    )
}

fn q_str(q: &Map<String, Value>, key: &str) -> String {
    js_str(q.get(key)).trim().to_string()
}

// ---------------------------------------------------------------- 目录源

pub async fn sources_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let owner = uid_of(&req);
    let rows: Vec<(String, String, String, i64, i64)> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select id, name, path, created_at, updated_at from blog_local_sources
                  where owner_id = ?1 order by created_at desc, id",
            )?;
            let mut rs = stmt.query_map(params![owner], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                ))
            })?;
            let mut out = Vec::new();
            while let Some(r) = rs.next() {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(id, name, path, created_at, updated_at)| {
            json!({
                "id": id, "name": name, "path": path,
                "createdAt": created_at, "updatedAt": updated_at,
            })
        })
        .collect();
    json_ok(json!({ "items": items }))
}

pub async fn source_add(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = uid_of(&req);
    let body = body_json(&req);
    let raw = js_str(body.get("path")).trim().to_string();
    if raw.is_empty() {
        return error_response(&ApiError::bad_request("path required"), &rid);
    }
    let abs = normalize_abs(&raw);
    let target = abs_path(&raw);
    let meta = match tokio::fs::metadata(&target).await {
        Ok(m) => m,
        Err(_) => return error_response(&ApiError::bad_request("path not found"), &rid),
    };
    if !meta.is_dir() {
        return error_response(&ApiError::bad_request("path is not a directory"), &rid);
    }
    let owner_c = owner.clone();
    let abs_c = abs.clone();
    let existing: Option<(String, String, String, i64, i64)> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select id, name, path, created_at, updated_at from blog_local_sources where owner_id = ?1",
            )?;
            let mut rs = stmt.query_map(params![owner_c], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                ))
            })?;
            while let Some(r) = rs.next() {
                let row = r?;
                if normalize_abs(&row.2) == abs_c {
                    return Ok(Some(row));
                }
            }
            Ok(None)
        })
        .await
        .ok()
        .flatten();
    if let Some((id, name, path, created_at, updated_at)) = existing {
        return json_ok(json!({
            "id": id, "name": name, "path": path,
            "createdAt": created_at, "updatedAt": updated_at,
        }));
    }
    let name_body = js_str(body.get("name")).trim().to_string();
    let name = if !name_body.is_empty() {
        name_body
    } else {
        let b = crate::files::download::basename_of(&abs);
        if b.is_empty() { abs.clone() } else { b }
    };
    let id = new_id(12);
    let t = now();
    let id_c = id.clone();
    let name_c = name.clone();
    let abs_c = abs.clone();
    let owner_c = owner.clone();
    if state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into blog_local_sources (id, owner_id, name, path, created_at, updated_at)
                 values (?1, ?2, ?3, ?4, ?5, ?5)",
                params![id_c, owner_c, name_c, abs_c, t],
            )?;
            Ok(())
        })
        .await
        .is_err()
    {
        return error_response(&ApiError::internal("insert failed"), &rid);
    }
    json_ok(json!({
        "id": id, "name": name, "path": abs,
        "createdAt": t, "updatedAt": t,
    }))
}

pub async fn source_remove(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let owner = uid_of(&req);
    let body = body_json(&req);
    let id = js_str(body.get("id"));
    if !id.is_empty() {
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "delete from blog_local_sources where id = ?1 and owner_id = ?2",
                    params![id, owner],
                )?;
                Ok(())
            })
            .await;
    }
    json_ok(json!({ "ok": true }))
}

pub async fn browse(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let owner = uid_of(&req);
    let source_id = q_str(&q, "sourceId");
    let owner_c = owner.clone();
    let source: Option<(String, String)> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select name, path from blog_local_sources where id = ?1 and owner_id = ?2",
            )?;
            let mut rs = stmt.query_map(params![source_id, owner_c], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                ))
            })?;
            match rs.next() {
                Some(r) => Ok(Some(r?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    let Some((_, source_path)) = source else {
        return error_response(&ApiError::not_found("source not found"), &rid);
    };
    let source_abs = normalize_abs(&source_path);
    let qpath = q_str(&q, "path");
    let abs = if !qpath.is_empty() {
        normalize_abs(&qpath)
    } else {
        source_abs.clone()
    };
    if !is_under(&source_abs, &abs) {
        return error_response(&ApiError::bad_request("path outside source"), &rid);
    }
    let native = abs_path(&abs);
    let meta = match tokio::fs::metadata(&native).await {
        Ok(m) => m,
        Err(_) => return error_response(&ApiError::not_found("path not found"), &rid),
    };
    if !meta.is_dir() {
        return error_response(&ApiError::bad_request("path is not a directory"), &rid);
    }
    let dir_abs = native.clone();
    let token = sign_token(
        "blog-local",
        &["blog:read".to_string()],
        &state.secret,
        Some(MEDIA_TOKEN_TTL),
    );
    let dir_c = dir_abs.clone();
    let token_c = token.clone();
    let scan = tokio::task::spawn_blocking(
        move || -> Result<(Vec<(String, String)>, Vec<Value>, Vec<String>), std::io::Error> {
            let rd = std::fs::read_dir(&dir_c)?;
            let cover_index = image_index_of_dir(&dir_c);
            let mut dirs: Vec<(String, String)> = Vec::new();
            let mut audios: Vec<Value> = Vec::new();
            let mut audio_paths: Vec<String> = Vec::new();
            for e in rd.flatten() {
                let Ok(ft) = e.file_type() else { continue };
                let name = e.file_name().to_string_lossy().to_string();
                let full = Path::new(&dir_c).join(&name);
                if ft.is_dir() {
                    dirs.push((
                        name,
                        crate::files::fs_root::to_posix(&full.to_string_lossy()),
                    ));
                } else if ft.is_file() && is_audio_name(&name) {
                    let file_abs = full.to_string_lossy().to_string();
                    let size = std::fs::metadata(&full)
                        .map(|m| m.len() as i64)
                        .unwrap_or(0);
                    let has_cover = cover_index.contains_key(&base_name_lower(&name));
                    let posix = crate::files::fs_root::to_posix(&file_abs);
                    audio_paths.push(posix.clone());
                    audios.push(json!({
                        "name": name,
                        "title": title_of(&name),
                        "path": posix,
                        "size": size,
                        "coverUrl": if has_cover { json!(cover_url_of(&file_abs, &token_c)) } else { Value::Null },
                    }));
                }
            }
            Ok((dirs, audios, audio_paths))
        },
    )
    .await;
    let (mut dirs, mut audios, audio_paths) = match scan {
        Ok(Ok(v)) => v,
        _ => return error_response(&ApiError::not_found("path not found"), &rid),
    };
    dirs.sort_by(|a, b| natural_cmp(&a.0, &b.0));
    audios.sort_by(|a, b| {
        natural_cmp(
            a.get("name").and_then(|v| v.as_str()).unwrap_or(""),
            b.get("name").and_then(|v| v.as_str()).unwrap_or(""),
        )
    });
    let progress = progress_for(&state, &owner, &audio_paths).await;
    for a in audios.iter_mut() {
        let p = a.get("path").and_then(|v| v.as_str()).unwrap_or("");
        let (listened, pos, _) = progress.get(p).copied().unwrap_or((false, 0, 0));
        if let Some(obj) = a.as_object_mut() {
            obj.insert("listened".into(), json!(listened));
            obj.insert("positionMs".into(), json!(pos));
        }
    }
    let dir_posix = crate::files::fs_root::to_posix(&dir_abs);
    let parent = if dir_posix == source_abs {
        Value::Null
    } else {
        let parent_native = Path::new(&dir_abs)
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        json!(crate::files::fs_root::to_posix(&parent_native))
    };
    let dirs_json: Vec<Value> = dirs
        .into_iter()
        .map(|(name, path)| json!({"name": name, "path": path}))
        .collect();
    json_ok(json!({
        "path": dir_posix,
        "parent": parent,
        "dirs": dirs_json,
        "audios": audios,
    }))
}

async fn progress_for(
    state: &KernelState,
    owner: &str,
    paths: &[String],
) -> HashMap<String, (bool, i64, i64)> {
    let mut map = HashMap::new();
    if paths.is_empty() {
        return map;
    }
    let owner = owner.to_string();
    for chunk in paths.chunks(400) {
        let chunk_v: Vec<String> = chunk.to_vec();
        let owner_c = owner.clone();
        let rows: Vec<(String, i64, i64, i64)> = state
            .db
            .read(move |conn| {
                let ph = vec!["?"; chunk_v.len()].join(",");
                let sql = format!(
                    "select path, position_ms, listened, updated_at from blog_local_progress where owner_id = ?1 and path in ({ph})"
                );
                let mut stmt = conn.prepare(&sql)?;
                let mut params_v: Vec<rusqlite::types::Value> =
                    vec![rusqlite::types::Value::Text(owner_c)];
                for p in chunk_v {
                    params_v.push(rusqlite::types::Value::Text(p));
                }
                let mut rs = stmt.query_map(rusqlite::params_from_iter(params_v.iter()), |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                        r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                        r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    ))
                })?;
                let mut out = Vec::new();
                while let Some(r) = rs.next() {
                    out.push(r?);
                }
                Ok(out)
            })
            .await
            .unwrap_or_default();
        for (path, pos, listened, updated) in rows {
            map.insert(path, (listened == 1, pos, updated));
        }
    }
    map
}

pub async fn local_progress(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = uid_of(&req);
    let body = body_json(&req);
    let abs = normalize_abs(&js_str(body.get("path")));
    let roots = owner_roots(&state, owner.clone()).await;
    if abs.is_empty() || !is_audio_name(&abs) || !under_any(&roots, &abs) {
        return error_response(&ApiError::bad_request("invalid path"), &rid);
    }
    let duration = colanas_core::json_util::js_number(body.get("durationMs"))
        .max(0.0)
        .floor() as i64;
    let mut position = colanas_core::json_util::js_number(body.get("positionMs"))
        .max(0.0)
        .floor() as i64;
    if duration > 0 && position > duration {
        position = duration;
    }
    let prev: Option<i64> = {
        let owner_c = owner.clone();
        let abs_c = abs.clone();
        state
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare(
                    "select listened from blog_local_progress where owner_id = ?1 and path = ?2",
                )?;
                let mut rs =
                    stmt.query_map(params![owner_c, abs_c], |r| r.get::<_, Option<i64>>(0))?;
                Ok(rs.next().and_then(|r| r.ok()).flatten())
            })
            .await
            .ok()
            .flatten()
    };
    let listened =
        prev.unwrap_or(0) == 1 || (duration > 0 && (position as f64 / duration as f64) >= 0.9);
    let t = now();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into blog_local_progress
                   (owner_id, path, position_ms, duration_ms, listened, updated_at)
                 values (?1, ?2, ?3, ?4, ?5, ?6)
                 on conflict (owner_id, path) do update set
                   position_ms = excluded.position_ms,
                   duration_ms = excluded.duration_ms,
                   listened = excluded.listened,
                   updated_at = excluded.updated_at",
                params![
                    owner,
                    abs,
                    position,
                    duration,
                    if listened { 1 } else { 0 },
                    t
                ],
            )?;
            Ok(())
        })
        .await;
    json_ok(json!({ "ok": true }))
}

pub async fn local_audio_url(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let raw = q_str(&q, "path");
    if raw.is_empty() {
        return error_response(&ApiError::not_found("audio missing"), &rid);
    }
    let abs = normalize_abs(&raw);
    let roots = all_roots(&state).await;
    if !is_audio_name(&abs) || !under_any(&roots, &abs) || !Path::new(&abs_path(&abs)).exists() {
        return error_response(&ApiError::not_found("audio missing"), &rid);
    }
    let token = sign_token(
        "blog-local",
        &["blog:read".to_string()],
        &state.secret,
        Some(MEDIA_TOKEN_TTL),
    );
    let enc = crate::music::net::encode_uri_component;
    let format = if q_str(&q, "format") == "auto" {
        "&format=auto"
    } else {
        ""
    };
    let url = format!(
        "/api/v1/blog/local/audio?path={}&token={}{format}",
        enc(&crate::files::fs_root::to_posix(&abs)),
        enc(&token)
    );
    json_ok(json!({ "url": url, "expiresInSec": MEDIA_TOKEN_TTL }))
}

pub async fn local_audio(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let raw = q_str(&q, "path");
    if raw.is_empty() {
        return error_response(&ApiError::not_found("audio missing"), &rid);
    }
    let abs = normalize_abs(&raw);
    let roots = all_roots(&state).await;
    if !is_audio_name(&abs) || !under_any(&roots, &abs) {
        return error_response(&ApiError::not_found("audio missing"), &rid);
    }
    let src = abs_path(&abs);
    let range_owned = req
        .headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    if q_str(&q, "format") == "auto"
        && WEB_UNSAFE.contains(&ext_of(&abs).as_str())
        && let Some(resp) =
            crate::music::audio_stream::stream_wav(&src, range_owned.as_deref()).await
    {
        return resp;
    }
    stream_abs_file(req.headers(), &src, 0, None, &rid).await
}

pub async fn local_cover(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let raw = q_str(&q, "path");
    if raw.is_empty() {
        return error_response(&ApiError::not_found("cover missing"), &rid);
    }
    let abs = normalize_abs(&raw);
    let roots = all_roots(&state).await;
    if !is_audio_name(&abs) || !under_any(&roots, &abs) {
        return error_response(&ApiError::not_found("cover missing"), &rid);
    }
    let dir = Path::new(&abs_path(&abs))
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let dir_c = dir.clone();
    let key = base_name_lower(&abs);
    let cover = tokio::task::spawn_blocking(move || image_index_of_dir(&dir_c).get(&key).cloned())
        .await
        .unwrap_or(None);
    let Some(cover) = cover else {
        return error_response(&ApiError::not_found("cover missing"), &rid);
    };
    stream_abs_file(req.headers(), &cover, 3600, None, &rid).await
}

pub async fn local_delete(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let owner = uid_of(&req);
    let roots = owner_roots(&state, owner.clone()).await;
    let body = body_json(&req);
    let paths: Vec<String> = body
        .get("paths")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().map(|x| js_str(Some(x))).collect())
        .unwrap_or_default();
    let mut deleted = 0i64;
    for raw in paths {
        let abs = normalize_abs(&raw);
        if abs.is_empty() || !under_any(&roots, &abs) {
            continue;
        }
        if roots.iter().any(|r| r == &abs) {
            continue;
        }
        let target = abs_path(&abs);
        let abs_audio = abs.clone();
        let target_c = target.clone();
        let op = tokio::task::spawn_blocking(move || -> Option<(bool, bool)> {
            let Ok(meta) = std::fs::metadata(&target_c) else {
                return None;
            };
            let is_dir = meta.is_dir();
            let is_audio = !is_dir && is_audio_name(&abs_audio);
            if !is_dir && !is_audio {
                return None;
            }
            let removed = if is_dir {
                std::fs::remove_dir_all(&target_c).is_ok()
            } else {
                std::fs::remove_file(&target_c).is_ok()
            };
            Some((is_dir, removed))
        })
        .await
        .unwrap_or(None);
        let Some((is_dir, removed)) = op else {
            continue;
        };
        if !removed {
            continue;
        }
        deleted += 1;
        let prefix = format!("{abs}/");
        let owner_c = owner.clone();
        let abs_c = abs.clone();
        let prefix_c = prefix.clone();
        let _ = state
            .db
            .write(move |tx| {
                if is_dir {
                    tx.execute(
                        "delete from blog_collection_items where owner_id = ?1 and (path = ?2 or substr(path, 1, ?3) = ?4)",
                        params![owner_c, abs_c, prefix_c.chars().count() as i64 + 0, prefix_c],
                    )?;
                    tx.execute(
                        "delete from blog_local_progress where owner_id = ?1 and (path = ?2 or substr(path, 1, ?3) = ?4)",
                        params![owner_c, abs_c, prefix_c.chars().count() as i64 + 0, prefix_c],
                    )?;
                } else {
                    tx.execute(
                        "delete from blog_collection_items where owner_id = ?1 and path = ?2",
                        params![owner_c, abs_c],
                    )?;
                    tx.execute(
                        "delete from blog_local_progress where owner_id = ?1 and path = ?2",
                        params![owner_c, abs_c],
                    )?;
                }
                Ok(())
            })
            .await;
    }
    json_ok(json!({ "ok": true, "deleted": deleted }))
}

// ---------------------------------------------------------------- 合集

struct CollectionRow {
    id: String,
    name: String,
    description: String,
    created_at: i64,
    updated_at: i64,
}

async fn load_collection(state: &KernelState, id: String, owner: String) -> Option<CollectionRow> {
    state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select id, name, description, created_at, updated_at
                   from blog_collections where id = ?1 and owner_id = ?2",
            )?;
            let mut rs = stmt.query_map(params![id, owner], |r| {
                Ok(CollectionRow {
                    id: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    name: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    description: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    created_at: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    updated_at: r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                })
            })?;
            match rs.next() {
                Some(r) => Ok(Some(r?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten()
}

async fn collection_tracks_and_first(state: &KernelState, id: &str) -> (i64, Option<String>) {
    let id_c = id.to_string();
    state
        .db
        .read(move |conn| {
            let n: i64 = conn
                .query_row(
                    "select count(*) from blog_collection_items where collection_id = ?1",
                    params![id_c],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap_or(0);
            let first: Option<String> = conn
                .query_row(
                    "select path from blog_collection_items where collection_id = ?1
                      order by position, created_at limit 1",
                    params![id_c],
                    |r| r.get::<_, Option<String>>(0),
                )
                .ok()
                .flatten();
            Ok((n, first))
        })
        .await
        .unwrap_or((0, None))
}

pub async fn collections_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let owner = uid_of(&req);
    let rows: Vec<(String, String, String, i64, i64, i64, Option<String>)> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select c.id, c.name, c.description, c.created_at, c.updated_at,
                        (select count(*) from blog_collection_items i where i.collection_id = c.id) as tracks,
                        (select i.path from blog_collection_items i where i.collection_id = c.id
                          order by i.position, i.created_at limit 1) as first_path
                   from blog_collections c
                  where c.owner_id = ?1
                  order by c.created_at desc, c.id
                  limit 200",
            )?;
            let mut rs = stmt.query_map(params![owner], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(5)?.unwrap_or(0),
                    r.get::<_, Option<String>>(6)?,
                ))
            })?;
            let mut out = Vec::new();
            while let Some(r) = rs.next() {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let firsts: Vec<String> = rows
        .iter()
        .map(|r| r.6.clone().unwrap_or_default())
        .filter(|s| !s.is_empty())
        .collect();
    let covers = {
        let firsts_c = firsts.clone();
        tokio::task::spawn_blocking(move || covers_of(&firsts_c))
            .await
            .unwrap_or_default()
    };
    let token = sign_token(
        "blog-local",
        &["blog:read".to_string()],
        &state.secret,
        Some(MEDIA_TOKEN_TTL),
    );
    let mut cover_at = 0usize;
    let items: Vec<Value> = rows
        .into_iter()
        .map(
            |(id, name, description, created_at, updated_at, tracks, first_path)| {
                let mut cover: Option<String> = None;
                if let Some(fp) = first_path.as_deref().filter(|s| !s.is_empty()) {
                    if covers.get(cover_at).map(|c| c.is_some()).unwrap_or(false) {
                        cover = Some(cover_url_of(fp, &token));
                    }
                    cover_at += 1;
                }
                json!({
                    "id": id,
                    "name": name,
                    "description": description,
                    "tracks": tracks,
                    "coverUrl": cover,
                    "createdAt": created_at,
                    "updatedAt": updated_at,
                })
            },
        )
        .collect();
    json_ok(json!({ "items": items }))
}

pub async fn collection_create(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = uid_of(&req);
    let body = body_json(&req);
    let name = js_str(body.get("name")).trim().to_string();
    if name.is_empty() {
        return error_response(&ApiError::bad_request("name required"), &rid);
    }
    let now_t = now();
    let id = new_id(12);
    let description: String = js_str(body.get("description"))
        .trim()
        .chars()
        .take(500)
        .collect();
    let id_c = id.clone();
    let name_c = name.clone();
    let desc_c = description.clone();
    let owner_c = owner.clone();
    if state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into blog_collections (id, owner_id, name, description, created_at, updated_at)
                 values (?1, ?2, ?3, ?4, ?5, ?5)",
                params![id_c, owner_c, name_c, desc_c, now_t],
            )?;
            Ok(())
        })
        .await
        .is_err()
    {
        return error_response(&ApiError::internal("insert failed"), &rid);
    }
    json_ok(json!({
        "id": id,
        "name": name,
        "description": description,
        "tracks": 0,
        "coverUrl": Value::Null,
        "createdAt": now_t,
        "updatedAt": now_t,
    }))
}

pub async fn collection_update(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = uid_of(&req);
    let body = body_json(&req);
    let id = js_str(body.get("id"));
    let Some(row) = load_collection(&state, id, owner).await else {
        return error_response(&ApiError::not_found("collection not found"), &rid);
    };
    let name = if body.get("name").is_some() && !body.get("name").unwrap().is_null() {
        let t = js_str(body.get("name")).trim().to_string();
        if t.is_empty() { row.name.clone() } else { t }
    } else {
        row.name.clone()
    };
    let description = if let Some(v) = body.get("description").filter(|v| !v.is_null()) {
        js_str(Some(v)).trim().chars().take(500).collect::<String>()
    } else {
        row.description.clone()
    };
    let t = now();
    let id_c = row.id.clone();
    let name_c = name.clone();
    let desc_c = description.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "update blog_collections set name = ?1, description = ?2, updated_at = ?3 where id = ?4",
                params![name_c, desc_c, t, id_c],
            )?;
            Ok(())
        })
        .await;
    let (tracks, first) = collection_tracks_and_first(&state, &row.id).await;
    let token = sign_token(
        "blog-local",
        &["blog:read".to_string()],
        &state.secret,
        Some(MEDIA_TOKEN_TTL),
    );
    let cover_url = match first {
        Some(fp) if !fp.is_empty() => {
            let fp_c = fp.clone();
            let has_cover = tokio::task::spawn_blocking(move || {
                covers_of(std::slice::from_ref(&fp_c))
                    .first()
                    .map(|c| c.is_some())
                    .unwrap_or(false)
            })
            .await
            .unwrap_or(false);
            if has_cover {
                Some(cover_url_of(&fp, &token))
            } else {
                None
            }
        }
        _ => None,
    };
    json_ok(json!({
        "id": row.id,
        "name": name,
        "description": description,
        "tracks": tracks,
        "coverUrl": cover_url,
        "createdAt": row.created_at,
        "updatedAt": t,
    }))
}

pub async fn collection_remove(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let owner = uid_of(&req);
    let body = body_json(&req);
    let id = js_str(body.get("id"));
    if !id.is_empty() {
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "delete from blog_collection_items where collection_id = ?1 and owner_id = ?2",
                    params![id, owner],
                )?;
                tx.execute(
                    "delete from blog_collections where id = ?1 and owner_id = ?2",
                    params![id, owner],
                )?;
                Ok(())
            })
            .await;
    }
    json_ok(json!({ "ok": true }))
}

pub async fn collection_items(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = uid_of(&req);
    let q = parse_query(req.uri().query());
    let id = q_str(&q, "id");
    let Some(row) = load_collection(&state, id, owner.clone()).await else {
        return error_response(&ApiError::not_found("collection not found"), &rid);
    };
    let cid = row.id.clone();
    let owner_c = owner.clone();
    let items: Vec<(String, String, String, i64, i64)> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select id, path, title, position, created_at from blog_collection_items
                  where collection_id = ?1 and owner_id = ?2
                  order by position, created_at limit 1000",
            )?;
            let mut rs = stmt.query_map(params![cid, owner_c], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                ))
            })?;
            let mut out = Vec::new();
            while let Some(r) = rs.next() {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let dirs: Vec<String> = items
        .iter()
        .map(|i| {
            Path::new(&i.1)
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default()
        })
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let paths: Vec<String> = items.iter().map(|i| i.1.clone()).collect();
    let dirs_c = dirs.clone();
    let paths_c = paths.clone();
    let (dir_indexes, sizes): (
        HashMap<String, HashMap<String, String>>,
        HashMap<String, i64>,
    ) = tokio::task::spawn_blocking(move || {
        let mut dir_indexes: HashMap<String, HashMap<String, String>> = HashMap::new();
        for d in &dirs_c {
            dir_indexes.insert(d.clone(), image_index_of_dir(d));
        }
        let mut sizes: HashMap<String, i64> = HashMap::new();
        for path in &paths_c {
            let size = std::fs::metadata(abs_path(path))
                .map(|m| m.len() as i64)
                .unwrap_or(0);
            sizes.insert(path.clone(), size);
        }
        (dir_indexes, sizes)
    })
    .await
    .unwrap_or_default();
    let progress = progress_for(&state, &owner, &paths).await;
    let token = sign_token(
        "blog-local",
        &["blog:read".to_string()],
        &state.secret,
        Some(MEDIA_TOKEN_TTL),
    );
    let out: Vec<Value> = items
        .iter()
        .map(|(iid, path, title, _pos, _created)| {
            let dir = Path::new(path)
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            let cover = dir_indexes
                .get(&dir)
                .and_then(|m| m.get(&base_name_lower(path)))
                .cloned();
            let size = sizes.get(path).copied().unwrap_or(0);
            let p = progress.get(path);
            json!({
                "id": iid,
                "path": path,
                "title": title,
                "size": size,
                "coverUrl": cover.map(|_| cover_url_of(path, &token)),
                "listened": p.map(|x| x.0).unwrap_or(false),
                "positionMs": p.map(|x| x.1).unwrap_or(0),
                "playedAt": p.map(|x| x.2).unwrap_or(0),
            })
        })
        .collect();
    json_ok(json!({
        "id": row.id,
        "name": row.name,
        "description": row.description,
        "items": out,
    }))
}

pub async fn collection_add(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = uid_of(&req);
    let body = body_json(&req);
    let id = js_str(body.get("id"));
    let Some(row) = load_collection(&state, id, owner.clone()).await else {
        return error_response(&ApiError::not_found("collection not found"), &rid);
    };
    let roots = owner_roots(&state, owner.clone()).await;
    let cid = row.id.clone();
    let existing_paths: Vec<String> = state
        .db
        .read({
            let cid = cid.clone();
            move |conn| {
                let mut stmt = conn
                    .prepare("select path from blog_collection_items where collection_id = ?1")?;
                let mut rs = stmt.query_map(params![cid], |r| r.get::<_, Option<String>>(0))?;
                let mut out = Vec::new();
                while let Some(r) = rs.next() {
                    out.push(r?.unwrap_or_default());
                }
                Ok(out)
            }
        })
        .await
        .unwrap_or_default();
    let mut existing: HashSet<String> = existing_paths.iter().map(|p| normalize_abs(p)).collect();
    let max_pos: Option<i64> = state
        .db
        .read({
            let cid = cid.clone();
            move |conn| {
                Ok(conn.query_row(
                    "select max(position) from blog_collection_items where collection_id = ?1",
                    params![cid],
                    |r| r.get::<_, Option<i64>>(0),
                )?)
            }
        })
        .await
        .ok()
        .flatten();
    let mut pos = max_pos.unwrap_or(0) + 1;
    let t = now();
    let mut added = 0i64;
    let mut skipped = 0i64;
    let paths: Vec<String> = body
        .get("paths")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().map(|x| js_str(Some(x))).collect())
        .unwrap_or_default();
    for raw in paths {
        let abs = normalize_abs(&raw);
        if abs.is_empty() {
            skipped += 1;
            continue;
        }
        if !under_any(&roots, &abs) {
            skipped += 1;
            continue;
        }
        let target = abs_path(&abs);
        let target_c = target.clone();
        let abs_c = abs.clone();
        let targets_res = tokio::task::spawn_blocking(move || -> Option<Vec<String>> {
            let Ok(meta) = std::fs::metadata(&target_c) else {
                return None;
            };
            let targets: Vec<String> = if meta.is_dir() {
                audio_files_under(&target_c, 5000, 32)
            } else if is_audio_name(&abs_c) {
                vec![abs_c]
            } else {
                return None;
            };
            Some(
                targets
                    .into_iter()
                    .filter(|f| {
                        let p = abs_path(f);
                        Path::new(&p).exists()
                    })
                    .collect(),
            )
        })
        .await;
        let targets = match targets_res {
            Ok(Some(v)) if !v.is_empty() => v,
            _ => {
                skipped += 1;
                continue;
            }
        };
        for file_abs in targets {
            if existing.contains(&file_abs) {
                skipped += 1;
                continue;
            }
            existing.insert(file_abs.clone());
            let item_id = new_id(12);
            let title = title_of(&file_abs);
            let cid_c = cid.clone();
            let owner_c = owner.clone();
            let path_c = file_abs.clone();
            let res = state
                .db
                .write(move |tx| {
                    tx.execute(
                        "insert into blog_collection_items
                          (id, collection_id, owner_id, path, title, position, created_at)
                         values (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                        params![item_id, cid_c, owner_c, path_c, title, pos, t],
                    )?;
                    Ok(())
                })
                .await;
            if res.is_ok() {
                pos += 1;
                added += 1;
            }
        }
    }
    if added > 0 {
        let cid_c = cid.clone();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update blog_collections set updated_at = ?1 where id = ?2",
                    params![t, cid_c],
                )?;
                Ok(())
            })
            .await;
    }
    json_ok(json!({ "ok": true, "added": added, "skipped": skipped }))
}

pub async fn collection_remove_item(
    State(state): State<Arc<KernelState>>,
    req: Request,
) -> Response {
    let owner = uid_of(&req);
    let body = body_json(&req);
    let id = js_str(body.get("id"));
    let item_id = js_str(body.get("itemId"));
    if !id.is_empty() && !item_id.is_empty() {
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "delete from blog_collection_items where id = ?1 and collection_id = ?2 and owner_id = ?3",
                    params![item_id, id, owner],
                )?;
                Ok(())
            })
            .await;
    }
    json_ok(json!({ "ok": true }))
}

pub async fn collection_reorder(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let owner = uid_of(&req);
    let body = body_json(&req);
    let id = js_str(body.get("id"));
    if id.is_empty() {
        return json_ok(json!({ "ok": true }));
    }
    let ids: Vec<String> = body
        .get("itemIds")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().map(|x| js_str(Some(x))).collect())
        .unwrap_or_default();
    let t = now();
    let id_c = id.clone();
    let owner_c = owner.clone();
    let _ = state
        .db
        .write(move |tx| {
            for (i, item_id) in ids.iter().enumerate() {
                tx.execute(
                    "update blog_collection_items set position = ?1
                      where id = ?2 and collection_id = ?3 and owner_id = ?4",
                    params![i as i64, item_id, id_c, owner_c],
                )?;
            }
            tx.execute(
                "update blog_collections set updated_at = ?1 where id = ?2 and owner_id = ?3",
                params![t, id_c, owner_c],
            )?;
            Ok(())
        })
        .await;
    json_ok(json!({ "ok": true }))
}

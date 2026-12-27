//! 媒体浏览：`GET /api/v1/video/browse`（迁移自 `src/modules/video/routes/browse.ts` 的浏览部分）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::get;
use colanas_core::error::{ApiError, ErrorCode};
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use rusqlite::params_from_iter;
use rusqlite::types::Value as SqlValue;
use serde_json::{Value as Json, json};

use crate::files::fs_root::{files_root, resolve_any_path};
use crate::files::visibility::{path_visible, visibility_of};
use crate::video::sources::{
    SourceRow, effective_sources, load_library, source_label_of, unc_path_of,
};
use crate::video::util::{MediaRow, to_item};
use crate::video::{payload_of, query_str, uid_of};

const VIDEO_EXTS: [&str; 13] = [
    "mp4", "m4v", "mkv", "avi", "mov", "wmv", "flv", "webm", "ts", "mpg", "mpeg", "rmvb", "rm",
];
const IMAGE_EXTS: [&str; 11] = [
    "jpg", "jpeg", "png", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif", "avif",
];

fn extension_of(file: &str) -> String {
    let base = file.rsplit(['/', '\\']).next().unwrap_or("");
    match base.rfind('.') {
        Some(idx) => base[idx + 1..].to_lowercase(),
        None => String::new(),
    }
}

fn is_video_file(file: &str) -> bool {
    VIDEO_EXTS.contains(&extension_of(file).as_str())
}

fn is_image_file(file: &str) -> bool {
    IMAGE_EXTS.contains(&extension_of(file).as_str())
}

/// 归一化库内相对路径：拒绝 `..` 与 `.` 段
pub(crate) fn normalize_browse_path(input: &str) -> Result<String, ()> {
    let raw = input.replace('\\', "/");
    let rel = raw
        .trim_start_matches('/')
        .trim_end_matches('/')
        .to_string();
    if rel.is_empty() {
        return Ok(String::new());
    }
    for seg in rel.split('/') {
        if seg == ".." || seg == "." {
            return Err(());
        }
    }
    Ok(rel)
}

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

fn bad(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::BadRequest, msg), rid)
}

fn forbidden(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::Forbidden, msg), rid)
}

fn not_found(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::NotFound, msg), rid)
}

fn unavailable(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::Unavailable, msg), rid)
}

fn file_stat(path: &Path) -> (Option<i64>, Option<i64>) {
    match std::fs::metadata(path) {
        Ok(meta) => {
            let size = Some(meta.len().min(i64::MAX as u64) as i64);
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64);
            (size, mtime)
        }
        Err(_) => (None, None),
    }
}

struct BrowseFsEntry {
    name: String,
    is_dir: bool,
    size: Option<i64>,
    mtime: Option<i64>,
}

/// 在阻塞线程池读取目录并 stat 文件，避免 SMB/慢盘阻塞 Tokio worker。
fn read_browse_dir(abs_dir: &str) -> Result<Vec<BrowseFsEntry>, std::io::Error> {
    let rd = std::fs::read_dir(abs_dir)?;
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if ft.is_dir() {
            out.push(BrowseFsEntry {
                name,
                is_dir: true,
                size: None,
                mtime: None,
            });
            continue;
        }
        if !ft.is_file() {
            continue;
        }
        let (size, mtime) = file_stat(&Path::new(abs_dir).join(&name));
        out.push(BrowseFsEntry {
            name,
            is_dir: false,
            size,
            mtime,
        });
    }
    Ok(out)
}

async fn browse_get(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let query = parse_query(req.uri().query());
    let library_id = query_str(&query, "libraryId");
    let lid = library_id.clone();
    let env = state
        .db
        .read(move |conn| {
            let Some(lib) = load_library(conn, &lid)? else {
                return Ok(None);
            };
            let sources = effective_sources(conn, &lib)?;
            Ok(Some((lib, sources)))
        })
        .await;
    let (lib, sources) = match env {
        Ok(Some(v)) => v,
        Ok(None) => return not_found(&rid, "library not found"),
        Err(e) => return internal(&rid, e),
    };
    let source_id = query_str(&query, "sourceId");
    let src: &SourceRow = if !source_id.is_empty() {
        match sources.iter().find(|s| s.id == source_id) {
            Some(s) => s,
            None => return not_found(&rid, "source not found"),
        }
    } else {
        match sources.first() {
            Some(s) => s,
            None => return not_found(&rid, "source not found"),
        }
    };

    let payload = payload_of(&req);
    let vis = visibility_of(&state.config, &payload);
    if !vis.unrestricted && !path_visible(&vis, &src.root_path) {
        return not_found(&rid, "source not found");
    }

    let rel = match normalize_browse_path(&query_str(&query, "path")) {
        Ok(r) => r,
        Err(()) => return bad(&rid, "invalid path"),
    };

    let unc = unc_path_of(src);
    if unc.is_some() && src.online_state == Some(2) {
        return unavailable(&rid, "smb source offline");
    }

    let abs_dir: String = if let Some(unc_path) = &unc {
        let mut pb = PathBuf::from(unc_path);
        if !rel.is_empty() {
            for seg in rel.split('/') {
                pb.push(seg);
            }
        }
        pb.to_string_lossy().to_string()
    } else {
        let input = if rel.is_empty() {
            src.root_path.clone()
        } else {
            format!("{}/{}", src.root_path, rel)
        };
        match resolve_any_path(&files_root(), Some(&input)) {
            Ok(p) => p,
            Err(_) => return bad(&rid, "path escapes library"),
        }
    };

    if !vis.unrestricted && !path_visible(&vis, &abs_dir) {
        return not_found(&rid, "path not found");
    }

    let abs_dir_c = abs_dir.clone();
    let entries = match tokio::task::spawn_blocking(move || read_browse_dir(&abs_dir_c)).await {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            return match e.kind() {
                std::io::ErrorKind::NotFound => not_found(&rid, "path not found"),
                std::io::ErrorKind::PermissionDenied => forbidden(&rid, "permission denied"),
                // Windows 对文件路径 read_dir 的错误不是 NotFound（ENOTDIR），按「不是目录」统一 404
                _ if !matches!(tokio::fs::metadata(&abs_dir).await, Ok(m) if m.is_dir()) => {
                    not_found(&rid, "path not found")
                }
                _ => unavailable(&rid, "read failed"),
            };
        }
        Err(_) => return unavailable(&rid, "read failed"),
    };

    let prefix = format!("{}/{}", src.root_path, rel)
        .trim_end_matches('/')
        .to_string();
    let uid = uid_of(&req);
    let lib_id = lib.id.clone();
    let like = format!("{prefix}/%");
    let by_path: HashMap<String, Json> = state
        .db
        .read(move |conn| {
            let sql = "select v.*, cast(v.mtime / 1000 as integer) as taken_at,
                              exists(select 1 from video_watch w
                                      where w.item_id = v.id and w.owner_id = ?) as watched
                         from video_items v
                        where v.library_id = ? and v.rel_path like ?
                        limit 5000";
            let ps: Vec<SqlValue> = vec![
                SqlValue::Text(uid),
                SqlValue::Text(lib_id),
                SqlValue::Text(like),
            ];
            let mut stmt = conn.prepare(sql)?;
            let mut rows = stmt.query(params_from_iter(ps.iter()))?;
            let mut out: HashMap<String, Json> = HashMap::new();
            while let Some(r) = rows.next()? {
                let m = MediaRow::from_row(r)?;
                out.insert(m.rel_path.clone(), to_item(&m));
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();

    let prefix_slash = format!("{prefix}/");
    let mut single_counts: HashMap<String, (usize, Json)> = HashMap::new();
    for (rel_path, item) in &by_path {
        let media_type = item
            .get("mediaType")
            .and_then(|v| v.as_str())
            .unwrap_or("video");
        if media_type != "video" {
            continue;
        }
        let rest = rel_path
            .strip_prefix(&prefix_slash)
            .map(|s| s.to_string())
            .unwrap_or_default();
        let seg = rest.split('/').next().unwrap_or("").to_string();
        if seg.is_empty() || seg == rest {
            continue;
        }
        let entry = single_counts.entry(seg).or_insert((0, Json::Null));
        entry.0 += 1;
        if entry.0 == 1 {
            entry.1 = item.clone();
        } else {
            entry.1 = Json::Null;
        }
    }
    let single_video_of = |name: &str| -> Json {
        single_counts
            .get(name)
            .filter(|(n, _)| *n == 1)
            .map(|(_, item)| item.clone())
            .unwrap_or(Json::Null)
    };

    let mut items: Vec<Json> = Vec::new();
    for entry in entries {
        let name = entry.name;
        let child_rel = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        if entry.is_dir {
            items.push(json!({
                "name": name,
                "path": child_rel,
                "dir": true,
                "mediaType": "dir",
                "id": Json::Null,
                "size": Json::Null,
                "mtime": Json::Null,
                "item": Json::Null,
                "singleVideo": single_video_of(&name),
            }));
            continue;
        }
        let media_type = if is_video_file(&name) {
            "video"
        } else if is_image_file(&name) {
            "image"
        } else {
            "other"
        };
        let full_rel_src = format!("{}/{}", src.root_path, child_rel);
        let full_rel = full_rel_src.trim_start_matches('/').to_string();
        let row: Option<Json> = if media_type == "other" {
            None
        } else {
            by_path.get(&full_rel).cloned()
        };
        let (size, mtime) = (entry.size, entry.mtime);
        let id = if media_type == "video" {
            row.as_ref()
                .and_then(|r| r.get("id"))
                .cloned()
                .unwrap_or(Json::Null)
        } else {
            Json::Null
        };
        items.push(json!({
            "name": name,
            "path": child_rel,
            "dir": false,
            "mediaType": media_type,
            "id": id,
            "size": size,
            "mtime": mtime,
            "item": row.unwrap_or(Json::Null),
            "singleVideo": Json::Null,
        }));
    }
    items.sort_by(|a, b| {
        let ad = a.get("dir").and_then(|v| v.as_bool()).unwrap_or(false);
        let bd = b.get("dir").and_then(|v| v.as_bool()).unwrap_or(false);
        if ad != bd {
            return if ad {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            };
        }
        let an = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let bn = b.get("name").and_then(|v| v.as_str()).unwrap_or("");
        super::subtitles::locale_compare(an, bn)
    });

    json_ok(json!({
        "libraryId": lib.id,
        "path": rel,
        "rootPath": src.root_path,
        "sourceId": src.id,
        "sourceName": source_label_of(src),
        "items": items,
    }))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new().route("/api/v1/video/browse", get(browse_get))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browse_path_and_media_type() {
        assert_eq!(normalize_browse_path("/sub1/"), Ok("sub1".to_string()));
        assert_eq!(normalize_browse_path("a\\b"), Ok("a/b".to_string()));
        assert!(normalize_browse_path("a/../b").is_err());
        assert!(normalize_browse_path("./a").is_err());
        assert!(is_video_file("Movie.MKV"));
        assert!(is_image_file("Photo.JPEG"));
        assert!(!is_video_file("note.txt"));
        assert!(!is_image_file("clip.mkv"));
        assert_eq!(extension_of("a/b/file.MP4"), "mp4");
    }
}

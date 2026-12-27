//! 视频条目删除与浏览页删除：
//! `POST /video/items/delete`、`POST /video/items/delete-task`、`POST /video/browse/delete`
//! （迁移自 `src/modules/video/routes/duplicates.ts` 的 `deleteVideoItems` 与
//! `src/modules/video/routes/browse.ts` 的删除路由）。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::post;
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::js_string;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use rusqlite::params_from_iter;
use serde_json::{Value, json};

use crate::files::fs_root::{files_root, resolve_any_path};
use crate::files::ops::{TRASH_DIR, move_path_sync, utc_batch_stamp};
use crate::files::visibility::{path_visible, visibility_of};
use crate::video::browse::normalize_browse_path;
use crate::video::payload_of;
use crate::video::sidecars::{
    ArtRefRow, js_basename, js_extname, js_stem, norm_abs, resolve_art_ref, sidecars_of,
};
use crate::video::sources::{effective_sources, load_library, unc_path_of};
use crate::video::util::opt_str;

const PENDING_DELETE_DIR: &str = ".colanas-pending-delete";

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

fn not_found(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::NotFound, msg), rid)
}

fn bad_request(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::BadRequest, msg), rid)
}

struct ImageRow {
    id: String,
    library_id: String,
    rel_path: String,
}

fn placeholders(n: usize) -> String {
    std::iter::repeat_n("?", n).collect::<Vec<_>>().join(",")
}

fn dir_of(rel: &str) -> String {
    let s = rel.replace('\\', "/");
    match s.rfind('/') {
        Some(i) => s[..=i].to_string(),
        None => String::new(),
    }
}

fn stem_of(rel: &str) -> String {
    let s = rel.replace('\\', "/");
    let base = s.rsplit('/').next().unwrap_or("");
    js_stem(base).to_lowercase()
}

fn under_root(abs: &str, root: &str) -> bool {
    if abs == root {
        return true;
    }
    abs.strip_prefix(root)
        .is_some_and(|rest| rest.starts_with('\\') || rest.starts_with('/'))
}

fn volume_root(abs: &str) -> String {
    let b = abs.as_bytes();
    if let Some(rest) = abs.strip_prefix("\\\\") {
        let mut parts = rest.split(['\\', '/']);
        let server = parts.next().unwrap_or("");
        let share = parts.next().unwrap_or("");
        if !server.is_empty() && !share.is_empty() {
            return format!("\\\\{server}\\{share}\\");
        }
    }
    if b.len() >= 3 && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/') {
        return abs[..3].to_string();
    }
    if abs.starts_with('/') {
        return "/".to_string();
    }
    String::new()
}

fn unique_in_dir(dir: &Path, src: &Path) -> PathBuf {
    let base = src
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let ext = js_extname(&base);
    let stem = if ext.is_empty() {
        base.clone()
    } else {
        base[..base.len() - ext.len()].to_string()
    };
    let mut dest = dir.join(&base);
    let mut n = 1;
    while dest.exists() {
        dest = dir.join(format!("{stem}-{n}{ext}"));
        n += 1;
    }
    dest
}

fn trash_dir_for(
    abs: &Path,
    root: &str,
    batch: &str,
    cache: &mut HashMap<String, String>,
) -> PathBuf {
    let abs_s = abs.to_string_lossy().to_string();
    let vol = if under_root(&abs_s, root) {
        root.to_string()
    } else {
        let r = volume_root(&abs_s);
        if r.is_empty() { root.to_string() } else { r }
    };
    if let Some(cached) = cache.get(&vol) {
        return PathBuf::from(cached);
    }
    let dir = Path::new(&vol).join(TRASH_DIR).join(batch);
    let s = dir.to_string_lossy().to_string();
    cache.insert(vol, s);
    dir
}

fn pending_dir_for(abs: &Path, root: &str, cache: &mut HashMap<String, String>) -> PathBuf {
    let abs_s = abs.to_string_lossy().to_string();
    let r = volume_root(&abs_s);
    let vol = if r.is_empty() { root.to_string() } else { r };
    if let Some(cached) = cache.get(&vol) {
        return PathBuf::from(cached);
    }
    let parent = abs
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    let candidates = [
        Path::new(&vol).join(PENDING_DELETE_DIR),
        parent.join(PENDING_DELETE_DIR),
    ];
    for dir in candidates {
        if std::fs::create_dir_all(&dir).is_ok() {
            let s = dir.to_string_lossy().to_string();
            cache.insert(vol, s);
            return dir;
        }
    }
    let fallback = parent.join(PENDING_DELETE_DIR);
    cache.insert(vol, fallback.to_string_lossy().to_string());
    fallback
}

fn discard_permanently(
    abs: &Path,
    root: &str,
    pending: &mut HashMap<String, String>,
) -> Result<(), String> {
    match std::fs::remove_file(abs) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => {
            let dir = pending_dir_for(abs, root, pending);
            let dest = unique_in_dir(&dir, abs);
            std::fs::rename(abs, &dest).map_err(|e| e.to_string())
        }
    }
}

fn delete_in_tx(
    tx: &rusqlite::Connection,
    table: &str,
    col: &str,
    ids: &[String],
) -> rusqlite::Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let sql = format!(
        "delete from {table} where {col} in ({})",
        placeholders(ids.len())
    );
    tx.execute(&sql, params_from_iter(ids.iter()))?;
    Ok(())
}

/// 删除视频条目：文件移入回收站（或永久删除）→ 清索引 / 观看进度 / 收藏 / 演员关联 → 重算库条目数。
pub(crate) async fn delete_video_items(
    state: &Arc<KernelState>,
    ids: &[String],
    permanent: bool,
) -> Result<Value, String> {
    let ids_for_read = ids.to_vec();
    let rows = state
        .db
        .read(move |conn| {
            let vids = {
                let sql = format!(
                    "select id, library_id, rel_path, nfo_poster, nfo_fanart, nfo_thumb from video_items where id in ({})",
                    placeholders(ids_for_read.len())
                );
                let mut stmt = conn.prepare(&sql)?;
                let mut out = Vec::new();
                let mut rows = stmt.query(params_from_iter(ids_for_read.iter()))?;
                while let Some(r) = rows.next()? {
                    out.push(ArtRefRow {
                        id: opt_str(r, "id")?.unwrap_or_default(),
                        library_id: opt_str(r, "library_id")?.unwrap_or_default(),
                        rel_path: opt_str(r, "rel_path")?.unwrap_or_default(),
                        nfo_poster: opt_str(r, "nfo_poster")?,
                        nfo_fanart: opt_str(r, "nfo_fanart")?,
                        nfo_thumb: opt_str(r, "nfo_thumb")?,
                    });
                }
                out
            };
            let mut image_rows: Vec<ImageRow> = {
                let sql = format!(
                    "select id, library_id, rel_path from image_items where id in ({})",
                    placeholders(ids_for_read.len())
                );
                let mut stmt = conn.prepare(&sql)?;
                let mut out = Vec::new();
                let mut rows = stmt.query(params_from_iter(ids_for_read.iter()))?;
                while let Some(r) = rows.next()? {
                    out.push(ImageRow {
                        id: opt_str(r, "id")?.unwrap_or_default(),
                        library_id: opt_str(r, "library_id")?.unwrap_or_default(),
                        rel_path: opt_str(r, "rel_path")?.unwrap_or_default(),
                    });
                }
                out
            };
            // 同名图片：混合库里 Movie.mp4 + Movie.jpg 算同一条，随视频一起删除
            if !vids.is_empty() {
                let stems: HashSet<String> = vids.iter().map(|r| stem_of(&r.rel_path)).collect();
                let dirs: HashSet<String> = vids.iter().map(|r| dir_of(&r.rel_path)).collect();
                let mut libs: Vec<String> = Vec::new();
                for r in &vids {
                    if !libs.contains(&r.library_id) {
                        libs.push(r.library_id.clone());
                    }
                }
                let sql = format!(
                    "select id, library_id, rel_path from image_items where library_id in ({})",
                    placeholders(libs.len())
                );
                let mut stmt = conn.prepare(&sql)?;
                let mut rows = stmt.query(params_from_iter(libs.iter()))?;
                let mut candidates = Vec::new();
                while let Some(r) = rows.next()? {
                    candidates.push(ImageRow {
                        id: opt_str(r, "id")?.unwrap_or_default(),
                        library_id: opt_str(r, "library_id")?.unwrap_or_default(),
                        rel_path: opt_str(r, "rel_path")?.unwrap_or_default(),
                    });
                }
                for row in candidates {
                    if image_rows.iter().any(|r| r.id == row.id) {
                        continue;
                    }
                    if !dirs.contains(&dir_of(&row.rel_path)) {
                        continue;
                    }
                    if !stems.contains(&stem_of(&row.rel_path)) {
                        continue;
                    }
                    image_rows.push(row);
                }
            }
            Ok((vids, image_rows))
        })
        .await
        .map_err(|e| e.to_string())?;
    let (video_rows, image_rows) = rows;

    let batch = utc_batch_stamp();
    let root = files_root();
    let mut libs: Vec<String> = Vec::new();
    for r in &video_rows {
        if !libs.contains(&r.library_id) {
            libs.push(r.library_id.clone());
        }
    }
    for r in &image_rows {
        if !libs.contains(&r.library_id) {
            libs.push(r.library_id.clone());
        }
    }
    let mut protected: HashSet<String> = HashSet::new();
    let mut target_dirs: HashSet<String> = HashSet::new();
    for r in &video_rows {
        let d = dir_of(&r.rel_path);
        if !d.is_empty() {
            target_dirs.insert(d);
        }
    }
    for r in &image_rows {
        let d = dir_of(&r.rel_path);
        if !d.is_empty() {
            target_dirs.insert(d);
        }
    }
    let ids_set: HashSet<String> = ids.iter().cloned().collect();
    if !libs.is_empty() {
        let libs_c = libs.clone();
        let others = state
            .db
            .read(move |conn| {
                let sql = format!(
                    "select id, rel_path, nfo_poster, nfo_fanart, nfo_thumb from video_items where library_id in ({})",
                    placeholders(libs_c.len())
                );
                let mut stmt = conn.prepare(&sql)?;
                let mut out = Vec::new();
                let mut rows = stmt.query(params_from_iter(libs_c.iter()))?;
                while let Some(r) = rows.next()? {
                    out.push(ArtRefRow {
                        id: opt_str(r, "id")?.unwrap_or_default(),
                        library_id: String::new(),
                        rel_path: opt_str(r, "rel_path")?.unwrap_or_default(),
                        nfo_poster: opt_str(r, "nfo_poster")?,
                        nfo_fanart: opt_str(r, "nfo_fanart")?,
                        nfo_thumb: opt_str(r, "nfo_thumb")?,
                    });
                }
                let sql = format!(
                    "select id, rel_path from image_items where library_id in ({})",
                    placeholders(libs_c.len())
                );
                let mut stmt = conn.prepare(&sql)?;
                let mut imgs = Vec::new();
                let mut rows = stmt.query(params_from_iter(libs_c.iter()))?;
                while let Some(r) = rows.next()? {
                    imgs.push((
                        opt_str(r, "id")?.unwrap_or_default(),
                        opt_str(r, "rel_path")?.unwrap_or_default(),
                    ));
                }
                Ok((out, imgs))
            })
            .await
            .map_err(|e| e.to_string())?;
        let (others, img_rows) = others;
        for r in others {
            if ids_set.contains(&r.id) {
                continue;
            }
            let same_dir = target_dirs.contains(&dir_of(&r.rel_path));
            let has_art = [&r.nfo_poster, &r.nfo_fanart, &r.nfo_thumb]
                .iter()
                .any(|x| x.as_deref().is_some_and(|s| !s.is_empty()));
            if !same_dir && !has_art {
                continue;
            }
            if has_art {
                for rf in [&r.nfo_poster, &r.nfo_fanart, &r.nfo_thumb] {
                    if let Some(p) = resolve_art_ref(rf.as_deref()) {
                        protected.insert(norm_abs(&p));
                    }
                }
            }
            if !same_dir {
                continue;
            }
            if let Ok(abs) = resolve_any_path(&root, Some(&r.rel_path)) {
                protected.insert(norm_abs(&abs));
            }
            for p in sidecars_of(&r) {
                protected.insert(norm_abs(&p));
            }
        }
        for (id, rel) in img_rows {
            if ids_set.contains(&id) {
                continue;
            }
            if !target_dirs.contains(&dir_of(&rel)) {
                continue;
            }
            if let Ok(abs) = resolve_any_path(&root, Some(&rel)) {
                protected.insert(norm_abs(&abs));
            }
        }
    }

    // ---- 文件移动/删除全部移入阻塞线程池，避免大库/网络盘阻塞 async worker ----
    let root_c = root.clone();
    let batch_c = batch.clone();
    type DeleteBlockOut = (
        Vec<String>,
        Vec<Value>,
        Vec<String>,
        Vec<String>,
        Vec<String>,
    );
    let (done, failed, moved_sidecars, video_done, image_done) =
        tokio::task::spawn_blocking(move || -> DeleteBlockOut {
            let root = root_c.as_str();
            let batch = batch_c.as_str();
            let mut done: Vec<String> = Vec::new();
            let mut failed: Vec<Value> = Vec::new();
            let mut moved_sidecars: Vec<String> = Vec::new();
            let mut moved: HashSet<String> = HashSet::new();
            let mut trash_dirs: HashMap<String, String> = HashMap::new();
            let mut pending_dirs: HashMap<String, String> = HashMap::new();
            let mut video_done: Vec<String> = Vec::new();
            let mut image_done: Vec<String> = Vec::new();

            // ---- 移动视频文件 + 只属于它的侧车 ----
            for row in &video_rows {
                let res: Result<(), String> = (|| {
                    let abs = resolve_any_path(root, Some(&row.rel_path)).map_err(|e| e.message)?;
                    let abs_p = Path::new(&abs);
                    let key = norm_abs(&abs);
                    if moved.contains(&key) {
                        return Ok(());
                    }
                    if permanent {
                        discard_permanently(abs_p, root, &mut pending_dirs)?;
                        moved.insert(key.clone());
                        done.push(row.id.clone());
                        video_done.push(row.id.clone());
                    } else {
                        let dir = trash_dir_for(abs_p, root, batch, &mut trash_dirs);
                        let dest = unique_in_dir(&dir, abs_p);
                        move_path_sync(abs_p, &dest).map_err(|e| e.to_string())?;
                        moved.insert(key.clone());
                        done.push(row.id.clone());
                        video_done.push(row.id.clone());
                    }
                    for side in sidecars_of(row) {
                        let skey = norm_abs(&side);
                        if protected.contains(&skey) || moved.contains(&skey) {
                            continue;
                        }
                        let side_p = Path::new(&side);
                        if !side_p.exists() {
                            continue;
                        }
                        let one = (|| -> Result<(), String> {
                            if permanent {
                                std::fs::remove_file(side_p).map_err(|e| e.to_string())?;
                            } else {
                                let dir = trash_dir_for(side_p, root, batch, &mut trash_dirs);
                                let dest = unique_in_dir(&dir, side_p);
                                move_path_sync(side_p, &dest).map_err(|e| e.to_string())?;
                            }
                            Ok(())
                        })();
                        if one.is_ok() {
                            moved.insert(skey);
                            moved_sidecars.push(js_basename(&side));
                        }
                    }
                    Ok(())
                })();
                if let Err(message) = res {
                    failed.push(json!({ "path": row.rel_path, "error": message }));
                }
            }

            // ---- 图片条目（图片库 / 混合库） ----
            for row in &image_rows {
                let res: Result<(), String> = (|| {
                    let abs = resolve_any_path(root, Some(&row.rel_path)).map_err(|e| e.message)?;
                    let abs_p = Path::new(&abs);
                    let key = norm_abs(&abs);
                    if moved.contains(&key) {
                        done.push(row.id.clone());
                        image_done.push(row.id.clone());
                        return Ok(());
                    }
                    if permanent {
                        discard_permanently(abs_p, root, &mut pending_dirs)?;
                        moved.insert(key);
                        done.push(row.id.clone());
                        image_done.push(row.id.clone());
                    } else {
                        let dir = trash_dir_for(abs_p, root, batch, &mut trash_dirs);
                        let dest = unique_in_dir(&dir, abs_p);
                        move_path_sync(abs_p, &dest).map_err(|e| e.to_string())?;
                        moved.insert(key);
                        done.push(row.id.clone());
                        image_done.push(row.id.clone());
                    }
                    Ok(())
                })();
                if let Err(message) = res {
                    failed.push(json!({ "path": row.rel_path, "error": message }));
                }
            }
            (done, failed, moved_sidecars, video_done, image_done)
        })
        .await
        .map_err(|e| e.to_string())?;

    if !done.is_empty() {
        state
            .db
            .write(move |tx| {
                if !video_done.is_empty() {
                    delete_in_tx(tx, "video_items", "id", &video_done)?;
                    delete_in_tx(tx, "video_watch", "item_id", &video_done)?;
                    delete_in_tx(tx, "video_progress", "item_id", &video_done)?;
                    delete_in_tx(tx, "video_favorites", "item_id", &video_done)?;
                    delete_in_tx(tx, "jp_actor_items", "item_id", &video_done)?;
                }
                if !image_done.is_empty() {
                    delete_in_tx(tx, "image_items", "id", &image_done)?;
                }
                tx.execute(
                    "update video_libraries \
                     set items = (select count(*) from video_items where library_id = video_libraries.id) \
                               + (select count(*) from image_items where library_id = video_libraries.id)",
                    [],
                )?;
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())?;
    }

    let trashed = if permanent { String::new() } else { batch };
    Ok(json!({
        "done": done,
        "failed": failed,
        "trashedTo": trashed,
        "sidecars": moved_sidecars,
    }))
}

fn ids_from_body(body: &Value) -> Vec<String> {
    body.get("ids")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default()
}

async fn items_delete(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let ids = ids_from_body(&body);
    if ids.is_empty() {
        return bad_request(&rid, "ids required");
    }
    let permanent = matches!(body.get("permanent"), Some(Value::Bool(true)));
    match delete_video_items(&state, &ids, permanent).await {
        Ok(v) => json_ok(v),
        Err(e) => internal(&rid, e),
    }
}

async fn items_delete_task(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let ids = ids_from_body(&body);
    if ids.is_empty() {
        return bad_request(&rid, "ids required");
    }
    let permanent = matches!(body.get("permanent"), Some(Value::Bool(true)));
    let total = ids.len();
    match state
        .queue
        .enqueue(
            "video.items.delete",
            &json!({ "ids": ids, "permanent": permanent }),
            None,
            Some(1),
        )
        .await
    {
        Ok(task_id) => json_ok(json!({ "taskId": task_id, "total": total })),
        Err(e) => internal(&rid, e),
    }
}

async fn browse_delete(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let payload = payload_of(&req);
    let body = body_json(&req);
    let lib_id = js_string(body.get("libraryId"));
    let lib = match state
        .db
        .read({
            let lib_id = lib_id.clone();
            move |conn| Ok(load_library(conn, &lib_id)?)
        })
        .await
    {
        Ok(Some(l)) => l,
        Ok(None) => return not_found(&rid, "library not found"),
        Err(e) => return internal(&rid, e),
    };
    let sources = match state
        .db
        .read({
            let lib = lib.clone();
            move |conn| Ok(effective_sources(conn, &lib)?)
        })
        .await
    {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    let source_id = match body.get("sourceId") {
        Some(v) if !v.is_null() => Some(js_string(Some(v))),
        _ => None,
    };
    let src = match source_id.as_deref() {
        Some(sid) => sources.iter().find(|s| s.id == sid).cloned(),
        None => sources.first().cloned(),
    };
    let Some(src) = src else {
        return not_found(&rid, "source not found");
    };
    let vis = visibility_of(&state.config, &payload);
    if !vis.unrestricted && !path_visible(&vis, &src.root_path) {
        return not_found(&rid, "source not found");
    }
    let raw_path = match body.get("path") {
        Some(v) => js_string(Some(v)),
        None => String::new(),
    };
    let rel = match normalize_browse_path(&raw_path) {
        Ok(v) => v,
        Err(()) => return bad_request(&rid, "invalid path"),
    };
    if rel.is_empty() {
        return bad_request(&rid, "refuse to delete source root");
    }
    let unc = unc_path_of(&src);
    if unc.is_some() && src.online_state == Some(2) {
        return error_response(
            &ApiError::code(ErrorCode::Unavailable, "smb source offline"),
            &rid,
        );
    }
    let root = files_root();
    let abs = match &unc {
        Some(u) => {
            let mut p = PathBuf::from(u);
            for seg in rel.split('/') {
                p.push(seg);
            }
            p.to_string_lossy().to_string()
        }
        None => match resolve_any_path(&root, Some(&format!("{}/{}", src.root_path, rel))) {
            Ok(p) => p,
            Err(_) => return bad_request(&rid, "path escapes library"),
        },
    };
    if !vis.unrestricted && !path_visible(&vis, &abs) {
        return not_found(&rid, "path not found");
    }
    let abs_c = abs.clone();
    let is_dir = match tokio::task::spawn_blocking(move || {
        std::fs::symlink_metadata(&abs_c).map(|md| md.is_dir())
    })
    .await
    {
        Ok(Ok(v)) => v,
        Ok(Err(_)) => return not_found(&rid, "path not found"),
        Err(e) => return internal(&rid, e),
    };
    let permanent = matches!(body.get("permanent"), Some(Value::Bool(true)));
    let rel_prefix = format!("{}/{}", src.root_path, rel)
        .trim_end_matches('/')
        .to_string();
    let like = format!("{rel_prefix}/%");
    let ids: Vec<String> = state
        .db
        .read({
            let lib_id = lib.id.clone();
            let rel_prefix = rel_prefix.clone();
            move |conn| {
                let mut out = Vec::new();
                for table in ["video_items", "image_items"] {
                    let sql = format!(
                        "select id from {table} where library_id = ?1 and (rel_path = ?2 or rel_path like ?3)"
                    );
                    let mut stmt = conn.prepare(&sql)?;
                    let mut rows = stmt.query(rusqlite::params![&lib_id, &rel_prefix, &like])?;
                    while let Some(r) = rows.next()? {
                        if let Some(id) = opt_str(r, "id")? {
                            out.push(id);
                        }
                    }
                }
                Ok(out)
            }
        })
        .await
        .unwrap_or_default();

    let mut removed = 0usize;
    let mut failed = 0usize;
    let mut trashed_to: Option<String> = None;
    if !ids.is_empty() {
        let res = match delete_video_items(&state, &ids, permanent).await {
            Ok(v) => v,
            Err(e) => return internal(&rid, e),
        };
        let done_n = res
            .get("done")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        let failed_n = res
            .get("failed")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        removed = done_n;
        failed += failed_n;
        let tt = res.get("trashedTo").and_then(|v| v.as_str()).unwrap_or("");
        if !tt.is_empty() {
            trashed_to = Some(tt.to_string());
        }
    }
    let abs_c = abs.clone();
    let root_c = root.clone();
    let folder_res = tokio::task::spawn_blocking(move || -> Result<Option<String>, String> {
        if Path::new(&abs_c).exists() {
            trash_local(&abs_c, permanent, &root_c)
        } else {
            Ok(None)
        }
    })
    .await;
    match folder_res {
        Ok(Ok(dest)) => {
            if trashed_to.is_none() {
                trashed_to = dest;
            }
        }
        Ok(Err(_)) | Err(_) => {
            failed += 1;
        }
    }
    json_ok(json!({
        "removed": removed,
        "folder": is_dir,
        "trashedTo": trashed_to,
        "failed": failed,
    }))
}

fn trash_local(abs: &str, permanent: bool, root: &str) -> Result<Option<String>, String> {
    if permanent {
        let p = Path::new(abs);
        let md = std::fs::symlink_metadata(p).map_err(|e| e.to_string())?;
        if md.is_dir() {
            std::fs::remove_dir_all(p).map_err(|e| e.to_string())?;
        } else {
            match std::fs::remove_file(p) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        return Ok(None);
    }
    let batch = utc_batch_stamp();
    let vol = if under_root(abs, root) {
        root.to_string()
    } else {
        let r = volume_root(abs);
        if r.is_empty() { root.to_string() } else { r }
    };
    let mut dir = Path::new(&vol).join(TRASH_DIR).join(&batch);
    if std::fs::create_dir_all(&dir).is_err() {
        dir = Path::new(root).join(TRASH_DIR).join(&batch);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    }
    let abs_p = Path::new(abs);
    let dest = unique_in_dir(&dir, abs_p);
    move_path_sync(abs_p, &dest).map_err(|e| e.to_string())?;
    Ok(Some(dest.to_string_lossy().to_string()))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new()
        .route("/api/v1/video/items/delete", post(items_delete))
        .route("/api/v1/video/items/delete-task", post(items_delete_task))
        .route("/api/v1/video/browse/delete", post(browse_delete))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rel_path_helpers() {
        assert_eq!(dir_of("mix\\sub\\Movie.mp4"), "mix/sub/");
        assert_eq!(dir_of("Movie.mp4"), "");
        assert_eq!(stem_of("mix/Movie.1080p.MP4"), "movie.1080p");
        assert_eq!(volume_root("C:\\Users\\cola\\a.mkv"), "C:\\");
        assert_eq!(volume_root("\\\\nas\\share\\a.mkv"), "\\\\nas\\share\\");
    }
}

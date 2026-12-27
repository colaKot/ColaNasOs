//! 图片库 / 混合库文件夹层级与文件夹删除：
//! `GET /api/v1/video/image/folders`、`POST /api/v1/video/image/folders/delete`
//! （迁移自 `src/modules/video/routes/image-folders.ts`）。

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::{get, post};
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::js_string;
use colanas_http::query::parse_query;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use rusqlite::params_from_iter;
use rusqlite::types::Value as SqlValue;
use serde_json::{Map, Value as Json, json};

use crate::files::fs_root::{files_root, resolve_any_path};
use crate::files::ops::{TRASH_DIR, move_path_sync, utc_batch_stamp};
use crate::files::visibility::{path_visible, visibility_of};
use crate::video::image_scope::{
    folder_segments, hide_same_name_image_cond, lib_type_of, normalize_rel_path, parent_folder_of,
    require_root, roots_of, scope_cond,
};
use crate::video::list_cache::{
    video_list_cache_clear, video_list_cache_get, video_list_cache_key, video_list_cache_set,
};
use crate::video::sources::{
    effective_sources, load_library, offline_cond, offline_smb_prefixes, source_label_of_root,
    sql_i64, sql_text,
};
use crate::video::stale_cleanup::{local_dir_available, prune_video_folders};
use crate::video::util::{MediaRow, opt_i64, opt_str, to_item};
use crate::video::{payload_of, query_str};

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

fn image_cover_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MediaRow> {
    Ok(MediaRow {
        id: opt_str(r, "id")?.unwrap_or_default(),
        library_id: opt_str(r, "library_id")?.unwrap_or_default(),
        rel_path: opt_str(r, "rel_path")?.unwrap_or_default(),
        title: opt_str(r, "title")?.unwrap_or_default(),
        width: opt_i64(r, "width")?,
        height: opt_i64(r, "height")?,
        container: opt_str(r, "mime")?.unwrap_or_default(),
        size: opt_i64(r, "size")?.unwrap_or_default(),
        mtime: opt_i64(r, "mtime")?.unwrap_or_default(),
        media_type: Some("image".to_string()),
        taken_at: opt_i64(r, "taken_at")?,
        ..Default::default()
    })
}

struct FolderEnv {
    lib_id: String,
    lib_type: String,
    sources: Vec<crate::video::sources::SourceRow>,
}

async fn load_env(state: &Arc<KernelState>, library_id: &str) -> Result<Option<FolderEnv>, String> {
    let lid = library_id.to_string();
    state
        .db
        .read(move |conn| {
            let Some(lib) = load_library(conn, &lid)? else {
                return Ok(None);
            };
            let sources = effective_sources(conn, &lib)?;
            Ok(Some(FolderEnv {
                lib_id: lib.id.clone(),
                lib_type: lib_type_of(&lib),
                sources,
            }))
        })
        .await
        .map_err(|e| e.to_string())
}

fn empty_result(path: &str, parent_path: Option<String>, segments: Vec<(String, String)>) -> Json {
    json!({
        "path": path,
        "parentPath": parent_path,
        "segments": segments
            .into_iter()
            .map(|(name, p)| json!({ "name": name, "path": p }))
            .collect::<Vec<_>>(),
        "folders": [],
        "selfCount": 0,
        "selfImageCount": 0,
        "selfVideoCount": 0,
        "hasSubFolders": false,
    })
}

fn offline_sql(offline: &[String], column: &str) -> (String, Vec<SqlValue>) {
    if offline.is_empty() {
        (String::new(), Vec::new())
    } else {
        let (c, p) = offline_cond(offline, column);
        (format!("and {c}"), p)
    }
}

async fn folders_get(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let query = parse_query(req.uri().query());
    let library_id = query_str(&query, "libraryId");
    let env = match load_env(&state, &library_id).await {
        Ok(Some(e)) => e,
        Ok(None) => return not_found(&rid, "library not found"),
        Err(e) => return internal(&rid, e),
    };
    let current_path = match normalize_rel_path(Some(&query_str(&query, "folderPath"))) {
        Ok(p) => p,
        Err(_) => return bad(&rid, "invalid folder path"),
    };
    let payload = payload_of(&req);
    let vis = visibility_of(&state.config, &payload);
    let roots: Vec<String> = roots_of(&env.sources)
        .into_iter()
        .filter(|r| path_visible(&vis, r))
        .collect();
    if !current_path.is_empty() && require_root(&current_path, &roots).is_err() {
        return forbidden(&rid, "folder outside library");
    }
    if env.lib_type != "image" && env.lib_type != "mixed" {
        return json_ok(empty_result(&current_path, None, Vec::new()));
    }
    if roots.is_empty() {
        return json_ok(empty_result(&current_path, None, Vec::new()));
    }

    let scope_roots: Vec<String> = if current_path.is_empty() {
        roots.clone()
    } else {
        vec![current_path.clone()]
    };

    if !current_path.is_empty() && !local_dir_available(&current_path) {
        let lid = env.lib_id.clone();
        let fp = current_path.clone();
        let removed = state
            .db
            .write(move |tx| Ok(prune_video_folders(tx, &lid, &[fp])?))
            .await;
        let removed = match removed {
            Ok(n) => n,
            Err(e) => return internal(&rid, e),
        };
        if removed > 0 {
            video_list_cache_clear();
        }
        let root = require_root(&current_path, &roots).ok().flatten();
        return json_ok(empty_result(
            &current_path,
            parent_folder_of(&current_path, root.as_deref()),
            folder_segments(&current_path, root.as_deref()),
        ));
    }
    if current_path.is_empty() {
        let missing: Vec<String> = roots
            .iter()
            .filter(|r| !local_dir_available(r))
            .cloned()
            .collect();
        if !missing.is_empty() {
            let lid = env.lib_id.clone();
            let removed = state
                .db
                .write(move |tx| Ok(prune_video_folders(tx, &lid, &missing)?))
                .await;
            match removed {
                Ok(n) => {
                    if n > 0 {
                        video_list_cache_clear();
                    }
                }
                Err(e) => return internal(&rid, e),
            }
        }
    }

    let offline = state.db.read(|conn| Ok(offline_smb_prefixes(conn)?)).await;
    let offline = match offline {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    let mut cq = Map::new();
    cq.insert("libraryId".to_string(), json!(env.lib_id));
    cq.insert("folderPath".to_string(), json!(current_path));
    cq.insert("offline".to_string(), json!(offline.join(",")));
    let cache_key = video_list_cache_key("folders", &cq, "");
    if let Some(cached) = video_list_cache_get(&cache_key) {
        return json_ok(cached);
    }

    let lid = env.lib_id.clone();
    let cur = current_path.clone();
    let roots_q = roots.clone();
    let mixed = env.lib_type == "mixed";
    let offline_q = offline.clone();
    let data = state
        .db
        .read(move |conn| {
            let (scope_i, scope_i_params) = scope_cond("i", &cur, "subtree", &roots_q);
            let (off_i, off_i_params) = offline_sql(&offline_q, "i.rel_path");
            let hide = if mixed {
                format!("and {}", hide_same_name_image_cond("i"))
            } else {
                String::new()
            };
            let img_sql = format!(
                "select i.dir_path as dir, count(*) as cnt, min(i.id) as cover_id
                   from image_items i
                  where i.library_id = ? and {scope_i} {hide} {off_i}
                  group by i.dir_path order by dir asc"
            );
            let mut ps: Vec<SqlValue> = vec![sql_text(&lid)];
            ps.extend(scope_i_params);
            ps.extend(off_i_params);
            let mut img_rows: Vec<(String, i64, String)> = Vec::new();
            {
                let mut stmt = conn.prepare(&img_sql)?;
                let mut rs = stmt.query(params_from_iter(ps.iter()))?;
                while let Some(r) = rs.next()? {
                    img_rows.push((
                        opt_str(r, "dir")?.unwrap_or_default(),
                        opt_i64(r, "cnt")?.unwrap_or(0),
                        opt_str(r, "cover_id")?.unwrap_or_default(),
                    ));
                }
            }
            let mut vid_rows: Vec<(String, i64, String)> = Vec::new();
            if mixed {
                let (scope_v, scope_v_params) = scope_cond("v", &cur, "subtree", &roots_q);
                let (off_v, off_v_params) = offline_sql(&offline_q, "v.rel_path");
                let vid_sql = format!(
                    "select v.dir_path as dir, count(*) as cnt, min(v.id) as cover_id
                       from video_items v
                      where v.library_id = ? and v.media_type = 'video' and {scope_v} {off_v}
                      group by v.dir_path order by dir asc"
                );
                let mut vp: Vec<SqlValue> = vec![sql_text(&lid)];
                vp.extend(scope_v_params);
                vp.extend(off_v_params);
                let mut stmt = conn.prepare(&vid_sql)?;
                let mut rs = stmt.query(params_from_iter(vp.iter()))?;
                while let Some(r) = rs.next()? {
                    vid_rows.push((
                        opt_str(r, "dir")?.unwrap_or_default(),
                        opt_i64(r, "cnt")?.unwrap_or(0),
                        opt_str(r, "cover_id")?.unwrap_or_default(),
                    ));
                }
            }
            Ok((img_rows, vid_rows))
        })
        .await;
    let (img_rows, vid_rows) = match data {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };

    struct Entry {
        name: String,
        path: String,
        image_count: i64,
        video_count: i64,
        cover_id: String,
        cover_kind: &'static str,
    }
    let mut order: Vec<String> = Vec::new();
    let mut map: HashMap<String, Entry> = HashMap::new();
    let mut self_image_count: i64 = 0;
    let mut self_video_count: i64 = 0;

    let mut fold = |rows: &[(String, i64, String)], kind: &'static str| {
        for (raw_dir, count, cover_id) in rows {
            let dir = raw_dir.replace('\\', "/").trim_end_matches('/').to_string();
            if dir.is_empty() || *count <= 0 {
                continue;
            }
            let Some(root) = scope_roots
                .iter()
                .find(|x| dir == **x || dir.starts_with(&format!("{x}/")))
            else {
                continue;
            };
            let rel = if dir == *root {
                ""
            } else {
                &dir[root.len() + 1..]
            };
            if rel.is_empty() {
                if kind == "image" {
                    self_image_count += *count;
                } else {
                    self_video_count += *count;
                }
                continue;
            }
            let Some(seg) = rel.split('/').next().filter(|s| !s.is_empty()) else {
                continue;
            };
            let child_path = format!("{root}/{seg}");
            if !map.contains_key(&child_path) {
                order.push(child_path.clone());
                map.insert(
                    child_path.clone(),
                    Entry {
                        name: seg.to_string(),
                        path: child_path.clone(),
                        image_count: 0,
                        video_count: 0,
                        cover_id: String::new(),
                        cover_kind: kind,
                    },
                );
            }
            let e = map.get_mut(&child_path).expect("folder entry");
            if kind == "image" {
                e.image_count += *count;
            } else {
                e.video_count += *count;
            }
            if e.cover_id.is_empty() && !cover_id.is_empty() {
                e.cover_id = cover_id.clone();
                e.cover_kind = kind;
            }
        }
    };
    fold(&img_rows, "image");
    fold(&vid_rows, "video");

    // 当前层子文件夹不存在则整棵子树清掉
    let gone_paths: Vec<String> = order
        .iter()
        .filter(|p| map.contains_key(*p))
        .filter(|p| !local_dir_available(p))
        .cloned()
        .collect();
    if !gone_paths.is_empty() {
        let lid = env.lib_id.clone();
        let gone_q = gone_paths.clone();
        let removed = state
            .db
            .write(move |tx| Ok(prune_video_folders(tx, &lid, &gone_q)?))
            .await;
        match removed {
            Ok(n) => {
                for p in &gone_paths {
                    map.remove(p);
                }
                if n > 0 {
                    video_list_cache_clear();
                }
            }
            Err(e) => return internal(&rid, e),
        }
    }

    let image_cover_ids: Vec<String> = order
        .iter()
        .filter_map(|p| map.get(p))
        .filter(|e| e.cover_kind == "image" && !e.cover_id.is_empty())
        .map(|e| e.cover_id.clone())
        .collect();
    let video_cover_ids: Vec<String> = order
        .iter()
        .filter_map(|p| map.get(p))
        .filter(|e| e.cover_kind == "video" && !e.cover_id.is_empty())
        .map(|e| e.cover_id.clone())
        .collect();
    let covers: HashMap<String, MediaRow> = if image_cover_ids.is_empty()
        && video_cover_ids.is_empty()
    {
        HashMap::new()
    } else {
        let res = state
            .db
            .read(move |conn| {
                let mut out: HashMap<String, MediaRow> = HashMap::new();
                if !image_cover_ids.is_empty() {
                    let qs = vec!["?"; image_cover_ids.len()].join(", ");
                    let sql = format!("select * from image_items where id in ({qs})");
                    let ps: Vec<SqlValue> = image_cover_ids.iter().map(|id| sql_text(id)).collect();
                    let mut stmt = conn.prepare(&sql)?;
                    let mut rs = stmt.query(params_from_iter(ps.iter()))?;
                    while let Some(r) = rs.next()? {
                        let m = image_cover_row(r)?;
                        out.insert(m.id.clone(), m);
                    }
                }
                if !video_cover_ids.is_empty() {
                    let qs = vec!["?"; video_cover_ids.len()].join(", ");
                    let sql = format!("select * from video_items where id in ({qs})");
                    let ps: Vec<SqlValue> = video_cover_ids.iter().map(|id| sql_text(id)).collect();
                    let mut stmt = conn.prepare(&sql)?;
                    let mut rs = stmt.query(params_from_iter(ps.iter()))?;
                    while let Some(r) = rs.next()? {
                        let m = MediaRow::from_row(r)?;
                        out.insert(m.id.clone(), m);
                    }
                }
                Ok(out)
            })
            .await;
        match res {
            Ok(m) => m,
            Err(e) => return internal(&rid, e),
        }
    };

    let mut folders: Vec<(String, Json)> = order
        .iter()
        .filter_map(|p| map.get(p))
        .map(|e| {
            let cover = covers.get(&e.cover_id).map(to_item).unwrap_or(Json::Null);
            (
                e.name.clone(),
                json!({
                    "name": e.name,
                    "path": e.path,
                    "count": e.image_count + e.video_count,
                    "imageCount": e.image_count,
                    "videoCount": e.video_count,
                    "cover": cover,
                }),
            )
        })
        .collect();
    folders.sort_by(|a, b| super::subtitles::locale_compare(&a.0, &b.0));

    let root_opt = if current_path.is_empty() {
        None
    } else {
        require_root(&current_path, &roots).ok().flatten()
    };
    let mut segments: Vec<(String, String)> = folder_segments(&current_path, root_opt.as_deref());
    let mut parent_path = parent_folder_of(&current_path, root_opt.as_deref());
    if roots.len() > 1
        && let Some(root) = root_opt.as_deref()
        && !current_path.is_empty()
    {
        if current_path == root {
            segments = vec![(source_label_of_root(root, &env.sources), root.to_string())];
            parent_path = Some(String::new());
        } else if parent_path.as_deref() == Some(root) {
            parent_path = Some(String::new());
        }
    }
    let result = json!({
        "path": current_path,
        "parentPath": parent_path,
        "segments": segments
            .into_iter()
            .map(|(name, p)| json!({ "name": name, "path": p }))
            .collect::<Vec<_>>(),
        "folders": folders.into_iter().map(|x| x.1).collect::<Vec<_>>(),
        "selfCount": self_image_count + self_video_count,
        "selfImageCount": self_image_count,
        "selfVideoCount": self_video_count,
        "hasSubFolders": !map.is_empty(),
    });
    video_list_cache_set(cache_key, result.clone());
    json_ok(result)
}

fn utc_batch_like_js() -> String {
    utc_batch_stamp()
}

async fn folders_delete(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let library_id = js_string(body.get("libraryId"));
    let env = match load_env(&state, &library_id).await {
        Ok(Some(e)) => e,
        Ok(None) => return not_found(&rid, "library not found"),
        Err(e) => return internal(&rid, e),
    };
    let payload = payload_of(&req);
    let vis = visibility_of(&state.config, &payload);
    let roots: Vec<String> = roots_of(&env.sources)
        .into_iter()
        .filter(|r| path_visible(&vis, r))
        .collect();
    let raw_path = js_string(body.get("path"));
    let target = match normalize_rel_path(Some(&raw_path)) {
        Ok(t) => t,
        Err(_) => return forbidden(&rid, "folder outside library"),
    };
    if target.is_empty() {
        return bad(&rid, "path required");
    }
    let root = match require_root(&target, &roots) {
        Ok(Some(r)) => r,
        Ok(None) | Err(_) => return forbidden(&rid, "folder outside library"),
    };
    if target == root {
        return bad(&rid, "cannot delete library root");
    }
    let abs = match resolve_any_path(&files_root(), Some(&target)) {
        Ok(p) => p,
        Err(e) => return error_response(&e, &rid),
    };
    let fs_root = files_root();
    let batch = utc_batch_like_js();
    let dest_dir = Path::new(&fs_root).join(TRASH_DIR).join(&batch);
    let abs_c = abs.clone();
    let moved = tokio::task::spawn_blocking(move || -> Result<(), String> {
        std::fs::create_dir_all(&dest_dir).map_err(|e| e.to_string())?;
        let abs_path = Path::new(&abs_c);
        let base_name = abs_path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let mut dest = dest_dir.join(&base_name);
        let mut n = 1;
        while dest.exists() {
            dest = dest_dir.join(format!("{base_name}-{n}"));
            n += 1;
        }
        move_path_sync(abs_path, &dest).map_err(|e| e.to_string())
    })
    .await;
    match moved {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return internal(&rid, e),
        Err(e) => return internal(&rid, e),
    }

    let prefix = format!("{target}/");
    let plen = prefix.encode_utf16().count() as i64;
    let lid = env.lib_id.clone();
    let w = state
        .db
        .write(move |tx| {
            let run = |table: &str| -> rusqlite::Result<usize> {
                let sql = if target.starts_with("//") {
                    format!(
                        "delete from {table}
                          where library_id = ? and (replace({table}.rel_path, '\\', '/') = ?
                                                    or substr(replace({table}.rel_path, '\\', '/'), 1, ?) = ?)"
                    )
                } else {
                    format!(
                        "delete from {table}
                          where library_id = ? and ({table}.rel_path = ? or substr({table}.rel_path, 1, ?) = ?)"
                    )
                };
                let ps: Vec<SqlValue> = vec![
                    sql_text(&lid),
                    sql_text(&target),
                    sql_i64(plen),
                    sql_text(&prefix),
                ];
                tx.execute(&sql, params_from_iter(ps.iter()))
            };
            let img = run("image_items")?;
            let vid = run("video_items")?;
            tx.execute(
                "update video_libraries
                    set items = (select count(*) from video_items where library_id = video_libraries.id)
                              + (select count(*) from image_items where library_id = video_libraries.id)
                  where id = ?1",
                [&lid],
            )?;
            Ok(img + vid)
        })
        .await;
    let removed = match w {
        Ok(n) => n,
        Err(e) => return internal(&rid, e),
    };
    video_list_cache_clear();
    json_ok(json!({ "removed": removed, "trashedTo": batch }))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new()
        .route("/api/v1/video/image/folders", get(folders_get))
        .route("/api/v1/video/image/folders/delete", post(folders_delete))
}

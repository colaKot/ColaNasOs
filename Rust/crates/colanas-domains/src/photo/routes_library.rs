//! photo 库管理 / 扫描 / 本机目录浏览 8 路由。
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use colanas_core::error::{ApiError, ErrorCode};

use colanas_http::body_json;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use serde_json::{Map, Value, json};

use super::scan::{LibraryRow, ScanResult, scan_library};
use super::util::{js_num, new_id, now_sec, q, str_of};

pub fn row_to_library(r: &rusqlite::Row) -> rusqlite::Result<LibraryRow> {
    Ok(LibraryRow {
        id: r.get("id")?,
        name: r.get("name")?,
        root_path: r.get("root_path")?,
        owner_id: r.get("owner_id").unwrap_or_default(),
        created_at: r.get("created_at")?,
        last_scan_at: r.get("last_scan_at").ok().flatten(),
        items: r.get("items").unwrap_or(0),
        shared: r
            .get::<_, Option<i64>>("shared")
            .ok()
            .flatten()
            .unwrap_or(0)
            == 1,
    })
}

pub async fn load_library(state: &KernelState, id: &str) -> Option<LibraryRow> {
    let id = id.to_string();
    state
        .db
        .read(move |conn| {
            let sql = format!(
                "select id,name,root_path,owner_id,created_at,last_scan_at,items,0 as shared
                   from photo_libraries where id={}",
                q(&id)
            );
            let mut st = conn.prepare(&sql)?;
            let mut rows = st.query_map([], row_to_library)?;
            Ok(rows.next().transpose()?)
        })
        .await
        .ok()
        .flatten()
}

fn library_json(lib: &LibraryRow, shared: bool) -> Value {
    json!({
        "id": lib.id,
        "name": lib.name,
        "path": lib.root_path,
        "items": lib.items,
        "createdAt": lib.created_at,
        "lastScanAt": lib.last_scan_at,
        "shared": shared,
    })
}

fn parse_library_path(raw: &str) -> Result<(String, String), ApiError> {
    if crate::files::fs_root::is_absolute_input(Some(raw)) {
        let abs = crate::files::fs_root::resolve_abs(&crate::files::fs_root::absolute_input(raw))
            .to_string_lossy()
            .to_string();
        crate::files::fs_root::register_extra_root(&abs);
        let rel = abs.replace('\\', "/");
        Ok((rel, abs))
    } else {
        let root = crate::files::fs_root::files_root();
        let abs = crate::files::fs_root::resolve_in_root(&root, Some(raw))
            .map_err(|_| ApiError::bad_request("path escapes root"))?;
        let rel = crate::files::fs_root::to_posix(
            &crate::files::fs_root::relative_between(
                &std::path::Path::new(&root),
                &std::path::Path::new(&abs),
            )
            .to_string_lossy(),
        );
        Ok((rel, abs))
    }
}

pub async fn run_photo_scan(
    state: &Arc<KernelState>,
    body: &Map<String, Value>,
    uid: &str,
) -> Result<Value, ApiError> {
    let libs: Vec<LibraryRow> = {
        let library_id = str_of(body.get("libraryId"));
        let uid_owned = uid.to_string();
        state
            .db
            .read(move |conn| {
                let (sql, with_id) = if library_id.is_empty() {
                    (
                        format!(
                            "select id,name,root_path,owner_id,created_at,last_scan_at,items,0 as shared
                               from photo_libraries where owner_id={}",
                            q(&uid_owned)
                        ),
                        false,
                    )
                } else {
                    (
                        format!(
                            "select id,name,root_path,owner_id,created_at,last_scan_at,items,0 as shared
                               from photo_libraries where id={}",
                            q(&library_id)
                        ),
                        true,
                    )
                };
                let mut st = conn.prepare(&sql)?;
                let rows = st.query_map([], row_to_library)?;
                let mut out = Vec::new();
                for r in rows {
                    out.push(r?);
                }
                Ok((out, with_id))
            })
            .await
            .map(|(mut out, with_id)| {
                if !with_id {
                    out.retain(|l| !l.root_path.trim().is_empty());
                }
                out
            })
            .map_err(|e| ApiError::internal(e.to_string()))?
    };
    if !str_of(body.get("libraryId")).is_empty() && libs.is_empty() {
        return Err(ApiError::http(404, "library not found"));
    }
    let limit = js_num(body.get("limit"))
        .map(|x| x.trunc() as i64)
        .unwrap_or(60000);
    let prune = matches!(body.get("prune"), Some(Value::Bool(true)));
    let force = matches!(body.get("force"), Some(Value::Bool(true)));
    let total_libs = libs.len() as i64;
    let mut total = ScanResult::default();
    for lib in &libs {
        let started = std::time::Instant::now();
        let r = scan_library(state, lib, limit, None, prune, force).await;
        total.images += r.images;
        total.added += r.added;
        total.updated += r.updated;
        total.skipped += r.skipped;
        total.missing += r.missing;
        total.pruned += r.pruned;
        let ms = started.elapsed().as_millis() as i64;
        let _ = state.events.emit(
            "scan.done",
            Some(json!({
                "domain": "photo",
                "libraryId": lib.id,
                "scope": "full",
                "ms": ms,
                "result": {
                    "images": r.images,
                    "added": r.added,
                    "updated": r.updated,
                    "skipped": r.skipped,
                    "missing": r.missing,
                    "pruned": r.pruned,
                },
                "at": now_sec() * 1000,
            })),
        );
    }
    // P4-T4g：扫描新增记录要重新踢指纹回填 & 待描述清单导出（10s 节流、后台写）
    super::background::kick_content_md5_backfill(&state);
    super::background::kick_manifest_export(&state);
    let _ = super::ai::vision::enqueue_scan_once(state, false, None).await;
    Ok(json!({
        "libraries": total_libs,
        "images": total.images,
        "added": total.added,
        "updated": total.updated,
        "skipped": total.skipped,
        "missing": total.missing,
        "pruned": total.pruned,
    }))
}

pub async fn create(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let payload = crate::video::payload_of(&req);
    let vis = crate::files::visibility::visibility_of(&state.config, &payload);
    let body = body_json(&req);
    let name = str_of(body.get("name")).trim().to_string();
    let raw = str_of(body.get("path")).trim().to_string();
    if name.is_empty() || raw.is_empty() {
        return error_response(&ApiError::bad_request("name and path required"), &rid);
    }
    let (rel, abs) = match parse_library_path(&raw) {
        Ok(v) => v,
        Err(e) => return error_response(&e, &rid),
    };
    if rel.is_empty() || rel == "." {
        return error_response(&ApiError::bad_request("path must be a subdirectory"), &rid);
    }
    if !crate::files::visibility::path_visible(&vis, &abs) {
        return error_response(&ApiError::forbidden("path not authorized"), &rid);
    }
    let meta = match tokio::fs::metadata(&abs).await {
        Ok(m) => m,
        Err(_) => return error_response(&ApiError::bad_request("path not found"), &rid),
    };
    if !meta.is_dir() {
        return error_response(&ApiError::bad_request("path is not a directory"), &rid);
    }
    let owner = payload.sub.clone();
    // 1) 同 root_path 的 scope
    let existing_scope: Option<LibraryRow> = {
        let rel_c = rel.clone();
        state
            .db
            .read(move |conn| {
                let sql = format!(
                    "select id,name,root_path,owner_id,created_at,last_scan_at,items,shared
                       from photo_library_scope where root_path={} order by shared limit 1",
                    q(&rel_c)
                );
                let mut st = conn.prepare(&sql)?;
                let mut rows = st.query_map([], row_to_library)?;
                Ok(rows.next().transpose()?)
            })
            .await
            .ok()
            .flatten()
    };
    if let Some(found) = existing_scope {
        if found.owner_id != owner {
            let lib_id = found.id.clone();
            let owner_c = owner.clone();
            let _ = state
                .db
                .write(move |tx| {
                    tx.execute(
                        "insert or ignore into photo_library_shares (library_id,owner_id,created_at)
                         values (?1,?2,?3)",
                        rusqlite::params![lib_id, owner_c, now_sec()],
                    )?;
                    Ok(())
                })
                .await;
            state.lib_watch.kick("photo");
            return json_ok(library_json(&found, true));
        }
        return error_response(
            &ApiError::code(ErrorCode::Conflict, "library already exists"),
            &rid,
        );
    }
    // 2) 按物理绝对路径再比一次
    let all: Vec<LibraryRow> = state
        .db
        .read(|conn| {
            let mut st =
                conn.prepare("select id,name,root_path,owner_id,created_at,last_scan_at,items,0 as shared from photo_libraries")?;
            let rows = st.query_map([], row_to_library)?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let root = crate::files::fs_root::files_root();
    let same_physical = all.into_iter().find(|l| {
        let other = if crate::files::fs_root::is_absolute_input(Some(&l.root_path)) {
            crate::files::fs_root::resolve_abs(&crate::files::fs_root::absolute_input(&l.root_path))
                .to_string_lossy()
                .to_string()
        } else {
            match crate::files::fs_root::resolve_in_root(&root, Some(&l.root_path)) {
                Ok(v) => v,
                Err(_) => return false,
            }
        };
        same_physical_eq(&other, &abs)
    });
    if let Some(found) = same_physical {
        if found.owner_id != owner {
            let lib_id = found.id.clone();
            let owner_c = owner.clone();
            let _ = state
                .db
                .write(move |tx| {
                    tx.execute(
                        "insert or ignore into photo_library_shares (library_id,owner_id,created_at)
                         values (?1,?2,?3)",
                        rusqlite::params![lib_id, owner_c, now_sec()],
                    )?;
                    Ok(())
                })
                .await;
            state.lib_watch.kick("photo");
            return json_ok(library_json(&found, true));
        }
        return error_response(
            &ApiError::code(ErrorCode::Conflict, "library already exists"),
            &rid,
        );
    }
    let id = new_id();
    let now = now_sec();
    let new_lib = LibraryRow {
        id: id.clone(),
        name: name.clone(),
        root_path: rel.clone(),
        owner_id: owner.clone(),
        created_at: now,
        last_scan_at: None,
        items: 0,
        shared: false,
    };
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into photo_libraries (id,name,root_path,owner_id,created_at,last_scan_at,items)
                 values (?1,?2,?3,?4,?5,null,0)",
                rusqlite::params![id, name, rel, owner, now],
            )?;
            Ok(())
        })
        .await;
    state.lib_watch.kick("photo");
    // 新库立刻生成空清单 + 说明目录（对齐 TS routes/library.ts create）
    super::background::kick_manifest_export(&state);
    json_ok(library_json(&new_lib, false))
}

fn same_physical_eq(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        let x = s.replace('\\', "/");
        if cfg!(windows) { x.to_lowercase() } else { x }
    };
    norm(a).trim_end_matches('/') == norm(b).trim_end_matches('/')
}

pub async fn update(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = crate::video::uid_of(&req);
    let body = body_json(&req);
    let raw = str_of(body.get("path")).trim().to_string();
    if raw.is_empty() {
        return error_response(&ApiError::bad_request("path required"), &rid);
    }
    let (rel, abs) = match parse_library_path(&raw) {
        Ok(v) => v,
        Err(e) => return error_response(&e, &rid),
    };
    let meta = match tokio::fs::metadata(&abs).await {
        Ok(m) => m,
        Err(_) => return error_response(&ApiError::bad_request("path not found"), &rid),
    };
    if !meta.is_dir() {
        return error_response(&ApiError::bad_request("path is not a directory"), &rid);
    }
    let owner_c = owner.clone();
    let lib: Option<LibraryRow> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select id,name,root_path,owner_id,created_at,last_scan_at,items,0 as shared
                   from photo_libraries where owner_id={} order by created_at limit 1",
                q(&owner_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mut rows = st.query_map([], row_to_library)?;
            Ok(rows.next().transpose()?)
        })
        .await
        .ok()
        .flatten();
    let Some(lib) = lib else {
        return error_response(&ApiError::not_found("library not found"), &rid);
    };
    let id_c = lib.id.clone();
    let rel_c = rel.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "update photo_libraries set root_path=?1 where id=?2",
                rusqlite::params![rel_c, id_c],
            )?;
            Ok(())
        })
        .await;
    let mut out = lib.clone();
    out.root_path = rel;
    out.shared = false;
    state.lib_watch.kick("photo");
    // 换了根目录：按库当前根重写清单与说明（对齐 TS routes/library.ts update）
    super::background::kick_manifest_export(&state);
    json_ok(library_json(&out, false))
}

pub async fn list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let payload = crate::video::payload_of(&req);
    let vis = crate::files::visibility::visibility_of(&state.config, &payload);
    let owner = payload.sub.clone();
    let owner_c = owner.clone();
    let rows: Vec<LibraryRow> = state
        .db
        .write(move |tx| {
            if !owner_c.is_empty() {
                tx.execute(
                    &format!(
                        "update photo_libraries set owner_id={} where owner_id=''",
                        q(&owner_c)
                    ),
                    [],
                )?;
                tx.execute(
                    &format!(
                        "update or ignore photo_item_user_state set owner_id={} where owner_id=''",
                        q(&owner_c)
                    ),
                    [],
                )?;
            }
            let sql = format!(
                "select id,name,root_path,owner_id,created_at,last_scan_at,items,shared
                   from photo_library_scope where owner_id={} order by created_at,name limit 500",
                q(&owner_c)
            );
            let mut st = tx.prepare(&sql)?;
            let mapped = st.query_map([], row_to_library)?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let mut items = Vec::new();
    for r in &rows {
        if crate::files::fs_root::is_absolute_input(Some(&r.root_path)) {
            crate::files::fs_root::register_extra_root(&r.root_path);
        }
        if !crate::files::visibility::path_visible(&vis, &r.root_path) {
            continue;
        }
        items.push(library_json(r, r.shared));
    }
    json_ok(json!({ "items": items }))
}

pub async fn remove(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = crate::video::uid_of(&req);
    let body = body_json(&req);
    let id = str_of(body.get("id"));
    if id.is_empty() {
        return error_response(&ApiError::not_found("library not found"), &rid);
    }
    let Some(lib) = load_library(&state, &id).await else {
        return error_response(&ApiError::not_found("library not found"), &rid);
    };
    if lib.owner_id != owner {
        let owner_c = owner.clone();
        let id_c = lib.id.clone();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "delete from photo_library_shares where library_id=?1 and owner_id=?2",
                    rusqlite::params![id_c, owner_c],
                )?;
                Ok(())
            })
            .await;
        state.lib_watch.kick("photo");
        return json_ok(json!({"ok": true}));
    }
    let id_c = lib.id.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                &format!(
                    "delete from photo_album_items where item_id in (select id from photo_items where library_id={})",
                    q(&id_c)
                ),
                [],
            )?;
            tx.execute(
                &format!(
                    "delete from photo_item_user_state where item_id in (select id from photo_items where library_id={})",
                    q(&id_c)
                ),
                [],
            )?;
            tx.execute(
                &format!("delete from photo_items where library_id={}", q(&id_c)),
                [],
            )?;
            tx.execute(
                &format!("delete from photo_library_shares where library_id={}", q(&id_c)),
                [],
            )?;
            tx.execute(
                &format!("delete from photo_libraries where id={}", q(&id_c)),
                [],
            )?;
            Ok(())
        })
        .await;
    crate::photo::ai::photo_vector::invalidate_photo_vector_index();
    state.lib_watch.kick("photo");
    json_ok(json!({"ok": true}))
}

pub async fn scan(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = crate::video::uid_of(&req);
    let body = body_json(&req);
    let map = match &body {
        Value::Object(m) => m.clone(),
        _ => Map::new(),
    };
    match run_photo_scan(&state, &map, &owner).await {
        Ok(v) => json_ok(v),
        Err(e) => error_response(&e, &rid),
    }
}

pub async fn scan_task(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = crate::video::uid_of(&req);
    let body = body_json(&req);
    let mut payload = match body {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    payload.insert("uid".into(), json!(owner));
    match state
        .queue
        .enqueue_if_idle("photo.scan", &Value::Object(payload), None, Some(1))
        .await
    {
        Ok((id, reused)) => json_ok(json!({"taskId": id, "reused": reused})),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

pub async fn fs_roots(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let payload = crate::video::payload_of(&req);
    let vis = crate::files::visibility::visibility_of(&state.config, &payload);
    let roots = tokio::task::spawn_blocking(|| {
        let mut roots = Vec::new();
        if cfg!(windows) {
            for d in "CDEFGHIJKLMNOPQRSTUVWXYZ".chars() {
                let p = format!("{d}:/");
                if std::fs::metadata(&p).map(|m| m.is_dir()).unwrap_or(false) {
                    roots.push(p);
                }
            }
        } else {
            roots.push("/".to_string());
        }
        roots
    })
    .await
    .unwrap_or_default();
    let items: Vec<String> = roots
        .into_iter()
        .filter(|p| crate::files::visibility::dir_visible(&vis, p))
        .collect();
    json_ok(json!({"items": items}))
}

pub async fn fs_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let payload = crate::video::payload_of(&req);
    let vis = crate::files::visibility::visibility_of(&state.config, &payload);
    let query = parse_query(req.uri().query());
    let raw = match query.get("path") {
        Some(Value::String(s)) => s.trim().to_string(),
        _ => String::new(),
    };
    let slash = |v: &str| v.replace('\\', "/");
    if raw.is_empty() {
        let roots = tokio::task::spawn_blocking(|| {
            let mut roots = Vec::new();
            if cfg!(windows) {
                for d in "CDEFGHIJKLMNOPQRSTUVWXYZ".chars() {
                    let p = format!("{d}:/");
                    if std::fs::metadata(&p).map(|m| m.is_dir()).unwrap_or(false) {
                        roots.push((format!("{d}:"), p));
                    }
                }
            } else {
                roots.push(("/".to_string(), "/".to_string()));
            }
            roots
        })
        .await
        .unwrap_or_default();
        let dirs: Vec<Value> = roots
            .into_iter()
            .filter(|(_, p)| crate::files::visibility::dir_visible(&vis, p))
            .map(|(name, path)| json!({"name": name, "path": path}))
            .collect();
        return json_ok(json!({"path": "", "parent": Value::Null, "dirs": dirs}));
    }
    let abs = crate::files::fs_root::resolve_abs(&crate::files::fs_root::absolute_input(&raw))
        .to_string_lossy()
        .to_string();
    let abs_c = abs.clone();
    let (meta, entries) = tokio::task::spawn_blocking(move || {
        let meta = match std::fs::metadata(&abs_c) {
            Ok(m) => m,
            Err(e) => return (Err(e), Vec::new()),
        };
        let mut entries: Vec<(String, String, String)> = Vec::new();
        if meta.is_dir()
            && let Ok(rd) = std::fs::read_dir(&abs_c)
        {
            for e in rd.flatten() {
                if !e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    continue;
                }
                let name = e.file_name().to_string_lossy().to_string();
                let raw_p = e.path().to_string_lossy().to_string();
                let p = raw_p.replace('\\', "/");
                entries.push((name, p, raw_p));
            }
        }
        (Ok(meta), entries)
    })
    .await
    .unwrap_or_else(|_| {
        (
            Err(std::io::Error::other("filesystem task failed")),
            Vec::new(),
        )
    });
    let meta = match meta {
        Ok(m) => m,
        Err(_) => return error_response(&ApiError::bad_request("path not found"), &rid),
    };
    if !meta.is_dir() {
        return error_response(&ApiError::bad_request("path is not a directory"), &rid);
    }
    if !crate::files::visibility::dir_visible(&vis, &abs) {
        return json_ok(
            json!({"path": slash(&abs), "parent": Value::Null, "dirs": Vec::<Value>::new()}),
        );
    }
    let mut dirs: Vec<(String, String)> = entries
        .into_iter()
        .filter(|(_, _, raw_p)| crate::files::visibility::dir_visible(&vis, raw_p))
        .map(|(name, p, _)| (name, p))
        .collect();
    dirs.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    let dir_values: Vec<Value> = dirs
        .into_iter()
        .map(|(name, path)| json!({"name": name, "path": path}))
        .collect();
    let path_obj = std::path::Path::new(&abs);
    let parent = path_obj.parent().map(|p| p.to_string_lossy().to_string());
    let parent_val = match parent {
        Some(p) if p != abs && crate::files::visibility::dir_visible(&vis, &p) => json!(slash(&p)),
        _ => Value::Null,
    };
    json_ok(json!({"path": slash(&abs), "parent": parent_val, "dirs": dir_values}))
}

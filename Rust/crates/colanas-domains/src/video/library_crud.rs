//! 影视库创建 / 修改：`POST /api/v1/video/libraries`、`POST /api/v1/video/libraries/update`
//! （迁移自 `src/modules/video/routes/library.ts` 的创建与修改片段 + `sources.ts` 的
//! normalizeSourceInput/assertLocalSourceExists/replaceSources + `smb.ts` 的 buildUnc 等）。

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::post;
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::js_string;
use colanas_core::secret::{is_sealed, open_secret, seal_secret};
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use rusqlite::Connection;
use serde_json::{Map, Value, json};

use crate::files::fs_root::{absolute_input, files_root, is_absolute_input, resolve_any_path};
use crate::video::image_scope::{lib_type_of_fields, normalize_lib_type};
use crate::video::library::{LibFull, library_item_of};
use crate::video::sources::{SourceRow, normalize_conn_type, sources_of};
use crate::video::util::{new_id, now_secs};

const SMB_SALT: &str = "colanas-video-smb-v1";

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

fn bad_request(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::BadRequest, msg), rid)
}

fn not_found(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::NotFound, msg), rid)
}

fn conflict(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::Conflict, msg), rid)
}

fn seal_smb_password(password: &str) -> String {
    seal_secret(password, SMB_SALT)
}

pub(crate) fn open_smb_password(stored: Option<&str>) -> String {
    let Some(s) = stored else {
        return String::new();
    };
    if s.is_empty() {
        return String::new();
    }
    if is_sealed(s) {
        open_secret(s, SMB_SALT).unwrap_or_default()
    } else {
        s.to_string()
    }
}

#[derive(Clone, Default)]
struct SourceInput {
    conn_type: Option<String>,
    path: Option<String>,
    host: Option<String>,
    share: Option<String>,
    sub_path: Option<String>,
    username: Option<String>,
    password: Option<String>,
}

fn sfield(v: Option<&Value>) -> Option<String> {
    match v {
        None | Some(Value::Null) => None,
        Some(v) => Some(js_string(Some(v))),
    }
}

impl SourceInput {
    fn from_map(m: Option<&Map<String, Value>>) -> Self {
        let get = |k: &str| m.and_then(|x| sfield(x.get(k)));
        SourceInput {
            conn_type: get("connType"),
            path: get("path"),
            host: get("host"),
            share: get("share"),
            sub_path: get("subPath"),
            username: get("username"),
            password: get("password"),
        }
    }
}

#[derive(Clone)]
struct NormalizedSource {
    conn_type: String,
    root_path: String,
    host: Option<String>,
    share: Option<String>,
    sub_path: Option<String>,
    unc_path: Option<String>,
    smb_user: Option<String>,
    password_plain: Option<String>,
}

fn normalize_host(host: &str) -> String {
    let t = host.trim();
    let t = t.trim_start_matches('\\');
    t.trim_end_matches('\\').to_string()
}

fn normalize_share(share: &str) -> String {
    let t = share.trim();
    let t = t.trim_start_matches('\\');
    t.trim_end_matches('\\').to_string()
}

fn normalize_sub_path(sub: &str) -> String {
    let t = sub.trim().replace('\\', "/");
    t.trim_matches('/').to_string()
}

pub(crate) fn build_unc(host: &str, share: &str, sub_path: &str) -> Result<String, String> {
    let h = normalize_host(host);
    let s = normalize_share(share);
    if h.is_empty() || s.is_empty() {
        return Err("host/share required".to_string());
    }
    let sub = normalize_sub_path(sub_path);
    if sub.is_empty() {
        Ok(format!("\\\\{h}\\{s}"))
    } else {
        Ok(format!("\\\\{h}\\{s}\\{}", sub.replace('/', "\\")))
    }
}

fn normalize_source_input(input: &SourceInput, index: usize) -> Result<NormalizedSource, String> {
    let conn_type = normalize_conn_type(input.conn_type.as_deref());
    if conn_type == "smb" {
        let mut host = input
            .host
            .as_deref()
            .unwrap_or("")
            .trim()
            .trim_start_matches(['\\', '/'])
            .to_string();
        let mut share = input
            .share
            .as_deref()
            .unwrap_or("")
            .trim()
            .trim_start_matches(['\\', '/'])
            .to_string();
        let mut sub_path = input.sub_path.as_deref().unwrap_or("").trim().to_string();
        let parts: Vec<String> = host
            .split(['\\', '/'])
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .collect();
        if parts.len() > 1 {
            host = parts[0].clone();
            if share.is_empty() {
                share = parts[1].clone();
            }
            if parts.len() > 2 {
                let mut segs: Vec<String> = parts[2..].to_vec();
                if !sub_path.is_empty() {
                    segs.push(sub_path);
                }
                sub_path = segs
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("/");
            }
        }
        if host.is_empty() || share.is_empty() {
            return Err(format!("sources[{index}]: host and share required"));
        }
        let unc = build_unc(&host, &share, &sub_path)
            .map_err(|_| format!("sources[{index}]: host and share required"))?;
        let user = input.username.as_deref().unwrap_or("").trim().to_string();
        let password_plain = input
            .password
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        return Ok(NormalizedSource {
            conn_type,
            root_path: unc.clone(),
            host: Some(host),
            share: Some(share),
            sub_path: if sub_path.is_empty() {
                None
            } else {
                Some(sub_path)
            },
            unc_path: Some(unc),
            smb_user: if user.is_empty() { None } else { Some(user) },
            password_plain,
        });
    }
    let raw = input.path.as_deref().unwrap_or("").trim().to_string();
    if raw.is_empty() {
        return Err(format!("sources[{index}]: path required"));
    }
    let absolute = is_absolute_input(Some(&raw));
    let abs = if absolute {
        std::path::absolute(absolute_input(&raw))
            .map(|p| p.to_string_lossy().to_string())
            .map_err(|_| format!("sources[{index}]: path escapes root"))?
    } else {
        resolve_any_path(&files_root(), Some(&raw))
            .map_err(|_| format!("sources[{index}]: path escapes root"))?
    };
    let root_path = if absolute {
        abs.replace('\\', "/")
    } else {
        let root = files_root();
        Path::new(&abs)
            .strip_prefix(Path::new(&root))
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| raw.clone())
    };
    Ok(NormalizedSource {
        conn_type,
        root_path,
        host: None,
        share: None,
        sub_path: None,
        unc_path: None,
        smb_user: None,
        password_plain: None,
    })
}

fn assert_local_source_exists(src: &NormalizedSource, index: usize) -> Result<(), String> {
    if src.conn_type != "local" {
        return Ok(());
    }
    let absolute = is_absolute_input(Some(&src.root_path));
    let abs = if absolute {
        std::path::absolute(absolute_input(&src.root_path))
            .map(|p| p.to_string_lossy().to_string())
            .map_err(|_| format!("sources[{index}]: path escapes root"))?
    } else {
        resolve_any_path(&files_root(), Some(&src.root_path))
            .map_err(|_| format!("sources[{index}]: path escapes root"))?
    };
    let md = std::fs::metadata(&abs).map_err(|_| format!("sources[{index}]: path not found"))?;
    if !md.is_dir() {
        return Err(format!("sources[{index}]: path is not a directory"));
    }
    if src.root_path.is_empty() {
        return Err(format!("sources[{index}]: path must be a subdirectory"));
    }
    // TS 这里对绝对路径调用 registerExtraRoot(abs)；Rust 侧尚无额外可读根白名单，记录为偏差。
    Ok(())
}

fn find_root_clash(
    conn: &Connection,
    roots: &[String],
    self_id: Option<&str>,
) -> rusqlite::Result<Option<String>> {
    if roots.is_empty() {
        return Ok(None);
    }
    let ph = std::iter::repeat_n("?", roots.len())
        .collect::<Vec<_>>()
        .join(",");
    let self_id = self_id.unwrap_or("");
    for (table, id_col) in [
        ("video_library_sources", "library_id"),
        ("video_libraries", "id"),
    ] {
        let sql = format!(
            "select root_path from {table} where root_path in ({ph}) and {id_col} <> ? limit 1"
        );
        let mut params: Vec<String> = roots.to_vec();
        params.push(self_id.to_string());
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(params.iter()))?;
        if let Some(r) = rows.next()? {
            let v: Option<String> = r.get(0).ok();
            if let Some(v) = v {
                return Ok(Some(v));
            }
        }
    }
    Ok(None)
}

fn replace_sources_tx(
    conn: &Connection,
    library_id: &str,
    sources: &[NormalizedSource],
) -> rusqlite::Result<Vec<SourceRow>> {
    let existing = sources_of(conn, library_id)?;
    let by_root: HashMap<String, &SourceRow> =
        existing.iter().map(|r| (r.root_path.clone(), r)).collect();
    let now = now_secs();
    let mut keep: HashSet<String> = HashSet::new();
    let mut out: Vec<SourceRow> = Vec::new();
    for (i, src) in sources.iter().enumerate() {
        let prev: Option<&SourceRow> = by_root
            .get(&src.root_path)
            .copied()
            .or_else(|| existing.get(i).filter(|r| !keep.contains(&r.id)));
        let id = prev
            .map(|r| r.id.clone())
            .unwrap_or_else(|| format!("src_{library_id}_{i}"));
        keep.insert(id.clone());
        let enc: Option<String> = match &src.password_plain {
            Some(p) => Some(seal_smb_password(p)),
            None => prev.and_then(|r| r.smb_password_enc.clone()),
        };
        let conn_changed = match prev {
            Some(p) => normalize_conn_type(Some(&p.conn_type)) != src.conn_type,
            None => true,
        };
        let (online_state, online_checked_at, items, last_scan_at, created_at) = match prev {
            Some(p) => (
                if conn_changed {
                    0
                } else {
                    p.online_state.unwrap_or(0)
                },
                if conn_changed {
                    None
                } else {
                    p.online_checked_at
                },
                p.items.unwrap_or(0),
                p.last_scan_at,
                p.created_at,
            ),
            None => (0, None, 0, None, now),
        };
        if let Some(p) = prev {
            conn.execute(
                "update video_library_sources set \
                   root_path = ?1, conn_type = ?2, host = ?3, share = ?4, sub_path = ?5, \
                   unc_path = ?6, smb_user = ?7, smb_password_enc = ?8, \
                   online_state = ?9, online_checked_at = ?10, sort_order = ?11 \
                 where id = ?12",
                rusqlite::params![
                    &src.root_path,
                    &src.conn_type,
                    &src.host,
                    &src.share,
                    &src.sub_path,
                    &src.unc_path,
                    &src.smb_user,
                    &enc,
                    online_state,
                    online_checked_at,
                    i as i64,
                    &p.id,
                ],
            )?;
        } else {
            conn.execute(
                "insert into video_library_sources \
                   (id, library_id, root_path, conn_type, host, share, sub_path, unc_path, \
                    smb_user, smb_password_enc, online_state, online_checked_at, \
                    sort_order, items, last_scan_at, created_at) \
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                rusqlite::params![
                    &id,
                    library_id,
                    &src.root_path,
                    &src.conn_type,
                    &src.host,
                    &src.share,
                    &src.sub_path,
                    &src.unc_path,
                    &src.smb_user,
                    &enc,
                    0,
                    None::<i64>,
                    i as i64,
                    0,
                    None::<i64>,
                    now,
                ],
            )?;
        }
        out.push(SourceRow {
            id,
            library_id: library_id.to_string(),
            root_path: src.root_path.clone(),
            conn_type: src.conn_type.clone(),
            host: src.host.clone(),
            share: src.share.clone(),
            sub_path: src.sub_path.clone(),
            unc_path: src.unc_path.clone(),
            smb_user: src.smb_user.clone(),
            smb_password_enc: enc,
            online_state: Some(online_state),
            online_checked_at,
            sort_order: Some(i as i64),
            items: Some(items),
            last_scan_at,
            created_at,
        });
    }
    for row in existing {
        if !keep.contains(&row.id) {
            conn.execute("delete from video_library_sources where id = ?1", [&row.id])?;
        }
    }
    Ok(out)
}

fn parse_sources_list(body: &Map<String, Value>, key: &str) -> Option<Vec<SourceInput>> {
    let arr = body.get(key).and_then(|v| v.as_array())?;
    if arr.is_empty() {
        return None;
    }
    Some(
        arr.iter()
            .map(|v| SourceInput::from_map(v.as_object()))
            .collect(),
    )
}

fn normalize_all(wanted: &[SourceInput]) -> Result<Vec<NormalizedSource>, String> {
    let mut out = Vec::new();
    for (i, s) in wanted.iter().enumerate() {
        let n = normalize_source_input(s, i)?;
        assert_local_source_exists(&n, i)?;
        out.push(n);
    }
    Ok(out)
}

async fn create(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body_val = body_json(&req);
    let body = body_val.as_object().cloned().unwrap_or_default();
    let name = js_string(body_val.get("name")).trim().to_string();
    let lib_type = normalize_lib_type(body.get("libType").and_then(|v| v.as_str()));
    if name.is_empty() {
        return bad_request(&rid, "name required");
    }
    let wanted = match parse_sources_list(&body, "sources") {
        Some(list) => list,
        None => vec![SourceInput::from_map(Some(&body))],
    };
    let normalized = match normalize_all(&wanted) {
        Ok(v) => v,
        Err(msg) => return bad_request(&rid, &msg),
    };
    let roots: Vec<String> = normalized.iter().map(|n| n.root_path.clone()).collect();
    let uniq: HashSet<&String> = roots.iter().collect();
    if uniq.len() != roots.len() {
        return conflict(&rid, "duplicated source");
    }
    let roots_for_clash = roots.clone();
    let clash = state
        .db
        .read(move |conn| Ok(find_root_clash(conn, &roots_for_clash, None)?))
        .await;
    match clash {
        Ok(Some(c)) => return conflict(&rid, &format!("source already in use: {c}")),
        Ok(None) => {}
        Err(e) => return internal(&rid, e),
    }

    let id = new_id();
    let now = now_secs();
    let primary = normalized[0].clone();
    let screen_lib = lib_type == "movie" || lib_type == "tv";
    let jp_movie = if lib_type == "jp_movie" { 1 } else { 0 };
    let show_home = if screen_lib { 1 } else { 0 };
    let scrape = if screen_lib { 1 } else { 0 };
    let enc = primary.password_plain.as_deref().map(seal_smb_password);
    let id_for_write = id.clone();
    let normalized_c = normalized.clone();
    let primary_c = primary.clone();
    let lib_type_c = lib_type.clone();
    let name_c = name.clone();
    let created = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into video_libraries \
                   (id, name, root_path, created_at, last_scan_at, items, lib_type, jp_movie, \
                    conn_type, host, share, sub_path, unc_path, smb_user, smb_password_enc, \
                    online_state, online_checked_at, show_in_home, scrape_enabled) \
                 values (?1, ?2, ?3, ?4, null, 0, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 0, null, ?14, ?15)",
                rusqlite::params![
                    &id_for_write,
                    &name_c,
                    &primary_c.root_path,
                    now,
                    &lib_type_c,
                    jp_movie,
                    &primary_c.conn_type,
                    &primary_c.host,
                    &primary_c.share,
                    &primary_c.sub_path,
                    &primary_c.unc_path,
                    &primary_c.smb_user,
                    &enc,
                    show_home,
                    scrape,
                ],
            )?;
            let sources = replace_sources_tx(tx, &id_for_write, &normalized_c)?;
            let row: Option<LibFull> = {
                let mut stmt =
                    tx.prepare("select * from video_libraries where id = ?1")?;
                let mut rows = stmt.query([&id_for_write])?;
                match rows.next()? {
                    Some(r) => Some(LibFull::from_row(r)?),
                    None => None,
                }
            };
            Ok((row, sources))
        })
        .await;
    let (row, sources) = match created {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    for s in &normalized {
        register_extra_root_if_abs(&s.root_path);
    }
    let _ = state
        .queue
        .enqueue_if_idle("video.scan", &json!({ "libraryId": id }), None, Some(2))
        .await;
    let row = row.unwrap_or(LibFull {
        id,
        name,
        root_path: primary.root_path,
        items: 0,
        created_at: now,
        last_scan_at: None,
        lib_type: Some(lib_type),
        jp_movie: Some(jp_movie),
        conn_type: Some(primary.conn_type),
        host: primary.host,
        share: primary.share,
        sub_path: primary.sub_path,
        unc_path: primary.unc_path,
        smb_user: primary.smb_user,
        smb_password_enc: primary.password_plain.map(|p| seal_smb_password(&p)),
        online_state: Some(0),
        online_checked_at: None,
        show_in_home: Some(show_home),
        sort_order: None,
        audio_normalize: None,
        scrape_enabled: Some(scrape),
        auto_scrape: None,
        auto_subtitle: None,
    });
    state.lib_watch.kick("video");
    json_ok(library_item_of(&row, &sources))
}

fn register_extra_root_if_abs(root: &str) {
    if crate::files::fs_root::is_absolute_input(Some(root)) {
        crate::files::fs_root::register_extra_root(&crate::files::fs_root::absolute_input(root));
    }
}

fn body_non_null(body: &Map<String, Value>, key: &str) -> Option<String> {
    match body.get(key) {
        None | Some(Value::Null) => None,
        Some(v) => Some(js_string(Some(v))),
    }
}

async fn update(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body_val = body_json(&req);
    let body = body_val.as_object().cloned().unwrap_or_default();
    let id = js_string(body_val.get("id"));
    let lib_res = state
        .db
        .read({
            let id = id.clone();
            move |conn| {
                let mut stmt = conn.prepare("select * from video_libraries where id = ?1")?;
                let mut rows = stmt.query([&id])?;
                match rows.next()? {
                    Some(r) => Ok(Some(LibFull::from_row(r)?)),
                    None => Ok(None),
                }
            }
        })
        .await;
    let lib = match lib_res {
        Ok(Some(v)) => v,
        Ok(None) => return not_found(&rid, "library not found"),
        Err(e) => return internal(&rid, e),
    };
    let name = match body.get("name") {
        None => lib.name.clone(),
        Some(v) => {
            if v.is_null() {
                String::new()
            } else {
                js_string(Some(v)).trim().to_string()
            }
        }
    };
    if name.is_empty() {
        return bad_request(&rid, "name required");
    }
    let current_type = lib_type_of_fields(lib.jp_movie, lib.lib_type.as_deref());
    if let Some(v) = body.get("libType")
        && normalize_lib_type(Some(js_string(Some(v)).as_str())) != current_type
    {
        return bad_request(&rid, "library type is immutable");
    }
    let lib_type = current_type;
    let has_sources = parse_sources_list(&body, "sources").is_some();
    let touched_keys = [
        "connType", "path", "host", "share", "subPath", "username", "password",
    ];
    let source_touched = has_sources || touched_keys.iter().any(|k| body.contains_key(*k));

    let current = state
        .db
        .read({
            let id = lib.id.clone();
            move |conn| Ok(sources_of(conn, &id)?)
        })
        .await;
    let current = match current {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    let mut next: Vec<SourceRow> = current.clone();

    if source_touched {
        let wanted: Vec<SourceInput> = if has_sources {
            parse_sources_list(&body, "sources").unwrap_or_default()
        } else {
            let base0 = current.first();
            let head_conn_raw = body_non_null(&body, "connType")
                .or_else(|| base0.map(|r| r.conn_type.clone()))
                .or_else(|| lib.conn_type.clone())
                .unwrap_or_else(|| "local".to_string());
            let head_conn = normalize_conn_type(Some(&head_conn_raw));
            let head = SourceInput {
                conn_type: Some(head_conn.clone()),
                path: body_non_null(&body, "path").or_else(|| {
                    if head_conn == "smb" {
                        None
                    } else {
                        base0
                            .map(|r| r.root_path.clone())
                            .or_else(|| Some(lib.root_path.clone()))
                    }
                }),
                host: body_non_null(&body, "host")
                    .or_else(|| base0.and_then(|r| r.host.clone()))
                    .or_else(|| lib.host.clone()),
                share: body_non_null(&body, "share")
                    .or_else(|| base0.and_then(|r| r.share.clone()))
                    .or_else(|| lib.share.clone()),
                sub_path: body_non_null(&body, "subPath")
                    .or_else(|| base0.and_then(|r| r.sub_path.clone()))
                    .or_else(|| lib.sub_path.clone()),
                username: body_non_null(&body, "username")
                    .or_else(|| base0.and_then(|r| r.smb_user.clone()))
                    .or_else(|| lib.smb_user.clone()),
                password: body_non_null(&body, "password"),
            };
            let mut list = vec![head];
            for r in current.iter().skip(1) {
                list.push(SourceInput {
                    conn_type: Some(r.conn_type.clone()),
                    path: Some(r.root_path.clone()),
                    host: r.host.clone(),
                    share: r.share.clone(),
                    sub_path: r.sub_path.clone(),
                    username: r.smb_user.clone(),
                    password: None,
                });
            }
            list
        };
        let normalized = match normalize_all(&wanted) {
            Ok(v) => v,
            Err(msg) => return bad_request(&rid, &msg),
        };
        let roots: Vec<String> = normalized.iter().map(|n| n.root_path.clone()).collect();
        let uniq: HashSet<&String> = roots.iter().collect();
        if uniq.len() != roots.len() {
            return conflict(&rid, "duplicated source");
        }
        let roots_for_clash = roots.clone();
        let lib_id = lib.id.clone();
        let clash = state
            .db
            .read(move |conn| Ok(find_root_clash(conn, &roots_for_clash, Some(&lib_id))?))
            .await;
        match clash {
            Ok(Some(c)) => return conflict(&rid, &format!("source already in use: {c}")),
            Ok(None) => {}
            Err(e) => return internal(&rid, e),
        }
        let lib_id = lib.id.clone();
        let replaced = state
            .db
            .write(move |tx| Ok(replace_sources_tx(tx, &lib_id, &normalized)?))
            .await;
        next = match replaced {
            Ok(v) => v,
            Err(e) => return internal(&rid, e),
        };
    }

    let primary = next.first().cloned();
    let lib_id = lib.id.clone();
    let lib_id_c = lib_id.clone();
    let lib_c = lib.clone();
    let name_c = name.clone();
    let lib_type_c = lib_type.clone();
    let jp_movie_c = if lib_type_c == "jp_movie" { 1 } else { 0 };
    let updated = state
        .db
        .write(move |tx| {
            let (root_path, conn_type, host, share, sub_path, unc_path, smb_user, enc) =
                match &primary {
                    Some(p) => (
                        p.root_path.clone(),
                        p.conn_type.clone(),
                        p.host.clone(),
                        p.share.clone(),
                        p.sub_path.clone(),
                        p.unc_path.clone(),
                        p.smb_user.clone(),
                        p.smb_password_enc.clone(),
                    ),
                    None => (
                        lib_c.root_path.clone(),
                        lib_c.conn_type.clone().unwrap_or_else(|| "local".into()),
                        lib_c.host.clone(),
                        lib_c.share.clone(),
                        lib_c.sub_path.clone(),
                        lib_c.unc_path.clone(),
                        lib_c.smb_user.clone(),
                        lib_c.smb_password_enc.clone(),
                    ),
                };
            tx.execute(
                "update video_libraries set \
                   name = ?1, lib_type = ?2, jp_movie = ?3, root_path = ?4, conn_type = ?5, \
                   host = ?6, share = ?7, sub_path = ?8, unc_path = ?9, smb_user = ?10, \
                   smb_password_enc = ?11, online_state = 0 \
                 where id = ?12",
                rusqlite::params![
                    &name_c,
                    &lib_type_c,
                    jp_movie_c,
                    &root_path,
                    &conn_type,
                    &host,
                    &share,
                    &sub_path,
                    &unc_path,
                    &smb_user,
                    &enc,
                    &lib_id_c,
                ],
            )?;
            let row: Option<LibFull> = {
                let mut stmt = tx.prepare("select * from video_libraries where id = ?1")?;
                let mut rows = stmt.query([&lib_id_c])?;
                match rows.next()? {
                    Some(r) => Some(LibFull::from_row(r)?),
                    None => None,
                }
            };
            Ok(row)
        })
        .await;
    let row = match updated {
        Ok(Some(r)) => r,
        Ok(None) => lib.clone(),
        Err(e) => return internal(&rid, e),
    };
    if source_touched {
        let _ = state
            .queue
            .enqueue_if_idle("video.scan", &json!({ "libraryId": lib_id }), None, Some(2))
            .await;
    }
    for s in &next {
        register_extra_root_if_abs(&s.root_path);
    }
    state.lib_watch.kick("video");
    json_ok(library_item_of(&row, &next))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new()
        .route("/api/v1/video/libraries", post(create))
        .route("/api/v1/video/libraries/update", post(update))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smb_normalize_and_unc() {
        assert_eq!(
            build_unc(" nas ", " media ", " movies "),
            Ok("\\\\nas\\media\\movies".into())
        );
        assert_eq!(build_unc("nas", "media", ""), Ok("\\\\nas\\media".into()));
        assert!(build_unc("", "media", "").is_err());
        assert_eq!(normalize_conn_type(Some(" SMB ")), "smb");
        let n = normalize_source_input(
            &SourceInput {
                conn_type: Some("smb".into()),
                host: Some("\\\\nas\\media\\sub".into()),
                share: None,
                sub_path: Some("deep".into()),
                username: Some(" u ".into()),
                password: Some("pw".into()),
                ..Default::default()
            },
            1,
        )
        .unwrap();
        assert_eq!(n.host.as_deref(), Some("nas"));
        assert_eq!(n.share.as_deref(), Some("media"));
        assert_eq!(n.sub_path.as_deref(), Some("sub/deep"));
        assert_eq!(n.root_path, "\\\\nas\\media\\sub\\deep");
        assert_eq!(n.smb_user.as_deref(), Some("u"));
    }

    #[test]
    fn local_normalize_helpers() {
        let root = files_root();
        let _ = root;
        assert_eq!(normalize_conn_type(Some("bogus")), "local");
        assert_eq!(normalize_lib_type(Some(" TV ")), "tv");
    }

    #[test]
    fn open_smb_password_cases() {
        let sealed = seal_smb_password("secret-1");
        assert_eq!(open_smb_password(Some(&sealed)), "secret-1");
        assert_eq!(open_smb_password(Some("plain-pw")), "plain-pw");
        assert_eq!(open_smb_password(Some("")), "");
        assert_eq!(open_smb_password(None), "");
        assert_eq!(open_smb_password(Some("v1:a:b:c")), "");
    }
}

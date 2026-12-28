//! 音乐兼容适配层（hidden 路由，二）：歌单 / 合集 / 收藏批量 / 历史刷新 / 歌词搜索与写入 /
//! 来源管理 / 按路径取封面与播放。迁移自 `src/modules/music/routes/compat.ts` 后半部分。

use std::collections::HashSet;
use std::path::Path as StdPath;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::header;
use axum::response::Response;
use colanas_http::meta::RouteMeta;
use colanas_http::query::parse_query;
use colanas_http::response::json_ok;
use colanas_http::state::KernelState;
use rusqlite::types::Value as SqlValue;
use serde_json::{Map, Value, json};
use sha1::{Digest, Sha1};

use super::compat::{
    CompatTrackRow, any_like, as_string_array, base_of, find_track_row, has_any, hidden_meta,
    ids_of_index, like_of, norm_slashes, pagination_of, pick, previews_of_tracks, str_or, to_int,
};
use super::ffmpeg::write_cover;
use super::routes::{body_str, header_string, internal, query_str_val};
use super::scan::{MusicScanTotal, run_music_scan};
use super::scrape::{CoverLookup, CoverQuery, download_cover, find_cover_url, search_lyrics};
use super::transcode::ensure_transcoded;
use super::util::rand6;
use crate::files::download::{DownloadReq, download_response};
use crate::files::fs_root::{
    absolute_input, files_root, is_absolute_input, resolve_any_path, resolve_in_root,
};
use crate::files::visibility::{path_visible, visibility_of};
use crate::video::util::now_secs;
use crate::video::{payload_of, uid_of};

const COVER_NONE_MARK: &str = "v3";

/// TS 侧是 `reply.code(404).send({ error: 'not_found', message })`：onSend 补 `code` / `traceId`、无 `statusCode`
fn compat_404(rid: &str, msg: &str) -> Response {
    let err = colanas_core::error::ApiError {
        status: 404,
        error: "not_found".to_string(),
        message: msg.to_string(),
        extra: serde_json::Map::new(),
        include_status_code: false,
        include_message: true,
    };
    colanas_http::response::error_response(&err, rid)
}

fn rid(req: &Request) -> String {
    colanas_http::request_id_of(req)
}

fn owner(req: &Request) -> String {
    uid_of(req)
}

/// 相对 files 根路径（`/` 分隔）；失败返回 None
fn rel_posix_from_root(root: &str, raw: &str) -> Option<String> {
    let abs = resolve_in_root(root, Some(raw)).ok()?;
    let r = StdPath::new(root);
    let a = StdPath::new(&abs);
    Some(match a.strip_prefix(r) {
        Ok(p) => p.to_string_lossy().replace('\\', "/"),
        Err(_) => abs.replace('\\', "/"),
    })
}

fn node_dirname(p: &str) -> String {
    match p.rfind('/') {
        None => ".".to_string(),
        Some(0) => "/".to_string(),
        Some(i) => p[..i].to_string(),
    }
}

/// JS `path.basename(p, path.extname(p))`
fn node_stem(p: &str) -> String {
    let b = base_of(p);
    match b.rfind('.') {
        Some(i) if i > 0 => b[..i].to_string(),
        _ => b,
    }
}

async fn read_json_string_array(raw: &str) -> Vec<String> {
    let src = if raw.is_empty() { "[]" } else { raw };
    match serde_json::from_str::<Value>(src) {
        Ok(Value::Array(items)) => items
            .iter()
            .map(|x| colanas_core::json_util::js_string(Some(x)))
            .collect(),
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------- 歌单

async fn playlist_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let page = to_int(body.get("page"), 1).max(1);
    let page_size = to_int(pick(&body, &["page_size", "pageSize"]), 30).clamp(1, 200);
    let offset = (page - 1) * page_size;
    let search = str_or(body.get("search"), "").trim().to_string();
    let me = owner(&req);

    let mut where_sql = String::from("owner_id = ?");
    let mut wvals: Vec<SqlValue> = vec![SqlValue::Text(me)];
    if !search.is_empty()
        && let Some((sw, sv)) = super::search::music_search_where(&["name"], &search)
    {
        where_sql.push_str(&format!(" and {sw}"));
        wvals.extend(sv);
    }
    let count_sql = format!("select count(*) as n from music_playlists where {where_sql}");
    let wvals_count = wvals.clone();
    let total: i64 = match state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&count_sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(wvals_count.iter()))?;
            let n = match rows.next()? {
                Some(r) => crate::video::util::opt_i64(r, "n")?.unwrap_or(0),
                None => 0,
            };
            Ok(n)
        })
        .await
    {
        Ok(n) => n,
        Err(e) => return internal(&rid(&req), e),
    };

    let rows_sql = format!(
        "select rowid as index_id, id, name, created_at from music_playlists \
          where {where_sql} order by created_at desc, name asc limit ? offset ?"
    );
    let mut vals = wvals;
    vals.push(SqlValue::Integer(page_size));
    vals.push(SqlValue::Integer(offset));
    let rows: Vec<(i64, String, String, i64)> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&rows_sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(vals.iter()))?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push((
                    crate::video::util::opt_i64(r, "index_id")?.unwrap_or(0),
                    crate::video::util::opt_str(r, "id")?.unwrap_or_default(),
                    crate::video::util::opt_str(r, "name")?.unwrap_or_default(),
                    crate::video::util::opt_i64(r, "created_at")?.unwrap_or(0),
                ));
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let mut items: Vec<Value> = Vec::new();
    for (index_id, id, name, created_at) in rows {
        let pid = id.clone();
        let track_ids: Vec<String> = state
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare(
                    "select track_id from music_playlist_items where playlist_id = ?1 \
                      order by position limit 8",
                )?;
                let mut rows = stmt.query(rusqlite::params![pid])?;
                let mut out = Vec::new();
                while let Some(r) = rows.next()? {
                    out.push(crate::video::util::opt_str(r, "track_id")?.unwrap_or_default());
                }
                Ok(out)
            })
            .await
            .unwrap_or_default();
        let previews = previews_of_tracks(&state, &track_ids).await;
        items.push(json!({
            "id": index_id,
            "uid": 0,
            "name": name,
            "create_time": created_at,
            "previews": previews,
        }));
    }
    json_ok(json!({ "items": items, "pagination": pagination_of(total, page, page_size) }))
}

fn empty_playlist_item() -> Value {
    json!({ "id": 0, "uid": 0, "name": "", "create_time": 0, "previews": [] })
}

async fn playlist_create(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let name = str_or(body.get("name"), "").trim().to_string();
    if name.is_empty() {
        return json_ok(empty_playlist_item());
    }
    let now = now_secs();
    let id = format!("pl_{}_{}", now, rand6());
    let me = owner(&req);
    let (id2, name2) = (id.clone(), name.clone());
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into music_playlists (id, name, owner_id, created_at, updated_at) \
                 values (?1, ?2, ?3, ?4, ?4)",
                rusqlite::params![id2, name2, me, now],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return internal(&rid(&req), e);
    }
    let rowid: i64 = state
        .db
        .read(move |conn| {
            let mut stmt =
                conn.prepare("select rowid as index_id from music_playlists where id = ?1")?;
            let mut rows = stmt.query(rusqlite::params![id])?;
            let v = match rows.next()? {
                Some(r) => crate::video::util::opt_i64(r, "index_id")?.unwrap_or(0),
                None => 0,
            };
            Ok(v)
        })
        .await
        .unwrap_or(0);
    json_ok(json!({
        "id": rowid,
        "uid": 0,
        "name": name,
        "create_time": now,
        "previews": [],
    }))
}

async fn playlist_update(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let index_id = to_int(body.get("id"), 0);
    let name = str_or(body.get("name"), "").trim().to_string();
    let me = owner(&req);
    let hit: Option<(String, String, i64)> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select id, name, created_at from music_playlists \
                  where rowid = ?1 and owner_id = ?2",
            )?;
            let mut rows = stmt.query(rusqlite::params![index_id, me])?;
            match rows.next()? {
                Some(r) => Ok(Some((
                    crate::video::util::opt_str(r, "id")?.unwrap_or_default(),
                    crate::video::util::opt_str(r, "name")?.unwrap_or_default(),
                    crate::video::util::opt_i64(r, "created_at")?.unwrap_or(0),
                ))),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    let Some((pid, old_name, created_at)) = hit else {
        return json_ok(empty_playlist_item());
    };
    if !name.is_empty() {
        let now = now_secs();
        let name2 = name.clone();
        let res = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update music_playlists set name = ?1, updated_at = ?2 where id = ?3",
                    rusqlite::params![name2, now, pid],
                )?;
                Ok(())
            })
            .await;
        if let Err(e) = res {
            return internal(&rid(&req), e);
        }
    }
    json_ok(json!({
        "id": index_id,
        "uid": 0,
        "name": if name.is_empty() { old_name } else { name },
        "create_time": created_at,
        "previews": [],
    }))
}

async fn playlist_delete(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let index_id = to_int(body.get("id"), 0);
    let me = owner(&req);
    let pid: Option<String> = state
        .db
        .read(move |conn| {
            let mut stmt =
                conn.prepare("select id from music_playlists where rowid = ?1 and owner_id = ?2")?;
            let mut rows = stmt.query(rusqlite::params![index_id, me])?;
            match rows.next()? {
                Some(r) => Ok(crate::video::util::opt_str(r, "id")?),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    let Some(pid) = pid else {
        return json_ok(json!({ "ok": true }));
    };
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "delete from music_playlist_items where playlist_id = ?1",
                rusqlite::params![pid],
            )?;
            tx.execute(
                "delete from music_playlists where id = ?1",
                rusqlite::params![pid],
            )?;
            Ok(())
        })
        .await;
    match res {
        Ok(()) => json_ok(json!({ "ok": true })),
        Err(e) => internal(&rid(&req), e),
    }
}

async fn playlist_index_add(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let list_id = to_int(pick(&body, &["list_id", "listId"]), 0);
    let index_ids: Vec<i64> = as_string_array(body.get("index_ids"))
        .into_iter()
        .map(|x| {
            let n = colanas_core::json_util::js_number(Some(&json!(x)));
            if n.is_finite() { n.trunc() as i64 } else { 0 }
        })
        .collect();
    let me = owner(&req);
    let pid: Option<String> = state
        .db
        .read(move |conn| {
            let mut stmt =
                conn.prepare("select id from music_playlists where rowid = ?1 and owner_id = ?2")?;
            let mut rows = stmt.query(rusqlite::params![list_id, me])?;
            match rows.next()? {
                Some(r) => Ok(crate::video::util::opt_str(r, "id")?),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    let Some(pid) = pid else {
        return json_ok(json!({ "ok": false, "added": 0 }));
    };
    let map = ids_of_index(&state, &index_ids).await;
    let mut keys: Vec<i64> = map.keys().copied().collect();
    keys.sort_unstable();
    let mut seen: HashSet<String> = HashSet::new();
    let mut uuids: Vec<String> = Vec::new();
    for k in keys {
        if let Some(u) = map.get(&k)
            && seen.insert(u.clone())
        {
            uuids.push(u.clone());
        }
    }
    let now = now_secs();
    let pid2 = pid.clone();
    let res = state
        .db
        .write(move |tx| {
            let mut added = 0i64;
            if !uuids.is_empty() {
                let max_pos: i64 = tx
                    .query_row(
                        "select max(position) as m from music_playlist_items where playlist_id = ?1",
                        rusqlite::params![pid2],
                        |r| {
                            let v: Option<i64> = r.get(0)?;
                            Ok(v.unwrap_or(-1))
                        },
                    )
                    .unwrap_or(-1);
                let start_pos = max_pos + 1;
                let mut have: HashSet<String> = HashSet::new();
                {
                    let sql = format!(
                        "select track_id from music_playlist_items where playlist_id = ? and track_id in ({})",
                        vec!["?"; uuids.len()].join(", ")
                    );
                    let mut vals: Vec<SqlValue> = vec![SqlValue::Text(pid2.clone())];
                    for u in &uuids {
                        vals.push(SqlValue::Text(u.clone()));
                    }
                    let mut stmt = tx.prepare(&sql)?;
                    let mut rows = stmt.query(rusqlite::params_from_iter(vals.iter()))?;
                    while let Some(r) = rows.next()? {
                        if let Some(t) = crate::video::util::opt_str(r, "track_id")? {
                            have.insert(t);
                        }
                    }
                }
                let fresh: Vec<&String> = uuids.iter().filter(|u| !have.contains(*u)).collect();
                added = fresh.len() as i64;
                for (ci, chunk) in fresh.chunks(200).enumerate() {
                    let mut sql = String::from(
                        "insert into music_playlist_items (playlist_id, track_id, position, added_at) values ",
                    );
                    for j in 0..chunk.len() {
                        if j > 0 {
                            sql.push_str(", ");
                        }
                        sql.push_str("(?, ?, ?, ?)");
                    }
                    sql.push_str(" on conflict(playlist_id, track_id) do nothing");
                    let mut vals: Vec<SqlValue> = Vec::with_capacity(chunk.len() * 4);
                    for (j, u) in chunk.iter().enumerate() {
                        vals.push(SqlValue::Text(pid2.clone()));
                        vals.push(SqlValue::Text((*u).clone()));
                        vals.push(SqlValue::Integer(start_pos + (ci * 200 + j) as i64));
                        vals.push(SqlValue::Integer(now));
                    }
                    tx.execute(&sql, rusqlite::params_from_iter(vals.iter()))?;
                }
            }
            tx.execute(
                "update music_playlists set updated_at = ?1 where id = ?2",
                rusqlite::params![now, pid2],
            )?;
            Ok(added)
        })
        .await;
    match res {
        Ok(added) => json_ok(json!({ "ok": true, "added": added })),
        Err(e) => internal(&rid(&req), e),
    }
}

async fn playlist_index_remove(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let list_id = to_int(pick(&body, &["list_id", "listId"]), 0);
    let index_ids: Vec<i64> = as_string_array(body.get("index_ids"))
        .into_iter()
        .map(|x| {
            let n = colanas_core::json_util::js_number(Some(&json!(x)));
            if n.is_finite() { n.trunc() as i64 } else { 0 }
        })
        .collect();
    let me = owner(&req);
    let pid: Option<String> = state
        .db
        .read(move |conn| {
            let mut stmt =
                conn.prepare("select id from music_playlists where rowid = ?1 and owner_id = ?2")?;
            let mut rows = stmt.query(rusqlite::params![list_id, me])?;
            match rows.next()? {
                Some(r) => Ok(crate::video::util::opt_str(r, "id")?),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    let Some(pid) = pid else {
        return json_ok(json!({ "ok": false, "removed": 0 }));
    };
    let map = ids_of_index(&state, &index_ids).await;
    let mut keys: Vec<i64> = map.keys().copied().collect();
    keys.sort_unstable();
    let mut seen: HashSet<String> = HashSet::new();
    let mut uuids: Vec<String> = Vec::new();
    for k in keys {
        if let Some(u) = map.get(&k)
            && seen.insert(u.clone())
        {
            uuids.push(u.clone());
        }
    }
    let res = state
        .db
        .write(move |tx| {
            let mut removed = 0i64;
            for chunk in uuids.chunks(200) {
                let sql = format!(
                    "delete from music_playlist_items where playlist_id = ? and track_id in ({})",
                    vec!["?"; chunk.len()].join(", ")
                );
                let mut vals: Vec<SqlValue> = vec![SqlValue::Text(pid.clone())];
                for u in chunk {
                    vals.push(SqlValue::Text(u.clone()));
                }
                let n = tx.execute(&sql, rusqlite::params_from_iter(vals.iter()))?;
                removed += n as i64;
            }
            Ok(removed)
        })
        .await;
    match res {
        Ok(removed) => json_ok(json!({ "ok": true, "removed": removed })),
        Err(e) => internal(&rid(&req), e),
    }
}

// ---------------------------------------------------------------- 合集

/// 合集列表数据：`{ items, total }`
async fn collection_items_data(
    state: &Arc<KernelState>,
    me: &str,
    limit: i64,
    offset: i64,
    search: &str,
) -> Result<(Vec<Value>, i64), colanas_db::DbError> {
    let mut where_sql = String::from("owner_id = ?");
    let mut wvals: Vec<SqlValue> = vec![SqlValue::Text(me.to_string())];
    if !search.is_empty()
        && let Some((sw, sv)) = super::search::music_search_where(&["name"], search)
    {
        where_sql.push_str(&format!(" and {sw}"));
        wvals.extend(sv);
    }
    let count_sql = format!("select count(*) as n from music_collections where {where_sql}");
    let wv1 = wvals.clone();
    let total: i64 = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&count_sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(wv1.iter()))?;
            let n = match rows.next()? {
                Some(r) => crate::video::util::opt_i64(r, "n")?.unwrap_or(0),
                None => 0,
            };
            Ok(n)
        })
        .await?;
    let rows_sql = format!(
        "select rowid as index_id, id, name, paths, created_at from music_collections \
          where {where_sql} order by created_at desc limit ? offset ?"
    );
    let mut vals = wvals;
    vals.push(SqlValue::Integer(limit));
    vals.push(SqlValue::Integer(offset));
    let rows: Vec<(i64, String, String, i64)> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&rows_sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(vals.iter()))?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push((
                    crate::video::util::opt_i64(r, "index_id")?.unwrap_or(0),
                    crate::video::util::opt_str(r, "name")?.unwrap_or_default(),
                    crate::video::util::opt_str(r, "paths")?.unwrap_or_default(),
                    crate::video::util::opt_i64(r, "created_at")?.unwrap_or(0),
                ));
            }
            Ok(out)
        })
        .await?;
    let mut items: Vec<Value> = Vec::new();
    for (index_id, name, paths_raw, created_at) in rows {
        let paths = read_json_string_array(&paths_raw).await;
        let previews = collection_previews(state, &paths).await;
        items.push(json!({
            "id": index_id,
            "uid": 0,
            "name": name,
            "path_list": paths,
            "create_time": created_at,
            "previews": previews,
        }));
    }
    Ok((items, total))
}

async fn collection_previews(state: &Arc<KernelState>, paths: &[String]) -> Vec<Value> {
    if paths.is_empty() {
        return Vec::new();
    }
    let likes: Vec<String> = paths.iter().map(|p| like_of(p)).collect();
    let (cond, vals) = any_like("rel_path", &likes);
    let sql = format!("select id from music_tracks where ({cond}) order by has_cover desc limit 8");
    let ids: Vec<String> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(vals.iter()))?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(crate::video::util::opt_str(r, "id")?.unwrap_or_default());
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    previews_of_tracks(state, &ids).await
}

fn empty_collection_item() -> Value {
    json!({ "id": 0, "uid": 0, "name": "", "path_list": [], "create_time": 0, "previews": [] })
}

async fn collection_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let page = to_int(body.get("page"), 1).max(1);
    let page_size = to_int(pick(&body, &["pageSize", "page_size"]), 20).clamp(1, 200);
    let search = str_or(pick(&body, &["keyword", "search"]), "")
        .trim()
        .to_string();
    let me = owner(&req);
    let data = collection_items_data(&state, &me, page_size, (page - 1) * page_size, &search).await;
    match data {
        Ok((items, total)) => json_ok(json!({
            "items": items,
            "pagination": pagination_of(total, page, page_size),
            "total": total,
            "page": page,
            "pageSize": page_size,
        })),
        Err(e) => internal(&rid(&req), e),
    }
}

async fn collection_get(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let index_id = to_int(body.get("id"), 0);
    let me = owner(&req);
    let row: Option<(i64, String, String, i64)> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select rowid as index_id, name, paths, created_at from music_collections \
                  where rowid = ?1 and owner_id = ?2",
            )?;
            let mut rows = stmt.query(rusqlite::params![index_id, me])?;
            match rows.next()? {
                Some(r) => Ok(Some((
                    crate::video::util::opt_i64(r, "index_id")?.unwrap_or(0),
                    crate::video::util::opt_str(r, "name")?.unwrap_or_default(),
                    crate::video::util::opt_str(r, "paths")?.unwrap_or_default(),
                    crate::video::util::opt_i64(r, "created_at")?.unwrap_or(0),
                ))),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    let Some((index_id, name, paths_raw, created_at)) = row else {
        return json_ok(empty_collection_item());
    };
    let paths = read_json_string_array(&paths_raw).await;
    let previews = collection_previews(&state, &paths).await;
    json_ok(json!({
        "id": index_id,
        "uid": 0,
        "name": name,
        "path_list": paths,
        "create_time": created_at,
        "previews": previews,
    }))
}

async fn collection_create(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let name = str_or(body.get("name"), "").trim().to_string();
    let paths = as_string_array(pick(&body, &["path_list", "pathList"]));
    if name.is_empty() {
        return json_ok(json!({ "id": 0 }));
    }
    let now = now_secs();
    let id = format!("col_{}_{}", now, rand6());
    let me = owner(&req);
    let paths_json = serde_json::to_string(&paths).unwrap_or_else(|_| "[]".to_string());
    let (id2, name2) = (id.clone(), name.clone());
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into music_collections (id, owner_id, name, paths, created_at, updated_at) \
                 values (?1, ?2, ?3, ?4, ?5, ?5)",
                rusqlite::params![id2, me, name2, paths_json, now],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return internal(&rid(&req), e);
    }
    let rowid: i64 = state
        .db
        .read(move |conn| {
            let mut stmt =
                conn.prepare("select rowid as index_id from music_collections where id = ?1")?;
            let mut rows = stmt.query(rusqlite::params![id])?;
            let v = match rows.next()? {
                Some(r) => crate::video::util::opt_i64(r, "index_id")?.unwrap_or(0),
                None => 0,
            };
            Ok(v)
        })
        .await
        .unwrap_or(0);
    json_ok(json!({ "id": rowid }))
}

async fn collection_update(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let index_id = to_int(body.get("id"), 0);
    let name = str_or(body.get("name"), "").trim().to_string();
    let paths = as_string_array(pick(&body, &["path_list", "pathList"]));
    let me = owner(&req);
    let cid: Option<String> = state
        .db
        .read(move |conn| {
            let mut stmt = conn
                .prepare("select id from music_collections where rowid = ?1 and owner_id = ?2")?;
            let mut rows = stmt.query(rusqlite::params![index_id, me])?;
            match rows.next()? {
                Some(r) => Ok(crate::video::util::opt_str(r, "id")?),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    let Some(cid) = cid else {
        return json_ok(json!({ "ok": false }));
    };
    if !name.is_empty() {
        let now = now_secs();
        let paths_json = serde_json::to_string(&paths).unwrap_or_else(|_| "[]".to_string());
        let res = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update music_collections set name = ?1, paths = ?2, updated_at = ?3 \
                      where id = ?4",
                    rusqlite::params![name, paths_json, now, cid],
                )?;
                Ok(())
            })
            .await;
        if let Err(e) = res {
            return internal(&rid(&req), e);
        }
    }
    json_ok(json!({ "ok": true }))
}

async fn collection_delete(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let index_id = to_int(body.get("id"), 0);
    let me = owner(&req);
    let cid: Option<String> = state
        .db
        .read(move |conn| {
            let mut stmt = conn
                .prepare("select id from music_collections where rowid = ?1 and owner_id = ?2")?;
            let mut rows = stmt.query(rusqlite::params![index_id, me])?;
            match rows.next()? {
                Some(r) => Ok(crate::video::util::opt_str(r, "id")?),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    let Some(cid) = cid else {
        return json_ok(json!({ "affected": 0 }));
    };
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "delete from music_collections where id = ?1",
                rusqlite::params![cid],
            )?;
            Ok(())
        })
        .await;
    match res {
        Ok(()) => json_ok(json!({ "affected": 1 })),
        Err(e) => internal(&rid(&req), e),
    }
}

// ---------------------------------------------------------------- 收藏 / 历史 / 歌词

async fn favorite_batch(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let index_ids: Vec<i64> = as_string_array(body.get("index_ids"))
        .into_iter()
        .map(|x| {
            let n = colanas_core::json_util::js_number(Some(&json!(x)));
            if n.is_finite() { n.trunc() as i64 } else { 0 }
        })
        .collect();
    let iv = body.get("is_favorite");
    let favorite = iv == Some(&Value::Bool(true)) || to_int(iv, 0) == 1;
    let map = ids_of_index(&state, &index_ids).await;
    let me = owner(&req);
    let now = now_secs();
    let uuids: Vec<String> = map.values().cloned().collect();
    let affected = uuids.len() as i64;
    let res = state
        .db
        .write(move |tx| {
            for uuid in &uuids {
                if favorite {
                    tx.execute(
                        "insert into music_favorites (item_id, owner_id, created_at) \
                         values (?1, ?2, ?3) on conflict(owner_id, item_id) do nothing",
                        rusqlite::params![uuid, me, now],
                    )?;
                } else {
                    tx.execute(
                        "delete from music_favorites where item_id = ?1 and owner_id = ?2",
                        rusqlite::params![uuid, me],
                    )?;
                }
            }
            Ok(())
        })
        .await;
    match res {
        Ok(()) => json_ok(json!({ "ok": true, "affected": affected })),
        Err(e) => internal(&rid(&req), e),
    }
}

async fn history_refresh(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let index_id = to_int(pick(&body, &["index_id", "indexId"]), 0);
    let file_path = norm_slashes(str_or(pick(&body, &["file_path", "filePath"]), "").trim());
    let uuid: Option<String> = if index_id > 0 {
        ids_of_index(&state, &[index_id])
            .await
            .get(&index_id)
            .cloned()
    } else if !file_path.is_empty() {
        find_track_row(&state, &file_path).await.map(|r| r.id)
    } else {
        None
    };
    let Some(uuid) = uuid else {
        return json_ok(json!({ "ok": false }));
    };
    let now = now_secs();
    let play_id = format!("ph_{}_{}", now, rand6());
    let me = owner(&req);
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into music_plays (id, item_id, owner_id, played_at) values (?1, ?2, ?3, ?4)",
                rusqlite::params![play_id, uuid, me, now],
            )?;
            Ok(())
        })
        .await;
    match res {
        Ok(()) => json_ok(json!({ "ok": true })),
        Err(e) => internal(&rid(&req), e),
    }
}

async fn lyric_search(State(_state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let keyword = str_or(pick(&body, &["keyword", "q"]), "")
        .trim()
        .to_string();
    if keyword.is_empty() {
        return json_ok(json!([]));
    }
    let hits = search_lyrics(&keyword).await;
    json_ok(Value::Array(hits.iter().map(|h| h.to_json()).collect()))
}

async fn lyric_set(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let music_path = norm_slashes(str_or(pick(&body, &["music_path", "musicPath"]), "").trim());
    let lrc = body_str(&body, "lrc");
    if music_path.is_empty() || lrc.trim().is_empty() {
        return json_ok(json!({ "ok": false }));
    }
    let row = find_track_row(&state, &music_path).await;
    let rel_path = norm_slashes(
        &row.as_ref()
            .map(|r| r.rel_path.clone())
            .unwrap_or_else(|| music_path.clone()),
    );
    let dir_rel = node_dirname(&rel_path);
    let target_dir = if is_absolute_input(Some(&dir_rel)) {
        absolute_input(&dir_rel)
    } else {
        let arg = if dir_rel == "." { "" } else { dir_rel.as_str() };
        match resolve_in_root(&files_root(), Some(arg)) {
            Ok(v) => v,
            Err(_) => return json_ok(json!({ "ok": false })),
        }
    };
    let stem = node_stem(&rel_path);
    let lrc_path = StdPath::new(&target_dir)
        .join(format!("{stem}.lrc"))
        .to_string_lossy()
        .to_string();
    if !StdPath::new(&target_dir).exists() {
        return json_ok(json!({ "ok": false }));
    }
    match tokio::fs::write(&lrc_path, lrc.as_bytes()).await {
        Ok(()) => json_ok(json!({ "ok": true, "path": lrc_path })),
        Err(_) => json_ok(json!({ "ok": false })),
    }
}

// ---------------------------------------------------------------- 来源（= 曲库目录）

#[derive(Debug, Clone, Default)]
struct SourceRow {
    index_id: i64,
    root_path: String,
    created_at: i64,
    last_scan_at: Option<i64>,
    scan_when_start: Option<i64>,
    scan_when_change: Option<i64>,
    scan_interval_ms: Option<i64>,
}

impl SourceRow {
    fn from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(SourceRow {
            index_id: crate::video::util::opt_i64(r, "index_id")?.unwrap_or(0),
            root_path: crate::video::util::opt_str(r, "root_path")?.unwrap_or_default(),
            created_at: crate::video::util::opt_i64(r, "created_at")?.unwrap_or(0),
            last_scan_at: crate::video::util::opt_i64(r, "last_scan_at")?,
            scan_when_start: crate::video::util::opt_i64(r, "scan_when_start")?,
            scan_when_change: crate::video::util::opt_i64(r, "scan_when_change")?,
            scan_interval_ms: crate::video::util::opt_i64(r, "scan_interval_ms")?,
        })
    }
}

fn source_of(row: &SourceRow) -> Map<String, Value> {
    let abs = super::compat::abs_of_root(&row.root_path);
    let exists = !abs.is_empty() && StdPath::new(&abs).exists();
    let interval_ms = (row.scan_interval_ms.unwrap_or(0) as f64).trunc().max(0.0) as i64;
    let mut m = Map::new();
    m.insert("id".into(), json!(row.index_id));
    m.insert("path".into(), json!(row.root_path));
    m.insert("exists".into(), json!(exists));
    m.insert(
        "scan_when_start".into(),
        json!(if row.scan_when_start.unwrap_or(1) != 0 {
            1
        } else {
            0
        }),
    );
    m.insert(
        "scan_when_change".into(),
        json!(if row.scan_when_change.unwrap_or(1) != 0 {
            1
        } else {
            0
        }),
    );
    m.insert("is_show".into(), json!(1));
    m.insert("show_type".into(), json!("music"));
    m.insert("ctime".into(), json!(row.created_at));
    m.insert(
        "scan_interval".into(),
        json!(if interval_ms > 0 { 1 } else { 0 }),
    );
    m.insert("scan_interval_ms".into(), json!(interval_ms));
    m.insert("scan_interval_config".into(), json!("{}"));
    m.insert(
        "last_scan_time".into(),
        json!(row.last_scan_at.unwrap_or(0)),
    );
    m
}

const SOURCE_COLS: &str = "rowid as index_id, root_path, created_at, last_scan_at, \
     scan_when_start, scan_when_change, scan_interval_ms";

async fn source_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let vis = visibility_of(&state.config, &payload_of(&req));
    let sql =
        format!("select {SOURCE_COLS} from music_libraries order by created_at, name limit 500");
    let rows: Vec<SourceRow> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query([])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(SourceRow::from_row(r)?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let items: Vec<Value> = rows
        .iter()
        .filter(|r| path_visible(&vis, &r.root_path))
        .map(|r| Value::Object(source_of(r)))
        .collect();
    json_ok(Value::Array(items))
}

async fn source_row_by_id(state: &Arc<KernelState>, index_id: i64) -> Option<SourceRow> {
    let sql = format!("select {SOURCE_COLS} from music_libraries where rowid = ?1");
    state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query(rusqlite::params![index_id])?;
            match rows.next()? {
                Some(r) => Ok(Some(SourceRow::from_row(r)?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten()
}

async fn source_add(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let raw = str_or(body.get("path"), "").trim().to_string();
    if raw.is_empty() {
        return json_ok(json!({ "ok": false, "message": "path required" }));
    }
    let root = files_root();
    let (abs, rel) = if is_absolute_input(Some(&raw)) {
        let a = absolute_input(&raw);
        (a.clone(), a)
    } else {
        match rel_posix_from_root(&root, &raw) {
            Some(rel) => {
                let abs = resolve_in_root(&root, Some(&raw)).unwrap_or_default();
                (abs, rel)
            }
            None => return json_ok(json!({ "ok": false, "message": "path escapes root" })),
        }
    };
    let st = match tokio::fs::metadata(&abs).await {
        Ok(st) => st,
        Err(_) => return json_ok(json!({ "ok": false, "message": "path not found" })),
    };
    if !st.is_dir() {
        return json_ok(json!({ "ok": false, "message": "not a directory" }));
    }
    let rel_q = rel.clone();
    let existed: Option<i64> = state
        .db
        .read(move |conn| {
            let mut stmt =
                conn.prepare("select rowid as index_id from music_libraries where root_path = ?1")?;
            let mut rows = stmt.query(rusqlite::params![rel_q])?;
            match rows.next()? {
                Some(r) => Ok(Some(
                    crate::video::util::opt_i64(r, "index_id")?.unwrap_or(0),
                )),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    if let Some(id) = existed {
        return json_ok(json!({ "ok": true, "id": id }));
    }
    let now = now_secs();
    let id = format!("ml_{}_{}", now, rand6());
    let name = {
        let b = base_of(&rel);
        if b.is_empty() { rel.clone() } else { b }
    };
    let (id2, name2, rel2) = (id.clone(), name.clone(), rel.clone());
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into music_libraries (id, name, root_path, created_at, last_scan_at, items) \
                 values (?1, ?2, ?3, ?4, null, 0)",
                rusqlite::params![id2, name2, rel2, now],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return internal(&rid(&req), e);
    }
    let rowid: i64 = state
        .db
        .read(move |conn| {
            let mut stmt =
                conn.prepare("select rowid as index_id from music_libraries where id = ?1")?;
            let mut rows = stmt.query(rusqlite::params![id])?;
            let v = match rows.next()? {
                Some(r) => crate::video::util::opt_i64(r, "index_id")?.unwrap_or(0),
                None => 0,
            };
            Ok(v)
        })
        .await
        .unwrap_or(0);
    json_ok(json!({ "ok": true, "id": rowid }))
}

fn flag_of(v: Option<&Value>) -> Option<i64> {
    match v {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(v) => {
            let n = colanas_core::json_util::js_number(Some(v));
            if !n.is_finite() {
                None
            } else {
                Some(if n != 0.0 { 1 } else { 0 })
            }
        }
    }
}

fn num_or_zero(v: Option<&Value>) -> f64 {
    match v {
        None => 0.0,
        Some(v) => colanas_core::json_util::js_number(Some(v)),
    }
}

async fn source_update(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let index_id = to_int(body.get("id"), 0);
    let sql = format!("select {SOURCE_COLS} from music_libraries where rowid = ?1");
    let row: Option<SourceRow> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query(rusqlite::params![index_id])?;
            match rows.next()? {
                Some(r) => Ok(Some(SourceRow::from_row(r)?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    let Some(row) = row else {
        return json_ok(json!({ "ok": false, "message": "not found" }));
    };
    // 用 id 作为更新键：从 rowid 查 uuid
    let lib_id: String = {
        let index_id = row.index_id;
        state
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare("select id from music_libraries where rowid = ?1")?;
                let mut rows = stmt.query(rusqlite::params![index_id])?;
                match rows.next()? {
                    Some(r) => Ok(crate::video::util::opt_str(r, "id")?.unwrap_or_default()),
                    None => Ok(String::new()),
                }
            })
            .await
            .unwrap_or_default()
    };

    let mut touched = false;
    let mut watch_touched = false;
    let raw = str_or(body.get("path"), "").trim().to_string();
    if !raw.is_empty() {
        let rel = if is_absolute_input(Some(&raw)) {
            raw.clone()
        } else {
            match rel_posix_from_root(&files_root(), &raw) {
                Some(r) => r,
                None => return json_ok(json!({ "ok": false, "message": "path escapes root" })),
            }
        };
        let (lid, rel2) = (lib_id.clone(), rel.clone());
        let res = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update music_libraries set root_path = ?1 where id = ?2",
                    rusqlite::params![rel2, lid],
                )?;
                Ok(())
            })
            .await;
        if let Err(e) = res {
            return internal(&rid(&req), e);
        }
        touched = true;
        watch_touched = true;
    }

    let start_flag = flag_of(pick(&body, &["scan_when_start", "scanWhenStart"]));
    if let Some(f) = start_flag {
        let lid = lib_id.clone();
        let res = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update music_libraries set scan_when_start = ?1 where id = ?2",
                    rusqlite::params![f, lid],
                )?;
                Ok(())
            })
            .await;
        if let Err(e) = res {
            return internal(&rid(&req), e);
        }
        touched = true;
    }
    let change_flag = flag_of(pick(&body, &["scan_when_change", "scanWhenChange"]));
    if let Some(f) = change_flag {
        let lid = lib_id.clone();
        let res = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update music_libraries set scan_when_change = ?1 where id = ?2",
                    rusqlite::params![f, lid],
                )?;
                Ok(())
            })
            .await;
        if let Err(e) = res {
            return internal(&rid(&req), e);
        }
        touched = true;
        watch_touched = true;
    }
    let raw_ms = num_or_zero(pick(&body, &["scan_interval_ms", "scanIntervalMs"]));
    let raw_hours = num_or_zero(pick(&body, &["scan_interval_hours", "scanIntervalHours"]));
    let enabled = num_or_zero(pick(&body, &["scan_interval", "scanInterval"])) != 0.0;
    let new_interval: Option<i64> = if raw_ms.is_finite() && raw_ms > 0.0 {
        Some(raw_ms.trunc() as i64)
    } else if raw_hours.is_finite() && raw_hours > 0.0 {
        Some((raw_hours * 3600.0 * 1000.0).trunc() as i64)
    } else if has_any(&body, &["scan_interval"]) && !enabled {
        Some(0)
    } else {
        None
    };
    if let Some(ms) = new_interval {
        let lid = lib_id.clone();
        let res = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update music_libraries set scan_interval_ms = ?1 where id = ?2",
                    rusqlite::params![ms, lid],
                )?;
                Ok(())
            })
            .await;
        if let Err(e) = res {
            return internal(&rid(&req), e);
        }
        touched = true;
        watch_touched = true;
    }

    if !touched && !has_any(&body, &["show_type", "showType"]) {
        return json_ok(json!({ "ok": false, "message": "nothing to update" }));
    }
    if watch_touched {
        // 重建监控订阅 / 重排每库间隔定时器（对齐 TS `void h.libWatch.refresh()`）
        state.lib_watch.kick("music");
    }
    let Some(after) = source_row_by_id(&state, row.index_id).await else {
        return json_ok(json!({ "ok": true }));
    };
    let mut m = source_of(&after);
    m.insert("ok".into(), json!(true));
    json_ok(Value::Object(m))
}

async fn source_delete(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let index_id = to_int(body.get("id"), 0);
    let lid: Option<String> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare("select id from music_libraries where rowid = ?1")?;
            let mut rows = stmt.query(rusqlite::params![index_id])?;
            match rows.next()? {
                Some(r) => Ok(crate::video::util::opt_str(r, "id")?),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    let Some(lid) = lid else {
        return json_ok(json!({ "ok": false, "message": "not found" }));
    };
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "delete from music_playlist_items \
                  where track_id in (select id from music_tracks where library_id = ?1)",
                rusqlite::params![lid],
            )?;
            tx.execute(
                "delete from music_tracks where library_id = ?1",
                rusqlite::params![lid],
            )?;
            tx.execute(
                "delete from music_libraries where id = ?1",
                rusqlite::params![lid],
            )?;
            Ok(())
        })
        .await;
    match res {
        Ok(()) => json_ok(json!({ "ok": true })),
        Err(e) => internal(&rid(&req), e),
    }
}

async fn source_scan(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let raw = str_or(body.get("path"), "").trim().to_string();
    let libs: Vec<String> = if !raw.is_empty() && raw != "all" {
        let like = format!("%{raw}");
        state
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare(
                    "select id from music_libraries where root_path = ?1 or root_path like ?2 limit 1",
                )?;
                let mut rows = stmt.query(rusqlite::params![raw, like])?;
                let mut out = Vec::new();
                if let Some(r) = rows.next()? {
                    out.push(crate::video::util::opt_str(r, "id")?.unwrap_or_default());
                }
                Ok(out)
            })
            .await
            .unwrap_or_default()
    } else {
        state
            .db
            .read(|conn| {
                let mut stmt = conn.prepare("select id from music_libraries")?;
                let mut rows = stmt.query([])?;
                let mut out = Vec::new();
                while let Some(r) = rows.next()? {
                    out.push(crate::video::util::opt_str(r, "id")?.unwrap_or_default());
                }
                Ok(out)
            })
            .await
            .unwrap_or_default()
    };
    if libs.is_empty() {
        return json_ok(json!({ "ok": false, "message": "source not found" }));
    }
    if body.get("sync") == Some(&Value::Bool(true)) {
        let mut total = MusicScanTotal {
            libraries: libs.len() as i64,
            ..Default::default()
        };
        for lib in &libs {
            let Some(r) = run_music_scan(&state, Some(lib.as_str()), 0, false).await else {
                return json_ok(json!({ "ok": false, "message": "library not found" }));
            };
            total.tracks += r.tracks;
            total.added += r.added;
            total.updated += r.updated;
            total.skipped += r.skipped;
            total.probed += r.probed;
            total.missing += r.missing;
            total.pruned += r.pruned;
        }
        let mut m = match total.to_json() {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        m.insert("ok".into(), json!(true));
        return json_ok(Value::Object(m));
    }
    let mut tasks: Vec<Value> = Vec::new();
    let mut all_reused = true;
    for lib in &libs {
        match state
            .queue
            .enqueue_if_idle("music.scan", &json!({ "libraryId": lib }), None, Some(1))
            .await
        {
            Ok((task_id, reused)) => {
                if !reused {
                    all_reused = false;
                }
                tasks.push(json!({
                    "libraryId": lib,
                    "taskId": task_id,
                    "reused": reused,
                }));
            }
            Err(e) => return internal(&rid(&req), e),
        }
    }
    json_ok(json!({
        "ok": true,
        "queued": true,
        "reused": all_reused,
        "tasks": tasks,
    }))
}

async fn source_relocate(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let index_id = to_int(body.get("id"), 0);
    let new_path = str_or(pick(&body, &["new_path", "newPath"]), "")
        .trim()
        .to_string();
    if new_path.is_empty() {
        return json_ok(json!({ "ok": false, "message": "new_path required" }));
    }
    let lid: Option<String> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare("select id from music_libraries where rowid = ?1")?;
            let mut rows = stmt.query(rusqlite::params![index_id])?;
            match rows.next()? {
                Some(r) => Ok(crate::video::util::opt_str(r, "id")?),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    let Some(lid) = lid else {
        return json_ok(json!({ "ok": false, "message": "not found" }));
    };
    let rel = if is_absolute_input(Some(&new_path)) {
        new_path.clone()
    } else {
        match rel_posix_from_root(&files_root(), &new_path) {
            Some(r) => r,
            None => return json_ok(json!({ "ok": false, "message": "path escapes root" })),
        }
    };
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "update music_libraries set root_path = ?1 where id = ?2",
                rusqlite::params![rel, lid],
            )?;
            Ok(())
        })
        .await;
    match res {
        Ok(()) => json_ok(json!({ "ok": true })),
        Err(e) => internal(&rid(&req), e),
    }
}

// ---------------------------------------------------------------- 封面 / 播放（按路径）

async fn resolve_track_abs(
    state: &Arc<KernelState>,
    raw: &str,
) -> Option<(CompatTrackRow, String)> {
    let row = find_track_row(state, raw).await?;
    let abs = resolve_any_path(&files_root(), Some(&row.rel_path)).ok()?;
    Some((row, abs))
}

fn sha1_hex32(input: &str) -> String {
    let mut h = Sha1::new();
    h.update(input.as_bytes());
    let out = h.finalize();
    let mut s = String::with_capacity(64);
    for b in out.iter() {
        s.push_str(&format!("{b:02x}"));
    }
    s[..32].to_string()
}

async fn compat_cover(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let q = parse_query(req.uri().query());
    let raw = query_str_val(&q, "path");
    let Some((row, abs)) = resolve_track_abs(&state, &raw).await else {
        return compat_404(&rid(&req), "no cover");
    };
    if tokio::fs::metadata(&abs).await.is_err() {
        return compat_404(&rid(&req), "no cover");
    }
    let size = to_int(q.get("size"), 320).clamp(48, 1000);
    let hash = sha1_hex32(&format!(
        "{}:{}:{}",
        row.rel_path,
        row.mtime.unwrap_or(0),
        size
    ));
    let out = state.data_dir.join("covers").join(format!("{hash}.jpg"));
    let out_s = out.to_string_lossy().to_string();
    let none_file = format!("{out_s}.none");
    if tokio::fs::metadata(&none_file).await.is_ok() {
        let mark = tokio::fs::read_to_string(&none_file)
            .await
            .unwrap_or_default();
        if mark == COVER_NONE_MARK {
            return compat_404(&rid(&req), "cover unavailable");
        }
        let _ = tokio::fs::remove_file(&none_file).await;
    }
    if tokio::fs::metadata(&out).await.is_err() {
        if let Some(parent) = out.parent() {
            let _ = tokio::fs::create_dir_all(parent).await;
        }
        let mut got = write_cover(&abs, &out_s, size).await;
        if !got {
            let looked = find_cover_url(&CoverQuery {
                title: row.title.clone().unwrap_or_default(),
                artist: row.artist.clone(),
                album: row.album.clone(),
                duration_ms: row.duration.map(|d| d as f64),
            })
            .await;
            let mut wrote = false;
            if let CoverLookup::Ok { url, .. } = &looked
                && let Some(buf) = download_cover(url).await
                && tokio::fs::write(&out, &buf).await.is_ok()
            {
                got = true;
                wrote = true;
            }
            if !wrote && matches!(looked, CoverLookup::Empty) {
                let _ = tokio::fs::write(&none_file, COVER_NONE_MARK).await;
            }
        }
        if !got {
            return compat_404(&rid(&req), "cover unavailable");
        }
    }
    match tokio::fs::read(&out).await {
        Ok(bytes) => {
            let mut res = Response::new(axum::body::Body::from(bytes));
            res.headers_mut().insert(
                header::CONTENT_TYPE,
                axum::http::HeaderValue::from_static("image/jpeg"),
            );
            res.headers_mut().insert(
                header::CACHE_CONTROL,
                axum::http::HeaderValue::from_static("public, max-age=86400"),
            );
            res
        }
        Err(_) => compat_404(&rid(&req), "cover unavailable"),
    }
}

fn dl_from_req(req: &Request, path: String) -> DownloadReq {
    DownloadReq {
        path: Some(path),
        inline: false,
        range: header_string(req, "range"),
        if_range: header_string(req, "if-range"),
        if_none_match: header_string(req, "if-none-match"),
    }
}

async fn compat_stream(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let q = parse_query(req.uri().query());
    let raw = query_str_val(&q, "path");
    let fmt = query_str_val(&q, "format");
    let Some((row, abs)) = resolve_track_abs(&state, &raw).await else {
        return compat_404(&rid(&req), "track not found");
    };
    if !tokio::fs::try_exists(&abs).await.unwrap_or(false) {
        return compat_404(&rid(&req), "track not found");
    }
    if fmt == "transcoded" {
        let out = ensure_transcoded(
            &state.cache,
            &state.data_dir,
            &abs,
            &row.rel_path,
            row.mtime.unwrap_or(0),
            row.codec.as_deref(),
        )
        .await;
        let Some(out) = out else {
            return compat_404(&rid(&req), "transcode unavailable");
        };
        let dl = dl_from_req(&req, out);
        return match download_response(&dl, None).await {
            Ok(res) => res,
            Err(e) => colanas_http::response::error_response(&e, &rid(&req)),
        };
    }
    let dl = dl_from_req(&req, row.rel_path.clone());
    match download_response(&dl, None).await {
        Ok(res) => res,
        Err(e) => colanas_http::response::error_response(&e, &rid(&req)),
    }
}

// ---------------------------------------------------------------- 注册

pub(super) fn register_metas(state: &KernelState) {
    let m = |method: &str, path: &str, meta: RouteMeta| state.register_meta(method, path, meta);
    let r = || hidden_meta("music:read");
    let w = || hidden_meta("music:write");
    m("POST", "/api/v1/music/compat/playlist/list", r());
    m("POST", "/api/v1/music/compat/playlist/create", w());
    m("POST", "/api/v1/music/compat/playlist/update", w());
    m("POST", "/api/v1/music/compat/playlist/delete", w());
    m("POST", "/api/v1/music/compat/playlist/index/add", w());
    m("POST", "/api/v1/music/compat/playlist/index/remove", w());
    m("POST", "/api/v1/music/compat/collection/list", r());
    m("POST", "/api/v1/music/compat/collection/get", r());
    m("POST", "/api/v1/music/compat/collection/create", w());
    m("POST", "/api/v1/music/compat/collection/update", w());
    m("POST", "/api/v1/music/compat/collection/delete", w());
    m("POST", "/api/v1/music/compat/favorite/batch", w());
    m("POST", "/api/v1/music/compat/history/refresh", w());
    m("POST", "/api/v1/music/compat/lyric/search", r());
    m("POST", "/api/v1/music/compat/lyric/set", w());
    m("POST", "/api/v1/music/compat/source/list", r());
    m("POST", "/api/v1/music/compat/source/add", w());
    m("POST", "/api/v1/music/compat/source/update", w());
    m("POST", "/api/v1/music/compat/source/delete", w());
    m("POST", "/api/v1/music/compat/source/scan", w());
    m("POST", "/api/v1/music/compat/source/relocate", w());
    m("GET", "/api/v1/music/compat/cover", r());
    m("GET", "/api/v1/music/compat/stream", r());
}

pub fn routes(state: &Arc<KernelState>) -> axum::Router<Arc<KernelState>> {
    register_metas(state);
    use axum::routing::{get, post};
    axum::Router::new()
        .route("/api/v1/music/compat/playlist/list", post(playlist_list))
        .route(
            "/api/v1/music/compat/playlist/create",
            post(playlist_create),
        )
        .route(
            "/api/v1/music/compat/playlist/update",
            post(playlist_update),
        )
        .route(
            "/api/v1/music/compat/playlist/delete",
            post(playlist_delete),
        )
        .route(
            "/api/v1/music/compat/playlist/index/add",
            post(playlist_index_add),
        )
        .route(
            "/api/v1/music/compat/playlist/index/remove",
            post(playlist_index_remove),
        )
        .route(
            "/api/v1/music/compat/collection/list",
            post(collection_list),
        )
        .route("/api/v1/music/compat/collection/get", post(collection_get))
        .route(
            "/api/v1/music/compat/collection/create",
            post(collection_create),
        )
        .route(
            "/api/v1/music/compat/collection/update",
            post(collection_update),
        )
        .route(
            "/api/v1/music/compat/collection/delete",
            post(collection_delete),
        )
        .route("/api/v1/music/compat/favorite/batch", post(favorite_batch))
        .route(
            "/api/v1/music/compat/history/refresh",
            post(history_refresh),
        )
        .route("/api/v1/music/compat/lyric/search", post(lyric_search))
        .route("/api/v1/music/compat/lyric/set", post(lyric_set))
        .route("/api/v1/music/compat/source/list", post(source_list))
        .route("/api/v1/music/compat/source/add", post(source_add))
        .route("/api/v1/music/compat/source/update", post(source_update))
        .route("/api/v1/music/compat/source/delete", post(source_delete))
        .route("/api/v1/music/compat/source/scan", post(source_scan))
        .route(
            "/api/v1/music/compat/source/relocate",
            post(source_relocate),
        )
        .route("/api/v1/music/compat/cover", get(compat_cover))
        .route("/api/v1/music/compat/stream", get(compat_stream))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirname_and_stem() {
        assert_eq!(node_dirname("a/b/c.mp3"), "a/b");
        assert_eq!(node_dirname("c.mp3"), ".");
        assert_eq!(node_stem("a/b/c.mp3"), "c");
        assert_eq!(node_stem("a/b/.hidden"), ".hidden");
        assert_eq!(node_stem("a/b/x.tar.gz"), "x.tar");
    }

    #[test]
    fn flag_semantics() {
        assert_eq!(flag_of(None), None);
        assert_eq!(flag_of(Some(&Value::Null)), None);
        assert_eq!(flag_of(Some(&json!(""))), None);
        assert_eq!(flag_of(Some(&json!("abc"))), None);
        assert_eq!(flag_of(Some(&json!(0))), Some(0));
        assert_eq!(flag_of(Some(&json!(1))), Some(1));
        assert_eq!(flag_of(Some(&json!("2"))), Some(1));
        assert_eq!(flag_of(Some(&Value::Bool(false))), Some(0));
    }

    #[test]
    fn sha1_prefix_stable() {
        let h = sha1_hex32("a/b.flac:123:320");
        assert_eq!(h.len(), 32);
        assert_eq!(h, sha1_hex32("a/b.flac:123:320"));
        assert_ne!(h, sha1_hex32("a/b.flac:124:320"));
    }

    #[test]
    fn json_paths_parse() {
        let rt = |raw: &str| {
            let src = if raw.is_empty() { "[]" } else { raw };
            match serde_json::from_str::<Value>(src) {
                Ok(Value::Array(items)) => items.len(),
                _ => 0,
            }
        };
        assert_eq!(rt("[\"a\",\"b\"]"), 2);
        assert_eq!(rt(""), 0);
        assert_eq!(rt("oops"), 0);
    }
}

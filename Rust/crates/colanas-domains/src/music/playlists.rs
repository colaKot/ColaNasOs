//! 音乐域 OpenAPI 路由（二）：歌单 / 自动歌单 / 合集。
//! 迁移自 `src/modules/music/routes/{playlists,auto-playlists,collections}.ts`。

use std::collections::HashSet;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use colanas_core::json_util::js_string;
use colanas_http::meta::RouteMeta;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::json_ok;
use colanas_http::state::KernelState;
use rusqlite::params;
use rusqlite::types::Value as SqlValue;
use serde_json::{Value, json};

use super::routes::{bad_request, internal, load_playlist, not_found};
use super::util::{PlaylistRow, TrackRow, string_array, to_playlist, to_track};
use crate::video::util::{new_id, now_secs};
use crate::video::{limit_of, uid_of};

// ---------------------------------------------------------------- 歌单

async fn playlist_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = uid_of(&req);
    let res = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select p.id, p.name, p.owner_id, p.created_at, \
                   (select count(*) from music_playlist_items i where i.playlist_id = p.id) as tracks, \
                   (select t.id from music_playlist_items i \
                      join music_tracks t on t.id = i.track_id \
                     where i.playlist_id = p.id and t.has_cover = 1 \
                     order by i.position limit 1) as cover_track_id \
                   from music_playlists p \
                  where p.owner_id = ?1 order by p.created_at desc, p.id limit 200",
            )?;
            let mut rows = stmt.query(params![owner])?;
            let mut out: Vec<PlaylistRow> = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(PlaylistRow::from_row(r)?);
            }
            Ok(out)
        })
        .await;
    match res {
        Ok(rows) => {
            let items: Vec<Value> = rows.iter().map(to_playlist).collect();
            json_ok(json!({ "items": items }))
        }
        Err(e) => internal(&rid, e),
    }
}

async fn playlist_create(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = colanas_http::body_json(&req);
    let name = super::routes::body_str(&body, "name").trim().to_string();
    if name.is_empty() {
        return bad_request(&rid, "name required");
    }
    let owner = uid_of(&req);
    let now = now_secs();
    let id = new_id();
    let track_ids: Vec<String> = string_array(body.get("trackIds"))
        .into_iter()
        .take(500)
        .collect();
    let (id2, name2, owner2) = (id.clone(), name.clone(), owner.clone());
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into music_playlists (id, name, owner_id, created_at, updated_at) \
                 values (?1, ?2, ?3, ?4, ?4)",
                params![id2, name2, owner2, now],
            )?;
            for (i, track_id) in track_ids.iter().enumerate() {
                tx.execute(
                    "insert or ignore into music_playlist_items (playlist_id, track_id, position, added_at) \
                     values (?1, ?2, ?3, ?4)",
                    params![id2, track_id, (i + 1) as i64, now],
                )?;
            }
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return internal(&rid, e);
    }
    match load_playlist(&state, &id, &owner).await {
        Some(p) => json_ok(to_playlist(&p)),
        None => json_ok(json!({
            "id": id,
            "name": name,
            "tracks": 0,
            "coverTrackId": Value::Null,
            "createdAt": now,
        })),
    }
}

async fn playlist_items(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let owner = uid_of(&req);
    let playlist_id = super::routes::query_str_val(&q, "playlistId");
    let playlist = if playlist_id.is_empty() {
        None
    } else {
        load_playlist(&state, &playlist_id, &owner).await
    };
    let Some(playlist) = playlist else {
        return not_found(&rid, "playlist not found");
    };
    let limit = limit_of(q.get("limit"), 200.0, 500.0);
    let pid = playlist.id.clone();
    let res = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select t.* from music_playlist_items i \
                   join music_tracks t on t.id = i.track_id \
                  where i.playlist_id = ?1 order by i.position, t.id limit ?2",
            )?;
            let mut rows = stmt.query(params![pid, limit])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(TrackRow::from_row(r)?);
            }
            Ok(out)
        })
        .await;
    match res {
        Ok(rows) => {
            let items: Vec<Value> = rows.iter().map(to_track).collect();
            json_ok(json!({ "items": items, "nextCursor": Value::Null }))
        }
        Err(e) => internal(&rid, e),
    }
}

fn dedupe_cap(v: Vec<String>, cap: usize) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    for x in v.into_iter().take(cap) {
        if seen.insert(x.clone()) {
            out.push(x);
        }
    }
    out
}

fn placeholders(n: usize) -> String {
    (0..n).map(|_| "?").collect::<Vec<_>>().join(", ")
}

async fn playlist_add(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = colanas_http::body_json(&req);
    let owner = uid_of(&req);
    let playlist_id = super::routes::body_str(&body, "playlistId");
    let playlist = if playlist_id.is_empty() {
        None
    } else {
        load_playlist(&state, &playlist_id, &owner).await
    };
    let Some(playlist) = playlist else {
        return not_found(&rid, "playlist not found");
    };
    let now = now_secs();
    let want = dedupe_cap(string_array(body.get("trackIds")), 500);
    let pid = playlist.id.clone();
    let res = state
        .db
        .write(move |tx| {
            let mut existing: HashSet<String> = HashSet::new();
            if !want.is_empty() {
                let sql = format!(
                    "select track_id from music_playlist_items where playlist_id = ? and track_id in ({})",
                    placeholders(want.len())
                );
                let mut vals: Vec<SqlValue> = vec![SqlValue::Text(pid.clone())];
                for id in &want {
                    vals.push(SqlValue::Text(id.clone()));
                }
                let mut stmt = tx.prepare(&sql)?;
                let mut rows = stmt.query(rusqlite::params_from_iter(vals.iter()))?;
                while let Some(r) = rows.next()? {
                    if let Some(t) = crate::video::util::opt_str(r, "track_id")? {
                        existing.insert(t);
                    }
                }
                drop(rows);
                drop(stmt);
            }
            let fresh: Vec<&String> = want.iter().filter(|id| !existing.contains(*id)).collect();
            if !fresh.is_empty() {
                let max_pos: i64 = tx
                    .query_row(
                        "select coalesce(max(position), 0) from music_playlist_items where playlist_id = ?1",
                        params![pid],
                        |r| r.get(0),
                    )
                    .unwrap_or(0);
                let mut sql = String::from(
                    "insert into music_playlist_items (playlist_id, track_id, position, added_at) values ",
                );
                for i in 0..fresh.len() {
                    if i > 0 {
                        sql.push_str(", ");
                    }
                    sql.push_str("(?, ?, ?, ?)");
                }
                let mut vals: Vec<SqlValue> = Vec::with_capacity(fresh.len() * 4);
                for (i, tid) in fresh.iter().enumerate() {
                    vals.push(SqlValue::Text(pid.clone()));
                    vals.push(SqlValue::Text((*tid).clone()));
                    vals.push(SqlValue::Integer(max_pos + i as i64 + 1));
                    vals.push(SqlValue::Integer(now));
                }
                tx.execute(&sql, rusqlite::params_from_iter(vals.iter()))?;
            }
            tx.execute(
                "update music_playlists set updated_at = ?1 where id = ?2",
                params![now, pid],
            )?;
            Ok(())
        })
        .await;
    match res {
        Ok(()) => json_ok(json!({ "ok": true })),
        Err(e) => internal(&rid, e),
    }
}

async fn playlist_remove(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = colanas_http::body_json(&req);
    let owner = uid_of(&req);
    let playlist_id = super::routes::body_str(&body, "playlistId");
    let playlist = if playlist_id.is_empty() {
        None
    } else {
        load_playlist(&state, &playlist_id, &owner).await
    };
    let Some(playlist) = playlist else {
        return not_found(&rid, "playlist not found");
    };
    let now = now_secs();
    let ids = dedupe_cap(string_array(body.get("trackIds")), 500);
    let pid = playlist.id.clone();
    let res = state
        .db
        .write(move |tx| {
            if !ids.is_empty() {
                let sql = format!(
                    "delete from music_playlist_items where playlist_id = ? and track_id in ({})",
                    placeholders(ids.len())
                );
                let mut vals: Vec<SqlValue> = vec![SqlValue::Text(pid.clone())];
                for id in &ids {
                    vals.push(SqlValue::Text(id.clone()));
                }
                tx.execute(&sql, rusqlite::params_from_iter(vals.iter()))?;
            }
            tx.execute(
                "update music_playlists set updated_at = ?1 where id = ?2",
                params![now, pid],
            )?;
            Ok(())
        })
        .await;
    match res {
        Ok(()) => json_ok(json!({ "ok": true })),
        Err(e) => internal(&rid, e),
    }
}

async fn playlist_rename(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = colanas_http::body_json(&req);
    let name = super::routes::body_str(&body, "name").trim().to_string();
    if name.is_empty() {
        return bad_request(&rid, "name required");
    }
    let owner = uid_of(&req);
    let playlist_id = super::routes::body_str(&body, "playlistId");
    let playlist = if playlist_id.is_empty() {
        None
    } else {
        load_playlist(&state, &playlist_id, &owner).await
    };
    let Some(playlist) = playlist else {
        return not_found(&rid, "playlist not found");
    };
    let now = now_secs();
    let pid = playlist.id.clone();
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "update music_playlists set name = ?1, updated_at = ?2 where id = ?3",
                params![name, now, pid],
            )?;
            Ok(())
        })
        .await;
    match res {
        Ok(()) => json_ok(json!({ "ok": true })),
        Err(e) => internal(&rid, e),
    }
}

async fn playlist_delete(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = colanas_http::body_json(&req);
    let owner = uid_of(&req);
    let playlist_id = super::routes::body_str(&body, "playlistId");
    let playlist = if playlist_id.is_empty() {
        None
    } else {
        load_playlist(&state, &playlist_id, &owner).await
    };
    let Some(playlist) = playlist else {
        return not_found(&rid, "playlist not found");
    };
    let pid = playlist.id.clone();
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "delete from music_playlist_items where playlist_id = ?1",
                params![pid],
            )?;
            tx.execute("delete from music_playlists where id = ?1", params![pid])?;
            Ok(())
        })
        .await;
    match res {
        Ok(()) => json_ok(json!({ "ok": true })),
        Err(e) => internal(&rid, e),
    }
}

// ---------------------------------------------------------------- 自动歌单

const KINDS: &[&str] = &[
    "recent_added",
    "recently_played",
    "most_played",
    "never_played",
];

fn is_kind(v: &str) -> bool {
    KINDS.contains(&v)
}

async fn tracks_for(
    state: &Arc<KernelState>,
    kind: &str,
    owner: &str,
    limit: i64,
) -> Result<Vec<TrackRow>, colanas_db::DbError> {
    let kind = kind.to_string();
    let owner = owner.to_string();
    state
        .db
        .read(move |conn| {
            let (sql, mut vals): (&str, Vec<SqlValue>) = match kind.as_str() {
                "recent_added" => (
                    "select * from music_tracks order by created_at desc, id desc limit ?",
                    Vec::new(),
                ),
                "recently_played" => (
                    "select t.* from music_tracks t \
                       join (select item_id, max(played_at) as last from music_plays \
                              where owner_id = ? group by item_id) p on p.item_id = t.id \
                      order by p.last desc, t.id desc limit ?",
                    vec![SqlValue::Text(owner.clone())],
                ),
                "most_played" => (
                    "select t.* from music_tracks t join music_plays p on p.item_id = t.id \
                      where p.owner_id = ? group by t.id \
                      order by count(*) desc, max(p.played_at) desc, t.id asc limit ?",
                    vec![SqlValue::Text(owner.clone())],
                ),
                _ => (
                    "select t.* from music_tracks t \
                      where not exists (select 1 from music_plays p \
                                         where p.owner_id = ? and p.item_id = t.id) \
                      order by t.created_at desc, t.id desc limit ?",
                    vec![SqlValue::Text(owner.clone())],
                ),
            };
            vals.push(SqlValue::Integer(limit));
            let mut stmt = conn.prepare(sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(vals.iter()))?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(TrackRow::from_row(r)?);
            }
            Ok(out)
        })
        .await
}

async fn count_for(state: &Arc<KernelState>, kind: &str, owner: &str) -> i64 {
    let kind = kind.to_string();
    let owner = owner.to_string();
    state
        .db
        .read(move |conn| {
            let n: i64 = match kind.as_str() {
                "recent_added" => conn
                    .query_row("select count(*) from music_tracks", [], |r| r.get(0))
                    .unwrap_or(0),
                "recently_played" | "most_played" => conn
                    .query_row(
                        "select count(distinct item_id) from music_plays where owner_id = ?1",
                        params![owner],
                        |r| r.get(0),
                    )
                    .unwrap_or(0),
                _ => conn
                    .query_row(
                        "select count(*) from music_tracks t \
                          where not exists (select 1 from music_plays p \
                                             where p.owner_id = ?1 and p.item_id = t.id)",
                        params![owner],
                        |r| r.get(0),
                    )
                    .unwrap_or(0),
            };
            Ok(n)
        })
        .await
        .unwrap_or(0)
}

async fn auto_playlists(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let owner = uid_of(&req);
    let mut items: Vec<Value> = Vec::new();
    for kind in KINDS {
        let rows = tracks_for(&state, kind, &owner, 4)
            .await
            .unwrap_or_default();
        let count = count_for(&state, kind, &owner).await;
        let cover = rows
            .iter()
            .find(|r| r.has_cover == 1)
            .map(|r| json!(r.id))
            .unwrap_or(Value::Null);
        items.push(json!({
            "kind": kind,
            "count": count,
            "coverTrackId": cover,
        }));
    }
    json_ok(json!({ "items": items }))
}

async fn auto_playlist(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let kind = super::routes::query_str_val(&q, "kind");
    if !is_kind(&kind) {
        return bad_request(&rid, "unknown kind");
    }
    let owner = uid_of(&req);
    let limit = limit_of(q.get("limit"), 50.0, 200.0);
    match tracks_for(&state, &kind, &owner, limit).await {
        Ok(rows) => {
            let items: Vec<Value> = rows.iter().map(to_track).collect();
            json_ok(json!({ "items": items }))
        }
        Err(e) => internal(&rid, e),
    }
}

// ---------------------------------------------------------------- 合集

#[derive(Debug, Clone, Default)]
struct CollectionRow {
    id: String,
    name: String,
    paths: String,
    created_at: i64,
    updated_at: i64,
}

impl CollectionRow {
    fn from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(CollectionRow {
            id: crate::video::util::opt_str(r, "id")?.unwrap_or_default(),
            name: crate::video::util::opt_str(r, "name")?.unwrap_or_default(),
            paths: crate::video::util::opt_str(r, "paths")?.unwrap_or_default(),
            created_at: crate::video::util::opt_i64(r, "created_at")?.unwrap_or(0),
            updated_at: crate::video::util::opt_i64(r, "updated_at")?.unwrap_or(0),
        })
    }
}

fn parse_paths(raw: &str) -> Vec<String> {
    let src = if raw.is_empty() { "[]" } else { raw };
    match serde_json::from_str::<Value>(src) {
        Ok(Value::Array(items)) => items.iter().map(|x| js_string(Some(x))).collect(),
        _ => Vec::new(),
    }
}

/// `collections.ts#likeOf`：目录前缀匹配
fn like_of(p: &str) -> String {
    let trimmed = p.trim_end_matches(['\\', '/']).replace('\\', "/");
    format!("{trimmed}/%")
}

/// `a like x or b like y …`；空数组时给个恒假条件
fn any_like(col: &str, likes: &[String]) -> (String, Vec<SqlValue>) {
    let mut sql = String::from("1 = 0");
    let mut vals: Vec<SqlValue> = Vec::new();
    for l in likes {
        sql.push_str(&format!(" or {col} like ?"));
        vals.push(SqlValue::Text(l.clone()));
    }
    (sql, vals)
}

async fn decorate(state: &Arc<KernelState>, rows: Vec<CollectionRow>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for r in rows {
        let paths = parse_paths(&r.paths);
        let likes: Vec<String> = paths.iter().map(|p| like_of(p)).collect();
        let (tracks, cover): (i64, Option<String>) = if likes.is_empty() {
            (0, None)
        } else {
            let (cond, cond_vals) = any_like("t.rel_path", &likes);
            let (inner, inner_vals) = any_like("t2.rel_path", &likes);
            let sql = format!(
                "select count(*) as n, \
                        (select t2.id from music_tracks t2 \
                          where ({inner}) and t2.has_cover = 1 \
                          order by t2.created_at desc limit 1) as cover \
                   from music_tracks t where {cond}"
            );
            let mut vals: Vec<SqlValue> = inner_vals;
            vals.extend(cond_vals);
            state
                .db
                .read(move |conn| {
                    let mut stmt = conn.prepare(&sql)?;
                    let mut rows = stmt.query(rusqlite::params_from_iter(vals.iter()))?;
                    match rows.next()? {
                        Some(row) => {
                            let n = crate::video::util::opt_i64(row, "n")?.unwrap_or(0);
                            let c = crate::video::util::opt_str(row, "cover")?;
                            Ok((n, c))
                        }
                        None => Ok((0, None)),
                    }
                })
                .await
                .unwrap_or((0, None))
        };
        out.push(json!({
            "id": r.id,
            "name": r.name,
            "paths": paths,
            "tracks": tracks,
            "coverTrackId": match cover { Some(c) if !c.is_empty() => json!(c), _ => Value::Null },
            "createdAt": r.created_at,
            "updatedAt": r.updated_at,
        }));
    }
    out
}

async fn fetch_collection(
    state: &Arc<KernelState>,
    id: &str,
    owner: &str,
) -> Option<CollectionRow> {
    let id = id.to_string();
    let owner = owner.to_string();
    state
        .db
        .read(move |conn| {
            let mut stmt =
                conn.prepare("select * from music_collections where id = ?1 and owner_id = ?2")?;
            let mut rows = stmt.query(params![id, owner])?;
            match rows.next()? {
                Some(r) => Ok(Some(CollectionRow::from_row(r)?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten()
}

async fn collections_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = uid_of(&req);
    let res = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select * from music_collections where owner_id = ?1 \
                  order by created_at desc, id limit 200",
            )?;
            let mut rows = stmt.query(params![owner])?;
            let mut out: Vec<CollectionRow> = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(CollectionRow::from_row(r)?);
            }
            Ok(out)
        })
        .await;
    match res {
        Ok(rows) => {
            let items = decorate(&state, rows).await;
            json_ok(json!({ "items": items }))
        }
        Err(e) => internal(&rid, e),
    }
}

async fn collections_create(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = colanas_http::body_json(&req);
    let name = super::routes::body_str(&body, "name").trim().to_string();
    if name.is_empty() {
        return bad_request(&rid, "name required");
    }
    let paths: Vec<String> = string_array(body.get("paths"))
        .into_iter()
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    if paths.is_empty() {
        return bad_request(&rid, "paths required");
    }
    let owner = uid_of(&req);
    let now = now_secs();
    let id = new_id();
    let paths_json = serde_json::to_string(&paths).unwrap_or_else(|_| "[]".to_string());
    let (id2, owner2, name2, paths2) =
        (id.clone(), owner.clone(), name.clone(), paths_json.clone());
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into music_collections (id, owner_id, name, paths, created_at, updated_at) \
                 values (?1, ?2, ?3, ?4, ?5, ?5)",
                params![id2, owner2, name2, paths2, now],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return internal(&rid, e);
    }
    json_ok(json!({
        "id": id,
        "name": name,
        "paths": paths,
        "tracks": 0,
        "coverTrackId": Value::Null,
        "createdAt": now,
        "updatedAt": now,
    }))
}

async fn collections_update(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = colanas_http::body_json(&req);
    let owner = uid_of(&req);
    let id = super::routes::body_str(&body, "id");
    let Some(row) = fetch_collection(&state, &id, &owner).await else {
        return not_found(&rid, "collection not found");
    };
    let name = match body.get("name") {
        Some(Value::String(s)) => {
            let t = s.trim().to_string();
            if t.is_empty() { row.name.clone() } else { t }
        }
        Some(v) if !v.is_null() => {
            let t = js_string(Some(v)).trim().to_string();
            if t.is_empty() { row.name.clone() } else { t }
        }
        _ => row.name.clone(),
    };
    let paths: Vec<String> = match body.get("paths") {
        Some(Value::Array(_)) => string_array(body.get("paths"))
            .into_iter()
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect(),
        _ => parse_paths(&row.paths),
    };
    if paths.is_empty() {
        return bad_request(&rid, "paths required");
    }
    let now = now_secs();
    let paths_json = serde_json::to_string(&paths).unwrap_or_else(|_| "[]".to_string());
    let (rid_id, name2, paths2) = (row.id.clone(), name.clone(), paths_json.clone());
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "update music_collections set name = ?1, paths = ?2, updated_at = ?3 where id = ?4",
                params![name2, paths2, now, rid_id],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return internal(&rid, e);
    }
    let updated = CollectionRow {
        name,
        paths: paths_json,
        updated_at: now,
        ..row
    };
    let items = decorate(&state, vec![updated]).await;
    json_ok(items.into_iter().next().unwrap_or(Value::Null))
}

async fn collections_remove(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = colanas_http::body_json(&req);
    let id = super::routes::body_str(&body, "id");
    let owner = uid_of(&req);
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "delete from music_collections where id = ?1 and owner_id = ?2",
                params![id, owner],
            )?;
            Ok(())
        })
        .await;
    match res {
        Ok(()) => json_ok(json!({ "ok": true })),
        Err(e) => internal(&rid, e),
    }
}

async fn collections_items(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let owner = uid_of(&req);
    let id = super::routes::query_str_val(&q, "id");
    let Some(row) = fetch_collection(&state, &id, &owner).await else {
        return not_found(&rid, "collection not found");
    };
    let likes: Vec<String> = parse_paths(&row.paths).iter().map(|p| like_of(p)).collect();
    if likes.is_empty() {
        return json_ok(json!({ "items": [], "nextCursor": Value::Null }));
    }
    let limit = limit_of(q.get("limit"), 200.0, 500.0);
    let (cond, mut vals) = any_like("rel_path", &likes);
    vals.push(SqlValue::Integer(limit));
    let sql = format!(
        "select * from music_tracks where {cond} \
          order by coalesce(album, ''), coalesce(track_no, 0), title limit ?"
    );
    let res = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(vals.iter()))?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(TrackRow::from_row(r)?);
            }
            Ok(out)
        })
        .await;
    match res {
        Ok(rows) => {
            let items: Vec<Value> = rows.iter().map(to_track).collect();
            json_ok(json!({ "items": items, "nextCursor": Value::Null }))
        }
        Err(e) => internal(&rid, e),
    }
}

// ---------------------------------------------------------------- 注册

const E_400: &[u16] = &[400];
const E_404: &[u16] = &[404];

fn register_metas(state: &KernelState) {
    let m = |method: &str, path: &str, meta: RouteMeta| state.register_meta(method, path, meta);
    m(
        "GET",
        "/api/v1/music/playlists",
        RouteMeta::new("music:read"),
    );
    m(
        "POST",
        "/api/v1/music/playlists",
        RouteMeta::new("music:write")
            .schema("music.playlist_create")
            .error_schemas(E_400),
    );
    m(
        "GET",
        "/api/v1/music/playlists/items",
        RouteMeta::new("music:read")
            .schema("music.playlist_items_query")
            .error_schemas(E_404),
    );
    m(
        "POST",
        "/api/v1/music/playlists/add",
        RouteMeta::new("music:write")
            .schema("music.playlist_members")
            .error_schemas(E_404),
    );
    m(
        "POST",
        "/api/v1/music/playlists/remove",
        RouteMeta::new("music:write")
            .schema("music.playlist_members")
            .error_schemas(E_404),
    );
    m(
        "POST",
        "/api/v1/music/playlists/rename",
        RouteMeta::new("music:write")
            .schema("music.playlist_rename")
            .error_schemas(E_404),
    );
    m(
        "POST",
        "/api/v1/music/playlists/delete",
        RouteMeta::new("music:write")
            .schema("music.playlist_delete")
            .error_schemas(E_404),
    );
    m(
        "GET",
        "/api/v1/music/auto-playlists",
        RouteMeta::new("music:read"),
    );
    m(
        "GET",
        "/api/v1/music/auto-playlist",
        RouteMeta::new("music:read")
            .schema("music.auto_playlist_query")
            .error_schemas(E_400),
    );
    m(
        "GET",
        "/api/v1/music/collections",
        RouteMeta::new("music:read"),
    );
    m(
        "POST",
        "/api/v1/music/collections",
        RouteMeta::new("music:write")
            .schema("music.collection_create")
            .error_schemas(E_400),
    );
    m(
        "POST",
        "/api/v1/music/collections/update",
        RouteMeta::new("music:write")
            .schema("music.collection_update")
            .error_schemas(E_404),
    );
    m(
        "POST",
        "/api/v1/music/collections/remove",
        RouteMeta::new("music:write").schema("music.library_remove"),
    );
    m(
        "GET",
        "/api/v1/music/collections/items",
        RouteMeta::new("music:read")
            .schema("music.collection_items_query")
            .error_schemas(E_404),
    );
}

pub fn routes(state: &Arc<KernelState>) -> axum::Router<Arc<KernelState>> {
    register_metas(state);
    use axum::routing::{get, post};
    axum::Router::new()
        .route(
            "/api/v1/music/playlists",
            get(playlist_list).post(playlist_create),
        )
        .route("/api/v1/music/playlists/items", get(playlist_items))
        .route("/api/v1/music/playlists/add", post(playlist_add))
        .route("/api/v1/music/playlists/remove", post(playlist_remove))
        .route("/api/v1/music/playlists/rename", post(playlist_rename))
        .route("/api/v1/music/playlists/delete", post(playlist_delete))
        .route("/api/v1/music/auto-playlists", get(auto_playlists))
        .route("/api/v1/music/auto-playlist", get(auto_playlist))
        .route(
            "/api/v1/music/collections",
            get(collections_list).post(collections_create),
        )
        .route("/api/v1/music/collections/update", post(collections_update))
        .route("/api/v1/music/collections/remove", post(collections_remove))
        .route("/api/v1/music/collections/items", get(collections_items))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedupe_keeps_order_and_caps() {
        let v = vec!["a".to_string(), "b".into(), "a".into(), "c".into()];
        assert_eq!(dedupe_cap(v, 2), vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn like_of_normalizes_slashes() {
        assert_eq!(like_of("国语怀旧/"), "国语怀旧/%");
        assert_eq!(like_of("G:\\music\\专辑\\"), "G:/music/专辑/%");
    }

    #[test]
    fn parse_paths_tolerates_bad_json() {
        assert_eq!(
            parse_paths("[\"a\",1]"),
            vec!["a".to_string(), "1".to_string()]
        );
        assert!(parse_paths("not json").is_empty());
        assert!(parse_paths("").is_empty());
        assert!(parse_paths("{}").is_empty());
    }

    #[test]
    fn any_like_empty_is_false() {
        let (sql, vals) = any_like("rel_path", &[]);
        assert_eq!(sql, "1 = 0");
        assert!(vals.is_empty());
        let (sql, vals) = any_like("rel_path", &["a/%".to_string()]);
        assert_eq!(sql, "1 = 0 or rel_path like ?");
        assert_eq!(vals.len(), 1);
    }
}

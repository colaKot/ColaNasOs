//! 音乐域 OpenAPI 路由（一）：来源（库）CRUD / 扫描 / 缓存 / 列表聚合 / 文件夹 /
//! 歌词 / 封面 / 播放 / 收藏 / 历史。迁移自 `src/modules/music/routes/*.ts` 与 `state.ts`。

use std::path::Path as StdPath;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use colanas_core::auth::sign_token;
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::{js_number, js_string};
use colanas_http::meta::RouteMeta;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use rusqlite::params;
use rusqlite::types::Value as SqlValue;
use serde_json::{Map, Value, json};
use sha1::{Digest, Sha1};

use super::audio_stream::stream_wav;
use super::ffmpeg::write_cover;
use super::lyrics::read_lyrics;
use super::net::encode_uri_component;
use super::scan::{self, MusicLibraryRow};
use super::search::music_search_where;
use super::transcode::{ensure_transcoded, needs_audio_transcode, transcode_cache_dir};
use super::util::{
    SortKey, TrackRow, decode_legacy_cursor, decode_sort_cursor, encode_sort_cursor, to_track,
};
use crate::files::download::{DownloadReq, download_response};
use crate::files::fs_root::{
    absolute_input, files_root, is_absolute_input, register_extra_root, resolve_any_path,
    resolve_in_root,
};
use crate::files::visibility::{path_visible, visibility_of};
use crate::video::sources::path_where;
use crate::video::util::{new_id, now_secs};
use crate::video::{limit_of, payload_of, query_str};
// ---------------------------------------------------------------- 公共辅助

pub(super) fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

pub(super) fn not_found(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::NotFound, msg), rid)
}

pub(super) fn bad_request(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::BadRequest, msg), rid)
}

pub(super) fn forbidden(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::Forbidden, msg), rid)
}

pub(super) fn conflict(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::Conflict, msg), rid)
}

pub(super) fn header_string(req: &Request, name: &str) -> Option<String> {
    req.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
}

pub(super) fn body_str(body: &Value, key: &str) -> String {
    js_string(body.get(key))
}

/// 查询串取值（字符串化，缺省为空串）
pub(super) fn query_str_val(q: &Map<String, Value>, key: &str) -> String {
    query_str(q, key)
}

/// JS `String(n)`（整数值不带小数点）
fn num_to_js_string(n: f64) -> String {
    if n.is_finite() && n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

pub(super) async fn load_track(state: &Arc<KernelState>, id: &str) -> Option<TrackRow> {
    let id = id.to_string();
    state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare("select * from music_tracks where id = ?1")?;
            let mut rows = stmt.query(params![id])?;
            match rows.next()? {
                Some(r) => Ok(Some(TrackRow::from_row(r)?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten()
}

pub(super) async fn load_playlist(
    state: &Arc<KernelState>,
    id: &str,
    owner: &str,
) -> Option<super::util::PlaylistRow> {
    let id = id.to_string();
    let owner = owner.to_string();
    state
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
                  where p.id = ?1 and p.owner_id = ?2",
            )?;
            let mut rows = stmt.query(params![id, owner])?;
            match rows.next()? {
                Some(r) => Ok(Some(super::util::PlaylistRow::from_row(r)?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten()
}

fn posix_rel(root: &str, abs: &str) -> String {
    let r = StdPath::new(root);
    let a = StdPath::new(abs);
    match a.strip_prefix(r) {
        Ok(p) => p.to_string_lossy().replace('\\', "/"),
        Err(_) => abs.replace('\\', "/"),
    }
}

// ---------------------------------------------------------------- 来源（音乐库）

async fn library_create(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = colanas_http::body_json(&req);
    let name = body_str(&body, "name").trim().to_string();
    let raw = body_str(&body, "path").trim().to_string();
    if name.is_empty() || raw.is_empty() {
        return bad_request(&rid, "name and path required");
    }
    let root = files_root();
    let absolute = is_absolute_input(Some(&raw));
    let (rel, abs) = if absolute {
        let a = absolute_input(&raw);
        let r = absolute_input(&a);
        (r, a)
    } else {
        let abs = match resolve_in_root(&root, Some(&raw)) {
            Ok(v) => v,
            Err(_) => return bad_request(&rid, "path escapes root"),
        };
        let rel = posix_rel(&root, &abs);
        (rel, abs)
    };
    if rel.is_empty() {
        return bad_request(&rid, "path must be a subdirectory");
    }
    let st = match tokio::fs::metadata(&abs).await {
        Ok(st) => st,
        Err(_) => return bad_request(&rid, "path not found"),
    };
    if !st.is_dir() {
        return bad_request(&rid, "path is not a directory");
    }
    if absolute {
        register_extra_root(&abs);
    }

    let rel_q = rel.clone();
    let existing: Option<String> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare("select id from music_libraries where root_path = ?1")?;
            let mut rows = stmt.query(params![rel_q])?;
            match rows.next()? {
                Some(r) => Ok(Some(
                    crate::video::util::opt_str(r, "id")?.unwrap_or_default(),
                )),
                None => Ok(None),
            }
        })
        .await
        .unwrap_or(None);
    if let Some(id) = existing
        && !id.is_empty()
    {
        return conflict(&rid, "library already exists");
    }

    let id = new_id();
    let now = now_secs();
    let (id2, name2, rel2) = (id.clone(), name.clone(), rel.clone());
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into music_libraries (id, name, root_path, created_at, last_scan_at, items) \
                 values (?1, ?2, ?3, ?4, null, 0)",
                params![id2, name2, rel2, now],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return internal(&rid, e);
    }
    state.lib_watch.kick("music");
    json_ok(json!({
        "id": id,
        "name": name,
        "path": rel,
        "items": 0,
        "createdAt": now,
        "lastScanAt": Value::Null,
    }))
}

async fn library_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let vis = visibility_of(&state.config, &payload_of(&req));
    let libs = scan::list_libraries(&state).await;
    let items: Vec<Value> = libs
        .into_iter()
        .filter(|r| path_visible(&vis, &r.root_path))
        .map(|r| {
            json!({
                "id": r.id,
                "name": r.name,
                "path": r.root_path,
                "items": r.items,
                "createdAt": r.created_at,
                "lastScanAt": match r.last_scan_at { Some(v) => json!(v), None => Value::Null },
            })
        })
        .collect();
    json_ok(json!({ "items": items }))
}

async fn library_remove(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = colanas_http::body_json(&req);
    let id = body_str(&body, "id");
    let Some(lib) = (if id.is_empty() {
        None
    } else {
        scan::load_library(&state, &id).await
    }) else {
        return not_found(&rid, "library not found");
    };
    let lib_id = lib.id.clone();
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "delete from music_playlist_items \
                  where track_id in (select id from music_tracks where library_id = ?1)",
                params![lib_id],
            )?;
            tx.execute(
                "delete from music_tracks where library_id = ?1",
                params![lib_id],
            )?;
            tx.execute("delete from music_libraries where id = ?1", params![lib_id])?;
            Ok(())
        })
        .await;
    match res {
        Ok(()) => {
            state.lib_watch.kick("music");
            json_ok(json!({ "ok": true }))
        }
        Err(e) => internal(&rid, e),
    }
}

async fn music_scan(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = colanas_http::body_json(&req);
    let (library_id, limit, prune) = scan::scan_input_of(&body);
    match scan::run_music_scan(&state, library_id.as_deref(), limit, prune).await {
        Some(total) => json_ok(total.to_json()),
        None => not_found(&rid, "library not found"),
    }
}

async fn music_scan_enqueue(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = colanas_http::body_json(&req);
    let library_id = body
        .get("libraryId")
        .filter(|v| !v.is_null())
        .map(|v| js_string(Some(v)))
        .filter(|s| !s.is_empty());
    let libs: Vec<MusicLibraryRow> = match library_id.as_deref() {
        Some(id) => match scan::load_library(&state, id).await {
            Some(one) => vec![one],
            None => return not_found(&rid, "library not found"),
        },
        None => scan::all_libraries(&state).await,
    };
    let mut tasks: Vec<Value> = Vec::new();
    for lib in libs {
        let mut payload = match &body {
            Value::Object(m) => m.clone(),
            _ => Map::new(),
        };
        payload.insert("libraryId".into(), json!(lib.id));
        let payload_v = Value::Object(payload);
        match state
            .queue
            .enqueue_if_idle("music.scan", &payload_v, None, Some(1))
            .await
        {
            Ok((task_id, reused)) => tasks.push(json!({
                "libraryId": lib.id,
                "taskId": task_id,
                "reused": reused,
            })),
            Err(e) => return internal(&rid, e),
        }
    }
    json_ok(json!({ "tasks": tasks }))
}

async fn music_cache_stats(State(state): State<Arc<KernelState>>) -> Response {
    let dir = transcode_cache_dir(&state.data_dir);
    let mut files = 0i64;
    let mut bytes = 0i64;
    if let Ok(mut rd) = tokio::fs::read_dir(&dir).await {
        while let Ok(Some(ent)) = rd.next_entry().await {
            if let Ok(st) = tokio::fs::metadata(ent.path()).await
                && st.is_file()
            {
                files += 1;
                bytes += st.len() as i64;
            }
        }
    }
    json_ok(json!({ "files": files, "bytes": bytes }))
}

async fn music_cache_clear(State(state): State<Arc<KernelState>>) -> Response {
    let dir = transcode_cache_dir(&state.data_dir);
    let mut removed = 0i64;
    let mut bytes = 0i64;
    if let Ok(mut rd) = tokio::fs::read_dir(&dir).await {
        while let Ok(Some(ent)) = rd.next_entry().await {
            let path = ent.path();
            if let Ok(st) = tokio::fs::metadata(&path).await
                && st.is_file()
                && tokio::fs::remove_file(&path).await.is_ok()
            {
                removed += 1;
                bytes += st.len() as i64;
            }
        }
    }
    tracing::info!(removed, bytes, "music.cache.clear");
    json_ok(json!({ "removed": removed, "bytes": bytes }))
}

// ---------------------------------------------------------------- 列表 / 聚合

struct SortCol {
    expr: &'static str,
    numeric: bool,
}

fn sort_col_of(key: &str) -> (&'static str, SortCol) {
    match key {
        "artist" => (
            "artist",
            SortCol {
                expr: "coalesce(artist, '')",
                numeric: false,
            },
        ),
        "album" => (
            "album",
            SortCol {
                expr: "coalesce(album, '')",
                numeric: false,
            },
        ),
        "created" => (
            "created",
            SortCol {
                expr: "created_at",
                numeric: true,
            },
        ),
        "duration" => (
            "duration",
            SortCol {
                expr: "coalesce(duration, 0)",
                numeric: true,
            },
        ),
        "year" => (
            "year",
            SortCol {
                expr: "coalesce(year, 0)",
                numeric: true,
            },
        ),
        _ => (
            "title",
            SortCol {
                expr: "title",
                numeric: false,
            },
        ),
    }
}

async fn music_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let cursor_raw = query_str(&q, "cursor");
    let cur: Option<(SortKey, String)> = if cursor_raw.is_empty() {
        None
    } else {
        decode_sort_cursor(Some(&cursor_raw))
            .or_else(|| decode_legacy_cursor(Some(&cursor_raw)).map(|(t, i)| (SortKey::S(t), i)))
    };
    if !cursor_raw.is_empty() && cur.is_none() {
        return bad_request(&rid, "invalid cursor");
    }
    let limit = limit_of(q.get("limit"), 60.0, 200.0);
    let (sort_key, sort) = sort_col_of(&query_str(&q, "sort"));
    let desc = query_str(&q, "order") == "desc";
    let dir = if desc { "desc" } else { "asc" };
    let cmp = if desc { "<" } else { ">" };

    let vis = visibility_of(&state.config, &payload_of(&req));
    let (vis_sql, vis_vals) = path_where(&vis, "rel_path");
    let mut wsql = format!("1 = 1 and ({vis_sql})");
    let mut p: Vec<SqlValue> = vis_vals;

    let library_id = query_str(&q, "libraryId");
    if !library_id.is_empty() {
        wsql.push_str(" and library_id = ?");
        p.push(SqlValue::Text(library_id));
    }
    for (key, col) in [
        ("artist", "artist"),
        ("album", "album"),
        ("albumArtist", "album_artist"),
        ("genre", "genre"),
    ] {
        let v = query_str(&q, key);
        if !v.is_empty() {
            wsql.push_str(&format!(" and {col} = ?"));
            p.push(SqlValue::Text(v));
        }
    }
    if let Some(v) = q.get("year") {
        let n = js_number(Some(v));
        if n.is_finite() {
            wsql.push_str(" and year = ?");
            p.push(SqlValue::Integer(n as i64));
        }
    }
    let kw = query_str(&q, "q");
    let kw = kw.trim();
    if !kw.is_empty()
        && let Some((sw, sv)) = music_search_where(
            &["title", "artist", "album", "rel_path", "search_pinyin"],
            kw,
        )
    {
        wsql.push_str(&format!(" and ({sw})"));
        p.extend(sv);
    }
    if let Some((cur_key, cur_id)) = &cur {
        let key_val = if sort.numeric {
            let n = match cur_key {
                SortKey::N(n) => *n,
                SortKey::S(s) => s.trim().parse::<f64>().unwrap_or(f64::NAN),
            };
            if n.is_finite() {
                SortKey::N(n).to_sql()
            } else {
                SqlValue::Null
            }
        } else {
            let s = match cur_key {
                SortKey::S(s) => s.clone(),
                SortKey::N(n) => num_to_js_string(*n),
            };
            SqlValue::Text(s)
        };
        wsql.push_str(&format!(
            " and ({} {} ? or ({} = ? and id > ?))",
            sort.expr, cmp, sort.expr
        ));
        p.push(key_val.clone());
        p.push(key_val);
        p.push(SqlValue::Text(cur_id.clone()));
    }

    let sql = format!(
        "select * from music_tracks where {wsql} order by {} {dir}, id asc limit ?",
        sort.expr
    );
    p.push(SqlValue::Integer(limit + 1));

    let res: Result<Vec<TrackRow>, _> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(p.iter()))?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(TrackRow::from_row(r)?);
            }
            Ok(out)
        })
        .await;
    let mut all = match res {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    let has_more = all.len() as i64 > limit;
    if has_more {
        all.truncate(limit as usize);
    }
    let next_cursor = if has_more && !all.is_empty() {
        let last = all.last().unwrap();
        let key_val: Value = match sort_key {
            "artist" => json!(last.artist.clone().unwrap_or_default()),
            "album" => json!(last.album.clone().unwrap_or_default()),
            "created" => json!(last.created_at.unwrap_or(0)),
            "duration" => json!(last.duration.unwrap_or(0)),
            "year" => json!(last.year.unwrap_or(0)),
            _ => json!(last.title),
        };
        Value::String(encode_sort_cursor(&key_val, &last.id))
    } else {
        Value::Null
    };
    let items: Vec<Value> = all.iter().map(to_track).collect();
    json_ok(json!({ "items": items, "nextCursor": next_cursor }))
}

async fn music_albums(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let limit = limit_of(q.get("limit"), 200.0, 1000.0);
    let mut wsql = String::from("album is not null and album != ''");
    let mut p: Vec<SqlValue> = Vec::new();
    let library_id = query_str(&q, "libraryId");
    if !library_id.is_empty() {
        wsql.push_str(" and library_id = ?");
        p.push(SqlValue::Text(library_id));
    }
    let kw = query_str(&q, "q");
    let kw = kw.trim();
    if !kw.is_empty()
        && let Some((sw, sv)) = music_search_where(&["album", "search_pinyin"], kw)
    {
        wsql.push_str(&format!(" and ({sw})"));
        p.extend(sv);
    }
    let order = match query_str(&q, "sort").as_str() {
        "tracks" => "count(*) desc, album asc",
        "year" => "coalesce(max(year), 0) desc, album asc",
        _ => "album asc",
    };
    let sql = format!(
        "select t.album as name, min(t.artist) as artist, min(t.album_artist) as album_artist, \
                max(t.year) as year, count(*) as tracks, sum(t.duration) as duration, \
                (select t2.id from music_tracks t2 \
                  where t2.album = t.album and t2.has_cover = 1 \
                  order by coalesce(t2.track_no, 0), t2.id limit 1) as cover_id \
           from music_tracks t where {wsql} group by t.album order by {order} limit ?"
    );
    p.push(SqlValue::Integer(limit));
    let res = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(p.iter()))?;
            let mut out: Vec<Value> = Vec::new();
            while let Some(r) = rows.next()? {
                let name: Option<String> = crate::video::util::opt_str(r, "name")?;
                let artist: Option<String> = crate::video::util::opt_str(r, "artist")?;
                let album_artist: Option<String> = crate::video::util::opt_str(r, "album_artist")?;
                let year: Option<i64> = crate::video::util::opt_i64(r, "year")?;
                let tracks: Option<i64> = crate::video::util::opt_i64(r, "tracks")?;
                let duration: Option<i64> = crate::video::util::opt_i64(r, "duration")?;
                let cover_id: Option<String> = crate::video::util::opt_str(r, "cover_id")?;
                let artist_out = match album_artist
                    .filter(|s| !s.is_empty())
                    .or_else(|| artist.filter(|s| !s.is_empty()))
                {
                    Some(s) => json!(s),
                    None => Value::Null,
                };
                out.push(json!({
                    "name": name.unwrap_or_default(),
                    "artist": artist_out,
                    "year": match year { Some(y) => json!(y), None => Value::Null },
                    "tracks": tracks.unwrap_or(0),
                    "durationMs": duration.unwrap_or(0),
                    "coverTrackId": match cover_id { Some(c) if !c.is_empty() => json!(c), _ => Value::Null },
                }));
            }
            Ok(out)
        })
        .await;
    match res {
        Ok(items) => json_ok(json!({ "items": items })),
        Err(e) => internal(&rid, e),
    }
}

async fn music_artists(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let limit = limit_of(q.get("limit"), 200.0, 1000.0);
    let mut wsql = String::from("artist is not null and artist != ''");
    let mut p: Vec<SqlValue> = Vec::new();
    let library_id = query_str(&q, "libraryId");
    if !library_id.is_empty() {
        wsql.push_str(" and library_id = ?");
        p.push(SqlValue::Text(library_id));
    }
    let kw = query_str(&q, "q");
    let kw = kw.trim();
    if !kw.is_empty()
        && let Some((sw, sv)) = music_search_where(&["artist", "search_pinyin"], kw)
    {
        wsql.push_str(&format!(" and ({sw})"));
        p.extend(sv);
    }
    let order = if query_str(&q, "sort") == "tracks" {
        "count(*) desc, artist asc"
    } else {
        "artist asc"
    };
    let sql = format!(
        "select t.artist as name, count(*) as tracks, count(distinct t.album) as albums, \
                sum(t.duration) as duration, \
                (select t2.id from music_tracks t2 where t2.artist = t.artist and t2.has_cover = 1 \
                  order by t2.id limit 1) as cover_id \
           from music_tracks t where {wsql} group by t.artist order by {order} limit ?"
    );
    p.push(SqlValue::Integer(limit));
    let res = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(p.iter()))?;
            let mut out: Vec<Value> = Vec::new();
            while let Some(r) = rows.next()? {
                let name: Option<String> = crate::video::util::opt_str(r, "name")?;
                let tracks: Option<i64> = crate::video::util::opt_i64(r, "tracks")?;
                let albums: Option<i64> = crate::video::util::opt_i64(r, "albums")?;
                let duration: Option<i64> = crate::video::util::opt_i64(r, "duration")?;
                let cover_id: Option<String> = crate::video::util::opt_str(r, "cover_id")?;
                out.push(json!({
                    "name": name.unwrap_or_default(),
                    "tracks": tracks.unwrap_or(0),
                    "albums": albums.unwrap_or(0),
                    "durationMs": duration.unwrap_or(0),
                    "coverTrackId": match cover_id { Some(c) if !c.is_empty() => json!(c), _ => Value::Null },
                }));
            }
            Ok(out)
        })
        .await;
    match res {
        Ok(items) => json_ok(json!({ "items": items })),
        Err(e) => internal(&rid, e),
    }
}

async fn music_item(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let id = query_str(&q, "id");
    let row = if id.is_empty() {
        None
    } else {
        load_track(&state, &id).await
    };
    match row {
        Some(r) => json_ok(to_track(&r)),
        None => not_found(&rid, "track not found"),
    }
}

async fn music_stats(State(state): State<Arc<KernelState>>, _req: Request) -> Response {
    let rid = String::new();
    let res = state
        .db
        .read(|conn| {
            let libs: i64 = conn
                .query_row("select count(*) from music_libraries", [], |r| r.get(0))
                .unwrap_or(0);
            let (n, total, albums, artists): (i64, Option<i64>, i64, i64) = conn
                .query_row(
                    "select count(*), sum(duration), count(distinct album), count(distinct artist) \
                       from music_tracks",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .unwrap_or((0, None, 0, 0));
            Ok((libs, n, total, albums, artists))
        })
        .await;
    match res {
        Ok((libs, n, total, albums, artists)) => json_ok(json!({
            "libraries": libs,
            "tracks": n,
            "albums": albums,
            "artists": artists,
            "durationMs": total.unwrap_or(0),
        })),
        Err(e) => internal(&rid, e),
    }
}

// ---------------------------------------------------------------- 文件夹

fn normalize_dir(raw: &str) -> String {
    raw.replace('\\', "/")
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != "." && *seg != "..")
        .collect::<Vec<_>>()
        .join("/")
}

async fn music_folders(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let library_id = query_str(&q, "libraryId").trim().to_string();
    if library_id.is_empty() {
        return bad_request(&rid, "libraryId required");
    }
    let Some(lib) = scan::load_library(&state, &library_id).await else {
        return not_found(&rid, "library not found");
    };
    let vis = visibility_of(&state.config, &payload_of(&req));
    if !path_visible(&vis, &lib.root_path) {
        return forbidden(&rid, "library not readable");
    }
    let dir = normalize_dir(&query_str(&q, "dir"));
    let root = lib.root_path.trim_matches('/').to_string();
    let base = if !root.is_empty() {
        if dir.is_empty() {
            root.clone()
        } else {
            format!("{root}/{dir}")
        }
    } else {
        dir.clone()
    };
    if base.is_empty() {
        return bad_request(&rid, "empty library root");
    }
    let like = format!("{base}/%");
    let (vis_sql, vis_vals) = path_where(&vis, "rel_path");
    let start = base.chars().count() as i64 + 2;

    let files_sql = format!(
        "select * from music_tracks \
          where library_id = ? and rel_path like ? \
            and instr(substr(rel_path, ?), '/') = 0 \
            and ({vis_sql}) \
          order by coalesce(track_no, 9999), title limit 2000"
    );
    let dirs_sql = format!(
        "select substr(rest, 1, instr(rest, '/') - 1) as seg, count(*) as tracks \
           from (select substr(rel_path, ?) as rest from music_tracks \
                  where library_id = ? and rel_path like ? and ({vis_sql})) \
          where instr(rest, '/') > 0 group by seg order by seg"
    );

    let lib_id = library_id.clone();
    let like1 = like.clone();
    let vals1 = vis_vals.clone();
    let files_res = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&files_sql)?;
            let mut out = Vec::new();
            let mut vals: Vec<SqlValue> = vec![
                SqlValue::Text(lib_id.clone()),
                SqlValue::Text(like1.clone()),
                SqlValue::Integer(start),
            ];
            vals.extend(vals1.clone());
            let mut rows = stmt.query(rusqlite::params_from_iter(vals.iter()))?;
            while let Some(r) = rows.next()? {
                out.push(TrackRow::from_row(r)?);
            }
            Ok(out)
        })
        .await;

    let lib_id2 = library_id.clone();
    let like2 = like.clone();
    let dirs_res = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&dirs_sql)?;
            let mut vals: Vec<SqlValue> = vec![
                SqlValue::Integer(start),
                SqlValue::Text(lib_id2.clone()),
                SqlValue::Text(like2.clone()),
            ];
            vals.extend(vis_vals.clone());
            let mut rows = stmt.query(rusqlite::params_from_iter(vals.iter()))?;
            let mut out: Vec<(String, i64)> = Vec::new();
            while let Some(r) = rows.next()? {
                let seg: Option<String> = crate::video::util::opt_str(r, "seg")?;
                let tracks: Option<i64> = crate::video::util::opt_i64(r, "tracks")?;
                out.push((seg.unwrap_or_default(), tracks.unwrap_or(0)));
            }
            Ok(out)
        })
        .await;

    let files = match files_res {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    let dirs = match dirs_res {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    let items: Vec<Value> = dirs
        .into_iter()
        .map(|(seg, tracks)| {
            json!({
                "name": seg,
                "path": if dir.is_empty() { seg.clone() } else { format!("{dir}/{seg}") },
                "tracks": tracks,
            })
        })
        .collect();
    let file_items: Vec<Value> = files.iter().map(to_track).collect();
    json_ok(json!({ "dir": dir, "items": items, "files": file_items }))
}

// ---------------------------------------------------------------- 歌词 / 封面 / 播放

async fn music_lyrics(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let id = query_str(&q, "id");
    let row = if id.is_empty() {
        None
    } else {
        load_track(&state, &id).await
    };
    let Some(row) = row else {
        return not_found(&rid, "track not found");
    };
    let Ok(abs) = resolve_any_path(&files_root(), Some(&row.rel_path)) else {
        return not_found(&rid, "source missing");
    };
    if !tokio::fs::try_exists(&abs).await.unwrap_or(false) {
        return not_found(&rid, "source missing");
    }
    let lang = query_str(&q, "lang");
    let lang = lang.trim();
    let lang_opt = if lang.is_empty() { None } else { Some(lang) };
    let res = read_lyrics(&abs, lang_opt).await;
    json_ok(res.to_json())
}

fn cover_hash(rel_path: &str, mtime: i64) -> String {
    let mut h = Sha1::new();
    h.update(format!("{rel_path}:{mtime}").as_bytes());
    let out = h.finalize();
    let mut s = String::with_capacity(64);
    for b in out.iter() {
        s.push_str(&format!("{b:02x}"));
    }
    s[..32].to_string()
}

async fn music_cover(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let id = query_str(&q, "id");
    let row = if id.is_empty() {
        None
    } else {
        load_track(&state, &id).await
    };
    let Some(row) = row else {
        return not_found(&rid, "track not found");
    };
    if row.has_cover != 1 {
        return not_found(&rid, "no embedded cover");
    }
    let Ok(abs) = resolve_any_path(&files_root(), Some(&row.rel_path)) else {
        return not_found(&rid, "source missing");
    };
    if !tokio::fs::try_exists(&abs).await.unwrap_or(false) {
        return not_found(&rid, "source missing");
    }
    let hash = cover_hash(&row.rel_path, row.mtime);
    let out_dir = state.data_dir.join("covers");
    let out = out_dir.join(format!("{hash}.jpg"));
    let out_s = out.to_string_lossy().to_string();
    let cached = tokio::fs::metadata(&out)
        .await
        .map(|m| m.len() > 0)
        .unwrap_or(false);
    state.cache.record("music.cover", cached);
    if !cached {
        let _ = tokio::fs::create_dir_all(&out_dir).await;
        let ok = write_cover(&abs, &out_s, 320).await;
        if !ok {
            return not_found(&rid, "cover unavailable");
        }
    }
    match tokio::fs::read(&out).await {
        Ok(bytes) => {
            let mut res = Response::new(axum::body::Body::from(bytes));
            *res.status_mut() = StatusCode::OK;
            res.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
            res.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=86400"),
            );
            res
        }
        Err(_) => not_found(&rid, "cover unavailable"),
    }
}

async fn music_stream_url(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let id = query_str(&q, "id");
    let row = if id.is_empty() {
        None
    } else {
        load_track(&state, &id).await
    };
    let Some(row) = row else {
        return not_found(&rid, "track not found");
    };
    let expires_in = 12 * 3600i64;
    let token = sign_token(
        "music-stream",
        &["music:read".to_string()],
        &state.secret,
        Some(expires_in),
    );
    let mut transcoded = false;
    if query_str(&q, "format") == "auto"
        && needs_audio_transcode(&row.rel_path, row.codec.as_deref())
        && let Ok(abs) = resolve_any_path(&files_root(), Some(&row.rel_path))
    {
        transcoded = StdPath::new(&abs).exists();
    }
    let url = format!(
        "/api/v1/music/stream?id={}&token={}{}",
        encode_uri_component(&row.id),
        encode_uri_component(&token),
        if transcoded { "&format=transcoded" } else { "" }
    );
    json_ok(json!({
        "url": url,
        "expiresInSec": expires_in,
        "transcoded": transcoded,
    }))
}

async fn music_stream(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let id = query_str(&q, "id");
    let row = if id.is_empty() {
        None
    } else {
        load_track(&state, &id).await
    };
    let Some(row) = row else {
        return not_found(&rid, "track not found");
    };
    if query_str(&q, "format") == "transcoded" {
        let Ok(abs) = resolve_any_path(&files_root(), Some(&row.rel_path)) else {
            return not_found(&rid, "source missing");
        };
        if !tokio::fs::try_exists(&abs).await.unwrap_or(false) {
            return not_found(&rid, "source missing");
        }
        if needs_audio_transcode(&row.rel_path, row.codec.as_deref()) {
            let range = header_string(&req, "range");
            if let Some(resp) = stream_wav(&abs, range.as_deref()).await {
                return resp;
            }
        }
        let Some(out) = ensure_transcoded(
            &state.cache,
            &state.data_dir,
            &abs,
            &row.rel_path,
            row.mtime,
            row.codec.as_deref(),
        )
        .await
        else {
            return not_found(&rid, "transcode unavailable");
        };
        let dl = DownloadReq {
            path: Some(out),
            inline: false,
            range: header_string(&req, "range"),
            if_range: header_string(&req, "if-range"),
            if_none_match: header_string(&req, "if-none-match"),
        };
        return match download_response(&dl, None).await {
            Ok(res) => res,
            Err(e) => error_response(&e, &rid),
        };
    }
    let dl = DownloadReq {
        path: Some(row.rel_path),
        inline: false,
        range: header_string(&req, "range"),
        if_range: header_string(&req, "if-range"),
        if_none_match: header_string(&req, "if-none-match"),
    };
    match download_response(&dl, None).await {
        Ok(res) => res,
        Err(e) => error_response(&e, &rid),
    }
}

// ---------------------------------------------------------------- 用户态：收藏 / 播放 / 历史

const MAX_HISTORY: i64 = 200;

fn crypto_id() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    // Date.now().toString(36)
    let mut n = ms;
    let mut ts = String::new();
    if n == 0 {
        ts.push('0');
    }
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    while n > 0 {
        ts.push(DIGITS[(n % 36) as usize] as char);
        n /= 36;
    }
    let ts: String = ts.chars().rev().collect();
    let u = uuid::Uuid::new_v4().simple().to_string();
    format!("{ts}-{}", &u[..8])
}

async fn music_favorite(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = colanas_http::body_json(&req);
    let id = body_str(&body, "id");
    let favorite = body.get("favorite") == Some(&Value::Bool(true));
    let owner = crate::video::uid_of(&req);
    let now = now_secs();
    let res = state
        .db
        .write(move |tx| {
            if favorite {
                tx.execute(
                    "insert into music_favorites (item_id, owner_id, created_at) \
                     values (?1, ?2, ?3) on conflict(owner_id, item_id) do nothing",
                    params![id, owner, now],
                )?;
            } else {
                tx.execute(
                    "delete from music_favorites where item_id = ?1 and owner_id = ?2",
                    params![id, owner],
                )?;
            }
            Ok(())
        })
        .await;
    match res {
        Ok(()) => json_ok(json!({ "ok": true })),
        Err(e) => internal(&rid, e),
    }
}

async fn music_favorite_ids(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = crate::video::uid_of(&req);
    let res = state
        .db
        .read(move |conn| {
            let mut stmt =
                conn.prepare("select item_id from music_favorites where owner_id = ?1")?;
            let mut rows = stmt.query(params![owner])?;
            let mut out: Vec<String> = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(crate::video::util::opt_str(r, "item_id")?.unwrap_or_default());
            }
            Ok(out)
        })
        .await;
    match res {
        Ok(ids) => json_ok(json!({ "ids": ids })),
        Err(e) => internal(&rid, e),
    }
}

async fn music_favorites(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = crate::video::uid_of(&req);
    let res = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select t.* from music_favorites f join music_tracks t on t.id = f.item_id \
                  where f.owner_id = ?1 order by f.created_at desc limit 200",
            )?;
            let mut rows = stmt.query(params![owner])?;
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

async fn music_play(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = colanas_http::body_json(&req);
    let id = body_str(&body, "id");
    let owner = crate::video::uid_of(&req);
    let play_id = crypto_id();
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into music_plays (id, item_id, owner_id, played_at) values (?1, ?2, ?3, ?4)",
                params![play_id, id, owner, now_ms],
            )?;
            tx.execute(
                "delete from music_plays where owner_id = ?1 and id not in ( \
                   select id from music_plays where owner_id = ?1 order by played_at desc limit ?2)",
                params![owner, MAX_HISTORY],
            )?;
            Ok(())
        })
        .await;
    match res {
        Ok(()) => json_ok(json!({ "ok": true })),
        Err(e) => internal(&rid, e),
    }
}

async fn music_history(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let owner = crate::video::uid_of(&req);
    let limit = limit_of(q.get("limit"), 50.0, 200.0);
    let res = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select t.* from music_plays p join music_tracks t on t.id = p.item_id \
                  where p.owner_id = ?1 order by p.played_at desc limit ?2",
            )?;
            let mut rows = stmt.query(params![owner, limit])?;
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
const E_400_404: &[u16] = &[400, 404];
const E_400_409: &[u16] = &[400, 409];

fn register_metas(state: &KernelState) {
    let m = |method: &str, path: &str, meta: RouteMeta| state.register_meta(method, path, meta);
    m(
        "POST",
        "/api/v1/music/libraries",
        RouteMeta::new("music:write")
            .schema("music.library_create")
            .error_schemas(E_400_409),
    );
    m(
        "GET",
        "/api/v1/music/libraries",
        RouteMeta::new("music:read"),
    );
    m(
        "POST",
        "/api/v1/music/libraries/remove",
        RouteMeta::new("music:write")
            .schema("music.library_remove")
            .error_schemas(E_404),
    );
    m(
        "POST",
        "/api/v1/music/scan",
        RouteMeta::new("music:write")
            .schema("music.scan")
            .error_schemas(E_404),
    );
    m(
        "POST",
        "/api/v1/music/scan/enqueue",
        RouteMeta::new("music:write")
            .schema("music.scan")
            .error_schemas(E_404),
    );
    m("GET", "/api/v1/music/cache", RouteMeta::new("music:read"));
    m(
        "POST",
        "/api/v1/music/cache/clear",
        RouteMeta::new("music:write"),
    );
    m(
        "GET",
        "/api/v1/music/list",
        RouteMeta::new("music:read")
            .schema("music.list_query")
            .error_schemas(E_400),
    );
    m(
        "GET",
        "/api/v1/music/albums",
        RouteMeta::new("music:read").schema("music.albums_query"),
    );
    m(
        "GET",
        "/api/v1/music/artists",
        RouteMeta::new("music:read").schema("music.artists_query"),
    );
    m(
        "GET",
        "/api/v1/music/item",
        RouteMeta::new("music:read")
            .schema("music.id_query")
            .error_schemas(E_404),
    );
    m("GET", "/api/v1/music/stats", RouteMeta::new("music:read"));
    m(
        "GET",
        "/api/v1/music/folders",
        RouteMeta::new("music:read")
            .schema("music.folders_query")
            .error_schemas(E_400),
    );
    m(
        "GET",
        "/api/v1/music/lyrics",
        RouteMeta::new("music:read")
            .schema("music.lyrics_query")
            .error_schemas(E_400_404),
    );
    m(
        "GET",
        "/api/v1/music/cover",
        RouteMeta::new("music:read").schema("music.id_query"),
    );
    m(
        "GET",
        "/api/v1/music/stream-url",
        RouteMeta::new("music:read")
            .schema("music.stream_url_query")
            .error_schemas(E_404),
    );
    m(
        "GET",
        "/api/v1/music/stream",
        RouteMeta::new("music:read").schema("music.stream_query"),
    );
    // 用户态
    m(
        "POST",
        "/api/v1/music/favorite",
        RouteMeta::new("music:write").schema("music.favorite"),
    );
    m(
        "GET",
        "/api/v1/music/favorites/ids",
        RouteMeta::new("music:read"),
    );
    m(
        "GET",
        "/api/v1/music/favorites",
        RouteMeta::new("music:read"),
    );
    m(
        "POST",
        "/api/v1/music/play",
        RouteMeta::new("music:write").schema("music.track_ref"),
    );
    m(
        "GET",
        "/api/v1/music/history",
        RouteMeta::new("music:read").schema("music.history_query"),
    );
}

pub fn routes(state: &Arc<KernelState>) -> axum::Router<Arc<KernelState>> {
    register_metas(state);
    use axum::routing::{get, post};
    axum::Router::new()
        .route(
            "/api/v1/music/libraries",
            get(library_list).post(library_create),
        )
        .route("/api/v1/music/libraries/remove", post(library_remove))
        .route("/api/v1/music/scan", post(music_scan))
        .route("/api/v1/music/scan/enqueue", post(music_scan_enqueue))
        .route("/api/v1/music/cache", get(music_cache_stats))
        .route("/api/v1/music/cache/clear", post(music_cache_clear))
        .route("/api/v1/music/list", get(music_list))
        .route("/api/v1/music/albums", get(music_albums))
        .route("/api/v1/music/artists", get(music_artists))
        .route("/api/v1/music/item", get(music_item))
        .route("/api/v1/music/stats", get(music_stats))
        .route("/api/v1/music/folders", get(music_folders))
        .route("/api/v1/music/lyrics", get(music_lyrics))
        .route("/api/v1/music/cover", get(music_cover))
        .route("/api/v1/music/stream-url", get(music_stream_url))
        .route("/api/v1/music/stream", get(music_stream))
        .route("/api/v1/music/favorite", post(music_favorite))
        .route("/api/v1/music/favorites/ids", get(music_favorite_ids))
        .route("/api/v1/music/favorites", get(music_favorites))
        .route("/api/v1/music/play", post(music_play))
        .route("/api/v1/music/history", get(music_history))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_dir_drops_dot_segments() {
        assert_eq!(normalize_dir("a\\b/./c/../d/"), "a/b/c/d");
        assert_eq!(normalize_dir(""), "");
        assert_eq!(normalize_dir("./"), "");
    }

    #[test]
    fn posix_rel_strips_root() {
        assert_eq!(posix_rel("D:/music", "D:/music/专辑"), "专辑");
        assert_eq!(posix_rel("/data", "/other/x"), "/other/x");
    }

    #[test]
    fn cover_hash_is_sha1_prefix_32() {
        let h = cover_hash("a/b.flac", 1700000000000);
        assert_eq!(h.len(), 32);
        assert_eq!(h, cover_hash("a/b.flac", 1700000000000));
        assert_ne!(h, cover_hash("a/b.flac", 1700000000001));
    }
}

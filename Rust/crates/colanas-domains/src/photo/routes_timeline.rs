//! 时间轴 / 搜索 / 统计 / 年视图 / 文件视图 / 模型目录 12 路由。
use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use colanas_core::error::ApiError;
use colanas_http::body_json;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use rusqlite::Connection;
use serde_json::{Map, Value, json};

use super::state::{favorite_expr, not_trashed, only_favorite, owner_scope, set_favorite};
use super::util::{
    decode_cursor, encode_cursor, in_list, item_from_row, js_num, like_pattern,
    like_pattern_nospace, limit_of, q, str_of, string_array, unique_ids,
};

fn qv<'a>(query: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    query.get(key)
}

fn qs(query: &Map<String, Value>, key: &str) -> String {
    match query.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(v) => str_of(Some(v)),
        None => String::new(),
    }
}

fn q_true(query: &Map<String, Value>, key: &str) -> bool {
    match query.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "true" || s == "1",
        _ => false,
    }
}

fn q_num(query: &Map<String, Value>, key: &str) -> Option<f64> {
    let v = query.get(key)?;
    match v {
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                return None;
            }
            t.parse::<f64>().ok().filter(|x| x.is_finite())
        }
        _ => js_num(Some(v)),
    }
}

fn trim_slashes(v: &str) -> String {
    v.trim_matches('/').to_string()
}

fn list_items(conn: &Connection, sql: &str) -> Vec<Value> {
    let mut out = Vec::new();
    if let Ok(mut st) = conn.prepare(sql) {
        if let Ok(rows) = st.query_map([], item_from_row) {
            for r in rows.flatten() {
                out.push(r);
            }
        }
    }
    out
}

pub async fn timeline(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = crate::video::uid_of(&req);
    let query = parse_query(req.uri().query());
    let cursor_raw = qs(&query, "cursor");
    let cur = decode_cursor(&cursor_raw);
    if !cursor_raw.is_empty() && cur.is_none() {
        return error_response(&ApiError::bad_request("invalid cursor"), &rid);
    }
    let limit = limit_of(qv(&query, "limit"), 60, 200);
    let asc = qs(&query, "order") == "asc";
    let lib_id = qs(&query, "libraryId");
    let favorite = q_true(&query, "favorite");
    let folder_raw = qs(&query, "folder");
    let mut where_sql = format!(
        "{} and {}",
        not_trashed("photo_items", &uid),
        owner_scope("photo_items", &uid)
    );
    if !lib_id.is_empty() {
        where_sql.push_str(&format!(" and library_id={}", q(&lib_id)));
    }
    if favorite {
        where_sql.push_str(&format!(" and {}", only_favorite("photo_items", &uid)));
    }
    if !folder_raw.is_empty() {
        let prefix = format!("{}/%", trim_slashes(&folder_raw));
        where_sql.push_str(&format!(" and rel_path like {}", q(&prefix)));
    }
    if let Some((taken, id)) = &cur {
        if asc {
            where_sql.push_str(&format!(
                " and (taken_at > {taken} or (taken_at = {taken} and id > {}))",
                q(id)
            ));
        } else {
            where_sql.push_str(&format!(
                " and (taken_at < {taken} or (taken_at = {taken} and id > {}))",
                q(id)
            ));
        }
    }
    let sql = format!(
        "select photo_items.*, {} as user_favorite from photo_items where {} order by taken_at {}, id asc limit {}",
        favorite_expr("photo_items", &uid),
        where_sql,
        if asc { "asc" } else { "desc" },
        limit + 1
    );
    let uid_c = uid.clone();
    let data = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&sql)?;
            let rows = st.query_map([], item_from_row)?;
            let mut items = Vec::new();
            for r in rows {
                items.push(r?);
            }
            let _ = uid_c;
            Ok(items)
        })
        .await
        .unwrap_or_default();
    let has_more = data.len() as i64 > limit;
    let page_len = data.len().min(limit as usize);
    let items: Vec<Value> = data[..page_len].to_vec();
    let next_cursor = if has_more && page_len > 0 {
        let last = &items[page_len - 1];
        Some(encode_cursor(
            last.get("takenAt").and_then(|v| v.as_i64()).unwrap_or(0),
            last.get("id").and_then(|v| v.as_str()).unwrap_or(""),
        ))
    } else {
        None
    };
    json_ok(json!({"items": items, "nextCursor": next_cursor}))
}

pub async fn favorite(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = crate::video::uid_of(&req);
    let body = body_json(&req);
    let ids = unique_ids(body.get("ids"), 500);
    if ids.is_empty() {
        return json_ok(json!({"updated": 0}));
    }
    let fav = matches!(body.get("favorite"), Some(Value::Bool(true)));
    let updated = state
        .db
        .write(move |tx| Ok(set_favorite(tx, &uid, &ids, fav)?))
        .await
        .unwrap_or(0);
    json_ok(json!({"updated": updated}))
}

fn item_row_by_id(state_query: &KernelState, uid: &str, id: &str) -> Option<Value> {
    let _ = (state_query, uid, id);
    None
}

pub async fn item(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = crate::video::uid_of(&req);
    let query = parse_query(req.uri().query());
    let id = qs(&query, "id");
    let sql = format!(
        "select photo_items.*, {} as user_favorite from photo_items
          where id={} and {}",
        favorite_expr("photo_items", &uid),
        q(&id),
        owner_scope("photo_items", &uid)
    );
    let row: Option<Value> = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&sql)?;
            let mut rows = st.query_map([], item_from_row)?;
            Ok(rows.next().transpose()?)
        })
        .await
        .ok()
        .flatten();
    match row {
        Some(v) => json_ok(v),
        None => error_response(&ApiError::not_found("photo not found"), &rid),
    }
}

pub async fn exif(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = crate::video::uid_of(&req);
    let query = parse_query(req.uri().query());
    let id = qs(&query, "id");
    let sql = format!(
        "select * from photo_items where id={} and {}",
        q(&id),
        owner_scope("photo_items", &uid)
    );
    let row: Option<(String, String, i64, Option<i64>, Option<i64>, String, i64)> = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&sql)?;
            let mut rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>("id")?,
                    r.get::<_, String>("rel_path")?,
                    r.get::<_, i64>("size").unwrap_or(0),
                    r.get::<_, Option<i64>>("width").ok().flatten(),
                    r.get::<_, Option<i64>>("height").ok().flatten(),
                    r.get::<_, String>("mime").unwrap_or_default(),
                    r.get::<_, i64>("taken_at").unwrap_or(0),
                ))
            })?;
            Ok(rows.next().transpose()?)
        })
        .await
        .ok()
        .flatten();
    let Some((id, rel_path, size, width, height, mime, taken_at)) = row else {
        return error_response(&ApiError::not_found("photo not found"), &rid);
    };
    let root = crate::files::fs_root::files_root();
    let abs = match crate::files::fs_root::resolve_any_path(&root, Some(&rel_path)) {
        Ok(v) => v,
        Err(_) => return error_response(&ApiError::not_found("source missing"), &rid),
    };
    let meta = super::exif::read_image_meta(&abs, None).await;
    json_ok(json!({
        "id": id,
        "path": rel_path,
        "size": size,
        "width": meta.width.or(width),
        "height": meta.height.or(height),
        "mime": if !meta.mime.is_empty() { meta.mime } else { mime },
        "takenAt": meta.taken_at.or(if taken_at != 0 { Some(taken_at) } else { None }),
        "camera": meta.camera,
        "make": meta.make,
        "lens": meta.lens,
        "software": meta.software,
        "orientation": meta.orientation,
        "iso": meta.iso.map(|x| x as f64).map(|x| x.round() as i64),
        "fNumber": meta.f_number,
        "exposureTimeSec": meta.exposure_time,
        "focalLengthMm": meta.focal_length,
        "latitude": meta.latitude,
        "longitude": meta.longitude,
    }))
}

pub async fn search(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = crate::video::uid_of(&req);
    let query = parse_query(req.uri().query());
    let cursor_raw = qs(&query, "cursor");
    let cur = decode_cursor(&cursor_raw);
    if !cursor_raw.is_empty() && cur.is_none() {
        return error_response(&ApiError::bad_request("invalid cursor"), &rid);
    }
    let limit = limit_of(qv(&query, "limit"), 60, 200);
    let asc = qs(&query, "order") == "asc";
    let mut where_sql = format!(
        "{} and {}",
        not_trashed("photo_items", &uid),
        owner_scope("photo_items", &uid)
    );
    let kw = qs(&query, "q");
    if !kw.trim().is_empty() {
        where_sql.push_str(&format!(
            " and rel_path like {} escape '\\'",
            q(&like_pattern(kw.trim()))
        ));
    }
    if let Some(from) = q_num(&query, "from") {
        where_sql.push_str(&format!(" and taken_at >= {}", from.trunc() as i64));
    }
    if let Some(to) = q_num(&query, "to") {
        where_sql.push_str(&format!(" and taken_at <= {}", to.trunc() as i64));
    }
    let lib_id = qs(&query, "libraryId");
    if !lib_id.is_empty() {
        where_sql.push_str(&format!(" and library_id={}", q(&lib_id)));
    }
    let folder_raw = qs(&query, "folder");
    if !folder_raw.is_empty() {
        let prefix = format!("{}/%", trim_slashes(&folder_raw));
        where_sql.push_str(&format!(" and rel_path like {}", q(&prefix)));
    }
    if let Some((taken, id)) = &cur {
        if asc {
            where_sql.push_str(&format!(
                " and (taken_at > {taken} or (taken_at = {taken} and id > {}))",
                q(id)
            ));
        } else {
            where_sql.push_str(&format!(
                " and (taken_at < {taken} or (taken_at = {taken} and id > {}))",
                q(id)
            ));
        }
    }
    let sql = format!(
        "select photo_items.*, {} as user_favorite from photo_items where {} order by taken_at {}, id asc limit {}",
        favorite_expr("photo_items", &uid),
        where_sql,
        if asc { "asc" } else { "desc" },
        limit + 1
    );
    let data = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&sql)?;
            let rows = st.query_map([], item_from_row)?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let has_more = data.len() as i64 > limit;
    let page_len = data.len().min(limit as usize);
    let items: Vec<Value> = data[..page_len].to_vec();
    let next_cursor = if has_more && page_len > 0 {
        let last = &items[page_len - 1];
        Some(encode_cursor(
            last.get("takenAt").and_then(|v| v.as_i64()).unwrap_or(0),
            last.get("id").and_then(|v| v.as_str()).unwrap_or(""),
        ))
    } else {
        None
    };
    json_ok(json!({"items": items, "nextCursor": next_cursor}))
}

struct SemanticScore {
    hits: Vec<String>,
    tags: Vec<String>,
    unmatched: Vec<String>,
    degraded: bool,
    reason: String,
}

fn score_semantic_degraded(conn: &Connection, query: &str, uid: &str) -> SemanticScore {
    let like = like_pattern_nospace(query);
    let mut order: Vec<String> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut scores: Vec<(f64, String)> = Vec::new();
    let bump = |id: String,
                value: f64,
                order: &mut Vec<String>,
                index: &mut HashMap<String, usize>,
                scores: &mut Vec<(f64, String)>| {
        if let Some(&i) = index.get(&id) {
            scores[i].0 += value;
        } else {
            let i = scores.len();
            index.insert(id.clone(), i);
            order.push(id.clone());
            scores.push((value, id));
        }
    };
    let own = format!("{} and {}", not_trashed("i", uid), owner_scope("i", uid));
    // OCR
    let sql = format!(
        "select o.photo_id as id from photo_ocr o join photo_items i on i.id=o.photo_id
          where o.text like {} escape '\\' and {own} limit 3000",
        q(&like)
    );
    if let Ok(mut st) = conn.prepare(&sql) {
        if let Ok(rows) = st.query_map([], |r| r.get::<_, String>(0)) {
            for id in rows.flatten() {
                bump(id, 0.8, &mut order, &mut index, &mut scores);
            }
        }
    }
    // captions
    let sql = format!(
        "select c.photo_id as id from photo_captions c join photo_items i on i.id=c.photo_id
          where (c.caption like {l} escape '\\' or c.tags like {l} escape '\\' or c.activity like {l} escape '\\')
            and {own} limit 3000",
        l = q(&like)
    );
    if let Ok(mut st) = conn.prepare(&sql) {
        if let Ok(rows) = st.query_map([], |r| r.get::<_, String>(0)) {
            for id in rows.flatten() {
                bump(id, 0.6, &mut order, &mut index, &mut scores);
            }
        }
    }
    // path
    let sql = format!(
        "select i.id from photo_items i where {own} and i.rel_path like {} escape '\\' limit 3000",
        q(&like)
    );
    if let Ok(mut st) = conn.prepare(&sql) {
        if let Ok(rows) = st.query_map([], |r| r.get::<_, String>(0)) {
            for id in rows.flatten() {
                bump(id, 0.3, &mut order, &mut index, &mut scores);
            }
        }
    }
    let mut idxs: Vec<usize> = (0..scores.len()).collect();
    idxs.sort_by(|&a, &b| {
        let sa = (scores[a].0 * 1000.0).round();
        let sb = (scores[b].0 * 1000.0).round();
        sb.partial_cmp(&sa)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.cmp(&b))
    });
    let hits: Vec<String> = idxs
        .into_iter()
        .take(300)
        .map(|i| scores[i].1.clone())
        .collect();
    let reason = "语义词表不可用，已降级为标签 / 文字搜索".to_string();
    SemanticScore {
        hits,
        tags: Vec::new(),
        unmatched: Vec::new(),
        degraded: true,
        reason,
    }
}

pub async fn search_hybrid(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = crate::video::uid_of(&req);
    let query = parse_query(req.uri().query());
    let kw = qs(&query, "q").trim().to_string();
    if kw.is_empty() {
        return error_response(&ApiError::bad_request("q required"), &rid);
    }
    let offset = q_num(&query, "offset").unwrap_or(0.0).max(0.0).trunc() as usize;
    let limit = limit_of(qv(&query, "limit"), 60, 200);
    let scored = super::ai::semantic::score_semantic(&state, &kw, &uid, 300.0).await;
    let page_ids: Vec<String> = scored
        .hits
        .iter()
        .skip(offset)
        .take(limit as usize)
        .map(|h| h.id.clone())
        .collect();
    if page_ids.is_empty() {
        return json_ok(json!({
            "items": [],
            "nextOffset": Value::Null,
            "total": scored.hits.len(),
            "tags": scored.tags,
            "unmatched": scored.unmatched,
            "degraded": scored.degraded,
            "reason": scored.reason,
        }));
    }
    let sql = format!(
        "select photo_items.*, {} as user_favorite from photo_items
          where id in {} and {} and {}",
        favorite_expr("photo_items", &uid),
        in_list(&page_ids),
        not_trashed("photo_items", &uid),
        owner_scope("photo_items", &uid)
    );
    let rows = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], item_from_row)?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let mut by_id: HashMap<String, Value> = HashMap::new();
    for r in rows {
        if let Some(id) = r.get("id").and_then(|v| v.as_str()) {
            by_id.insert(id.to_string(), r);
        }
    }
    let items: Vec<Value> = page_ids
        .iter()
        .filter_map(|id| by_id.get(id).cloned())
        .collect();
    let next = offset + page_ids.len();
    let next_offset = if next < scored.hits.len() {
        Some(next)
    } else {
        None
    };
    json_ok(json!({
        "items": items,
        "nextOffset": next_offset,
        "total": scored.hits.len(),
        "tags": scored.tags,
        "unmatched": scored.unmatched,
        "degraded": scored.degraded,
        "reason": scored.reason,
    }))
}

fn local_midnight_epoch() -> i64 {
    let now = super::util::now_sec();
    let off = crate::video::scan_engine::local_offset_seconds();
    let local = now + off;
    let day = local.div_euclid(86400) * 86400;
    day - off
}

pub async fn stats(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = crate::video::uid_of(&req);
    let uid_c = uid.clone();
    let value = state
        .db
        .read(move |conn| {
            let lib_ids = library_ids_of(conn, &uid_c);
            let lib_filter = in_list(&lib_ids);
            let own = format!(
                "{} and library_id in {lib_filter}",
                not_trashed("photo_items", &uid_c)
            );
            let (n, earliest, latest, bytes, videos): (i64, Option<i64>, Option<i64>, Option<i64>, Option<i64>) =
                conn.query_row(
                    &format!(
                        "select count(*), min(taken_at), max(taken_at), sum(size),
                                sum(case when mime like 'video/%' then 1 else 0 end)
                           from photo_items where {own}"
                    ),
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )?;
            let mut by_year = Vec::new();
            {
                let mut st = conn.prepare(&format!(
                    "select cast(strftime('%Y', taken_at, 'unixepoch', 'localtime') as integer) as year, count(*) as count
                       from photo_items where {own} group by year order by year desc"
                ))?;
                let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?;
                for r in rows {
                    let (y, c) = r?;
                    by_year.push(json!({"year": y, "count": c}));
                }
            }
            let today_start = local_midnight_epoch();
            let today: i64 = conn.query_row(
                &format!("select count(*) from photo_items where {own} and created_at >= ?1"),
                [today_start],
                |r| r.get(0),
            )?;
            let active: i64 = conn.query_row(
                &format!(
                    "select count(distinct date(taken_at, 'unixepoch', 'localtime')) from photo_items where {own}"
                ),
                [],
                |r| r.get(0),
            )?;
            let since = super::util::now_sec() - 365 * 86400;
            let mut by_day = Vec::new();
            {
                let mut st = conn.prepare(&format!(
                    "select date(taken_at, 'unixepoch', 'localtime') as date, count(*) as count
                       from photo_items where {own} and taken_at >= ?1 group by date order by date asc"
                ))?;
                let rows = st.query_map([since], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, i64>(1)?)))?;
                for r in rows {
                    let (d, c) = r?;
                    by_day.push(json!({"date": d.unwrap_or_default(), "count": c}));
                }
            }
            Ok(json!({
                "libraries": lib_ids.len(),
                "items": n,
                "earliest": earliest,
                "latest": latest,
                "byYear": by_year,
                "videos": videos.unwrap_or(0),
                "bytes": bytes.unwrap_or(0),
                "todayNew": today,
                "activeDays": active,
                "byDay": by_day,
            }))
        })
        .await;
    match value {
        Ok(v) => json_ok(v),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &request_id_of(&req)),
    }
}

fn library_ids_of(conn: &Connection, uid: &str) -> Vec<String> {
    let mut out = Vec::new();
    let sql = format!(
        "select id from photo_library_scope where owner_id={}",
        q(uid)
    );
    if let Ok(mut st) = conn.prepare(&sql) {
        if let Ok(rows) = st.query_map([], |r| r.get::<_, String>(0)) {
            for r in rows.flatten() {
                out.push(r);
            }
        }
    }
    out
}

pub async fn calendar(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = crate::video::uid_of(&req);
    let query = parse_query(req.uri().query());
    let mut year = q_num(&query, "year").unwrap_or(0.0) as i64;
    let value = state
        .db
        .read(move |conn| {
            if year == 0 {
                year = conn
                    .query_row("select cast(strftime('%Y','now','localtime') as integer)", [], |r| r.get(0))
                    .unwrap_or(1970);
            }
            let own = format!(
                "{} and library_id in (select id from photo_library_scope where owner_id={})",
                not_trashed("photo_items", &uid),
                q(&uid)
            );
            let sql = format!(
                "select m, n, path from (
                   select cast(strftime('%m', taken_at, 'unixepoch', 'localtime') as integer) as m,
                          count(*) over (partition by cast(strftime('%m', taken_at, 'unixepoch', 'localtime') as integer)) as n,
                          rel_path as path,
                          row_number() over (partition by cast(strftime('%m', taken_at, 'unixepoch', 'localtime') as integer)
                                             order by taken_at desc, id desc) as rn
                     from photo_items
                    where {own}
                      and cast(strftime('%Y', taken_at, 'unixepoch', 'localtime') as integer) = ?1
                 ) where rn = 1 order by m"
            );
            let mut by_month: HashMap<i64, (i64, Option<String>)> = HashMap::new();
            let mut st = conn.prepare(&sql)?;
            let rows = st.query_map([year], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })?;
            for r in rows {
                let (m, n, p) = r?;
                by_month.insert(m, (n, p));
            }
            let mut months = Vec::new();
            let mut total = 0i64;
            for i in 1..=12 {
                let (c, cover) = by_month.get(&i).cloned().unwrap_or((0, None));
                total += c;
                months.push(json!({"month": i, "count": c, "coverPath": cover}));
            }
            Ok(json!({"year": year, "total": total, "months": months}))
        })
        .await;
    match value {
        Ok(v) => json_ok(v),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

fn cluster_views(conn: &Connection, uid: &str) -> HashMap<String, i64> {
    let mut out: HashMap<String, i64> = HashMap::new();
    let lib_ids = library_ids_of(conn, uid);
    if lib_ids.is_empty() {
        return out;
    }
    let sql = format!(
        "with visible_face as (
           select f.id as face_id, f.cluster_id, f.photo_id, f.score, f.created_at, i.taken_at,
                  coalesce(f.box_width * f.box_height,0) as area
             from photo_items i join photo_faces f on f.photo_id=i.id
            where f.cluster_id is not null and i.library_id in {} and {}
         ),
         ranked as (
           select cluster_id, face_id, photo_id, taken_at,
                  row_number() over (partition by cluster_id order by coalesce(score,0) desc, created_at asc) as rn_cover,
                  row_number() over (partition by cluster_id order by area desc, created_at asc) as rn_face
             from visible_face
         )
         select cluster_id, count(distinct photo_id) as size, max(case when rn_cover=1 then photo_id end) as cover_photo_id,
                max(case when rn_face=1 then face_id end) as cover_face_id, max(taken_at) as last_at
           from ranked group by cluster_id",
        in_list(&lib_ids),
        not_trashed("i", uid)
    );
    if let Ok(mut st) = conn.prepare(&sql) {
        if let Ok(rows) = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))) {
            for r in rows.flatten() {
                out.insert(r.0, r.1);
            }
        }
    }
    out
}

pub async fn year_covers(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = crate::video::uid_of(&req);
    let value = state
        .db
        .read(move |conn| {
            let own = format!(
                "{} and library_id in (select id from photo_library_scope where owner_id={})",
                not_trashed("photo_items", &uid),
                q(&uid)
            );
            let mut years: Vec<(i64, i64)> = Vec::new();
            {
                let mut st = conn.prepare(&format!(
                    "select cast(strftime('%Y', taken_at, 'unixepoch', 'localtime') as integer) as year, count(*) as count
                       from photo_items where {own} group by year order by year desc"
                ))?;
                let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?;
                for r in rows {
                    years.push(r?);
                }
            }
            let views = cluster_views(conn, &uid);
            let mut entries: Vec<(String, i64)> = views.into_iter().collect();
            entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let top_ids: Vec<String> = entries.into_iter().take(5).map(|x| x.0).collect();
            let top_filter = if top_ids.is_empty() {
                "and 0".to_string()
            } else {
                format!("and f.cluster_id in {}", in_list(&top_ids))
            };
            let face_area = "sum(case when f.img_width > 0 and f.img_height > 0 then (f.box_width * f.box_height) * 1.0 / (f.img_width * f.img_height) else 0 end)";
            let q_latest = format!(
                "select y, path from (
                   select cast(strftime('%Y', taken_at, 'unixepoch', 'localtime') as integer) as y,
                          rel_path as path,
                          row_number() over (partition by strftime('%Y', taken_at, 'unixepoch', 'localtime')
                                             order by taken_at desc, id desc) as rn
                     from photo_items where {own} and lower(rel_path) not like '%screenshot%'
                 ) where rn = 1"
            );
            let q_any = format!(
                "select y, path from (
                   select cast(strftime('%Y', p.taken_at, 'unixepoch', 'localtime') as integer) as y, p.rel_path as path,
                          row_number() over (partition by strftime('%Y', p.taken_at, 'unixepoch', 'localtime')
                                             order by p.area desc, p.cnt desc, p.taken_at desc) as rn
                     from (
                       select ph.id as id, ph.taken_at as taken_at, ph.rel_path as rel_path, count(*) as cnt, {face_area} as area
                         from photo_items ph join photo_faces f on f.photo_id=ph.id
                        where {} and ph.library_id in (select id from photo_library_scope where owner_id={})
                          and lower(ph.rel_path) not like '%screenshot%' and f.cluster_id is not null
                          and (f.img_width is null or f.img_width=0 or (f.box_width*f.box_height)*100 >= f.img_width*f.img_height)
                        group by ph.id
                     ) p
                 ) where rn = 1",
                not_trashed("ph", &uid),
                q(&uid)
            );
            let q_top = format!(
                "select y, path from (
                   select cast(strftime('%Y', p.taken_at, 'unixepoch', 'localtime') as integer) as y, p.rel_path as path,
                          row_number() over (partition by strftime('%Y', p.taken_at, 'unixepoch', 'localtime')
                                             order by p.area desc, p.cnt desc, p.taken_at desc) as rn
                     from (
                       select ph.id as id, ph.taken_at as taken_at, ph.rel_path as rel_path, count(*) as cnt, {face_area} as area
                         from photo_items ph join photo_faces f on f.photo_id=ph.id
                        where {} and ph.library_id in (select id from photo_library_scope where owner_id={})
                          and lower(ph.rel_path) not like '%screenshot%'
                          {top_filter}
                          and (f.img_width is null or f.img_width=0 or (f.box_width*f.box_height)*100 >= f.img_width*f.img_height)
                        group by ph.id
                     ) p
                 ) where rn = 1",
                not_trashed("ph", &uid),
                q(&uid)
            );
            let mut cover: HashMap<i64, String> = HashMap::new();
            let run = |sql: &str, cover: &mut HashMap<i64, String>| {
                if let Ok(mut st) = conn.prepare(sql) {
                    if let Ok(rows) = st.query_map([], |r| {
                        Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, Option<String>>(1)?))
                    }) {
                        for r in rows.flatten() {
                            if let (Some(y), Some(p)) = r {
                                cover.insert(y, p);
                            }
                        }
                    }
                }
            };
            run(&q_latest, &mut cover);
            run(&q_any, &mut cover);
            run(&q_top, &mut cover);
            let years_json: Vec<Value> = years
                .into_iter()
                .map(|(y, c)| {
                    json!({"year": y, "count": c, "coverPath": cover.get(&y)})
                })
                .collect();
            Ok(json!({"years": years_json}))
        })
        .await;
    match value {
        Ok(v) => json_ok(v),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

pub async fn folders(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = crate::video::uid_of(&req);
    let query = parse_query(req.uri().query());
    let base = trim_slashes(&qs(&query, "path"));
    let prefix = if base.is_empty() {
        String::new()
    } else {
        format!("{base}/")
    };
    let off = prefix.chars().count() as i64;
    let owner_part = format!(
        "{} and {} and i.rel_path like {}",
        not_trashed("i", &uid),
        owner_scope("i", &uid),
        q(&format!("{prefix}%"))
    );
    let value = state
        .db
        .read(move |conn| {
            let mut dirs = Vec::new();
            let sql_dirs = format!(
                "with grouped as (
                   select substr(i.rel_path, {start}, instr(substr(i.rel_path, {start}), '/') - 1) as name,
                          i.rel_path, i.taken_at
                     from photo_items i
                    where {owner_part} and instr(substr(i.rel_path, {start}), '/') > 0
                 ),
                 ranked as (
                   select name, rel_path, row_number() over (partition by name order by taken_at desc, rel_path) as rn,
                          count(*) over (partition by name) as n
                     from grouped
                 )
                 select name, n, rel_path as cover from ranked where rn = 1 order by name",
                start = off + 1
            );
            if let Ok(mut st) = conn.prepare(&sql_dirs) {
                if let Ok(rows) = st.query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, Option<String>>(2)?))
                }) {
                    for row in rows.flatten() {
                        let path = if base.is_empty() { row.0.clone() } else { format!("{base}/{}", row.0) };
                        dirs.push(json!({"name": row.0, "path": path, "items": row.1, "coverPath": row.2}));
                    }
                }
            }
            let file_count: i64 = conn
                .query_row(
                    &format!(
                        "select count(*) from photo_items i where {owner_part} and instr(substr(i.rel_path, {start}), '/') = 0",
                        start = off + 1
                    ),
                    [],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            let sql_direct = format!(
                "select i.* from photo_items i
                  where {owner_part} and instr(substr(i.rel_path, {start}), '/') = 0
                  order by taken_at desc, id asc limit 200",
                start = off + 1
            );
            let file_items = list_items(conn, &sql_direct);
            Ok(json!({
                "path": base,
                "files": file_count,
                "fileItems": file_items,
                "dirs": dirs,
            }))
        })
        .await;
    match value {
        Ok(v) => json_ok(v),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

pub async fn folder_roots(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = crate::video::uid_of(&req);
    let value = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select l.id, l.name, l.root_path,
                        (select count(*) from photo_items i where i.library_id=l.id and {nt1}) as items,
                        (select i.rel_path from photo_items i where i.library_id=l.id and {nt2}
                          order by i.taken_at desc, i.id asc limit 1) as cover_path
                   from photo_library_scope l where l.owner_id={owner} order by l.created_at asc",
                nt1 = not_trashed("i", &uid),
                nt2 = not_trashed("i", &uid),
                owner = q(&uid)
            );
            let mut items = Vec::new();
            let mut st = conn.prepare(&sql)?;
            let rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3).unwrap_or(0),
                    r.get::<_, Option<String>>(4)?,
                ))
            })?;
            for row in rows {
                let (id, name, path, cnt, cover) = row?;
                items.push(json!({"id": id, "name": name, "path": path, "items": cnt, "coverPath": cover}));
            }
            Ok(json!({"items": items}))
        })
        .await;
    match value {
        Ok(v) => json_ok(v),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

pub async fn ai_models(_state: State<Arc<KernelState>>, _req: Request) -> Response {
    let value = tokio::task::spawn_blocking(|| {
        let dir = std::env::var("COLANAS_MODEL_DIR")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                std::env::current_dir()
                    .unwrap_or_default()
                    .join("vendor")
                    .join("models")
                    .to_string_lossy()
                    .to_string()
            });
        if !std::path::Path::new(&dir).exists() {
            return json!({"dir": dir, "exists": false, "items": []});
        }
        let mut items = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                if !e.file_type().map(|t| t.is_file()).unwrap_or(false) {
                    continue;
                }
                let name = e.file_name().to_string_lossy().to_string();
                if let Ok(st) = std::fs::metadata(e.path()) {
                    let modified = st
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_millis() as i64 / 1000)
                        .unwrap_or(0);
                    items.push((name, st.len() as i64, modified));
                }
            }
        }
        items.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
        let out: Vec<Value> = items
            .into_iter()
            .map(|(name, size, modified)| json!({"name": name, "size": size, "modified": modified}))
            .collect();
        json!({"dir": dir, "exists": true, "items": out})
    })
    .await
    .unwrap_or_else(|_| json!({"dir": "", "exists": false, "items": []}));
    json_ok(value)
}

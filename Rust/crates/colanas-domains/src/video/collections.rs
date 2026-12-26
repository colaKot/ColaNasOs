//! 影视自定义合集（6 条路由；迁移自 `src/modules/video/routes/collections.ts`）。

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::{get, post};
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::{js_number, js_string};
use colanas_http::query::parse_query;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use rusqlite::types::Value;
use rusqlite::{Connection, params, params_from_iter};
use serde_json::{Value as Json, json};

use crate::files::visibility::{Visibility, visibility_of};
use crate::video::cards::{SeriesGroupRow, cover_rows_by_ids, series_card};
use crate::video::series_sql::{series_cover_id_sql, series_poster_id_sql};
use crate::video::sources::{path_where, sql_text};
use crate::video::util::{new_id, now_secs, opt_i64, opt_str, to_item};

use crate::video::{field_str, query_str, uid_of};

fn bad(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::BadRequest, msg), rid)
}
fn not_found(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::NotFound, msg), rid)
}
fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

#[derive(Debug, Clone, Default)]
struct CollectionRow {
    id: String,
    name: String,
    kind: String,
    created_at: i64,
    updated_at: i64,
    description: Option<String>,
    sort_order: i64,
    items: i64,
    cover_resolved: Option<String>,
}

/// `collections.ts#readCollection`：按 uid 回读并带条目数与解析后的封面
fn read_collection(
    conn: &Connection,
    id: &str,
    uid: &str,
) -> rusqlite::Result<Option<CollectionRow>> {
    let sql = "select c.id, c.name, c.kind, c.created_at, c.updated_at, c.description,
                      c.sort_order,
                      (select count(*) from video_collection_items i
                        where i.collection_id = c.id) as items,
                      coalesce(
                        (select i.item_id from video_collection_items i
                          where i.collection_id = c.id and i.item_id = c.cover_item_id),
                        (select i.item_id from video_collection_items i
                          where i.collection_id = c.id order by i.added_at, i.item_id limit 1)
                      ) as cover_resolved
                 from video_collections c
                where c.id = ?1 and c.uid = ?2";
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.query(params![id, uid])?;
    match rows.next()? {
        Some(r) => Ok(Some(CollectionRow {
            id: opt_str(r, "id")?.unwrap_or_default(),
            name: opt_str(r, "name")?.unwrap_or_default(),
            kind: opt_str(r, "kind")?.unwrap_or_else(|| "custom".to_string()),
            created_at: opt_i64(r, "created_at")?.unwrap_or(0),
            updated_at: opt_i64(r, "updated_at")?.unwrap_or(0),
            description: opt_str(r, "description")?,
            sort_order: opt_i64(r, "sort_order")?.unwrap_or(0),
            items: opt_i64(r, "items")?.unwrap_or(0),
            cover_resolved: opt_str(r, "cover_resolved")?,
        })),
        None => Ok(None),
    }
}

fn collection_out(r: &CollectionRow) -> Json {
    json!({
        "id": r.id,
        "name": r.name,
        "kind": r.kind,
        "items": r.items,
        "createdAt": r.created_at,
        "updatedAt": r.updated_at,
        "description": r.description,
        "coverItemId": r.cover_resolved,
        "sortOrder": r.sort_order,
    })
}

/// `collectionItemCards`：合集内条目（剧聚合一剧一张卡；电影一文件一张卡）
fn collection_item_cards(
    conn: &Connection,
    col_id: &str,
    uid: &str,
    vis: &Visibility,
) -> rusqlite::Result<Vec<Json>> {
    let (path_cond, path_params) = path_where(vis, "v.rel_path");
    let mut params_all: Vec<Value> = Vec::new();

    let series_sql = format!(
        "select v.library_id, v.series as name,
                (select count(distinct coalesce(t.season, 0)) from video_items t
                  where t.library_id = v.library_id and t.series = v.series
                    and t.media_type = 'video') as seasons,
                (select count(*) from video_items t
                  where t.library_id = v.library_id and t.series = v.series
                    and t.media_type = 'video') as episodes,
                (select count(*) from video_items t
                   join video_watch w on w.item_id = t.id and w.owner_id = ?
                  where t.library_id = v.library_id and t.series = v.series
                    and t.media_type = 'video') as watched_episodes,
                {} as cover_id,
                {} as poster_id,
                max(i.added_at) as at
           from video_collection_items i
           join video_items v on v.id = i.item_id
          where i.collection_id = ? and {path_cond}
            and v.series is not null and v.series <> ''
          group by v.library_id, v.series
          order by at desc
          limit 2000",
        series_cover_id_sql("v"),
        series_poster_id_sql("v"),
    );
    params_all.push(sql_text(uid));
    params_all.push(sql_text(col_id));
    params_all.extend(path_params.iter().cloned());
    let mut stmt = conn.prepare(&series_sql)?;
    let mut rows = stmt.query(params_from_iter(params_all))?;
    let mut series_rows: Vec<SeriesGroupRow> = Vec::new();
    while let Some(r) = rows.next()? {
        series_rows.push(SeriesGroupRow::from_row(r)?);
    }

    let mut cover_ids: Vec<String> = Vec::new();
    for g in &series_rows {
        if let Some(id) = &g.cover_id
            && !id.is_empty()
            && !cover_ids.contains(id)
        {
            cover_ids.push(id.clone());
        }
    }
    let cover_map = cover_rows_by_ids(conn, uid, &cover_ids)?;

    let movies_sql = format!(
        "select v.*, exists(select 1 from video_watch w
                            where w.item_id = v.id and w.owner_id = ?) as watched,
                i.added_at as collection_added_at
           from video_collection_items i
           join video_items v on v.id = i.item_id
          where i.collection_id = ? and {path_cond}
            and (v.series is null or v.series = '')
          order by i.added_at desc, v.id asc
          limit 2000"
    );
    let mut movie_params: Vec<Value> = vec![sql_text(uid), sql_text(col_id)];
    movie_params.extend(path_params);
    let mut stmt = conn.prepare(&movies_sql)?;
    let mut rows = stmt.query(params_from_iter(movie_params))?;
    let mut merged: Vec<(i64, Json)> = Vec::new();
    while let Some(r) = rows.next()? {
        let row = crate::video::util::MediaRow::from_row(r)?;
        let added = opt_i64(r, "collection_added_at")?.unwrap_or(0);
        merged.push((added, to_item(&row)));
    }
    for g in &series_rows {
        let Some(cid) = &g.cover_id else {
            continue;
        };
        let Some(row) = cover_map.get(cid) else {
            continue;
        };
        merged.push((g.at, series_card(g, row)));
    }
    merged.sort_by_key(|a| std::cmp::Reverse(a.0));
    merged.truncate(2000);
    Ok(merged.into_iter().map(|x| x.1).collect())
}

async fn list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let payload = crate::video::payload_of(&req);
    let uid = payload.sub.clone();
    let vis = visibility_of(&state.config, &payload);
    let (cond, path_params) = path_where(&vis, "v.rel_path");
    let sql = format!(
        "select c.id, c.name, c.kind, c.created_at, c.updated_at, c.description, c.sort_order,
                ((select count(*) from (
                    select 1 from video_collection_items i
                      join video_items v on v.id = i.item_id
                     where i.collection_id = c.id and {cond}
                       and v.series is not null and v.series <> ''
                     group by v.library_id, v.series
                 )) +
                 (select count(*)
                    from video_collection_items i
                    join video_items v on v.id = i.item_id
                   where i.collection_id = c.id and {cond}
                     and (v.series is null or v.series = ''))) as items,
                coalesce(
                  (select i.item_id from video_collection_items i
                     join video_items v on v.id = i.item_id
                    where i.collection_id = c.id and i.item_id = c.cover_item_id and {cond}),
                  (select i.item_id from video_collection_items i
                     join video_items v on v.id = i.item_id
                    where i.collection_id = c.id and {cond}
                    order by i.added_at, i.item_id limit 1)
                ) as cover_resolved
           from video_collections c
          where c.uid = ?
          order by c.sort_order asc, c.updated_at desc, c.id asc
          limit 200"
    );
    let mut params_all: Vec<Value> = Vec::new();
    for _ in 0..4 {
        params_all.extend(path_params.iter().cloned());
    }
    params_all.push(sql_text(&uid));
    let res = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query(params_from_iter(params_all))?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                let row = CollectionRow {
                    id: opt_str(r, "id")?.unwrap_or_default(),
                    name: opt_str(r, "name")?.unwrap_or_default(),
                    kind: opt_str(r, "kind")?.unwrap_or_else(|| "custom".to_string()),
                    created_at: opt_i64(r, "created_at")?.unwrap_or(0),
                    updated_at: opt_i64(r, "updated_at")?.unwrap_or(0),
                    description: opt_str(r, "description")?,
                    sort_order: opt_i64(r, "sort_order")?.unwrap_or(0),
                    items: opt_i64(r, "items")?.unwrap_or(0),
                    cover_resolved: opt_str(r, "cover_resolved")?,
                };
                out.push(collection_out(&row));
            }
            Ok(out)
        })
        .await;
    match res {
        Ok(items) => json_ok(json!({ "items": items })),
        Err(e) => internal(&rid, e),
    }
}

async fn upsert(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let name = field_str(&body, "name").trim().to_string();
    if name.is_empty() {
        return bad(&rid, "name required");
    }
    let uid = uid_of(&req);
    let ts = now_secs();
    let id_val = body.get("id").and_then(|v| v.as_str()).unwrap_or("");
    let has_desc = body.get("description").is_some();
    let has_cover = body.get("coverItemId").is_some();
    let has_sort = body.get("sortOrder").is_some();

    if !id_val.is_empty() {
        let id = id_val.to_string();
        let existing = match state
            .db
            .read({
                let id = id.clone();
                let uid = uid.clone();
                move |conn| {
                    let mut stmt = conn.prepare(
                        "select id, name, kind, created_at, updated_at, description, sort_order
                           from video_collections where id = ?1 and uid = ?2",
                    )?;
                    let mut rows = stmt.query(params![id, uid])?;
                    match rows.next()? {
                        Some(r) => Ok(Some(CollectionRow {
                            id: opt_str(r, "id")?.unwrap_or_default(),
                            name: opt_str(r, "name")?.unwrap_or_default(),
                            kind: opt_str(r, "kind")?.unwrap_or_else(|| "custom".to_string()),
                            created_at: opt_i64(r, "created_at")?.unwrap_or(0),
                            updated_at: opt_i64(r, "updated_at")?.unwrap_or(0),
                            description: opt_str(r, "description")?,
                            sort_order: opt_i64(r, "sort_order")?.unwrap_or(0),
                            items: 0,
                            cover_resolved: None,
                        })),
                        None => Ok(None),
                    }
                }
            })
            .await
        {
            Ok(v) => v,
            Err(e) => return internal(&rid, e),
        };
        let Some(existing) = existing else {
            return bad(&rid, "collection not found");
        };

        let w = state
            .db
            .write({
                let id = id.clone();
                let uid = uid.clone();
                let name = name.clone();
                move |tx| {
                    tx.execute(
                        "update video_collections set name = ?1, updated_at = ?2
                          where id = ?3 and uid = ?4",
                        params![name, ts, id, uid],
                    )?;
                    Ok(())
                }
            })
            .await;
        if let Err(e) = w {
            return internal(&rid, e);
        }

        if has_desc {
            let desc: Option<String> = match body.get("description") {
                Some(Json::String(s)) => {
                    let t = s.trim();
                    if t.is_empty() {
                        None
                    } else {
                        Some(t.to_string())
                    }
                }
                _ => None,
            };
            let w = state
                .db
                .write({
                    let id = id.clone();
                    move |tx| {
                        tx.execute(
                            "update video_collections set description = ?1 where id = ?2",
                            params![desc, id],
                        )?;
                        Ok(())
                    }
                })
                .await;
            if let Err(e) = w {
                return internal(&rid, e);
            }
        }

        if has_cover {
            let cover_id: Option<String> = match body.get("coverItemId") {
                Some(Json::String(s)) => Some(s.clone()),
                _ => None,
            };
            if let Some(cid) = &cover_id {
                let cnt = state
                    .db
                    .read({
                        let id = id.clone();
                        let cid = cid.clone();
                        move |conn| {
                            let mut stmt = conn.prepare(
                                "select count(*) as n from video_collection_items
                                  where collection_id = ?1 and item_id = ?2",
                            )?;
                            let mut rows = stmt.query(params![id, cid])?;
                            if let Some(r) = rows.next()? {
                                Ok(opt_i64(r, "n")?.unwrap_or(0))
                            } else {
                                Ok(0)
                            }
                        }
                    })
                    .await;
                match cnt {
                    Ok(0) => return bad(&rid, "cover must be a member"),
                    Ok(_) => {}
                    Err(e) => return internal(&rid, e),
                }
            }
            let w = state
                .db
                .write({
                    let id = id.clone();
                    move |tx| {
                        tx.execute(
                            "update video_collections set cover_item_id = ?1 where id = ?2",
                            params![cover_id, id],
                        )?;
                        Ok(())
                    }
                })
                .await;
            if let Err(e) = w {
                return internal(&rid, e);
            }
        }

        if has_sort {
            let order = clamp_sort_order(body.get("sortOrder"));
            let w = state
                .db
                .write({
                    let id = id.clone();
                    move |tx| {
                        tx.execute(
                            "update video_collections set sort_order = ?1 where id = ?2",
                            params![order, id],
                        )?;
                        Ok(())
                    }
                })
                .await;
            if let Err(e) = w {
                return internal(&rid, e);
            }
        }

        let updated = state
            .db
            .read({
                let id = id.clone();
                let uid = uid.clone();
                move |conn| Ok(read_collection(conn, &id, &uid)?)
            })
            .await;
        return match updated {
            Ok(Some(row)) => json_ok(collection_out(&row)),
            Ok(None) => json_ok(collection_out(&existing)),
            Err(e) => internal(&rid, e),
        };
    }

    let id = new_id();
    let kind = match body.get("kind").and_then(|v| v.as_str()) {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => "custom".to_string(),
    };
    let desc: Option<String> = match body.get("description") {
        Some(Json::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        }
        _ => None,
    };
    let sort_order = clamp_sort_order(body.get("sortOrder"));
    let w = state
        .db
        .write({
            let id = id.clone();
            let uid = uid.clone();
            let name = name.clone();
            let kind = kind.clone();
            let desc = desc.clone();
            move |tx| {
                tx.execute(
                    "insert into video_collections
                       (id, uid, name, kind, description, sort_order, created_at, updated_at)
                     values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
                    params![id, uid, name, kind, desc, sort_order, ts],
                )?;
                Ok(())
            }
        })
        .await;
    if let Err(e) = w {
        return internal(&rid, e);
    }
    let created = state
        .db
        .read({
            let id = id.clone();
            let uid = uid.clone();
            move |conn| Ok(read_collection(conn, &id, &uid)?)
        })
        .await;
    match created {
        Ok(Some(row)) => json_ok(collection_out(&row)),
        Ok(None) => json_ok(json!({
            "id": id,
            "name": name,
            "kind": kind,
            "items": 0,
            "createdAt": ts,
            "updatedAt": ts,
            "description": desc,
            "coverItemId": Json::Null,
            "sortOrder": sort_order,
        })),
        Err(e) => internal(&rid, e),
    }
}

fn clamp_sort_order(v: Option<&Json>) -> i64 {
    let raw = match v {
        Some(x) => js_number(Some(x)),
        None => 0.0,
    };
    let n = if raw.is_finite() && raw != 0.0 {
        raw
    } else {
        0.0
    };
    n.clamp(0.0, 99999.0).trunc() as i64
}

async fn remove(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = field_str(&body, "id");
    if id.is_empty() {
        return not_found(&rid, "collection not found");
    }
    let uid = uid_of(&req);
    let exists = state
        .db
        .read({
            let id = id.clone();
            let uid = uid.clone();
            move |conn| {
                let mut stmt =
                    conn.prepare("select id from video_collections where id = ?1 and uid = ?2")?;
                let mut rows = stmt.query(params![id, uid])?;
                Ok(rows.next()?.is_some())
            }
        })
        .await;
    match exists {
        Ok(false) => return not_found(&rid, "collection not found"),
        Ok(true) => {}
        Err(e) => return internal(&rid, e),
    }
    let w = state
        .db
        .write({
            let id = id.clone();
            let uid = uid.clone();
            move |tx| {
                tx.execute(
                    "delete from video_collection_items where collection_id = ?1",
                    params![id],
                )?;
                tx.execute(
                    "delete from video_collections where id = ?1 and uid = ?2",
                    params![id, uid],
                )?;
                Ok(())
            }
        })
        .await;
    match w {
        Ok(()) => json_ok(json!({ "ok": true })),
        Err(e) => internal(&rid, e),
    }
}

async fn merge(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let source_id = field_str(&body, "sourceId");
    let target_id = field_str(&body, "targetId");
    if source_id.is_empty() || target_id.is_empty() {
        return bad(&rid, "sourceId/targetId required");
    }
    if source_id == target_id {
        return bad(&rid, "cannot merge into itself");
    }
    let uid = uid_of(&req);
    let found = state
        .db
        .read({
            let source_id = source_id.clone();
            let target_id = target_id.clone();
            let uid = uid.clone();
            move |conn| {
                let mut stmt = conn.prepare(
                    "select id from video_collections
                      where id in (?1, ?2) and uid = ?3",
                )?;
                let mut rows = stmt.query(params![source_id, target_id, uid])?;
                let mut ids: Vec<String> = Vec::new();
                while let Some(r) = rows.next()? {
                    ids.push(opt_str(r, "id")?.unwrap_or_default());
                }
                Ok(ids)
            }
        })
        .await;
    let ids = match found {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    if !ids.contains(&source_id) || !ids.contains(&target_id) {
        return not_found(&rid, "collection not found");
    }
    let ts = now_secs();
    let w = state
        .db
        .write({
            let source_id = source_id.clone();
            let target_id = target_id.clone();
            let uid = uid.clone();
            move |tx| {
                tx.execute(
                    "insert or ignore into video_collection_items (collection_id, item_id, added_at)
                     select ?1, item_id, added_at from video_collection_items where collection_id = ?2",
                    params![target_id, source_id],
                )?;
                tx.execute(
                    "delete from video_collection_items where collection_id = ?1",
                    params![source_id],
                )?;
                tx.execute(
                    "delete from video_collections where id = ?1 and uid = ?2",
                    params![source_id, uid],
                )?;
                tx.execute(
                    "update video_collections set updated_at = ?1 where id = ?2 and uid = ?3",
                    params![ts, target_id, uid],
                )?;
                Ok(())
            }
        })
        .await;
    if let Err(e) = w {
        return internal(&rid, e);
    }
    let updated = state
        .db
        .read({
            let target_id = target_id.clone();
            let uid = uid.clone();
            move |conn| Ok(read_collection(conn, &target_id, &uid)?)
        })
        .await;
    match updated {
        Ok(Some(row)) => json_ok(collection_out(&row)),
        Ok(None) => not_found(&rid, "collection not found"),
        Err(e) => internal(&rid, e),
    }
}

fn basic_collection(
    conn: &Connection,
    id: &str,
    uid: &str,
) -> rusqlite::Result<Option<(String, String)>> {
    let mut stmt =
        conn.prepare("select id, name from video_collections where id = ?1 and uid = ?2")?;
    let mut rows = stmt.query(params![id, uid])?;
    match rows.next()? {
        Some(r) => Ok(Some((
            opt_str(r, "id")?.unwrap_or_default(),
            opt_str(r, "name")?.unwrap_or_default(),
        ))),
        None => Ok(None),
    }
}

async fn items_get(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let query = parse_query(req.uri().query());
    let id = query_str(&query, "id");
    if id.is_empty() {
        return not_found(&rid, "collection not found");
    }
    let payload = crate::video::payload_of(&req);
    let uid = payload.sub.clone();
    let col = state
        .db
        .read({
            let id = id.clone();
            let uid = uid.clone();
            move |conn| Ok(basic_collection(conn, &id, &uid)?)
        })
        .await;
    let (cid, cname) = match col {
        Ok(Some(v)) => v,
        Ok(None) => return not_found(&rid, "collection not found"),
        Err(e) => return internal(&rid, e),
    };
    let vis = visibility_of(&state.config, &payload);
    let cards = state
        .db
        .read({
            let cid = cid.clone();
            move |conn| Ok(collection_item_cards(conn, &cid, &uid, &vis)?)
        })
        .await;
    match cards {
        Ok(items) => json_ok(json!({ "id": cid, "name": cname, "items": items })),
        Err(e) => internal(&rid, e),
    }
}

async fn items_set(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = field_str(&body, "id");
    let payload = crate::video::payload_of(&req);
    let uid = payload.sub.clone();
    let col = state
        .db
        .read({
            let id = id.clone();
            let uid = uid.clone();
            move |conn| Ok(basic_collection(conn, &id, &uid)?)
        })
        .await;
    let (cid, cname) = match col {
        Ok(Some(v)) => v,
        Ok(None) => return not_found(&rid, "collection not found"),
        Err(e) => return internal(&rid, e),
    };
    let ids: Vec<String> = match body.get("itemIds") {
        Some(Json::Array(arr)) => arr
            .iter()
            .map(|x| js_string(Some(x)))
            .filter(|s| !s.is_empty())
            .collect(),
        _ => Vec::new(),
    };
    let action_remove = body.get("action").and_then(|v| v.as_str()) == Some("remove");
    let ts = now_secs();
    let w = state
        .db
        .write({
            let cid = cid.clone();
            move |tx| {
                for item_id in &ids {
                    if action_remove {
                        tx.execute(
                            "delete from video_collection_items
                              where collection_id = ?1 and item_id = ?2",
                            params![cid, item_id],
                        )?;
                    } else {
                        tx.execute(
                            "insert into video_collection_items (collection_id, item_id, added_at)
                             values (?1, ?2, ?3)
                             on conflict(collection_id, item_id) do nothing",
                            params![cid, item_id, ts],
                        )?;
                    }
                }
                tx.execute(
                    "update video_collections set updated_at = ?1 where id = ?2",
                    params![ts, cid],
                )?;
                Ok(())
            }
        })
        .await;
    if let Err(e) = w {
        return internal(&rid, e);
    }
    let vis = visibility_of(&state.config, &payload);
    let cards = state
        .db
        .read({
            let cid = cid.clone();
            move |conn| Ok(collection_item_cards(conn, &cid, &uid, &vis)?)
        })
        .await;
    match cards {
        Ok(items) => json_ok(json!({ "id": cid, "name": cname, "items": items })),
        Err(e) => internal(&rid, e),
    }
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new()
        .route("/api/v1/video/collections", get(list))
        .route("/api/v1/video/collections/upsert", post(upsert))
        .route("/api/v1/video/collections/delete", post(remove))
        .route("/api/v1/video/collections/merge", post(merge))
        .route(
            "/api/v1/video/collections/items",
            get(items_get).post(items_set),
        )
}

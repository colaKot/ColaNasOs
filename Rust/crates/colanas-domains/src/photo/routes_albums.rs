//! 相册 8 路由 + 智能规则 / 交叉筛选 6 路由。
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

use super::album_rules::{
    backfill_album_by_rules, normalize_album_rules_json, parse_album_rules, parse_rules_value,
    serialize_album_rules,
};
use super::state::{favorite_expr, not_trashed, only_favorite, owner_scope};
use super::util::{
    album_from_row, decode_cursor, encode_cursor, item_from_row, js_num, like_pattern, limit_of,
    new_id, now_sec, q, str_of, unique_ids,
};

pub fn load_album_blocking(conn: &Connection, id: &str, owner: &str) -> Option<Value> {
    let sql = format!(
        "select a.id, a.name, a.owner_id, a.created_at,
                a.description, a.cover_item_id, a.sort_order, a.rules_json,
                (select count(*) from photo_album_items m where m.album_id=a.id) as items,
                coalesce(
                  (select i.rel_path from photo_album_items m join photo_items i on i.id=m.item_id
                    where m.album_id=a.id and i.id=a.cover_item_id),
                  (select i.rel_path from photo_album_items m join photo_items i on i.id=m.item_id
                    where m.album_id=a.id order by m.added_at, i.id limit 1)
                ) as cover_path
           from photo_albums a where a.id={} and a.owner_id={}",
        q(id),
        q(owner)
    );
    let mut st = conn.prepare(&sql).ok()?;
    let mut rows = st.query_map([], album_from_row).ok()?;
    rows.next().and_then(|r| r.ok())
}

pub(crate) async fn load_album(state: &KernelState, id: &str, owner: &str) -> Option<Value> {
    let id = id.to_string();
    let owner = owner.to_string();
    state
        .db
        .read(move |conn| Ok(load_album_blocking(conn, &id, &owner)))
        .await
        .ok()
        .flatten()
}

pub async fn albums_create(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = crate::video::uid_of(&req);
    let body = body_json(&req);
    let name = str_of(body.get("name")).trim().to_string();
    if name.is_empty() {
        return error_response(&ApiError::bad_request("name required"), &rid);
    }
    let now = now_sec();
    let id = new_id();
    let rules = parse_rules_value(body.get("rules"));
    let rules_json = serialize_album_rules(&rules);
    let item_ids = unique_ids(body.get("itemIds"), 500);
    let cover_item = match body.get("coverItemId") {
        Some(Value::String(s)) if !s.is_empty() && item_ids.contains(s) => Some(s.clone()),
        _ => None,
    };
    let id_c = id.clone();
    let owner_c = owner.clone();
    let name_c = name.clone();
    let items_c = item_ids.clone();
    let cover_c = cover_item.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into photo_albums (id,name,owner_id,created_at,updated_at,cover_item_id,rules_json)
                 values (?1,?2,?3,?4,?4,?5,?6)",
                rusqlite::params![id_c, name_c, owner_c, now, cover_c, rules_json],
            )?;
            for chunk in items_c.chunks(200) {
                let vals = chunk
                    .iter()
                    .map(|item| format!("({}, {}, {})", super::util::q(&id_c), super::util::q(item), now))
                    .collect::<Vec<_>>()
                    .join(",");
                tx.execute(
                    &format!(
                        "insert or ignore into photo_album_items (album_id,item_id,added_at) values {vals}"
                    ),
                    [],
                )?;
            }
            Ok(())
        })
        .await;
    if !rules.is_empty() {
        let id2 = id.clone();
        let owner2 = owner.clone();
        let rules2 = rules.clone();
        let _ = state
            .db
            .write(move |tx| Ok(backfill_album_by_rules(tx, &id2, &rules2, &owner2)?))
            .await;
    }
    if let Some(album) = load_album(&state, &id, &owner).await {
        return json_ok(album);
    }
    json_ok(json!({
        "id": id,
        "name": name,
        "items": 0,
        "coverPath": Value::Null,
        "createdAt": now,
        "description": Value::Null,
        "coverItemId": cover_item,
        "sortOrder": 0,
        "rules": rules,
        "ruleCount": rules.len(),
    }))
}

pub async fn albums_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let owner = crate::video::uid_of(&req);
    let sql = format!(
        "select a.id, a.name, a.owner_id, a.created_at, a.description, a.cover_item_id,
                a.sort_order, a.rules_json,
                (select count(*) from photo_album_items m where m.album_id=a.id) as items,
                coalesce(
                  (select i.rel_path from photo_album_items m join photo_items i on i.id=m.item_id
                    where m.album_id=a.id and i.id=a.cover_item_id),
                  (select i.rel_path from photo_album_items m join photo_items i on i.id=m.item_id
                    where m.album_id=a.id order by m.added_at, i.id limit 1)
                ) as cover_path
           from photo_albums a where a.owner_id={} order by a.sort_order asc, a.created_at desc, a.id limit 200",
        q(&owner)
    );
    let items = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&sql)?;
            let rows = st.query_map([], album_from_row)?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    json_ok(json!({"items": items}))
}

pub async fn albums_update(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = crate::video::uid_of(&req);
    let body = body_json(&req);
    let album_id = str_of(body.get("albumId"));
    let album = if album_id.is_empty() {
        None
    } else {
        load_album(&state, &album_id, &owner).await
    };
    let Some(album) = album else {
        return error_response(&ApiError::not_found("album not found"), &rid);
    };
    let album_id = album
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let now = now_sec();
    if let Some(v) = body.get("name") {
        let name = str_of(Some(v)).trim().to_string();
        if name.is_empty() {
            return error_response(&ApiError::bad_request("name required"), &rid);
        }
        let id_c = album_id.clone();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    &format!(
                        "update photo_albums set name={} where id={}",
                        q(&name),
                        q(&id_c)
                    ),
                    [],
                )?;
                Ok(())
            })
            .await;
    }
    if let Some(v) = body.get("description") {
        let desc: Option<String> = if v.is_null() {
            None
        } else {
            let t = str_of(Some(v)).trim().to_string();
            if t.is_empty() { None } else { Some(t) }
        };
        let id_c = album_id.clone();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    &format!(
                        "update photo_albums set description={} where id={}",
                        match &desc {
                            Some(s) => q(s),
                            None => "null".into(),
                        },
                        q(&id_c)
                    ),
                    [],
                )?;
                Ok(())
            })
            .await;
    }
    if let Some(v) = body.get("coverItemId") {
        let cover_id: Option<String> = if v.is_null() {
            None
        } else {
            let s = str_of(Some(v));
            if s.is_empty() { None } else { Some(s) }
        };
        if let Some(cid) = &cover_id {
            let id_c = album_id.clone();
            let cid_c = cid.clone();
            let n: i64 = state
                .db
                .read(move |conn| {
                    conn.query_row(
                        &format!(
                            "select count(*) from photo_album_items where album_id={} and item_id={}",
                            q(&id_c),
                            q(&cid_c)
                        ),
                        [],
                        |r| r.get(0),
                    )
                    .map_err(Into::into)
                })
                .await
                .unwrap_or(0);
            if n == 0 {
                return error_response(
                    &ApiError::bad_request("cover must be a member of the album"),
                    &rid,
                );
            }
        }
        let id_c = album_id.clone();
        let cover_sql = match &cover_id {
            Some(s) => q(s),
            None => "null".into(),
        };
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    &format!(
                        "update photo_albums set cover_item_id={cover_sql} where id={}",
                        q(&id_c)
                    ),
                    [],
                )?;
                Ok(())
            })
            .await;
    }
    if let Some(v) = body.get("sortOrder") {
        let order = js_num(Some(v)).unwrap_or(0.0).trunc() as i64;
        let order = order.clamp(0, 99999);
        let id_c = album_id.clone();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    &format!(
                        "update photo_albums set sort_order={order} where id={}",
                        q(&id_c)
                    ),
                    [],
                )?;
                Ok(())
            })
            .await;
    }
    let old_rules_json = album
        .get("rules")
        .map(|v| serialize_album_rules(&parse_rules_value(Some(v))))
        .unwrap_or_else(|| "[]".into());
    let mut rules_changed = false;
    let mut next_rules = parse_rules_value(album.get("rules"));
    if let Some(v) = body.get("rules") {
        next_rules = parse_rules_value(Some(v));
        let next_json = serialize_album_rules(&next_rules);
        if old_rules_json != next_json {
            let id_c = album_id.clone();
            let nj = next_json.clone();
            let _ = state
                .db
                .write(move |tx| {
                    tx.execute(
                        &format!(
                            "update photo_albums set rules_json={} where id={}",
                            q(&nj),
                            q(&id_c)
                        ),
                        [],
                    )?;
                    Ok(())
                })
                .await;
            rules_changed = true;
        }
    }
    let id_c = album_id.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                &format!(
                    "update photo_albums set updated_at={now} where id={}",
                    q(&id_c)
                ),
                [],
            )?;
            Ok(())
        })
        .await;
    if rules_changed && !next_rules.is_empty() {
        let id_c = album_id.clone();
        let owner_c = owner.clone();
        let rules_c = next_rules.clone();
        let _ = state
            .db
            .write(move |tx| Ok(backfill_album_by_rules(tx, &id_c, &rules_c, &owner_c)?))
            .await;
    }
    match load_album(&state, &album_id, &owner).await {
        Some(v) => json_ok(v),
        None => json_ok(album),
    }
}

pub async fn albums_reapply(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = crate::video::uid_of(&req);
    let body = body_json(&req);
    let album_id = str_of(body.get("albumId"));
    let album = if album_id.is_empty() {
        None
    } else {
        load_album(&state, &album_id, &owner).await
    };
    let Some(album) = album else {
        return error_response(&ApiError::not_found("album not found"), &rid);
    };
    let rules = parse_rules_value(album.get("rules"));
    if !rules.is_empty() {
        let id_c = album
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let owner_c = owner.clone();
        let rules_c = rules.clone();
        let _ = state
            .db
            .write(move |tx| Ok(backfill_album_by_rules(tx, &id_c, &rules_c, &owner_c)?))
            .await;
    }
    let id = album
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    match load_album(&state, &id, &owner).await {
        Some(v) => json_ok(v),
        None => json_ok(album),
    }
}

pub async fn albums_items(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = crate::video::uid_of(&req);
    let query = parse_query(req.uri().query());
    let album_id = match query.get("albumId") {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let album = if album_id.is_empty() {
        None
    } else {
        load_album(&state, &album_id, &owner).await
    };
    let Some(album) = album else {
        return error_response(&ApiError::not_found("album not found"), &rid);
    };
    let cursor_raw = match query.get("cursor") {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let cur = decode_cursor(&cursor_raw);
    if !cursor_raw.is_empty() && cur.is_none() {
        return error_response(&ApiError::bad_request("invalid cursor"), &rid);
    }
    let limit = limit_of(query.get("limit"), 60, 200);
    let album_id = album
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let mut where_sql = format!(
        "m.album_id={} and {}",
        q(&album_id),
        not_trashed("i", &owner)
    );
    if let Some((t, id)) = &cur {
        where_sql.push_str(&format!(
            " and (i.taken_at < {t} or (i.taken_at={t} and i.id > {}))",
            q(id)
        ));
    }
    let sql = format!(
        "select i.*, {} as user_favorite from photo_album_items m join photo_items i on i.id=m.item_id
          where {where_sql} order by i.taken_at desc, i.id asc limit {}",
        favorite_expr("i", &owner),
        limit + 1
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
    let has_more = rows.len() as i64 > limit;
    let page_len = rows.len().min(limit as usize);
    let items: Vec<Value> = rows[..page_len].to_vec();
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

pub async fn albums_add(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = crate::video::uid_of(&req);
    let body = body_json(&req);
    let album_id = str_of(body.get("albumId"));
    let album = if album_id.is_empty() {
        None
    } else {
        load_album(&state, &album_id, &owner).await
    };
    let Some(album) = album else {
        return error_response(&ApiError::not_found("album not found"), &rid);
    };
    let id = album
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let ids = unique_ids(body.get("itemIds"), 500);
    let now = now_sec();
    let _ = state
        .db
        .write(move |tx| {
            for chunk in ids.chunks(200) {
                let vals = chunk
                    .iter()
                    .map(|item| format!("({}, {}, {now})", q(&id), q(item)))
                    .collect::<Vec<_>>()
                    .join(",");
                tx.execute(
                    &format!(
                        "insert or ignore into photo_album_items (album_id,item_id,added_at) values {vals}"
                    ),
                    [],
                )?;
            }
            tx.execute(
                &format!("update photo_albums set updated_at={now} where id={}", q(&id)),
                [],
            )?;
            Ok(())
        })
        .await;
    json_ok(json!({"ok": true}))
}

pub async fn albums_remove(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = crate::video::uid_of(&req);
    let body = body_json(&req);
    let album_id = str_of(body.get("albumId"));
    let album = if album_id.is_empty() {
        None
    } else {
        load_album(&state, &album_id, &owner).await
    };
    let Some(album) = album else {
        return error_response(&ApiError::not_found("album not found"), &rid);
    };
    let id = album
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let ids = unique_ids(body.get("itemIds"), 500);
    let now = now_sec();
    let _ = state
        .db
        .write(move |tx| {
            for chunk in ids.chunks(200) {
                let list = super::util::in_list(chunk);
                tx.execute(
                    &format!(
                        "delete from photo_album_items where album_id={} and item_id in {list}",
                        q(&id)
                    ),
                    [],
                )?;
            }
            tx.execute(
                &format!(
                    "update photo_albums set updated_at={now} where id={}",
                    q(&id)
                ),
                [],
            )?;
            Ok(())
        })
        .await;
    json_ok(json!({"ok": true}))
}

pub async fn albums_delete(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = crate::video::uid_of(&req);
    let body = body_json(&req);
    let album_id = str_of(body.get("albumId"));
    let album = if album_id.is_empty() {
        None
    } else {
        load_album(&state, &album_id, &owner).await
    };
    let Some(album) = album else {
        return error_response(&ApiError::not_found("album not found"), &rid);
    };
    let id = album
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                &format!("delete from photo_album_items where album_id={}", q(&id)),
                [],
            )?;
            tx.execute(&format!("delete from photo_albums where id={}", q(&id)), [])?;
            Ok(())
        })
        .await;
    json_ok(json!({"ok": true}))
}

// ------------------------------------------------------------------ smart rules

fn condition_num(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() { None } else { t.parse().ok() }
        }
        _ => None,
    }
}

fn has_condition(c: &Map<String, Value>) -> bool {
    let truthy = |k: &str| matches!(c.get(k), Some(Value::String(s)) if !s.is_empty());
    if truthy("scene") || truthy("activity") || truthy("faceClusterId") {
        return true;
    }
    if matches!(c.get("place"), Some(Value::Object(_))) {
        return true;
    }
    if c.get("from").map(|v| !v.is_null()).unwrap_or(false)
        || c.get("to").map(|v| !v.is_null()).unwrap_or(false)
    {
        return true;
    }
    matches!(c.get("favorite"), Some(Value::Bool(true)))
}

fn parse_conditions_json(raw: &str) -> Map<String, Value> {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

fn condition_where(c: &Map<String, Value>, owner: &str) -> String {
    let mut parts = Vec::new();
    if let Some(s) = c
        .get("scene")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        parts.push(format!(
            "exists (select 1 from photo_scenes s where s.photo_id=i.id and s.label={})",
            q(s)
        ));
    }
    if let Some(s) = c
        .get("activity")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        parts.push(format!(
            "exists (select 1 from photo_activities a where a.photo_id=i.id and a.label={} and a.score >= 0.078)",
            q(s)
        ));
    }
    if let Some(s) = c
        .get("faceClusterId")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        parts.push(format!(
            "exists (select 1 from photo_faces f where f.photo_id=i.id and f.cluster_id={})",
            q(s)
        ));
    }
    if let Some(f) = condition_num(c.get("from")) {
        parts.push(format!("i.taken_at >= {}", f.trunc() as i64));
    }
    if let Some(t) = condition_num(c.get("to")) {
        parts.push(format!("i.taken_at <= {}", t.trunc() as i64));
    }
    if matches!(c.get("favorite"), Some(Value::Bool(true))) {
        parts.push(only_favorite("i", owner));
    }
    if let Some(Value::Object(p)) = c.get("place") {
        let latitude = condition_num(p.get("latitude")).unwrap_or(0.0);
        let longitude = condition_num(p.get("longitude")).unwrap_or(0.0);
        let radius = condition_num(p.get("radiusKm"))
            .filter(|x| x.is_finite() && *x != 0.0)
            .unwrap_or(10.0)
            .clamp(0.1, 500.0);
        let d_lat = radius / 111.32;
        let cos = ((latitude * std::f64::consts::PI / 180.0).cos())
            .abs()
            .max(0.01);
        let d_lng = radius / (111.32 * cos);
        parts.push(format!(
            "i.latitude is not null and i.longitude is not null and i.latitude between {} and {} and i.longitude between {} and {}",
            latitude - d_lat,
            latitude + d_lat,
            longitude - d_lng,
            longitude + d_lng
        ));
    }
    if parts.is_empty() {
        "1 = 1".into()
    } else {
        parts.join(" and ")
    }
}

fn where_of(owner: &str, c: &Map<String, Value>) -> String {
    format!(
        "{} and {} and ({})",
        not_trashed("i", owner),
        owner_scope("i", owner),
        condition_where(c, owner)
    )
}

fn stats_of(conn: &Connection, owner: &str, c: &Map<String, Value>) -> (i64, Option<String>) {
    let where_sql = where_of(owner, c);
    let count: i64 = conn
        .query_row(
            &format!("select count(*) from photo_items i where {where_sql}"),
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let cover: Option<String> = conn
        .query_row(
            &format!(
                "select i.rel_path from photo_items i where {where_sql} order by i.taken_at desc, i.id limit 1"
            ),
            [],
            |r| r.get(0),
        )
        .ok();
    (count, cover)
}

struct RuleRow {
    id: String,
    owner_id: String,
    name: String,
    conditions: String,
    created_at: i64,
    updated_at: i64,
}

fn rule_out(row: &RuleRow, items: i64, cover: Option<String>) -> Value {
    json!({
        "id": row.id,
        "name": row.name,
        "conditions": Value::Object(parse_conditions_json(&row.conditions)),
        "items": items,
        "coverPath": cover,
        "createdAt": row.created_at,
        "updatedAt": row.updated_at,
    })
}

fn load_owned_rule(conn: &Connection, id: &str, owner: &str) -> Option<RuleRow> {
    let sql = format!(
        "select id,owner_id,name,conditions,created_at,updated_at from photo_smart_rules
          where id={} and owner_id={}",
        q(id),
        q(owner)
    );
    let mut st = conn.prepare(&sql).ok()?;
    let mut rows = st
        .query_map([], |r| {
            Ok(RuleRow {
                id: r.get(0)?,
                owner_id: r.get(1)?,
                name: r.get(2)?,
                conditions: r.get(3)?,
                created_at: r.get(4)?,
                updated_at: r.get(5)?,
            })
        })
        .ok()?;
    rows.next().and_then(|x| x.ok())
}

async fn load_owned(state: &KernelState, id: &str, owner: &str) -> Option<RuleRow> {
    let id = id.to_string();
    let owner = owner.to_string();
    state
        .db
        .read(move |conn| Ok(load_owned_rule(conn, &id, &owner)))
        .await
        .ok()
        .flatten()
}

pub async fn smart_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let owner = crate::video::uid_of(&req);
    let sql = format!(
        "select id,owner_id,name,conditions,created_at,updated_at from photo_smart_rules
          where owner_id={} order by created_at desc, id limit 200",
        q(&owner)
    );
    let out = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&sql)?;
            let rows = st.query_map([], |r| {
                Ok(RuleRow {
                    id: r.get(0)?,
                    owner_id: r.get(1)?,
                    name: r.get(2)?,
                    conditions: r.get(3)?,
                    created_at: r.get(4)?,
                    updated_at: r.get(5)?,
                })
            })?;
            let mut items = Vec::new();
            for row in rows {
                let row = row?;
                let c = parse_conditions_json(&row.conditions);
                let (n, cover) = stats_of(conn, &owner, &c);
                items.push(rule_out(&row, n, cover));
            }
            Ok(json!({"items": items}))
        })
        .await;
    match out {
        Ok(v) => json_ok(v),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &request_id_of(&req)),
    }
}

pub async fn smart_create(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = crate::video::uid_of(&req);
    let body = body_json(&req);
    let name = str_of(body.get("name")).trim().to_string();
    if name.is_empty() {
        return error_response(&ApiError::bad_request("name required"), &rid);
    }
    let conditions_map = match body.get("conditions") {
        Some(Value::Object(m)) => m.clone(),
        _ => Map::new(),
    };
    if !has_condition(&conditions_map) {
        return error_response(&ApiError::bad_request("conditions required"), &rid);
    }
    if let (Some(f), Some(t)) = (
        condition_num(conditions_map.get("from")),
        condition_num(conditions_map.get("to")),
    ) {
        if f > t {
            return error_response(&ApiError::bad_request("from must be <= to"), &rid);
        }
    }
    let id = new_id();
    let ts = now_sec();
    let conditions_json = serde_json::to_string(&Value::Object(conditions_map.clone()))
        .unwrap_or_else(|_| "{}".into());
    let id_c = id.clone();
    let owner_c = owner.clone();
    let name_c = name.clone();
    let cj = conditions_json.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into photo_smart_rules (id,owner_id,name,conditions,created_at,updated_at)
                 values (?1,?2,?3,?4,?5,?5)",
                rusqlite::params![id_c, owner_c, name_c, cj, ts],
            )?;
            Ok(())
        })
        .await;
    let owner2 = owner.clone();
    let (n, cover) = state
        .db
        .read(move |conn| Ok(stats_of(conn, &owner2, &conditions_map)))
        .await
        .unwrap_or((0, None));
    let row = RuleRow {
        id,
        owner_id: owner,
        name,
        conditions: conditions_json,
        created_at: ts,
        updated_at: ts,
    };
    json_ok(rule_out(&row, n, cover))
}

pub async fn smart_update(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = crate::video::uid_of(&req);
    let body = body_json(&req);
    let id = str_of(body.get("id"));
    let row = load_owned(&state, &id, &owner).await;
    let Some(row) = row else {
        return error_response(&ApiError::not_found("rule not found"), &rid);
    };
    let name = match body.get("name") {
        Some(Value::Null) => String::new(),
        Some(v) => str_of(Some(v)).trim().to_string(),
        None => row.name.clone(),
    };
    if name.is_empty() {
        return error_response(&ApiError::bad_request("name required"), &rid);
    }
    let conditions_map = match body.get("conditions") {
        Some(Value::Object(m)) => m.clone(),
        Some(Value::Null) => Map::new(),
        Some(_) => Map::new(),
        None => parse_conditions_json(&row.conditions),
    };
    if !has_condition(&conditions_map) {
        return error_response(&ApiError::bad_request("conditions required"), &rid);
    }
    if let (Some(f), Some(t)) = (
        condition_num(conditions_map.get("from")),
        condition_num(conditions_map.get("to")),
    ) {
        if f > t {
            return error_response(&ApiError::bad_request("from must be <= to"), &rid);
        }
    }
    let ts = now_sec();
    let conditions_json = serde_json::to_string(&Value::Object(conditions_map.clone()))
        .unwrap_or_else(|_| "{}".into());
    let row_id = row.id.clone();
    let owner_c = owner.clone();
    let name_c = name.clone();
    let cj = conditions_json.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "update photo_smart_rules set name=?1, conditions=?2, updated_at=?3 where id=?4 and owner_id=?5",
                rusqlite::params![name_c, cj, ts, row_id, owner_c],
            )?;
            Ok(())
        })
        .await;
    let owner2 = owner.clone();
    let (n, cover) = state
        .db
        .read(move |conn| Ok(stats_of(conn, &owner2, &conditions_map)))
        .await
        .unwrap_or((0, None));
    let out_row = RuleRow {
        id: row.id,
        owner_id: owner,
        name,
        conditions: conditions_json,
        created_at: row.created_at,
        updated_at: ts,
    };
    json_ok(rule_out(&out_row, n, cover))
}

pub async fn smart_delete(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = crate::video::uid_of(&req);
    let body = body_json(&req);
    let id = str_of(body.get("id"));
    let Some(row) = load_owned(&state, &id, &owner).await else {
        return error_response(&ApiError::not_found("rule not found"), &rid);
    };
    let row_id = row.id.clone();
    let owner_c = owner.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                &format!(
                    "delete from photo_smart_rules where id={} and owner_id={}",
                    q(&row_id),
                    q(&owner_c)
                ),
                [],
            )?;
            Ok(())
        })
        .await;
    json_ok(json!({"ok": true}))
}

pub async fn smart_items(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = crate::video::uid_of(&req);
    let query = parse_query(req.uri().query());
    let id = match query.get("id") {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let Some(row) = load_owned(&state, &id, &owner).await else {
        return error_response(&ApiError::not_found("rule not found"), &rid);
    };
    let limit = limit_of(query.get("limit"), 60, 200);
    let cursor_raw = match query.get("cursor") {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let cur = decode_cursor(&cursor_raw);
    let c = parse_conditions_json(&row.conditions);
    let mut where_sql = where_of(&owner, &c);
    if let Some((t, id)) = cur {
        where_sql.push_str(&format!(
            " and (i.taken_at < {t} or (i.taken_at={t} and i.id > {}))",
            q(&id)
        ));
    }
    let sql = format!(
        "select i.*, {} as user_favorite from photo_items i where {where_sql}
          order by i.taken_at desc, i.id limit {}",
        favorite_expr("i", &owner),
        limit + 1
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
    let has_more = rows.len() as i64 > limit;
    let page_len = rows.len().min(limit as usize);
    let items: Vec<Value> = rows[..page_len].to_vec();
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

pub async fn filter(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = crate::video::uid_of(&req);
    let body = body_json(&req);
    let c = match body.get("conditions") {
        Some(Value::Object(m)) => m.clone(),
        _ => Map::new(),
    };
    let kw = str_of(body.get("q")).trim().to_string();
    if !has_condition(&c) && kw.is_empty() {
        return json_ok(json!({"items": [], "nextCursor": Value::Null}));
    }
    let limit = limit_of(body.get("limit"), 60, 200);
    let cursor_raw = str_of(body.get("cursor"));
    let cur = decode_cursor(&cursor_raw);
    let has_cur = cur.is_some();
    if !cursor_raw.is_empty() && cur.is_none() {
        return error_response(&ApiError::bad_request("invalid cursor"), &rid);
    }
    let asc = str_of(body.get("order")) == "asc";
    let mut where_sql = where_of(&owner, &c);
    if !kw.is_empty() {
        let lp = like_pattern(&kw);
        where_sql.push_str(&format!(
            " and (i.rel_path like {} escape '\\' or exists (select 1 from photo_ocr o where o.photo_id=i.id and o.text like {} escape '\\'))",
            q(&lp),
            q(&lp)
        ));
    }
    if let Some((t, id)) = &cur {
        if asc {
            where_sql.push_str(&format!(
                " and (i.taken_at > {t} or (i.taken_at={t} and i.id > {}))",
                q(id)
            ));
        } else {
            where_sql.push_str(&format!(
                " and (i.taken_at < {t} or (i.taken_at={t} and i.id < {}))",
                q(id)
            ));
        }
    }
    let dir = if asc { "asc" } else { "desc" };
    let sql = format!(
        "select i.*, {} as user_favorite from photo_items i where {where_sql}
          order by i.taken_at {dir}, i.id {dir} limit {}",
        favorite_expr("i", &owner),
        limit + 1
    );
    let owner2 = owner.clone();
    let where_count = where_of(&owner, &c);
    let kw_c = kw.clone();
    let count_sql = format!(
        "select count(*) from photo_items i where {where_count}{}",
        if kw_c.is_empty() {
            String::new()
        } else {
            let lp = like_pattern(&kw_c);
            format!(
                " and (i.rel_path like {} escape '\\' or exists (select 1 from photo_ocr o where o.photo_id=i.id and o.text like {} escape '\\'))",
                q(&lp),
                q(&lp)
            )
        }
    );
    let data = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], item_from_row)?;
            let mut rows = Vec::new();
            for r in mapped {
                rows.push(r?);
            }
            let total: i64 = if !has_cur {
                conn.query_row(&count_sql, [], |r| r.get(0)).unwrap_or(0)
            } else {
                -1
            };
            let _ = &owner2;
            Ok((rows, total))
        })
        .await
        .unwrap_or((Vec::new(), 0));
    let (rows, total) = data;
    let has_more = rows.len() as i64 > limit;
    let page_len = rows.len().min(limit as usize);
    let items: Vec<Value> = rows[..page_len].to_vec();
    let next_cursor = if has_more && page_len > 0 {
        let last = &items[page_len - 1];
        Some(encode_cursor(
            last.get("takenAt").and_then(|v| v.as_i64()).unwrap_or(0),
            last.get("id").and_then(|v| v.as_str()).unwrap_or(""),
        ))
    } else {
        None
    };
    let mut obj = Map::new();
    obj.insert("items".into(), Value::Array(items));
    obj.insert(
        "nextCursor".into(),
        next_cursor.map(Value::String).unwrap_or(Value::Null),
    );
    if !has_cur {
        obj.insert("total".into(), json!(total));
    }
    json_ok(Value::Object(obj))
}

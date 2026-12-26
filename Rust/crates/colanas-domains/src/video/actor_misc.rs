//! 演员本地工具：
//! `POST /api/v1/video/jp_actor/rebuild`（迁移自 `jp-routes.ts` / `jp-links.ts`）
//! `POST /api/v1/video/actor/avatars`（迁移自 `routes/items.ts` 演职人员头像/档案批量口）。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::post;
use colanas_core::error::ApiError;
use colanas_core::json_util::{js_number, js_string};
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use serde_json::{Map, Value, json};

use crate::video::actor_avatars::actor_avatar_url_of;
use crate::video::actors::{actor_key, parse_actor_names};
use crate::video::util::now_secs;

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

fn profile_num(v: Option<&Value>) -> i64 {
    let n = js_number(v);
    if n.is_finite() && n > 0.0 {
        (n + 0.5).floor() as i64
    } else {
        0
    }
}

fn profile_string(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(v) => js_string(Some(v)),
    }
}

async fn actor_rebuild(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let raw_library_id = body
        .get("libraryId")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let library_filter = raw_library_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let limit = body
        .get("limit")
        .map(|v| js_number(Some(v)))
        .filter(|n| n.is_finite())
        .map(|n| (n.trunc() as i64).clamp(1, 200_000))
        .unwrap_or(20_000);

    let res = state
        .db
        .write(move |tx| {
            let rows: Vec<(String, Option<String>)> = if let Some(lib) = &library_filter {
                let mut stmt = tx.prepare(
                    "select id, nfo_actors from video_items \
                     where media_type = 'video' and nfo_actors is not null \
                       and library_id = ?1 \
                     order by created_at desc limit ?2",
                )?;
                let mut out = Vec::new();
                let mut q = stmt.query(rusqlite::params![lib, limit])?;
                while let Some(r) = q.next()? {
                    out.push((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?));
                }
                out
            } else {
                let mut stmt = tx.prepare(
                    "select id, nfo_actors from video_items \
                     where media_type = 'video' and nfo_actors is not null \
                     order by created_at desc limit ?1",
                )?;
                let mut out = Vec::new();
                let mut q = stmt.query([limit])?;
                while let Some(r) = q.next()? {
                    out.push((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?));
                }
                out
            };
            let now = now_secs();
            let mut links: i64 = 0;
            for (item_id, nfo) in &rows {
                let mut seen: HashSet<String> = HashSet::new();
                let mut actors: Vec<(String, String)> = Vec::new();
                for raw in parse_actor_names(nfo.as_deref()) {
                    let name = raw.trim().to_string();
                    if name.is_empty() {
                        continue;
                    }
                    let key = actor_key(&name);
                    if key.is_empty() || !seen.insert(key.clone()) {
                        continue;
                    }
                    actors.push((key, name));
                    if actors.len() >= 32 {
                        break;
                    }
                }
                tx.execute(
                    "delete from jp_actor_items where item_id = ?1",
                    [item_id],
                )?;
                for (key, name) in &actors {
                    tx.execute(
                        "insert into jp_actors (id, name, thumb_path, updated_at) \
                         values (?1, ?2, null, ?3) \
                         on conflict(id) do update set \
                           name = excluded.name, \
                           thumb_path = coalesce(nullif(excluded.thumb_path, ''), jp_actors.thumb_path), \
                           updated_at = excluded.updated_at",
                        rusqlite::params![key, name, now],
                    )?;
                    tx.execute(
                        "insert or ignore into jp_actor_items (actor_id, item_id) values (?1, ?2)",
                        rusqlite::params![key, item_id],
                    )?;
                }
                links += actors.len() as i64;
            }
            let actors: i64 =
                tx.query_row("select count(*) from jp_actors", [], |r| r.get(0))?;
            let pruned = tx.execute(
                "delete from jp_actors \
                 where (profile is null or profile = '') \
                   and id not in (select actor_id from jp_actor_items) \
                   and id not in (select actor_key from video_actor_favorite)",
                [],
            )? as i64;
            Ok((rows.len() as i64, actors, links, pruned))
        })
        .await;
    let (items, actors, links, pruned) = match res {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };

    let thumbs_payload = match &raw_library_id {
        Some(lib) => json!({ "libraryId": lib }),
        None => json!({}),
    };
    let _ = state
        .queue
        .enqueue_if_idle("video.actor.thumbs", &thumbs_payload, None, Some(1))
        .await;
    let _ = state
        .queue
        .enqueue_if_idle("video.actor.profile", &json!({}), None, Some(1))
        .await;
    json_ok(json!({
        "items": items,
        "actors": actors,
        "links": links,
        "pruned": pruned,
    }))
}

struct AvatarRow {
    id: String,
    thumb_path: Option<String>,
    avatar_file: Option<String>,
    profile: Option<String>,
    n: i64,
}

async fn actor_avatars(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let raw_names: Vec<String> = body
        .get("names")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .map(|v| js_string(Some(v)).trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if raw_names.is_empty() {
        return json_ok(json!({ "items": [] }));
    }
    let mut keys: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for n in &raw_names {
        let key = actor_key(n);
        if !key.is_empty() && seen.insert(key.clone()) {
            keys.push(key);
        }
    }
    if keys.is_empty() {
        return json_ok(json!({ "items": [] }));
    }

    let keys_for_read = keys.clone();
    let rows_res = state
        .db
        .read(move |conn| {
            let placeholders = (1..=keys_for_read.len())
                .map(|i| format!("?{i}"))
                .collect::<Vec<_>>()
                .join(", ");
            let sql = format!(
                "select a.id, a.thumb_path, a.avatar_file, a.profile, \
                        (select count(*) from jp_actor_items ai where ai.actor_id = a.id) as n \
                   from jp_actors a where a.id in ({placeholders})"
            );
            let mut stmt = conn.prepare(&sql)?;
            let params: Vec<rusqlite::types::Value> = keys_for_read
                .iter()
                .map(|k| rusqlite::types::Value::Text(k.clone()))
                .collect();
            let mapped = stmt.query_map(rusqlite::params_from_iter(params), |r| {
                Ok(AvatarRow {
                    id: r.get::<_, String>(0)?,
                    thumb_path: r.get::<_, Option<String>>(1)?,
                    avatar_file: r.get::<_, Option<String>>(2)?,
                    profile: r.get::<_, Option<String>>(3)?,
                    n: r.get::<_, i64>(4)?,
                })
            })?;
            let mut out = Vec::new();
            for row in mapped {
                out.push(row?);
            }
            Ok(out)
        })
        .await;
    let rows = match rows_res {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };

    if rows
        .iter()
        .any(|r| r.avatar_file.as_deref().unwrap_or("").trim().is_empty())
    {
        let _ = state
            .queue
            .enqueue_if_idle(
                "video.actor.avatarCache",
                &json!({ "limit": 600 }),
                None,
                Some(1),
            )
            .await;
    }

    let by_key: HashMap<String, AvatarRow> = rows.into_iter().map(|r| (r.id.clone(), r)).collect();
    let items: Vec<Value> = raw_names
        .iter()
        .map(|name| {
            let key = actor_key(name);
            let row = by_key.get(&key);
            let profile_map: Map<String, Value> = row
                .and_then(|r| r.profile.as_deref())
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .and_then(|v| match v {
                    Value::Object(m) => Some(m),
                    _ => None,
                })
                .unwrap_or_default();
            let avatar = row
                .and_then(|r| {
                    actor_avatar_url_of(
                        &key,
                        r.thumb_path.as_deref(),
                        r.avatar_file.as_deref(),
                        r.profile.as_deref(),
                    )
                })
                .unwrap_or_default();
            json!({
                "name": name,
                "key": key,
                "avatarUrl": avatar,
                "heightCm": profile_num(profile_map.get("heightCm")),
                "birthday": profile_string(profile_map.get("birthday")),
                "birthplace": profile_string(profile_map.get("birthplace")),
                "itemCount": row.map(|r| r.n).unwrap_or(0),
            })
        })
        .collect();
    json_ok(json!({ "items": items }))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new()
        .route("/api/v1/video/jp_actor/rebuild", post(actor_rebuild))
        .route("/api/v1/video/actor/avatars", post(actor_avatars))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_helpers() {
        assert_eq!(profile_num(Some(&json!("165.6"))), 166);
        assert_eq!(profile_num(Some(&json!(0))), 0);
        assert_eq!(profile_num(None), 0);
        assert_eq!(profile_string(Some(&json!(123))), "123");
        assert_eq!(profile_string(Some(&Value::Null)), "");
    }

    #[test]
    fn key_dedupe() {
        let keys: Vec<String> = ["三上悠亜", " 三上 悠亜 ", "Aya Ueto"]
            .iter()
            .map(|s| actor_key(s))
            .collect();
        assert_eq!(keys, vec!["三上悠亚", "三上悠亚", "ayaueto"]);
    }
}

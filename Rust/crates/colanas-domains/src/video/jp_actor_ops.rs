//! 日系演员收藏/屏蔽/封面与榜单缓存清理：
//! `POST /video/jp_actor/favorite`、`/block`、`/cover`、`GET /video/jp_actor/favorites`、
//! `POST /video/jp_rank/clear`（迁移自 `src/modules/video/jp-routes.ts` 对应片段）。

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::{get, post};
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::js_string;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use serde_json::{Value, json};

use crate::video::actors::actor_key;
use crate::video::jp_rank::clear_rank_cache;
use crate::video::jp_rank_routes::clear_rank_list_cache;
use crate::video::uid_of;
use crate::video::util::now_secs;

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

fn bad_request(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::BadRequest, msg), rid)
}

async fn actor_favorite(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let uid = uid_of(&req);
    let name = js_string(body.get("name"));
    let key = actor_key(&name);
    let favorite = matches!(body.get("favorite"), Some(Value::Bool(true)));
    let res = state
        .db
        .write(move |tx| {
            if favorite {
                tx.execute(
                    "insert into video_actor_favorite (uid, actor_key, actor_name, created_at) \
                     values (?1, ?2, ?3, ?4) on conflict(uid, actor_key) do nothing",
                    rusqlite::params![&uid, &key, &name, now_secs()],
                )?;
            } else {
                tx.execute(
                    "delete from video_actor_favorite where uid = ?1 and actor_key = ?2",
                    rusqlite::params![&uid, &key],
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

async fn actor_block(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let uid = uid_of(&req);
    let name = js_string(body.get("name"));
    let key = actor_key(&name);
    let blocked = matches!(body.get("blocked"), Some(Value::Bool(true)));
    let res = state
        .db
        .write(move |tx| {
            if blocked {
                tx.execute(
                    "insert into video_actor_block (uid, actor_key, actor_name, created_at) \
                     values (?1, ?2, ?3, ?4) on conflict(uid, actor_key) do update set \
                     actor_name = excluded.actor_name",
                    rusqlite::params![&uid, &key, &name, now_secs()],
                )?;
            } else {
                tx.execute(
                    "delete from video_actor_block where uid = ?1 and actor_key = ?2",
                    rusqlite::params![&uid, &key],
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

async fn actor_cover(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let name = js_string(body.get("name")).trim().to_string();
    if name.is_empty() {
        return bad_request(&rid, "name required");
    }
    let key = actor_key(&name);
    let item_id: Option<String> = match body.get("itemId") {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    };
    if let Some(item) = &item_id {
        let hit = state
            .db
            .read({
                let item = item.clone();
                let key = key.clone();
                let like = format!("%{name}%");
                move |conn| {
                    let mut stmt = conn.prepare(
                        "select v.id from video_items v \
                         where v.id = ?1 \
                           and (exists(select 1 from jp_actor_items ai \
                                        where ai.item_id = v.id and ai.actor_id = ?2) \
                                or v.nfo_actors like ?3) \
                         limit 1",
                    )?;
                    let mut rows = stmt.query(rusqlite::params![&item, &key, &like])?;
                    Ok(rows.next()?.is_some())
                }
            })
            .await;
        match hit {
            Ok(true) => {}
            Ok(false) => return bad_request(&rid, "item not in actor works"),
            Err(e) => return internal(&rid, e),
        }
    }
    let now = now_secs();
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into jp_actors (id, name, thumb_path, profile, cover_item_id, updated_at) \
                 values (?1, ?2, null, null, ?3, ?4) \
                 on conflict(id) do update set \
                 cover_item_id = excluded.cover_item_id, \
                 updated_at = excluded.updated_at",
                rusqlite::params![&key, &name, item_id.as_deref(), now],
            )?;
            Ok(())
        })
        .await;
    match res {
        Ok(()) => json_ok(json!({ "ok": true })),
        Err(e) => internal(&rid, e),
    }
}

async fn actor_favorites(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = uid_of(&req);
    let rows = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select actor_key, actor_name from video_actor_favorite \
                 where uid = ?1 order by created_at desc limit 500",
            )?;
            let mut out = Vec::new();
            let mut rows = stmt.query([&uid])?;
            while let Some(r) = rows.next()? {
                let key: Option<String> = r.get(0).ok();
                let name: Option<String> = r.get(1).ok();
                out.push(json!({
                    "key": key.unwrap_or_default(),
                    "name": name.unwrap_or_default(),
                }));
            }
            Ok(out)
        })
        .await;
    match rows {
        Ok(items) => json_ok(json!({ "items": items })),
        Err(e) => internal(&rid, e),
    }
}

async fn rank_clear(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    clear_rank_cache();
    clear_rank_list_cache();
    let res = state
        .db
        .write(|tx| {
            let n = tx.execute(
                "delete from media_catalog where catalog_type = 'jp_rank'",
                [],
            )?;
            Ok(n as i64)
        })
        .await;
    match res {
        Ok(cleared) => json_ok(json!({ "cleared": cleared })),
        Err(e) => internal(&rid, e),
    }
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new()
        .route("/api/v1/video/jp_actor/favorite", post(actor_favorite))
        .route("/api/v1/video/jp_actor/block", post(actor_block))
        .route("/api/v1/video/jp_actor/cover", post(actor_cover))
        .route("/api/v1/video/jp_actor/favorites", get(actor_favorites))
        .route("/api/v1/video/jp_rank/clear", post(rank_clear))
}

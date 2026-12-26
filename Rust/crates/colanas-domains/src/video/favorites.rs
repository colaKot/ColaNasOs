//! 影片收藏 / 剧集收藏（迁移自 `src/modules/video/routes/items.ts` 的
//! `/favorites/set`、`/favorites`、`/series/favorites/set`、`/series/favorites` 4 条路由）。

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::{get, post};
use colanas_core::error::{ApiError, ErrorCode};
use colanas_http::query::parse_query;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use rusqlite::types::Value;
use rusqlite::{params, params_from_iter};
use serde_json::{Value as Json, json};

use crate::video::series_sql::series_cover_id_sql;
use crate::video::sources::{sql_i64, sql_text};
use crate::video::util::{MediaRow, now_secs, opt_i64, opt_str, to_item};

use crate::video::{field_str, limit_of, query_str, uid_of};

fn bad(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::BadRequest, msg), rid)
}
fn not_found(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::NotFound, msg), rid)
}
fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

async fn favorites_set(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let uid = uid_of(&req);
    let ids: Vec<String> = match body.get("ids") {
        Some(Json::Array(arr)) => arr
            .iter()
            .take(500)
            .filter_map(|v| v.as_str())
            .map(|s| s.to_string())
            .collect(),
        _ => Vec::new(),
    };
    if ids.is_empty() {
        return json_ok(json!({ "updated": 0 }));
    }
    let favorite = matches!(body.get("favorite"), Some(Json::Bool(true)));

    if favorite {
        let ids_for_read = ids;
        let rows = state
            .db
            .read(move |conn| {
                let placeholders = vec!["?"; ids_for_read.len()].join(", ");
                let sql =
                    format!("select id, media_type from video_items where id in ({placeholders})");
                let params: Vec<Value> = ids_for_read.iter().map(|id| sql_text(id)).collect();
                let mut stmt = conn.prepare(&sql)?;
                let mut rows = stmt.query(params_from_iter(params))?;
                let mut out: Vec<(String, String)> = Vec::new();
                while let Some(r) = rows.next()? {
                    let id = opt_str(r, "id")?.unwrap_or_default();
                    let mt = opt_str(r, "media_type")?.unwrap_or_default();
                    let mt = if mt.is_empty() {
                        "video".to_string()
                    } else {
                        mt
                    };
                    out.push((id, mt));
                }
                Ok(out)
            })
            .await;
        let rows = match rows {
            Ok(v) => v,
            Err(e) => return internal(&rid, e),
        };
        let now = now_secs();
        let count = rows.len() as i64;
        let w = state
            .db
            .write({
                let uid = uid.clone();
                move |tx| {
                    for (id, media_type) in &rows {
                        tx.execute(
                            "insert into video_favorites (owner_id, media_type, item_id, created_at)
                             values (?1, ?2, ?3, ?4)
                             on conflict (owner_id, media_type, item_id) do nothing",
                            params![uid, media_type, id, now],
                        )?;
                    }
                    Ok(())
                }
            })
            .await;
        if let Err(e) = w {
            return internal(&rid, e);
        }
        return json_ok(json!({ "updated": count }));
    }

    let w = state
        .db
        .write({
            let uid = uid.clone();
            move |tx| {
                let placeholders = vec!["?"; ids.len()].join(", ");
                let sql = format!(
                    "delete from video_favorites
                      where owner_id = ? and item_id in ({placeholders})"
                );
                let mut params: Vec<Value> = vec![sql_text(&uid)];
                params.extend(ids.iter().map(|id| sql_text(id)));
                let affected = tx.execute(&sql, params_from_iter(params))?;
                Ok(affected as i64)
            }
        })
        .await;
    match w {
        Ok(updated) => json_ok(json!({ "updated": updated })),
        Err(e) => internal(&rid, e),
    }
}

async fn favorites_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let query = parse_query(req.uri().query());
    let uid = uid_of(&req);
    let limit = limit_of(query.get("limit"), 60.0, 200.0);
    let library_id = query_str(&query, "libraryId");

    let res = state
        .db
        .read(move |conn| {
            let mut sql = String::from(
                "select i.* from video_favorites f
                   join video_items i on i.id = f.item_id
                  where f.owner_id = ?",
            );
            let mut params: Vec<Value> = vec![sql_text(&uid)];
            if !library_id.is_empty() {
                sql.push_str(" and i.library_id = ?");
                params.push(sql_text(&library_id));
            }
            sql.push_str(" order by f.created_at desc, i.id limit ?");
            params.push(sql_i64(limit));
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query(params_from_iter(params))?;
            let mut items: Vec<Json> = Vec::new();
            while let Some(r) = rows.next()? {
                let row = MediaRow::from_row(r)?;
                let mut item = to_item(&row);
                if let Json::Object(map) = &mut item {
                    map.insert("favorite".into(), json!(true));
                }
                items.push(item);
            }
            Ok(items)
        })
        .await;
    match res {
        Ok(items) => json_ok(json!({ "items": items, "nextCursor": Json::Null })),
        Err(e) => internal(&rid, e),
    }
}

async fn series_favorite_set(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let uid = uid_of(&req);
    let series = field_str(&body, "series").trim().to_string();
    if series.is_empty() {
        return bad(&rid, "series required");
    }
    let library_id: Option<String> = body
        .get("libraryId")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let favorite = matches!(body.get("favorite"), Some(Json::Bool(true)));

    if !favorite {
        let w = state
            .db
            .write({
                let uid = uid.clone();
                let series = series.clone();
                let library_id = library_id.clone();
                move |tx| {
                    let mut sql = String::from(
                        "delete from video_series_favorites where owner_id = ? and series = ?",
                    );
                    let mut params: Vec<Value> = vec![sql_text(&uid), sql_text(&series)];
                    if let Some(lid) = &library_id {
                        sql.push_str(" and library_id = ?");
                        params.push(sql_text(lid));
                    }
                    let affected = tx.execute(&sql, params_from_iter(params))?;
                    Ok(affected as i64)
                }
            })
            .await;
        return match w {
            Ok(_) => json_ok(json!({ "favorite": false })),
            Err(e) => internal(&rid, e),
        };
    }

    let exists = state
        .db
        .read({
            let series = series.clone();
            let library_id = library_id.clone();
            move |conn| {
                let mut sql = String::from("select library_id from video_items where series = ?");
                let mut params: Vec<Value> = vec![sql_text(&series)];
                if let Some(lid) = &library_id {
                    sql.push_str(" and library_id = ?");
                    params.push(sql_text(lid));
                }
                sql.push_str(" limit 1");
                let mut stmt = conn.prepare(&sql)?;
                let mut rows = stmt.query(params_from_iter(params))?;
                match rows.next()? {
                    Some(r) => Ok(Some(opt_str(r, "library_id")?.unwrap_or_default())),
                    None => Ok(None),
                }
            }
        })
        .await;
    let exists = match exists {
        Ok(Some(v)) => v,
        Ok(None) => return not_found(&rid, "series not found"),
        Err(e) => return internal(&rid, e),
    };
    let now = now_secs();
    let w = state
        .db
        .write({
            let uid = uid.clone();
            let series = series.clone();
            move |tx| {
                tx.execute(
                    "insert into video_series_favorites (owner_id, library_id, series, created_at)
                     values (?1, ?2, ?3, ?4)
                     on conflict (owner_id, library_id, series) do nothing",
                    params![uid, exists, series, now],
                )?;
                Ok(())
            }
        })
        .await;
    match w {
        Ok(()) => json_ok(json!({ "favorite": true })),
        Err(e) => internal(&rid, e),
    }
}

async fn series_favorites_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = uid_of(&req);
    let res = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select f.series, f.library_id, f.created_at,
                        count(distinct i.season) as seasons,
                        count(i.id) as episodes,
                        {} as cover_id
                   from video_series_favorites f
                   left join video_items i
                          on i.library_id = f.library_id and i.series = f.series
                  where f.owner_id = ?
                  group by f.series, f.library_id, f.created_at
                  order by f.created_at desc, f.series
                  limit 200",
                series_cover_id_sql("i")
            );
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query([uid])?;
            let mut items: Vec<Json> = Vec::new();
            while let Some(r) = rows.next()? {
                let series = opt_str(r, "series")?.unwrap_or_default();
                let library_id = opt_str(r, "library_id")?.unwrap_or_default();
                let seasons = opt_i64(r, "seasons")?.unwrap_or(0);
                let episodes = opt_i64(r, "episodes")?.unwrap_or(0);
                let cover_id = opt_str(r, "cover_id")?;
                let created_at = opt_i64(r, "created_at")?.unwrap_or(0);
                let mut obj = serde_json::Map::new();
                obj.insert("series".into(), json!(series));
                obj.insert("libraryId".into(), json!(library_id));
                obj.insert("seasons".into(), json!(seasons));
                obj.insert("episodes".into(), json!(episodes));
                if let Some(cid) = cover_id
                    && !cid.is_empty()
                {
                    obj.insert("coverId".into(), json!(cid));
                }
                obj.insert("createdAt".into(), json!(created_at));
                items.push(Json::Object(obj));
            }
            Ok(items)
        })
        .await;
    match res {
        Ok(items) => json_ok(json!({ "items": items })),
        Err(e) => internal(&rid, e),
    }
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new()
        .route("/api/v1/video/favorites/set", post(favorites_set))
        .route("/api/v1/video/favorites", get(favorites_list))
        .route(
            "/api/v1/video/series/favorites/set",
            post(series_favorite_set),
        )
        .route("/api/v1/video/series/favorites", get(series_favorites_list))
}

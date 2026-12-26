//! 观看进度 / 已观看 / 影视统计（迁移自 `src/modules/video/routes/items.ts` 的
//! `/progress`、`/progress/save`、`/progress/list`、`/progress/clear`、`/stats`、`/watch` 6 条路由）。

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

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

use crate::files::visibility::{path_visible, visibility_of};
use crate::video::sources::{
    normalize_conn_type, offline_cond, offline_smb_prefixes, sources_of_many, sql_i64, sql_text,
};
use crate::video::util::{now_secs, opt_i64, opt_str};

use crate::video::{field_str, limit_of, query_str, uid_of};

const FINISHED_PERCENT: i64 = 95;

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
struct ProgressRow {
    position: String,
    percent: i64,
    updated_at: i64,
}

fn load_item_exists(conn: &Connection, id: &str) -> rusqlite::Result<bool> {
    let mut stmt = conn.prepare("select id from video_items where id = ?1")?;
    let mut rows = stmt.query([id])?;
    Ok(rows.next()?.is_some())
}

fn load_progress(
    conn: &Connection,
    item_id: &str,
    owner: &str,
) -> rusqlite::Result<Option<ProgressRow>> {
    let mut stmt = conn.prepare(
        "select position, percent, updated_at from video_progress
          where item_id = ?1 and owner_id = ?2",
    )?;
    let mut rows = stmt.query(params![item_id, owner])?;
    match rows.next()? {
        Some(r) => Ok(Some(ProgressRow {
            position: opt_str(r, "position")?.unwrap_or_default(),
            percent: opt_i64(r, "percent")?.unwrap_or(0),
            updated_at: opt_i64(r, "updated_at")?.unwrap_or(0),
        })),
        None => Ok(None),
    }
}

async fn progress_get(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let query = parse_query(req.uri().query());
    let id = query_str(&query, "id");
    if id.is_empty() {
        return not_found(&rid, "video not found");
    }
    let owner = uid_of(&req);
    let res = state
        .db
        .read(move |conn| {
            if !load_item_exists(conn, &id)? {
                return Ok(None);
            }
            let p = load_progress(conn, &id, &owner)?;
            Ok(Some((id, p)))
        })
        .await;
    match res {
        Ok(Some((item_id, Some(p)))) => json_ok(json!({
            "itemId": item_id,
            "position": p.position,
            "percent": p.percent,
            "updatedAt": p.updated_at,
        })),
        Ok(Some((item_id, None))) => json_ok(json!({
            "itemId": item_id,
            "position": "",
            "percent": 0,
            "updatedAt": 0,
        })),
        Ok(None) => not_found(&rid, "video not found"),
        Err(e) => internal(&rid, e),
    }
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

async fn progress_save(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = field_str(&body, "id");
    if id.is_empty() {
        return not_found(&rid, "video not found");
    }
    let owner = uid_of(&req);

    let percent_raw = body
        .get("percent")
        .map(|v| js_number(Some(v)))
        .unwrap_or(f64::NAN);
    let percent_f = if percent_raw.is_finite() {
        percent_raw.round()
    } else {
        0.0
    };
    let percent = percent_f.clamp(0.0, 100.0) as i64;
    let position: String = match body.get("position") {
        None | Some(Json::Null) => String::new(),
        Some(Json::String(s)) => s.chars().take(200).collect(),
        Some(other) => js_string(Some(other)).chars().take(200).collect(),
    };
    let client_at = body
        .get("updatedAt")
        .map(|v| js_number(Some(v)))
        .unwrap_or(f64::NAN);
    let client_updated_at = if client_at.is_finite() && client_at > 0.0 {
        Some(client_at.floor() as i64)
    } else {
        None
    };

    let loaded = state
        .db
        .read({
            let id = id.clone();
            let owner = owner.clone();
            move |conn| {
                if !load_item_exists(conn, &id)? {
                    return Ok(None);
                }
                let existing = load_progress(conn, &id, &owner)?;
                Ok(Some(existing))
            }
        })
        .await;
    let existing = match loaded {
        Ok(Some(v)) => v,
        Ok(None) => return not_found(&rid, "video not found"),
        Err(e) => return internal(&rid, e),
    };

    // 多端防回滚：客户端带回的保存时刻旧于服务端已有进度 → 保留服务端值并返回权威进度
    if let Some(client_ts) = client_updated_at
        && let Some(ex) = &existing
        && ex.updated_at > client_ts
    {
        return json_ok(json!({
            "itemId": id,
            "position": ex.position,
            "percent": ex.percent,
            "updatedAt": ex.updated_at,
        }));
    }

    // 取该用户当前最大 updated_at + 1 兜底，同一毫秒连存也有确定顺序
    let prev_max = state
        .db
        .read({
            let owner = owner.clone();
            move |conn| {
                let mut stmt = conn.prepare(
                    "select max(updated_at) as m from video_progress where owner_id = ?1",
                )?;
                let mut rows = stmt.query([owner])?;
                match rows.next()? {
                    Some(r) => Ok(opt_i64(r, "m")?.unwrap_or(0)),
                    None => Ok(0),
                }
            }
        })
        .await;
    let prev = match prev_max {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    let now = now_millis().max(prev + 1);

    let w = state
        .db
        .write({
            let id = id.clone();
            let owner = owner.clone();
            let position = position.clone();
            move |tx| {
                tx.execute(
                    "insert into video_progress (item_id, owner_id, position, percent, updated_at)
                     values (?1, ?2, ?3, ?4, ?5)
                     on conflict(item_id, owner_id) do update set
                       position = excluded.position,
                       percent = excluded.percent,
                       updated_at = excluded.updated_at",
                    params![id, owner, position, percent, now],
                )?;
                Ok(())
            }
        })
        .await;
    if let Err(e) = w {
        return internal(&rid, e);
    }

    if existing.as_ref().map(|e| e.percent) != Some(percent) {
        state.events.emit(
            "video.progress.updated",
            Some(json!({ "itemId": id, "percent": percent, "updatedAt": now })),
        );
    }

    json_ok(json!({
        "itemId": id,
        "position": position,
        "percent": percent,
        "updatedAt": now,
    }))
}

async fn progress_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let query = parse_query(req.uri().query());
    let limit = limit_of(query.get("limit"), 100.0, 500.0);
    let owner = uid_of(&req);
    let series_raw = query_str(&query, "series");
    let series = series_raw.trim();
    let library_id = query_str(&query, "libraryId");
    let state_filter = query_str(&query, "state");

    let mut sql = String::from(
        "select i.id, i.title, i.series, i.season, i.episode,
                p.position, p.percent, p.updated_at
           from video_progress p
           join video_items i on i.id = p.item_id
          where p.owner_id = ?",
    );
    let mut params: Vec<Value> = vec![sql_text(&owner)];
    if !series.is_empty() {
        sql.push_str(" and i.series = ?");
        params.push(sql_text(series));
    }
    if !library_id.is_empty() {
        sql.push_str(" and i.library_id = ?");
        params.push(sql_text(&library_id));
    }
    if state_filter == "finished" {
        sql.push_str(" and p.percent >= ?");
        params.push(sql_i64(FINISHED_PERCENT));
    } else if state_filter == "unfinished" {
        sql.push_str(" and p.percent < ?");
        params.push(sql_i64(FINISHED_PERCENT));
    }
    sql.push_str(" order by p.updated_at desc, i.title asc limit ?");
    params.push(sql_i64(limit));

    let res = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query(params_from_iter(params))?;
            let mut items = Vec::new();
            while let Some(r) = rows.next()? {
                items.push(json!({
                    "itemId": opt_str(r, "id")?.unwrap_or_default(),
                    "title": opt_str(r, "title")?.unwrap_or_default(),
                    "series": opt_str(r, "series")?,
                    "season": opt_i64(r, "season")?,
                    "episode": opt_i64(r, "episode")?,
                    "position": opt_str(r, "position")?.unwrap_or_default(),
                    "percent": opt_i64(r, "percent")?.unwrap_or(0),
                    "updatedAt": opt_i64(r, "updated_at")?.unwrap_or(0),
                }));
            }
            Ok(items)
        })
        .await;
    match res {
        Ok(items) => json_ok(json!({ "items": items })),
        Err(e) => internal(&rid, e),
    }
}

async fn progress_clear(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let owner = uid_of(&req);
    let only_finished = matches!(body.get("onlyFinished"), Some(Json::Bool(true)));
    let series = body
        .get("series")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let w = state
        .db
        .write({
            let owner = owner.clone();
            move |tx| {
                let mut sql = String::from("delete from video_progress where owner_id = ?");
                let mut params: Vec<Value> = vec![sql_text(&owner)];
                if only_finished {
                    sql.push_str(" and percent >= ?");
                    params.push(sql_i64(FINISHED_PERCENT));
                }
                if let Some(s) = &series {
                    sql.push_str(" and item_id in (select id from video_items where series = ?)");
                    params.push(sql_text(s));
                }
                let affected = tx.execute(&sql, params_from_iter(params))?;
                Ok(affected as i64)
            }
        })
        .await;
    match w {
        Ok(cleared) => json_ok(json!({ "cleared": cleared })),
        Err(e) => internal(&rid, e),
    }
}

#[derive(Debug, Clone, Default)]
struct StatLibRow {
    id: String,
    root_path: String,
    show_in_home: Option<i64>,
    conn_type: Option<String>,
    online_state: Option<i64>,
}

async fn stats(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let query = parse_query(req.uri().query());
    let library_id = query_str(&query, "libraryId");
    let payload = crate::video::payload_of(&req);
    let vis = visibility_of(&state.config, &payload);

    let offline = match state.db.read(|conn| Ok(offline_smb_prefixes(conn)?)).await {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    let res = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select id, root_path, show_in_home, conn_type, online_state from video_libraries",
            )?;
            let mut rows = stmt.query([])?;
            let mut libs: Vec<StatLibRow> = Vec::new();
            while let Some(r) = rows.next()? {
                libs.push(StatLibRow {
                    id: opt_str(r, "id")?.unwrap_or_default(),
                    root_path: opt_str(r, "root_path")?.unwrap_or_default(),
                    show_in_home: opt_i64(r, "show_in_home")?,
                    conn_type: opt_str(r, "conn_type")?,
                    online_state: opt_i64(r, "online_state")?,
                });
            }
            let ids: Vec<String> = libs.iter().map(|l| l.id.clone()).collect();
            let src_map = sources_of_many(conn, &ids)?;
            let mut lib_ids: Vec<String> = Vec::new();
            for l in &libs {
                if !vis.unrestricted {
                    let srcs = src_map.get(&l.id);
                    let ok_acl = match srcs {
                        Some(v) if !v.is_empty() => {
                            v.iter().any(|s| path_visible(&vis, &s.root_path))
                        }
                        _ => path_visible(&vis, &l.root_path),
                    };
                    if !ok_acl {
                        continue;
                    }
                }
                if !library_id.is_empty() {
                    if l.id == library_id {
                        lib_ids.push(l.id.clone());
                    }
                } else {
                    let show_home = l.show_in_home.unwrap_or(0) != 0;
                    let smb_offline = normalize_conn_type(l.conn_type.as_deref()) == "smb"
                        && l.online_state == Some(2);
                    if show_home && !smb_offline {
                        lib_ids.push(l.id.clone());
                    }
                }
            }
            if lib_ids.is_empty() {
                return Ok(json!({ "libraries": 0, "items": 0, "durationMs": 0 }));
            }
            let placeholders = vec!["?"; lib_ids.len()].join(", ");
            let mut sql = format!(
                "select count(*) as n, sum(duration) as total from video_items
                  where library_id in ({placeholders})"
            );
            let mut params: Vec<Value> = lib_ids.iter().map(|id| sql_text(id)).collect();
            if !offline.is_empty() {
                let (c, p) = offline_cond(&offline, "rel_path");
                sql.push_str(&format!(" and {c}"));
                params.extend(p);
            }
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query(params_from_iter(params))?;
            let (n, total) = match rows.next()? {
                Some(r) => (
                    opt_i64(r, "n")?.unwrap_or(0),
                    opt_i64(r, "total")?.unwrap_or(0),
                ),
                None => (0, 0),
            };
            Ok(json!({
                "libraries": lib_ids.len() as i64,
                "items": n,
                "durationMs": total,
            }))
        })
        .await;
    match res {
        Ok(v) => json_ok(v),
        Err(e) => internal(&rid, e),
    }
}

async fn watch(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let uid = uid_of(&req);
    let ids: Vec<String> = match body.get("ids") {
        Some(Json::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_string())
            .collect(),
        _ => Vec::new(),
    };
    if ids.is_empty() {
        return bad(&rid, "ids required");
    }
    let watched = !matches!(body.get("watched"), Some(Json::Bool(false)));
    let expand_series = matches!(body.get("expandSeries"), Some(Json::Bool(true)));
    let now_sec = now_secs();

    let expanded = if expand_series {
        let ids_for_query = ids.clone();
        let res = state
            .db
            .read(move |conn| {
                let placeholders = vec!["?"; ids_for_query.len()].join(", ");
                let sql = format!(
                    "select distinct series, library_id from video_items
                      where id in ({placeholders}) and series is not null"
                );
                let params: Vec<Value> = ids_for_query.iter().map(|id| sql_text(id)).collect();
                let mut stmt = conn.prepare(&sql)?;
                let mut rows = stmt.query(params_from_iter(params))?;
                let mut keys: Vec<(String, String)> = Vec::new();
                while let Some(r) = rows.next()? {
                    keys.push((
                        opt_str(r, "series")?.unwrap_or_default(),
                        opt_str(r, "library_id")?.unwrap_or_default(),
                    ));
                }
                let mut expanded_ids: Vec<String> = Vec::new();
                if !keys.is_empty() {
                    let conds: Vec<&str> = keys
                        .iter()
                        .map(|_| "(series = ? and library_id = ?)")
                        .collect();
                    let sql = format!("select id from video_items where {}", conds.join(" or "));
                    let mut params: Vec<Value> = Vec::new();
                    for (series, library) in &keys {
                        params.push(sql_text(series));
                        params.push(sql_text(library));
                    }
                    let mut stmt = conn.prepare(&sql)?;
                    let mut rows = stmt.query(params_from_iter(params))?;
                    while let Some(r) = rows.next()? {
                        expanded_ids.push(opt_str(r, "id")?.unwrap_or_default());
                    }
                }
                Ok(expanded_ids)
            })
            .await;
        match res {
            Ok(v) => Some(v),
            Err(e) => return internal(&rid, e),
        }
    } else {
        None
    };

    let targets: Vec<String> = if let Some(expanded_ids) = expanded {
        // `[...new Set([...expanded, ...ids])]`：只有展开命中时才合并去重（TS 条件 rows.length > 0）
        if expanded_ids.is_empty() {
            ids
        } else {
            let mut seen: HashSet<String> = HashSet::new();
            let mut out: Vec<String> = Vec::new();
            for id in expanded_ids.into_iter().chain(ids) {
                if seen.insert(id.clone()) {
                    out.push(id);
                }
            }
            out
        }
    } else {
        ids
    };

    let w = state
        .db
        .write({
            let uid = uid.clone();
            let targets = targets.clone();
            move |tx| {
                for chunk in targets.chunks(500) {
                    if watched {
                        for id in chunk {
                            tx.execute(
                                "insert into video_watch (owner_id, item_id, watched_at)
                                 values (?1, ?2, ?3)
                                 on conflict(owner_id, item_id) do update set
                                   watched_at = excluded.watched_at",
                                params![uid, id, now_sec],
                            )?;
                        }
                    } else {
                        for id in chunk {
                            tx.execute(
                                "delete from video_watch where owner_id = ?1 and item_id = ?2",
                                params![uid, id],
                            )?;
                        }
                    }
                }
                Ok(())
            }
        })
        .await;
    if let Err(e) = w {
        return internal(&rid, e);
    }
    let n = targets.len() as i64;
    json_ok(json!({ "updated": n, "items": n }))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new()
        .route("/api/v1/video/progress", get(progress_get))
        .route("/api/v1/video/progress/save", post(progress_save))
        .route("/api/v1/video/progress/list", get(progress_list))
        .route("/api/v1/video/progress/clear", post(progress_clear))
        .route("/api/v1/video/stats", get(stats))
        .route("/api/v1/video/watch", post(watch))
}

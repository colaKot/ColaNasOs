//! 影视库运维与刮削进度：`POST /video/libraries/remove`、`POST /video/scan/enqueue`、
//! `GET /video/scrape/progress`、`POST /video/scrape/progress/refresh`
//! （迁移自 `src/modules/video/routes/library.ts` 的删除 / 入队 / 进度部分，
//! 统计快照读取迁移自 `src/modules/video/scrape-stats.ts`）。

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
use serde_json::{Value, json};

use crate::video::settings::trickplay_root;
use crate::video::sources::load_library;

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

fn not_found(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::NotFound, msg), rid)
}

async fn library_remove(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = js_string(body.get("id"));
    let found = state
        .db
        .read({
            let id = id.clone();
            move |conn| Ok(load_library(conn, &id)?.is_some())
        })
        .await;
    match found {
        Ok(true) => {}
        Ok(false) => return not_found(&rid, "library not found"),
        Err(e) => return internal(&rid, e),
    }

    let lid = id.clone();
    let done = state
        .db
        .write(move |tx| {
            let sub = "select id from video_items where library_id = ?1";
            for table in [
                "jp_actor_items",
                "video_progress",
                "video_watch",
                "video_favorites",
                "video_collection_items",
            ] {
                tx.execute(
                    &format!("delete from {table} where item_id in ({sub})"),
                    [&lid],
                )?;
            }
            tx.execute("delete from video_items where library_id = ?1", [&lid])?;
            tx.execute("delete from image_items where library_id = ?1", [&lid])?;
            tx.execute(
                "delete from video_library_sources where library_id = ?1",
                [&lid],
            )?;
            tx.execute("delete from video_libraries where id = ?1", [&lid])?;
            Ok(())
        })
        .await;
    if let Err(e) = done {
        return internal(&rid, e);
    }

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let pattern = format!("%{id}%");
    let canceled = state
        .db
        .write(move |tx| {
            tx.execute(
                "update tasks set state = 'canceled', finished_at = ?1 \
                 where type in ('video.scan', 'video.trickplay') \
                   and state in ('pending', 'running', 'paused') \
                   and payload like ?2",
                rusqlite::params![now_ms, &pattern],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = canceled {
        return internal(&rid, e);
    }

    // 图集缓存按库分目录，整库删掉时顺手清干净（尽力而为，失败不影响删除）
    let dir = std::path::Path::new(&trickplay_root(&state)).join(&id);
    let _ = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(dir)).await;

    // 库删除后退订其监控根（对齐 TS `void h.libWatch.refresh()`）
    state.lib_watch.kick("video");
    json_ok(json!({ "ok": true }))
}

async fn scan_enqueue(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let lib_id = match body.get("libraryId") {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    };
    let libs_raw = state
        .db
        .read(move |conn| {
            if let Some(lid) = lib_id {
                let mut stmt = conn.prepare(
                    "select id, auto_scrape, auto_subtitle from video_libraries where id = ?1",
                )?;
                let mut rows = stmt.query([&lid])?;
                if let Some(r) = rows.next()? {
                    Ok(vec![(
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<i64>>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                    )])
                } else {
                    Ok(Vec::new())
                }
            } else {
                let mut stmt =
                    conn.prepare("select id, auto_scrape, auto_subtitle from video_libraries")?;
                let rows = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<i64>>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                    ))
                })?;
                let mut out = Vec::new();
                for r in rows {
                    out.push(r?);
                }
                Ok(out)
            }
        })
        .await;
    let libs = match libs_raw {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    if body.get("libraryId").is_some() && libs.is_empty() {
        return not_found(&rid, "library not found");
    }

    let mut out = Vec::new();
    for (id, auto_scrape, auto_subtitle) in libs {
        let (task_id, reused) = match state
            .queue
            .enqueue_if_idle("video.scan", &json!({ "libraryId": id }), None, Some(1))
            .await
        {
            Ok(v) => v,
            Err(e) => return internal(&rid, e),
        };
        out.push(json!({ "libraryId": id, "taskId": task_id, "reused": reused }));
        if auto_scrape == Some(1) {
            let _ = state
                .queue
                .enqueue_if_idle(
                    "video.scrape.auto",
                    &json!({ "libraryId": id }),
                    None,
                    Some(1),
                )
                .await;
        }
        if auto_subtitle == Some(1) {
            let _ = state
                .queue
                .enqueue_if_idle(
                    "video.subtitle.fetch",
                    &json!({ "libraryId": id }),
                    None,
                    Some(2),
                )
                .await;
        }
    }
    json_ok(json!({ "tasks": out }))
}

fn clamp_days(q: &serde_json::Map<String, Value>) -> i64 {
    let n = match q.get("days") {
        Some(v) => js_number(Some(v)),
        None => 0.0,
    };
    if !n.is_finite() || n == 0.0 {
        14
    } else {
        (n.trunc() as i64).clamp(1, 120)
    }
}

fn strip_detail(v: &Value) -> Value {
    // TS fast-json-stringify 按 statsItem.byLibrary 的 schema 输出，丢弃 detail 里的多余字段
    let Value::Array(arr) = v else {
        return Value::Array(Vec::new());
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(m) = item.as_object() else {
            continue;
        };
        let n = |k: &str| js_number(Some(m.get(k).unwrap_or(&Value::Null))).trunc() as i64;
        out.push(json!({
            "id": js_string(m.get("id")),
            "name": js_string(m.get("name")),
            "total": n("total"),
            "scraped": n("scraped"),
            "unscraped": n("unscraped"),
            "noCNoSub": n("noCNoSub"),
        }));
    }
    Value::Array(out)
}

async fn scrape_progress(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let limit = clamp_days(&q);
    let rows = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select day, total, scraped, unscraped, with_c, with_sub, no_c_no_sub, detail, created_at \
                 from video_scrape_stats order by day desc limit ?1",
            )?;
            let mapped = stmt.query_map([limit], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(5)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(6)?.unwrap_or(0),
                    r.get::<_, Option<String>>(7)?,
                    r.get::<_, Option<i64>>(8)?.unwrap_or(0),
                ))
            })?;
            let mut items = Vec::new();
            for row in mapped {
                let (day, total, scraped, unscraped, with_c, with_sub, no_c, detail, created_at) =
                    row?;
                let by = detail
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .map(|v| strip_detail(&v))
                    .unwrap_or_else(|| Value::Array(Vec::new()));
                items.push(json!({
                    "day": day,
                    "total": total,
                    "scraped": scraped,
                    "unscraped": unscraped,
                    "withC": with_c,
                    "withSub": with_sub,
                    "noCNoSub": no_c,
                    "byLibrary": by,
                    "createdAt": created_at,
                }));
            }
            Ok(items)
        })
        .await;
    let items = match rows {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    let latest = items.first().cloned().unwrap_or(Value::Null);
    json_ok(json!({ "latest": latest, "items": items }))
}

async fn scrape_progress_refresh(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    match state
        .queue
        .enqueue_if_idle("video.scrape.progress", &json!({}), None, Some(1))
        .await
    {
        Ok((id, _)) => json_ok(json!({ "taskId": id })),
        Err(e) => internal(&rid, e),
    }
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new()
        .route("/api/v1/video/libraries/remove", post(library_remove))
        .route("/api/v1/video/scan/enqueue", post(scan_enqueue))
        .route("/api/v1/video/scrape/progress", get(scrape_progress))
        .route(
            "/api/v1/video/scrape/progress/refresh",
            post(scrape_progress_refresh),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_clamp_matches_ts() {
        let mut q = serde_json::Map::new();
        assert_eq!(clamp_days(&q), 14);
        q.insert("days".into(), json!("0"));
        assert_eq!(clamp_days(&q), 14);
        q.insert("days".into(), json!("3"));
        assert_eq!(clamp_days(&q), 3);
        q.insert("days".into(), json!("999"));
        assert_eq!(clamp_days(&q), 120);
    }
}

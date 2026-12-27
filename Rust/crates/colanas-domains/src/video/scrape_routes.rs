//! 刮削动作路由：`POST /api/v1/video/scrape/start`、`POST /api/v1/video/scrape/batch`
//! （迁移自 `routes/scrape.ts` 单条 / 批量刮削入口；编排在 `scrape_engine`）。

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::post;
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::{js_number, js_string};
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use futures_util::stream::StreamExt;
use rusqlite::params_from_iter;
use rusqlite::types::Value as SqlValue;
use serde_json::{Map, Value, json};

use crate::video::scrape_engine::{ScrapeOptions, ScrapeOutcome, scrape_item};

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

async fn scrape_start(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = js_string(body.get("id"));
    if id.is_empty() {
        return error_response(&ApiError::code(ErrorCode::BadRequest, "id required"), &rid);
    }
    let tmdb_id = body
        .get("tmdbId")
        .and_then(|v| v.as_i64())
        .filter(|n| *n > 0);
    let mode = if body.get("mode").and_then(|v| v.as_str()) == Some("force") {
        "force"
    } else {
        "auto"
    };
    let media_type = body
        .get("mediaType")
        .and_then(|v| v.as_str())
        .filter(|s| *s == "movie" || *s == "tv")
        .map(|s| s.to_string());
    let write_sidecar = body.get("writeSidecar").and_then(|v| v.as_bool());
    let opts = ScrapeOptions {
        mode: mode.to_string(),
        media_type,
        tmdb_id,
        write_sidecar,
    };
    match scrape_item(&state, &id, &opts).await {
        Ok(out) => json_ok(out.to_json()),
        Err(e) => internal(&rid, e),
    }
}

async fn batch_ids(
    state: &Arc<KernelState>,
    body: &Value,
    limit: i64,
    refresh_nfo: bool,
    retry_failed: bool,
) -> Result<Vec<String>, String> {
    if let Some(arr) = body.get("ids").and_then(|v| v.as_array())
        && !arr.is_empty()
    {
        let take = usize::try_from(limit.max(0)).unwrap_or(usize::MAX);
        return Ok(arr.iter().take(take).map(|v| js_string(Some(v))).collect());
    }
    let library_id = body
        .get("libraryId")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let scope_all = body.get("scope").and_then(|v| v.as_str()) == Some("all");
    state
        .db
        .read(move |conn| {
            let mut sql = String::from(
                "select id from video_items where media_type = 'video' and coalesce(match_nfo, 1) = 1",
            );
            let mut params: Vec<SqlValue> = Vec::new();
            if !library_id.is_empty() {
                sql.push_str(" and library_id = ?");
                params.push(SqlValue::Text(library_id));
            }
            if refresh_nfo {
                sql.push_str(" and coalesce(nfo_source, 'none') <> 'none'");
            } else if retry_failed || !scope_all {
                sql.push_str(" and coalesce(nfo_source, 'none') = 'none'");
            }
            sql.push_str(" order by mtime desc limit ?");
            params.push(SqlValue::Integer(limit));
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(params.iter()), |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .map_err(|e| e.to_string())
}

fn label_of_item(id: &str, rel_path: Option<&str>) -> String {
    let base = crate::video::sidecars::js_basename(rel_path.unwrap_or(""));
    if base.is_empty() {
        id.to_string()
    } else {
        base
    }
}

async fn labels_for(
    state: &Arc<KernelState>,
    failed_ids: &[String],
) -> Result<HashMap<String, String>, String> {
    if failed_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let ids = failed_ids.to_vec();
    let rows = state
        .db
        .read(move |conn| {
            let marks = vec!["?"; ids.len()].join(",");
            let sql = format!("select id, rel_path from video_items where id in ({marks})");
            let mut stmt = conn.prepare(&sql)?;
            let mut out: Vec<(String, Option<String>)> = Vec::new();
            let mut rs = stmt.query(params_from_iter(ids.iter()))?;
            while let Some(r) = rs.next()? {
                out.push((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?));
            }
            Ok(out)
        })
        .await
        .map_err(|e| e.to_string())?;
    let mut map = HashMap::new();
    for (id, rel) in rows {
        map.insert(id.clone(), label_of_item(&id, rel.as_deref()));
    }
    Ok(map)
}

async fn scrape_batch(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let n = js_number(body.get("limit"));
    let limit = if !n.is_finite() || n == 0.0 {
        200
    } else {
        n.trunc().clamp(1.0, 5000.0) as i64
    };
    let retry_failed = matches!(body.get("retryFailed"), Some(Value::Bool(true)));
    let refresh_nfo = matches!(body.get("refreshNfo"), Some(Value::Bool(true)));
    let scrape_mode = if refresh_nfo {
        "refresh"
    } else if body.get("mode").and_then(|v| v.as_str()) == Some("force") {
        "force"
    } else {
        "auto"
    };
    let ids = match batch_ids(&state, &body, limit, refresh_nfo, retry_failed).await {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    let mut results: Vec<ScrapeOutcome> = Vec::new();
    let mut failed_err: Option<String> = None;
    let concurrency = ids.len().clamp(1, 3);
    let mode = scrape_mode.to_string();
    let mut stream = futures_util::stream::iter(ids.iter().cloned())
        .map(|id| {
            let st = state.clone();
            let mode = mode.clone();
            async move {
                let opts = ScrapeOptions {
                    mode,
                    ..Default::default()
                };
                scrape_item(&st, &id, &opts).await
            }
        })
        .buffer_unordered(concurrency);
    while let Some(res) = stream.next().await {
        match res {
            Ok(o) => results.push(o),
            Err(e) => {
                failed_err = Some(e);
                break;
            }
        }
    }
    if let Some(e) = failed_err {
        return internal(&rid, e);
    }
    let mut scraped = 0i64;
    let mut skipped = 0i64;
    let mut notfound = 0i64;
    let mut unavailable = 0i64;
    for out in &results {
        match out.status {
            "scraped" => scraped += 1,
            "skipped" => skipped += 1,
            "notfound" => notfound += 1,
            _ => unavailable += 1,
        }
    }
    let failed: Vec<&ScrapeOutcome> = results
        .iter()
        .filter(|r| r.status != "scraped")
        .take(500)
        .collect();
    let failed_ids: Vec<String> = failed.iter().map(|r| r.item_id.clone()).collect();
    let labels = match labels_for(&state, &failed_ids).await {
        Ok(m) => m,
        Err(e) => return internal(&rid, e),
    };
    let mut items = Vec::new();
    for r in &failed {
        let mut m = Map::new();
        m.insert("id".into(), json!(r.item_id));
        m.insert("status".into(), json!(r.status));
        if let Some(s) = &r.source
            && !s.is_empty()
        {
            m.insert("source".into(), json!(s));
        }
        let title = r
            .title
            .as_deref()
            .filter(|t| !t.is_empty())
            .map(|t| t.to_string())
            .or_else(|| labels.get(&r.item_id).cloned().filter(|t| !t.is_empty()));
        if let Some(t) = title {
            m.insert("title".into(), json!(t));
        }
        if let Some(reason) = &r.reason
            && !reason.is_empty()
        {
            m.insert("reason".into(), json!(reason));
        }
        items.push(Value::Object(m));
    }
    json_ok(json!({
        "queued": 0,
        "scanned": ids.len(),
        "scraped": scraped,
        "skipped": skipped,
        "notfound": notfound,
        "unavailable": unavailable,
        "items": items,
    }))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new()
        .route("/api/v1/video/scrape/start", post(scrape_start))
        .route("/api/v1/video/scrape/batch", post(scrape_batch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_of_item_cases() {
        assert_eq!(label_of_item("v1", Some("dir/Movie.mkv")), "Movie.mkv");
        assert_eq!(label_of_item("v2", None), "v2");
        assert_eq!(label_of_item("v3", Some("")), "v3");
        assert_eq!(label_of_item("v4", Some("dir/")), "dir");
        assert_eq!(label_of_item("v5", Some("/")), "v5");
    }
}

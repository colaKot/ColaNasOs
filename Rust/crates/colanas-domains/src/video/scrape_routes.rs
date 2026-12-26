//! 刮削动作路由：`POST /api/v1/video/scrape/start`、`POST /api/v1/video/scrape/batch`
//! （迁移自 `routes/scrape.ts` 单条 / 批量刮削入口）。
//!
//! 目前落地路由、schema、批量选片查询与不联网的确定性前置判定（条目不存在 / 已排除 /
//! 库停用 / 未配置 TMDB Key）；番号源抓取、TMDB 搜索与写库的完整刮削编排待后续分片。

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
use rusqlite::params_from_iter;
use rusqlite::types::Value as SqlValue;
use serde_json::{Map, Value, json};

use crate::discover_remote::is_configured;
use crate::video::scrape_settings::{tmdb_api_key_of, tmdb_config_of};

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

struct ScrapeRow {
    match_nfo: Option<i64>,
    scrape_enabled: Option<i64>,
    jp_movie: Option<i64>,
    code: String,
}

#[derive(Clone)]
pub(crate) struct ScrapeOutcome {
    pub(crate) status: &'static str,
    item_id: String,
    source: Option<String>,
    title: Option<String>,
    reason: Option<String>,
}

impl ScrapeOutcome {
    fn simple(status: &'static str, item_id: &str, reason: &str) -> Self {
        ScrapeOutcome {
            status,
            item_id: item_id.to_string(),
            source: None,
            title: None,
            reason: Some(reason.to_string()),
        }
    }

    fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("status".into(), json!(self.status));
        m.insert("itemId".into(), json!(self.item_id));
        if let Some(s) = &self.source
            && !s.is_empty()
        {
            m.insert("source".into(), json!(s));
        }
        if let Some(t) = &self.title
            && !t.is_empty()
        {
            m.insert("title".into(), json!(t));
        }
        if let Some(r) = &self.reason
            && !r.is_empty()
        {
            m.insert("reason".into(), json!(r));
        }
        Value::Object(m)
    }
}

pub(crate) async fn deterministic_scrape(
    state: &Arc<KernelState>,
    id: &str,
    tmdb_id: Option<i64>,
) -> Result<ScrapeOutcome, String> {
    let row = state
        .db
        .read({
            let id = id.to_string();
            move |conn| {
                let mut stmt = conn.prepare(
                    "select i.match_nfo, l.scrape_enabled, l.jp_movie, i.code \
                     from video_items i left join video_libraries l on l.id = i.library_id \
                     where i.id = ?1",
                )?;
                let mut rows = stmt.query([&id])?;
                match rows.next()? {
                    Some(r) => Ok(Some(ScrapeRow {
                        match_nfo: r.get::<_, Option<i64>>(0)?,
                        scrape_enabled: r.get::<_, Option<i64>>(1)?,
                        jp_movie: r.get::<_, Option<i64>>(2)?,
                        code: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    })),
                    None => Ok(None),
                }
            }
        })
        .await
        .map_err(|e| e.to_string())?;
    let Some(row) = row else {
        return Ok(ScrapeOutcome::simple("notfound", id, "item not found"));
    };
    // JS 的 Number(null) === 0：无 match_nfo 值按排除处理；SQLite 默认值为 1，
    // 这里与 TS 保持一致直接按 == 0 判断，null 转 0 后也算排除。
    if row.match_nfo.unwrap_or(0) == 0 {
        return Ok(ScrapeOutcome::simple("skipped", id, "excluded"));
    }
    if row.scrape_enabled.unwrap_or(0) == 0 {
        return Ok(ScrapeOutcome::simple("skipped", id, "library disabled"));
    }
    if row.jp_movie.unwrap_or(0) == 1 && !row.code.trim().is_empty() && tmdb_id.is_none() {
        return Ok(ScrapeOutcome::simple(
            "unavailable",
            id,
            "scrape_jp_unmigrated",
        ));
    }
    let cfg = tmdb_config_of(state);
    if !is_configured(&cfg) {
        let reason = if tmdb_api_key_of(state).is_empty() {
            "未配置 TMDB API Key"
        } else {
            "TMDB 未就绪"
        };
        return Ok(ScrapeOutcome::simple("unavailable", id, reason));
    }
    Ok(ScrapeOutcome::simple(
        "unavailable",
        id,
        "scrape_engine_unmigrated",
    ))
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
    match deterministic_scrape(&state, &id, tmdb_id).await {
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
        return Ok(arr
            .iter()
            .take(take)
            .map(|v| js_string(Some(v)))
            .collect::<Vec<_>>());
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
            let rows = stmt.query_map(params_from_iter(params.iter()), |r| {
                r.get::<_, String>(0)
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .map_err(|e| e.to_string())
}

/// TS `path.basename(String(rel_path || '')) || r.id`：文件名兜底为空时用条目 id。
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
        let label = label_of_item(&id, rel.as_deref());
        map.insert(id, label);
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
    let _scrape_mode = if refresh_nfo {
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
    let mut scraped = 0i64;
    let mut skipped = 0i64;
    let mut notfound = 0i64;
    let mut unavailable = 0i64;
    // 逐条执行（当前仅确定性分支、无网络 IO；完整刮削的 3 路并发在后续分片接入）。
    for id in &ids {
        let out = match deterministic_scrape(&state, id, None).await {
            Ok(o) => o,
            Err(e) => return internal(&rid, e),
        };
        match out.status {
            "scraped" => scraped += 1,
            "skipped" => skipped += 1,
            "notfound" => notfound += 1,
            _ => unavailable += 1,
        }
        results.push(out);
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

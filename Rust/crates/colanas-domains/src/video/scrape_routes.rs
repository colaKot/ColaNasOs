//! 刮削动作路由：`POST /api/v1/video/scrape/start`（迁移自 `routes/scrape.ts`）。
//!
//! 本分片先落地路由、schema 与确定性前置判定（条目不存在 / 已排除 / 库停用 / 未配置
//! TMDB Key）；番号源抓取、TMDB 搜索与写库的完整刮削编排待后续分片。

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::post;
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::js_string;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use serde_json::json;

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

async fn scrape_start(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = js_string(body.get("id"));
    if id.is_empty() {
        return error_response(&ApiError::code(ErrorCode::BadRequest, "id required"), &rid);
    }
    let row = match state
        .db
        .read({
            let id = id.clone();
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
    {
        Ok(r) => r,
        Err(e) => return internal(&rid, e),
    };
    let Some(row) = row else {
        return json_ok(json!({
            "status": "notfound",
            "itemId": id,
            "reason": "item not found",
        }));
    };
    // JS 的 Number(null) === 0：无 match_nfo 值按排除处理；SQLite 默认值为 1，
    // 这里与 TS 保持一致直接按 == 0 判断，null 转 0 后也算排除。
    if row.match_nfo.unwrap_or(0) == 0 {
        return json_ok(json!({
            "status": "skipped",
            "itemId": id,
            "reason": "excluded",
        }));
    }
    if row.scrape_enabled.unwrap_or(0) == 0 {
        return json_ok(json!({
            "status": "skipped",
            "itemId": id,
            "reason": "library disabled",
        }));
    }
    let tmdb_id = body
        .get("tmdbId")
        .and_then(|v| v.as_i64())
        .filter(|n| *n > 0);
    if row.jp_movie.unwrap_or(0) == 1 && !row.code.trim().is_empty() && tmdb_id.is_none() {
        return json_ok(json!({
            "status": "unavailable",
            "itemId": id,
            "reason": "scrape_jp_unmigrated",
        }));
    }
    let cfg = tmdb_config_of(&state);
    if !is_configured(&cfg) {
        let reason = if tmdb_api_key_of(&state).is_empty() {
            "未配置 TMDB API Key"
        } else {
            "TMDB 未就绪"
        };
        return json_ok(json!({
            "status": "unavailable",
            "itemId": id,
            "reason": reason,
        }));
    }
    json_ok(json!({
        "status": "unavailable",
        "itemId": id,
        "reason": "scrape_engine_unmigrated",
    }))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new().route("/api/v1/video/scrape/start", post(scrape_start))
}

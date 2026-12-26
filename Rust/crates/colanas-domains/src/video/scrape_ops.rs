//! 刮削显式动作：
//! `POST /api/v1/video/scrape/cleanup`（清空一条刮削结果）、
//! `POST /api/v1/video/scrape/match`（设置是否参与自动刮削）
//! （迁移自 `routes/scrape.ts` 与 `scrape.ts` 的 cleanupScrape/setMatchNfo）。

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

use crate::video::util::now_secs;

fn bad_request(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::BadRequest, msg), rid)
}

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

async fn scrape_cleanup(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = js_string(body.get("id"));
    if id.is_empty() {
        return bad_request(&rid, "id required");
    }
    let res = state
        .db
        .write(move |tx| {
            let n = tx.execute(
                "update video_items set \
                   nfo_name = null, nfo_original_name = null, nfo_year = null, nfo_score = null, \
                   nfo_overview = null, nfo_runtime = null, nfo_release_date = null, nfo_studio = null, \
                   nfo_genres = null, nfo_regions = null, nfo_actors = null, nfo_directors = null, \
                   nfo_poster = null, nfo_fanart = null, nfo_thumb = null, \
                   nfo_imdb_id = null, nfo_douban_id = null, nfo_tmdb_id = null, \
                   nfo_source = 'none', nfo_updated_at = ?1 \
                 where id = ?2",
                rusqlite::params![now_secs(), &id],
            )?;
            Ok(n > 0)
        })
        .await;
    match res {
        Ok(cleared) => json_ok(json!({ "cleared": cleared })),
        Err(e) => internal(&rid, e),
    }
}

async fn scrape_match(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = js_string(body.get("id"));
    if id.is_empty() {
        return bad_request(&rid, "id required");
    }
    let match_flag = !matches!(body.get("match"), Some(serde_json::Value::Bool(false)));
    let res = state
        .db
        .write(move |tx| {
            let n = tx.execute(
                "update video_items set match_nfo = ?1 where id = ?2",
                rusqlite::params![if match_flag { 1 } else { 0 }, &id],
            )?;
            Ok(n > 0)
        })
        .await;
    match res {
        Ok(ok) => json_ok(json!({ "ok": ok })),
        Err(e) => internal(&rid, e),
    }
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new()
        .route("/api/v1/video/scrape/cleanup", post(scrape_cleanup))
        .route("/api/v1/video/scrape/match", post(scrape_match))
}

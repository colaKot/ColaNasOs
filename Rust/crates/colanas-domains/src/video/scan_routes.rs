//! 同步视频扫描：`POST /api/v1/video/scan`（迁移自 `routes/library.ts` 扫描入口）。
//!
//! 调用 `scan_engine::scan_library_basic` 完成 ffprobe/NFO/图片/多来源/SMB/libWatch 增量
//! 扫描，扫描后按库设置入队自动刮削 / trickplay / 字幕任务，并写回库统计。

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

use crate::video::scan_engine::{ScanSummary, scan_library_basic, scan_totals_json};
use crate::video::sources::load_library;

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

async fn scan(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let library_id = js_string(body.get("libraryId"));
    let limit = body
        .get("limit")
        .and_then(|v| v.as_i64())
        .unwrap_or(200000)
        .clamp(1, 200000);
    let prune = !matches!(body.get("prune"), Some(serde_json::Value::Bool(false)));
    let libs_res = state
        .db
        .read({
            let library_id = library_id.clone();
            move |conn| -> Result<Vec<(String, String)>, colanas_db::DbError> {
                let mut out: Vec<(String, String)> = Vec::new();
                if library_id.is_empty() {
                    let mut stmt =
                        conn.prepare("select id, coalesce(name,'') from video_libraries")?;
                    let mut rs = stmt.query([])?;
                    while let Some(r) = rs.next()? {
                        out.push((r.get(0)?, r.get(1)?));
                    }
                } else {
                    let lib = load_library(conn, &library_id)?;
                    if let Some(lib) = lib {
                        let name: String = conn
                            .query_row(
                                "select coalesce(name,'') from video_libraries where id = ?1",
                                [&library_id],
                                |r| r.get(0),
                            )
                            .unwrap_or_default();
                        out.push((lib.id, name));
                    }
                }
                Ok(out)
            }
        })
        .await;
    let libs = match libs_res {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    if !library_id.is_empty() && libs.is_empty() {
        return error_response(
            &ApiError::code(ErrorCode::NotFound, "library not found"),
            &rid,
        );
    }
    let mut total = ScanSummary {
        videos: 0,
        images: 0,
        added: 0,
        updated: 0,
        skipped: 0,
        probed: 0,
        nfo_filled: 0,
        missing: 0,
        pruned: 0,
        errors: Vec::new(),
    };
    for (lib_id, lib_name) in &libs {
        let lib = state
            .db
            .read({
                let lib_id = lib_id.clone();
                move |conn| load_library(conn, &lib_id).map_err(colanas_db::DbError::from)
            })
            .await
            .ok()
            .flatten();
        let Some(lib) = lib else {
            continue;
        };
        let r = scan_library_basic(&state, &lib, limit, prune).await;
        total.videos += r.videos;
        total.images += r.images;
        total.added += r.added;
        total.updated += r.updated;
        total.skipped += r.skipped;
        total.probed += r.probed;
        total.nfo_filled += r.nfo_filled;
        total.missing += r.missing;
        total.pruned += r.pruned;
        if !r.errors.is_empty() {
            tracing::warn!(library = %lib_name, errors = ?r.errors, "video.scan: source unreachable");
        }
        for e in r.errors {
            total.errors.push(format!("{lib_name}: {e}"));
        }
    }
    for (lib_id, _) in &libs {
        let _ = state
            .queue
            .enqueue_if_idle(
                "video.subtitle.fetch",
                &json!({ "libraryId": lib_id }),
                None,
                Some(2),
            )
            .await;
    }
    tracing::info!(
        libraries = libs.len(),
        videos = total.videos,
        images = total.images,
        added = total.added,
        updated = total.updated,
        skipped = total.skipped,
        probed = total.probed,
        missing = total.missing,
        pruned = total.pruned,
        nfo_filled = total.nfo_filled,
        errors = total.errors.len(),
        "video.scan"
    );
    json_ok(scan_totals_json(libs.len() as i64, &total))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new().route("/api/v1/video/scan", post(scan))
}

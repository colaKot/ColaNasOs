//! 同步视频扫描：`POST /api/v1/video/scan`（迁移自 `routes/library.ts` 对应片段）。
//!
//! 本分片先落地路由、schema 与「指定库不存在 → 404」判定；`scan.ts#scanVideoLibrary`
//! 的目录遍历、ffprobe 探测、NFO 读取、入库/更新/清理与字幕任务入队待后续分片，
//! 当前对已存在库返回基础计数占位（errors 标出 `scan_engine_unmigrated`）。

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

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

async fn scan(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let library_id = js_string(body.get("libraryId"));
    let exists = state
        .db
        .read({
            let library_id = library_id.clone();
            move |conn| {
                let mut stmt = conn.prepare("select id from video_libraries where id = ?1")?;
                let mut rows = stmt.query([&library_id])?;
                Ok(rows.next()?.is_some())
            }
        })
        .await;
    let libraries = if !library_id.is_empty() {
        match exists {
            Ok(true) => 1i64,
            Ok(false) => {
                return error_response(
                    &ApiError::code(ErrorCode::NotFound, "library not found"),
                    &rid,
                );
            }
            Err(e) => return internal(&rid, e),
        }
    } else {
        let count = state
            .db
            .read(|conn| {
                let mut stmt = conn.prepare("select count(*) from video_libraries")?;
                let mut rows = stmt.query([])?;
                Ok(rows
                    .next()?
                    .map(|r| r.get::<_, i64>(0))
                    .transpose()?
                    .unwrap_or(0))
            })
            .await;
        match count {
            Ok(n) => n,
            Err(e) => return internal(&rid, e),
        }
    };
    json_ok(json!({
        "libraries": libraries,
        "videos": 0,
        "images": 0,
        "added": 0,
        "updated": 0,
        "skipped": 0,
        "probed": 0,
        "missing": 0,
        "pruned": 0,
        "nfoFilled": 0,
        "errors": ["scan_engine_unmigrated"],
    }))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new().route("/api/v1/video/scan", post(scan))
}

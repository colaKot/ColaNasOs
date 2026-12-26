//! 番号源连通性诊断：`POST /api/v1/video/jp_sources/test`（迁移自 `routes/scrape.ts`）。
//!
//! 本分片先落地路由与 schema；逐源真实探测（`jp-scrape.ts#probeJpSources`）待后续分片，
//! 当前对每个源返回 `status="skipped"` 的占位结果。

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::post;
use colanas_core::json_util::js_string;
use colanas_http::response::json_ok;
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use serde_json::{Value, json};

fn meta_tube_base(state: &KernelState) -> String {
    match state.config.get("video.metatube") {
        Some(Value::Object(m)) => match m.get("baseUrl") {
            Some(Value::String(s)) => s.trim().to_string(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

async fn jp_sources_test(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let _rid = request_id_of(&req);
    let body = body_json(&req);
    let code = {
        let c = js_string(body.get("code")).trim().to_string();
        if c.is_empty() {
            "MIDE-727".to_string()
        } else {
            c
        }
    };
    let mut sources = vec!["javbus", "javdb", "r18dev"];
    if !meta_tube_base(&state).is_empty() {
        sources.push("metatube");
    }
    let items: Vec<Value> = sources
        .into_iter()
        .map(|s| {
            json!({
                "source": s,
                "ok": false,
                "status": "skipped",
                "ms": 0,
                "note": "probe_unmigrated",
            })
        })
        .collect();
    json_ok(json!({ "code": code, "items": items }))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new().route("/api/v1/video/jp_sources/test", post(jp_sources_test))
}

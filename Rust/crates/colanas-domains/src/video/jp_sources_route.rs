//! 番号源连通性诊断：`POST /api/v1/video/jp_sources/test`（迁移自 `routes/scrape.ts`）。

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::post;
use colanas_core::json_util::js_string;
use colanas_http::response::json_ok;
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use serde_json::{Value, json};

use crate::video::jp_scrape::{JpScrapeOptions, probe_jp_sources};
use crate::video::scrape_settings::read_settings;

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
    let s = read_settings(&state);
    let opts = JpScrapeOptions {
        timeout_ms: Some(8000),
        meta_tube_base: if s.meta_tube_base.trim().is_empty() {
            None
        } else {
            Some(s.meta_tube_base.clone())
        },
        meta_tube_provider: Some(s.meta_tube_provider.clone()),
        ..Default::default()
    };
    let code_c = code.clone();
    let probes = tokio::task::spawn_blocking(move || probe_jp_sources(&code_c, &opts))
        .await
        .unwrap_or_default();
    let items: Vec<Value> = probes
        .into_iter()
        .map(|p| {
            let mut m = serde_json::Map::new();
            m.insert("source".into(), json!(p.source));
            m.insert("ok".into(), json!(p.ok));
            m.insert("status".into(), json!(p.status));
            m.insert("ms".into(), json!(p.ms));
            if let Some(note) = p.note
                && !note.is_empty()
            {
                m.insert("note".into(), json!(note));
            }
            Value::Object(m)
        })
        .collect();
    json_ok(json!({ "code": code, "items": items }))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new().route("/api/v1/video/jp_sources/test", post(jp_sources_test))
}

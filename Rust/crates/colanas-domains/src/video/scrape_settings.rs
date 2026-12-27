//! TMDB 刮削设置：`GET/POST /api/v1/video/tmdb/settings`
//! （迁移自 `src/modules/video/routes/scrape.ts` 的设置读写部分与 `scrape.ts::readScrapeSettings`）。

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::get;
use colanas_core::error::ApiError;
use colanas_core::json_util::{js_number, js_string};
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use serde_json::{Map, Value, json};

use crate::discover_remote::{TmdbConfig, normalize_config};

const OWN_CFG: &str = "video.tmdb";
const SHARED_CFG: &str = "discover.tmdb";

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

fn obj_of(state: &KernelState, key: &str) -> Map<String, Value> {
    match state.config.get(key) {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

fn pick(own: &Map<String, Value>, shared: &Map<String, Value>, key: &str) -> String {
    if let Some(v) = own.get(key)
        && !v.is_null()
    {
        let s = js_string(Some(v)).trim().to_string();
        if !s.is_empty() {
            return s;
        }
    }
    match shared.get(key) {
        None | Some(Value::Null) => String::new(),
        Some(v) => js_string(Some(v)).trim().to_string(),
    }
}

pub(crate) struct ScrapeSettings {
    pub api_key: String,
    pub language: String,
    pub image_base: String,
    pub base_url: String,
    pub write_sidecar: bool,
    pub min_score: f64,
    pub meta_tube_base: String,
    pub meta_tube_provider: String,
}

pub(crate) fn read_settings(state: &KernelState) -> ScrapeSettings {
    let own = obj_of(state, OWN_CFG);
    let shared = obj_of(state, SHARED_CFG);
    let api_key = pick(&own, &shared, "apiKey");
    let mut language = pick(&own, &shared, "language");
    if language.is_empty() {
        language = "zh-CN".to_string();
    }
    let image_base = pick(&own, &shared, "imageBase");
    let base_url = pick(&own, &shared, "baseUrl");
    let ws = own.get("writeSidecar");
    let write_sidecar = matches!(ws, Some(Value::Bool(true)))
        || matches!(ws, Some(Value::Number(n)) if n.as_f64() == Some(1.0));
    let n = js_number(own.get("minScore"));
    let min_score = if n.is_finite() && n > 0.0 { n } else { 2.0 };
    let mt = obj_of(state, "video.metatube");
    let meta_tube_base = mt
        .get("baseUrl")
        .map(|v| js_string(Some(v)).trim().to_string())
        .unwrap_or_default();
    let mut meta_tube_provider = mt
        .get("provider")
        .map(|v| js_string(Some(v)).trim().to_string())
        .unwrap_or_default();
    if meta_tube_provider.is_empty() {
        meta_tube_provider = "FANZA".to_string();
    }
    ScrapeSettings {
        api_key,
        language,
        image_base,
        base_url,
        write_sidecar,
        min_score,
        meta_tube_base,
        meta_tube_provider,
    }
}

pub(crate) fn tmdb_config_of(state: &KernelState) -> TmdbConfig {
    let s = read_settings(state);
    let mut m = Map::new();
    m.insert("apiKey".into(), Value::String(s.api_key));
    m.insert("language".into(), Value::String(s.language));
    if !s.image_base.is_empty() {
        m.insert("imageBase".into(), Value::String(s.image_base));
    }
    if !s.base_url.is_empty() {
        m.insert("baseUrl".into(), Value::String(s.base_url));
    }
    normalize_config(Some(&Value::Object(m)))
}

pub(crate) fn tmdb_api_key_of(state: &KernelState) -> String {
    read_settings(state).api_key
}

fn settings_json(s: &ScrapeSettings) -> Value {
    let min = if s.min_score.fract() == 0.0 {
        json!(s.min_score as i64)
    } else {
        json!(s.min_score)
    };
    json!({
        "apiKey": s.api_key,
        "language": s.language,
        "writeSidecar": s.write_sidecar,
        "minScore": min,
        "configured": !s.api_key.is_empty(),
    })
}

async fn tmdb_settings_get(State(state): State<Arc<KernelState>>) -> Response {
    json_ok(settings_json(&read_settings(&state)))
}

async fn tmdb_settings_set(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let mut next = obj_of(&state, OWN_CFG);
    if body.get("apiKey").is_some() {
        let v = js_string(body.get("apiKey")).trim().to_string();
        next.insert("apiKey".into(), Value::String(v));
    }
    if body.get("language").is_some() {
        let mut v = js_string(body.get("language")).trim().to_string();
        if v.is_empty() {
            v = "zh-CN".to_string();
        }
        next.insert("language".into(), Value::String(v));
    }
    if body.get("writeSidecar").is_some() {
        let b = matches!(body.get("writeSidecar"), Some(Value::Bool(true)));
        next.insert("writeSidecar".into(), Value::Bool(b));
    }
    if body.get("minScore").is_some() {
        let n = js_number(body.get("minScore"));
        if n.is_finite() && (0.0..=20.0).contains(&n) {
            let val = if n.fract() == 0.0 {
                json!(n as i64)
            } else {
                json!(n)
            };
            next.insert("minScore".into(), val);
        }
    }
    if let Err(e) = state.config.set(OWN_CFG, Value::Object(next)).await {
        return internal(&rid, e);
    }
    json_ok(settings_json(&read_settings(&state)))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new().route(
        "/api/v1/video/tmdb/settings",
        get(tmdb_settings_get).post(tmdb_settings_set),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_prefers_own_then_shared() {
        let mut own = Map::new();
        own.insert("apiKey".into(), json!("   "));
        own.insert("language".into(), json!(" en-US "));
        let mut shared = Map::new();
        shared.insert("apiKey".into(), json!("shared-key"));
        shared.insert("language".into(), json!("ja-JP"));
        assert_eq!(pick(&own, &shared, "apiKey"), "shared-key");
        assert_eq!(pick(&own, &shared, "language"), "en-US");
        assert_eq!(pick(&own, &shared, "missing"), "");
    }
}

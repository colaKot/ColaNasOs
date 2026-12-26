//! transfer 域（迁移自 `src/modules/transfer/index.ts`）：传输中心 10 条路由。
//!
//! 权限只复用 `files:read` / `files:write`（不新增 scope）。
//! 保留策略存 `config` 键 `transfer.retentionDays`（默认 7 天，0 = 永久保留）；列表接口按小时节流自动清理。

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use axum::Router;
use axum::extract::{Path, Request, State};
use axum::response::Response;
use axum::routing::{get, post};
use colanas_core::error::ApiError;
use colanas_core::json_util::{js_number, js_string};
use colanas_core::transfer_store::{BeginInput, ListOpts, TransferStore};
use colanas_http::meta::RouteMeta;
use colanas_http::query::parse_query;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::{AuthUser, KernelState};
use colanas_http::{body_json, request_id_of};
use percent_encoding::percent_decode_str;
use serde_json::{Value, json};

const RETENTION_KEY: &str = "transfer.retentionDays";
const DEFAULT_RETENTION_DAYS: i64 = 7;

static LAST_AUTO_PRUNE_MS: AtomicI64 = AtomicI64::new(0);

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn register_metas(state: &KernelState) {
    let m = |method: &str, path: &str, meta: RouteMeta| state.register_meta(method, path, meta);
    m(
        "GET",
        "/api/v1/transfer/sessions",
        RouteMeta::new("files:read").schema("transfer.sessions"),
    );
    m(
        "GET",
        "/api/v1/transfer/sessions/{id}",
        RouteMeta::new("files:read"),
    );
    m(
        "POST",
        "/api/v1/transfer/begin",
        RouteMeta::new("files:write").schema("transfer.begin"),
    );

    m(
        "POST",
        "/api/v1/transfer/finish",
        RouteMeta::new("files:write").schema("transfer.id"),
    );
    m(
        "POST",
        "/api/v1/transfer/cancel",
        RouteMeta::new("files:write").schema("transfer.id"),
    );
    m(
        "POST",
        "/api/v1/transfer/pause",
        RouteMeta::new("files:write").schema("transfer.id"),
    );
    m(
        "POST",
        "/api/v1/transfer/resume",
        RouteMeta::new("files:write").schema("transfer.id"),
    );
    m(
        "POST",
        "/api/v1/transfer/prune",
        RouteMeta::new("files:write").schema("transfer.prune"),
    );
    m(
        "GET",
        "/api/v1/transfer/retention",
        RouteMeta::new("files:read"),
    );
    m(
        "POST",
        "/api/v1/transfer/retention",
        RouteMeta::new("files:write").schema("transfer.retention"),
    );
}

/// transfer 域路由
pub fn router(state: &Arc<KernelState>) -> Router<Arc<KernelState>> {
    register_metas(state);
    Router::new()
        .route("/api/v1/transfer/sessions", get(sessions_list))
        .route("/api/v1/transfer/sessions/{id}", get(session_get))
        .route("/api/v1/transfer/begin", post(transfer_begin))
        .route("/api/v1/transfer/finish", post(transfer_finish))
        .route("/api/v1/transfer/cancel", post(transfer_cancel))
        .route("/api/v1/transfer/pause", post(transfer_pause))
        .route("/api/v1/transfer/resume", post(transfer_resume))
        .route("/api/v1/transfer/prune", post(transfer_prune))
        .route(
            "/api/v1/transfer/retention",
            get(retention_get).post(retention_set),
        )
}

// ---------------------------------------------------------------------------
// 辅助
// ---------------------------------------------------------------------------

fn b_str(body: &Value, key: &str) -> Option<String> {
    let v = body.as_object()?.get(key)?;
    match v {
        Value::Null => None,
        other => Some(js_string(Some(other))),
    }
}

fn b_present(body: &Value, key: &str) -> bool {
    body.as_object()
        .map(|o| o.contains_key(key))
        .unwrap_or(false)
}

fn b_num(body: &Value, key: &str) -> Option<f64> {
    body.as_object()?.get(key).map(|v| js_number(Some(v)))
}

fn req_uid(req: &Request) -> String {
    req.extensions()
        .get::<AuthUser>()
        .map(|a| a.0.sub.clone())
        .unwrap_or_default()
}

fn header_pick(headers: &axum::http::HeaderMap, name: &str) -> String {
    let raw = headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let decoded = percent_decode_str(raw)
        .decode_utf8()
        .map(|c| c.to_string())
        .unwrap_or_else(|_| raw.to_string());
    decoded.chars().take(64).collect()
}

fn origin_of(headers: &axum::http::HeaderMap, body: &Value) -> (String, String) {
    let h_origin = header_pick(headers, "x-colanas-client");
    let h_device = header_pick(headers, "x-colanas-device");
    let origin = if b_present(body, "origin") {
        b_str(body, "origin").unwrap_or_default()
    } else {
        h_origin
    };
    let device = if b_present(body, "device") {
        b_str(body, "device").unwrap_or_default()
    } else {
        h_device
    };
    (origin, device)
}

fn read_retention(state: &KernelState) -> i64 {
    let Some(raw) = state.config.get(RETENTION_KEY) else {
        return DEFAULT_RETENTION_DAYS;
    };
    let n = js_number(Some(&raw));
    if !n.is_finite() || n < 0.0 {
        return DEFAULT_RETENTION_DAYS;
    }
    n.floor() as i64
}

/// 自动清理（列表接口顺手调用；一小时最多一次）
fn maybe_auto_prune(state: &Arc<KernelState>) {
    let now = now_ms();
    let last = LAST_AUTO_PRUNE_MS.load(Ordering::SeqCst);
    if last != 0 && now - last < 3_600_000 {
        return;
    }
    LAST_AUTO_PRUNE_MS.store(now, Ordering::SeqCst);
    let state = state.clone();
    tokio::spawn(async move {
        let store = TransferStore::new(state.db.clone());
        let days = read_retention(&state);
        if days > 0 {
            let _ = store.prune(days as f64).await;
        }
        let _ = store.prune_failed_excess(Some(300)).await;
    });
}

fn err_internal(e: String) -> ApiError {
    ApiError::internal(e)
}

// ---------------------------------------------------------------------------
// handlers
// ---------------------------------------------------------------------------

async fn sessions_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    maybe_auto_prune(&state);
    let q = parse_query(req.uri().query());
    let store = TransferStore::new(state.db.clone());
    let state_f = q.get("state").map(|v| js_string(Some(v)));
    let direction = q.get("direction").map(|v| js_string(Some(v)));
    let owner = q.get("owner").map(|v| js_string(Some(v)));
    let kw = q.get("q").map(|v| js_string(Some(v)));
    let limit = q.get("limit").map(|v| js_number(Some(v)));
    let offset = q.get("offset").map(|v| js_number(Some(v)));
    let listed = match store
        .list(ListOpts {
            state: state_f,
            direction,
            owner,
            q: kw,
            include_background: false,
            limit,
            offset,
        })
        .await
    {
        Ok(v) => v,
        Err(e) => return error_response(&err_internal(e), &rid),
    };
    let (items, total) = listed;
    let items_json = store.fill_owner_names(items).await;
    let stats = match store.stats(false).await {
        Ok(s) => s,
        Err(e) => return error_response(&err_internal(e), &rid),
    };
    json_ok(json!({
        "items": items_json,
        "total": total,
        "stats": stats,
    }))
}

async fn session_get(
    State(state): State<Arc<KernelState>>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    let rid = request_id_of(&req);
    let store = TransferStore::new(state.db.clone());
    match store.get(&id).await {
        Ok(Some(s)) => json_ok(serde_json::to_value(&s).unwrap_or(Value::Null)),
        Ok(None) => error_response(&ApiError::not_found("session not found"), &rid),
        Err(e) => error_response(&err_internal(e), &rid),
    }
}

async fn transfer_begin(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let uid = req_uid(&req);
    let owner = if uid.is_empty() {
        "anonymous".to_string()
    } else {
        uid
    };
    let wanted = b_str(&body, "direction")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "upload".into());
    let direction = if wanted == "upload" || wanted == "download" {
        wanted
    } else {
        "upload".to_string()
    };
    let (origin, device) = origin_of(req.headers(), &body);
    let store = TransferStore::new(state.db.clone());
    let num_or_zero = |k: &str| -> i64 {
        if b_present(&body, k) {
            match b_num(&body, k) {
                Some(f) if f.is_finite() => f as i64,
                _ => 0,
            }
        } else {
            0
        }
    };
    let input = BeginInput {
        id: if b_present(&body, "id") {
            b_str(&body, "id")
        } else {
            None
        },
        owner,
        direction,
        path: b_str(&body, "path").unwrap_or_default(),
        size: Some(num_or_zero("size")),
        total_chunks: Some(num_or_zero("totalChunks")),
        origin: Some(origin),
        device: Some(device),
        scope: None,
    };
    match store.begin(input).await {
        Ok(session) => {
            state.events.emit(
                "transfer.session",
                Some(json!({
                    "id": session.id,
                    "state": session.state,
                    "direction": session.direction,
                    "path": session.path,
                })),
            );
            json_ok(json!({"session": session}))
        }
        Err(e) => error_response(&err_internal(e), &rid),
    }
}

async fn transfer_finish(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = b_str(&body, "id").unwrap_or_default();
    if id.is_empty() {
        return error_response(&ApiError::bad_request("id required"), &rid);
    }
    let store = TransferStore::new(state.db.clone());
    let session = match store.get(&id).await {
        Ok(Some(s)) => s,
        Ok(None) => return error_response(&ApiError::not_found("session not found"), &rid),
        Err(e) => return error_response(&err_internal(e), &rid),
    };
    store.finish(&id, Some(session.size)).await;
    state.events.emit(
        "transfer.session",
        Some(json!({
            "id": id,
            "state": "done",
            "direction": session.direction,
            "path": session.path,
        })),
    );
    json_ok(json!({"ok": true}))
}

async fn set_state_handler(
    state: Arc<KernelState>,
    req: Request,
    new_state: &'static str,
) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = b_str(&body, "id").unwrap_or_default();
    if id.is_empty() {
        return error_response(&ApiError::bad_request("id required"), &rid);
    }
    let store = TransferStore::new(state.db.clone());
    let session = match store.get(&id).await {
        Ok(Some(s)) => s,
        Ok(None) => return error_response(&ApiError::not_found("session not found"), &rid),
        Err(e) => return error_response(&err_internal(e), &rid),
    };
    if let Err(e) = store.set_state(&id, new_state).await {
        return error_response(&err_internal(e), &rid);
    }
    state.events.emit(
        "transfer.session",
        Some(json!({
            "id": id,
            "state": new_state,
            "direction": session.direction,
            "path": session.path,
        })),
    );
    json_ok(json!({"ok": true}))
}

async fn transfer_cancel(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    set_state_handler(state, req, "canceled").await
}

async fn transfer_pause(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    set_state_handler(state, req, "paused").await
}

async fn transfer_resume(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    set_state_handler(state, req, "active").await
}
async fn transfer_prune(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let days = if b_present(&body, "days") && !matches!(body.get("days"), Some(Value::Null)) {
        b_num(&body, "days").unwrap_or(f64::NAN)
    } else {
        0.0
    };
    let days = if days.is_finite() { days } else { 0.0 };
    let store = TransferStore::new(state.db.clone());
    match store.prune(days).await {
        Ok(affected) => json_ok(json!({"ok": true, "affected": affected as i64})),
        Err(e) => error_response(&err_internal(e), &rid),
    }
}

async fn retention_get(State(state): State<Arc<KernelState>>) -> Response {
    json_ok(json!({"days": read_retention(&state)}))
}

async fn retention_set(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let raw = match body.get("days") {
        Some(Value::Null) | None => DEFAULT_RETENTION_DAYS as f64,
        Some(v) => js_number(Some(v)),
    };
    let days = if raw.is_finite() {
        raw.floor().clamp(0.0, 3650.0) as i64
    } else {
        DEFAULT_RETENTION_DAYS
    };
    if let Err(e) = state.config.set(RETENTION_KEY, json!(days)).await {
        return error_response(&err_internal(e.to_string()), &rid);
    }
    LAST_AUTO_PRUNE_MS.store(now_ms(), Ordering::SeqCst);
    let store = TransferStore::new(state.db.clone());
    let affected = if days > 0 {
        match store.prune(days as f64).await {
            Ok(n) => n as i64,
            Err(e) => return error_response(&err_internal(e), &rid),
        }
    } else {
        0
    };
    json_ok(json!({"days": days, "affected": affected}))
}

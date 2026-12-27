//! integrations 域（对照 TS `src/modules/integrations/index.ts`）：开放集成 Webhook。
//!
//! 6 条路由：创建（一次性返回 secret）/ 列表 / 删除 / test 投递 / emit 触发 / 投递记录。
//! 投递：HMAC-SHA256 `x-colanas-signature: sha256=<hex>`，最多 3 次，5s 超时，每次写一行记录。

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::{get, post};
use colanas_core::error::{ApiError, ErrorCode};
use colanas_http::meta::RouteMeta;
use colanas_http::query::parse_query;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use serde_json::{Value, json};

pub(crate) fn js_truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|x| x != 0.0 && !x.is_nan()).unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

pub(crate) fn js_to_string(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

const ERROR_SCHEMAS_400: &[u16] = &[400];

struct HookRow {
    id: String,
    url: String,
    events: String,
    secret: String,
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn rand_bytes(n: usize) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    while out.len() < n {
        out.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    out.truncate(n);
    out
}

fn rand_b64url(n: usize) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(rand_bytes(n))
}

fn rand_hex(n: usize) -> String {
    hex::encode(rand_bytes(n))
}

fn hmac_sha256_hex(key: &[u8], msg: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut k = [0u8; 64];
    if key.len() > 64 {
        let h = Sha256::digest(key);
        k[..32].copy_from_slice(&h);
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(msg);
    let ih = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(ih);
    hex::encode(outer.finalize())
}

fn signature(secret: &str, body: &str) -> String {
    format!(
        "sha256={}",
        hmac_sha256_hex(secret.as_bytes(), body.as_bytes())
    )
}

async fn load_enabled_hooks(state: &Arc<KernelState>) -> Result<Vec<HookRow>, ApiError> {
    state
        .db
        .read(|conn| {
            let mut stmt =
                conn.prepare("select id, url, events, secret from webhooks where enabled = 1")?;
            let rows = stmt.query_map([], |r| {
                Ok(HookRow {
                    id: r.get(0)?,
                    url: r.get(1)?,
                    events: r.get(2)?,
                    secret: r.get(3)?,
                })
            })?;
            let mut v = Vec::new();
            for row in rows {
                v.push(row?);
            }
            Ok(v)
        })
        .await
        .map_err(|e| ApiError::internal(e.to_string()))
}

async fn deliver_one(
    state: &Arc<KernelState>,
    hook: &HookRow,
    event: &str,
    payload: &Value,
) -> Result<(bool, i64, Option<String>), ApiError> {
    let payload_json = if payload.is_null() {
        "null".to_string()
    } else {
        payload.to_string()
    };
    let body = format!(
        "{{\"event\":{},\"payload\":{},\"at\":{}}}",
        serde_json::to_string(event).unwrap_or_default(),
        payload_json,
        now_ms()
    );
    let sig = signature(&hook.secret, &body);
    let mut attempts: i64 = 0;
    let mut error: Option<String> = None;
    let post_url = hook.url.clone();
    let post_sig = sig.clone();
    let post_body = body.clone();
    let post_event = event.to_string();
    for i in 1..=3 {
        attempts = i;
        let url_c = post_url.clone();
        let sig_c = post_sig.clone();
        let body_c = post_body.clone();
        let event_c = post_event.clone();
        let res: Result<u16, String> = tokio::task::spawn_blocking(move || {
            let agent = ureq::AgentBuilder::new()
                .timeout(Duration::from_millis(5000))
                .build();
            match agent
                .post(&url_c)
                .set("content-type", "application/json")
                .set("x-colanas-signature", &sig_c)
                .set("x-colanas-event", &event_c)
                .send_string(&body_c)
            {
                Ok(r) => Ok(r.status()),
                Err(ureq::Error::Status(code, _)) => Err(format!("http {code}")),
                Err(_) => Err("fetch failed".to_string()),
            }
        })
        .await
        .unwrap_or_else(|_| Err("fetch failed".to_string()));
        match res {
            Ok(st) => {
                if (200..300).contains(&st) {
                    error = None;
                    break;
                }
                error = Some(format!("http {st}"));
            }
            Err(e) => {
                error = Some(e);
            }
        }
        if i < 3 {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
    let status = if error.is_some() {
        "failed"
    } else {
        "delivered"
    };
    let id = rand_b64url(8);
    let hid = hook.id.clone();
    let ev = event.to_string();
    let err_c = error.clone();
    let created = now_secs();
    state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into webhook_deliveries (id, hook_id, event, status, attempts, error, created_at) values (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                rusqlite::params![id, hid, ev, status, attempts, err_c, created],
            )?;
            Ok(())
        })
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    Ok((error.is_none(), attempts, error))
}

async fn dispatch(
    state: &Arc<KernelState>,
    event: &str,
    payload: &Value,
) -> Result<Value, ApiError> {
    let hooks = load_enabled_hooks(state).await?;
    let mut total = 0;
    let mut delivered = 0;
    let mut failed = 0;
    for hook in &hooks {
        let parsed: Value = serde_json::from_str(&hook.events).unwrap_or_else(|_| json!([]));
        let list_has = parsed
            .as_array()
            .map(|a| a.iter().any(|x| x.as_str() == Some(event)))
            .unwrap_or(false);
        if !(list_has || hook.events.contains('*')) {
            continue;
        }
        total += 1;
        let (ok, _, _) = deliver_one(state, hook, event, payload).await?;
        if ok {
            delivered += 1;
        } else {
            failed += 1;
        }
    }
    Ok(json!({"hooks": total, "delivered": delivered, "failed": failed}))
}

fn valid_http_url(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return false;
    }
    if rest.is_empty() || rest.contains(char::is_whitespace) {
        return false;
    }
    !rest.split('/').next().unwrap_or("").is_empty()
}

async fn webhook_create(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let url = match body.get("url") {
        Some(v) if js_truthy(Some(v)) => js_to_string(Some(v)),
        _ => String::new(),
    };
    if !valid_http_url(&url) {
        return error_response(&ApiError::code(ErrorCode::BadRequest, "invalid url"), &rid);
    }
    let events: Vec<Value> = body
        .get("events")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if events.is_empty() {
        return error_response(
            &ApiError::code(ErrorCode::BadRequest, "events required"),
            &rid,
        );
    }
    let id = rand_b64url(8);
    let secret = body
        .get("secret")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| rand_hex(24));
    let created = now_secs();
    let events_json = Value::Array(events.clone()).to_string();
    let id_c = id.clone();
    let url_c = url.clone();
    let secret_c = secret.clone();
    let ins = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into webhooks (id, url, events, secret, enabled, created_at) values (?1, ?2, ?3, ?4, 1, ?5)",
                rusqlite::params![id_c, url_c, events_json, secret_c, created],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = ins {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    json_ok(json!({
        "id": id,
        "url": url,
        "events": events,
        "secret": secret,
        "createdAt": now_secs(),
    }))
}

async fn webhook_list(State(state): State<Arc<KernelState>>) -> Response {
    let rows = state
        .db
        .read(|conn| {
            let mut stmt = conn.prepare(
                "select id, url, events, enabled, created_at from webhooks order by created_at desc",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })?;
            let mut v = Vec::new();
            for row in rows {
                v.push(row?);
            }
            Ok(v)
        })
        .await;
    match rows {
        Ok(list) => {
            let items: Vec<Value> = list
                .into_iter()
                .map(|(id, url, events, enabled, created_at)| {
                    let ev: Value = serde_json::from_str(&events).unwrap_or_else(|_| json!([]));
                    json!({
                        "id": id,
                        "url": url,
                        "events": ev,
                        "enabled": enabled == 1,
                        "createdAt": created_at,
                    })
                })
                .collect();
            json_ok(json!({"items": items}))
        }
        Err(e) => error_response(&ApiError::internal(e.to_string()), ""),
    }
}

async fn webhook_remove(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = body
        .get("id")
        .map(|v| js_to_string(Some(v)))
        .unwrap_or_default();
    let res = state
        .db
        .write(move |tx| {
            tx.execute("delete from webhooks where id = ?1", rusqlite::params![id])?;
            Ok(())
        })
        .await;
    match res {
        Ok(()) => json_ok(json!({"ok": true})),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

async fn webhook_test(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = body
        .get("id")
        .map(|v| js_to_string(Some(v)))
        .unwrap_or_default();
    let hooks = match load_enabled_hooks(&state).await {
        Ok(h) => h,
        Err(e) => return error_response(&e, &rid),
    };
    let Some(hook) = hooks.iter().find(|h| h.id == id) else {
        return error_response(&ApiError::code(ErrorCode::NotFound, "hook not found"), &rid);
    };
    match deliver_one(&state, hook, "test", &json!({"hello": "world"})).await {
        Ok((ok, _, _)) => json_ok(json!({
            "hooks": 1,
            "delivered": if ok { 1 } else { 0 },
            "failed": if ok { 0 } else { 1 },
        })),
        Err(e) => error_response(&e, &rid),
    }
}

async fn integration_emit(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let event = match body.get("event") {
        Some(v) if js_truthy(Some(v)) => js_to_string(Some(v)),
        _ => "unknown".to_string(),
    };
    let payload = body.get("payload").cloned().unwrap_or(Value::Null);
    match dispatch(&state, &event, &payload).await {
        Ok(v) => json_ok(v),
        Err(e) => error_response(&e, &rid),
    }
}

async fn webhook_deliveries(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let hook_id = match q.get("hookId") {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    };
    let res = state
        .db
        .read(move |conn| {
            let sql = if hook_id.is_some() {
                "select id, hook_id, event, status, attempts, error, created_at from webhook_deliveries where hook_id = ?1 order by created_at desc limit 200"
            } else {
                "select id, hook_id, event, status, attempts, error, created_at from webhook_deliveries order by created_at desc limit 200"
            };
            let mut stmt = conn.prepare(sql)?;
            let mut v = Vec::new();
            if let Some(hid) = &hook_id {
                let rows = stmt.query_map(rusqlite::params![hid], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, i64>(6)?,
                    ))
                })?;
                for row in rows {
                    v.push(row?);
                }
            } else {
                let rows = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, i64>(6)?,
                    ))
                })?;
                for row in rows {
                    v.push(row?);
                }
            }
            Ok(v)
        })
        .await;
    match res {
        Ok(list) => {
            let items: Vec<Value> = list
                .into_iter()
                .map(
                    |(id, hook_id, event, status, attempts, error, created_at)| {
                        json!({
                            "id": id,
                            "hookId": hook_id,
                            "event": event,
                            "status": status,
                            "attempts": attempts,
                            "error": error,
                            "createdAt": created_at,
                        })
                    },
                )
                .collect();
            json_ok(json!({"items": items}))
        }
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

fn register_metas(state: &KernelState) {
    let m = |method: &str, path: &str, meta: RouteMeta| state.register_meta(method, path, meta);
    m(
        "POST",
        "/api/v1/integration/webhooks",
        RouteMeta::new("system:write")
            .schema("integration.webhook_create")
            .error_schemas(ERROR_SCHEMAS_400),
    );
    m(
        "GET",
        "/api/v1/integration/webhooks",
        RouteMeta::new("system:read"),
    );
    m(
        "POST",
        "/api/v1/integration/webhooks/remove",
        RouteMeta::new("system:write").schema("integration.id"),
    );
    m(
        "POST",
        "/api/v1/integration/webhooks/test",
        RouteMeta::new("system:write").schema("integration.id"),
    );
    m(
        "POST",
        "/api/v1/integration/emit",
        RouteMeta::new("system:write").schema("integration.emit"),
    );
    m(
        "GET",
        "/api/v1/integration/deliveries",
        RouteMeta::new("system:read").schema("integration.deliveries"),
    );
}

pub fn router(state: &Arc<KernelState>) -> Router<Arc<KernelState>> {
    register_metas(state);
    Router::new()
        .route(
            "/api/v1/integration/webhooks",
            get(webhook_list).post(webhook_create),
        )
        .route("/api/v1/integration/webhooks/remove", post(webhook_remove))
        .route("/api/v1/integration/webhooks/test", post(webhook_test))
        .route("/api/v1/integration/emit", post(integration_emit))
        .route("/api/v1/integration/deliveries", get(webhook_deliveries))
}

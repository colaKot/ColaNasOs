// ApiError 是 HTTP 边界的完整错误信封（status/error/message/extra）：只在请求失败路径构造，
// 不是热路径返回值；为保持 handler 里 `?` 的直白写法，不装箱（P1 约定）。
#![allow(clippy::result_large_err)]

//! colanas-http：axum 装配 + 中间件链 + 内核路由（P1-T5；P2 起支持域路由与校验前置）。
//!
//! 中间件顺序对齐 Fastify 生命周期（`kernel/index.ts`）：
//!   请求 id（`req-<n>`）→ 请求体解析（content-type 白名单，400/413/415）→ schema 校验
//!   （querystring → body，FST_ERR_VALIDATION，先于鉴权）→ 认证/授权（PUBLIC_PATHS → update
//!   资源 → HLS token → Bearer/query → JWT / `cnt_` 访问令牌 → 账号实时授权 → scope → app ACL
//!   → path ACL（query.path + body.path/paths + target））→ handler → 错误信封
//!   （路由声明了对应状态码的 ErrorResponse 响应 schema 时裁掉 `statusCode`，对齐
//!   fast-json-stringify 行为）→ 开发 CORS → 访问日志。

pub mod body;
pub mod meta;
pub mod query;
pub mod response;
pub mod schema;
pub mod state;
pub mod static_web;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, MatchedPath, Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, post};
use colanas_core::access_policy::{
    PathAccessDecision, PathAction, check_app_access, check_path_access, effective_path_rules,
    files_root, is_full_access, read_policy, request_paths_of,
};
use colanas_core::auth::{SESSION_BASE_SCOPES, has_scope, sign_token, verify_token};
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::{js_number, js_string};
use colanas_core::live_auth::{load_live_auth, resolve_api_token};
use colanas_core::system_settings::read_system_settings;
use serde_json::{Value, json};

use crate::body::parse_body;
use crate::meta::{BodyMode, RouteMeta};
use crate::query::parse_query;
use crate::response::{error_response, json_ok, text_response};
use crate::schema::validate_route;
use crate::state::{AuthUser, BodyValue, ClientIp, KernelState, ParsedBody, RequestId};

pub fn json_string(v: &Value) -> String {
    js_string(Some(v))
}

/// 装配完整路由：内核路由 + 各域路由（`domains` 由 `colanas_domains::routers` 产出，
/// 元数据已由各域在构造 router 时登记进 `state`）。
pub fn build_router(state: Arc<KernelState>, domains: Vec<Router<Arc<KernelState>>>) -> Router {
    state.register_kernel_metas();
    let mut router = Router::new()
        .route("/openapi.json", get(openapi_handler))
        .route("/health", get(health_handler))
        .route("/ready", get(ready_handler))
        .route("/api/v1/tasks", get(tasks_list))
        .route("/api/v1/tasks/{id}", get(tasks_get))
        .route("/api/v1/tasks/cancel", post(tasks_cancel))
        .route("/api/v1/tasks/pause", post(tasks_pause))
        .route("/api/v1/tasks/resume", post(tasks_resume))
        .route("/api/v1/events/recent", get(events_recent));
    if state.dev_token_enabled {
        router = router.route("/api/v1/auth/dev-token", post(dev_token));
    }
    for domain in domains {
        router = router.merge(domain);
    }
    router
        .fallback(fallback_handler)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            request_middleware,
        ))
        .with_state(state)
}

pub fn request_id_of(req: &Request) -> String {
    req.extensions()
        .get::<RequestId>()
        .map(|r| r.0.clone())
        .unwrap_or_default()
}

/// 已解析（并经过 schema 强制转换）的 JSON body；没有 body / 原始字节 body → `Value::Null`
pub fn body_json(req: &Request) -> Value {
    req.extensions()
        .get::<ParsedBody>()
        .and_then(|p| match &p.0 {
            BodyValue::Json(v) => Some(v.clone()),
            _ => None,
        })
        .unwrap_or(Value::Null)
}

/// 取出并消费已解析的 JSON body（不深拷贝）。大请求体（如 sync/plan 的 95k 本地条目，
/// 11.7MB JSON）走这里可省掉整棵 `Value` 树的一次深拷贝；一个 handler 只能用一次。
pub fn take_body_json(req: &mut Request) -> Value {
    req.extensions_mut()
        .remove::<ParsedBody>()
        .and_then(|p| match p.0 {
            BodyValue::Json(v) => Some(v),
            _ => None,
        })
        .unwrap_or(Value::Null)
}

/// 已解析的原始字节 body（`BodyMode::ChunkOctet` 路由 + application/octet-stream）
pub fn body_raw(req: &Request) -> Option<Bytes> {
    req.extensions()
        .get::<ParsedBody>()
        .and_then(|p| match &p.0 {
            BodyValue::Raw(b) => Some(b.clone()),
            _ => None,
        })
}

/// 客户端 ip（操作日志 / 审计用）；注入式测试没有 ConnectInfo → `127.0.0.1`（Fastify inject 同值）
pub fn client_ip(req: &Request) -> String {
    req.extensions()
        .get::<ClientIp>()
        .map(|c| c.0.clone())
        .unwrap_or_else(|| "127.0.0.1".to_string())
}

fn is_truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|x| x != 0.0 && !x.is_nan()).unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// 开发期 CORS（对齐 `kernel/static-web.ts:registerDevCors`）：仅当 devTokenEnabled 且请求带 Origin 时回显。
/// 对应 Fastify `onRequest` hook：OPTIONS 直接 204 空体（早于鉴权）。
fn apply_dev_cors(dev_token_enabled: bool, headers: &HeaderMap, response: &mut Response) -> bool {
    if !dev_token_enabled {
        return false;
    }
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    if origin.is_empty() {
        return false;
    }
    let h = response.headers_mut();
    let set = |h: &mut axum::http::HeaderMap, k: header::HeaderName, v: &str| {
        if let Ok(val) = header::HeaderValue::from_str(v) {
            h.insert(k, val);
        }
    };
    set(h, header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
    set(h, header::VARY, "origin");
    set(
        h,
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        "authorization,content-type,range,if-none-match,x-requested-with,x-colanas-client",
    );
    set(
        h,
        header::ACCESS_CONTROL_ALLOW_METHODS,
        "GET,POST,PUT,PATCH,DELETE,OPTIONS",
    );
    set(
        h,
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        "etag,content-range,accept-ranges,content-length",
    );
    set(h, header::ACCESS_CONTROL_MAX_AGE, "600");
    true
}

/// 路由声明了对应状态码的 ErrorResponse 响应 schema 时，fast-json-stringify 会按 schema 丢弃
/// `statusCode`（`FilesErrorResponse` 没有这个字段）——统一在这里按 `RouteMeta.error_schemas` 裁剪。
async fn strip_error_status_code(resp: Response, meta: Option<RouteMeta>) -> Response {
    let Some(meta) = meta else { return resp };
    let status = resp.status().as_u16();
    if !meta.error_schemas.contains(&status) {
        return resp;
    }
    let (parts, body) = resp.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 1024 * 1024).await else {
        return Response::from_parts(parts, Body::empty());
    };
    let Ok(mut v) = serde_json::from_slice::<Value>(&bytes) else {
        return Response::from_parts(parts, Body::from(bytes));
    };
    if let Some(obj) = v.as_object_mut() {
        obj.shift_remove("statusCode");
    }
    let new_body = serde_json::to_vec(&v).unwrap_or_else(|_| bytes.to_vec());
    let mut out = Response::from_parts(parts, Body::from(new_body));
    out.headers_mut().remove(header::CONTENT_LENGTH);
    out
}

fn method_has_body(method: &Method) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    )
}

/// IPv4 点分十进制 → u32（对齐 TS `ipToInt`；非法返回 None）
pub fn ip_to_int(ip: &str) -> Option<u32> {
    let parts: Vec<&str> = ip.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    let mut out: u32 = 0;
    for p in parts {
        let n: i64 = p.parse().ok()?;
        if !(0..=255).contains(&n) {
            return None;
        }
        out = (out << 8) | (n as u32);
    }
    Some(out)
}

/// 精确 IP / IPv4 CIDR 黑名单匹配（对齐 TS `isBlocked`）
pub fn is_ip_blocked(ip: &str, rules: &[String]) -> bool {
    let Some(target) = ip_to_int(ip) else {
        return false;
    };
    for rule in rules {
        if let Some((base, bits_raw)) = rule.split_once('/') {
            let Some(base_int) = ip_to_int(base) else {
                continue;
            };
            let Ok(bits) = bits_raw.parse::<i32>() else {
                continue;
            };
            if !(0..=32).contains(&bits) {
                continue;
            }
            let mask = if bits == 0 {
                0
            } else {
                u32::MAX << (32 - bits)
            };
            if (target & mask) == (base_int & mask) {
                return true;
            }
        } else if ip_to_int(rule) == Some(target) {
            return true;
        }
    }
    false
}

async fn request_middleware(
    State(state): State<Arc<KernelState>>,
    mut req: Request,
    next: Next,
) -> Response {
    let started = Instant::now();
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let request_id = state.next_request_id();
    req.extensions_mut().insert(RequestId(request_id.clone()));
    let _wd_guard = colanas_core::watchdog::op_guard(
        format!("req:{request_id}"),
        format!("{} {}", method.as_str(), path),
    );
    let ip = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0.ip().to_string())
        .unwrap_or_else(|| "127.0.0.1".to_string());
    req.extensions_mut().insert(ClientIp(ip.clone()));

    // ③-pre IP 黑名单（对齐 TS auth 插件 onRequest：认证之前生效；Rust 提升为全局拦截）
    let ip_block_rules = state.ip_rules_snapshot().await;
    if !ip_block_rules.is_empty() && is_ip_blocked(&ip, &ip_block_rules) {
        return error_response(
            &ApiError::code(ErrorCode::Forbidden, "ip blocked"),
            &request_id,
        );
    }

    // 开发期 CORS（devTokenEnabled 同一开关）：OPTIONS 立即 204 空体
    let origin = req.headers().get(header::ORIGIN).cloned();
    let cors_active =
        state.dev_token_enabled && origin.as_ref().map(|v| !v.is_empty()).unwrap_or(false);
    if cors_active && method == Method::OPTIONS {
        let mut resp = response::empty_response(204);
        let mut hdrs = HeaderMap::new();
        if let Some(o) = &origin {
            hdrs.insert(header::ORIGIN, o.clone());
        }
        apply_dev_cors(true, &hdrs, &mut resp);
        return resp;
    }

    let matched = req
        .extensions()
        .get::<MatchedPath>()
        .map(|m| m.as_str().to_string());
    let route_meta: Option<RouteMeta> = matched
        .as_deref()
        .and_then(|m| state.route_meta(method.as_str(), m));

    let mut response = if !path.starts_with("/api/") {
        next.run(req).await
    } else {
        // ① 请求体解析（先于鉴权，对齐 Fastify 的 content-type parser）
        // 例外：`application/x-colanas-upload` 是自定义 content-type parser，TS 直接把原始流交给
        // handler 边读边写；Rust 同样不在此处缓冲，保留请求体供照片上传 handler 流式落盘。
        let is_stream_upload = matched.is_some()
            && method_has_body(&method)
            && route_meta.is_some_and(|m| m.body == BodyMode::ColanasUpload)
            && req
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(|ct| {
                    ct.split(';')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .eq_ignore_ascii_case("application/x-colanas-upload")
                })
                .unwrap_or(false);
        let mut parse_err: Option<ApiError> = None;
        if is_stream_upload {
            req.extensions_mut().insert(ParsedBody(BodyValue::None));
        } else if matched.is_some() && method_has_body(&method) {
            let mode = route_meta.map(|m| m.body).unwrap_or_default();
            let (parts, body) = req.into_parts();
            match parse_body(&parts.headers, body, mode).await {
                Ok(v) => {
                    let mut rebuilt = Request::from_parts(parts, Body::empty());
                    rebuilt.extensions_mut().insert(ParsedBody(v));
                    req = rebuilt;
                }
                Err(e) => {
                    req = Request::from_parts(parts, Body::empty());
                    parse_err = Some(e);
                }
            }
        } else {
            req.extensions_mut().insert(ParsedBody(BodyValue::None));
        }
        if let Some(e) = parse_err {
            strip_error_status_code(error_response(&e, &request_id), route_meta).await
        } else {
            // ② schema 校验（querystring → body，先于鉴权）
            let mut validation_err: Option<ApiError> = None;
            if let (Some(m), Some(meta)) = (matched.as_deref(), route_meta)
                && let Some(schema_id) = meta.schema
            {
                let query = parse_query(req.uri().query());
                let body_val = req
                    .extensions()
                    .get::<ParsedBody>()
                    .map(|p| p.0.clone())
                    .unwrap_or(BodyValue::None);
                match validate_route(schema_id, &query, &body_val) {
                    Ok(coerced) => {
                        req.extensions_mut().insert(ParsedBody(coerced));
                    }
                    Err(e) => validation_err = Some(e),
                }
                let _ = m;
            }
            if let Some(e) = validation_err {
                strip_error_status_code(error_response(&e, &request_id), route_meta).await
            } else {
                // ③ 认证与授权
                match authorize(&state, &mut req, &path, &matched, &request_id).await {
                    Err(resp) => strip_error_status_code(resp, route_meta).await,
                    Ok(()) => {
                        let resp = next.run(req).await;
                        strip_error_status_code(resp, route_meta).await
                    }
                }
            }
        }
    };
    if cors_active {
        let mut hdrs = HeaderMap::new();
        if let Some(o) = &origin {
            hdrs.insert(header::ORIGIN, o.clone());
        }
        apply_dev_cors(true, &hdrs, &mut response);
    }
    let status = response.status().as_u16();
    let ms = started.elapsed().as_millis() as u64;
    // 只记录 path（不含 query），避免 ?token= 等凭据落盘；4xx/5xx 单独分级，便于日志页筛选。
    // 媒体缺封面 / 缺插图 / 字体回退缺失的 404 是列表页批量请求的常见「本来就没有」，
    // 降到 debug，避免把日志页刷成上千条「request rejected」（12-28 实测 1495 条里 95% 是这类）。
    if status >= 500 {
        tracing::error!(method = %method, path = %path, status, ms, "request failed");
    } else if status >= 400 {
        if status == 404 && is_expected_asset_miss(&path) {
            tracing::debug!(method = %method, path = %path, status, ms, "request rejected");
        } else {
            tracing::warn!(method = %method, path = %path, status, ms, "request rejected");
        }
    } else {
        tracing::info!(method = %method, path = %path, status, ms, "request completed");
    }
    response
}

fn is_expected_asset_miss(path: &str) -> bool {
    matches!(
        path,
        "/api/v1/music/cover" | "/api/v1/music/compat/cover" | "/api/v1/video/art"
    ) || path.starts_with("/fonts_fallback/")
}

fn path_forbidden(need: PathAction, d: PathAccessDecision, p: &str) -> ApiError {
    ApiError::code(ErrorCode::PathForbidden, ErrorCode::PathForbidden.message())
        .without_message()
        .with_extra("need", json!(need.as_str()))
        .with_extra("rule", json!(d.rule))
        .with_extra("path", json!(p))
}

/// 认证与授权（对齐 `kernel/index.ts` 的 preHandler）。返回 `Err(response)` 表示已生成错误响应。
async fn authorize(
    state: &Arc<KernelState>,
    req: &mut Request,
    path: &str,
    matched: &Option<String>,
    request_id: &str,
) -> Result<(), Response> {
    // 1) 匿名路径
    if meta::is_public_path(path)
        || meta::is_update_asset_path(path)
        || meta::is_transmission_path(path)
    {
        return Ok(());
    }
    let query = parse_query(req.uri().query());

    // 2) HLS 分片：会话级短期签名令牌 ?t=
    if let Some(hls_path) = path.strip_prefix(meta::HLS_PREFIX) {
        let t = query.get("t").and_then(|v| v.as_str());
        let payload = t.and_then(|tok| verify_token(tok, &state.secret));
        let session_id = hls_path.split('/').next().unwrap_or("");
        let ok = payload
            .as_ref()
            .map(|p| {
                p.sub == format!("hls:{session_id}")
                    && (p.scopes.iter().any(|s| s == "video:read")
                        || p.scopes.iter().any(|s| s == "player:read"))
            })
            .unwrap_or(false);
        if !ok {
            return Err(error_response(
                &ApiError::unauthorized("missing or invalid hls token"),
                request_id,
            ));
        }
        return Ok(());
    }

    // 3) 取 token：Authorization: Bearer 优先；外部播放器场景允许 ?token=
    let mut raw: Option<String> = None;
    if let Some(h) = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        && let Some(rest) = h.strip_prefix("Bearer ")
    {
        raw = Some(rest.to_string());
    }
    if raw.is_none()
        && meta::allows_query_token(path)
        && let Some(Value::String(tok)) = query.get("token")
        && !tok.is_empty()
    {
        raw = Some(tok.clone());
    }
    let Some(raw) = raw else {
        return Err(error_response(
            &ApiError::unauthorized("missing bearer token"),
            request_id,
        ));
    };

    // 4) JWT → 失败再按 hash 查 cnt_ 访问令牌
    let mut payload = verify_token(&raw, &state.secret);
    let is_jwt = payload.is_some();
    if payload.is_none() {
        payload = resolve_api_token(&state.db, &raw).await;
    }
    let Some(mut payload) = payload else {
        return Err(error_response(
            &ApiError::unauthorized("invalid or expired token"),
            request_id,
        ));
    };

    // 5) 账号实时授权（仅 JWT）
    if is_jwt && let Some(live) = load_live_auth(&state.db, &payload.sub).await {
        if live.disabled {
            return Err(error_response(
                &ApiError::forbidden("account disabled"),
                request_id,
            ));
        }
        let mut merged: Vec<String> = Vec::new();
        for s in live
            .scopes
            .into_iter()
            .chain(SESSION_BASE_SCOPES.iter().map(|s| (*s).to_string()))
        {
            if !merged.contains(&s) {
                merged.push(s);
            }
        }
        payload.scopes = merged;
    }

    // 6) scope 校验（路由声明的 config.scope）
    let route = matched
        .as_deref()
        .and_then(|m| state.route_meta(req.method().as_str(), m));
    if let Some(scope) = route.and_then(|r| r.scope)
        && !has_scope(&payload, scope)
    {
        let err = ApiError::forbidden("缺少所需权限")
            .without_message()
            .with_extra("required", json!(scope))
            .with_extra("scopes", json!(payload.scopes));
        return Err(error_response(&err, request_id));
    }

    // 7) 应用级白名单
    let policy = match read_policy(&state.config, &payload.sub) {
        Ok(p) => p,
        Err(e) => return Err(error_response(&ApiError::internal(e), request_id)),
    };
    let app_decision = check_app_access(policy.apps.as_ref(), path);
    if !app_decision.ok {
        let err = ApiError::code(ErrorCode::AppForbidden, ErrorCode::AppForbidden.message())
            .without_message()
            .with_extra("appKey", json!(app_decision.app_key))
            .with_extra("apps", json!(policy.apps));
        return Err(error_response(&err, request_id));
    }

    // 8) 路径 ACL：query.path + body.path / body.paths（逐条）+ target（to / target）
    if let Some(meta) = route
        && let Some(need) = meta.path_action
    {
        let rules = effective_path_rules(&policy, is_full_access(&payload));
        let query_val = Value::Object(query.clone());
        let body_val = match req.extensions().get::<ParsedBody>().map(|p| &p.0) {
            Some(BodyValue::Json(v)) => Some(v.clone()),
            _ => None,
        };
        let (paths, target) = request_paths_of(Some(&query_val), body_val.as_ref());
        let root = files_root();
        for p in &paths {
            let d = check_path_access(rules.as_ref(), need.as_str(), p, &root);
            if !d.ok {
                return Err(error_response(&path_forbidden(need, d, p), request_id));
            }
        }
        if let Some(ta) = meta.path_target_action
            && let Some(t) = &target
        {
            let d = check_path_access(rules.as_ref(), ta.as_str(), t, &root);
            if !d.ok {
                return Err(error_response(&path_forbidden(ta, d, t), request_id));
            }
        }
    }

    req.extensions_mut().insert(AuthUser(payload));
    Ok(())
}

// ---------------------------------------------------------------------------
// 内核路由 handlers
// ---------------------------------------------------------------------------

async fn openapi_handler() -> Response {
    let mut res = Response::new(axum::body::Body::from(
        colanas_contract::served_openapi_bytes(),
    ));
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    res
}

async fn health_handler(State(state): State<Arc<KernelState>>) -> Response {
    let live = read_system_settings(&state.config);
    json_ok(json!({
        "ok": true,
        "pid": std::process::id(),
        "hostname": live.hostname,
        "welcome": live.welcome,
    }))
}

async fn ready_handler(State(state): State<Arc<KernelState>>) -> Response {
    // 启动完整性检查在后台跑（3 GB 实库 quick_check 实测 30–73s）：/ready 等它出结果，
    // 检查完成前不返回 integrity=true；/health 与业务接口不等待。
    let integrity = state.integrity.wait().await;
    let ready = state
        .ready
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    json_ok(json!({
        "ok": ready.db && ready.modules && integrity,
        "db": ready.db,
        "integrity": integrity,
        "modules": ready.modules,
        "degraded": ready.degraded,
        "skipped": ready.skipped,
        "tasksRecovered": state.tasks_recovered,
        "locales": state.i18n.enabled_codes().len(),
        "watch": state.watch.stats(),
        "poll": state.poll.stats(),
        "background": state.background,
    }))
}

async fn dev_token_handler_impl(state: &KernelState, parsed: Value, request_id: &str) -> Response {
    let _ = request_id;
    let obj = parsed.as_object();
    let sub = match obj.and_then(|o| o.get("sub")) {
        Some(v) if is_truthy(Some(v)) => js_string(Some(v)),
        _ => "dev".to_string(),
    };
    let scopes: Vec<String> = match obj.and_then(|o| o.get("scopes")).and_then(|v| v.as_array()) {
        Some(arr) if !arr.is_empty() => arr.iter().map(|v| js_string(Some(v))).collect(),
        _ => vec!["*".to_string()],
    };
    let token = sign_token(&sub, &scopes, &state.secret, Some(3600));
    json_ok(json!({
        "token": token,
        "scopes": scopes,
        "expiresIn": 3600,
    }))
}

async fn dev_token(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let request_id = request_id_of(&req);
    let parsed = body_json(&req);
    dev_token_handler_impl(&state, parsed, &request_id).await
}

async fn tasks_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let request_id = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let raw_limit = q.get("limit");
    let n = match raw_limit {
        None => 50.0,
        Some(v) => {
            let num = js_number(Some(v));
            if num.is_finite() && num != 0.0 {
                num
            } else {
                50.0
            }
        }
    };
    let limit = n.min(200.0) as i64;
    let state_filter = q
        .get("state")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let items = match state.queue.list(state_filter.as_deref(), limit).await {
        Ok(v) => v,
        Err(e) => return error_response(&ApiError::internal(e.to_string()), &request_id),
    };
    let stats = match state.queue.stats().await {
        Ok(v) => v,
        Err(e) => return error_response(&ApiError::internal(e.to_string()), &request_id),
    };
    json_ok(json!({"items": items, "stats": stats}))
}

async fn tasks_get(
    State(state): State<Arc<KernelState>>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    let request_id = request_id_of(&req);
    match state.queue.get(&id).await {
        Ok(Some(task)) => json_ok(serde_json::to_value(task).unwrap_or(Value::Null)),
        Ok(None) => error_response(&ApiError::not_found("task not found"), &request_id),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &request_id),
    }
}

async fn tasks_cancel(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let request_id = request_id_of(&req);
    let parsed = body_json(&req);
    let id_val = parsed.as_object().and_then(|o| o.get("id"));
    if !is_truthy(id_val) {
        return error_response(&ApiError::bad_request("id required"), &request_id);
    }
    let id = js_string(id_val);
    match state.queue.get(&id).await {
        Ok(None) => return error_response(&ApiError::not_found("task not found"), &request_id),
        Err(e) => return error_response(&ApiError::internal(e.to_string()), &request_id),
        Ok(Some(_)) => {}
    }
    if let Err(e) = state.queue.cancel(&id).await {
        return error_response(&ApiError::internal(e.to_string()), &request_id);
    }
    json_ok(json!({"ok": true}))
}

async fn tasks_pause_resume(state: &KernelState, req: Request, pause: bool) -> Response {
    let request_id = request_id_of(&req);
    let parsed = body_json(&req);
    let obj = parsed.as_object();
    let id = obj
        .and_then(|o| o.get("id"))
        .filter(|v| is_truthy(Some(v)))
        .map(|v| js_string(Some(v)));
    let ty = obj
        .and_then(|o| o.get("type"))
        .filter(|v| is_truthy(Some(v)))
        .map(|v| js_string(Some(v)));
    let result = if pause {
        state.queue.pause(id.as_deref(), ty.as_deref()).await
    } else {
        state.queue.resume(id.as_deref(), ty.as_deref()).await
    };
    match result {
        Ok(affected) => json_ok(json!({"ok": true, "affected": affected})),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &request_id),
    }
}

async fn tasks_pause(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    tasks_pause_resume(&state, req, true).await
}

async fn tasks_resume(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    tasks_pause_resume(&state, req, false).await
}

/// Fastify/Ajv 对 `querystring` 参数的校验（events/recent 的 since/limit）
fn parse_int_query(
    q: &serde_json::Map<String, Value>,
    key: &str,
    min: i64,
    max: Option<i64>,
) -> Result<Option<i64>, ApiError> {
    let Some(v) = q.get(key) else {
        return Ok(None);
    };
    let invalid_type = || {
        ApiError::fst(
            "FST_ERR_VALIDATION",
            400,
            format!("querystring/{key} must be integer"),
        )
    };
    let text = match v {
        Value::String(s) => s.trim().to_string(),
        other => js_string(Some(other)),
    };
    let parsed: i64 = if let Ok(i) = text.parse::<i64>() {
        i
    } else if let Ok(f) = text.parse::<f64>() {
        if f.is_finite() && f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 {
            f as i64
        } else {
            return Err(invalid_type());
        }
    } else {
        return Err(invalid_type());
    };
    if parsed < min {
        return Err(ApiError::fst(
            "FST_ERR_VALIDATION",
            400,
            format!("querystring/{key} must be >= {min}"),
        ));
    }
    if let Some(max) = max
        && parsed > max
    {
        return Err(ApiError::fst(
            "FST_ERR_VALIDATION",
            400,
            format!("querystring/{key} must be <= {max}"),
        ));
    }
    Ok(Some(parsed))
}

async fn events_recent(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let request_id = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let since = match parse_int_query(&q, "since", 0, None) {
        Ok(v) => v.unwrap_or(0) as u64,
        Err(e) => return error_response(&e, &request_id),
    };
    let limit = match parse_int_query(&q, "limit", 1, Some(100)) {
        Ok(v) => v.unwrap_or(64),
        Err(e) => return error_response(&e, &request_id),
    };
    let page = state.events.events_since(since, limit as usize);
    json_ok(serde_json::to_value(page).unwrap_or(Value::Null))
}

async fn fallback_handler(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let request_id = request_id_of(&req);
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    if path.starts_with("/api/") {
        let err = ApiError::route_not_found(method.as_str(), &path);
        return error_response(&err, &request_id);
    }
    if method != Method::GET && method != Method::HEAD {
        return error_response(&ApiError::fallback_not_found(), &request_id);
    }
    let query = parse_query(req.uri().query());
    let headers = req.headers().clone();
    static_web::serve(&state, &method, &path, &query, &headers, &request_id).await
}

/// 便捷构造：text/plain 响应（供测试断言用）
#[allow(dead_code)]
pub fn plain(status: u16, body: &'static str) -> Response {
    text_response(status, "text/plain; charset=utf-8", body)
}

#[allow(dead_code)]
pub fn status_or_500(code: u16) -> StatusCode {
    StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

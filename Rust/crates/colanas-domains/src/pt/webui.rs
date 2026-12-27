#![allow(
    clippy::while_let_on_iterator,
    clippy::type_complexity,
    clippy::collapsible_if,
    clippy::explicit_into_iter_loop,
    clippy::needless_borrow,
    clippy::explicit_auto_deref
)]
//! 内置 transmission 官方 / 中文 Web UI + RPC 代理。迁移自 `src/modules/pt/webui.ts`。
//!
//! 两点必须由内核兜住：
//!  1. 同源：官方前端只往自己所在域的 `/transmission/rpc` 发请求，内核代理到用户配置的 RPC 地址；
//!  2. 鉴权：一次性票据换 Cookie（`?t=<jwt>` 校验后下发 HttpOnly Cookie 并 302 掉 query）。

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use colanas_core::auth::verify_token;
use colanas_core::error::ApiError;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::error_response;
use colanas_http::state::KernelState;

use super::daemon::transmission_web_dir;
use super::http;
use super::shared::resolve_transmission;

const COOKIE: &str = "nas_tw";
const COOKIE_MAX_AGE: i64 = 12 * 3600;

fn mime_of(ext: &str) -> &'static str {
    match ext {
        ".html" => "text/html; charset=utf-8",
        ".js" => "text/javascript; charset=utf-8",
        ".css" => "text/css; charset=utf-8",
        ".json" => "application/json; charset=utf-8",
        ".png" => "image/png",
        ".jpg" => "image/jpeg",
        ".gif" => "image/gif",
        ".svg" => "image/svg+xml",
        ".ico" => "image/x-icon",
        ".woff" => "font/woff",
        ".woff2" => "font/woff2",
        ".ttf" => "font/ttf",
        ".map" => "application/json; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn resp_bytes(status: u16, ct: &str, body: Vec<u8>) -> Response {
    let mut resp = Response::new(Body::from(body));
    *resp.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
    if !ct.is_empty()
        && let Ok(v) = header::HeaderValue::from_str(ct)
    {
        resp.headers_mut().insert(header::CONTENT_TYPE, v);
    }
    resp
}

fn resp_text(status: u16, ct: &str, text: &str) -> Response {
    resp_bytes(status, ct, text.as_bytes().to_vec())
}

fn redirect(location: &str) -> Response {
    let mut resp = Response::new(Body::empty());
    *resp.status_mut() = StatusCode::FOUND;
    if let Ok(v) = header::HeaderValue::from_str(location) {
        resp.headers_mut().insert(header::LOCATION, v);
    }
    resp
}

fn read_cookie(header_val: Option<&str>, name: &str) -> String {
    let Some(h) = header_val else {
        return String::new();
    };
    for part in h.split(';') {
        let Some(idx) = part.find('=') else {
            continue;
        };
        if part[..idx].trim() == name {
            return part[idx + 1..].trim().to_string();
        }
    }
    String::new()
}

fn authorized(state: &KernelState, headers: &HeaderMap) -> bool {
    let cookie = read_cookie(
        headers.get(header::COOKIE).and_then(|v| v.to_str().ok()),
        COOKIE,
    );
    if cookie.is_empty() {
        return false;
    }
    verify_token(&cookie, &state.secret).is_some()
}

fn clean_ticket_url(url: &str) -> String {
    // JS: url.replace(/([?&])t=[^&]*/g, '$1').replace(/[?&]$/, '')
    let bytes = url.as_bytes();
    let mut out = String::with_capacity(url.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if (bytes[i] == b'?' || bytes[i] == b'&') && url[i + 1..].starts_with("t=") {
            out.push(bytes[i] as char);
            let mut j = i + 3;
            while j < bytes.len() && bytes[j] != b'&' {
                j += 1;
            }
            i = j;
            continue;
        }
        let ch = url[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    if out.ends_with('?') || out.ends_with('&') {
        out.pop();
    }
    out
}

fn sanitize_rel(rel: &str) -> String {
    let s = rel.replace('\\', "/");
    // JS: .replace(/(^|\/)\.\.(\/|$)/g, '/')（一遍扫描）
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < s.len() {
        let at_seg_start = i == 0 || bytes[i - 1] == b'/';
        if at_seg_start && s[i..].starts_with("..") {
            let after = i + 2;
            if after == s.len() || bytes[after] == b'/' {
                out.push('/');
                i = if after == s.len() { after } else { after + 1 };
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

async fn serve_static(rel: &str) -> Response {
    let dir = transmission_web_dir();
    if dir.is_empty() {
        return resp_text(
            503,
            "text/html; charset=utf-8",
            "<h3>transmission Web UI 还没装</h3><p>在仓库根目录跑一次 <code>npm run webui</code>（会把官方前端下载到 vendor/transmission-web）。</p>",
        );
    }
    let clean = sanitize_rel(rel);
    let rel_path = if clean.is_empty() || clean == "/" {
        "index.html".to_string()
    } else {
        clean.trim_start_matches('/').to_string()
    };
    let dir_path = PathBuf::from(&dir);
    let file = dir_path.join(&rel_path);
    let within = file.starts_with(&dir_path);
    let is_file = tokio::fs::metadata(&file)
        .await
        .map(|m| m.is_file())
        .unwrap_or(false);
    if !within || !is_file {
        return resp_text(404, "text/plain; charset=utf-8", "not found");
    }
    let ext = file
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .unwrap_or_default();
    let ct = mime_of(&ext);
    match tokio::fs::read(&file).await {
        Ok(bytes) => resp_bytes(200, ct, bytes),
        Err(_) => resp_text(404, "text/plain; charset=utf-8", "not found"),
    }
}

async fn entry(
    state: &Arc<KernelState>,
    headers: HeaderMap,
    url: String,
    query: Option<String>,
    rel: &str,
) -> Response {
    let map = parse_query(query.as_deref());
    let ticket = map
        .get("t")
        .map(|v| colanas_core::json_util::js_string(Some(v)))
        .unwrap_or_default()
        .trim()
        .to_string();
    if !ticket.is_empty() {
        if verify_token(&ticket, &state.secret).is_none() {
            return resp_text(
                401,
                "text/html; charset=utf-8",
                "票据无效，请重新从应用里打开。",
            );
        }
        let clean = clean_ticket_url(&url);
        let target = if clean.is_empty() {
            "/transmission/web/".to_string()
        } else {
            clean
        };
        let mut resp = redirect(&target);
        let cookie =
            format!("{COOKIE}={ticket}; Path=/; HttpOnly; SameSite=Lax; Max-Age={COOKIE_MAX_AGE}");
        if let Ok(v) = header::HeaderValue::from_str(&cookie) {
            resp.headers_mut().insert(header::SET_COOKIE, v);
        }
        return resp;
    }
    if !authorized(state, &headers) {
        return resp_text(
            401,
            "text/html; charset=utf-8",
            "<h3>未授权</h3><p>请回到 ColaNasOs →「下载器」，点右上角「完整界面」进入。</p>",
        );
    }
    serve_static(rel).await
}

async fn proxy_request(state: &Arc<KernelState>, req: Request, upload: bool) -> Response {
    let rid = request_id_of(&req);
    if !authorized(state, req.headers()) {
        let err = ApiError {
            status: 401,
            error: "unauthorized".into(),
            message: String::new(),
            extra: serde_json::Map::new(),
            include_status_code: false,
            include_message: false,
        };
        return error_response(&err, &rid);
    }
    let cfg = resolve_transmission(state).await;
    let cfg_url = cfg.as_ref().map(|c| c.url.clone()).unwrap_or_default();
    if cfg_url.is_empty() {
        let err = ApiError {
            status: 503,
            error: "transmission 未配置".into(),
            message: String::new(),
            extra: serde_json::Map::new(),
            include_status_code: false,
            include_message: false,
        };
        return error_response(&err, &rid);
    }
    let target = if upload {
        let base = cfg_url.trim_end_matches('/').to_string();
        let base = base.strip_suffix("/rpc").unwrap_or(&base).to_string();
        format!("{base}/upload")
    } else {
        cfg_url.clone()
    };

    let method = req.method().clone();
    let raw_type = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "application/json".to_string());
    let ct_lower = raw_type.to_lowercase();
    let ct = if ct_lower == "json" || ct_lower.starts_with("json;") {
        "application/json".to_string()
    } else {
        raw_type.clone()
    };
    let mut headers: Vec<(String, String)> = vec![("content-type".to_string(), ct)];
    if let Some(sid) = req
        .headers()
        .get("x-transmission-session-id")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
    {
        headers.push(("x-transmission-session-id".to_string(), sid.to_string()));
    }
    if let Some(cfg) = &cfg
        && let Some(user) = cfg.username.as_deref()
        && !user.is_empty()
    {
        use base64::Engine;
        let pass = cfg.password.as_deref().unwrap_or("");
        let token = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
        headers.push(("authorization".to_string(), format!("Basic {token}")));
    }

    let has_body = method != Method::GET && method != Method::HEAD;
    let body_bytes: Option<Vec<u8>> = if has_body {
        let (_parts, body) = req.into_parts();
        match axum::body::to_bytes(body, 64 * 1024 * 1024).await {
            Ok(b) => Some(b.to_vec()),
            Err(_) => {
                let err = ApiError {
                    status: 502,
                    error: "proxyFailed".into(),
                    message: "request body too large".into(),
                    extra: serde_json::Map::new(),
                    include_status_code: false,
                    include_message: true,
                };
                return error_response(&err, &rid);
            }
        }
    } else {
        None
    };
    let timeout = 300_000u64;
    match http::request(method.as_str(), &target, headers, body_bytes, timeout).await {
        Ok(res) => {
            let sid = res
                .header("x-transmission-session-id")
                .map(|s| s.to_string());
            let ct = res
                .header("content-type")
                .filter(|s| !s.is_empty())
                .unwrap_or("application/json")
                .to_string();
            let mut resp = resp_bytes(res.status, "", res.body);
            if let Some(sid) = sid
                && let Ok(v) = header::HeaderValue::from_str(&sid)
            {
                resp.headers_mut().insert(
                    header::HeaderName::from_static("x-transmission-session-id"),
                    v,
                );
            }
            if let Ok(v) = header::HeaderValue::from_str(&ct) {
                resp.headers_mut().insert(header::CONTENT_TYPE, v);
            }
            resp
        }
        Err(e) => {
            let err = ApiError {
                status: 502,
                error: "proxyFailed".into(),
                message: e,
                extra: serde_json::Map::new(),
                include_status_code: false,
                include_message: true,
            };
            error_response(&err, &rid)
        }
    }
}

async fn rpc_handler(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    proxy_request(&state, req, false).await
}

async fn upload_handler(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    proxy_request(&state, req, true).await
}

async fn transmission_root() -> Response {
    redirect("/transmission/web/")
}

async fn web_no_slash() -> Response {
    redirect("/transmission/web/")
}

fn take_req_parts(req: &Request) -> (HeaderMap, String, Option<String>) {
    let headers = req.headers().clone();
    let url = req
        .uri()
        .path_and_query()
        .map(|pq| pq.as_str().to_string())
        .unwrap_or_else(|| "/transmission/web/".to_string());
    let query = req.uri().query().map(|s| s.to_string());
    (headers, url, query)
}

async fn web_index(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let (headers, url, query) = take_req_parts(&req);
    entry(&state, headers, url, query, "index.html").await
}

async fn web_wildcard(
    State(state): State<Arc<KernelState>>,
    axum::extract::Path(rest): axum::extract::Path<String>,
    req: Request,
) -> Response {
    let (headers, url, query) = take_req_parts(&req);
    entry(&state, headers, url, query, &rest).await
}

pub fn routes() -> Router<Arc<KernelState>> {
    use axum::routing::{any, get};
    Router::new()
        .route("/transmission", get(transmission_root))
        .route("/transmission/web", get(web_no_slash))
        .route("/transmission/web/", get(web_index))
        .route("/transmission/web/{*rest}", get(web_wildcard))
        .route("/transmission/rpc", any(rpc_handler))
        .route("/transmission/upload", any(upload_handler))
}

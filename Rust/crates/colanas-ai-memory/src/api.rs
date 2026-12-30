//! `/api/v1/ai-memory/*`：状态 / 配置 / 启停 / 日志 / 只读浏览 / 对外 MCP 端点 / 客户端桥通用代理。

use std::io::Read;
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::{get, post};
use colanas_core::auth::has_scope;
use colanas_core::error::{ApiError, ErrorCode};
use colanas_http::meta::RouteMeta;
use colanas_http::query::parse_query;
use colanas_http::response::{error_response, json_ok, json_response};
use colanas_http::state::{AuthUser, KernelState};
use colanas_http::{body_json, request_id_of};
use serde_json::{Value, json};

use crate::{config, daemon, mcp, tools};

const PREFIX: &str = "/api/v1/ai-memory";

fn register_metas(state: &KernelState) {
    let m = |method: &str, path: &str, meta: RouteMeta| state.register_meta(method, path, meta);
    m(
        "GET",
        "/api/v1/ai-memory/status",
        RouteMeta::new("system:read"),
    );
    m(
        "GET",
        "/api/v1/ai-memory/config",
        RouteMeta::new("system:read"),
    );
    m(
        "PUT",
        "/api/v1/ai-memory/config",
        RouteMeta::new("system:write"),
    );
    m(
        "POST",
        "/api/v1/ai-memory/start",
        RouteMeta::new("system:write"),
    );
    m(
        "POST",
        "/api/v1/ai-memory/stop",
        RouteMeta::new("system:write"),
    );
    m(
        "POST",
        "/api/v1/ai-memory/restart",
        RouteMeta::new("system:write"),
    );
    m(
        "GET",
        "/api/v1/ai-memory/logs",
        RouteMeta::new("system:read"),
    );
    m(
        "GET",
        "/api/v1/ai-memory/overview",
        RouteMeta::new("system:read"),
    );
    m(
        "GET",
        "/api/v1/ai-memory/search",
        RouteMeta::new("system:read"),
    );
    m(
        "GET",
        "/api/v1/ai-memory/page",
        RouteMeta::new("system:read"),
    );
    m(
        "POST",
        "/api/v1/ai-memory/mcp",
        RouteMeta::new("ai-memory:read"),
    );
    m(
        "GET",
        "/api/v1/ai-memory/proxy/{*path}",
        RouteMeta::new("ai-memory:read"),
    );
    m(
        "POST",
        "/api/v1/ai-memory/proxy/{*path}",
        RouteMeta::new("ai-memory:write"),
    );
}

pub fn router(state: &Arc<KernelState>) -> Router<Arc<KernelState>> {
    register_metas(state);
    Router::new()
        .route(&format!("{PREFIX}/status"), get(h_status))
        .route(
            &format!("{PREFIX}/config"),
            get(h_get_config).put(h_put_config),
        )
        .route(&format!("{PREFIX}/start"), post(h_start))
        .route(&format!("{PREFIX}/stop"), post(h_stop))
        .route(&format!("{PREFIX}/restart"), post(h_restart))
        .route(&format!("{PREFIX}/logs"), get(h_logs))
        .route(&format!("{PREFIX}/overview"), get(h_overview))
        .route(&format!("{PREFIX}/search"), get(h_search))
        .route(&format!("{PREFIX}/page"), get(h_page))
        .route(&format!("{PREFIX}/mcp"), post(h_mcp))
        .route(
            &format!("{PREFIX}/proxy/{{*path}}"),
            get(h_proxy_get).post(h_proxy_post),
        )
}

fn q_str(q: &serde_json::Map<String, Value>, key: &str) -> String {
    q.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

fn bad(err: &ApiError, req: &Request) -> Response {
    error_response(err, &request_id_of(req))
}

fn unavailable(msg: String, req: &Request) -> Response {
    bad(&ApiError::code(ErrorCode::Unavailable, msg), req)
}

async fn blocking<T, F>(f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| format!("后台任务失败：{e}"))
}

// ------------------------------------------------------------------ 控制面

async fn h_status(State(state): State<Arc<KernelState>>) -> Response {
    let st = state.clone();
    match blocking(move || daemon::status_json(&st)).await {
        Ok(v) => json_ok(v),
        Err(e) => error_response(&ApiError::internal(e), ""),
    }
}

async fn h_get_config(State(state): State<Arc<KernelState>>) -> Response {
    json_ok(config::public_json(&config::load(&state)))
}

async fn h_put_config(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let cur = config::load(&state);
    let next = match config::merge_patch(&cur, &body) {
        Ok(v) => v,
        Err(e) => return bad(&ApiError::bad_request(e), &req),
    };
    if let Err(e) = state
        .config
        .set(config::KEY, config::to_stored(&next))
        .await
    {
        return bad(&ApiError::internal(format!("保存配置失败：{e}")), &req);
    }
    let st = state.clone();
    let restart_res = blocking(move || {
        if config::load(&st).enabled {
            daemon::restart(&st)
        } else {
            daemon::stop(&st);
            Ok(0)
        }
    })
    .await;
    if let Err(e) = restart_res {
        return bad(&ApiError::internal(e), &req);
    }
    let st2 = state.clone();
    match blocking(move || daemon::status_json(&st2)).await {
        Ok(v) => json_ok(v),
        Err(e) => bad(&ApiError::internal(e), &req),
    }
}

async fn h_start(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let st = state.clone();
    let res = blocking(move || daemon::ensure_started(&st)).await;
    match res {
        Ok(Ok(_)) => {
            let st2 = state.clone();
            match blocking(move || daemon::status_json(&st2)).await {
                Ok(v) => json_ok(v),
                Err(e) => bad(&ApiError::internal(e), &req),
            }
        }
        Ok(Err(e)) => unavailable(e, &req),
        Err(e) => bad(&ApiError::internal(e), &req),
    }
}

async fn h_stop(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let st = state.clone();
    let _ = blocking(move || daemon::stop(&st)).await;
    let st2 = state.clone();
    match blocking(move || daemon::status_json(&st2)).await {
        Ok(v) => json_ok(v),
        Err(e) => bad(&ApiError::internal(e), &req),
    }
}

async fn h_restart(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let st = state.clone();
    let res = blocking(move || daemon::restart(&st)).await;
    match res {
        Ok(Ok(_)) | Ok(Err(_)) => {
            // 重启失败也把最新状态（含 lastError）交给前端展示
            let st2 = state.clone();
            match blocking(move || daemon::status_json(&st2)).await {
                Ok(v) => json_ok(v),
                Err(e) => bad(&ApiError::internal(e), &req),
            }
        }
        Err(e) => bad(&ApiError::internal(e), &req),
    }
}

async fn h_logs(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let q = parse_query(req.uri().query());
    let lines = q_str(&q, "lines").parse::<usize>().unwrap_or(200);
    let st = state.clone();
    match blocking(move || daemon::logs_tail(&st, lines)).await {
        Ok(text) => json_ok(json!({"text": text})),
        Err(e) => bad(&ApiError::internal(e), &req),
    }
}

// ------------------------------------------------------------------ 只读浏览

fn frontmatter_value(text: &str, key: &str) -> Option<String> {
    let body = text.strip_prefix("---")?;
    let end = body.find("\n---")?;
    for line in body[..end].lines() {
        if let Some(rest) = line.trim().strip_prefix(&format!("{key}:")) {
            let v = rest.trim().trim_matches('"').to_string();
            if !v.is_empty() {
                return Some(v);
            }
        }
    }
    None
}

fn strip_frontmatter(text: &str) -> &str {
    if let Some(rest) = text.strip_prefix("---")
        && let Some(idx) = rest.find("\n---")
    {
        let after = &rest[idx + 4..];
        return after.trim_start_matches(['\r', '\n']);
    }
    text
}

fn page_title(body: &str) -> String {
    for line in body.lines() {
        if let Some(t) = line.trim().strip_prefix("# ") {
            let t = t.trim();
            if !t.is_empty() {
                return t.chars().take(80).collect();
            }
        }
    }
    String::new()
}

fn page_snippet(body: &str) -> String {
    let mut out = String::new();
    for line in body.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') || l == "---" {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(l);
        if out.chars().count() >= 140 {
            break;
        }
    }
    out.chars().take(140).collect()
}

fn walk_md(dir: &FsPath, rel: &str, out: &mut Vec<(PathBuf, String)>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if p.is_dir() {
            if name == ".git" || name.starts_with('.') {
                continue;
            }
            let next = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            walk_md(&p, &next, out);
        } else if name.ends_with(".md") && name != "_meta.md" {
            let rel_path = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            out.push((p, rel_path));
        }
    }
}

fn build_overview(dir: &FsPath) -> Value {
    let wiki = dir.join("wiki");
    let mut pages: u64 = 0;
    let mut projects: u64 = 0;
    // (mtime, workspace, project, path, title, snippet)
    let mut rows: Vec<(u64, String, String, String, String, String)> = Vec::new();
    let Ok(ws_rd) = std::fs::read_dir(&wiki) else {
        return json!({"pages": 0, "projects": 0, "sessions": 0, "recent": []});
    };
    for ws in ws_rd.flatten() {
        let ws_dir = ws.path();
        if !ws_dir.is_dir() {
            continue;
        }
        let ws_name = frontmatter_value(
            &std::fs::read_to_string(ws_dir.join("_meta.md")).unwrap_or_default(),
            "workspace",
        )
        .unwrap_or_else(|| ws.file_name().to_string_lossy().to_string());
        let Ok(proj_rd) = std::fs::read_dir(&ws_dir) else {
            continue;
        };
        for proj in proj_rd.flatten() {
            let proj_dir = proj.path();
            if !proj_dir.is_dir() {
                continue;
            }
            let proj_name = frontmatter_value(
                &std::fs::read_to_string(proj_dir.join("_meta.md")).unwrap_or_default(),
                "project",
            )
            .unwrap_or_else(|| proj.file_name().to_string_lossy().to_string());
            let mut files = Vec::new();
            walk_md(&proj_dir, "", &mut files);
            if !files.is_empty() {
                projects += 1;
            }
            for (p, rel) in files {
                pages += 1;
                let text = std::fs::read_to_string(&p).unwrap_or_default();
                let body = strip_frontmatter(&text);
                let title = {
                    let t = page_title(body);
                    if t.is_empty() { rel.clone() } else { t }
                };
                let mtime = std::fs::metadata(&p)
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                rows.push((
                    mtime,
                    ws_name.clone(),
                    proj_name.clone(),
                    rel,
                    title,
                    page_snippet(body),
                ));
            }
        }
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r.0));
    let recent: Vec<Value> = rows
        .into_iter()
        .take(12)
        .map(|(mt, ws, proj, rel, title, snippet)| {
            json!({
                "workspace": ws,
                "project": proj,
                "path": rel,
                "title": title,
                "updatedAt": mt,
                "snippet": snippet,
            })
        })
        .collect();
    json!({"pages": pages, "projects": projects, "sessions": 0, "recent": recent})
}

async fn h_overview(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let dir = daemon::data_dir(&state);
    match blocking(move || build_overview(&dir)).await {
        Ok(v) => json_ok(v),
        Err(e) => bad(&ApiError::internal(e), &req),
    }
}

struct Sidecar {
    port: u16,
    token: String,
}

async fn sidecar(state: &Arc<KernelState>) -> Result<Sidecar, String> {
    let st = state.clone();
    let port = blocking(move || daemon::ensure_started(&st))
        .await
        .and_then(|r| r)?;
    let token = daemon::read_token(&daemon::data_dir(state))
        .ok_or_else(|| "读取 ai-memory root token 失败".to_string())?;
    Ok(Sidecar { port, token })
}

async fn h_search(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let q = parse_query(req.uri().query());
    let query = q_str(&q, "q").trim().to_string();
    let limit = q_str(&q, "limit").parse::<u64>().unwrap_or(20).clamp(1, 50);
    if query.is_empty() {
        return json_ok(json!({"hits": []}));
    }
    let sc = match sidecar(&state).await {
        Ok(v) => v,
        Err(e) => return unavailable(e, &req),
    };
    let q2 = query.clone();
    let res = blocking(move || {
        mcp::call_tool(
            sc.port,
            &sc.token,
            "memory_query",
            json!({"query": q2, "global": true, "limit": limit}),
        )
    })
    .await;
    match res {
        Ok(Ok(v)) => {
            let hits: Vec<Value> = v
                .get("global_hits")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|h| {
                            json!({
                                "workspace": h.get("workspace_name").cloned().unwrap_or(json!("")),
                                "project": h.get("project_name").cloned().unwrap_or(json!("")),
                                "path": h.get("path").cloned().unwrap_or(json!("")),
                                "title": h.get("title").cloned().unwrap_or(json!("")),
                                "snippet": h.get("snippet").cloned().unwrap_or(json!("")),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            json_ok(json!({"hits": hits}))
        }
        Ok(Err(e)) => unavailable(e, &req),
        Err(e) => bad(&ApiError::internal(e), &req),
    }
}

async fn h_page(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let q = parse_query(req.uri().query());
    let workspace = q_str(&q, "workspace").trim().to_string();
    let project = q_str(&q, "project").trim().to_string();
    let path = q_str(&q, "path").trim().to_string();
    if workspace.is_empty() || project.is_empty() || path.is_empty() {
        return bad(
            &ApiError::bad_request("workspace、project、path 均为必填"),
            &req,
        );
    }
    let sc = match sidecar(&state).await {
        Ok(v) => v,
        Err(e) => return unavailable(e, &req),
    };
    let (ws, proj, pth) = (workspace.clone(), project.clone(), path.clone());
    let res = blocking(move || {
        mcp::call_tool(
            sc.port,
            &sc.token,
            "memory_read_page",
            json!({"workspace": ws, "project": proj, "path": pth}),
        )
    })
    .await;
    match res {
        Ok(Ok(v)) => json_ok(json!({
            "workspace": workspace,
            "project": project,
            "path": v.get("path").and_then(Value::as_str).unwrap_or(&path),
            "title": v.get("title").and_then(Value::as_str).unwrap_or(""),
            "body": v.get("body").and_then(Value::as_str).unwrap_or(""),
        })),
        Ok(Err(e)) => bad(&ApiError::not_found(e), &req),
        Err(e) => bad(&ApiError::internal(e), &req),
    }
}

// ------------------------------------------------------------------ MCP / 代理

fn normalize_proxy_path(raw: &str) -> String {
    raw.trim_start_matches('/').replace('\\', "/")
}

fn get_allowed(p: &str) -> bool {
    if p.is_empty() || p.contains("..") || p.contains('\\') {
        return false;
    }
    p == "mcp"
        || p == "healthz"
        || p == "recap"
        || p.starts_with("api/v1/")
        || p == "web"
        || p.starts_with("web/")
}

fn post_allowed(p: &str) -> bool {
    if p.is_empty() || p.contains("..") || p.contains('\\') {
        return false;
    }
    p == "mcp" || p == "hook" || p.starts_with("hook/")
}

fn read_ureq_body(resp: ureq::Response) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut rd = resp.into_reader();
    let _ = rd.read_to_end(&mut buf);
    buf
}

fn build_upstream_response(status: u16, ct: &str, body: Vec<u8>) -> Response {
    let mut out = Response::new(Body::from(body));
    *out.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    if !ct.is_empty()
        && let Ok(v) = HeaderValue::from_str(ct)
    {
        out.headers_mut().insert(header::CONTENT_TYPE, v);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn forward_request(
    port: u16,
    token: &str,
    method: &str,
    path: &str,
    query: Option<&str>,
    body: Option<&[u8]>,
    accept: Option<&str>,
) -> Response {
    let mut url = format!("http://127.0.0.1:{port}/{path}");
    if let Some(q) = query
        && !q.is_empty()
    {
        url.push('?');
        url.push_str(q);
    }
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(60))
        .build();
    // ai-memory 的 /mcp 要求同时声明 application/json 与 text/event-stream（缺一个就 406），
    // 不同 MCP 客户端的 Accept 头不统一，这里统一补齐。
    let accept = if method == "POST" && path == "mcp" {
        Some("application/json, text/event-stream")
    } else {
        accept
    };
    let mut req = agent
        .request(method, &url)
        .set("authorization", &format!("Bearer {token}"));
    if let Some(a) = accept
        && !a.is_empty()
    {
        req = req.set("accept", a);
    }
    let result = if method == "POST" {
        req.set("content-type", "application/json")
            .send_bytes(body.unwrap_or(&[]))
    } else {
        req.call()
    };
    match result {
        Ok(resp) => {
            let status = resp.status();
            let ct = resp.header("content-type").unwrap_or("").to_string();
            let bytes = read_ureq_body(resp);
            build_upstream_response(status, &ct, bytes)
        }
        Err(ureq::Error::Status(code, resp)) => {
            let ct = resp.header("content-type").unwrap_or("").to_string();
            let bytes = read_ureq_body(resp);
            build_upstream_response(code, &ct, bytes)
        }
        Err(e) => json_response(
            StatusCode::BAD_GATEWAY,
            &json!({"error": "upstreamUnavailable", "message": format!("ai-memory 连接失败：{e}")}),
        ),
    }
}

#[allow(clippy::too_many_arguments)]
async fn proxy_common(
    state: &Arc<KernelState>,
    method: &'static str,
    path: String,
    query: Option<String>,
    accept: Option<String>,
    body: Option<Vec<u8>>,
    rid: String,
) -> Response {
    let sc = match sidecar(state).await {
        Ok(v) => v,
        Err(e) => return error_response(&ApiError::code(ErrorCode::Unavailable, e), &rid),
    };
    let res = blocking(move || {
        forward_request(
            sc.port,
            &sc.token,
            method,
            &path,
            query.as_deref(),
            body.as_deref(),
            accept.as_deref(),
        )
    })
    .await;
    match res {
        Ok(r) => r,
        Err(e) => error_response(&ApiError::internal(e), &rid),
    }
}

fn header_str(req: &Request, name: header::HeaderName) -> Option<String> {
    req.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

async fn h_proxy_get(
    State(state): State<Arc<KernelState>>,
    Path(rest): Path<String>,
    req: Request,
) -> Response {
    let rid = request_id_of(&req);
    let path = normalize_proxy_path(&rest);
    if !get_allowed(&path) {
        return error_response(&ApiError::forbidden("该路径不允许经 AI 记忆代理访问"), &rid);
    }
    let query = req.uri().query().map(str::to_string);
    let accept = header_str(&req, header::ACCEPT);
    proxy_common(&state, "GET", path, query, accept, None, rid).await
}

async fn h_proxy_post(
    State(state): State<Arc<KernelState>>,
    Path(rest): Path<String>,
    req: Request,
) -> Response {
    let rid = request_id_of(&req);
    let path = normalize_proxy_path(&rest);
    if !post_allowed(&path) {
        return error_response(&ApiError::forbidden("该路径不允许经 AI 记忆代理访问"), &rid);
    }
    let v = body_json(&req);
    let bytes = if v.is_null() {
        Vec::new()
    } else {
        match serde_json::to_vec(&v) {
            Ok(b) => b,
            Err(e) => {
                return error_response(
                    &ApiError::bad_request(format!("请求体序列化失败：{e}")),
                    &rid,
                );
            }
        }
    };
    let query = req.uri().query().map(str::to_string);
    let accept = header_str(&req, header::ACCEPT);
    proxy_common(&state, "POST", path, query, accept, Some(bytes), rid).await
}

async fn h_mcp(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    if body.is_null() {
        return bad(&ApiError::bad_request("MCP 请求体不能为空"), &req);
    }
    let can_write = req
        .extensions()
        .get::<AuthUser>()
        .map(|u| has_scope(&u.0, "ai-memory:write"))
        .unwrap_or(false);
    if tools::body_needs_write(&body) && !can_write {
        return bad(
            &ApiError::forbidden("当前令牌只有只读权限；写记忆需要 ai-memory:write scope"),
            &req,
        );
    }
    let tool = tools::called_tool(&body).unwrap_or_default();
    tracing::info!(tool = %tool, "ai-memory mcp call");
    let bytes = match serde_json::to_vec(&body) {
        Ok(b) => b,
        Err(e) => {
            return bad(
                &ApiError::bad_request(format!("请求体序列化失败：{e}")),
                &req,
            );
        }
    };
    let sc = match sidecar(&state).await {
        Ok(v) => v,
        Err(e) => return unavailable(e, &req),
    };
    let query = req.uri().query().map(str::to_string);
    let accept = req
        .headers()
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let res = blocking(move || {
        forward_request(
            sc.port,
            &sc.token,
            "POST",
            "mcp",
            query.as_deref(),
            Some(&bytes),
            accept.as_deref(),
        )
    })
    .await;
    match res {
        Ok(r) => r,
        Err(e) => bad(&ApiError::internal(e), &req),
    }
}

/// 供测试/诊断：当前代理白名单（路径前缀，不含 `/api/v1/ai-memory/proxy` 前缀）。
#[allow(dead_code)]
pub fn proxy_allowlist_debug() -> (Vec<&'static str>, Vec<&'static str>) {
    (
        vec!["mcp", "healthz", "recap", "api/v1/*", "web", "web/*"],
        vec!["mcp", "hook", "hook/*"],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_allowlist_blocks_admin_and_traversal() {
        assert!(get_allowed("web/index.html"));
        assert!(get_allowed("api/v1/projects"));
        assert!(!get_allowed("admin/purge-project"));
        assert!(!get_allowed("web/../admin"));
        assert!(!get_allowed("hook"));
        assert!(post_allowed("hook"));
        assert!(post_allowed("hook/batch"));
        assert!(post_allowed("mcp"));
        assert!(!post_allowed("admin/write-page"));
        assert!(!post_allowed("api/v1/workspaces"));
    }

    #[test]
    fn frontmatter_helpers() {
        let t = "---\nworkspace: colanas\ntype: Scope Manifest\n---\n# Title\n\nBody text\n";
        assert_eq!(
            frontmatter_value(t, "workspace").as_deref(),
            Some("colanas")
        );
        assert_eq!(strip_frontmatter(t), "# Title\n\nBody text\n");
        assert_eq!(page_title(strip_frontmatter(t)), "Title");
        assert_eq!(page_snippet(strip_frontmatter(t)), "Body text");
    }
}

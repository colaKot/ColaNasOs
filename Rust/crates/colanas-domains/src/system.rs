//! system 域第一片（迁移自 `src/modules/system/index.ts` 的监控/进程/受限命令 + `dev-log.ts` + `perf-report.ts`）。
//!
//! 尚未迁移（后续片）：`settings.ts` 的配置中心（settings/tls/cache/compact/restart/logs/client-log）、
//! `monitor`（CPU 采样 + 磁盘列表 + Windows gpu-probe）、`pty.ts` 交互式终端 WS、`update.ts`（P2a-T4）。
//!
//! 本文件已迁移路由：
//! - `GET /api/v1/system/speed`（files:read，hide）流式测速（64KB 分块 0x61，默认 8 MiB，钳制 256 KiB..32 MiB）
//! - `GET /api/v1/system/lan`（system:read）私网 IPv4 列表
//! - `GET /api/v1/system/cache/stats`（system:read）
//! - `GET /api/v1/system/processes`（system:read）tasklist / ps 解析，按 memKB 降序
//! - `POST /api/v1/system/exec`（system:write）白名单命令、无 shell、5s 超时、输出截断 64 KiB
//! - `POST /api/v1/system/processes/kill`（system:write）拒绝 pid<=4 与自身
//! - `POST /api/v1/system/dev-log`（仅 devTokenEnabled；无 scope）
//! - `POST/GET /api/v1/system/perf-report`（无 scope；落 `<dataDir>/logs/perf/client-perf-<日期>.jsonl`）

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, header};
use axum::response::Response;
use axum::routing::{get, post};
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::{js_number, js_string};
use colanas_http::meta::RouteMeta;
use colanas_http::query::parse_query;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use serde_json::{Value, json};

use super::files::fs_root::{files_root, resolve_in_root};

const ERROR_SCHEMAS_400: &[u16] = &[400];
const ERROR_SCHEMAS_KILL: &[u16] = &[400, 404];

fn register_metas(state: &KernelState) {
    let m = |method: &str, path: &str, meta: RouteMeta| state.register_meta(method, path, meta);
    m("GET", "/api/v1/system/speed", RouteMeta::new("files:read"));
    m("GET", "/api/v1/system/lan", RouteMeta::new("system:read"));
    m(
        "GET",
        "/api/v1/system/cache/stats",
        RouteMeta::new("system:read"),
    );
    m(
        "GET",
        "/api/v1/system/processes",
        RouteMeta::new("system:read").schema("system.processes"),
    );
    m(
        "POST",
        "/api/v1/system/exec",
        RouteMeta::new("system:write")
            .schema("system.exec")
            .error_schemas(ERROR_SCHEMAS_400),
    );
    m(
        "POST",
        "/api/v1/system/processes/kill",
        RouteMeta::new("system:write")
            .schema("system.kill")
            .error_schemas(ERROR_SCHEMAS_KILL),
    );
    m("POST", "/api/v1/system/dev-log", RouteMeta::null());
    m("POST", "/api/v1/system/perf-report", RouteMeta::null());
    m("GET", "/api/v1/system/perf-report", RouteMeta::null());
}

/// system 域路由（第一片）
pub fn router(state: &Arc<KernelState>) -> Router<Arc<KernelState>> {
    register_metas(state);
    let mut r = Router::new()
        .route("/api/v1/system/speed", get(system_speed))
        .route("/api/v1/system/lan", get(system_lan))
        .route("/api/v1/system/cache/stats", get(system_cache_stats))
        .route("/api/v1/system/processes", get(system_processes))
        .route("/api/v1/system/exec", post(system_exec))
        .route("/api/v1/system/processes/kill", post(system_kill))
        .route(
            "/api/v1/system/perf-report",
            get(perf_report_list).post(perf_report_post),
        );
    // dev-log 与 kernel 的 devTokenEnabled 同款开关（TS: COLANAS_DEV_TOKEN=1 && NODE_ENV!=='production'）
    if state.dev_token_enabled {
        r = r.route("/api/v1/system/dev-log", post(dev_log));
    }
    r
}

fn b_str(body: &Value, key: &str) -> Option<String> {
    let v = body.as_object()?.get(key)?;
    match v {
        Value::Null => None,
        other => Some(js_string(Some(other))),
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// speed / lan / cache stats
// ---------------------------------------------------------------------------

async fn system_speed(State(_state): State<Arc<KernelState>>, req: Request) -> Response {
    let q = parse_query(req.uri().query());
    let want = match q.get("bytes") {
        Some(v) => js_number(Some(v)),
        None => (8 * 1024 * 1024) as f64,
    };
    let base = if want.is_finite() { want.floor() } else { 0.0 };
    let total = base.clamp((256 * 1024) as f64, (32 * 1024 * 1024) as f64) as usize;
    let mut res = Response::new(Body::from(vec![0x61u8; total]));
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    h.insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&total.to_string()).unwrap_or_else(|_| HeaderValue::from_static("0")),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

fn is_private_ipv4(ip: &str) -> bool {
    if let Some(rest) = ip.strip_prefix("10.") {
        let _ = rest;
        return true;
    }
    if ip.starts_with("192.168.") {
        return true;
    }
    if let Some(rest) = ip.strip_prefix("172.") {
        let second: u32 = rest
            .split('.')
            .next()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        return (16..=31).contains(&second);
    }
    false
}

async fn system_lan(State(_state): State<Arc<KernelState>>) -> Response {
    let mut ips: Vec<String> = Vec::new();
    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        for iface in ifaces {
            if iface.is_loopback() {
                continue;
            }
            if let std::net::IpAddr::V4(v4) = iface.ip() {
                let ip = v4.to_string();
                if is_private_ipv4(&ip) && !ips.contains(&ip) {
                    ips.push(ip);
                }
            }
        }
    }
    json_ok(json!({"ok": true, "ips": ips}))
}

async fn system_cache_stats(State(state): State<Arc<KernelState>>) -> Response {
    json_ok(json!({"items": state.cache.snapshot()}))
}

// ---------------------------------------------------------------------------
// processes
// ---------------------------------------------------------------------------

pub fn parse_tasklist(stdout: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for line in stdout.split(['\r', '\n']) {
        let t = line.trim();
        if t.is_empty() || t.starts_with("INFO:") {
            continue;
        }
        // "name","pid","session","mem","..."
        let cols: Vec<&str> = {
            let mut cols = Vec::new();
            let mut rest = t;
            while let Some(start) = rest.find('"') {
                let after = &rest[start + 1..];
                if let Some(end) = after.find('"') {
                    cols.push(&after[..end]);
                    rest = &after[end + 1..];
                } else {
                    break;
                }
            }
            cols
        };
        if cols.len() < 4 {
            continue;
        }
        let name = cols[0].to_string();
        let Ok(pid) = cols[1].trim().parse::<i64>() else {
            continue;
        };
        let mem_raw: String = cols[3].chars().filter(|c| c.is_ascii_digit()).collect();
        let mem_kb = mem_raw.parse::<i64>().unwrap_or(0);
        out.push(json!({"pid": pid, "name": name, "memKB": mem_kb}));
    }
    out
}

fn parse_ps(stdout: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for line in stdout.split('\n') {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let parts: Vec<&str> = t.split_whitespace().collect();
        if parts.len() < 3 {
            continue;
        }
        let Ok(pid) = parts[0].parse::<i64>() else {
            continue;
        };
        let Ok(rss) = parts[parts.len() - 1].parse::<i64>() else {
            continue;
        };
        let name = parts[1..parts.len() - 1].join(" ");
        out.push(json!({"pid": pid, "name": name, "memKB": rss}));
    }
    out
}

async fn list_processes() -> Result<Vec<Value>, ApiError> {
    use tokio::process::Command;
    if cfg!(windows) {
        let out = Command::new("tasklist")
            .args(["/FO", "CSV", "/NH"])
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?;
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        Ok(parse_tasklist(&text))
    } else {
        let out = Command::new("ps")
            .args(["-eo", "pid=,comm=,rss="])
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?;
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        Ok(parse_ps(&text))
    }
}

async fn system_processes(State(_state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let mut items = match list_processes().await {
        Ok(v) => v,
        Err(e) => return error_response(&e, &rid),
    };
    let filter = q
        .get("filter")
        .map(|v| js_string(Some(v)))
        .unwrap_or_default();
    if !filter.is_empty() {
        let f = filter.to_lowercase();
        items.retain(|p| {
            p.get("name")
                .and_then(|v| v.as_str())
                .map(|n| n.to_lowercase().contains(&f))
                .unwrap_or(false)
        });
    }
    items.sort_by(|a, b| {
        let ma = a.get("memKB").and_then(|v| v.as_i64()).unwrap_or(0);
        let mb = b.get("memKB").and_then(|v| v.as_i64()).unwrap_or(0);
        mb.cmp(&ma)
    });
    let total = items.len();
    let limit_f = match q.get("limit") {
        Some(v) => js_number(Some(v)),
        None => 100.0,
    };
    let limit = if limit_f.is_finite() {
        limit_f.clamp(1.0, 1000.0) as usize
    } else {
        100
    };
    items.truncate(limit);
    json_ok(json!({"items": items, "total": total}))
}

// ---------------------------------------------------------------------------
// exec
// ---------------------------------------------------------------------------

const EXEC_ALLOW: &[&str] = &[
    "pwd", "ls", "dir", "df", "free", "ps", "tasklist", "uname", "whoami",
];
const MAX_EXEC_OUT: usize = 64 * 1024;

fn truncate_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

async fn system_exec(State(_state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let command = b_str(&body, "command").unwrap_or_default();
    if !EXEC_ALLOW.contains(&command.as_str()) {
        return error_response(
            &ApiError::code(
                ErrorCode::BadRequest,
                format!("command not allowed: {command}"),
            ),
            &rid,
        );
    }
    let args: Vec<String> = body
        .as_object()
        .and_then(|o| o.get("args"))
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().take(16).map(|a| js_string(Some(a))).collect())
        .unwrap_or_default();
    if args.iter().any(|a| a.contains("..")) {
        return error_response(
            &ApiError::code(ErrorCode::BadRequest, "args must not contain .."),
            &rid,
        );
    }
    let cwd_input = b_str(&body, "cwd").filter(|s| !s.is_empty());
    let cwd = match &cwd_input {
        Some(c) => match resolve_in_root(&files_root(), Some(c)) {
            Ok(p) => p,
            Err(e) => return error_response(&e, &rid),
        },
        None => files_root(),
    };

    let started = Instant::now();
    use tokio::process::Command;
    let mut cmd = Command::new(&command);
    cmd.args(&args)
        .current_dir(&cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let ms = |started: Instant| started.elapsed().as_millis() as i64;
    match tokio::time::timeout(std::time::Duration::from_secs(5), cmd.output()).await {
        Ok(Ok(out)) => {
            let stdout = truncate_chars(&String::from_utf8_lossy(&out.stdout), MAX_EXEC_OUT);
            let stderr = truncate_chars(&String::from_utf8_lossy(&out.stderr), MAX_EXEC_OUT);
            let code = if out.status.success() {
                0
            } else {
                out.status.code().unwrap_or(1)
            };
            json_ok(json!({
                "code": code,
                "stdout": stdout,
                "stderr": stderr,
                "ms": ms(started),
            }))
        }
        Ok(Err(e)) => json_ok(json!({
            "code": 1,
            "stdout": "",
            "stderr": truncate_chars(&e.to_string(), MAX_EXEC_OUT),
            "ms": ms(started),
        })),
        Err(_) => json_ok(json!({
            "code": 1,
            "stdout": "",
            "stderr": "Command timed out",
            "ms": ms(started),
        })),
    }
}

// ---------------------------------------------------------------------------
// processes/kill
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn win_kill(pid: u32) -> Result<(), u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_TERMINATE, TerminateProcess,
    };
    unsafe {
        // 与 libuv uv_kill 同权限位（PROCESS_TERMINATE | PROCESS_QUERY_INFORMATION）
        let h = OpenProcess(PROCESS_TERMINATE | PROCESS_QUERY_INFORMATION, 0, pid);
        if h.is_null() {
            return Err(GetLastError());
        }
        let ok = TerminateProcess(h, 1);
        let err = if ok == 0 { GetLastError() } else { 0 };
        CloseHandle(h);
        if ok == 0 { Err(err) } else { Ok(()) }
    }
}

async fn system_kill(State(_state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let pid = body
        .as_object()
        .and_then(|o| o.get("pid"))
        .map(|v| js_number(Some(v)))
        .unwrap_or(f64::NAN);
    if !pid.is_finite() || pid.fract() != 0.0 || pid <= 4.0 {
        return error_response(
            &ApiError::code(ErrorCode::BadRequest, "refuse to kill pid <= 4"),
            &rid,
        );
    }
    if pid as u32 == std::process::id() {
        return error_response(
            &ApiError::code(ErrorCode::BadRequest, "refuse to kill self"),
            &rid,
        );
    }
    let pid_i = pid as i64;
    #[cfg(windows)]
    {
        match win_kill(pid as u32) {
            Ok(()) => json_ok(json!({"ok": true, "pid": pid_i})),
            Err(87) => error_response(
                &ApiError::code(ErrorCode::NotFound, "no such process"),
                &rid,
            ),
            Err(_) => error_response(
                &ApiError::code(ErrorCode::Forbidden, "permission denied"),
                &rid,
            ),
        }
    }
    #[cfg(not(windows))]
    {
        let out = tokio::process::Command::new("kill")
            .args(["-TERM", &pid_i.to_string()])
            .output()
            .await;
        match out {
            Ok(o) if o.status.success() => json_ok(json!({"ok": true, "pid": pid_i})),
            Ok(o) => {
                let msg = String::from_utf8_lossy(&o.stderr).to_lowercase();
                if msg.contains("no such process") {
                    error_response(
                        &ApiError::code(ErrorCode::NotFound, "no such process"),
                        &rid,
                    )
                } else if msg.contains("not permitted") {
                    error_response(
                        &ApiError::code(ErrorCode::Forbidden, "permission denied"),
                        &rid,
                    )
                } else {
                    error_response(&ApiError::code(ErrorCode::BadRequest, msg.trim()), &rid)
                }
            }
            Err(e) => error_response(&ApiError::code(ErrorCode::BadRequest, e.to_string()), &rid),
        }
    }
}

// ---------------------------------------------------------------------------
// dev-log（仅开发内核注册；无 scope，走全局 Bearer）
// ---------------------------------------------------------------------------

const DEVLOG_MAX_BATCH: usize = 50;
const DEVLOG_MAX_PER_MINUTE: usize = 300;
const DEVLOG_MAX_MESSAGE: usize = 2000;
const DEVLOG_MAX_DETAIL: usize = 4000;
const DEVLOG_MAX_BYTES_PER_DAY: i64 = 20 * 1024 * 1024;

#[derive(Default)]
struct DevLogState {
    window: Vec<i64>,
    day_start: i64,
    bytes_today: i64,
}

fn devlog_state() -> &'static Mutex<DevLogState> {
    static S: OnceLock<Mutex<DevLogState>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(DevLogState::default()))
}

fn nullable_field<'a>(e: &'a Value, key: &str) -> Option<&'a Value> {
    match e.get(key) {
        None | Some(Value::Null) => None,
        Some(v) => Some(v),
    }
}

async fn dev_log(State(_state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let raw_entries: Vec<Value> = body
        .as_object()
        .and_then(|o| o.get("entries"))
        .and_then(|v| v.as_array())
        .map(|a| a.iter().take(DEVLOG_MAX_BATCH).cloned().collect())
        .unwrap_or_default();
    let raw_len = raw_entries.len();
    let now = now_ms();

    let mut st = devlog_state().lock().unwrap_or_else(|e| e.into_inner());
    if now - st.day_start > 86_400_000 {
        st.day_start = now;
        st.bytes_today = 0;
    }
    while let Some(first) = st.window.first().copied() {
        if now - first > 60_000 {
            st.window.remove(0);
        } else {
            break;
        }
    }

    let mut accepted: i64 = 0;
    for item in &raw_entries {
        if st.window.len() >= DEVLOG_MAX_PER_MINUTE {
            break;
        }
        let empty = Value::Object(serde_json::Map::new());
        let e = if item.is_object() { item } else { &empty };
        let message = nullable_field(e, "message")
            .map(|v| js_string(Some(v)))
            .unwrap_or_default()
            .trim()
            .chars()
            .take(DEVLOG_MAX_MESSAGE)
            .collect::<String>();
        if message.is_empty() {
            continue;
        }
        let level = match e.get("level").and_then(|v| v.as_str()) {
            Some("error") => "error",
            Some("info") => "info",
            _ => "warn",
        };
        let app_name: String = nullable_field(e, "app")
            .map(|v| js_string(Some(v)))
            .unwrap_or_else(|| "app".to_string())
            .chars()
            .take(40)
            .collect();
        let platform: String = nullable_field(e, "platform")
            .map(|v| js_string(Some(v)))
            .unwrap_or_default()
            .chars()
            .take(20)
            .collect();
        let route: String = nullable_field(e, "route")
            .map(|v| js_string(Some(v)))
            .unwrap_or_default()
            .trim()
            .chars()
            .take(300)
            .collect();
        let src = if platform.is_empty() {
            app_name.clone()
        } else {
            format!("{app_name}/{platform}")
        };
        let line = format!(
            "[client:{src}] {message}{}",
            if route.is_empty() {
                String::new()
            } else {
                format!(" ({route})")
            }
        );
        let detail: String = nullable_field(e, "detail")
            .map(|v| js_string(Some(v)))
            .unwrap_or_default()
            .chars()
            .take(DEVLOG_MAX_DETAIL)
            .collect();
        let mut meta = serde_json::Map::new();
        meta.insert("client".into(), json!(true));
        meta.insert("dev".into(), json!(true));
        meta.insert("app".into(), json!(app_name));
        meta.insert("platform".into(), json!(platform));
        meta.insert("route".into(), json!(route));
        meta.insert("detail".into(), json!(detail));
        if let Some(Value::Number(n)) = e.get("ts") {
            meta.insert("clientTs".into(), Value::Number(n.clone()));
        }
        let meta_val = Value::Object(meta);
        let meta_text = serde_json::to_string(&meta_val).unwrap_or_default();
        let cost = (line.len() as i64) + (meta_text.len() as i64);
        if st.bytes_today + cost > DEVLOG_MAX_BYTES_PER_DAY {
            break;
        }
        st.bytes_today += cost;
        match level {
            "error" => tracing::error!(target: "client", "{}", line),
            "info" => tracing::info!(target: "client", "{}", line),
            _ => tracing::warn!(target: "client", "{}", line),
        }
        st.window.push(now);
        accepted += 1;
    }
    let bytes_today = st.bytes_today;
    drop(st);
    json_ok(json!({
        "ok": true,
        "accepted": accepted,
        "dropped": raw_len as i64 - accepted,
        "dailyBytes": bytes_today,
    }))
}

// ---------------------------------------------------------------------------
// perf-report
// ---------------------------------------------------------------------------

const PERF_MAX_PER_MINUTE: usize = 40;
const PERF_MAX_BODY: usize = 256 * 1024;
const PERF_MAX_BYTES_PER_DAY: i64 = 256 * 1024 * 1024;

#[derive(Default)]
struct PerfState {
    window: Vec<i64>,
    day_start: i64,
    bytes_today: i64,
    dir_ready: AtomicBool,
}

fn perf_state() -> &'static Mutex<PerfState> {
    static S: OnceLock<Mutex<PerfState>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(PerfState::default()))
}

fn perf_dir(state: &KernelState) -> std::path::PathBuf {
    state.data_dir.join("logs").join("perf")
}

fn utc_day(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

fn js_tpl(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "?".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(other) => other.to_string(),
    }
}

async fn perf_report_post(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let now = now_ms();
    let raw = body_json(&req);
    let text = if raw.is_null() {
        "{}".to_string()
    } else {
        serde_json::to_string(&raw).unwrap_or_else(|_| "{}".to_string())
    };
    let text_units = text.encode_utf16().count();

    let mut st = perf_state().lock().unwrap_or_else(|e| e.into_inner());
    if now - st.day_start > 86_400_000 {
        st.day_start = now;
        st.bytes_today = 0;
    }
    while let Some(first) = st.window.first().copied() {
        if now - first > 60_000 {
            st.window.remove(0);
        } else {
            break;
        }
    }
    if st.window.len() >= PERF_MAX_PER_MINUTE {
        return json_ok(json!({"ok": true, "dropped": true}));
    }
    if text.is_empty() || text_units > PERF_MAX_BODY {
        return json_ok(json!({"ok": true, "dropped": true}));
    }
    if st.bytes_today + text_units as i64 > PERF_MAX_BYTES_PER_DAY {
        return json_ok(json!({"ok": true, "dropped": true}));
    }
    let dir = perf_dir(&state);
    if !st.dir_ready.load(Ordering::SeqCst) {
        let _ = std::fs::create_dir_all(&dir);
        st.dir_ready.store(true, Ordering::SeqCst);
    }
    let day = utc_day(now);
    let file = dir.join(format!("client-perf-{day}.jsonl"));
    {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&file)
        {
            let _ = f.write_all(format!("{text}\n").as_bytes());
        }
    }
    st.window.push(now);
    st.bytes_today += text_units as i64;
    drop(st);

    let file_s = file.to_string_lossy().to_string();
    match serde_json::from_str::<Value>(&text) {
        Ok(parsed) => {
            let w = parsed.get("window").cloned().unwrap_or(Value::Null);
            let w_obj = w.as_object();
            let fps = js_tpl(if w.is_object() {
                w_obj.and_then(|o| o.get("fps"))
            } else {
                None
            });
            let frames = js_tpl(if w.is_object() {
                w_obj.and_then(|o| o.get("frames"))
            } else {
                None
            });
            let raster = js_tpl(if w.is_object() {
                w_obj.and_then(|o| o.get("rasterP95"))
            } else {
                None
            });
            let summary = format!("fps={fps} frames={frames} rasterP95={raster}ms");
            tracing::info!(target: "perf", "[perf] {summary} → {file_s}");
            json_ok(json!({"ok": true, "file": file_s, "summary": summary}))
        }
        Err(_) => {
            tracing::warn!(target: "perf", "[perf] 客户端诊断报告解析失败（已落盘）");
            json_ok(json!({"ok": true, "file": file_s, "summary": ""}))
        }
    }
}

async fn perf_report_list(State(state): State<Arc<KernelState>>) -> Response {
    let dir = perf_dir(&state);
    let dir_s = dir.to_string_lossy().to_string();
    let mut files: Vec<Value> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            let size = std::fs::metadata(ent.path())
                .map(|m| m.len() as i64)
                .unwrap_or(0);
            files.push(json!({"name": name, "size": size}));
        }
    }
    json_ok(json!({"dir": dir_s, "files": files}))
}

//! system 域（迁移自 `src/modules/system/index.ts`、`settings.ts`、`monitor.ts`、`pty.ts`
//! 及更新/日志/监控等路由；update 域的下载与版本逻辑见 `update.rs`）。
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
use colanas_core::system_settings::{read_system_settings, write_system_settings};
use colanas_http::meta::RouteMeta;
use colanas_http::query::parse_query;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use serde_json::{Value, json};

use super::files::fs_root::{files_root, resolve_in_root};

const ERROR_SCHEMAS_400: &[u16] = &[400];
const ERROR_SCHEMAS_409: &[u16] = &[409];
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
    m(
        "GET",
        "/api/v1/system/monitor",
        RouteMeta::new("system:read"),
    );
    m(
        "GET",
        "/api/v1/system/terminal/ws",
        RouteMeta::new("system:write"),
    );
    m(
        "GET",
        "/api/v1/system/settings",
        RouteMeta::new("system:read"),
    );
    m(
        "POST",
        "/api/v1/system/settings",
        RouteMeta::new("system:write")
            .schema("system.settings")
            .error_schemas(ERROR_SCHEMAS_400),
    );
    m(
        "GET",
        "/api/v1/system/cache/info",
        RouteMeta::new("system:read"),
    );
    m(
        "POST",
        "/api/v1/system/cache/clear",
        RouteMeta::new("system:write"),
    );
    m(
        "POST",
        "/api/v1/system/db/compact",
        RouteMeta::new("system:write").error_schemas(ERROR_SCHEMAS_409),
    );
    m(
        "POST",
        "/api/v1/system/restart",
        RouteMeta::new("system:write"),
    );
    m(
        "GET",
        "/api/v1/system/logs",
        RouteMeta::new("system:read").schema("system.logs"),
    );
    m(
        "POST",
        "/api/v1/system/client-log",
        RouteMeta::null().schema("system.client_log"),
    );
    m("GET", "/api/v1/system/tls", RouteMeta::new("system:read"));
    m(
        "POST",
        "/api/v1/system/tls",
        RouteMeta::new("system:write")
            .schema("system.tls_upload")
            .error_schemas(ERROR_SCHEMAS_400),
    );
    m(
        "POST",
        "/api/v1/system/tls/clear",
        RouteMeta::new("system:write"),
    );
    // system/update 全部操作（status/cancel/config/cache clear/restart/check/install/rollback/offline/资产/本地源）
    m(
        "GET",
        "/api/v1/system/update/check",
        RouteMeta::null().schema("system.update_check"),
    );
    m(
        "GET",
        "/api/v1/system/update/status",
        RouteMeta::new("system:read"),
    );
    m(
        "POST",
        "/api/v1/system/update/cancel",
        RouteMeta::new("system:write"),
    );
    m(
        "POST",
        "/api/v1/system/update/rollback",
        RouteMeta::new("system:write").error_schemas(ERROR_SCHEMAS_400),
    );
    m(
        "POST",
        "/api/v1/system/update/offline",
        RouteMeta::new("system:write")
            .schema("system.update_offline")
            .error_schemas(ERROR_SCHEMAS_400),
    );
    m(
        "POST",
        "/api/v1/system/update/install",
        RouteMeta::new("system:write")
            .schema("system.update_install")
            .error_schemas(ERROR_SCHEMAS_409),
    );
    m(
        "GET",
        "/api/v1/system/update/config",
        RouteMeta::new("system:read"),
    );
    m(
        "PUT",
        "/api/v1/system/update/config",
        RouteMeta::new("system:write").schema("system.update_config"),
    );
    m(
        "POST",
        "/api/v1/system/update/cache/clear",
        RouteMeta::new("system:write"),
    );
    m(
        "POST",
        "/api/v1/system/update/restart",
        RouteMeta::new("system:write"),
    );
}

/// system 域路由（第一片）
pub fn router(state: &Arc<KernelState>) -> Router<Arc<KernelState>> {
    register_metas(state);
    // 启动即按已保存的代理初始化（对齐 TS 启动时 configureProxy(settings.proxy)）
    configure_proxy(&read_system_settings(&state.config).proxy);
    // 对齐 TS registerSystemUpdate：每 6 小时检查一次 autoCheck（默认关闭）
    super::update::schedule_auto_check(state);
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
        )
        .route(
            "/api/v1/system/settings",
            get(system_settings_get).post(system_settings_set),
        )
        .route("/api/v1/system/cache/info", get(system_cache_info))
        .route("/api/v1/system/cache/clear", post(system_cache_clear))
        .route("/api/v1/system/db/compact", post(system_db_compact))
        .route("/api/v1/system/restart", post(system_restart))
        .route("/api/v1/system/logs", get(system_logs))
        .route("/api/v1/system/client-log", post(system_client_log))
        .route(
            "/api/v1/system/tls",
            get(system_tls_info).post(system_tls_upload),
        )
        .route("/api/v1/system/tls/clear", post(system_tls_clear))
        .route(
            "/api/v1/system/monitor",
            get(super::monitor::system_monitor),
        )
        .route("/api/v1/system/terminal/ws", get(super::pty::terminal_ws))
        .route(
            "/api/v1/system/update/status",
            get(super::update::update_status),
        )
        .route(
            "/api/v1/system/update/check",
            get(super::update::update_check),
        )
        .route(
            "/api/v1/system/update/cancel",
            post(super::update::update_cancel),
        )
        .route(
            "/api/v1/system/update/rollback",
            post(super::update::update_rollback),
        )
        .route(
            "/api/v1/system/update/offline",
            post(super::update::update_offline),
        )
        .route(
            "/api/v1/system/update/install",
            post(super::update::update_install),
        )
        .route(
            "/api/v1/system/update/config",
            get(super::update::update_config_get).put(super::update::update_config_put),
        )
        .route(
            "/api/v1/system/update/cache/clear",
            post(super::update::update_cache_clear),
        )
        .route(
            "/api/v1/system/update/restart",
            post(super::update::update_restart),
        )
        .route(
            "/api/v1/system/update/asset/{sha}/{name}",
            get(super::update::update_asset),
        )
        .route(
            "/api/v1/system/update/local-apk/{sha}/{name}",
            get(super::update::update_local_apk),
        )
        .route(
            "/api/v1/system/update/local-pc/{sha}/{name}",
            get(super::update::update_local_pc),
        )
        .route(
            "/api/v1/system/update/local/{*rel}",
            get(super::update::update_local_file),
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
        meta.insert("app".into(), json!(app_name.clone()));
        meta.insert("platform".into(), json!(platform.clone()));
        meta.insert("route".into(), json!(route.clone()));
        meta.insert("detail".into(), json!(detail.clone()));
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
            "error" => {
                tracing::error!(target: "client", client = true, dev = true, app = %app_name, platform = %platform, route = %route, detail = %detail, "{}", line)
            }
            "info" => {
                tracing::info!(target: "client", client = true, dev = true, app = %app_name, platform = %platform, route = %route, detail = %detail, "{}", line)
            }
            _ => {
                tracing::warn!(target: "client", client = true, dev = true, app = %app_name, platform = %platform, route = %route, detail = %detail, "{}", line)
            }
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

fn perf_reserve(
    state: &KernelState,
    now: i64,
    text_units: usize,
) -> Option<(bool, std::path::PathBuf, std::path::PathBuf)> {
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
        return None;
    }
    if text_units > PERF_MAX_BODY {
        return None;
    }
    if st.bytes_today + text_units as i64 > PERF_MAX_BYTES_PER_DAY {
        return None;
    }
    let dir = perf_dir(state);
    let need_mkdir = !st.dir_ready.load(Ordering::SeqCst);
    if need_mkdir {
        st.dir_ready.store(true, Ordering::SeqCst);
    }
    let day = utc_day(now);
    let file = dir.join(format!("client-perf-{day}.jsonl"));
    st.window.push(now);
    st.bytes_today += text_units as i64;
    Some((need_mkdir, dir, file))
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
    if text.is_empty() {
        return json_ok(json!({"ok": true, "dropped": true}));
    }
    let Some((need_mkdir, dir, file)) = perf_reserve(&state, now, text_units) else {
        return json_ok(json!({"ok": true, "dropped": true}));
    };

    let dir_c = dir.clone();
    let file_c = file.clone();
    let text_c = text.clone();
    let _ = tokio::task::spawn_blocking(move || {
        if need_mkdir {
            let _ = std::fs::create_dir_all(&dir_c);
        }
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&file_c)
        {
            let _ = f.write_all(format!("{text_c}\n").as_bytes());
        }
    })
    .await;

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
    let dir_c = dir.clone();
    let files: Vec<Value> = tokio::task::spawn_blocking(move || {
        let mut files: Vec<Value> = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&dir_c) {
            for ent in rd.flatten() {
                let name = ent.file_name().to_string_lossy().to_string();
                let size = std::fs::metadata(ent.path())
                    .map(|m| m.len() as i64)
                    .unwrap_or(0);
                files.push(json!({"name": name, "size": size}));
            }
        }
        files
    })
    .await
    .unwrap_or_default();
    json_ok(json!({"dir": dir_s, "files": files}))
}

// ---------------------------------------------------------------------------
// settings.ts 第一片：settings GET/POST、cache info/clear、db compact、restart、logs、client-log
// ---------------------------------------------------------------------------

fn proxy_state() -> &'static Mutex<String> {
    static P: OnceLock<Mutex<String>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(String::new()))
}

/// `configureProxy(url)`：保存设置页代理地址并立即生效
pub fn configure_proxy(url: &str) {
    let clean = url.trim().to_string();
    let mut cur = proxy_state().lock().unwrap_or_else(|e| e.into_inner());
    if *cur == clean {
        return;
    }
    *cur = clean;
}

pub fn active_proxy() -> String {
    proxy_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// 出站请求实际使用的代理：设置页代理优先，未填时回退环境变量
/// `HTTPS_PROXY` / `https_proxy` / `HTTP_PROXY` / `http_proxy`（对齐 TS `proxyFetch` 的
/// `agent ?? envProxyAgent()`）。
pub fn effective_proxy() -> String {
    let configured = active_proxy();
    if !configured.is_empty() {
        return configured;
    }
    for key in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
        if let Ok(v) = std::env::var(key) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    String::new()
}

/// 给 ureq 客户端套上统一出站代理，供 TMDB / 番号源 / 海报 / 博客 / 更新 / 字幕 / RSS 等复用。
pub fn with_outbound_proxy(builder: ureq::AgentBuilder) -> ureq::AgentBuilder {
    let p = effective_proxy();
    if !p.is_empty()
        && let Ok(proxy) = ureq::Proxy::new(&p)
    {
        builder.proxy(proxy)
    } else {
        builder
    }
}

async fn system_settings_get(State(state): State<Arc<KernelState>>) -> Response {
    let settings = read_system_settings(&state.config);
    json_ok(json!({
        "settings": settings,
        "activeProxy": active_proxy(),
    }))
}

async fn system_settings_set(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    match write_system_settings(&state.config, &body).await {
        Ok(saved) => {
            configure_proxy(&saved.proxy);
            tracing::info!(
                http_port = saved.http_port,
                api_concurrency = saved.api_concurrency,
                proxy = %active_proxy(),
                "system settings saved"
            );
            json_ok(json!({
                "settings": saved,
                "activeProxy": active_proxy(),
            }))
        }
        Err(e) => error_response(&ApiError::code(ErrorCode::BadRequest, e.message()), &rid),
    }
}

fn cache_dirs(state: &KernelState) -> Vec<std::path::PathBuf> {
    ["thumbs", "covers", "book-pdf", "actor-avatars"]
        .iter()
        .map(|d| state.data_dir.join(d))
        .collect()
}

/// 递归统计目录（单线程版，给并行分片用）。
/// 用 `DirEntry::metadata()` 拿目录项缓存的属性（Windows 上 `std::fs::metadata(path)`
/// 会为每个文件重开句柄，6.8 万个缩略图要 2.4s；这里只走 find data 缓存）。
fn size_of_dir_serial(dir: &std::path::Path) -> (i64, i64) {
    let mut bytes = 0i64;
    let mut files = 0i64;
    let Ok(rd) = std::fs::read_dir(dir) else {
        return (bytes, files);
    };
    for ent in rd.flatten() {
        let Ok(md) = ent.metadata() else { continue };
        let ft = md.file_type();
        if ft.is_dir() {
            let (b, f) = size_of_dir_serial(&ent.path());
            bytes += b;
            files += f;
        } else if ft.is_file() {
            bytes += md.len() as i64;
            files += 1;
        }
    }
    (bytes, files)
}

/// 顶层子目录按 8 线程并行统计（thumbs/ 下有几百个哈希子目录，2.4s → 几百 ms）。
fn size_of_dir(dir: &std::path::Path) -> (i64, i64) {
    let mut bytes = 0i64;
    let mut files = 0i64;
    let Ok(rd) = std::fs::read_dir(dir) else {
        return (bytes, files);
    };
    let mut subdirs: Vec<std::path::PathBuf> = Vec::new();
    for ent in rd.flatten() {
        let Ok(md) = ent.metadata() else { continue };
        let ft = md.file_type();
        if ft.is_dir() {
            subdirs.push(ent.path());
        } else if ft.is_file() {
            bytes += md.len() as i64;
            files += 1;
        }
    }
    if subdirs.is_empty() {
        return (bytes, files);
    }
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(2, 8)
        .min(subdirs.len());
    if workers <= 1 {
        for d in &subdirs {
            let (b, f) = size_of_dir_serial(d);
            bytes += b;
            files += f;
        }
        return (bytes, files);
    }
    let chunk_size = subdirs.len().div_ceil(workers);
    std::thread::scope(|s| {
        let mut handles = Vec::new();
        for chunk in subdirs.chunks(chunk_size) {
            let chunk: Vec<std::path::PathBuf> = chunk.to_vec();
            handles.push(s.spawn(move || {
                let mut b = 0i64;
                let mut f = 0i64;
                for d in &chunk {
                    let (db, df) = size_of_dir_serial(d);
                    b += db;
                    f += df;
                }
                (b, f)
            }));
        }
        for h in handles {
            if let Ok((b, f)) = h.join() {
                bytes += b;
                files += f;
            }
        }
    });
    (bytes, files)
}

fn remove_dir_count(dir: &std::path::Path) -> (i64, i64) {
    let mut bytes = 0i64;
    let mut files = 0i64;
    let Ok(rd) = std::fs::read_dir(dir) else {
        return (bytes, files);
    };
    for ent in rd.flatten() {
        let path = ent.path();
        let Ok(ft) = ent.file_type() else { continue };
        if ft.is_dir() {
            let (b, f) = remove_dir_count(&path);
            bytes += b;
            files += f;
            let _ = std::fs::remove_dir(&path);
        } else if ft.is_file()
            && let Ok(md) = std::fs::metadata(&path)
            && std::fs::remove_file(&path).is_ok()
        {
            bytes += md.len() as i64;
            files += 1;
        }
    }
    (bytes, files)
}

struct CacheInfoMemo {
    at: i64,
    bytes: i64,
    files: i64,
}

const CACHE_INFO_TTL_MS: i64 = 5 * 60 * 1000;

fn cache_info_memo() -> &'static Mutex<Option<CacheInfoMemo>> {
    static M: OnceLock<Mutex<Option<CacheInfoMemo>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(None))
}

fn cache_info_guard() -> &'static tokio::sync::Mutex<()> {
    static G: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    G.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn cache_info_snapshot() -> Option<(i64, i64, i64)> {
    let memo = cache_info_memo().lock().unwrap_or_else(|e| e.into_inner());
    memo.as_ref().map(|m| (m.at, m.bytes, m.files))
}

async fn compute_cache_info(state: &Arc<KernelState>) -> (i64, i64) {
    let dirs = cache_dirs(state);
    tokio::task::spawn_blocking(move || {
        let mut bytes = 0i64;
        let mut files = 0i64;
        for dir in dirs {
            let (b, f) = size_of_dir(&dir);
            bytes += b;
            files += f;
        }
        (bytes, files)
    })
    .await
    .unwrap_or((0, 0))
}

fn store_cache_info(bytes: i64, files: i64) {
    let mut memo = cache_info_memo().lock().unwrap_or_else(|e| e.into_inner());
    *memo = Some(CacheInfoMemo {
        at: now_ms(),
        bytes,
        files,
    });
}

async fn system_cache_info(State(state): State<Arc<KernelState>>) -> Response {
    let now = now_ms();
    if let Some((at, bytes, files)) = cache_info_snapshot() {
        if now - at < CACHE_INFO_TTL_MS {
            return json_ok(json!({"bytes": bytes, "files": files}));
        }
        // 过期不阻塞：立即返回旧值（stale-while-revalidate），同一时刻只起一个后台刷新
        if let Ok(guard) = cache_info_guard().try_lock() {
            let st = state.clone();
            tokio::spawn(async move {
                let _hold = guard;
                let (b, f) = compute_cache_info(&st).await;
                store_cache_info(b, f);
            });
        }
        return json_ok(json!({"bytes": bytes, "files": files}));
    }
    // 首次（进程启动后还没有任何 memo）：并发合并跑一趟
    let _guard = cache_info_guard().lock().await;
    if let Some((at, bytes, files)) = cache_info_snapshot()
        && now_ms() - at < CACHE_INFO_TTL_MS
    {
        return json_ok(json!({"bytes": bytes, "files": files}));
    }
    let (bytes, files) = compute_cache_info(&state).await;
    store_cache_info(bytes, files);
    json_ok(json!({"bytes": bytes, "files": files}))
}

async fn system_cache_clear(State(state): State<Arc<KernelState>>) -> Response {
    let dirs = cache_dirs(&state);
    let (freed_bytes, files) = tokio::task::spawn_blocking(move || {
        let mut freed_bytes = 0i64;
        let mut files = 0i64;
        for dir in dirs {
            let (b, f) = remove_dir_count(&dir);
            freed_bytes += b;
            files += f;
        }
        (freed_bytes, files)
    })
    .await
    .unwrap_or((0, 0));
    state.cache.reset();
    {
        let mut memo = cache_info_memo().lock().unwrap_or_else(|e| e.into_inner());
        *memo = None;
    }
    tracing::info!(freed_bytes, files, "system cache cleared");
    json_ok(json!({"ok": true, "freedBytes": freed_bytes, "files": files}))
}

fn db_volume_bytes(state: &KernelState) -> i64 {
    let file = state.data_dir.join("colanas.sqlite");
    let wal = state.data_dir.join("colanas.sqlite-wal");
    let mut total = 0i64;
    for f in [file, wal] {
        if let Ok(md) = std::fs::metadata(&f) {
            total += md.len() as i64;
        }
    }
    total
}

async fn system_db_compact(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let before = db_volume_bytes(&state);
    if let Err(e) = state.db.compact().await {
        let msg = format!("database busy: {e}");
        tracing::warn!(err = %e, "db compact failed");
        return error_response(&ApiError::code(ErrorCode::Conflict, msg), &rid);
    }
    let after = db_volume_bytes(&state);
    let freed = (before - after).max(0);
    tracing::info!(before, after, freed, "database compacted");
    json_ok(json!({
        "ok": true,
        "beforeBytes": before,
        "afterBytes": after,
        "freedBytes": freed,
    }))
}

async fn system_restart(State(state): State<Arc<KernelState>>) -> Response {
    let queue = state.queue.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        queue.stop().await;
        std::process::exit(0);
    });
    json_ok(json!({"ok": true}))
}

/// `ms`（epoch 毫秒）→ `YYYY-MM-DDTHH:MM:SS.mmmZ`（`new Date(ms).toISOString()`）
fn utc_iso(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let milli = ms.rem_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (h, mi, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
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
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{milli:03}Z")
}

struct LogEntryOut {
    time: String,
    level: String,
    msg: String,
}

fn parse_log_line(raw: &str) -> LogEntryOut {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(rec)) => {
            let level = match rec.get("level") {
                Some(Value::Number(n)) => match n.as_i64() {
                    Some(10) => "trace",
                    Some(20) => "debug",
                    Some(30) => "info",
                    Some(40) => "warn",
                    Some(50) => "error",
                    Some(60) => "fatal",
                    _ => "info",
                }
                .to_string(),
                Some(Value::String(s)) => {
                    // 兼容旧版 Rust tracing JSON 的 "INFO"/"WARN"/"ERROR"
                    let lower = s.to_ascii_lowercase();
                    match lower.as_str() {
                        "trace" | "debug" | "info" | "warn" | "error" | "fatal" => lower,
                        _ => s.clone(),
                    }
                }
                _ => "info".to_string(),
            };
            let time = match rec.get("time") {
                Some(Value::Number(n)) => n
                    .as_f64()
                    .map(|f| utc_iso(f.floor() as i64))
                    .unwrap_or_default(),
                // 兼容旧版 tracing JSON 的 RFC3339 timestamp 字段
                Some(Value::String(s)) => s.clone(),
                _ => String::new(),
            };
            let msg = match rec.get("msg") {
                Some(Value::Null) | None => rec
                    .get("fields")
                    .and_then(|f| f.get("message"))
                    .map(|v| js_string(Some(v)))
                    .unwrap_or_default(),
                Some(v) => js_string(Some(v)),
            };
            LogEntryOut { time, level, msg }
        }
        _ => LogEntryOut {
            time: String::new(),
            level: "info".to_string(),
            msg: raw.to_string(),
        },
    }
}

fn level_match(level: &str, want: &str) -> bool {
    let lv = level.to_lowercase();
    let is_error = lv == "error" || lv == "fatal";
    let is_warn = lv == "warn";
    match want {
        "error" => is_error,
        "warn" => is_error || is_warn,
        _ => !is_error && !is_warn,
    }
}

const LOG_CHUNK: usize = 64 * 1024;
const LOG_SCAN_MAX_BYTES: usize = 16 * 1024 * 1024;

struct LogPage {
    lines: Vec<LogEntryOut>,
    has_more: bool,
    truncated: bool,
}

fn split_lines(text: &str) -> Vec<String> {
    // JS: text.split(/\r?\n/)
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\n' {
            out.push(std::mem::take(&mut cur));
        } else if c == '\r' && chars.peek() == Some(&'\n') {
            // 等下一个 \n 触发切分
        } else {
            cur.push(c);
        }
    }
    out.push(cur);
    out
}

fn read_log_page(file: &std::path::Path, offset: usize, limit: usize, want: &str) -> LogPage {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(md) = std::fs::metadata(file) else {
        return LogPage {
            lines: Vec::new(),
            has_more: false,
            truncated: false,
        };
    };
    let size = md.len() as usize;
    if size == 0 {
        return LogPage {
            lines: Vec::new(),
            has_more: false,
            truncated: false,
        };
    }
    let mut collected: Vec<LogEntryOut> = Vec::new();
    let mut skipped = 0usize;
    let mut pos = size;
    let mut scanned = 0usize;
    let mut pending = String::new();
    let mut done = false;
    let Ok(mut fd) = std::fs::File::open(file) else {
        return LogPage {
            lines: Vec::new(),
            has_more: false,
            truncated: false,
        };
    };
    let mut take = |raw: &str, collected: &mut Vec<LogEntryOut>, done: &mut bool| {
        if *done || raw.trim().is_empty() {
            return;
        }
        let entry = parse_log_line(raw);
        if !want.is_empty() && !level_match(&entry.level, want) {
            return;
        }
        if skipped < offset {
            skipped += 1;
            return;
        }
        collected.push(entry);
        if collected.len() > limit {
            *done = true;
        }
    };
    while pos > 0 && !done && scanned < LOG_SCAN_MAX_BYTES {
        let len = LOG_CHUNK.min(pos);
        pos -= len;
        scanned += len;
        let mut buf = vec![0u8; len];
        if fd.seek(SeekFrom::Start(pos as u64)).is_err() || fd.read_exact(&mut buf).is_err() {
            break;
        }
        let mut text = String::from_utf8_lossy(&buf).to_string();
        text.push_str(&pending);
        let mut parts = split_lines(&text);
        pending = if parts.is_empty() {
            String::new()
        } else {
            parts.remove(0)
        };
        let mut i = parts.len();
        while i > 0 && !done {
            i -= 1;
            take(&parts[i], &mut collected, &mut done);
        }
    }
    if !done && pos == 0 && !pending.trim().is_empty() {
        take(&pending, &mut collected, &mut done);
    }
    let has_more = collected.len() > limit;
    collected.truncate(limit);
    LogPage {
        lines: collected,
        has_more,
        truncated: pos > 0 && scanned >= LOG_SCAN_MAX_BYTES,
    }
}

fn is_log_file_name(name: &str) -> bool {
    if name == "kernel.log" {
        return true;
    }
    match name.strip_prefix("kernel.log.") {
        Some(rest) => !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()),
        None => false,
    }
}

fn q_num_or(q: &serde_json::Map<String, Value>, key: &str, fallback: f64) -> f64 {
    match q.get(key) {
        Some(v) => js_number(Some(v)),
        None => fallback,
    }
}

async fn system_logs(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let q = parse_query(req.uri().query());
    let file_q = q
        .get("file")
        .map(|v| js_string(Some(v)))
        .unwrap_or_default();
    let name = if !file_q.is_empty() && is_log_file_name(&file_q) {
        file_q
    } else {
        "kernel.log".to_string()
    };
    let file = state.data_dir.join("logs").join(&name);

    // limit = clamp(trunc(Number(q.limit ?? q.lines ?? 50) || 50), 1, 200)
    let raw_limit = match q.get("limit") {
        Some(v) => js_number(Some(v)),
        None => match q.get("lines") {
            Some(v) => js_number(Some(v)),
            None => 50.0,
        },
    };
    let limit_base = if raw_limit.is_finite() && raw_limit != 0.0 {
        raw_limit.trunc()
    } else {
        50.0
    };
    let limit = limit_base.clamp(1.0, 200.0) as usize;
    let raw_offset = q_num_or(&q, "offset", 0.0);
    let offset_base = if raw_offset.is_finite() && raw_offset != 0.0 {
        raw_offset.trunc()
    } else {
        0.0
    };
    let offset = offset_base.clamp(0.0, 1_000_000.0) as usize;
    let want = match q.get("level").and_then(|v| v.as_str()) {
        Some(lv @ ("warn" | "error" | "info")) => lv.to_string(),
        _ => String::new(),
    };

    let file_c = file.clone();
    let want_c = want.clone();
    let (page, size, updated_at) = tokio::task::spawn_blocking(move || {
        let page = read_log_page(&file_c, offset, limit, &want_c);
        let mut size = 0i64;
        let mut updated_at = String::new();
        if let Ok(md) = std::fs::metadata(&file_c) {
            size = md.len() as i64;
            if let Ok(mtime) = md.modified()
                && let Ok(d) = mtime.duration_since(std::time::UNIX_EPOCH)
            {
                updated_at = utc_iso(d.as_millis() as i64);
            }
        }
        (page, size, updated_at)
    })
    .await
    .unwrap_or_else(|_| {
        (
            LogPage {
                lines: Vec::new(),
                has_more: false,
                truncated: false,
            },
            0,
            String::new(),
        )
    });
    let lines: Vec<Value> = page
        .lines
        .iter()
        .map(|l| json!({"time": l.time, "level": l.level, "msg": l.msg}))
        .collect();
    json_ok(json!({
        "file": name,
        "size": size,
        "updatedAt": updated_at,
        "lines": lines,
        "truncated": page.truncated,
        "limit": limit,
        "offset": offset,
        "hasMore": page.has_more,
    }))
}

fn client_log_window() -> &'static Mutex<Vec<i64>> {
    static W: OnceLock<Mutex<Vec<i64>>> = OnceLock::new();
    W.get_or_init(|| Mutex::new(Vec::new()))
}

async fn system_client_log(State(_state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let b = body_json(&req);
    let message: String = b_str(&b, "message")
        .unwrap_or_default()
        .trim()
        .chars()
        .take(2000)
        .collect();
    if message.is_empty() {
        return error_response(&ApiError::http(400, "message required"), &rid);
    }
    let now = now_ms();
    {
        let mut w = client_log_window()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        while let Some(first) = w.first().copied() {
            if now - first > 60_000 {
                w.remove(0);
            } else {
                break;
            }
        }
        if w.len() >= 300 {
            return json_ok(json!({"ok": true}));
        }
        w.push(now);
    }
    let route: String = b_str(&b, "route")
        .unwrap_or_default()
        .trim()
        .chars()
        .take(300)
        .collect();
    let line = if route.is_empty() {
        format!("[client] {message}")
    } else {
        format!("[client] {message} ({route})")
    };
    let detail: String = b_str(&b, "detail")
        .unwrap_or_default()
        .chars()
        .take(4000)
        .collect();
    match b_str(&b, "level").as_deref() {
        Some("error") => {
            tracing::error!(target: "client", client = true, route = %route, detail = %detail, "{}", line)
        }
        Some("info") => {
            tracing::info!(target: "client", client = true, route = %route, detail = %detail, "{}", line)
        }
        _ => {
            tracing::warn!(target: "client", client = true, route = %route, detail = %detail, "{}", line)
        }
    }
    json_ok(json!({"ok": true}))
}

// ---------------------------------------------------------------------------
// TLS 证书（settings.ts：GET/POST /system/tls、POST /system/tls/clear）
// ---------------------------------------------------------------------------

fn tls_dir(state: &KernelState) -> std::path::PathBuf {
    state.data_dir.join("tls")
}

fn parse_cert_der(cert_pem: &str) -> Option<Vec<u8>> {
    use rustls_pki_types::CertificateDer;
    use rustls_pki_types::pem::PemObject;
    CertificateDer::from_pem_slice(cert_pem.as_bytes())
        .ok()
        .map(|c| c.to_vec())
}

fn parse_key_der(key_pem: &str) -> Option<Vec<u8>> {
    use rustls_pki_types::PrivateKeyDer;
    use rustls_pki_types::pem::PemObject;
    PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
        .ok()
        .map(|k| k.secret_der().to_vec())
}

/// 由私钥 DER 推出 SPKI 公钥 DER（与证书的 SubjectPublicKeyInfo 逐字节比对）。
/// 支持 RSA（PKCS#8 / PKCS#1）与 P-256（PKCS#8）；其余密钥类型返回 None。
const RSA_OID: &str = "1.2.840.113549.1.1.1";
const EC_OID: &str = "1.2.840.10045.2.1";

fn spki_from_private_key(der: &[u8]) -> Option<(&'static str, Vec<u8>)> {
    use rsa::pkcs1::DecodeRsaPrivateKey;
    use rsa::pkcs8::{DecodePrivateKey, EncodePublicKey};
    if let Ok(k) = rsa::PrivateKey::from_pkcs8_der(der)
        && let Ok(doc) = k.to_public_key().to_public_key_der()
    {
        return Some((RSA_OID, doc.as_bytes().to_vec()));
    }
    if let Ok(k) = rsa::PrivateKey::from_pkcs1_der(der)
        && let Ok(doc) = k.to_public_key().to_public_key_der()
    {
        return Some((RSA_OID, doc.as_bytes().to_vec()));
    }
    if let Ok(k) = p256::SecretKey::from_pkcs8_der(der)
        && let Ok(doc) = k.public_key().to_public_key_der()
    {
        return Some((EC_OID, doc.as_bytes().to_vec()));
    }
    if let Ok(k) = p256::SecretKey::from_sec1_der(der)
        && let Ok(doc) = k.public_key().to_public_key_der()
    {
        return Some((EC_OID, doc.as_bytes().to_vec()));
    }
    None
}

/// 对齐 TS `validateTlsPair`：`None` = 合法；否则返回错误说明。
fn validate_tls_pair(cert: &str, key: &str) -> Option<String> {
    if !cert.contains("BEGIN CERTIFICATE") || !key.contains("PRIVATE KEY") {
        return Some("cert/key must be PEM".to_string());
    }
    let bad = || Some("invalid certificate or private key".to_string());
    let Some(cert_der) = parse_cert_der(cert) else {
        return bad();
    };
    let Ok((_, parsed)) = x509_parser::parse_x509_certificate(&cert_der) else {
        return bad();
    };
    let Some(key_der) = parse_key_der(key) else {
        return bad();
    };
    let Some((key_alg, spki)) = spki_from_private_key(&key_der) else {
        return Some("unsupported private key type".to_string());
    };
    // Electron（BoringSSL/Node）实测文案：类型不一致 → KEY_TYPE_MISMATCH；同类型不同钥 → KEY_VALUES_MISMATCH
    let cert_alg = parsed.public_key().algorithm.algorithm.to_id_string();
    if key_alg != cert_alg {
        return Some(
            "error:0b000073:X.509 certificate routines:OPENSSL_internal:KEY_TYPE_MISMATCH"
                .to_string(),
        );
    }
    if spki.as_slice() != parsed.public_key().raw {
        return Some(
            "error:0b000074:X.509 certificate routines:OPENSSL_internal:KEY_VALUES_MISMATCH"
                .to_string(),
        );
    }
    None
}

fn oid_short_name(oid: &str) -> &str {
    match oid {
        "2.5.4.3" => "CN",
        "2.5.4.6" => "C",
        "2.5.4.7" => "L",
        "2.5.4.8" => "ST",
        "2.5.4.10" => "O",
        "2.5.4.11" => "OU",
        "2.5.4.5" => "serialNumber",
        "1.2.840.113549.1.9.1" => "emailAddress",
        other => other,
    }
}

fn cert_subject_text(cert: &x509_parser::certificate::X509Certificate<'_>) -> String {
    let mut lines: Vec<String> = Vec::new();
    for rdn in cert.subject().iter() {
        let mut parts: Vec<String> = Vec::new();
        for attr in rdn.iter() {
            let oid = attr.attr_type().to_id_string();
            let name = oid_short_name(&oid);
            let val = attr.as_str().unwrap_or("");
            parts.push(format!("{name}={val}"));
        }
        if !parts.is_empty() {
            lines.push(parts.join(" + "));
        }
    }
    lines.join("\n")
}

fn empty_tls_info() -> Value {
    json!({"hasCert": false, "subject": "", "validFrom": "", "validTo": ""})
}

/// 对齐 Node `X509Certificate.validFrom/validTo`（OpenSSL ASN1_TIME_print：`Dec 26 05:57:25 2026 GMT`）。
/// x509-parser 的 Display 会输出 `+00:00`，这里按 UTC 手动格式化。
fn asn1_time_gmt(t: &x509_parser::time::ASN1Time) -> String {
    let dt = t.to_datetime();
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mi = (u8::from(dt.month()) as usize).saturating_sub(1);
    let mon = MONTHS.get(mi).copied().unwrap_or("Jan");
    format!(
        "{mon} {:>2} {:02}:{:02}:{:02} {} GMT",
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second(),
        dt.year()
    )
}

fn tls_info(state: &KernelState) -> Value {
    let dir = tls_dir(state);
    let (Ok(cert), Ok(_key)) = (
        std::fs::read_to_string(dir.join("cert.pem")),
        std::fs::read_to_string(dir.join("key.pem")),
    ) else {
        return empty_tls_info();
    };
    let Some(der) = parse_cert_der(&cert) else {
        return empty_tls_info();
    };
    let Ok((_, parsed)) = x509_parser::parse_x509_certificate(&der) else {
        return empty_tls_info();
    };
    let subject: String = cert_subject_text(&parsed)
        .replace('\n', ", ")
        .chars()
        .take(300)
        .collect();
    json!({
        "hasCert": true,
        "subject": subject,
        "validFrom": asn1_time_gmt(&parsed.validity().not_before),
        "validTo": asn1_time_gmt(&parsed.validity().not_after),
    })
}

fn tls_info_response(state: &KernelState) -> Value {
    let s = read_system_settings(&state.config);
    let mut info = tls_info(state);
    if let Some(o) = info.as_object_mut() {
        o.insert("enabled".to_string(), json!(s.https_enabled));
        o.insert("port".to_string(), json!(s.https_port));
    }
    info
}

async fn system_tls_info(State(state): State<Arc<KernelState>>) -> Response {
    let st = state.clone();
    let info = tokio::task::spawn_blocking(move || tls_info_response(&st))
        .await
        .unwrap_or(Value::Null);
    json_ok(info)
}

async fn system_tls_upload(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let cert = b_str(&body, "cert").unwrap_or_default();
    let key = b_str(&body, "key").unwrap_or_default();
    if let Some(err) = validate_tls_pair(&cert, &key) {
        return error_response(&ApiError::code(ErrorCode::BadRequest, err), &rid);
    }
    let dir = tls_dir(&state);
    let saved = tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&dir).is_ok()
            && std::fs::write(dir.join("cert.pem"), cert.as_bytes()).is_ok()
            && std::fs::write(dir.join("key.pem"), key.as_bytes()).is_ok()
    })
    .await
    .unwrap_or(false);
    if !saved {
        return error_response(
            &ApiError::code(ErrorCode::Internal, "failed to save tls files".to_string()),
            &rid,
        );
    }
    tracing::info!("tls certificate uploaded");
    let st = state.clone();
    let info = tokio::task::spawn_blocking(move || tls_info_response(&st))
        .await
        .unwrap_or(Value::Null);
    json_ok(info)
}

async fn system_tls_clear(State(state): State<Arc<KernelState>>) -> Response {
    let dir = tls_dir(&state);
    let _ = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(dir)).await;
    json_ok(json!({"ok": true}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_proxy_prefers_settings_value() {
        configure_proxy("  http://127.0.0.1:7890  ");
        assert_eq!(active_proxy(), "http://127.0.0.1:7890");
        assert_eq!(effective_proxy(), "http://127.0.0.1:7890");
        let _agent = with_outbound_proxy(ureq::AgentBuilder::new()).build();
        configure_proxy("");
        assert_eq!(active_proxy(), "");
    }
}

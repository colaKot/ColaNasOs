//! ai-access 域（对照 TS `src/modules/ai-access/index.ts`）：colanas CLI 一键接入。
//!
//! 2 条路由：
//! - `GET  /api/v1/ai-access/status`：拉起 `tool/cli/ai_install.js --status`（30s 内存缓存）+ 读 CLI 连接配置
//! - `POST /api/v1/ai-access/install`：仅管理员（scope `*`）；写 CLI config + 跑 `ai_install.js` 安装技能/launcher

use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::get;
use colanas_core::error::ApiError;
use colanas_http::meta::RouteMeta;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::{AuthUser, KernelState};
use colanas_http::{body_json, request_id_of};
use serde_json::{Map, Value, json};

use crate::integrations::{js_to_string, js_truthy};

const STATUS_TTL_MS: i64 = 30_000;

static STATUS_MEMO: Mutex<Option<(i64, Value)>> = Mutex::new(None);

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn node_exe() -> String {
    std::env::var("COLANAS_NODE_EXE")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "node".to_string())
}

fn node_version() -> String {
    static V: OnceLock<String> = OnceLock::new();
    V.get_or_init(|| {
        StdCommand::new(node_exe())
            .arg("--version")
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default()
    })
    .clone()
}

fn cli_dir_candidates() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    if let Ok(res) = std::env::var("COLANAS_RESOURCES_PATH")
        && !res.is_empty()
    {
        out.push(Path::new(&res).join("cli"));
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = exe.parent().map(|p| p.to_path_buf());
        for _ in 0..5 {
            let Some(dir) = cur else { break };
            out.push(dir.join("tool").join("cli"));
            out.push(dir.join("resources").join("cli"));
            cur = dir.parent().map(|p| p.to_path_buf());
        }
        if let Some(dir) = exe.parent() {
            out.push(dir.join("cli"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        out.push(cwd.join("tool").join("cli"));
    }
    out
}

fn resolve_cli_dir() -> Result<PathBuf, String> {
    for d in cli_dir_candidates() {
        if d.join("colanas_cli.js").exists() {
            return Ok(d);
        }
    }
    Err("找不到 colanas CLI（tool/cli/colanas_cli.js，安装包可能不完整）".to_string())
}

fn cli_config_dir() -> PathBuf {
    if let Ok(v) = std::env::var("COLANAS_CLI_HOME")
        && !v.is_empty()
    {
        let p = PathBuf::from(&v);
        if p.is_absolute() {
            return p;
        }
        if let Ok(cwd) = std::env::current_dir() {
            return cwd.join(p);
        }
        return p;
    }
    let local = std::env::var("LOCALAPPDATA")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::env::var("USERPROFILE")
                .ok()
                .map(|p| format!("{p}\\AppData\\Local"))
        })
        .unwrap_or_default();
    PathBuf::from(local).join("ColaNasOs").join("cli")
}

struct CliConfig {
    path: PathBuf,
    base_url: String,
    token_configured: bool,
}

fn read_cli_config() -> CliConfig {
    let path = cli_config_dir().join("config.json");
    match std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
    {
        Some(raw) => {
            let base_url = match raw.get("baseUrl") {
                Some(v) if js_truthy(Some(v)) => js_to_string(Some(v)),
                _ => String::new(),
            };
            let token_configured = raw
                .get("token")
                .map(|v| js_truthy(Some(v)))
                .unwrap_or(false);
            CliConfig {
                path,
                base_url,
                token_configured,
            }
        }
        None => CliConfig {
            path,
            base_url: String::new(),
            token_configured: false,
        },
    }
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + if m <= 2 { 1 } else { 0 }, m, d)
}

fn iso_now() -> String {
    let ms = now_ms();
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86400);
    let sod = secs.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        sod / 3600,
        (sod % 3600) / 60,
        sod % 60,
        ms.rem_euclid(1000)
    )
}

fn write_cli_config(base_url: &str, token: &str) -> (PathBuf, bool) {
    let cur = read_cli_config();
    let base_trim = base_url.trim_end_matches('/');
    let next_base = if !base_url.is_empty() {
        base_trim.to_string()
    } else if !cur.base_url.is_empty() {
        cur.base_url.trim_end_matches('/').to_string()
    } else {
        "http://127.0.0.1:7788".to_string()
    };
    let next_token = if !token.is_empty() {
        token.to_string()
    } else if cur.token_configured {
        "<unchanged>".to_string()
    } else {
        String::new()
    };
    if token.is_empty() && !cur.token_configured {
        return (cur.path, false);
    }
    if let Some(parent) = cur.path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut existing_token = String::new();
    if token.is_empty()
        && let Some(raw) = std::fs::read_to_string(&cur.path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        && let Some(t) = raw.get("token")
        && js_truthy(Some(t))
    {
        existing_token = js_to_string(Some(t));
    }
    let final_token = if !token.is_empty() {
        token.to_string()
    } else if !existing_token.is_empty() {
        existing_token
    } else {
        next_token
    };
    let text = format!(
        "{{\n  \"baseUrl\": {},\n  \"token\": {},\n  \"savedAt\": {}\n}}\n",
        serde_json::to_string(&next_base).unwrap_or_default(),
        serde_json::to_string(&final_token).unwrap_or_default(),
        serde_json::to_string(&iso_now()).unwrap_or_default()
    );
    let tmp = PathBuf::from(format!(
        "{}.{}.tmp",
        cur.path.to_string_lossy(),
        std::process::id()
    ));
    let ok = std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, &cur.path).is_ok();
    (cur.path, ok)
}

fn run_ai_install(args: &[String], timeout_ms: u64) -> Result<Value, String> {
    let cli_dir = resolve_cli_dir()?;
    let script = cli_dir.join("ai_install.js");
    let mut cmd = StdCommand::new(node_exe());
    cmd.arg(&script);
    for a in args {
        cmd.arg(a);
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let start = Instant::now();
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(st) => break st,
            None => {
                if start.elapsed() > Duration::from_millis(timeout_ms) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("ai_install.js 执行超时".to_string());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    };
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!(
            "Command failed: ai_install.js {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let line = stdout
        .trim()
        .rsplit(['\r', '\n'])
        .find(|s| !s.is_empty())
        .unwrap_or("")
        .to_string();
    if line.is_empty() {
        return Err("ai_install.js 没有输出".to_string());
    }
    serde_json::from_str::<Value>(&line).map_err(|e| e.to_string())
}

fn platform_name() -> &'static str {
    if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

async fn ai_status() -> Response {
    if let Ok(guard) = STATUS_MEMO.lock()
        && let Some((at, data)) = guard.as_ref()
        && now_ms() - *at < STATUS_TTL_MS
    {
        return json_ok(data.clone());
    }
    let cli_dir = match resolve_cli_dir() {
        Ok(d) => d,
        Err(e) => return error_response(&ApiError::internal(e), ""),
    };
    let st = match tokio::task::spawn_blocking(|| run_ai_install(&["--status".to_string()], 15_000))
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
    {
        Ok(v) => v,
        Err(e) => return error_response(&ApiError::internal(e), ""),
    };
    let cfg = read_cli_config();
    let mut obj = st.as_object().cloned().unwrap_or_default();
    obj.insert(
        "cliScript".to_string(),
        json!(cli_dir.join("colanas_cli.js").to_string_lossy()),
    );
    obj.insert("connected".to_string(), json!(cfg.token_configured));
    obj.insert(
        "baseUrl".to_string(),
        json!(if cfg.base_url.is_empty() {
            "http://127.0.0.1:7788".to_string()
        } else {
            cfg.base_url.clone()
        }),
    );
    obj.insert("tokenConfigured".to_string(), json!(cfg.token_configured));
    obj.insert("configPath".to_string(), json!(cfg.path.to_string_lossy()));
    obj.insert("platform".to_string(), json!(platform_name()));
    obj.insert("node".to_string(), json!(node_version()));
    let data = Value::Object(obj);
    if let Ok(mut guard) = STATUS_MEMO.lock() {
        *guard = Some((now_ms(), data.clone()));
    }
    json_ok(data)
}

async fn ai_install(State(_state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let is_admin = req
        .extensions()
        .get::<AuthUser>()
        .map(|u| u.0.scopes.iter().any(|s| s == "*"))
        .unwrap_or(false);
    if !is_admin {
        return error_response(
            &ApiError::forbidden("需要管理员权限（*）才能一键接入"),
            &rid,
        );
    }
    let body = body_json(&req);
    let token = match body.get("token") {
        Some(v) if js_truthy(Some(v)) => js_to_string(Some(v)).trim().to_string(),
        _ => String::new(),
    };
    let requested_url = match body.get("baseUrl") {
        Some(v) if js_truthy(Some(v)) => js_to_string(Some(v)).trim().to_string(),
        _ => String::new(),
    };
    let host = req
        .headers()
        .get(axum::http::header::HOST)
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
        .unwrap_or("127.0.0.1:7788")
        .to_string();
    let fallback_url = format!("http://{host}");
    let (cfg_path, saved) = write_cli_config(
        if requested_url.is_empty() {
            &fallback_url
        } else {
            &requested_url
        },
        &token,
    );
    let inst = match tokio::task::spawn_blocking(|| run_ai_install(&[], 30_000))
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
    {
        Ok(v) => v,
        Err(e) => return error_response(&ApiError::internal(e), &rid),
    };
    if let Ok(mut guard) = STATUS_MEMO.lock() {
        *guard = None;
    }
    let cfg = read_cli_config();
    let mut obj: Map<String, Value> = inst.as_object().cloned().unwrap_or_default();
    obj.insert("configSaved".to_string(), json!(saved));
    obj.insert("configPath".to_string(), json!(cfg_path.to_string_lossy()));
    obj.insert("connected".to_string(), json!(cfg.token_configured));
    obj.insert(
        "baseUrl".to_string(),
        json!(if cfg.base_url.is_empty() {
            fallback_url
        } else {
            cfg.base_url.clone()
        }),
    );
    obj.insert("tokenConfigured".to_string(), json!(cfg.token_configured));
    json_ok(Value::Object(obj))
}

fn register_metas(state: &KernelState) {
    let m = |method: &str, path: &str, meta: RouteMeta| state.register_meta(method, path, meta);
    m(
        "GET",
        "/api/v1/ai-access/status",
        RouteMeta::new("system:read"),
    );
    m(
        "POST",
        "/api/v1/ai-access/install",
        RouteMeta::new("system:write").schema("ai_access.install"),
    );
}

pub fn router(state: &Arc<KernelState>) -> Router<Arc<KernelState>> {
    register_metas(state);
    Router::new()
        .route("/api/v1/ai-access/status", get(ai_status))
        .route("/api/v1/ai-access/install", axum::routing::post(ai_install))
}

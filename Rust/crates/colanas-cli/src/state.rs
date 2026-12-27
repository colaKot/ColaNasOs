//! colanas CLI 本地状态：连接配置 + 测试台实例登记 + 技能安装清单（对齐 `tool/cli/state.js`）。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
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

pub fn iso_now() -> String {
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

pub fn home_dir() -> PathBuf {
    std::env::var("USERPROFILE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("HOME").ok().filter(|s| !s.trim().is_empty()))
        .map(PathBuf::from)
        .unwrap_or_default()
}

pub fn local_app_data() -> PathBuf {
    std::env::var("LOCALAPPDATA")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join("AppData").join("Local"))
}

pub fn app_data() -> PathBuf {
    std::env::var("APPDATA")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join("AppData").join("Roaming"))
}

pub fn abs_path(p: &str) -> PathBuf {
    let path = PathBuf::from(p);
    if path.is_absolute() {
        path
    } else {
        std::env::current_dir()
            .map(|c| c.join(&path))
            .unwrap_or(path)
    }
}

pub fn base_dir() -> PathBuf {
    if let Ok(v) = std::env::var("COLANAS_CLI_HOME")
        && !v.trim().is_empty()
    {
        return abs_path(v.trim());
    }
    local_app_data().join("ColaNasOs").join("cli")
}

pub fn config_path() -> PathBuf {
    base_dir().join("config.json")
}

pub fn instances_path() -> PathBuf {
    base_dir().join("test-kernels.json")
}

pub fn skill_manifest_path() -> PathBuf {
    base_dir().join("ai-tools.json")
}

pub fn bin_dir() -> PathBuf {
    local_app_data().join("ColaNasOs").join("bin")
}

pub fn launcher_path() -> PathBuf {
    let name = if cfg!(windows) {
        "colanas.cmd"
    } else {
        "colanas"
    };
    bin_dir().join(name)
}

pub fn read_json_file(path: &Path, fallback: Value) -> Value {
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .unwrap_or(fallback)
}

pub fn write_json_file(path: &Path, data: &Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
    }
    let tmp = PathBuf::from(format!(
        "{}.{}.tmp",
        path.to_string_lossy(),
        std::process::id()
    ));
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(data).map_err(|e| e.to_string())?
    );
    fs::write(&tmp, text).map_err(|e| format!("写入临时文件失败：{e}"))?;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("替换文件失败：{e}")
    })
}

#[derive(Debug, Clone)]
pub struct Config {
    pub base_url: String,
    pub token: String,
    pub saved_at: Option<String>,
}

pub fn read_config() -> Config {
    let v = read_json_file(&config_path(), json!({}));
    Config {
        base_url: v
            .get("baseUrl")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        token: v
            .get("token")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        saved_at: v
            .get("savedAt")
            .and_then(Value::as_str)
            .map(|s| s.to_string()),
    }
}

pub fn write_config(base_url: &str, token: &str) -> Result<Config, String> {
    let next = json!({
        "baseUrl": base_url.trim_end_matches('/'),
        "token": token,
        "savedAt": iso_now(),
    });
    write_json_file(&config_path(), &next)?;
    Ok(Config {
        base_url: base_url.trim_end_matches('/').to_string(),
        token: token.to_string(),
        saved_at: next
            .get("savedAt")
            .and_then(Value::as_str)
            .map(String::from),
    })
}

#[derive(Debug, Clone)]
pub struct Connection {
    pub base_url: String,
    pub token: String,
    pub base_url_source: &'static str,
    pub token_source: &'static str,
}

fn env_first(names: &[&'static str]) -> Option<(String, &'static str)> {
    for n in names {
        if let Ok(v) = std::env::var(n) {
            let t = v.trim();
            if !t.is_empty() {
                return Some((t.to_string(), n));
            }
        }
    }
    None
}

/// 连接参数优先级：显式参数 > 环境变量 > 配置文件 > 默认 7788
pub fn resolve_connection(base_override: Option<&str>, token_override: Option<&str>) -> Connection {
    let file = read_config();
    let url_env = env_first(&["COLANAS_CLI_URL", "COLANAS_MCP_BASE_URL"]);
    let token_env = env_first(&["COLANAS_CLI_TOKEN", "COLANAS_MCP_TOKEN"]);
    let mut base_url = "http://127.0.0.1:7788".to_string();
    let mut base_url_source = "default";
    if !file.base_url.is_empty() {
        base_url = file.base_url.clone();
        base_url_source = "config";
    }
    if let Some((v, name)) = &url_env {
        base_url = v.clone();
        base_url_source = match *name {
            "COLANAS_CLI_URL" => "env:COLANAS_CLI_URL",
            _ => "env:COLANAS_MCP_BASE_URL",
        };
    }
    if let Some(v) = base_override
        && !v.is_empty()
    {
        base_url = v.to_string();
        base_url_source = "arg";
    }
    let mut token = file.token.clone();
    let mut token_source = if file.token.is_empty() {
        "none"
    } else {
        "config"
    };
    if let Some((v, name)) = &token_env {
        token = v.clone();
        token_source = match *name {
            "COLANAS_CLI_TOKEN" => "env:COLANAS_CLI_TOKEN",
            _ => "env:COLANAS_MCP_TOKEN",
        };
    }
    if let Some(v) = token_override
        && !v.is_empty()
    {
        token = v.to_string();
        token_source = "arg";
    }
    Connection {
        base_url: base_url.trim_end_matches('/').to_string(),
        token,
        base_url_source,
        token_source,
    }
}

// ---------------------------------------------------------------- 测试台实例

pub fn read_instances() -> Map<String, Value> {
    let raw = read_json_file(&instances_path(), json!({}));
    let mut out = Map::new();
    if let Some(obj) = raw.as_object() {
        for (k, v) in obj {
            let Some(o) = v.as_object() else { continue };
            let pid = o
                .get("pid")
                .and_then(Value::as_i64)
                .or_else(|| k.parse::<i64>().ok())
                .unwrap_or(0);
            if pid <= 0 {
                continue;
            }
            out.insert(
                pid.to_string(),
                json!({
                    "pid": pid,
                    "port": o.get("port").and_then(Value::as_i64).unwrap_or(0),
                    "dataDir": o.get("dataDir").and_then(Value::as_str).unwrap_or(""),
                    "baseUrl": o.get("baseUrl").and_then(Value::as_str).unwrap_or(""),
                    "startedAt": o.get("startedAt").cloned().unwrap_or(Value::Null),
                }),
            );
        }
    }
    out
}

pub fn write_instances(map: &Map<String, Value>) -> Result<(), String> {
    write_json_file(&instances_path(), &Value::Object(map.clone()))
}

pub fn add_instance(pid: i64, port: i64, data_dir: &str, base_url: &str) -> Result<(), String> {
    let mut map = read_instances();
    map.insert(
        pid.to_string(),
        json!({
            "pid": pid,
            "port": port,
            "dataDir": data_dir,
            "baseUrl": base_url,
            "startedAt": iso_now(),
        }),
    );
    write_instances(&map)
}

pub fn remove_instance(pid: &str) -> Result<(), String> {
    let mut map = read_instances();
    map.remove(pid);
    write_instances(&map)
}

#[cfg(windows)]
pub fn pid_alive(pid: i64) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, GetLastError};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    if pid <= 0 {
        return false;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid as u32);
        if !h.is_null() {
            CloseHandle(h);
            return true;
        }
        GetLastError() == ERROR_ACCESS_DENIED
    }
}

#[cfg(not(windows))]
pub fn pid_alive(pid: i64) -> bool {
    if pid <= 0 {
        return false;
    }
    std::process::Command::new("kill")
        .arg("-0")
        .arg(pid.to_string())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub fn clean_stale_instances() -> Vec<Value> {
    let map = read_instances();
    let mut removed = Vec::new();
    let mut keep = Map::new();
    for (k, v) in map {
        let pid = v.get("pid").and_then(Value::as_i64).unwrap_or(0);
        if pid_alive(pid) {
            keep.insert(k, v);
        } else {
            removed.push(v);
        }
    }
    if !removed.is_empty() {
        let _ = write_instances(&keep);
    }
    removed
}

pub fn read_skill_manifest() -> Option<Value> {
    let v = read_json_file(&skill_manifest_path(), Value::Null);
    if v.is_null() { None } else { Some(v) }
}

pub fn write_skill_manifest(data: &Value) -> Result<(), String> {
    write_json_file(&skill_manifest_path(), data)
}

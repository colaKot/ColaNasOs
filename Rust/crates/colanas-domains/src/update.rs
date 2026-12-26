//! update 域（第一片）：对照 TS `src/modules/system/update.ts` 与 `kernel/update/service.ts`。
//!
//! 已迁：`GET /update/status`、`POST /update/cancel`、`GET/PUT /update/config`、
//! `POST /update/cache/clear`、`POST /update/restart`。
//! 待后续片：`/update/check`、`/update/install`、`/update/rollback`、`/update/offline`、资产路由。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use colanas_core::json_util::{js_number, js_string};
use colanas_http::response::json_ok;
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use serde_json::{Map, Value, json};

const GITCODE_CONTENTS: &str = "https://api.gitcode.com/api/v5/repos/cocacola23/ColaNasOs/contents";
const GITCODE_REF: &str = "main";

fn default_manifest_urls() -> Vec<String> {
    vec![
        format!("{GITCODE_CONTENTS}@@release/update.json?ref={GITCODE_REF}"),
        "https://raw.githubusercontent.com/colaKot/ColaNasOs/main/release/update.json".to_string(),
    ]
}

const LEGACY_MANIFEST_URLS: [&str; 2] = [
    "https://raw.gitcode.com/cocacola23/ColaNasOs/raw/main/release/update.json",
    "https://raw.gitcode.com/cocacola23/ColaNasOs/raw/main/release/update.json?inline=false",
];

fn update_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("update")
}

struct UpdateSettings {
    manifest_urls: Vec<String>,
    channel: String,
    auto_check: bool,
}

fn js_truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|x| x != 0.0 && !x.is_nan()).unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

fn migrate_manifest_urls(urls: &[String]) -> Vec<String> {
    let def = default_manifest_urls();
    let first = def.first().cloned().unwrap_or_default();
    let mut out: Vec<String> = Vec::new();
    for u in urls {
        let mapped = if LEGACY_MANIFEST_URLS.contains(&u.trim()) {
            first.clone()
        } else {
            u.clone()
        };
        if !out.contains(&mapped) {
            out.push(mapped);
        }
    }
    out
}

fn read_json(file: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(file).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_json_atomic(file: &Path, data: &Value) {
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = PathBuf::from(format!("{}.tmp", file.to_string_lossy()));
    let text = serde_json::to_string_pretty(data).unwrap_or_else(|_| "null".to_string());
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, file);
    }
}

fn settings_of(data_dir: &Path) -> UpdateSettings {
    let saved = read_json(&update_dir(data_dir).join("settings.json")).unwrap_or(Value::Null);
    let env_urls: Vec<String> = std::env::var("COLANAS_UPDATE_MANIFEST")
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let saved_urls: Vec<String> = saved
        .get("manifestUrls")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(|v| js_string(Some(v))).collect())
        .unwrap_or_default();
    let manifest_urls = if !env_urls.is_empty() {
        env_urls
    } else if !saved_urls.is_empty() {
        migrate_manifest_urls(&saved_urls)
    } else {
        default_manifest_urls()
    };
    let channel = match saved.get("channel") {
        Some(v) if js_truthy(Some(v)) => js_string(Some(v)),
        _ => "stable".to_string(),
    };
    let auto_check = matches!(saved.get("autoCheck"), Some(Value::Bool(true)));
    UpdateSettings {
        manifest_urls,
        channel,
        auto_check,
    }
}

fn settings_to_json(s: &UpdateSettings) -> Value {
    json!({
        "manifestUrls": s.manifest_urls,
        "channel": s.channel,
        "autoCheck": s.auto_check,
    })
}

/// `saveSettings(patch)`：浅合并 prev + patch → 归一化 manifestUrls → 原子写 settings.json
fn save_settings(data_dir: &Path, body: &Value) -> UpdateSettings {
    let prev = settings_of(data_dir);
    let mut merged: Map<String, Value> = match settings_to_json(&prev) {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    if let Some(patch) = body.as_object() {
        for (k, v) in patch {
            merged.insert(k.clone(), v.clone());
        }
    }
    // manifestUrls 归一化：map(String).trim().filter(Boolean)
    let urls: Vec<String> = merged
        .get("manifestUrls")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(|v| js_string(Some(v))).collect())
        .unwrap_or_default();
    let urls: Vec<String> = urls
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    merged.insert(
        "manifestUrls".to_string(),
        Value::Array(urls.into_iter().map(Value::String).collect()),
    );
    let next_value = Value::Object(merged);
    write_json_atomic(&update_dir(data_dir).join("settings.json"), &next_value);
    // 返回值按 settings() 口径重新读（与 TS 直接 return next 等价：next 即落盘内容）
    settings_of(data_dir)
}

fn parse_version_id(id: &str) -> Option<i64> {
    let rest = id.strip_prefix('D')?;
    if rest.is_empty() || !rest.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    rest.parse::<i64>().ok()
}

fn version_to_semver(version: i64) -> String {
    let major = version / 10_000;
    let minor = (version % 10_000) / 100;
    let patch = version % 100;
    format!("{major}.{minor}.{patch}")
}

#[allow(dead_code)]
struct CurrentVersion {
    id: Option<String>,
    semver: String,
    version: Option<i64>,
    dir: Option<PathBuf>,
    managed: bool,
}

fn current_version(data_dir: &Path) -> CurrentVersion {
    let versions = data_dir.join("versions");
    let id: Option<String> =
        read_json(&versions.join("current.json")).and_then(|ptr| match ptr.get("id") {
            Some(v) if js_truthy(Some(v)) => Some(js_string(Some(v))),
            _ => None,
        });
    let dir = id.as_ref().map(|i| versions.join(i));
    let meta = dir
        .as_ref()
        .and_then(|d| read_json(&d.join("version.json")));
    let meta_version: Option<i64> = meta
        .as_ref()
        .and_then(|m| m.get("version"))
        .filter(|v| !v.is_null())
        .map(|v| js_number(Some(v)))
        .filter(|n| n.is_finite())
        .map(|n| n as i64);
    let version = meta_version.or_else(|| id.as_deref().and_then(parse_version_id));
    let env_semver = std::env::var("COLANAS_APP_VERSION").unwrap_or_default();
    let meta_semver: String = meta
        .as_ref()
        .and_then(|m| m.get("semver"))
        .filter(|v| js_truthy(Some(v)))
        .map(|v| js_string(Some(v)))
        .unwrap_or_default();
    let semver = if !meta_semver.is_empty() {
        meta_semver
    } else if !env_semver.is_empty() {
        env_semver
    } else if let Some(v) = version {
        version_to_semver(v)
    } else {
        String::new()
    };
    let host_exists = dir
        .as_ref()
        .map(|d| d.join("electron").join("kernel-host.js").exists())
        .unwrap_or(false);
    let managed = dir
        .as_ref()
        .map(|d| d.join("version.json").exists())
        .unwrap_or(false);
    CurrentVersion {
        id,
        semver,
        version,
        dir: if host_exists { dir } else { None },
        managed,
    }
}

fn dir_size(dir: &Path) -> i64 {
    let mut total = 0i64;
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    for ent in rd.flatten() {
        let abs = ent.path();
        let Ok(ft) = ent.file_type() else { continue };
        if ft.is_dir() {
            total += dir_size(&abs);
        } else if let Ok(md) = std::fs::metadata(&abs) {
            total += md.len() as i64;
        }
    }
    total
}

fn count_files(dir: &Path) -> i64 {
    let mut n = 0i64;
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    for ent in rd.flatten() {
        let Ok(ft) = ent.file_type() else { continue };
        if ft.is_dir() {
            n += count_files(&ent.path());
        } else {
            n += 1;
        }
    }
    n
}

fn cache_usage(data_dir: &Path) -> (i64, i64) {
    let u = update_dir(data_dir);
    let cache = u.join("cache");
    let assets = u.join("assets");
    let bytes = dir_size(&cache) + dir_size(&assets);
    let files = count_files(&cache) + count_files(&assets);
    (bytes, files)
}

fn clear_cache(data_dir: &Path) -> (i64, i64) {
    let before = cache_usage(data_dir);
    let u = update_dir(data_dir);
    let _ = std::fs::remove_dir_all(u.join("cache"));
    let _ = std::fs::remove_dir_all(u.join("assets"));
    before
}

struct OfflineEntry {
    name: String,
    size: i64,
    mtime: f64,
}

fn list_offline(data_dir: &Path) -> Vec<OfflineEntry> {
    let inbox = update_dir(data_dir).join("inbox");
    let Ok(rd) = std::fs::read_dir(&inbox) else {
        return Vec::new();
    };
    let mut out: Vec<OfflineEntry> = Vec::new();
    for ent in rd.flatten() {
        let abs = ent.path();
        let Ok(ft) = ent.file_type() else { continue };
        if !ft.is_dir() || !abs.join("update.json").exists() {
            continue;
        }
        let size = dir_size(&abs);
        let mtime = std::fs::metadata(&abs)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs_f64() * 1000.0)
            .unwrap_or(0.0);
        out.push(OfflineEntry {
            name: ent.file_name().to_string_lossy().to_string(),
            size,
            mtime,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn idle_job() -> Value {
    json!({
        "phase": "idle",
        "autoRun": false,
        "percent": 0,
        "loaded": 0,
        "total": 0,
        "speed": 0,
        "asset": "",
        "source": "",
        "message": "",
        "error": "",
        "hint": "",
        "startedAt": 0,
        "updatedAt": 0,
        "targetId": "",
        "mode": "",
    })
}

fn config_response(data_dir: &Path) -> Value {
    let s = settings_of(data_dir);
    let cur = current_version(data_dir);
    let (cache_bytes, cache_files) = cache_usage(data_dir);
    let offline: Vec<Value> = list_offline(data_dir)
        .into_iter()
        .map(|o| json!({"name": o.name, "size": o.size, "mtime": o.mtime.round() as i64}))
        .collect();
    json!({
        "manifestUrls": s.manifest_urls,
        "channel": s.channel,
        "autoCheck": s.auto_check,
        "versionDir": cur.dir.map(|p| p.to_string_lossy().to_string()).unwrap_or_default(),
        "inboxDir": update_dir(data_dir).join("inbox").to_string_lossy().to_string(),
        "offline": offline,
        "cacheBytes": cache_bytes,
        "cacheFiles": cache_files,
    })
}

pub async fn update_status(State(_state): State<Arc<KernelState>>) -> Response {
    json_ok(json!({"job": idle_job()}))
}

pub async fn update_cancel(State(_state): State<Arc<KernelState>>) -> Response {
    json_ok(json!({"job": idle_job()}))
}

pub async fn update_config_get(State(state): State<Arc<KernelState>>) -> Response {
    json_ok(config_response(&state.data_dir))
}

pub async fn update_config_put(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let _rid = request_id_of(&req);
    let body = body_json(&req);
    let _saved = save_settings(&state.data_dir, &body);
    json_ok(config_response(&state.data_dir))
}

pub async fn update_cache_clear(State(state): State<Arc<KernelState>>) -> Response {
    let (bytes, files) = clear_cache(&state.data_dir);
    json_ok(json!({"ok": true, "freedBytes": bytes, "files": files}))
}

pub async fn update_restart(State(state): State<Arc<KernelState>>) -> Response {
    let queue = state.queue.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        queue.stop().await;
        std::process::exit(0);
    });
    json_ok(json!({"ok": true}))
}

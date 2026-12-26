//! update 域（第一片）：对照 TS `src/modules/system/update.ts` 与 `kernel/update/service.ts`。
//!
//! 已迁：`GET /update/status`、`POST /update/cancel`、`GET/PUT /update/config`、
//! `POST /update/cache/clear`、`POST /update/restart`。
//! 待后续片：`/update/check`、`/update/install`、`/update/rollback`、`/update/offline`、资产路由。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use axum::body::Body;
use axum::extract::{Path as AxumPath, Request, State};
use axum::http::{StatusCode, header};
use axum::response::Response;
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::{js_number, js_string};
use colanas_http::response::{empty_response, error_response, json_ok};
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

static JOB: OnceLock<Mutex<Value>> = OnceLock::new();

fn job_cell() -> &'static Mutex<Value> {
    JOB.get_or_init(|| Mutex::new(idle_job()))
}

fn job_json() -> Value {
    match job_cell().lock() {
        Ok(v) => v.clone(),
        Err(_) => idle_job(),
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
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
    json_ok(json!({"job": job_json()}))
}

pub async fn update_cancel(State(_state): State<Arc<KernelState>>) -> Response {
    json_ok(json!({"job": job_json()}))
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

// ---------------------------------------------------------------------------
// 资产缓存 / 本地 APK / 本地更新源（update.ts 三条隐藏路由；公开路径由
// meta::is_update_asset_path 放行，不要求鉴权，与 TS 未用 secured() 一致）
// ---------------------------------------------------------------------------

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn sha256_file(path: &Path) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    if let Ok(mut f) = std::fs::File::open(path) {
        let mut buf = [0u8; 65536];
        loop {
            match std::io::Read::read(&mut f, &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => h.update(&buf[..n]),
            }
        }
    }
    hex_encode(&h.finalize())
}

/// kind：0 手机 / 1 TV / 2 照片版；env 覆盖与 TS 一致（空串按未设置），相对路径按 cwd 解析
fn local_apk_dir(data_dir: &Path, kind: u8) -> PathBuf {
    let (env, sub) = match kind {
        1 => ("COLANAS_LOCAL_TV_APK_DIR", "local-apk-tv"),
        2 => ("COLANAS_LOCAL_PHOTO_APK_DIR", "local-apk-photo"),
        _ => ("COLANAS_LOCAL_APK_DIR", "local-apk"),
    };
    if let Ok(v) = std::env::var(env)
        && !v.is_empty()
    {
        let p = PathBuf::from(v);
        if p.is_absolute() {
            return p;
        }
        if let Ok(cwd) = std::env::current_dir() {
            return cwd.join(p);
        }
        return p;
    }
    update_dir(data_dir).join(sub)
}

/// 目录里最新的 .apk（按 mtime，必须为普通文件）
fn apk_candidate(data_dir: &Path, kind: u8) -> Option<PathBuf> {
    let dir = local_apk_dir(data_dir, kind);
    let rd = std::fs::read_dir(&dir).ok()?;
    let mut best: Option<(PathBuf, std::time::SystemTime)> = None;
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        if !name.to_ascii_lowercase().ends_with(".apk") {
            continue;
        }
        let file = dir.join(&name);
        let Ok(md) = std::fs::metadata(&file) else {
            continue;
        };
        if !md.is_file() {
            continue;
        }
        let mtime = md.modified().unwrap_or(std::time::UNIX_EPOCH);
        if best.as_ref().map(|(_, t)| mtime > *t).unwrap_or(true) {
            best = Some((file, mtime));
        }
    }
    best.map(|(f, _)| f)
}

fn local_asset_path(data_dir: &Path, sha: &str) -> Option<PathBuf> {
    let want = sha.to_ascii_lowercase();
    for kind in [0u8, 1, 2] {
        if let Some(file) = apk_candidate(data_dir, kind)
            && sha256_file(&file) == want
        {
            return Some(file);
        }
    }
    None
}

fn cached_asset_path(data_dir: &Path, sha: &str) -> Option<PathBuf> {
    if sha.is_empty() {
        return None;
    }
    let prefix: String = sha.chars().take(16).collect::<String>() + "-";
    let dir = update_dir(data_dir).join("assets");
    let rd = std::fs::read_dir(&dir).ok()?;
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        if name.starts_with(&prefix) {
            return Some(dir.join(name));
        }
    }
    None
}

fn is_hex(s: &str) -> bool {
    s.chars().all(|c| c.is_ascii_hexdigit())
}

/// 只认 `bytes=<start>[-<end>]` 单段（对齐 TS 正则 `^bytes=(\d+)-(\d*)$`）
fn parse_range(header_val: &str) -> Option<(u64, Option<u64>)> {
    let rest = header_val.strip_prefix("bytes=")?;
    let (a, b) = rest.split_once('-')?;
    if a.is_empty() || !a.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if !b.is_empty() && !b.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let start = a.parse::<u64>().ok()?;
    let end = if b.is_empty() {
        None
    } else {
        Some(b.parse::<u64>().ok()?)
    };
    Some((start, end))
}

fn req_range(req: &Request) -> String {
    req.headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string()
}

async fn serve_update_file(
    range_hdr: &str,
    file: &Path,
    size: u64,
    content_type: &str,
    cache_control: Option<&str>,
) -> Response {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    use tokio_util::io::ReaderStream;

    let (status, start, len): (StatusCode, u64, u64) = match parse_range(range_hdr) {
        Some((start, end_opt)) => {
            let last = size.saturating_sub(1);
            let end = match end_opt {
                Some(e) => e.min(last),
                None => last,
            };
            if start >= size {
                let mut b = Response::builder()
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(header::ACCEPT_RANGES, "bytes")
                    .header(header::CONTENT_TYPE, content_type)
                    .header(header::CONTENT_RANGE, format!("bytes */{size}"));
                if let Some(cc) = cache_control {
                    b = b.header(header::CACHE_CONTROL, cc);
                }
                return b
                    .body(Body::empty())
                    .unwrap_or_else(|_| empty_response(500));
            }
            (
                StatusCode::PARTIAL_CONTENT,
                start,
                end.saturating_sub(start) + 1,
            )
        }
        None => (StatusCode::OK, 0u64, size),
    };

    let mut builder = Response::builder()
        .status(status)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, len.to_string());
    if let Some(cc) = cache_control {
        builder = builder.header(header::CACHE_CONTROL, cc);
    }
    if status == StatusCode::PARTIAL_CONTENT {
        builder = builder.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{}/{}", start + len - 1, size),
        );
    }
    let mut f = match tokio::fs::File::open(file).await {
        Ok(f) => f,
        Err(_) => return empty_response(500),
    };
    if start > 0 && f.seek(std::io::SeekFrom::Start(start)).await.is_err() {
        return empty_response(500);
    }
    let limited = f.take(len);
    let stream = ReaderStream::new(limited);
    builder
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| empty_response(500))
}

pub async fn update_asset(
    State(state): State<Arc<KernelState>>,
    AxumPath((sha, _name)): AxumPath<(String, String)>,
    req: Request,
) -> Response {
    let rid = request_id_of(&req);
    if !(16..=64).contains(&sha.len()) || !is_hex(&sha) {
        return error_response(
            &ApiError::code(ErrorCode::BadRequest, "bad sha".to_string()),
            &rid,
        );
    }
    let Some(file) = cached_asset_path(&state.data_dir, &sha).filter(|p| p.exists()) else {
        return error_response(
            &ApiError::code(ErrorCode::NotFound, "asset not cached".to_string()),
            &rid,
        );
    };
    let Ok(md) = std::fs::metadata(&file) else {
        return error_response(
            &ApiError::code(ErrorCode::NotFound, "asset not cached".to_string()),
            &rid,
        );
    };
    let range_hdr = req_range(&req);
    serve_update_file(
        &range_hdr,
        &file,
        md.len(),
        "application/octet-stream",
        None,
    )
    .await
}

pub async fn update_local_apk(
    State(state): State<Arc<KernelState>>,
    AxumPath((sha, _name)): AxumPath<(String, String)>,
    req: Request,
) -> Response {
    let rid = request_id_of(&req);
    if sha.len() != 64 || !is_hex(&sha) {
        return error_response(
            &ApiError::code(ErrorCode::BadRequest, "bad sha".to_string()),
            &rid,
        );
    }
    let Some(file) = local_asset_path(&state.data_dir, &sha).filter(|p| p.exists()) else {
        return error_response(
            &ApiError::code(ErrorCode::NotFound, "local apk not found".to_string()),
            &rid,
        );
    };
    let Ok(md) = std::fs::metadata(&file) else {
        return error_response(
            &ApiError::code(ErrorCode::NotFound, "local apk not found".to_string()),
            &rid,
        );
    };
    let range_hdr = req_range(&req);
    serve_update_file(
        &range_hdr,
        &file,
        md.len(),
        "application/vnd.android.package-archive",
        None,
    )
    .await
}

pub async fn update_local_file(
    State(state): State<Arc<KernelState>>,
    AxumPath(rel): AxumPath<String>,
    req: Request,
) -> Response {
    let rid = request_id_of(&req);
    if rel.is_empty() {
        return error_response(
            &ApiError::code(ErrorCode::BadRequest, "path required".to_string()),
            &rid,
        );
    }
    let decoded = match percent_encoding::percent_decode_str(&rel).decode_utf8() {
        Ok(s) => s.to_string(),
        Err(_) => {
            return error_response(
                &ApiError::code(ErrorCode::BadRequest, "bad path".to_string()),
                &rid,
            );
        }
    };
    let root = update_dir(&state.data_dir).join("local");
    let trimmed = decoded.trim_start_matches(['/', '\\']);
    let mut file = root.clone();
    for comp in trimmed.split(['/', '\\']) {
        match comp {
            "" | "." => {}
            ".." => {
                file.pop();
            }
            other => file.push(other),
        }
    }
    let root_s = root.to_string_lossy().to_string();
    let file_s = file.to_string_lossy().to_string();
    let sep = std::path::MAIN_SEPARATOR;
    if file_s != root_s && !file_s.starts_with(&format!("{root_s}{sep}")) {
        return error_response(
            &ApiError::code(ErrorCode::Forbidden, "path escapes update root".to_string()),
            &rid,
        );
    }
    let Ok(md) = std::fs::metadata(&file) else {
        return error_response(
            &ApiError::code(ErrorCode::NotFound, "not found".to_string()),
            &rid,
        );
    };
    if !md.is_file() {
        return error_response(
            &ApiError::code(ErrorCode::NotFound, "not found".to_string()),
            &rid,
        );
    }
    let ext = file
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let ct = match ext.as_str() {
        "json" => "application/json; charset=utf-8",
        "exe" => "application/vnd.microsoft.portable-executable",
        "zip" => "application/zip",
        "apk" => "application/vnd.android.package-archive",
        _ => "application/octet-stream",
    };
    let range_hdr = req_range(&req);
    serve_update_file(
        &range_hdr,
        &file,
        md.len(),
        ct,
        Some("private, max-age=86400"),
    )
    .await
}

// ---------------------------------------------------------------------------
// /system/update/rollback（updater.ts 的 list/current/activate/rollback + boot.ts writeBoot）
// ---------------------------------------------------------------------------

struct VerEntry {
    id: String,
    version: i64,
}

/// `versionId(n)`：`D` + 十进制补零到至少 3 位（n >= 1000 原样拉长，如 D10314）
fn version_id(n: i64) -> String {
    format!("D{n:03}")
}

fn updater_list(data_dir: &Path) -> Vec<VerEntry> {
    let vdir = data_dir.join("versions");
    let Ok(rd) = std::fs::read_dir(&vdir) else {
        return Vec::new();
    };
    let mut out: Vec<VerEntry> = Vec::new();
    for ent in rd.flatten() {
        let Ok(ft) = ent.file_type() else { continue };
        if !ft.is_dir() {
            continue;
        }
        let name = ent.file_name().to_string_lossy().to_string();
        if let Some(version) = parse_version_id(&name) {
            out.push(VerEntry { id: name, version });
        }
    }
    out.sort_by_key(|v| v.version);
    out
}

fn updater_current(data_dir: &Path) -> Option<VerEntry> {
    let ptr = read_json(&data_dir.join("versions").join("current.json"))?;
    let id = match ptr.get("id") {
        Some(v) if js_truthy(Some(v)) => js_string(Some(v)),
        _ => return None,
    };
    let version = parse_version_id(&id)?;
    Some(VerEntry { id, version })
}

fn write_pointer(data_dir: &Path, id: &str) -> std::io::Result<()> {
    let vdir = data_dir.join("versions");
    let _ = std::fs::create_dir_all(&vdir);
    let p = vdir.join("current.json");
    let tmp = vdir.join(format!("current.json.tmp-{}", std::process::id()));
    let body = json!({"id": id, "at": now_ms()}).to_string();
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, &p)
}

fn write_boot(data_dir: &Path, id: &str) {
    let file = data_dir.join("boot.json");
    let _ = std::fs::create_dir_all(data_dir);
    let tmp = PathBuf::from(format!("{}.tmp", file.to_string_lossy()));
    let state = json!({
        "id": id,
        "attempts": 0,
        "firstBootAt": now_ms(),
        "healthyAt": Value::Null,
    });
    let text = serde_json::to_string_pretty(&state).unwrap_or_else(|_| "{}".to_string());
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, &file);
    }
}

fn updater_rollback(data_dir: &Path) -> Result<String, String> {
    let no_prev = || "没有可回滚的历史版本".to_string();
    let cur = updater_current(data_dir);
    let all = updater_list(data_dir);
    if all.len() < 2 {
        return Err(no_prev());
    }
    let idx: i64 = match &cur {
        Some(c) => all
            .iter()
            .position(|v| v.id == c.id)
            .map(|i| i as i64)
            .unwrap_or(-1),
        None => all.len() as i64,
    };
    let prev = if idx > 0 {
        all.get((idx - 1) as usize)
    } else {
        all.last()
    };
    let Some(prev) = prev else {
        return Err(no_prev());
    };
    if let Some(c) = &cur
        && prev.id == c.id
    {
        return Err(no_prev());
    }
    let id = version_id(prev.version);
    let dir = data_dir.join("versions").join(&id);
    if !dir.exists() {
        return Err(format!("版本不存在: {id}"));
    }
    write_pointer(data_dir, &id).map_err(|e| e.to_string())?;
    Ok(id)
}

pub async fn update_rollback(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    match updater_rollback(&state.data_dir) {
        Ok(id) => {
            write_boot(&state.data_dir, &id);
            if let Ok(mut j) = job_cell().lock()
                && let Some(o) = j.as_object_mut()
            {
                o.insert("phase".to_string(), json!("ready"));
                o.insert("message".to_string(), json!(format!("已回滚到 {id}")));
                o.insert("hint".to_string(), json!("restart"));
                o.insert("updatedAt".to_string(), json!(now_ms()));
            }
            json_ok(json!({"ok": true, "id": id}))
        }
        Err(msg) => error_response(&ApiError::code(ErrorCode::BadRequest, msg), &rid),
    }
}

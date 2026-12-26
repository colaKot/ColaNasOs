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

// ---------------------------------------------------------------------------
// /system/update/offline（离线包导入：update.ts 路由 + service.importOffline +
// protocol.validateManifest/verify.ts 验签 + assemble.ts 组装/校验 + updater.writePointer + boot.writeBoot）
// ---------------------------------------------------------------------------

const UPDATE_PUBKEY_K2026A: &str = "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEA0r5+BWYdaGpXHT+rthOnTeWTiLxtOBha/WFIKVRjp3s=\n-----END PUBLIC KEY-----\n";

fn known_key_ids() -> [&'static str; 1] {
    ["k2026a"]
}

fn public_key_for(key_id: &str) -> Option<String> {
    let override_pem = std::env::var("COLANAS_UPDATE_PUBKEY").unwrap_or_default();
    let t = override_pem.trim();
    if !t.is_empty() {
        if t.contains("BEGIN PUBLIC KEY") {
            return Some(t.to_string());
        }
        if let Ok(text) = std::fs::read_to_string(t) {
            return Some(text);
        }
    }
    if key_id == "k2026a" {
        return Some(UPDATE_PUBKEY_K2026A.to_string());
    }
    None
}

/// JS `String(v)` 的常用子集（undefined/null/bool/number/string）
fn js_to_string(v: Option<&Value>) -> String {
    match v {
        None => "undefined".to_string(),
        Some(Value::Null) => "null".to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else {
                let f = n.as_f64().unwrap_or(0.0);
                if f.fract() == 0.0 && f.is_finite() && f.abs() < 1e15 {
                    format!("{}", f as i64)
                } else {
                    f.to_string()
                }
            }
        }
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|x| match x {
                Value::Null => String::new(),
                other => js_to_string(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_string(),
    }
}

fn verify_ed25519(data: &[u8], sig_b64: &str, pem: &str) -> bool {
    use base64::Engine as _;
    use ed25519_dalek::pkcs8::DecodePublicKey;
    use ed25519_dalek::{Signature, Verifier};
    let Ok(sig_bytes) = base64::engine::general_purpose::STANDARD.decode(sig_b64.trim()) else {
        return false;
    };
    let Ok(sig_arr) = <[u8; 64]>::try_from(sig_bytes.as_slice()) else {
        return false;
    };
    let Ok(vk) = ed25519_dalek::VerifyingKey::from_public_key_pem(pem) else {
        return false;
    };
    let sig = Signature::from_bytes(&sig_arr);
    vk.verify(data, &sig).is_ok()
}

fn verify_bytes(data: &[u8], signature_b64: &str, key_id: &str) -> Result<(), String> {
    let pem = public_key_for(key_id).ok_or_else(|| format!("未知签名密钥: {key_id}"))?;
    use base64::Engine as _;
    let sig_txt = signature_b64.trim();
    let sig_bytes = base64::engine::general_purpose::STANDARD
        .decode(sig_txt)
        .unwrap_or_default();
    if sig_bytes.is_empty() {
        return Err("清单签名为空".to_string());
    }
    if !verify_ed25519(data, sig_txt, &pem) {
        return Err("清单签名校验失败（内容被篡改或密钥不匹配）".to_string());
    }
    Ok(())
}

/// /^(\d+)\.(\d+)\.(\d+)$/（对 trim 后字符串）
fn semver_to_version(s: &str) -> Option<i64> {
    let t = s.trim();
    let parts: Vec<&str> = t.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let mut nums: [i64; 3] = [0; 3];
    for (i, p) in parts.iter().enumerate() {
        if p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        nums[i] = p.parse::<i64>().ok()?;
    }
    Some(nums[0] * 10_000 + nums[1] * 100 + nums[2])
}

fn validate_manifest(raw: &Value) -> Result<(), String> {
    let mut errors: Vec<String> = Vec::new();
    let Some(obj) = raw.as_object() else {
        return Err("清单不是对象".to_string());
    };
    let schema_ok = matches!(obj.get("schema"), Some(Value::Number(n)) if n.as_f64() == Some(1.0));
    if !schema_ok {
        errors.push(format!(
            "不支持的 schema: {}",
            js_to_string(obj.get("schema"))
        ));
    }
    if !js_truthy(obj.get("releasedAt")) {
        errors.push("缺 releasedAt".to_string());
    }
    if !js_truthy(obj.get("keyId")) {
        errors.push("缺 keyId".to_string());
    }
    let comps_val = obj.get("components").cloned().unwrap_or(Value::Null);
    let comps_val = if comps_val.is_null() {
        json!({})
    } else {
        comps_val
    };
    if !comps_val.is_object() {
        errors.push("缺 components".to_string());
    } else if let Some(comps) = comps_val.as_object() {
        for (id, c) in comps {
            let Some(co) = c.as_object() else {
                errors.push(format!("components.{id} 不是对象"));
                continue;
            };
            let semver = co.get("semver");
            let version = co.get("version");
            if !js_truthy(semver) && !matches!(version, Some(Value::Number(_))) {
                errors.push(format!("components.{id} 缺版本"));
            }
            if js_truthy(semver) {
                let sv = js_to_string(semver);
                if semver_to_version(&sv).is_none() {
                    errors.push(format!("components.{id}.semver 不合法: {sv}"));
                }
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(format!("清单结构不合法: {}", errors.join("; ")))
    }
}

fn parse_new_manifest(data: &[u8], sig: &str) -> Result<Value, String> {
    let parsed: Value =
        serde_json::from_slice(data).map_err(|_| "update.json 不可解析".to_string())?;
    let key_id = match parsed.get("keyId") {
        Some(v) if js_truthy(Some(v)) => js_to_string(Some(v)),
        _ => String::new(),
    };
    if key_id.is_empty() {
        return Err("update.json 缺 keyId（拒绝未签名清单）".to_string());
    }
    verify_bytes(data, sig, &key_id)?;
    validate_manifest(&parsed)?;
    Ok(parsed)
}

/// canonicalPayload(version, files)：`JSON.stringify({version, files: sorted})` 逐字节
fn canonical_payload(version: &Value, files: &Map<String, Value>) -> Vec<u8> {
    let mut keys: Vec<&String> = files.keys().collect();
    keys.sort();
    let mut s = String::from("{\"version\":");
    s.push_str(&version.to_string());
    s.push_str(",\"files\":{");
    for (i, k) in keys.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&serde_json::to_string(*k).unwrap_or_default());
        s.push(':');
        s.push_str(&serde_json::to_string(&files[*k]).unwrap_or_default());
    }
    s.push_str("}}");
    s.into_bytes()
}

fn verify_version_manifest(
    text: &[u8],
    sig: &str,
    key_id: &str,
) -> Result<(Value, Map<String, Value>), String> {
    let parsed: Value =
        serde_json::from_slice(text).map_err(|_| "manifest.json 不可解析".to_string())?;
    let version = parsed.get("version");
    let files = parsed.get("files");
    if !js_truthy(version) || !js_truthy(files) {
        return Err("manifest.json 缺 version/files".to_string());
    }
    let pem = public_key_for(key_id).ok_or_else(|| format!("未知签名密钥: {key_id}"))?;
    let files_obj = files
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let payload = canonical_payload(version.unwrap_or(&Value::Null), &files_obj);
    if !verify_ed25519(&payload, sig, &pem) {
        return Err("manifest.json 签名校验失败".to_string());
    }
    Ok((version.cloned().unwrap_or(Value::Null), files_obj))
}

fn js_basename(name: &str) -> String {
    std::path::Path::new(name)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default()
}

const WINDOWS_RESERVED: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

fn assert_safe_rel(rel: &str) -> Result<(), String> {
    let p = rel.replace('\\', "/");
    if p.is_empty() {
        return Err("空路径".to_string());
    }
    if p.starts_with('/') {
        return Err(format!("绝对路径不允许: {rel}"));
    }
    let b = p.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return Err(format!("盘符路径不允许: {rel}"));
    }
    if p.contains('\0') {
        return Err(format!("非法字符: {rel}"));
    }
    for seg in p.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(format!("非法路径段: {rel}"));
        }
        if seg.contains(':') {
            return Err(format!("非法路径段: {rel}"));
        }
        let base = seg.split('.').next().unwrap_or("").to_ascii_lowercase();
        let lower = seg.to_ascii_lowercase();
        let ext_ok = lower.ends_with('.')
            || lower.ends_with(".exe")
            || lower.ends_with(".dll")
            || lower.ends_with(".js")
            || lower.ends_with(".json")
            || lower.ends_with(".txt")
            || lower.ends_with(".bin");
        if WINDOWS_RESERVED.contains(&base.as_str()) && ext_ok {
            return Err(format!("Windows 保留名: {rel}"));
        }
    }
    Ok(())
}

fn normalize_rel(rel: &str) -> Result<String, String> {
    let mut p = rel.replace('\\', "/");
    while let Some(rest) = p.strip_prefix("./") {
        p = rest.to_string();
    }
    assert_safe_rel(&p)?;
    Ok(p)
}

fn assemble_version(
    target_dir: &Path,
    payload_dir: &Path,
    files: &Map<String, Value>,
    manifest_text: &[u8],
    manifest_sig: &str,
) -> Result<usize, String> {
    if target_dir.exists()
        && std::fs::read_dir(target_dir)
            .map(|mut it| it.next().is_some())
            .unwrap_or(false)
    {
        return Err(format!("目标目录非空: {}", target_dir.to_string_lossy()));
    }
    std::fs::create_dir_all(target_dir).map_err(|e| e.to_string())?;
    let mut rels: Vec<&String> = files.keys().collect();
    rels.sort();
    let mut missing: Vec<String> = Vec::new();
    for raw in &rels {
        let rel = normalize_rel(raw)?;
        let dest = target_dir.join(&rel);
        let in_payload = payload_dir.join(&rel);
        let is_file = std::fs::metadata(&in_payload)
            .map(|m| m.is_file())
            .unwrap_or(false);
        if is_file {
            if let Some(parent) = dest.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if dest.exists() {
                let _ = std::fs::remove_file(&dest);
            }
            std::fs::copy(&in_payload, &dest).map_err(|e| e.to_string())?;
        } else {
            missing.push(rel);
        }
    }
    if !missing.is_empty() {
        return Err(format!(
            "增量包缺 {} 个文件（例：{}）",
            missing.len(),
            missing
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    std::fs::write(target_dir.join("manifest.json"), manifest_text).map_err(|e| e.to_string())?;
    if !manifest_sig.is_empty() {
        std::fs::write(target_dir.join("manifest.json.sig"), manifest_sig)
            .map_err(|e| e.to_string())?;
    }
    Ok(rels.len())
}

fn verify_tree(dir: &Path, files: &Map<String, Value>) -> Vec<String> {
    let mut errors: Vec<String> = Vec::new();
    for (raw_rel, want) in files {
        let rel = raw_rel.replace('\\', "/");
        let abs = dir.join(&rel);
        match std::fs::metadata(&abs) {
            Err(_) => errors.push(format!("缺文件: {rel}")),
            Ok(md) if !md.is_file() => errors.push(format!("不是文件: {rel}")),
            Ok(_) => {
                if sha256_file(&abs) != js_to_string(Some(want)) {
                    errors.push(format!("摘要不符: {rel}"));
                }
            }
        }
    }
    errors
}

fn write_version_meta(dir: &Path, semver: &Value, version: &Value) {
    let vj = dir.join("version.json");
    if vj.exists() {
        return;
    }
    let mut obj = Map::new();
    if !semver.is_null() {
        obj.insert("semver".to_string(), semver.clone());
    }
    obj.insert("version".to_string(), version.clone());
    let vnum = version.as_f64().unwrap_or(0.0) as i64;
    obj.insert("buildNumber".to_string(), json!(vnum % 100));
    obj.insert("versionCode".to_string(), version.clone());
    write_json_atomic(&vj, &Value::Object(obj));
}

async fn snapshot_db(db: &colanas_db::Db, data_dir: &Path, target_id: &str) {
    let dir = data_dir.join("backup").join("db-snapshots");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let file = dir.join(format!("{target_id}-{}.db", now_ms()));
    let path_s = file.to_string_lossy().to_string();
    if db.vacuum_into(&path_s).await.is_err() {
        tracing::warn!("update: db snapshot failed");
    }
}

async fn import_offline(
    data_dir: &Path,
    name: &str,
    db: &colanas_db::Db,
) -> Result<String, String> {
    let base = js_basename(name);
    let dir = update_dir(data_dir).join("inbox").join(&base);
    let update_path = dir.join("update.json");
    let sig_path = dir.join("update.json.sig");
    if !update_path.exists() || !sig_path.exists() {
        return Err(format!("离线包不完整（缺 update.json / .sig）：{base}"));
    }
    let data = std::fs::read(&update_path).map_err(|e| e.to_string())?;
    let sig = std::fs::read_to_string(&sig_path).map_err(|e| e.to_string())?;
    let manifest = parse_new_manifest(&data, &sig)?;
    let server = manifest
        .get("components")
        .and_then(|c| c.get("server"))
        .filter(|v| js_truthy(Some(v)))
        .cloned();
    let Some(server) = server else {
        return Err("离线包里没有服务端组件".to_string());
    };
    let files_dir = dir.join("files");
    let mf_path = files_dir.join("manifest.json");
    let mf_sig_path = files_dir.join("manifest.json.sig");
    if !mf_path.exists() || !mf_sig_path.exists() {
        return Err("离线包里缺 files/manifest.json 或其签名".to_string());
    }
    let mf_text = std::fs::read(&mf_path).map_err(|e| e.to_string())?;
    let mf_sig_raw = std::fs::read_to_string(&mf_sig_path).map_err(|e| e.to_string())?;
    let mf_sig = mf_sig_raw.trim().to_string();
    let mut parsed: Option<(Value, Map<String, Value>)> = None;
    let mut last_err = String::new();
    for key_id in known_key_ids() {
        match verify_version_manifest(&mf_text, &mf_sig, key_id) {
            Ok(p) => {
                parsed = Some(p);
                break;
            }
            Err(e) => last_err = e,
        }
    }
    let Some((parsed_version, parsed_files)) = parsed else {
        return Err(format!("离线包清单验签失败: {last_err}"));
    };
    let server_version = server.get("version").cloned().unwrap_or(Value::Null);
    let same = match (&parsed_version, &server_version) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        _ => parsed_version == server_version,
    };
    if !same {
        return Err(format!(
            "离线包版本不一致：update.json={} manifest={}",
            js_to_string(Some(&server_version)),
            js_to_string(Some(&parsed_version))
        ));
    }
    let vnum = server_version
        .as_f64()
        .filter(|n| n.is_finite() && n.fract() == 0.0 && *n >= 1.0)
        .map(|n| n as i64)
        .ok_or_else(|| format!("非法版本号: {}", js_to_string(Some(&server_version))))?;
    let target_id = version_id(vnum);
    let versions = data_dir.join("versions");
    let staging = versions.join(format!(".staging-{target_id}"));
    let _ = std::fs::remove_dir_all(&staging);
    assemble_version(&staging, &files_dir, &parsed_files, &mf_text, &mf_sig)?;
    let errs = verify_tree(&staging, &parsed_files);
    if !errs.is_empty() {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!(
            "离线包校验失败: {}",
            errs.iter().take(3).cloned().collect::<Vec<_>>().join("; ")
        ));
    }
    let semver = server.get("semver").cloned().unwrap_or(Value::Null);
    write_version_meta(&staging, &semver, &server_version);
    let dest = versions.join(&target_id);
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::rename(&staging, &dest).map_err(|e| e.to_string())?;
    // beforeActivate：切指针前做一次 DB 快照（失败不拦更新，对齐 TS 的尽力快照）
    snapshot_db(db, data_dir, &target_id).await;
    write_pointer(data_dir, &target_id).map_err(|e| e.to_string())?;
    write_boot(data_dir, &target_id);
    Ok(target_id)
}

pub async fn update_offline(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let raw_name = match body.get("name") {
        Some(v) if js_truthy(Some(v)) => js_to_string(Some(v)),
        _ => String::new(),
    };
    let name = js_basename(&raw_name);
    if name.is_empty() {
        return error_response(
            &ApiError::code(ErrorCode::BadRequest, "缺离线包名".to_string()),
            &rid,
        );
    }
    let dir = update_dir(&state.data_dir).join("inbox").join(&name);
    if !dir.join("update.json").exists() {
        return error_response(
            &ApiError::not_found(format!("离线包不存在或不是有效目录: {name}")).with_status(400),
            &rid,
        );
    }
    match import_offline(&state.data_dir, &name, &state.db).await {
        Ok(id) => json_ok(json!({"ok": true, "id": id})),
        Err(msg) => error_response(&ApiError::code(ErrorCode::BadRequest, msg), &rid),
    }
}

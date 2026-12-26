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
use colanas_core::auth::has_scope;
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::{js_number, js_string};
use colanas_http::query::parse_query;
use colanas_http::response::{empty_response, error_response, json_ok};
use colanas_http::state::{AuthUser, KernelState};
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

#[derive(Clone)]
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

struct ApkCand {
    file: PathBuf,
    name: String,
    size: i64,
    sha256: String,
    meta: Value,
}

/// 目录里最新的 .apk（按 mtime，必须为普通文件），附 meta（`<apk>.json` 或目录 `local-update.json`）
fn apk_candidate_full(data_dir: &Path, kind: u8) -> Option<ApkCand> {
    let dir = local_apk_dir(data_dir, kind);
    let rd = std::fs::read_dir(&dir).ok()?;
    let mut best: Option<(PathBuf, String, i64, std::time::SystemTime)> = None;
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
        if best.as_ref().map(|(_, _, _, t)| mtime > *t).unwrap_or(true) {
            best = Some((file, name, md.len() as i64, mtime));
        }
    }
    let (file, name, size, _) = best?;
    let sha256 = sha256_file(&file);
    let meta = read_json_file(&PathBuf::from(format!("{}.json", file.to_string_lossy())))
        .or_else(|| read_json_file(&dir.join("local-update.json")))
        .unwrap_or_else(|| json!({}));
    Some(ApkCand {
        file,
        name,
        size,
        sha256,
        meta,
    })
}

/// 目录里最新的 .apk（按 mtime，必须为普通文件）
fn apk_candidate(data_dir: &Path, kind: u8) -> Option<PathBuf> {
    apk_candidate_full(data_dir, kind).map(|c| c.file)
}

fn read_json_file(file: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(file).ok()?;
    serde_json::from_str(&text).ok()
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

// ---------------------------------------------------------------------------
// /system/update/check（清单拉取/验签/缓存 + checkServer + checkClient + localClientCheck）
// ---------------------------------------------------------------------------

use std::io::Read as _;

struct SvcState {
    last_failure_at: i64,
    last_failure: String,
    #[allow(dead_code)]
    last_checked_at: i64,
}

static SVC: OnceLock<Mutex<SvcState>> = OnceLock::new();

fn svc_cell() -> &'static Mutex<SvcState> {
    SVC.get_or_init(|| {
        Mutex::new(SvcState {
            last_failure_at: 0,
            last_failure: String::new(),
            last_checked_at: 0,
        })
    })
}

const FAILURE_TTL_MS: i64 = 5 * 60 * 1000;
const MANIFEST_MAX_AGE_MS: i64 = 6 * 60 * 60 * 1000;

fn cmp_semver(a: &str, b: &str) -> i32 {
    fn parts(s: &str) -> Vec<f64> {
        s.split('.')
            .take(3)
            .map(|p| match p.trim().parse::<f64>() {
                Ok(n) if n.is_finite() => n,
                _ => 0.0,
            })
            .collect()
    }
    let pa = parts(a);
    let pb = parts(b);
    for i in 0..3 {
        let x = pa.get(i).copied().unwrap_or(0.0);
        let y = pb.get(i).copied().unwrap_or(0.0);
        if x - y != 0.0 {
            return if x > y { 1 } else { -1 };
        }
    }
    0
}

fn mtime_ms(path: &Path) -> Option<i64> {
    let md = std::fs::metadata(path).ok()?;
    let t = md.modified().ok()?;
    t.duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as i64)
}

/// 按通道换清单地址：pre 通道把 `update.json`（后面是结尾/`?`/`&`/`#`）换成 `update-pre.json`
fn manifest_urls_for_channel(urls: &[String], channel: &str) -> Vec<String> {
    if channel != "pre" {
        return urls.to_vec();
    }
    urls.iter()
        .map(|u| {
            let needle = "update.json";
            let mut search = 0usize;
            while let Some(rel) = u[search..].find(needle) {
                let idx = search + rel;
                let after = &u[idx + needle.len()..];
                let ok = after.is_empty()
                    || after.starts_with('?')
                    || after.starts_with('&')
                    || after.starts_with('#');
                if ok {
                    return format!("{}update-pre.json{}", &u[..idx], after);
                }
                search = idx + needle.len();
            }
            u.clone()
        })
        .collect()
}

fn sig_spec_of(spec: &str) -> String {
    match spec.find(".json") {
        Some(i) => format!("{}.sig.json{}", &spec[..i + 5], &spec[i + 5..]),
        None => format!("{spec}.sig.json"),
    }
}

fn legacy_sig_spec_of(sig_spec: &str) -> String {
    if let Some(idx) = sig_spec.find(".sig.json") {
        let after = &sig_spec[idx + 9..];
        if after.is_empty() || after.starts_with('?') {
            return format!("{}.sig{}", &sig_spec[..idx], after);
        }
    }
    sig_spec.to_string()
}

fn parse_signature(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() {
        return String::new();
    }
    if t.starts_with('{') {
        return match serde_json::from_str::<Value>(t).ok().and_then(|v| {
            v.get("sig")
                .filter(|s| js_truthy(Some(s)))
                .map(|s| js_to_string(Some(s)))
        }) {
            Some(s) => s.trim().to_string(),
            None => String::new(),
        };
    }
    t.to_string()
}

fn fetch_text_single(url: &str) -> Result<String, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(8))
        .timeout(std::time::Duration::from_secs(20))
        .build();
    let resp = agent
        .get(url)
        .call()
        .map_err(|_| "全部更新源失败".to_string())?;
    let mut buf: Vec<u8> = Vec::new();
    let mut reader = resp.into_reader().take(1024 * 1024 + 1);
    reader
        .read_to_end(&mut buf)
        .map_err(|_| "全部更新源失败".to_string())?;
    if buf.len() > 1024 * 1024 {
        return Err("全部更新源失败".to_string());
    }
    Ok(String::from_utf8_lossy(&buf).to_string())
}

fn fetch_repo_text(spec: &str) -> Result<String, String> {
    if let Some(at) = spec.find("@@") {
        let root = spec[..at].trim_end_matches('/');
        let path = spec[at + 2..].trim_start_matches('/');
        let url = format!("{root}/{path}");
        let text = fetch_text_single(&url)?;
        let body: Value =
            serde_json::from_str(&text).map_err(|_| "contents API 返回的不是 JSON".to_string())?;
        let enc = js_to_string(body.get("encoding"));
        let content = body.get("content").and_then(Value::as_str).unwrap_or("");
        if enc != "base64" || content.is_empty() {
            return Err("contents API 返回格式不符（缺 content）".to_string());
        }
        use base64::Engine as _;
        let cleaned: String = content.chars().filter(|c| !c.is_whitespace()).collect();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&cleaned)
            .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(&cleaned))
            .unwrap_or_default();
        return Ok(String::from_utf8_lossy(&bytes).to_string());
    }
    fetch_text_single(spec)
}

fn fetch_manifest_signature(spec: &str) -> Result<String, String> {
    let sig_spec = sig_spec_of(spec);
    let mut errors: Vec<String> = Vec::new();
    match fetch_repo_text(&sig_spec) {
        Ok(raw) => {
            let sig = parse_signature(&raw);
            if !sig.is_empty() {
                return Ok(sig);
            }
            errors.push(".sig.json 里没有 sig 字段".to_string());
        }
        Err(e) => errors.push(format!(".sig.json: {e}")),
    }
    let legacy = legacy_sig_spec_of(&sig_spec);
    match fetch_repo_text(&legacy) {
        Ok(raw) => {
            let sig = parse_signature(&raw);
            if !sig.is_empty() {
                return Ok(sig);
            }
            errors.push(".sig 内容为空".to_string());
        }
        Err(e) => errors.push(format!(".sig: {e}")),
    }
    Err(format!("取清单签名失败（{}）", errors.join("；")))
}

fn load_manifest(data_dir: &Path, force: bool) -> Result<Value, String> {
    let channel = settings_of(data_dir).channel;
    match load_manifest_once(data_dir, force, &channel) {
        Ok(m) => Ok(m),
        Err(e) => {
            if channel != "pre" {
                return Err(e);
            }
            if let Ok(mut st) = svc_cell().lock() {
                st.last_failure_at = 0;
                st.last_failure.clear();
            }
            load_manifest_once(data_dir, true, "stable")
        }
    }
}

fn load_manifest_once(data_dir: &Path, force: bool, channel: &str) -> Result<Value, String> {
    let cache_dir = update_dir(data_dir).join("cache");
    let name = if channel == "pre" {
        "update-pre"
    } else {
        "update"
    };
    let json_path = cache_dir.join(format!("{name}.json"));
    let sig_path = cache_dir.join(format!("{name}.json.sig"));
    // 刚失败过：直接抛同一个错误（force 才算「我再试一次」）
    if !force
        && let Ok(st) = svc_cell().lock()
        && st.last_failure_at > 0
        && now_ms() - st.last_failure_at < FAILURE_TTL_MS
    {
        let msg = if st.last_failure.is_empty() {
            "拉取更新清单失败".to_string()
        } else {
            st.last_failure.clone()
        };
        return Err(msg);
    }
    let fresh = !force
        && json_path.exists()
        && sig_path.exists()
        && mtime_ms(&json_path)
            .map(|m| now_ms() - m < MANIFEST_MAX_AGE_MS)
            .unwrap_or(false);
    if fresh
        && let (Ok(data), Ok(sig)) = (
            std::fs::read(&json_path),
            std::fs::read_to_string(&sig_path),
        )
        && let Ok(m) = parse_new_manifest(&data, &sig)
    {
        return Ok(m);
    }
    let urls = manifest_urls_for_channel(&settings_of(data_dir).manifest_urls, channel);
    let mut errors: Vec<String> = Vec::new();
    for base in &urls {
        let attempt: Result<(Vec<u8>, String, Value), (bool, String)> = (|| {
            let raw = fetch_repo_text(base).map_err(|e| (false, e))?;
            let sig_text = fetch_manifest_signature(base).map_err(|e| (false, e))?;
            let data = raw.into_bytes();
            match parse_new_manifest(&data, &sig_text) {
                Ok(m) => Ok((data, sig_text, m)),
                Err(e) => Err((true, e)),
            }
        })();
        match attempt {
            Ok((data, sig_text, manifest)) => {
                let _ = std::fs::create_dir_all(&cache_dir);
                let _ = std::fs::write(&json_path, &data);
                let _ = std::fs::write(&sig_path, &sig_text);
                if let Ok(mut st) = svc_cell().lock() {
                    st.last_checked_at = now_ms();
                    st.last_failure_at = 0;
                    st.last_failure.clear();
                }
                return Ok(manifest);
            }
            Err((is_verify, msg)) => {
                errors.push(format!("{base}: {msg}"));
                if is_verify {
                    break;
                }
            }
        }
    }
    let first = errors
        .first()
        .cloned()
        .unwrap_or_else(|| "无可用源".to_string());
    let last_failure = format!("拉取更新清单失败（{first}）");
    if let Ok(mut st) = svc_cell().lock() {
        st.last_failure_at = now_ms();
        st.last_failure = last_failure.clone();
    }
    Err(last_failure)
}

fn count_versions(data_dir: &Path) -> usize {
    let Ok(rd) = std::fs::read_dir(data_dir.join("versions")) else {
        return 0;
    };
    rd.flatten()
        .filter(|ent| {
            ent.file_type().map(|t| t.is_dir()).unwrap_or(false)
                && parse_version_id(&ent.file_name().to_string_lossy()).is_some()
        })
        .count()
}

fn resolve_package_version_semver() -> String {
    let from_env = std::env::var("COLANAS_APP_VERSION").unwrap_or_default();
    let t = from_env.trim();
    if semver_to_version(t).is_some() && t.split('.').count() == 3 && t.matches('.').count() == 2 {
        return t.to_string();
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for rel in [
            "../version.json",
            "../package.json",
            "../../package.json",
            "../../../package.json",
        ] {
            if let Some(v) = read_json(&dir.join(rel))
                && let Some(ver) = v.get("version").map(|x| js_to_string(Some(x)))
            {
                let t = ver.trim();
                if t.split('.').count() == 3 && semver_to_version(t).is_some() {
                    return t.to_string();
                }
            }
        }
    }
    "0.0.0".to_string()
}

#[derive(Clone)]
struct CheckServerOut {
    cur: CurrentVersion,
    has_update: bool,
    latest_id: Option<String>,
    latest_version: Option<i64>,
    latest_semver: String,
    released_at: String,
    notes: Value,
    mode: String,
    delta_bytes: i64,
    delta_available: bool,
    full_bytes: i64,
    needs_reshell: bool,
    min_shell: String,
}

fn view_num(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(_)) => {
            let n = js_number(v);
            if n.is_finite() { n } else { 0.0 }
        }
        Some(Value::String(s)) if !s.is_empty() => {
            let n = js_number(Some(&Value::String(s.clone())));
            if n.is_finite() { n } else { 0.0 }
        }
        _ => 0.0,
    }
}

fn check_server(data_dir: &Path, force: bool) -> Result<CheckServerOut, String> {
    let cur = current_version(data_dir);
    let manifest = load_manifest(data_dir, force)?;
    let none_out = |min_shell: String| CheckServerOut {
        cur: cur.clone(),
        has_update: false,
        latest_id: None,
        latest_version: None,
        latest_semver: String::new(),
        released_at: String::new(),
        notes: json!({}),
        mode: "none".to_string(),
        delta_bytes: 0,
        delta_available: false,
        full_bytes: 0,
        needs_reshell: false,
        min_shell,
    };
    let min_shell_raw = manifest.get("minShell").cloned().unwrap_or(Value::Null);
    let min_shell_str = if js_truthy(Some(&min_shell_raw)) {
        js_to_string(Some(&min_shell_raw))
    } else {
        String::new()
    };
    let server = match manifest
        .get("components")
        .and_then(|c| c.get("server"))
        .filter(|v| js_truthy(Some(v)))
    {
        Some(s) => s.clone(),
        None => return Ok(none_out(String::new())),
    };
    let server_semver = match server.get("semver") {
        Some(v) if js_truthy(Some(v)) => js_to_string(Some(v)),
        _ => String::new(),
    };
    let raw_version = server.get("version").cloned().unwrap_or(Value::Null);
    let mut latest_version = view_num(Some(&raw_version));
    if latest_version == 0.0 {
        latest_version = match semver_to_version(&server_semver) {
            Some(n) => n as f64,
            None => 0.0,
        };
    }
    if latest_version < 1.0 {
        return Ok(none_out(min_shell_str));
    }
    let latest_version_i = latest_version as i64;
    let newer = cmp_semver(&server_semver, &cur.semver) > 0
        && (cur.version.is_none() || latest_version_i > cur.version.unwrap_or(0));
    let delta = server.get("delta").filter(|v| js_truthy(Some(v)));
    let delta_from_has = delta
        .and_then(|d| d.get("from").and_then(Value::as_array))
        .map(|arr| arr.iter().any(|x| js_to_string(Some(x)) == cur.semver))
        .unwrap_or(false);
    let can_delta = newer && cur.dir.is_some() && delta.is_some() && delta_from_has && cur.managed;
    let full = server.get("full").filter(|v| js_truthy(Some(v)));
    let mode_raw = if !newer {
        "none"
    } else if can_delta {
        "delta"
    } else if full.is_some() {
        "full"
    } else {
        "none"
    };
    let shell_version = std::env::var("COLANAS_SHELL_VERSION").unwrap_or_default();
    let shell_version = shell_version.trim();
    let needs_reshell = !min_shell_str.is_empty()
        && !shell_version.is_empty()
        && cmp_semver(&min_shell_str, shell_version) > 0;
    let mut delta_bytes = 0i64;
    if can_delta && let Some(d) = delta {
        if let Some(files) = d.get("files").and_then(Value::as_array) {
            for f in files {
                let size = f
                    .get("br")
                    .and_then(|b| b.get("size"))
                    .filter(|v| !v.is_null())
                    .cloned();
                let n = match size {
                    Some(v) => view_num(Some(&v)),
                    None => view_num(f.get("size")),
                };
                delta_bytes += n as i64;
            }
        }
        if let Some(bundles) = d.get("bundles").and_then(Value::as_array) {
            for b in bundles {
                delta_bytes += view_num(b.get("size")) as i64;
            }
        }
    }
    let full_bytes = match full {
        Some(f) => view_num(f.get("size")) as i64,
        None => 0,
    };
    let mut notes = manifest.get("notes").cloned().unwrap_or(json!({}));
    if notes.is_null() {
        notes = json!({});
    }
    Ok(CheckServerOut {
        cur,
        has_update: newer,
        latest_id: Some(version_id(latest_version_i)),
        latest_version: Some(latest_version_i),
        latest_semver: server_semver,
        released_at: js_to_string(manifest.get("releasedAt")),
        notes,
        mode: if needs_reshell {
            "full".to_string()
        } else {
            mode_raw.to_string()
        },
        delta_bytes,
        delta_available: can_delta,
        full_bytes,
        needs_reshell,
        min_shell: min_shell_str,
    })
}

struct AssetOut {
    kind: String,
    size: i64,
    sha256: String,
    urls: Vec<String>,
}

struct ClientCheckOut {
    component: String,
    has_update: bool,
    latest_semver: String,
    latest_version_code: i64,
    assets: Vec<AssetOut>,
}

const URI_COMPONENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

fn encode_uri_component(s: &str) -> String {
    percent_encoding::utf8_percent_encode(s, URI_COMPONENT).to_string()
}

fn find_semver_in_name(name: &str) -> String {
    let b = name.as_bytes();
    let mut i = 0usize;
    while i + 5 <= b.len() {
        if b[i].is_ascii_digit() {
            let mut j = i;
            let mut dots = 0;
            while j < b.len() && (b[j].is_ascii_digit() || b[j] == b'.') {
                if b[j] == b'.' {
                    if dots < 2 && j + 1 < b.len() && b[j + 1].is_ascii_digit() {
                        dots += 1;
                    } else {
                        break;
                    }
                }
                j += 1;
            }
            if dots == 2 {
                return name[i..j].to_string();
            }
        }
        i += 1;
    }
    String::new()
}

fn regex_three_part(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

fn local_apk_is_newer(cand: &ApkCand, current_semver: &str, current_version_code: i64) -> bool {
    let vc = view_num(cand.meta.get("versionCode"));
    if vc > 0.0 && current_version_code > 0 {
        return vc > current_version_code as f64;
    }
    let meta_sem: String = match cand.meta.get("semver") {
        Some(v) if js_truthy(Some(v)) => js_to_string(Some(v)),
        _ => String::new(),
    };
    let from_name = find_semver_in_name(&cand.name);
    let mut sv = if !meta_sem.is_empty() {
        meta_sem
    } else {
        from_name
    };
    sv = sv.trim().to_string();
    if regex_three_part(&sv) && regex_three_part(current_semver.trim()) {
        return cmp_semver(&sv, current_semver.trim()) > 0;
    }
    true
}

fn build_local_client_check(
    component: &str,
    data_dir: &Path,
    lan_base: &str,
    current_semver: &str,
    current_version_code: i64,
    build: Option<&str>,
) -> Option<ClientCheckOut> {
    if component != "client_android" {
        return None;
    }
    let phone = apk_candidate_full(data_dir, 0);
    let tv = apk_candidate_full(data_dir, 1);
    let photo = apk_candidate_full(data_dir, 2);
    if phone.is_none() && tv.is_none() && photo.is_none() {
        return None;
    }
    match build {
        Some("photo") if photo.is_none() => return None,
        Some("tv") if tv.is_none() => return None,
        Some("phone") if phone.is_none() => return None,
        _ => {}
    }
    let base = lan_base.trim_end_matches('/').to_string();
    if base.is_empty() {
        return None;
    }
    let cur_semver = current_semver.trim().to_string();
    let picked: Vec<(ApkCand, &'static str)> = match build {
        Some("tv") => tv.map(|c| vec![(c, "apk_tv")]).unwrap_or_default(),
        Some("photo") => photo.map(|c| vec![(c, "apk_photo")]).unwrap_or_default(),
        Some("phone") => phone.map(|c| vec![(c, "apk")]).unwrap_or_default(),
        _ => {
            let mut v: Vec<(ApkCand, &'static str)> = Vec::new();
            if let Some(c) = phone {
                v.push((c, "apk"));
            }
            if let Some(c) = tv {
                v.push((c, "apk_tv"));
            }
            if let Some(c) = photo {
                v.push((c, "apk_photo"));
            }
            v
        }
    };
    if picked.is_empty() {
        return Some(ClientCheckOut {
            component: component.to_string(),
            has_update: false,
            latest_semver: String::new(),
            latest_version_code: 0,
            assets: Vec::new(),
        });
    }
    let fresh: Vec<(ApkCand, &'static str)> = picked
        .into_iter()
        .filter(|(c, _)| local_apk_is_newer(c, &cur_semver, current_version_code))
        .collect();
    if fresh.is_empty() {
        return None;
    }
    let main = &fresh[0].0;
    let from_name = find_semver_in_name(&main.name);
    let meta_sem = match main.meta.get("semver") {
        Some(v) if js_truthy(Some(v)) => js_to_string(Some(v)),
        _ => String::new(),
    };
    let semver_raw = if !meta_sem.is_empty() {
        meta_sem
    } else if !from_name.is_empty() {
        from_name
    } else {
        "local".to_string()
    };
    let semver = {
        let t = semver_raw.trim().to_string();
        if t.is_empty() { "local".to_string() } else { t }
    };
    let version_code = view_num(main.meta.get("versionCode")) as i64;
    let notes_raw = match main.meta.get("notes") {
        Some(v) if js_truthy(Some(v)) => js_to_string(Some(v)),
        _ => String::new(),
    };
    let _notes = {
        let t = notes_raw.trim().to_string();
        if t.is_empty() {
            format!("本地调试包：{}", main.name)
        } else {
            t
        }
    };
    let assets: Vec<AssetOut> = fresh
        .iter()
        .map(|(c, kind)| AssetOut {
            kind: (*kind).to_string(),
            size: c.size,
            sha256: c.sha256.clone(),
            urls: vec![format!(
                "{base}/api/v1/system/update/local-apk/{}/{}",
                c.sha256,
                encode_uri_component(&c.name)
            )],
        })
        .collect();
    Some(ClientCheckOut {
        component: component.to_string(),
        has_update: true,
        latest_semver: semver,
        latest_version_code: version_code,
        assets,
    })
}

fn has_local_apk(data_dir: &Path, build: Option<&str>) -> bool {
    let kinds: &[u8] = match build {
        Some("photo") => &[2],
        Some("tv") => &[1],
        Some("phone") => &[0],
        _ => &[0, 1, 2],
    };
    for k in kinds {
        if let Ok(rd) = std::fs::read_dir(local_apk_dir(data_dir, *k))
            && rd.flatten().any(|ent| {
                ent.file_name()
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .ends_with(".apk")
            })
        {
            return true;
        }
    }
    false
}

fn with_lan_urls(
    data_dir: &Path,
    ref_urls: &[String],
    sha256: &str,
    lan_base: &str,
) -> Vec<String> {
    let mut urls: Vec<String> = ref_urls.to_vec();
    if lan_base.is_empty() {
        return urls;
    }
    let Some(file) = cached_asset_path(data_dir, sha256) else {
        return urls;
    };
    let name = file
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let base = lan_base.trim_end_matches('/');
    urls.insert(
        0,
        format!(
            "{base}/api/v1/system/update/asset/{}/{}",
            sha256,
            encode_uri_component(&name)
        ),
    );
    urls
}

fn check_client(
    data_dir: &Path,
    component: &str,
    current_semver: Option<&str>,
    current_version_code: Option<i64>,
    lan_base: &str,
    force: bool,
    build: Option<&str>,
) -> Result<ClientCheckOut, String> {
    if let Some(local) = build_local_client_check(
        component,
        data_dir,
        lan_base,
        current_semver.unwrap_or(""),
        current_version_code.unwrap_or(0),
        build,
    ) {
        return Ok(local);
    }
    let manifest = load_manifest(data_dir, force)?;
    let c = match manifest
        .get("components")
        .and_then(|x| x.get(component))
        .filter(|v| js_truthy(Some(v)))
        .and_then(|v| v.as_object())
    {
        Some(c) => c,
        None => {
            return Ok(ClientCheckOut {
                component: component.to_string(),
                has_update: false,
                latest_semver: String::new(),
                latest_version_code: 0,
                assets: Vec::new(),
            });
        }
    };
    let c_semver = match c.get("semver") {
        Some(v) if js_truthy(Some(v)) => js_to_string(Some(v)),
        _ => String::new(),
    };
    let cur_semver = current_semver.unwrap_or("");
    let newer_semver = if cur_semver.is_empty() {
        true
    } else {
        cmp_semver(&c_semver, cur_semver) > 0
    };
    let newer_code = match (current_version_code, c.get("versionCode")) {
        (Some(cc), Some(Value::Number(_))) => view_num(c.get("versionCode")) > cc as f64,
        _ => true,
    };
    let want_kind: &str = if component != "client_android" {
        ""
    } else {
        match build {
            Some("tv") => "apk_tv",
            Some("photo") => "apk_photo",
            Some("phone") => "apk",
            _ => "",
        }
    };
    let mut assets: Vec<AssetOut> = Vec::new();
    if let Some(assets_obj) = c.get("assets").and_then(Value::as_object) {
        for (kind, refv) in assets_obj {
            if !want_kind.is_empty() && kind != want_kind {
                continue;
            }
            let Some(refo) = refv.as_object() else {
                continue;
            };
            let size = view_num(refo.get("size")) as i64;
            let sha256 = match refo.get("sha256") {
                Some(v) if js_truthy(Some(v)) => js_to_string(Some(v)),
                _ => String::new(),
            };
            let ref_urls: Vec<String> = refo
                .get("urls")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().map(|u| js_to_string(Some(u))).collect())
                .unwrap_or_default();
            let urls = with_lan_urls(data_dir, &ref_urls, &sha256, lan_base);
            assets.push(AssetOut {
                kind: kind.clone(),
                size,
                sha256,
                urls,
            });
        }
    }
    let has_own_apk = want_kind.is_empty() || assets.iter().any(|a| a.kind == want_kind);
    let has_update = if component == "client_android" {
        (newer_code || newer_semver) && has_own_apk
    } else {
        newer_semver
    };
    let latest_version_code = view_num(c.get("versionCode")) as i64;
    Ok(ClientCheckOut {
        component: component.to_string(),
        has_update,
        latest_semver: c_semver,
        latest_version_code,
        assets: if has_own_apk { assets } else { Vec::new() },
    })
}

#[allow(clippy::too_many_arguments)]
fn build_check_payload(
    data_dir: &Path,
    component: Option<&str>,
    current: Option<&str>,
    current_code: Option<i64>,
    build: Option<&str>,
    can_see_system: bool,
    force: bool,
    lan_base: &str,
) -> Value {
    let is_client = matches!(component, Some("client_pc") | Some("client_android"));
    let use_local_apk = component == Some("client_android") && has_local_apk(data_dir, build);
    let mut server_out: Option<CheckServerOut> = None;
    let mut failure = String::new();
    if can_see_system && !use_local_apk {
        match check_server(data_dir, force) {
            Ok(s) => server_out = Some(s),
            Err(e) => failure = e,
        }
    }
    let cur = match &server_out {
        Some(s) => s.cur.clone(),
        None => current_version(data_dir),
    };
    let cur_semver = if !cur.semver.is_empty() {
        cur.semver.clone()
    } else {
        resolve_package_version_semver()
    };
    let mut payload = json!({
        "currentId": cur.id,
        "currentVersion": cur.version,
        "latestId": server_out.as_ref().and_then(|s| s.latest_id.clone()),
        "latestVersion": server_out.as_ref().and_then(|s| s.latest_version),
        "hasUpdate": server_out.as_ref().map(|s| s.has_update).unwrap_or(false),
        "versions": count_versions(data_dir),
        "currentSemver": cur_semver,
        "latestSemver": server_out.as_ref().map(|s| s.latest_semver.clone()).unwrap_or_default(),
        "releasedAt": server_out.as_ref().map(|s| s.released_at.clone()).unwrap_or_default(),
        "notes": server_out.as_ref().map(|s| s.notes.clone()).unwrap_or_else(|| json!({})),
        "mode": server_out.as_ref().map(|s| s.mode.clone()).unwrap_or_else(|| "none".to_string()),
        "deltaBytes": server_out.as_ref().map(|s| s.delta_bytes).unwrap_or(0),
        "deltaAvailable": server_out.as_ref().map(|s| s.delta_available).unwrap_or(false),
        "fullBytes": server_out.as_ref().map(|s| s.full_bytes).unwrap_or(0),
        "needsReshell": server_out.as_ref().map(|s| s.needs_reshell).unwrap_or(false),
        "managed": cur.managed,
        "minShell": server_out.as_ref().map(|s| s.min_shell.clone()).unwrap_or_default(),
        "cached": if server_out.is_some() { !force } else { false },
        "checkedAt": now_ms(),
        "error": failure,
    });
    if is_client {
        let comp = component.unwrap_or("");
        match check_client(
            data_dir,
            comp,
            current,
            current_code,
            lan_base,
            force,
            build,
        ) {
            Ok(cl) => {
                if cl.has_update {
                    // TS: if (!useLocalApk) void svc.prefetchClientAsset(component)（后台预热缓存，Rust 侧暂未实现）
                    let _ = use_local_apk;
                    if let Some(o) = payload.as_object_mut() {
                        o.insert("error".to_string(), json!(""));
                    }
                }
                let assets: Vec<Value> = cl
                    .assets
                    .iter()
                    .map(|a| {
                        json!({
                            "kind": a.kind,
                            "size": a.size,
                            "sha256": a.sha256,
                            "urls": a.urls,
                        })
                    })
                    .collect();
                if let Some(o) = payload.as_object_mut() {
                    o.insert(
                        "client".to_string(),
                        json!({
                            "component": cl.component,
                            "hasUpdate": cl.has_update,
                            "latestSemver": cl.latest_semver,
                            "latestVersionCode": cl.latest_version_code,
                            "assets": assets,
                        }),
                    );
                }
            }
            Err(msg) => {
                let empty = payload
                    .get("error")
                    .and_then(Value::as_str)
                    .map(|s| s.is_empty())
                    .unwrap_or(true);
                if empty && let Some(o) = payload.as_object_mut() {
                    o.insert("error".to_string(), json!(msg));
                }
            }
        }
    }
    payload
}

pub async fn update_check(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let q_str = |key: &str| -> Option<String> {
        match q.get(key) {
            Some(Value::String(s)) => Some(s.clone()),
            _ => None,
        }
    };
    let component = q_str("component");
    let is_client = matches!(
        component.as_deref(),
        Some("client_pc") | Some("client_android")
    );
    let can_see_system = req
        .extensions()
        .get::<AuthUser>()
        .map(|u| has_scope(&u.0, "system:read"))
        .unwrap_or(false);
    if !is_client && !can_see_system {
        let err = ApiError::forbidden("需要 system:read")
            .with_extra("required", json!("system:read"))
            .with_extra("details", json!({"required": "system:read"}));
        return error_response(&err, &rid);
    }
    let force = can_see_system && q_str("force").as_deref() == Some("1");
    let build = q_str("build").filter(|b| matches!(b.as_str(), "tv" | "photo" | "phone"));
    let current = q_str("current");
    let current_code: Option<i64> = q.get("currentCode").and_then(|v| {
        let n = js_number(Some(v));
        if n.is_finite() { Some(n as i64) } else { None }
    });
    let lan_base = {
        let host = req
            .headers()
            .get(axum::http::header::HOST)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        if host.is_empty() {
            String::new()
        } else {
            let proto = req
                .headers()
                .get("x-forwarded-proto")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("http")
                .to_string();
            format!("{proto}://{host}")
        }
    };
    let data_dir = state.data_dir.clone();
    let out = tokio::task::spawn_blocking(move || {
        build_check_payload(
            &data_dir,
            component.as_deref(),
            current.as_deref(),
            current_code,
            build.as_deref(),
            can_see_system,
            force,
            &lan_base,
        )
    })
    .await
    .unwrap_or_else(|_| json!({}));
    json_ok(out)
}

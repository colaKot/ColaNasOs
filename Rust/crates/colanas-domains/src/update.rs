//! update 域（对照 TS `src/modules/system/update.ts` 与 `kernel/update/service.ts`）：
//! status/cancel/config/cache/restart/check/install/rollback/offline、资产与本地更新源、
//! 6 小时 autoCheck 定时检查及离线包/安装包处理均已迁入。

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
        .map(|d| {
            d.join("electron").join("kernel-host.js").exists()
                || d.join("kernel").join("colanas-server.exe").exists()
                || d.join("resources")
                    .join("rust")
                    .join("colanas-server.exe")
                    .exists()
                || d.join("colanas-server.exe").exists()
        })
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
    if std::sync::atomic::AtomicBool::load(&INSTALL_BUSY, std::sync::atomic::Ordering::SeqCst) {
        INSTALL_CANCEL.store(true, std::sync::atomic::Ordering::SeqCst);
        job_set(json!({"phase": "cancelled", "message": "已取消", "hint": ""}));
    }
    json_ok(json!({"job": job_json()}))
}

pub async fn update_config_get(State(state): State<Arc<KernelState>>) -> Response {
    let dir = state.data_dir.clone();
    let value = tokio::task::spawn_blocking(move || config_response(&dir))
        .await
        .unwrap_or_else(|_| json!({}));
    json_ok(value)
}

pub async fn update_config_put(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let _rid = request_id_of(&req);
    let body = body_json(&req);
    let dir = state.data_dir.clone();
    let value = tokio::task::spawn_blocking(move || {
        let _saved = save_settings(&dir, &body);
        config_response(&dir)
    })
    .await
    .unwrap_or_else(|_| json!({}));
    json_ok(value)
}

/// 对齐 TS `registerSystemUpdate` 的 6 小时自动检查定时器：仅在 `autoCheck` 打开时
/// 刷新服务端更新清单缓存（不下载、不安装）；默认关闭，首次触发在 6 小时后。
pub(crate) fn schedule_auto_check(state: &Arc<KernelState>) {
    static STARTED: OnceLock<()> = OnceLock::new();
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    if STARTED.set(()).is_err() {
        return;
    }
    let st = state.clone();
    handle.spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(6 * 60 * 60)).await;
            if !settings_of(&st.data_dir).auto_check {
                continue;
            }
            let dd = st.data_dir.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = check_server(&dd, true);
            })
            .await;
        }
    });
}

pub async fn update_cache_clear(State(state): State<Arc<KernelState>>) -> Response {
    let dir = state.data_dir.clone();
    let (bytes, files) = tokio::task::spawn_blocking(move || clear_cache(&dir))
        .await
        .unwrap_or((0, 0));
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

type ShaCacheEntry = (u64, Option<std::time::SystemTime>, String);

fn sha256_cache() -> &'static Mutex<std::collections::HashMap<PathBuf, ShaCacheEntry>> {
    static C: OnceLock<Mutex<std::collections::HashMap<PathBuf, ShaCacheEntry>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// 带缓存的整文件 SHA-256：路径命中且 (size, mtime) 未变时直接复用。
/// 本地安装包（PC Setup ~55MB / APK ~45MB）的候选扫描在每次 /system/update/check 都会走到，
/// 之前每次都整文件重算（本机实测一次 558ms，盘冷更久），文件没变时没必要重复算。
fn sha256_file_cached(path: &Path) -> String {
    let Ok(md) = std::fs::metadata(path) else {
        return sha256_file(path);
    };
    let len = md.len();
    let mtime = md.modified().ok();
    if let Ok(g) = sha256_cache().lock()
        && let Some((l, m, h)) = g.get(path)
        && *l == len
        && *m == mtime
    {
        return h.clone();
    }
    let h = sha256_file(path);
    if let Ok(mut g) = sha256_cache().lock() {
        g.insert(path.to_path_buf(), (len, mtime, h.clone()));
    }
    h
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
    let sha256 = sha256_file_cached(&file);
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

/// PC 客户端本地安装包目录：`<dataDir>/update/local-pc/`（可用 `COLANAS_LOCAL_PC_DIR` 覆盖）。
///
/// 与安卓 `local-apk*` 同口径：把 `ColaNasOs-Client-x.y.z-Setup.exe` 放进去即可，
/// 检查更新时会优先从局域网分发；同时仍会拉线上清单并取版本更高的那个。
fn local_pc_dir(data_dir: &Path) -> PathBuf {
    if let Ok(v) = std::env::var("COLANAS_LOCAL_PC_DIR")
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
    update_dir(data_dir).join("local-pc")
}

/// 指定目录里最新的 PC 客户端安装包（`.exe`，按 mtime，必须为普通文件）。
/// 忽略 `Uninstall*.exe` 卸载器和 `_old` 等子目录；meta 读 `<exe>.json` 或目录 `local-update.json`。
fn pc_candidate_in(dir: &Path) -> Option<ApkCand> {
    let rd = std::fs::read_dir(dir).ok()?;
    let mut best: Option<(PathBuf, String, i64, std::time::SystemTime)> = None;
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        let low = name.to_ascii_lowercase();
        if !low.ends_with(".exe") || low.starts_with("unins") || low.starts_with("uninstall") {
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
    let sha256 = sha256_file_cached(&file);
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

fn pc_candidate_full(data_dir: &Path) -> Option<ApkCand> {
    pc_candidate_in(&local_pc_dir(data_dir))
}

fn local_pc_semver(cand: &ApkCand) -> String {
    let meta_sem: String = match cand.meta.get("semver") {
        Some(v) if js_truthy(Some(v)) => js_to_string(Some(v)),
        _ => String::new(),
    };
    let raw = if !meta_sem.trim().is_empty() {
        meta_sem
    } else {
        find_semver_in_name(&cand.name)
    };
    let t = raw.trim().to_string();
    if t.is_empty() { "local".to_string() } else { t }
}

fn local_pc_version_code(cand: &ApkCand) -> i64 {
    view_num(cand.meta.get("versionCode")) as i64
}

fn local_pc_is_newer(cand: &ApkCand, current_semver: &str, current_version_code: i64) -> bool {
    let vc = local_pc_version_code(cand);
    if vc > 0 && current_version_code > 0 {
        return vc > current_version_code;
    }
    let sv = local_pc_semver(cand);
    if regex_three_part(&sv) && regex_three_part(current_semver.trim()) {
        return cmp_semver(&sv, current_semver.trim()) > 0;
    }
    true
}

fn local_pc_asset_path(data_dir: &Path, sha: &str) -> Option<PathBuf> {
    let want = sha.to_ascii_lowercase();
    let file = pc_candidate_full(data_dir)?.file;
    if sha256_file_cached(&file) == want {
        Some(file)
    } else {
        None
    }
}

fn read_json_file(file: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(file).ok()?;
    serde_json::from_str(&text).ok()
}

fn local_asset_path(data_dir: &Path, sha: &str) -> Option<PathBuf> {
    let want = sha.to_ascii_lowercase();
    for kind in [0u8, 1, 2] {
        if let Some(file) = apk_candidate(data_dir, kind)
            && sha256_file_cached(&file) == want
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
    let dir = state.data_dir.clone();
    let sha_c = sha.clone();
    let found = tokio::task::spawn_blocking(move || cached_asset_path(&dir, &sha_c))
        .await
        .unwrap_or(None);
    let Some(file) = found else {
        return error_response(
            &ApiError::code(ErrorCode::NotFound, "asset not cached".to_string()),
            &rid,
        );
    };
    let Ok(md) = tokio::fs::metadata(&file).await else {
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
    let dir = state.data_dir.clone();
    let sha_c = sha.clone();
    let found = tokio::task::spawn_blocking(move || local_asset_path(&dir, &sha_c))
        .await
        .unwrap_or(None);
    let Some(file) = found else {
        return error_response(
            &ApiError::code(ErrorCode::NotFound, "local apk not found".to_string()),
            &rid,
        );
    };
    let Ok(md) = tokio::fs::metadata(&file).await else {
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

pub async fn update_local_pc(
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
    let dir = state.data_dir.clone();
    let sha_c = sha.clone();
    let found = tokio::task::spawn_blocking(move || local_pc_asset_path(&dir, &sha_c))
        .await
        .unwrap_or(None);
    let Some(file) = found else {
        return error_response(
            &ApiError::code(
                ErrorCode::NotFound,
                "local pc installer not found".to_string(),
            ),
            &rid,
        );
    };
    let Ok(md) = tokio::fs::metadata(&file).await else {
        return error_response(
            &ApiError::code(
                ErrorCode::NotFound,
                "local pc installer not found".to_string(),
            ),
            &rid,
        );
    };
    let range_hdr = req_range(&req);
    serve_update_file(
        &range_hdr,
        &file,
        md.len(),
        "application/vnd.microsoft.portable-executable",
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
    let Ok(md) = tokio::fs::metadata(&file).await else {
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
    let dd = state.data_dir.clone();
    let rolled = tokio::task::spawn_blocking(move || -> Result<String, String> {
        let id = updater_rollback(&dd)?;
        write_boot(&dd, &id);
        Ok(id)
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string()));
    match rolled {
        Ok(id) => {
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

struct AssembleStats {
    files: usize,
    linked: usize,
    copied: usize,
    bytes_copied: u64,
    link_fallback: usize,
}

fn place_file(src: &Path, dest: &Path, hardlink: bool) -> Result<&'static str, String> {
    if let Some(parent) = dest.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if dest.exists() {
        let _ = std::fs::remove_file(dest);
    }
    if hardlink && std::fs::hard_link(src, dest).is_ok() {
        return Ok("link");
    }
    std::fs::copy(src, dest).map_err(|e| e.to_string())?;
    Ok(if hardlink { "fallback" } else { "copy" })
}

#[allow(clippy::too_many_arguments)]
fn assemble_install<F: FnMut(usize, usize)>(
    target_dir: &Path,
    baseline_dir: Option<&Path>,
    payload_dir: &Path,
    files: &Map<String, Value>,
    manifest_text: &[u8],
    manifest_sig: &str,
    mut on_progress: F,
) -> Result<AssembleStats, String> {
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
    let mut st = AssembleStats {
        files: 0,
        linked: 0,
        copied: 0,
        bytes_copied: 0,
        link_fallback: 0,
    };
    let mut missing: Vec<String> = Vec::new();
    let total = rels.len();
    let mut done = 0usize;
    for raw in &rels {
        let rel = normalize_rel(raw)?;
        let dest = target_dir.join(&rel);
        let in_payload = payload_dir.join(&rel);
        let payload_md = std::fs::metadata(&in_payload).ok().filter(|m| m.is_file());
        let mut placed = false;
        if let Some(md) = payload_md {
            place_file(&in_payload, &dest, false)?;
            st.copied += 1;
            st.bytes_copied += md.len();
            placed = true;
        } else if let Some(base) = baseline_dir {
            let in_base = base.join(&rel);
            if std::fs::metadata(&in_base)
                .ok()
                .map(|m| m.is_file())
                .unwrap_or(false)
            {
                let how = place_file(&in_base, &dest, true)?;
                if how == "fallback" {
                    st.link_fallback += 1;
                }
                st.linked += 1;
                placed = true;
            }
        }
        if !placed {
            missing.push(rel);
        }
        done += 1;
        if done % 50 == 0 || done == total {
            on_progress(done, total);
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
    st.files = total;
    Ok(st)
}

fn assemble_version(
    target_dir: &Path,
    payload_dir: &Path,
    files: &Map<String, Value>,
    manifest_text: &[u8],
    manifest_sig: &str,
) -> Result<usize, String> {
    assemble_install(
        target_dir,
        None,
        payload_dir,
        files,
        manifest_text,
        manifest_sig,
        |_, _| {},
    )
    .map(|s| s.files)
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
    if tokio::fs::create_dir_all(&dir).await.is_err() {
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
    if !tokio::fs::try_exists(&update_path).await.unwrap_or(false)
        || !tokio::fs::try_exists(&sig_path).await.unwrap_or(false)
    {
        return Err(format!("离线包不完整（缺 update.json / .sig）：{base}"));
    }
    let data = tokio::fs::read(&update_path)
        .await
        .map_err(|e| e.to_string())?;
    let sig = tokio::fs::read_to_string(&sig_path)
        .await
        .map_err(|e| e.to_string())?;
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
    if !tokio::fs::try_exists(&mf_path).await.unwrap_or(false)
        || !tokio::fs::try_exists(&mf_sig_path).await.unwrap_or(false)
    {
        return Err("离线包里缺 files/manifest.json 或其签名".to_string());
    }
    let mf_text = tokio::fs::read(&mf_path).await.map_err(|e| e.to_string())?;
    let mf_sig_raw = tokio::fs::read_to_string(&mf_sig_path)
        .await
        .map_err(|e| e.to_string())?;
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
    let semver = server.get("semver").cloned().unwrap_or(Value::Null);
    let staging_c = staging.clone();
    let files_dir_c = files_dir.clone();
    let parsed_c = parsed_files.clone();
    let mf_text_c = mf_text.clone();
    let mf_sig_c = mf_sig.clone();
    let target_c = target_id.clone();
    let versions_c = versions.clone();
    let semver_c = semver.clone();
    let server_version_c = server_version.clone();
    let staged = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let _ = std::fs::remove_dir_all(&staging_c);
        assemble_version(&staging_c, &files_dir_c, &parsed_c, &mf_text_c, &mf_sig_c)?;
        let errs = verify_tree(&staging_c, &parsed_c);
        if !errs.is_empty() {
            let _ = std::fs::remove_dir_all(&staging_c);
            return Err(format!(
                "离线包校验失败: {}",
                errs.iter().take(3).cloned().collect::<Vec<_>>().join("; ")
            ));
        }
        write_version_meta(&staging_c, &semver_c, &server_version_c);
        let dest = versions_c.join(&target_c);
        let _ = std::fs::remove_dir_all(&dest);
        std::fs::rename(&staging_c, &dest).map_err(|e| e.to_string())?;
        Ok(())
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string()));
    staged?;
    // beforeActivate：切指针前做一次 DB 快照（失败不拦更新，对齐 TS 的尽力快照）
    snapshot_db(db, data_dir, &target_id).await;
    let dd = data_dir.to_path_buf();
    let tid = target_id.clone();
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        write_pointer(&dd, &tid).map_err(|e| e.to_string())?;
        write_boot(&dd, &tid);
        Ok(())
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string()))?;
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
    if !tokio::fs::try_exists(&dir.join("update.json"))
        .await
        .unwrap_or(false)
    {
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
    let agent = crate::system::with_outbound_proxy(
        ureq::AgentBuilder::new()
            .timeout_connect(std::time::Duration::from_secs(8))
            .timeout(std::time::Duration::from_secs(20)),
    )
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

#[derive(Clone)]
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
    /// 是否来自本地更新目录（本地包用局域网直出，不需要再预热到缓存）。
    local: bool,
    /// 本地包自带的说明（仅 PC 本地更新使用；为空表示沿用清单顶层 notes）。
    notes: Value,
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
            local: false,
            notes: json!({}),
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
        local: true,
        notes: json!({}),
    })
}

/// PC 客户端本地更新包候选：`<dataDir>/update/local-pc/` 下最新的 .exe。
/// 只有在比当前客户端更新时才返回候选；是否最终采用还会与线上清单比较版本。
fn build_local_pc_client_check(
    data_dir: &Path,
    lan_base: &str,
    current_semver: &str,
    current_version_code: i64,
) -> Option<ClientCheckOut> {
    let cand = pc_candidate_full(data_dir)?;
    let base = lan_base.trim_end_matches('/').to_string();
    if base.is_empty() {
        return None;
    }
    if !local_pc_is_newer(&cand, current_semver, current_version_code) {
        return None;
    }
    let semver = local_pc_semver(&cand);
    let version_code = local_pc_version_code(&cand);
    let notes_text = match cand.meta.get("notes") {
        Some(v) if js_truthy(Some(v)) => js_to_string(Some(v)).trim().to_string(),
        _ => String::new(),
    };
    let notes_text = if notes_text.is_empty() {
        format!("本地调试包：{}", cand.name)
    } else {
        notes_text
    };
    let notes = match cand.meta.get("notes") {
        Some(Value::Object(m)) if !m.is_empty() => Value::Object(m.clone()),
        _ => json!({"zh": notes_text, "en": notes_text}),
    };
    let url = format!(
        "{base}/api/v1/system/update/local-pc/{}/{}",
        cand.sha256,
        encode_uri_component(&cand.name)
    );
    Some(ClientCheckOut {
        component: "client_pc".to_string(),
        has_update: true,
        latest_semver: semver,
        latest_version_code: version_code,
        assets: vec![AssetOut {
            kind: "setup".to_string(),
            size: cand.size,
            sha256: cand.sha256,
            urls: vec![url],
        }],
        local: true,
        notes,
    })
}

fn pc_remote_higher(remote: &ClientCheckOut, local: &ClientCheckOut) -> bool {
    let c = cmp_semver(&remote.latest_semver, &local.latest_semver);
    if c != 0 {
        return c > 0;
    }
    remote.latest_version_code > 0
        && local.latest_version_code > 0
        && remote.latest_version_code > local.latest_version_code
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

fn remote_client_check(
    data_dir: &Path,
    manifest: &Value,
    component: &str,
    current_semver: Option<&str>,
    current_version_code: Option<i64>,
    lan_base: &str,
    build: Option<&str>,
) -> ClientCheckOut {
    let c = match manifest
        .get("components")
        .and_then(|x| x.get(component))
        .filter(|v| js_truthy(Some(v)))
        .and_then(|v| v.as_object())
    {
        Some(c) => c,
        None => {
            return ClientCheckOut {
                component: component.to_string(),
                has_update: false,
                latest_semver: String::new(),
                latest_version_code: 0,
                assets: Vec::new(),
                local: false,
                notes: json!({}),
            };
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
    ClientCheckOut {
        component: component.to_string(),
        has_update,
        latest_semver: c_semver,
        latest_version_code,
        assets: if has_own_apk { assets } else { Vec::new() },
        local: false,
        notes: json!({}),
    }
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
    // 安卓本地 APK 保持原有优先级（本地放包即走本地）；PC 本地包则与线上清单比版本。
    if component == "client_android"
        && let Some(local) = build_local_client_check(
            component,
            data_dir,
            lan_base,
            current_semver.unwrap_or(""),
            current_version_code.unwrap_or(0),
            build,
        )
    {
        return Ok(local);
    }
    let local_pc = if component == "client_pc" {
        build_local_pc_client_check(
            data_dir,
            lan_base,
            current_semver.unwrap_or(""),
            current_version_code.unwrap_or(0),
        )
    } else {
        None
    };
    let manifest = match load_manifest(data_dir, force) {
        Ok(m) => m,
        Err(e) => {
            // 线上清单暂时不可达时，本地更新包仍可兜底；否则把错误交给前端提示。
            if let Some(local) = local_pc {
                return Ok(local);
            }
            return Err(e);
        }
    };
    let remote = remote_client_check(
        data_dir,
        &manifest,
        component,
        current_semver,
        current_version_code,
        lan_base,
        build,
    );
    if component == "client_pc"
        && let Some(local) = local_pc
    {
        let remote_has_setup = remote.has_update && remote.assets.iter().any(|a| a.kind == "setup");
        if remote_has_setup && pc_remote_higher(&remote, &local) {
            return Ok(remote);
        }
        return Ok(local);
    }
    Ok(remote)
}

#[allow(clippy::too_many_arguments)]
static PREFETCHING: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();

/// 客户端安装包后台预热缓存（对齐 TS `prefetchClientAsset`）：失败静默忽略，公网 URL 仍可用。
fn prefetch_client_assets(data_dir: &Path, _component: &str, assets: &[AssetOut]) {
    let Some(asset) = assets.first() else {
        return;
    };
    if asset.urls.is_empty() || asset.sha256.is_empty() {
        return;
    }
    if cached_asset_path(data_dir, &asset.sha256).is_some() {
        return;
    }
    let set = PREFETCHING.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));
    {
        let mut g = set.lock().unwrap_or_else(|e| e.into_inner());
        if !g.insert(asset.sha256.clone()) {
            return;
        }
    }
    let name = asset
        .urls
        .first()
        .and_then(|u| u.split('?').next())
        .and_then(|u| u.rsplit('/').next())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| "asset.bin".to_string());
    let prefix: String = asset.sha256.chars().take(16).collect();
    let dest = update_dir(data_dir)
        .join("assets")
        .join(format!("{prefix}-{name}"));
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let res = download_asset(
        data_dir,
        &asset.urls,
        &dest,
        Some(asset.size),
        Some(&asset.sha256),
        None,
        Some(&asset.sha256),
        |_| {},
        &cancel,
    );
    let mut g = set.lock().unwrap_or_else(|e| e.into_inner());
    g.remove(&asset.sha256);
    if let Err(e) = res {
        tracing::debug!(error = %e.msg, "prefetch client asset failed");
    }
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
                    if !use_local_apk && !cl.local {
                        let dd = data_dir.to_path_buf();
                        let comp = cl.component.clone();
                        let assets = cl.assets.clone();
                        std::thread::spawn(move || prefetch_client_assets(&dd, &comp, &assets));
                    }
                    if let Some(o) = payload.as_object_mut() {
                        o.insert("error".to_string(), json!(""));
                        if cl.local && !cl.notes.is_null() {
                            o.insert("notes".to_string(), cl.notes.clone());
                        }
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

// ---------------------------------------------------------------------------
// /system/update/install（service.install/runInstall/installDelta/installFull +
// downloader.ts 下载器 + bundle.ts 解包 + sources.ts 记忆/排序；子片 A~D）
// ---------------------------------------------------------------------------

static INSTALL_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static INSTALL_CANCEL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn job_set(patch: Value) {
    if let Ok(mut j) = job_cell().lock()
        && let (Some(o), Some(p)) = (j.as_object_mut(), patch.as_object())
    {
        for (k, v) in p {
            o.insert(k.clone(), v.clone());
        }
        o.insert("updatedAt".to_string(), json!(now_ms()));
    }
}

fn sha256_bytes(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(data);
    hex::encode(h.finalize())
}

fn file_size_u64(p: &Path) -> u64 {
    std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

fn source_label(url: &str) -> String {
    let rest = url.split_once("://").map(|x| x.1).unwrap_or(url);
    let host = rest.split('/').next().unwrap_or("").to_lowercase();
    let bare = host.split(':').next().unwrap_or("").to_string();
    if bare.starts_with("192.168.") || bare.starts_with("10.") || bare.starts_with("127.") {
        return "LAN".to_string();
    }
    if host.contains("gitcode") {
        return "GitCode".to_string();
    }
    if host.contains("github") {
        return "GitHub".to_string();
    }
    if host.contains("gitee") {
        return "Gitee".to_string();
    }
    if host.is_empty() {
        url.to_string()
    } else {
        host
    }
}

fn memo_file(data_dir: &Path) -> PathBuf {
    update_dir(data_dir).join("source-memo.json")
}

fn memo_load(data_dir: &Path) -> Map<String, Value> {
    read_json(&memo_file(data_dir))
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn memo_preferred(data_dir: &Path, key: Option<&str>) -> Option<String> {
    let k = key.filter(|k| !k.is_empty())?;
    memo_load(data_dir)
        .get(k)
        .map(|v| js_to_string(Some(v)))
        .filter(|s| !s.is_empty())
}

fn memo_remember(data_dir: &Path, key: Option<&str>, url: &str) {
    let Some(k) = key.filter(|k| !k.is_empty()) else {
        return;
    };
    if url.is_empty() {
        return;
    }
    let mut map = memo_load(data_dir);
    if map.get(k).map(|v| js_to_string(Some(v))).as_deref() == Some(url) {
        return;
    }
    map.insert(k.to_string(), Value::String(url.to_string()));
    if map.len() > 200 {
        let extra = map.len() - 200;
        let keys: Vec<String> = map.keys().take(extra).cloned().collect();
        for kk in keys {
            map.remove(&kk);
        }
    }
    let f = memo_file(data_dir);
    if let Some(parent) = f.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&f, Value::Object(map).to_string());
}

fn order_sources(urls: &[String], preferred: Option<&str>) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    let mut out: Vec<String> = Vec::new();
    let mut all: Vec<String> = Vec::new();
    if let Some(p) = preferred {
        all.push(p.to_string());
    }
    all.extend(urls.iter().cloned());
    for u in all {
        let clean = u.trim().to_string();
        if clean.is_empty() || seen.contains(&clean) {
            continue;
        }
        seen.push(clean.clone());
        out.push(clean);
    }
    out
}

struct DlErr {
    code: &'static str,
    msg: String,
    errors: Vec<String>,
}

impl DlErr {
    fn new(code: &'static str, msg: impl Into<String>) -> Self {
        DlErr {
            code,
            msg: msg.into(),
            errors: Vec::new(),
        }
    }
    fn plain(msg: impl Into<String>) -> Self {
        DlErr::new("E_OTHER", msg)
    }
    fn is_abort(&self) -> bool {
        self.code == "E_ABORTED"
    }
}

fn dl_aborted() -> DlErr {
    DlErr::new("E_ABORTED", "已取消")
}

struct DProgress {
    loaded: i64,
    total: i64,
    speed: i64,
    source: String,
}

fn brotli_file_to(part: &Path, out: &Path) -> Result<(), String> {
    let input = std::fs::File::open(part).map_err(|e| e.to_string())?;
    let mut dec = brotli::Decompressor::new(input, 4096);
    let mut output = std::fs::File::create(out).map_err(|e| e.to_string())?;
    std::io::copy(&mut dec, &mut output).map_err(|e| e.to_string())?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn fetch_to_file<F: FnMut(&DProgress)>(
    url: &str,
    dest: &Path,
    asset: &str,
    total_opt: Option<i64>,
    source_index: usize,
    source_count: usize,
    on_progress: &mut F,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<i64, DlErr> {
    let part = PathBuf::from(format!("{}.part", dest.to_string_lossy()));
    let mut offset = file_size_u64(&part) as i64;
    let agent = crate::system::with_outbound_proxy(
        ureq::AgentBuilder::new()
            .timeout_connect(std::time::Duration::from_secs(8))
            .timeout_read(std::time::Duration::from_secs(18)),
    )
    .build();
    let mut req = agent.get(url);
    if offset > 0 {
        req = req.set("Range", &format!("bytes={offset}-"));
    }
    let resp = match req.call() {
        Ok(r) => r,
        Err(ureq::Error::Status(code, _)) => {
            if code == 416 {
                let _ = std::fs::remove_file(&part);
                return Err(DlErr::new("E_RANGE", "续传区间非法，已重置"));
            }
            return Err(DlErr::new("E_HTTP", format!("HTTP {code}")));
        }
        Err(_) => return Err(DlErr::new("E_NET", "fetch failed")),
    };
    let status = resp.status();
    if status != 200 && status != 206 {
        return Err(DlErr::new("E_HTTP", format!("HTTP {status}")));
    }
    let ctype = resp.header("content-type").unwrap_or("").to_lowercase();
    if ctype.contains("text/html") {
        let _ = std::fs::remove_file(&part);
        return Err(DlErr::new(
            "E_HTML",
            format!("{url} 返回的是网页而不是文件（地址配错了）"),
        ));
    }
    let ranged = status == 206;
    if offset > 0 && !ranged {
        offset = 0;
    }
    let content_length: i64 = resp
        .header("content-length")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    let total = total_opt.filter(|n| *n != 0).unwrap_or(content_length);
    let mut reader = resp.into_reader();
    let mut file = if offset > 0 && ranged {
        std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(&part)
            .map_err(|e| DlErr::new("E_IO", e.to_string()))?
    } else {
        std::fs::File::create(&part).map_err(|e| DlErr::new("E_IO", e.to_string()))?
    };
    let mut samples: std::collections::VecDeque<(std::time::Instant, i64)> =
        std::collections::VecDeque::new();
    let speed_avg = |samples: &std::collections::VecDeque<(std::time::Instant, i64)>,
                     now: std::time::Instant|
     -> i64 {
        let cutoff = now - std::time::Duration::from_secs(6);
        let recent: Vec<&(std::time::Instant, i64)> =
            samples.iter().filter(|s| s.0 >= cutoff).collect();
        if recent.is_empty() {
            return 0;
        }
        let bytes: i64 = recent.iter().map(|s| s.1).sum();
        let span_ms = now.duration_since(recent[0].0).as_millis().max(500) as i64;
        ((bytes as f64 / span_ms as f64) * 1000.0).round() as i64
    };
    let mut loaded = offset;
    let mut last_emit = std::time::Instant::now() - std::time::Duration::from_secs(1);
    let mut buf = [0u8; 65536];
    loop {
        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(dl_aborted());
        }
        let n = match reader.read(&mut buf) {
            Ok(n) => n,
            Err(e) => {
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) {
                    return Err(DlErr::new("E_STALL", "下载停滞（18s 无数据）"));
                }
                return Err(DlErr::new("E_NET", e.to_string()));
            }
        };
        if n == 0 {
            break;
        }
        use std::io::Write as _;
        file.write_all(&buf[..n])
            .map_err(|e| DlErr::new("E_IO", e.to_string()))?;
        loaded += n as i64;
        let now = std::time::Instant::now();
        samples.push_back((now, n as i64));
        let cutoff = now - std::time::Duration::from_secs(12);
        while samples.front().map(|s| s.0 < cutoff).unwrap_or(false) {
            samples.pop_front();
        }
        if now.duration_since(last_emit).as_millis() >= 100 {
            last_emit = now;
            let speed = speed_avg(&samples, now);
            on_progress(&DProgress {
                loaded,
                total,
                speed,
                source: url.to_string(),
            });
        }
        let speed = speed_avg(&samples, now);
        if loaded - offset > 512 * 1024 && speed > 0 && speed < 200 * 1024 {
            return Err(DlErr::new(
                "E_SLOW",
                format!("速度过低 {} KB/s", (speed as f64 / 1024.0).round() as i64),
            ));
        }
    }
    drop(file);
    let speed = speed_avg(&samples, std::time::Instant::now());
    on_progress(&DProgress {
        loaded,
        total: if total > 0 { total } else { loaded },
        speed,
        source: url.to_string(),
    });
    let _ = (asset, source_index, source_count);
    if total > 0 && loaded < total {
        return Err(DlErr::new(
            "E_TRUNCATED",
            format!("传输不完整 {loaded}/{total}"),
        ));
    }
    Ok(loaded)
}

struct BrOpt {
    size: Option<i64>,
    sha256: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn download_asset<F: FnMut(&DProgress)>(
    data_dir: &Path,
    urls: &[String],
    dest: &Path,
    size: Option<i64>,
    sha256: Option<&str>,
    br: Option<&BrOpt>,
    memo_key: Option<&str>,
    mut on_progress: F,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<(), DlErr> {
    if let Some(parent) = dest.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Some(sha) = sha256.filter(|s| !s.is_empty())
        && dest.exists()
        && sha256_file(dest) == sha
    {
        return Ok(());
    }
    let preferred = memo_preferred(data_dir, memo_key);
    let ordered = order_sources(urls, preferred.as_deref());
    if ordered.is_empty() {
        return Err(DlErr::new(
            "E_NO_SOURCE",
            format!(
                "没有可用的下载地址: {}",
                js_basename(&dest.to_string_lossy())
            ),
        ));
    }
    let asset = js_basename(&dest.to_string_lossy());
    let mut errors: Vec<String> = Vec::new();
    let part = PathBuf::from(format!("{}.part", dest.to_string_lossy()));
    for (i, url) in ordered.iter().enumerate() {
        for _attempt in 1..=2 {
            if cancel.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(dl_aborted());
            }
            let total_for_fetch = match br {
                Some(b) => b.size,
                None => size,
            };
            let fetched = fetch_to_file(
                url,
                dest,
                &asset,
                total_for_fetch,
                i + 1,
                ordered.len(),
                &mut on_progress,
                cancel,
            );
            match fetched {
                Ok(_bytes) => {
                    let mut verify_err: Option<DlErr> = None;
                    if let Some(b) = br {
                        if let Some(bsha) = b.sha256.as_deref().filter(|s| !s.is_empty()) {
                            let got = sha256_file(&part);
                            if got != bsha {
                                let _ = std::fs::remove_file(&part);
                                verify_err =
                                    Some(DlErr::new("E_HASH", format!("{asset} 压缩包摘要不符")));
                            }
                        }
                        if verify_err.is_none() {
                            let out = PathBuf::from(format!("{}.out", dest.to_string_lossy()));
                            if let Err(e) = brotli_file_to(&part, &out) {
                                let _ = std::fs::remove_file(&part);
                                verify_err = Some(DlErr::plain(e));
                            } else {
                                let dname = js_basename(&dest.to_string_lossy());
                                if let Some(sha) = sha256.filter(|s| !s.is_empty())
                                    && sha256_file(&out) != sha
                                {
                                    let _ = std::fs::remove_file(&out);
                                    let _ = std::fs::remove_file(&part);
                                    verify_err = Some(DlErr::new(
                                        "E_HASH",
                                        format!("{dname} 解压后摘要不符"),
                                    ));
                                } else if let Some(sz) = size.filter(|n| *n > 0)
                                    && file_size_u64(&out) as i64 != sz
                                {
                                    let _ = std::fs::remove_file(&out);
                                    let _ = std::fs::remove_file(&part);
                                    verify_err =
                                        Some(DlErr::new("E_SIZE", format!("{dname} 大小不符")));
                                } else {
                                    let _ = std::fs::remove_file(dest);
                                    if let Err(e) = std::fs::rename(&out, dest) {
                                        verify_err = Some(DlErr::plain(e.to_string()));
                                    } else {
                                        let _ = std::fs::remove_file(&part);
                                    }
                                }
                            }
                        }
                    } else if let Some(sha) = sha256.filter(|s| !s.is_empty()) {
                        let got = sha256_file(&part);
                        if got != sha {
                            let _ = std::fs::remove_file(&part);
                            verify_err = Some(DlErr::new("E_HASH", format!("{asset} 摘要不符")));
                        } else if let Err(e) = std::fs::rename(&part, dest) {
                            verify_err = Some(DlErr::plain(e.to_string()));
                        }
                    } else if part.exists()
                        && let Err(e) = std::fs::rename(&part, dest)
                    {
                        verify_err = Some(DlErr::plain(e.to_string()));
                    }
                    if let Some(e) = verify_err {
                        errors.push(format!("{}: {}", source_label(url), e.msg));
                        if e.code == "E_SLOW" || e.code == "E_STALL" {
                            break;
                        }
                        continue;
                    }
                    let key = memo_key
                        .filter(|k| !k.is_empty())
                        .or(sha256)
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| asset.clone());
                    memo_remember(data_dir, Some(&key), url);
                    return Ok(());
                }
                Err(e) => {
                    if e.is_abort() {
                        return Err(e);
                    }
                    errors.push(format!("{}: {}", source_label(url), e.msg));
                    if e.code == "E_SLOW" || e.code == "E_STALL" {
                        break;
                    }
                }
            }
        }
    }
    Err(DlErr {
        code: "E_ALL_SOURCES",
        msg: format!("全部下载源失败（{asset}）"),
        errors,
    })
}

fn unpack_bundle(file: &Path, dest_dir: &Path) -> Result<(usize, u64), String> {
    let input = std::fs::File::open(file).map_err(|e| e.to_string())?;
    let mut dec = brotli::Decompressor::new(input, 4096);
    let mut raw: Vec<u8> = Vec::new();
    dec.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    if raw.len() < 8 || &raw[0..4] != b"CNB1" {
        return Err(format!(
            "不是有效的更新小文件包: {}",
            js_basename(&file.to_string_lossy())
        ));
    }
    let header_len = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]) as usize;
    if raw.len() < 8 + header_len {
        return Err("小文件包头部被截断".to_string());
    }
    let header: Value =
        serde_json::from_slice(&raw[8..8 + header_len]).map_err(|e| e.to_string())?;
    let payload = &raw[8 + header_len..];
    let entries = header
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut bytes: u64 = 0;
    for e in &entries {
        let rel = js_to_string(e.get("path"));
        assert_safe_rel(&rel)?;
        let offset = view_num(e.get("offset")) as usize;
        let size = view_num(e.get("size")) as usize;
        let want_sha = js_to_string(e.get("sha256"));
        if offset + size > payload.len() {
            return Err(format!("包内文件被截断: {rel}"));
        }
        let slice = &payload[offset..offset + size];
        if sha256_bytes(slice) != want_sha {
            return Err(format!("包内文件摘要不符: {rel}"));
        }
        let abs = dest_dir.join(&rel);
        if let Some(parent) = abs.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(&abs, slice).map_err(|e| e.to_string())?;
        bytes += size as u64;
    }
    Ok((entries.len(), bytes))
}

fn fetch_text_multi(
    data_dir: &Path,
    urls: &[String],
    memo_key: Option<&str>,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<String, DlErr> {
    let preferred = memo_preferred(data_dir, memo_key);
    let ordered = order_sources(urls, preferred.as_deref());
    let mut errors: Vec<String> = Vec::new();
    for url in &ordered {
        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(dl_aborted());
        }
        let agent = crate::system::with_outbound_proxy(
            ureq::AgentBuilder::new()
                .timeout_connect(std::time::Duration::from_secs(8))
                .timeout(std::time::Duration::from_secs(20)),
        )
        .build();
        let res = match agent.get(url).call() {
            Ok(r) => r,
            Err(ureq::Error::Status(code, _)) => {
                errors.push(format!("{}: HTTP {code}", source_label(url)));
                continue;
            }
            Err(_) => {
                errors.push(format!("{}: fetch failed", source_label(url)));
                continue;
            }
        };
        let mut buf: Vec<u8> = Vec::new();
        let mut reader = res.into_reader().take(4 * 1024 * 1024 + 1);
        match reader.read_to_end(&mut buf) {
            Ok(_) => {
                if buf.len() > 4 * 1024 * 1024 {
                    errors.push(format!("{}: 响应过大 {}B", source_label(url), buf.len()));
                    continue;
                }
                let key = memo_key
                    .filter(|k| !k.is_empty())
                    .map(|k| k.to_string())
                    .unwrap_or_else(|| sha256_bytes(&buf)[..16].to_string());
                memo_remember(data_dir, Some(&key), url);
                return Ok(String::from_utf8_lossy(&buf).to_string());
            }
            Err(_) => {
                errors.push(format!("{}: 清单响应超时", source_label(url)));
            }
        }
    }
    Err(DlErr {
        code: "E_ALL_SOURCES",
        msg: "全部更新源失败".to_string(),
        errors,
    })
}

struct VersionManifestData {
    text: Vec<u8>,
    sig: String,
    files: Map<String, Value>,
    version: i64,
}

fn download_version_manifest(
    data_dir: &Path,
    delta: &Value,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<VersionManifestData, DlErr> {
    let m = delta.get("manifest").cloned().unwrap_or(json!({}));
    let m_urls: Vec<String> = m
        .get("urls")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|v| js_to_string(Some(v))).collect())
        .unwrap_or_default();
    let url_base: Vec<String> = delta
        .get("urlBase")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|v| js_to_string(Some(v))).collect())
        .unwrap_or_default();
    let urls: Vec<String> = if !m_urls.is_empty() {
        m_urls
    } else {
        url_base
            .iter()
            .map(|b| format!("{}/manifest.json", b.trim_end_matches('/')))
            .collect()
    };
    let msha = m
        .get("sha256")
        .map(|v| js_to_string(Some(v)))
        .unwrap_or_default();
    let text = fetch_text_multi(data_dir, &urls, Some(&msha), cancel)?;
    let bytes = text.into_bytes();
    if !msha.is_empty() && sha256_bytes(&bytes) != msha {
        return Err(DlErr::plain("版本清单摘要不符"));
    }
    let first = urls.first().cloned().unwrap_or_default();
    let sig = fetch_manifest_signature(&first).map_err(DlErr::plain)?;
    let sig = sig.trim().to_string();
    let mut last_err = String::new();
    for key_id in known_key_ids() {
        match verify_version_manifest(&bytes, &sig, key_id) {
            Ok((version, files)) => {
                let vnum = version.as_f64().unwrap_or(0.0) as i64;
                return Ok(VersionManifestData {
                    text: bytes,
                    sig,
                    files,
                    version: vnum,
                });
            }
            Err(e) => last_err = e,
        }
    }
    Err(DlErr::plain(format!("版本清单验签失败: {last_err}")))
}

fn clean_staging(versions_dir: &Path) {
    let Ok(rd) = std::fs::read_dir(versions_dir) else {
        return;
    };
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        if !name.starts_with(".staging-") {
            continue;
        }
        let Ok(md) = ent.metadata() else { continue };
        let age = md
            .modified()
            .ok()
            .and_then(|t| t.elapsed().ok())
            .map(|d| d.as_millis())
            .unwrap_or(0);
        if age > 60 * 60 * 1000 {
            let _ = std::fs::remove_dir_all(ent.path());
        }
    }
}

fn prune_versions(data_dir: &Path, keep: usize) -> Vec<String> {
    let all = updater_list(data_dir);
    let cur = updater_current(data_dir);
    let mut keep_ids: Vec<String> = Vec::new();
    if let Some(c) = &cur {
        keep_ids.push(c.id.clone());
    }
    for v in all.iter().rev() {
        if keep_ids.len() >= keep && cur.is_some() && !keep_ids.contains(&v.id) {
            break;
        }
        if !keep_ids.contains(&v.id) {
            keep_ids.push(v.id.clone());
        }
    }
    let mut removed: Vec<String> = Vec::new();
    for v in &all {
        if keep_ids.contains(&v.id) {
            continue;
        }
        if std::fs::remove_dir_all(data_dir.join("versions").join(&v.id)).is_ok() {
            removed.push(v.id.clone());
        }
    }
    removed
}

fn free_space_bytes(dir: &Path) -> i64 {
    let canon = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let s = canon.to_string_lossy().replace('/', "\\").to_lowercase();
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let mut best: Option<(usize, u64)> = None;
    for d in disks.list() {
        let mp = d
            .mount_point()
            .to_string_lossy()
            .replace('/', "\\")
            .to_lowercase();
        if s.starts_with(&mp) && best.map(|(len, _)| mp.len() > len).unwrap_or(true) {
            best = Some((mp.len(), d.available_space()));
        }
    }
    best.map(|(_, avail)| avail as i64).unwrap_or(0)
}

fn on_download_progress(_unused: (), p: &DProgress, asset: &str, base: i64, total_bytes: i64) {
    let loaded = base + p.loaded;
    let total = if total_bytes > 0 {
        total_bytes
    } else {
        p.total
    };
    let percent = if total_bytes > 0 {
        let v = ((loaded as f64 / total_bytes as f64) * 100.0).round() as i64;
        v.min(99)
    } else {
        0
    };
    job_set(json!({
        "phase": "downloading",
        "asset": asset,
        "source": p.source,
        "loaded": loaded,
        "total": total,
        "percent": percent,
        "speed": p.speed,
        "message": format!("正在下载 {asset}"),
    }));
}

fn fail_job(err: DlErr, hint: &str) {
    let detail = if err.errors.is_empty() {
        String::new()
    } else {
        format!(
            " ({})",
            err.errors
                .iter()
                .take(2)
                .cloned()
                .collect::<Vec<_>>()
                .join("; ")
        )
    };
    job_set(json!({
        "phase": "failed",
        "message": "更新失败",
        "error": format!("{}{}", err.msg, detail),
        "hint": hint,
    }));
}

fn urls_for_asset(asset: &Value, fallback_name: &str, url_base: &[String]) -> Vec<String> {
    let explicit: Vec<String> = asset
        .get("urls")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|v| js_to_string(Some(v))).collect())
        .unwrap_or_default();
    if !explicit.is_empty() {
        return explicit;
    }
    url_base
        .iter()
        .map(|b| format!("{}/{}", b.trim_end_matches('/'), fallback_name))
        .collect()
}

fn bool_opt(v: Option<&Value>) -> Option<bool> {
    v.and_then(Value::as_bool)
}

fn nonempty_str(v: Option<&Value>) -> Option<String> {
    v.map(|x| js_to_string(Some(x))).filter(|s| !s.is_empty())
}

fn install_delta(
    data_dir: &Path,
    db: &colanas_db::Db,
    handle: &tokio::runtime::Handle,
    check: &CheckServerOut,
    target_id: &str,
) -> Result<(), DlErr> {
    let manifest = load_manifest(data_dir, true).map_err(DlErr::plain)?;
    let server = manifest
        .get("components")
        .and_then(|c| c.get("server"))
        .cloned();
    let delta = server
        .as_ref()
        .and_then(|s| s.get("delta"))
        .filter(|v| js_truthy(Some(v)))
        .cloned()
        .ok_or_else(|| DlErr::plain("清单里没有增量描述"))?;

    job_set(
        json!({"phase": "downloading", "asset": "manifest.json", "message": "正在获取版本清单"}),
    );
    let mf = download_version_manifest(data_dir, &delta, &INSTALL_CANCEL)?;

    let payload_dir = update_dir(data_dir)
        .join("work")
        .join(format!("{target_id}-payload"));
    let _ = std::fs::remove_dir_all(&payload_dir);
    std::fs::create_dir_all(&payload_dir).map_err(|e| DlErr::plain(e.to_string()))?;

    let files_arr = delta
        .get("files")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let bundles_arr = delta
        .get("bundles")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let url_base: Vec<String> = delta
        .get("urlBase")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|v| js_to_string(Some(v))).collect())
        .unwrap_or_default();
    let mut total_bytes: i64 = 0;
    for f in &files_arr {
        let sz = match f
            .get("br")
            .and_then(|b| b.get("size"))
            .filter(|v| !v.is_null())
        {
            Some(v) => view_num(Some(v)) as i64,
            None => view_num(f.get("size")) as i64,
        };
        total_bytes += sz;
    }
    for b in &bundles_arr {
        total_bytes += view_num(b.get("size")) as i64;
    }
    job_set(json!({"total": total_bytes, "loaded": 0, "percent": 0, "message": "正在下载增量包"}));

    let mut done_bytes: i64 = 0;
    for f in &files_arr {
        if INSTALL_CANCEL.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(dl_aborted());
        }
        let fpath = js_to_string(f.get("path"));
        let dest = payload_dir.join(&fpath);
        let name = fpath
            .split('/')
            .next_back()
            .filter(|s| !s.is_empty())
            .unwrap_or("file")
            .to_string();
        let br_val = f.get("br").filter(|v| js_truthy(Some(v)));
        let br_opt = br_val.map(|b| BrOpt {
            size: b
                .get("size")
                .filter(|v| !v.is_null())
                .map(|v| view_num(Some(v)) as i64),
            sha256: b
                .get("sha256")
                .map(|v| js_to_string(Some(v)))
                .filter(|s| !s.is_empty()),
        });
        let fallback_name = if br_val.is_some() {
            format!("{}.br", js_basename(&fpath))
        } else {
            js_basename(&fpath)
        };
        let urls = urls_for_asset(f, &fallback_name, &url_base);
        let size = f
            .get("size")
            .filter(|v| !v.is_null())
            .map(|v| view_num(Some(v)) as i64);
        let sha = nonempty_str(f.get("sha256"));
        let name_c = name.clone();
        download_asset(
            data_dir,
            &urls,
            &dest,
            size,
            sha.as_deref(),
            br_opt.as_ref(),
            sha.as_deref(),
            |p| on_download_progress((), p, &name_c, done_bytes, total_bytes),
            &INSTALL_CANCEL,
        )?;
        done_bytes += match br_opt.as_ref().and_then(|b| b.size) {
            Some(n) => n,
            None => size.unwrap_or(0),
        };
    }
    for b in &bundles_arr {
        if INSTALL_CANCEL.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(dl_aborted());
        }
        let bname = js_to_string(b.get("name"));
        let bundle_path = payload_dir.join(&bname);
        let urls = urls_for_asset(b, &bname, &url_base);
        let size = b
            .get("size")
            .filter(|v| !v.is_null())
            .map(|v| view_num(Some(v)) as i64);
        let sha = nonempty_str(b.get("sha256"));
        let bname_c = bname.clone();
        download_asset(
            data_dir,
            &urls,
            &bundle_path,
            size,
            sha.as_deref(),
            None,
            sha.as_deref(),
            |p| on_download_progress((), p, &bname_c, done_bytes, total_bytes),
            &INSTALL_CANCEL,
        )?;
        job_set(json!({"phase": "verifying", "asset": bname, "message": "正在解包小文件"}));
        unpack_bundle(&bundle_path, &payload_dir).map_err(DlErr::plain)?;
        let _ = std::fs::remove_file(&bundle_path);
        done_bytes += size.unwrap_or(0);
    }

    job_set(json!({"phase": "assembling", "message": "正在组装新版本目录"}));
    let versions_dir = data_dir.join("versions");
    clean_staging(&versions_dir);
    let staging = versions_dir.join(format!(".staging-{target_id}"));
    let _ = std::fs::remove_dir_all(&staging);
    let baseline = check.cur.dir.clone();
    assemble_install(
        &staging,
        baseline.as_deref(),
        &payload_dir,
        &mf.files,
        &mf.text,
        &mf.sig,
        |d, t| {
            job_set(json!({
                "percent": ((d as f64 / t.max(1) as f64) * 100.0).round() as i64,
                "message": format!("正在组装 {d}/{t}"),
            }));
        },
    )
    .map_err(DlErr::plain)?;

    job_set(json!({"phase": "verifying", "message": "正在校验新版本文件"}));
    let errs = verify_tree(&staging, &mf.files);
    if !errs.is_empty() {
        return Err(DlErr::plain(format!(
            "新版本校验失败: {}",
            errs.iter().take(3).cloned().collect::<Vec<_>>().join("; ")
        )));
    }
    write_version_meta(&staging, &json!(check.latest_semver), &json!(mf.version));
    let dest = versions_dir.join(target_id);
    if dest.exists() {
        let _ = std::fs::remove_dir_all(&dest);
    }
    std::fs::rename(&staging, &dest).map_err(|e| DlErr::plain(e.to_string()))?;
    job_set(json!({"phase": "activating", "message": "正在切换版本"}));
    handle.block_on(snapshot_db(db, data_dir, target_id));
    write_pointer(data_dir, target_id).map_err(|e| DlErr::plain(e.to_string()))?;
    write_boot(data_dir, target_id);
    let _ = prune_versions(data_dir, 2);
    job_set(json!({"phase": "ready", "percent": 100, "message": "更新完成，重启后生效"}));
    let _ = std::fs::remove_dir_all(&payload_dir);
    Ok(())
}

fn is_windows_executable(file: &Path) -> bool {
    let Ok(mut f) = std::fs::File::open(file) else {
        return false;
    };
    let mut head = [0u8; 2];
    f.read_exact(&mut head).is_ok() && &head == b"MZ"
}

fn encode_powershell_le(script: &str) -> String {
    use base64::Engine as _;
    let mut bytes: Vec<u8> = Vec::new();
    for u in script.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn run_installer(exe: &Path) -> &'static str {
    if !cfg!(windows) {
        return "skipped";
    }
    if std::env::var("COLANAS_UPDATE_NO_AUTORUN").ok().as_deref() == Some("1") {
        return "skipped";
    }
    if !is_windows_executable(exe) {
        return "skipped";
    }
    let script = [
        "$ErrorActionPreference = 'Stop'",
        "try {",
        "  $p = Start-Process -FilePath $env:COLANAS_SETUP -ArgumentList '/S' -Verb RunAs -PassThru -ErrorAction Stop",
        "} catch {",
        "  exit 1223",
        "}",
        "$p.WaitForExit()",
        "$code = $p.ExitCode",
        // 静默安装（/S）没有完成页，NSIS 不会自己启动新托盘壳；
        // 安装成功后由这里（普通用户权限的 PowerShell，而非提权的安装器）把新托盘壳拉起来。
        // 旧内核可能已被安装器结束，但本 PowerShell 进程会继续等安装器退出再执行这段。
        "if ($code -eq 0) {",
        "  $shell = $env:COLANAS_SHELL_EXE",
        "  if ($shell -and (Test-Path $shell)) {",
        "    Start-Sleep -Seconds 1",
        "    Start-Process -FilePath $shell -WorkingDirectory (Split-Path -Parent $shell)",
        "  }",
        "}",
        "exit $code",
    ]
    .join("\n");
    std::thread::sleep(std::time::Duration::from_secs(2));
    let status = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
            &encode_powershell_le(&script),
        ])
        .env("COLANAS_SETUP", exe)
        .env(
            "COLANAS_SHELL_EXE",
            std::env::var("COLANAS_SHELL_EXE").unwrap_or_default(),
        )
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    match status {
        Ok(s) => match s.code() {
            Some(0) => "launched",
            Some(1223) => "denied",
            _ => "failed",
        },
        Err(_) => "failed",
    }
}

fn spawn_rescue(data_dir: &Path) {
    if !cfg!(windows) {
        return;
    }
    let Ok(shell_exe) = std::env::var("COLANAS_SHELL_EXE") else {
        return;
    };
    let shell_exe = shell_exe.trim().to_string();
    if shell_exe.is_empty() || !Path::new(&shell_exe).exists() {
        return;
    }
    let port = std::env::var("PORT")
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
        .or_else(|| {
            read_json(&data_dir.join("config.json"))
                .and_then(|v| v.get("port").and_then(Value::as_u64))
                .map(|n| n as u16)
        })
        .filter(|n| *n > 0)
        .unwrap_or(7788);
    let script = format!(
        concat!(
            "$port = {port}\n",
            "$exe = $env:COLANAS_SHELL_EXE\n",
            "function Test-Port {{\n",
            "  try {{\n",
            "    $c = New-Object Net.Sockets.TcpClient\n",
            "    $c.Connect(\"127.0.0.1\", $port)\n",
            "    $c.Close()\n",
            "    return $true\n",
            "  }} catch {{ return $false }}\n",
            "}}\n",
            "function Test-Installer {{\n",
            "  return @(Get-Process | Where-Object {{ $_.ProcessName -like \"*Setup*\" }}).Count -gt 0\n",
            "}}\n",
            "$deathline = (Get-Date).AddSeconds(120)\n",
            "while ((Get-Date) -lt $deathline) {{\n",
            "  if (-not (Test-Port)) {{ break }}\n",
            "  Start-Sleep -Seconds 2\n",
            "}}\n",
            "if (Test-Port) {{ exit 0 }}\n",
            "$sawInstaller = $false\n",
            "$waitInstaller = (Get-Date).AddSeconds(90)\n",
            "while ((Get-Date) -lt $waitInstaller) {{\n",
            "  if (Test-Port) {{ exit 0 }}\n",
            "  if (Test-Installer) {{ $sawInstaller = $true; break }}\n",
            "  Start-Sleep -Seconds 1\n",
            "}}\n",
            "if ($sawInstaller) {{\n",
            "  $installerDeadline = (Get-Date).AddMinutes(6)\n",
            "  while ((Get-Date) -lt $installerDeadline) {{\n",
            "    if (Test-Port) {{ exit 0 }}\n",
            "    if (-not (Test-Installer)) {{ break }}\n",
            "    Start-Sleep -Seconds 1\n",
            "  }}\n",
            "}}\n",
            "Start-Sleep -Seconds 2\n",
            "if (Test-Port) {{ exit 0 }}\n",
            "if (Test-Path $exe) {{ Start-Process -FilePath $exe -WorkingDirectory (Split-Path -Parent $exe) }}\n",
        ),
        port = port
    );
    let encoded = encode_powershell_le(&script);
    let mut cmd = std::process::Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-WindowStyle",
        "Hidden",
        "-EncodedCommand",
        &encoded,
    ])
    .env("COLANAS_SHELL_EXE", &shell_exe)
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // 只用 CREATE_NO_WINDOW（隐藏控制台），不能叠加 DETACHED_PROCESS：
        // 实测 PowerShell 5.1 在 DETACHED_PROCESS 下会以退出码 0 立即退出、-EncodedCommand 根本不执行，
        // 完整更新的「救援」脚本从未真正跑起来。CREATE_NO_WINDOW 下脚本正常执行，
        // 且父进程（旧内核）退出后仍会继续等待安装器结束并拉起新托盘壳。
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    match cmd.spawn() {
        Ok(_) => tracing::info!(shell = %shell_exe, port, "update rescue armed"),
        Err(e) => tracing::warn!(error = %e, "update rescue spawn failed"),
    }
}

fn install_full(data_dir: &Path, _check: &CheckServerOut) -> Result<(), DlErr> {
    let manifest = load_manifest(data_dir, true).map_err(DlErr::plain)?;
    let full = manifest
        .get("components")
        .and_then(|c| c.get("server"))
        .and_then(|s| s.get("full"))
        .filter(|v| js_truthy(Some(v)))
        .cloned()
        .ok_or_else(|| DlErr::plain("清单里没有全量包"))?;
    let urls: Vec<String> = full
        .get("urls")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|v| js_to_string(Some(v))).collect())
        .unwrap_or_default();
    let name = urls
        .first()
        .and_then(|u| u.split('/').next_back())
        .filter(|s| !s.is_empty())
        .unwrap_or("ColaNasOs-Server-Setup.exe")
        .to_string();
    let dest = update_dir(data_dir).join("cache").join(&name);
    let br_val = full.get("br").filter(|v| js_truthy(Some(v)));
    let br_opt = br_val.map(|b| BrOpt {
        size: b
            .get("size")
            .filter(|v| !v.is_null())
            .map(|v| view_num(Some(v)) as i64),
        sha256: b
            .get("sha256")
            .map(|v| js_to_string(Some(v)))
            .filter(|s| !s.is_empty()),
    });
    let total_bytes = match br_opt.as_ref().and_then(|b| b.size) {
        Some(n) => n,
        None => view_num(full.get("size")) as i64,
    };
    job_set(json!({
        "phase": "downloading",
        "total": total_bytes,
        "asset": name,
        "message": "正在下载完整安装包",
    }));
    let size = full
        .get("size")
        .filter(|v| !v.is_null())
        .map(|v| view_num(Some(v)) as i64);
    let sha = nonempty_str(full.get("sha256"));
    let name_c = name.clone();
    download_asset(
        data_dir,
        &urls,
        &dest,
        size,
        sha.as_deref(),
        br_opt.as_ref(),
        sha.as_deref(),
        |p| on_download_progress((), p, &name_c, 0, total_bytes),
        &INSTALL_CANCEL,
    )?;
    job_set(json!({
        "phase": "installing",
        "percent": 100,
        "mode": "full",
        "message": "正在等待系统授权，请在弹出的窗口点「是」",
    }));
    spawn_rescue(data_dir);
    let result = run_installer(&dest);
    if result == "denied" {
        fail_job(
            DlErr::plain("系统授权被取消，安装程序没有运行（服务端仍在运行，可以再点一次）"),
            "retry",
        );
        return Ok(());
    }
    if result == "failed" {
        fail_job(
            DlErr::plain(format!("安装程序没能启动，请手动运行：{}", dest.display())),
            "manual",
        );
        return Ok(());
    }
    let launched = result == "launched";
    job_set(json!({
        "phase": "ready",
        "percent": 100,
        "message": if launched { "安装程序已启动，装完会自动把服务端启回来" } else { "安装包已就绪" },
        "hint": if launched { "auto".to_string() } else { dest.display().to_string() },
        "autoRun": launched,
        "mode": "full",
    }));
    Ok(())
}

fn install_failed_or_cancelled(e: DlErr) {
    if e.is_abort() {
        job_set(json!({"phase": "cancelled", "message": "已取消"}));
    } else {
        fail_job(e, "retry");
    }
}

fn run_install_blocking(
    data_dir: &Path,
    db: &colanas_db::Db,
    handle: &tokio::runtime::Handle,
    force: bool,
    mode: Option<String>,
) {
    if INSTALL_CANCEL.load(std::sync::atomic::Ordering::SeqCst) {
        job_set(json!({"phase": "cancelled", "message": "已取消"}));
        return;
    }
    let check = match check_server(data_dir, force) {
        Ok(c) => c,
        Err(e) => {
            fail_job(DlErr::plain(e), "retry");
            return;
        }
    };
    if !check.has_update || check.latest_version.is_none() {
        job_set(json!({"phase": "idle", "message": "已是最新版本"}));
        return;
    }
    let want = mode.unwrap_or_else(|| "auto".to_string());
    if want == "delta" && !check.delta_available {
        fail_job(
            DlErr::plain("这个版本没有可用的增量包（当前版本不在增量基线里），请用完整安装包"),
            "manual",
        );
        return;
    }
    let use_delta = want == "delta" || (want == "auto" && check.mode == "delta");
    let target_id = check.latest_id.clone().unwrap_or_default();
    job_set(json!({
        "targetId": target_id,
        "mode": if use_delta { "delta" } else { "full" },
    }));
    if check.needs_reshell {
        let shell = std::env::var("COLANAS_SHELL_VERSION").unwrap_or_default();
        let display = if shell.is_empty() {
            "未知".to_string()
        } else {
            shell
        };
        let min = if check.min_shell.is_empty() {
            "更新的外壳".to_string()
        } else {
            check.min_shell.clone()
        };
        fail_job(
            DlErr::plain(format!(
                "需要重装服务端（当前外壳 {display}，该版本要求 ≥ {min}）"
            )),
            "manual",
        );
        return;
    }
    const MB: i64 = 1024 * 1024;
    let need = if use_delta {
        (300 * MB).max(check.delta_bytes * 4 + 100 * MB)
    } else {
        (1200 * MB).max(check.full_bytes * 2 + 200 * MB)
    };
    let free = free_space_bytes(data_dir);
    if free > 0 && free < need {
        fail_job(
            DlErr::plain(format!(
                "磁盘空间不足（剩余 {} MB，至少需要 {} MB）",
                (free as f64 / MB as f64).round() as i64,
                (need as f64 / MB as f64).round() as i64
            )),
            "manual",
        );
        return;
    }
    if use_delta {
        match install_delta(data_dir, db, handle, &check, &target_id) {
            Ok(()) => {}
            Err(e) => {
                if e.is_abort() {
                    job_set(json!({"phase": "cancelled", "message": "已取消"}));
                    return;
                }
                let has_full = load_manifest(data_dir, false)
                    .ok()
                    .and_then(|m| {
                        m.get("components")
                            .and_then(|c| c.get("server"))
                            .and_then(|s| s.get("full"))
                            .and_then(|f| f.get("urls"))
                            .and_then(Value::as_array)
                            .map(|a| !a.is_empty())
                    })
                    .unwrap_or(false);
                if !has_full {
                    install_failed_or_cancelled(e);
                    return;
                }
                job_set(json!({
                    "phase": "preparing",
                    "percent": 0,
                    "loaded": 0,
                    "message": "增量包不可用，改用完整安装包",
                    "error": "",
                    "mode": "full",
                }));
                if let Err(e2) = install_full(data_dir, &check) {
                    install_failed_or_cancelled(e2);
                }
            }
        }
    } else if check.full_bytes > 0 {
        if let Err(e) = install_full(data_dir, &check) {
            install_failed_or_cancelled(e);
        }
    } else {
        fail_job(
            DlErr::plain("这个版本没有可用的增量包，也没有全量包"),
            "manual",
        );
    }
}

pub async fn update_install(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let can_write = req
        .extensions()
        .get::<AuthUser>()
        .map(|u| has_scope(&u.0, "system:write"))
        .unwrap_or(false);
    if !can_write {
        let err = ApiError::forbidden("需要 system:write")
            .with_extra("required", json!("system:write"))
            .with_extra("details", json!({"required": "system:write"}));
        return error_response(&err, &rid);
    }
    if INSTALL_BUSY.load(std::sync::atomic::Ordering::SeqCst) {
        return error_response(
            &ApiError::code(ErrorCode::Conflict, "已有更新任务在进行"),
            &rid,
        );
    }
    let body = body_json(&req);
    let force = bool_opt(body.get("force")).unwrap_or(false);
    let mode = body
        .get("mode")
        .and_then(Value::as_str)
        .filter(|m| matches!(*m, "auto" | "delta" | "full"))
        .map(|s| s.to_string());
    INSTALL_BUSY.store(true, std::sync::atomic::Ordering::SeqCst);
    INSTALL_CANCEL.store(false, std::sync::atomic::Ordering::SeqCst);
    {
        let mut job = idle_job();
        if let Some(o) = job.as_object_mut() {
            o.insert("phase".to_string(), json!("preparing"));
            o.insert("message".to_string(), json!("正在检查新版本"));
            let now = now_ms();
            o.insert("startedAt".to_string(), json!(now));
            o.insert("updatedAt".to_string(), json!(now));
        }
        if let Ok(mut j) = job_cell().lock() {
            *j = job.clone();
        }
        let initial = job;
        let data_dir = state.data_dir.clone();
        let db = state.db.clone();
        tokio::spawn(async move {
            let handle = tokio::runtime::Handle::current();
            let dd = data_dir.clone();
            let _ = tokio::task::spawn_blocking(move || {
                run_install_blocking(&dd, &db, &handle, force, mode);
            })
            .await;
            INSTALL_CANCEL.store(false, std::sync::atomic::Ordering::SeqCst);
            INSTALL_BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
        });
        json_ok(json!({"job": initial}))
    }
}

#[cfg(test)]
mod local_pc_update_tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "colanas-update-pc-{tag}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn candidate(semver: &str, code: i64) -> ClientCheckOut {
        ClientCheckOut {
            component: "client_pc".to_string(),
            has_update: true,
            latest_semver: semver.to_string(),
            latest_version_code: code,
            assets: Vec::new(),
            local: true,
            notes: json!({}),
        }
    }

    #[test]
    fn pc_local_candidate_reads_newest_exe_and_sidecar_meta() {
        let dir = temp_dir("cand");
        let old = dir.join("ColaNasOs-Client-1.15.5-Setup.exe");
        let cur = dir.join("ColaNasOs-Client-1.15.7-Setup.exe");
        std::fs::write(&old, b"old").unwrap();
        std::fs::write(&cur, b"new-installer").unwrap();
        std::fs::write(
            format!("{}.json", cur.to_string_lossy()),
            r#"{"semver":"1.15.8","versionCode":200,"notes":"本地 1.15.8"}"#,
        )
        .unwrap();
        // 子目录和卸载器都不能被选中
        let old_dir = dir.join("_old");
        std::fs::create_dir_all(&old_dir).unwrap();
        std::fs::write(old_dir.join("ColaNasOs-Client-9.9.9-Setup.exe"), b"x").unwrap();
        std::fs::write(dir.join("Uninstall ColaNasOs.exe"), b"x").unwrap();

        let cand = pc_candidate_in(&dir).expect("candidate");
        assert_eq!(cand.name, "ColaNasOs-Client-1.15.7-Setup.exe");
        assert_eq!(local_pc_semver(&cand), "1.15.8");
        assert_eq!(local_pc_version_code(&cand), 200);
        assert_eq!(cand.size, 13);
        assert_eq!(cand.sha256.len(), 64);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pc_local_candidate_parses_semver_from_filename() {
        let dir = temp_dir("name");
        let exe = dir.join("ColaNasOs-Client-1.16.0-Setup.exe");
        std::fs::write(&exe, b"x").unwrap();
        let cand = pc_candidate_in(&dir).expect("candidate");
        assert_eq!(local_pc_semver(&cand), "1.16.0");
        assert!(local_pc_is_newer(&cand, "1.15.6", 198));
        assert!(!local_pc_is_newer(&cand, "1.16.0", 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sha256_file_cached_reuses_and_invalidates_on_change() {
        let dir = temp_dir("sha");
        let f = dir.join("local-installer.exe");
        std::fs::write(&f, b"abc").unwrap();
        let h1 = sha256_file_cached(&f);
        assert_eq!(h1, sha256_file(&f));
        // 再取一次命中缓存，结果一致
        assert_eq!(sha256_file_cached(&f), h1);
        // 文件变化（size 变）后必须重算，不能返回旧哈希
        std::fs::write(&f, b"abcd").unwrap();
        let h2 = sha256_file_cached(&f);
        assert_eq!(h2, sha256_file(&f));
        assert_ne!(h1, h2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pc_remote_only_wins_when_version_is_higher() {
        let local = candidate("1.15.7", 198);
        let higher = candidate("1.15.8", 199);
        let lower = candidate("1.15.6", 198);
        let same = candidate("1.15.7", 198);
        assert!(pc_remote_higher(&higher, &local));
        assert!(!pc_remote_higher(&lower, &local));
        assert!(!pc_remote_higher(&same, &local));
        // 本地包没有合法 semver（local）时，线上数字版本更高应优先线上
        let local_raw = candidate("local", 0);
        assert!(pc_remote_higher(&higher, &local_raw));
    }
}

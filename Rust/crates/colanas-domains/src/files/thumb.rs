//! GET /api/v1/files/thumb：图片/视频缩略图（对齐 `thumb.ts` + `thumbs-cache.ts`）。
//!
//! 路径解析 / 缓存键 / `photo-thumbs.json` 设置 / 缓存命中直出（ETag / 304 / 占位图）/
//! 本进程 ffmpeg 生成（缺 ffmpeg 返回 503）/ 配额淘汰 / 旧平铺缓存迁移均已接入。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, OnceLock};

use axum::body::{Body, Bytes};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use base64::Engine as _;
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::js_number;
use colanas_http::state::KernelState;
use serde_json::{Map, Value, json};
use sha1::{Digest, Sha1};
use tokio_util::io::ReaderStream;

use super::download::matches_etag;
use super::fs_root::{
    absolute_input, files_root, http_error, is_absolute_input, relative_between, relative_in_root,
    resolve_abs, resolve_any_path, to_posix,
};

const IMAGE_EXT: &[&str] = &[
    "jpg", "jpeg", "png", "webp", "gif", "bmp", "tif", "tiff", "avif", "heic", "heif", "img",
];
const VIDEO_EXT: &[&str] = &[
    "mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv", "flv", "3gp", "mpg", "mpeg", "mts", "m2ts",
    "ogv",
];
const DEFAULT_VIDEO_AT: f64 = 0.5;
const DEFAULT_SIZE: f64 = 256.0;
const MIN_SIZE: f64 = 32.0;
const MAX_SIZE: f64 = 2048.0;

/// 最近一次前台缩略图请求时间（毫秒）；后台 320px 预热据此判断用户是否空闲。
static LAST_THUMB_REQUEST_AT: AtomicI64 = AtomicI64::new(0);

const PLACEHOLDER_B64: &str = "/9j/4AAQSkZJRgABAgAAAQABAAD//gAQTGF2YzYyLjI4LjEwMwD/2wBDAAgMDA4MDhAQEBAQEBMSExQUFBMTExMUFBQVFRUZGRkVFRUUFBUVGBgZGRscGxoaGRocHB4eHiQkIiIqKiszMz7/xABMAAEBAAAAAAAAAAAAAAAAAAAABwEBAQAAAAAAAAAAAAAAAAAAAAIQAQAAAAAAAAAAAAAAAAAAAAARAQAAAAAAAAAAAAAAAAAAAAD/wAARCABAAEADASIAAhEAAxEA/9oADAMBAAIRAxEAPwC2ALQAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA//Z";

fn placeholder_jpeg() -> Bytes {
    Bytes::from(
        base64::engine::general_purpose::STANDARD
            .decode(PLACEHOLDER_B64)
            .unwrap_or_default(),
    )
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct ThumbsSettings {
    pub dir: PathBuf,
    pub custom_dir: String,
    pub default_dir: PathBuf,
    pub concurrency: i64,
    pub max_bytes: i64,
}

const DEFAULT_MAX_BYTES: i64 = 10 * 1024 * 1024 * 1024;
const DEFAULT_CONCURRENCY: i64 = 8;

/// 对齐 TS `readThumbsSettings` 的进程内缓存：按 `photo-thumbs.json` 的 mtime 失效，
/// 避免每个缩略图请求都同步读配置、create_dir/stat 自定义缓存目录。
static SETTINGS_CACHE: OnceLock<Mutex<HashMap<String, (i128, ThumbsSettings)>>> = OnceLock::new();

fn settings_cache_key(data_dir: &str) -> i128 {
    let file = Path::new(data_dir).join("photo-thumbs.json");
    std::fs::metadata(&file)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as i128)
        .unwrap_or(-1)
}

fn invalidate_thumbs_settings(data_dir: &str) {
    if let Some(cache) = SETTINGS_CACHE.get() {
        cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(data_dir);
    }
}

fn clamp_i64(v: Option<f64>, min: i64, max: i64, fallback: i64) -> i64 {
    match v {
        Some(f) if f.is_finite() => f.round().clamp(min as f64, max as f64) as i64,
        _ => fallback,
    }
}

fn js_num(v: &Value) -> Option<f64> {
    let n = js_number(Some(v));
    if n.is_finite() { Some(n) } else { None }
}

/// TS `Math.max(0, Math.round(Number(cfg.maxBytes ?? DEFAULT_MAX_BYTES)) || 0)`：
/// 键缺失或显式 null 走默认值；非法字符串/NaN/负数得到 0（不限制）。
fn parse_max_bytes(raw: Option<&Value>) -> i64 {
    match raw {
        None | Some(Value::Null) => DEFAULT_MAX_BYTES,
        Some(v) => {
            let n = js_number(Some(v));
            if !n.is_finite() {
                return 0;
            }
            let rounded = n.round();
            if rounded.is_finite() && rounded > 0.0 {
                rounded as i64
            } else {
                0
            }
        }
    }
}

/// 读取 `photo-thumbs.json`（坏文件按默认；目录建不出来退回默认目录）
pub fn read_thumbs_settings(data_dir: &str) -> ThumbsSettings {
    let cache = SETTINGS_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mtime_key = settings_cache_key(data_dir);
    let cached = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(data_dir)
        .filter(|(k, _)| *k == mtime_key)
        .map(|(_, s)| s.clone());
    if let Some(s) = cached {
        return s;
    }
    let def = Path::new(data_dir).join("thumbs");
    let file = Path::new(data_dir).join("photo-thumbs.json");
    let mut dir_raw = String::new();
    let mut concurrency_raw: Option<f64> = None;
    let mut max_bytes = DEFAULT_MAX_BYTES;
    if let Ok(text) = std::fs::read_to_string(&file)
        && let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&text)
    {
        if let Some(Value::String(s)) = obj.get("dir") {
            dir_raw = s.trim().to_string();
        }
        concurrency_raw = obj.get("concurrency").and_then(js_num);
        max_bytes = parse_max_bytes(obj.get("maxBytes"));
    }
    let concurrency = clamp_i64(concurrency_raw, 1, 16, DEFAULT_CONCURRENCY);
    let mut dir = def.clone();
    if !dir_raw.is_empty() {
        let custom = Path::new(&dir_raw);
        if std::fs::create_dir_all(custom).is_ok()
            && std::fs::metadata(custom)
                .map(|m| m.is_dir())
                .unwrap_or(false)
        {
            dir = custom.to_path_buf();
        }
    }
    let _ = std::fs::create_dir_all(&dir);
    let settings = ThumbsSettings {
        dir,
        custom_dir: dir_raw,
        default_dir: def,
        concurrency,
        max_bytes,
    };
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(data_dir.to_string(), (mtime_key, settings.clone()));
    settings
}

fn read_stored_thumbs(data_dir: &str) -> Map<String, Value> {
    let file = Path::new(data_dir).join("photo-thumbs.json");
    match std::fs::read_to_string(&file) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(m)) => m,
            _ => Map::new(),
        },
        Err(_) => Map::new(),
    }
}

fn assert_usable_dir(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    let p = Path::new(trimmed);
    if !p.is_absolute() {
        return Err("必须是绝对路径".into());
    }
    if let Err(e) = std::fs::create_dir_all(p) {
        return Err(format!("目录不可写：{e}"));
    }
    let probe = p.join(format!(".write-test-{}", std::process::id()));
    if let Err(e) = std::fs::write(&probe, "ok") {
        return Err(format!("目录不可写：{e}"));
    }
    let _ = std::fs::remove_file(&probe);
    Ok(p.to_path_buf())
}

fn patch_num(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
        Some(Value::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
        Some(Value::Null) | None => Some(0.0),
        _ => None,
    }
}

/// 对齐 `writeThumbsSettings`：校验补丁、写 `photo-thumbs.json`（2 空格 + 换行）。
pub fn write_thumbs_settings(data_dir: &str, patch: &Value) -> Result<ThumbsSettings, String> {
    let mut cfg = read_stored_thumbs(data_dir);
    let Some(obj) = patch.as_object() else {
        return Ok(read_thumbs_settings(data_dir));
    };
    if let Some(dir_val) = obj.get("dir") {
        let raw = match dir_val {
            Value::Null => String::new(),
            Value::String(s) => s.trim().to_string(),
            other => colanas_core::json_util::js_string(Some(other))
                .trim()
                .to_string(),
        };
        if raw.is_empty() {
            cfg.remove("dir");
        } else {
            let usable = assert_usable_dir(&raw)?;
            cfg.insert(
                "dir".into(),
                Value::String(usable.to_string_lossy().to_string()),
            );
        }
    }
    if let Some(conv_val) = obj.get("concurrency") {
        let n = patch_num(Some(conv_val))
            .map(|x| x.round())
            .unwrap_or(f64::NAN);
        let v = if n.is_finite() {
            n.clamp(1.0, 16.0) as i64
        } else {
            DEFAULT_CONCURRENCY
        };
        cfg.insert("concurrency".into(), json!(v));
    }
    if let Some(mb_val) = obj.get("maxBytes") {
        let n = patch_num(Some(mb_val))
            .map(|x| x.round())
            .unwrap_or(f64::NAN);
        let v = if n.is_finite() && n >= 0.0 {
            n as i64
        } else {
            DEFAULT_MAX_BYTES
        };
        cfg.insert("maxBytes".into(), json!(v));
    }
    let file = Path::new(data_dir).join("photo-thumbs.json");
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(&Value::Object(cfg)).unwrap_or_else(|_| "{}".into())
    );
    std::fs::write(&file, text).map_err(|e| format!("写入缩略图配置失败：{e}"))?;
    invalidate_thumbs_settings(data_dir);
    Ok(read_thumbs_settings(data_dir))
}

/// 递归统计目录下文件数与总字节数（读失败跳过）。
pub fn thumbs_stats(dir: &Path) -> (i64, i64) {
    fn walk(d: &Path, files: &mut i64, bytes: &mut i64) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for ent in rd.flatten() {
            let Ok(ft) = ent.file_type() else { continue };
            let p = ent.path();
            if ft.is_dir() {
                walk(&p, files, bytes);
            } else if ft.is_file()
                && let Ok(st) = ent.metadata()
            {
                *bytes += st.len() as i64;
                *files += 1;
            }
        }
    }
    let mut files = 0i64;
    let mut bytes = 0i64;
    walk(dir, &mut files, &mut bytes);
    (files, bytes)
}

/// 对齐 `clearThumbs`：递归删除目录里的文件（保留目录结构），返回释放文件数/字节数。
pub fn clear_thumbs(dir: &Path) -> (i64, i64) {
    fn walk(d: &Path, files: &mut i64, bytes: &mut i64) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for ent in rd.flatten() {
            let Ok(ft) = ent.file_type() else { continue };
            let p = ent.path();
            if ft.is_dir() {
                walk(&p, files, bytes);
            } else if ft.is_file()
                && let Ok(st) = ent.metadata()
            {
                let size = st.len() as i64;
                if std::fs::remove_file(&p).is_ok() {
                    *files += 1;
                    *bytes += size;
                }
            }
        }
    }
    let mut files = 0i64;
    let mut bytes = 0i64;
    walk(dir, &mut files, &mut bytes);
    (files, bytes)
}

pub fn clamp_thumb_size(raw: Option<&Value>) -> f64 {
    let Some(v) = raw else { return DEFAULT_SIZE };
    // TS 先 Math.round(Number(input)) 再判 finite 与 <=0；0.1..0.4 舍入成 0 应回落 DEFAULT_SIZE
    let n = js_number(Some(v)).round();
    if !n.is_finite() || n <= 0.0 {
        return DEFAULT_SIZE;
    }
    n.clamp(MIN_SIZE, MAX_SIZE)
}

fn is_inside_dir(base: &Path, target: &Path) -> bool {
    let rel = relative_between(base, target);
    let s = rel.to_string_lossy().to_string();
    s.is_empty() || (!s.starts_with("..") && !rel.is_absolute())
}

fn ext_of(abs: &str) -> String {
    super::download::ext_lower(abs)
        .trim_start_matches('.')
        .to_string()
}

#[allow(dead_code)]
pub struct ThumbTarget {
    pub abs: String,
    pub rel: String,
    pub key: String,
    pub out: PathBuf,
    pub legacy_flat: PathBuf,
    pub legacy_sharded: PathBuf,
    pub dir: PathBuf,
    pub scope: &'static str,
    pub size: f64,
    pub at_sec: f64,
    pub settings: ThumbsSettings,
}

fn js_num_str(f: f64) -> String {
    if f.fract() == 0.0 && f.abs() < 1e15 {
        format!("{}", f as i64)
    } else {
        format!("{f}")
    }
}

fn opt_str(q: &Map<String, Value>, key: &str) -> Option<String> {
    match q.get(key) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Null) | None => None,
        Some(other) => Some(colanas_core::json_util::js_string(Some(other))),
    }
}

/// 解析缩略图请求的源文件与缓存路径
pub async fn thumb_target(data_dir: &str, q: &Map<String, Value>) -> Result<ThumbTarget, ApiError> {
    let Some(input_path) = opt_str(q, "path") else {
        return Err(http_error(400, "path required"));
    };
    let scope: &'static str = if opt_str(q, "scope").as_deref() == Some("video") {
        "video"
    } else {
        "photo"
    };
    let size = clamp_thumb_size(q.get("size"));
    let root = files_root();
    let abs: String;
    let rel: String;
    let abs_p: PathBuf;
    let mut own_cache = false;
    match relative_in_root(&root, Some(&input_path)) {
        Ok((a, r)) => {
            abs = a;
            rel = r;
            abs_p = Path::new(&abs).to_path_buf();
        }
        Err(e) => {
            if !is_absolute_input(Some(&input_path)) {
                return Err(e);
            }
            let direct = resolve_abs(&absolute_input(&input_path));
            own_cache = is_inside_dir(Path::new(data_dir), &direct);
            if !own_cache {
                resolve_any_path(&root, Some(&input_path))?;
            }
            abs = direct.to_string_lossy().to_string();
            rel = to_posix(&relative_between(Path::new(&root), &direct).to_string_lossy());
            abs_p = direct;
        }
    }
    let ext = ext_of(&abs);
    let is_video = VIDEO_EXT.contains(&ext.as_str());
    if !own_cache && !IMAGE_EXT.contains(&ext.as_str()) && !is_video {
        return Err(http_error(
            400,
            &format!(
                "unsupported thumbnail source: .{}",
                if ext.is_empty() { "unknown" } else { &ext }
            ),
        ));
    }
    let raw_at = q.get("at").map(|v| js_number(Some(v))).unwrap_or(f64::NAN);
    let at_sec = if is_video {
        if raw_at.is_finite() && raw_at > 0.0 {
            raw_at.min(10800.0)
        } else {
            DEFAULT_VIDEO_AT
        }
    } else {
        0.0
    };

    let st = match tokio::fs::metadata(&abs_p).await {
        Ok(st) => st,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(http_error(404, "path not found"));
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err(http_error(403, "permission denied"));
        }
        Err(e) => return Err(ApiError::internal(e.to_string())),
    };
    if st.is_dir() {
        return Err(http_error(400, "path is a directory"));
    }
    let mtime_ms = st
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0);
    let material = format!(
        "{}|{}|{}|{}|{}",
        rel,
        js_num_str(size),
        st.len(),
        mtime_ms.floor() as i64,
        js_num_str(at_sec)
    );
    let mut h = Sha1::new();
    h.update(material.as_bytes());
    let key = hex::encode(h.finalize());
    let settings = read_thumbs_settings(data_dir);
    let dir = settings.dir.clone();
    let prefix = &key[..2];
    let out = dir
        .join(scope)
        .join(format!("{}px", js_num_str(size)))
        .join(prefix)
        .join(format!("{key}.jpg"));
    let legacy_flat = dir.join(format!("{key}.jpg"));
    let legacy_sharded = dir.join("legacy").join(prefix).join(format!("{key}.jpg"));
    Ok(ThumbTarget {
        abs,
        rel,
        key,
        out,
        legacy_flat,
        legacy_sharded,
        dir,
        scope,
        size,
        at_sec,
        settings,
    })
}

async fn existing_thumb_path(t: &ThumbTarget) -> Option<PathBuf> {
    for p in [&t.out, &t.legacy_flat, &t.legacy_sharded] {
        if tokio::fs::metadata(p).await.is_ok() {
            return Some(p.clone());
        }
    }
    None
}

fn collect_thumb_files(dir: &Path, out: &mut Vec<(PathBuf, u64, i64)>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for ent in rd.flatten() {
        let Ok(ft) = ent.file_type() else {
            continue;
        };
        if ft.is_dir() {
            collect_thumb_files(&ent.path(), out);
        } else if ft.is_file()
            && let Ok(st) = ent.metadata()
        {
            let mtime = st
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            out.push((ent.path(), st.len(), mtime));
        }
    }
}

/// `thumbs-cache.ts#scheduleEvict` 的同步执行体：超配额时按 mtime 从旧到新删到配额 90%。
/// 返回 None 表示总大小未超配额（无需记录淘汰日志）。
fn evict_thumbs_dir(dir: &Path, max_bytes: i64) -> Option<(u64, usize)> {
    let mut entries: Vec<(PathBuf, u64, i64)> = Vec::new();
    collect_thumb_files(dir, &mut entries);
    let bytes: u64 = entries.iter().map(|e| e.1).sum();
    let mut total = bytes;
    if max_bytes <= 0 || total <= max_bytes as u64 {
        return None;
    }
    let target = ((max_bytes as f64) * 0.9).floor().max(0.0) as u64;
    entries.sort_by_key(|e| e.2);
    let mut removed = 0usize;
    for (abs, size, _) in entries {
        if total <= target {
            break;
        }
        if std::fs::remove_file(&abs).is_ok() {
            total = total.saturating_sub(size);
            removed += 1;
        }
    }
    Some((bytes.saturating_sub(total), removed))
}

static EVICT_STATE: std::sync::OnceLock<std::sync::Mutex<(bool, i64)>> = std::sync::OnceLock::new();

fn schedule_evict(settings: &ThumbsSettings) {
    if settings.max_bytes <= 0 {
        return;
    }
    let now = now_millis();
    let state = EVICT_STATE.get_or_init(|| std::sync::Mutex::new((false, 0)));
    {
        let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
        if g.0 || now - g.1 < 5 * 60_000 {
            return;
        }
        g.0 = true;
        g.1 = now;
    }
    let dir = settings.dir.clone();
    let max_bytes = settings.max_bytes;
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        if let Ok(mut g) = state.lock() {
            g.0 = false;
        }
        return;
    };
    handle.spawn(async move {
        let dir_log = dir.to_string_lossy().to_string();
        let res = tokio::task::spawn_blocking(move || evict_thumbs_dir(&dir, max_bytes)).await;
        match res {
            Ok(Some((freed, removed))) => {
                tracing::info!(
                    dir = %dir_log,
                    freed_mb = (freed as f64 / 1_048_576.0).round() as i64,
                    removed,
                    "thumbs cache evicted"
                );
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(err = %e, "thumbs cache evict failed"),
        }
        let state = EVICT_STATE.get_or_init(|| std::sync::Mutex::new((false, 0)));
        let mut g = state.lock().unwrap_or_else(|e| e.into_inner());
        g.0 = false;
    });
}

/// TS sendPlaceholder(reply, state)：在已设置 ETag / Cache-Control 的同一响应上
/// 覆盖为 200 JPEG 占位图并补 x-colanas-thumb（不能新建响应丢掉外层缓存头）。
fn with_placeholder(mut res: Response, state: &'static str, bytes: Bytes) -> Response {
    *res.status_mut() = StatusCode::OK;
    res.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
    res.headers_mut().insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&bytes.len().to_string())
            .unwrap_or_else(|_| HeaderValue::from_static("0")),
    );
    res.headers_mut()
        .insert("x-colanas-thumb", HeaderValue::from_static(state));
    *res.body_mut() = Body::from(bytes);
    res
}

/// GET /files/thumb handler
pub async fn thumb_response(
    state: &KernelState,
    q: &Map<String, Value>,
    if_none_match: Option<&str>,
    _trace_id: &str,
) -> Result<Response, ApiError> {
    LAST_THUMB_REQUEST_AT.store(now_millis(), Ordering::Relaxed);
    let target = thumb_target(&state.data_dir.to_string_lossy(), q).await?;
    let etag = format!("\"{}\"", target.key);
    let cached_path = existing_thumb_path(&target).await;
    let cached = cached_path.is_some();
    state.cache.record("files.thumb", cached);

    let mut res = Response::new(Body::empty());
    res.headers_mut().insert(
        header::ETAG,
        HeaderValue::from_str(&etag).unwrap_or_else(|_| HeaderValue::from_static("")),
    );
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=86400"),
    );

    if cached
        && let Some(inm) = if_none_match
        && matches_etag(inm, &etag)
    {
        *res.status_mut() = StatusCode::NOT_MODIFIED;
        return Ok(res);
    }

    if let Some(path) = cached_path {
        // 命中就刷新 mtime（LRU：配额淘汰按 mtime 挑最旧的删）；touch + stat 移出异步线程
        let path_c = path.clone();
        let st = tokio::task::spawn_blocking(move || {
            let now = std::time::SystemTime::now();
            if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&path_c) {
                let _ = f.set_modified(now);
            }
            std::fs::metadata(&path_c).ok()
        })
        .await
        .unwrap_or(None);
        let Some(st) = st else {
            return Ok(with_placeholder(res, "placeholder", placeholder_jpeg()));
        };
        let Ok(file) = tokio::fs::File::open(&path).await else {
            return Ok(with_placeholder(res, "placeholder", placeholder_jpeg()));
        };
        *res.status_mut() = StatusCode::OK;
        res.headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
        res.headers_mut().insert(
            header::CONTENT_LENGTH,
            HeaderValue::from_str(&st.len().to_string())
                .unwrap_or_else(|_| HeaderValue::from_static("0")),
        );
        *res.body_mut() = Body::from_stream(ReaderStream::new(file));
        return Ok(res);
    }

    // 未命中：缺 ffmpeg / sidecar → 503 unavailable（与 TS 一致）
    if !media_available() {
        return Ok(with_unavailable(res));
    }
    // 失败负缓存（24h）：坏图不重复起 ffmpeg，直接返回占位图
    if fail_cached(&target.key) {
        return Ok(with_placeholder(
            res,
            "placeholder-cached",
            placeholder_jpeg(),
        ));
    }
    if let Some(parent) = target.out.parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }
    let tmp = PathBuf::from(format!(
        "{}.{}-{}.tmp.jpg",
        target.out.to_string_lossy(),
        std::process::id(),
        now_millis()
    ));
    // 对齐 TS `files/thumb.ts`：看门狗重操作归因 enterBusy('thumb') / leaveBusy('thumb')
    let _wd_busy = colanas_core::watchdog::busy_guard("thumb");
    match generate_thumb(
        &target.abs,
        &tmp.to_string_lossy(),
        js_num_str(target.size),
        if target.at_sec > 0.0 {
            Some(js_num_str(target.at_sec))
        } else {
            None
        },
    )
    .await
    {
        Ok(()) => {
            fail_forget(&target.key);
            if let Err(e) = tokio::fs::rename(&tmp, &target.out).await {
                let _ = tokio::fs::remove_file(&tmp).await;
                fail_record(&target.key);
                let _ = e;
                return Ok(with_placeholder(res, "placeholder", placeholder_jpeg()));
            }
            schedule_evict(&target.settings);
            match serve_jpeg(&target.out).await {
                Some((file_body, len)) => {
                    *res.status_mut() = StatusCode::OK;
                    res.headers_mut()
                        .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
                    res.headers_mut().insert(
                        header::CONTENT_LENGTH,
                        HeaderValue::from_str(&len.to_string())
                            .unwrap_or_else(|_| HeaderValue::from_static("0")),
                    );
                    *res.body_mut() = file_body;
                    Ok(res)
                }
                None => Ok(with_placeholder(res, "placeholder", placeholder_jpeg())),
            }
        }
        Err(_) => {
            let _ = tokio::fs::remove_file(&tmp).await;
            fail_record(&target.key);
            Ok(with_placeholder(res, "placeholder", placeholder_jpeg()))
        }
    }
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// TS `reply.code(503).send({ error, message })`：复用已带 ETag/Cache-Control 的响应，
/// 只改状态、内容类型与 JSON 正文（不附 code/traceId，Fastify 直接发送该对象）。
fn with_unavailable(mut res: Response) -> Response {
    *res.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    *res.body_mut() = Body::from(
        serde_json::to_vec(&json!({
            "error": ErrorCode::Unavailable.as_str(),
            "message": "缩略图不可用：未找到 ffmpeg 或 media sidecar（npm run ffmpeg:fetch）",
        }))
        .unwrap_or_default(),
    );
    res
}

async fn serve_jpeg(path: &Path) -> Option<(Body, u64)> {
    let st = tokio::fs::metadata(path).await.ok()?;
    let file = tokio::fs::File::open(path).await.ok()?;
    Some((Body::from_stream(ReaderStream::new(file)), st.len()))
}

// ---------------------------------------------------------------------------
// ffmpeg 缩略图（对齐 `sidecars/media/main.js::thumb` 的三段回退链）
// 说明：完整 media 能力（转码 / HLS / 图集）在 P3-T1 落到 colanas-media；这里先只做 files/thumb 所需的最小生成。
// ---------------------------------------------------------------------------

fn ffmpeg_exe_name() -> &'static str {
    if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    }
}

/// 候选顺序：`COLANAS_FFMPEG` → `vendor/ffmpeg/ffmpeg[.exe]` → `vendor/ffmpeg/bin/ffmpeg[.exe]`
/// （`COLANAS_FFMPEG_ALLOW_PATH=1` 才回落 PATH）
fn resolve_ffmpeg() -> Option<String> {
    let mut list: Vec<String> = Vec::new();
    if let Ok(env) = std::env::var("COLANAS_FFMPEG") {
        let t = env.trim();
        if !t.is_empty() {
            list.push(t.to_string());
        }
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let name = ffmpeg_exe_name();
    let vendor = cwd.join("vendor").join("ffmpeg");
    list.push(vendor.join(name).to_string_lossy().to_string());
    list.push(vendor.join("bin").join(name).to_string_lossy().to_string());
    let mut starts: Vec<std::path::PathBuf> = vec![cwd];
    if let Ok(exe) = std::env::current_exe() {
        starts.push(exe);
    }
    for start in starts {
        for anc in start.ancestors().skip(1).take(7) {
            list.push(anc.join("ffmpeg").join(name).to_string_lossy().to_string());
            list.push(
                anc.join("resources")
                    .join("ffmpeg")
                    .join(name)
                    .to_string_lossy()
                    .to_string(),
            );
            list.push(
                anc.join("vendor")
                    .join("ffmpeg")
                    .join(name)
                    .to_string_lossy()
                    .to_string(),
            );
        }
    }
    if std::env::var("COLANAS_FFMPEG_ALLOW_PATH").as_deref() == Ok("1") {
        list.push(ffmpeg_exe_name().to_string());
    }
    for bin in list {
        let p = Path::new(&bin);
        if p.is_absolute() {
            if p.exists() {
                return Some(bin);
            }
        } else if std::env::var("COLANAS_FFMPEG_ALLOW_PATH").as_deref() == Ok("1") {
            return Some(bin);
        }
    }
    None
}

/// 依赖是否具备：Rust 缩略图直接调 ffmpeg，不再依赖 media sidecar 脚本；保留禁用开关语义。
pub(crate) fn media_available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        if std::env::var("COLANAS_MEDIA_SIDECAR_DISABLED").as_deref() == Ok("1") {
            return false;
        }
        resolve_ffmpeg().is_some()
    })
}

fn fail_map() -> &'static std::sync::Mutex<std::collections::HashMap<String, i64>> {
    static MAP: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, i64>>> =
        std::sync::OnceLock::new();
    MAP.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn fail_cached(key: &str) -> bool {
    let now = now_millis();
    let map = fail_map().lock().unwrap_or_else(|e| e.into_inner());
    map.get(key).map(|until| *until > now).unwrap_or(false)
}

fn fail_record(key: &str) {
    let until = now_millis() + 24 * 3600 * 1000;
    let mut map = fail_map().lock().unwrap_or_else(|e| e.into_inner());
    if map.len() > 5000 {
        map.clear();
    }
    map.insert(key.to_string(), until);
}

fn fail_forget(key: &str) {
    let mut map = fail_map().lock().unwrap_or_else(|e| e.into_inner());
    map.remove(key);
}

/// 最近一次前台缩略图请求时间（毫秒，0 表示尚未有请求）。
pub(crate) fn thumb_last_request_at() -> i64 {
    LAST_THUMB_REQUEST_AT.load(Ordering::Relaxed)
}

/// 后台预热单张 320px 缩略图（对齐 TS `warmThumbCache`）：
/// 已存在（含 legacy 兼容路径）返回 `cached`；缺 ffmpeg / 路径无效 / 失败返回 `skipped`。
pub(crate) async fn warm_thumb_cache(
    state: &KernelState,
    input_path: &str,
    size: f64,
) -> &'static str {
    let mut q = Map::new();
    q.insert("path".to_string(), Value::String(input_path.to_string()));
    q.insert("size".to_string(), json!(size));
    q.insert("scope".to_string(), Value::String("photo".to_string()));
    let Ok(target) = thumb_target(&state.data_dir.to_string_lossy(), &q).await else {
        return "skipped";
    };
    if existing_thumb_path(&target).await.is_some() {
        return "cached";
    }
    if !media_available() || fail_cached(&target.key) {
        return "skipped";
    }
    if let Some(parent) = target.out.parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }
    let tmp = PathBuf::from(format!(
        "{}.{}-{}.tmp.jpg",
        target.out.to_string_lossy(),
        std::process::id(),
        now_millis()
    ));
    // 对齐 TS `files/thumb.ts`：看门狗重操作归因 enterBusy('thumb') / leaveBusy('thumb')
    let _wd_busy = colanas_core::watchdog::busy_guard("thumb");
    match generate_thumb(
        &target.abs,
        &tmp.to_string_lossy(),
        js_num_str(target.size),
        None,
    )
    .await
    {
        Ok(()) => match tokio::fs::rename(&tmp, &target.out).await {
            Ok(()) => {
                fail_forget(&target.key);
                schedule_evict(&target.settings);
                "generated"
            }
            Err(_) => {
                let _ = tokio::fs::remove_file(&tmp).await;
                fail_record(&target.key);
                "skipped"
            }
        },
        Err(_) => {
            let _ = tokio::fs::remove_file(&tmp).await;
            fail_record(&target.key);
            "skipped"
        }
    }
}

/// 把缓存根目录里的旧平铺 `<32位hex>.jpg` 移到 `legacy/<前两位>/`（对齐 TS `migrateLegacyFlatThumbs`）。
/// 只移动不删除，失败跳过；可在后台反复调用。
pub(crate) fn migrate_legacy_flat_thumbs(data_dir: &str) -> usize {
    let settings = read_thumbs_settings(data_dir);
    let Ok(rd) = std::fs::read_dir(&settings.dir) else {
        return 0;
    };
    let mut moved = 0usize;
    for ent in rd.flatten() {
        let Ok(ft) = ent.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }
        let Ok(name) = ent.file_name().into_string() else {
            continue;
        };
        if name.len() != 36 || !name[32..].eq_ignore_ascii_case(".jpg") {
            continue;
        }
        let stem = &name[..32];
        if !stem.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let prefix = &name[..2];
        let dest_dir = settings.dir.join("legacy").join(prefix);
        let dest = dest_dir.join(&name);
        if dest.exists() {
            continue;
        }
        if std::fs::create_dir_all(&dest_dir).is_err() {
            continue;
        }
        if std::fs::rename(ent.path(), &dest).is_ok() {
            moved += 1;
        }
    }
    moved
}

async fn run_ffmpeg_capture(bin: &str, args: &[String]) -> Result<(), String> {
    use tokio::process::Command;
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW（windowsHide）
    let fut = cmd.output();
    let out = match tokio::time::timeout(std::time::Duration::from_secs(60), fut).await {
        Ok(Ok(o)) => o,
        Ok(Err(e)) => return Err(e.to_string()),
        Err(_) => return Err("ffmpeg timeout".to_string()),
    };
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).to_string())
    }
}

/// 三段回退：①指定 at（快速定位）→ ②从 0 秒 → ③加 `-err_detect ignore_err`
async fn generate_thumb(
    src: &str,
    dst: &str,
    size: String,
    at: Option<String>,
) -> Result<(), String> {
    let Some(bin) = resolve_ffmpeg() else {
        return Err("ffmpeg not found".to_string());
    };
    let attempts: [(Option<String>, bool); 3] = [(at.clone(), false), (None, false), (None, true)];
    let mut first_err: Option<String> = None;
    for (i, (at_i, tolerant)) in attempts.iter().enumerate() {
        let _ = tokio::fs::remove_file(dst).await;
        let mut args: Vec<String> = vec![
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
            "-y".into(),
        ];
        if *tolerant {
            args.push("-err_detect".into());
            args.push("ignore_err".into());
        }
        if let Some(t) = at_i {
            let tv: f64 = t.parse().unwrap_or(0.0);
            if tv > 0.0 {
                args.push("-ss".into());
                args.push(t.clone());
            }
        }
        args.push("-i".into());
        args.push(src.to_string());
        args.push("-vf".into());
        args.push(format!("scale={size}:-2:flags=lanczos,format=yuvj420p"));
        args.push("-frames:v".into());
        args.push("1".into());
        args.push("-update".into());
        args.push("1".into());
        args.push("-q:v".into());
        args.push("4".into());
        args.push(dst.to_string());
        let res = run_ffmpeg_capture(&bin, &args).await;
        match res {
            Ok(()) => {
                if tokio::fs::metadata(dst)
                    .await
                    .map(|m| m.len() > 0)
                    .unwrap_or(false)
                {
                    return Ok(());
                }
                if first_err.is_none() {
                    first_err = Some("thumb output missing or empty".to_string());
                }
            }
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
        let _ = i;
    }
    Err(format!(
        "thumb failed after 3 attempts: {}",
        first_err.unwrap_or_default()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_max_bytes_cases() {
        assert_eq!(parse_max_bytes(None), DEFAULT_MAX_BYTES);
        assert_eq!(parse_max_bytes(Some(&Value::Null)), DEFAULT_MAX_BYTES);
        assert_eq!(parse_max_bytes(Some(&json!(1234.6))), 1235);
        assert_eq!(parse_max_bytes(Some(&json!(0))), 0);
        assert_eq!(parse_max_bytes(Some(&json!(-5))), 0);
        assert_eq!(parse_max_bytes(Some(&json!("100"))), 100);
        assert_eq!(parse_max_bytes(Some(&json!("abc"))), 0);
    }

    #[test]
    fn evict_removes_oldest_until_ninety_percent() {
        let base = std::env::temp_dir().join(format!(
            "colanas-thumb-evict-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let sub = base.join("a");
        std::fs::create_dir_all(&sub).unwrap();
        for (name, age_secs) in [("old.jpg", 300u64), ("mid.jpg", 200), ("new.jpg", 100)] {
            let p = sub.join(name);
            std::fs::write(&p, vec![b'x'; 100]).unwrap();
            let t = std::time::SystemTime::UNIX_EPOCH
                + std::time::Duration::from_secs(1_700_000_000 - age_secs);
            let f = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
            f.set_modified(t).unwrap();
        }
        assert!(evict_thumbs_dir(&base, 1000).is_none());
        let (freed, removed) = evict_thumbs_dir(&base, 200).unwrap();
        assert_eq!(removed, 2);
        assert_eq!(freed, 200);
        assert!(!sub.join("old.jpg").exists());
        assert!(!sub.join("mid.jpg").exists());
        assert!(sub.join("new.jpg").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn unavailable_keeps_cache_headers_and_shape() {
        let mut res = Response::new(Body::empty());
        res.headers_mut()
            .insert(header::ETAG, HeaderValue::from_static("\"abc\""));
        res.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=86400"),
        );
        let out = with_unavailable(res);
        assert_eq!(out.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            out.headers()
                .get(header::ETAG)
                .and_then(|v| v.to_str().ok()),
            Some("\"abc\"")
        );
        assert_eq!(
            out.headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("private, max-age=86400")
        );
        let bytes = axum::body::to_bytes(out.into_body(), 4096).await.unwrap();
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        let obj = v.as_object().unwrap();
        assert_eq!(obj.len(), 2);
        assert_eq!(obj["error"], "unavailable");
        assert!(obj["message"].as_str().unwrap().contains("缩略图不可用"));
    }

    #[test]
    fn clamp_thumb_size_rounds_before_zero_check() {
        assert_eq!(clamp_thumb_size(None), DEFAULT_SIZE);
        assert_eq!(clamp_thumb_size(Some(&Value::Null)), DEFAULT_SIZE);
        assert_eq!(clamp_thumb_size(Some(&json!(0.4))), DEFAULT_SIZE);
        assert_eq!(clamp_thumb_size(Some(&json!("0.2"))), DEFAULT_SIZE);
        assert_eq!(clamp_thumb_size(Some(&json!(0.5))), MIN_SIZE);
        assert_eq!(clamp_thumb_size(Some(&json!(10))), MIN_SIZE);
        assert_eq!(clamp_thumb_size(Some(&json!(320.6))), 321.0);
        assert_eq!(clamp_thumb_size(Some(&json!(99999))), MAX_SIZE);
        assert_eq!(clamp_thumb_size(Some(&json!(-5))), DEFAULT_SIZE);
        assert_eq!(clamp_thumb_size(Some(&json!("abc"))), DEFAULT_SIZE);
    }
}

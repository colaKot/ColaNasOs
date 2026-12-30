//! sync 域（迁移自 `src/modules/sync/`）：23 条路由。
//!
//! 对齐 jobs / tasks / versions 三个 TS 子模块；三向比对纯算法在 `sync_plan`，历史版本库在 `sync_versions`。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Once};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::extract::{Path as AxumPath, Request, State};
use axum::response::Response;
use axum::routing::{get, post};
use colanas_core::access_policy::{
    check_path_access, effective_path_rules, is_full_access, read_policy,
};
use colanas_core::auth::TokenPayload;
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::js_number;
use colanas_http::meta::{BodyMode, RouteMeta};
use colanas_http::query::parse_query;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::{AuthUser, KernelState};
use colanas_http::{body_json, request_id_of, take_body_json};
use rusqlite::params;
use serde_json::{Value, json};

use crate::files::fs_root::{
    absolute_input, files_root, is_absolute_input, lexical_clean, resolve_abs, resolve_in_root,
};
use crate::integrations::{js_to_string, js_truthy};
use crate::sync_plan::{PlanOptions, SyncEntry, build_plan};
use crate::sync_versions::{
    ListOpts, clear_versions, delete_versions, list_versions, prune_all, prune_versions,
    restore_version, snapshot, versions_root,
};

const ERROR_SCHEMAS_400: &[u16] = &[400];
const ERROR_SCHEMAS_404: &[u16] = &[404];
const ERROR_SCHEMAS_400_404: &[u16] = &[400, 404];
const ERROR_SCHEMAS_400_403: &[u16] = &[400, 403];
const ERROR_SCHEMAS_403_404: &[u16] = &[403, 404];

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn rand_b64url(n: usize) -> String {
    use base64::Engine as _;
    let mut buf: Vec<u8> = Vec::new();
    while buf.len() < n {
        buf.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    buf.truncate(n);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf)
}

fn num_json(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() < 9.0e15 {
        json!(v as i64)
    } else if !v.is_finite() {
        Value::Null
    } else {
        json!(v)
    }
}

fn field_str(body: &Value, key: &str) -> String {
    js_to_string(body.get(key))
}

fn field_truthy(body: &Value, key: &str) -> bool {
    js_truthy(body.get(key))
}

/// `resolveRemoteDir`：空白 / `.` / `/` → 文件根；绝对路径（盘符 / UNC）直通；相对路径在根内解析
pub fn resolve_remote_dir(input: Option<&str>) -> Result<String, ApiError> {
    let raw = input.unwrap_or("").trim();
    if raw.is_empty() || raw == "." || raw == "/" {
        return Ok(files_root());
    }
    if is_absolute_input(Some(raw)) {
        let abs = resolve_abs(&absolute_input(raw));
        return Ok(abs.to_string_lossy().to_string());
    }
    resolve_in_root(&files_root(), Some(raw))
}

// ---------------------------------------------------------------------------
// 同步任务行与配置解析
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct TaskRow {
    pub id: String,
    pub uid: String,
    pub client_id: String,
    pub name: String,
    pub device_id: String,
    pub device_name: String,
    pub mode: String,
    pub status: String,
    pub local_dir: String,
    pub remote_dir: String,
    pub include_json: String,
    pub exclude_json: String,
    pub include_remote_json: String,
    pub exclude_remote_json: String,
    pub filter_json: String,
    pub sync_json: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub last_run_at: Option<i64>,
    pub last_error: Option<String>,
}

pub(crate) fn row_from_conn(r: &rusqlite::Row<'_>) -> rusqlite::Result<TaskRow> {
    Ok(TaskRow {
        id: r.get("id")?,
        uid: r.get("uid")?,
        client_id: r.get("client_id")?,
        name: r.get("name").unwrap_or_default(),
        device_id: r.get("device_id")?,
        device_name: r.get("device_name").unwrap_or_default(),
        mode: r.get("mode")?,
        status: r.get("status")?,
        local_dir: r.get("local_dir")?,
        remote_dir: r.get("remote_dir")?,
        include_json: r.get("include_json").unwrap_or_default(),
        exclude_json: r.get("exclude_json").unwrap_or_default(),
        include_remote_json: r.get("include_remote_json").unwrap_or_default(),
        exclude_remote_json: r.get("exclude_remote_json").unwrap_or_default(),
        filter_json: r.get("filter_json").unwrap_or_default(),
        sync_json: r.get("sync_json").unwrap_or_default(),
        created_at: r.get("created_at")?,
        updated_at: r.get("updated_at")?,
        last_run_at: r.get("last_run_at").unwrap_or(None),
        last_error: r.get("last_error").unwrap_or(None),
    })
}

#[derive(Debug, Clone)]
pub struct FilterConfig {
    pub exclude_small_enabled: bool,
    pub exclude_small_size: f64,
    pub exclude_small_unit: String,
    pub exclude_large_enabled: bool,
    pub exclude_large_size: f64,
    pub exclude_large_unit: String,
    pub exclude_hidden: bool,
    pub exclude_extension_enabled: bool,
    pub exclude_extensions: Vec<String>,
}

impl Default for FilterConfig {
    fn default() -> Self {
        Self {
            exclude_small_enabled: false,
            exclude_small_size: 0.0,
            exclude_small_unit: "KB".into(),
            exclude_large_enabled: false,
            exclude_large_size: 0.0,
            exclude_large_unit: "MB".into(),
            exclude_hidden: false,
            exclude_extension_enabled: false,
            exclude_extensions: Vec::new(),
        }
    }
}

impl FilterConfig {
    pub fn to_json(&self) -> Value {
        json!({
            "excludeSmallEnabled": self.exclude_small_enabled,
            "excludeSmallSize": num_json(self.exclude_small_size),
            "excludeSmallUnit": self.exclude_small_unit,
            "excludeLargeEnabled": self.exclude_large_enabled,
            "excludeLargeSize": num_json(self.exclude_large_size),
            "excludeLargeUnit": self.exclude_large_unit,
            "excludeHidden": self.exclude_hidden,
            "excludeExtensionEnabled": self.exclude_extension_enabled,
            "excludeExtensions": self.exclude_extensions,
        })
    }
}

fn parse_filter_raw(raw: &str) -> FilterConfig {
    let v: Value = serde_json::from_str(raw).unwrap_or_else(|_| json!({}));
    let obj = v.as_object();
    let truthy = |k: &str| obj.and_then(|o| o.get(k)) == Some(&Value::Bool(true));
    let num_or_zero = |k: &str| -> f64 {
        let n = js_number(obj.and_then(|o| o.get(k)));
        if !n.is_finite() || n == 0.0 {
            0.0
        } else {
            n.max(0.0)
        }
    };
    let unit = |k: &str, def: &str, allow_gb: bool| -> String {
        match obj.and_then(|o| o.get(k)).and_then(|v| v.as_str()) {
            Some(u @ ("KB" | "MB" | "GB")) => {
                if allow_gb || u != "GB" {
                    u.to_string()
                } else {
                    def.to_string()
                }
            }
            _ => def.to_string(),
        }
    };
    let exts: Vec<String> = match obj.and_then(|o| o.get("excludeExtensions")) {
        Some(Value::Array(arr)) => arr
            .iter()
            .map(|x| js_to_string(Some(x)))
            .filter(|s| !s.is_empty())
            .take(200)
            .collect(),
        _ => Vec::new(),
    };
    FilterConfig {
        exclude_small_enabled: truthy("excludeSmallEnabled"),
        exclude_small_size: num_or_zero("excludeSmallSize"),
        exclude_small_unit: unit("excludeSmallUnit", "KB", true),
        exclude_large_enabled: truthy("excludeLargeEnabled"),
        exclude_large_size: num_or_zero("excludeLargeSize"),
        exclude_large_unit: unit("excludeLargeUnit", "MB", true),
        exclude_hidden: truthy("excludeHidden"),
        exclude_extension_enabled: truthy("excludeExtensionEnabled"),
        exclude_extensions: exts,
    }
}

fn unit_bytes(unit: &str) -> f64 {
    match unit {
        "MB" => 1024.0 * 1024.0,
        "GB" => 1024.0 * 1024.0 * 1024.0,
        _ => 1024.0,
    }
}

fn filter_excluded(rel_path: &str, size: f64, f: &FilterConfig) -> bool {
    let p = rel_path.replace('\\', "/");
    if f.exclude_hidden && p.split('/').any(|s| s.starts_with('.')) {
        return true;
    }
    if f.exclude_extension_enabled && !f.exclude_extensions.is_empty() {
        let ext = match p.rfind('.') {
            Some(dot) => p[dot + 1..].to_lowercase(),
            None => String::new(),
        };
        if !ext.is_empty()
            && f.exclude_extensions
                .iter()
                .any(|e| e.to_lowercase().trim_start_matches('.') == ext)
        {
            return true;
        }
    }
    if f.exclude_small_enabled
        && f.exclude_small_size > 0.0
        && size < f.exclude_small_size * unit_bytes(&f.exclude_small_unit)
    {
        return true;
    }
    if f.exclude_large_enabled
        && f.exclude_large_size > 0.0
        && size > f.exclude_large_size * unit_bytes(&f.exclude_large_unit)
    {
        return true;
    }
    false
}

#[derive(Debug, Clone)]
pub struct VersionConfig {
    pub enabled: bool,
    pub keep_count: i64,
    pub keep_days: i64,
    pub max_total_mb: i64,
}

#[derive(Debug, Clone)]
pub struct TaskConfig {
    pub realtime: bool,
    pub interval_minutes: f64,
    pub conflict_strategy: String,
    pub delete_extra: bool,
    pub versioning: VersionConfig,
}

impl TaskConfig {
    pub fn to_json(&self) -> Value {
        json!({
            "realtime": self.realtime,
            "intervalMinutes": num_json(self.interval_minutes),
            "conflictStrategy": self.conflict_strategy,
            "deleteExtra": self.delete_extra,
            "versioning": {
                "enabled": self.versioning.enabled,
                "keepCount": self.versioning.keep_count,
                "keepDays": self.versioning.keep_days,
                "maxTotalMB": self.versioning.max_total_mb,
            }
        })
    }
}

fn parse_versioning(raw: Option<&Value>) -> VersionConfig {
    let obj = raw.and_then(|v| v.as_object());
    let int = |key: &str, fallback: i64, min: i64, max: i64| -> i64 {
        let x = obj.and_then(|o| o.get(key));
        if x.is_none() {
            return fallback;
        }
        let n = js_number(x);
        if !n.is_finite() {
            return fallback;
        }
        let r = (n + 0.5).floor();
        r.clamp(min as f64, max as f64) as i64
    };
    VersionConfig {
        enabled: obj.and_then(|o| o.get("enabled")) == Some(&Value::Bool(true)),
        keep_count: int("keepCount", 10, 1, 100),
        keep_days: int("keepDays", 30, 0, 3650),
        max_total_mb: int("maxTotalMB", 5120, 0, 102400),
    }
}

pub fn parse_task_config(raw: &str) -> TaskConfig {
    let v: Value = serde_json::from_str(raw).unwrap_or_else(|_| json!({}));
    let obj = v.as_object();
    let strategy = obj
        .and_then(|o| o.get("conflictStrategy"))
        .and_then(|v| v.as_str())
        .unwrap_or("manual");
    let conflict_strategy = if matches!(strategy, "prefer_newer" | "prefer_local" | "prefer_remote")
    {
        strategy.to_string()
    } else {
        "manual".to_string()
    };
    let raw_interval = match obj.and_then(|o| o.get("intervalMinutes")) {
        None | Some(Value::Null) => 10.0,
        Some(x) => {
            let n = js_number(Some(x));
            if !n.is_finite() || n == 0.0 { 0.0 } else { n }
        }
    };
    TaskConfig {
        realtime: obj.and_then(|o| o.get("realtime")) == Some(&Value::Bool(true)),
        interval_minutes: raw_interval.clamp(0.0, 1440.0),
        conflict_strategy,
        delete_extra: obj.and_then(|o| o.get("deleteExtra")) != Some(&Value::Bool(false)),
        versioning: parse_versioning(obj.and_then(|o| o.get("versioning"))),
    }
}

fn parse_json_array(raw: &str) -> Value {
    match serde_json::from_str::<Value>(raw) {
        Ok(v) if v.is_array() => v,
        _ => json!([]),
    }
}

fn to_task_json(r: &TaskRow) -> Value {
    json!({
        "id": r.id,
        "name": r.name,
        "deviceId": r.device_id,
        "deviceName": r.device_name,
        "mode": r.mode,
        "status": r.status,
        "localDir": r.local_dir,
        "remoteDir": r.remote_dir,
        "include": parse_json_array(&r.include_json),
        "exclude": parse_json_array(&r.exclude_json),
        "includeRemote": parse_json_array(&r.include_remote_json),
        "excludeRemote": parse_json_array(&r.exclude_remote_json),
        "filterConfig": parse_filter_raw(&r.filter_json).to_json(),
        "syncConfig": parse_task_config(&r.sync_json).to_json(),
        "createdAt": r.created_at,
        "updatedAt": r.updated_at,
        "lastRunAt": r.last_run_at,
        "lastError": r.last_error,
    })
}

/// 远端（下载侧）规则：远端规则留空时回落本地规则
fn remote_rules(task: &TaskRow) -> (Vec<String>, Vec<String>) {
    let pick = |raw: &str| -> Vec<String> {
        match serde_json::from_str::<Value>(raw) {
            Ok(Value::Array(arr)) => arr.iter().map(|v| js_to_string(Some(v))).collect(),
            _ => Vec::new(),
        }
    };
    let include = pick(&task.include_remote_json);
    let exclude = pick(&task.exclude_remote_json);
    if include.is_empty() && exclude.is_empty() {
        (pick(&task.include_json), pick(&task.exclude_json))
    } else {
        (include, exclude)
    }
}

// ---------------------------------------------------------------------------
// 请求上下文 / 权限 / 任务加载
// ---------------------------------------------------------------------------

fn payload_of(req: &Request) -> TokenPayload {
    req.extensions()
        .get::<AuthUser>()
        .map(|u| u.0.clone())
        .unwrap_or_else(|| TokenPayload {
            sub: String::new(),
            scopes: Vec::new(),
            iat: 0,
            exp: 0,
            owner_admin: None,
        })
}

fn uid_of(req: &Request) -> String {
    payload_of(req).sub
}

fn client_id_of(req: &Request) -> String {
    let raw = req
        .headers()
        .get("x-colanas-client")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    raw.trim().chars().take(128).collect()
}

fn need_of_mode(mode: &str) -> &'static str {
    if mode == "download_only" {
        "read"
    } else {
        "write"
    }
}

fn path_allowed_payload(
    state: &KernelState,
    payload: &TokenPayload,
    rel_path: &str,
    need: &str,
) -> bool {
    let policy = read_policy(&state.config, &payload.sub).unwrap_or_default();
    let rules = effective_path_rules(&policy, is_full_access(payload));
    check_path_access(rules.as_ref(), need, rel_path, &files_root()).ok
}

fn path_allowed(state: &KernelState, req: &Request, rel_path: &str, need: &str) -> bool {
    path_allowed_payload(state, &payload_of(req), rel_path, need)
}

async fn load_task(
    state: &Arc<KernelState>,
    uid: String,
    cid: String,
    id: String,
) -> Option<TaskRow> {
    if id.is_empty() {
        return None;
    }
    state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select * from sync_tasks where id = ?1 and uid = ?2 and client_id = ?3",
            )?;
            let mut rows = stmt.query_map(params![id, uid, cid], row_from_conn)?;
            let mut out = None;
            if let Some(r) = rows.next() {
                out = Some(r?);
            }
            Ok(out)
        })
        .await
        .ok()
        .flatten()
}

async fn load_task_of(
    state: &Arc<KernelState>,
    payload: TokenPayload,
    uid: String,
    cid: String,
    task_id: String,
) -> Result<TaskRow, ApiError> {
    let task = load_task(state, uid, cid, task_id)
        .await
        .ok_or_else(|| ApiError::code(ErrorCode::NotFound, "task not found"))?;
    if !path_allowed_payload(state, &payload, &task.remote_dir, need_of_mode(&task.mode)) {
        return Err(ApiError::code(
            ErrorCode::Forbidden,
            "remoteDir requires write permission",
        ));
    }
    Ok(task)
}

// ---------------------------------------------------------------------------
// 文件系统辅助（同步执行；量级为目录扫描 / 拷贝）
// ---------------------------------------------------------------------------

fn exists(p: &Path) -> bool {
    std::fs::metadata(p).is_ok()
}

fn file_mtime_ms(md: &std::fs::Metadata) -> f64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as f64 * 1000.0 + d.subsec_nanos() as f64 / 1_000_000.0)
        .unwrap_or(0.0)
}

fn sha256_file(p: &Path) -> Result<String, ApiError> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut f = std::fs::File::open(p).map_err(|e| ApiError::internal(e.to_string()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| ApiError::internal(e.to_string()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn walk_inner(dir: &Path, rel: &str, out: &mut Vec<String>) {
    let base = if rel.is_empty() {
        dir.to_path_buf()
    } else {
        dir.join(rel)
    };
    let Ok(rd) = std::fs::read_dir(&base) else {
        return;
    };
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        let child = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        let Ok(ft) = ent.file_type() else {
            continue;
        };
        if ft.is_dir() {
            walk_inner(dir, &child, out);
        } else if ft.is_file() {
            out.push(child);
        }
    }
}

fn walk(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    walk_inner(dir, "", &mut out);
    out.sort();
    out
}

fn is_internal_dir(state: &KernelState, abs: &Path) -> bool {
    let internal = lexical_clean(&versions_root(&state.data_dir));
    let t = lexical_clean(abs);
    let ts = t.to_string_lossy().to_string();
    let is = internal.to_string_lossy().to_string();
    let sep = std::path::MAIN_SEPARATOR.to_string();
    if cfg!(windows) {
        let ts = ts.to_lowercase();
        let is = format!("{is}{sep}").to_lowercase();
        ts == is.trim_end_matches(&sep) || ts.starts_with(&is)
    } else {
        ts == is || ts.starts_with(&format!("{is}{sep}"))
    }
}

fn scan_remote(
    state: &KernelState,
    root: &str,
    rel_dir: &str,
    include: &[String],
    exclude: &[String],
    filter: &FilterConfig,
) -> Result<Vec<SyncEntry>, ApiError> {
    let abs_buf = if is_absolute_input(Some(rel_dir)) {
        resolve_abs(&absolute_input(rel_dir))
    } else {
        PathBuf::from(resolve_in_root(root, Some(rel_dir))?)
    };
    let Ok(root_stat) = std::fs::metadata(&abs_buf) else {
        return Ok(Vec::new());
    };
    if !root_stat.is_dir() {
        return Ok(Vec::new());
    }
    let scope = super::sync_plan::ScopeRules::new(include, exclude);
    let internal = lexical_clean(&versions_root(&state.data_dir))
        .to_string_lossy()
        .to_string();
    let internal_prefix = if cfg!(windows) {
        format!("{}\\", internal.to_lowercase())
    } else {
        format!("{internal}/")
    };
    let is_internal = |abs: &Path| -> bool {
        let t = lexical_clean(abs).to_string_lossy().to_string();
        if cfg!(windows) {
            let t = t.to_lowercase();
            t == internal_prefix.trim_end_matches('\\') || t.starts_with(&internal_prefix)
        } else {
            t == internal || t.starts_with(&internal_prefix)
        }
    };
    // 单线程逐目录 read_dir 在 64k 目录 / 200k 文件的大树上要 1s+（zwvsgg-cocos 实测）；
    // 按层分块多线程枚举（NVMe 上目录枚举是延迟瓶颈），结果最后统一排序，输出与串行一致。
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(2, 8);
    let mut out: Vec<SyncEntry> = Vec::new();
    let mut current: Vec<String> = vec![String::new()];
    while !current.is_empty() {
        let chunk_size = current.len().div_ceil(workers);
        let mut level_out: Vec<SyncEntry> = Vec::new();
        let mut next_dirs: Vec<String> = Vec::new();
        std::thread::scope(|s| {
            let mut handles = Vec::new();
            for chunk in current.chunks(chunk_size) {
                let chunk: Vec<String> = chunk.to_vec();
                let abs_buf = &abs_buf;
                let scope = &scope;
                let is_internal = &is_internal;
                handles.push(s.spawn(move || {
                    let mut entries: Vec<SyncEntry> = Vec::new();
                    let mut dirs: Vec<String> = Vec::new();
                    for rel in chunk {
                        let base = if rel.is_empty() {
                            abs_buf.clone()
                        } else {
                            abs_buf.join(&rel)
                        };
                        let Ok(rd) = std::fs::read_dir(&base) else {
                            continue;
                        };
                        for ent in rd.flatten() {
                            let name = ent.file_name().to_string_lossy().to_string();
                            let child_rel = if rel.is_empty() {
                                name
                            } else {
                                format!("{rel}/{name}")
                            };
                            let Ok(ft) = ent.file_type() else {
                                continue;
                            };
                            if ft.is_dir() {
                                let child_abs = abs_buf.join(&child_rel);
                                if is_internal(&child_abs) || scope.can_prune_dir_norm(&child_rel) {
                                    continue;
                                }
                                dirs.push(child_rel);
                            } else if ft.is_file() {
                                if !scope.allows_norm(&child_rel) {
                                    continue;
                                }
                                let Ok(st) = ent.metadata() else {
                                    continue;
                                };
                                if filter_excluded(&child_rel, st.len() as f64, filter) {
                                    continue;
                                }
                                entries.push(SyncEntry {
                                    path: child_rel,
                                    size: st.len() as f64,
                                    mtime_ms: file_mtime_ms(&st),
                                });
                            }
                        }
                    }
                    (entries, dirs)
                }));
            }
            for h in handles {
                if let Ok((entries, dirs)) = h.join() {
                    level_out.extend(entries);
                    next_dirs.extend(dirs);
                }
            }
        });
        out.extend(level_out);
        current = next_dirs;
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

const PREVIEW_WALK_LIMIT: usize = 200_000;

fn scan_remote_preview(
    state: &KernelState,
    root: &str,
    rel_dir: &str,
    include: &[String],
    exclude: &[String],
    filter: &FilterConfig,
) -> Result<Value, ApiError> {
    let abs_buf = if is_absolute_input(Some(rel_dir)) {
        resolve_abs(&absolute_input(rel_dir))
    } else {
        PathBuf::from(resolve_in_root(root, Some(rel_dir))?)
    };
    let root_stat =
        std::fs::metadata(&abs_buf).map_err(|_| ApiError::bad_request("not a directory"))?;
    if !root_stat.is_dir() {
        return Err(ApiError::bad_request("not a directory"));
    }
    let mut files: i64 = 0;
    let mut bytes: i64 = 0;
    let mut total_files: i64 = 0;
    let mut total_bytes: i64 = 0;
    let mut truncated = false;
    let scope = super::sync_plan::ScopeRules::new(include, exclude);
    let mut stack: Vec<String> = vec![String::new()];
    while let Some(rel) = stack.pop() {
        let base = if rel.is_empty() {
            abs_buf.clone()
        } else {
            abs_buf.join(&rel)
        };
        let Ok(rd) = std::fs::read_dir(&base) else {
            continue;
        };
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            let child_rel = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            let Ok(ft) = ent.file_type() else {
                continue;
            };
            if ft.is_dir() {
                let child_abs = abs_buf.join(&child_rel);
                if is_internal_dir(state, &child_abs) {
                    continue;
                }
                stack.push(child_rel);
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let Ok(st) = ent.metadata() else {
                continue;
            };
            let size = st.len() as i64;
            total_files += 1;
            total_bytes += size;
            if !scope.allows_norm(&child_rel) || filter_excluded(&child_rel, size as f64, filter) {
                files += 1;
                bytes += size;
            }
            if total_files >= PREVIEW_WALK_LIMIT as i64 {
                truncated = true;
                stack.clear();
                break;
            }
        }
    }
    Ok(json!({
        "files": files,
        "bytes": bytes,
        "totalFiles": total_files,
        "totalBytes": total_bytes,
        "truncated": truncated,
    }))
}

fn parse_entries(arr: Option<&Value>) -> Vec<SyncEntry> {
    let Some(Value::Array(items)) = arr else {
        return Vec::new();
    };
    items
        .iter()
        .map(|it| SyncEntry {
            path: field_str(it, "path"),
            size: js_number(it.get("size")),
            mtime_ms: js_number(it.get("mtimeMs")),
        })
        .collect()
}

// ---------------------------------------------------------------------------
// jobs：/diff /run /jobs /conflicts /conflicts/resolve
// ---------------------------------------------------------------------------

async fn sync_diff(State(_state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let query = parse_query(req.uri().query());
    let source = js_to_string(query.get("source"));
    let target = js_to_string(query.get("target"));
    let roots = || -> Result<(String, String), ApiError> {
        if source.is_empty() || target.is_empty() {
            return Err(ApiError::code(
                ErrorCode::BadRequest,
                "source/target escape root",
            ));
        }
        let src = resolve_remote_dir(Some(&source))
            .map_err(|_| ApiError::code(ErrorCode::BadRequest, "source/target escape root"))?;
        let dst = resolve_remote_dir(Some(&target))
            .map_err(|_| ApiError::code(ErrorCode::BadRequest, "source/target escape root"))?;
        Ok((src, dst))
    };
    let (src, dst) = match roots() {
        Ok(v) => v,
        Err(e) => return error_response(&e, &rid),
    };
    type SyncDiffOut = (Vec<String>, Vec<String>, Vec<String>);
    let res = tokio::task::spawn_blocking(move || -> Result<SyncDiffOut, ApiError> {
        let src_p = PathBuf::from(&src);
        let dst_p = PathBuf::from(&dst);
        let a = if exists(&src_p) {
            walk(&src_p)
        } else {
            Vec::new()
        };
        let b = if exists(&dst_p) {
            walk(&dst_p)
        } else {
            Vec::new()
        };
        let set_a: std::collections::HashSet<String> = a.iter().cloned().collect();
        let set_b: std::collections::HashSet<String> = b.iter().cloned().collect();
        let only_source: Vec<String> = a.iter().filter(|p| !set_b.contains(*p)).cloned().collect();
        let only_target: Vec<String> = b.iter().filter(|p| !set_a.contains(*p)).cloned().collect();
        let mut changed: Vec<String> = Vec::new();
        for p in &a {
            if !set_b.contains(p) {
                continue;
            }
            let ha = sha256_file(&src_p.join(p))?;
            let hb = sha256_file(&dst_p.join(p))?;
            if ha != hb {
                changed.push(p.clone());
            }
        }
        Ok((only_source, only_target, changed))
    })
    .await
    .unwrap_or_else(|e| Err(ApiError::internal(e.to_string())));
    let (only_source, only_target, changed) = match res {
        Ok(v) => v,
        Err(e) => return error_response(&e, &rid),
    };
    json_ok(json!({
        "onlySource": only_source,
        "onlyTarget": only_target,
        "changed": changed,
    }))
}

async fn sync_run(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let source_raw = field_str(&body, "source");
    let target_raw = field_str(&body, "target");
    let (src, dst) = match (|| -> Result<(String, String), ApiError> {
        if source_raw.is_empty() || target_raw.is_empty() {
            return Err(ApiError::code(
                ErrorCode::BadRequest,
                "source/target escape root",
            ));
        }
        let src = resolve_remote_dir(Some(&source_raw))
            .map_err(|_| ApiError::code(ErrorCode::BadRequest, "source/target escape root"))?;
        let dst = resolve_remote_dir(Some(&target_raw))
            .map_err(|_| ApiError::code(ErrorCode::BadRequest, "source/target escape root"))?;
        Ok((src, dst))
    })() {
        Ok(v) => v,
        Err(e) => return error_response(&e, &rid),
    };
    let src_p = PathBuf::from(&src);
    let dst_p = PathBuf::from(&dst);
    let src_ok = tokio::fs::metadata(&src_p)
        .await
        .map(|m| m.is_dir())
        .unwrap_or(false);
    if !src_ok {
        return error_response(
            &ApiError::code(ErrorCode::NotFound, "source dir not found"),
            &rid,
        );
    }
    let policy_raw = match body.get("policy") {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        _ => "skip".to_string(),
    };
    let policy = policy_raw.as_str();
    let policy_owned = policy.to_string();
    let id = rand_b64url(8);
    let src_copy = src_p.clone();
    let dst_copy = dst_p.clone();
    let policy_c = policy.to_string();
    type SyncRunOut = (i64, i64, i64, i64, Vec<String>);
    let run_res = tokio::task::spawn_blocking(move || -> Result<SyncRunOut, ApiError> {
        let src_p = src_copy;
        let dst_p = dst_copy;
        let policy = policy_c.as_str();
        let mut copied: i64 = 0;
        let mut skipped: i64 = 0;
        let mut conflicts: i64 = 0;
        let mut bytes: i64 = 0;
        let mut conflict_paths: Vec<String> = Vec::new();
        std::fs::create_dir_all(&dst_p).map_err(|e| ApiError::internal(e.to_string()))?;
        for rel in walk(&src_p) {
            let from = src_p.join(&rel);
            let to = dst_p.join(&rel);
            if !exists(&to) {
                if let Some(parent) = to.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                std::fs::copy(&from, &to).map_err(|e| ApiError::internal(e.to_string()))?;
                copied += 1;
                bytes += std::fs::metadata(&to).map(|m| m.len() as i64).unwrap_or(0);
                continue;
            }
            let ha = sha256_file(&from)?;
            let hb = sha256_file(&to)?;
            if ha == hb {
                skipped += 1;
                continue;
            }
            if policy == "overwrite" {
                std::fs::copy(&from, &to).map_err(|e| ApiError::internal(e.to_string()))?;
                copied += 1;
                bytes += std::fs::metadata(&to).map(|m| m.len() as i64).unwrap_or(0);
            } else if policy == "rename" {
                let renamed = format!("{}.conflict-{}", to.to_string_lossy(), now_ms());
                std::fs::rename(&to, &renamed).map_err(|e| ApiError::internal(e.to_string()))?;
                std::fs::copy(&from, &to).map_err(|e| ApiError::internal(e.to_string()))?;
                copied += 1;
                bytes += std::fs::metadata(&to).map(|m| m.len() as i64).unwrap_or(0);
                conflicts += 1;
            } else {
                conflicts += 1;
                conflict_paths.push(rel);
            }
        }
        Ok((copied, skipped, conflicts, bytes, conflict_paths))
    })
    .await
    .unwrap_or_else(|e| Err(ApiError::internal(e.to_string())));
    let (copied, skipped, conflicts, bytes, conflict_paths) = match run_res {
        Ok(v) => v,
        Err(e) => return error_response(&e, &rid),
    };
    if !conflict_paths.is_empty() {
        let job_id = id.clone();
        let created_at = now_secs();
        let rows: Vec<(String, String, String, i64)> = conflict_paths
            .into_iter()
            .map(|rel| (rand_b64url(8), job_id.clone(), rel, created_at))
            .collect();
        let res = state
            .db
            .write(move |tx| {
                for (cid, job_id, path_c, created_at) in &rows {
                    tx.execute(
                        "insert into sync_conflicts (id, job_id, path, created_at, resolved, resolution)
                         values (?1, ?2, ?3, ?4, 0, null)",
                        params![cid, job_id, path_c, created_at],
                    )?;
                }
                Ok(())
            })
            .await;
        if let Err(e) = res {
            return error_response(&ApiError::internal(e.to_string()), &rid);
        }
    }
    let created_at = now_secs();
    let id_c = id.clone();
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into sync_jobs (id, source, target, policy, copied, skipped, conflicts, bytes, created_at)
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    id_c,
                    source_raw,
                    target_raw,
                    policy_owned,
                    copied,
                    skipped,
                    conflicts,
                    bytes,
                    created_at
                ],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    json_ok(json!({
        "id": id,
        "copied": copied,
        "skipped": skipped,
        "conflicts": conflicts,
        "bytes": bytes,
    }))
}

async fn sync_jobs_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let res = state
        .db
        .read(|conn| {
            let mut stmt = conn.prepare(
                "select id, source, target, policy, copied, skipped, conflicts, bytes, created_at
                 from sync_jobs order by created_at desc limit 200",
            )?;
            let mut rows = stmt.query([])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(json!({
                    "id": r.get::<_, String>(0)?,
                    "source": r.get::<_, String>(1)?,
                    "target": r.get::<_, String>(2)?,
                    "policy": r.get::<_, String>(3)?,
                    "copied": r.get::<_, i64>(4)?,
                    "skipped": r.get::<_, i64>(5)?,
                    "conflicts": r.get::<_, i64>(6)?,
                    "bytes": r.get::<_, i64>(7)?,
                    "createdAt": r.get::<_, i64>(8)?,
                }));
            }
            Ok(out)
        })
        .await;
    match res {
        Ok(items) => json_ok(json!({"items": items})),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

async fn sync_conflicts(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let query = parse_query(req.uri().query());
    let job_id = match query.get("jobId") {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    };
    let res = state
        .db
        .read(move |conn| {
            let mut out = Vec::new();
            let mut push_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<()> {
                out.push(json!({
                    "id": r.get::<_, String>("id")?,
                    "jobId": r.get::<_, String>("job_id")?,
                    "path": r.get::<_, String>("path")?,
                    "createdAt": r.get::<_, i64>("created_at")?,
                    "resolved": r.get::<_, i64>("resolved")? == 1,
                    "resolution": r.get::<_, Option<String>>("resolution")?,
                }));
                Ok(())
            };
            if let Some(jid) = job_id {
                let mut stmt = conn.prepare(
                    "select * from sync_conflicts where job_id = ?1 order by created_at desc",
                )?;
                let mut rows = stmt.query(params![jid])?;
                while let Some(r) = rows.next()? {
                    push_row(r)?;
                }
            } else {
                let mut stmt = conn
                    .prepare("select * from sync_conflicts order by created_at desc limit 500")?;
                let mut rows = stmt.query([])?;
                while let Some(r) = rows.next()? {
                    push_row(r)?;
                }
            }
            Ok(out)
        })
        .await;
    match res {
        Ok(items) => json_ok(json!({"items": items})),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

async fn sync_conflict_resolve(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = field_str(&body, "id");
    let action = field_str(&body, "action");
    if id.is_empty() || action.is_empty() {
        return error_response(
            &ApiError::code(ErrorCode::BadRequest, "id/action required"),
            &rid,
        );
    }
    let id_c = id.clone();
    let row = match state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare("select * from sync_conflicts where id = ?1")?;
            let mut rows = stmt.query_map(params![id_c], |r| {
                Ok((
                    r.get::<_, String>("id")?,
                    r.get::<_, String>("job_id")?,
                    r.get::<_, String>("path")?,
                ))
            })?;
            let mut out = None;
            if let Some(r) = rows.next() {
                out = Some(r?);
            }
            Ok(out)
        })
        .await
    {
        Ok(v) => v,
        Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
    };
    let Some((row_id, job_id, row_path)) = row else {
        return error_response(
            &ApiError::code(ErrorCode::NotFound, "conflict not found"),
            &rid,
        );
    };
    let job_id_c = job_id.clone();
    let job = match state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare("select * from sync_jobs where id = ?1")?;
            let mut rows = stmt.query_map(params![job_id_c], |r| {
                Ok((r.get::<_, String>("source")?, r.get::<_, String>("target")?))
            })?;
            let mut out = None;
            if let Some(r) = rows.next() {
                out = Some(r?);
            }
            Ok(out)
        })
        .await
    {
        Ok(v) => v,
        Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
    };
    let Some((job_source, job_target)) = job else {
        return error_response(&ApiError::code(ErrorCode::NotFound, "job not found"), &rid);
    };
    if action == "source" {
        let src = match resolve_remote_dir(Some(&job_source)) {
            Ok(v) => v,
            Err(_) => {
                return error_response(
                    &ApiError::code(ErrorCode::BadRequest, "path escapes root"),
                    &rid,
                );
            }
        };
        let dst = match resolve_remote_dir(Some(&job_target)) {
            Ok(v) => v,
            Err(_) => {
                return error_response(
                    &ApiError::code(ErrorCode::BadRequest, "path escapes root"),
                    &rid,
                );
            }
        };
        let from = PathBuf::from(src).join(&row_path);
        let to = PathBuf::from(dst).join(&row_path);
        let copied = tokio::task::spawn_blocking(move || -> Result<(), String> {
            if exists(&from) {
                if let Some(parent) = to.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                std::fs::copy(&from, &to).map_err(|e| e.to_string())?;
            }
            Ok(())
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
        if let Err(e) = copied {
            return error_response(&ApiError::internal(e), &rid);
        }
    }
    let action_c = action.clone();
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "update sync_conflicts set resolved = 1, resolution = ?1 where id = ?2",
                params![action_c, row_id],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    json_ok(json!({"ok": true}))
}

// ---------------------------------------------------------------------------
// tasks（13 路由）
// ---------------------------------------------------------------------------

async fn task_upsert(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let device_id = field_str(&body, "deviceId");
    let local_dir = field_str(&body, "localDir");
    let remote_dir = field_str(&body, "remoteDir");
    if device_id.is_empty() || local_dir.is_empty() || remote_dir.is_empty() {
        return error_response(
            &ApiError::code(
                ErrorCode::BadRequest,
                "deviceId/localDir/remoteDir required",
            ),
            &rid,
        );
    }
    let name_raw = match body.get("name") {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let task_name: String = name_raw.trim().chars().take(32).collect();
    let remote_abs = match resolve_remote_dir(Some(&remote_dir)) {
        Ok(v) => v,
        Err(_) => {
            return error_response(
                &ApiError::code(ErrorCode::BadRequest, "remoteDir escapes root"),
                &rid,
            );
        }
    };
    let mode = match body.get("mode").and_then(|v| v.as_str()) {
        Some(m @ ("download_only" | "upload_only")) => m.to_string(),
        _ => "bidirectional".to_string(),
    };
    let include = serde_json::to_string(&body.get("include").cloned().unwrap_or(json!([])))
        .unwrap_or_else(|_| "[]".into());
    let exclude = serde_json::to_string(&body.get("exclude").cloned().unwrap_or(json!([])))
        .unwrap_or_else(|_| "[]".into());
    let include_remote =
        serde_json::to_string(&body.get("includeRemote").cloned().unwrap_or(json!([])))
            .unwrap_or_else(|_| "[]".into());
    let exclude_remote =
        serde_json::to_string(&body.get("excludeRemote").cloned().unwrap_or(json!([])))
            .unwrap_or_else(|_| "[]".into());
    let ts = now_secs();
    if !path_allowed(&state, &req, &remote_dir, need_of_mode(&mode)) {
        return error_response(
            &ApiError::code(
                ErrorCode::Forbidden,
                "remoteDir requires write/read permission",
            ),
            &rid,
        );
    }
    let id_raw = match body.get("id") {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::String(_)) | None => None,
        _ => Some(field_str(&body, "id")),
    };
    if let Some(existing_id) = id_raw {
        let existing = match load_task(
            &state,
            uid_of(&req),
            client_id_of(&req),
            existing_id.clone(),
        )
        .await
        {
            Some(t) => t,
            None => {
                return error_response(
                    &ApiError::code(ErrorCode::NotFound, "task not found"),
                    &rid,
                );
            }
        };
        let filter_json = match body.get("filterConfig") {
            None => existing.filter_json.clone(),
            Some(v) => serde_json::to_string(v).unwrap_or_else(|_| "{}".into()),
        };
        let sync_json = match body.get("syncConfig") {
            None => existing.sync_json.clone(),
            Some(v) => serde_json::to_string(v).unwrap_or_else(|_| "{}".into()),
        };
        let include_remote_json = match body.get("includeRemote") {
            None => existing.include_remote_json.clone(),
            Some(_) => include_remote.clone(),
        };
        let exclude_remote_json = match body.get("excludeRemote") {
            None => existing.exclude_remote_json.clone(),
            Some(_) => exclude_remote.clone(),
        };
        let device_name = match body.get("deviceName") {
            Some(v) if !v.is_null() => js_to_string(Some(v)),
            _ => String::new(),
        };
        let id_c = existing_id.clone();
        let uid = uid_of(&req);
        let res = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update sync_tasks
                       set name = ?1, device_id = ?2, device_name = ?3,
                           mode = ?4, local_dir = ?5, remote_dir = ?6,
                           include_json = ?7, exclude_json = ?8,
                           include_remote_json = ?9, exclude_remote_json = ?10,
                           filter_json = ?11, sync_json = ?12, updated_at = ?13
                     where id = ?14 and uid = ?15",
                    params![
                        task_name,
                        device_id,
                        device_name,
                        mode,
                        local_dir,
                        remote_dir,
                        include,
                        exclude,
                        include_remote_json,
                        exclude_remote_json,
                        filter_json,
                        sync_json,
                        ts,
                        id_c,
                        uid
                    ],
                )?;
                Ok(())
            })
            .await;
        if let Err(e) = res {
            return error_response(&ApiError::internal(e.to_string()), &rid);
        }
        let Some(reloaded) = load_task(
            &state,
            uid_of(&req),
            client_id_of(&req),
            existing_id.clone(),
        )
        .await
        else {
            return error_response(&ApiError::internal("task reload failed"), &rid);
        };
        return json_ok(to_task_json(&reloaded));
    }

    let id = rand_b64url(8);
    let filter_json = serde_json::to_string(
        &body
            .get("filterConfig")
            .filter(|v| !v.is_null())
            .cloned()
            .unwrap_or(json!({})),
    )
    .unwrap_or_else(|_| "{}".into());
    let sync_json = serde_json::to_string(
        &body
            .get("syncConfig")
            .filter(|v| !v.is_null())
            .cloned()
            .unwrap_or(json!({})),
    )
    .unwrap_or_else(|_| "{}".into());
    let device_name = match body.get("deviceName") {
        Some(v) if !v.is_null() => js_to_string(Some(v)),
        _ => String::new(),
    };
    let uid = uid_of(&req);
    let cid = client_id_of(&req);
    let id_c = id.clone();
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into sync_tasks
                   (id, uid, client_id, name, device_id, device_name, mode, status,
                    local_dir, remote_dir, include_json, exclude_json,
                    include_remote_json, exclude_remote_json, filter_json, sync_json,
                    created_at, updated_at, last_run_at, last_error)
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'idle',
                         ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                         ?16, ?16, null, null)",
                params![
                    id_c,
                    uid,
                    cid,
                    task_name,
                    device_id,
                    device_name,
                    mode,
                    local_dir,
                    remote_dir,
                    include,
                    exclude,
                    include_remote,
                    exclude_remote,
                    filter_json,
                    sync_json,
                    ts
                ],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    let _ = tokio::fs::create_dir_all(&remote_abs).await;
    let Some(reloaded) = load_task(&state, uid_of(&req), client_id_of(&req), id.clone()).await
    else {
        return error_response(&ApiError::internal("task reload failed"), &rid);
    };
    json_ok(to_task_json(&reloaded))
}

async fn task_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = uid_of(&req);
    let cid = client_id_of(&req);
    let res = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select * from sync_tasks where uid = ?1 and client_id = ?2
                 order by updated_at desc limit 200",
            )?;
            let mut rows = stmt.query_map(params![uid, cid], row_from_conn)?;
            let mut out = Vec::new();
            for r in rows.by_ref() {
                out.push(to_task_json(&r?));
            }
            Ok(out)
        })
        .await;
    match res {
        Ok(items) => json_ok(json!({"items": items})),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

async fn task_delete(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = field_str(&body, "id");
    let task = if id.is_empty() {
        None
    } else {
        load_task(&state, uid_of(&req), client_id_of(&req), id.clone()).await
    };
    let Some(task) = task else {
        return error_response(&ApiError::code(ErrorCode::NotFound, "task not found"), &rid);
    };
    let task_id = task.id.clone();
    let task_id_c = task_id.clone();
    let res = state
        .db
        .write(move |tx| {
            tx.execute("delete from sync_tasks where id = ?1", params![task_id_c])?;
            tx.execute(
                "delete from sync_baseline where task_id = ?1",
                params![task_id_c],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    let _ = clear_versions(&state, &task_id).await;
    json_ok(json!({"ok": true}))
}

async fn sync_plan_route(State(state): State<Arc<KernelState>>, mut req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = take_body_json(&mut req);
    let task_id = field_str(&body, "taskId");
    let task = if task_id.is_empty() {
        None
    } else {
        load_task(&state, uid_of(&req), client_id_of(&req), task_id.clone()).await
    };
    let Some(task) = task else {
        return error_response(&ApiError::code(ErrorCode::NotFound, "task not found"), &rid);
    };
    let filter = parse_filter_raw(&task.filter_json);
    let (remote_inc, remote_exc) = remote_rules(&task);
    if !path_allowed(&state, &req, &task.remote_dir, need_of_mode(&task.mode)) {
        return error_response(
            &ApiError::code(
                ErrorCode::Forbidden,
                "remoteDir requires write/read permission",
            ),
            &rid,
        );
    }
    let root = files_root();
    // 先提交远端扫描，再在 runtime 线程解析 local / 异步读基线，三件事并行：
    // 95k 文件的任务里目录枚举、11.7MB local 解析、基线 95k 行读取互不等待。
    let scan_handle = {
        let state2 = state.clone();
        let root2 = root.clone();
        let remote_dir = task.remote_dir.clone();
        let remote_inc = remote_inc.clone();
        let remote_exc = remote_exc.clone();
        let filter = filter.clone();
        tokio::task::spawn_blocking(move || {
            scan_remote(
                &state2,
                &root2,
                &remote_dir,
                &remote_inc,
                &remote_exc,
                &filter,
            )
        })
    };
    let local_entries = parse_entries(body.get("local"));
    let baseline_body = body.get("baseline").filter(|v| !v.is_null()).cloned();
    let baseline_db = state.db.clone();
    let baseline_tid = task.id.clone();
    let baseline_task = async move {
        match baseline_body {
            Some(v) => parse_entries(Some(&v)),
            None => {
                let tid = baseline_tid;
                baseline_db
                    .read(move |conn| {
                        let mut stmt = conn.prepare(
                            "select rel_path, size, mtime_ms from sync_baseline where task_id = ?1",
                        )?;
                        let mut rows = stmt.query_map(params![tid], |r| {
                            Ok(SyncEntry {
                                path: r.get::<_, String>(0)?,
                                size: r.get::<_, f64>(1)?,
                                mtime_ms: r.get::<_, f64>(2)?,
                            })
                        })?;
                        let mut out = Vec::new();
                        for r in rows.by_ref() {
                            out.push(r?);
                        }
                        Ok(out)
                    })
                    .await
                    .unwrap_or_default()
            }
        }
    };
    let (scan_res, baseline) = tokio::join!(scan_handle, baseline_task);
    let remote = match scan_res {
        Ok(Ok(v)) => v,
        Ok(Err(_)) => {
            return error_response(
                &ApiError::code(ErrorCode::BadRequest, "remoteDir escapes root"),
                &rid,
            );
        }
        Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
    };
    let cfg = parse_task_config(&task.sync_json);
    let (local_inc, local_exc) = (
        match parse_json_array(&task.include_json) {
            Value::Array(a) => a.iter().map(|v| js_to_string(Some(v))).collect::<Vec<_>>(),
            _ => Vec::new(),
        },
        match parse_json_array(&task.exclude_json) {
            Value::Array(a) => a.iter().map(|v| js_to_string(Some(v))).collect::<Vec<_>>(),
            _ => Vec::new(),
        },
    );
    let opts = PlanOptions {
        conflict_strategy: &cfg.conflict_strategy,
        delete_extra: cfg.delete_extra,
        omit_skips: body
            .get("omitSkips")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
    };
    let local_scope = super::sync_plan::ScopeRules::new(&local_inc, &local_exc);
    let remote_scope = super::sync_plan::ScopeRules::new(&remote_inc, &remote_exc);
    let plan = build_plan(
        &local_entries,
        &baseline,
        &remote,
        &task.mode,
        &opts,
        &|p| local_scope.allows(p),
        &|p| remote_scope.allows(p),
    );
    let now = now_secs();
    let tid = task.id.clone();
    let upd = state
        .db
        .write(move |tx| {
            tx.execute(
                "update sync_tasks set status = 'running', last_run_at = ?1, updated_at = ?1
                 where id = ?2",
                params![now, tid],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = upd {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    json_ok(json!({
        "taskId": task.id,
        "mode": task.mode,
        "compared": plan.compared,
        "remoteCount": remote.len(),
        "stats": plan.stats.to_json(),
        "actions": plan.actions,
    }))
}

async fn sync_preview(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let remote_dir = field_str(&body, "remoteDir");
    if remote_dir.is_empty() {
        return error_response(
            &ApiError::code(ErrorCode::BadRequest, "remoteDir required"),
            &rid,
        );
    }
    if !path_allowed(&state, &req, &remote_dir, "read") {
        return error_response(
            &ApiError::code(ErrorCode::Forbidden, "remoteDir requires read permission"),
            &rid,
        );
    }
    let include: Vec<String> = match body.get("include") {
        Some(Value::Array(a)) => a.iter().map(|v| js_to_string(Some(v))).collect(),
        _ => Vec::new(),
    };
    let exclude: Vec<String> = match body.get("exclude") {
        Some(Value::Array(a)) => a.iter().map(|v| js_to_string(Some(v))).collect(),
        _ => Vec::new(),
    };
    let filter_raw = serde_json::to_string(
        &body
            .get("filterConfig")
            .filter(|v| !v.is_null())
            .cloned()
            .unwrap_or(json!({})),
    )
    .unwrap_or_else(|_| "{}".into());
    let filter = parse_filter_raw(&filter_raw);
    let state2 = state.clone();
    let root = files_root();
    let res = tokio::task::spawn_blocking(move || {
        scan_remote_preview(&state2, &root, &remote_dir, &include, &exclude, &filter)
    })
    .await;
    match res {
        Ok(Ok(v)) => json_ok(v),
        Ok(Err(_)) => error_response(
            &ApiError::code(ErrorCode::BadRequest, "remoteDir escapes root"),
            &rid,
        ),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

/// 从 report 的 applied 中挑出本轮失败/冲突、不能写进同步基线的路径。
fn failed_baseline_paths(applied: &[Value]) -> std::collections::HashSet<String> {
    applied
        .iter()
        .filter(|a| a.get("ok") != Some(&Value::Bool(true)))
        .filter(|a| {
            matches!(
                field_str(a, "kind").as_str(),
                "download" | "upload" | "conflict"
            )
        })
        .map(|a| field_str(a, "path"))
        .filter(|p| !p.is_empty())
        .collect()
}

async fn sync_report(State(state): State<Arc<KernelState>>, mut req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = take_body_json(&mut req);
    let task_id = field_str(&body, "taskId");
    let task = if task_id.is_empty() {
        None
    } else {
        load_task(&state, uid_of(&req), client_id_of(&req), task_id.clone()).await
    };
    let Some(task) = task else {
        return error_response(&ApiError::code(ErrorCode::NotFound, "task not found"), &rid);
    };
    let filter = parse_filter_raw(&task.filter_json);
    let (remote_inc, remote_exc) = remote_rules(&task);
    if !path_allowed(&state, &req, &task.remote_dir, need_of_mode(&task.mode)) {
        return error_response(
            &ApiError::code(
                ErrorCode::Forbidden,
                "remoteDir requires write/read permission",
            ),
            &rid,
        );
    }
    let remote = {
        let state2 = state.clone();
        let root = files_root();
        let remote_dir = task.remote_dir.clone();
        let remote_inc = remote_inc.clone();
        let remote_exc = remote_exc.clone();
        let filter = filter.clone();
        match tokio::task::spawn_blocking(move || {
            scan_remote(
                &state2,
                &root,
                &remote_dir,
                &remote_inc,
                &remote_exc,
                &filter,
            )
        })
        .await
        {
            Ok(Ok(v)) => v,
            Ok(Err(_)) => {
                return error_response(
                    &ApiError::code(ErrorCode::BadRequest, "remoteDir escapes root"),
                    &rid,
                );
            }
            Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
        }
    };
    let applied: Vec<Value> = match body.get("applied") {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    let count = |kind: &str| -> i64 {
        applied
            .iter()
            .filter(|a| field_str(a, "kind") == kind && a.get("ok") == Some(&Value::Bool(true)))
            .count() as i64
    };
    let conflicts = applied
        .iter()
        .filter(|a| field_str(a, "kind") == "conflict")
        .count() as i64;
    let failed_count = applied
        .iter()
        .filter(|a| a.get("ok") != Some(&Value::Bool(true)))
        .count();
    let run_id = rand_b64url(8);
    let run_id_c = run_id.clone();
    let ts = now_secs();
    let err_present = field_truthy(&body, "error");
    let error_raw = field_str(&body, "error");
    let status = match body.get("status").and_then(|v| v.as_str()) {
        Some(s) => s.to_string(),
        None => {
            if err_present {
                "failed".to_string()
            } else if conflicts > 0 {
                "partial".to_string()
            } else {
                "done".to_string()
            }
        }
    };
    // 本轮失败/冲突的路径不能进入同步基线：否则下一轮 plan 会把「上次下载失败、本地还没落盘」
    // 误判成「用户把本地文件删了」→ deleteRemote 把远端也删掉（2026-12-30 swim3d 实测事故）。
    let failed_paths = failed_baseline_paths(&applied);
    let failed_run = status == "failed";
    let run_error: String = error_raw.chars().take(2000).collect();
    let last_error: Option<String> = if err_present {
        Some(error_raw.chars().take(500).collect())
    } else {
        None
    };
    let detail = json!({
        "applied": applied.iter().take(5000).cloned().collect::<Vec<_>>(),
        "error": if run_error.is_empty() { Value::Null } else { json!(run_error) },
        "failed": failed_count,
    });
    let detail_json = serde_json::to_string(&detail).unwrap_or_else(|_| "{}".into());
    let bytes_val = {
        let n = js_number(body.get("bytes"));
        if n.is_finite() && n != 0.0 {
            n as i64
        } else {
            0
        }
    };
    let tid = task.id.clone();
    let started_at = task.last_run_at.unwrap_or(ts);
    let uploaded = count("upload");
    let downloaded = count("download");
    let deleted_local = count("deleteLocal");
    let deleted_remote = count("deleteRemote");
    // 新客户端 plan 带 omitSkips，不再把 95k 条 skip 塞进 applied；数量通过 `skipped` 字段上报。
    // 旧客户端仍走 applied 计数（默认口径，保持与 TS 一致）。
    let skipped_applied = count("skip");
    let skipped_body = js_number(body.get("skipped"));
    let skipped = if skipped_applied > 0 {
        skipped_applied
    } else if skipped_body.is_finite() && skipped_body > 0.0 {
        skipped_body as i64
    } else {
        0
    };
    let status_for_task = if status == "failed" { "error" } else { "idle" };
    let remote_n = remote.len() as i64;
    let res = state
        .db
        .write(move |tx| {
            // 读旧基线（主键序）与新扫描结果归并，只写差异：
            // 95k 文件无变化时不再每 10 分钟 DELETE+INSERT 全量基线（原写事务可占 1~3s）。
            let mut existing_all: Vec<(String, i64, i64)> = Vec::new();
            {
                let mut stmt = tx.prepare(
                    "select rel_path, size, mtime_ms from sync_baseline where task_id = ?1 order by rel_path",
                )?;
                let mut rows = stmt.query(params![tid])?;
                while let Some(r) = rows.next()? {
                    existing_all.push((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                        r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                    ));
                }
            }
            let mut deletes: Vec<String> = Vec::new();
            let mut existing: Vec<(String, i64, i64)> = Vec::with_capacity(existing_all.len());
            for e in existing_all {
                if failed_paths.contains(&e.0) {
                    deletes.push(e.0);
                } else {
                    existing.push(e);
                }
            }
            // 整轮 failed：不重建基线，保留上次基线并剔除本轮失败路径；
            // 其余情况：按远端扫描重建，但跳过失败/冲突路径。
            let filtered_remote: Vec<&SyncEntry> = if failed_run {
                Vec::new()
            } else {
                remote
                    .iter()
                    .filter(|r| !failed_paths.contains(&r.path))
                    .collect()
            };
            let mut ei = 0usize;
            let mut ri = 0usize;
            let mut upserts: Vec<(&str, i64, i64)> = Vec::new();
            while ri < filtered_remote.len() || ei < existing.len() {
                let same = match (filtered_remote.get(ri), existing.get(ei)) {
                    (Some(r), Some(e)) => r.path.as_str() == e.0.as_str(),
                    _ => false,
                };
                let take_remote = match (filtered_remote.get(ri), existing.get(ei)) {
                    (Some(r), Some(e)) => r.path.as_str() < e.0.as_str(),
                    (Some(_), None) => true,
                    _ => false,
                };
                if same || take_remote {
                    let r = filtered_remote[ri];
                    let size = r.size as i64;
                    let mtime = (r.mtime_ms + 0.5).floor() as i64;
                    if same {
                        let e = &existing[ei];
                        if e.1 != size || e.2 != mtime {
                            upserts.push((r.path.as_str(), size, mtime));
                        }
                        ri += 1;
                        ei += 1;
                    } else {
                        upserts.push((r.path.as_str(), size, mtime));
                        ri += 1;
                    }
                } else {
                    deletes.push(existing[ei].0.clone());
                    ei += 1;
                }
            }
            if !deletes.is_empty() {
                let mut del = tx.prepare(
                    "delete from sync_baseline where task_id = ?1 and rel_path = ?2",
                )?;
                for p in &deletes {
                    del.execute(params![tid, p.as_str()])?;
                }
            }
            if !upserts.is_empty() {
                let mut up = tx.prepare(
                    "insert into sync_baseline (task_id, rel_path, size, mtime_ms, updated_at)
                     values (?1, ?2, ?3, ?4, ?5)
                     on conflict(task_id, rel_path) do update set
                       size = excluded.size, mtime_ms = excluded.mtime_ms, updated_at = excluded.updated_at",
                )?;
                for (path, size, mtime) in &upserts {
                    up.execute(params![tid, path, size, mtime, ts])?;
                }
            }
            tx.execute(
                "insert into sync_runs
                   (id, task_id, started_at, finished_at, status, uploaded, downloaded,
                    deleted_local, deleted_remote, skipped, conflicts, bytes, detail_json)
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    run_id_c,
                    tid,
                    started_at,
                    ts,
                    status,
                    uploaded,
                    downloaded,
                    deleted_local,
                    deleted_remote,
                    skipped,
                    conflicts,
                    bytes_val,
                    detail_json
                ],
            )?;
            tx.execute(
                "update sync_tasks
                   set status = ?1, last_error = ?2, updated_at = ?3
                 where id = ?4",
                params![status_for_task, last_error, ts, tid],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    json_ok(json!({
        "runId": run_id,
        "baseline": remote_n,
        "conflicts": conflicts,
    }))
}

fn js_limit(raw: Option<&Value>, default: f64) -> i64 {
    let n = js_number(raw);
    let v = if !n.is_finite() || n == 0.0 {
        default
    } else {
        n
    };
    v.clamp(1.0, 200.0) as i64
}

async fn sync_runs(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let query = parse_query(req.uri().query());
    let limit = js_limit(query.get("limit"), 50.0);
    let task_id = match query.get("taskId") {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    };
    let uid = uid_of(&req);
    let cid = client_id_of(&req);
    let res = state
        .db
        .read(move |conn| {
            let mut out = Vec::new();
            let mut read_rows = |stmt: &mut rusqlite::Statement<'_>,
                                 p: &[&dyn rusqlite::ToSql]|
             -> rusqlite::Result<()> {
                let mut rows = stmt.query(p)?;
                while let Some(r) = rows.next()? {
                    let detail_json: String = r
                        .get::<_, Option<String>>("detail_json")
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let detail: Value =
                        serde_json::from_str(&detail_json).unwrap_or_else(|_| json!({}));
                    let failed = detail
                        .get("failed")
                        .map(|v| {
                            let n = js_number(Some(v));
                            if n.is_finite() { n as i64 } else { 0 }
                        })
                        .unwrap_or(0);
                    let err = match detail.get("error") {
                        Some(Value::String(s)) if !s.is_empty() => Value::String(s.clone()),
                        _ => Value::Null,
                    };
                    out.push(json!({
                        "id": r.get::<_, String>("id")?,
                        "taskId": r.get::<_, String>("task_id")?,
                        "status": r.get::<_, String>("status")?,
                        "uploaded": r.get::<_, i64>("uploaded")?,
                        "downloaded": r.get::<_, i64>("downloaded")?,
                        "deletedLocal": r.get::<_, i64>("deleted_local")?,
                        "deletedRemote": r.get::<_, i64>("deleted_remote")?,
                        "skipped": r.get::<_, i64>("skipped")?,
                        "conflicts": r.get::<_, i64>("conflicts")?,
                        "bytes": r.get::<_, i64>("bytes")?,
                        "finishedAt": r.get::<_, i64>("finished_at")?,
                        "failed": failed,
                        "error": err,
                    }));
                }
                Ok(())
            };
            if let Some(tid) = task_id {
                let mut stmt = conn.prepare(
                    "select r.* from sync_runs r join sync_tasks t on t.id = r.task_id
                     where r.task_id = ?1 and t.uid = ?2 and t.client_id = ?3
                     order by r.finished_at desc limit ?4",
                )?;
                read_rows(&mut stmt, &[&tid, &uid, &cid, &limit])?;
            } else {
                let mut stmt = conn.prepare(
                    "select r.* from sync_runs r join sync_tasks t on t.id = r.task_id
                     where t.uid = ?1 and t.client_id = ?2
                     order by r.finished_at desc limit ?3",
                )?;
                read_rows(&mut stmt, &[&uid, &cid, &limit])?;
            }
            Ok(out)
        })
        .await;
    match res {
        Ok(items) => json_ok(json!({"items": items})),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

async fn sync_delete_remote(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let task_id = field_str(&body, "taskId");
    let task = if task_id.is_empty() {
        None
    } else {
        load_task(&state, uid_of(&req), client_id_of(&req), task_id.clone()).await
    };
    let Some(task) = task else {
        return error_response(&ApiError::code(ErrorCode::NotFound, "task not found"), &rid);
    };
    if !path_allowed(&state, &req, &task.remote_dir, need_of_mode(&task.mode)) {
        return error_response(
            &ApiError::code(
                ErrorCode::Forbidden,
                "remoteDir requires write/read permission",
            ),
            &rid,
        );
    }
    let paths: Vec<String> = match body.get("paths") {
        Some(Value::Array(a)) => a.iter().map(|v| js_to_string(Some(v))).collect(),
        _ => Vec::new(),
    };
    for rel in paths {
        let remote_root = match resolve_remote_dir(Some(&task.remote_dir)) {
            Ok(v) => v,
            Err(_) => {
                return error_response(
                    &ApiError::code(ErrorCode::BadRequest, "path escapes remoteDir"),
                    &rid,
                );
            }
        };
        let abs = match resolve_in_root(&remote_root, Some(&rel)) {
            Ok(v) => PathBuf::from(v),
            Err(_) => {
                return error_response(
                    &ApiError::code(ErrorCode::BadRequest, "path escapes remoteDir"),
                    &rid,
                );
            }
        };
        if let Ok(md) = tokio::fs::metadata(&abs).await
            && md.is_file()
        {
            let _ = snapshot(&state, &task, &rel, &abs, "delete", None).await;
            let _ = tokio::fs::remove_file(&abs).await;
        }
    }
    json_ok(json!({"ok": true}))
}

async fn sync_mkdir(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let task_id = field_str(&body, "taskId");
    let task = if task_id.is_empty() {
        None
    } else {
        load_task(&state, uid_of(&req), client_id_of(&req), task_id.clone()).await
    };
    let Some(task) = task else {
        return error_response(&ApiError::code(ErrorCode::NotFound, "task not found"), &rid);
    };
    if !path_allowed(&state, &req, &task.remote_dir, "write") {
        return error_response(
            &ApiError::code(ErrorCode::Forbidden, "remoteDir requires write permission"),
            &rid,
        );
    }
    let rel = field_str(&body, "path");
    let abs = (|| -> Result<PathBuf, ApiError> {
        let remote_root = resolve_remote_dir(Some(&task.remote_dir))?;
        let p = resolve_in_root(&remote_root, Some(&rel))?;
        Ok(PathBuf::from(p))
    })();
    match abs {
        Ok(p) => {
            if let Err(e) = tokio::fs::create_dir_all(&p).await {
                return error_response(&ApiError::internal(e.to_string()), &rid);
            }
            json_ok(json!({"ok": true}))
        }
        Err(_) => error_response(
            &ApiError::code(ErrorCode::BadRequest, "path escapes remoteDir"),
            &rid,
        ),
    }
}

async fn sync_probe(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let remote_dir = field_str(&body, "remoteDir");
    let abs = match resolve_remote_dir(Some(&remote_dir)) {
        Ok(v) => v,
        Err(_) => {
            return json_ok(json!({
                "exists": false,
                "writable": false,
                "allowed": false,
                "message": "remoteDir escapes root",
            }));
        }
    };
    if !path_allowed(&state, &req, &remote_dir, "write") {
        return json_ok(json!({
            "exists": false,
            "writable": false,
            "allowed": false,
            "message": "permission",
        }));
    }
    let exists_dir = tokio::fs::metadata(&abs)
        .await
        .map(|m| m.is_dir())
        .unwrap_or(false);
    let mut writable = false;
    if exists_dir {
        writable = tokio::fs::metadata(&abs)
            .await
            .map(|m| !m.permissions().readonly())
            .unwrap_or(false);
        if writable {
            // 再确认可打开写（Windows 只读属性之外的情形）
            let probe = PathBuf::from(&abs).join(format!(".colanas-probe-{}", rand_b64url(6)));
            match tokio::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&probe)
                .await
            {
                Ok(_) => {
                    let _ = tokio::fs::remove_file(&probe).await;
                }
                Err(_) => writable = false,
            }
        }
    }
    let message = if !exists_dir {
        "missing"
    } else if writable {
        "ok"
    } else {
        "readonly"
    };
    json_ok(json!({
        "exists": exists_dir,
        "writable": writable,
        "allowed": true,
        "message": message,
    }))
}

async fn sync_summary(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = uid_of(&req);
    let cid = client_id_of(&req);
    let res = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select status, device_id, device_name, last_run_at from sync_tasks
                 where uid = ?1 and client_id = ?2",
            )?;
            let mut rows = stmt.query(params![uid, cid])?;
            let mut rows_out: Vec<(String, String, String, Option<i64>)> = Vec::new();
            while let Some(r) = rows.next()? {
                rows_out.push((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2).unwrap_or_default(),
                    r.get::<_, Option<i64>>(3).unwrap_or(None),
                ));
            }
            Ok(rows_out)
        })
        .await;
    let rows = match res {
        Ok(r) => r,
        Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
    };
    let mut by_status = serde_json::Map::new();
    let mut order: Vec<String> = Vec::new();
    let mut devices: std::collections::HashMap<String, (String, String, i64, Option<i64>)> =
        std::collections::HashMap::new();
    for (status, device_id, device_name, last_run_at) in &rows {
        let cur = by_status.get(status).and_then(|v| v.as_i64()).unwrap_or(0) + 1;
        by_status.insert(status.clone(), json!(cur));
        let entry = devices.entry(device_id.clone()).or_insert_with(|| {
            order.push(device_id.clone());
            let dn = if device_name.is_empty() {
                device_id.clone()
            } else {
                device_name.clone()
            };
            (device_id.clone(), dn, 0, None)
        });
        entry.2 += 1;
        if let Some(t) = last_run_at {
            entry.3 = Some(entry.3.map(|x: i64| x.max(*t)).unwrap_or(*t));
        }
    }
    let by_device: Vec<Value> = order
        .iter()
        .filter_map(|id| devices.get(id))
        .map(|(did, dn, tasks, last)| {
            json!({
                "deviceId": did,
                "deviceName": dn,
                "tasks": tasks,
                "lastRunAt": last,
            })
        })
        .collect();
    json_ok(json!({
        "tasks": rows.len(),
        "byStatus": Value::Object(by_status),
        "byDevice": by_device,
    }))
}

async fn sync_status(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = field_str(&body, "id");
    let task = if id.is_empty() {
        None
    } else {
        load_task(&state, uid_of(&req), client_id_of(&req), id.clone()).await
    };
    let Some(task) = task else {
        return error_response(&ApiError::code(ErrorCode::NotFound, "task not found"), &rid);
    };
    let status_in = field_str(&body, "status");
    let status = if matches!(status_in.as_str(), "idle" | "running" | "paused" | "error") {
        status_in
    } else {
        "idle".to_string()
    };
    let now = now_secs();
    let tid = task.id.clone();
    let uid = uid_of(&req);
    let cid = client_id_of(&req);
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "update sync_tasks set status = ?1, updated_at = ?2
                 where id = ?3 and uid = ?4 and client_id = ?5",
                params![status, now, tid, uid, cid],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    json_ok(json!({"ok": true}))
}

async fn sync_claim_legacy(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let device_id = field_str(&body, "deviceId");
    let uid = uid_of(&req);
    let cid = client_id_of(&req);
    let now = now_secs();
    let res = state
        .db
        .write(move |tx| {
            let n = tx.execute(
                "update sync_tasks
                    set uid = ?1, client_id = ?2, updated_at = ?3
                  where device_id = ?4
                    and (uid = '' or uid is null or uid = ?1)
                    and ((uid = '' or uid is null) or uid <> ?1 or client_id <> ?2)",
                params![uid, cid, now, device_id],
            )?;
            Ok(n)
        })
        .await;
    match res {
        Ok(n) => json_ok(json!({"claimed": n as i64})),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

// ---------------------------------------------------------------------------
// versions（5 路由）
// ---------------------------------------------------------------------------

async fn version_list(
    State(state): State<Arc<KernelState>>,
    AxumPath(task_id): AxumPath<String>,
    req: Request,
) -> Response {
    let rid = request_id_of(&req);
    let task = match load_task_of(
        &state,
        payload_of(&req),
        uid_of(&req),
        client_id_of(&req),
        task_id.clone(),
    )
    .await
    {
        Ok(t) => t,
        Err(e) => return error_response(&e, &rid),
    };
    let query = parse_query(req.uri().query());
    let opts = ListOpts {
        path: query
            .get("path")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        q: query
            .get("q")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        limit: js_limit(query.get("limit"), 50.0),
        cursor: query
            .get("cursor")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
    };
    let mut val = list_versions(&state, &task.id, opts).await;
    if let Some(obj) = val.as_object_mut() {
        obj.insert("remoteDir".into(), json!(task.remote_dir));
        obj.insert("filesRoot".into(), json!(files_root()));
    }
    json_ok(val)
}

async fn version_restore(
    State(state): State<Arc<KernelState>>,
    AxumPath(task_id): AxumPath<String>,
    req: Request,
) -> Response {
    let rid = request_id_of(&req);
    let task = match load_task_of(
        &state,
        payload_of(&req),
        uid_of(&req),
        client_id_of(&req),
        task_id.clone(),
    )
    .await
    {
        Ok(t) => t,
        Err(e) => return error_response(&e, &rid),
    };
    let body = body_json(&req);
    let id = field_str(&body, "id");
    let to_path = body.get("toPath").and_then(|v| v.as_str());
    match restore_version(&state, &task, &id, to_path).await {
        Some((path, snapshot_id)) => json_ok(json!({
            "ok": true,
            "path": path,
            "snapshotId": snapshot_id,
        })),
        None => error_response(
            &ApiError::code(ErrorCode::NotFound, "version or target not found"),
            &rid,
        ),
    }
}

async fn version_delete(
    State(state): State<Arc<KernelState>>,
    AxumPath(task_id): AxumPath<String>,
    req: Request,
) -> Response {
    let rid = request_id_of(&req);
    let task = match load_task_of(
        &state,
        payload_of(&req),
        uid_of(&req),
        client_id_of(&req),
        task_id.clone(),
    )
    .await
    {
        Ok(t) => t,
        Err(e) => return error_response(&e, &rid),
    };
    let body = body_json(&req);
    let ids: Vec<String> = match body.get("ids") {
        Some(Value::Array(a)) => a.iter().map(|v| js_to_string(Some(v))).collect(),
        _ => Vec::new(),
    };
    let removed = delete_versions(&state, &task.id, &ids).await;
    let _ = removed;
    json_ok(json!({"ok": true, "removed": removed}))
}

async fn version_clear(
    State(state): State<Arc<KernelState>>,
    AxumPath(task_id): AxumPath<String>,
    req: Request,
) -> Response {
    let rid = request_id_of(&req);
    let task = match load_task_of(
        &state,
        payload_of(&req),
        uid_of(&req),
        client_id_of(&req),
        task_id.clone(),
    )
    .await
    {
        Ok(t) => t,
        Err(e) => return error_response(&e, &rid),
    };
    let removed = clear_versions(&state, &task.id).await;
    let _ = removed;
    json_ok(json!({"ok": true, "removed": removed}))
}

async fn version_prune(
    State(state): State<Arc<KernelState>>,
    AxumPath(task_id): AxumPath<String>,
    req: Request,
) -> Response {
    let rid = request_id_of(&req);
    let task = match load_task_of(
        &state,
        payload_of(&req),
        uid_of(&req),
        client_id_of(&req),
        task_id.clone(),
    )
    .await
    {
        Ok(t) => t,
        Err(e) => return error_response(&e, &rid),
    };
    let removed = prune_versions(&state, &task, None).await;
    let _ = removed;
    json_ok(json!({"ok": true, "removed": removed}))
}

// ---------------------------------------------------------------------------
// 元数据与路由
// ---------------------------------------------------------------------------

fn register_metas(state: &KernelState) {
    let m = |method: &str, path: &str, meta: RouteMeta| state.register_meta(method, path, meta);
    m(
        "GET",
        "/api/v1/sync/diff",
        RouteMeta::new("sync:read")
            .schema("sync.diff")
            .error_schemas(ERROR_SCHEMAS_400),
    );
    m(
        "POST",
        "/api/v1/sync/run",
        RouteMeta::new("sync:write")
            .schema("sync.run")
            .error_schemas(ERROR_SCHEMAS_400_404),
    );
    m("GET", "/api/v1/sync/jobs", RouteMeta::new("sync:read"));
    m(
        "GET",
        "/api/v1/sync/conflicts",
        RouteMeta::new("sync:read").schema("sync.conflicts_query"),
    );
    m(
        "POST",
        "/api/v1/sync/conflicts/resolve",
        RouteMeta::new("sync:write")
            .schema("sync.resolve")
            .error_schemas(ERROR_SCHEMAS_400_404),
    );
    m(
        "POST",
        "/api/v1/sync/tasks/upsert",
        RouteMeta::new("sync:write")
            .schema("sync.task_upsert")
            .error_schemas(ERROR_SCHEMAS_400_404),
    );
    m("GET", "/api/v1/sync/tasks", RouteMeta::new("sync:read"));
    m(
        "POST",
        "/api/v1/sync/tasks/delete",
        RouteMeta::new("sync:write")
            .schema("sync.task_id")
            .error_schemas(ERROR_SCHEMAS_404),
    );
    m(
        "POST",
        "/api/v1/sync/plan",
        RouteMeta::new("sync:write")
            .schema("sync.plan")
            .body(BodyMode::JsonLarge)
            .error_schemas(ERROR_SCHEMAS_400_404),
    );
    m(
        "POST",
        "/api/v1/sync/preview",
        RouteMeta::new("sync:read")
            .schema("sync.preview")
            .error_schemas(ERROR_SCHEMAS_400_403),
    );
    m(
        "POST",
        "/api/v1/sync/report",
        RouteMeta::new("sync:write")
            .schema("sync.report")
            .body(BodyMode::JsonLarge)
            .error_schemas(ERROR_SCHEMAS_400_404),
    );
    m(
        "GET",
        "/api/v1/sync/runs",
        RouteMeta::new("sync:read").schema("sync.runs_query"),
    );
    m(
        "POST",
        "/api/v1/sync/deleteRemote",
        RouteMeta::new("sync:write")
            .schema("sync.delete_remote")
            .body(BodyMode::JsonLarge)
            .error_schemas(ERROR_SCHEMAS_400_404),
    );
    m(
        "POST",
        "/api/v1/sync/mkdir",
        RouteMeta::new("sync:write")
            .schema("sync.mkdir")
            .error_schemas(ERROR_SCHEMAS_400_404),
    );
    m(
        "POST",
        "/api/v1/sync/probe",
        RouteMeta::new("sync:read").schema("sync.probe"),
    );
    m("POST", "/api/v1/sync/summary", RouteMeta::new("sync:read"));
    m(
        "POST",
        "/api/v1/sync/status",
        RouteMeta::new("sync:write")
            .schema("sync.status")
            .error_schemas(ERROR_SCHEMAS_404),
    );
    m(
        "POST",
        "/api/v1/sync/device/claimLegacy",
        RouteMeta::new("sync:write").schema("sync.claim_legacy"),
    );
    m(
        "GET",
        "/api/v1/sync/tasks/{taskId}/versions",
        RouteMeta::new("sync:read")
            .schema("sync.versions_query")
            .error_schemas(ERROR_SCHEMAS_403_404),
    );
    m(
        "POST",
        "/api/v1/sync/tasks/{taskId}/versions/restore",
        RouteMeta::new("sync:write")
            .schema("sync.version_restore")
            .error_schemas(ERROR_SCHEMAS_403_404),
    );
    m(
        "POST",
        "/api/v1/sync/tasks/{taskId}/versions/delete",
        RouteMeta::new("sync:write")
            .schema("sync.version_delete")
            .error_schemas(ERROR_SCHEMAS_403_404),
    );
    m(
        "POST",
        "/api/v1/sync/tasks/{taskId}/versions/clear",
        RouteMeta::new("sync:write").error_schemas(ERROR_SCHEMAS_403_404),
    );
    m(
        "POST",
        "/api/v1/sync/tasks/{taskId}/versions/prune",
        RouteMeta::new("sync:write").error_schemas(ERROR_SCHEMAS_403_404),
    );
}

fn ensure_prune_timer(state: &Arc<KernelState>) {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        let st = state.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(6 * 3600));
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let _ = prune_all(&st).await;
            }
        });
    });
}

pub fn router(state: &Arc<KernelState>) -> Router<Arc<KernelState>> {
    register_metas(state);
    ensure_prune_timer(state);
    Router::new()
        .route("/api/v1/sync/diff", get(sync_diff))
        .route("/api/v1/sync/run", post(sync_run))
        .route("/api/v1/sync/jobs", get(sync_jobs_list))
        .route("/api/v1/sync/conflicts", get(sync_conflicts))
        .route(
            "/api/v1/sync/conflicts/resolve",
            post(sync_conflict_resolve),
        )
        .route("/api/v1/sync/tasks/upsert", post(task_upsert))
        .route("/api/v1/sync/tasks", get(task_list))
        .route("/api/v1/sync/tasks/delete", post(task_delete))
        .route("/api/v1/sync/plan", post(sync_plan_route))
        .route("/api/v1/sync/preview", post(sync_preview))
        .route("/api/v1/sync/report", post(sync_report))
        .route("/api/v1/sync/runs", get(sync_runs))
        .route("/api/v1/sync/deleteRemote", post(sync_delete_remote))
        .route("/api/v1/sync/mkdir", post(sync_mkdir))
        .route("/api/v1/sync/probe", post(sync_probe))
        .route("/api/v1/sync/summary", post(sync_summary))
        .route("/api/v1/sync/status", post(sync_status))
        .route("/api/v1/sync/device/claimLegacy", post(sync_claim_legacy))
        .route("/api/v1/sync/tasks/{taskId}/versions", get(version_list))
        .route(
            "/api/v1/sync/tasks/{taskId}/versions/restore",
            post(version_restore),
        )
        .route(
            "/api/v1/sync/tasks/{taskId}/versions/delete",
            post(version_delete),
        )
        .route(
            "/api/v1/sync/tasks/{taskId}/versions/clear",
            post(version_clear),
        )
        .route(
            "/api/v1/sync/tasks/{taskId}/versions/prune",
            post(version_prune),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn failed_baseline_paths_excludes_failed_download_upload_and_conflict() {
        let applied = vec![
            json!({"path": "ok.png", "kind": "download", "ok": true}),
            json!({"path": "bad-download.py", "kind": "download", "ok": false}),
            json!({"path": "bad-upload.txt", "kind": "upload", "ok": false}),
            json!({"path": "conflict.txt", "kind": "conflict", "ok": false}),
            json!({"path": "done-delete.txt", "kind": "deleteRemote", "ok": true}),
            json!({"path": "bad-delete.txt", "kind": "deleteRemote", "ok": false}),
        ];
        let failed = failed_baseline_paths(&applied);
        assert!(failed.contains("bad-download.py"));
        assert!(failed.contains("bad-upload.txt"));
        assert!(failed.contains("conflict.txt"));
        assert!(!failed.contains("ok.png"));
        assert!(!failed.contains("done-delete.txt"));
        assert!(!failed.contains("bad-delete.txt"));
        assert_eq!(failed.len(), 3);
    }
}

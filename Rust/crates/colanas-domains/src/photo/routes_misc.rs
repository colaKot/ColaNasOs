//! photo 杂项路由：扫描策略（2）+ 缩略图缓存（3）。
use std::sync::Arc;

use axum::Json;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use colanas_core::access_policy::is_full_access;
use colanas_core::error::ApiError;
use colanas_http::body_json;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use serde_json::{Value, json};

use crate::files::thumb::{
    ThumbsSettings, clear_thumbs, read_thumbs_settings, thumbs_stats, write_thumbs_settings,
};

const SCAN_POLICY_KEY: &str = "photo.scanPolicy";

pub(crate) fn read_scan_policy(state: &KernelState) -> (bool, i64, bool) {
    let raw = state.config.get(SCAN_POLICY_KEY);
    let raw = raw.as_ref().and_then(|v| v.as_object());
    let auto_watch = raw
        .and_then(|m| m.get("autoWatch"))
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let verify_hours = raw
        .and_then(|m| m.get("verifyHours"))
        .and_then(|v| v.as_f64())
        .filter(|h| h.is_finite() && *h >= 0.0 && *h <= 168.0)
        .map(|h| h.trunc() as i64)
        .unwrap_or(6);
    let skip_hidden = raw
        .and_then(|m| m.get("skipHidden"))
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    (auto_watch, verify_hours, skip_hidden)
}

/// `scan-policy.ts#HIDDEN_NAMES`（大小写敏感，与 TS `Set.has(name)` 一致）
const HIDDEN_NAMES: &[&str] = &[
    "@eaDir",
    "#recycle",
    "#snapshot",
    "Thumbs.db",
    "desktop.ini",
];

/// `scan-policy.ts#isHiddenName`
pub(crate) fn is_hidden_name(name: &str) -> bool {
    if name.is_empty() || name.starts_with('.') || HIDDEN_NAMES.contains(&name) {
        return true;
    }
    let lower = name.to_lowercase();
    lower.ends_with(".tmp") || lower.ends_with(".part") || lower.ends_with(".crdownload")
}

/// `scan-policy.ts#shouldSkipName`
pub(crate) fn should_skip_name(state: &KernelState, name: &str) -> bool {
    read_scan_policy(state).2 && is_hidden_name(name)
}

fn scan_policy_json(p: (bool, i64, bool)) -> Value {
    json!({"autoWatch": p.0, "verifyHours": p.1, "skipHidden": p.2})
}

pub async fn scan_policy_get(State(state): State<Arc<KernelState>>) -> Response {
    json_ok(scan_policy_json(read_scan_policy(&state)))
}

pub async fn scan_policy_set(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let cur = read_scan_policy(&state);
    let auto_watch = body
        .get("autoWatch")
        .and_then(|v| v.as_bool())
        .unwrap_or(cur.0);
    let verify_hours = body
        .get("verifyHours")
        .and_then(|v| v.as_f64())
        .map(|v| v.trunc().clamp(0.0, 168.0) as i64)
        .unwrap_or(cur.1);
    let skip_hidden = body
        .get("skipHidden")
        .and_then(|v| v.as_bool())
        .unwrap_or(cur.2);
    let next = (auto_watch, verify_hours, skip_hidden);
    let _ = state
        .config
        .set(SCAN_POLICY_KEY, scan_policy_json(next))
        .await;
    // 改完立即重建监控订阅 / 校验定时器（对齐 TS `await libWatch.refresh()`）
    state.lib_watch.kick("photo");
    json_ok(scan_policy_json(next))
}

async fn thumbs_payload(state: &KernelState, can_manage: bool) -> Value {
    let data_dir = state.data_dir.to_string_lossy().to_string();
    let s: ThumbsSettings = read_thumbs_settings(&data_dir);
    let dir_for_stats = s.dir.clone();
    let (files, bytes) = tokio::task::spawn_blocking(move || thumbs_stats(&dir_for_stats))
        .await
        .unwrap_or((0, 0));
    let (dir, custom_dir, default_dir) = if can_manage {
        (
            s.dir.to_string_lossy().to_string(),
            s.custom_dir.clone(),
            s.default_dir.to_string_lossy().to_string(),
        )
    } else {
        (String::new(), String::new(), String::new())
    };
    json!({
        "canManage": can_manage,
        "dir": dir,
        "customDir": custom_dir,
        "defaultDir": default_dir,
        "concurrency": s.concurrency,
        "maxBytes": s.max_bytes,
        "files": files,
        "bytes": bytes,
    })
}

pub async fn thumbs_cache_get(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let payload = crate::video::payload_of(&req);
    json_ok(thumbs_payload(&state, is_full_access(&payload)).await)
}

pub async fn thumbs_cache_set(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let payload = crate::video::payload_of(&req);
    if !is_full_access(&payload) {
        return error_response(&ApiError::forbidden("仅管理员可以修改缩略图缓存设置"), &rid);
    }
    let body = body_json(&req);
    let data_dir = state.data_dir.to_string_lossy().to_string();
    match write_thumbs_settings(&data_dir, &body) {
        Ok(_) => json_ok(thumbs_payload(&state, true).await),
        // TS 路由的 400 响应声明 PhotoErrorResponse（error 必填），但 catch 分支只回 `{message}`，
        // fast-json-stringify 序列化时抛 `"error" is required!` → 最终 500；按现状 1:1 对齐。
        Err(_) => error_response(&ApiError::internal("\"error\" is required!"), &rid),
    }
}

pub async fn thumbs_cache_clear(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let payload = crate::video::payload_of(&req);
    if !is_full_access(&payload) {
        return error_response(&ApiError::forbidden("仅管理员可以修改缩略图缓存设置"), &rid);
    }
    let data_dir = state.data_dir.to_string_lossy().to_string();
    let s = read_thumbs_settings(&data_dir);
    let dir_for_clear = s.dir.clone();
    let (files, bytes) = tokio::task::spawn_blocking(move || clear_thumbs(&dir_for_clear))
        .await
        .unwrap_or((0, 0));
    state.cache.reset();
    json_ok(json!({"ok": true, "files": files, "freedBytes": bytes}))
}

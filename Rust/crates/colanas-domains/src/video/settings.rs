//! 影视设置（字幕抓取 / 转码 / 进度条缩略图）：`GET` / `PUT /api/v1/video/settings`
//! （迁移自 `src/modules/video/routes/settings.ts` 的设置读写部分）。

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::get;
use colanas_core::error::ApiError;
use colanas_core::json_util::{js_number, js_string};
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use serde_json::{Map, Value, json};

const SUB_CFG: &str = "video.subtitle";
const TRANS_CFG: &str = "video.transcode";
const TRICK_CFG: &str = "video.trickplay";
const HWACCELS: [&str; 5] = ["auto", "nvenc", "qsv", "amf", "cpu"];

fn config_map(state: &KernelState, key: &str) -> Map<String, Value> {
    match state.config.get(key) {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

fn js_truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

fn bool_field(raw: &Map<String, Value>, key: &str, default: bool) -> bool {
    match raw.get(key) {
        None => default,
        Some(Value::Null) => false,
        Some(v) => js_truthy(Some(v)),
    }
}

fn str_field(raw: &Map<String, Value>, key: &str, default: &str) -> String {
    match raw.get(key) {
        None => default.to_string(),
        Some(Value::Null) => String::new(),
        Some(v) => js_string(Some(v)),
    }
}

fn int_field(raw: &Map<String, Value>, key: &str, default: i64) -> i64 {
    match raw.get(key) {
        None => default,
        Some(Value::Null) => 0,
        Some(v) => {
            let n = js_number(Some(v));
            if n.is_finite() {
                n.trunc() as i64
            } else {
                default
            }
        }
    }
}

struct SubtitleConf {
    pre_extract: bool,
    default_lang: String,
    jav_user: String,
    jav_pass: String,
    assrt_token: String,
    open_subtitles_key: String,
    xunlei: bool,
    daily_enable: bool,
    daily_hour: i64,
}

fn daily_schedule_from_raw(raw: &Map<String, Value>) -> (bool, Option<i64>) {
    let enabled = match raw.get("dailyEnable") {
        None => true,
        Some(v) => js_truthy(Some(v)),
    };
    // TS `now.getHours() === s.dailyHour` 严格相等：null / 字符串 / 非整数均不命中。
    let hour = match raw.get("dailyHour") {
        None => Some(4),
        Some(Value::Number(n)) => n
            .as_f64()
            .filter(|f| f.is_finite() && f.fract() == 0.0 && *f >= 0.0 && *f <= 23.0)
            .map(|f| f as i64),
        Some(_) => None,
    };
    (enabled, hour)
}

pub(crate) fn daily_schedule_of(state: &KernelState) -> (bool, Option<i64>) {
    daily_schedule_from_raw(&config_map(state, SUB_CFG))
}
fn subtitle_conf(state: &KernelState) -> SubtitleConf {
    let raw = config_map(state, SUB_CFG);
    SubtitleConf {
        pre_extract: bool_field(&raw, "preExtract", false),
        default_lang: str_field(&raw, "defaultLang", "zh-CN"),
        jav_user: str_field(&raw, "javUser", ""),
        jav_pass: str_field(&raw, "javPass", ""),
        assrt_token: str_field(&raw, "assrtToken", ""),
        open_subtitles_key: str_field(&raw, "openSubtitlesKey", ""),
        xunlei: bool_field(&raw, "xunlei", true),
        daily_enable: bool_field(&raw, "dailyEnable", true),
        daily_hour: int_field(&raw, "dailyHour", 4),
    }
}

struct TranscodeConf {
    hwaccel: String,
    temp_dir: String,
}

fn transcode_conf(state: &KernelState) -> TranscodeConf {
    let raw = config_map(state, TRANS_CFG);
    TranscodeConf {
        hwaccel: str_field(&raw, "hwaccel", "auto"),
        temp_dir: str_field(&raw, "tempDir", ""),
    }
}

struct TrickplayConf {
    enabled: bool,
    cache_dir: String,
    hwaccel: bool,
}

fn trickplay_conf(state: &KernelState) -> TrickplayConf {
    let raw = config_map(state, TRICK_CFG);
    TrickplayConf {
        enabled: bool_field(&raw, "enabled", false),
        cache_dir: str_field(&raw, "cacheDir", ""),
        hwaccel: bool_field(&raw, "hwaccel", true),
    }
}

fn is_writable_dir(path: &str) -> bool {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(_) => return false,
    };
    if !meta.is_dir() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o222 != 0
    }
    #[cfg(not(unix))]
    {
        !meta.permissions().readonly()
    }
}

fn hls_root(state: &KernelState) -> String {
    let conf = transcode_conf(state);
    let custom = conf.temp_dir.trim();
    if !custom.is_empty() && is_writable_dir(custom) {
        return custom.to_string();
    }
    format!("{}/hls", state.data_dir.to_string_lossy())
}

pub(crate) fn trickplay_root(state: &KernelState) -> String {
    let conf = trickplay_conf(state);
    let base = if conf.cache_dir.trim().is_empty() {
        state.data_dir.to_string_lossy().to_string()
    } else {
        conf.cache_dir.trim().to_string()
    };
    PathBuf::from(base)
        .join("trickplay")
        .to_string_lossy()
        .to_string()
}

pub(crate) async fn set_trickplay_cache_dir(
    state: &Arc<KernelState>,
    dir: &str,
) -> Result<(), String> {
    let mut next = config_map(state, TRICK_CFG);
    next.insert("cacheDir".into(), Value::String(dir.to_string()));
    state
        .config
        .set(TRICK_CFG, Value::Object(next))
        .await
        .map_err(|e| e.to_string())
}

pub(crate) fn trickplay_enabled(state: &KernelState) -> bool {
    trickplay_conf(state).enabled
}

fn hwaccel_enabled_of(raw: &Map<String, Value>) -> bool {
    !matches!(raw.get("hwaccel"), Some(Value::Bool(false)))
}

pub(crate) fn trickplay_hwaccel_enabled(state: &KernelState) -> bool {
    // TS `trickplayConf(k).hwaccel !== false`：显式 null 也按启用（与 GET 序列化 false 不同）。
    hwaccel_enabled_of(&config_map(state, TRICK_CFG))
}

fn trickplay_migration_patch(raw_val: Option<&Value>) -> Option<Map<String, Value>> {
    let mut raw = match raw_val {
        Some(Value::Object(m)) => m.clone(),
        None => Map::new(),
        Some(_) => Map::new(),
    };
    if let Some(Value::Number(n)) = raw.get("hwMode")
        && n.as_f64() == Some(2.0)
    {
        return None;
    }
    raw.insert("hwaccel".to_string(), json!(true));
    raw.insert("hwMode".to_string(), json!(2));
    Some(raw)
}

/// 一次性迁移 hwaccel 语义（TS 在服务启动时执行）：旧版没有 `hwMode=2` 的配置统一归为新语义。
async fn ensure_trickplay_migration(state: &Arc<KernelState>) -> Result<(), String> {
    let raw_val = state.config.get(TRICK_CFG);
    let Some(raw) = trickplay_migration_patch(raw_val.as_ref()) else {
        return Ok(());
    };
    state
        .config
        .set(TRICK_CFG, Value::Object(raw))
        .await
        .map_err(|e| e.to_string())
}

/// 路由注册时触发启动期迁移（TS 在 registerVideoSettings 中 await 执行）。
pub(crate) fn schedule_startup_migration(state: &Arc<KernelState>) {
    let st = state.clone();
    tokio::spawn(async move {
        let _ = ensure_trickplay_migration(&st).await;
    });
}

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

async fn settings_get(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    if let Err(e) = ensure_trickplay_migration(&state).await {
        return internal(&rid, e);
    }
    let s = subtitle_conf(&state);
    let raw_sub = config_map(&state, SUB_CFG);
    let t = transcode_conf(&state);
    let tp = trickplay_conf(&state);
    json_ok(json!({
        "subtitle": {
            "preExtract": s.pre_extract,
            "defaultLang": s.default_lang,
            "javUser": s.jav_user,
            "javPass": s.jav_pass,
            "javConfigured": js_truthy(raw_sub.get("javPass")),
            "assrtToken": s.assrt_token,
            "assrtConfigured": js_truthy(raw_sub.get("assrtToken")),
            "openSubtitlesKey": s.open_subtitles_key,
            "openSubtitlesConfigured": js_truthy(raw_sub.get("openSubtitlesKey")),
            "xunlei": s.xunlei,
            "dailyEnable": s.daily_enable,
            "dailyHour": s.daily_hour,
        },
        "transcode": {
            "hwaccel": t.hwaccel,
            "tempDir": t.temp_dir,
            "effectiveTempDir": hls_root(&state),
        },
        "trickplay": {
            "enabled": tp.enabled,
            "hwaccel": tp.hwaccel,
            "cacheDir": tp.cache_dir,
            "effectiveDir": trickplay_root(&state),
        },
    }))
}

async fn settings_put(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    if let Err(e) = ensure_trickplay_migration(&state).await {
        return internal(&rid, e);
    }
    let body = body_json(&req);

    if let Some(Value::Object(b)) = body.get("subtitle") {
        let mut next = config_map(&state, SUB_CFG);
        if b.contains_key("preExtract") {
            next.insert(
                "preExtract".to_string(),
                json!(matches!(b.get("preExtract"), Some(Value::Bool(true)))),
            );
        }
        if b.contains_key("defaultLang") {
            let v = js_string(b.get("defaultLang")).trim().to_string();
            next.insert(
                "defaultLang".to_string(),
                json!(if v.is_empty() { "zh-CN" } else { &v }),
            );
        }
        if b.contains_key("javUser") {
            let v = js_string(b.get("javUser")).trim().to_string();
            next.insert("javUser".to_string(), json!(v));
        }
        if let Some(v) = b.get("javPass")
            && !v.is_null()
        {
            let s = js_string(Some(v));
            if !s.is_empty() {
                next.insert("javPass".to_string(), json!(s));
            }
        }
        if b.contains_key("assrtToken") {
            let v = js_string(b.get("assrtToken")).trim().to_string();
            next.insert("assrtToken".to_string(), json!(v));
        }
        if b.contains_key("openSubtitlesKey") {
            let v = js_string(b.get("openSubtitlesKey")).trim().to_string();
            next.insert("openSubtitlesKey".to_string(), json!(v));
        }
        if b.contains_key("xunlei") {
            next.insert(
                "xunlei".to_string(),
                json!(matches!(b.get("xunlei"), Some(Value::Bool(true)))),
            );
        }
        if b.contains_key("dailyEnable") {
            next.insert(
                "dailyEnable".to_string(),
                json!(matches!(b.get("dailyEnable"), Some(Value::Bool(true)))),
            );
        }
        if let Some(v) = b.get("dailyHour") {
            let h = js_number(Some(v));
            if h.is_finite() && (0.0..=23.0).contains(&h) {
                next.insert("dailyHour".to_string(), json!(h.floor() as i64));
            }
        }
        if let Err(e) = state.config.set(SUB_CFG, Value::Object(next)).await {
            return internal(&rid, e);
        }
    }

    if let Some(Value::Object(b)) = body.get("transcode") {
        let mut next = config_map(&state, TRANS_CFG);
        if b.contains_key("hwaccel") {
            let v = js_string(b.get("hwaccel")).trim().to_string();
            next.insert(
                "hwaccel".to_string(),
                json!(if HWACCELS.contains(&v.as_str()) {
                    v
                } else {
                    "auto".to_string()
                }),
            );
        }
        if b.contains_key("tempDir") {
            let v = js_string(b.get("tempDir")).trim().to_string();
            next.insert("tempDir".to_string(), json!(v));
        }
        if let Err(e) = state.config.set(TRANS_CFG, Value::Object(next)).await {
            return internal(&rid, e);
        }
    }

    if let Some(Value::Object(b)) = body.get("trickplay") {
        let cur_enabled = trickplay_conf(&state).enabled;
        let mut next = config_map(&state, TRICK_CFG);
        if b.contains_key("enabled") {
            next.insert(
                "enabled".to_string(),
                json!(matches!(b.get("enabled"), Some(Value::Bool(true)))),
            );
        }
        if b.contains_key("hwaccel") {
            next.insert(
                "hwaccel".to_string(),
                json!(matches!(b.get("hwaccel"), Some(Value::Bool(true)))),
            );
        }
        next.insert("hwMode".to_string(), json!(2));
        if let Err(e) = state.config.set(TRICK_CFG, Value::Object(next)).await {
            return internal(&rid, e);
        }
        if matches!(b.get("enabled"), Some(Value::Bool(true))) && !cur_enabled {
            let libs = state
                .db
                .read(|conn| {
                    let mut stmt = conn.prepare("select id from video_libraries")?;
                    let mut rows = stmt.query([])?;
                    let mut out = Vec::new();
                    while let Some(r) = rows.next()? {
                        out.push(r.get::<_, String>(0)?);
                    }
                    Ok(out)
                })
                .await;
            let libs = match libs {
                Ok(v) => v,
                Err(e) => return internal(&rid, e),
            };
            for lib_id in libs {
                let _ = state
                    .queue
                    .enqueue_if_idle(
                        "video.trickplay",
                        &json!({ "libraryId": lib_id }),
                        None,
                        Some(2),
                    )
                    .await;
            }
        }
    }
    json_ok(json!({ "ok": true }))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new().route(
        "/api/v1/video/settings",
        get(settings_get).put(settings_put),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conf_defaults_and_helpers() {
        assert!(js_truthy(Some(&json!("x"))));
        assert!(!js_truthy(Some(&json!(""))));
        assert!(js_truthy(Some(&json!(1))));
        assert!(!js_truthy(Some(&Value::Null)));
        assert_eq!(str_field(&Map::new(), "a", "d"), "d");
        assert_eq!(int_field(&Map::new(), "a", 4), 4);
        assert!(bool_field(&Map::new(), "a", true));
        let mut nulls = Map::new();
        nulls.insert("s".to_string(), Value::Null);
        assert_eq!(str_field(&nulls, "s", "d"), "");
        assert_eq!(int_field(&nulls, "s", 4), 0);
        assert!(!bool_field(&nulls, "s", true));
        assert!(!bool_field(&nulls, "s", false));
        assert_eq!(str_field(&Map::new(), "a", "zh-CN"), "zh-CN");
        assert!(hwaccel_enabled_of(&Map::new()));
        assert!(!hwaccel_enabled_of(
            &json!({"hwaccel": false}).as_object().unwrap().clone()
        ));
        assert!(hwaccel_enabled_of(&nulls.clone()));
        assert!(hwaccel_enabled_of(
            &json!({"hwaccel": "false"}).as_object().unwrap().clone()
        ));
        assert_eq!(daily_schedule_from_raw(&Map::new()), (true, Some(4)));
        let mut bad_hour = Map::new();
        bad_hour.insert("dailyHour".to_string(), Value::Null);
        assert_eq!(daily_schedule_from_raw(&bad_hour), (true, None));
        bad_hour.insert("dailyHour".to_string(), json!("4"));
        assert_eq!(daily_schedule_from_raw(&bad_hour), (true, None));
        bad_hour.insert("dailyHour".to_string(), json!(4.5));
        assert_eq!(daily_schedule_from_raw(&bad_hour), (true, None));
        bad_hour.insert("dailyHour".to_string(), json!(4));
        assert_eq!(daily_schedule_from_raw(&bad_hour), (true, Some(4)));
        bad_hour.insert("dailyEnable".to_string(), Value::Null);
        assert_eq!(daily_schedule_from_raw(&bad_hour), (false, Some(4)));
        assert!(!HWACCELS.contains(&"NVENC"));
    }

    #[test]
    fn trickplay_migration_patch_cases() {
        let fresh = trickplay_migration_patch(None).unwrap();
        assert_eq!(fresh.get("hwaccel"), Some(&json!(true)));
        assert_eq!(fresh.get("hwMode"), Some(&json!(2)));
        let old = json!({"cacheDir": "C:/tp", "hwaccel": false});
        let patched = trickplay_migration_patch(Some(&old)).unwrap();
        assert_eq!(patched.get("cacheDir"), Some(&json!("C:/tp")));
        assert_eq!(patched.get("hwaccel"), Some(&json!(true)));
        assert_eq!(patched.get("hwMode"), Some(&json!(2)));
        let already = json!({"hwMode": 2, "hwaccel": false});
        assert!(trickplay_migration_patch(Some(&already)).is_none());
        let legacy_v1 = json!({"hwMode": 1, "hwaccel": false});
        assert!(trickplay_migration_patch(Some(&legacy_v1)).is_some());
    }
}

//! discover 域（迁移自 `src/modules/discover/`）：24 条路由。
//!
//! 离线 NFO 刮削与元数据、TMDB 发现目录/搜索/详情（三层缓存 + 快照兜底）、收藏三态、
//! 图片代理与磁盘缓存、榜单快照维护、豆瓣 Cookie 设置/自检/榜单/评分补齐、静态风格表。

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::Path as FsPath;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path as AxumPath, Request, State};
use axum::http::{StatusCode, header};
use axum::response::Response;
use axum::routing::{get, post};
use colanas_core::error::ApiError;
use colanas_core::json_util::{js_number, js_string};
use colanas_http::meta::RouteMeta;
use colanas_http::query::parse_query;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::{AuthUser, KernelState};
use colanas_http::{body_json, request_id_of};
use regex_automata::meta::Regex;
use regex_automata::util::syntax;
use rusqlite::{OptionalExtension, params_from_iter};
use serde_json::{Map, Value, json};

use crate::discover_remote::{
    TmdbConfig, attach_cached_ratings, cached_ratings, douban_cache_stats, douban_catalog,
    douban_test, encode_uri_component, enrich_douban, fetch_douban_chart, fetch_douban_rating,
    fetch_image_to, is_configured, is_js_truthy, normalize_config, now_secs, opt_num_json,
    opt_str_json, rating_provider_of, set_rating_provider, slice_chars, tmdb_get, to_card,
    to_catalog_item,
};
use crate::files::fs_root::{files_root, resolve_in_root};
use crate::files::visibility::{path_visible, visibility_of};
use crate::system::active_proxy;

const MAX_NFO: u64 = 512 * 1024;
const FRESH_SEC: i64 = 6 * 60 * 60;
const RETAIN_SEC: i64 = 7 * 24 * 60 * 60;
const L1_TTL_MS: i64 = 60 * 1000;
const FAVORITE_STATES: &[&str] = &["watching", "downloading", "downloaded", "owned"];
const ERROR_SCHEMAS_400: &[u16] = &[400];

const MOVIE_GENRES: &[(i64, &str)] = &[
    (28, "动作"),
    (12, "冒险"),
    (16, "动画"),
    (35, "喜剧"),
    (80, "犯罪"),
    (99, "纪录片"),
    (18, "剧情"),
    (10751, "家庭"),
    (14, "奇幻"),
    (27, "恐怖"),
    (9648, "悬疑"),
    (10749, "爱情"),
    (878, "科幻"),
    (53, "惊悚"),
    (10752, "战争"),
    (37, "西部"),
];

const TV_GENRES: &[(i64, &str)] = &[
    (10759, "动作冒险"),
    (16, "动画"),
    (35, "喜剧"),
    (80, "犯罪"),
    (99, "纪录片"),
    (18, "剧情"),
    (10751, "家庭"),
    (9648, "悬疑"),
    (10764, "真人秀"),
    (10765, "科幻奇幻"),
];

// ---------------------------------------------------------------------------
// 进程内 L1 缓存（60 秒）
// ---------------------------------------------------------------------------

static L1_CACHE: LazyLock<Mutex<HashMap<String, (i64, Value)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn l1_clear() {
    if let Ok(mut g) = L1_CACHE.lock() {
        g.clear();
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

type SourceListRow = (String, String, String, Option<String>);
type MetaListRow = (
    String,
    String,
    Option<String>,
    Option<i64>,
    Option<String>,
    Option<f64>,
    i64,
);

fn raw_error(status: u16, error: &str, message: &str) -> ApiError {
    ApiError {
        status,
        error: error.to_string(),
        message: message.to_string(),
        extra: Map::new(),
        include_status_code: false,
        include_message: true,
    }
}

fn payload_of(req: &Request) -> colanas_core::auth::TokenPayload {
    req.extensions()
        .get::<AuthUser>()
        .map(|u| u.0.clone())
        .unwrap_or_else(|| colanas_core::auth::TokenPayload {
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

fn q_str(q: &Map<String, Value>, key: &str) -> String {
    match q.get(key) {
        Some(v) => js_string(Some(v)),
        None => String::new(),
    }
}

fn js_num_key(f: f64) -> String {
    if !f.is_finite() {
        return "NaN".to_string();
    }
    if f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 {
        format!("{}", f as i64)
    } else {
        format!("{f}")
    }
}

fn num_json(f: f64) -> Value {
    if !f.is_finite() {
        Value::Null
    } else if f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 {
        json!(f as i64)
    } else {
        json!(f)
    }
}

fn json_number_or_zero(v: Option<&Value>) -> Value {
    let n = js_number(v);
    if n.is_finite() && n != 0.0 {
        num_json(n)
    } else {
        json!(0)
    }
}

fn opt_int(v: Option<&Value>) -> Option<i64> {
    let n = js_number(v);
    if n.is_finite() { Some(n as i64) } else { None }
}

// ---------------------------------------------------------------------------
// 快照存储（对齐 kernel/catalog-store.ts）
// ---------------------------------------------------------------------------

struct Snapshot {
    payload: Value,
    snapshot_at: i64,
}

fn is_fresh(snapshot_at: i64, ttl_sec: i64) -> bool {
    if snapshot_at == 0 {
        return false;
    }
    now_secs() - snapshot_at <= ttl_sec.max(1)
}

async fn read_snapshot(
    state: &Arc<KernelState>,
    catalog_type: &str,
    key: &str,
) -> Option<Snapshot> {
    let ct = catalog_type.to_string();
    let k = key.to_string();
    let row = state
        .db
        .read(move |conn| {
            let r = conn
                .query_row(
                    "select catalog_type, key, payload, item_count, snapshot_at
                       from media_catalog
                      where catalog_type = ?1 and key = ?2",
                    rusqlite::params![ct, k],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, Option<i64>>(3)?,
                            r.get::<_, Option<i64>>(4)?,
                        ))
                    },
                )
                .optional()?;
            Ok(r)
        })
        .await
        .ok()
        .flatten();
    let (_, _, payload, _item_count, snapshot_at) = row?;
    let parsed = serde_json::from_str::<Value>(&payload).ok()?;
    Some(Snapshot {
        payload: parsed,
        snapshot_at: snapshot_at.unwrap_or(0),
    })
}

async fn prune_snapshots_state(
    state: &Arc<KernelState>,
    catalog_type: Option<&str>,
    retain_sec: i64,
) -> i64 {
    let retain = retain_sec.max(3600);
    let before = now_secs() - retain;
    let ct = catalog_type.map(|s| s.to_string());
    let res = state
        .db
        .write(move |tx| {
            let changed = match &ct {
                Some(c) => tx.execute(
                    "delete from media_catalog where snapshot_at < ?1 and catalog_type = ?2",
                    rusqlite::params![before, c],
                )?,
                None => tx.execute(
                    "delete from media_catalog where snapshot_at < ?1",
                    rusqlite::params![before],
                )?,
            };
            Ok(changed as i64)
        })
        .await;
    res.unwrap_or(0)
}

async fn write_snapshot(
    state: &Arc<KernelState>,
    catalog_type: &str,
    key: &str,
    payload: &Value,
    item_count: i64,
) {
    let ts = now_secs();
    let body = serde_json::to_string(payload).unwrap_or_else(|_| "null".to_string());
    let ct = catalog_type.to_string();
    let key_s = key.to_string();
    let ct2 = ct.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into media_catalog (catalog_type, key, payload, item_count, snapshot_at)
                 values (?1, ?2, ?3, ?4, ?5)
                 on conflict(catalog_type, key) do update set
                   payload = excluded.payload,
                   item_count = excluded.item_count,
                   snapshot_at = excluded.snapshot_at",
                rusqlite::params![ct, key_s, body, item_count, ts],
            )?;
            Ok(())
        })
        .await;
    // 写入时顺手清理过期行（按 catalog_type）
    let before = ts - RETAIN_SEC.max(3600);
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "delete from media_catalog where snapshot_at < ?1 and catalog_type = ?2",
                rusqlite::params![before, ct2],
            )?;
            Ok(())
        })
        .await;
}

struct SnapshotRow {
    catalog_type: String,
    key: String,
    item_count: i64,
    snapshot_at: i64,
}

async fn list_snapshots_state(state: &Arc<KernelState>) -> Vec<SnapshotRow> {
    state
        .db
        .read(|conn| {
            let mut stmt = conn.prepare(
                "select catalog_type, key, item_count, snapshot_at
                   from media_catalog
                  order by snapshot_at desc, key asc
                  limit 500",
            )?;
            let mut mapped = stmt.query_map([], |r| {
                Ok(SnapshotRow {
                    catalog_type: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    key: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    item_count: r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                    snapshot_at: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                })
            })?;
            let mut out = Vec::new();
            for r in mapped.by_ref() {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default()
}

fn results_count(v: &Value) -> i64 {
    v.get("results")
        .and_then(|r| r.as_array())
        .map(|a| a.len() as i64)
        .unwrap_or(0)
}

/// ureq 是阻塞 IO（最长 10s 超时）：放进 blocking 线程池，别占 tokio worker。
async fn tmdb_get_async(
    cfg: TmdbConfig,
    api_path: String,
    params: Vec<(&'static str, String)>,
) -> Result<Value, String> {
    tokio::task::spawn_blocking(move || tmdb_get(&cfg, &api_path, &params))
        .await
        .map_err(|e| format!("TMDB 请求失败：{e}"))?
}

/// 正在后台刷新的 key 集合（同一 key 同时只跑一个刷新）。
static REFRESHING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

/// 三层取数：L1 → 数据库快照（6 小时内新鲜）→ 上游；上游失败回退旧快照。
/// 快照过期时先返回旧快照、后台单飞刷新（stale-while-revalidate），避免打开发现页等 1s 网络。
async fn cached_value<F, Fut>(
    state: &Arc<KernelState>,
    key: &str,
    fetch: F,
    item_count_of: Option<fn(&Value) -> i64>,
) -> Result<(Value, bool, i64), String>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = Result<Value, String>> + Send + 'static,
{
    let now = now_ms();
    if let Ok(g) = L1_CACHE.lock()
        && let Some((at, val)) = g.get(key)
        && now - *at < L1_TTL_MS
    {
        return Ok((val.clone(), false, *at / 1000));
    }
    let snap = read_snapshot(state, "tmdb", key).await;
    if let Some(s) = snap {
        if is_fresh(s.snapshot_at, FRESH_SEC) {
            let at = now_ms();
            if let Ok(mut g) = L1_CACHE.lock() {
                g.insert(key.to_string(), (at, s.payload.clone()));
            }
            return Ok((s.payload, false, s.snapshot_at));
        }
        // 过期快照：先返回旧数据（stale 置 false，不触发前端「离线缓存」提示），后台刷新
        let should_spawn = {
            let mut g = REFRESHING.lock().unwrap_or_else(|e| e.into_inner());
            g.insert(key.to_string())
        };
        let payload = s.payload.clone();
        let snapshot_at = s.snapshot_at;
        let at = now_ms();
        if let Ok(mut g) = L1_CACHE.lock() {
            g.insert(key.to_string(), (at, payload.clone()));
        }
        if should_spawn {
            let st = state.clone();
            let key_s = key.to_string();
            let count_of = item_count_of;
            tokio::spawn(async move {
                if let Ok(value) = fetch().await {
                    let at = now_ms();
                    if let Ok(mut g) = L1_CACHE.lock() {
                        g.insert(key_s.clone(), (at, value.clone()));
                    }
                    let count = count_of.map(|f| f(&value)).unwrap_or(0);
                    write_snapshot(&st, "tmdb", &key_s, &value, count).await;
                }
                if let Ok(mut g) = REFRESHING.lock() {
                    g.remove(&key_s);
                }
            });
        }
        return Ok((payload, false, snapshot_at));
    }
    match fetch().await {
        Ok(value) => {
            let at = now_ms();
            if let Ok(mut g) = L1_CACHE.lock() {
                g.insert(key.to_string(), (at, value.clone()));
            }
            let count = item_count_of.map(|f| f(&value)).unwrap_or(0);
            write_snapshot(state, "tmdb", key, &value, count).await;
            Ok((value, false, now_secs()))
        }
        Err(err) => Err(err),
    }
}

// ---------------------------------------------------------------------------
// 设置 / 配置
// ---------------------------------------------------------------------------

fn config_string(state: &KernelState, key: &str) -> String {
    match state.config.get(key) {
        Some(v) if is_js_truthy(&v) => js_string(Some(&v)),
        _ => String::new(),
    }
}

fn tmdb_config(state: &KernelState) -> TmdbConfig {
    normalize_config(state.config.get("discover.tmdb").as_ref())
}

fn settings_payload(state: &KernelState, cfg: &TmdbConfig) -> Value {
    json!({
        "apiKeyConfigured": is_configured(cfg),
        "apiKey": cfg.api_key,
        "baseUrl": cfg.base_url,
        "language": cfg.language,
        "imageBase": cfg.image_base,
        "ratingProvider": rating_provider_of(state),
        "proxyUrl": active_proxy(),
    })
}

async fn discover_settings_get(State(state): State<Arc<KernelState>>) -> Response {
    let cfg = tmdb_config(&state);
    json_ok(settings_payload(&state, &cfg))
}

async fn discover_settings_set(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let current = state.config.get("discover.tmdb").unwrap_or(Value::Null);
    let mut next: Map<String, Value> = current.as_object().cloned().unwrap_or_default();
    if let Some(Value::String(s)) = body.get("apiKey")
        && !s.is_empty()
    {
        next.insert("apiKey".into(), Value::String(s.clone()));
    }
    for key in ["baseUrl", "language", "imageBase"] {
        if let Some(v) = body.get(key)
            && is_js_truthy(v)
        {
            next.insert(key.into(), v.clone());
        }
    }
    let next_val = Value::Object(next);
    let _ = state.config.set("discover.tmdb", next_val.clone()).await;
    if let Some(rp) = body.get("ratingProvider") {
        set_rating_provider(&state, rp).await;
    }
    l1_clear();
    let cfg = normalize_config(Some(&next_val));
    json_ok(settings_payload(&state, &cfg))
}

async fn discover_settings_test(State(state): State<Arc<KernelState>>) -> Response {
    let cfg = tmdb_config(&state);
    let proxy_url = active_proxy();
    let started = Instant::now();
    match tmdb_get_async(cfg.clone(), "/configuration".to_string(), Vec::new()).await {
        Ok(_) => json_ok(json!({
            "ok": true,
            "elapsedMs": started.elapsed().as_millis() as i64,
            "proxyUrl": proxy_url,
            "imageBaseUrl": cfg.image_base,
            "message": "连接成功",
        })),
        Err(err) => json_ok(json!({
            "ok": false,
            "elapsedMs": started.elapsed().as_millis() as i64,
            "proxyUrl": proxy_url,
            "imageBaseUrl": cfg.image_base,
            "message": format!("连接失败：{}", slice_chars(&err, 200)),
        })),
    }
}

// ---------------------------------------------------------------------------
// 卡片标记 / 列表收尾
// ---------------------------------------------------------------------------

fn id_binds(ids: &[i64]) -> Vec<rusqlite::types::Value> {
    ids.iter()
        .map(|n| rusqlite::types::Value::Integer(*n))
        .collect()
}

async fn mark_flags(
    state: &Arc<KernelState>,
    items: Vec<Value>,
    media: &str,
    uid: &str,
) -> Vec<Value> {
    let ids: Vec<i64> = items
        .iter()
        .filter_map(|it| {
            let n = js_number(it.get("id"));
            if n.is_finite() && n > 0.0 {
                Some(n as i64)
            } else {
                None
            }
        })
        .collect();
    if ids.is_empty() {
        return items;
    }
    let placeholders = vec!["?"; ids.len()].join(", ");
    // owned
    let owned_sql = format!(
        "select distinct nfo_tmdb_id from video_items where nfo_tmdb_id in ({placeholders})"
    );
    let owned_binds = id_binds(&ids);
    let owned_res: Result<Vec<i64>, _> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&owned_sql)?;
            let mut mapped = stmt.query_map(params_from_iter(owned_binds.iter()), |r| {
                r.get::<_, Option<i64>>(0)
            })?;
            let mut out = Vec::new();
            for r in mapped.by_ref() {
                if let Some(v) = r? {
                    out.push(v);
                }
            }
            Ok(out)
        })
        .await;
    let owned: HashSet<i64> = match owned_res {
        Ok(v) => v.into_iter().collect(),
        Err(_) => return items,
    };
    // favorites
    let mut fav: HashMap<i64, String> = HashMap::new();
    if !uid.is_empty() {
        let fav_sql = format!(
            "select tmdb_id, state from discover_favorites
              where uid = ? and media_type = ? and tmdb_id in ({placeholders})"
        );
        let uid_s = uid.to_string();
        let media_s = media.to_string();
        let mut binds: Vec<rusqlite::types::Value> = Vec::new();
        binds.push(rusqlite::types::Value::Text(uid_s));
        binds.push(rusqlite::types::Value::Text(media_s));
        binds.extend(id_binds(&ids));
        let fav_res: Result<Vec<(i64, String)>, _> = state
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare(&fav_sql)?;
                let mut mapped = stmt.query_map(params_from_iter(binds.iter()), |r| {
                    Ok((
                        r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    ))
                })?;
                let mut out = Vec::new();
                for r in mapped.by_ref() {
                    out.push(r?);
                }
                Ok(out)
            })
            .await;
        match fav_res {
            Ok(rows) => {
                for (tmdb_id, st) in rows {
                    let st = if st.is_empty() {
                        "watching".to_string()
                    } else {
                        st
                    };
                    fav.insert(tmdb_id, st);
                }
            }
            Err(_) => return items,
        }
    }
    // pt_downloads（内部 try/catch，失败当没有）
    let mut downloading: HashSet<i64> = HashSet::new();
    let mut completed: HashSet<i64> = HashSet::new();
    if !uid.is_empty() {
        let pd_sql = format!(
            "select media_id, status from pt_downloads
              where uid = ? and media_type = ? and media_id in ({placeholders})"
        );
        let uid_s = uid.to_string();
        let media_s = media.to_string();
        let mut binds: Vec<rusqlite::types::Value> = Vec::new();
        binds.push(rusqlite::types::Value::Text(uid_s));
        binds.push(rusqlite::types::Value::Text(media_s));
        binds.extend(id_binds(&ids));
        let pd_res: Result<Vec<(i64, String)>, _> = state
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare(&pd_sql)?;
                let mut mapped = stmt.query_map(params_from_iter(binds.iter()), |r| {
                    Ok((
                        r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    ))
                })?;
                let mut out = Vec::new();
                for r in mapped.by_ref() {
                    out.push(r?);
                }
                Ok(out)
            })
            .await;
        if let Ok(rows) = pd_res {
            for (media_id, st) in rows {
                if st == "completed" {
                    completed.insert(media_id);
                } else if st == "added" || st == "paused" || st == "downloading" {
                    downloading.insert(media_id);
                }
            }
        }
    }
    items
        .into_iter()
        .map(|mut it| {
            let id_n = js_number(it.get("id"));
            let id = if id_n.is_finite() { id_n as i64 } else { 0 };
            let state_s = fav.get(&id).cloned().unwrap_or_default();
            let is_downloading = downloading.contains(&id) || state_s == "downloading";
            let is_downloaded = completed.contains(&id) || state_s == "downloaded";
            let download_state = if is_downloading {
                "downloading"
            } else if is_downloaded {
                "downloaded"
            } else {
                ""
            };
            if let Some(obj) = it.as_object_mut() {
                obj.insert("owned".into(), Value::Bool(owned.contains(&id)));
                obj.insert("favorited".into(), Value::Bool(fav.contains_key(&id)));
                obj.insert("downloadState".into(), Value::String(download_state.into()));
            }
            it
        })
        .collect()
}

async fn finish_list(
    state: &Arc<KernelState>,
    mut items: Vec<Value>,
    media: &str,
) -> (Vec<Value>, String) {
    let provider = rating_provider_of(state);
    if provider != "douban" || items.is_empty() {
        return (items, provider);
    }
    attach_cached_ratings(state, &mut items, media).await;
    (items, provider)
}

// ---------------------------------------------------------------------------
// 发现目录 / 搜索 / 详情
// ---------------------------------------------------------------------------

fn normalize_genre(raw: &str) -> String {
    let trimmed = raw.trim();
    let mut out = String::new();
    let mut prev_pipe = false;
    for c in trimmed.chars() {
        if c.is_whitespace() || c == ',' || c == '|' {
            if !prev_pipe {
                out.push('|');
                prev_pipe = true;
            }
        } else {
            out.push(c);
            prev_pipe = false;
        }
    }
    out
}

async fn discover_catalog(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let q = parse_query(req.uri().query());
    let media = if q_str(&q, "media") == "tv" {
        "tv"
    } else {
        "movie"
    };
    let kind = {
        let s = q_str(&q, "kind");
        if s.is_empty() {
            "trending".to_string()
        } else {
            s
        }
    };
    let page = {
        let n = js_number(q.get("page"));
        let base = if n.is_finite() && n != 0.0 { n } else { 1.0 };
        base.clamp(1.0, 50.0) as i64
    };
    let genre = normalize_genre(&q_str(&q, "genre"));
    let year = {
        let n = js_number(q.get("year"));
        if n.is_finite() && n != 0.0 { n } else { 0.0 }
    };
    let year_from = {
        let n = js_number(q.get("yearFrom"));
        if n.is_finite() { n.max(0.0) } else { 0.0 }
    };
    let year_to = {
        let n = js_number(q.get("yearTo"));
        if n.is_finite() { n.max(0.0) } else { 0.0 }
    };
    let languages: Vec<String> = q_str(&q, "language")
        .split(',')
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .take(4)
        .collect();
    let sort = q_str(&q, "sort").trim().to_string();
    let country = q_str(&q, "country").trim().to_uppercase();
    let min_vote = {
        let n = js_number(q.get("minVote"));
        let n = if n.is_finite() { n } else { 0.0 };
        if n > 0.0 { n } else { 0.0 }
    };
    let cfg = tmdb_config(&state);
    if !is_configured(&cfg) {
        return json_ok(json!({
            "items": [],
            "page": page,
            "totalPages": 0,
            "degraded": true,
            "reason": "未配置 TMDB API Key",
            "ratingProvider": rating_provider_of(&state),
        }));
    }
    let filtered = !genre.is_empty()
        || year > 0.0
        || year_from > 0.0
        || year_to > 0.0
        || !languages.is_empty()
        || !sort.is_empty()
        || !country.is_empty()
        || min_vote > 0.0;
    let api_path: String = if filtered {
        format!("/discover/{media}")
    } else if kind == "trending_day" {
        format!("/trending/{media}/day")
    } else if kind == "trending" || kind == "trending_week" {
        format!("/trending/{media}/week")
    } else if kind == "top_rated" {
        format!("/{media}/top_rated")
    } else if kind == "upcoming" {
        if media == "tv" {
            "/tv/on_the_air".to_string()
        } else {
            "/movie/upcoming".to_string()
        }
    } else if kind == "on_air" {
        "/tv/on_the_air".to_string()
    } else if kind == "now_playing" {
        if media == "tv" {
            "/tv/on_the_air".to_string()
        } else {
            "/movie/now_playing".to_string()
        }
    } else {
        format!("/{media}/popular")
    };
    let mut params: Vec<(&'static str, String)> = vec![("page", page.to_string())];
    let mut sort_by = String::new();
    if filtered {
        if !genre.is_empty() {
            params.push(("with_genres", genre.clone()));
        }
        let date_field_gte = if media == "tv" {
            "first_air_date.gte"
        } else {
            "primary_release_date.gte"
        };
        let date_field_lte = if media == "tv" {
            "first_air_date.lte"
        } else {
            "primary_release_date.lte"
        };
        if year > 0.0 {
            if media == "tv" {
                params.push(("first_air_date_year", js_num_key(year)));
            } else {
                params.push(("primary_release_year", js_num_key(year)));
            }
        } else {
            if year_from > 0.0 {
                params.push((date_field_gte, format!("{}-01-01", js_num_key(year_from))));
            }
            if year_to > 0.0 {
                params.push((date_field_lte, format!("{}-12-31", js_num_key(year_to))));
            }
        }
        if languages.len() == 1 {
            params.push(("with_original_language", languages[0].clone()));
        }
        if !country.is_empty() {
            params.push(("with_origin_country", country.clone()));
        }
        if min_vote > 0.0 {
            params.push(("vote_average.gte", js_num_key(min_vote)));
        }
        sort_by = if !sort.is_empty() {
            sort.clone()
        } else if min_vote > 0.0 {
            "vote_average.desc".to_string()
        } else {
            "popularity.desc".to_string()
        };
        params.push(("sort_by", sort_by.clone()));
        params.push(("include_adult", "false".to_string()));
    }
    let year_key = js_num_key(year);
    let year_from_key = js_num_key(year_from);
    let year_to_key = js_num_key(year_to);
    let min_vote_key = js_num_key(min_vote);
    let cache_key = if filtered {
        format!(
            "catalog:{media}:discover:{genre}:{year_key}:{year_from_key}:{year_to_key}:{}:{country}:{min_vote_key}:{sort_by}:{page}",
            languages.join("+")
        )
    } else {
        format!("catalog:{media}:{kind}:{page}")
    };
    let uid = uid_of(&req);

    if languages.len() > 1 {
        let multi_key = format!(
            "catalog:{media}:discover:{genre}:{year_key}:{year_from_key}:{year_to_key}:{}:{country}:{min_vote_key}:{sort_by}:multi",
            languages.join("+")
        );
        let cfg2 = cfg.clone();
        let api_path2 = api_path.clone();
        let base_params = params.clone();
        let langs = languages.clone();
        let hit = cached_value(
            &state,
            &multi_key,
            move || async move {
                let mut pages: Vec<Value> = Vec::new();
                for lang in langs.iter().take(3) {
                    let mut p = base_params.clone();
                    // 覆盖 page=1
                    for item in p.iter_mut() {
                        if item.0 == "page" {
                            item.1 = "1".to_string();
                        }
                    }
                    p.push(("with_original_language", lang.clone()));
                    let page_data = tmdb_get_async(cfg2.clone(), api_path2.clone(), p).await?;
                    pages.push(page_data);
                }
                let mut seen: HashSet<i64> = HashSet::new();
                let mut merged: Vec<Value> = Vec::new();
                for data in pages {
                    if let Some(results) = data.get("results").and_then(|r| r.as_array()) {
                        for r in results {
                            let id_n = js_number(r.get("id"));
                            let id = if id_n.is_finite() { id_n as i64 } else { 0 };
                            if id == 0 || seen.contains(&id) {
                                continue;
                            }
                            seen.insert(id);
                            merged.push(r.clone());
                        }
                    }
                }
                merged.sort_by(|a, b| {
                    let pa = js_number(a.get("popularity"));
                    let qa = js_number(b.get("popularity"));
                    let pb = if pa.is_finite() { pa } else { 0.0 };
                    let qb = if qa.is_finite() { qa } else { 0.0 };
                    qb.partial_cmp(&pb).unwrap_or(std::cmp::Ordering::Equal)
                });
                Ok(json!({"page": 1, "total_pages": 1, "results": merged}))
            },
            Some(results_count),
        )
        .await;
        match hit {
            Ok((data, stale, snapshot_at)) => {
                let cards: Vec<Value> = data
                    .get("results")
                    .and_then(|r| r.as_array())
                    .cloned()
                    .unwrap_or_default()
                    .iter()
                    .map(|r| to_card(r, media))
                    .collect();
                let cards = mark_flags(&state, cards, media, &uid).await;
                let (items, provider) = finish_list(&state, cards, media).await;
                json_ok(json!({
                    "items": items,
                    "ratingProvider": provider,
                    "page": 1,
                    "totalPages": 1,
                    "degraded": false,
                    "reason": "",
                    "stale": stale,
                    "snapshotAt": snapshot_at,
                }))
            }
            Err(err) => json_ok(json!({
                "items": [],
                "page": page,
                "totalPages": 0,
                "degraded": true,
                "reason": slice_chars(&err, 200),
            })),
        }
    } else {
        let cfg2 = cfg.clone();
        let api_path2 = api_path.clone();
        let params2 = params.clone();
        let hit = cached_value(
            &state,
            &cache_key,
            move || async move { tmdb_get_async(cfg2, api_path2, params2).await },
            Some(results_count),
        )
        .await;
        match hit {
            Ok((data, stale, snapshot_at)) => {
                let cards: Vec<Value> = data
                    .get("results")
                    .and_then(|r| r.as_array())
                    .cloned()
                    .unwrap_or_default()
                    .iter()
                    .map(|r| to_card(r, media))
                    .collect();
                let cards = mark_flags(&state, cards, media, &uid).await;
                let (items, provider) = finish_list(&state, cards, media).await;
                json_ok(json!({
                    "items": items,
                    "ratingProvider": provider,
                    "page": page,
                    "totalPages": json_number_or_zero(data.get("total_pages")),
                    "degraded": false,
                    "reason": "",
                    "stale": stale,
                    "snapshotAt": snapshot_at,
                }))
            }
            Err(err) => json_ok(json!({
                "items": [],
                "page": page,
                "totalPages": 0,
                "degraded": true,
                "reason": slice_chars(&err, 200),
            })),
        }
    }
}

async fn discover_search(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let q = parse_query(req.uri().query());
    let media = if q_str(&q, "media") == "tv" {
        "tv"
    } else {
        "movie"
    };
    let page = {
        let n = js_number(q.get("page"));
        let base = if n.is_finite() && n != 0.0 { n } else { 1.0 };
        base.clamp(1.0, 50.0) as i64
    };
    let keyword = slice_chars(q_str(&q, "q").trim(), 100);
    let cfg = tmdb_config(&state);
    if !is_configured(&cfg) {
        return json_ok(json!({
            "items": [],
            "page": page,
            "totalPages": 0,
            "degraded": true,
            "reason": "未配置 TMDB API Key",
            "ratingProvider": rating_provider_of(&state),
        }));
    }
    if keyword.is_empty() {
        return json_ok(json!({
            "items": [],
            "page": page,
            "totalPages": 0,
            "degraded": false,
            "reason": "",
        }));
    }
    let params = vec![("query", keyword.clone()), ("page", page.to_string())];
    let uid = uid_of(&req);
    match tmdb_get_async(cfg.clone(), format!("/search/{media}"), params).await {
        Ok(data) => {
            let cards: Vec<Value> = data
                .get("results")
                .and_then(|r| r.as_array())
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|r| to_card(r, media))
                .collect();
            let cards = mark_flags(&state, cards, media, &uid).await;
            let (items, provider) = finish_list(&state, cards, media).await;
            json_ok(json!({
                "items": items,
                "ratingProvider": provider,
                "page": page,
                "totalPages": json_number_or_zero(data.get("total_pages")),
                "degraded": false,
                "reason": "",
            }))
        }
        Err(err) => json_ok(json!({
            "items": [],
            "page": page,
            "totalPages": 0,
            "degraded": true,
            "reason": slice_chars(&err, 200),
        })),
    }
}

fn empty_detail(id: i64, media: &str) -> Value {
    json!({
        "id": id,
        "mediaType": media,
        "title": "",
        "originalTitle": "",
        "overview": "",
        "posterPath": Value::Null,
        "backdropPath": Value::Null,
        "year": Value::Null,
        "runtime": Value::Null,
        "rating": Value::Null,
        "genres": [],
        "cast": [],
        "castMembers": [],
        "imdbId": Value::Null,
        "doubanId": Value::Null,
        "doubanUrl": Value::Null,
        "ratingDouban": Value::Null,
        "seasons": [],
        "status": "",
        "tagline": "",
        "originalLanguage": "",
        "voteCount": 0,
        "numberOfSeasons": 0,
        "numberOfEpisodes": 0,
        "countries": [],
        "networks": [],
        "companies": [],
        "createdBy": [],
    })
}

fn names_of_array(arr: &[Value], field: &str) -> Vec<String> {
    arr.iter()
        .map(|c| {
            c.get(field)
                .map(|v| {
                    if is_js_truthy(v) {
                        js_string(Some(v))
                    } else {
                        String::new()
                    }
                })
                .unwrap_or_default()
        })
        .filter(|s| !s.is_empty())
        .collect()
}

fn year_of_date_str(date: &str) -> Option<i64> {
    let b = date.as_bytes();
    if b.len() < 4 || !b[..4].iter().all(|c| c.is_ascii_digit()) {
        return None;
    }
    date[..4].parse::<i64>().ok()
}

async fn discover_detail(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let q = parse_query(req.uri().query());
    let media = if q_str(&q, "media") == "tv" {
        "tv"
    } else {
        "movie"
    };
    let id = opt_int(q.get("id")).unwrap_or(0);
    let cfg = tmdb_config(&state);
    let empty = empty_detail(id, media);
    if !is_configured(&cfg) {
        let mut obj = empty.as_object().cloned().unwrap_or_default();
        obj.insert("degraded".into(), Value::Bool(true));
        obj.insert("reason".into(), Value::String("未配置 TMDB API Key".into()));
        obj.insert(
            "ratingProvider".into(),
            Value::String(rating_provider_of(&state)),
        );
        return json_ok(Value::Object(obj));
    }
    let key = format!("detail:{media}:{id}");
    let cfg2 = cfg.clone();
    let path = format!("/{media}/{id}");
    let params = vec![("append_to_response", "credits,external_ids".to_string())];
    let hit = cached_value(
        &state,
        &key,
        move || async move { tmdb_get_async(cfg2, path, params).await },
        None,
    )
    .await;
    match hit {
        Ok((data, _stale, _snap)) => {
            let date = {
                let mut d = String::new();
                for k in ["release_date", "first_air_date"] {
                    if let Some(v) = data.get(k).filter(|v| is_js_truthy(v)) {
                        d = js_string(Some(v));
                        break;
                    }
                }
                d
            };
            let douban = cached_ratings(&state, media, &[id]).await.get(&id).cloned();
            let cast_all = data
                .get("credits")
                .and_then(|c| c.get("cast"))
                .and_then(|c| c.as_array())
                .cloned()
                .unwrap_or_default();
            let cast_slice: Vec<Value> = cast_all.iter().take(12).cloned().collect();
            let cast_names: Vec<String> = names_of_array(&cast_slice, "name");
            let cast_members: Vec<Value> = cast_slice
                .iter()
                .map(|c| {
                    let name = c
                        .get("name")
                        .map(|v| {
                            if is_js_truthy(v) {
                                js_string(Some(v))
                            } else {
                                String::new()
                            }
                        })
                        .unwrap_or_default();
                    let character = c
                        .get("character")
                        .map(|v| {
                            if is_js_truthy(v) {
                                js_string(Some(v))
                            } else {
                                String::new()
                            }
                        })
                        .unwrap_or_default();
                    let profile_path = match c.get("profile_path").filter(|v| is_js_truthy(v)) {
                        Some(v) => Value::String(js_string(Some(v))),
                        None => Value::Null,
                    };
                    json!({"name": name, "character": character, "profilePath": profile_path})
                })
                .filter(|v| {
                    !v.get("name")
                        .and_then(|n| n.as_str())
                        .unwrap_or("")
                        .is_empty()
                })
                .collect();
            let imdb_id = if let Some(v) = data
                .get("external_ids")
                .and_then(|e| e.get("imdb_id"))
                .filter(|v| is_js_truthy(v))
            {
                Value::String(js_string(Some(v)))
            } else if let Some(v) = data.get("imdb_id").filter(|v| is_js_truthy(v)) {
                Value::String(js_string(Some(v)))
            } else {
                Value::Null
            };
            let seasons: Vec<Value> = data
                .get("seasons")
                .and_then(|s| s.as_array())
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|s| {
                    let season_n = js_number(s.get("season_number"));
                    let season = if season_n.is_finite() {
                        season_n as i64
                    } else {
                        0
                    };
                    let name = s
                        .get("name")
                        .map(|v| {
                            if is_js_truthy(v) {
                                js_string(Some(v))
                            } else {
                                String::new()
                            }
                        })
                        .unwrap_or_default();
                    let ep_n = js_number(s.get("episode_count"));
                    let episodes = if ep_n.is_finite() { ep_n as i64 } else { 0 };
                    json!({"season": season, "name": name, "episodes": episodes})
                })
                .filter(|s| s.get("season").and_then(|v| v.as_i64()).unwrap_or(0) > 0)
                .collect();
            let genres = names_of_array(
                &data
                    .get("genres")
                    .and_then(|g| g.as_array())
                    .cloned()
                    .unwrap_or_default(),
                "name",
            );
            let countries: Vec<Value> = {
                let mut seen: HashSet<String> = HashSet::new();
                let mut out: Vec<Value> = Vec::new();
                for n in names_of_array(
                    &data
                        .get("production_countries")
                        .and_then(|c| c.as_array())
                        .cloned()
                        .unwrap_or_default(),
                    "name",
                ) {
                    if seen.insert(n.clone()) {
                        out.push(Value::String(n));
                    }
                }
                if let Some(arr) = data.get("origin_country").and_then(|c| c.as_array()) {
                    for c in arr {
                        let s = if is_js_truthy(c) {
                            js_string(Some(c))
                        } else {
                            String::new()
                        };
                        if !s.is_empty() && seen.insert(s.clone()) {
                            out.push(Value::String(s));
                        }
                    }
                }
                out
            };
            let networks = names_of_array(
                &data
                    .get("networks")
                    .and_then(|c| c.as_array())
                    .cloned()
                    .unwrap_or_default(),
                "name",
            );
            let companies = names_of_array(
                &data
                    .get("production_companies")
                    .and_then(|c| c.as_array())
                    .cloned()
                    .unwrap_or_default(),
                "name",
            );
            let created_by = names_of_array(
                &data
                    .get("created_by")
                    .and_then(|c| c.as_array())
                    .cloned()
                    .unwrap_or_default(),
                "name",
            );
            let runtime_n = js_number(data.get("runtime"));
            let runtime_out = if runtime_n.is_finite() && runtime_n != 0.0 {
                num_json(runtime_n)
            } else {
                Value::Null
            };
            let vote_n = js_number(data.get("vote_count"));
            let vote_count = if vote_n.is_finite() && vote_n != 0.0 {
                vote_n as i64
            } else {
                0
            };
            let nos = js_number(data.get("number_of_seasons"));
            let nos = if nos.is_finite() { nos as i64 } else { 0 };
            let noe = js_number(data.get("number_of_episodes"));
            let noe = if noe.is_finite() { noe as i64 } else { 0 };
            let douban_id = douban.as_ref().and_then(|d| d.douban_id.clone());
            let douban_url = douban.as_ref().and_then(|d| d.url.clone());
            let rating_douban = douban.as_ref().and_then(|d| d.rating);
            let mut title = String::new();
            for k in ["title", "name"] {
                if let Some(v) = data.get(k).filter(|v| is_js_truthy(v)) {
                    title = js_string(Some(v));
                    break;
                }
            }
            let mut original_title = String::new();
            for k in ["original_title", "original_name"] {
                if let Some(v) = data.get(k).filter(|v| is_js_truthy(v)) {
                    original_title = js_string(Some(v));
                    break;
                }
            }
            let rating_val = {
                let n = js_number(data.get("vote_average"));
                if n.is_finite() { Some(n) } else { None }
            };
            json_ok(json!({
                "id": id,
                "mediaType": media,
                "title": title,
                "originalTitle": original_title,
                "overview": str_field(&data, "overview"),
                "posterPath": opt_field_string(&data, "poster_path"),
                "backdropPath": opt_field_string(&data, "backdrop_path"),
                "year": year_of_date_str(&date).map(|y| json!(y)).unwrap_or(Value::Null),
                "runtime": runtime_out,
                "rating": opt_num_json(rating_val),
                "genres": genres,
                "cast": cast_names,
                "castMembers": cast_members,
                "imdbId": imdb_id,
                "doubanId": opt_str_json(&douban_id),
                "doubanUrl": opt_str_json(&douban_url),
                "ratingDouban": opt_num_json(rating_douban),
                "seasons": seasons,
                "status": str_field(&data, "status"),
                "tagline": str_field(&data, "tagline"),
                "originalLanguage": str_field(&data, "original_language"),
                "voteCount": vote_count,
                "numberOfSeasons": nos,
                "numberOfEpisodes": noe,
                "countries": countries,
                "networks": networks,
                "companies": companies,
                "createdBy": created_by,
                "degraded": false,
                "reason": "",
            }))
        }
        Err(err) => {
            let mut obj = empty.as_object().cloned().unwrap_or_default();
            obj.insert("degraded".into(), Value::Bool(true));
            obj.insert("reason".into(), Value::String(slice_chars(&err, 200)));
            obj.insert(
                "ratingProvider".into(),
                Value::String(rating_provider_of(&state)),
            );
            json_ok(Value::Object(obj))
        }
    }
}

fn str_field(obj: &Value, key: &str) -> String {
    match obj.get(key) {
        Some(v) if is_js_truthy(v) => js_string(Some(v)),
        _ => String::new(),
    }
}

fn opt_field_string(obj: &Value, key: &str) -> Value {
    match obj.get(key).filter(|v| is_js_truthy(v)) {
        Some(v) => Value::String(js_string(Some(v))),
        None => Value::Null,
    }
}

// ---------------------------------------------------------------------------
// 收藏
// ---------------------------------------------------------------------------

async fn favorite_set(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let uid = uid_of(&req);
    let id = opt_int(body.get("id")).unwrap_or(0);
    let media_type = if body.get("mediaType").and_then(|v| v.as_str()) == Some("tv") {
        "tv"
    } else {
        "movie"
    };
    if uid.is_empty() || id <= 0 {
        return error_response(&raw_error(400, "badRequest", "id required"), &rid);
    }
    let raw_state = match body.get("state") {
        Some(Value::String(s)) => s.trim().to_string(),
        _ => String::new(),
    };
    let state_val = if FAVORITE_STATES.contains(&raw_state.as_str()) {
        raw_state
    } else {
        "watching".to_string()
    };
    let favorite = matches!(body.get("favorite"), Some(Value::Bool(true)));
    let now = now_secs();
    let uid_s = uid.clone();
    let media_s = media_type.to_string();
    let state_s = state_val.clone();
    let res = if favorite {
        state
            .db
            .write(move |tx| {
                tx.execute(
                    "insert into discover_favorites (uid, media_type, tmdb_id, created_at, state, updated_at)
                     values (?1, ?2, ?3, ?4, ?5, ?4)
                     on conflict (uid, media_type, tmdb_id) do update set
                       state = excluded.state, updated_at = excluded.updated_at",
                    rusqlite::params![uid_s, media_s, id, now, state_s],
                )?;
                Ok(())
            })
            .await
    } else {
        let uid_s = uid.clone();
        let media_s = media_type.to_string();
        state
            .db
            .write(move |tx| {
                tx.execute(
                    "delete from discover_favorites
                      where uid = ?1 and media_type = ?2 and tmdb_id = ?3",
                    rusqlite::params![uid_s, media_s, id],
                )?;
                Ok(())
            })
            .await
    };
    if let Err(e) = res {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    json_ok(json!({
        "favorite": favorite,
        "state": if favorite { state_val } else { String::new() },
    }))
}

async fn favorites_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = uid_of(&req);
    let q = parse_query(req.uri().query());
    let state_filter = q_str(&q, "state").trim().to_string();
    let rows: Vec<(i64, String, String, Option<String>)> = state
        .db
        .read(move |conn| {
            let mut out = Vec::new();
            if !state_filter.is_empty() {
                let mut stmt = conn.prepare(
                    "select tmdb_id, media_type, state, download_task_id
                       from discover_favorites
                      where uid = ?1 and state = ?2
                      order by created_at desc limit 500",
                )?;
                let mut mapped = stmt.query_map(rusqlite::params![uid, state_filter], |r| {
                    Ok((
                        r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(3)?,
                    ))
                })?;
                for r in mapped.by_ref() {
                    out.push(r?);
                }
            } else {
                let mut stmt = conn.prepare(
                    "select tmdb_id, media_type, state, download_task_id
                       from discover_favorites
                      where uid = ?1
                      order by created_at desc limit 500",
                )?;
                let mut mapped = stmt.query_map(rusqlite::params![uid], |r| {
                    Ok((
                        r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(3)?,
                    ))
                })?;
                for r in mapped.by_ref() {
                    out.push(r?);
                }
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(id, media_type, st, task)| {
            json!({
                "id": id,
                "mediaType": media_type,
                "state": if st.is_empty() { "watching".to_string() } else { st },
                "downloadTaskId": opt_str_json(&task),
            })
        })
        .collect();
    json_ok(json!({"items": items}))
}

// ---------------------------------------------------------------------------
// 图片代理 / 图片地址
// ---------------------------------------------------------------------------

fn has_scheme_prefix(raw: &str) -> bool {
    let b = raw.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i].is_ascii_alphabetic() {
        i += 1;
    }
    i > 0 && raw[i..].starts_with("://")
}

async fn discover_image(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let raw = q_str(&q, "path");
    if !raw.starts_with('/') || raw.contains("..") || has_scheme_prefix(&raw) {
        return error_response(&raw_error(400, "badRequest", "invalid image path"), &rid);
    }
    let size = {
        let s = q_str(&q, "size");
        if s.is_empty() { "w342".to_string() } else { s }
    };
    let cfg = tmdb_config(&state);
    let dir = state.data_dir.join("discover-images");
    let raw_c = raw.clone();
    let size_c = size.clone();
    let cfg_c = cfg.clone();
    let found = tokio::task::spawn_blocking(move || fetch_image_to(&cfg_c, &raw_c, &size_c, &dir))
        .await
        .ok()
        .flatten();
    let Some((file, ct)) = found else {
        return error_response(&raw_error(404, "notFound", "image unavailable"), &rid);
    };
    let bytes = match tokio::fs::read(&file).await {
        Ok(b) => b,
        Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
    };
    let mut res = Response::new(Body::from(bytes));
    *res.status_mut() = StatusCode::OK;
    if let Ok(v) = header::HeaderValue::from_str(&ct) {
        res.headers_mut().insert(header::CONTENT_TYPE, v);
    }
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("public, max-age=86400"),
    );
    res
}

async fn discover_image_url(req: Request) -> Response {
    let q = parse_query(req.uri().query());
    let raw = q_str(&q, "path");
    let size = {
        let s = q_str(&q, "size");
        if s.is_empty() { "w342".to_string() } else { s }
    };
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
        .unwrap_or("localhost")
        .to_string();
    let proto = req
        .headers()
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
        .unwrap_or("http");
    let url = format!(
        "{}://{}/api/v1/discover/image?path={}&size={}",
        proto,
        host,
        encode_uri_component(&raw),
        size
    );
    json_ok(json!({"url": url}))
}

// ---------------------------------------------------------------------------
// 快照列表 / 清理 / 缓存统计
// ---------------------------------------------------------------------------

async fn catalog_snapshots(State(state): State<Arc<KernelState>>) -> Response {
    let now = now_secs();
    let rows = list_snapshots_state(&state).await;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "catalogType": r.catalog_type,
                "key": r.key,
                "itemCount": r.item_count,
                "snapshotAt": r.snapshot_at,
                "ageSec": (now - r.snapshot_at).max(0),
                "fresh": is_fresh(r.snapshot_at, FRESH_SEC),
            })
        })
        .collect();
    json_ok(json!({"items": items}))
}

async fn catalog_prune(State(state): State<Arc<KernelState>>) -> Response {
    let pruned = prune_snapshots_state(&state, None, RETAIN_SEC).await;
    json_ok(json!({"pruned": pruned}))
}

fn dir_stats(dir: &FsPath) -> (i64, i64) {
    let mut files = 0i64;
    let mut bytes = 0i64;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (0, 0);
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            let (f, b) = dir_stats(&entry.path());
            files += f;
            bytes += b;
        } else if ft.is_file()
            && let Ok(meta) = entry.metadata()
        {
            bytes += meta.len() as i64;
            files += 1;
        }
    }
    (files, bytes)
}

async fn discover_cache_stats(State(state): State<Arc<KernelState>>) -> Response {
    let dd = state.data_dir.clone();
    let (tmdb, douban_dir) = tokio::task::spawn_blocking(move || {
        (
            dir_stats(&dd.join("discover-images")),
            dir_stats(&dd.join("discover-douban-images")),
        )
    })
    .await
    .unwrap_or(((0, 0), (0, 0)));
    let mut ratings_tmdb = 0i64;
    let mut ratings_douban = 0i64;
    let rows_res: Result<Vec<(String, i64)>, _> = state
        .db
        .read(|conn| {
            let mut stmt =
                conn.prepare("select provider, count(*) as n from media_rating group by provider")?;
            let mut mapped = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, i64>(1).unwrap_or(0),
                ))
            })?;
            let mut out = Vec::new();
            for r in mapped.by_ref() {
                out.push(r?);
            }
            Ok(out)
        })
        .await;
    match rows_res {
        Ok(rows) => {
            for (provider, n) in rows {
                if provider.to_lowercase() == "douban" {
                    ratings_douban += n;
                } else {
                    ratings_tmdb += n;
                }
            }
        }
        Err(_) => {
            let total: Result<i64, _> = state
                .db
                .read(|conn| {
                    Ok(conn.query_row("select count(*) as n from media_rating", [], |r| r.get(0))?)
                })
                .await;
            if let Ok(n) = total {
                ratings_tmdb = n;
            }
        }
    }
    let (rating_rows, chart_rows) = douban_cache_stats(&state).await;
    ratings_douban = ratings_douban.max(rating_rows);
    json_ok(json!({
        "images": {
            "tmdb": {"files": tmdb.0, "bytes": tmdb.1},
            "douban": {"files": douban_dir.0, "bytes": douban_dir.1},
        },
        "ratings": {"tmdb": ratings_tmdb, "douban": ratings_douban},
        "douban": {
            "ratingRows": rating_rows,
            "chartRows": chart_rows,
            "provider": rating_provider_of(&state),
        },
    }))
}

// ---------------------------------------------------------------------------
// 豆瓣路由
// ---------------------------------------------------------------------------

fn douban_cookie(state: &KernelState) -> Option<String> {
    let raw = config_string(state, "discover.doubanCookie");
    if raw.is_empty() { None } else { Some(raw) }
}

async fn douban_chart_route(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let q = parse_query(req.uri().query());
    let limit_n = js_number(q.get("limit"));
    let limit_base = if limit_n.is_finite() && limit_n != 0.0 {
        limit_n
    } else {
        50.0
    };
    let limit = limit_base.clamp(1.0, 100.0) as usize;
    let tag_raw = q_str(&q, "tag");
    let tag = if tag_raw.is_empty() {
        "热门".to_string()
    } else {
        tag_raw
    };
    let cookie = douban_cookie(&state);
    let items = fetch_douban_chart(&tag, cookie.as_deref());
    let out: Vec<Value> = items.iter().take(limit).map(to_catalog_item).collect();
    json_ok(json!({"items": out}))
}

async fn douban_rating_route(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let q = parse_query(req.uri().query());
    let title = q_str(&q, "title");
    let year_raw: Option<String> = q.get("year").and_then(|v| match v {
        Value::String(s) => Some(s.clone()),
        _ => None,
    });
    let cookie = douban_cookie(&state);
    let rating = fetch_douban_rating(&title, year_raw.as_deref(), cookie.as_deref());
    json_ok(json!({"rating": opt_num_json(rating)}))
}

async fn douban_settings_get(State(state): State<Arc<KernelState>>) -> Response {
    let cookie = config_string(&state, "discover.doubanCookie");
    let configured = !cookie.trim().is_empty();
    json_ok(json!({"cookie": cookie, "configured": configured}))
}

async fn douban_settings_set(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let cookie = match body.get("cookie") {
        Some(v) if is_js_truthy(v) => js_string(Some(v)),
        _ => String::new(),
    };
    let _ = state
        .config
        .set("discover.doubanCookie", Value::String(cookie))
        .await;
    json_ok(json!({"ok": true}))
}

async fn douban_test_route(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let body_cookie = match body.get("cookie") {
        Some(v) if is_js_truthy(v) => js_string(Some(v)),
        _ => String::new(),
    };
    let cfg_cookie = config_string(&state, "discover.doubanCookie");
    let b = body_cookie.trim();
    let cookie = if !b.is_empty() {
        b.to_string()
    } else {
        cfg_cookie.trim().to_string()
    };
    let cfg = tmdb_config(&state);
    let res = douban_test(&cfg, &cookie).await;
    json_ok(res)
}

async fn douban_catalogs(
    State(state): State<Arc<KernelState>>,
    AxumPath(kind_raw): AxumPath<String>,
    req: Request,
) -> Response {
    let body = body_json(&req);
    let kind = if kind_raw == "tv" { "tv" } else { "movie" };
    let code_raw = match body.get("code") {
        Some(v) if is_js_truthy(v) => js_string(Some(v)),
        _ => String::new(),
    };
    let code = if code_raw.is_empty() {
        "hot".to_string()
    } else {
        slice_chars(&code_raw, 32)
    };
    let cookie = douban_cookie(&state);
    let count_n = js_number(body.get("count"));
    let count = if count_n.is_finite() && count_n != 0.0 {
        count_n
    } else {
        20.0
    };
    let fast = matches!(body.get("fast"), Some(Value::Bool(true)));
    let cfg = tmdb_config(&state);
    let res = douban_catalog(&state, &cfg, kind, &code, count, fast, cookie.as_deref()).await;
    json_ok(json!({
        "items": res.items,
        "page": 1,
        "totalPages": 1,
        "degraded": res.degraded,
        "reason": res.reason,
        "ratingProvider": "douban",
        "tag": res.tag,
        "cached": res.cached,
    }))
}

async fn douban_enrich(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let media = if body.get("mediaType").and_then(|v| v.as_str()) == Some("tv") {
        "tv"
    } else {
        "movie"
    };
    let media_ids: Vec<Value> = body
        .get("mediaIds")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let cfg = tmdb_config(&state);
    let items = enrich_douban(&state, &cfg, media, &media_ids).await;
    json_ok(json!({"items": items, "provider": rating_provider_of(&state)}))
}

// ---------------------------------------------------------------------------
// 风格表
// ---------------------------------------------------------------------------

async fn discover_genres(AxumPath(media_raw): AxumPath<String>) -> Response {
    let media = if media_raw == "tv" { "tv" } else { "movie" };
    let list = if media == "tv" {
        TV_GENRES
    } else {
        MOVIE_GENRES
    };
    let items: Vec<Value> = list
        .iter()
        .map(|(id, name)| json!({"id": id, "name": name}))
        .collect();
    json_ok(json!({"mediaType": media, "items": items}))
}

// ---------------------------------------------------------------------------
// NFO 刮削 / 元数据
// ---------------------------------------------------------------------------

fn compile_nfo_tag(name: &str) -> Option<Regex> {
    let pattern = format!(r"<{name}[^>]*>([\s\S]*?)</{name}>");
    let cfg = syntax::Config::new().case_insensitive(true);
    Regex::builder().syntax(cfg).build(&pattern).ok()
}

fn replace_cdata(input: &str) -> String {
    let mut out = String::new();
    let mut rest = input;
    while let Some(start) = rest.find("<![CDATA[") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 9..];
        if let Some(end) = after.find("]]>") {
            out.push_str(&after[..end]);
            rest = &after[end + 3..];
        } else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

fn strip_tags(input: &str) -> String {
    let mut out = String::new();
    let mut rest = input;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('>') {
            Some(end) => rest = &after[end + 1..],
            None => {
                out.push_str(&rest[start..]);
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

fn nfo_tag(xml: &str, name: &str) -> Option<String> {
    let re = compile_nfo_tag(name)?;
    let mut caps = re.create_captures();
    re.captures(xml, &mut caps);
    let sp = caps.get_group(1)?;
    let raw = &xml[sp.start..sp.end];
    let s = replace_cdata(raw);
    let s = strip_tags(&s);
    let s = s
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    Some(s.trim().to_string())
}

struct NfoMeta {
    title: Option<String>,
    plot: Option<String>,
    year: Option<i64>,
    genre: Option<String>,
    rating: Option<f64>,
}

fn parse_nfo(xml: &str) -> NfoMeta {
    let title = nfo_tag(xml, "title");
    let plot_tag = nfo_tag(xml, "plot");
    let outline = nfo_tag(xml, "outline");
    let plot = match &plot_tag {
        Some(s) if !s.is_empty() => Some(s.clone()),
        _ => outline,
    };
    let year_raw = {
        let y = nfo_tag(xml, "year");
        match y {
            Some(s) if !s.is_empty() => Some(s),
            _ => nfo_tag(xml, "premiered").map(|p| slice_chars(&p, 4)),
        }
    };
    let year = year_raw.and_then(|raw| {
        let n = js_number(Some(&Value::String(slice_chars(&raw, 4))));
        if n.is_finite() && n != 0.0 {
            Some(n as i64)
        } else {
            None
        }
    });
    let rating_raw = nfo_tag(xml, "rating");
    let rating = rating_raw.and_then(|raw| {
        if raw.is_empty() {
            return None;
        }
        let n = js_number(Some(&Value::String(raw)));
        if n.is_finite() && n != 0.0 {
            Some(n)
        } else {
            None
        }
    });
    NfoMeta {
        title,
        plot,
        year,
        genre: nfo_tag(xml, "genre"),
        rating,
    }
}

fn read_nfo(rel: &str) -> Option<String> {
    let root = files_root();
    let p = FsPath::new(rel);
    let dir = p.parent().map(|d| d.to_path_buf()).unwrap_or_default();
    let base = p
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let candidates = [
        dir.join(format!("{base}.nfo")),
        dir.join("movie.nfo"),
        dir.join("tvshow.nfo"),
    ];
    for c in candidates {
        let cstr = c.to_string_lossy().to_string();
        let Ok(abs) = resolve_in_root(&root, Some(&cstr)) else {
            continue;
        };
        let Ok(meta) = std::fs::metadata(&abs) else {
            continue;
        };
        if meta.len() > MAX_NFO {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(&abs) {
            return Some(text);
        }
    }
    None
}

async fn video_source_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let payload = payload_of(&req);
    let vis = visibility_of(&state.config, &payload);
    let rows: Result<Vec<SourceListRow>, _> = state
        .db
        .read(|conn| {
            let mut stmt = conn.prepare(
                "select l.id as library_id, l.name as library_name, l.lib_type,
                        coalesce(s.root_path, l.root_path) as path
                   from video_libraries l
                   left join video_library_sources s on s.library_id = l.id
                  order by l.name asc",
            )?;
            let mut mapped = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>("library_id")?
                        .unwrap_or_default(),
                    r.get::<_, Option<String>>("library_name")?
                        .unwrap_or_default(),
                    r.get::<_, Option<String>>("lib_type")?.unwrap_or_default(),
                    r.get::<_, Option<String>>("path")?,
                ))
            })?;
            let mut out = Vec::new();
            for r in mapped.by_ref() {
                out.push(r?);
            }
            Ok(out)
        })
        .await;
    let rows = match rows {
        Ok(v) => v,
        Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
    };
    let mut seen: HashSet<String> = HashSet::new();
    let mut items: Vec<Value> = Vec::new();
    for (library_id, library_name, lib_type, path_opt) in rows {
        let path = path_opt.unwrap_or_default();
        let key = format!("{library_id}:{path}");
        if path.is_empty() || !path_visible(&vis, &path) || seen.contains(&key) {
            continue;
        }
        seen.insert(key.clone());
        let lib_type = if lib_type.is_empty() {
            "movie".to_string()
        } else {
            lib_type
        };
        let media_type = if lib_type == "tv" {
            "tv"
        } else if lib_type == "mixed" {
            "mixed"
        } else {
            "movie"
        };
        items.push(json!({
            "id": key,
            "libraryId": library_id,
            "libraryName": library_name,
            "path": path,
            "mediaType": media_type,
        }));
    }
    json_ok(json!({"items": items}))
}

async fn discover_scrape(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let lib = match body.get("libraryId") {
        Some(v) if is_js_truthy(v) => js_string(Some(v)),
        _ => String::new(),
    };
    let rows: Result<Vec<(String, String)>, _> = state
        .db
        .read(move |conn| {
            let mut out = Vec::new();
            if !lib.is_empty() {
                let mut stmt =
                    conn.prepare("select id, rel_path from video_items where library_id = ?1")?;
                let mut mapped = stmt.query_map(rusqlite::params![lib], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    ))
                })?;
                for r in mapped.by_ref() {
                    out.push(r?);
                }
            } else {
                let mut stmt = conn.prepare("select id, rel_path from video_items")?;
                let mut mapped = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    ))
                })?;
                for r in mapped.by_ref() {
                    out.push(r?);
                }
            }
            Ok(out)
        })
        .await;
    let rows = match rows {
        Ok(v) => v,
        Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
    };
    let mut scraped = 0i64;
    let mut skipped = 0i64;
    // 分批在阻塞线程池读 NFO（最多 512KB/个），避免大库/网络盘上同步读盘卡住 Tokio worker。
    for chunk in rows.chunks(50) {
        let batch: Vec<(String, String)> = chunk.to_vec();
        let read: Vec<(String, Option<String>)> = tokio::task::spawn_blocking(move || {
            batch
                .into_iter()
                .map(|(id, rel)| {
                    let nfo = read_nfo(&rel);
                    (id, nfo)
                })
                .collect()
        })
        .await
        .unwrap_or_default();
        for (item_id, nfo_opt) in read {
            let Some(nfo) = nfo_opt else {
                skipped += 1;
                continue;
            };
            let meta = parse_nfo(&nfo);
            let _ = meta.title;
            let now = now_secs();
            let item_id_c = item_id;
            let plot = meta.plot.clone();
            let year = meta.year;
            let genre = meta.genre.clone();
            let rating = meta.rating;
            let _ = state
                .db
                .write(move |tx| {
                    tx.execute(
                        "insert into video_meta (item_id, plot, year, genre, rating, updated_at)
                         values (?1, ?2, ?3, ?4, ?5, ?6)
                         on conflict(item_id) do update set
                           plot = excluded.plot, year = excluded.year, genre = excluded.genre,
                           rating = excluded.rating, updated_at = excluded.updated_at",
                        rusqlite::params![item_id_c, plot, year, genre, rating, now],
                    )?;
                    Ok(())
                })
                .await;
            scraped += 1;
        }
    }
    json_ok(json!({
        "scanned": rows.len() as i64,
        "scraped": scraped,
        "skipped": skipped,
    }))
}

async fn discover_meta(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let lib = q_str(&q, "libraryId");
    let limit_n = js_number(q.get("limit"));
    let limit_base = if limit_n.is_finite() && limit_n != 0.0 {
        limit_n
    } else {
        100.0
    };
    let limit = limit_base.min(500.0) as i64;
    let rows: Result<Vec<MetaListRow>, _> = state
        .db
        .read(move |conn| {
            let mut out = Vec::new();
            if !lib.is_empty() {
                let mut stmt = conn.prepare(
                    "select m.item_id, i.title, m.plot, m.year, m.genre, m.rating, m.updated_at
                           from video_meta m join video_items i on i.id = m.item_id
                          where i.library_id = ?1
                          order by m.updated_at desc limit ?2",
                )?;
                let mut mapped = stmt.query_map(rusqlite::params![lib, limit], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, Option<f64>>(5)?,
                        r.get::<_, Option<i64>>(6)?.unwrap_or(0),
                    ))
                })?;
                for r in mapped.by_ref() {
                    out.push(r?);
                }
            } else {
                let mut stmt = conn.prepare(
                    "select m.item_id, i.title, m.plot, m.year, m.genre, m.rating, m.updated_at
                           from video_meta m join video_items i on i.id = m.item_id
                          order by m.updated_at desc limit ?1",
                )?;
                let mut mapped = stmt.query_map(rusqlite::params![limit], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, Option<f64>>(5)?,
                        r.get::<_, Option<i64>>(6)?.unwrap_or(0),
                    ))
                })?;
                for r in mapped.by_ref() {
                    out.push(r?);
                }
            }
            Ok(out)
        })
        .await;
    let rows = match rows {
        Ok(v) => v,
        Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
    };
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(item_id, title, plot, year, genre, rating, updated_at)| {
            json!({
                "itemId": item_id,
                "title": title,
                "plot": opt_str_json(&plot),
                "year": year.map(|y| json!(y)).unwrap_or(Value::Null),
                "genre": opt_str_json(&genre),
                "rating": opt_num_json(rating),
                "updatedAt": updated_at,
            })
        })
        .collect();
    json_ok(json!({"items": items}))
}

// ---------------------------------------------------------------------------
// 路由 / 元数据
// ---------------------------------------------------------------------------

fn register_metas(state: &KernelState) {
    let m = |method: &str, path: &str, meta: RouteMeta| state.register_meta(method, path, meta);
    m(
        "POST",
        "/api/v1/video/source/list",
        RouteMeta::new("discover:read"),
    );
    m(
        "POST",
        "/api/v1/discover/scrape",
        RouteMeta::new("discover:write").schema("discover.scrape"),
    );
    m(
        "GET",
        "/api/v1/discover/meta",
        RouteMeta::new("discover:read").schema("discover.meta_query"),
    );
    m(
        "GET",
        "/api/v1/discover/settings",
        RouteMeta::new("discover:read"),
    );
    m(
        "POST",
        "/api/v1/discover/settings",
        RouteMeta::new("discover:write").schema("discover.settings_body"),
    );
    m(
        "GET",
        "/api/v1/discover/catalog",
        RouteMeta::new("discover:read").schema("discover.catalog_query"),
    );
    m(
        "GET",
        "/api/v1/discover/search",
        RouteMeta::new("discover:read").schema("discover.search_query"),
    );
    m(
        "POST",
        "/api/v1/discover/favorites/set",
        RouteMeta::new("discover:write")
            .schema("discover.favorite_body")
            .error_schemas(ERROR_SCHEMAS_400),
    );
    m(
        "GET",
        "/api/v1/discover/favorites",
        RouteMeta::new("discover:read").schema("discover.favorite_list_query"),
    );
    m(
        "GET",
        "/api/v1/discover/detail",
        RouteMeta::new("discover:read").schema("discover.detail_query"),
    );
    m(
        "GET",
        "/api/v1/discover/image",
        RouteMeta::new("discover:read").schema("discover.image_query"),
    );
    m(
        "GET",
        "/api/v1/discover/image-url",
        RouteMeta::new("discover:read").schema("discover.image_query"),
    );
    m(
        "GET",
        "/api/v1/discover/catalog/snapshots",
        RouteMeta::new("discover:read"),
    );
    m(
        "POST",
        "/api/v1/discover/catalog/prune",
        RouteMeta::new("discover:write"),
    );
    m(
        "POST",
        "/api/v1/discover/settings/test",
        RouteMeta::new("discover:read"),
    );
    m(
        "GET",
        "/api/v1/discover/cache/stats",
        RouteMeta::new("discover:read"),
    );
    m(
        "POST",
        "/api/v1/discover/douban/enrich",
        RouteMeta::new("discover:write").schema("discover.douban_enrich"),
    );
    m(
        "POST",
        "/api/v1/discover/douban/catalogs/{kind}",
        RouteMeta::new("discover:read").schema("discover.douban_catalog"),
    );
    m(
        "GET",
        "/api/v1/discover/genres/{mediaType}",
        RouteMeta::new("discover:read"),
    );
    m(
        "GET",
        "/api/v1/discover/douban",
        RouteMeta::new("discover:read").schema("discover.douban_query"),
    );
    m(
        "GET",
        "/api/v1/discover/douban/rating",
        RouteMeta::new("discover:read").schema("discover.douban_rating_query"),
    );
    m(
        "GET",
        "/api/v1/discover/douban/settings",
        RouteMeta::new("discover:read"),
    );
    m(
        "POST",
        "/api/v1/discover/douban/test",
        RouteMeta::new("discover:read").schema("discover.douban_test"),
    );
    m(
        "POST",
        "/api/v1/discover/douban/settings",
        RouteMeta::new("discover:write").schema("discover.douban_cookie"),
    );
}

pub fn router(state: &Arc<KernelState>) -> Router<Arc<KernelState>> {
    register_metas(state);
    if state.background.enabled {
        let st = state.clone();
        tokio::spawn(async move {
            let _ = prune_snapshots_state(&st, None, RETAIN_SEC).await;
        });
    }
    Router::new()
        .route("/api/v1/video/source/list", post(video_source_list))
        .route("/api/v1/discover/scrape", post(discover_scrape))
        .route("/api/v1/discover/meta", get(discover_meta))
        .route(
            "/api/v1/discover/settings",
            get(discover_settings_get).post(discover_settings_set),
        )
        .route("/api/v1/discover/catalog", get(discover_catalog))
        .route("/api/v1/discover/search", get(discover_search))
        .route("/api/v1/discover/favorites/set", post(favorite_set))
        .route("/api/v1/discover/favorites", get(favorites_list))
        .route("/api/v1/discover/detail", get(discover_detail))
        .route("/api/v1/discover/image", get(discover_image))
        .route("/api/v1/discover/image-url", get(discover_image_url))
        .route("/api/v1/discover/catalog/snapshots", get(catalog_snapshots))
        .route("/api/v1/discover/catalog/prune", post(catalog_prune))
        .route(
            "/api/v1/discover/settings/test",
            post(discover_settings_test),
        )
        .route("/api/v1/discover/cache/stats", get(discover_cache_stats))
        .route("/api/v1/discover/douban/enrich", post(douban_enrich))
        .route(
            "/api/v1/discover/douban/catalogs/{kind}",
            post(douban_catalogs),
        )
        .route("/api/v1/discover/genres/{mediaType}", get(discover_genres))
        .route("/api/v1/discover/douban", get(douban_chart_route))
        .route("/api/v1/discover/douban/rating", get(douban_rating_route))
        .route(
            "/api/v1/discover/douban/settings",
            get(douban_settings_get).post(douban_settings_set),
        )
        .route("/api/v1/discover/douban/test", post(douban_test_route))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_genre_cases() {
        assert_eq!(normalize_genre(" 28, 12 "), "28|12");
        assert_eq!(normalize_genre("28  12"), "28|12");
        assert_eq!(normalize_genre("28||12"), "28|12");
        assert_eq!(normalize_genre(",28"), "|28");
        assert_eq!(normalize_genre(""), "");
    }

    #[test]
    fn parse_nfo_tags_cdata_and_fallbacks() {
        let xml = r#"<movie>
          <title> 片名 </title>
          <plot><![CDATA[<b>剧情</b> &amp; 更多]]></plot>
          <premiered>2019-05-01</premiered>
          <rating>8.5</rating>
        </movie>"#;
        let meta = parse_nfo(xml);
        assert_eq!(meta.title.as_deref(), Some("片名"));
        assert_eq!(meta.plot.as_deref(), Some("剧情 & 更多"));
        assert_eq!(meta.year, Some(2019));
        assert_eq!(meta.genre, None);
        assert_eq!(meta.rating, Some(8.5));

        let xml2 = r#"<tvshow><title>Second</title><plot></plot><outline>简介 &lt;x&gt;</outline><year>2020-07</year><genre>剧</genre><rating>0</rating></tvshow>"#;
        let meta2 = parse_nfo(xml2);
        assert_eq!(meta2.plot.as_deref(), Some("简介 <x>"));
        assert_eq!(meta2.year, Some(2020));
        assert_eq!(meta2.genre.as_deref(), Some("剧"));
        assert_eq!(meta2.rating, None);
    }

    #[test]
    fn year_and_scheme_helpers() {
        assert_eq!(year_of_date_str("2024-01-02"), Some(2024));
        assert_eq!(year_of_date_str("bad"), None);
        assert_eq!(year_of_date_str("202"), None);
        assert!(has_scheme_prefix("http://x"));
        assert!(!has_scheme_prefix("/poster/a.jpg"));
    }
}

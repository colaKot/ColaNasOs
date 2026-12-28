#![allow(
    clippy::while_let_on_iterator,
    clippy::type_complexity,
    clippy::collapsible_if,
    clippy::explicit_into_iter_loop,
    clippy::needless_borrow,
    clippy::explicit_auto_deref
)]
//! PT 域共享底座：站点读表、凭据解密、搜索聚合与落库、「加种统一入口」、归档、缓存。
//! 迁移自 `src/modules/pt/index.ts` 的 register() 内部辅助函数。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use colanas_core::json_util::{js_number, js_string};
use colanas_core::queue::TaskContext;
use colanas_core::secret::{is_sealed, open_secret};
use colanas_http::state::KernelState;
use rusqlite::Row;
use serde::Serialize;
use serde_json::{Value, json};

use super::mteam;
use super::search;
use super::selection::{self, PtCandidate, PtMedia, PtRule, TITLE_MATCH_THRESHOLD};
use super::shared;
use super::transmission::{self, AddTorrentOpts, TransmissionConfig, TransmissionResult};

pub const COOKIE_SALT: &str = "colanas-pt-cookie-v1";
pub const LIMIT_RULES_KEY: &str = "pt.limitRules";

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn rand_b64url(n: usize) -> String {
    use base64::Engine;
    let mut out = Vec::with_capacity(n);
    while out.len() < n {
        out.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    out.truncate(n);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(out)
}

pub fn timeout_opt(ms: i64) -> Option<u64> {
    if ms > 0 { Some(ms as u64) } else { None }
}

/// JS `Number(v) || 0` 的近似（数组/对象→NaN→0；null/空串→0）
pub fn num_or_zero(v: Option<&Value>) -> f64 {
    let n = js_number(v);
    if n.is_finite() { n } else { 0.0 }
}

/// 取 body 里的字段：不存在或为 null → None
pub fn field<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.get(key).filter(|x| !x.is_null())
}

/// JS `String(v || '')` 后 trim：仅保留真值
pub fn truthy_str(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::Bool(false)) => String::new(),
        Some(Value::Number(n)) => {
            if n.as_f64() == Some(0.0) {
                String::new()
            } else {
                js_string(Some(&Value::Number(n.clone())))
            }
        }
        Some(Value::String(s)) => {
            if s.is_empty() {
                String::new()
            } else {
                s.clone()
            }
        }
        Some(other) => js_string(Some(other)),
    }
}

/// 按顺序取第一个真值字段的字符串形态（`a || b || ''`）
pub fn first_truthy(v: &Value, keys: &[&str]) -> String {
    for k in keys {
        let s = truthy_str(v.get(*k));
        if !s.is_empty() {
            return s;
        }
    }
    String::new()
}

pub fn json_to_sql(v: &Value) -> rusqlite::types::Value {
    use rusqlite::types::Value as S;
    match v {
        Value::Null => S::Null,
        Value::Bool(b) => S::Integer(i64::from(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                S::Integer(i)
            } else if let Some(f) = n.as_f64() {
                S::Integer(f.round() as i64)
            } else {
                S::Null
            }
        }
        Value::String(s) => S::Text(s.clone()),
        _ => S::Null,
    }
}

/// `JSON.parse(s || '[]')`（失败退回空数组）
pub fn parse_json_array(s: &str) -> Value {
    let t = if s.is_empty() { "[]" } else { s };
    serde_json::from_str::<Value>(t).unwrap_or_else(|_| json!([]))
}

pub fn json_string_of(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "[]".to_string())
}

// ---------------------------------------------------------------- 站点

#[derive(Debug, Clone)]
pub struct SiteRow {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub kind: String,
    pub cookie_enc: Option<String>,
    pub api_key_enc: Option<String>,
    pub ua: Option<String>,
    pub enabled: i64,
    pub priority: i64,
    pub timeout_ms: i64,
    pub download_client: String,
    pub last_test_at: Option<i64>,
    pub last_test_status: Option<String>,
    pub last_test_message: Option<String>,
    pub rss_url: Option<String>,
}

pub fn site_from_row(r: &Row<'_>) -> rusqlite::Result<SiteRow> {
    Ok(SiteRow {
        id: r.get("id")?,
        name: r.get("name")?,
        base_url: r.get("base_url")?,
        kind: r
            .get::<_, Option<String>>("kind")?
            .unwrap_or_else(|| "nexusphp".to_string()),
        cookie_enc: r.get("cookie_enc")?,
        api_key_enc: r.get("api_key_enc")?,
        ua: r.get("ua")?,
        enabled: r.get::<_, Option<i64>>("enabled")?.unwrap_or(1),
        priority: r.get::<_, Option<i64>>("priority")?.unwrap_or(100),
        timeout_ms: r.get::<_, Option<i64>>("timeout_ms")?.unwrap_or(12000),
        download_client: r
            .get::<_, Option<String>>("download_client")?
            .unwrap_or_else(|| "transmission".to_string()),
        last_test_at: r.get("last_test_at")?,
        last_test_status: r.get("last_test_status")?,
        last_test_message: r.get("last_test_message")?,
        rss_url: r.get("rss_url")?,
    })
}

pub async fn sites(state: &Arc<KernelState>) -> Vec<SiteRow> {
    state
        .db
        .read(|conn| {
            let mut stmt = conn.prepare(
                "select * from pt_sites order by priority asc, created_at asc limit 100",
            )?;
            let mut rows = stmt.query_map([], site_from_row)?;
            let mut out = Vec::new();
            while let Some(r) = rows.next() {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default()
}

/// 站点凭据解密（cookie_enc / api_key_enc 共用同一盐）
pub fn cookie_of(enc: Option<&str>) -> Option<String> {
    let enc = enc?;
    if enc.is_empty() {
        return None;
    }
    if is_sealed(enc) {
        open_secret(enc, COOKIE_SALT).filter(|s| !s.is_empty())
    } else {
        Some(enc.to_string())
    }
}

/// 手动填写的 `pt.transmission` 配置（不触发探测）
pub fn transmission_cfg(state: &KernelState) -> Option<TransmissionConfig> {
    let raw = state.config.get("pt.transmission")?;
    if !raw.is_object() {
        return None;
    }
    let url = js_string(raw.get("url")).trim().to_string();
    if url.is_empty() {
        return None;
    }
    let username = raw
        .get("username")
        .filter(|v| !v.is_null())
        .map(|v| js_string(Some(v)))
        .filter(|s| !s.is_empty());
    let password = raw
        .get("password")
        .filter(|v| !v.is_null())
        .map(|v| js_string(Some(v)));
    Some(TransmissionConfig {
        url,
        username,
        password,
    })
}

// ---------------------------------------------------------------- 限速规则

#[derive(Debug, Clone, Serialize)]
pub struct LimitRule {
    pub id: String,
    pub name: String,
    #[serde(
        rename = "downMB",
        serialize_with = "colanas_core::json_util::js_f64::serialize"
    )]
    pub down_mb: f64,
    #[serde(
        rename = "upMB",
        serialize_with = "colanas_core::json_util::js_f64::serialize"
    )]
    pub up_mb: f64,
    pub preset: bool,
}

pub fn preset_limit_rules() -> Vec<LimitRule> {
    vec![
        LimitRule {
            id: "light".into(),
            name: String::new(),
            down_mb: 10.0,
            up_mb: 0.0,
            preset: true,
        },
        LimitRule {
            id: "seed".into(),
            name: String::new(),
            down_mb: 0.0,
            up_mb: 1.0,
            preset: true,
        },
        LimitRule {
            id: "reserve".into(),
            name: String::new(),
            down_mb: 5.0,
            up_mb: 0.5,
            preset: true,
        },
    ]
}

fn round1(n: f64) -> f64 {
    (n * 10.0).round() / 10.0
}

pub fn normalize_limit_rules(raw: Option<&Value>) -> Vec<LimitRule> {
    let list = raw.and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let mut out: Vec<LimitRule> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for item in &list {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let v = Value::Object(obj.clone());
        let id: String = js_string(v.get("id")).trim().chars().take(32).collect();
        if id.is_empty() || seen.contains(&id) {
            continue;
        }
        let num = |x: Option<&Value>| -> f64 {
            let n = js_number(x);
            if !n.is_finite() || n <= 0.0 {
                0.0
            } else {
                round1(n).min(100000.0)
            }
        };
        let down_mb = num(v.get("downMB"));
        let up_mb = num(v.get("upMB"));
        if down_mb == 0.0 && up_mb == 0.0 {
            continue;
        }
        seen.insert(id.clone());
        out.push(LimitRule {
            id,
            name: js_string(v.get("name")).trim().chars().take(20).collect(),
            down_mb,
            up_mb,
            preset: v.get("preset") == Some(&Value::Bool(true)),
        });
        if out.len() >= 20 {
            break;
        }
    }
    out
}

pub fn read_limit_rules(state: &KernelState) -> Vec<LimitRule> {
    match state.config.get(LIMIT_RULES_KEY) {
        Some(Value::Array(_)) => normalize_limit_rules(state.config.get(LIMIT_RULES_KEY).as_ref()),
        _ => preset_limit_rules(),
    }
}

// ---------------------------------------------------------------- RPC 缓存 + 端口探测

type AnyArc = Arc<dyn std::any::Any + Send + Sync>;

fn rpc_cache() -> &'static Mutex<HashMap<String, (Instant, AnyArc)>> {
    static C: OnceLock<Mutex<HashMap<String, (Instant, AnyArc)>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

fn key_locks() -> &'static Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>> {
    static L: OnceLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cache_get<T: 'static + Send + Sync>(key: &str, ttl_ms: u64) -> Option<Arc<T>> {
    let g = rpc_cache().lock().unwrap_or_else(|e| e.into_inner());
    let (at, v) = g.get(key)?;
    if at.elapsed().as_millis() < ttl_ms as u128 {
        return v.clone().downcast::<T>().ok();
    }
    None
}

fn key_lock(key: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut g = key_locks().lock().unwrap_or_else(|e| e.into_inner());
    g.entry(key.to_string())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

/// 3s 缓存 + 同 key 并发串行（后到者拿缓存）
pub async fn cached_rpc<T, F, Fut>(key: &str, ttl_ms: u64, f: F) -> Arc<T>
where
    T: Send + Sync + 'static,
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = T>,
{
    if let Some(v) = cache_get::<T>(key, ttl_ms) {
        return v;
    }
    let lock = key_lock(key);
    let _guard = lock.lock().await;
    if let Some(v) = cache_get::<T>(key, ttl_ms) {
        return v;
    }
    let value = Arc::new(f().await);
    {
        let mut g = rpc_cache().lock().unwrap_or_else(|e| e.into_inner());
        g.insert(key.to_string(), (Instant::now(), value.clone() as AnyArc));
        if g.len() > 16 {
            let now_t = Instant::now();
            g.retain(|_, (at, _)| now_t.duration_since(*at).as_millis() <= 60_000);
        }
    }
    value
}

pub fn drop_pt_cache(prefix: &str) {
    let mut g = rpc_cache().lock().unwrap_or_else(|e| e.into_inner());
    g.retain(|k, _| !k.starts_with(prefix));
}

fn port_probe() -> &'static Mutex<HashMap<String, (Instant, bool)>> {
    static P: OnceLock<Mutex<HashMap<String, (Instant, bool)>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(HashMap::new()))
}

fn port_probe_busy() -> &'static Mutex<HashSet<String>> {
    static B: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    B.get_or_init(|| Mutex::new(HashSet::new()))
}

/// 后台探一次端口，不等结果；返回上一次结论 (known, open)
pub fn port_state(cfg: &TransmissionConfig) -> (bool, bool) {
    let hit = port_probe()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&cfg.url)
        .cloned();
    let fresh = hit
        .as_ref()
        .map(|(at, _)| at.elapsed().as_millis() <= 60_000)
        .unwrap_or(false);
    if !fresh {
        let mut busy = port_probe_busy().lock().unwrap_or_else(|e| e.into_inner());
        if busy.insert(cfg.url.clone()) {
            drop(busy);
            let cfg2 = cfg.clone();
            let prev_open = hit.as_ref().map(|(_, o)| *o).unwrap_or(false);
            tokio::spawn(async move {
                let res = transmission::port_test(&cfg2, Some(15_000)).await;
                let open = if res.ok { res.open } else { prev_open };
                port_probe()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(cfg2.url.clone(), (Instant::now(), open));
                port_probe_busy()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&cfg2.url);
            });
        }
    }
    let known = hit.is_some();
    let open = hit.map(|(_, o)| o).unwrap_or(false);
    (known, open)
}

pub fn clear_port_probe(url: &str) {
    port_probe()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(url);
}

// ---------------------------------------------------------------- 搜索结果

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundItem {
    pub site_id: String,
    pub site_name: String,
    pub torrent_id: String,
    pub info_hash: Option<String>,
    pub title: String,
    pub size_bytes: Value,
    pub seeders: Value,
    pub leechers: Value,
    pub resolution: Option<String>,
    pub published_at: Option<String>,
    pub download_url: Option<String>,
}

fn value_to_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f.round() as i64)),
        Value::String(s) => s
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|f| f.is_finite())
            .map(|f| f.round() as i64),
        _ => None,
    }
}

impl FoundItem {
    pub fn to_candidate(&self) -> PtCandidate {
        PtCandidate {
            site_id: self.site_id.clone(),
            torrent_id: self.torrent_id.clone(),
            info_hash: self.info_hash.clone(),
            title: self.title.clone(),
            size_bytes: value_to_i64(&self.size_bytes),
            seeders: value_to_i64(&self.seeders),
            leechers: value_to_i64(&self.leechers),
            resolution: self.resolution.clone(),
            published_at: self.published_at.clone(),
            matched_by_id: false,
            download_url: self.download_url.clone(),
        }
    }
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SiteStatus {
    pub site_id: String,
    pub site_name: String,
    pub error: String,
}

type SearchCacheMap = HashMap<String, (Instant, Arc<Vec<FoundItem>>)>;

fn search_cache() -> &'static Mutex<SearchCacheMap> {
    static S: OnceLock<Mutex<SearchCacheMap>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

const SEARCH_CACHE_TTL_MS: u64 = 90_000;

fn opt_num_val(v: Option<f64>) -> Value {
    match v {
        Some(f) if f.is_finite() => mteam::num_val(f),
        _ => Value::Null,
    }
}

fn mteam_keywords(media: &PtMedia, season: i64) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |v: &str| {
        let s = v.trim();
        if !s.is_empty() && !out.iter().any(|x| x == s) {
            out.push(s.to_string());
        }
    };
    let orig = media.original_title.clone().unwrap_or_default();
    let title = media.title.clone().unwrap_or_default();
    push(&orig);
    push(&title);
    if season > 0 {
        let pad = format!("{season:02}");
        push(&format!(
            "{} S{}",
            if !orig.is_empty() { &orig } else { &title },
            pad
        ));
    } else if let Some(year) = media.year.as_deref()
        && !year.is_empty()
    {
        push(&format!(
            "{} {}",
            if !orig.is_empty() { &orig } else { &title },
            year
        ));
    }
    out.truncate(3);
    out
}

async fn search_one(
    site: SiteRow,
    media: PtMedia,
    keywords: Vec<String>,
    mteam_kws: Vec<String>,
) -> (Vec<FoundItem>, String) {
    let mut out: Vec<FoundItem> = Vec::new();
    if site.kind == "mteam" {
        let api_key = match cookie_of(site.api_key_enc.as_deref()) {
            Some(k) => k,
            None => return (out, "missing_api_key".to_string()),
        };
        let mut seen: HashSet<String> = HashSet::new();
        let mut last_reason = "empty".to_string();
        for kw in &mteam_kws {
            let (items, reason) = mteam::search_m_team(
                &site.base_url,
                &api_key,
                kw,
                "all",
                timeout_opt(site.timeout_ms),
            )
            .await;
            if !reason.is_empty() {
                last_reason = reason;
            }
            for item in items {
                if !seen.insert(item.torrent_id.clone()) {
                    continue;
                }
                let resolution = search::resolution_of(&item.title);
                out.push(FoundItem {
                    site_id: site.id.clone(),
                    site_name: site.name.clone(),
                    torrent_id: item.torrent_id,
                    info_hash: item.info_hash,
                    title: item.title,
                    size_bytes: item.size_bytes,
                    seeders: item.seeders,
                    leechers: item.leechers,
                    resolution,
                    published_at: item.published_at,
                    download_url: Some(item.download_url),
                });
            }
            if out.iter().any(|o| {
                selection::title_match_score(&o.title, Some(&media)) >= TITLE_MATCH_THRESHOLD
            }) {
                break;
            }
        }
        let error = if out.is_empty() {
            last_reason
        } else {
            String::new()
        };
        return (out, error);
    }

    let cookie = cookie_of(site.cookie_enc.as_deref());
    let mut site_error = String::new();
    for kw in &keywords {
        let (items, reason) = search::search_site(
            &site.base_url,
            kw,
            cookie.as_deref(),
            site.ua.as_deref(),
            timeout_opt(site.timeout_ms),
        )
        .await;
        if reason != "ok" && reason != "empty" {
            site_error = reason;
        }
        let had = !items.is_empty();
        for item in items {
            out.push(FoundItem {
                site_id: site.id.clone(),
                site_name: site.name.clone(),
                torrent_id: item.torrent_id,
                info_hash: item.info_hash,
                title: item.title,
                size_bytes: opt_num_val(item.size_bytes),
                seeders: opt_num_val(item.seeders),
                leechers: opt_num_val(item.leechers),
                resolution: item.resolution,
                published_at: item.published_at,
                download_url: item.download_url,
            });
        }
        if had {
            site_error.clear();
            break;
        }
    }
    (out, site_error)
}

/// 搜索所有启用站点；结果落 `pt_candidates` 并返回（M-Team 并发、NexusPHP 串行）
pub async fn search_all(
    state: &Arc<KernelState>,
    media: &PtMedia,
    season: i64,
    statuses: Option<&mut Vec<SiteStatus>>,
) -> Vec<FoundItem> {
    let mut keywords = selection::build_keyword_variants(Some(media), season);
    keywords.truncate(3);
    if keywords.is_empty() {
        return Vec::new();
    }
    let all_sites = sites(state).await;
    let enabled: Vec<SiteRow> = all_sites.into_iter().filter(|s| s.enabled != 0).collect();
    let wanted: HashSet<String> = shared::read_download_settings(state)
        .site_ids
        .into_iter()
        .collect();
    let picked: Vec<SiteRow> = enabled
        .iter()
        .filter(|s| wanted.contains(&s.id))
        .cloned()
        .collect();
    let list: Vec<SiteRow> = if !wanted.is_empty() && !picked.is_empty() {
        picked
    } else {
        enabled
    };

    let ids_joined = list
        .iter()
        .map(|s| s.id.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let cache_key = format!(
        "{}|{}|{}|{}|{}",
        media.title.clone().unwrap_or_default(),
        media.original_title.clone().unwrap_or_default(),
        media.year.clone().unwrap_or_default(),
        season,
        ids_joined
    );
    {
        let g = search_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, items)) = g.get(&cache_key)
            && at.elapsed().as_millis() < SEARCH_CACHE_TTL_MS as u128
        {
            let items = items.clone();
            drop(g);
            if let Some(st) = statuses {
                for site in &list {
                    st.push(SiteStatus {
                        site_id: site.id.clone(),
                        site_name: site.name.clone(),
                        error: String::new(),
                    });
                }
            }
            return (*items).clone();
        }
    }

    let mteam_kws = mteam_keywords(media, season);
    let mut results: Vec<FoundItem> = Vec::new();
    let mut errors: HashMap<String, String> = HashMap::new();

    let api_sites: Vec<SiteRow> = list.iter().filter(|s| s.kind == "mteam").cloned().collect();
    let html_sites: Vec<SiteRow> = list.iter().filter(|s| s.kind != "mteam").cloned().collect();

    let futs = api_sites.iter().map(|site| {
        search_one(
            site.clone(),
            media.clone(),
            keywords.clone(),
            mteam_kws.clone(),
        )
    });
    let settled = futures_util::future::join_all(futs).await;
    for (site, (items, error)) in api_sites.iter().zip(settled) {
        results.extend(items);
        errors.insert(site.id.clone(), error);
    }
    for site in &html_sites {
        let (items, error) = search_one(
            site.clone(),
            media.clone(),
            keywords.clone(),
            mteam_kws.clone(),
        )
        .await;
        results.extend(items);
        errors.insert(site.id.clone(), error);
    }

    if let Some(st) = statuses {
        for site in &list {
            st.push(SiteStatus {
                site_id: site.id.clone(),
                site_name: site.name.clone(),
                error: errors.get(&site.id).cloned().unwrap_or_default(),
            });
        }
    }

    // 落库
    let seen_at = now();
    for group in results.chunks(40) {
        let mut placeholders: Vec<&str> = Vec::with_capacity(group.len());
        let mut vals: Vec<rusqlite::types::Value> = Vec::with_capacity(group.len() * 12);
        for c in group {
            placeholders.push("(?,?,?,?,?,?,?,?,?,?,?,?)");
            vals.push(rusqlite::types::Value::Text(c.site_id.clone()));
            vals.push(rusqlite::types::Value::Text(c.torrent_id.clone()));
            vals.push(match &c.info_hash {
                Some(s) => rusqlite::types::Value::Text(s.clone()),
                None => rusqlite::types::Value::Null,
            });
            vals.push(rusqlite::types::Value::Text(c.title.clone()));
            vals.push(json_to_sql(&c.size_bytes));
            vals.push(json_to_sql(&c.seeders));
            vals.push(json_to_sql(&c.leechers));
            vals.push(match &c.resolution {
                Some(s) => rusqlite::types::Value::Text(s.clone()),
                None => rusqlite::types::Value::Null,
            });
            vals.push(match &c.published_at {
                Some(s) => rusqlite::types::Value::Text(s.clone()),
                None => rusqlite::types::Value::Null,
            });
            vals.push(match &c.download_url {
                Some(s) => rusqlite::types::Value::Text(s.clone()),
                None => rusqlite::types::Value::Null,
            });
            vals.push(rusqlite::types::Value::Null);
            vals.push(rusqlite::types::Value::Integer(seen_at));
        }
        let sql = format!(
            "insert into pt_candidates (site_id, torrent_id, info_hash, title, size_bytes, seeders, leechers, resolution, published_at, download_url, detail_url, last_seen_at) values {} on conflict(site_id, torrent_id) do update set title = excluded.title, size_bytes = excluded.size_bytes, seeders = excluded.seeders, leechers = excluded.leechers, resolution = excluded.resolution, download_url = excluded.download_url, last_seen_at = excluded.last_seen_at",
            placeholders.join(", ")
        );
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(&sql, rusqlite::params_from_iter(vals.iter()))?;
                Ok(())
            })
            .await;
    }

    {
        let mut g = search_cache().lock().unwrap_or_else(|e| e.into_inner());
        g.insert(cache_key, (Instant::now(), Arc::new(results.clone())));
        if g.len() > 20
            && let Some(oldest) = g
                .iter()
                .min_by_key(|(_, (at, _))| *at)
                .map(|(k, _)| k.clone())
        {
            g.remove(&oldest);
        }
    }
    results
}

// ---------------------------------------------------------------- 加种 / 归档 / TMDB

#[derive(Debug, Clone, Default)]
pub struct SubmitOpts {
    pub download_dir: Option<String>,
    pub paused: bool,
}

/// 加种统一入口：内核代抓 .torrent → base64(metainfo) 交给 Transmission；失败退回 URL
pub async fn submit_torrent(
    state: &Arc<KernelState>,
    cfg: &TransmissionConfig,
    site_id: &str,
    torrent_id: &str,
    url: &str,
    opts: SubmitOpts,
) -> TransmissionResult {
    let site = sites(state).await.into_iter().find(|s| s.id == site_id);
    let fallback_url = url.trim().to_string();
    let api_key = match &site {
        Some(s) if s.kind == "mteam" => cookie_of(s.api_key_enc.as_deref()),
        _ => None,
    };
    let mut final_url = fallback_url.clone();
    if let (Some(s), Some(key)) = (&site, &api_key)
        && !torrent_id.is_empty()
        && let Some(direct) =
            mteam::gen_dl_token(&s.base_url, key, torrent_id, timeout_opt(s.timeout_ms)).await
    {
        final_url = direct;
    }
    let mut metainfo: Option<String> = None;
    if !final_url.is_empty() {
        let cookie = site
            .as_ref()
            .and_then(|s| cookie_of(s.cookie_enc.as_deref()));
        let ua = site.as_ref().and_then(|s| s.ua.clone());
        let to = site.as_ref().and_then(|s| timeout_opt(s.timeout_ms));
        if let Some(bytes) = mteam::fetch_torrent_bytes(
            &final_url,
            api_key.as_deref(),
            cookie.as_deref(),
            ua.as_deref(),
            to,
        )
        .await
        {
            use base64::Engine;
            metainfo = Some(base64::engine::general_purpose::STANDARD.encode(&bytes));
        }
    }
    let download_dir = opts.download_dir.filter(|d| !d.is_empty());
    if let Some(meta) = metainfo {
        return transmission::add_torrent(
            cfg,
            "",
            AddTorrentOpts {
                metainfo: Some(meta),
                download_dir,
                paused: opts.paused,
                timeout_ms: None,
            },
        )
        .await;
    }
    tracing::warn!(
        site_id = %site_id,
        torrent_id = %torrent_id,
        got_direct_link = final_url != fallback_url,
        "pt submit: torrent fetch failed, falling back to url"
    );
    if fallback_url.is_empty() {
        return TransmissionResult {
            ok: false,
            message: "torrent fetch failed: no download link".into(),
            ..Default::default()
        };
    }
    transmission::add_torrent(
        cfg,
        &fallback_url,
        AddTorrentOpts {
            timeout_ms: None,
            download_dir,
            paused: opts.paused,
            metainfo: None,
        },
    )
    .await
}

/// 加站点 / 删站点后修复「参与自动下载的站点」默认值
pub async fn sync_default_site(state: &Arc<KernelState>) {
    let dl = shared::read_download_settings(state);
    let alive: Vec<String> = state
        .db
        .read(|conn| {
            let mut stmt = conn.prepare("select id from pt_sites order by created_at asc")?;
            let mut rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            while let Some(r) = rows.next() {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let kept: Vec<String> = dl
        .site_ids
        .iter()
        .filter(|id| alive.contains(id))
        .cloned()
        .collect();
    let next_ids: Vec<String> = if !kept.is_empty() {
        kept
    } else {
        alive.into_iter().take(1).collect()
    };
    if next_ids.join(",") == dl.site_ids.join(",") {
        return;
    }
    let mut next = dl.clone();
    next.site_ids = next_ids;
    if let Ok(val) = serde_json::to_value(&next) {
        let _ = state.config.set(shared::DOWNLOAD_KEY, val).await;
    }
}

/// 下载归档目标：订阅自选库 → 下载筛选里的电影库 / 剧集库
pub async fn archive_target(
    state: &Arc<KernelState>,
    media_type: &str,
    override_library_id: Option<&str>,
) -> (String, String) {
    let dl = shared::read_download_settings(state);
    let prefer = override_library_id.unwrap_or("").trim().to_string();
    let fallback = if media_type == "tv" {
        dl.tv_library_id.clone()
    } else {
        dl.movie_library_id.clone()
    };
    let library_id = if !prefer.is_empty() {
        prefer
    } else if !fallback.is_empty() {
        fallback
    } else {
        String::new()
    };
    let dir = shared::library_root_dir(state, &library_id).await;
    (library_id, dir)
}

/// 下载完成 → 入队一次 `video.scan`；返回归档到的 libraryId（'' = 不归档）
pub async fn archive_completed(
    state: &Arc<KernelState>,
    media_type: &str,
    save_path: &str,
    library_id: &str,
) -> String {
    let media_type = if media_type == "tv" { "tv" } else { "movie" };
    let mut lib_id = library_id.to_string();
    if lib_id.is_empty() && !save_path.is_empty() {
        match shared::library_of_dir(state, save_path).await {
            None => return String::new(),
            Some((id, _)) => lib_id = id,
        }
    }
    let target_id = if !lib_id.is_empty() {
        lib_id
    } else {
        archive_target(state, media_type, None).await.0
    };
    if target_id.is_empty() {
        return String::new();
    }
    let payload = json!({ "libraryId": target_id });
    if let Err(err) = state
        .queue
        .enqueue_if_idle("video.scan", &payload, None, Some(1))
        .await
    {
        tracing::warn!(%err, library_id = %target_id, "pt archive: enqueue video.scan failed");
    }
    target_id
}

/// 关键词 → TMDB 反查（中文名 → 英文原名 + 年份）。未配置 / 失败返回 None
pub async fn tmdb_lookup(
    state: &Arc<KernelState>,
    keyword: &str,
    media_type: &str,
) -> Option<(String, String)> {
    let cfg = crate::discover_remote::normalize_config(state.config.get("discover.tmdb").as_ref());
    if cfg.api_key.is_empty() {
        return None;
    }
    let api_path = if media_type == "tv" {
        "/search/tv"
    } else {
        "/search/movie"
    };
    let kw = keyword.to_string();
    let data = tokio::task::spawn_blocking(move || {
        crate::discover_remote::tmdb_get(
            &cfg,
            api_path,
            &[("query", kw), ("language", "zh-CN".to_string())],
        )
    })
    .await
    .ok()?
    .ok()?;
    let list = data
        .get("results")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let hit = list.first()?;
    let orig = first_truthy(hit, &["original_name", "original_title"]);
    let date = first_truthy(hit, &["release_date", "first_air_date"]);
    Some((
        orig.trim().to_string(),
        date.chars().take(4).collect::<String>(),
    ))
}

#[allow(clippy::too_many_arguments)]
pub fn parse_rule(
    quality: &str,
    hdr: &str,
    audio_langs_json: &str,
    resolution_order_json: &str,
    min_seeders: i64,
    max_size_bytes: i64,
    excluded_keywords_json: &str,
    season: i64,
) -> PtRule {
    let q = if ["all", "1080p", "1440p", "4k"].contains(&quality) {
        quality.to_string()
    } else {
        "all".to_string()
    };
    let h = if ["all", "hdr", "hdr10", "hdr10plus", "dolby"].contains(&hdr) {
        hdr.to_string()
    } else {
        "all".to_string()
    };
    let arr = |s: &str| -> Option<Vec<String>> {
        let v = parse_json_array(s);
        v.as_array().map(|items| {
            items
                .iter()
                .map(|x| js_string(Some(x)))
                .collect::<Vec<String>>()
        })
    };
    PtRule {
        max_size_bytes: Some(max_size_bytes),
        min_seeders: Some(min_seeders),
        excluded_keywords: arr(excluded_keywords_json),
        season: Some(season),
        resolution_order: arr(resolution_order_json),
        quality: Some(q),
        hdr: Some(h),
        audio_langs: arr(audio_langs_json),
    }
}

/// 订阅行（`run_subscription` 用到的字段）
#[derive(Debug, Clone)]
pub struct SubRow {
    pub id: String,
    pub uid: String,
    pub media_id: Option<i64>,
    pub media_type: String,
    pub rule_id: Option<String>,
    pub poster_path: Option<String>,
    pub library_id: Option<String>,
    pub media_title: String,
    pub media_year: Option<String>,
    pub season: i64,
    pub quality: String,
    pub hdr: String,
    pub audio_langs_json: String,
    pub resolution_order_json: String,
    pub min_seeders: i64,
    pub max_size_bytes: i64,
    pub excluded_keywords_json: String,
    pub enabled: i64,
    pub last_run_at: Option<i64>,
    pub last_result: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

pub fn sub_from_row(r: &Row<'_>) -> rusqlite::Result<SubRow> {
    Ok(SubRow {
        id: r.get("id")?,
        uid: r.get::<_, Option<String>>("uid")?.unwrap_or_default(),
        media_id: r.get::<_, Option<i64>>("media_id")?,
        media_type: r
            .get::<_, Option<String>>("media_type")?
            .unwrap_or_else(|| "movie".to_string()),
        rule_id: r.get("rule_id")?,
        poster_path: r.get("poster_path")?,
        library_id: r.get("library_id")?,
        media_title: r.get("media_title")?,
        media_year: r.get("media_year")?,
        season: r.get::<_, Option<i64>>("season")?.unwrap_or(0),
        quality: r
            .get::<_, Option<String>>("quality")?
            .unwrap_or_else(|| "all".to_string()),
        hdr: r
            .get::<_, Option<String>>("hdr")?
            .unwrap_or_else(|| "all".to_string()),
        audio_langs_json: r
            .get::<_, Option<String>>("audio_langs_json")?
            .unwrap_or_else(|| "[]".to_string()),
        resolution_order_json: r
            .get::<_, Option<String>>("resolution_order_json")?
            .unwrap_or_else(|| "[]".to_string()),
        min_seeders: r.get::<_, Option<i64>>("min_seeders")?.unwrap_or(0),
        max_size_bytes: r.get::<_, Option<i64>>("max_size_bytes")?.unwrap_or(0),
        excluded_keywords_json: r
            .get::<_, Option<String>>("excluded_keywords_json")?
            .unwrap_or_else(|| "[]".to_string()),
        enabled: r.get::<_, Option<i64>>("enabled")?.unwrap_or(0),
        last_run_at: r.get("last_run_at")?,
        last_result: r.get("last_result")?,
        created_at: r.get::<_, Option<i64>>("created_at")?.unwrap_or(0),
        updated_at: r.get::<_, Option<i64>>("updated_at")?.unwrap_or(0),
    })
}

pub fn uid_of(req: &axum::extract::Request) -> String {
    use colanas_http::state::AuthUser;
    req.extensions()
        .get::<AuthUser>()
        .map(|u| u.0.sub.clone())
        .unwrap_or_default()
}

/// `pt_downloads` 整行
#[derive(Debug, Clone)]
pub struct DlRow {
    pub id: String,
    pub uid: String,
    pub subscription_id: Option<String>,
    pub site_id: Option<String>,
    pub torrent_id: Option<String>,
    pub title: Option<String>,
    pub download_url: Option<String>,
    pub info_hash: Option<String>,
    pub status: Option<String>,
    pub message: Option<String>,
    pub torrent_name: Option<String>,
    pub candidate_id: Option<rusqlite::types::Value>,
    pub rss_entry_id: Option<String>,
    pub idempotency_key: Option<String>,
    pub media_id: Option<i64>,
    pub media_type: Option<String>,
    pub library_id: Option<String>,
    pub save_path: Option<String>,
    pub completed_at: Option<i64>,
    pub scanned_at: Option<i64>,
    pub created_at: i64,
}

pub fn dl_from_row(r: &Row<'_>) -> rusqlite::Result<DlRow> {
    Ok(DlRow {
        id: r.get("id")?,
        uid: r.get::<_, Option<String>>("uid")?.unwrap_or_default(),
        subscription_id: r.get("subscription_id")?,
        site_id: r.get("site_id")?,
        torrent_id: r.get("torrent_id")?,
        title: r.get("title")?,
        download_url: r.get("download_url")?,
        info_hash: r.get("info_hash")?,
        status: r.get("status")?,
        message: r.get("message")?,
        torrent_name: r.get("torrent_name")?,
        candidate_id: r.get("candidate_id")?,
        rss_entry_id: r.get("rss_entry_id")?,
        idempotency_key: r.get("idempotency_key")?,
        media_id: r.get("media_id")?,
        media_type: r.get("media_type")?,
        library_id: r.get("library_id")?,
        save_path: r.get("save_path")?,
        completed_at: r.get("completed_at")?,
        scanned_at: r.get("scanned_at")?,
        created_at: r.get("created_at")?,
    })
}

/// rusqlite 值 → JSON（保留整数 / 文本类型）
pub fn sql_to_json(v: &rusqlite::types::Value) -> Value {
    use rusqlite::types::Value as S;
    match v {
        S::Null => Value::Null,
        S::Integer(i) => json!(i),
        S::Real(f) => json!(f),
        S::Text(s) => Value::String(s.clone()),
        S::Blob(_) => Value::Null,
    }
}

/// 供任务队列 handler 使用的共享上下文别名（= colanas_core::queue::TaskContext）。
pub type PtCtx = TaskContext;

//! discover 域远端/评分辅助（迁移自 `src/modules/discover/tmdb.ts`、`douban.ts`、`rating.ts`）。
//!
//! TMDB 客户端、豆瓣榜单/评分抓取（内存 TTL 缓存 10 分钟）、豆瓣评分落库与榜单卡片组装。
//! 网络失败语义与 TS 对齐：TMDB 抛 `TMDB 请求失败：…`（未配置 Key 抛 `未配置 TMDB API Key`），
//! 豆瓣抓取失败降级为空 / null，榜单失败回退到落库数据。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use colanas_core::json_util::{js_number, js_string};
use colanas_http::state::KernelState;
use rusqlite::params_from_iter;
use serde_json::{Map, Value, json};
use url::Url;

const DEFAULT_BASE: &str = "https://api.themoviedb.org/3";
const DEFAULT_IMAGE: &str = "https://image.tmdb.org/t/p";
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36";

const IMAGE_SIZES: &[&str] = &["w92", "w154", "w185", "w342", "w500", "w780", "original"];

const ENRICH_CONCURRENCY: usize = 4;
const ENRICH_MAX: usize = 40;
const RATING_TTL_SEC: i64 = 7 * 24 * 60 * 60;
const MISS_TTL_SEC: i64 = 6 * 60 * 60;
const DOUBAN_TTL_MS: i64 = 10 * 60 * 1000;

const DOUBAN_CATALOGS: &[(&str, &str, &str)] = &[
    ("showing", "movie_showing", ""),
    ("hot", "movie_hot_gaia", "tv_hot"),
    ("top250", "movie_top250", ""),
    ("weekly", "movie_weekly_best", "tv_chinese_best_weekly"),
    ("weekly_global", "", "tv_global_best_weekly"),
    ("domestic", "", "tv_domestic"),
    ("american", "", "tv_american"),
    ("korean", "", "tv_korean"),
    ("japanese", "", "tv_japanese"),
    ("variety", "", "tv_variety_show"),
    ("documentary", "", "tv_documentary"),
];

pub(crate) fn now_secs() -> i64 {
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

pub(crate) fn slice_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

pub(crate) fn is_js_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0 && !f.is_nan()).unwrap_or(false),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn truthy_field<'a>(obj: &'a Value, key: &str) -> Option<&'a Value> {
    obj.get(key).filter(|v| is_js_truthy(v))
}

/// JS `String(x || '')`
fn str_or_empty(v: Option<&Value>) -> String {
    match v {
        Some(v) if is_js_truthy(v) => js_string(Some(v)),
        _ => String::new(),
    }
}

/// JS `String(x || default)`
fn str_or_default(v: Option<&Value>, default: &str) -> String {
    match v {
        Some(v) if is_js_truthy(v) => js_string(Some(v)),
        _ => default.to_string(),
    }
}

fn first_truthy_str(obj: &Value, keys: &[&str]) -> String {
    for k in keys {
        if let Some(v) = truthy_field(obj, k) {
            return js_string(Some(v));
        }
    }
    String::new()
}

fn opt_num(v: Option<&Value>) -> Option<f64> {
    let n = js_number(v);
    if n.is_finite() { Some(n) } else { None }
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

pub(crate) fn opt_num_json(f: Option<f64>) -> Value {
    match f {
        Some(n) => num_json(n),
        None => Value::Null,
    }
}

pub(crate) fn opt_str_json(s: &Option<String>) -> Value {
    match s {
        Some(s) => Value::String(s.clone()),
        None => Value::Null,
    }
}

fn year_of_date(date: &str) -> Option<i64> {
    let b = date.as_bytes();
    if b.len() < 4 || !b[..4].iter().all(|c| c.is_ascii_digit()) {
        return None;
    }
    date[..4].parse::<i64>().ok()
}

/// JS `encodeURIComponent`
pub fn encode_uri_component(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::new();
    for b in s.as_bytes() {
        let c = *b;
        let safe = c.is_ascii_alphanumeric()
            || matches!(
                c,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            );
        if safe {
            out.push(c as char);
        } else {
            out.push('%');
            out.push(HEX[(c >> 4) as usize] as char);
            out.push(HEX[(c & 15) as usize] as char);
        }
    }
    out
}

fn build_agent(timeout: Duration) -> ureq::Agent {
    let mut b = ureq::AgentBuilder::new().timeout(timeout);
    let p = crate::system::active_proxy();
    if !p.is_empty()
        && let Ok(proxy) = ureq::Proxy::new(&p)
    {
        b = b.proxy(proxy);
    }
    b.build()
}

// ---------------------------------------------------------------------------
// TMDB
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct TmdbConfig {
    pub api_key: String,
    pub base_url: String,
    pub language: String,
    pub image_base: String,
    pub proxy: Option<String>,
}

pub fn normalize_config(input: Option<&Value>) -> TmdbConfig {
    let raw = input.unwrap_or(&Value::Null);
    let api_key = str_or_empty(raw.get("apiKey")).trim().to_string();
    let base_url = str_or_default(raw.get("baseUrl"), DEFAULT_BASE)
        .trim()
        .trim_end_matches('/')
        .to_string();
    let lang_trim = str_or_default(raw.get("language"), "zh-CN")
        .trim()
        .to_string();
    let language = if lang_trim.is_empty() {
        "zh-CN".to_string()
    } else {
        lang_trim
    };
    let image_base = str_or_default(raw.get("imageBase"), DEFAULT_IMAGE)
        .trim()
        .trim_end_matches('/')
        .to_string();
    let proxy_raw = str_or_empty(raw.get("proxy")).trim().to_string();
    let proxy = if proxy_raw.is_empty() {
        None
    } else {
        Some(proxy_raw)
    };
    TmdbConfig {
        api_key,
        base_url,
        language,
        image_base,
        proxy,
    }
}

pub fn is_configured(cfg: &TmdbConfig) -> bool {
    !cfg.api_key.is_empty()
}

pub fn build_url(
    cfg: &TmdbConfig,
    api_path: &str,
    params: &[(&str, String)],
) -> Result<String, String> {
    let base = format!("{}{}", cfg.base_url, api_path);
    let mut url = Url::parse(&base).map_err(|e| format!("Invalid URL: {e}"))?;
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("api_key", &cfg.api_key);
        qp.append_pair("language", &cfg.language);
        for (k, v) in params {
            if v.is_empty() {
                continue;
            }
            qp.append_pair(k, v);
        }
    }
    Ok(url.to_string())
}

fn fetch_tmdb_json(url: &str) -> Result<Value, String> {
    let agent = build_agent(Duration::from_secs(8));
    match agent.get(url).call() {
        Ok(resp) => {
            let text = resp
                .into_string()
                .map_err(|e| format!("TMDB 请求失败：{}", slice_chars(&e.to_string(), 120)))?;
            serde_json::from_str::<Value>(&text)
                .map_err(|e| format!("TMDB 请求失败：{}", slice_chars(&e.to_string(), 120)))
        }
        Err(ureq::Error::Status(status, _)) => Err(format!(
            "TMDB 请求失败：{}",
            slice_chars(&format!("TMDB HTTP {status}"), 120)
        )),
        Err(e) => Err(format!(
            "TMDB 请求失败：{}",
            slice_chars(&e.to_string(), 120)
        )),
    }
}

pub fn tmdb_get(
    cfg: &TmdbConfig,
    api_path: &str,
    params: &[(&str, String)],
) -> Result<Value, String> {
    if !is_configured(cfg) {
        return Err("未配置 TMDB API Key".to_string());
    }
    let url = build_url(cfg, api_path, params)?;
    fetch_tmdb_json(&url)
}

pub fn image_url(cfg: &TmdbConfig, file_path: &str, size: &str) -> String {
    let sz = if IMAGE_SIZES.contains(&size) {
        size
    } else {
        "w342"
    };
    let clean = if file_path.starts_with('/') {
        file_path.to_string()
    } else {
        format!("/{file_path}")
    };
    format!("{}/{}{}", cfg.image_base, sz, clean)
}

/// 拉一张图片到本地（已有且非空直接复用）；返回 (绝对路径, contentType) 或 None
pub fn fetch_image_to(
    cfg: &TmdbConfig,
    file_path: &str,
    size: &str,
    dir: &Path,
) -> Option<(PathBuf, String)> {
    let sz = if IMAGE_SIZES.contains(&size) {
        size
    } else {
        "w342"
    };
    let url = image_url(cfg, file_path, sz);
    let raw = format!("{sz}:{file_path}");
    let hash = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw.as_bytes());
    let target = dir.join(sz).join(format!("{hash}.img"));
    if let Ok(meta) = std::fs::metadata(&target)
        && meta.len() > 0
    {
        return Some((target, "image/jpeg".to_string()));
    }
    if let Some(parent) = target.parent()
        && std::fs::create_dir_all(parent).is_err()
    {
        return None;
    }
    let agent = build_agent(Duration::from_secs(10));
    let resp = match agent.get(&url).call() {
        Ok(r) => r,
        Err(_) => return None,
    };
    if !(200..300).contains(&resp.status()) {
        return None;
    }
    let ct = resp
        .header("content-type")
        .filter(|s| !s.is_empty())
        .unwrap_or("image/jpeg")
        .to_string();
    let mut buf: Vec<u8> = Vec::new();
    if std::io::Read::read_to_end(&mut resp.into_reader(), &mut buf).is_err() {
        return None;
    }
    if std::fs::write(&target, &buf).is_err() {
        return None;
    }
    Some((target, ct))
}

// ---------------------------------------------------------------------------
// 豆瓣抓取（内存 TTL 缓存）
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct DoubanItem {
    pub id: String,
    pub title: String,
    pub rating: Option<f64>,
    pub cover_url: Option<String>,
    pub url: Option<String>,
    pub year: Option<String>,
}

type DoubanChartCache = Mutex<HashMap<String, (i64, Vec<DoubanItem>)>>;
type DoubanRatingCache = Mutex<HashMap<String, (i64, Option<f64>)>>;
static DOUBAN_CHART_CACHE: LazyLock<DoubanChartCache> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static DOUBAN_RATING_CACHE: LazyLock<DoubanRatingCache> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn douban_get_json(
    url: &str,
    cookie: Option<&str>,
    extra: &[(&str, &str)],
    timeout_ms: u64,
) -> Option<Value> {
    let agent = build_agent(Duration::from_millis(timeout_ms.max(2000)));
    let mut req = agent.get(url).set("user-agent", UA);
    if let Some(c) = cookie
        && !c.is_empty()
    {
        req = req.set("cookie", c);
    }
    for (k, v) in extra {
        req = req.set(k, v);
    }
    match req.call() {
        Ok(resp) if (200..300).contains(&resp.status()) => resp
            .into_string()
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok()),
        _ => None,
    }
}

pub fn parse_chart(json: &Value) -> Vec<DoubanItem> {
    let Some(subjects) = json.get("subjects").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for raw in subjects {
        let id = str_or_empty(raw.get("id")).trim().to_string();
        let title = str_or_empty(raw.get("title")).trim().to_string();
        if id.is_empty() || title.is_empty() {
            continue;
        }
        let rate = js_number(raw.get("rate"));
        let rating = if rate.is_finite() && rate > 0.0 {
            Some(rate)
        } else {
            None
        };
        let cover_url = match raw.get("cover") {
            Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
            _ => None,
        };
        let url = match raw.get("url") {
            Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
            _ => Some(format!("https://movie.douban.com/subject/{id}/")),
        };
        out.push(DoubanItem {
            id,
            title,
            rating,
            cover_url,
            url,
            year: None,
        });
    }
    out
}

fn strip_ws_lower(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn slice4(s: &str) -> String {
    s.chars().take(4).collect()
}

pub fn pick_exact_subject(
    list: &Value,
    title: &str,
    year: Option<&str>,
) -> Option<(String, String, Option<String>)> {
    let arr = list.as_array()?;
    let target = strip_ws_lower(title);
    if target.is_empty() {
        return None;
    }
    let want_year = slice4(year.unwrap_or(""));
    for raw in arr {
        let id = str_or_empty(raw.get("id")).trim().to_string();
        let t = str_or_empty(raw.get("title")).trim().to_string();
        if id.is_empty() || t.is_empty() {
            continue;
        }
        let norm = strip_ws_lower(&t);
        let same = norm == target || norm.contains(&target) || target.contains(&norm);
        if !same {
            continue;
        }
        let item_year_raw = slice4(&str_or_empty(raw.get("year")));
        let item_year = if item_year_raw.is_empty() {
            None
        } else {
            Some(item_year_raw)
        };
        if !want_year.is_empty()
            && let Some(iy) = &item_year
            && !iy.is_empty()
            && iy != &want_year
        {
            continue;
        }
        return Some((id, t, item_year));
    }
    None
}

pub fn parse_rating(json: &Value) -> Option<f64> {
    let value = json.get("rating").and_then(|r| r.get("value"));
    let n = js_number(value);
    if n.is_finite() && n > 0.0 {
        Some(n)
    } else {
        None
    }
}

pub fn fetch_douban_chart(tag: &str, cookie: Option<&str>) -> Vec<DoubanItem> {
    let key = format!("chart:{tag}");
    {
        let cache = DOUBAN_CHART_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, data)) = cache.get(&key)
            && now_ms() - *at <= DOUBAN_TTL_MS
        {
            return data.clone();
        }
    }
    let tag_val = if tag.is_empty() { "热门" } else { tag };
    let url = format!(
        "https://movie.douban.com/j/search_subjects?type=movie&tag={}&sort=recommend&page_limit=50&page_start=0",
        encode_uri_component(tag_val)
    );
    let json = douban_get_json(&url, cookie, &[], 10_000);
    let items = match json {
        Some(v) => parse_chart(&v),
        None => Vec::new(),
    };
    if let Ok(mut cache) = DOUBAN_CHART_CACHE.lock() {
        cache.insert(key, (now_ms(), items.clone()));
    }
    items
}

pub fn fetch_douban_rating(title: &str, year: Option<&str>, cookie: Option<&str>) -> Option<f64> {
    let key = format!("rating:{title}:{}", year.unwrap_or(""));
    {
        let cache = DOUBAN_RATING_CACHE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((at, data)) = cache.get(&key)
            && now_ms() - *at <= DOUBAN_TTL_MS
        {
            return *data;
        }
    }
    let suggest_url = format!(
        "https://movie.douban.com/j/subject_suggest?q={}",
        encode_uri_component(title)
    );
    let suggest = douban_get_json(&suggest_url, cookie, &[], 10_000);
    let picked = suggest
        .as_ref()
        .and_then(|v| pick_exact_subject(v, title, year));
    let Some((id, _, _)) = picked else {
        if let Ok(mut cache) = DOUBAN_RATING_CACHE.lock() {
            cache.insert(key, (now_ms(), None));
        }
        return None;
    };
    let detail_url = format!("https://m.douban.com/rexxar/api/v2/movie/{id}");
    let detail = douban_get_json(
        &detail_url,
        cookie,
        &[("referer", "https://m.douban.com/")],
        10_000,
    );
    let rating = detail.as_ref().and_then(parse_rating);
    if let Ok(mut cache) = DOUBAN_RATING_CACHE.lock() {
        cache.insert(key, (now_ms(), rating));
    }
    rating
}

pub fn to_catalog_item(item: &DoubanItem) -> Value {
    json!({
        "id": format!("douban:{}", item.id),
        "title": item.title,
        "year": item.year,
        "rating": opt_num_json(item.rating),
        "coverUrl": opt_str_json(&item.cover_url),
        "source": "douban",
    })
}

// ---------------------------------------------------------------------------
// 评分体系 / 豆瓣缓存表
// ---------------------------------------------------------------------------

pub fn rating_provider_of(state: &KernelState) -> String {
    let raw = match state.config.get("discover.ratingProvider") {
        Some(v) if is_js_truthy(&v) => js_string(Some(&v)),
        _ => "tmdb".to_string(),
    };
    if raw == "douban" {
        "douban".to_string()
    } else {
        "tmdb".to_string()
    }
}

pub async fn set_rating_provider(state: &KernelState, provider: &Value) -> String {
    let next = if js_string(Some(provider)) == "douban" {
        "douban"
    } else {
        "tmdb"
    };
    let _ = state
        .config
        .set("discover.ratingProvider", Value::String(next.to_string()))
        .await;
    next.to_string()
}

pub fn douban_tag_of(kind: &str, code: &str) -> String {
    for (c, movie, tv) in DOUBAN_CATALOGS {
        if *c == code {
            return if kind == "tv" {
                tv.to_string()
            } else {
                movie.to_string()
            };
        }
    }
    String::new()
}

#[derive(Clone, Debug)]
pub struct RatingRow {
    pub media_id: i64,
    pub media_type: String,
    pub douban_id: Option<String>,
    pub rating: Option<f64>,
    pub vote_count: Option<i64>,
    pub url: Option<String>,
    pub updated_at: i64,
}

/// 批量读缓存（只返回还在 TTL 内的）
pub async fn cached_ratings(
    state: &Arc<KernelState>,
    media_type: &str,
    ids: &[i64],
) -> HashMap<i64, RatingRow> {
    let mut seen: HashSet<i64> = HashSet::new();
    let mut list: Vec<i64> = Vec::new();
    for n in ids {
        if *n > 0 && seen.insert(*n) {
            list.push(*n);
            if list.len() >= 200 {
                break;
            }
        }
    }
    let mut out: HashMap<i64, RatingRow> = HashMap::new();
    if list.is_empty() {
        return out;
    }
    let placeholders = vec!["?"; list.len()].join(", ");
    let sql = format!(
        "select media_id, media_type, douban_id, rating, vote_count, url, updated_at
           from douban_ratings
          where media_type = ? and media_id in ({placeholders})"
    );
    let mt = media_type.to_string();
    let mut binds: Vec<rusqlite::types::Value> = Vec::new();
    binds.push(rusqlite::types::Value::Text(mt));
    for id in &list {
        binds.push(rusqlite::types::Value::Integer(*id));
    }
    let rows = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&sql)?;
            let mut mapped = stmt.query_map(params_from_iter(binds.iter()), |r| {
                Ok(RatingRow {
                    media_id: r.get("media_id")?,
                    media_type: r
                        .get::<_, Option<String>>("media_type")?
                        .unwrap_or_default(),
                    douban_id: r.get("douban_id")?,
                    rating: r.get("rating")?,
                    vote_count: r.get("vote_count")?,
                    url: r.get("url")?,
                    updated_at: r.get::<_, i64>("updated_at")?,
                })
            })?;
            let mut all = Vec::new();
            for r in mapped.by_ref() {
                all.push(r?);
            }
            Ok(all)
        })
        .await
        .unwrap_or_default();
    let floor = now_secs() - RATING_TTL_SEC;
    for r in rows {
        if r.updated_at < floor {
            continue;
        }
        out.insert(r.media_id, r);
    }
    out
}

pub async fn put_rating(state: &Arc<KernelState>, row: RatingRow) {
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into douban_ratings
                   (media_id, media_type, douban_id, title, year, rating, vote_count, url, updated_at)
                 values (?1, ?2, ?3, null, null, ?4, ?5, ?6, ?7)
                 on conflict(media_id, media_type) do update set
                   douban_id = excluded.douban_id, rating = excluded.rating,
                   vote_count = excluded.vote_count, url = excluded.url,
                   updated_at = excluded.updated_at",
                rusqlite::params![
                    row.media_id,
                    row.media_type,
                    row.douban_id,
                    row.rating,
                    row.vote_count,
                    row.url,
                    row.updated_at
                ],
            )?;
            Ok(())
        })
        .await;
}

/// 把缓存里的豆瓣分贴到卡片上（不发网络请求）
pub async fn attach_cached_ratings(
    state: &Arc<KernelState>,
    items: &mut [Value],
    media_type: &str,
) {
    if items.is_empty() {
        return;
    }
    let ids: Vec<i64> = items
        .iter()
        .map(|it| {
            let n = js_number(it.get("id"));
            if n.is_finite() && n > 0.0 {
                n as i64
            } else {
                0
            }
        })
        .collect();
    let map = cached_ratings(state, media_type, &ids).await;
    if map.is_empty() {
        return;
    }
    for it in items.iter_mut() {
        let id_n = js_number(it.get("id"));
        let id = if id_n.is_finite() { id_n as i64 } else { 0 };
        let Some(hit) = map.get(&id) else { continue };
        if let Some(obj) = it.as_object_mut() {
            obj.insert("ratingDouban".into(), opt_num_json(hit.rating));
            obj.insert(
                "doubanVoteCount".into(),
                match hit.vote_count {
                    Some(n) => json!(n),
                    None => Value::Null,
                },
            );
            obj.insert("doubanId".into(), opt_str_json(&hit.douban_id));
            obj.insert("doubanUrl".into(), opt_str_json(&hit.url));
        }
    }
}

// ---------------------------------------------------------------------------
// 卡片 / 标题匹配
// ---------------------------------------------------------------------------

pub fn to_card(raw: &Value, media_type: &str) -> Value {
    let date = first_truthy_str(raw, &["release_date", "first_air_date"]);
    let id_n = js_number(raw.get("id"));
    let id = if id_n.is_finite() { id_n } else { 0.0 };
    let year = year_of_date(&date).map(|y| json!(y)).unwrap_or(Value::Null);
    let rating = opt_num(raw.get("vote_average"));
    json!({
        "id": num_json(id),
        "mediaType": media_type,
        "title": first_truthy_str(raw, &["title", "name"]),
        "originalTitle": first_truthy_str(raw, &["original_title", "original_name"]),
        "overview": str_or_empty(raw.get("overview")),
        "posterPath": match truthy_field(raw, "poster_path") { Some(v) => Value::String(js_string(Some(v))), None => Value::Null },
        "backdropPath": match truthy_field(raw, "backdrop_path") { Some(v) => Value::String(js_string(Some(v))), None => Value::Null },
        "year": year,
        "rating": opt_num_json(rating),
    })
}

fn normalize_title(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_whitespace()
            || matches!(
                c,
                '·' | ':'
                    | '：'
                    | ','
                    | '，'
                    | '.'
                    | '。'
                    | '!'
                    | '！'
                    | '?'
                    | '？'
                    | '\''
                    | '"'
                    | '“'
                    | '”'
                    | '‘'
                    | '’'
                    | '('
                    | ')'
                    | '（'
                    | '）'
                    | '-'
                    | '—'
                    | '_'
            )
        {
            continue;
        }
        for lc in c.to_lowercase() {
            out.push(lc);
        }
    }
    out
}

pub fn pick_tmdb_result<'a>(list: &'a [Value], title: &str) -> Option<&'a Value> {
    let target = normalize_title(title);
    if target.is_empty() {
        return list.first();
    }
    let mut best: Option<&Value> = None;
    let mut best_score = 0i32;
    for raw in list {
        let name = first_truthy_str(raw, &["title", "name"]);
        let norm = normalize_title(&name);
        if norm.is_empty() {
            continue;
        }
        let score = if norm == target {
            3
        } else if norm.contains(&target) || target.contains(&norm) {
            2
        } else {
            0
        };
        if score > best_score {
            best_score = score;
            best = Some(raw);
        }
    }
    best.or_else(|| list.first())
}

pub fn resolve_tmdb_card(cfg: &TmdbConfig, media_type: &str, item: &DoubanItem) -> Option<Value> {
    let kind = if media_type == "tv" { "tv" } else { "movie" };
    let params = vec![("query", item.title.clone()), ("page", "1".to_string())];
    let data = tmdb_get(cfg, &format!("/search/{kind}"), &params).ok()?;
    let list = data
        .get("results")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let hit = pick_tmdb_result(&list, &item.title)?;
    Some(to_card(hit, media_type))
}

// ---------------------------------------------------------------------------
// 豆瓣评分补齐
// ---------------------------------------------------------------------------

pub async fn enrich_douban(
    state: &Arc<KernelState>,
    cfg: &TmdbConfig,
    media_type: &str,
    media_ids: &[Value],
) -> Value {
    let mut seen: HashSet<i64> = HashSet::new();
    let mut ids: Vec<i64> = Vec::new();
    for v in media_ids {
        let n = js_number(Some(v));
        if n.is_finite() && n > 0.0 {
            let id = n as i64;
            if seen.insert(id) {
                ids.push(id);
                if ids.len() >= ENRICH_MAX {
                    break;
                }
            }
        }
    }
    let mut out: Map<String, Value> = Map::new();
    if ids.is_empty() {
        return Value::Object(out);
    }
    let cached = cached_ratings(state, media_type, &ids).await;
    let mut miss: Vec<i64> = Vec::new();
    for id in &ids {
        if let Some(hit) = cached.get(id) {
            out.insert(
                id.to_string(),
                json!({
                    "rating": opt_num_json(hit.rating),
                    "vote_count": match hit.vote_count { Some(n) => json!(n), None => Value::Null },
                    "douban_id": opt_str_json(&hit.douban_id),
                    "url": opt_str_json(&hit.url),
                }),
            );
        } else {
            miss.push(*id);
        }
    }
    if miss.is_empty() {
        return Value::Object(out);
    }
    let kind = if media_type == "tv" { "tv" } else { "movie" };
    for id in miss {
        let mut title = String::new();
        let mut year: Option<String> = None;
        if let Ok(detail) = tmdb_get(cfg, &format!("/{kind}/{id}"), &[]) {
            title = first_truthy_str(&detail, &["title", "name"]);
            let date = first_truthy_str(&detail, &["release_date", "first_air_date"]);
            if let Some(y4) = &year_of_date(&date) {
                year = Some(y4.to_string());
            }
        }
        if title.is_empty() {
            let updated_at = now_secs() - RATING_TTL_SEC + MISS_TTL_SEC;
            put_rating(
                state,
                RatingRow {
                    media_id: id,
                    media_type: media_type.to_string(),
                    douban_id: None,
                    rating: None,
                    vote_count: None,
                    url: None,
                    updated_at,
                },
            )
            .await;
            out.insert(
                id.to_string(),
                json!({"rating": Value::Null, "vote_count": Value::Null, "douban_id": Value::Null, "url": Value::Null}),
            );
            continue;
        }
        let rating = fetch_douban_rating(&title, year.as_deref(), None);
        let url = rating.map(|_| {
            format!(
                "https://movie.douban.com/subject_search?search_text={}",
                encode_uri_component(&title)
            )
        });
        let mut updated_at = now_secs();
        if rating.is_none() {
            updated_at = now_secs() - RATING_TTL_SEC + MISS_TTL_SEC;
        }
        put_rating(
            state,
            RatingRow {
                media_id: id,
                media_type: media_type.to_string(),
                douban_id: None,
                rating,
                vote_count: None,
                url: url.clone(),
                updated_at,
            },
        )
        .await;
        out.insert(
            id.to_string(),
            json!({
                "rating": opt_num_json(rating),
                "vote_count": Value::Null,
                "douban_id": Value::Null,
                "url": opt_str_json(&url),
            }),
        );
    }
    Value::Object(out)
}

// ---------------------------------------------------------------------------
// 豆瓣榜单
// ---------------------------------------------------------------------------

pub struct DoubanCatalogResult {
    pub items: Vec<Value>,
    pub degraded: bool,
    pub reason: String,
    pub tag: String,
    pub cached: i64,
}

const MEDIA_CARD_FIELDS: &[&str] = &[
    "id",
    "mediaType",
    "title",
    "originalTitle",
    "overview",
    "posterPath",
    "backdropPath",
    "year",
    "rating",
    "ratingDouban",
    "doubanVoteCount",
    "doubanId",
    "doubanUrl",
    "posterUrl",
    "owned",
    "favorited",
    "downloadState",
];

fn media_card_of(v: &Value) -> Option<Value> {
    let obj = v.as_object()?;
    let mut out = Map::new();
    for f in MEDIA_CARD_FIELDS {
        if let Some(val) = obj.get(*f) {
            out.insert((*f).to_string(), val.clone());
        }
    }
    Some(Value::Object(out))
}

async fn read_chart_rows(
    state: &Arc<KernelState>,
    media_type: &str,
    code: &str,
    count: i64,
) -> Vec<Value> {
    let mt = media_type.to_string();
    let code_s = code.to_string();
    let rows: Vec<Option<String>> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select payload from douban_chart
                  where kind = ?1 and code = ?2
                  order by rank asc limit ?3",
            )?;
            let mut mapped = stmt.query_map(rusqlite::params![mt, code_s, count], |r| {
                r.get::<_, Option<String>>("payload")
            })?;
            let mut all = Vec::new();
            for r in mapped.by_ref() {
                all.push(r?);
            }
            Ok(all)
        })
        .await
        .unwrap_or_default();
    let mut items = Vec::new();
    for raw in rows.into_iter().flatten() {
        if let Ok(v) = serde_json::from_str::<Value>(&raw)
            && is_js_truthy(&v)
            && let Some(card) = media_card_of(&v)
        {
            items.push(card);
        }
    }
    items
}

pub async fn douban_catalog(
    state: &Arc<KernelState>,
    cfg: &TmdbConfig,
    kind: &str,
    code: &str,
    count: f64,
    fast: bool,
    cookie: Option<&str>,
) -> DoubanCatalogResult {
    let media_type = if kind == "tv" { "tv" } else { "movie" };
    let tag = douban_tag_of(media_type, code);
    if tag.is_empty() {
        return DoubanCatalogResult {
            items: Vec::new(),
            degraded: true,
            reason: format!("该榜单不支持 {media_type}"),
            tag: String::new(),
            cached: 0,
        };
    }
    let count_raw = if count.is_finite() && count != 0.0 {
        count
    } else {
        20.0
    };
    let count = count_raw.clamp(1.0, 40.0) as i64;
    if fast {
        let items = read_chart_rows(state, media_type, code, count).await;
        let cached = items.len() as i64;
        return DoubanCatalogResult {
            items,
            degraded: false,
            reason: String::new(),
            tag,
            cached,
        };
    }
    let chart = fetch_douban_chart(&tag, cookie);
    if chart.is_empty() {
        return DoubanCatalogResult {
            items: Vec::new(),
            degraded: true,
            reason: "豆瓣榜单为空（Cookie 可能失效）".to_string(),
            tag,
            cached: 0,
        };
    }
    let top: Vec<DoubanItem> = chart.into_iter().take(count as usize).collect();
    let mut cards: Vec<Value> = Vec::new();
    for item in &top {
        let card = resolve_tmdb_card(cfg, media_type, item);
        let mut merged = match card {
            Some(c) => c,
            None => {
                let year_val = match &item.year {
                    Some(y) => {
                        let n = y.chars().take(4).collect::<String>().parse::<f64>();
                        match n {
                            Ok(n) if n.is_finite() => json!(n as i64),
                            _ => Value::Null,
                        }
                    }
                    None => Value::Null,
                };
                json!({
                    "id": 0,
                    "mediaType": media_type,
                    "title": item.title,
                    "originalTitle": item.title,
                    "overview": "",
                    "posterPath": Value::Null,
                    "backdropPath": Value::Null,
                    "year": year_val,
                    "rating": Value::Null,
                })
            }
        };
        if let Some(obj) = merged.as_object_mut() {
            let mt = str_or_empty(obj.get("title"));
            let final_title = if mt.is_empty() {
                item.title.clone()
            } else {
                mt
            };
            obj.insert("title".into(), Value::String(final_title));
            obj.insert("posterUrl".into(), opt_str_json(&item.cover_url));
            obj.insert("ratingDouban".into(), opt_num_json(item.rating));
            obj.insert("doubanId".into(), Value::String(item.id.clone()));
            obj.insert("doubanUrl".into(), opt_str_json(&item.url));
        }
        cards.push(merged);
    }
    let stamp = now_secs();
    for (i, card) in cards.iter().enumerate() {
        let douban_id = str_or_empty(card.get("doubanId"));
        if douban_id.is_empty() {
            continue;
        }
        let title = str_or_empty(card.get("title"));
        let rating = opt_num(card.get("ratingDouban"));
        let payload = serde_json::to_string(card).unwrap_or_else(|_| "null".to_string());
        let kind_s = media_type.to_string();
        let code_s = code.to_string();
        let rank = (i + 1) as i64;
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "insert into douban_chart (kind, code, douban_id, rank, title, rating, payload, updated_at)
                     values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                     on conflict(kind, code, douban_id) do update set
                       rank = excluded.rank, title = excluded.title, rating = excluded.rating,
                       payload = excluded.payload, updated_at = excluded.updated_at",
                    rusqlite::params![kind_s, code_s, douban_id, rank, title, rating, payload, stamp],
                )?;
                Ok(())
            })
            .await;
    }
    let _ = ENRICH_CONCURRENCY;
    DoubanCatalogResult {
        items: cards,
        degraded: false,
        reason: String::new(),
        tag,
        cached: 0,
    }
}

// ---------------------------------------------------------------------------
// 豆瓣连通性自检
// ---------------------------------------------------------------------------

fn check_cookie(cookie: &str) -> (bool, String, String) {
    if cookie.trim().is_empty() {
        return (false, String::new(), "no-cookie".to_string());
    }
    let agent = build_agent(Duration::from_secs(8));
    let res = agent
        .get("https://m.douban.com/rexxar/api/v2/user/me")
        .set("user-agent", UA)
        .set("referer", "https://m.douban.com/")
        .set("cookie", cookie)
        .call();
    match res {
        Ok(resp) => {
            let status = resp.status();
            if !(200..300).contains(&status) {
                return (false, String::new(), status.to_string());
            }
            let json: Option<Value> = resp
                .into_string()
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok());
            let mut name = String::new();
            if let Some(j) = &json {
                name = str_or_empty(j.get("name"));
                if name.is_empty() {
                    name = j
                        .get("user")
                        .and_then(|u| u.get("name"))
                        .map(|v| str_or_empty(Some(v)))
                        .unwrap_or_default();
                }
            }
            if name.is_empty() {
                (false, String::new(), "200-guest".to_string())
            } else {
                (true, name, "200".to_string())
            }
        }
        Err(ureq::Error::Status(status, _)) => (false, String::new(), status.to_string()),
        Err(e) => {
            let msg = e.to_string().to_lowercase();
            let code = if msg.contains("timed out") || msg.contains("timeout") {
                "timeout"
            } else {
                "network"
            };
            (false, String::new(), code.to_string())
        }
    }
}

pub async fn douban_test(cfg: &TmdbConfig, cookie: &str) -> Value {
    let cfg_c = cfg.clone();
    let cookie_c = cookie.to_string();
    tokio::task::spawn_blocking(move || douban_test_sync(&cfg_c, &cookie_c))
        .await
        .unwrap_or(Value::Null)
}

fn douban_test_sync(cfg: &TmdbConfig, cookie: &str) -> Value {
    let started = std::time::Instant::now();
    let chart = fetch_douban_chart(
        "热门",
        if cookie.is_empty() {
            None
        } else {
            Some(cookie)
        },
    );
    let site_code = if chart.is_empty() { "empty" } else { "200" };
    let site_ms = started.elapsed().as_millis() as i64;

    let ck_started = std::time::Instant::now();
    let (valid, user, code) = check_cookie(cookie);
    let ck_ms = ck_started.elapsed().as_millis() as i64;

    let probe: Vec<&DoubanItem> = chart.iter().take(5).collect();
    let mut matched = 0i64;
    for item in &probe {
        if let Some(card) = resolve_tmdb_card(cfg, "movie", item) {
            let id_n = js_number(card.get("id"));
            if id_n > 0.0 {
                matched += 1;
            }
        }
    }
    let total = probe.len() as i64;
    let match_rate = if total == 0 {
        0
    } else {
        ((matched as f64 / total as f64) * 100.0).round() as i64
    };
    let sample = match chart.first() {
        Some(first) => json!({"title": first.title, "rating": opt_num_json(first.rating)}),
        None => Value::Null,
    };
    json!({
        "site": {"ok": site_code == "200", "elapsed_ms": site_ms, "code": site_code},
        "cookie": {
            "provided": !cookie.trim().is_empty(),
            "valid": valid,
            "user": user,
            "elapsed_ms": ck_ms,
            "code": code,
        },
        "tmdb_match": {"total": total, "matched": matched, "match_rate": match_rate},
        "sample": sample,
    })
}

/// 缓存占用统计：豆瓣评分条数 + 榜单条数
pub async fn douban_cache_stats(state: &Arc<KernelState>) -> (i64, i64) {
    let res = state
        .db
        .read(|conn| {
            let a: i64 = conn
                .query_row("select count(*) as n from douban_ratings", [], |r| r.get(0))
                .unwrap_or(0);
            let b: i64 = conn
                .query_row("select count(*) as n from douban_chart", [], |r| r.get(0))
                .unwrap_or(0);
            Ok((a, b))
        })
        .await;
    res.unwrap_or((0, 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tmdb_config_defaults_and_trim() {
        let c = normalize_config(None);
        assert_eq!(c.base_url, "https://api.themoviedb.org/3");
        assert_eq!(c.language, "zh-CN");
        assert_eq!(c.image_base, "https://image.tmdb.org/t/p");
        assert!(!is_configured(&c));
        let c = normalize_config(Some(&json!({
            "apiKey": "  key  ",
            "baseUrl": " http://x/tmdb/// ",
            "language": "   ",
            "imageBase": " http://x/img/ ",
            "proxy": "  "
        })));
        assert_eq!(c.api_key, "key");
        assert_eq!(c.base_url, "http://x/tmdb");
        assert_eq!(c.language, "zh-CN");
        assert_eq!(c.image_base, "http://x/img");
        assert!(c.proxy.is_none());
        assert!(is_configured(&c));
    }

    #[test]
    fn uri_component_and_image_url() {
        assert_eq!(
            encode_uri_component("/poster/a b.jpg?x=1&y=2"),
            "%2Fposter%2Fa%20b.jpg%3Fx%3D1%26y%3D2"
        );
        let c = normalize_config(None);
        assert_eq!(
            image_url(&c, "abc.jpg", "w500"),
            "https://image.tmdb.org/t/p/w500/abc.jpg"
        );
        assert_eq!(
            image_url(&c, "/abc.jpg", "nope"),
            "https://image.tmdb.org/t/p/w342/abc.jpg"
        );
    }

    #[test]
    fn douban_parse_and_pick() {
        let chart = parse_chart(&json!({
            "subjects": [
                {"id": 1, "title": " A 片 ", "rate": "8.5", "cover": "http://c", "url": ""},
                {"id": "", "title": "skip"},
                {"id": 2, "title": "Zero", "rate": ""}
            ]
        }));
        assert_eq!(chart.len(), 2);
        assert_eq!(chart[0].id, "1");
        assert_eq!(chart[0].title, "A 片");
        assert_eq!(chart[0].rating, Some(8.5));
        assert_eq!(
            chart[0].url.as_deref(),
            Some("https://movie.douban.com/subject/1/")
        );
        assert_eq!(chart[1].rating, None);

        let list = json!([
            {"id": 7, "title": "Other", "year": "2020"},
            {"id": 8, "title": "Movie Name", "year": "2021"},
            {"id": 9, "title": "Movie Name 2", "year": "2022"}
        ]);
        let hit = pick_exact_subject(&list, "movie name", Some("2021")).unwrap();
        assert_eq!(hit.0, "8");
        assert_eq!(hit.2.as_deref(), Some("2021"));
        assert!(pick_exact_subject(&list, "nothing", None).is_none());
        assert_eq!(parse_rating(&json!({"rating": {"value": 9}})), Some(9.0));
        assert_eq!(parse_rating(&json!({"rating": {"value": 0}})), None);
    }

    #[test]
    fn tmdb_pick_scoring_and_card() {
        let list = vec![
            json!({"id": 1, "title": "Other", "vote_average": 6}),
            json!({"id": 2, "title": "Movie: Name!", "vote_average": 8.5, "release_date": "2020-01-02"}),
        ];
        let hit = pick_tmdb_result(&list, "movie name").unwrap();
        assert_eq!(hit["id"], 2);
        let card = to_card(hit, "movie");
        assert_eq!(card["id"], 2);
        assert_eq!(card["title"], "Movie: Name!");
        assert_eq!(card["year"], 2020);
        assert_eq!(card["rating"], 8.5);
        let card = to_card(
            &json!({"id": 3, "name": "TV", "first_air_date": "bad", "vote_average": null}),
            "tv",
        );
        assert_eq!(card["mediaType"], "tv");
        assert_eq!(card["title"], "TV");
        assert_eq!(card["year"], Value::Null);
        assert_eq!(card["rating"], 0);
    }

    #[test]
    fn douban_tag_table() {
        assert_eq!(douban_tag_of("movie", "hot"), "movie_hot_gaia");
        assert_eq!(douban_tag_of("tv", "hot"), "tv_hot");
        assert_eq!(douban_tag_of("movie", "weekly_global"), "");
        assert_eq!(douban_tag_of("tv", "showing"), "");
        assert_eq!(douban_tag_of("movie", "unknown"), "");
    }
}

//! Last.fm 公开数据源（歌手热门曲目 / 专辑热度）+ 账号绑定 + Scrobble。
//! 迁移自 `src/modules/music/lastfm.ts`。
//!
//! - 出站统一走 `net`（读系统代理配置，见 `crate::system::active_proxy`）
//! - 按方法落库缓存：歌手热门 7 天 / 专辑与歌手热度 24h / 未命中负缓存 10 分钟
//! - 归一化匹配用 `fold_han`（简繁折叠）

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use colanas_core::json_util::{js_number, js_string};
use colanas_http::state::KernelState;
use rusqlite::params;
use serde_json::{Value, json};

use super::md5::md5_hex;
use super::net::{self, form_encode};
use super::search::fold_han;

const API_ROOT: &str = "https://ws.audioscrobbler.com/2.0/";

fn api_root() -> String {
    net::env_base("COLANAS_MUSIC_LASTFM_API_ROOT", API_ROOT)
}
const UA: &str = "ColaNasOs/1.0 (personal NAS music metadata)";
const TIMEOUT_MS: u64 = 8000;

pub const TTL_ARTIST_TOP: i64 = 7 * 24 * 3600;
pub const TTL_ALBUM_INFO: i64 = 24 * 3600;
const TTL_CROWD_MISS: i64 = 10 * 60;

pub const SETTING_LASTFM_KEY: &str = "lastfm.api_key";
pub const SETTING_LASTFM_SECRET: &str = "lastfm.secret";

static CROWD_IN_FLIGHT: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn jsnum(f: f64) -> Value {
    if f.is_finite() && f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 {
        json!(f as i64)
    } else if f.is_finite() {
        json!(f)
    } else {
        Value::Null
    }
}

/// JS `Number(v ?? 0) || 0`
fn num_or_zero(v: Option<&Value>) -> f64 {
    match v {
        None | Some(Value::Null) => 0.0,
        Some(v) => {
            let n = js_number(Some(v));
            if n.is_finite() { n } else { 0.0 }
        }
    }
}

fn js_str_trim(v: Option<&Value>) -> String {
    js_string(v).trim().to_string()
}

// ---------------------------------------------------------------- 配置读写

pub async fn read_music_setting(state: &KernelState, key: &str) -> String {
    let key = key.to_string();
    let v = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare("select value from music_settings where key = ?1")?;
            let mut rows = stmt.query(params![key])?;
            match rows.next()? {
                Some(r) => Ok(crate::video::util::opt_str(r, "value")?.unwrap_or_default()),
                None => Ok(String::new()),
            }
        })
        .await
        .unwrap_or_default();
    v.trim().to_string()
}

pub async fn write_music_setting(state: &KernelState, key: &str, value: &str) -> bool {
    let key = key.to_string();
    let value = value.to_string();
    let now = now_secs();
    state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into music_settings (key, value, updated_at) values (?1, ?2, ?3) \
                 on conflict(key) do update set value = excluded.value, updated_at = excluded.updated_at",
                params![key, value, now],
            )?;
            Ok(())
        })
        .await
        .is_ok()
}

pub async fn lastfm_api_key(state: &KernelState) -> String {
    let from_db = read_music_setting(state, SETTING_LASTFM_KEY).await;
    if !from_db.is_empty() {
        return from_db;
    }
    std::env::var("LASTFM_API_KEY")
        .unwrap_or_default()
        .trim()
        .to_string()
}

pub async fn lastfm_creds(state: &KernelState) -> (String, String) {
    let api_key = {
        let v = read_music_setting(state, SETTING_LASTFM_KEY).await;
        if !v.is_empty() {
            v
        } else {
            std::env::var("LASTFM_API_KEY")
                .unwrap_or_default()
                .trim()
                .to_string()
        }
    };
    let secret = {
        let v = read_music_setting(state, SETTING_LASTFM_SECRET).await;
        if !v.is_empty() {
            v
        } else {
            std::env::var("LASTFM_API_SECRET")
                .unwrap_or_default()
                .trim()
                .to_string()
        }
    };
    (api_key, secret)
}

// ---------------------------------------------------------------- 缓存

async fn read_cache(state: &KernelState, key: &str, ttl: i64) -> Option<Value> {
    let key = key.to_string();
    let row = state
        .db
        .read(move |conn| {
            let mut stmt =
                conn.prepare("select payload, fetched_at from music_lastfm_cache where key = ?1")?;
            let mut rows = stmt.query(params![key])?;
            match rows.next()? {
                Some(r) => Ok(Some((
                    crate::video::util::opt_str(r, "payload")?.unwrap_or_default(),
                    crate::video::util::opt_i64(r, "fetched_at")?.unwrap_or(0),
                ))),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    let (payload, fetched_at) = row?;
    if now_secs() - fetched_at > ttl {
        return None;
    }
    serde_json::from_str::<Value>(&payload).ok()
}

async fn write_cache(state: &KernelState, key: &str, payload: &Value) {
    let key = key.to_string();
    let payload = payload.to_string();
    let now = now_secs();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into music_lastfm_cache (key, payload, fetched_at) values (?1, ?2, ?3) \
                 on conflict(key) do update set payload = excluded.payload, fetched_at = excluded.fetched_at",
                params![key, payload, now],
            )?;
            Ok(())
        })
        .await;
}

pub async fn clear_lastfm_cache(state: &KernelState) -> i64 {
    state
        .db
        .write(move |tx| {
            let n = tx.execute("delete from music_lastfm_cache", [])?;
            Ok(n as i64)
        })
        .await
        .unwrap_or(0)
}

// ---------------------------------------------------------------- 请求

#[derive(Debug, Clone)]
struct ApiResult {
    ok: bool,
    data: Value,
    _status: u16,
    error: Option<String>,
}

fn api_error_of(data: &Value) -> Option<String> {
    let err = data.get("error").filter(|v| !v.is_null())?;
    match data.get("message") {
        Some(m) if !m.is_null() => Some(js_string(Some(m))),
        _ => Some(format!("lastfm error {}", js_string(Some(err)))),
    }
}

async fn call_api(
    api_key: &str,
    method: &str,
    params: Vec<(String, String)>,
    timeout_ms: u64,
) -> ApiResult {
    let mut pairs: Vec<(String, String)> = vec![
        ("method".to_string(), method.to_string()),
        ("api_key".to_string(), api_key.to_string()),
        ("format".to_string(), "json".to_string()),
    ];
    pairs.extend(params);
    let url = format!("{}?{}", api_root(), form_encode(&pairs));
    let headers = vec![
        ("user-agent".to_string(), UA.to_string()),
        ("accept".to_string(), "application/json".to_string()),
    ];
    match net::get_text(url, headers, timeout_ms).await {
        Err(e) => ApiResult {
            ok: false,
            data: Value::Null,
            _status: 0,
            error: Some(e),
        },
        Ok(resp) => {
            if !resp.ok() {
                return ApiResult {
                    ok: false,
                    data: Value::Null,
                    _status: resp.status,
                    error: None,
                };
            }
            let Ok(data) = serde_json::from_str::<Value>(&resp.body) else {
                return ApiResult {
                    ok: false,
                    data: Value::Null,
                    _status: 0,
                    error: Some("network".to_string()),
                };
            };
            if let Some(err) = api_error_of(&data) {
                return ApiResult {
                    ok: false,
                    data: Value::Null,
                    _status: resp.status,
                    error: Some(err),
                };
            }
            ApiResult {
                ok: true,
                data,
                _status: resp.status,
                error: None,
            }
        }
    }
}

// ---------------------------------------------------------------- 匹配

/// 去括号内容：`[([【（][^)】）]*[)】）]` → 空格
fn strip_bracket_groups(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if (c == '(' || c == '[' || c == '【' || c == '（')
            && let Some(rel) = chars[i + 1..]
                .iter()
                .position(|x| *x == ')' || *x == '】' || *x == '）')
        {
            out.push(' ');
            i = i + 1 + rel + 1;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

const DASH_KEYWORDS: &[&str] = &[
    "remastered",
    "remaster",
    "instrumental",
    "acoustic",
    "version",
    "stereo",
    "remix",
    "live",
    "demo",
    "edit",
    "mono",
];

fn ends_with_dash_keyword(rest: &str) -> bool {
    for kw in DASH_KEYWORDS {
        if rest.len() < kw.len() {
            continue;
        }
        let head = &rest[..kw.len()];
        if !head.eq_ignore_ascii_case(kw) {
            continue;
        }
        let next = rest[kw.len()..].chars().next();
        let boundary = match next {
            None => true,
            Some(c) => !(c.is_ascii_alphanumeric() || c == '_'),
        };
        if boundary {
            return true;
        }
    }
    false
}

/// 去掉 `- Live` / `- Remastered 2011` 这类尾巴（`\s*-\s*(kw)\b.*$`，i + s flag）
fn strip_dash_suffix(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut cut: Option<usize> = None; // char index
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '-' {
            let mut start = i;
            while start > 0 && chars[start - 1].is_whitespace() {
                start -= 1;
            }
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            let rest: String = chars[j..].iter().collect();
            if ends_with_dash_keyword(&rest) {
                cut = Some(start);
                break;
            }
        }
        i += 1;
    }
    match cut {
        Some(idx) => chars[..idx].iter().collect(),
        None => s.to_string(),
    }
}

/// `lastfm.ts#normTrackName`
pub fn norm_track_name(raw: &str) -> String {
    let s = strip_bracket_groups(raw);
    let s = strip_dash_suffix(&s);
    let folded = fold_han(&s.to_lowercase());
    folded
        .chars()
        .filter(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || ('\u{4e00}'..='\u{9fff}').contains(c)
        })
        .collect()
}

#[derive(Debug, Clone, Default)]
pub struct LastfmTopTrack {
    pub name: String,
    pub playcount: f64,
    pub listeners: f64,
    pub rank: f64,
}

impl LastfmTopTrack {
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "playcount": jsnum(self.playcount),
            "listeners": jsnum(self.listeners),
            "rank": jsnum(self.rank),
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct ArtistTopResult {
    pub configured: bool,
    pub cached: bool,
    pub error: Option<String>,
    pub items: Vec<LastfmTopTrack>,
}

impl ArtistTopResult {
    pub fn to_json(&self) -> Value {
        let mut m = serde_json::Map::new();
        m.insert("configured".into(), json!(self.configured));
        m.insert("cached".into(), json!(self.cached));
        if let Some(e) = &self.error {
            m.insert("error".into(), json!(e));
        }
        m.insert(
            "items".into(),
            Value::Array(self.items.iter().map(|t| t.to_json()).collect()),
        );
        Value::Object(m)
    }
}

fn rows_of(raw: Option<&Value>) -> Vec<&Value> {
    match raw {
        Some(Value::Array(a)) => a.iter().collect(),
        Some(v) if !v.is_null() => vec![v],
        _ => Vec::new(),
    }
}

/// `lastfm.ts#parseTopTracks`
pub fn parse_top_tracks(data: &Value) -> Vec<LastfmTopTrack> {
    let raw = data.get("toptracks").and_then(|t| t.get("track"));
    let mut out: Vec<LastfmTopTrack> = Vec::new();
    for item in rows_of(raw) {
        let name = js_str_trim(item.get("name"));
        if name.is_empty() {
            continue;
        }
        let idx = out.len() as f64;
        let attr = item.get("@attr");
        let rank_default = idx + 1.0;
        let rank_raw = attr.and_then(|a| a.get("rank")).filter(|v| !v.is_null());
        let rank = match rank_raw {
            Some(v) => {
                let n = js_number(Some(v));
                if n.is_finite() && n != 0.0 {
                    n
                } else {
                    rank_default
                }
            }
            None => rank_default,
        };
        out.push(LastfmTopTrack {
            name,
            playcount: num_or_zero(item.get("playcount")),
            listeners: num_or_zero(item.get("listeners")),
            rank,
        });
    }
    out
}

/// `lastfm.ts#artistTopTracks`
pub async fn artist_top_tracks(state: &KernelState, artist: &str, limit: i64) -> ArtistTopResult {
    let name = artist.trim().to_string();
    let api_key = lastfm_api_key(state).await;
    if api_key.is_empty() {
        return ArtistTopResult::default();
    }
    if name.is_empty() {
        return ArtistTopResult {
            configured: true,
            ..Default::default()
        };
    }
    let cache_key = format!("artist.toptracks:{}:{}", name.to_lowercase(), limit);
    if let Some(hit) = read_cache(state, &cache_key, TTL_ARTIST_TOP).await {
        let items = parse_top_tracks(&hit);
        if !items.is_empty() {
            return ArtistTopResult {
                configured: true,
                cached: true,
                error: None,
                items,
            };
        }
    }
    let lim = limit.clamp(1, 1000);
    let res = call_api(
        &api_key,
        "artist.gettoptracks",
        vec![
            ("artist".to_string(), name),
            ("limit".to_string(), lim.to_string()),
        ],
        TIMEOUT_MS,
    )
    .await;
    if !res.ok {
        return ArtistTopResult {
            configured: true,
            cached: false,
            error: res.error,
            items: Vec::new(),
        };
    }
    write_cache(state, &cache_key, &res.data).await;
    ArtistTopResult {
        configured: true,
        cached: false,
        error: None,
        items: parse_top_tracks(&res.data),
    }
}

#[derive(Debug, Clone, Default)]
pub struct AlbumCrowd {
    pub configured: bool,
    pub cached: bool,
    pub playcount: f64,
    pub listeners: f64,
    pub url: String,
    pub summary: String,
    pub image: String,
    pub tags: Vec<String>,
}

impl AlbumCrowd {
    pub fn to_json(&self) -> Value {
        json!({
            "configured": self.configured,
            "cached": self.cached,
            "playcount": jsnum(self.playcount),
            "listeners": jsnum(self.listeners),
            "url": self.url,
            "summary": self.summary,
            "image": self.image,
            "tags": self.tags,
        })
    }
}

fn strip_html_summary(raw: &str) -> String {
    // 去掉尾部 `\s*<a href="https://www.last.fm...` 到末尾
    let mut s = raw;
    if let Some(pos) = raw.find("<a href=\"https://www.last.fm") {
        let bytes = raw.as_bytes();
        let mut cut = pos;
        while cut > 0 && (bytes[cut - 1] as char).is_whitespace() {
            cut -= 1;
        }
        s = &raw[..cut];
    }
    // 去 `<[^>]+>`
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '<'
            && let Some(rel) = chars[i + 1..].iter().position(|c| *c == '>')
            && rel >= 1
        {
            i = i + 1 + rel + 1;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out.trim().to_string()
}

fn largest_image(obj: &Value) -> String {
    let images = match obj.get("image") {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    for img in images.iter().rev() {
        let t = js_string(img.get("#text")).trim().to_string();
        if !t.is_empty() {
            return t;
        }
    }
    String::new()
}

fn tags_of(obj: &Value) -> Vec<String> {
    let raw = obj.get("tags").and_then(|t| t.get("tag"));
    let mut out: Vec<String> = Vec::new();
    for t in rows_of(raw) {
        let name = js_str_trim(t.get("name"));
        if !name.is_empty() && out.len() < 6 {
            out.push(name);
        }
    }
    out
}

fn parse_album_crowd(data: &Value, cached: bool) -> AlbumCrowd {
    let Some(album) = data.get("album").filter(|a| !a.is_null()) else {
        return AlbumCrowd {
            configured: true,
            cached,
            ..Default::default()
        };
    };
    let summary = match album.get("wiki").and_then(|w| w.get("summary")) {
        Some(v) if !v.is_null() => strip_html_summary(&js_string(Some(v))),
        _ => String::new(),
    };
    AlbumCrowd {
        configured: true,
        cached,
        playcount: num_or_zero(album.get("playcount")),
        listeners: num_or_zero(album.get("listeners")),
        url: js_string(album.get("url")),
        summary,
        image: largest_image(album),
        tags: tags_of(album),
    }
}

fn parse_artist_crowd(data: &Value, cached: bool) -> AlbumCrowd {
    let Some(artist) = data.get("artist").filter(|a| !a.is_null()) else {
        return AlbumCrowd {
            configured: true,
            cached,
            ..Default::default()
        };
    };
    let stats = artist.get("stats");
    let summary = match artist.get("bio").and_then(|b| b.get("summary")) {
        Some(v) if !v.is_null() => strip_html_summary(&js_string(Some(v))),
        _ => String::new(),
    };
    AlbumCrowd {
        configured: true,
        cached,
        playcount: num_or_zero(stats.and_then(|s| s.get("playcount"))),
        listeners: num_or_zero(stats.and_then(|s| s.get("listeners"))),
        url: js_string(artist.get("url")),
        summary,
        image: largest_image(artist),
        tags: tags_of(artist),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum CrowdKind {
    Album,
    Artist,
}

fn parse_crowd(kind: CrowdKind, data: &Value, cached: bool) -> AlbumCrowd {
    match kind {
        CrowdKind::Album => parse_album_crowd(data, cached),
        CrowdKind::Artist => parse_artist_crowd(data, cached),
    }
}

async fn crowd_lookup(
    state: &Arc<KernelState>,
    api_key: &str,
    cache_key: &str,
    method: &str,
    params: Vec<(String, String)>,
    kind: CrowdKind,
    empty: AlbumCrowd,
) -> AlbumCrowd {
    if let Some(cached) = read_cache(state, cache_key, TTL_ALBUM_INFO).await {
        return parse_crowd(kind, &cached, true);
    }
    let miss_key = format!("miss:{cache_key}");
    if read_cache(state, &miss_key, TTL_CROWD_MISS).await.is_some() {
        return AlbumCrowd {
            configured: true,
            cached: true,
            ..empty
        };
    }
    let should_spawn = {
        let mut g = CROWD_IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
        g.insert(cache_key.to_string())
    };
    if should_spawn {
        let st = Arc::clone(state);
        let key = cache_key.to_string();
        let miss = miss_key.clone();
        let method = method.to_string();
        let api_key = api_key.to_string();
        tokio::spawn(async move {
            let res = call_api(&api_key, &method, params, TIMEOUT_MS).await;
            if res.ok {
                write_cache(&st, &key, &res.data).await;
            } else {
                write_cache(&st, &miss, &json!({"__miss": true})).await;
            }
            let mut g = CROWD_IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
            g.remove(&key);
        });
    }
    AlbumCrowd {
        configured: true,
        cached: false,
        ..empty
    }
}

/// `lastfm.ts#albumCrowd`
pub async fn album_crowd(state: &Arc<KernelState>, artist: &str, album: &str) -> AlbumCrowd {
    let empty = AlbumCrowd::default();
    let api_key = lastfm_api_key(state).await;
    if api_key.is_empty() {
        return empty;
    }
    let a = artist.trim().to_string();
    let b = album.trim().to_string();
    if b.is_empty() {
        return empty;
    }
    let cache_key = format!("album.info:{}:{}", a.to_lowercase(), b.to_lowercase());
    crowd_lookup(
        state,
        &api_key,
        &cache_key,
        "album.getinfo",
        vec![("artist".to_string(), a), ("album".to_string(), b)],
        CrowdKind::Album,
        empty,
    )
    .await
}

/// `lastfm.ts#artistCrowd`
pub async fn artist_crowd(state: &Arc<KernelState>, artist: &str) -> AlbumCrowd {
    let empty = AlbumCrowd::default();
    let name = artist.trim().to_string();
    let api_key = lastfm_api_key(state).await;
    if api_key.is_empty() {
        return empty;
    }
    if name.is_empty() {
        return AlbumCrowd {
            configured: true,
            ..empty
        };
    }
    let cache_key = format!("artist.info:{}", name.to_lowercase());
    crowd_lookup(
        state,
        &api_key,
        &cache_key,
        "artist.getinfo",
        vec![("artist".to_string(), name)],
        CrowdKind::Artist,
        empty,
    )
    .await
}

/// `lastfm.ts#rankMap`：归一化曲名 → 排名最靠前的条目
pub fn rank_map(top: &[LastfmTopTrack]) -> HashMap<String, LastfmTopTrack> {
    let mut out: HashMap<String, LastfmTopTrack> = HashMap::new();
    for t in top {
        let key = norm_track_name(&t.name);
        if key.is_empty() {
            continue;
        }
        match out.get(&key) {
            Some(prev) if prev.rank <= t.rank => {}
            _ => {
                out.insert(key, t.clone());
            }
        }
    }
    out
}

// ---------------------------------------------------------------- 账号绑定 + Scrobble

/// `lastfm.ts#lastfmSig`：除 format/api_sig/callback 外按 key 升序拼 `key+value` + secret → md5
pub fn lastfm_sig(params: &[(String, String)], secret: &str) -> String {
    let mut keys: Vec<&(String, String)> = params
        .iter()
        .filter(|(k, _)| k != "format" && k != "api_sig" && k != "callback")
        .collect();
    keys.sort_by(|a, b| a.0.cmp(&b.0));
    let mut raw = String::new();
    for (k, v) in keys {
        raw.push_str(k);
        raw.push_str(v);
    }
    raw.push_str(secret);
    md5_hex(raw.as_bytes())
}

async fn call_api_signed(
    api_key: &str,
    secret: &str,
    method: &str,
    params: Vec<(String, String)>,
) -> ApiResult {
    let mut all: Vec<(String, String)> = vec![
        ("method".to_string(), method.to_string()),
        ("api_key".to_string(), api_key.to_string()),
    ];
    all.extend(params);
    let sig = lastfm_sig(&all, secret);
    let mut form = all;
    form.push(("api_sig".to_string(), sig));
    form.push(("format".to_string(), "json".to_string()));
    let body = form_encode(&form);
    let headers = vec![
        ("user-agent".to_string(), UA.to_string()),
        (
            "content-type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        ),
        ("accept".to_string(), "application/json".to_string()),
    ];
    match net::post_form(api_root(), body, headers, TIMEOUT_MS).await {
        Err(_) => ApiResult {
            ok: false,
            data: Value::Null,
            _status: 0,
            error: Some("network".to_string()),
        },
        Ok(resp) => {
            let data = serde_json::from_str::<Value>(&resp.body).unwrap_or(Value::Null);
            if let Some(err) = api_error_of(&data) {
                return ApiResult {
                    ok: false,
                    data: Value::Null,
                    _status: resp.status,
                    error: Some(err),
                };
            }
            if !resp.ok() {
                return ApiResult {
                    ok: false,
                    data: Value::Null,
                    _status: resp.status,
                    error: Some(format!("HTTP {}", resp.status)),
                };
            }
            ApiResult {
                ok: true,
                data,
                _status: resp.status,
                error: None,
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct AuthStartResult {
    pub ok: bool,
    pub token: Option<String>,
    pub url: Option<String>,
    pub error: Option<String>,
}

pub async fn lastfm_auth_start(state: &KernelState) -> AuthStartResult {
    let (api_key, secret) = lastfm_creds(state).await;
    if api_key.is_empty() || secret.is_empty() {
        return AuthStartResult {
            ok: false,
            error: Some("missing_credentials".to_string()),
            ..Default::default()
        };
    }
    let res = call_api_signed(&api_key, &secret, "auth.getToken", Vec::new()).await;
    if !res.ok {
        return AuthStartResult {
            ok: false,
            error: Some(
                res.error
                    .unwrap_or_else(|| "auth.getToken failed".to_string()),
            ),
            ..Default::default()
        };
    }
    let token = js_str_trim(res.data.get("token"));
    if token.is_empty() {
        return AuthStartResult {
            ok: false,
            error: Some("empty token".to_string()),
            ..Default::default()
        };
    }
    let url = format!(
        "https://www.last.fm/api/auth/?api_key={}&token={}",
        net::encode_uri_component(&api_key),
        net::encode_uri_component(&token)
    );
    AuthStartResult {
        ok: true,
        token: Some(token),
        url: Some(url),
        error: None,
    }
}

#[derive(Debug, Clone, Default)]
pub struct AuthSessionResult {
    pub ok: bool,
    pub session_key: Option<String>,
    pub user_name: Option<String>,
    pub error: Option<String>,
}

pub async fn lastfm_auth_session(state: &KernelState, token: &str) -> AuthSessionResult {
    let (api_key, secret) = lastfm_creds(state).await;
    if api_key.is_empty() || secret.is_empty() {
        return AuthSessionResult {
            ok: false,
            error: Some("missing_credentials".to_string()),
            ..Default::default()
        };
    }
    let res = call_api_signed(
        &api_key,
        &secret,
        "auth.getSession",
        vec![("token".to_string(), token.to_string())],
    )
    .await;
    if !res.ok {
        return AuthSessionResult {
            ok: false,
            error: Some(
                res.error
                    .unwrap_or_else(|| "auth.getSession failed".to_string()),
            ),
            ..Default::default()
        };
    }
    let session = res.data.get("session");
    let session_key = js_str_trim(session.and_then(|s| s.get("key")));
    if session_key.is_empty() {
        return AuthSessionResult {
            ok: false,
            error: Some("empty session".to_string()),
            ..Default::default()
        };
    }
    let user_name = js_string(session.and_then(|s| s.get("name")));
    AuthSessionResult {
        ok: true,
        session_key: Some(session_key),
        user_name: Some(user_name),
        error: None,
    }
}

#[derive(Debug, Clone, Default)]
pub struct LastfmAccount {
    pub owner_id: String,
    pub session_key: String,
    pub user_name: String,
}

pub async fn lastfm_account_of(state: &KernelState, owner_id: &str) -> Option<LastfmAccount> {
    let owner = owner_id.to_string();
    let row = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select owner_id, session_key, username from music_lastfm_accounts where owner_id = ?1",
            )?;
            let mut rows = stmt.query(params![owner])?;
            match rows.next()? {
                Some(r) => Ok(Some((
                    crate::video::util::opt_str(r, "owner_id")?.unwrap_or_default(),
                    crate::video::util::opt_str(r, "session_key")?.unwrap_or_default(),
                    crate::video::util::opt_str(r, "username")?.unwrap_or_default(),
                ))),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten()?;
    let (owner_id, session_key, username) = row;
    if session_key.trim().is_empty() {
        return None;
    }
    Some(LastfmAccount {
        owner_id,
        session_key,
        user_name: username,
    })
}

pub async fn save_lastfm_account(
    state: &KernelState,
    owner_id: &str,
    session_key: &str,
    user_name: &str,
) -> bool {
    let owner = owner_id.to_string();
    let sk = session_key.to_string();
    let un = user_name.to_string();
    let now = now_secs();
    state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into music_lastfm_accounts (owner_id, session_key, username, updated_at) \
                 values (?1, ?2, ?3, ?4) \
                 on conflict(owner_id) do update set session_key = excluded.session_key, \
                   username = excluded.username, updated_at = excluded.updated_at",
                params![owner, sk, un, now],
            )?;
            Ok(())
        })
        .await
        .is_ok()
}

pub async fn unlink_lastfm_account(state: &KernelState, owner_id: &str) -> bool {
    let owner = owner_id.to_string();
    state
        .db
        .write(move |tx| {
            tx.execute(
                "delete from music_lastfm_accounts where owner_id = ?1",
                params![owner],
            )?;
            Ok(())
        })
        .await
        .is_ok()
}

pub async fn save_pending_token(state: &KernelState, token: &str, owner_id: &str) -> bool {
    write_music_setting(state, &format!("lastfm.pending.{token}"), owner_id).await
}

pub async fn peek_pending_token(state: &KernelState, token: &str) -> String {
    read_music_setting(state, &format!("lastfm.pending.{token}")).await
}

pub async fn take_pending_token(state: &KernelState, token: &str) -> String {
    let key = format!("lastfm.pending.{token}");
    let owner = read_music_setting(state, &key).await;
    if owner.is_empty() {
        return String::new();
    }
    write_music_setting(state, &key, "").await;
    owner
}

#[derive(Debug, Clone, Default)]
pub struct ScrobbleResult {
    pub ok: bool,
    pub accepted: i64,
    pub ignored: i64,
    pub error: Option<String>,
}

impl ScrobbleResult {
    pub fn to_json(&self) -> Value {
        let mut m = serde_json::Map::new();
        m.insert("ok".into(), json!(self.ok));
        m.insert("accepted".into(), json!(self.accepted));
        m.insert("ignored".into(), json!(self.ignored));
        if let Some(e) = &self.error {
            m.insert("error".into(), json!(e));
        }
        Value::Object(m)
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn lastfm_scrobble(
    state: &KernelState,
    session_key: &str,
    artist: &str,
    track: &str,
    album: Option<&str>,
    timestamp: f64,
    duration_sec: Option<f64>,
) -> ScrobbleResult {
    let (api_key, secret) = lastfm_creds(state).await;
    if api_key.is_empty() || secret.is_empty() {
        return ScrobbleResult {
            ok: false,
            error: Some("missing_credentials".to_string()),
            ..Default::default()
        };
    }
    let mut params: Vec<(String, String)> = vec![
        ("artist".to_string(), artist.to_string()),
        ("track".to_string(), track.to_string()),
        (
            "timestamp".to_string(),
            format!("{}", timestamp.floor() as i64),
        ),
        ("sk".to_string(), session_key.to_string()),
    ];
    if let Some(a) = album
        && !a.is_empty()
    {
        params.push(("album".to_string(), a.to_string()));
    }
    if let Some(d) = duration_sec
        && d > 0.0
    {
        params.push(("duration".to_string(), format!("{}", d.round() as i64)));
    }
    let res = call_api_signed(&api_key, &secret, "track.scrobble", params).await;
    if !res.ok {
        return ScrobbleResult {
            ok: false,
            error: res.error,
            ..Default::default()
        };
    }
    let attr = res.data.get("scrobbles").and_then(|s| s.get("@attr"));
    let accepted = num_or_zero(attr.and_then(|a| a.get("accepted"))) as i64;
    let ignored = num_or_zero(attr.and_then(|a| a.get("ignored"))) as i64;
    ScrobbleResult {
        ok: true,
        accepted,
        ignored,
        error: None,
    }
}

pub async fn lastfm_now_playing(
    state: &KernelState,
    session_key: &str,
    artist: &str,
    track: &str,
    album: Option<&str>,
    duration_sec: Option<f64>,
) -> bool {
    let (api_key, secret) = lastfm_creds(state).await;
    if api_key.is_empty() || secret.is_empty() {
        return false;
    }
    let mut params: Vec<(String, String)> = vec![
        ("artist".to_string(), artist.to_string()),
        ("track".to_string(), track.to_string()),
        ("sk".to_string(), session_key.to_string()),
    ];
    if let Some(a) = album
        && !a.is_empty()
    {
        params.push(("album".to_string(), a.to_string()));
    }
    if let Some(d) = duration_sec
        && d > 0.0
    {
        params.push(("duration".to_string(), format!("{}", d.round() as i64)));
    }
    call_api_signed(&api_key, &secret, "track.updateNowPlaying", params)
        .await
        .ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn norm_track_name_folds_brackets_and_suffixes() {
        assert_eq!(norm_track_name("晴天 (Live)"), "晴天");
        assert_eq!(norm_track_name("晴天【伴奏】"), "晴天");
        assert_eq!(
            norm_track_name("Bohemian Rhapsody - Remastered 2011"),
            "bohemianrhapsody"
        );
        assert_eq!(norm_track_name("Song - live at Wembley"), "song");
        assert_eq!(norm_track_name("  Hello，World! "), "helloworld");
        assert_eq!(norm_track_name("鮮花"), "鲜花");
    }

    #[test]
    fn sig_matches_known_md5_shape() {
        // md5("abc" + secret) 用库内 md5 验一遍（排序 + 过滤 format/callback）
        let params = vec![
            ("b".to_string(), "2".to_string()),
            ("a".to_string(), "1".to_string()),
            ("format".to_string(), "json".to_string()),
            ("callback".to_string(), "x".to_string()),
        ];
        let sig = lastfm_sig(&params, "sec");
        assert_eq!(sig, md5_hex(b"a1b2sec"));
    }

    #[test]
    fn parse_top_tracks_handles_single_object_and_array() {
        let single = json!({"toptracks": {"track": {"name": " A ", "playcount": "10", "@attr": {"rank": "3"}}}});
        let items = parse_top_tracks(&single);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "A");
        assert_eq!(items[0].playcount, 10.0);
        assert_eq!(items[0].rank, 3.0);
    }

    #[test]
    fn parse_album_crowd_strips_html_and_picks_largest_image() {
        let data = json!({"album": {
            "playcount": "123", "listeners": 45, "url": "u",
            "wiki": {"summary": "简介 <a href=\"https://www.last.fm/music/x\">Read more</a>"},
            "image": [{"#text": "small"}, {"#text": " big "}, {"#text": ""}],
            "tags": {"tag": [{"name": "rock"}, {"name": ""}, {"name": "pop"}]}
        }});
        let c = parse_album_crowd(&data, true);
        assert_eq!(c.playcount, 123.0);
        assert_eq!(c.listeners, 45.0);
        assert_eq!(c.summary, "简介");
        assert_eq!(c.image, "big");
        assert_eq!(c.tags, vec!["rock".to_string(), "pop".to_string()]);
    }

    #[test]
    fn rank_map_keeps_best_rank() {
        let top = vec![
            LastfmTopTrack {
                name: "Song (Live)".into(),
                playcount: 1.0,
                listeners: 1.0,
                rank: 5.0,
            },
            LastfmTopTrack {
                name: "song".into(),
                playcount: 2.0,
                listeners: 2.0,
                rank: 2.0,
            },
        ];
        let m = rank_map(&top);
        assert_eq!(m.get("song").unwrap().rank, 2.0);
    }
}

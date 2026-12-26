//! 剧集显示名与竖版海报（迁移自 `src/modules/video/series-title.ts`）。
//!
//! 顺序：本地路径里的中文剧名 → `media_catalog('series_title')` 快照缓存 → TMDB `/search/tv`；
//! 缓存连「查过但没有中文」也记空串，网络失败/超时不写缓存；海报单独缓存到
//! `media_catalog('series_poster')`。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use colanas_core::json_util::js_string;
use colanas_http::state::KernelState;
use rusqlite::params;
use serde_json::{Map, Value, json};

use crate::discover_remote::{TmdbConfig, is_configured, normalize_config, tmdb_get};

const CATALOG_TITLE: &str = "series_title";
const CATALOG_POSTER: &str = "series_poster";
const TMDB_TIMEOUT_MS: u64 = 3500;

fn is_cjk(c: char) -> bool {
    ('\u{3400}'..='\u{9fff}').contains(&c)
}

fn has_cjk(s: &str) -> bool {
    s.chars().any(is_cjk)
}

/// `zhTitleFrom`：从发布名 / 目录名里挑出一段中文剧名；没有返回空串
pub fn zh_title_from(raw: &str) -> String {
    let s = raw;
    if !has_cjk(s) {
        return String::new();
    }
    let chars: Vec<char> = s.chars().collect();
    // 方括号里的中文名最可靠；只认第一个「含中文的括号」，长度不足 2 不再看后续括号
    let mut bracket_inner: Option<String> = None;
    for i in 0..chars.len() {
        if chars[i] == '[' || chars[i] == '【' {
            let mut j = i + 1;
            while j < chars.len() && chars[j] != ']' && chars[j] != '】' {
                j += 1;
            }
            if j < chars.len() {
                let inner: String = chars[i + 1..j].iter().collect();
                if has_cjk(&inner) {
                    bracket_inner = Some(inner);
                    break;
                }
            }
        }
    }
    if let Some(inner) = bracket_inner {
        let t = inner.trim();
        if t.chars().count() >= 2 {
            return t.to_string();
        }
    }
    // 否则取连续中文段中最长的一段（遇到 . / _ / 数字以外的英文标签就断）
    let mut segs: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        if is_cjk(chars[i]) {
            let start = i;
            i += 1;
            while i < chars.len() {
                let c = chars[i];
                let allowed = is_cjk(c)
                    || c.is_ascii_alphanumeric()
                    || matches!(c, '·' | '：' | ':' | '，' | ',' | '、')
                    || c.is_whitespace();
                if !allowed {
                    break;
                }
                i += 1;
            }
            segs.push(chars[start..i].iter().collect());
        } else {
            i += 1;
        }
    }
    let mut best = String::new();
    let mut best_count = 0usize;
    for seg in segs {
        let trimmed = seg.trim();
        let t = trimmed
            .trim_end_matches(|c: char| {
                c.is_whitespace() || matches!(c, '.' | ',' | '·' | ':' | '：' | '，' | '、')
            })
            .trim();
        let count = t.chars().filter(|c| is_cjk(*c)).count();
        if count >= 2 && t.chars().count() <= 40 && count > best_count {
            best = t.to_string();
            best_count = count;
        }
    }
    best
}

fn norm(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || is_cjk(c) {
            out.push(c);
        }
    }
    out
}

fn digits(s: &str, min: usize, max: usize) -> bool {
    if s.len() < min || s.len() > max {
        return false;
    }
    s.bytes().all(|b| b.is_ascii_digit())
}

fn is_spec_word(word: &str) -> bool {
    let w = word.to_ascii_lowercase();
    if matches!(
        w.as_str(),
        "4k" | "8k"
            | "uhd"
            | "nf"
            | "amzn"
            | "hbo"
            | "max"
            | "apple"
            | "web"
            | "dl"
            | "webrip"
            | "bluray"
            | "remux"
            | "hevc"
            | "avc"
            | "hdr"
            | "dv"
            | "atmos"
            | "ddp"
            | "dts"
            | "aac"
            | "ac3"
            | "internal"
            | "complete"
            | "10bit"
            | "8bit"
            | "x264"
            | "x265"
            | "h264"
            | "h265"
    ) {
        return true;
    }
    let b = w.as_bytes();
    // s\d{1,2}e?\d*
    if b.first() == Some(&b's') {
        let rest = &w[1..];
        let digits_len = rest.bytes().take_while(|c| c.is_ascii_digit()).count();
        if (1..=2).contains(&digits_len) {
            let after = &rest[digits_len..];
            if after.is_empty() {
                return true;
            }
            if let Some(tail) = after.strip_prefix('e')
                && tail.bytes().all(|c| c.is_ascii_digit())
            {
                return true;
            }
        }
    }
    // e\d{1,2}
    if let Some(tail) = w.strip_prefix('e')
        && digits(tail, 1, 2)
    {
        return true;
    }
    // (19|20)\d{2}
    if w.len() == 4
        && (w.starts_with("19") || w.starts_with("20"))
        && b.iter().all(|c| c.is_ascii_digit())
    {
        return true;
    }
    // \d{3,4}p
    if let Some(head) = w.strip_suffix('p')
        && digits(head, 3, 4)
    {
        return true;
    }
    // \d+(?:bit)?
    if let Some(head) = w.strip_suffix("bit") {
        if !head.is_empty() && head.bytes().all(|c| c.is_ascii_digit()) {
            return true;
        }
    } else if !w.is_empty() && b.iter().all(|c| c.is_ascii_digit()) {
        return true;
    }
    false
}

/// 发布名 → TMDB 搜索词：遇到第一个规格词就截断，最多 8 个词
pub fn search_query_of(series: &str) -> String {
    let chars: Vec<char> = series.chars().collect();
    let mut raw = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '[' {
            let mut j = i + 1;
            while j < chars.len() && chars[j] != ']' {
                j += 1;
            }
            if j < chars.len() {
                raw.push(' ');
                i = j + 1;
                continue;
            }
        }
        if matches!(chars[i], '.' | '_' | '-') {
            raw.push(' ');
            while i < chars.len() && matches!(chars[i], '.' | '_' | '-') {
                i += 1;
            }
            continue;
        }
        raw.push(chars[i]);
        i += 1;
    }
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut words: Vec<String> = Vec::new();
    for w in collapsed.split(' ') {
        if w.is_empty() || is_spec_word(w) {
            break;
        }
        words.push(w.to_string());
        if words.len() >= 8 {
            break;
        }
    }
    words.join(" ").trim().to_string()
}

fn path_hints(rel_path: &str) -> Vec<String> {
    let norm_path = rel_path.replace('\\', "/");
    let mut parts: Vec<&str> = norm_path.split('/').collect();
    let file = parts.pop().unwrap_or("").to_string();
    let dir = parts.pop().unwrap_or("").to_string();
    vec![file, dir]
}

#[derive(Debug, Clone)]
struct Candidate {
    title: String,
    original_title: String,
    poster_path: Option<String>,
}

fn candidates_of(payload: &Value) -> Vec<Candidate> {
    let Some(results) = payload.get("results").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    results
        .iter()
        .take(20)
        .map(|raw| {
            let r = raw.as_object();
            let title_v = r
                .and_then(|m| m.get("title"))
                .filter(|v| !v.is_null())
                .or_else(|| r.and_then(|m| m.get("name")));
            let orig_v = r
                .and_then(|m| m.get("original_title"))
                .filter(|v| !v.is_null())
                .or_else(|| r.and_then(|m| m.get("original_name")));
            let poster = match r.and_then(|m| m.get("poster_path")) {
                Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
                _ => None,
            };
            Candidate {
                title: js_string(title_v).trim().to_string(),
                original_title: js_string(orig_v).trim().to_string(),
                poster_path: poster,
            }
        })
        .collect()
}

fn pick_zh_title(list: &[Candidate], query: &str) -> String {
    let want = norm(query);
    if want.is_empty() {
        return String::new();
    }
    let zh: Vec<&Candidate> = list.iter().filter(|c| has_cjk(c.title.as_str())).collect();
    if zh.is_empty() {
        return String::new();
    }
    for c in &zh {
        let original = norm(&c.original_title);
        if !original.is_empty()
            && (original == want || original.contains(&want) || want.contains(&original))
        {
            return c.title.trim().to_string();
        }
    }
    let word_count = query.split_whitespace().count();
    if word_count >= 2 && zh.len() == 1 {
        return zh[0].title.trim().to_string();
    }
    String::new()
}

fn config_object(v: Option<Value>) -> Map<String, Value> {
    match v {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

fn read_pick(own: &Map<String, Value>, shared: &Map<String, Value>, key: &str) -> String {
    if let Some(v) = own.get(key)
        && !v.is_null()
    {
        let s = js_string(Some(v)).trim().to_string();
        if !s.is_empty() {
            return s;
        }
    }
    match shared.get(key) {
        Some(v) if !v.is_null() => js_string(Some(v)).trim().to_string(),
        _ => String::new(),
    }
}

/// `readScrapeSettings` + `tmdbConfigOf`：`video.tmdb` 优先，缺省复用 `discover.tmdb`
fn video_tmdb_config(state: &KernelState) -> TmdbConfig {
    let own = config_object(state.config.get("video.tmdb"));
    let shared = config_object(state.config.get("discover.tmdb"));
    let api_key = read_pick(&own, &shared, "apiKey");
    let lang_raw = read_pick(&own, &shared, "language");
    let language = if lang_raw.is_empty() {
        "zh-CN".to_string()
    } else {
        lang_raw
    };
    let image_base = read_pick(&own, &shared, "imageBase");
    let base_url = read_pick(&own, &shared, "baseUrl");
    let mut map = Map::new();
    map.insert("apiKey".to_string(), json!(api_key));
    map.insert("language".to_string(), json!(language));
    if !image_base.is_empty() {
        map.insert("imageBase".to_string(), json!(image_base));
    }
    if !base_url.is_empty() {
        map.insert("baseUrl".to_string(), json!(base_url));
    }
    normalize_config(Some(&Value::Object(map)))
}

async fn search_tv(cfg: TmdbConfig, query: String) -> Option<Value> {
    let params: Vec<(&str, String)> =
        vec![("query", query), ("include_adult", "false".to_string())];
    let fut = tokio::task::spawn_blocking(move || tmdb_get(&cfg, "/search/tv", &params));
    match tokio::time::timeout(Duration::from_millis(TMDB_TIMEOUT_MS), fut).await {
        Ok(Ok(Ok(v))) => Some(v),
        _ => None,
    }
}

async fn cache_get(
    state: &Arc<KernelState>,
    catalog: &'static str,
    key: &str,
) -> Result<Option<String>, String> {
    let key_owned = key.to_string();
    state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select payload from media_catalog where catalog_type = ?1 and key = ?2 limit 1",
            )?;
            let mut rows = stmt.query(params![catalog, key_owned])?;
            match rows.next()? {
                Some(r) => {
                    let payload: Option<String> = r.get(0)?;
                    let parsed =
                        payload.and_then(|text| match serde_json::from_str::<Value>(&text) {
                            Ok(Value::String(s)) => Some(s),
                            _ => None,
                        });
                    Ok(parsed)
                }
                None => Ok(None),
            }
        })
        .await
        .map_err(|e| e.to_string())
}

async fn cache_put(
    state: &Arc<KernelState>,
    catalog: &'static str,
    key: &str,
    value: &str,
) -> Result<(), String> {
    let payload =
        serde_json::to_string(&Value::String(value.to_string())).map_err(|e| e.to_string())?;
    let key_owned = key.to_string();
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into media_catalog (catalog_type, key, payload, item_count, snapshot_at)
                 values (?1, ?2, ?3, 1, ?4)
                 on conflict(catalog_type, key) do update set
                   payload = excluded.payload, snapshot_at = excluded.snapshot_at",
                params![catalog, key_owned, payload, now_ms],
            )?;
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())
}

async fn resolve_one(
    state: &Arc<KernelState>,
    cfg: &TmdbConfig,
    online: bool,
    name: &str,
    rel_path: &str,
) -> String {
    for hint in std::iter::once(name.to_string()).chain(path_hints(rel_path)) {
        let zh = zh_title_from(&hint);
        if !zh.is_empty() {
            return zh;
        }
    }
    let cached = match cache_get(state, CATALOG_TITLE, name).await {
        Ok(v) => v,
        Err(_) => return name.to_string(),
    };
    if let Some(c) = cached {
        return if c.is_empty() { name.to_string() } else { c };
    }
    if !online {
        return name.to_string();
    }
    let query = search_query_of(name);
    if query.is_empty() {
        return name.to_string();
    }
    let Some(payload) = search_tv(cfg.clone(), query.clone()).await else {
        return name.to_string();
    };
    let list = candidates_of(&payload);
    let found = pick_zh_title(&list, &query);
    if cache_put(state, CATALOG_TITLE, name, &found).await.is_err() {
        return name.to_string();
    }
    if found.is_empty() {
        name.to_string()
    } else {
        found
    }
}

/// `localizeSeriesNames`：返回 `原 series 名 → 显示名` 映射
pub async fn localize_series_names(
    state: &Arc<KernelState>,
    entries: &[(String, String)],
) -> HashMap<String, String> {
    let mut out: HashMap<String, String> = HashMap::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut unique: Vec<(String, String)> = Vec::new();
    for (raw_name, raw_path) in entries {
        let name = raw_name.trim().to_string();
        if name.is_empty() || !seen.insert(name.clone()) {
            continue;
        }
        unique.push((name, raw_path.trim().to_string()));
    }
    if unique.is_empty() {
        return out;
    }
    let cfg = video_tmdb_config(state);
    let online = is_configured(&cfg);
    for (name, path) in unique {
        let display = resolve_one(state, &cfg, online, &name, &path).await;
        out.insert(name, display);
    }
    out
}

/// `localizeHomeTitles`：只改推荐区剧卡的展示标题，`seriesInfo.name` 保持查询键
pub async fn localize_home_titles(state: &Arc<KernelState>, items: &mut [Value]) {
    let mut cards: Vec<usize> = Vec::new();
    let mut entries: Vec<(String, String)> = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        let Some(info) = item.get("seriesInfo").and_then(|v| v.as_object()) else {
            continue;
        };
        let name = js_string(info.get("name"));
        if name.trim().is_empty() {
            continue;
        }
        let path = js_string(item.get("path"));
        cards.push(idx);
        entries.push((name, path));
    }
    if cards.is_empty() {
        return;
    }
    let names = localize_series_names(state, &entries).await;
    for idx in cards {
        let Some(info) = items[idx].get("seriesInfo").and_then(|v| v.as_object()) else {
            continue;
        };
        let name = js_string(info.get("name"));
        if let Some(zh) = names.get(&name)
            && zh != &name
            && let Some(obj) = items[idx].as_object_mut()
        {
            obj.insert("title".to_string(), json!(zh));
        }
    }
}

/// `loadSeriesDisplay`：中文显示名 + TMDB 竖版海报（`{name, displayName, posterUrl}`）
pub async fn load_series_display(
    state: &Arc<KernelState>,
    entries: &[(String, String)],
) -> Vec<Value> {
    let names = localize_series_names(state, entries).await;
    let cfg = video_tmdb_config(state);
    let online = is_configured(&cfg);
    let mut out: Vec<Value> = Vec::new();
    for (raw_name, _) in entries {
        let name = raw_name.trim().to_string();
        if name.is_empty() {
            continue;
        }
        let mut poster = cache_get(state, CATALOG_POSTER, &name).await.ok().flatten();
        if poster.is_none() && online {
            let query = search_query_of(&name);
            if query.is_empty() {
                poster = Some(String::new());
                let _ = cache_put(state, CATALOG_POSTER, &name, "").await;
            } else if let Some(payload) = search_tv(cfg.clone(), query).await {
                let list = candidates_of(&payload);
                let p = list
                    .iter()
                    .find(|c| {
                        c.poster_path
                            .as_deref()
                            .map(|s| !s.trim().is_empty())
                            .unwrap_or(false)
                    })
                    .and_then(|c| c.poster_path.clone());
                let url = match p {
                    Some(pp) => format!("{}/w500{}", cfg.image_base, pp),
                    None => String::new(),
                };
                poster = Some(url.clone());
                let _ = cache_put(state, CATALOG_POSTER, &name, &url).await;
            } else {
                poster = Some(String::new());
            }
        }
        let display_name = names.get(&name).cloned().unwrap_or_else(|| name.clone());
        let poster_url = match poster {
            Some(s) if !s.is_empty() => json!(s),
            _ => Value::Null,
        };
        out.push(json!({
            "name": name,
            "displayName": if display_name.is_empty() { name.clone() } else { display_name },
            "posterUrl": poster_url,
        }));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zh_title_and_search_query() {
        assert_eq!(
            zh_title_from("[七王国的骑士 第一季].A.Knight.2026.mkv"),
            "七王国的骑士 第一季"
        );
        assert_eq!(zh_title_from("Human.Vapor.2026.S01.2160p"), "");
        assert_eq!(zh_title_from("电视剧 中文名 2024"), "电视剧 中文名 2024");
        assert_eq!(
            search_query_of("Human.Vapor.2026.S01.2160p.WEB-DL"),
            "Human Vapor"
        );
        assert_eq!(search_query_of("The.Last.of.Us.S01E01"), "The Last of Us");
        assert_eq!(search_query_of("[中文] Show.2024.1080p"), "Show");
    }

    #[test]
    fn pick_zh_title_matches_original_or_single_candidate() {
        let list = vec![Candidate {
            title: "剧集甲".into(),
            original_title: "TV Alpha".into(),
            poster_path: Some("/tv1.jpg".into()),
        }];
        assert_eq!(pick_zh_title(&list, "Gap Show"), "剧集甲");
        assert_eq!(pick_zh_title(&list, "TV Alpha"), "剧集甲");
        assert_eq!(pick_zh_title(&list, "Single"), "");
        assert_eq!(pick_zh_title(&[], "Gap Show"), "");
    }
}

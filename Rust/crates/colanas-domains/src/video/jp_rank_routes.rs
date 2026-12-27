//! 日系榜单接口：`POST /api/v1/video/jp_rank/movie`、`POST /api/v1/video/jp_rank/actor`
//! （迁移自 `jp-routes.ts` 的 rankHandler 与 `jp-rank.ts` 的 fetchJpRank/parseRanking 子集）。

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::post;
use colanas_core::error::ApiError;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use serde_json::{Map, Value, json};

use crate::video::util::now_secs;

const BASE: &str = "https://javdb.com";
const TTL_SEC: i64 = 10 * 60;
const RETAIN_SEC: i64 = 7 * 24 * 3600;
const UA: &str = "Mozilla/5.0 (compatible; ColaNasOs/1.0)";

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

type RankListCache = Mutex<HashMap<String, (i64, Vec<Value>)>>;
static RANK_LIST_CACHE: LazyLock<RankListCache> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn clear_rank_list_cache() {
    let mut g = RANK_LIST_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    g.clear();
}

fn find_ascii_ci(h: &str, needle: &str, from: usize) -> Option<usize> {
    let hb = h.as_bytes();
    let nb = needle.as_bytes();
    if nb.is_empty() || from >= hb.len() || hb.len() - from < nb.len() {
        return None;
    }
    for i in from..=hb.len() - nb.len() {
        if hb[i..i + nb.len()].eq_ignore_ascii_case(nb) {
            return Some(i);
        }
    }
    None
}

fn replace_tags_with_space(s: &str) -> String {
    let mut out = String::new();
    let mut i = 0usize;
    while i < s.len() {
        let Some(open) = s[i..].find('<') else {
            out.push_str(&s[i..]);
            break;
        };
        out.push_str(&s[i..i + open]);
        let abs = i + open;
        if let Some(rel_close) = s[abs..].find('>') {
            out.push(' ');
            i = abs + rel_close + 1;
        } else {
            out.push_str(&s[abs..]);
            break;
        }
    }
    out
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clean_cover_url(url: Option<&str>) -> Option<String> {
    let u = url.unwrap_or("").trim();
    if u.is_empty() {
        return None;
    }
    let lower = u.to_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return None;
    }
    if lower.starts_with("http://") {
        return Some(format!("https://{}", &u[7..]));
    }
    Some(u.to_string())
}

fn extract_attr(block: &str, attr: &str) -> Option<String> {
    let needle = format!("{attr}=\"");
    let pos = find_ascii_ci(block, &needle, 0)?;
    let val_start = pos + needle.len();
    if val_start > block.len() {
        return None;
    }
    let rest = &block[val_start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn extract_title_attr(block: &str) -> Option<String> {
    let needle = "title=\"";
    let mut from = 0usize;
    while let Some(pos) = find_ascii_ci(block, needle, from) {
        let val_start = pos + needle.len();
        if val_start > block.len() {
            return None;
        }
        let rest = &block[val_start..];
        let end = rest.find('"')?;
        let val = &rest[..end];
        let len = val.chars().count();
        if (2..=200).contains(&len) {
            return Some(val.to_string());
        }
        from = val_start + end + 1;
    }
    None
}

fn extract_img_src(inner: &str) -> Option<String> {
    let img_pos = find_ascii_ci(inner, "<img", 0)?;
    let tag_end = inner[img_pos..].find('>')? + img_pos;
    let tag = &inner[img_pos..=tag_end];
    let src_pos = find_ascii_ci(tag, "src=\"", 0)?;
    let val_start = src_pos + 5;
    let rest = &tag[val_start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn extract_code(title_upper: &str) -> Option<String> {
    let b = title_upper.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        let boundary_before = i == 0 || !is_word_byte(b[i - 1]);
        if boundary_before && b[i].is_ascii_uppercase() {
            let mut j = i;
            while j < b.len() && b[j].is_ascii_uppercase() && j - i < 6 {
                j += 1;
            }
            let letters = j - i;
            let extra_letter = j < b.len() && b[j].is_ascii_uppercase();
            if letters >= 2 && !extra_letter {
                let mut k = j;
                if k < b.len() && matches!(b[k], b'-' | b'_' | b' ') {
                    k += 1;
                }
                let digits_start = k;
                while k < b.len() && b[k].is_ascii_digit() && k - digits_start < 5 {
                    k += 1;
                }
                let digits = k - digits_start;
                let boundary_after = k == b.len() || !is_word_byte(b[k]);
                if digits >= 2 && boundary_after {
                    let mut code = title_upper[i..k].to_string();
                    code = code.replace(['_', ' '], "-");
                    return Some(code);
                }
            }
        }
        i += 1;
    }
    None
}

fn parse_ranking(html: &str, base: &str) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut pos = 0usize;
    while out.len() < 50 {
        let Some(a) = find_ascii_ci(html, "<a", pos) else {
            break;
        };
        let Some(tag_rel_end) = html[a..].find('>') else {
            break;
        };
        let tag_end = a + tag_rel_end;
        let tag = &html[a..=tag_end];
        let href = match extract_attr(tag, "href") {
            Some(h) if h.starts_with("/v/") => h,
            _ => {
                pos = a + 2;
                continue;
            }
        };
        let inner_start = tag_end + 1;
        let Some(close_rel) = find_ascii_ci(html, "</a>", inner_start) else {
            pos = a + 2;
            continue;
        };
        if close_rel < inner_start {
            pos = a + 2;
            continue;
        }
        let inner = &html[inner_start..close_rel];
        if inner.chars().count() > 600 {
            pos = a + 2;
            continue;
        }
        let block = &html[a..close_rel + 4];
        pos = close_rel + 4;
        if seen.contains(&href) {
            continue;
        }
        let img = extract_img_src(inner);
        let raw_title = match extract_title_attr(block) {
            Some(t) => t,
            None => replace_tags_with_space(inner),
        };
        let title = collapse_ws(&raw_title);
        if title.is_empty() {
            continue;
        }
        let upper = title.to_uppercase();
        let code = extract_code(&upper);
        seen.insert(href.clone());
        out.push(json!({
            "rank": out.len() + 1,
            "code": code,
            "title": title,
            "coverUrl": clean_cover_url(img.as_deref()),
            "url": if href.starts_with("http") { href.clone() } else { format!("{base}{href}") },
            "score": Value::Null,
            "votes": Value::Null,
        }));
    }
    out
}

fn items_of(payload: &Value) -> Vec<Value> {
    if let Some(arr) = payload.as_array() {
        return arr.clone();
    }
    payload
        .get("items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
}

async fn load_snapshot(state: &Arc<KernelState>, key: String) -> Option<(Vec<Value>, i64)> {
    let res = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select payload, snapshot_at from media_catalog \
                 where catalog_type = 'jp_rank' and key = ?1",
            )?;
            let mut rows = stmt.query([&key])?;
            match rows.next()? {
                Some(r) => {
                    let payload: Option<String> = r.get(0)?;
                    let snapshot_at: Option<i64> = r.get(1)?;
                    Ok(Some((
                        payload.unwrap_or_default(),
                        snapshot_at.unwrap_or(0),
                    )))
                }
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten()?;
    let parsed: Value = serde_json::from_str(&res.0).ok()?;
    Some((items_of(&parsed), res.1))
}

async fn write_snapshot(state: &Arc<KernelState>, key: String, items: Vec<Value>) {
    let ts = now_secs();
    let body = serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string());
    let count = items.len() as i64;
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into media_catalog (catalog_type, key, payload, item_count, snapshot_at) \
                 values ('jp_rank', ?1, ?2, ?3, ?4) \
                 on conflict(catalog_type, key) do update set \
                   payload = excluded.payload, item_count = excluded.item_count, \
                   snapshot_at = excluded.snapshot_at",
                rusqlite::params![&key, &body, count, ts],
            )?;
            let before = ts - RETAIN_SEC.max(3600);
            tx.execute(
                "delete from media_catalog where catalog_type = 'jp_rank' and snapshot_at < ?1",
                [before],
            )?;
            Ok(())
        })
        .await;
}

fn rank_url(kind: &str, period: &str) -> String {
    let k = if kind == "actor" { "actors" } else { "movies" };
    format!("{BASE}/rankings/{k}?p={period}&t=all")
}

fn fetch_rank_html(url: &str, timeout_ms: u64) -> Result<String, String> {
    let agent = crate::system::with_outbound_proxy(
        ureq::AgentBuilder::new().timeout(Duration::from_millis(timeout_ms)),
    )
    .build();
    let resp = agent
        .get(url)
        .set("cookie", "over18=1; locale=zh")
        .set("user-agent", UA)
        .call()
        .map_err(|e| e.to_string())?;
    if !(200..300).contains(&resp.status()) {
        return Err(format!("http {}", resp.status()));
    }
    let mut text = String::new();
    resp.into_reader()
        .take(16 * 1024 * 1024)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    Ok(text)
}

struct RankResult {
    items: Vec<Value>,
    stale: bool,
    snapshot_at: i64,
}

async fn fetch_jp_rank(state: &Arc<KernelState>, kind: &str, period: &str) -> RankResult {
    let cache_key = format!("{kind}:{period}:{BASE}");
    let ttl = TTL_SEC.max(30);
    {
        let g = RANK_LIST_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, items)) = g.get(&cache_key)
            && now_ms() - *at <= ttl * 1000
        {
            return RankResult {
                items: items.clone(),
                stale: false,
                snapshot_at: *at / 1000,
            };
        }
    }
    if let Some((items, snapshot_at)) = load_snapshot(state, cache_key.clone()).await
        && snapshot_at != 0
        && now_secs() - snapshot_at <= ttl.max(1)
        && !items.is_empty()
    {
        let mut g = RANK_LIST_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        g.insert(cache_key.clone(), (now_ms(), items.clone()));
        return RankResult {
            items,
            stale: false,
            snapshot_at,
        };
    }
    let url = rank_url(kind, period);
    let fetched = tokio::task::spawn_blocking(move || fetch_rank_html(&url, 10_000))
        .await
        .ok()
        .and_then(|r| r.ok());
    if let Some(html) = fetched {
        let items = parse_ranking(&html, BASE);
        if !items.is_empty() {
            {
                let mut g = RANK_LIST_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                g.insert(cache_key.clone(), (now_ms(), items.clone()));
            }
            write_snapshot(state, cache_key.clone(), items.clone()).await;
            return RankResult {
                items,
                stale: false,
                snapshot_at: now_secs(),
            };
        }
    }
    match load_snapshot(state, cache_key).await {
        Some((items, snapshot_at)) => RankResult {
            items,
            stale: true,
            snapshot_at,
        },
        None => RankResult {
            items: Vec::new(),
            stale: false,
            snapshot_at: 0,
        },
    }
}

async fn rank_route(state: &Arc<KernelState>, req: Request, kind: &'static str) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let period = match body.get("period").and_then(|v| v.as_str()) {
        Some("weekly") => "weekly",
        Some("monthly") => "monthly",
        _ => "daily",
    };
    let res = fetch_jp_rank(state, kind, period).await;
    let codes: Vec<String> = res
        .items
        .iter()
        .filter_map(|x| x.get("code").and_then(|v| v.as_str()))
        .filter(|c| !c.is_empty())
        .map(str::to_string)
        .collect();
    let in_lib: HashSet<String> = if codes.is_empty() {
        HashSet::new()
    } else {
        let codes_for_db = codes.clone();
        let rows = state
            .db
            .read(move |conn| {
                let placeholders = vec!["?"; codes_for_db.len()].join(", ");
                let sql =
                    format!("select distinct code from video_items where code in ({placeholders})");
                let mut stmt = conn.prepare(&sql)?;
                let params: Vec<rusqlite::types::Value> = codes_for_db
                    .iter()
                    .map(|c| rusqlite::types::Value::Text(c.clone()))
                    .collect();
                let mut rows = stmt.query(rusqlite::params_from_iter(params))?;
                let mut out = Vec::new();
                while let Some(r) = rows.next()? {
                    if let Some(c) = r.get::<_, Option<String>>(0)? {
                        out.push(c);
                    }
                }
                Ok(out)
            })
            .await;
        match rows {
            Ok(v) => v.into_iter().collect(),
            Err(e) => return internal(&rid, e),
        }
    };
    let items: Vec<Value> = res
        .items
        .into_iter()
        .map(|x| {
            let in_library = x
                .get("code")
                .and_then(|v| v.as_str())
                .is_some_and(|c| !c.is_empty() && in_lib.contains(c));
            match x {
                Value::Object(mut m) => {
                    m.insert("inLibrary".to_string(), json!(in_library));
                    Value::Object(m)
                }
                _ => {
                    let mut m = Map::new();
                    m.insert("inLibrary".to_string(), json!(in_library));
                    Value::Object(m)
                }
            }
        })
        .collect();
    json_ok(json!({
        "kind": kind,
        "period": period,
        "stale": res.stale,
        "snapshotAt": res.snapshot_at,
        "items": items,
    }))
}

async fn rank_movie(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    rank_route(&state, req, "movie").await
}

async fn rank_actor(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    rank_route(&state, req, "actor").await
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new()
        .route("/api/v1/video/jp_rank/movie", post(rank_movie))
        .route("/api/v1/video/jp_rank/actor", post(rank_actor))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ranking_cases() {
        let html = r##"<a href="/v/abc123" title="MIDE-727 First &#039;Title&#039;"><img src="http://img.example/a.jpg">x</a>
<a href="/v/abc123" title="Dup Title">dup</a>
<a href="/v/def456"><img src="https://img.example/b.jpg">  ABC_123   Second   Title </a>
<a href="/v/ghi789" title="A"> </a>"##;
        let items = parse_ranking(html, "https://javdb.com");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["rank"], 1);
        assert_eq!(items[0]["code"], "MIDE-727");
        assert_eq!(items[0]["title"], "MIDE-727 First &#039;Title&#039;");
        assert_eq!(items[0]["coverUrl"], "https://img.example/a.jpg");
        assert_eq!(items[0]["url"], "https://javdb.com/v/abc123");
        assert_eq!(items[1]["code"], "ABC-123");
        assert_eq!(items[1]["title"], "ABC_123 Second Title");
        assert_eq!(items[1]["coverUrl"], "https://img.example/b.jpg");
    }
}

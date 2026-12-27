//! 演员档案：`POST /api/v1/video/jp_actor/profile`
//! （迁移自 `jp-routes.ts` 该路由与 `jp-actor.ts`：JavDB 精确匹配 + 日文维基解析 + 7 天文件缓存）。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::post;
use colanas_core::error::ApiError;
use colanas_core::json_util::{js_number, js_string};
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use serde_json::{Map, Value, json};
use sha1::{Digest, Sha1};

use crate::video::actor_avatar_route::ensure_actor_avatar;
use crate::video::actor_avatars::{actor_avatar_url_of, encode_uri_component};
use crate::video::actors::actor_key;
use crate::video::util::now_secs;

const CACHE_DIR_NAME: &str = "jp-actor-cache";
const CACHE_TTL_MS: i64 = 7 * 24 * 60 * 60 * 1000;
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

fn same_actor_name(a: &str, b: &str) -> bool {
    let x = actor_key(a);
    let y = actor_key(b);
    if x.is_empty() || y.is_empty() {
        return false;
    }
    if x == y {
        return true;
    }
    let (short, long) = if x.chars().count() <= y.chars().count() {
        (x, y)
    } else {
        (y, x)
    };
    short.chars().count() >= 3 && long.contains(&short)
}

fn is_dead_actor_thumb(url: &str) -> bool {
    let u = url.trim();
    if u.is_empty() {
        return true;
    }
    let b = u.as_bytes();
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' {
        return true;
    }
    if u.starts_with("file:") || u.contains("/Users/") || u.contains("\\Users\\") {
        return true;
    }
    let low = u.to_ascii_lowercase();
    if !(low.starts_with("http://") || low.starts_with("https://")) {
        return true;
    }
    for ext in [".jpg", ".jpeg", ".png", ".webp", ".avif"] {
        if let Some(pos) = low.rfind(ext) {
            let after = &low[pos + ext.len()..];
            if after.is_empty() || after.starts_with('?') {
                return false;
            }
        }
    }
    true
}

fn replace_html_tags(s: &str) -> String {
    let mut out = String::new();
    let mut i = 0usize;
    while i < s.len() {
        let Some(open) = s[i..].find('<') else {
            out.push_str(&s[i..]);
            break;
        };
        out.push_str(&s[i..i + open]);
        let abs = i + open;
        if let Some(rel) = s[abs..].find('>') {
            out.push(' ');
            i = abs + rel + 1;
        } else {
            out.push_str(&s[abs..]);
            break;
        }
    }
    out
}

fn strip_tags(html: &str) -> String {
    let mut s = replace_html_tags(html);
    // {{...}} -> space
    while let Some(a) = s.find("{{") {
        let rest = &s[a + 2..];
        let Some(b) = rest.find("}}") else { break };
        let inner = &rest[..b];
        if inner.contains('{') || inner.contains('}') {
            break;
        }
        s = format!("{} {} {}", &s[..a], "", &rest[b + 2..]);
    }
    // [[target|label]] -> label, [[page]] -> page
    let mut out = String::new();
    let mut i = 0usize;
    while i < s.len() {
        let Some(a) = s[i..].find("[[") else {
            out.push_str(&s[i..]);
            break;
        };
        out.push_str(&s[i..i + a]);
        let abs = i + a;
        let Some(b) = s[abs + 2..].find("]]") else {
            out.push_str(&s[abs..]);
            break;
        };
        let inner = &s[abs + 2..abs + 2 + b];
        if let Some(p) = inner.find('|') {
            out.push_str(&inner[p + 1..]);
        } else {
            out.push_str(inner);
        }
        i = abs + 2 + b + 2;
    }
    // '' runs
    let mut out2 = String::new();
    let mut chars = out.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' {
            let mut n = 1usize;
            while chars.peek() == Some(&'\'') {
                chars.next();
                n += 1;
            }
            if n < 2 {
                out2.push('\'');
            }
        } else {
            out2.push(c);
        }
    }
    // [・\s]+ -> space, then trim
    let mut out3 = String::new();
    let mut in_ws = false;
    for c in out2.chars() {
        if c == '・' || c.is_whitespace() {
            if !in_ws {
                out3.push(' ');
                in_ws = true;
            }
        } else {
            out3.push(c);
            in_ws = false;
        }
    }
    out3.trim().to_string()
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

fn attr_in_tag(tag: &str, attr: &str) -> Option<String> {
    let needle = format!("{attr}=\"");
    let pos = find_ascii_ci(tag, &needle, 0)?;
    let start = pos + needle.len();
    if start > tag.len() {
        return None;
    }
    let rest = &tag[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// `jp-actor.ts#pickExactActor`
fn pick_exact_actor(html: &str, query: &str) -> Option<(String, Option<String>)> {
    let mut pos = 0usize;
    while let Some(a) = find_ascii_ci(html, "<a", pos) {
        let Some(tag_rel) = html[a..].find('>') else {
            break;
        };
        let tag_end = a + tag_rel;
        let tag = &html[a..=tag_end];
        let href = attr_in_tag(tag, "href").unwrap_or_default();
        if !href.starts_with("/actors/") {
            pos = a + 2;
            continue;
        }
        let inner_start = tag_end + 1;
        let Some(close_rel) = find_ascii_ci(html, "</a>", inner_start) else {
            pos = a + 2;
            continue;
        };
        let inner = &html[inner_start..close_rel];
        if inner.chars().count() > 300 {
            pos = a + 2;
            continue;
        }
        pos = close_rel + 4;
        let name = strip_tags(inner);
        if name.is_empty() || !same_actor_name(&name, query) {
            continue;
        }
        let start_char = html[..a].chars().count().saturating_sub(400);
        let start_byte = html
            .char_indices()
            .nth(start_char)
            .map(|(i, _)| i)
            .unwrap_or(0);
        let end_char = html[a..].chars().count().min(600);
        let end_byte = html
            .char_indices()
            .nth(html[..a].chars().count() + end_char)
            .map(|(i, _)| i)
            .unwrap_or(html.len());
        let around = &html[start_byte..end_byte];
        let mut avatar: Option<String> = None;
        if let Some(img_pos) = find_ascii_ci(around, "<img", 0)
            && let Some(gt_rel) = around[img_pos..].find('>')
        {
            let tag = &around[img_pos..=img_pos + gt_rel];
            if let Some(src) = attr_in_tag(tag, "src")
                && !is_dead_actor_thumb(&src)
            {
                avatar = Some(src);
            }
        }
        return Some((name, avatar));
    }
    None
}

fn skip_ws(s: &str) -> &str {
    s.trim_start()
}

fn parse_eq_val<'a>(raw: &'a str, keyword: &str) -> Option<&'a str> {
    let mut from = 0usize;
    while let Some(pos) = raw[from..].find(keyword) {
        let abs = from + pos;
        let after_kw = &raw[abs + keyword.len()..];
        let t = skip_ws(after_kw);
        if let Some(rest) = t.strip_prefix('=').or_else(|| t.strip_prefix('＝')) {
            return Some(rest.trim_start());
        }
        from = abs + keyword.len();
    }
    None
}

fn take_digits(s: &str, min: usize, max: usize) -> Option<(u32, usize)> {
    let mut count = 0usize;
    for c in s.chars() {
        if c.is_ascii_digit() && count < max {
            count += 1;
        } else {
            break;
        }
    }
    if count < min {
        return None;
    }
    let n: u32 = s.chars().take(count).collect::<String>().parse().ok()?;
    Some((n, count))
}

fn byte_at_char(s: &str, n: usize) -> usize {
    s.char_indices().nth(n).map(|(i, _)| i).unwrap_or(s.len())
}

/// `jp-actor.ts#parseWikiProfile`
fn parse_wiki_profile(raw: &str) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(rest) = parse_eq_val(raw, "身長")
        && let Some((h, _)) = take_digits(rest, 2, 3)
    {
        out.insert("heightCm".into(), json!(h));
    }
    if let Some(rest) = parse_eq_val(raw, "スリーサイズ") {
        let mut r = rest;
        if r.starts_with('B') || r.starts_with('b') {
            r = &r[1..];
        }
        if let Some((b, n1)) = take_digits(r, 2, 3) {
            r = &r[byte_at_char(r, n1)..];
            r = r.trim_start_matches(|c: char| c.is_whitespace() || c == '-' || c == '/');
            if r.starts_with('W') || r.starts_with('w') {
                r = &r[1..];
            }
            if let Some((w, n2)) = take_digits(r, 2, 3) {
                r = &r[byte_at_char(r, n2)..];
                r = r.trim_start_matches(|c: char| c.is_whitespace() || c == '-' || c == '/');
                if r.starts_with('H') || r.starts_with('h') {
                    r = &r[1..];
                }
                if let Some((h, _)) = take_digits(r, 2, 3) {
                    out.insert("bust".into(), json!(b));
                    out.insert("waist".into(), json!(w));
                    out.insert("hips".into(), json!(h));
                }
            }
        }
    }
    let mut birthday: Option<String> = None;
    if let Some(rest) = parse_eq_val(raw, "生年月日") {
        let chars: Vec<char> = rest.chars().collect();
        // YYYY年M月D日
        if let Some(s) = parse_jp_date(&chars) {
            birthday = Some(s);
        } else if let Some(s) = parse_iso_date(&chars) {
            birthday = Some(s);
        }
    }
    if birthday.is_none()
        && let Some(rest) = parse_eq_val(raw, "生年")
        && let Some((y, _)) = take_digits(rest, 4, 4)
    {
        birthday = Some(format!("{y}年"));
    }
    if let Some(b) = birthday {
        out.insert("birthday".into(), Value::String(b));
    }
    if let Some(rest) = parse_eq_val(raw, "出身地") {
        let take: String = rest
            .chars()
            .take_while(|c| *c != '\n' && *c != '|')
            .collect();
        if !take.is_empty() {
            let bp: String = strip_tags(&take).chars().take(40).collect();
            out.insert("birthplace".into(), Value::String(bp));
        }
    }
    out
}

fn parse_jp_date(chars: &[char]) -> Option<String> {
    let mut i = 0usize;
    let mut n = 0usize;
    while i < chars.len() && chars[i].is_ascii_digit() && n < 4 {
        i += 1;
        n += 1;
    }
    if n != 4 || i >= chars.len() || chars[i] != '年' {
        return None;
    }
    i += 1;
    let mut m = 0usize;
    while i < chars.len() && chars[i].is_ascii_digit() && m < 2 {
        i += 1;
        m += 1;
    }
    if !(1..=2).contains(&m) || i >= chars.len() || chars[i] != '月' {
        return None;
    }
    i += 1;
    let mut d = 0usize;
    while i < chars.len() && chars[i].is_ascii_digit() && d < 2 {
        i += 1;
        d += 1;
    }
    if !(1..=2).contains(&d) || i >= chars.len() || chars[i] != '日' {
        return None;
    }
    Some(chars[..i + 1].iter().collect())
}

fn parse_iso_date(chars: &[char]) -> Option<String> {
    let mut i = 0usize;
    for (idx, maxd) in [(0usize, 4usize), (1, 2), (2, 2)] {
        let mut n = 0usize;
        while i < chars.len() && chars[i].is_ascii_digit() && n < maxd {
            i += 1;
            n += 1;
        }
        let min = if idx == 0 { 4 } else { 1 };
        if n < min || (idx < 2 && (i >= chars.len() || chars[i] != '-')) {
            return None;
        }
        if idx < 2 {
            i += 1;
        }
    }
    Some(chars[..i].iter().collect())
}

fn cache_path(data_dir: &str, key: &str) -> PathBuf {
    let mut h = Sha1::new();
    h.update(key.as_bytes());
    let digest = hex::encode(h.finalize());
    PathBuf::from(data_dir)
        .join(CACHE_DIR_NAME)
        .join(format!("{}.json", &digest[..20]))
}

async fn read_cache(data_dir: &str, key: &str) -> Option<Value> {
    let file = cache_path(data_dir, key);
    let text = tokio::fs::read_to_string(&file).await.ok()?;
    let parsed: Value = serde_json::from_str(&text).ok()?;
    if !parsed.is_object() || parsed.get("key").and_then(|v| v.as_str()) != Some(key) {
        return None;
    }
    let fetched = match parsed.get("fetchedAt") {
        None | Some(Value::Null) => 0.0,
        Some(Value::Bool(false)) => 0.0,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) if s.is_empty() => 0.0,
        Some(v) => js_number(Some(v)),
    };
    if (now_ms() as f64 - fetched) > CACHE_TTL_MS as f64 {
        return None;
    }
    Some(parsed)
}

async fn write_cache(data_dir: &str, profile: &Value) {
    let Some(key) = profile.get("key").and_then(|v| v.as_str()) else {
        return;
    };
    let file = cache_path(data_dir, key);
    if let Some(parent) = file.parent()
        && tokio::fs::create_dir_all(parent).await.is_err()
    {
        return;
    }
    if let Ok(text) = serde_json::to_string(profile) {
        let _ = tokio::fs::write(file, text).await;
    }
}

fn fetch_text(url: &str, timeout_ms: u64) -> Option<String> {
    let agent = crate::system::with_outbound_proxy(
        ureq::AgentBuilder::new().timeout(Duration::from_millis(timeout_ms)),
    )
    .build();
    let resp = agent
        .get(url)
        .set("cookie", "over18=1; locale=zh")
        .set("user-agent", UA)
        .call()
        .ok()?;
    if !(200..300).contains(&resp.status()) {
        return None;
    }
    let mut text = String::new();
    use std::io::Read;
    resp.into_reader()
        .take(8 * 1024 * 1024)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

fn prof_str(prof: &Map<String, Value>, key: &str) -> Value {
    match prof.get(key) {
        Some(Value::String(s)) => Value::String(s.clone()),
        Some(Value::Number(n)) => json!(n.as_i64().unwrap_or(0)),
        _ => Value::Null,
    }
}

async fn fetch_actor_profile(data_dir: &str, name: &str) -> Option<Value> {
    fetch_actor_profile_opts(data_dir, name, true, 8000).await
}

pub(crate) async fn fetch_actor_profile_opts(
    data_dir: &str,
    name: &str,
    with_javdb: bool,
    timeout: u64,
) -> Option<Value> {
    let key = actor_key(name);
    if key.is_empty() {
        return None;
    }
    if let Some(cached) = read_cache(data_dir, &key).await {
        return Some(cached);
    }
    let search_url = format!(
        "https://javdb.com/search?f=actor&q={}",
        encode_uri_component(name)
    );
    let wiki_url = format!(
        "https://ja.wikipedia.org/wiki/{}?action=raw",
        encode_uri_component(name)
    );
    let su = search_url.clone();
    let wu = wiki_url.clone();
    let (search, wiki) = tokio::task::spawn_blocking(move || {
        let s = if with_javdb {
            fetch_text(&su, timeout)
        } else {
            None
        };
        let w = fetch_text(&wu, timeout);
        (s, w)
    })
    .await
    .ok()?;
    let mut sources: Vec<&str> = Vec::new();
    let mut avatar: Option<String> = None;
    if let Some(html) = &search
        && let Some((_pname, av)) = pick_exact_actor(html, name)
    {
        avatar = av;
        sources.push("javdb");
    }
    let prof = match &wiki {
        Some(w) if !w.is_empty() => parse_wiki_profile(w),
        _ => Map::new(),
    };
    if wiki.as_deref().is_some_and(|w| !w.is_empty()) && !prof.is_empty() {
        sources.push("jawiki");
    }
    if sources.is_empty() {
        return None;
    }
    let profile = json!({
        "key": key,
        "name": name,
        "avatarUrl": avatar,
        "birthday": prof_str(&prof, "birthday"),
        "heightCm": prof_str(&prof, "heightCm"),
        "bust": prof_str(&prof, "bust"),
        "waist": prof_str(&prof, "waist"),
        "hips": prof_str(&prof, "hips"),
        "birthplace": prof_str(&prof, "birthplace"),
        "source": sources,
        "fetchedAt": now_ms(),
    });
    write_cache(data_dir, &profile).await;
    Some(profile)
}

fn placeholder_profile(name: &str) -> Value {
    json!({
        "key": actor_key(name),
        "name": name,
        "avatarUrl": Value::Null,
        "birthday": Value::Null,
        "heightCm": Value::Null,
        "bust": Value::Null,
        "waist": Value::Null,
        "hips": Value::Null,
        "birthplace": Value::Null,
        "source": [],
        "fetchedAt": now_ms(),
    })
}

async fn jp_actor_profile(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let name = js_string(body.get("name"));
    let data_dir = state.data_dir.to_string_lossy().to_string();
    let profile = match fetch_actor_profile(&data_dir, &name).await {
        Some(p) => p,
        None => placeholder_profile(&name),
    };
    let p_name = js_string(profile.get("name"));
    let db_key = actor_key(&p_name);
    let p_avatar = profile
        .get("avatarUrl")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let profile_json = serde_json::to_string(&profile).unwrap_or_else(|_| "{}".to_string());
    let updated = now_secs();
    let res = state
        .db
        .write({
            let db_key = db_key.clone();
            let p_name = p_name.clone();
            let p_avatar = p_avatar.clone();
            let profile_json = profile_json.clone();
            move |tx| {
                tx.execute(
                    "insert into jp_actors (id, name, thumb_path, profile, updated_at) \
                     values (?1, ?2, ?3, ?4, ?5) \
                     on conflict(id) do update set \
                       name = excluded.name, thumb_path = excluded.thumb_path, \
                       profile = excluded.profile, updated_at = excluded.updated_at",
                    rusqlite::params![&db_key, &p_name, &p_avatar, &profile_json, updated],
                )?;
                Ok(())
            }
        })
        .await;
    if let Err(e) = res {
        return internal(&rid, e);
    }
    if p_avatar
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty())
    {
        let state2 = state.clone();
        let key2 = db_key.clone();
        tokio::spawn(async move {
            let _ = ensure_actor_avatar(&state2, &key2, true, 0).await;
        });
    }
    let p_key = js_string(profile.get("key"));
    let avatar_url = actor_avatar_url_of(
        &p_key,
        profile.get("avatarUrl").and_then(|v| v.as_str()),
        None,
        None,
    );
    json_ok(json!({
        "key": p_key,
        "name": p_name,
        "avatarUrl": avatar_url,
        "birthday": profile.get("birthday").cloned().unwrap_or(Value::Null),
        "heightCm": profile.get("heightCm").cloned().unwrap_or(Value::Null),
        "bust": profile.get("bust").cloned().unwrap_or(Value::Null),
        "waist": profile.get("waist").cloned().unwrap_or(Value::Null),
        "hips": profile.get("hips").cloned().unwrap_or(Value::Null),
        "birthplace": profile.get("birthplace").cloned().unwrap_or(Value::Null),
        "source": profile.get("source").cloned().unwrap_or(json!([])),
    }))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new().route("/api/v1/video/jp_actor/profile", post(jp_actor_profile))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actor_name_and_dead_thumb() {
        assert!(same_actor_name("三上悠亜", "三上悠亚"));
        assert!(same_actor_name(" Test Actor ", "testactor"));
        assert!(!same_actor_name("ab", "abc"));
        assert!(!same_actor_name("alpha", "beta"));
        assert!(is_dead_actor_thumb(""));
        assert!(is_dead_actor_thumb("C:\\Users\\x\\a.jpg"));
        assert!(is_dead_actor_thumb("file:///a.jpg"));
        assert!(!is_dead_actor_thumb("https://x/a.png?id=1&x=2"));
        assert!(is_dead_actor_thumb("https://x/a.gif"));
        assert_eq!(
            strip_tags("{{JPN}}・[[東京都|とうきょう]][[新宿区]] ''x''"),
            "とうきょう新宿区 x"
        );
    }

    #[test]
    fn wiki_profile_cases() {
        let raw = "| 身長 = 160 cm\n| スリーサイズ = B85 - 60 / 88\n| 生年月日 = 1990年1月2日\n| 出身地 = {{JPN}}・[[東京都]][[新宿区]]";
        let p = parse_wiki_profile(raw);
        assert_eq!(p["heightCm"], 160);
        assert_eq!(p["bust"], 85);
        assert_eq!(p["waist"], 60);
        assert_eq!(p["hips"], 88);
        assert_eq!(p["birthday"], "1990年1月2日");
        assert_eq!(p["birthplace"], "東京都新宿区");
        let p2 = parse_wiki_profile(
            "身長＝１５８ | スリーサイズ＝B90W58H86 | 生年月日 = 1994-3-4 | 出身地 = 大阪",
        );
        // 全角数字不被 ASCII 数字规则识别，其余字段仍按原文正则口径
        assert!(p2.get("heightCm").is_none());
        assert_eq!(p2["bust"], 90);
        assert_eq!(p2["waist"], 58);
        assert_eq!(p2["hips"], 86);
        assert_eq!(p2["birthday"], "1994-3-4");
        assert_eq!(p2["birthplace"], "大阪");
        let p3 = parse_wiki_profile("生年 = 1996");
        assert_eq!(p3["birthday"], "1996年");
    }

    #[test]
    fn pick_exact_actor_cases() {
        let html = r#"<div><a href="/actors/abc" class="x"><img src="https://img.example/a.jpg"><span>三上悠亜</span></a>
<a href="/actors/def"><img src="https://img.example/b.jpg">丸一二三</a></div>"#;
        let hit = pick_exact_actor(html, "三上悠亚").unwrap();
        assert_eq!(hit.0, "三上悠亜");
        assert_eq!(hit.1.as_deref(), Some("https://img.example/a.jpg"));
        assert!(pick_exact_actor(html, "不存在的人").is_none());
        let bad = r#"<a href="/actors/zzz"><img src="C:\\Users\\x\\a.jpg">三上悠亜</a>"#;
        let hit2 = pick_exact_actor(bad, "三上悠亚").unwrap();
        assert_eq!(hit2.1, None);
    }
}

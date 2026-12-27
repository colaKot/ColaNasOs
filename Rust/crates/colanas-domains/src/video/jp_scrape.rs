//! 日本片番号源抓取（javbus → javdb → r18.dev，可选 MetaTube）与逐源诊断。
//! 逐语义对齐 `src/modules/video/jp-scrape.ts`；网络走 ureq（继承全局代理，MetaTube 直连）。

use std::collections::HashSet;
use std::time::{Duration, Instant};

use regex_automata::meta::Regex;
use regex_automata::util::syntax;
use serde_json::Value;

pub const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/122.0.0.0 Safari/537.36";
pub const JP_SOURCE_ORDER: &[&str] = &["javbus", "javdb", "r18dev"];
const AVSOX_HOSTS: &[&str] = &[
    "https://avsox.health",
    "https://avsox.click",
    "https://avsox.monster",
];

#[derive(Clone, Debug, Default)]
pub struct JpScrapeOptions {
    pub timeout_ms: Option<u64>,
    pub order: Option<Vec<String>>,
    pub meta_tube_base: Option<String>,
    pub meta_tube_provider: Option<String>,
    pub probe: bool,
}

#[derive(Clone, Debug)]
pub struct JpResult {
    pub source: String,
    pub code: String,
    pub title: String,
    pub cover_url: Option<String>,
    pub actors: Vec<String>,
    pub tags: Vec<String>,
    pub released_at: Option<String>,
    pub studio: Option<String>,
    pub director: Option<String>,
    pub runtime_min: i64,
    pub votes: i64,
    pub score: f64,
}

#[derive(Clone, Debug)]
pub struct JpAttempt {
    pub source: String,
    pub status: &'static str,
    pub note: Option<String>,
}

#[derive(Clone, Debug)]
pub struct JpTrace {
    pub hit: Option<JpResult>,
    pub attempts: Vec<JpAttempt>,
    pub reason: &'static str,
}

#[derive(Clone, Debug)]
pub struct JpSourceProbe {
    pub source: String,
    pub ok: bool,
    pub status: &'static str,
    pub ms: u64,
    pub note: Option<String>,
}

fn compile_re(pattern: &str, ci: bool) -> Option<Regex> {
    let cfg = syntax::Config::new().case_insensitive(ci);
    Regex::builder().syntax(cfg).build(pattern).ok()
}

fn cap1(text: &str, pattern: &str, ci: bool) -> Option<String> {
    let re = compile_re(pattern, ci)?;
    let mut caps = re.create_captures();
    re.captures(text, &mut caps);
    let sp = caps.get_group(1)?;
    Some(text[sp.start..sp.end].to_string())
}

fn first_meta(html: &str, patterns: &[&str]) -> Option<String> {
    for p in patterns {
        if let Some(v) = cap1(html, p, true) {
            let t = v.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    None
}

fn strip_tags_ws(s: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in s.chars() {
        if c == '<' {
            in_tag = true;
            out.push(' ');
        } else if c == '>' {
            in_tag = false;
        } else if !in_tag {
            out.push(c);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn decode_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
}

pub fn code_key(text: &str) -> String {
    text.to_ascii_uppercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect()
}

fn absolute_url(base: &str, href: &str) -> String {
    if href.starts_with("http://") || href.starts_with("https://") {
        return href.to_string();
    }
    let b = if base.ends_with('/') {
        base.to_string()
    } else {
        format!("{base}/")
    };
    url::Url::parse(&b)
        .ok()
        .and_then(|u| u.join(href).ok())
        .map(|u| u.to_string())
        .unwrap_or_else(|| href.to_string())
}

fn agent_for(timeout_ms: u64, direct: bool) -> ureq::Agent {
    let mut b = ureq::AgentBuilder::new()
        .timeout(Duration::from_millis(timeout_ms))
        .redirects(10)
        .user_agent(BROWSER_UA);
    if !direct {
        let p = crate::system::effective_proxy();
        if !p.is_empty()
            && let Ok(proxy) = ureq::Proxy::new(&p)
        {
            b = b.proxy(proxy);
        }
    }
    b.build()
}

fn fetch_with(
    url: &str,
    source: &str,
    timeout_ms: u64,
    direct: bool,
    extra_cookie: Option<&str>,
) -> (Option<String>, u16) {
    let agent = agent_for(timeout_ms, direct);
    let accept = if source == "r18dev" || source == "metatube" {
        "application/json, text/html, */*"
    } else {
        "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8"
    };
    let lang = if source == "r18dev" {
        "ja,en;q=0.8,zh;q=0.5"
    } else {
        "zh-CN,zh;q=0.9,ja;q=0.8,en;q=0.7"
    };
    let mut req = agent
        .get(url)
        .set("Accept", accept)
        .set("Accept-Language", lang);
    let cookie = match source {
        "javbus" | "avsox" => Some("age=verified; existmag=mag; dv=1".to_string()),
        "javdb" => {
            let c = extra_cookie.unwrap_or("");
            if c.is_empty() {
                Some("over18=1; locale=zh".to_string())
            } else {
                Some(format!("{c}; over18=1; locale=zh"))
            }
        }
        _ => None,
    };
    if let Some(c) = cookie {
        req = req.set("Cookie", &c);
    }
    if source == "javdb" {
        req = req.set("Referer", "https://javdb.com/");
    }
    match req.call() {
        Ok(resp) => {
            let status = resp.status();
            match resp.into_string() {
                Ok(text) => (Some(text), status),
                Err(_) => (None, 0),
            }
        }
        Err(ureq::Error::Status(status, _)) => (None, status),
        Err(_) => (None, 0),
    }
}

pub fn pick_exact_code_link(html: &str, code: &str) -> Option<String> {
    let norm = code_key(code);
    let re = compile_re(r#"<a[^>]+href="([^"]+)"[^>]*>([\s\S]{0,200}?)</a>"#, true)?;
    for caps in re.captures_iter(html) {
        let (Some(href_sp), Some(text_sp)) = (caps.get_group(1), caps.get_group(2)) else {
            continue;
        };
        let href = &html[href_sp.start..href_sp.end];
        let text = code_key(&strip_tags_ws(&html[text_sp.start..text_sp.end]));
        if !norm.is_empty()
            && text.contains(&norm)
            && (href.contains("/v/") || href.contains("/movie/"))
        {
            return Some(absolute_url("https://javdb.com/", href));
        }
    }
    None
}

fn page_has_code(html: &str, code: &str) -> bool {
    let key = code_key(code);
    if key.is_empty() {
        return false;
    }
    let head: String = html.chars().take(4000).collect();
    if let Some(title) = cap1(&head, r"<title[^>]*>([\s\S]{0,200}?)</title>", true)
        && code_key(&title).contains(&key)
    {
        return true;
    }
    if let Some(h3) = cap1(&head, r"<h3[^>]*>([\s\S]{0,200}?)</h3>", true)
        && code_key(&h3).contains(&key)
    {
        return true;
    }
    false
}

pub fn parse_votes(html: &str) -> i64 {
    let pats = [
        r"由\s*([\d,]{1,9})\s*人\s*(?:評價|评价|評分|评分)",
        r"([\d,]{1,9})\s*人\s*(?:評價|评价|評分|评分)",
    ];
    for p in pats {
        if let Some(v) = cap1(html, p, true) {
            let n: i64 = v.replace(',', "").parse().unwrap_or(0);
            if n > 0 {
                return n;
            }
        }
    }
    0
}

pub fn parse_score(html: &str) -> f64 {
    let pats = [
        r"([\d.]{1,4})\s*分(?:,|\s|<)",
        r#""ratingValue"\s*:\s*"?([\d.]+)"#,
    ];
    for p in pats {
        if let Some(v) = cap1(html, p, true)
            && let Ok(n) = v.trim().parse::<f64>()
            && n.is_finite()
            && n > 0.0
            && n <= 10.0
        {
            return (n * 100.0).round() / 100.0;
        }
    }
    0.0
}

fn cover_base(source: &str) -> &'static str {
    if source == "javbus" {
        "https://www.javbus.com"
    } else if source == "avsox" {
        AVSOX_HOSTS[0]
    } else {
        "https://javdb.com"
    }
}

fn push_unique(out: &mut Vec<String>, seen: &mut HashSet<String>, raw: &str, limit: usize) {
    let t = decode_entities(raw).trim().to_string();
    if t.is_empty() || out.len() >= limit {
        return;
    }
    if seen.insert(t.clone()) {
        out.push(t);
    }
}

fn re_replace_all(text: &str, re: &Regex, replacement: &str) -> String {
    let mut out = String::new();
    let mut last = 0usize;
    for m in re.find_iter(text) {
        out.push_str(&text[last..m.start()]);
        out.push_str(replacement);
        last = m.end();
    }
    out.push_str(&text[last..]);
    out
}

fn regex_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if "\\.^$|?*+()[]{}".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

pub fn parse_detail(html: &str, source: &str, code: &str) -> Option<JpResult> {
    let raw_title = decode_entities(&first_meta(
        html,
        &[
            r#"<h2[^>]*class="[^"]*title[^"]*"[^>]*>([\s\S]*?)</h2>"#,
            r"<title>([\s\S]*?)</title>",
        ],
    )?);
    let mut title = strip_tags_ws(&raw_title);
    if let Some(re) = compile_re(r"\s*[-|｜]\s*(JavBus|JavDB|AVSOX|javdb\.com)\s*$", true) {
        title = re_replace_all(&title, &re, "");
    }
    if let Some(re) = compile_re(&format!(r"^{}\s*[-–—]?\s*", regex_escape(code)), true) {
        title = re_replace_all(&title, &re, "");
    }
    let title = title.trim().to_string();
    if title.is_empty() {
        return None;
    }
    let cover_raw = first_meta(
        html,
        &[
            r#"<a[^>]+class="[^"]*bigImage[^"]*"[^>]+href="([^"]+)""#,
            r#"<meta[^>]+property="og:image"[^>]+content="([^"]+)""#,
            r#"<img[^>]+class="[^"]*video-cover[^"]*"[^>]+src="([^"]+)""#,
            r#"<img[^>]+id="[^"]*sample-watermark[^"]*"[^>]+src="([^"]+)""#,
        ],
    );
    let cover_url = cover_raw.and_then(|c| {
        let c = decode_entities(&c);
        if c.starts_with("http://") || c.starts_with("https://") {
            Some(c)
        } else {
            let abs = absolute_url(cover_base(source), &c);
            if abs.starts_with("http") {
                Some(abs)
            } else {
                None
            }
        }
    });
    let mut actors = Vec::new();
    let mut actor_seen = HashSet::new();
    for p in [
        r#"/actors?/[^"]+"[^>]*>([^<]{1,40})<"#,
        r#"/star/[^"]*"[^>]*?(?:title="([^"]{1,40})"|>([^<]{1,40})<)"#,
    ] {
        let Some(re) = compile_re(p, true) else {
            continue;
        };
        for caps in re.captures_iter(html) {
            let g = caps.get_group(1).or_else(|| caps.get_group(2));
            if let Some(sp) = g {
                push_unique(&mut actors, &mut actor_seen, &html[sp.start..sp.end], 20);
            }
        }
    }
    let mut tags = Vec::new();
    let mut tag_seen = HashSet::new();
    for p in [
        r#"/tags?/[^"]+"[^>]*>([^<]{1,40})<"#,
        r#"/genre/[^"]*"[^>]*>([^<]{1,40})<"#,
    ] {
        let Some(re) = compile_re(p, true) else {
            continue;
        };
        for caps in re.captures_iter(html) {
            if let Some(sp) = caps.get_group(1) {
                push_unique(&mut tags, &mut tag_seen, &html[sp.start..sp.end], 20);
            }
        }
    }
    let released_at = first_meta(html, &[r"(\d{4}-\d{2}-\d{2})", r"(\d{4}/\d{2}/\d{2})"])
        .map(|d| d.replace('/', "-"));
    let studio = cap1(html, r#"/studio/[^"]*"[^>]*>([^<]{1,60})<"#, true)
        .map(|s| decode_entities(&s).trim().to_string())
        .filter(|s| !s.is_empty());
    let director = cap1(html, r#"/director/[^"]*"[^>]*>([^<]{1,40})<"#, true)
        .map(|s| decode_entities(&s).trim().to_string())
        .filter(|s| !s.is_empty());
    let runtime_min = cap1(html, r"(\d{2,4})\s*(?:分鐘|分钟|分|min)", true)
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    Some(JpResult {
        source: source.to_string(),
        code: code.to_string(),
        title: title.chars().take(200).collect(),
        cover_url,
        actors,
        tags,
        released_at,
        studio,
        director,
        runtime_min,
        votes: parse_votes(html),
        score: parse_score(html),
    })
}

pub fn parse_r18dev(json: &Value, code: &str) -> Option<JpResult> {
    let want = code_key(code);
    if want.is_empty() {
        return None;
    }
    let dvd = json
        .get("dvd_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let cid = json
        .get("content_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if !code_key(&dvd).is_empty() {
        if code_key(&dvd) != want {
            return None;
        }
    } else {
        let compact: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        let re = compile_re(r"^([A-Za-z]+)-?(\d+)$", false)?;
        let mut caps = re.create_captures();
        re.captures(&compact, &mut caps);
        let (Some(a), Some(b)) = (caps.get_group(1), caps.get_group(2)) else {
            return None;
        };
        let letter = compact[a.start..a.end].to_ascii_uppercase();
        let number = &compact[b.start..b.end];
        let ck = code_key(&cid);
        if !ck.contains(&letter) || !ck.contains(number) {
            return None;
        }
    }
    let title = json
        .get("title_ja")
        .and_then(Value::as_str)
        .or_else(|| json.get("title").and_then(Value::as_str))
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if title.is_empty() {
        return None;
    }
    let names = |key: &str| -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        if let Some(arr) = json.get(key).and_then(Value::as_array) {
            for a in arr {
                let n = a.get("name").and_then(Value::as_str).unwrap_or("").trim();
                push_unique(&mut out, &mut seen, n, 20);
            }
        }
        out
    };
    let cover = json
        .get("images")
        .and_then(|v| v.get("jacket_image"))
        .and_then(|v| {
            v.get("large2")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .or_else(|| v.get("large").and_then(Value::as_str))
        })
        .map(|s| s.trim().to_string())
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"));
    let runtime_min = json
        .get("runtime_minutes")
        .and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .map(|n| n as i64)
        .unwrap_or(0);
    let released_at = json
        .get("release_date")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let studio = json
        .get("maker")
        .and_then(|v| v.get("name"))
        .and_then(Value::as_str)
        .map(|s| s.to_string());
    let director = json
        .get("director")
        .and_then(Value::as_str)
        .map(|s| s.to_string());
    Some(JpResult {
        source: "r18dev".to_string(),
        code: code.to_string(),
        title: title.chars().take(200).collect(),
        cover_url: cover,
        actors: names("actresses"),
        tags: names("categories"),
        released_at,
        studio,
        director,
        runtime_min,
        votes: 0,
        score: 0.0,
    })
}

fn json_name(x: &Value) -> String {
    match x {
        Value::String(s) => s.trim().to_string(),
        Value::Null => String::new(),
        other => other
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string(),
    }
}

pub fn parse_metatube(m: &Value, code: &str, _provider: &str) -> Option<JpResult> {
    let num = m
        .get("number")
        .and_then(Value::as_str)
        .or_else(|| m.get("id").and_then(Value::as_str))
        .unwrap_or("")
        .trim();
    if !num.is_empty() && !code_key(num).is_empty() && code_key(num) != code_key(code) {
        return None;
    }
    let title = ["title_ja", "title", "name"]
        .iter()
        .find_map(|k| m.get(*k).and_then(Value::as_str))
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if title.is_empty() {
        return None;
    }
    let pick_names = |key: &str| -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        if let Some(arr) = m.get(key).and_then(Value::as_array) {
            for x in arr {
                push_unique(&mut out, &mut seen, &json_name(x), 20);
            }
        }
        out
    };
    let cover = ["big_cover_url", "cover_url", "poster_url"]
        .iter()
        .find_map(|k| m.get(*k).and_then(Value::as_str))
        .unwrap_or("")
        .trim()
        .to_string();
    let cover_url = if cover.starts_with("http://") || cover.starts_with("https://") {
        Some(cover)
    } else {
        None
    };
    let runtime_min = ["runtime", "runtime_minutes"]
        .iter()
        .find_map(|k| {
            m.get(*k).and_then(|v| {
                v.as_f64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
            })
        })
        .unwrap_or(0.0) as i64;
    let released_at = ["release_date", "releaseDate"]
        .iter()
        .find_map(|k| m.get(*k).and_then(Value::as_str))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    Some(JpResult {
        source: "metatube".to_string(),
        code: code.to_string(),
        title: title.chars().take(200).collect(),
        cover_url,
        actors: pick_names("actors"),
        tags: pick_names("genres"),
        released_at,
        studio: ["maker", "studio"]
            .iter()
            .find_map(|k| m.get(*k).and_then(Value::as_str))
            .map(|s| s.to_string()),
        director: m
            .get("director")
            .and_then(Value::as_str)
            .map(|s| s.to_string()),
        runtime_min,
        votes: 0,
        score: 0.0,
    })
}

fn search_url(source: &str, code: &str) -> String {
    let q = crate::discover_remote::encode_uri_component(code);
    match source {
        "javdb" => format!("https://javdb.com/search?q={q}&f=all"),
        "javbus" => format!("https://www.javbus.com/{q}"),
        "r18dev" => format!("https://r18.dev/videos/vod/movies/detail/-/dvd_id={q}/json"),
        _ => format!("{}/cn/search/{q}", AVSOX_HOSTS[0]),
    }
}

struct JavdbState {
    cookie: String,
    blocked: bool,
}

fn javdb_state() -> &'static std::sync::Mutex<JavdbState> {
    static S: std::sync::OnceLock<std::sync::Mutex<JavdbState>> = std::sync::OnceLock::new();
    S.get_or_init(|| {
        std::sync::Mutex::new(JavdbState {
            cookie: String::new(),
            blocked: false,
        })
    })
}

fn ensure_javdb_cookie(timeout_ms: u64) -> String {
    {
        let g = javdb_state().lock().unwrap_or_else(|e| e.into_inner());
        if !g.cookie.is_empty() {
            return g.cookie.clone();
        }
    }
    let agent = agent_for(timeout_ms, false);
    let mut cookie = String::new();
    if let Ok(resp) = agent
        .get("https://javdb.com/")
        .set(
            "Accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        )
        .set("Accept-Language", "zh-CN,zh;q=0.9,ja;q=0.8,en;q=0.7")
        .call()
    {
        let parts: Vec<String> = resp
            .all("set-cookie")
            .iter()
            .filter_map(|c| c.split(';').next().map(|s| s.trim().to_string()))
            .filter(|s| !s.is_empty())
            .collect();
        cookie = parts.join("; ");
    }
    if !cookie.is_empty() {
        let mut g = javdb_state().lock().unwrap_or_else(|e| e.into_inner());
        g.cookie = cookie.clone();
    }
    cookie
}

fn jail_note(source: &str, status: u16) -> Option<String> {
    Some(format!("{source} http {status}"))
}

pub fn scrape_jp_with_trace(code: &str, opts: &JpScrapeOptions) -> JpTrace {
    let clean = code.trim().to_ascii_uppercase();
    let mut attempts: Vec<JpAttempt> = Vec::new();
    if clean.is_empty() {
        return JpTrace {
            hit: None,
            attempts,
            reason: "notfound",
        };
    }
    let timeout_ms = opts.timeout_ms.unwrap_or(8000).max(1000);
    let mut order: Vec<String> = opts
        .order
        .clone()
        .unwrap_or_else(|| JP_SOURCE_ORDER.iter().map(|s| s.to_string()).collect());
    let mt_base = opts.meta_tube_base.clone().unwrap_or_default();
    if opts.order.is_none() && !mt_base.trim().is_empty() {
        order.push("metatube".to_string());
    }
    let provider = opts
        .meta_tube_provider
        .clone()
        .unwrap_or_else(|| "FANZA".to_string());
    let push = |attempts: &mut Vec<JpAttempt>,
                source: &str,
                status: &'static str,
                note: Option<String>| {
        attempts.push(JpAttempt {
            source: source.to_string(),
            status,
            note,
        });
    };

    for source in &order {
        let s = source.as_str();
        if !opts.probe && s == "javdb" {
            let g = javdb_state().lock().unwrap_or_else(|e| e.into_inner());
            if g.blocked {
                continue;
            }
        }
        if s == "metatube" {
            let base = mt_base.trim().trim_end_matches('/');
            if base.is_empty() {
                push(&mut attempts, s, "error", Some("no base".into()));
                continue;
            }
            let u = format!(
                "{}/v1/movies/search?q={}&provider={}&fallback=false",
                base,
                crate::discover_remote::encode_uri_component(&clean),
                crate::discover_remote::encode_uri_component(&provider)
            );
            let (text, status) = fetch_with(&u, "metatube", timeout_ms, true, None);
            if text.is_none() {
                push(
                    &mut attempts,
                    s,
                    if status == 404 { "notfound" } else { "error" },
                    Some(format!("mt http {status}")),
                );
                continue;
            }
            let parsed: Value =
                serde_json::from_str(&text.unwrap_or_default()).unwrap_or(Value::Null);
            let arr = parsed
                .get("data")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if arr.is_empty() {
                push(&mut attempts, s, "notfound", Some("mt empty".into()));
                continue;
            }
            if let Some(hit) = parse_metatube(&arr[0], &clean, &provider) {
                push(&mut attempts, s, "hit", None);
                return JpTrace {
                    hit: Some(hit),
                    attempts,
                    reason: "hit",
                };
            }
            push(&mut attempts, s, "notfound", Some("mt parse empty".into()));
            continue;
        }
        let url = search_url(s, &clean);
        let javdb_cookie = if s == "javdb" {
            Some(ensure_javdb_cookie(timeout_ms))
        } else {
            None
        };
        let (first_text, first_status) =
            fetch_with(&url, s, timeout_ms, false, javdb_cookie.as_deref());
        let Some(list) = first_text else {
            let st = if first_status == 404 {
                "notfound"
            } else {
                "error"
            };
            push(&mut attempts, s, st, jail_note(s, first_status));
            continue;
        };
        if s == "javdb" {
            let head: String = list.chars().take(3000).collect();
            let login_re = compile_re(r"<title>\s*登入|/log-?in|sign\s*in\s*-\s*javdb", true);
            if let Some(re) = login_re
                && re.is_match(&head)
            {
                let mut g = javdb_state().lock().unwrap_or_else(|e| e.into_inner());
                g.blocked = true;
                drop(g);
                push(&mut attempts, s, "error", Some("login wall".into()));
                continue;
            }
        }
        if s == "javbus" {
            if !page_has_code(&list, &clean) {
                push(&mut attempts, s, "notfound", Some("no code on page".into()));
                continue;
            }
            if let Some(hit) = parse_detail(&list, s, &clean) {
                push(&mut attempts, s, "hit", None);
                return JpTrace {
                    hit: Some(hit),
                    attempts,
                    reason: "hit",
                };
            }
            push(&mut attempts, s, "notfound", Some("parse empty".into()));
            continue;
        }
        if s == "r18dev" {
            let Ok(json) = serde_json::from_str::<Value>(&list) else {
                push(&mut attempts, s, "error", Some("non-JSON".into()));
                continue;
            };
            if let Some(hit) = parse_r18dev(&json, &clean) {
                push(&mut attempts, s, "hit", None);
                return JpTrace {
                    hit: Some(hit),
                    attempts,
                    reason: "hit",
                };
            }
            push(
                &mut attempts,
                s,
                "notfound",
                Some("r18 404/mismatch".into()),
            );
            continue;
        }
        let Some(href) = pick_exact_code_link(&list, &clean) else {
            push(&mut attempts, s, "notfound", Some("no link".into()));
            continue;
        };
        let (detail_text, detail_status) =
            fetch_with(&href, s, timeout_ms, false, javdb_cookie.as_deref());
        let Some(detail) = detail_text else {
            let st = if detail_status == 404 {
                "notfound"
            } else {
                "error"
            };
            push(
                &mut attempts,
                s,
                st,
                Some(format!("detail http {detail_status}")),
            );
            continue;
        };
        if let Some(hit) = parse_detail(&detail, s, &clean)
            && page_has_code(&detail, &clean)
        {
            push(&mut attempts, s, "hit", None);
            return JpTrace {
                hit: Some(hit),
                attempts,
                reason: "hit",
            };
        }
        push(&mut attempts, s, "notfound", Some("detail mismatch".into()));
    }
    let javbus = attempts.iter().find(|a| a.source == "javbus");
    let reason = if javbus.map(|a| a.status) == Some("error") {
        "network"
    } else if attempts.iter().any(|a| a.status == "notfound") {
        "notfound"
    } else {
        "network"
    };
    JpTrace {
        hit: None,
        attempts,
        reason,
    }
}

pub fn probe_jp_sources(code: &str, opts: &JpScrapeOptions) -> Vec<JpSourceProbe> {
    let mut order: Vec<String> = opts
        .order
        .clone()
        .unwrap_or_else(|| JP_SOURCE_ORDER.iter().map(|s| s.to_string()).collect());
    if opts
        .meta_tube_base
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
    {
        order.push("metatube".to_string());
    }
    let mut out = Vec::new();
    for source in order {
        let started = Instant::now();
        let mut sub = opts.clone();
        sub.order = Some(vec![source.clone()]);
        sub.probe = true;
        let trace = scrape_jp_with_trace(code, &sub);
        let attempt = trace.attempts.iter().find(|a| a.source == source);
        let status = attempt.map(|a| a.status).unwrap_or("skipped");
        out.push(JpSourceProbe {
            source: source.clone(),
            ok: trace.hit.is_some(),
            status,
            ms: started.elapsed().as_millis() as u64,
            note: attempt.and_then(|a| a.note.clone()).or_else(|| {
                if source == "javdb" && trace.hit.is_none() {
                    Some("本进程内已判定登录墙（重启服务后可再测）".to_string())
                } else {
                    None
                }
            }),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_key_and_parsers() {
        assert_eq!(code_key("mide-727"), "MIDE727");
        assert_eq!(parse_votes("由 4,838 人評價"), 4838);
        assert!((parse_score("4.21分,") - 4.21).abs() < 1e-9);
        let html = r#"<title>MIDE-727 测试标题 - JavBus</title><a class="bigImage" href="https://x/c.jpg"></a><a href="/star/1" title="演员A"></a><a href="/genre/1">剧情</a><span>2024-01-02</span><a href="/studio/1">S1</a><a href="/director/1">导演A</a> 120分钟"#;
        let r = parse_detail(html, "javbus", "MIDE-727").unwrap();
        assert_eq!(r.title, "测试标题");
        assert_eq!(r.actors, vec!["演员A"]);
        assert_eq!(r.tags, vec!["剧情"]);
        assert_eq!(r.released_at.as_deref(), Some("2024-01-02"));
        assert_eq!(r.runtime_min, 120);
    }

    #[test]
    fn r18_requires_exact_code() {
        let j =
            serde_json::json!({"dvd_id":"ABF-030","title_ja":"标题","actresses":[{"name":"A"}]});
        assert!(parse_r18dev(&j, "ABF-030").is_some());
        assert!(parse_r18dev(&j, "ABF-031").is_none());
    }
}

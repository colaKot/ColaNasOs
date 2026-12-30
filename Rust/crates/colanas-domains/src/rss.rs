#![allow(
    clippy::while_let_on_iterator,
    clippy::type_complexity,
    clippy::collapsible_if,
    clippy::explicit_into_iter_loop,
    clippy::needless_borrow,
    clippy::explicit_auto_deref
)]
//! rss 域（迁移自 `src/modules/rss/index.ts`）：16 条路由。
//!
//! 订阅源（URL / 内联 XML）、条目解析与列表、条目状态确认/拒绝、下载台账、自动下载规则。
//! PT/transmission 加种联动（P3-T5 起）直连 `pt::shared::resolve_transmission` + `pt::transmission`：
//! 直链由内核代抓 .torrent 以 metainfo 提交，加种成功写 pt_downloads 台账（rss: 幂等键 + rss_entry_id）。

use std::sync::{Arc, Once};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::{get, post};
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::js_number;
use colanas_http::meta::RouteMeta;
use colanas_http::query::parse_query;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::{AuthUser, KernelState};
use colanas_http::{body_json, request_id_of};
use regex_automata::meta::Regex;
use regex_automata::util::syntax;
use rusqlite::params;
use serde_json::{Value, json};
use url::Url;

use crate::integrations::js_to_string;

const MAX_XML: usize = 8 * 1024 * 1024;
const ERROR_SCHEMAS_400: &[u16] = &[400];
const ERROR_SCHEMAS_400_404: &[u16] = &[400, 404];
const ERROR_SCHEMAS_404: &[u16] = &[404];

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn rand_b64url(n: usize) -> String {
    use base64::Engine as _;
    let mut buf: Vec<u8> = Vec::new();
    while buf.len() < n {
        buf.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    buf.truncate(n);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf)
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

fn field_str(body: &Value, key: &str) -> String {
    js_to_string(body.get(key))
}

// ---------------------------------------------------------------------------
// 正则辅助（regex-automata meta；大小写不敏感用于 match，同 TS RegExp /i）
// ---------------------------------------------------------------------------

fn compile_re(pattern: &str, case_insensitive: bool) -> Option<Regex> {
    let cfg = syntax::Config::new().case_insensitive(case_insensitive);
    Regex::builder().syntax(cfg).build(pattern).ok()
}

fn capture_span(text: &str, re: &Regex, group: usize) -> Option<String> {
    let mut caps = re.create_captures();
    re.captures(text, &mut caps);
    let sp = caps.get_group(group)?;
    Some(text[sp.start..sp.end].to_string())
}

fn replace_all_capture(text: &str, re: &Regex, group: usize, with: &str) -> String {
    let mut out = String::new();
    let mut last = 0usize;
    for caps in re.captures_iter(text) {
        let Some(sp) = caps.get_group(group) else {
            continue;
        };
        let Some(whole) = caps.get_group(0) else {
            continue;
        };
        out.push_str(&text[last..whole.start]);
        out.push_str(&text[sp.start..sp.end]);
        let _ = with;
        last = whole.end;
    }
    out.push_str(&text[last..]);
    out
}

fn replace_all_span(text: &str, re: &Regex, replacement: &str) -> String {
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

fn slice_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

// ---------------------------------------------------------------------------
// XML / RSS 解析（对齐 parseRss / torrentOf / decodeEntities / stripHtml）
// ---------------------------------------------------------------------------

fn decode_entities(s: &str) -> String {
    let mut out = s.to_string();
    if let Some(re) = compile_re(r"<!\[CDATA\[([\s\S]*?)\]\]>", true) {
        out = replace_all_capture(&out, &re, 1, "");
    }
    out = out.replace("&lt;", "<");
    out = out.replace("&gt;", ">");
    out = out.replace("&quot;", "\"");
    out = out.replace("&#39;", "'");
    if let Some(re) = compile_re(r"&#(\d+);", false) {
        let mut res = String::new();
        let mut last = 0usize;
        for caps in re.captures_iter(&out) {
            let Some(whole) = caps.get_group(0) else {
                continue;
            };
            let Some(sp) = caps.get_group(1) else {
                continue;
            };
            let num: u32 = out[sp.start..sp.end].parse().unwrap_or(0);
            res.push_str(&out[last..whole.start]);
            if let Some(ch) = char::from_u32(num) {
                res.push(ch);
            }
            last = whole.end;
        }
        res.push_str(&out[last..]);
        out = res;
    }
    out = out.replace("&amp;", "&");
    out.trim().to_string()
}

fn tag_of(block: &str, name: &str) -> String {
    let pat = format!(r"<{name}[^>]*>([\s\S]*?)</{name}>");
    let Some(re) = compile_re(&pat, true) else {
        return String::new();
    };
    match capture_span(block, &re, 1) {
        Some(v) => decode_entities(&v),
        None => String::new(),
    }
}

fn strip_html(s: &str) -> String {
    let replaced = match compile_re(r"<[^>]+>", false) {
        Some(re) => replace_all_span(s, &re, " "),
        None => s.to_string(),
    };
    let decoded = decode_entities(&replaced);
    let collapsed = match compile_re(r"\s+", false) {
        Some(re) => replace_all_span(&decoded, &re, " "),
        None => decoded,
    };
    collapsed.trim().to_string()
}

fn torrent_of(block: &str, link: &str) -> (String, Option<i64>) {
    if let Some(enc_re) = compile_re(r"<enclosure\b([^>]*)\/?>", true)
        && let Some(attrs) = capture_span(block, &enc_re, 1)
    {
        let url = compile_re(r#"url\s*=\s*["']([^"']+)["']"#, true)
            .and_then(|re| capture_span(&attrs, &re, 1))
            .unwrap_or_default();
        let len = compile_re(r#"length\s*=\s*["'](\d+)["']"#, true)
            .and_then(|re| capture_span(&attrs, &re, 1))
            .and_then(|s| s.parse::<f64>().ok())
            .map(|n| {
                if n > 0.0 && n.is_finite() {
                    Some(n as i64)
                } else {
                    None
                }
            })
            .unwrap_or(None);
        if !url.is_empty() {
            return (decode_entities(&url), len);
        }
    }
    let guess = link.trim().to_string();
    if !guess.is_empty() {
        let is_magnet = compile_re(r"^magnet:", true)
            .map(|re| re.is_match(&guess))
            .unwrap_or(false);
        let is_torrent = compile_re(r"\.torrent(\?|$)", true)
            .map(|re| re.is_match(&guess))
            .unwrap_or(false);
        let is_download_path = compile_re(r"/download\b", true)
            .map(|re| re.is_match(&guess))
            .unwrap_or(false);
        if is_magnet || is_torrent || is_download_path {
            return (guess, None);
        }
        if compile_re(r"^https?://[^/]+/.*download", true)
            .map(|re| re.is_match(&guess))
            .unwrap_or(false)
        {
            return (guess, None);
        }
    }
    (String::new(), None)
}

pub struct ParsedItem {
    pub guid: String,
    pub title: String,
    pub link: String,
    pub published: Option<i64>,
    pub summary: String,
    pub enclosure_url: String,
    pub size_bytes: Option<i64>,
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn month_of(s: &str) -> Option<i64> {
    match s.to_ascii_lowercase().as_str() {
        "jan" => Some(1),
        "feb" => Some(2),
        "mar" => Some(3),
        "apr" => Some(4),
        "may" => Some(5),
        "jun" => Some(6),
        "jul" => Some(7),
        "aug" => Some(8),
        "sep" => Some(9),
        "oct" => Some(10),
        "nov" => Some(11),
        "dec" => Some(12),
        _ => None,
    }
}

fn parse_offset(tz: &str) -> i64 {
    let t = tz.trim();
    if t.is_empty()
        || t.eq_ignore_ascii_case("gmt")
        || t.eq_ignore_ascii_case("ut")
        || t.eq_ignore_ascii_case("utc")
        || t.eq_ignore_ascii_case("z")
    {
        return 0;
    }
    let bytes = t.as_bytes();
    if bytes.first() == Some(&b'+') || bytes.first() == Some(&b'-') {
        let sign = if bytes[0] == b'-' { -1 } else { 1 };
        let digits: String = t[1..].chars().filter(|c| c.is_ascii_digit()).collect();
        if digits.len() >= 4 {
            let hh: i64 = digits[0..2].parse().unwrap_or(0);
            let mm: i64 = digits[2..4].parse().unwrap_or(0);
            return sign * (hh * 3600 + mm * 60);
        }
        if digits.len() >= 2 {
            let hh: i64 = digits[0..2].parse().unwrap_or(0);
            return sign * hh * 3600;
        }
    }
    0
}

/// 解析常见日期（ISO8601 / RFC2822 RSS pubDate）；无法识别返回 None（对应 Date.parse NaN）
pub(crate) fn parse_date_ms(input: &str) -> Option<i64> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    // ISO: YYYY-MM-DD[T ]HH:MM[:SS[.sss]][Z|±HH:MM]
    if s.len() >= 10 && s.as_bytes()[4] == b'-' && s.as_bytes()[7] == b'-' {
        let y: i64 = s[0..4].parse().ok()?;
        let mo: i64 = s[5..7].parse().ok()?;
        let d: i64 = s[8..10].parse().ok()?;
        let rest = &s[10..];
        let (mut hh, mut mm, mut ss, mut ms) = (0i64, 0i64, 0i64, 0i64);
        let mut tz_sec = 0i64;
        if !rest.is_empty() {
            let rest = rest.trim_start_matches(['T', ' ']);
            let (time_part, tz_part) = match rest.find(['Z', 'z', '+']) {
                Some(i) => (&rest[..i], &rest[i..]),
                None => match rest.rfind('-') {
                    Some(i) if i > 0 => (&rest[..i], &rest[i..]),
                    _ => (rest, ""),
                },
            };
            let mut tp = time_part.split(':');
            hh = tp.next().unwrap_or("0").parse().ok()?;
            mm = tp.next().unwrap_or("0").parse().ok()?;
            let secs = tp.next().unwrap_or("0");
            if let Some((a, b)) = secs.split_once('.') {
                ss = a.parse().ok()?;
                let frac = format!("{:0<3}", slice_chars(b, 3));
                ms = frac.parse().unwrap_or(0);
            } else if !secs.is_empty() {
                ss = secs.parse().ok()?;
            }
            tz_sec = parse_offset(tz_part);
        }
        let days = days_from_civil(y, mo, d);
        let secs = days * 86400 + hh * 3600 + mm * 60 + ss - tz_sec;
        return Some(secs * 1000 + ms);
    }
    // RFC 2822: [Mon,] 02 Jan 2006 15:04:05 [GMT|+0000]
    let cleaned = s.replace(',', " ");
    let parts: Vec<&str> = cleaned.split_whitespace().collect();
    let mut idx = 0;
    if parts.len() >= 6 {
        // optional weekday
        if month_of(parts[0]).is_none() {
            idx = 1;
        }
    }
    if parts.len() >= idx + 5 {
        let d: i64 = parts[idx].parse().ok()?;
        let mo = month_of(parts[idx + 1])?;
        let y: i64 = parts[idx + 2].parse().ok()?;
        let mut tp = parts[idx + 3].split(':');
        let hh: i64 = tp.next()?.parse().ok()?;
        let mm: i64 = tp.next().unwrap_or("0").parse().ok()?;
        let ss: i64 = tp.next().unwrap_or("0").parse().ok()?;
        let tz_sec = if parts.len() > idx + 4 {
            parse_offset(parts[idx + 4])
        } else {
            0
        };
        let days = days_from_civil(y, mo, d);
        let secs = days * 86400 + hh * 3600 + mm * 60 + ss - tz_sec;
        return Some(secs * 1000);
    }
    None
}

pub struct ParsedFeed {
    pub title: String,
    pub items: Vec<ParsedItem>,
}

pub fn parse_rss(xml: &str) -> ParsedFeed {
    let channel_block = compile_re(r"<channel[^>]*>([\s\S]*?)</channel>", true)
        .and_then(|re| capture_span(xml, &re, 1))
        .unwrap_or_else(|| xml.to_string());
    let stripped = compile_re(r"<item[\s\S]*?</item>", true)
        .map(|re| replace_all_span(&channel_block, &re, ""))
        .unwrap_or_else(|| channel_block.clone());
    let title = {
        let t = tag_of(&stripped, "title");
        if t.is_empty() {
            "Untitled feed".to_string()
        } else {
            t
        }
    };
    let mut items: Vec<ParsedItem> = Vec::new();
    if let Some(re) = compile_re(r"<item[^>]*>([\s\S]*?)</item>", true) {
        for caps in re.captures_iter(xml) {
            let Some(sp) = caps.get_group(1) else {
                continue;
            };
            let block = &xml[sp.start..sp.end];
            let link = tag_of(block, "link");
            let mut guid = tag_of(block, "guid");
            if guid.is_empty() {
                guid = link.clone();
            }
            if guid.is_empty() {
                guid = tag_of(block, "title");
            }
            if guid.is_empty() {
                continue;
            }
            let mut date_str = tag_of(block, "pubDate");
            if date_str.is_empty() {
                date_str = tag_of(block, "date");
            }
            let published = if date_str.is_empty() {
                None
            } else {
                parse_date_ms(&date_str).map(|ms| ms.div_euclid(1000))
            };
            let (enclosure_url, size_bytes) = torrent_of(block, &link);
            let title_item = {
                let t = tag_of(block, "title");
                if t.is_empty() {
                    "(untitled)".to_string()
                } else {
                    t
                }
            };
            let mut summary_src = tag_of(block, "description");
            if summary_src.is_empty() {
                summary_src = tag_of(block, "summary");
            }
            let summary = slice_chars(&strip_html(&summary_src), 500);
            items.push(ParsedItem {
                guid,
                title: title_item,
                link,
                published,
                summary,
                enclosure_url,
                size_bytes,
            });
        }
    }
    ParsedFeed { title, items }
}

fn fetch_xml(url: &str) -> Result<String, String> {
    let parsed = Url::parse(url).map_err(|_| "invalid url".to_string())?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return Err(format!("unsupported protocol: {scheme}:"));
    }
    let agent = crate::system::with_outbound_proxy(
        ureq::AgentBuilder::new().timeout(Duration::from_secs(10)),
    )
    .build();
    match agent.get(url).set("user-agent", "ColaNasOs/0.1").call() {
        Ok(resp) => {
            let status = resp.status();
            if !(200..300).contains(&status) {
                return Err(format!("http {status}"));
            }
            let text = resp.into_string().map_err(|e| e.to_string())?;
            if text.chars().count() > MAX_XML {
                return Err("feed too large".to_string());
            }
            Ok(text)
        }
        Err(ureq::Error::Status(code, _)) => Err(format!("http {code}")),
        Err(e) => Err(e.to_string()),
    }
}

/// 异步调用方用：把同步 ureq 抓取放进阻塞线程池，避免阻塞 Tokio worker。
async fn fetch_xml_async(url: &str) -> Result<String, String> {
    let url_c = url.to_string();
    tokio::task::spawn_blocking(move || fetch_xml(&url_c))
        .await
        .map_err(|e| e.to_string())?
}

fn mask_url(raw: &str) -> String {
    match Url::parse(raw) {
        Ok(u) => {
            let host = match (u.host_str(), u.port()) {
                (Some(h), Some(p)) => format!("{h}:{p}"),
                (Some(h), None) => h.to_string(),
                (None, _) => String::new(),
            };
            let path = u.path();
            let path = if path.chars().count() > 24 {
                format!("{}…", slice_chars(path, 24))
            } else {
                path.to_string()
            };
            let search = u.query().map(|q| !q.is_empty()).unwrap_or(false);
            format!("{host}{path}{}", if search { "?••••" } else { "" })
        }
        Err(_) => {
            if raw.chars().count() > 40 {
                format!("{}…", slice_chars(raw, 40))
            } else {
                raw.to_string()
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 数据行与写库辅助
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct FeedRow {
    id: String,
    url: String,
    title: String,
    last_fetch: Option<i64>,
    created_at: i64,
    auto_download: i64,
    save_path: Option<String>,
    paused_default: i64,
}

fn feed_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<FeedRow> {
    Ok(FeedRow {
        id: r.get("id")?,
        url: r.get("url").unwrap_or_default(),
        title: r.get("title").unwrap_or_default(),
        last_fetch: r.get("last_fetch").unwrap_or(None),
        created_at: r.get("created_at")?,
        auto_download: r
            .get::<_, Option<i64>>("auto_download")
            .ok()
            .flatten()
            .unwrap_or(0),
        save_path: r.get("save_path").ok().flatten(),
        paused_default: r
            .get::<_, Option<i64>>("paused_default")
            .ok()
            .flatten()
            .unwrap_or(0),
    })
}

async fn load_feed(state: &Arc<KernelState>, id: &str) -> Option<FeedRow> {
    let id_c = id.to_string();
    state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare("select * from rss_feeds where id = ?1")?;
            let mut rows = stmt.query_map(params![id_c], feed_from_row)?;
            let mut out = None;
            if let Some(r) = rows.next() {
                out = Some(r?);
            }
            Ok(out)
        })
        .await
        .ok()
        .flatten()
}

async fn insert_items(state: &Arc<KernelState>, feed_id: &str, items: &[ParsedItem]) -> (i64, i64) {
    let mut added: i64 = 0;
    let mut skipped: i64 = 0;
    for it in items {
        let fid = feed_id.to_string();
        let guid = it.guid.clone();
        let existing = state
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare(
                    "select enclosure_url, size_bytes from rss_items where feed_id = ?1 and guid = ?2",
                )?;
                let mut rows = stmt.query_map(params![fid, guid], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, Option<i64>>(1)?,
                    ))
                })?;
                let mut out = None;
                if let Some(r) = rows.next() {
                    out = Some(r?);
                }
                Ok(out)
            })
            .await
            .ok()
            .flatten();
        if let Some((enc, size)) = existing {
            let enc_empty = enc.as_deref().map(|s| s.is_empty()).unwrap_or(true);
            if enc_empty && !it.enclosure_url.is_empty() {
                let fid = feed_id.to_string();
                let guid = it.guid.clone();
                let enc_url = it.enclosure_url.clone();
                let size_val = it.size_bytes.or(size);
                let _ = state
                    .db
                    .write(move |tx| {
                        tx.execute(
                            "update rss_items
                                set enclosure_url = ?1, size_bytes = coalesce(size_bytes, ?2)
                              where feed_id = ?3 and guid = ?4",
                            params![enc_url, size_val, fid, guid],
                        )?;
                        Ok(())
                    })
                    .await;
            }
            skipped += 1;
            continue;
        }
        let fid = feed_id.to_string();
        let guid = it.guid.clone();
        let title = it.title.clone();
        let link = it.link.clone();
        let published = it.published;
        let summary = it.summary.clone();
        let enclosure = if it.enclosure_url.is_empty() {
            None
        } else {
            Some(it.enclosure_url.clone())
        };
        let size_bytes = it.size_bytes;
        let res = state
            .db
            .write(move |tx| {
                tx.execute(
                    "insert into rss_items
                       (feed_id, guid, title, link, published, summary, enclosure_url, size_bytes)
                     values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        fid, guid, title, link, published, summary, enclosure, size_bytes
                    ],
                )?;
                Ok(())
            })
            .await;
        if res.is_ok() {
            added += 1;
        }
    }
    (added, skipped)
}

/// 按该源自己的设置加种：目录用 feed.save_path（空 = 下载设置里的默认目录），
/// paused 用 feed.paused_default。返回 hash（成功才写 rss_downloaded），失败返回 ''。
/// 下载器走 `resolve_transmission()`（手填 RPC → 随包内置 daemon → 本机探测）；
/// http(s) 直链由内核先抓成 .torrent 再以 metainfo 提交，抓不到再退回让下载器自己下。
async fn submit_feed_torrent(
    state: &Arc<KernelState>,
    feed: Option<&FeedRow>,
    url: &str,
    guid: &str,
    title: &str,
    uid: &str,
) -> (String, String) {
    let u = url.trim();
    if u.is_empty() {
        return (String::new(), "该条目没有种子地址".to_string());
    }
    let Some(cfg) = crate::pt::shared::resolve_transmission(state).await else {
        return (
            String::new(),
            "没探测到下载器（内置 transmission 未能启动）".to_string(),
        );
    };
    let save_path = feed.and_then(|f| f.save_path.clone()).unwrap_or_default();
    let mut dir = crate::pt::shared::normalize_dir(&save_path);
    if dir.is_empty() {
        dir = crate::pt::shared::default_download_dir(state).await;
    }
    let paused = feed.map(|f| f.paused_default == 1).unwrap_or(false);
    let opts = crate::pt::transmission::AddTorrentOpts {
        timeout_ms: None,
        download_dir: if dir.is_empty() {
            None
        } else {
            Some(dir.clone())
        },
        paused,
        metainfo: None,
    };
    let res = if u.to_lowercase().starts_with("magnet:") {
        crate::pt::transmission::add_torrent(&cfg, u, opts).await
    } else {
        let bytes = crate::pt::mteam::fetch_torrent_bytes(u, None, None, None, None).await;
        match bytes {
            Some(b) => {
                use base64::Engine;
                let mut o = opts;
                o.metainfo = Some(base64::engine::general_purpose::STANDARD.encode(&b));
                crate::pt::transmission::add_torrent(&cfg, u, o).await
            }
            None => crate::pt::transmission::add_torrent(&cfg, u, opts).await,
        }
    };
    if !res.ok {
        return (String::new(), res.message);
    }
    let hash = res.hash.clone().unwrap_or_default();
    // 顺手在 PT 台账里也记一条：下载完成时心跳会自动归档进影视库。
    // rss_entry_id 必须一起写（发现页「任务」靠它排除）；幂等键用 rss: 前缀。
    let lib = crate::pt::shared::library_of_dir(state, &dir).await;
    let feed_id = feed.map(|f| f.id.clone()).unwrap_or_default();
    let idem = format!("rss:{feed_id}:{guid}");
    let idem_c = idem.clone();
    let dup: bool = state
        .db
        .read(move |conn| {
            let mut stmt =
                conn.prepare("select 1 from pt_downloads where idempotency_key = ?1 limit 1")?;
            let mut rs = stmt.query(params![idem_c])?;
            Ok(rs.next()?.is_some())
        })
        .await
        .unwrap_or(false);
    if !dup {
        let id = rand_b64url(8);
        let uid_c = uid.to_string();
        let guid_1 = guid.to_string();
        let guid_2 = guid.to_string();
        let title_c = title.to_string();
        let url_c = u.to_string();
        let hash_c = if hash.is_empty() {
            None
        } else {
            Some(hash.clone())
        };
        let status = if paused { "paused" } else { "added" };
        let created = now_secs();
        let (lib_id, lib_type) = match lib {
            Some((lid, lt)) => (
                Some(lid),
                Some(if lt == "tv" {
                    "tv".to_string()
                } else {
                    "movie".to_string()
                }),
            ),
            None => (None, None),
        };
        let dir_c = if dir.is_empty() {
            None
        } else {
            Some(dir.clone())
        };
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "insert into pt_downloads
                       (id, uid, site_id, torrent_id, title, download_url, info_hash, status,
                        message, created_at, idempotency_key, media_id, media_type,
                        library_id, save_path, rss_entry_id)
                     values (?1, ?2, 'rss', ?3, ?4, ?5, ?6, ?7, 'RSS 自动下载', ?8, ?9, null, ?10, ?11, ?12, ?13)",
                    params![
                        id, uid_c, guid_1, title_c, url_c, hash_c, status, created, idem,
                        lib_type, lib_id, dir_c, guid_2
                    ],
                )?;
                Ok(())
            })
            .await;
    }
    (hash, res.message)
}

async fn auto_submit_pending(state: &Arc<KernelState>, feed: &FeedRow, uid: &str) -> i64 {
    let fid = feed.id.clone();
    let pending = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select i.guid, i.title, i.size_bytes, i.info_hash, i.enclosure_url
                   from rss_items i
                  where i.feed_id = ?1
                    and coalesce(i.enclosure_url, '') <> ''
                    and coalesce(i.state, 'Pending') = 'Pending'
                    and not exists (
                      select 1 from rss_downloaded d
                       where d.feed_id = i.feed_id and d.guid = i.guid
                    )
                  order by i.published desc
                  limit 10",
            )?;
            let mut rows = stmt.query_map(params![fid], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1).unwrap_or_default(),
                    r.get::<_, Option<i64>>(2).unwrap_or(None),
                    r.get::<_, Option<String>>(3).unwrap_or(None),
                    r.get::<_, Option<String>>(4).unwrap_or(None),
                ))
            })?;
            let mut out = Vec::new();
            for r in rows.by_ref() {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let mut submitted = 0i64;
    for (guid, title, size_bytes, info_hash, enclosure) in pending {
        let enc = enclosure.unwrap_or_default();
        let (hash, message) =
            submit_feed_torrent(state, Some(feed), &enc, &guid, &title, uid).await;
        if hash.is_empty() {
            tracing::warn!(feed_id = %feed.id, guid = %guid, message = %message, "rss auto download failed");
            continue;
        }
        let id = rand_b64url(8);
        let fid = feed.id.clone();
        let uid_c = uid.to_string();
        let guid_c = guid.clone();
        let title_c = if title.is_empty() {
            None
        } else {
            Some(title.clone())
        };
        let hash_c = hash.clone();
        let created = now_secs();
        let infohash_val = info_hash.clone().unwrap_or_else(|| hash.clone());
        let res = state
            .db
            .write(move |tx| {
                tx.execute(
                    "insert into rss_downloaded
                       (id, uid, feed_id, guid, info_hash, title, size_bytes,
                        enclosure_url, download_task_id, created_at)
                     values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![
                        id,
                        uid_c,
                        fid,
                        guid_c,
                        infohash_val,
                        title_c,
                        size_bytes,
                        enc,
                        hash_c,
                        created
                    ],
                )?;
                tx.execute(
                    "update rss_items set state = 'Confirmed', state_updated_at = ?1
                      where feed_id = ?2 and guid = ?3",
                    params![created, fid, guid_c],
                )?;
                Ok(())
            })
            .await;
        if res.is_ok() {
            submitted += 1;
        }
    }
    submitted
}

// ---------------------------------------------------------------------------
// 路由：订阅源
// ---------------------------------------------------------------------------

async fn feed_add(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let url_raw = field_str(&body, "url");
    let xml_raw = field_str(&body, "xml");
    if url_raw.is_empty() && xml_raw.is_empty() {
        return error_response(
            &ApiError::code(ErrorCode::BadRequest, "url or xml required"),
            &rid,
        );
    }
    let mut title = field_str(&body, "title");
    let mut parsed_xml: Option<ParsedFeed> = None;
    if !xml_raw.is_empty() {
        let parsed = parse_rss(&xml_raw);
        if title.is_empty() {
            title = parsed.title.clone();
        }
        parsed_xml = Some(parsed);
    }
    if title.is_empty() && !url_raw.is_empty() {
        match Url::parse(&url_raw) {
            Ok(u) => {
                let host = match (u.host_str(), u.port()) {
                    (Some(h), Some(p)) => format!("{h}:{p}"),
                    (Some(h), None) => h.to_string(),
                    (None, _) => String::new(),
                };
                title = host;
            }
            Err(_) => {
                return error_response(&ApiError::code(ErrorCode::BadRequest, "invalid url"), &rid);
            }
        }
    }
    let id = rand_b64url(8);
    let save_path = field_str(&body, "savePath").trim().to_string();
    let paused_default: i64 = if body.get("immediate") == Some(&Value::Bool(false)) {
        1
    } else {
        0
    };
    let created_at = now_secs();
    let id_c = id.clone();
    let url_c = url_raw.clone();
    let title_c = title.clone();
    let save_db = if save_path.is_empty() {
        None
    } else {
        Some(save_path.clone())
    };
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into rss_feeds
                   (id, url, title, last_fetch, created_at, save_path, paused_default, auto_download)
                 values (?1, ?2, ?3, null, ?4, ?5, ?6, 1)",
                params![id_c, url_c, title_c, created_at, save_db, paused_default],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    if let Some(parsed) = parsed_xml {
        insert_items(&state, &id, &parsed.items).await;
    }
    let name = if !title.is_empty() {
        title.clone()
    } else if !url_raw.is_empty() {
        url_raw.clone()
    } else {
        String::new()
    };
    json_ok(json!({
        "id": id,
        "url": url_raw,
        "title": title,
        "name": name,
        "urlMasked": mask_url(&url_raw),
        "lastFetchStatus": "",
        "lastFetch": null,
        "createdAt": now_secs(),
        "autoDownload": true,
        "savePath": save_path,
        "immediate": paused_default == 0,
    }))
}

async fn feed_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let res = state
        .db
        .read(|conn| {
            let mut stmt = conn.prepare("select * from rss_feeds order by created_at desc")?;
            let mut rows = stmt.query_map([], feed_from_row)?;
            let mut out = Vec::new();
            for r in rows.by_ref() {
                let f = r?;
                let last = f.last_fetch;
                let name = if !f.title.is_empty() {
                    f.title.clone()
                } else if !f.url.is_empty() {
                    f.url.clone()
                } else {
                    String::new()
                };
                out.push(json!({
                    "id": f.id,
                    "url": f.url,
                    "title": f.title,
                    "name": name,
                    "urlMasked": mask_url(&f.url),
                    "lastFetchStatus": if last.unwrap_or(0) != 0 { "ok" } else { "" },
                    "lastFetch": last,
                    "createdAt": f.created_at,
                    "autoDownload": f.auto_download == 1,
                    "savePath": f.save_path.unwrap_or_default(),
                    "immediate": f.paused_default == 0,
                }));
            }
            Ok(out)
        })
        .await;
    match res {
        Ok(items) => json_ok(json!({"items": items})),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

async fn feed_refresh(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id_filter = field_str(&body, "id");
    let url_arg = field_str(&body, "url");
    let xml_arg = field_str(&body, "xml");
    let rows: Vec<FeedRow> = match state
        .db
        .read({
            let idf = id_filter.clone();
            move |conn| {
                let mut out = Vec::new();
                if !idf.is_empty() {
                    let mut stmt = conn.prepare("select * from rss_feeds where id = ?1")?;
                    let mut rows = stmt.query_map(params![idf], feed_from_row)?;
                    for r in rows.by_ref() {
                        out.push(r?);
                    }
                } else {
                    let mut stmt = conn.prepare("select * from rss_feeds")?;
                    let mut rows = stmt.query_map([], feed_from_row)?;
                    for r in rows.by_ref() {
                        out.push(r?);
                    }
                }
                Ok(out)
            }
        })
        .await
    {
        Ok(r) => r,
        Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
    };
    if !id_filter.is_empty() && rows.is_empty() {
        return error_response(&ApiError::code(ErrorCode::NotFound, "feed not found"), &rid);
    }
    let mut shared_xml: Option<String> = if !xml_arg.is_empty() {
        Some(xml_arg)
    } else {
        None
    };
    if shared_xml.is_none() && !url_arg.is_empty() {
        match fetch_xml_async(&url_arg).await {
            Ok(x) => shared_xml = Some(x),
            Err(msg) => {
                return error_response(&ApiError::code(ErrorCode::BadRequest, msg), &rid);
            }
        }
    }
    let uid = uid_of(&req);
    // 多 feed 并发抓取（最多 4 路）：原来逐个 await，每个超时 10s，慢源/断网时整个刷新能拖到近 30s。
    // 结果按行号收齐后再按原顺序逐条入库/统计，对外语义不变（失败源照旧跳过）。
    let mut prefetched: std::collections::HashMap<usize, String> = std::collections::HashMap::new();
    if shared_xml.is_none() {
        use futures_util::stream::{self, StreamExt};
        let targets: Vec<(usize, String)> = rows
            .iter()
            .enumerate()
            .filter(|(_, feed)| {
                let only_first = !id_filter.is_empty() && !rows.is_empty() && feed.id != rows[0].id;
                !only_first && !feed.url.is_empty()
            })
            .map(|(idx, feed)| (idx, feed.url.clone()))
            .collect();
        let results: Vec<(usize, Option<String>)> = stream::iter(
            targets
                .into_iter()
                .map(|(idx, url)| async move { (idx, fetch_xml_async(&url).await.ok()) }),
        )
        .buffer_unordered(4)
        .collect()
        .await;
        for (idx, xml) in results {
            if let Some(x) = xml {
                prefetched.insert(idx, x);
            }
        }
    }
    let mut added = 0i64;
    let mut skipped = 0i64;
    let mut fed = 0i64;
    for (idx, feed) in rows.iter().enumerate() {
        if !id_filter.is_empty() && !rows.is_empty() && feed.id != rows[0].id {
            continue;
        }
        let mut xml = shared_xml.clone();
        if xml.is_none() {
            match prefetched.remove(&idx) {
                Some(x) => xml = Some(x),
                None => continue,
            }
        }
        let Some(xml_text) = xml else { continue };
        let parsed = parse_rss(&xml_text);
        let (a, s) = insert_items(&state, &feed.id, &parsed.items).await;
        added += a;
        skipped += s;
        fed += 1;
        let fid = feed.id.clone();
        let now = now_secs();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update rss_feeds set last_fetch = ?1 where id = ?2",
                    params![now, fid],
                )?;
                Ok(())
            })
            .await;
        if feed.auto_download == 1 {
            auto_submit_pending(&state, feed, &uid).await;
        }
    }
    if fed == 0 {
        return error_response(
            &ApiError::code(
                ErrorCode::BadRequest,
                "no feed can be refreshed (missing url)",
            ),
            &rid,
        );
    }
    json_ok(json!({"fed": fed, "added": added, "skipped": skipped}))
}

async fn item_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let query = parse_query(req.uri().query());
    let limit_raw = query
        .get("limit")
        .map(|v| js_number(Some(v)))
        .unwrap_or(50.0);
    let limit = limit_raw.clamp(1.0, 500.0) as i64;
    let feed_id: Option<String> = match query.get("feedId") {
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    };
    let state_filter: Option<String> = match query.get("state") {
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    };
    let res = state
        .db
        .read(move |conn| {
            let items = {
                let mut stmt = conn.prepare(
                    "select i.guid, i.feed_id, f.title as feed_title, i.title, i.link,
                            i.published, i.summary, i.state
                       from rss_items i join rss_feeds f on f.id = i.feed_id
                      where (?1 is null or i.feed_id = ?1)
                        and (?2 is null or i.state = ?2)
                      order by i.published desc, i.title
                      limit ?3",
                )?;
                let mut rows = stmt.query(params![feed_id, state_filter, limit])?;
                let mut out = Vec::new();
                while let Some(r) = rows.next()? {
                    let published: Option<i64> = r.get(5)?;
                    out.push(json!({
                        "guid": r.get::<_, String>(0)?,
                        "feedId": r.get::<_, String>(1)?,
                        "feedTitle": r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        "title": r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                        "link": r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                        "published": published,
                        "summary": r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                        "state": r.get::<_, Option<String>>(7)?.unwrap_or_else(|| "Pending".to_string()),
                    }));
                }
                out
            };
            let total: i64 = {
                let mut stmt = conn.prepare(
                    "select count(*) as n from rss_items
                      where (?1 is null or feed_id = ?1)
                        and (?2 is null or state = ?2)",
                )?;
                let mut rows = stmt.query(params![feed_id, state_filter])?;
                if let Some(r) = rows.next()? {
                    r.get::<_, i64>(0)?
                } else {
                    0
                }
            };
            Ok((items, total))
        })
        .await;
    match res {
        Ok((items, total)) => json_ok(json!({"items": items, "total": total})),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

async fn feed_remove(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = field_str(&body, "id");
    if id.is_empty() {
        return error_response(&ApiError::code(ErrorCode::BadRequest, "id required"), &rid);
    }
    let res = state
        .db
        .write(move |tx| {
            tx.execute("delete from rss_items where feed_id = ?1", params![id])?;
            tx.execute("delete from rss_feeds where id = ?1", params![id])?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    json_ok(json!({"ok": true}))
}

// ---------------------------------------------------------------------------
// 路由：条目状态 / 下载台账 / 源设置
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ItemRow {
    feed_id: String,
    guid: String,
    title: String,
    info_hash: Option<String>,
    size_bytes: Option<i64>,
    enclosure_url: Option<String>,
}

async fn entry_action(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let uid = uid_of(&req);
    let id = field_str(&body, "id");
    let action = field_str(&body, "action");
    let state_str = if action == "reject" {
        "Rejected"
    } else {
        "Confirmed"
    };
    let rows: Vec<ItemRow> = match state
        .db
        .read({
            let idc = id.clone();
            move |conn| {
                let mut out = Vec::new();
                let mut stmt = conn.prepare("select * from rss_items where guid = ?1")?;
                let mut rows = stmt.query_map(params![idc], |r| {
                    Ok(ItemRow {
                        feed_id: r.get("feed_id")?,
                        guid: r.get("guid")?,
                        title: r
                            .get::<_, Option<String>>("title")
                            .unwrap_or(None)
                            .unwrap_or_default(),
                        info_hash: r.get("info_hash").unwrap_or(None),
                        size_bytes: r.get("size_bytes").unwrap_or(None),
                        enclosure_url: r.get("enclosure_url").unwrap_or(None),
                    })
                })?;
                for r in rows.by_ref() {
                    out.push(r?);
                }
                if out.is_empty()
                    && let Some(sep) = idc.find(':')
                    && sep > 0
                {
                    let fid = idc[..sep].to_string();
                    let guid = idc[sep + 1..].to_string();
                    let mut stmt =
                        conn.prepare("select * from rss_items where feed_id = ?1 and guid = ?2")?;
                    let mut rows = stmt.query_map(params![fid, guid], |r| {
                        Ok(ItemRow {
                            feed_id: r.get("feed_id")?,
                            guid: r.get("guid")?,
                            title: r
                                .get::<_, Option<String>>("title")
                                .unwrap_or(None)
                                .unwrap_or_default(),
                            info_hash: r.get("info_hash").unwrap_or(None),
                            size_bytes: r.get("size_bytes").unwrap_or(None),
                            enclosure_url: r.get("enclosure_url").unwrap_or(None),
                        })
                    })?;
                    for r in rows.by_ref() {
                        out.push(r?);
                    }
                }
                Ok(out)
            }
        })
        .await
    {
        Ok(r) => r,
        Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
    };
    let now = now_secs();
    for row in &rows {
        let fid = row.feed_id.clone();
        let guid = row.guid.clone();
        let st = state_str.to_string();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update rss_items set state = ?1, state_updated_at = ?2
                      where feed_id = ?3 and guid = ?4",
                    params![st, now, fid, guid],
                )?;
                Ok(())
            })
            .await;
    }
    let mut auto_submitted = false;
    if action == "confirm" {
        for row in &rows {
            let fid = row.feed_id.clone();
            let guid = row.guid.clone();
            let dup = state
                .db
                .read(move |conn| {
                    let mut stmt = conn
                        .prepare("select 1 from rss_downloaded where feed_id = ?1 and guid = ?2")?;
                    let mut rows = stmt.query(params![fid, guid])?;
                    Ok(rows.next()?.is_some())
                })
                .await
                .unwrap_or(false);
            if dup {
                continue;
            }
            let feed = load_feed(&state, &row.feed_id).await;
            let mut hash = String::new();
            if let Some(enc) = row.enclosure_url.as_deref()
                && !enc.is_empty()
            {
                let (h, _msg) =
                    submit_feed_torrent(&state, feed.as_ref(), enc, &row.guid, &row.title, &uid)
                        .await;
                hash = h;
            }
            let dl_id = rand_b64url(8);
            let fid = row.feed_id.clone();
            let guid = row.guid.clone();
            let info_hash = row.info_hash.clone().unwrap_or_else(|| hash.clone());
            let title_val = Some(row.title.clone());
            let size_val = row.size_bytes;
            let enc_val = row.enclosure_url.clone();
            let task_val = if hash.is_empty() {
                None
            } else {
                Some(hash.clone())
            };
            let uid_c = uid.clone();
            let created = now_secs();
            let res = state
                .db
                .write(move |tx| {
                    tx.execute(
                        "insert into rss_downloaded
                           (id, uid, feed_id, guid, info_hash, title, size_bytes,
                            enclosure_url, download_task_id, created_at)
                         values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                        params![
                            dl_id, uid_c, fid, guid, info_hash, title_val, size_val, enc_val,
                            task_val, created
                        ],
                    )?;
                    Ok(())
                })
                .await;
            if res.is_ok() {
                auto_submitted = true;
            }
        }
    }
    json_ok(json!({
        "ok": true,
        "state": state_str,
        "autoSubmitted": auto_submitted,
    }))
}

async fn downloaded_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = uid_of(&req);
    let query = parse_query(req.uri().query());
    let limit_raw = query
        .get("limit")
        .map(|v| js_number(Some(v)))
        .unwrap_or(50.0);
    let limit = limit_raw.clamp(1.0, 200.0) as i64;
    let offset_raw = query
        .get("offset")
        .map(|v| js_number(Some(v)))
        .unwrap_or(0.0);
    let offset = offset_raw.max(0.0).floor() as i64;
    let keyword = match query.get("keyword") {
        Some(Value::String(s)) if !s.is_empty() => Some(format!("%{s}%")),
        _ => None,
    };
    let feed_id = match query.get("feedId") {
        Some(Value::String(s)) => s.trim().to_string(),
        _ => String::new(),
    };
    let res = state
        .db
        .read(move |conn| {
            let mut sql = String::from("select * from rss_downloaded where uid = ?1");
            let mut p: Vec<rusqlite::types::Value> = vec![uid.into()];
            if !feed_id.is_empty() {
                sql.push_str(" and feed_id = ?");
                p.push(feed_id.into());
            }
            if let Some(kw) = &keyword {
                sql.push_str(" and (title like ? or guid like ? or info_hash like ?)");
                p.push(kw.clone().into());
                p.push(kw.clone().into());
                p.push(kw.clone().into());
            }
            let count_sql = sql.replace("select *", "select count(*) as c");
            let total: i64 = {
                let mut stmt = conn.prepare(&count_sql)?;
                let mut rows = stmt.query(rusqlite::params_from_iter(p.iter()))?;
                if let Some(r) = rows.next()? {
                    r.get::<_, i64>(0)?
                } else {
                    0
                }
            };
            sql.push_str(" order by created_at desc limit ? offset ?");
            p.push(limit.into());
            p.push(offset.into());
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(p.iter()))?;
            let mut items = Vec::new();
            while let Some(r) = rows.next()? {
                items.push(json!({
                    "id": r.get::<_, String>("id")?,
                    "feedId": r.get::<_, Option<String>>("feed_id")?.unwrap_or_default(),
                    "guid": r.get::<_, Option<String>>("guid")?.unwrap_or_default(),
                    "infoHash": r.get::<_, Option<String>>("info_hash")?.unwrap_or_default(),
                    "title": r.get::<_, Option<String>>("title")?.unwrap_or_default(),
                    "sizeBytes": r.get::<_, Option<i64>>("size_bytes")?.unwrap_or(0),
                    "enclosureUrl": r.get::<_, Option<String>>("enclosure_url")?.unwrap_or_default(),
                    "downloadTaskId": r.get::<_, Option<String>>("download_task_id")?.unwrap_or_default(),
                    "createTime": r.get::<_, i64>("created_at")?,
                }));
            }
            Ok((items, total))
        })
        .await;
    match res {
        Ok((items, total)) => json_ok(json!({"items": items, "total": total})),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

async fn downloaded_delete(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let uid = uid_of(&req);
    let id = field_str(&body, "id");
    let res = state
        .db
        .write(move |tx| {
            let n = tx.execute(
                "delete from rss_downloaded where id = ?1 and uid = ?2",
                params![id, uid],
            )?;
            Ok(n)
        })
        .await;
    match res {
        Ok(n) => json_ok(json!({"ok": true, "deleted": n > 0})),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

async fn downloaded_redownload(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let uid = uid_of(&req);
    let id = field_str(&body, "id");
    let uid_c = uid.clone();
    let id_c = id.clone();
    let row = match state
        .db
        .read(move |conn| {
            let mut stmt =
                conn.prepare("select * from rss_downloaded where id = ?1 and uid = ?2")?;
            let mut rows = stmt.query_map(params![id_c, uid_c], |r| {
                Ok((
                    r.get::<_, String>("id")?,
                    r.get::<_, Option<String>>("feed_id")?.unwrap_or_default(),
                    r.get::<_, Option<String>>("guid")?.unwrap_or_default(),
                    r.get::<_, Option<String>>("info_hash")?.unwrap_or_default(),
                    r.get::<_, Option<String>>("title")?.unwrap_or_default(),
                    r.get::<_, Option<String>>("enclosure_url")?
                        .unwrap_or_default(),
                ))
            })?;
            let mut out = None;
            if let Some(r) = rows.next() {
                out = Some(r?);
            }
            Ok(out)
        })
        .await
    {
        Ok(v) => v,
        Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
    };
    let Some((row_id, feed_id, guid, info_hash_raw, title, enclosure_raw)) = row else {
        return json_ok(json!({
            "ok": false,
            "hash": "",
            "message": "台账里没有这条记录",
        }));
    };
    let feed = load_feed(&state, &feed_id).await;
    let info_hash = info_hash_raw.trim().to_string();
    let enclosure = enclosure_raw.trim().to_string();
    let mut sent = if !enclosure.is_empty() {
        submit_feed_torrent(&state, feed.as_ref(), &enclosure, &guid, &title, &uid).await
    } else {
        (String::new(), String::new())
    };
    let is_magnet = enclosure.to_lowercase().starts_with("magnet:");
    if sent.0.is_empty() && !info_hash.is_empty() && !is_magnet {
        let magnet = format!("magnet:?xt=urn:btih:{info_hash}");
        sent = submit_feed_torrent(&state, feed.as_ref(), &magnet, &guid, &title, &uid).await;
    }
    if sent.0.is_empty() {
        let msg = if !sent.1.is_empty() {
            sent.1
        } else if !enclosure.is_empty() || !info_hash.is_empty() {
            "加种失败".to_string()
        } else {
            "该条目没有种子地址".to_string()
        };
        return json_ok(json!({"ok": false, "hash": "", "message": msg}));
    }
    let hash = sent.0.clone();
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "update rss_downloaded
                    set download_task_id = ?1,
                        info_hash = coalesce(nullif(info_hash, ''), ?1)
                  where id = ?2 and uid = ?3",
                params![hash, row_id, uid],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    json_ok(json!({"ok": true, "hash": sent.0, "message": sent.1}))
}

async fn downloaded_clear(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = uid_of(&req);
    let res = state
        .db
        .write(move |tx| {
            let n = tx.execute("delete from rss_downloaded where uid = ?1", params![uid])?;
            Ok(n)
        })
        .await;
    match res {
        Ok(n) => json_ok(json!({"ok": true, "deleted": n as i64})),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

async fn feed_auto_download(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = field_str(&body, "id");
    let enabled = if body.get("enabled") == Some(&Value::Bool(true)) {
        1
    } else {
        0
    };
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "update rss_feeds set auto_download = ?1 where id = ?2",
                params![enabled, id],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    json_ok(json!({"ok": true}))
}

async fn feed_settings(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let uid = uid_of(&req);
    let id = field_str(&body, "id");
    if id.is_empty() {
        return json_ok(json!({"ok": false, "applied": 0, "message": "id required"}));
    }
    let Some(mut feed) = load_feed(&state, &id).await else {
        return json_ok(json!({"ok": false, "applied": 0, "message": "feed not found"}));
    };
    let mut applied = 0i64;
    if let Some(ad) = body.get("autoDownload").filter(|v| !v.is_null()) {
        let enabled = ad == &Value::Bool(true);
        let val = if enabled { 1 } else { 0 };
        let fid = id.clone();
        let res = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update rss_feeds set auto_download = ?1 where id = ?2",
                    params![val, fid],
                )?;
                Ok(())
            })
            .await;
        if let Err(e) = res {
            return error_response(&ApiError::internal(e.to_string()), &rid);
        }
        feed.auto_download = val;
        if enabled {
            if !feed.url.is_empty()
                && let Ok(xml) = fetch_xml_async(&feed.url).await
            {
                let parsed = parse_rss(&xml);
                insert_items(&state, &id, &parsed.items).await;
                let fid = id.clone();
                let now = now_secs();
                let _ = state
                    .db
                    .write(move |tx| {
                        tx.execute(
                            "update rss_feeds set last_fetch = ?1 where id = ?2",
                            params![now, fid],
                        )?;
                        Ok(())
                    })
                    .await;
            }
            applied += auto_submit_pending(&state, &feed, &uid).await;
        }
    }
    let immediate_opt = body.get("immediate").filter(|v| !v.is_null());
    if immediate_opt.is_none() {
        return json_ok(json!({"ok": true, "applied": applied, "message": ""}));
    }
    let immediate = immediate_opt == Some(&Value::Bool(true));
    let paused = if immediate { 0 } else { 1 };
    let fid = id.clone();
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "update rss_feeds set paused_default = ?1 where id = ?2",
                params![paused, fid],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    // 已加种种子跟着切：只动「还没下完」的，下完在做种的不去 stop（不然会把上传也停掉）。
    let fid = id.clone();
    let hashes: Vec<String> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select distinct info_hash from rss_downloaded
                  where feed_id = ?1 and coalesce(info_hash, '') <> ''",
            )?;
            let mut rs = stmt.query_map(params![fid], |r| r.get::<_, Option<String>>(0))?;
            let mut out = Vec::new();
            while let Some(r) = rs.next() {
                out.push(r?.unwrap_or_default().to_lowercase());
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    if !hashes.is_empty()
        && let Some(cfg) = crate::pt::shared::resolve_transmission(&state).await
    {
        let list = crate::pt::transmission::torrent_list(&cfg, None).await;
        let by_hash: std::collections::HashMap<String, &crate::pt::transmission::TorrentInfo> =
            list.items
                .iter()
                .map(|t| (t.hash_string.to_lowercase(), t))
                .collect();
        let ids: Vec<String> = hashes
            .iter()
            .filter_map(|h| by_hash.get(h).copied())
            .filter(|t| t.percent_done < 1.0)
            .map(|t| {
                if t.id.fract() == 0.0 {
                    format!("{}", t.id as i64)
                } else {
                    format!("{}", t.id)
                }
            })
            .collect();
        if !ids.is_empty() {
            let res = crate::pt::transmission::torrent_action(
                &cfg,
                if immediate { "start" } else { "stop" },
                &ids,
                None,
                false,
            )
            .await;
            applied = if res.ok { ids.len() as i64 } else { 0 };
        }
    }
    json_ok(json!({"ok": true, "applied": applied}))
}

// ---------------------------------------------------------------------------
// 路由：自动下载规则
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct RuleRow {
    id: String,
    uid: String,
    feed_id: String,
    title_regex: String,
}

async fn run_rule_once(state: &Arc<KernelState>, rule: &RuleRow) -> (i64, i64) {
    let feed = load_feed(state, &rule.feed_id).await;
    let items: Vec<(String, String)> = if let Some(f) = &feed
        && !f.url.is_empty()
    {
        let Ok(xml) = fetch_xml_async(&f.url).await else {
            return (0, 0);
        };
        let parsed = parse_rss(&xml);
        insert_items(state, &f.id, &parsed.items).await;
        parsed
            .items
            .into_iter()
            .map(|it| (it.guid, it.title))
            .collect()
    } else {
        let fid = rule.feed_id.clone();
        state
            .db
            .read(move |conn| {
                let mut stmt =
                    conn.prepare("select guid, title from rss_items where feed_id = ?1 limit 500")?;
                let mut rows = stmt.query_map(params![fid], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1).unwrap_or_default(),
                    ))
                })?;
                let mut out = Vec::new();
                for r in rows.by_ref() {
                    out.push(r?);
                }
                Ok(out)
            })
            .await
            .unwrap_or_default()
    };
    let re = compile_re(&rule.title_regex, true);
    let mut matched = 0i64;
    let mut created = 0i64;
    for (guid, title_raw) in &items {
        let is_hit = re.as_ref().map(|r| r.is_match(title_raw)).unwrap_or(false);
        if !is_hit {
            continue;
        }
        matched += 1;
        let rid_c = rule.id.clone();
        let guid_c = guid.clone();
        let exists = state
            .db
            .read(move |conn| {
                let mut stmt =
                    conn.prepare("select 1 from rss_rule_hits where rule_id = ?1 and guid = ?2")?;
                let mut rows = stmt.query(params![rid_c, guid_c])?;
                Ok(rows.next()?.is_some())
            })
            .await
            .unwrap_or(false);
        if exists {
            continue;
        }
        let title: String = title_raw.trim().chars().take(200).collect();
        if title.is_empty() {
            continue;
        }
        let year: Option<String> = compile_re(r"(19|20)\d{2}", false).and_then(|r| {
            r.find(title.as_str())
                .map(|m| title[m.start()..m.end()].to_string())
        });
        let season: i64 = compile_re(r"S(\d{1,2})", true)
            .and_then(|r| {
                let mut caps = r.create_captures();
                r.captures(&title, &mut caps);
                let sp = caps.get_group(1)?;
                title[sp.start..sp.end].parse::<i64>().ok()
            })
            .unwrap_or(0);
        let uid_c = rule.uid.clone();
        let title_c = title.clone();
        let dup = state
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare(
                    "select 1 from pt_subscriptions where uid = ?1 and media_title = ?2",
                )?;
                let mut rows = stmt.query(params![uid_c, title_c])?;
                Ok(rows.next()?.is_some())
            })
            .await
            .unwrap_or(false);
        if !dup {
            let sid = rand_b64url(8);
            let uid = rule.uid.clone();
            let title_ins = title.clone();
            let now = now_secs();
            let res = state
                .db
                .write(move |tx| {
                    tx.execute(
                        "insert into pt_subscriptions
                           (id, uid, media_title, media_year, season, quality, hdr,
                            audio_langs_json, resolution_order_json, min_seeders, max_size_bytes,
                            excluded_keywords_json, enabled, last_run_at, last_result, created_at, updated_at)
                         values (?1, ?2, ?3, ?4, ?5, 'all', 'all', '[]', '[]', 3, 0, '[]', 1,
                                 null, 'rss: created', ?6, ?6)",
                        params![sid, uid, title_ins, year, season, now],
                    )?;
                    Ok(())
                })
                .await;
            if res.is_ok() {
                created += 1;
            }
        }
        let rid_i = rule.id.clone();
        let guid_i = guid.clone();
        let now = now_secs();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "insert into rss_rule_hits (rule_id, guid, created_at)
                     values (?1, ?2, ?3)
                     on conflict (rule_id, guid) do nothing",
                    params![rid_i, guid_i, now],
                )?;
                Ok(())
            })
            .await;
    }
    let rid_c = rule.id.clone();
    let now = now_secs();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "update rss_rules set last_run_at = ?1 where id = ?2",
                params![now, rid_c],
            )?;
            Ok(())
        })
        .await;
    (matched, created)
}

async fn rules_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = uid_of(&req);
    let res = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select r.*, f.title as feed_title
                   from rss_rules r left join rss_feeds f on f.id = r.feed_id
                  where r.uid = ?1 order by r.created_at desc limit 200",
            )?;
            let mut rows = stmt.query_map(params![uid], |r| {
                Ok(json!({
                    "id": r.get::<_, String>("id")?,
                    "feedId": r.get::<_, String>("feed_id")?,
                    "feedTitle": r.get::<_, Option<String>>("feed_title")?.unwrap_or_default(),
                    "titleRegex": r.get::<_, String>("title_regex")?,
                    "enabled": r.get::<_, i64>("enabled")? == 1,
                    "lastRunAt": r.get::<_, Option<i64>>("last_run_at")?,
                    "createdAt": r.get::<_, i64>("created_at")?,
                }))
            })?;
            let mut out = Vec::new();
            for r in rows.by_ref() {
                out.push(r?);
            }
            Ok(out)
        })
        .await;
    match res {
        Ok(items) => json_ok(json!({"items": items})),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

async fn rules_upsert(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let uid = uid_of(&req);
    let id = field_str(&body, "id");
    let feed_id = field_str(&body, "feedId");
    let title_regex = field_str(&body, "titleRegex");
    if feed_id.is_empty() || title_regex.is_empty() {
        return error_response(
            &ApiError::code(ErrorCode::BadRequest, "feedId/titleRegex required"),
            &rid,
        );
    }
    if compile_re(&title_regex, false).is_none() {
        return error_response(
            &ApiError::code(ErrorCode::BadRequest, "invalid titleRegex"),
            &rid,
        );
    }
    let fid_c = feed_id.clone();
    let feed_exists = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare("select 1 from rss_feeds where id = ?1")?;
            let mut rows = stmt.query(params![fid_c])?;
            Ok(rows.next()?.is_some())
        })
        .await
        .unwrap_or(false);
    if !feed_exists {
        return error_response(
            &ApiError::code(ErrorCode::BadRequest, "feed not found"),
            &rid,
        );
    }
    let enabled = if body.get("enabled") == Some(&Value::Bool(false)) {
        0
    } else {
        1
    };
    if !id.is_empty() {
        let res = state
            .db
            .write(move |tx| {
                let n = tx.execute(
                    "update rss_rules
                        set feed_id = ?1, title_regex = ?2, enabled = ?3
                      where id = ?4 and uid = ?5",
                    params![feed_id, title_regex, enabled, id, uid],
                )?;
                Ok(n)
            })
            .await;
        match res {
            Ok(0) => {
                return error_response(
                    &ApiError::code(ErrorCode::NotFound, "rule not found"),
                    &rid,
                );
            }
            Ok(_) => return json_ok(json!({"ok": true})),
            Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
        }
    }
    let new_id = rand_b64url(8);
    let created = now_secs();
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into rss_rules
                   (id, uid, feed_id, title_regex, enabled, last_run_at, created_at)
                 values (?1, ?2, ?3, ?4, ?5, null, ?6)",
                params![new_id, uid, feed_id, title_regex, enabled, created],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    json_ok(json!({"ok": true}))
}

async fn rules_delete(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let uid = uid_of(&req);
    let id = field_str(&body, "id");
    let res = state
        .db
        .write(move |tx| {
            tx.execute("delete from rss_rule_hits where rule_id = ?1", params![id])?;
            tx.execute(
                "delete from rss_rules where id = ?1 and uid = ?2",
                params![id, uid],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    json_ok(json!({"ok": true}))
}

async fn rules_run(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let uid = uid_of(&req);
    let id = field_str(&body, "id");
    let rule = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare("select * from rss_rules where id = ?1 and uid = ?2")?;
            let mut rows = stmt.query_map(params![id, uid], |r| {
                Ok(RuleRow {
                    id: r.get("id")?,
                    uid: r.get::<_, String>("uid").unwrap_or_default(),
                    feed_id: r.get::<_, String>("feed_id")?,
                    title_regex: r.get::<_, String>("title_regex")?,
                })
            })?;
            let mut out = None;
            if let Some(r) = rows.next() {
                out = Some(r?);
            }
            Ok(out)
        })
        .await
        .ok()
        .flatten();
    let Some(rule) = rule else {
        return error_response(&ApiError::code(ErrorCode::NotFound, "rule not found"), &rid);
    };
    let (matched, created) = run_rule_once(&state, &rule).await;
    json_ok(json!({"matched": matched, "created": created}))
}

// ---------------------------------------------------------------------------
// 元数据 / 定时器 / 路由
// ---------------------------------------------------------------------------

fn register_metas(state: &KernelState) {
    let m = |method: &str, path: &str, meta: RouteMeta| state.register_meta(method, path, meta);
    m(
        "POST",
        "/api/v1/rss/feeds",
        RouteMeta::new("rss:write")
            .schema("rss.add_feed")
            .error_schemas(ERROR_SCHEMAS_400),
    );
    m("GET", "/api/v1/rss/feeds", RouteMeta::new("rss:read"));
    m(
        "POST",
        "/api/v1/rss/feeds/refresh",
        RouteMeta::new("rss:write")
            .schema("rss.refresh")
            .error_schemas(ERROR_SCHEMAS_400_404),
    );
    m(
        "GET",
        "/api/v1/rss/items",
        RouteMeta::new("rss:read").schema("rss.items_query"),
    );
    m(
        "POST",
        "/api/v1/rss/feeds/remove",
        RouteMeta::new("rss:write").schema("rss.id"),
    );
    m(
        "POST",
        "/api/v1/rss/entries/action",
        RouteMeta::new("rss:write").schema("rss.entry_action"),
    );
    m(
        "GET",
        "/api/v1/rss/downloaded",
        RouteMeta::new("rss:read").schema("rss.downloaded_query"),
    );
    m(
        "POST",
        "/api/v1/rss/downloaded/delete",
        RouteMeta::new("rss:write").schema("rss.id"),
    );
    m(
        "POST",
        "/api/v1/rss/downloaded/redownload",
        RouteMeta::new("rss:write").schema("rss.id"),
    );
    m(
        "POST",
        "/api/v1/rss/downloaded/clear",
        RouteMeta::new("rss:write"),
    );
    m(
        "POST",
        "/api/v1/rss/feeds/auto-download",
        RouteMeta::new("rss:write").schema("rss.feed_auto_download"),
    );
    m(
        "POST",
        "/api/v1/rss/feeds/settings",
        RouteMeta::new("rss:write").schema("rss.feed_settings"),
    );
    m("GET", "/api/v1/rss/rules", RouteMeta::new("rss:read"));
    m(
        "POST",
        "/api/v1/rss/rules/upsert",
        RouteMeta::new("rss:write")
            .schema("rss.rule_upsert")
            .error_schemas(ERROR_SCHEMAS_400_404),
    );
    m(
        "POST",
        "/api/v1/rss/rules/delete",
        RouteMeta::new("rss:write").schema("rss.id"),
    );
    m(
        "POST",
        "/api/v1/rss/rules/run",
        RouteMeta::new("rss:write")
            .schema("rss.id")
            .error_schemas(ERROR_SCHEMAS_404),
    );
}

fn ensure_rule_timer(state: &Arc<KernelState>) {
    if !state.background.enabled {
        return;
    }
    static STARTED: Once = Once::new();
    let st = state.clone();
    STARTED.call_once(move || {
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(15 * 60));
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let cutoff = now_secs() - 15 * 60;
                let rules: Vec<RuleRow> = st
                    .db
                    .read(move |conn| {
                        let mut stmt = conn.prepare(
                            "select * from rss_rules
                              where enabled = 1 and (last_run_at is null or last_run_at < ?1)
                              order by last_run_at asc limit 20",
                        )?;
                        let mut rows = stmt.query_map(params![cutoff], |r| {
                            Ok(RuleRow {
                                id: r.get("id")?,
                                uid: r.get::<_, String>("uid").unwrap_or_default(),
                                feed_id: r.get::<_, String>("feed_id")?,
                                title_regex: r.get::<_, String>("title_regex")?,
                            })
                        })?;
                        let mut out = Vec::new();
                        for r in rows.by_ref() {
                            out.push(r?);
                        }
                        Ok(out)
                    })
                    .await
                    .unwrap_or_default();
                for rule in &rules {
                    let _ = run_rule_once(&st, rule).await;
                }
            }
        });
    });
}

pub fn router(state: &Arc<KernelState>) -> Router<Arc<KernelState>> {
    register_metas(state);
    ensure_rule_timer(state);
    Router::new()
        .route("/api/v1/rss/feeds", post(feed_add).get(feed_list))
        .route("/api/v1/rss/feeds/refresh", post(feed_refresh))
        .route("/api/v1/rss/items", get(item_list))
        .route("/api/v1/rss/feeds/remove", post(feed_remove))
        .route("/api/v1/rss/entries/action", post(entry_action))
        .route("/api/v1/rss/downloaded", get(downloaded_list))
        .route("/api/v1/rss/downloaded/delete", post(downloaded_delete))
        .route(
            "/api/v1/rss/downloaded/redownload",
            post(downloaded_redownload),
        )
        .route("/api/v1/rss/downloaded/clear", post(downloaded_clear))
        .route("/api/v1/rss/feeds/auto-download", post(feed_auto_download))
        .route("/api/v1/rss/feeds/settings", post(feed_settings))
        .route("/api/v1/rss/rules", get(rules_list))
        .route("/api/v1/rss/rules/upsert", post(rules_upsert))
        .route("/api/v1/rss/rules/delete", post(rules_delete))
        .route("/api/v1/rss/rules/run", post(rules_run))
}

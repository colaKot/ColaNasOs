//! 普通影视字幕多源检索（迁移自 `src/modules/video/subtitle-normal.ts`）：
//! 片名/年份/季集解析、Assrt / OpenSubtitles / 迅雷 候选搜索与下载、格式识别与落盘。

#![allow(clippy::collapsible_if, clippy::manual_contains, dead_code)]

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::time::Duration;

use colanas_core::json_util::js_number;
use serde_json::{Value, json};
use url::Url;

use crate::video::subtitle_engine::decode_subtitle_bytes;
use crate::video::subtitle_sources_test::unzip_first_subtitle;

const UA: &str = "Mozilla/5.0 (compatible; ColaNasOs/1.0)";
const SUB_OK: i64 = 1;
const SUB_NOT_FOUND: i64 = 3;
const SUB_FAILED: i64 = 5;

const NOISE: &[&str] = &[
    "bluray",
    "blu",
    "ray",
    "bdrip",
    "brrip",
    "webrip",
    "webdl",
    "web",
    "dl",
    "hdtv",
    "hdrip",
    "dvdrip",
    "dvd",
    "remux",
    "uhd",
    "fhd",
    "hd",
    "sd",
    "hdr",
    "hdr10",
    "sdr",
    "dolby",
    "vision",
    "dv",
    "x264",
    "x265",
    "h264",
    "h265",
    "hevc",
    "avc",
    "av1",
    "aac",
    "ac3",
    "eac3",
    "dts",
    "dtshd",
    "truehd",
    "atmos",
    "flac",
    "ddp",
    "dd",
    "proper",
    "repack",
    "rerip",
    "internal",
    "limited",
    "extended",
    "unrated",
    "remastered",
    "imax",
    "fps",
    "mbps",
    "kbps",
    "chs",
    "cht",
    "gb",
    "big5",
    "chinese",
    "zh",
    "cn",
    "sc",
    "tc",
    "eng",
    "english",
    "sub",
    "subs",
    "subbed",
    "dubbed",
    "complete",
    "part",
    "vol",
    "sample",
    "trailer",
    "cd1",
    "cd2",
];

#[derive(Debug, Clone)]
pub(crate) struct ParsedName {
    pub title: String,
    pub year: i64,
    pub season: i64,
    pub episode: i64,
    pub is_episode: bool,
}

#[derive(Default, Clone)]
pub(crate) struct NormalMeta {
    pub filename: String,
    pub nfo_name: Option<String>,
    pub year: Option<i64>,
    pub imdb_id: Option<String>,
}

pub(crate) struct NormalOptions {
    pub assrt_token: String,
    pub open_subtitles_key: String,
    pub xunlei: bool,
}

pub(crate) struct NormalResult {
    pub state: i64,
    pub reason: String,
    pub provider: Option<String>,
}

fn strip_ext6(s: &str) -> String {
    if let Some(pos) = s.rfind('.') {
        let tail = &s[pos + 1..];
        if (1..=6).contains(&tail.len()) && tail.chars().all(|c| c.is_ascii_alphanumeric()) {
            return s[..pos].to_string();
        }
    }
    s.to_string()
}

fn replace_brackets(s: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let close = match chars[i] {
            '[' => Some(']'),
            '【' => Some('】'),
            '(' => Some(')'),
            '（' => Some('）'),
            _ => None,
        };
        if let Some(cl) = close {
            if let Some(rel) = chars[i + 1..].iter().position(|c| *c == cl) {
                let inner: String = chars[i + 1..i + 1 + rel].iter().collect();
                if let Some(y) = find_year(&inner) {
                    out.push(' ');
                    out.push_str(&y.to_string());
                    out.push(' ');
                } else {
                    out.push(' ');
                }
                i = i + 1 + rel + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn find_year(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    for i in 0..b.len().saturating_sub(3) {
        if i > 0 && b[i - 1].is_ascii_digit() {
            continue;
        }
        if i + 4 < b.len() && b[i + 4].is_ascii_digit() {
            continue;
        }
        // 字符串含中文等非 ASCII 字符时，字节下标可能不在字符边界上；用 get 安全切片。
        let Some(seg) = s.get(i..i + 4) else {
            continue;
        };
        if (seg.starts_with("19") || seg.starts_with("20"))
            && seg.bytes().all(|c| c.is_ascii_digit())
        {
            return seg.parse().ok();
        }
    }
    None
}

fn digit_run(chars: &[char], start: usize, min: usize, max: usize) -> Option<(i64, usize)> {
    let mut i = start;
    while i < chars.len() && chars[i].is_ascii_digit() && i - start < max {
        i += 1;
    }
    let n = i - start;
    if n < min {
        return None;
    }
    if i < chars.len() && chars[i].is_ascii_digit() {
        return None;
    }
    let num: i64 = chars[start..i].iter().collect::<String>().parse().ok()?;
    Some((num, i))
}

fn detect_se(chars: &[char]) -> Option<(usize, usize, i64, i64)> {
    // S01E02 / 01x02 / 第1集
    let mut i = 0usize;
    while i < chars.len() {
        let boundary_before =
            i == 0 || (!chars[i - 1].is_ascii_digit() && !chars[i - 1].is_alphanumeric());
        if (chars[i] == 'S' || chars[i] == 's') && boundary_before {
            if let Some((season, j)) = digit_run(chars, i + 1, 1, 2) {
                let mut k = j;
                while k < chars.len() && chars[k].is_whitespace() {
                    k += 1;
                }
                if k < chars.len() && (chars[k] == 'E' || chars[k] == 'e') {
                    if let Some((ep, end)) = digit_run(chars, k + 1, 1, 4) {
                        return Some((i, end, season, ep));
                    }
                }
            }
        }
        if i + 1 < chars.len()
            && chars[i].is_ascii_digit()
            && (chars[i + 1] == 'x' || chars[i + 1] == 'X')
        {
            if let Some((season, j)) = digit_run(chars, i, 1, 2) {
                if j == i + 1 && j < chars.len() && (chars[j] == 'x' || chars[j] == 'X') {
                    if let Some((ep, end)) = digit_run(chars, j + 1, 2, 3) {
                        return Some((i, end, season, ep));
                    }
                }
            }
        }
        if chars[i] == '第' {
            let mut k = i + 1;
            while k < chars.len() && chars[k].is_whitespace() {
                k += 1;
            }
            if let Some((ep, j)) = digit_run(chars, k, 1, 3) {
                if j < chars.len() && matches!(chars[j], '集' | '话' | '話') {
                    return Some((i, j + 1, 0, ep));
                }
            }
        }
        i += 1;
    }
    None
}

fn is_noise(w: &str) -> bool {
    let lw = w.to_lowercase();
    let lw = lw.trim_end_matches('.');
    NOISE.contains(&lw) || lw == "x264" || lw == "x265" || lw == "h264" || lw == "h265"
}

pub(crate) fn parse_media_name(meta: &NormalMeta) -> Option<ParsedName> {
    let nfo = meta.nfo_name.as_deref().unwrap_or("").trim().to_string();
    let raw = if !nfo.is_empty() {
        nfo
    } else {
        meta.filename.trim().to_string()
    };
    if raw.is_empty() {
        return None;
    }
    let mut s = replace_brackets(&strip_ext6(&raw));
    s = s.replace(['.', '_'], " ");
    let s: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.is_empty() {
        return None;
    }
    let chars: Vec<char> = s.chars().collect();
    let se = detect_se(&chars);
    let (season, episode) = se.map(|x| (x.2, x.3)).unwrap_or((0, 0));
    let year = find_year(&s).unwrap_or(0);
    let mut cut = chars.len();
    if let Some(se_hit) = se {
        cut = cut.min(se_hit.0);
    }
    // 首个噪声词截断
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i].is_ascii_alphabetic() {
            let start = i;
            let mut j = i + 1;
            while j < chars.len()
                && (chars[j].is_ascii_alphanumeric() || chars[j] == '+' || chars[j] == '.')
                && j - start < 13
            {
                j += 1;
            }
            let w: String = chars[start..j].iter().collect();
            if w.len() >= 2 && is_noise(&w) {
                cut = cut.min(start);
                break;
            }
            i = j;
            continue;
        }
        i += 1;
    }
    let mut head: String = chars[..cut].iter().collect::<String>().trim().to_string();
    // 去掉结尾的 -GROUP
    if let Some(pos) = head.rfind(['-', '–', '—']) {
        let dash_len = head[pos..].chars().next().map_or(1, char::len_utf8);
        let suffix = head[pos + dash_len..].trim();
        if (2..=24).contains(&suffix.chars().count())
            && suffix
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '@')
        {
            head = head[..pos].trim().to_string();
        }
    }
    let title = head
        .split_whitespace()
        .filter(|w| {
            let lw = w.to_lowercase();
            let lw = lw.trim_matches(['-', '_']);
            if lw.is_empty() || NOISE.contains(&lw) {
                return false;
            }
            if lw.len() == 4
                && (lw.starts_with("19") || lw.starts_with("20"))
                && lw.bytes().all(|c| c.is_ascii_digit())
            {
                return false;
            }
            let b = lw.as_bytes();
            if (b.len() == 4 || b.len() == 5)
                && b[..b.len() - 1].iter().all(|c| c.is_ascii_digit())
                && matches!(b[b.len() - 1], b'p' | b'i')
            {
                return false;
            }
            for unit in ["fps", "mbps", "kbps", "bit"] {
                if let Some(num) = lw.strip_suffix(unit) {
                    let num2 = num.strip_suffix('.').unwrap_or(num);
                    if !num2.is_empty() && num2.chars().all(|c| c.is_ascii_digit() || c == '.') {
                        return false;
                    }
                }
            }
            true
        })
        .collect::<Vec<_>>()
        .join(" ");
    if title.is_empty()
        || title
            .chars()
            .all(|c| c.is_ascii_digit() || c.is_whitespace())
    {
        return None;
    }
    let year_out = if year != 0 {
        year
    } else {
        meta.year.unwrap_or(0)
    };
    Some(ParsedName {
        title,
        year: year_out,
        season,
        episode,
        is_episode: episode > 0,
    })
}

fn norm_tokens(text: &str) -> Vec<String> {
    text.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .filter(|t| t.chars().count() > 1)
        .map(|t| t.to_string())
        .collect()
}

fn title_matches(parsed: &ParsedName, text: &str) -> bool {
    let target = norm_tokens(&parsed.title);
    if target.is_empty() {
        return false;
    }
    let cand: HashSet<String> = norm_tokens(text).into_iter().collect();
    let hit = target.iter().filter(|t| cand.contains(*t)).count();
    hit as f64 / target.len() as f64 >= 0.6
}

fn year_matches(parsed: &ParsedName, text: &str) -> bool {
    if parsed.year == 0 {
        return true;
    }
    match find_year(text) {
        None => true,
        Some(y) => (y - parsed.year).abs() <= 1,
    }
}

fn episode_matches(parsed: &ParsedName, text: &str) -> bool {
    if parsed.episode == 0 {
        return true;
    }
    let chars: Vec<char> = text.chars().collect();
    let Some(hit) = detect_se(&chars) else {
        return false;
    };
    if hit.3 != parsed.episode {
        return false;
    }
    if parsed.season != 0 && hit.2 != 0 && hit.2 != parsed.season {
        return false;
    }
    true
}

fn is_cjk(c: char) -> bool {
    ('\u{3400}'..='\u{4dbf}').contains(&c)
        || ('\u{4e00}'..='\u{9fff}').contains(&c)
        || ('\u{f900}'..='\u{faff}').contains(&c)
}

fn looks_chinese(text: &str) -> bool {
    let t = text.to_lowercase();
    if t.chars().any(is_cjk) {
        return true;
    }
    for w in [
        "chs", "cht", "zh", "chi", "chinese", "简", "繁", "中字", "双语", "国语",
    ] {
        if t.contains(w) {
            return true;
        }
    }
    false
}

fn looks_thai(text: &str) -> bool {
    let thai = text
        .chars()
        .filter(|c| ('\u{0e00}'..='\u{0e7f}').contains(c))
        .count();
    if thai < 20 {
        return false;
    }
    let cjk = text.chars().filter(|c| is_cjk(*c)).count();
    thai > cjk
}

fn detect_format(text: &str) -> Option<&'static str> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    if t.contains("-->") {
        return Some(if t.to_lowercase().starts_with("webvtt") {
            ".vtt"
        } else {
            ".srt"
        });
    }
    let low = t.to_lowercase();
    if low.contains("[script info]") && low.contains("[events]") {
        return Some(".ass");
    }
    None
}

fn buffer_to_subtitle(buf: &[u8]) -> Option<(String, &'static str)> {
    if buf.is_empty() {
        return None;
    }
    let text = if buf.len() >= 2 && buf[0] == 0x50 && buf[1] == 0x4b {
        let (_, data) = unzip_first_subtitle(buf)?;
        decode_subtitle_bytes(&data)
    } else {
        decode_subtitle_bytes(buf)
    };
    let ext = detect_format(&text)?;
    Some((text, ext))
}

fn fetch_json(
    url: &str,
    method: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> Option<Value> {
    let client = crate::system::with_outbound_proxy(
        ureq::AgentBuilder::new().timeout(Duration::from_millis(20_000)),
    )
    .build();
    let mut req = client
        .request(method, url)
        .set("user-agent", UA)
        .set("accept", "application/json");
    for (k, v) in headers {
        req = req.set(k, v);
    }
    let resp = match body {
        Some(b) => req.send_string(b),
        None => req.call(),
    };
    let resp = match resp {
        Ok(r) => r,
        Err(ureq::Error::Status(_, r)) if (200..300).contains(&r.status()) => r,
        Err(_) => return None,
    };
    if !(200..300).contains(&resp.status()) {
        return None;
    }
    let mut text = String::new();
    resp.into_reader()
        .take(4 * 1024 * 1024)
        .read_to_string(&mut text)
        .ok()?;
    serde_json::from_str(&text).ok()
}

fn fetch_buffer(url: &str) -> Option<Vec<u8>> {
    let client = crate::system::with_outbound_proxy(
        ureq::AgentBuilder::new().timeout(Duration::from_millis(30_000)),
    )
    .build();
    let resp = client.get(url).set("user-agent", UA).call().ok()?;
    if !(200..300).contains(&resp.status()) {
        return None;
    }
    let mut buf = Vec::new();
    resp.into_reader()
        .take(32 * 1024 * 1024)
        .read_to_end(&mut buf)
        .ok()?;
    Some(buf)
}

fn q(s: &str) -> String {
    encode_uri_component(s)
}

use crate::video::actor_avatars::encode_uri_component;

struct Candidate {
    provider: &'static str,
    name: String,
    chinese: bool,
    score: f64,
    payload: Value,
}

fn str_of(v: Option<&Value>) -> String {
    match v {
        Some(Value::Null) | None => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

fn search_assrt(token: &str, parsed: &ParsedName) -> Vec<Candidate> {
    let url = format!(
        "https://api.assrt.net/v1/sub/search?token={}&q={}&cnt=15&pos=0",
        q(token),
        q(&parsed.title)
    );
    let Some(json) = fetch_json(&url, "GET", &[], None) else {
        return Vec::new();
    };
    let Some(subs) = json.pointer("/sub/subs").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out: Vec<Candidate> = Vec::new();
    for it in subs {
        let id = it.get("id").map(|v| js_number(Some(v))).unwrap_or(0.0);
        if id == 0.0 || !id.is_finite() {
            continue;
        }
        let parts = ["native_name", "videoname", "title", "filename"]
            .iter()
            .filter_map(|k| {
                let s = str_of(it.get(*k));
                if s.is_empty() { None } else { Some(s) }
            })
            .collect::<Vec<_>>()
            .join(" ");
        if !title_matches(parsed, &parts)
            || !year_matches(parsed, &parts)
            || !episode_matches(parsed, &parts)
        {
            continue;
        }
        let lang = str_of(it.pointer("/lang/desc"));
        let native = str_of(it.get("native_name"));
        let chinese = looks_chinese(&lang) || looks_chinese(&native);
        let vote = it
            .get("vote_score")
            .map(|v| js_number(Some(v)))
            .unwrap_or(0.0)
            .max(0.0);
        let name = {
            let a = native;
            if !a.is_empty() {
                a
            } else {
                let v = str_of(it.get("videoname"));
                if !v.is_empty() {
                    v
                } else {
                    parsed.title.clone()
                }
            }
        };
        out.push(Candidate {
            provider: "assrt",
            name,
            chinese,
            score: vote + if chinese { 100.0 } else { 0.0 },
            payload: json!({"id": id as i64}),
        });
    }
    out.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

fn ext_of(name: &str) -> String {
    match name.rfind('.') {
        Some(p) => name[p..].to_lowercase(),
        None => String::new(),
    }
}

fn download_assrt(token: &str, id: i64) -> Option<Vec<u8>> {
    let url = format!(
        "https://api.assrt.net/v1/sub/detail?token={}&id={}",
        q(token),
        id
    );
    let json = fetch_json(&url, "GET", &[], None)?;
    let sub = json.pointer("/sub/subs/0")?;
    let files = sub
        .get("filelist")
        .and_then(|v| v.as_array())
        .map(|v| v.as_slice())
        .unwrap_or(&[]);
    let is_sub_ext = |f: &str| matches!(ext_of(f).as_str(), ".srt" | ".ass" | ".ssa" | ".vtt");
    let mut ranked: Vec<&Value> = files
        .iter()
        .filter(|f| !str_of(f.get("url")).is_empty() && is_sub_ext(&str_of(f.get("f"))))
        .collect();
    ranked.sort_by_key(|f| {
        if ext_of(&str_of(f.get("f"))) == ".srt" {
            0
        } else {
            1
        }
    });
    let mut url_out = ranked
        .first()
        .map(|f| str_of(f.get("url")))
        .unwrap_or_default();
    if url_out.is_empty() {
        url_out = str_of(sub.get("url"));
    }
    if url_out.is_empty() {
        return None;
    }
    if url_out.starts_with("http://") {
        url_out = format!("https://{}", &url_out[7..]);
    }
    fetch_buffer(&url_out)
}

fn search_opensubtitles(api_key: &str, parsed: &ParsedName) -> Vec<Candidate> {
    let mut params: Vec<(&str, String)> = vec![
        ("languages", "zh-cn,zh-tw".into()),
        ("order_by", "download_count".into()),
        ("order_direction", "desc".into()),
        (
            "type",
            if parsed.is_episode {
                "episode".into()
            } else {
                "movie".into()
            },
        ),
        ("query", parsed.title.clone()),
    ];
    if parsed.year != 0 {
        params.push(("year", parsed.year.to_string()));
    }
    if parsed.is_episode {
        if parsed.season != 0 {
            params.push(("season_number", parsed.season.to_string()));
        }
        if parsed.episode != 0 {
            params.push(("episode_number", parsed.episode.to_string()));
        }
    }
    let url = format!(
        "https://api.opensubtitles.com/api/v1/subtitles?{}",
        params
            .iter()
            .map(|(k, v)| format!("{}={}", k, q(v)))
            .collect::<Vec<_>>()
            .join("&")
    );
    let Some(json) = fetch_json(&url, "GET", &[("api-key", api_key)], None) else {
        return Vec::new();
    };
    let Some(list) = json.get("data").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out: Vec<Candidate> = Vec::new();
    for it in list {
        let at = match it.get("attributes") {
            Some(a) => a,
            None => continue,
        };
        let file_id = at
            .pointer("/files/0/file_id")
            .map(|v| js_number(Some(v)))
            .unwrap_or(0.0);
        if !file_id.is_finite() || file_id == 0.0 {
            continue;
        }
        let text = [
            str_of(at.pointer("/feature_details/title")),
            str_of(at.pointer("/feature_details/original_title")),
            str_of(at.get("release")),
            str_of(at.pointer("/files/0/file_name")),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
        if !title_matches(parsed, &text)
            || !year_matches(parsed, &text)
            || !episode_matches(parsed, &text)
        {
            continue;
        }
        let lang = str_of(at.get("language"));
        let name = {
            let f = str_of(at.pointer("/files/0/file_name"));
            if !f.is_empty() {
                f
            } else {
                let r = str_of(at.get("release"));
                if !r.is_empty() {
                    r
                } else {
                    parsed.title.clone()
                }
            }
        };
        let dl = at
            .get("download_count")
            .map(|v| js_number(Some(v)))
            .unwrap_or(0.0)
            .max(0.0);
        out.push(Candidate {
            provider: "opensubtitles",
            name,
            chinese: lang.starts_with("zh"),
            score: dl + if lang == "zh-cn" { 500.0 } else { 0.0 },
            payload: json!({"fileId": file_id as i64}),
        });
    }
    out.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

fn download_opensubtitles(api_key: &str, file_id: i64) -> Option<Vec<u8>> {
    let body = json!({"file_id": file_id, "sub_format": "srt"}).to_string();
    let json = fetch_json(
        "https://api.opensubtitles.com/api/v1/download",
        "POST",
        &[("api-key", api_key), ("content-type", "application/json")],
        Some(&body),
    )?;
    let link = str_of(json.get("link"));
    if link.is_empty() {
        None
    } else {
        fetch_buffer(&link)
    }
}

fn xunlei_url(keyword: &str) -> String {
    let mut u = Url::parse("https://api-shoulei-ssl.xunlei.com/oracle/subtitle").unwrap();
    u.query_pairs_mut().append_pair("name", keyword.trim());
    u.to_string()
}

fn subtitle_queries(parsed: &ParsedName) -> Vec<String> {
    let mut out = Vec::new();
    if parsed.is_episode {
        let season = format!("{:02}", parsed.season);
        let episode = format!("{:02}", parsed.episode);
        if parsed.season != 0 {
            out.push(format!("{} S{}E{}", parsed.title, season, episode));
        } else {
            out.push(format!("{} E{}", parsed.title, episode));
        }
    } else if parsed.year != 0 {
        out.push(format!("{} {}", parsed.title, parsed.year));
    }
    out.push(parsed.title.clone());
    out
}

fn search_xunlei(parsed: &ParsedName) -> Vec<Candidate> {
    let mut found: HashMap<String, Candidate> = HashMap::new();
    for keyword in subtitle_queries(parsed) {
        let Some(json) = fetch_json(&xunlei_url(&keyword), "GET", &[], None) else {
            continue;
        };
        let rows = match json.get("code") {
            None => json.get("data").and_then(|v| v.as_array()),
            Some(v) => {
                if js_number(Some(v)) == 0.0 {
                    json.get("data").and_then(|v| v.as_array())
                } else {
                    None
                }
            }
        };
        let Some(rows) = rows else { continue };
        for row in rows {
            let url = str_of(row.get("url")).trim().to_string();
            if url.is_empty() || found.contains_key(&url) {
                continue;
            }
            let langs: Vec<String> = row
                .get("languages")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().map(|x| str_of(Some(x))).collect())
                .unwrap_or_default();
            let words = [
                str_of(row.get("name")),
                str_of(row.get("simple_name")),
                langs.join(" "),
            ]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
            if !title_matches(parsed, &words) || !episode_matches(parsed, &words) {
                continue;
            }
            let low_name = str_of(row.get("name")).to_lowercase();
            let chinese = langs
                .iter()
                .any(|l| l.chars().any(is_cjk) || l.to_lowercase().starts_with("zh"))
                || looks_chinese(&str_of(row.get("simple_name")))
                || looks_chinese(&str_of(row.get("name")));
            let simplified = langs.iter().any(|l| l.contains('简'))
                || low_name.contains("chs")
                || low_name.contains("zh-cn")
                || low_name.contains("zh_cn");
            let name = {
                let n = str_of(row.get("name"));
                if !n.is_empty() {
                    n
                } else {
                    str_of(row.get("simple_name"))
                }
            };
            let score = (if chinese { 100.0 } else { 0.0 }) + (if simplified { 20.0 } else { 0.0 });
            found.insert(
                url.clone(),
                Candidate {
                    provider: "xunlei",
                    name,
                    chinese,
                    score,
                    payload: json!({"url": url}),
                },
            );
        }
        if !found.is_empty() {
            break;
        }
    }
    let mut out: Vec<Candidate> = found.into_values().collect();
    out.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

fn try_write_subtitle_beside(video_abs: &str, text: &str, ext: &str) -> Result<String, String> {
    let p = std::path::Path::new(video_abs);
    let dir = p.parent().unwrap_or_else(|| std::path::Path::new("."));
    let stem = p
        .file_stem()
        .map(|x| x.to_string_lossy().to_string())
        .unwrap_or_default();
    let target = dir.join(format!("{stem}{ext}"));
    std::fs::write(&target, text).map_err(|e| e.to_string())?;
    Ok(target.to_string_lossy().to_string())
}

pub(crate) fn fetch_normal_subtitle(
    abs_video: &str,
    meta: &NormalMeta,
    opts: &NormalOptions,
) -> NormalResult {
    let Some(parsed) = parse_media_name(meta) else {
        return NormalResult {
            state: 2,
            reason: "no_title".into(),
            provider: None,
        };
    };
    let mut labels: Vec<&'static str> = Vec::new();
    if !opts.assrt_token.is_empty() {
        labels.push("assrt");
    }
    if !opts.open_subtitles_key.is_empty() {
        labels.push("opensubtitles");
    }
    if opts.xunlei {
        labels.push("xunlei");
    }
    if labels.is_empty() {
        return NormalResult {
            state: SUB_FAILED,
            reason: "no_source_configured".into(),
            provider: None,
        };
    }
    let abort_on_write = |err: String| NormalResult {
        state: SUB_FAILED,
        reason: format!("write_failed: {err}"),
        provider: None,
    };
    for label in &labels {
        let buf: Option<Vec<u8>> = match *label {
            "assrt" => {
                let mut got = None;
                for c in search_assrt(&opts.assrt_token, &parsed).into_iter().take(2) {
                    if let Some(id) = c.payload.get("id").and_then(|v| v.as_i64()) {
                        if let Some(b) = download_assrt(&opts.assrt_token, id) {
                            got = Some(b);
                            break;
                        }
                    }
                }
                got
            }
            "opensubtitles" => {
                let mut got = None;
                for c in search_opensubtitles(&opts.open_subtitles_key, &parsed)
                    .into_iter()
                    .take(2)
                {
                    if let Some(id) = c.payload.get("fileId").and_then(|v| v.as_i64()) {
                        if let Some(b) = download_opensubtitles(&opts.open_subtitles_key, id) {
                            got = Some(b);
                            break;
                        }
                    }
                }
                got
            }
            _ => {
                let mut got = None;
                for c in search_xunlei(&parsed).into_iter().take(2) {
                    if let Some(url) = c.payload.get("url").and_then(|v| v.as_str()) {
                        if let Some(b) = fetch_buffer(url) {
                            got = Some(b);
                            break;
                        }
                    }
                }
                got
            }
        };
        let Some(buf) = buf else { continue };
        let Some((text, ext)) = buffer_to_subtitle(&buf) else {
            continue;
        };
        if looks_thai(&text) {
            continue;
        }
        match try_write_subtitle_beside(abs_video, &text, ext) {
            Ok(_) => {
                return NormalResult {
                    state: SUB_OK,
                    reason: "ok".into(),
                    provider: Some((*label).to_string()),
                };
            }
            Err(e) => return abort_on_write(e),
        }
    }
    NormalResult {
        state: SUB_NOT_FOUND,
        reason: format!("not_found({})", labels.join(",")),
        provider: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_name_cases() {
        let p = parse_media_name(&NormalMeta {
            filename: "Movie.Name.2024.1080p.WEB-DL.x264-GROUP.mkv".into(),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(p.title, "Movie Name");
        assert_eq!(p.year, 2024);
        assert!(!p.is_episode);
        let ep = parse_media_name(&NormalMeta {
            filename: "Show.S01E02.1080p.mkv".into(),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(ep.title, "Show");
        assert_eq!(ep.season, 1);
        assert_eq!(ep.episode, 2);
        assert!(ep.is_episode);
        assert!(
            parse_media_name(&NormalMeta {
                filename: "1080p.mkv".into(),
                ..Default::default()
            })
            .is_none()
        );
    }

    #[test]
    fn chinese_name_year_parsing_does_not_panic() {
        assert_eq!(find_year("某剧.2024.汁源"), Some(2024));
        assert_eq!(find_year("测试汁1234"), None);
        let cn = parse_media_name(&NormalMeta {
            filename: "测试汁.2023.1080p.mkv".into(),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(cn.title, "测试汁");
        assert_eq!(cn.year, 2023);
        // 长破折号也是多字节字符，截 -GROUP 时不能按 pos+1 切
        let dash = parse_media_name(&NormalMeta {
            filename: "测试汁–GROUP.mkv".into(),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(dash.title, "测试汁");
    }

    #[test]
    fn matching_and_format() {
        let p = ParsedName {
            title: "Movie Name".into(),
            year: 2024,
            season: 0,
            episode: 0,
            is_episode: false,
        };
        assert!(title_matches(&p, "Movie.Name.2024.chs"));
        assert!(!title_matches(&p, "Other"));
        assert!(year_matches(&p, "Movie 2023"));
        assert!(!year_matches(&p, "Movie 2020"));
        assert!(looks_chinese("中文字幕"));
        assert!(detect_format("1\n00:00:01,000 --> 00:00:02,000\nhi").is_some());
        assert!(detect_format("[Script Info]\n[Events]").is_some());
    }
}

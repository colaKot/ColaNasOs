//! 影视刮削编排（对齐 `src/modules/video/scrape.ts` + `tmdb.ts` 的刮削部分）：
//! 番号源优先（jp_movie）→ TMDB 搜索/详情 → 封面/背景图落地 → 写库（auto/force/refresh）
//! → 演员关联同步 → 可选 NFO 与海报/背景图旁路文件。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use colanas_core::json_util::{js_number, js_string};
use colanas_core::system_settings::read_system_settings;
use colanas_http::state::KernelState;
use regex_automata::meta::Regex;
use regex_automata::util::syntax;
use rusqlite::types::Value as SqlValue;
use serde_json::Value;

use crate::discover_remote::{TmdbConfig, fetch_image_to, is_configured, tmdb_get};
use crate::video::jp_scrape::{self as jp, JpResult, JpScrapeOptions};
use crate::video::scrape_settings::{read_settings, tmdb_config_of};

#[derive(Clone, Debug, Default)]
pub struct ScrapeOptions {
    pub mode: String,
    pub media_type: Option<String>,
    pub tmdb_id: Option<i64>,
    pub write_sidecar: Option<bool>,
}

impl ScrapeOptions {
    pub fn mode_or_auto(&self) -> &str {
        if self.mode == "force" || self.mode == "refresh" {
            &self.mode
        } else {
            "auto"
        }
    }
}

#[derive(Clone, Debug)]
pub struct ScrapeOutcome {
    pub status: &'static str,
    pub item_id: String,
    pub source: Option<String>,
    pub title: Option<String>,
    pub fields: Option<i64>,
    pub nfo_written: bool,
    pub sidecar: Option<String>,
    pub reason: Option<String>,
}

impl ScrapeOutcome {
    pub fn simple(status: &'static str, item_id: &str, reason: &str) -> Self {
        ScrapeOutcome {
            status,
            item_id: item_id.to_string(),
            source: None,
            title: None,
            fields: None,
            nfo_written: false,
            sidecar: None,
            reason: Some(reason.to_string()),
        }
    }

    pub fn to_json(&self) -> Value {
        let mut m = serde_json::Map::new();
        m.insert("status".into(), serde_json::json!(self.status));
        m.insert("itemId".into(), serde_json::json!(self.item_id));
        if let Some(s) = &self.source
            && !s.is_empty()
        {
            m.insert("source".into(), serde_json::json!(s));
        }
        if let Some(t) = &self.title
            && !t.is_empty()
        {
            m.insert("title".into(), serde_json::json!(t));
        }
        if let Some(n) = self.fields {
            m.insert("fields".into(), serde_json::json!(n));
        }
        if self.status == "scraped" {
            m.insert("nfoWritten".into(), serde_json::json!(self.nfo_written));
        }
        if let Some(s) = &self.sidecar
            && !s.is_empty()
        {
            m.insert("sidecar".into(), serde_json::json!(s));
        }
        if let Some(r) = &self.reason
            && !r.is_empty()
        {
            m.insert("reason".into(), serde_json::json!(r));
        }
        Value::Object(m)
    }
}

struct ItemRow {
    rel_path: String,
    nfo_name: Option<String>,
    nfo_year: Option<i64>,
    nfo_updated_at: Option<i64>,
    match_nfo: Option<i64>,
    scrape_enabled: Option<i64>,
    lib_type: Option<String>,
    code: Option<String>,
    series: Option<String>,
    title: Option<String>,
}

#[derive(Default, Clone)]
struct ScrapedMeta {
    title: Option<String>,
    original_title: Option<String>,
    year: Option<i64>,
    score: Option<f64>,
    overview: Option<String>,
    runtime_min: Option<i64>,
    release_date: Option<String>,
    studio: Option<String>,
    genres: Vec<String>,
    regions: Vec<String>,
    actors: Vec<String>,
    directors: Vec<String>,
    poster_path: Option<String>,
    backdrop_path: Option<String>,
    poster: Option<String>,
    fanart: Option<String>,
    imdb_id: Option<String>,
    tmdb_id: Option<i64>,
    douban_id: Option<String>,
}

#[derive(Clone)]
struct TmdbCand {
    tmdb_id: i64,
    title: String,
    original_title: String,
    year: Option<i64>,
    score: Option<f64>,
    popularity: f64,
    poster_path: Option<String>,
}

fn str_trim(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Null) | None => String::new(),
        Some(other) => js_string(Some(other)).trim().to_string(),
    }
}

fn opt_text(s: String) -> Option<String> {
    let t = s.trim().to_string();
    if t.is_empty() { None } else { Some(t) }
}

fn year_of(v: Option<&Value>) -> Option<i64> {
    let s = str_trim(v);
    if s.len() >= 4 && s.as_bytes()[..4].iter().all(|b| b.is_ascii_digit()) {
        s[..4].parse::<i64>().ok()
    } else {
        None
    }
}

fn pos_num(v: Option<&Value>) -> Option<f64> {
    let n = match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    };
    if n.is_finite() && n > 0.0 {
        Some(n)
    } else {
        None
    }
}

fn names_from(list: Option<&Value>, key: &str, limit: usize) -> Vec<String> {
    let Some(arr) = list.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in arr {
        let raw = if key.is_empty() {
            item.as_str().unwrap_or("").trim().to_string()
        } else {
            item.get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        };
        if !raw.is_empty() && seen.insert(raw.clone()) {
            out.push(raw);
            if out.len() >= limit {
                break;
            }
        }
    }
    out
}

fn json_key_of(name: &str) -> String {
    let mut out = String::new();
    for c in name.to_lowercase().chars() {
        if matches!(
            c,
            ' ' | ':' | '：' | '·' | ',' | '，' | '.' | '。' | '\'' | '’' | '-' | '_'
        ) {
            continue;
        }
        out.push(c);
    }
    out
}

fn to_candidates(payload: &Value, media_type: &str) -> Vec<TmdbCand> {
    let Some(results) = payload.get("results").and_then(Value::as_array) else {
        return Vec::new();
    };
    results
        .iter()
        .take(20)
        .filter_map(|r| {
            let id = js_number(r.get("id")) as i64;
            if id <= 0 {
                return None;
            }
            let title = {
                let a = str_trim(r.get("title"));
                if !a.is_empty() {
                    a
                } else {
                    str_trim(r.get("name"))
                }
            };
            let original_title = {
                let a = str_trim(r.get("original_title"));
                if !a.is_empty() {
                    a
                } else {
                    str_trim(r.get("original_name"))
                }
            };
            let date = r.get("release_date").or_else(|| r.get("first_air_date"));
            let poster = r
                .get("poster_path")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string());
            Some(TmdbCand {
                tmdb_id: id,
                title,
                original_title,
                year: year_of(date),
                score: pos_num(r.get("vote_average")),
                popularity: pos_num(r.get("popularity")).unwrap_or(0.0),
                poster_path: poster,
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|mut c| {
            let _ = media_type;
            c.original_title = c.original_title.trim().to_string();
            c
        })
        .collect()
}

fn search_tmdb(
    cfg: &TmdbConfig,
    query: &str,
    media_type: &str,
    year: Option<i64>,
) -> Result<Vec<TmdbCand>, String> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    let mut params: Vec<(&str, String)> = vec![
        ("query", q.to_string()),
        ("include_adult", "false".to_string()),
    ];
    if let Some(y) = year
        && y > 1800
    {
        if media_type == "tv" {
            params.push(("first_air_date_year", y.to_string()));
        } else {
            params.push(("year", y.to_string()));
        }
    }
    let payload = tmdb_get(cfg, &format!("/search/{media_type}"), &params)?;
    Ok(to_candidates(&payload, media_type))
}

fn detail_tmdb(
    cfg: &TmdbConfig,
    tmdb_id: i64,
    media_type: &str,
) -> Result<Option<ScrapedMeta>, String> {
    if tmdb_id <= 0 {
        return Ok(None);
    }
    let append = if media_type == "tv" {
        "credits,external_ids,aggregate_credits"
    } else {
        "credits,external_ids"
    };
    let data = tmdb_get(
        cfg,
        &format!("/{media_type}/{tmdb_id}"),
        &[("append_to_response", append.to_string())],
    )?;
    let id = js_number(data.get("id")) as i64;
    if id <= 0 {
        return Ok(None);
    }
    let is_tv = media_type == "tv";
    let credits = data.get("credits").cloned().unwrap_or(Value::Null);
    let empty: Vec<Value> = Vec::new();
    let cast = credits
        .get("cast")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    let crew = credits
        .get("crew")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    let directors_crew = crew
        .iter()
        .filter(|c| c.get("job").and_then(Value::as_str) == Some("Director"))
        .map(|c| {
            c.get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        })
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    let created_by = names_from(data.get("created_by"), "name", 30);
    let mut directors = Vec::new();
    let mut seen_d = HashSet::new();
    for d in directors_crew.into_iter().chain(created_by) {
        if seen_d.insert(d.clone()) {
            directors.push(d);
        }
    }
    let external = data.get("external_ids").cloned().unwrap_or(Value::Null);
    let runtime = if is_tv {
        data.get("episode_run_time")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(|v| pos_num(Some(v)))
    } else {
        pos_num(data.get("runtime"))
    };
    let studio = names_from(data.get("production_companies"), "name", 30)
        .into_iter()
        .next();
    let title = {
        let a = str_trim(data.get("title"));
        if !a.is_empty() {
            a
        } else {
            str_trim(data.get("name"))
        }
    };
    let original_title = {
        let a = str_trim(data.get("original_title"));
        if !a.is_empty() {
            a
        } else {
            str_trim(data.get("original_name"))
        }
    };
    let release_date = {
        let a = str_trim(data.get("release_date"));
        if !a.is_empty() {
            a
        } else {
            str_trim(data.get("first_air_date"))
        }
    };
    let imdb_id = {
        let a = str_trim(external.get("imdb_id"));
        if !a.is_empty() {
            a
        } else {
            str_trim(data.get("imdb_id"))
        }
    };
    Ok(Some(ScrapedMeta {
        title: opt_text(title),
        original_title: opt_text(original_title),
        year: year_of(
            data.get("release_date")
                .or_else(|| data.get("first_air_date")),
        ),
        score: pos_num(data.get("vote_average")),
        overview: opt_text(str_trim(data.get("overview"))),
        runtime_min: runtime.map(|v| v as i64),
        release_date: opt_text(release_date),
        studio,
        genres: names_from(data.get("genres"), "name", 30),
        regions: names_from(data.get("production_countries"), "name", 30),
        actors: names_from(Some(&Value::Array(cast.clone())), "name", 15),
        directors,
        poster_path: data
            .get("poster_path")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string()),
        backdrop_path: data
            .get("backdrop_path")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string()),
        imdb_id: opt_text(imdb_id),
        tmdb_id: Some(id),
        douban_id: None,
        ..Default::default()
    }))
}

fn compile_re(pattern: &str, ci: bool) -> Option<Regex> {
    Regex::builder()
        .syntax(syntax::Config::new().case_insensitive(ci))
        .build(pattern)
        .ok()
}

fn replace_re(text: &str, pattern: &str, ci: bool, repl: &str) -> String {
    let Some(re) = compile_re(pattern, ci) else {
        return text.to_string();
    };
    let mut out = String::new();
    let mut last = 0usize;
    for m in re.find_iter(text) {
        out.push_str(&text[last..m.start()]);
        out.push_str(repl);
        last = m.end();
    }
    out.push_str(&text[last..]);
    out
}

fn now_year() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn current_year() -> i64 {
    // 2026-12 基准；仅用于 guessTitle 的年份上界（+2）。用时间戳换算 UTC 年。
    let days = now_year() / 86_400;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    yoe + era * 400
}

fn guess_title(stem: &str) -> (String, Option<i64>) {
    let mut s = stem.trim().to_string();
    let max_year = current_year() + 2;
    let bytes = s.as_bytes();
    let mut last_year: Option<(usize, usize, i64)> = None;
    let mut i = 0usize;
    while i + 4 <= bytes.len() {
        if bytes[i..i + 4].iter().all(|b| b.is_ascii_digit()) {
            let prev_ok = i == 0 || matches!(bytes[i - 1], b'.' | b' ' | b'_' | b'[' | b'(' | b'-');
            let next_ok = i + 4 == bytes.len()
                || matches!(bytes[i + 4], b'.' | b' ' | b'_' | b']' | b')' | b'-');
            let n: i64 = s[i..i + 4].parse().unwrap_or(0);
            if prev_ok && next_ok && (1900..=max_year).contains(&n) {
                last_year = Some((i, i + 4, n));
            }
            i += 4;
        } else {
            i += 1;
        }
    }
    let mut year = None;
    if let Some((start, end, y)) = last_year {
        year = Some(y);
        s = format!("{} {}", &s[..start], &s[end..]);
    }
    s = replace_re(&s, r"\bS\d{1,2}(E\d{1,3})?\b", true, " ");
    s = replace_re(&s, r"\bE\d{1,3}\b", true, " ");
    s = replace_re(&s, r"\[[^\]]*\]", false, " ");
    s = replace_re(&s, r"\([^)]*\)", false, " ");
    for pat in [
        r"(?i)\b(2160p|1440p|1080p|1080i|720p|576p|480p|4k|8k|uhd|muhd)\b",
        r"(?i)\b(x264|x265|h264|h265|hevc|avc|av1|10bit|8bit|12bit)\b",
        r"(?i)\b[hb][ ._-]?26[45]\b",
        r"(?i)\b(hdr10\+?|hdr|sdr|dolby\s*vision|dv|hlg)\b",
        r"(?i)\b(remux|bluray|blu-ray|bdrip|brrip|web-dl|webdl|webrip|web|hdtv|dvdrip|hdrip|hdcam)\b",
        r"(?i)\b(aac|ac3|eac3|dts(-hd)?|truehd|atmos|flac|ddp?5\.1|dd5\.1|5\.1|7\.1)\b",
        r"(?i)\b(proper|repack|internal|extended|uncut|limited|remastered)\b",
        r"(?i)\b(usa|eur|ger|ita|fra|jpn|chn|hk|tw|kor|rus)\b",
        r"(?i)\b(中字|中文字幕|简中|繁中|双字|字幕|无码|流出|破解)\b",
        r"(?i)\b(chs|cht|gb|big5|eng|jpn)\b",
        r"\s-\s*[A-Za-z0-9@._]+$",
        r"\s-[A-Z0-9]{2,10}$",
    ] {
        s = replace_re(&s, pat, false, " ");
    }
    s = s.replace(['.', '_'], " ");
    s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let s = s
        .trim_matches(|c: char| c == '-' || c == '–' || c == '—' || c.is_whitespace())
        .to_string();
    (s, year)
}

fn pick_best_candidate(
    cands: &[TmdbCand],
    titles: &[String],
    year: Option<i64>,
) -> (Option<TmdbCand>, f64) {
    if cands.is_empty() {
        return (None, 0.0);
    }
    let mut want_titles: Vec<String> = Vec::new();
    for t in titles {
        let n = json_key_of(t);
        if !n.is_empty() && !want_titles.contains(&n) {
            want_titles.push(n);
        }
    }
    let mut best: Option<&TmdbCand> = None;
    let mut best_score = -1.0_f64;
    for c in cands {
        let mut score = 0.0_f64;
        if let (Some(wy), Some(cy)) = (year, c.year) {
            if wy == cy {
                score += 3.0;
            } else if (wy - cy).abs() <= 1 {
                score += 1.0;
            }
        }
        let ct = json_key_of(&c.title);
        let co = json_key_of(&c.original_title);
        let mut title_score = 0.0_f64;
        for wt in &want_titles {
            let exact = ct == *wt || co == *wt;
            let partial = ct.contains(wt) || co.contains(wt);
            title_score = title_score.max(if exact {
                2.0
            } else if partial {
                1.0
            } else {
                0.0
            });
        }
        score += title_score;
        if c.poster_path.is_some() {
            score += 1.0;
        }
        score += (c.score.unwrap_or(0.0) / 10.0).min(1.0);
        score += ((c.popularity + 1.0).log10()).min(2.0);
        if score > best_score {
            best_score = score;
            best = Some(c);
        }
    }
    (best.cloned(), best_score)
}

fn agent_direct(timeout: Duration, with_proxy: bool) -> ureq::Agent {
    let mut b = ureq::AgentBuilder::new()
        .timeout(timeout)
        .redirects(8)
        .user_agent(jp::BROWSER_UA);
    if with_proxy {
        let p = crate::system::effective_proxy();
        if !p.is_empty()
            && let Ok(proxy) = ureq::Proxy::new(&p)
        {
            b = b.proxy(proxy);
        }
    }
    b.build()
}

fn download_remote_image(url: &str, dir: &Path, item_id: &str, kind: &str) -> Option<String> {
    let text = url.trim();
    if !(text.starts_with("http://") || text.starts_with("https://")) {
        return None;
    }
    let origin = url::Url::parse(text).ok().and_then(|u| {
        let host = u.host_str()?;
        Some(format!("{}://{}/", u.scheme(), host))
    });
    let mut req = agent_direct(Duration::from_secs(12), true).get(text);
    if let Some(o) = &origin {
        req = req.set("Referer", o);
    }
    let resp = req.call().ok()?;
    if !(200..300).contains(&resp.status()) {
        return None;
    }
    let mut buf = Vec::new();
    std::io::Read::read_to_end(&mut resp.into_reader(), &mut buf).ok()?;
    if buf.len() < 512 {
        return None;
    }
    let _ = std::fs::create_dir_all(dir);
    let safe: String = item_id
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let target = dir.join(format!("{safe}-{kind}.jpg"));
    std::fs::write(&target, &buf).ok()?;
    Some(target.to_string_lossy().to_string())
}

fn image_ext_of(file: &Path) -> &'static str {
    if let Ok(buf) = std::fs::read(file) {
        if buf.len() >= 8 && buf[..8] == [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a] {
            return ".png";
        }
        if buf.len() >= 3 && buf[0] == 0xff && buf[1] == 0xd8 && buf[2] == 0xff {
            return ".jpg";
        }
        if buf.len() >= 12 && &buf[..4] == b"RIFF" && &buf[8..12] == b"WEBP" {
            return ".webp";
        }
        if buf.len() >= 3 && &buf[..3] == b"GIF" {
            return ".gif";
        }
    }
    ".jpg"
}

fn copy_art_beside(abs_video: &Path, src: Option<&str>, kind: &str) -> Option<String> {
    let from = src?.trim();
    if from.is_empty() || from.starts_with("http://") || from.starts_with("https://") {
        return None;
    }
    let from_p = Path::new(from);
    let dir = abs_video.parent()?;
    let stem = abs_video.file_stem()?.to_string_lossy().to_string();
    let ext = image_ext_of(from_p);
    let target = dir.join(format!("{stem}-{kind}{ext}"));
    if from_p == target {
        return target.file_name().map(|s| s.to_string_lossy().to_string());
    }
    if from_p.parent() == Some(dir) {
        return from_p.file_name().map(|s| s.to_string_lossy().to_string());
    }
    if std::fs::copy(from_p, &target).is_err() {
        return None;
    }
    target.file_name().map(|s| s.to_string_lossy().to_string())
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn xml_list(tag: &str, items: &[String]) -> String {
    if items.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = items
        .iter()
        .filter(|v| !v.trim().is_empty())
        .map(|v| format!("  <{tag}>{}</{tag}>", xml_escape(v)))
        .collect();
    lines.join("\n")
}

fn build_nfo(
    meta: &ScrapedMeta,
    poster: Option<&str>,
    fanart: Option<&str>,
    source: &str,
) -> String {
    let mut lines: Vec<String> = vec![
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#.to_string(),
        "<movie>".to_string(),
    ];
    if let Some(v) = &meta.title {
        lines.push(format!("  <title>{}</title>", xml_escape(v)));
    }
    if let Some(v) = &meta.original_title {
        lines.push(format!(
            "  <originaltitle>{}</originaltitle>",
            xml_escape(v)
        ));
    }
    if let Some(v) = meta.year {
        lines.push(format!("  <year>{v}</year>"));
    }
    if let Some(v) = meta.score {
        lines.push(format!("  <rating>{v:.1}</rating>"));
    }
    if let Some(v) = &meta.overview {
        lines.push(format!("  <plot>{}</plot>", xml_escape(v)));
    }
    if let Some(v) = meta.runtime_min {
        lines.push(format!("  <runtime>{v}</runtime>"));
    }
    if let Some(v) = &meta.release_date {
        lines.push(format!("  <premiered>{}</premiered>", xml_escape(v)));
    }
    if let Some(v) = &meta.studio {
        lines.push(format!("  <studio>{}</studio>", xml_escape(v)));
    }
    if let Some(v) = &meta.imdb_id {
        lines.push(format!(
            "  <uniqueid type=\"imdb\">{}</uniqueid>",
            xml_escape(v)
        ));
    }
    if let Some(v) = meta.tmdb_id {
        lines.push(format!("  <uniqueid type=\"tmdb\">{v}</uniqueid>"));
    }
    if let Some(v) = &meta.douban_id {
        lines.push(format!(
            "  <uniqueid type=\"douban\">{}</uniqueid>",
            xml_escape(v)
        ));
    }
    if let Some(v) = poster {
        lines.push(format!(
            "  <thumb aspect=\"poster\">{}</thumb>",
            xml_escape(v)
        ));
    }
    if let Some(v) = fanart {
        lines.push(format!(
            "  <fanart><thumb>{}</thumb></fanart>",
            xml_escape(v)
        ));
    }
    let genres = xml_list("genre", &meta.genres);
    if !genres.is_empty() {
        lines.push(genres);
    }
    let regions = xml_list("country", &meta.regions);
    if !regions.is_empty() {
        lines.push(regions);
    }
    let directors = xml_list("director", &meta.directors);
    if !directors.is_empty() {
        lines.push(directors);
    }
    for a in &meta.actors {
        lines.push(format!("  <actor><name>{}</name></actor>", xml_escape(a)));
    }
    let _ = source;
    let body = lines
        .into_iter()
        .filter(|l| !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    format!("{body}\n</movie>\n")
}

fn nfo_path_for(abs: &Path) -> PathBuf {
    let dir = abs.parent().unwrap_or_else(|| Path::new("."));
    let stem = abs
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    dir.join(format!("{stem}.nfo"))
}

fn write_nfo(
    abs: &Path,
    meta: &ScrapedMeta,
    poster: Option<&str>,
    fanart: Option<&str>,
    source: &str,
    overwrite: bool,
) -> (bool, &'static str) {
    let file = nfo_path_for(abs);
    if !overwrite && file.exists() {
        return (false, "exists");
    }
    let text = build_nfo(meta, poster, fanart, source);
    match std::fs::write(&file, text) {
        Ok(()) => (true, "written"),
        Err(_) => (false, "error"),
    }
}

fn abs_path_of(rel_path: &str) -> Option<PathBuf> {
    let root = crate::files::fs_root::files_root();
    let abs = crate::files::fs_root::resolve_any_path(&root, Some(rel_path)).ok()?;
    let p = PathBuf::from(abs);
    if p.exists() { Some(p) } else { None }
}

fn mtime_secs(p: &Path) -> i64 {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn lib_type_of(row: &ItemRow) -> String {
    let raw = row
        .lib_type
        .clone()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    match raw.as_str() {
        "tv" | "short_tv" => "tv".to_string(),
        "movie" | "jp_movie" => raw,
        _ => {
            if row
                .series
                .as_deref()
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false)
            {
                "tv".to_string()
            } else {
                "movie".to_string()
            }
        }
    }
}

fn usable_media_type(lib_type: &str, row: &ItemRow) -> &'static str {
    if lib_type == "tv" || lib_type == "short_tv" {
        "tv"
    } else if lib_type == "movie" || lib_type == "jp_movie" {
        "movie"
    } else if row
        .series
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
    {
        "tv"
    } else {
        "movie"
    }
}

fn json_list(items: &[String]) -> Option<String> {
    let arr: Vec<String> = items
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if arr.is_empty() {
        None
    } else {
        serde_json::to_string(&arr).ok()
    }
}

#[allow(clippy::too_many_arguments)]
async fn write_meta(
    state: &Arc<KernelState>,
    item_id: &str,
    meta: &ScrapedMeta,
    poster: Option<&str>,
    fanart: Option<&str>,
    source: &str,
    now: i64,
    overwrite: bool,
) -> Result<i64, String> {
    let genres = json_list(&meta.genres);
    let regions = json_list(&meta.regions);
    let actors = json_list(&meta.actors);
    let directors = json_list(&meta.directors);
    let cols: [(&str, SqlValue); 18] = [
        (
            "nfo_name",
            meta.title
                .clone()
                .map(SqlValue::Text)
                .unwrap_or(SqlValue::Null),
        ),
        (
            "nfo_original_name",
            meta.original_title
                .clone()
                .map(SqlValue::Text)
                .unwrap_or(SqlValue::Null),
        ),
        (
            "nfo_year",
            meta.year.map(SqlValue::Integer).unwrap_or(SqlValue::Null),
        ),
        (
            "nfo_score",
            meta.score.map(SqlValue::Real).unwrap_or(SqlValue::Null),
        ),
        (
            "nfo_overview",
            meta.overview
                .clone()
                .map(SqlValue::Text)
                .unwrap_or(SqlValue::Null),
        ),
        (
            "nfo_runtime",
            meta.runtime_min
                .map(SqlValue::Integer)
                .unwrap_or(SqlValue::Null),
        ),
        (
            "nfo_release_date",
            meta.release_date
                .clone()
                .map(SqlValue::Text)
                .unwrap_or(SqlValue::Null),
        ),
        (
            "nfo_studio",
            meta.studio
                .clone()
                .map(SqlValue::Text)
                .unwrap_or(SqlValue::Null),
        ),
        (
            "nfo_genres",
            genres.map(SqlValue::Text).unwrap_or(SqlValue::Null),
        ),
        (
            "nfo_regions",
            regions.map(SqlValue::Text).unwrap_or(SqlValue::Null),
        ),
        (
            "nfo_actors",
            actors.clone().map(SqlValue::Text).unwrap_or(SqlValue::Null),
        ),
        (
            "nfo_directors",
            directors.map(SqlValue::Text).unwrap_or(SqlValue::Null),
        ),
        (
            "nfo_poster",
            poster
                .map(|s| SqlValue::Text(s.to_string()))
                .unwrap_or(SqlValue::Null),
        ),
        (
            "nfo_fanart",
            fanart
                .map(|s| SqlValue::Text(s.to_string()))
                .unwrap_or(SqlValue::Null),
        ),
        (
            "nfo_thumb",
            poster
                .map(|s| SqlValue::Text(s.to_string()))
                .unwrap_or(SqlValue::Null),
        ),
        (
            "nfo_imdb_id",
            meta.imdb_id
                .clone()
                .map(SqlValue::Text)
                .unwrap_or(SqlValue::Null),
        ),
        (
            "nfo_douban_id",
            meta.douban_id
                .clone()
                .map(SqlValue::Text)
                .unwrap_or(SqlValue::Null),
        ),
        (
            "nfo_tmdb_id",
            meta.tmdb_id
                .map(SqlValue::Integer)
                .unwrap_or(SqlValue::Null),
        ),
    ];
    let mut filled = 0i64;
    for (_, v) in &cols {
        let non_empty = match v {
            SqlValue::Null => false,
            SqlValue::Text(s) => !s.is_empty(),
            _ => true,
        };
        if non_empty {
            filled += 1;
        }
    }
    let mut sets: Vec<String> = Vec::new();
    let mut params: Vec<SqlValue> = Vec::new();
    for (i, (col, val)) in cols.iter().enumerate() {
        let idx = i + 1;
        if overwrite {
            sets.push(format!("{col} = coalesce(?{idx}, {col})"));
        } else {
            sets.push(format!("{col} = coalesce({col}, ?{idx})"));
        }
        params.push(val.clone());
    }
    let source_val = if source.trim().is_empty() {
        "manual"
    } else {
        source.trim()
    };
    sets.push("nfo_source = ?19".to_string());
    sets.push("nfo_updated_at = ?20".to_string());
    sets.push("match_nfo = 1".to_string());
    params.push(SqlValue::Text(source_val.to_string()));
    params.push(SqlValue::Integer(now));
    params.push(SqlValue::Text(item_id.to_string()));
    let sql = format!("update video_items set {} where id = ?21", sets.join(", "));
    let item_id_owned = item_id.to_string();
    let now_sec = now;
    state
        .db
        .write(move |tx| {
            tx.execute(&sql, rusqlite::params_from_iter(params.iter()))?;
            if !actors.as_deref().unwrap_or("").is_empty() {
                let _ = sync_actor_links_tx(tx, &item_id_owned, actors.as_deref(), now_sec);
            }
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())?;
    Ok(filled)
}

fn sync_actor_links_tx(
    tx: &rusqlite::Transaction<'_>,
    item_id: &str,
    raw: Option<&str>,
    now: i64,
) -> rusqlite::Result<()> {
    use crate::video::actors::{actor_key, parse_actor_names};
    let mut rows: Vec<(String, String)> = Vec::new();
    let mut seen = HashSet::new();
    for raw_name in parse_actor_names(raw) {
        let name = raw_name.trim().to_string();
        if name.is_empty() {
            continue;
        }
        let key = actor_key(&name);
        if key.is_empty() || !seen.insert(key.clone()) {
            continue;
        }
        rows.push((key, name));
        if rows.len() >= 32 {
            break;
        }
    }
    tx.execute("delete from jp_actor_items where item_id = ?1", [item_id])?;
    for (key, name) in rows {
        tx.execute(
            "insert into jp_actors (id, name, thumb_path, updated_at) values (?1, ?2, null, ?3) \
             on conflict(id) do update set name = excluded.name, \
               thumb_path = coalesce(nullif(excluded.thumb_path, ''), jp_actors.thumb_path), \
               updated_at = excluded.updated_at",
            rusqlite::params![&key, &name, now],
        )?;
        tx.execute(
            "insert or ignore into jp_actor_items (actor_id, item_id) values (?1, ?2)",
            rusqlite::params![&key, item_id],
        )?;
    }
    Ok(())
}

fn jp_to_meta(jp_res: &JpResult, cover: Option<&str>) -> ScrapedMeta {
    let year = jp_res
        .released_at
        .as_deref()
        .and_then(|d| d.get(0..4))
        .and_then(|s| s.parse::<i64>().ok());
    ScrapedMeta {
        title: Some(jp_res.title.clone()),
        year,
        release_date: jp_res.released_at.clone(),
        genres: jp_res.tags.clone(),
        regions: vec!["日本".to_string()],
        actors: jp_res.actors.clone(),
        directors: jp_res.director.clone().into_iter().collect(),
        studio: jp_res.studio.clone(),
        runtime_min: if jp_res.runtime_min > 0 {
            Some(jp_res.runtime_min)
        } else {
            None
        },
        poster: cover.map(|s| s.to_string()),
        ..Default::default()
    }
}

fn slice_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

pub async fn scrape_item(
    state: &Arc<KernelState>,
    item_id: &str,
    opts: &ScrapeOptions,
) -> Result<ScrapeOutcome, String> {
    let id_for_q = item_id.to_string();
    let row = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select i.id, i.rel_path, i.nfo_name, i.nfo_year, i.nfo_updated_at, i.match_nfo, \
                        coalesce(i.code, '') as code, coalesce(i.series, '') as series, coalesce(i.title, '') as title, \
                        l.scrape_enabled, l.lib_type, l.jp_movie \
                 from video_items i left join video_libraries l on l.id = i.library_id \
                 where i.id = ?1",
            )?;
            let mut rows = stmt.query([&id_for_q])?;
            match rows.next()? {
                Some(r) => Ok(Some(ItemRow {
                    rel_path: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    nfo_name: r.get(2)?,
                    nfo_year: r.get(3)?,
                    nfo_updated_at: r.get(4)?,
                    match_nfo: r.get(5)?,
                    code: r.get(6)?,
                    series: r.get(7)?,
                    title: r.get(8)?,
                    scrape_enabled: r.get(9)?,
                    lib_type: r.get(10)?,
                })),
                None => Ok(None),
            }
        })
        .await
        .map_err(|e| e.to_string())?;
    let Some(row) = row else {
        return Ok(ScrapeOutcome::simple("notfound", item_id, "item not found"));
    };
    if row.match_nfo.unwrap_or(0) == 0 {
        return Ok(ScrapeOutcome::simple("skipped", item_id, "excluded"));
    }
    if row.scrape_enabled.unwrap_or(0) == 0 {
        return Ok(ScrapeOutcome::simple(
            "skipped",
            item_id,
            "library disabled",
        ));
    }
    let lib_type = lib_type_of(&row);
    let settings = read_settings(state);
    let cfg = tmdb_config_of(state);
    let now_sec = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let art_dir = state.data_dir.join("video-art");
    let jav_fallback = read_system_settings(&state.config).jav_fallback;
    let mode = opts.mode_or_auto().to_string();
    let overwrite = mode == "force";
    let code = row.code.clone().unwrap_or_default().trim().to_string();
    let mut meta: Option<ScrapedMeta> = None;
    let mut source = String::new();
    let mut jp_votes: i64 = 0;
    let mut jp_score: f64 = 0.0;

    // ① 番号源优先（jp_movie）
    let mut jp_trace_note = String::new();
    if lib_type == "jp_movie" && !code.is_empty() && opts.tmdb_id.is_none() {
        let jp_opts = JpScrapeOptions {
            timeout_ms: Some(8000),
            meta_tube_base: opt_text(settings.meta_tube_base.clone()),
            meta_tube_provider: opt_text(settings.meta_tube_provider.clone()),
            ..Default::default()
        };
        let code_c = code.clone();
        let trace =
            tokio::task::spawn_blocking(move || jp::scrape_jp_with_trace(&code_c, &jp_opts))
                .await
                .map_err(|e| e.to_string())?;
        jp_trace_note = trace
            .attempts
            .iter()
            .map(|a| {
                format!(
                    "{}:{}{}",
                    a.source,
                    a.status,
                    a.note
                        .as_deref()
                        .map(|n| format!("({n})"))
                        .unwrap_or_default()
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        if let Some(hit) = trace.hit.clone() {
            let art = art_dir.clone();
            let item = item_id.to_string();
            let cover_url = hit.cover_url.clone();
            let cover = if let Some(u) = cover_url {
                tokio::task::spawn_blocking(move || {
                    download_remote_image(&u, &art, &item, "poster")
                })
                .await
                .unwrap_or(None)
            } else {
                None
            };
            meta = Some(jp_to_meta(&hit, cover.as_deref()));
            source = hit.source.clone();
            jp_votes = hit.votes;
            jp_score = hit.score;
        } else if trace.reason == "network" {
            let reason = format!(
                "番号源网络不可用（网络恢复后重试）: {}",
                slice_chars(&jp_trace_note, 300)
            );
            return Ok(ScrapeOutcome {
                status: "unavailable",
                item_id: item_id.to_string(),
                source: None,
                title: None,
                fields: None,
                nfo_written: false,
                sidecar: None,
                reason: Some(reason),
            });
        } else {
            return Ok(ScrapeOutcome {
                status: "notfound",
                item_id: item_id.to_string(),
                source: None,
                title: Some(code.clone()),
                fields: None,
                nfo_written: false,
                sidecar: None,
                reason: Some(format!(
                    "番号源无此片: {}",
                    slice_chars(&jp_trace_note, 300)
                )),
            });
        }
    }

    // ② TMDB
    if meta.is_none() {
        if !is_configured(&cfg) {
            let reason = if settings.api_key.is_empty() {
                "未配置 TMDB API Key"
            } else {
                "TMDB 未就绪"
            };
            return Ok(ScrapeOutcome::simple("unavailable", item_id, reason));
        }
        let media_type = opts
            .media_type
            .clone()
            .unwrap_or_else(|| usable_media_type(&lib_type, &row).to_string());
        let seed = row.nfo_name.clone().unwrap_or_default().trim().to_string();
        let file_stem = Path::new(&row.rel_path)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| row.title.clone().unwrap_or_default());
        let seed_or_file = if seed.is_empty() {
            file_stem.clone()
        } else {
            seed.clone()
        };
        let (seed_guess, seed_year) = guess_title(&seed_or_file);
        let (file_guess, file_year) = guess_title(&file_stem);
        let year = if row.nfo_year.unwrap_or(0) > 0 {
            Some(row.nfo_year.unwrap_or(0))
        } else {
            seed_year.or(file_year)
        };
        let mut query_titles = vec![seed_guess.clone(), file_guess.clone()];
        query_titles.retain(|q| !q.is_empty());
        query_titles.dedup();
        let tid_opt = opts.tmdb_id.filter(|id| *id > 0);
        let try_jp_fallback = async |meta_out: &mut Option<ScrapedMeta>,
                                     source_out: &mut String,
                                     jp_votes: &mut i64,
                                     jp_score: &mut f64|
               -> bool {
            if !jav_fallback || code.is_empty() || lib_type == "jp_movie" || opts.tmdb_id.is_some()
            {
                return false;
            }
            let jp_opts = JpScrapeOptions {
                timeout_ms: Some(8000),
                meta_tube_base: opt_text(settings.meta_tube_base.clone()),
                meta_tube_provider: opt_text(settings.meta_tube_provider.clone()),
                ..Default::default()
            };
            let code_c = code.clone();
            let art_dir_c = art_dir.clone();
            let item_id_c = item_id.to_string();
            let found: Option<(ScrapedMeta, String, i64, f64)> =
                tokio::task::spawn_blocking(move || {
                    let trace = jp::scrape_jp_with_trace(&code_c, &jp_opts);
                    let hit = trace.hit?;
                    let cover = hit
                        .cover_url
                        .as_deref()
                        .and_then(|u| download_remote_image(u, &art_dir_c, &item_id_c, "poster"));
                    Some((
                        jp_to_meta(&hit, cover.as_deref()),
                        hit.source.clone(),
                        hit.votes,
                        hit.score,
                    ))
                })
                .await
                .ok()
                .flatten();
            if let Some((m, s, v, sc)) = found {
                *meta_out = Some(m);
                *source_out = s;
                *jp_votes = v;
                *jp_score = sc;
                true
            } else {
                false
            }
        };
        if query_titles.is_empty() {
            if !try_jp_fallback(&mut meta, &mut source, &mut jp_votes, &mut jp_score).await {
                return Ok(ScrapeOutcome::simple(
                    "notfound",
                    item_id,
                    "no usable title",
                ));
            }
        } else {
            let cfg_net = cfg.clone();
            let qs = query_titles.clone();
            let mt = media_type.clone();
            type Resolved = (Option<ScrapedMeta>, Option<(Option<TmdbCand>, f64)>);
            let resolved: Result<Resolved, String> = tokio::task::spawn_blocking(move || {
                if let Some(tid) = tid_opt {
                    let m = detail_tmdb(&cfg_net, tid, &mt)?;
                    return Ok((m, Some((None, 0.0))));
                }
                let mut merged: HashMap<i64, TmdbCand> = HashMap::new();
                let mut order: Vec<i64> = Vec::new();
                for q in &qs {
                    let list = search_tmdb(&cfg_net, q, &mt, year)?;
                    for c in list {
                        if c.tmdb_id > 0 && !merged.contains_key(&c.tmdb_id) {
                            order.push(c.tmdb_id);
                            merged.insert(c.tmdb_id, c);
                        }
                    }
                }
                let cands: Vec<TmdbCand> = order
                    .iter()
                    .filter_map(|id| merged.get(id).cloned())
                    .collect();
                let (best, score) = pick_best_candidate(&cands, &qs, year);
                let detail = if let Some(b) = &best {
                    if score >= settings.min_score {
                        detail_tmdb(&cfg_net, b.tmdb_id, &mt)?
                    } else {
                        None
                    }
                } else {
                    None
                };
                Ok((detail, Some((best, score))))
            })
            .await
            .map_err(|e| e.to_string())?;
            let (detail, cand_info) = match resolved {
                Ok(v) => v,
                Err(e) => {
                    return Ok(ScrapeOutcome {
                        status: "unavailable",
                        item_id: item_id.to_string(),
                        source: None,
                        title: None,
                        fields: None,
                        nfo_written: false,
                        sidecar: None,
                        reason: Some(slice_chars(&e, 160)),
                    });
                }
            };
            if tid_opt.is_some() {
                let Some(m) = detail else {
                    return Ok(ScrapeOutcome::simple(
                        "notfound",
                        item_id,
                        "tmdb detail empty",
                    ));
                };
                meta = Some(m);
                source = "tmdb".to_string();
            } else if let Some(m) = detail {
                meta = Some(m);
                source = "tmdb".to_string();
            } else {
                if !try_jp_fallback(&mut meta, &mut source, &mut jp_votes, &mut jp_score).await {
                    let (_, score) = cand_info.unwrap_or((None, 0.0));
                    return Ok(ScrapeOutcome {
                        status: "notfound",
                        item_id: item_id.to_string(),
                        source: None,
                        title: query_titles.first().cloned(),
                        fields: None,
                        nfo_written: false,
                        sidecar: None,
                        reason: Some(format!(
                            "低置信度（{:.1} < {}），建议手动匹配",
                            score, settings.min_score
                        )),
                    });
                }
            }
        }
    }
    let Some(meta) = meta else {
        return Ok(ScrapeOutcome {
            status: "notfound",
            item_id: item_id.to_string(),
            source: None,
            title: None,
            fields: None,
            nfo_written: false,
            sidecar: None,
            reason: Some(if jp_trace_note.is_empty() {
                "no metadata".to_string()
            } else {
                format!("无元数据 · {}", slice_chars(&jp_trace_note, 300))
            }),
        });
    };

    // ③ 图片落地
    let mut poster = meta.poster.clone();
    let mut fanart = meta.fanart.clone();
    if let Some(pp) = meta.poster_path.clone() {
        let cfg_c = cfg.clone();
        let dir = art_dir.clone();
        let got = tokio::task::spawn_blocking(move || fetch_image_to(&cfg_c, &pp, "w500", &dir))
            .await
            .unwrap_or(None);
        if let Some((p, _)) = got {
            poster = Some(p.to_string_lossy().to_string());
        }
    }
    if let Some(bp) = meta.backdrop_path.clone() {
        let cfg_c = cfg.clone();
        let dir = art_dir.clone();
        let got = tokio::task::spawn_blocking(move || fetch_image_to(&cfg_c, &bp, "w780", &dir))
            .await
            .unwrap_or(None);
        if let Some((p, _)) = got {
            fanart = Some(p.to_string_lossy().to_string());
        }
    }

    // ④ 写库
    let fields = write_meta(
        state,
        item_id,
        &meta,
        poster.as_deref(),
        fanart.as_deref(),
        &source,
        now_sec,
        overwrite,
    )
    .await?;
    if jp_votes > 0 || jp_score > 0.0 {
        let id_c = item_id.to_string();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update video_items set jp_hot_votes = ?1, jp_hot_score = ?2 where id = ?3",
                    rusqlite::params![jp_votes, jp_score, &id_c],
                )?;
                Ok(())
            })
            .await;
    }

    // ⑤ NFO sidecar
    let mut nfo_written = false;
    let mut sidecar: Option<String> = None;
    let want_sidecar = if mode == "refresh" {
        false
    } else {
        opts.write_sidecar.unwrap_or(settings.write_sidecar)
    };
    if want_sidecar && let Some(abs) = abs_path_of(&row.rel_path) {
        let target = nfo_path_for(&abs);
        let edited_at = if target.exists() {
            mtime_secs(&target)
        } else {
            0
        };
        if edited_at > 0 && edited_at > row.nfo_updated_at.unwrap_or(0) {
            sidecar = Some("kept-user".to_string());
        } else {
            let local_poster = copy_art_beside(&abs, poster.as_deref(), "poster");
            let local_fanart = copy_art_beside(&abs, fanart.as_deref(), "fanart");
            let (written, reason) = write_nfo(
                &abs,
                &meta,
                local_poster.as_deref(),
                local_fanart.as_deref(),
                &source,
                overwrite,
            );
            nfo_written = written;
            sidecar = Some(
                if written {
                    "written"
                } else if reason == "exists" {
                    "exists"
                } else {
                    "error"
                }
                .to_string(),
            );
        }
    }

    Ok(ScrapeOutcome {
        status: "scraped",
        item_id: item_id.to_string(),
        source: Some(source),
        title: meta.title.clone(),
        fields: Some(fields),
        nfo_written,
        sidecar,
        reason: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guess_title_basic() {
        let (t, y) = guess_title("Dune.Part.Two.2024.2160p.WEB-DL.H265-GROUP");
        assert_eq!(t, "Dune Part Two");
        assert_eq!(y, Some(2024));
    }

    #[test]
    fn pick_best_prefers_year_and_title() {
        let c = vec![
            TmdbCand {
                tmdb_id: 1,
                title: "Dune".into(),
                original_title: "Dune".into(),
                year: Some(1984),
                score: Some(6.5),
                popularity: 5.0,
                poster_path: None,
            },
            TmdbCand {
                tmdb_id: 2,
                title: "Dune".into(),
                original_title: "Dune".into(),
                year: Some(2021),
                score: Some(8.0),
                popularity: 100.0,
                poster_path: Some("/x.jpg".into()),
            },
        ];
        let (best, score) = pick_best_candidate(&c, &["Dune".into()], Some(2021));
        assert_eq!(best.unwrap().tmdb_id, 2);
        assert!(score > 6.0);
    }
}

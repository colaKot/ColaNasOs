//! 重复视频：`GET /api/v1/video/duplicates`
//! （迁移自 `src/modules/video/routes/duplicates.ts` 的四钥匙并查集查重片段）。

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::{Instant, UNIX_EPOCH};

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::get;
use colanas_core::error::ApiError;
use colanas_core::json_util::js_number;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use rusqlite::params_from_iter;
use rusqlite::types::Value as SqlValue;
use serde_json::{Map, Value, json};

use crate::files::fs_root::{files_root, resolve_any_path};
use crate::video::actors::{actor_key, parse_actor_names};
use crate::video::query_str;
use crate::video::sources::{offline_cond, offline_smb_prefixes};
use crate::video::util::{opt_f64, opt_i64, opt_str};

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

fn is_ascii_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn remove_delimited(s: &str, open: char, close: char) -> String {
    let mut out = String::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == open {
            let mut j = i + 1;
            while j < chars.len() && chars[j] != close {
                j += 1;
            }
            if j < chars.len() {
                out.push(' ');
                i = j + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// JS `\b(...)\b` 词表替换（JS 的 \b 只把 ASCII 字母数字下划线视为 word）。
fn replace_js_words(s: &str, tokens: &[&str]) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    'outer: while i < chars.len() {
        for tok in tokens {
            let t: Vec<char> = tok.chars().collect();
            if i + t.len() > chars.len() {
                continue;
            }
            if chars[i..i + t.len()] != t[..] {
                continue;
            }
            let prev_word = i > 0 && is_ascii_word(chars[i - 1]);
            let first_word = is_ascii_word(t[0]);
            if prev_word == first_word {
                continue;
            }
            let next_word = i + t.len() < chars.len() && is_ascii_word(chars[i + t.len()]);
            let last_word = is_ascii_word(*t.last().unwrap());
            if next_word == last_word {
                continue;
            }
            out.push(' ');
            i += t.len();
            continue 'outer;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn strip_trailing_group(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut end = chars.len();
    let mut j = end;
    while j > 0 && chars[j - 1].is_ascii_alphanumeric() {
        j -= 1;
    }
    if j == end {
        return s.to_string();
    }
    let mut idx = j;
    if idx > 0 && chars[idx - 1].is_whitespace() {
        idx -= 1;
    }
    if idx == 0 || chars[idx - 1] != '-' {
        return s.to_string();
    }
    let dash = idx - 1;
    if dash == 0 || !chars[dash - 1].is_whitespace() {
        return s.to_string();
    }
    end = dash - 1;
    chars[..end].iter().collect::<String>() + " "
}

fn strip_jp_marker(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let n = chars.len();
    let cut = if n >= 3 && chars[n - 3] == '-' && chars[n - 2] == 'u' && chars[n - 1] == 'c' {
        Some(3)
    } else if n >= 2 && chars[n - 2] == '-' && (chars[n - 1] == 'u' || chars[n - 1] == 'c') {
        Some(2)
    } else if n >= 1 && chars[n - 1] == '-' {
        Some(1)
    } else {
        None
    };
    match cut {
        Some(c) => chars[..n - c].iter().collect::<String>() + " ",
        None => s.to_string(),
    }
}

/// `duplicates.ts#duplicateKey`
pub fn duplicate_key(title: &str) -> String {
    let lower = title.to_lowercase();
    let mut s = remove_delimited(&lower, '[', ']');
    s = remove_delimited(&s, '(', ')');
    s = replace_js_words(
        &s,
        &[
            "2160p", "1440p", "1080p", "1080i", "720p", "480p", "4k", "8k",
        ],
    );
    s = replace_js_words(
        &s,
        &[
            "x264", "x265", "h264", "h265", "hevc", "avc", "av1", "10bit", "8bit", "hdr10", "hdr",
            "sdr", "remux", "bluray", "blu-ray", "web-dl", "webdl", "webrip", "dvdrip", "hdrip",
        ],
    );
    s = replace_js_words(
        &s,
        &["uncensored", "leak", "chs", "cht", "中字", "无码", "流出"],
    );
    s = strip_trailing_group(&s);
    s = strip_jp_marker(&s);
    s.chars()
        .filter(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || ('\u{4e00}'..='\u{9fff}').contains(c)
        })
        .collect()
}

pub fn name_slug(text: &str) -> String {
    actor_key(text)
        .chars()
        .filter(|c| {
            c.is_ascii_lowercase()
                || c.is_ascii_digit()
                || ('\u{4e00}'..='\u{9fff}').contains(c)
                || ('\u{3040}'..='\u{30ff}').contains(c)
        })
        .collect()
}

const RESOLUTION_NUMS: [i64; 9] = [480, 540, 576, 720, 1080, 1440, 2160, 2880, 4320];

/// `duplicates.ts#seqToken`：括号内 1~4 位纯数字序号（排除年份与分辨率）。
pub fn seq_token(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let is_left = |c: char| matches!(c, '[' | '(' | '（' | '【');
    let is_right = |c: char| matches!(c, ']' | ')' | '）' | '】');
    let mut i = 0;
    while i < chars.len() {
        if !is_left(chars[i]) {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < chars.len() && chars[j].is_whitespace() {
            j += 1;
        }
        let d0 = j;
        while j < chars.len() && chars[j].is_ascii_digit() && j - d0 < 4 {
            j += 1;
        }
        let dlen = j - d0;
        if dlen == 0 || (j < chars.len() && chars[j].is_ascii_digit()) {
            i += 1;
            continue;
        }
        let mut k = j;
        while k < chars.len() && chars[k].is_whitespace() {
            k += 1;
        }
        if k >= chars.len() || !is_right(chars[k]) {
            i += 1;
            continue;
        }
        let num_s: String = chars[d0..j].iter().collect();
        if let Ok(n) = num_s.parse::<i64>()
            && n > 0
            && !(1900..=2099).contains(&n)
            && !RESOLUTION_NUMS.contains(&n)
        {
            return format!("seq{n}");
        }
        i += 1;
    }
    String::new()
}

fn base_name(p: &str) -> String {
    let s = p.replace('\\', "/");
    s.rsplit('/').next().unwrap_or("").to_string()
}

const CODE_PREFIX_BLACKLIST: [&str; 36] = [
    "S", "EP", "E", "PART", "PT", "VOL", "DISC", "CD", "CH", "WEB", "BD", "HD", "FHD", "UHD", "SD",
    "MP4", "MKV", "AVI", "X264", "X265", "H264", "H265", "HEVC", "AV1", "AAC", "DTS", "AC3",
    "FLAC", "HDR", "REMUX", "BLURAY", "XXX", "DD", "DDP", "TRUEHD", "ATMOS",
];

/// `duplicates.ts#extractDupCode`：必须带 `-`/`_` 分隔，数字不是年份。
pub fn extract_dup_code(name: &str) -> String {
    let mut s = name.to_string();
    if let Some(i) = s.rfind('.')
        && i > 0
    {
        s = s[..i].to_string();
    }
    let s: String = s.to_uppercase();
    let chars: Vec<char> = s.chars().collect();
    let n = chars.len();
    let mut i = 0;
    while i < n {
        let left_ok =
            i == 0 || !(chars[i - 1].is_ascii_uppercase() || chars[i - 1].is_ascii_digit());
        if !left_ok || !chars[i].is_ascii_uppercase() {
            i += 1;
            continue;
        }
        let p0 = i;
        while i < n && chars[i].is_ascii_uppercase() && i - p0 < 6 {
            i += 1;
        }
        let plen = i - p0;
        if plen < 2 || (i < n && chars[i].is_ascii_uppercase()) {
            i = p0 + 1;
            continue;
        }
        if i >= n || (chars[i] != '-' && chars[i] != '_') {
            i = p0 + 1;
            continue;
        }
        let sep = i;
        i += 1;
        let d0 = i;
        while i < n && chars[i].is_ascii_digit() && i - d0 < 5 {
            i += 1;
        }
        let dlen = i - d0;
        if dlen < 2 || (i < n && chars[i].is_ascii_digit()) {
            i = sep + 1;
            continue;
        }
        let prefix: String = chars[p0..p0 + plen].iter().collect();
        let num: String = chars[d0..i].iter().collect();
        if CODE_PREFIX_BLACKLIST.contains(&prefix.as_str()) {
            continue;
        }
        let num_v = num.parse::<i64>().unwrap_or(0);
        if (1900..=2099).contains(&num_v) {
            continue;
        }
        return format!("{prefix}-{num}");
    }
    String::new()
}

pub fn has_word(text: &str) -> bool {
    text.chars().any(|c| {
        c.is_ascii_lowercase()
            || ('\u{4e00}'..='\u{9fff}').contains(&c)
            || ('\u{3040}'..='\u{30ff}').contains(&c)
    })
}

fn is_part_boundary(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '.' | '_'
                | '-'
                | '['
                | ']'
                | '('
                | ')'
                | '{'
                | '}'
                | '/'
                | '\\'
                | '|'
                | ','
                | '，'
                | '、'
                | ':'
                | '：'
        )
}

fn num_norm(raw: &str) -> String {
    let n = raw.parse::<i64>().unwrap_or(0);
    if n == 0 {
        raw.to_string()
    } else {
        n.to_string()
    }
}

/// `duplicates.ts#partToken`
pub fn part_token(text: &str) -> String {
    let s = text.to_string();
    let lower = s.to_lowercase();
    let lchars: Vec<char> = lower.chars().collect();
    let orig: Vec<char> = s.chars().collect();
    let n = lchars.len();
    // m1: (cd|part|pt|disc|disk)[\s._-]*([0-9]{1,2})(?![0-9])
    for i in 0..n {
        if i > 0 && lchars[i - 1].is_ascii_alphanumeric() {
            continue;
        }
        for kw in ["cd", "part", "pt", "disc", "disk"] {
            let k: Vec<char> = kw.chars().collect();
            if i + k.len() > n || lchars[i..i + k.len()] != k[..] {
                continue;
            }
            let mut j = i + k.len();
            while j < n && matches!(lchars[j], '.' | '_' | '-' | ' ' | '\t' | '\n' | '\r') {
                j += 1;
            }
            let d0 = j;
            while j < n && lchars[j].is_ascii_digit() && j - d0 < 2 {
                j += 1;
            }
            if j - d0 == 0 || (j < n && lchars[j].is_ascii_digit()) {
                continue;
            }
            let num: String = orig[d0..j].iter().collect();
            return format!("{kw}{}", num_norm(&num));
        }
    }
    // m2: 第\s*([0-9]{1,3})\s*[集话話篇]
    for i in 0..n {
        if orig[i] != '第' {
            continue;
        }
        if i > 0 && lchars[i - 1].is_ascii_digit() {
            continue;
        }
        let mut j = i + 1;
        while j < n && orig[j].is_whitespace() {
            j += 1;
        }
        let d0 = j;
        while j < n && orig[j].is_ascii_digit() && j - d0 < 3 {
            j += 1;
        }
        if j - d0 == 0 || (j < n && orig[j].is_ascii_digit()) {
            continue;
        }
        let mut k = j;
        while k < n && orig[k].is_whitespace() {
            k += 1;
        }
        if k < n && matches!(orig[k], '集' | '话' | '話' | '篇') {
            let num: String = orig[d0..j].iter().collect();
            return format!("ep{}", num_norm(&num));
        }
    }
    // m3: 分卷词（前后必须是边界）
    let parts = ["上", "下", "前編", "後編", "前篇", "后篇"];
    for i in 0..n {
        let left = i == 0 || is_part_boundary(orig[i - 1]);
        if !left {
            continue;
        }
        // 这些词都是单字符或两字符，按 JS 交替顺序匹配
        for tok in parts {
            let t: Vec<char> = tok.chars().collect();
            if i + t.len() > n || orig[i..i + t.len()] != t[..] {
                continue;
            }
            let right = i + t.len() == n || is_part_boundary(orig[i + t.len()]);
            if right {
                return format!("part{tok}");
            }
        }
    }
    String::new()
}

fn pad2(n: i64) -> String {
    if n < 10 {
        format!("0{n}")
    } else {
        n.to_string()
    }
}

/// `duplicates.ts#seasonEpKey`
pub fn season_ep_key(season: Option<i64>, episode: Option<i64>, rel_path: &str) -> String {
    let ep = episode.unwrap_or(0);
    if ep > 0 {
        let se = match season.unwrap_or(0) {
            0 => 1,
            v => v,
        };
        return format!("s{}e{}", pad2(se), pad2(ep));
    }
    let chars: Vec<char> = rel_path.chars().collect();
    let n = chars.len();
    let mut i = 0;
    while i < n {
        if (chars[i] == 's' || chars[i] == 'S') && (i == 0 || !chars[i - 1].is_ascii_alphanumeric())
        {
            let mut j = i + 1;
            let d0 = j;
            while j < n && chars[j].is_ascii_digit() && j - d0 < 2 {
                j += 1;
            }
            if j > d0 && (j >= n || !chars[j].is_ascii_digit()) {
                let mut k = j;
                while k < n && matches!(chars[k], '.' | '_' | '-' | ' ' | '\t' | '\n' | '\r') {
                    k += 1;
                }
                if k < n && (chars[k] == 'e' || chars[k] == 'E') {
                    k += 1;
                    if k < n && (chars[k] == 'p' || chars[k] == 'P') {
                        k += 1;
                    }
                    let e0 = k;
                    while k < n && chars[k].is_ascii_digit() && k - e0 < 4 {
                        k += 1;
                    }
                    if k > e0 && (k >= n || !chars[k].is_ascii_digit()) {
                        let s_num: String = chars[d0..j].iter().collect();
                        let e_num: String = chars[e0..k].iter().collect();
                        let s_v = s_num.parse::<i64>().unwrap_or(1);
                        let s_v = if s_v == 0 { 1 } else { s_v };
                        let e_v = e_num.parse::<i64>().unwrap_or(0);
                        return format!("s{}e{}", pad2(s_v), pad2(e_v));
                    }
                }
            }
        }
        i += 1;
    }
    String::new()
}

fn ltx_marker(file_name: &str) -> bool {
    let lower = file_name.to_lowercase();
    let b = lower.as_bytes();
    let mut from = 0;
    while let Some(pos) = lower[from..].find("ltx") {
        let i = from + pos;
        let left_ok =
            i == 0 || matches!(b[i - 1], b'.' | b'_' | b'-' | b' ' | b'\t' | b'\n' | b'\r');
        let end = i + 3;
        let right_ok =
            end == b.len() || matches!(b[end], b'.' | b'_' | b'-' | b' ' | b'\t' | b'\n' | b'\r');
        if left_ok && right_ok {
            return true;
        }
        from = i + 1;
    }
    false
}

struct UnionFind {
    parent: Vec<usize>,
    rank: Vec<u8>,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        UnionFind {
            parent: (0..n).collect(),
            rank: vec![0; n],
        }
    }
    fn find(&mut self, x: usize) -> usize {
        let mut root = x;
        while self.parent[root] != root {
            root = self.parent[root];
        }
        let mut cur = x;
        while self.parent[cur] != cur {
            let next = self.parent[cur];
            self.parent[cur] = root;
            cur = next;
        }
        root
    }
    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return;
        }
        if self.rank[ra] < self.rank[rb] {
            self.parent[ra] = rb;
        } else if self.rank[ra] > self.rank[rb] {
            self.parent[rb] = ra;
        } else {
            self.parent[rb] = ra;
            self.rank[ra] += 1;
        }
    }
}

struct LightRow {
    id: String,
    title: String,
    nfo_name: String,
    nfo_original_name: String,
    nfo_imdb_id: Option<String>,
    nfo_douban_id: Option<String>,
    code: Option<String>,
    nfo_year: Option<i64>,
    rel_path: String,
    season: Option<i64>,
    episode: Option<i64>,
}

struct Meta {
    imdb: String,
    douban: String,
    code: String,
    title: String,
    title_ok: bool,
    part: String,
    se: String,
    seq: String,
    year: i64,
}

impl Meta {
    fn suffix(&self) -> String {
        let mut s = String::new();
        if !self.se.is_empty() {
            s.push('#');
            s.push_str(&self.se);
        }
        if !self.seq.is_empty() {
            s.push('@');
            s.push_str(&self.seq);
        }
        s
    }
}

struct FullRow {
    id: String,
    title: String,
    rel_path: String,
    size: i64,
    mtime: i64,
    duration: Option<i64>,
    width: Option<i64>,
    height: Option<i64>,
    video_codec: Option<String>,
    code: Option<String>,
    nfo_year: Option<i64>,
    nfo_score: Option<f64>,
    nfo_poster: Option<String>,
    nfo_fanart: Option<String>,
    nfo_thumb: Option<String>,
    uncensored: i64,
    chinese_sub: i64,
    is_4k: i64,
    hdr10: i64,
    hdr10plus: i64,
    hlg: i64,
    dolby_vision: i64,
    dolby_atmos: i64,
    nfo_actors: Option<String>,
}

impl FullRow {
    fn from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(FullRow {
            id: opt_str(r, "id")?.unwrap_or_default(),
            title: opt_str(r, "title")?.unwrap_or_default(),
            rel_path: opt_str(r, "rel_path")?.unwrap_or_default(),
            size: opt_i64(r, "size")?.unwrap_or(0),
            mtime: opt_i64(r, "mtime")?.unwrap_or(0),
            duration: opt_i64(r, "duration")?,
            width: opt_i64(r, "width")?,
            height: opt_i64(r, "height")?,
            video_codec: opt_str(r, "video_codec")?,
            code: opt_str(r, "code")?,
            nfo_year: opt_i64(r, "nfo_year")?,
            nfo_score: opt_f64(r, "nfo_score")?,
            nfo_poster: opt_str(r, "nfo_poster")?,
            nfo_fanart: opt_str(r, "nfo_fanart")?,
            nfo_thumb: opt_str(r, "nfo_thumb")?,
            uncensored: opt_i64(r, "uncensored")?.unwrap_or(0),
            chinese_sub: opt_i64(r, "chinese_sub")?.unwrap_or(0),
            is_4k: opt_i64(r, "is_4k")?.unwrap_or(0),
            hdr10: opt_i64(r, "hdr10")?.unwrap_or(0),
            hdr10plus: opt_i64(r, "hdr10plus")?.unwrap_or(0),
            hlg: opt_i64(r, "hlg")?.unwrap_or(0),
            dolby_vision: opt_i64(r, "dolby_vision")?.unwrap_or(0),
            dolby_atmos: opt_i64(r, "dolby_atmos")?.unwrap_or(0),
            nfo_actors: opt_str(r, "nfo_actors")?,
        })
    }
}

#[derive(Clone)]
struct DupItem {
    json: Value,
    part: String,
    width: Option<i64>,
    height: Option<i64>,
    duration: Option<i64>,
    size: i64,
    mtime: i64,
    btime: i64,
    chinese_sub: bool,
    suggested: bool,
}

fn birthtime_of(root: &str, rel: &str) -> i64 {
    let Ok(abs) = resolve_any_path(root, Some(rel)) else {
        return 0;
    };
    match std::fs::metadata(Path::new(&abs)).and_then(|m| m.created()) {
        Ok(t) => t
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0),
        Err(_) => 0,
    }
}

fn clamp_limit(q: &Map<String, Value>) -> i64 {
    let n = match q.get("limit") {
        Some(v) => js_number(Some(v)),
        None => 0.0,
    };
    if !n.is_finite() || n == 0.0 {
        100
    } else {
        (n.trunc() as i64).clamp(1, 500)
    }
}

async fn duplicates_get(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let started = Instant::now();
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let limit = clamp_limit(&q) as usize;
    let library_id = query_str(&q, "libraryId");
    let exclude_raw = query_str(&q, "excludeActors");

    let lib = if library_id.is_empty() {
        None
    } else {
        Some(library_id.clone())
    };
    let rows_res = state
        .db
        .read(move |conn| {
            let offline = offline_smb_prefixes(conn)?;
            let mut sql = String::from(
                "select id, title, nfo_name, nfo_original_name, nfo_imdb_id, nfo_douban_id, \
                        code, nfo_year, rel_path, season, episode \
                   from video_items where media_type = 'video'",
            );
            let mut params: Vec<SqlValue> = Vec::new();
            if let Some(lib) = lib {
                sql.push_str(" and library_id = ?");
                params.push(SqlValue::Text(lib));
            }
            if !offline.is_empty() {
                let (off_sql, off_params) = offline_cond(&offline, "rel_path");
                sql.push_str(&format!(" and {off_sql}"));
                params.extend(off_params);
            }
            sql.push_str(" order by id asc");
            let mut stmt = conn.prepare(&sql)?;
            let mut out = Vec::new();
            let mut qrows = stmt.query(params_from_iter(params.iter()))?;
            while let Some(r) = qrows.next()? {
                out.push(LightRow {
                    id: opt_str(r, "id")?.unwrap_or_default(),
                    title: opt_str(r, "title")?.unwrap_or_default(),
                    nfo_name: opt_str(r, "nfo_name")?.unwrap_or_default(),
                    nfo_original_name: opt_str(r, "nfo_original_name")?.unwrap_or_default(),
                    nfo_imdb_id: opt_str(r, "nfo_imdb_id")?,
                    nfo_douban_id: opt_str(r, "nfo_douban_id")?,
                    code: opt_str(r, "code")?,
                    nfo_year: opt_i64(r, "nfo_year")?,
                    rel_path: opt_str(r, "rel_path")?.unwrap_or_default(),
                    season: opt_i64(r, "season")?,
                    episode: opt_i64(r, "episode")?,
                });
            }
            Ok(out)
        })
        .await;
    let rows = match rows_res {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    let took = || started.elapsed().as_millis() as i64;
    if rows.len() < 2 {
        return json_ok(json!({
            "groups": [],
            "totalGroups": 0,
            "scanned": rows.len(),
            "tookMs": took(),
        }));
    }

    let meta: Vec<Meta> = rows
        .iter()
        .map(|r| {
            let imdb = r.nfo_imdb_id.as_deref().unwrap_or("").trim().to_lowercase();
            let douban = r.nfo_douban_id.as_deref().unwrap_or("").trim().to_string();
            let nfo_name = r.nfo_name.trim().to_string();
            let nfo_original = r.nfo_original_name.trim().to_string();
            let raw_code = r.code.as_deref().unwrap_or("").trim().to_uppercase();
            let code = if raw_code.is_empty() {
                extract_dup_code(&format!("{nfo_name} {nfo_original}"))
            } else {
                raw_code
            };
            let nfo_title = {
                let a = duplicate_key(&nfo_name);
                if a.is_empty() {
                    duplicate_key(&nfo_original)
                } else {
                    a
                }
            };
            let title_ok = nfo_title.encode_utf16().count() >= 4 && has_word(&nfo_title);
            let part = part_token(&format!("{} {} {}", r.rel_path, nfo_name, nfo_original));
            let year = r.nfo_year.unwrap_or(0);
            let seq = {
                let a = seq_token(&nfo_name);
                if !a.is_empty() {
                    a
                } else {
                    let b = seq_token(&nfo_original);
                    if !b.is_empty() {
                        b
                    } else {
                        seq_token(&base_name(&r.rel_path))
                    }
                }
            };
            Meta {
                imdb,
                douban,
                code,
                title: if title_ok { nfo_title } else { String::new() },
                title_ok,
                part,
                se: season_ep_key(r.season, r.episode, &r.rel_path),
                seq,
                year: if year > 1800 && year < 2200 { year } else { 0 },
            }
        })
        .collect();

    let mut uf = UnionFind::new(rows.len());
    let mut first_by_key: HashMap<String, usize> = HashMap::new();
    let mut key_of_index: HashMap<usize, String> = HashMap::new();
    let n = rows.len();
    for (i, m) in meta.iter().enumerate() {
        let sfx = m.suffix();
        for (prefix, val) in [("imdb", &m.imdb), ("douban", &m.douban), ("code", &m.code)] {
            if val.is_empty() {
                continue;
            }
            let key = format!("{prefix}:{val}{sfx}");
            match first_by_key.get(&key) {
                Some(&prev) => uf.union(prev, i),
                None => {
                    first_by_key.insert(key.clone(), i);
                    key_of_index.entry(i).or_insert(key);
                }
            }
        }
    }

    // 标题 + 年份
    let mut by_title_order: Vec<(String, Vec<usize>)> = Vec::new();
    let mut by_title_idx: HashMap<String, usize> = HashMap::new();
    for (i, m) in meta.iter().enumerate() {
        if !m.title_ok {
            continue;
        }
        let key = format!("{}{}", m.title, m.suffix());
        if let Some(&pos) = by_title_idx.get(&key) {
            by_title_order[pos].1.push(i);
        } else {
            by_title_idx.insert(key.clone(), by_title_order.len());
            by_title_order.push((key, vec![i]));
        }
    }
    for (title_key, idxs) in &by_title_order {
        if idxs.len() < 2 {
            continue;
        }
        let mut years: Vec<i64> = idxs
            .iter()
            .map(|&i| meta[i].year)
            .filter(|&y| y > 0)
            .collect();
        years.sort_unstable();
        years.dedup();
        if years.len() <= 1 {
            for n_i in 1..idxs.len() {
                uf.union(idxs[0], idxs[n_i]);
            }
            key_of_index
                .entry(idxs[0])
                .or_insert_with(|| format!("title:{title_key}"));
            continue;
        }
        let earliest = years[0];
        let mut first_of_year: Vec<(i64, usize)> = Vec::new();
        for &i in idxs {
            let y = if meta[i].year == 0 {
                earliest
            } else {
                meta[i].year
            };
            if let Some(&(_, anchor)) = first_of_year.iter().find(|(yy, _)| *yy == y) {
                uf.union(anchor, i);
            } else {
                first_of_year.push((y, i));
            }
        }
        for (y, anchor) in first_of_year {
            key_of_index
                .entry(anchor)
                .or_insert_with(|| format!("title:{title_key}@{y}"));
        }
    }

    // 聚组
    let mut groups_order: Vec<(usize, Vec<usize>)> = Vec::new();
    let mut groups_idx: HashMap<usize, usize> = HashMap::new();
    for i in 0..n {
        let root = uf.find(i);
        if let Some(&pos) = groups_idx.get(&root) {
            groups_order[pos].1.push(i);
        } else {
            groups_idx.insert(root, groups_order.len());
            groups_order.push((root, vec![i]));
        }
    }
    let mut dup: Vec<(usize, Vec<usize>)> = groups_order
        .into_iter()
        .filter(|(_, v)| v.len() >= 2)
        .collect();
    dup.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(&b.0)));
    let top: Vec<(usize, Vec<usize>)> = dup.into_iter().take(limit).collect();

    let mut ids: Vec<String> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    for (_, idxs) in &top {
        for &i in idxs {
            if seen_ids.insert(rows[i].id.clone()) {
                ids.push(rows[i].id.clone());
            }
        }
    }
    let ids_for_full = ids.clone();
    let full_res = state
        .db
        .read(move |conn| {
            let mut map: HashMap<String, FullRow> = HashMap::new();
            if ids_for_full.is_empty() {
                return Ok(map);
            }
            let ph = std::iter::repeat_n("?", ids_for_full.len())
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "select id, title, rel_path, size, mtime, duration, width, height, video_codec, \
                        code, nfo_year, nfo_score, nfo_poster, nfo_fanart, nfo_thumb, \
                        uncensored, chinese_sub, is_4k, hdr10, hdr10plus, hlg, \
                        dolby_vision, dolby_atmos, nfo_actors \
                   from video_items where id in ({ph})"
            );
            let mut stmt = conn.prepare(&sql)?;
            let mut qrows = stmt.query(params_from_iter(ids_for_full.iter()))?;
            while let Some(r) = qrows.next()? {
                let row = FullRow::from_row(r)?;
                map.insert(row.id.clone(), row);
            }
            Ok(map)
        })
        .await;
    let full = match full_res {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };

    let root = files_root();
    let mut btime_by_id: HashMap<String, i64> = HashMap::new();
    for r in full.values() {
        if r.rel_path.is_empty() {
            continue;
        }
        btime_by_id.insert(r.id.clone(), birthtime_of(&root, &r.rel_path));
    }

    let mut groups: Vec<Value> = Vec::new();
    for (g_root, idxs) in &top {
        let mut items: Vec<DupItem> = Vec::new();
        for &i in idxs {
            let row = &rows[i];
            let r = full.get(&row.id);
            let rel_path = r
                .map(|x| x.rel_path.clone())
                .unwrap_or_else(|| row.rel_path.clone());
            let file_name = rel_path
                .split('/')
                .next_back()
                .unwrap_or(rel_path.as_str())
                .to_string();
            let title = match r.map(|x| x.title.as_str()).unwrap_or("") {
                "" => {
                    if !row.nfo_name.is_empty() {
                        row.nfo_name.clone()
                    } else {
                        row.title.clone()
                    }
                }
                t => t.to_string(),
            };
            let size = r.map(|x| x.size).unwrap_or(0);
            let mtime = r.map(|x| x.mtime).unwrap_or(0);
            let btime = *btime_by_id.get(&row.id).unwrap_or(&0);
            let duration = r.and_then(|x| x.duration);
            let width = r.and_then(|x| x.width);
            let height = r.and_then(|x| x.height);
            let video_codec = r.and_then(|x| x.video_codec.clone());
            let code = r.and_then(|x| x.code.clone());
            let year = r.and_then(|x| x.nfo_year);
            let score = r.and_then(|x| x.nfo_score);
            let has_art = r.is_some_and(|x| {
                !x.nfo_poster.as_deref().unwrap_or("").trim().is_empty()
                    || !x.nfo_fanart.as_deref().unwrap_or("").trim().is_empty()
                    || !x.nfo_thumb.as_deref().unwrap_or("").trim().is_empty()
            });
            let uncensored = r.map(|x| x.uncensored).unwrap_or(0) == 1;
            let chinese_sub = r.map(|x| x.chinese_sub).unwrap_or(0) == 1;
            let is_4k = r.map(|x| x.is_4k).unwrap_or(0) == 1;
            let hdr10 = r.map(|x| x.hdr10).unwrap_or(0) == 1;
            let hdr10plus = r.map(|x| x.hdr10plus).unwrap_or(0) == 1;
            let hlg = r.map(|x| x.hlg).unwrap_or(0) == 1;
            let dolby_vision = r.map(|x| x.dolby_vision).unwrap_or(0) == 1;
            let dolby_atmos = r.map(|x| x.dolby_atmos).unwrap_or(0) == 1;
            let hdr = hdr10 || hdr10plus || hlg || dolby_vision;
            let ltx = ltx_marker(&file_name);
            let is_jp = !extract_dup_code(&file_name).is_empty();
            let actor_keys: Vec<String> =
                parse_actor_names(r.and_then(|x| x.nfo_actors.as_deref()))
                    .into_iter()
                    .map(|x| actor_key(&x))
                    .filter(|k| !k.is_empty())
                    .collect();
            let part = meta[i].part.clone();
            let item_json = json!({
                "id": row.id,
                "title": title,
                "path": rel_path,
                "size": size,
                "mtime": mtime,
                "btime": btime,
                "durationMs": duration,
                "width": width,
                "height": height,
                "videoCodec": video_codec,
                "code": code,
                "year": year,
                "score": score,
                "hasArt": has_art,
                "imdbId": row.nfo_imdb_id,
                "doubanId": row.nfo_douban_id,
                "uncensored": uncensored,
                "chineseSub": chinese_sub,
                "is4k": is_4k,
                "hdr": hdr,
                "dolbyVision": dolby_vision,
                "dolbyAtmos": dolby_atmos,
                "ltx": ltx,
                "isJp": is_jp,
                "actorKeys": actor_keys,
                "part": part,
                "suggestedKeep": false,
            });
            items.push(DupItem {
                json: item_json,
                part,
                width,
                height,
                duration,
                size,
                mtime,
                btime,
                chinese_sub,
                suggested: false,
            });
        }
        // 建议保留按分片桶计算
        let quality = |x: &DupItem| -> f64 {
            (x.width.unwrap_or(0) as f64)
                * (x.height.unwrap_or(0) as f64)
                * 1000.0
                * (if x.chinese_sub { 1.05 } else { 1.0 })
                + (x.duration.unwrap_or(0) as f64) / 1000.0
        };
        let better = |a: &DupItem, b: &DupItem| -> bool {
            let qa = quality(a);
            let qb = quality(b);
            if qa != qb {
                return qa > qb;
            }
            if a.size != b.size {
                return a.size > b.size;
            }
            let ba = a.btime;
            let bb = b.btime;
            if ba > 0 && bb > 0 && ba != bb {
                return ba < bb;
            }
            let ma = a.mtime;
            let mb = b.mtime;
            if ma > 0 && mb > 0 && ma != mb {
                return ma < mb;
            }
            false
        };
        let mut bucket_order: Vec<String> = Vec::new();
        let mut buckets: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, it) in items.iter().enumerate() {
            if buckets.contains_key(&it.part) {
                buckets.get_mut(&it.part).unwrap().push(i);
            } else {
                bucket_order.push(it.part.clone());
                buckets.insert(it.part.clone(), vec![i]);
            }
        }
        for part in bucket_order {
            let list = &buckets[&part];
            let mut keep = list[0];
            for &i in list {
                if better(&items[i], &items[keep]) {
                    keep = i;
                }
            }
            items[keep].suggested = true;
            if let Some(obj) = items[keep].json.as_object_mut() {
                obj.insert("suggestedKeep".into(), json!(true));
            }
        }
        if !items.iter().any(|x| !x.suggested) {
            continue;
        }
        let mut keys: Vec<String> = Vec::new();
        for &i in idxs {
            if let Some(k) = key_of_index.get(&i)
                && !keys.contains(k)
            {
                keys.push(k.clone());
            }
        }
        let key = keys
            .first()
            .cloned()
            .unwrap_or_else(|| format!("group:{g_root}"));
        let group_title = items
            .first()
            .and_then(|x| x.json.get("title"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let group = json!({
            "key": key,
            "title": group_title,
            "count": items.len(),
            "keys": keys,
            "items": items.iter().map(|x| x.json.clone()).collect::<Vec<_>>(),
        });
        groups.push(group);
    }

    // 演员排除（在已构建的组上过滤；用 items 的 actorKeys/title/path）
    let mut excluded_keys: HashSet<String> = HashSet::new();
    let mut excluded_slugs: Vec<String> = Vec::new();
    for raw in exclude_raw.split('|') {
        let name = raw.trim();
        if name.is_empty() {
            continue;
        }
        let key = actor_key(name);
        if key.is_empty() {
            continue;
        }
        excluded_keys.insert(key);
        let slug = name_slug(name);
        let has_cjk = slug.chars().any(|c| {
            ('\u{4e00}'..='\u{9fff}').contains(&c) || ('\u{3040}'..='\u{30ff}').contains(&c)
        });
        let len = slug.encode_utf16().count();
        if (has_cjk && len >= 3) || (!has_cjk && len >= 6) {
            excluded_slugs.push(slug);
        }
    }
    let visible: Vec<Value> = if excluded_keys.is_empty() {
        groups
    } else {
        groups
            .into_iter()
            .filter(|g| {
                let items = g.get("items").and_then(|v| v.as_array());
                let Some(items) = items else { return true };
                !items.iter().any(|it| {
                    let actor_keys: Vec<String> = it
                        .get("actorKeys")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                                .collect()
                        })
                        .unwrap_or_default();
                    if actor_keys.iter().any(|k| excluded_keys.contains(k)) {
                        return true;
                    }
                    if excluded_slugs.is_empty() {
                        return false;
                    }
                    let title = it.get("title").and_then(|v| v.as_str()).unwrap_or("");
                    let path = it.get("path").and_then(|v| v.as_str()).unwrap_or("");
                    let hay = name_slug(&format!("{title} {path}"));
                    excluded_slugs.iter().any(|n| hay.contains(n))
                })
            })
            .collect()
    };
    let total_groups = visible.len();
    json_ok(json!({
        "groups": visible,
        "totalGroups": total_groups,
        "scanned": rows.len(),
        "tookMs": took(),
    }))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new().route("/api/v1/video/duplicates", get(duplicates_get))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_key_strips_noise() {
        assert_eq!(duplicate_key("Movie.2020.1080p.x264-GROUP"), "movie2020");
        assert_eq!(duplicate_key("街拍2023 (55)"), "街拍2023");
        assert_eq!(duplicate_key("Foo [中字] -UC"), "foo");
    }

    #[test]
    fn seq_and_part_and_code() {
        assert_eq!(seq_token("街拍2023 (55)"), "seq55");
        assert_eq!(seq_token("Movie (2020)"), "");
        assert_eq!(seq_token("Movie (1080)"), "");
        assert_eq!(part_token("Movie CD1"), "cd1");
        assert_eq!(part_token("Movie 第3集"), "ep3");
        assert_eq!(part_token("Movie 上"), "part上");
        assert_eq!(part_token("Movie 上卷"), "");
        assert_eq!(extract_dup_code("ABF-017.mp4"), "ABF-017");
        assert_eq!(extract_dup_code("Movie 2020"), "");
        assert_eq!(season_ep_key(Some(1), Some(4), ""), "s01e04");
        assert_eq!(season_ep_key(None, None, "Show.S2E10.mkv"), "s02e10");
    }
}

//! 外挂/内嵌字幕与播放流：
//! `GET /api/v1/video/subtitles`、`GET /api/v1/video/subtitle`、
//! `GET /api/v1/video/stream`、`POST /api/v1/video/subtitle/fetch-library`
//! （迁移自 `routes/subtitles.ts`、`subtitles.ts`、`embedded-subs.ts` 对应片段）。

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::{get, post};
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::js_string;
use colanas_http::query::parse_query;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use colanas_media::{MediaBridge, SubtitleTrackInfo};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};

use crate::files::download::{DownloadReq, download_response};
use crate::files::fs_root::{files_root, resolve_any_path};
use crate::video::sidecars::{js_basename, js_extname, js_stem};
use crate::video::sources::{load_library, offline_smb_prefixes};

const MAX_SUBTITLE_BYTES: i64 = 5 * 1024 * 1024;
const MAX_CUES: usize = 5000;
const EMBEDDED_PREFIX: &str = "#embedded:";
const TRACK_CACHE_MAX: usize = 256;

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

fn bad_request(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::BadRequest, msg), rid)
}

fn not_found(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::NotFound, msg), rid)
}

fn unavailable(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::Unavailable, msg), rid)
}

fn is_offline_path(rel_path: &str, prefixes: &[String]) -> bool {
    let p = rel_path.replace('\\', "/");
    !p.is_empty()
        && prefixes
            .iter()
            .any(|pre| p.starts_with(&pre.replace('\\', "/")))
}

fn js_round(n: f64) -> f64 {
    if n >= 0.0 {
        (n + 0.5).floor()
    } else {
        (n + 0.5).ceil()
    }
}

// ---------------------------------------------------------------- 字幕解析

#[derive(Clone)]
pub(crate) struct SubFile {
    pub(crate) name: String,
    lang: Option<String>,
    format: String,
    size: i64,
}

impl SubFile {
    fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "lang": self.lang,
            "format": self.format,
            "size": self.size,
        })
    }
}

pub(crate) fn list_subtitles(abs_video: &Path) -> Vec<SubFile> {
    let dir = match abs_video.parent() {
        Some(p) => p,
        None => return Vec::new(),
    };
    let file_name = js_basename(&abs_video.to_string_lossy());
    let base = js_stem(&file_name);
    let base_lower = base.to_lowercase();
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in rd.flatten() {
        let name = match entry.file_name().into_string() {
            Ok(n) => n,
            Err(_) => continue,
        };
        let name_ext = js_extname(&name);
        let format = name_ext.strip_prefix('.').unwrap_or("").to_lowercase();
        if !matches!(format.as_str(), "srt" | "ass" | "ssa" | "vtt") {
            continue;
        }
        let stem = if name_ext.is_empty() {
            name.clone()
        } else {
            name[..name.len() - name_ext.len()].to_string()
        };
        let stem_lower = stem.to_lowercase();
        if stem_lower != base_lower && !stem_lower.starts_with(&format!("{base_lower}.")) {
            continue;
        }
        let Ok(meta) = fs::metadata(entry.path()) else {
            continue;
        };
        let base_chars = base.chars().count();
        let lang = if stem.chars().count() > base_chars {
            Some(stem.chars().skip(base_chars + 1).collect())
        } else {
            None
        };
        found.push(SubFile {
            name,
            lang,
            format,
            size: meta.len() as i64,
        });
    }
    found.sort_by(|a, b| {
        locale_compare(
            a.lang.as_deref().unwrap_or(""),
            b.lang.as_deref().unwrap_or(""),
        )
        .then_with(|| locale_compare(&a.name, &b.name))
    });
    found
}

/// Node `localeCompare`（en-US ICU）的轻量近似：先按大小写折叠后的主权重比较，
/// 主权重相同再让同一字母的小写排在大写前；其余不同字符按码点序。
pub(crate) fn locale_compare(a: &str, b: &str) -> std::cmp::Ordering {
    let al = a.to_lowercase();
    let bl = b.to_lowercase();
    match al.cmp(&bl) {
        std::cmp::Ordering::Equal => {
            for (ca, cb) in a.chars().zip(b.chars()) {
                if ca != cb {
                    let ca_l = ca.is_lowercase();
                    let cb_l = cb.is_lowercase();
                    if ca_l != cb_l {
                        return if ca_l {
                            std::cmp::Ordering::Less
                        } else {
                            std::cmp::Ordering::Greater
                        };
                    }
                    return ca.cmp(&cb);
                }
            }
            a.cmp(b)
        }
        ord => ord,
    }
}

fn read_digits(b: &[u8], i: &mut usize, min: usize, max: usize) -> Option<i64> {
    let start = *i;
    let mut val: i64 = 0;
    let mut count = 0;
    while *i < b.len() && b[*i].is_ascii_digit() && count < max {
        val = val * 10 + (b[*i] - b'0') as i64;
        *i += 1;
        count += 1;
    }
    if count < min {
        *i = start;
        return None;
    }
    Some(val)
}

fn parse_time_at(s: &str, start: usize) -> Option<i64> {
    let b = s.as_bytes();
    let mut i = start;
    let h = read_digits(b, &mut i, 1, 3)?;
    if i >= b.len() || b[i] != b':' {
        return None;
    }
    i += 1;
    let m = read_digits(b, &mut i, 1, 2)?;
    if i >= b.len() || b[i] != b':' {
        return None;
    }
    i += 1;
    let sec = read_digits(b, &mut i, 1, 2)?;
    if i >= b.len() || (b[i] != b',' && b[i] != b'.') {
        return None;
    }
    i += 1;
    let frac_start = i;
    let frac = read_digits(b, &mut i, 1, 3)?;
    let frac_len = i - frac_start;
    let frac_ms = match frac_len {
        1 => frac * 100,
        2 => frac * 10,
        _ => frac,
    };
    Some(((h * 60 + m) * 60 + sec) * 1000 + frac_ms)
}

fn parse_time(raw: &str) -> Option<i64> {
    for (i, _) in raw.char_indices() {
        if let Some(ms) = parse_time_at(raw, i) {
            return Some(ms);
        }
    }
    None
}

fn remove_blocks(s: &str, open: char, close: char) -> String {
    let mut out = String::new();
    let mut i = 0usize;
    while i < s.len() {
        let ch = s[i..].chars().next().unwrap_or('\0');
        if ch == open {
            let rest = &s[i + ch.len_utf8()..];
            if let Some(pos) = rest.find(close) {
                i = i + ch.len_utf8() + pos + close.len_utf8();
                continue;
            }
        }
        if ch != '\0' {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn decode_entities(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
}

fn strip_tags(text: &str) -> String {
    let no_tags = remove_blocks(text, '<', '>');
    let no_braces = remove_blocks(&no_tags, '{', '}');
    decode_entities(&no_braces).trim().to_string()
}

#[derive(Clone)]
struct Cue {
    start_ms: i64,
    end_ms: i64,
    text: String,
}

impl Cue {
    fn to_json(&self) -> Value {
        json!({
            "startMs": self.start_ms,
            "endMs": self.end_ms,
            "text": self.text,
        })
    }
}

fn split_blocks(raw: &str) -> Vec<&str> {
    let b = raw.as_bytes();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i + 1 < b.len() {
        if b[i] == b'\n' && b[i + 1] == b'\n' {
            out.push(&raw[start..i]);
            while i < b.len() && b[i] == b'\n' {
                i += 1;
            }
            start = i;
        } else {
            i += 1;
        }
    }
    out.push(&raw[start..]);
    out
}

fn parse_cue_blocks(raw: &str) -> Vec<Cue> {
    let mut cues = Vec::new();
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    for block in split_blocks(&normalized) {
        if cues.len() >= MAX_CUES {
            break;
        }
        let lines: Vec<&str> = block
            .split('\n')
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect();
        if lines.len() < 2 {
            continue;
        }
        let Some(arrow_at) = lines.iter().position(|l| l.contains("-->")) else {
            continue;
        };
        let mut parts = lines[arrow_at].splitn(3, "-->");
        let from_raw = parts.next().unwrap_or("");
        let to_raw = parts.next().unwrap_or("");
        let (Some(start_ms), Some(end_ms)) = (parse_time(from_raw), parse_time(to_raw)) else {
            continue;
        };
        let text = strip_tags(&lines[arrow_at + 1..].join("\n"));
        if text.is_empty() {
            continue;
        }
        cues.push(Cue {
            start_ms,
            end_ms,
            text,
        });
    }
    cues
}

fn strip_kw_colon<'a>(trimmed: &'a str, kw: &str) -> Option<&'a str> {
    let head = trimmed.get(..kw.len())?;
    if !head.eq_ignore_ascii_case(kw) {
        return None;
    }
    let rest = trimmed[kw.len()..].trim_start();
    rest.strip_prefix(':')
}

fn replace_ass_escapes(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() {
            match chars[i + 1] {
                'N' | 'n' => {
                    out.push('\n');
                    i += 2;
                    continue;
                }
                'h' | 'H' => {
                    out.push(' ');
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn parse_ass(raw: &str) -> Vec<Cue> {
    let mut cues = Vec::new();
    let mut in_events = false;
    let mut columns: Vec<String> = Vec::new();
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    for line in normalized.split('\n') {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_events = trimmed.eq_ignore_ascii_case("[events]");
            columns.clear();
            continue;
        }
        if !in_events {
            continue;
        }
        if let Some(payload) = strip_kw_colon(trimmed, "format") {
            columns = payload
                .split(',')
                .map(|c| c.trim().to_lowercase())
                .collect();
            continue;
        }
        let Some(payload) = strip_kw_colon(trimmed, "dialogue") else {
            continue;
        };
        if cues.len() >= MAX_CUES {
            break;
        }
        let parts: Vec<&str> = payload.split(',').collect();
        let start_at = columns.iter().position(|c| c == "start");
        let end_at = columns.iter().position(|c| c == "end");
        let text_at = columns.iter().position(|c| c == "text");
        let (Some(start_at), Some(end_at), Some(text_at)) = (start_at, end_at, text_at) else {
            continue;
        };
        let text = if text_at == columns.len().saturating_sub(1) && text_at < parts.len() {
            parts[text_at..].join(",")
        } else {
            parts.get(text_at).copied().unwrap_or("").to_string()
        };
        let (Some(start_ms), Some(end_ms)) = (
            parse_time(parts.get(start_at).copied().unwrap_or("")),
            parse_time(parts.get(end_at).copied().unwrap_or("")),
        ) else {
            continue;
        };
        let no_braces = remove_blocks(&text, '{', '}');
        let cleaned = replace_ass_escapes(&no_braces).trim().to_string();
        if cleaned.is_empty() {
            continue;
        }
        cues.push(Cue {
            start_ms,
            end_ms,
            text: cleaned,
        });
    }
    cues
}

fn parse_subtitle(raw: &str, format: &str) -> Vec<Cue> {
    if format == "ass" || format == "ssa" {
        return parse_ass(raw);
    }
    if format == "vtt" {
        let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
        let body = if normalized.starts_with("WEBVTT") {
            match normalized.find('\n') {
                Some(pos) => &normalized[pos + 1..],
                None => normalized.as_str(),
            }
        } else {
            normalized.as_str()
        };
        return parse_cue_blocks(body);
    }
    parse_cue_blocks(raw)
}

fn vtt_time(ms: i64) -> String {
    let total = js_round(ms as f64).max(0.0) as i64;
    let hours = total / 3_600_000;
    let minutes = (total % 3_600_000) / 60_000;
    let seconds = (total % 60_000) / 1000;
    let millis = total % 1000;
    format!("{hours:02}:{minutes:02}:{seconds:02}.{millis:03}")
}

fn to_web_vtt(cues: &[Cue]) -> String {
    if cues.is_empty() {
        return "WEBVTT\n".to_string();
    }
    let body = cues
        .iter()
        .enumerate()
        .map(|(i, c)| {
            format!(
                "{}\n{} --> {}\n{}",
                i + 1,
                vtt_time(c.start_ms),
                vtt_time(c.end_ms),
                c.text
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    format!("WEBVTT\n\n{body}\n")
}

fn decode_subtitle_text(buf: &[u8]) -> String {
    let body = if buf.len() >= 3 && buf[0] == 0xef && buf[1] == 0xbb && buf[2] == 0xbf {
        &buf[3..]
    } else {
        buf
    };
    if let Ok(s) = std::str::from_utf8(body) {
        return s.to_string();
    }
    #[cfg(windows)]
    {
        // 与 TS `TextDecoder('gb18030', { fatal: true })` 一致：解出替换符视为失败，继续试 Big5。
        if let Some(s) = win_decode(body, 54936)
            && !s.contains('\u{FFFD}')
        {
            return s;
        }
        if let Some(s) = win_decode(body, 950)
            && !s.contains('\u{FFFD}')
        {
            return s;
        }
    }
    String::from_utf8_lossy(body).into_owned()
}

#[cfg(windows)]
pub(crate) fn win_decode(bytes: &[u8], cp: u32) -> Option<String> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MultiByteToWideChar(
            code_page: u32,
            dw_flags: u32,
            lp_multi_byte_str: *const u8,
            cb_multi_byte: i32,
            lp_wide_char_str: *mut u16,
            cch_wide_char: i32,
        ) -> i32;
    }
    const MB_ERR_INVALID_CHARS: u32 = 0x0000_0008;
    if bytes.is_empty() {
        return Some(String::new());
    }
    // GB18030（54936）要求 dwFlags=0，否则 MultiByteToWideChar 直接 ERROR_INVALID_FLAGS。
    let flags = if cp == 54936 { 0 } else { MB_ERR_INVALID_CHARS };
    let len = i32::try_from(bytes.len()).ok()?;
    let n = unsafe { MultiByteToWideChar(cp, flags, bytes.as_ptr(), len, std::ptr::null_mut(), 0) };
    if n <= 0 {
        return None;
    }
    let mut w = vec![0u16; n as usize];
    let m = unsafe { MultiByteToWideChar(cp, flags, bytes.as_ptr(), len, w.as_mut_ptr(), n) };
    if m <= 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&w[..m as usize]))
}

struct ParsedSubtitle {
    file: SubFile,
    cues: Vec<Cue>,
    vtt: String,
}

enum ReadError {
    TooLarge,
    Unreadable,
}

fn read_subtitle_file(abs_video: &Path, name: &str) -> Result<Option<ParsedSubtitle>, ReadError> {
    let Some(file) = list_subtitles(abs_video)
        .into_iter()
        .find(|f| f.name == name)
    else {
        return Ok(None);
    };
    if file.size > MAX_SUBTITLE_BYTES {
        return Err(ReadError::TooLarge);
    }
    let dir = abs_video.parent().unwrap_or_else(|| Path::new(""));
    let bytes = fs::read(dir.join(&file.name)).map_err(|_| ReadError::Unreadable)?;
    let raw = decode_subtitle_text(&bytes);
    let cues = parse_subtitle(&raw, &file.format);
    let vtt = to_web_vtt(&cues);
    Ok(Some(ParsedSubtitle { file, cues, vtt }))
}

fn parsed_json(p: &ParsedSubtitle) -> Value {
    json!({
        "name": p.file.name,
        "lang": p.file.lang,
        "format": p.file.format,
        "cues": p.cues.iter().map(Cue::to_json).collect::<Vec<_>>(),
        "vtt": p.vtt,
    })
}

// ---------------------------------------------------------------- 内嵌字幕

pub(crate) fn embedded_index(name: &str) -> Option<i64> {
    let rest = name.strip_prefix(EMBEDDED_PREFIX)?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = rest.parse::<i64>().ok()?;
    if n >= 0 { Some(n) } else { None }
}

fn embedded_name(index: i64) -> String {
    format!("{EMBEDDED_PREFIX}{index}")
}

type TrackCache = Mutex<HashMap<(String, i64), Vec<SubtitleTrackInfo>>>;
static TRACK_CACHE: LazyLock<TrackCache> = LazyLock::new(|| Mutex::new(HashMap::new()));

async fn tracks_of(abs: &str, mtime: i64) -> Vec<SubtitleTrackInfo> {
    let bridge = MediaBridge::new();
    if !bridge.available() {
        return Vec::new();
    }
    let key = (abs.to_string(), mtime);
    {
        let g = TRACK_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = g.get(&key) {
            return hit.clone();
        }
    }
    let tracks = bridge.subtitle_tracks(abs).await;
    let mut g = TRACK_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if g.len() >= TRACK_CACHE_MAX
        && let Some(oldest) = g.keys().next().cloned()
    {
        g.remove(&oldest);
    }
    g.insert(key, tracks.clone());
    tracks
}

async fn embedded_files(abs: &str, mtime: i64) -> Vec<SubFile> {
    tracks_of(abs, mtime)
        .await
        .into_iter()
        .filter(|t| t.text)
        .map(|t| SubFile {
            name: embedded_name(t.index as i64),
            lang: t.lang,
            format: "vtt".to_string(),
            size: 0,
        })
        .collect()
}

fn embedded_cache_path(data_dir: &Path, src: &str, mtime: i64, index: i64) -> std::path::PathBuf {
    let mut h = Sha1::new();
    h.update(format!("{src}|{mtime}|{index}").as_bytes());
    let hex = hex::encode(h.finalize());
    data_dir
        .join("subtitles")
        .join(format!("emb-{}.srt", &hex[..32]))
}

/// 抽内嵌字幕轨到缓存 SRT（对齐 TS `ensureEmbeddedFile`）：有轨才抽，成功后返回缓存文件路径。
pub(crate) async fn ensure_embedded_file(
    data_dir: &Path,
    abs: &str,
    mtime: i64,
    index: i64,
) -> Option<std::path::PathBuf> {
    let tracks = tracks_of(abs, mtime).await;
    tracks.iter().find(|t| t.index as i64 == index && t.text)?;
    let dst = embedded_cache_path(data_dir, abs, mtime, index);
    let has_cache = fs::metadata(&dst).is_ok_and(|m| m.len() > 0);
    if !has_cache {
        if let Some(parent) = dst.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let tmp = format!(
            "{}.{}.{}.tmp.srt",
            dst.to_string_lossy(),
            std::process::id(),
            uuid::Uuid::new_v4()
        );
        let bridge = MediaBridge::new();
        let ok = bridge
            .extract_subtitle(abs, index, &tmp, "srt")
            .await
            .is_ok();
        if ok && fs::metadata(&tmp).is_ok_and(|m| m.len() > 0) && fs::rename(&tmp, &dst).is_err() {
            let _ = fs::remove_file(&dst);
            let _ = fs::rename(&tmp, &dst);
        }
        let _ = fs::remove_file(&tmp);
        if !fs::metadata(&dst).is_ok_and(|m| m.len() > 0) {
            return None;
        }
    }
    Some(dst)
}

async fn read_embedded_subtitle(
    data_dir: &Path,
    abs: &str,
    mtime: i64,
    index: i64,
) -> Option<ParsedSubtitle> {
    let tracks = tracks_of(abs, mtime).await;
    let track = tracks
        .iter()
        .find(|t| t.index as i64 == index && t.text)?
        .clone();
    let dst = ensure_embedded_file(data_dir, abs, mtime, index).await?;
    let bytes = fs::read(&dst).ok()?;
    let size = fs::metadata(&dst).ok()?.len() as i64;
    let raw = decode_subtitle_text(&bytes);
    let cues = parse_subtitle(&raw, "srt");
    let vtt = to_web_vtt(&cues);
    Some(ParsedSubtitle {
        file: SubFile {
            name: embedded_name(index),
            lang: track.lang,
            format: "vtt".to_string(),
            size,
        },
        cues,
        vtt,
    })
}

// ---------------------------------------------------------------- 路由

struct SubItemRow {
    rel_path: String,
    mtime: i64,
}

async fn load_sub_item(state: &Arc<KernelState>, id: String) -> Result<Option<SubItemRow>, String> {
    state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare("select rel_path, mtime from video_items where id = ?1")?;
            let mut rows = stmt.query([&id])?;
            match rows.next()? {
                Some(r) => Ok(Some(SubItemRow {
                    rel_path: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    mtime: r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                })),
                None => Ok(None),
            }
        })
        .await
        .map_err(|e| e.to_string())
}

async fn offline_prefixes(state: &Arc<KernelState>) -> Result<Vec<String>, String> {
    state
        .db
        .read(|conn| Ok(offline_smb_prefixes(conn)?))
        .await
        .map_err(|e| e.to_string())
}

async fn subtitles_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let id = q.get("id").map(|v| js_string(Some(v))).unwrap_or_default();
    let item = match load_sub_item(&state, id).await {
        Ok(Some(v)) => v,
        Ok(None) => return not_found(&rid, "video not found"),
        Err(e) => return internal(&rid, e),
    };
    let prefixes = match offline_prefixes(&state).await {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    if is_offline_path(&item.rel_path, &prefixes) {
        return not_found(&rid, "source offline");
    }
    let abs = match resolve_any_path(&files_root(), Some(&item.rel_path)) {
        Ok(v) => v,
        Err(_) => return not_found(&rid, "source missing"),
    };
    let mut items: Vec<Value> = list_subtitles(Path::new(&abs))
        .iter()
        .map(SubFile::to_json)
        .collect();
    for f in embedded_files(&abs, item.mtime).await {
        items.push(f.to_json());
    }
    json_ok(json!({ "items": items }))
}

async fn subtitle_read(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let id = q.get("id").map(|v| js_string(Some(v))).unwrap_or_default();
    let name = q
        .get("name")
        .map(|v| js_string(Some(v)))
        .unwrap_or_default();
    let item = match load_sub_item(&state, id).await {
        Ok(Some(v)) => v,
        Ok(None) => return not_found(&rid, "video not found"),
        Err(e) => return internal(&rid, e),
    };
    let prefixes = match offline_prefixes(&state).await {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    if is_offline_path(&item.rel_path, &prefixes) {
        return not_found(&rid, "source offline");
    }
    let abs = match resolve_any_path(&files_root(), Some(&item.rel_path)) {
        Ok(v) => v,
        Err(_) => return not_found(&rid, "source missing"),
    };
    if let Some(emb) = embedded_index(&name) {
        return match read_embedded_subtitle(&state.data_dir, &abs, item.mtime, emb).await {
            Some(parsed) => json_ok(parsed_json(&parsed)),
            None => not_found(&rid, "subtitle not found"),
        };
    }
    match read_subtitle_file(Path::new(&abs), &name) {
        Ok(Some(parsed)) => json_ok(parsed_json(&parsed)),
        Ok(None) => not_found(&rid, "subtitle not found"),
        Err(ReadError::TooLarge) => error_response(
            &ApiError::code(ErrorCode::TooLarge, "subtitle exceeds 5 MB"),
            &rid,
        ),
        Err(ReadError::Unreadable) => not_found(&rid, "subtitle unreadable"),
    }
}

fn header_string(req: &Request, name: &str) -> Option<String> {
    req.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

async fn video_stream(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let id = q.get("id").map(|v| js_string(Some(v))).unwrap_or_default();
    let item = match load_sub_item(&state, id).await {
        Ok(Some(v)) => v,
        Ok(None) => return not_found(&rid, "video not found"),
        Err(e) => return internal(&rid, e),
    };
    let prefixes = match offline_prefixes(&state).await {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    if is_offline_path(&item.rel_path, &prefixes) {
        return unavailable(&rid, "smb source offline");
    }
    let dl = DownloadReq {
        path: Some(item.rel_path),
        inline: false,
        range: header_string(&req, "range"),
        if_range: header_string(&req, "if-range"),
        if_none_match: header_string(&req, "if-none-match"),
    };
    match download_response(&dl, None).await {
        Ok(res) => res,
        Err(e) => error_response(&e, &rid),
    }
}

async fn subtitle_fetch_library(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = js_string(body.get("id"));
    if id.is_empty() {
        return bad_request(&rid, "id required");
    }
    let lib_res = state
        .db
        .read({
            let id = id.clone();
            move |conn| Ok(load_library(conn, &id)?)
        })
        .await;
    let lib = match lib_res {
        Ok(Some(l)) => l,
        Ok(None) => return not_found(&rid, "library not found"),
        Err(e) => return internal(&rid, e),
    };
    let res = state
        .queue
        .enqueue_if_idle(
            "video.subtitle.fetch",
            &json!({ "libraryId": lib.id, "force": true }),
            None,
            Some(2),
        )
        .await;
    match res {
        Ok((task_id, reused)) => json_ok(json!({
            "id": lib.id,
            "taskId": task_id,
            "reused": reused,
        })),
        Err(e) => internal(&rid, e),
    }
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new()
        .route("/api/v1/video/subtitles", get(subtitles_list))
        .route("/api/v1/video/subtitle", get(subtitle_read))
        .route("/api/v1/video/stream", get(video_stream))
        .route(
            "/api/v1/video/subtitle/fetch-library",
            post(subtitle_fetch_library),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_time_cases() {
        assert_eq!(parse_time("00:00:01,000"), Some(1000));
        assert_eq!(parse_time("1:02:03,500"), Some(3_723_500));
        assert_eq!(parse_time("0:00:05.75"), Some(5750));
        assert_eq!(parse_time("bad"), None);
    }

    #[test]
    fn srt_parse_and_vtt() {
        let raw = "1\r\n00:00:01,000 --> 00:00:04,500\r\n<i>Hello</i> &amp; &lt;world&gt; {\\an8}\r\n\r\n2\r\n00:00:05.250 --> 00:00:06.75\r\nLine1\r\nLine2\r\n";
        let cues = parse_subtitle(raw, "srt");
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].text, "Hello & <world>");
        assert_eq!((cues[1].start_ms, cues[1].end_ms), (5250, 6750));
        assert_eq!(
            to_web_vtt(&cues),
            "WEBVTT\n\n1\n00:00:01.000 --> 00:00:04.500\nHello & <world>\n\n2\n00:00:05.250 --> 00:00:06.750\nLine1\nLine2\n"
        );
    }

    #[test]
    fn ass_and_vtt_parse() {
        let ass = "[Script Info]\nTitle: t\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:03.50,Default,,0,0,0,,{\\an8}Hi there\\NLine2\\hline3\n";
        let cues = parse_subtitle(ass, "ass");
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].text, "Hi there\nLine2 line3");
        let vtt = "WEBVTT - x\n\nNOTE skip\n\nid1\n00:00:02.000 --> 00:00:03.000\n<v Bob>Hi</v> &nbsp;there\n";
        let cues = parse_subtitle(vtt, "vtt");
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].text, "Hi  there");
    }

    #[test]
    fn js_ext_and_embedded_index() {
        assert_eq!(js_extname("movie.zh.srt"), ".srt");
        assert_eq!(embedded_index("#embedded:12"), Some(12));
        assert_eq!(embedded_index("#embedded:x"), None);
        assert_eq!(embedded_index("#embedded:-1"), None);
        assert_eq!(embedded_index("movie.srt"), None);
    }

    #[test]
    fn locale_sort_matches_node_case_order() {
        let mut names = vec!["file.ZH.srt", "file.zh.srt", "file.en.srt", "file.EN.srt"];
        names.sort_by(|a, b| locale_compare(a, b));
        assert_eq!(
            names,
            vec!["file.en.srt", "file.EN.srt", "file.zh.srt", "file.ZH.srt"]
        );
        assert_eq!(locale_compare("a", "B"), std::cmp::Ordering::Less);
        assert_eq!(locale_compare("zh", "ZH"), std::cmp::Ordering::Less);
    }
}

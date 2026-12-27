//! 歌词读取（迁移自 `src/modules/music/lyrics.ts`）：
//!   - LRC 旁挂（同目录同名 `.lrc` 优先）
//!   - 内嵌 ID3v2 `USLT` / `ULT`
//!   - 内嵌 Vorbis comment（flac / ogg / opus）
//!   - 内嵌 MP4 `©lyr`（含 moov 在文件尾部的兜底）
//!
//! 双语对照：同目录 `<base>.<lang>.lrc` 按时间轴（≤1.2s）或行号贴到 `translation`。

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

pub const MAX_HEAD_BYTES: usize = 4 * 1024 * 1024;
const MAX_LINES: usize = 3000;
const MAX_LINE_CHARS: usize = 500;
const TRANSLATION_TOLERANCE_MS: i64 = 1200;

#[derive(Debug, Clone, Default)]
pub struct LyricsLine {
    pub time_ms: Option<i64>,
    pub text: String,
    pub translation: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct LyricsResult {
    pub source: String,
    pub synced: bool,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub by: Option<String>,
    pub lines: Vec<LyricsLine>,
}

impl LyricsResult {
    fn empty() -> Self {
        LyricsResult {
            source: "none".to_string(),
            synced: false,
            ..Default::default()
        }
    }

    pub fn to_json(&self) -> Value {
        let mut m = serde_json::Map::new();
        m.insert("source".into(), json!(self.source));
        m.insert("synced".into(), json!(self.synced));
        if let Some(t) = &self.title {
            m.insert("title".into(), json!(t));
        }
        if let Some(t) = &self.artist {
            m.insert("artist".into(), json!(t));
        }
        if let Some(t) = &self.album {
            m.insert("album".into(), json!(t));
        }
        if let Some(t) = &self.by {
            m.insert("by".into(), json!(t));
        }
        let lines: Vec<Value> = self
            .lines
            .iter()
            .map(|l| {
                let mut lm = serde_json::Map::new();
                if let Some(ms) = l.time_ms {
                    lm.insert("timeMs".into(), json!(ms));
                }
                lm.insert("text".into(), json!(l.text));
                if let Some(tr) = &l.translation {
                    lm.insert("translation".into(), json!(tr));
                }
                Value::Object(lm)
            })
            .collect();
        m.insert("lines".into(), Value::Array(lines));
        Value::Object(m)
    }
}

/// `compat.ts#lrcTextOf`：结构化歌词 → 一整段 LRC 文本
pub fn lrc_text_of(r: &LyricsResult) -> String {
    if r.lines.is_empty() {
        return String::new();
    }
    r.lines
        .iter()
        .map(|line| {
            let tag = match line.time_ms {
                Some(ms) => format!(
                    "[{:02}:{:02}.{:02}]",
                    ms / 60000,
                    (ms % 60000) / 1000,
                    (ms % 1000) / 10
                ),
                None => String::new(),
            };
            match &line.translation {
                Some(tr) if !tr.is_empty() => format!("{tag}{} / {tr}", line.text),
                _ => format!("{tag}{}", line.text),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn trim_line(text: &str) -> String {
    let collapsed: String = {
        let mut out = String::with_capacity(text.len());
        let mut in_ws = false;
        for c in text.chars() {
            if c.is_whitespace() {
                if !in_ws {
                    out.push(' ');
                }
                in_ws = true;
            } else {
                out.push(c);
                in_ws = false;
            }
        }
        out.trim().to_string()
    };
    if collapsed.chars().count() > MAX_LINE_CHARS {
        let mut s: String = collapsed.chars().take(MAX_LINE_CHARS).collect();
        s.push('…');
        s
    } else {
        collapsed
    }
}

/// 尝试匹配 `\[(\d{1,3}):(\d{1,2})(?:[.:](\d{1,3}))?\]`（line 从 `start` 字节起为 '['）
/// 返回 (匹配到的毫秒, 结束字节位置)
fn match_time_tag(line: &str, start: usize) -> Option<(i64, usize)> {
    let bytes = line.as_bytes();
    if bytes.get(start) != Some(&b'[') {
        return None;
    }
    let mut i = start + 1;
    let d1 = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() && i - d1 < 3 {
        i += 1;
    }
    if i == d1 || bytes.get(i) != Some(&b':') {
        return None;
    }
    let min: i64 = line[d1..i].parse().ok()?;
    i += 1;
    let d2 = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() && i - d2 < 2 {
        i += 1;
    }
    if i == d2 {
        return None;
    }
    let sec: i64 = line[d2..i].parse().ok()?;
    let mut frac_ms: i64 = 0;
    if matches!(bytes.get(i), Some(b'.') | Some(b':')) {
        let save = i;
        i += 1;
        let d3 = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() && i - d3 < 3 {
            i += 1;
        }
        if i == d3 {
            return None;
        }
        let frac_raw = &line[d3..i];
        let mut padded = frac_raw.to_string();
        while padded.len() < 3 {
            padded.push('0');
        }
        frac_ms = padded.parse().ok()?;
        if bytes.get(i) != Some(&b']') {
            let _ = save;
            return None;
        }
    } else if bytes.get(i) != Some(&b']') {
        return None;
    }
    i += 1;
    Some((min * 60_000 + sec * 1000 + frac_ms, i))
}

/// `lyrics.ts#parseLrc`
pub fn parse_lrc(raw: &str) -> LyricsResult {
    let mut meta: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut offset_ms: i64 = 0;
    let mut lines: Vec<LyricsLine> = Vec::new();
    let mut saw_time = false;
    let mut plain: Vec<String> = Vec::new();

    for raw_line in raw.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        // META_TAG = /^\[(ti|ar|al|by|offset):(.*)\]$/i
        let mut is_meta = false;
        if line.starts_with('[') && line.ends_with(']') && line.len() >= 3 {
            let inner = &line[1..line.len() - 1];
            if let Some(colon) = inner.find(':') {
                let key = inner[..colon].to_lowercase();
                if matches!(key.as_str(), "ti" | "ar" | "al" | "by" | "offset") {
                    let value = inner[colon + 1..].trim().to_string();
                    if key == "offset" {
                        if let Ok(n) = value.parse::<f64>()
                            && n.is_finite()
                        {
                            offset_ms = n.trunc() as i64;
                        }
                    } else {
                        meta.insert(key, value);
                    }
                    is_meta = true;
                }
            }
        }
        if is_meta {
            continue;
        }

        let mut times: Vec<i64> = Vec::new();
        let mut stripped = String::new();
        let mut i = 0usize;
        while i < line.len() {
            if line.as_bytes()[i] == b'['
                && let Some((ms, end)) = match_time_tag(line, i)
            {
                times.push(ms);
                i = end;
                continue;
            }
            let ch = line[i..].chars().next().unwrap();
            stripped.push(ch);
            i += ch.len_utf8();
        }

        let text = trim_line(stripped.trim());
        if times.is_empty() {
            if !text.is_empty() {
                plain.push(text);
            }
            continue;
        }
        saw_time = true;
        if text.is_empty() {
            continue;
        }
        for t in times {
            lines.push(LyricsLine {
                time_ms: Some(t),
                text: text.clone(),
                translation: None,
            });
        }
    }

    let mut result = LyricsResult {
        source: "embedded".to_string(),
        synced: false,
        title: meta.get("ti").filter(|v| !v.is_empty()).cloned(),
        artist: meta.get("ar").filter(|v| !v.is_empty()).cloned(),
        album: meta.get("al").filter(|v| !v.is_empty()).cloned(),
        by: meta.get("by").filter(|v| !v.is_empty()).cloned(),
        lines: Vec::new(),
    };

    if !saw_time {
        result.lines = plain
            .into_iter()
            .take(MAX_LINES)
            .map(|text| LyricsLine {
                time_ms: None,
                text,
                translation: None,
            })
            .collect();
        return result;
    }

    for l in &mut lines {
        if let Some(t) = l.time_ms {
            l.time_ms = Some((t + offset_ms).max(0));
        }
    }
    lines.sort_by_key(|l| l.time_ms.unwrap_or(0));
    lines.truncate(MAX_LINES);
    result.synced = true;
    result.lines = lines;
    result
}

// ---------------------------------------------------------------- 双语对照

fn normalize_lang(tag: &str) -> String {
    tag.trim().to_lowercase().replace('_', "-")
}

fn is_lang_tag(tag: &str) -> bool {
    // ^[A-Za-z]{2,3}(?:-[A-Za-z0-9]{2,8})?$
    let mut parts = tag.splitn(2, '-');
    let Some(head) = parts.next() else {
        return false;
    };
    if !(head.len() == 2 || head.len() == 3) || !head.chars().all(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    match parts.next() {
        None => true,
        Some(tail) => {
            (2..=8).contains(&tail.len()) && tail.chars().all(|c| c.is_ascii_alphanumeric())
        }
    }
}

/// `lyrics.ts#translationLrcCandidates`
pub fn translation_lrc_candidates(abs: &str, lang: Option<&str>) -> Vec<String> {
    let p = Path::new(abs);
    let dir = match p.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let prefix = format!("{}.", stem.to_lowercase());
    let prefix_len = stem.chars().count() + 1;
    let wanted = normalize_lang(lang.unwrap_or(""));

    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let score = |tag: &str| -> i32 {
        let t = normalize_lang(tag);
        if !wanted.is_empty() {
            if t == wanted {
                return 0;
            }
            let th = t.split('-').next().unwrap_or("");
            let wh = wanted.split('-').next().unwrap_or("");
            if th == wh {
                return 1;
            }
        } else {
            let head = t.split('-').next().unwrap_or("");
            if head == "zh" {
                return 0;
            }
            if head == "en" {
                return 1;
            }
        }
        2
    };

    let mut found: Vec<(String, String)> = Vec::new();
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        let lower = name.to_lowercase();
        if !lower.ends_with(".lrc") || !lower.starts_with(&prefix) {
            continue;
        }
        let chars: Vec<char> = name.chars().collect();
        if chars.len() <= prefix_len + 4 {
            continue;
        }
        let tag: String = chars[prefix_len..chars.len() - 4].iter().collect();
        if !is_lang_tag(&tag) {
            continue;
        }
        found.push((name, tag));
    }
    found.sort_by(|a, b| {
        score(&a.1)
            .cmp(&score(&b.1))
            .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
            .then_with(|| a.1.cmp(&b.1))
    });
    found
        .into_iter()
        .map(|(name, _)| dir.join(name).to_string_lossy().to_string())
        .collect()
}

/// `lyrics.ts#attachTranslation`
pub fn attach_translation(
    lines: &[LyricsLine],
    translation: &[LyricsLine],
    synced: bool,
) -> Vec<LyricsLine> {
    if lines.is_empty() || translation.is_empty() {
        return lines.to_vec();
    }
    let mut out = lines.to_vec();
    if !synced {
        let mut matched = 0;
        for (i, line) in out.iter_mut().enumerate() {
            if let Some(tr) = translation.get(i)
                && !tr.text.is_empty()
            {
                line.translation = Some(tr.text.clone());
                matched += 1;
            }
        }
        return if matched > 0 { out } else { lines.to_vec() };
    }

    let mut timed: Vec<&LyricsLine> = translation.iter().filter(|l| l.time_ms.is_some()).collect();
    timed.sort_by_key(|l| l.time_ms.unwrap_or(0));
    if timed.is_empty() {
        return lines.to_vec();
    }

    let nearest = |ms: i64| -> &LyricsLine {
        let mut lo: i64 = 0;
        let mut hi: i64 = timed.len() as i64 - 1;
        let mut at: usize = 0;
        while lo <= hi {
            let mid = ((lo + hi) >> 1) as usize;
            if timed[mid].time_ms.unwrap_or(0) <= ms {
                at = mid;
                lo = mid as i64 + 1;
            } else {
                hi = mid as i64 - 1;
            }
        }
        if let Some(next) = timed.get(at + 1)
            && (next.time_ms.unwrap_or(0) - ms).abs() < (timed[at].time_ms.unwrap_or(0) - ms).abs()
        {
            return next;
        }
        timed[at]
    };

    let mut matched = 0;
    for line in out.iter_mut() {
        let Some(ms) = line.time_ms else { continue };
        let hit = nearest(ms);
        let hit_ms = hit.time_ms.unwrap_or(0);
        if hit.text.is_empty() || (hit_ms - ms).abs() > TRANSLATION_TOLERANCE_MS {
            continue;
        }
        line.translation = Some(hit.text.clone());
        matched += 1;
    }
    if matched > 0 { out } else { lines.to_vec() }
}

// ---------------------------------------------------------------- 内嵌歌词解析

fn utf16le_to_string(bytes: &[u8]) -> String {
    let mut units: Vec<u16> = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i + 1 < bytes.len() {
        units.push(u16::from_le_bytes([bytes[i], bytes[i + 1]]));
        i += 2;
    }
    String::from_utf16_lossy(&units)
}

fn swap16(bytes: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    let n = out.len() - (out.len() % 2);
    let mut i = 0;
    while i + 1 < n {
        out.swap(i, i + 1);
        i += 2;
    }
    out.truncate(n);
    out
}

fn latin1_to_string(bytes: &[u8]) -> String {
    bytes.iter().map(|b| *b as char).collect()
}

fn decode_id3_text(encoding: u8, buf: &[u8]) -> String {
    match encoding {
        1 => {
            if buf.len() >= 2 && buf[0] == 0xff && buf[1] == 0xfe {
                utf16le_to_string(&buf[2..])
            } else if buf.len() >= 2 && buf[0] == 0xfe && buf[1] == 0xff {
                utf16le_to_string(&swap16(&buf[2..]))
            } else {
                utf16le_to_string(buf)
            }
        }
        2 => {
            if buf.len() % 2 == 1 {
                utf16le_to_string(&swap16(&buf[..buf.len() - 1]))
            } else {
                utf16le_to_string(&swap16(buf))
            }
        }
        3 => String::from_utf8_lossy(buf).to_string(),
        _ => latin1_to_string(buf),
    }
}

fn syncsafe(buf: &[u8], offset: usize) -> usize {
    (((buf[offset] & 0x7f) as usize) << 21)
        | (((buf[offset + 1] & 0x7f) as usize) << 14)
        | (((buf[offset + 2] & 0x7f) as usize) << 7)
        | ((buf[offset + 3] & 0x7f) as usize)
}

fn u32_be(buf: &[u8], at: usize) -> usize {
    ((buf[at] as usize) << 24)
        | ((buf[at + 1] as usize) << 16)
        | ((buf[at + 2] as usize) << 8)
        | (buf[at + 3] as usize)
}

fn u32_le(buf: &[u8], at: usize) -> usize {
    (buf[at] as usize)
        | ((buf[at + 1] as usize) << 8)
        | ((buf[at + 2] as usize) << 16)
        | ((buf[at + 3] as usize) << 24)
}

fn read_uslt_body(body: &[u8]) -> Option<(String, String)> {
    if body.len() < 5 {
        return None;
    }
    let encoding = body[0];
    let rest = &body[4..];
    let split: isize = if encoding == 1 || encoding == 2 {
        let mut found = -1isize;
        let mut i = 0usize;
        while i + 1 < rest.len() {
            if rest[i] == 0 && rest[i + 1] == 0 {
                found = i as isize + 2;
                break;
            }
            i += 2;
        }
        found
    } else {
        match rest.iter().position(|b| *b == 0) {
            Some(p) => p as isize + 1,
            None => -1,
        }
    };
    if split < 0 || split as usize > rest.len() {
        return None;
    }
    let split = split as usize;
    let desc_end = split.saturating_sub(1);
    let descriptor = decode_id3_text(encoding, &rest[..desc_end]).replace('\0', "");
    let lyrics_raw = decode_id3_text(encoding, &rest[split..]);
    let lyrics = lyrics_raw.trim_end_matches('\0').to_string();
    Some((descriptor, lyrics))
}

/// `lyrics.ts#readId3Lyrics`
pub fn read_id3_lyrics(head: &[u8]) -> Option<String> {
    if head.len() < 10 || &head[0..3] != b"ID3" {
        return None;
    }
    let major = head[3];
    let flags = head[5];
    let tag_size = syncsafe(head, 6);
    let body_end = std::cmp::min(head.len(), 10 + tag_size);
    let body = &head[10..body_end];
    if body.is_empty() {
        return None;
    }

    let mut pos: usize = 0;
    if flags & 0x40 != 0 {
        if body.len() < 4 {
            return None;
        }
        let ext_size = if major == 4 {
            syncsafe(body, 0)
        } else {
            u32_be(body, 0) + 4
        };
        pos += std::cmp::max(4, ext_size);
    }

    let mut fallback: Option<String> = None;

    while pos < body.len() {
        if major == 2 {
            if pos + 6 > body.len() {
                break;
            }
            let id = latin1_to_string(&body[pos..pos + 3]);
            if !id
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
            {
                break;
            }
            let size = ((body[pos + 3] as usize) << 16)
                | ((body[pos + 4] as usize) << 8)
                | (body[pos + 5] as usize);
            let body_start = pos + 6;
            if body_start + size > body.len() {
                break;
            }
            if id == "ULT"
                && let Some((descriptor, lyrics)) =
                    read_uslt_body(&body[body_start..body_start + size])
            {
                if !lyrics.is_empty() && fallback.is_none() {
                    fallback = Some(lyrics.clone());
                }
                if !lyrics.is_empty() && descriptor.is_empty() {
                    return Some(lyrics);
                }
            }
            pos = body_start + size;
            continue;
        }

        if pos + 10 > body.len() {
            break;
        }
        let id = latin1_to_string(&body[pos..pos + 4]);
        if id.len() != 4
            || !id
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        {
            break;
        }
        let size = if major == 4 {
            syncsafe(body, pos + 4)
        } else {
            u32_be(body, pos + 4)
        };
        let body_start = pos + 10;
        if size == 0 || body_start + size > body.len() {
            break;
        }
        if id == "USLT"
            && let Some((descriptor, lyrics)) = read_uslt_body(&body[body_start..body_start + size])
            && !lyrics.is_empty()
        {
            if descriptor.is_empty() {
                return Some(lyrics);
            }
            if fallback.is_none() {
                fallback = Some(lyrics);
            }
        }
        pos = body_start + size;
    }

    fallback
}

const MAX_COMMENTS: usize = 512;

/// `lyrics.ts#readVorbisComments`
fn read_vorbis_comments(buf: &[u8], offset: usize) -> Option<(Vec<String>, usize)> {
    if offset + 4 > buf.len() {
        return None;
    }
    let vendor_len = u32_le(buf, offset);
    let mut at = offset + 4 + vendor_len;
    if at + 4 > buf.len() {
        return None;
    }
    let count = u32_le(buf, at);
    at += 4;
    let mut entries: Vec<String> = Vec::new();
    for _ in 0..count {
        if entries.len() >= MAX_COMMENTS {
            break;
        }
        if at + 4 > buf.len() {
            break;
        }
        let len = u32_le(buf, at);
        at += 4;
        if at + len > buf.len() {
            break;
        }
        entries.push(String::from_utf8_lossy(&buf[at..at + len]).to_string());
        at += len;
    }
    Some((entries, at))
}

fn pick_vorbis_lyrics(entries: &[String]) -> Option<String> {
    let mut fallback: Option<String> = None;
    for entry in entries {
        let Some(eq) = entry.find('=') else { continue };
        if eq == 0 {
            continue;
        }
        let key = entry[..eq].to_uppercase();
        let value = entry[eq + 1..].trim_end_matches('\0').trim().to_string();
        if value.is_empty() {
            continue;
        }
        if key == "LYRICS" || key == "UNSYNCEDLYRICS" || key == "UNSYNCED LYRICS" {
            return Some(value);
        }
        if key == "SYNCEDLYRICS" && fallback.is_none() {
            fallback = Some(value);
        }
    }
    fallback
}

/// `lyrics.ts#readFlacLyrics`
pub fn read_flac_lyrics(head: &[u8]) -> Option<String> {
    if head.len() < 4 || &head[0..4] != b"fLaC" {
        return None;
    }
    let mut pos = 4usize;
    while pos + 4 <= head.len() {
        let header = head[pos];
        let last = (header & 0x80) != 0;
        let kind = header & 0x7f;
        let length = ((head[pos + 1] as usize) << 16)
            | ((head[pos + 2] as usize) << 8)
            | (head[pos + 3] as usize);
        let start = pos + 4;
        let end = start + length;
        if end > head.len() {
            return None;
        }
        if kind == 4 {
            let block = &head[start..end];
            if block.len() < 8 {
                return None;
            }
            let comments = read_vorbis_comments(block, 0)?;
            return pick_vorbis_lyrics(&comments.0);
        }
        if last {
            break;
        }
        pos = end;
    }
    None
}

// ---------------------------------------------------------------- MP4 / M4A

const MP4_CONTAINERS: &[&[u8]] = &[
    b"moov", b"udta", b"ilst", b"trak", b"mdia", b"minf", b"stbl", b"moof", b"traf",
];

fn read_mp4_data_atom(buf: &[u8], start: usize, end: usize) -> Option<String> {
    let mut pos = start;
    while pos + 8 <= end {
        let size = u32_be(buf, pos);
        if size < 8 || pos + size > end {
            break;
        }
        let kind = &buf[pos + 4..pos + 8];
        if kind == b"data" && pos + 16 <= pos + size {
            let data_type = u32_be(buf, pos + 8) & 0x00ff_ffff;
            let payload = &buf[pos + 16..pos + size];
            let text = if data_type == 2 {
                utf16le_to_string(payload)
            } else {
                String::from_utf8_lossy(payload).to_string()
            };
            let text = text.trim_end_matches('\0').to_string();
            if !text.trim().is_empty() {
                return Some(text);
            }
        }
        pos += size;
    }
    None
}

fn find_mp4_lyric_atom(buf: &[u8], start: usize, end: usize) -> Option<String> {
    let mut pos = start;
    while pos + 8 <= end {
        let mut size = u32_be(buf, pos);
        let kind = &buf[pos + 4..pos + 8];
        let mut header_len = 8usize;
        if size == 1 {
            if pos + 16 > end {
                break;
            }
            let hi = u32_be(buf, pos + 8) as u64;
            let lo = u32_be(buf, pos + 12) as u64;
            let big = (hi << 32) | lo;
            if big > usize::MAX as u64 {
                break;
            }
            size = big as usize;
            header_len = 16;
        } else if size == 0 {
            size = end - pos;
        }
        if size < header_len || pos + size > end {
            break;
        }
        let body_start = pos + header_len;
        let body_end = pos + size;
        if kind == b"\xa9lyr" {
            if let Some(text) = read_mp4_data_atom(buf, body_start, body_end) {
                return Some(text);
            }
        } else if MP4_CONTAINERS.contains(&kind) {
            if let Some(hit) = find_mp4_lyric_atom(buf, body_start, body_end) {
                return Some(hit);
            }
        } else if kind == b"meta" {
            if let Some(hit) = find_mp4_lyric_atom(buf, body_start + 4, body_end) {
                return Some(hit);
            }
            if let Some(hit) = find_mp4_lyric_atom(buf, body_start, body_end) {
                return Some(hit);
            }
        }
        pos = body_end;
    }
    None
}

fn find_bytes(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from >= hay.len() || needle.is_empty() {
        return None;
    }
    hay[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

fn scan_mp4_for_moov(buf: &[u8]) -> Option<String> {
    let mut from = 0usize;
    for _ in 0..32 {
        let at = find_bytes(buf, b"moov", from)?;
        if at < 4 {
            break;
        }
        if let Some(hit) = find_mp4_lyric_atom(buf, at - 4, buf.len()) {
            return Some(hit);
        }
        from = at + 4;
    }
    None
}

/// `lyrics.ts#readMp4Lyrics`
pub fn read_mp4_lyrics(head: &[u8]) -> Option<String> {
    if head.len() < 8 {
        return None;
    }
    find_mp4_lyric_atom(head, 0, head.len()).or_else(|| scan_mp4_for_moov(head))
}

// ---------------------------------------------------------------- OGG / OPUS

const OGG_HEADER_BYTES: usize = 27;
const OGG_MAX_PACKETS: usize = 3;

/// `lyrics.ts#readOggLyrics`
pub fn read_ogg_lyrics(head: &[u8]) -> Option<String> {
    if head.len() < OGG_HEADER_BYTES || &head[0..4] != b"OggS" {
        return None;
    }
    let mut pos = 0usize;
    let mut serial: i64 = -1;
    let mut pending: Vec<u8> = Vec::new();
    let mut packets: Vec<Vec<u8>> = Vec::new();

    while pos + OGG_HEADER_BYTES <= head.len() && packets.len() < OGG_MAX_PACKETS {
        if &head[pos..pos + 4] != b"OggS" {
            break;
        }
        if head[pos + 4] != 0 {
            break;
        }
        let page_serial = u32_le(head, pos + 14) as u32;
        let segments = head[pos + 26] as usize;
        let table_start = pos + OGG_HEADER_BYTES;
        if table_start + segments > head.len() {
            break;
        }
        let mut payload_at = table_start + segments;
        let mut page_end = payload_at;
        for i in 0..segments {
            page_end += head[table_start + i] as usize;
        }
        if page_end > head.len() {
            break;
        }
        if serial == -1 {
            serial = page_serial as i64;
        }
        if page_serial as i64 == serial {
            for i in 0..segments {
                if packets.len() >= OGG_MAX_PACKETS {
                    break;
                }
                let lacing = head[table_start + i] as usize;
                pending.extend_from_slice(&head[payload_at..payload_at + lacing]);
                payload_at += lacing;
                if lacing < 255 {
                    packets.push(std::mem::take(&mut pending));
                }
            }
        }
        pos = page_end;
    }

    if packets.len() < 2 {
        return None;
    }
    let id_packet = &packets[0];
    let comment_packet = &packets[1];

    let offset: isize = if id_packet.starts_with(b"\x01vorbis") {
        if comment_packet.starts_with(b"\x03vorbis") {
            7
        } else {
            -1
        }
    } else if id_packet.starts_with(b"OpusHead") {
        if comment_packet.starts_with(b"OpusTags") {
            8
        } else {
            -1
        }
    } else {
        -1
    };
    if offset < 0 {
        return None;
    }
    let comments = read_vorbis_comments(comment_packet, offset as usize)?;
    pick_vorbis_lyrics(&comments.0)
}

// ---------------------------------------------------------------- 文件读取

async fn read_head(abs: &str) -> Option<Vec<u8>> {
    let mut f = tokio::fs::File::open(abs).await.ok()?;
    let mut buf = vec![0u8; MAX_HEAD_BYTES];
    let mut filled = 0usize;
    loop {
        let n = f.read(&mut buf[filled..]).await.ok()?;
        if n == 0 {
            break;
        }
        filled += n;
        if filled >= MAX_HEAD_BYTES {
            break;
        }
    }
    buf.truncate(filled);
    Some(buf)
}

async fn read_tail(abs: &str) -> Option<Vec<u8>> {
    let st = tokio::fs::metadata(abs).await.ok()?;
    let size = st.len() as usize;
    let bytes = std::cmp::min(MAX_HEAD_BYTES, size);
    if bytes == 0 {
        return None;
    }
    let mut f = tokio::fs::File::open(abs).await.ok()?;
    let start = size.saturating_sub(bytes);
    f.seek(std::io::SeekFrom::Start(start as u64)).await.ok()?;
    let mut buf = vec![0u8; bytes];
    let mut filled = 0usize;
    loop {
        let n = f.read(&mut buf[filled..]).await.ok()?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    buf.truncate(filled);
    Some(buf)
}

fn sidecar_lrc_path(abs: &str) -> Option<String> {
    let p = Path::new(abs);
    let dir = p.parent().unwrap_or_else(|| Path::new(""));
    let stem = p.file_stem()?.to_string_lossy().to_string();
    for ext in [".lrc", ".LRC", ".Lrc"] {
        let cand = dir.join(format!("{stem}{ext}"));
        if cand.exists() {
            return Some(cand.to_string_lossy().to_string());
        }
    }
    None
}

fn tail_format(abs: &str) -> bool {
    let ext = Path::new(abs)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    matches!(ext.as_str(), "m4a" | "m4b" | "mp4" | "mov" | "aac")
}

async fn read_primary_lyrics(abs: &str) -> LyricsResult {
    if let Some(lrc) = sidecar_lrc_path(abs) {
        let text = tokio::fs::read_to_string(&lrc).await.unwrap_or_default();
        if !text.is_empty() {
            let mut parsed = parse_lrc(&text);
            if !parsed.lines.is_empty() {
                parsed.source = "lrc".to_string();
                return parsed;
            }
        }
    }

    let Some(head) = read_head(abs).await else {
        return LyricsResult::empty();
    };
    let mut embedded = read_id3_lyrics(&head);
    if embedded.is_none() {
        embedded = read_flac_lyrics(&head);
    }
    if embedded.is_none() {
        embedded = read_mp4_lyrics(&head);
    }
    if embedded.is_none() {
        embedded = read_ogg_lyrics(&head);
    }
    let mut resolved = embedded;
    if resolved.is_none()
        && tail_format(abs)
        && let Some(tail) = read_tail(abs).await
    {
        resolved = read_mp4_lyrics(&tail);
    }
    let Some(text) = resolved else {
        return LyricsResult::empty();
    };
    if text.trim().is_empty() {
        return LyricsResult::empty();
    }
    let mut parsed = parse_lrc(&text);
    if parsed.lines.is_empty() {
        return LyricsResult::empty();
    }
    parsed.source = "embedded".to_string();
    parsed
}

async fn with_translation(abs: &str, mut result: LyricsResult, lang: Option<&str>) -> LyricsResult {
    if result.lines.is_empty() {
        return result;
    }
    for file in translation_lrc_candidates(abs, lang) {
        let Ok(st) = tokio::fs::metadata(&file).await else {
            continue;
        };
        let size = st.len() as usize;
        if size == 0 || size > MAX_HEAD_BYTES {
            continue;
        }
        let Ok(text) = tokio::fs::read_to_string(&file).await else {
            continue;
        };
        let parsed = parse_lrc(&text);
        if parsed.lines.is_empty() {
            continue;
        }
        let lines = attach_translation(&result.lines, &parsed.lines, result.synced);
        if lines.iter().any(|l| l.translation.is_some()) {
            result.lines = lines;
            return result;
        }
    }
    result
}

/// `lyrics.ts#readLyrics`
pub async fn read_lyrics(abs: &str, lang: Option<&str>) -> LyricsResult {
    let primary = read_primary_lyrics(abs).await;
    with_translation(abs, primary, lang).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_lrc_times_meta_offset_and_plain() {
        let raw = "[ti:歌名]\n[ar:歌手]\n[offset:-100]\n[00:01.5]第一行\n[01:02.345][02:00]重复\n[00:10]\n纯文本";
        let r = parse_lrc(raw);
        assert!(r.synced);
        assert_eq!(r.title.as_deref(), Some("歌名"));
        assert_eq!(r.artist.as_deref(), Some("歌手"));
        // 00:01.5 = 1500ms, offset -100 → 1400
        assert_eq!(r.lines[0].time_ms, Some(1400));
        assert_eq!(r.lines[0].text, "第一行");
        // [01:02.345] → 62345-100; [02:00] → 120000-100
        assert_eq!(r.lines[1].time_ms, Some(62245));
        assert_eq!(r.lines[2].time_ms, Some(119900));
        assert_eq!(r.lines[2].text, "重复");
        // `[00:10]` 无文本不入行；`纯文本` 无时间戳且已 sawTime，不进 plain
        assert_eq!(r.lines.len(), 3);
    }

    #[test]
    fn parse_lrc_plain_text_lines_when_no_time() {
        let r = parse_lrc("第一行\n\n第二行  ");
        assert!(!r.synced);
        assert_eq!(r.source, "embedded");
        assert_eq!(r.lines.len(), 2);
        assert!(r.lines[0].time_ms.is_none());
        assert_eq!(r.lines[1].text, "第二行");
    }

    #[test]
    fn parse_lrc_truncates_long_line() {
        let raw = format!("[00:01]{}", "字".repeat(600));
        let r = parse_lrc(&raw);
        assert_eq!(r.lines[0].text.chars().count(), MAX_LINE_CHARS + 1);
        assert!(r.lines[0].text.ends_with('…'));
    }

    #[test]
    fn attach_translation_by_line_number_and_time() {
        let src = vec![
            LyricsLine {
                time_ms: Some(1000),
                text: "a".into(),
                translation: None,
            },
            LyricsLine {
                time_ms: Some(2000),
                text: "b".into(),
                translation: None,
            },
        ];
        let tr = vec![
            LyricsLine {
                time_ms: None,
                text: "甲".into(),
                translation: None,
            },
            LyricsLine {
                time_ms: None,
                text: "乙".into(),
                translation: None,
            },
        ];
        let out = attach_translation(&src, &tr, false);
        assert_eq!(out[0].translation.as_deref(), Some("甲"));
        let tr2 = vec![LyricsLine {
            time_ms: Some(2900),
            text: "乙".into(),
            translation: None,
        }];
        let out2 = attach_translation(&src, &tr2, true);
        assert!(out2[0].translation.is_none());
        assert_eq!(out2[1].translation.as_deref(), Some("乙"));
        let tr3 = vec![LyricsLine {
            time_ms: Some(5000),
            text: "远".into(),
            translation: None,
        }];
        let out3 = attach_translation(&src, &tr3, true);
        assert!(out3.iter().all(|l| l.translation.is_none()));
    }

    #[test]
    fn lrc_text_of_formats_time_and_translation() {
        let r = LyricsResult {
            source: "lrc".into(),
            synced: true,
            lines: vec![
                LyricsLine {
                    time_ms: Some(62_345),
                    text: "行".into(),
                    translation: Some("line".into()),
                },
                LyricsLine {
                    time_ms: None,
                    text: "尾".into(),
                    translation: None,
                },
            ],
            ..Default::default()
        };
        assert_eq!(lrc_text_of(&r), "[01:02.34]行 / line\n尾");
        assert_eq!(lrc_text_of(&LyricsResult::empty()), "");
    }

    #[test]
    fn id3_uslt_utf8_and_v22() {
        // ID3v2.3: USLT body = enc(3 utf8) + lang + desc\0 + lyrics
        let lyrics = b"hello lyrics";
        let mut body = vec![3u8, b'e', b'n', b'g', b'd', 0];
        body.extend_from_slice(lyrics);
        let mut frame = b"USLT".to_vec();
        frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
        frame.extend_from_slice(&[0, 0]);
        frame.extend_from_slice(&body);
        let mut tag = b"ID3\x03\x00\x00".to_vec();
        let size = frame.len();
        tag.extend_from_slice(&[
            ((size >> 21) & 0x7f) as u8,
            ((size >> 14) & 0x7f) as u8,
            ((size >> 7) & 0x7f) as u8,
            (size & 0x7f) as u8,
        ]);
        tag.extend_from_slice(&frame);
        assert_eq!(read_id3_lyrics(&tag).as_deref(), Some("hello lyrics"));
    }

    #[test]
    fn flac_vorbis_comment_lyrics() {
        let mut vc = Vec::new();
        vc.extend_from_slice(&0u32.to_le_bytes()); // vendor len 0
        vc.extend_from_slice(&2u32.to_le_bytes()); // count
        for entry in ["ARTIST=甲", "LYRICS=[00:01]你好"] {
            vc.extend_from_slice(&(entry.len() as u32).to_le_bytes());
            vc.extend_from_slice(entry.as_bytes());
        }
        let mut flac = b"fLaC".to_vec();
        flac.push(0x84); // last=1, type=4
        flac.extend_from_slice(&[
            ((vc.len() >> 16) & 0xff) as u8,
            ((vc.len() >> 8) & 0xff) as u8,
            (vc.len() & 0xff) as u8,
        ]);
        flac.extend_from_slice(&vc);
        assert_eq!(read_flac_lyrics(&flac).as_deref(), Some("[00:01]你好"));
    }

    #[test]
    fn mp4_lyr_atom_utf8() {
        let text = b"song words";
        let mut data = Vec::new();
        data.extend_from_slice(&((16 + text.len()) as u32).to_be_bytes());
        data.extend_from_slice(b"data");
        data.extend_from_slice(&1u32.to_be_bytes());
        data.extend_from_slice(&0u32.to_be_bytes());
        data.extend_from_slice(text);
        let mut ilst = Vec::new();
        ilst.extend_from_slice(&((8 + data.len()) as u32).to_be_bytes());
        ilst.extend_from_slice(b"\xa9lyr");
        ilst.extend_from_slice(&data);
        let mut moov = Vec::new();
        moov.extend_from_slice(&((8 + 8 + ilst.len()) as u32).to_be_bytes());
        moov.extend_from_slice(b"moov");
        let mut udta = Vec::new();
        udta.extend_from_slice(&((8 + ilst.len()) as u32).to_be_bytes());
        udta.extend_from_slice(b"udta");
        udta.extend_from_slice(&ilst);
        let mut head = Vec::new();
        head.extend_from_slice(b"moov");
        let _ = &mut moov;
        // moov > udta > ilst > ©lyr > data
        let mut m = Vec::new();
        m.extend_from_slice(&((8 + udta.len()) as u32).to_be_bytes());
        m.extend_from_slice(b"moov");
        m.extend_from_slice(&udta);
        assert_eq!(read_mp4_lyrics(&m).as_deref(), Some("song words"));
    }

    #[test]
    fn lang_tag_validation() {
        assert!(is_lang_tag("zh"));
        assert!(is_lang_tag("zh-CN"));
        assert!(is_lang_tag("en"));
        assert!(!is_lang_tag("z"));
        assert!(!is_lang_tag("zh-CN-x"));
        assert!(!is_lang_tag("中文"));
    }
}

//! 音乐元数据与封面（迁移自 `src/modules/music/ffmpeg.ts`）。
//!
//! `ffmpeg -i` 的 stderr 已包含容器级 tags 与音频流参数；内嵌封面从 `(attached pic)`
//! 视频流抽一帧。ffmpeg 进程定位 / 超时复用 `crate::video::ffmpeg_media::run_ffmpeg`。

use std::sync::LazyLock;

use tokio::sync::Semaphore;

use crate::video::ffmpeg_media::run_ffmpeg;

pub const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "flac", "wav", "aac", "m4a", "ogg", "opus", "wma", "ape", "alac", "aiff", "aif",
];

#[derive(Debug, Clone, Default)]
pub struct AudioMeta {
    pub duration_ms: Option<i64>,
    pub bitrate: Option<i64>,
    pub sample_rate: Option<i64>,
    pub channels: Option<String>,
    pub codec: Option<String>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub genre: Option<String>,
    pub track_no: Option<i64>,
    pub year: Option<i64>,
    pub has_cover: bool,
}

fn base_name(file: &str) -> &str {
    file.rsplit(['/', '\\']).next().unwrap_or("")
}

/// `ffmpeg.ts#extensionOf`
pub fn extension_of(file: &str) -> String {
    let base = base_name(file);
    match base.rfind('.') {
        Some(idx) => base[idx + 1..].to_lowercase(),
        None => String::new(),
    }
}

/// `ffmpeg.ts#isAudioFile`
pub fn is_audio_file(file: &str) -> bool {
    let ext = extension_of(file);
    AUDIO_EXTENSIONS.contains(&ext.as_str())
}

/// `ffmpeg.ts#titleOf`：去扩展名 trim，空则退回原名
pub fn title_of(file: &str) -> String {
    let base = base_name(file);
    let stem = match base.rfind('.') {
        Some(idx) => &base[..idx],
        None => base,
    };
    let t = stem.trim();
    if t.is_empty() {
        base.to_string()
    } else {
        t.to_string()
    }
}

/// `/Duration:\s*(\d+):(\d{2}):(\d{2})\.(\d{2})/`
pub fn parse_duration(stderr: &str) -> Option<i64> {
    let mut from = 0usize;
    while let Some(rel) = stderr[from..].find("Duration:") {
        let pos = from + rel + "Duration:".len();
        let rest = &stderr[pos..];
        let trimmed = rest.trim_start();
        // h:mm:ss.cc
        let bytes = trimmed.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i > 0 && i + 9 <= bytes.len() {
            let ok = bytes[i] == b':'
                && bytes[i + 1].is_ascii_digit()
                && bytes[i + 2].is_ascii_digit()
                && bytes[i + 3] == b':'
                && bytes[i + 4].is_ascii_digit()
                && bytes[i + 5].is_ascii_digit()
                && bytes[i + 6] == b'.'
                && bytes[i + 7].is_ascii_digit()
                && bytes[i + 8].is_ascii_digit();
            if ok {
                let h: f64 = trimmed[..i].parse().unwrap_or(0.0);
                let mi: f64 = trimmed[i + 1..i + 3].parse().unwrap_or(0.0);
                let s: f64 = trimmed[i + 4..i + 6].parse().unwrap_or(0.0);
                let cs: f64 = trimmed[i + 7..i + 9].parse().unwrap_or(0.0);
                let ms = (h * 3600.0 + mi * 60.0 + s + cs / 100.0) * 1000.0;
                if ms.is_finite() && ms > 0.0 {
                    return Some(ms.round() as i64);
                }
                return None;
            }
        }
        from = pos;
    }
    None
}

/// `ffmpeg.ts#parseContainerTags`：只取第一个 Metadata 块；跳过含 U+FFFD 的乱码值；同名保留第一个
pub fn parse_container_tags(stderr: &str) -> Vec<(String, String)> {
    let mut tags: Vec<(String, String)> = Vec::new();
    let mut in_block = false;
    for raw in stderr.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = line.trim();
        let leading_ws = line.chars().take_while(|c| c.is_whitespace()).count();
        if leading_ws > 0 && trimmed == "Metadata:" {
            if in_block {
                break;
            }
            in_block = true;
            continue;
        }
        if !in_block {
            continue;
        }
        // 块结束：行首非空白（`^\S`）
        if let Some(first) = line.chars().next()
            && !first.is_whitespace()
        {
            break;
        }
        if leading_ws < 2 {
            continue;
        }
        let rest = &line[leading_ws..];
        let key_len = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .map(|c| c.len_utf8())
            .sum::<usize>();
        if key_len == 0 {
            continue;
        }
        let key = &rest[..key_len];
        let after_key = rest[key_len..].trim_start();
        let Some(after_colon) = after_key.strip_prefix(':') else {
            continue;
        };
        let value = after_colon.trim();
        if value.contains('\u{FFFD}') {
            continue;
        }
        let key_lc = key.to_ascii_lowercase();
        if !tags.iter().any(|(k, _)| *k == key_lc) {
            tags.push((key_lc, value.to_string()));
        }
    }
    tags
}

fn tag<'a>(tags: &'a [(String, String)], key: &str) -> Option<&'a str> {
    tags.iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
        .filter(|v| !v.is_empty())
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// `/\b(19|20)\d{2}\b/`
pub fn parse_year(date: Option<&str>) -> Option<i64> {
    let date = date?;
    let bytes = date.as_bytes();
    for i in 0..bytes.len() {
        if i + 4 > bytes.len() {
            break;
        }
        let two = &date[i..i + 2];
        if (two == "19" || two == "20")
            && bytes[i + 2].is_ascii_digit()
            && bytes[i + 3].is_ascii_digit()
        {
            let prev_ok = i == 0 || !is_word_byte(bytes[i - 1]);
            let next_ok = i + 4 >= bytes.len() || !is_word_byte(bytes[i + 4]);
            if prev_ok && next_ok {
                return date[i..i + 4].parse::<i64>().ok();
            }
        }
    }
    None
}

/// `/^(\d{1,3})/`（先 trim）
pub fn parse_track_no(track: Option<&str>) -> Option<i64> {
    let s = track?.trim();
    let digits: String = s
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .take(3)
        .collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<i64>().ok()
}

/// `/Audio:.*?(\d{3,6})\s*Hz/`：找 `Hz` 前 3~6 位数字
fn parse_sample_rate(audio_line: &str) -> Option<i64> {
    let start = audio_line.find("Audio:")?;
    let rest = &audio_line[start + 6..];
    let mut from = 0usize;
    while let Some(rel) = rest[from..].find("Hz") {
        let idx = from + rel;
        // 允许 Hz 前有空白；取紧邻空白前的连续数字（超过 6 位时取末 6 位，对齐正则回溯）
        let head = rest[..idx].trim_end();
        let bytes = head.as_bytes();
        let mut s = bytes.len();
        while s > 0 && bytes[s - 1].is_ascii_digit() {
            s -= 1;
        }
        let digits = &head[s..];
        if digits.len() >= 3 {
            let d = if digits.len() > 6 {
                &digits[digits.len() - 6..]
            } else {
                digits
            };
            return d.parse::<i64>().ok();
        }
        from = idx + 2;
    }
    None
}

/// `/Audio:.*?Hz,\s*([^,]+),/`
fn parse_channels(audio_line: &str) -> Option<String> {
    let start = audio_line.find("Audio:")?;
    let rest = &audio_line[start + 6..];
    let hz = rest.find("Hz,")?;
    let after = rest[hz + 3..].trim_start();
    let comma = after.find(',')?;
    let val = after[..comma].trim();
    if val.is_empty() {
        None
    } else {
        Some(val.to_string())
    }
}

/// `/Audio:\s*([^\s,]+)/`
fn parse_codec(audio_line: &str) -> Option<String> {
    let start = audio_line.find("Audio:")?;
    let rest = audio_line[start + 6..].trim_start();
    let tok: String = rest
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != ',')
        .collect();
    if tok.is_empty() { None } else { Some(tok) }
}

/// `/bitrate:\s*(\d+)\s*kb\/s/`（全 stderr 首个）
fn parse_bitrate(stderr: &str) -> Option<i64> {
    let mut from = 0usize;
    while let Some(rel) = stderr[from..].find("bitrate:") {
        let pos = from + rel + "bitrate:".len();
        let rest = stderr[pos..].trim_start();
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            let after = &rest[digits.len()..];
            let after_trim = after.trim_start();
            if let Some(k) = after_trim.strip_prefix("kb/s") {
                let _ = k;
                if let Ok(n) = digits.parse::<i64>() {
                    return Some(n);
                }
            }
        }
        from = pos;
    }
    None
}

/// `ffmpeg.ts#probeAudio`
pub async fn probe_audio(abs: &str, timeout_ms: u64) -> AudioMeta {
    let args: Vec<String> = vec![
        "-hide_banner".to_string(),
        "-i".to_string(),
        abs.to_string(),
    ];
    let (_code, stderr) = run_ffmpeg(&args, timeout_ms).await;

    let tags = parse_container_tags(&stderr);
    let audio_line = stderr
        .split('\n')
        .find(|l| l.contains("Audio:"))
        .unwrap_or("")
        .to_string();
    let date = tag(&tags, "date").or_else(|| tag(&tags, "year"));
    AudioMeta {
        duration_ms: parse_duration(&stderr),
        bitrate: parse_bitrate(&stderr),
        sample_rate: parse_sample_rate(&audio_line),
        channels: parse_channels(&audio_line),
        codec: parse_codec(&audio_line),
        title: tag(&tags, "title").map(|s| s.to_string()),
        artist: tag(&tags, "artist").map(|s| s.to_string()),
        album: tag(&tags, "album").map(|s| s.to_string()),
        album_artist: tag(&tags, "album_artist")
            .or_else(|| tag(&tags, "albumartist"))
            .map(|s| s.to_string()),
        genre: tag(&tags, "genre").map(|s| s.to_string()),
        track_no: parse_track_no(tag(&tags, "track")),
        year: parse_year(date),
        has_cover: stderr.contains("(attached pic)"),
    }
}

static COVER_SLOT: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(2));

/// `ffmpeg.ts#writeCover`：抽内嵌封面；无封面或失败返回 false
pub async fn write_cover(abs: &str, out: &str, size: i64) -> bool {
    let args: Vec<String> = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-y".to_string(),
        "-i".to_string(),
        abs.to_string(),
        "-map".to_string(),
        "0:v:0".to_string(),
        "-frames:v".to_string(),
        "1".to_string(),
        "-vf".to_string(),
        format!("scale={size}:-2"),
        "-q:v".to_string(),
        "3".to_string(),
        out.to_string(),
    ];
    let ok = {
        let _permit = COVER_SLOT.acquire().await;
        let (code, _stderr) = run_ffmpeg(&args, 20_000).await;
        code == Some(0)
    };
    if !ok {
        let _ = tokio::fs::remove_file(out).await;
        return false;
    }
    let good = match tokio::fs::metadata(out).await {
        Ok(st) => st.len() > 0,
        Err(_) => false,
    };
    if good {
        return true;
    }
    let _ = tokio::fs::remove_file(out).await;
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_and_title_helpers() {
        assert_eq!(extension_of("a/b/Song.FLAC"), "flac");
        assert_eq!(extension_of("noext"), "");
        assert!(is_audio_file("x/y.mp3"));
        assert!(!is_audio_file("x/y.mkv"));
        assert_eq!(title_of("dir/01 - 歌手.flac"), "01 - 歌手");
        assert_eq!(title_of("dir/.hidden"), ".hidden");
        assert_eq!(title_of("dir/ song .mp3 "), "song");
    }

    #[test]
    fn parse_duration_handles_hms_cs() {
        let s = "  Duration: 00:03:45.67, start: 0.000000, bitrate: 320 kb/s";
        assert_eq!(parse_duration(s), Some(225_670));
        assert_eq!(parse_duration("Duration: 01:00:00.00"), Some(3_600_000));
        assert_eq!(parse_duration("nothing"), None);
    }

    #[test]
    fn parse_tags_skips_stream_block_and_bad_values() {
        let stderr = "Input #0, mp3, from 'a.mp3':\n  Metadata:\n    title           : 歌名\n    artist          : 甲\n    artist          : 乙\n    album           : 坏\u{fffd}值\n  Duration: 00:01:02.50, start: 0.000\n  Stream #0:0: Audio: mp3, 44100 Hz, stereo, fltp, 320 kb/s\n    Metadata:\n      title           : 流级标题\n";
        let tags = parse_container_tags(stderr);
        assert_eq!(tag(&tags, "title"), Some("歌名"));
        assert_eq!(tag(&tags, "artist"), Some("甲"));
        assert_eq!(tag(&tags, "album"), None);
    }

    #[test]
    fn parse_stream_line_fields() {
        let line = "  Stream #0:0: Audio: flac, 96000 Hz, stereo, s32 (24 bit)";
        assert_eq!(parse_sample_rate(line), Some(96000));
        assert_eq!(parse_channels(line).as_deref(), Some("stereo"));
        assert_eq!(parse_codec(line).as_deref(), Some("flac"));
        assert_eq!(parse_bitrate("bitrate: 1411 kb/s"), Some(1411));
        assert_eq!(parse_bitrate("x bitrate: abc"), None);
    }

    #[test]
    fn year_and_track_parsing() {
        assert_eq!(parse_year(Some("2021-03-04")), Some(2021));
        assert_eq!(parse_year(Some("x1999y")), None);
        assert_eq!(parse_year(Some("1999")), Some(1999));
        assert_eq!(parse_year(None), None);
        assert_eq!(parse_track_no(Some(" 12/15")), Some(12));
        assert_eq!(parse_track_no(Some("abc")), None);
        assert_eq!(parse_track_no(None), None);
    }
}

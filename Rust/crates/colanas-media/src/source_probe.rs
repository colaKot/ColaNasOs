//! 片源能力解析（逐语义迁移 `sidecars/media/source-probe.js`）。
//!
//! 运行时只有 ffmpeg、没有 ffprobe：`ffmpeg -hide_banner -loglevel info -i <src>` 以 1 退出，
//! 但 stderr 带完整流信息。结果用于 HDR/杜比视界、Hi10P 与 zscale 可用性判定。

use regex_automata::meta::Regex;
use regex_automata::util::syntax;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceInfo {
    pub codec: String,
    pub profile: String,
    pub pix_fmt: String,
    pub width: u32,
    pub height: u32,
    pub duration_ms: u64,
    pub ten_bit: bool,
    pub hi10p: bool,
    pub dv_profile: u32,
    pub has_hdr_meta: bool,
    pub hdr_kind: String,
}

impl SourceInfo {
    pub fn empty() -> Self {
        SourceInfo {
            codec: String::new(),
            profile: String::new(),
            pix_fmt: String::new(),
            width: 0,
            height: 0,
            duration_ms: 0,
            ten_bit: false,
            hi10p: false,
            dv_profile: 0,
            has_hdr_meta: false,
            hdr_kind: "none".to_string(),
        }
    }
}

fn capture(text: &str, pattern: &str, case_insensitive: bool, group: usize) -> Option<String> {
    let cfg = syntax::Config::new().case_insensitive(case_insensitive);
    let re = Regex::builder().syntax(cfg).build(pattern).ok()?;
    let mut caps = re.create_captures();
    re.captures(text, &mut caps);
    let sp = caps.get_group(group)?;
    Some(text[sp.start..sp.end].to_string())
}

fn regex_is_match(text: &str, pattern: &str, case_insensitive: bool) -> bool {
    let cfg = syntax::Config::new().case_insensitive(case_insensitive);
    let Ok(re) = Regex::builder().syntax(cfg).build(pattern) else {
        return false;
    };
    let mut caps = re.create_captures();
    re.captures(text, &mut caps);
    caps.is_match()
}

fn find_video_line(text: &str) -> &str {
    text.split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .find(|l| regex_is_match(l, r"Stream\s+#\d+:\d+.*Video:", false))
        .unwrap_or("")
}

/// `parseSource(stderr)`
pub fn parse_source(text: &str) -> SourceInfo {
    let vline = find_video_line(text);
    let codec = capture(vline, r"Video:\s*([^\s,(]+)", false, 1).unwrap_or_default();
    let profile = capture(vline, r"Video:\s*\S+\s*\(([^)]+)\)", false, 1).unwrap_or_default();
    let pix_fmt =
        capture(vline, r",\s*((?:yuv|nv|p0|rgb|gbrp)[a-z0-9_]*)\b", true, 1).unwrap_or_default();
    let dim = regex_automata::meta::Regex::builder()
        .syntax(syntax::Config::new())
        .build(r"(\d{3,5})x(\d{3,5})")
        .ok()
        .and_then(|re| {
            let mut caps = re.create_captures();
            re.captures(vline, &mut caps);
            let w = caps.get_group(1)?;
            let h = caps.get_group(2)?;
            Some((
                vline[w.start..w.end].parse::<u32>().unwrap_or(0),
                vline[h.start..h.end].parse::<u32>().unwrap_or(0),
            ))
        });
    let (width, height) = dim.unwrap_or((0, 0));

    let ten_bit = regex_is_match(&pix_fmt, r"10(?:le|be)|p010|12(?:le|be)", true)
        || regex_is_match(&profile, r"10-bit|Main 10|High 10", true);
    let hi10p = regex_is_match(&codec, r"^(?:h264|avc)$", true) && ten_bit;

    let dv_raw = capture(
        text,
        r"DOVI configuration record[^\n]*profile:\s*(\d+)",
        true,
        1,
    )
    .or_else(|| capture(text, r"dv_profile[^\d]*(\d+)", true, 1));
    let dv_profile = dv_raw.and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);

    let hlg = regex_is_match(vline, r"arib-std-b67|\bhlg\b", true);
    let hdr10 = regex_is_match(vline, r"smpte2084|bt2020|Mastering display metadata", true);
    let has_hdr_meta = hlg || hdr10;

    let duration_ms = capture(
        text,
        r"Duration:\s*(\d+):(\d{2}):(\d{2})\.(\d{2})",
        false,
        0,
    )
    .and_then(|whole| {
        let h = capture(&whole, r"Duration:\s*(\d+):", false, 1)?
            .parse::<u64>()
            .ok()?;
        let m = capture(&whole, r":(\d{2}):", false, 1)?
            .parse::<u64>()
            .ok()?;
        let s = capture(&whole, r":(\d{2})\.", false, 1)?
            .parse::<u64>()
            .ok()?;
        let cs = capture(&whole, r"\.(\d{2})", false, 1)?
            .parse::<u64>()
            .ok()?;
        let secs = h as f64 * 3600.0 + m as f64 * 60.0 + s as f64 + cs as f64 / 100.0;
        Some((secs * 1000.0).round() as u64)
    })
    .unwrap_or(0);

    let hdr_kind = if dv_profile > 0 {
        "dv"
    } else if hlg {
        "hlg"
    } else if hdr10 {
        "hdr10"
    } else {
        "none"
    };

    SourceInfo {
        codec,
        profile,
        pix_fmt,
        width,
        height,
        duration_ms,
        ten_bit,
        hi10p,
        dv_profile,
        has_hdr_meta,
        hdr_kind: hdr_kind.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_text() {
        assert_eq!(parse_source(""), SourceInfo::empty());
    }

    #[test]
    fn hevc_hdr10_duration() {
        let text = "  Duration: 01:58:32.45, start: 0.000000, bitrate: 8000 kb/s\n\
Stream #0:0(eng): Video: hevc (Main 10), yuv420p10le(tv, bt2020nc/bt2020/smpte2084), 3840x2160, 23.98 fps\n";
        let s = parse_source(text);
        assert_eq!(s.codec, "hevc");
        assert_eq!(s.profile, "Main 10");
        assert_eq!(s.pix_fmt, "yuv420p10le");
        assert_eq!((s.width, s.height), (3840, 2160));
        assert_eq!(s.duration_ms, 7_112_450);
        assert!(s.ten_bit);
        assert!(!s.hi10p);
        assert!(s.has_hdr_meta);
        assert_eq!(s.hdr_kind, "hdr10");
        assert_eq!(s.dv_profile, 0);
    }

    #[test]
    fn h264_hi10p_and_dv() {
        let text = "Stream #0:0: Video: h264 (High 10), yuv420p10le, 1920x1080\n\
DOVI configuration record: version: 1.0, profile: 5, level: 6\n";
        let s = parse_source(text);
        assert_eq!(s.codec, "h264");
        assert!(s.ten_bit);
        assert!(s.hi10p);
        assert_eq!(s.dv_profile, 5);
        assert_eq!(s.hdr_kind, "dv");
    }

    #[test]
    fn hlg_and_profile() {
        let text = "Stream #0:1: Video: avc1 (High), yuv420p, 1280x720, arib-std-b67\n";
        let s = parse_source(text);
        assert_eq!(s.codec, "avc1");
        assert_eq!(s.profile, "High");
        assert_eq!((s.width, s.height), (1280, 720));
        assert!(s.has_hdr_meta);
        assert_eq!(s.hdr_kind, "hlg");
    }
}

//! 字幕抓取引擎纯函数底座（迁移自 `subtitle-fetch.ts` / `subtitle-normal.ts`）：
//! 同目录字幕查找、番号归一、avsubtitles 页面链接/最新中文条目/会话 cookie 解析、
//! 限流/错密判定与编码解码（UTF-16LE BOM / UTF-8 / GBK 兜底）；HTTP 链路、
//! zip 解压与多源检索见 `subtitle_normal.rs` / `subtitle_sources_test.rs`。
#![allow(dead_code, clippy::collapsible_if, clippy::chunks_exact_to_as_chunks)]

use std::path::Path;

/// `subtitle-normal.ts#findSubtitleBeside`：同目录同主名任意字幕格式，按目录遍历顺序取首个。
pub(crate) fn find_subtitle_beside(abs_video: &str) -> Option<String> {
    let p = Path::new(abs_video);
    let dir = p.parent()?;
    let stem = p.file_stem()?.to_string_lossy().to_lowercase();
    let rd = std::fs::read_dir(dir).ok()?;
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let ext = Path::new(&name)
            .extension()
            .map(|x| x.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if !matches!(ext.as_str(), "srt" | "ass" | "ssa" | "vtt") {
            continue;
        }
        let nstem = Path::new(&name)
            .file_stem()
            .map(|x| x.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if nstem == stem {
            return Some(dir.join(&name).to_string_lossy().to_string());
        }
    }
    None
}

pub(crate) fn normalize_code(code: &str) -> String {
    code.to_uppercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect()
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

/// `subtitle-fetch.ts#pickMovieLink`
pub(crate) fn pick_movie_link(html: &str, code: &str) -> Option<String> {
    let norm = normalize_code(code);
    let mut pos = 0usize;
    while let Some(a) = find_ascii_ci(html, "<a", pos) {
        let Some(gt) = html[a..].find('>') else { break };
        let tag_end = a + gt;
        let tag = &html[a..=tag_end];
        let href_pos = find_ascii_ci(tag, "href=\"", 0);
        let Some(hp) = href_pos else {
            pos = a + 2;
            continue;
        };
        let vstart = hp + 6;
        let Some(vend_rel) = tag[vstart..].find('"') else {
            pos = a + 2;
            continue;
        };
        let href = &tag[vstart..vstart + vend_rel];
        let ok_href = href.starts_with("/movie")
            && href.as_bytes().get(6).is_some_and(|b| b.is_ascii_digit());
        if !ok_href {
            pos = a + 2;
            continue;
        }
        let inner_start = tag_end + 1;
        let Some(close_rel) = find_ascii_ci(html, "</a>", inner_start) else {
            pos = a + 2;
            continue;
        };
        let inner = &html[inner_start..close_rel];
        if inner.chars().count() > 200 {
            pos = a + 2;
            continue;
        }
        pos = close_rel + 4;
        if normalize_code(inner).contains(&norm) {
            return Some(href.to_string());
        }
    }
    // 兜底：页面里第一个 /movie<digits> 链接
    let mut pos = 0usize;
    while let Some(hp) = find_ascii_ci(html, "href=\"", pos) {
        let start = hp + 6;
        let rest = &html[start..];
        if rest.starts_with("/movie") {
            let b = rest.as_bytes();
            if b.get(6).is_some_and(|c| c.is_ascii_digit()) {
                if let Some(end) = rest.find('"') {
                    return Some(rest[..end].to_string());
                }
            }
        }
        pos = hp + 6;
    }
    None
}

/// `subtitle-fetch.ts#pickLatestChineseSub`
pub(crate) fn pick_latest_chinese_sub(html: &str) -> Option<(String, String)> {
    let mut best: Option<(u64, String, String)> = None;
    let mut pos = 0usize;
    while let Some(hp) = find_ascii_ci(html, "href=\"", pos) {
        let start = hp + 6;
        let Some(end) = html[start..].find('"') else {
            break;
        };
        let href = &html[start..start + end];
        pos = start + end + 1;
        let Some(sub_pos) = href.find("/subtitles/") else {
            continue;
        };
        let after = &href[sub_pos + "/subtitles/".len()..];
        let Some(zh_pos) = after.find("zh/") else {
            continue;
        };
        let digits_start = sub_pos + "/subtitles/".len() + zh_pos + 3;
        let digits: String = href[digits_start..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if digits.is_empty() {
            continue;
        }
        let id: u64 = digits.parse().unwrap_or(0);
        if best.as_ref().is_none_or(|b| id > b.0) {
            best = Some((id, digits, href.to_string()));
        }
    }
    best.map(|(_, id, href)| (id, href))
}

/// `subtitle-fetch.ts#pickSessionCookie`（输入单条或多条 Set-Cookie 合并文本）
pub(crate) fn pick_php_session_cookie(set_cookie_raw: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for item in set_cookie_raw.split('\n') {
        let Some(first) = item.split(';').next() else {
            continue;
        };
        let kv = first.trim();
        if kv.is_empty() {
            continue;
        }
        if kv.to_uppercase().contains("PHPSESSID") {
            parts.push(kv.to_string());
        }
    }
    parts.join("; ")
}

pub(crate) fn is_daily_limit_body(text: &str) -> bool {
    let low = text.to_lowercase();
    let Some(pos) = low.find("cannot download more than ") else {
        return false;
    };
    let rest = &low[pos + "cannot download more than ".len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    !digits.is_empty() && rest[digits.len()..].starts_with(" subtitles a day")
}

pub(crate) fn is_wrong_password_body(text: &str) -> bool {
    text.to_lowercase().contains("wrong username or password")
}

/// `subtitle-fetch.ts#decodeSubtitle`：UTF-16LE BOM → UTF-8 校验 → GBK 兜底。
pub(crate) fn decode_subtitle_bytes(buf: &[u8]) -> String {
    if buf.len() >= 2 && buf[0] == 0xFF && buf[1] == 0xFE {
        let units: Vec<u16> = buf[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    let text = String::from_utf8_lossy(buf).to_string();
    if text.contains('\u{FFFD}') {
        // Node `TextDecoder('gbk')`（WHATWG 映射到 GB18030 解码器）：Windows 用 CP54936。
        #[cfg(windows)]
        if let Some(s) = crate::video::subtitles::win_decode(buf, 54936) {
            return s.strip_prefix('\u{FEFF}').unwrap_or(&s).to_string();
        }
        return text;
    }
    text.strip_prefix('\u{FEFF}').unwrap_or(&text).to_string()
}

const JP_PREFIX_BLACKLIST: &[&str] = &[
    "S", "EP", "E", "PART", "PT", "VOL", "DISC", "CD", "CH", "WEB", "BD", "HD", "FHD", "UHD", "SD",
    "MP4", "MKV", "AVI", "X264", "X265", "H264", "H265", "HEVC", "AV1", "AAC", "DTS", "AC3",
    "FLAC", "HDR", "REMUX", "BLURAY", "XXX",
];

fn suffix_after_jp_tag_ok(s: &str) -> bool {
    let mut rest = s.to_ascii_lowercase();
    loop {
        if rest.is_empty() {
            return true;
        }
        let Some(first) = rest.chars().next() else {
            return true;
        };
        if !matches!(first, '.' | '_' | '-') {
            return false;
        }
        rest = rest[first.len_utf8()..].to_string();
        let mut matched = false;
        for tok in [
            "ltx", "4k", "2160p", "2160", "1080p", "1080", "720p", "720", "chs", "cht",
        ] {
            if rest.starts_with(tok) {
                rest = rest[tok.len()..].to_string();
                matched = true;
                break;
            }
        }
        if !matched {
            return false;
        }
    }
}

/// `media-type.ts#parseJpTagsFromName` 的 cleaned 结果（只去结尾 -U/-C/-UC 标记）
fn strip_jp_tags(rel_path: &str) -> String {
    let base = crate::video::sidecars::js_basename(rel_path);
    let ext = crate::video::sidecars::js_extname(&base);
    let stem = if ext.is_empty() {
        base.clone()
    } else {
        base[..base.len() - ext.len()].to_string()
    };
    let chars: Vec<(usize, char)> = stem.char_indices().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i].1 == '-' {
            let rest: String = chars[i + 1..].iter().map(|(_, c)| *c).collect();
            let upper = rest.to_uppercase();
            for tag in ["UC", "U", "C"] {
                if upper.starts_with(tag) {
                    let after = &rest[tag.len()..];
                    if suffix_after_jp_tag_ok(after) {
                        let mut cleaned = String::new();
                        cleaned.push_str(&stem[..chars[i].0]);
                        cleaned.push_str(after);
                        return rel_path
                            .replace(&format!("{stem}{ext}"), &format!("{cleaned}{ext}"));
                    }
                }
            }
        }
        i += 1;
    }
    rel_path.to_string()
}

/// `media-type.ts#parseJpCode`（经 jpMetaOf 的 tags.cleaned；用于字幕抓取按文件名推断番号）
pub(crate) fn jp_code_from_rel_path(rel_path: &str) -> Option<String> {
    let cleaned = strip_jp_tags(rel_path);
    let base_raw = crate::video::sidecars::js_basename(&cleaned);
    let base_no_ext = match base_raw.rfind('.') {
        Some(p) => &base_raw[..p],
        None => &base_raw[..],
    };
    let base: String = base_no_ext
        .chars()
        .map(|c| {
            if matches!(c, '[' | ']' | '(' | ')' | '（' | '）' | '【' | '】') {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .to_uppercase();
    let b = base.as_bytes();
    // FC2-PPV-xxxxxxx
    let mut i = 0usize;
    while i + 3 <= b.len() {
        if b[i..].starts_with(b"FC2") {
            let mut j = i + 3;
            while j < b.len() && matches!(b[j], b'-' | b'_' | b' ') {
                j += 1;
            }
            if b[j..].starts_with(b"PPV") {
                j += 3;
            }
            while j < b.len() && matches!(b[j], b'-' | b'_' | b' ') {
                j += 1;
            }
            let start = j;
            while j < b.len() && b[j].is_ascii_digit() && j - start < 8 {
                j += 1;
            }
            let n = j - start;
            if (5..=8).contains(&n) {
                return Some(format!("FC2-PPV-{}", &base[start..j]));
            }
        }
        i += 1;
    }
    // HEYZO
    if let Some(p) = base.find("HEYZO") {
        let mut j = p + 5;
        while j < b.len() && matches!(b[j], b'-' | b'_' | b' ') {
            j += 1;
        }
        if base[j..].starts_with("HD") {
            j += 2;
            while j < b.len() && matches!(b[j], b'-' | b'_' | b' ') {
                j += 1;
            }
        }
        let start = j;
        while j < b.len() && b[j].is_ascii_digit() && j - start < 5 {
            j += 1;
        }
        let n = j - start;
        if (3..=5).contains(&n) && (j == b.len() || !b[j].is_ascii_digit()) {
            return Some(format!("HEYZO-{}", &base[start..j]));
        }
    }
    // 日期式 MMDDYY + 分隔符 + 3 位序号
    let mut i = 0usize;
    while i + 10 <= b.len() {
        if (i == 0 || !b[i - 1].is_ascii_digit())
            && b[i..i + 6].iter().all(|c| c.is_ascii_digit())
            && matches!(b[i + 6], b'_' | b'-' | b'.' | b' ')
            && b[i + 7..i + 10].iter().all(|c| c.is_ascii_digit())
            && (i + 10 == b.len() || !b[i + 10].is_ascii_digit())
        {
            let sep = if b[i + 6] == b' ' {
                '_'
            } else {
                b[i + 6] as char
            };
            return Some(format!(
                "{}{}{}",
                &base[i..i + 6],
                sep,
                &base[i + 7..i + 10]
            ));
        }
        i += 1;
    }
    // 常规 PREFIX-NUM
    let mut i = 0usize;
    while i < b.len() {
        let boundary_before = i == 0 || !b[i - 1].is_ascii_alphanumeric();
        if boundary_before && b[i].is_ascii_uppercase() {
            let mut j = i;
            while j < b.len() && b[j].is_ascii_uppercase() && j - i < 6 {
                j += 1;
            }
            let letters = j - i;
            if letters >= 2 {
                let mut k = j;
                if k < b.len() && matches!(b[k], b'-' | b'_' | b' ') {
                    k += 1;
                }
                let dstart = k;
                while k < b.len() && b[k].is_ascii_digit() && k - dstart < 5 {
                    k += 1;
                }
                let digits = k - dstart;
                if (2..=5).contains(&digits) && (k == b.len() || !b[k].is_ascii_digit()) {
                    let prefix = &base[i..j];
                    let num = &base[dstart..k];
                    let next = &base[k..];
                    let skip = JP_PREFIX_BLACKLIST.contains(&prefix)
                        || num == "2160"
                        || ((3..=4).contains(&digits)
                            && next.starts_with('P')
                            && !next[1..]
                                .chars()
                                .next()
                                .is_some_and(|c| c.is_ascii_alphanumeric()));
                    if !skip {
                        return Some(format!("{prefix}-{num}"));
                    }
                }
            }
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pickers_and_flags() {
        let html = r#"<a class="x" href="/movie123-x.html"><span>ABC-017</span></a>
<a href="/movie999.html">Other</a>"#;
        assert_eq!(
            pick_movie_link(html, "abc017").as_deref(),
            Some("/movie123-x.html")
        );
        assert_eq!(
            pick_movie_link(html, "nope").as_deref(),
            Some("/movie123-x.html")
        );
        let subs = r#"<a href="/subtitles/zh/12/a">a</a><a href="/subtitles/xxx/zh/45/b">b</a><a href="/subtitles/zh/13">c</a>"#;
        assert_eq!(
            pick_latest_chinese_sub(subs),
            Some(("45".to_string(), "/subtitles/xxx/zh/45/b".to_string()))
        );
        assert_eq!(
            pick_php_session_cookie("PHPSESSID=abc; path=/\nfoo=bar"),
            "PHPSESSID=abc"
        );
        assert!(is_daily_limit_body(
            "Cannot download more than 5 subtitles a day."
        ));
        assert!(!is_daily_limit_body(
            "cannot download more than subtitles a day"
        ));
        assert!(is_wrong_password_body("Wrong Username or Password"));
        assert_eq!(normalize_code(" abc-017 "), "ABC017");
        assert_eq!(decode_subtitle_bytes(&[0xFF, 0xFE, b'A', 0, b'B', 0]), "AB");
        assert_eq!(decode_subtitle_bytes(b"\xEF\xBB\xBFhi"), "hi");
    }

    #[test]
    fn jp_code_cases() {
        assert_eq!(
            jp_code_from_rel_path("dir/ABC-123.mkv").as_deref(),
            Some("ABC-123")
        );
        assert_eq!(
            jp_code_from_rel_path("heyzo_hd_1031.mp4").as_deref(),
            Some("HEYZO-1031")
        );
        assert_eq!(
            jp_code_from_rel_path("FC2-PPV-1234567.mp4").as_deref(),
            Some("FC2-PPV-1234567")
        );
        assert_eq!(
            jp_code_from_rel_path("010224_001.mp4").as_deref(),
            Some("010224_001")
        );
        assert!(jp_code_from_rel_path("Movie.2024.1080p.WEB-DL.mkv").is_none());
        assert!(jp_code_from_rel_path("HD-1080.mkv").is_none());
        assert!(jp_code_from_rel_path("S01E02.mkv").is_none());
        assert_eq!(
            jp_code_from_rel_path("ABC-123-C.mkv").as_deref(),
            Some("ABC-123")
        );
        assert_eq!(jp_code_from_rel_path("ABCD-1080P.mkv"), None);
    }

    #[test]
    fn beside_lookup() {
        let dir = std::env::temp_dir().join(format!("colanas-sub-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Movie.MKV"), b"x").unwrap();
        std::fs::write(dir.join("movie.zh.ass"), b"x").unwrap();
        assert!(find_subtitle_beside(dir.join("Movie.MKV").to_string_lossy().as_ref()).is_none());
        std::fs::write(dir.join("movie.SRT"), b"x").unwrap();
        let got = find_subtitle_beside(dir.join("Movie.MKV").to_string_lossy().as_ref());
        assert!(got.unwrap().to_lowercase().ends_with("movie.srt"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decode_subtitle_bytes_encodings() {
        // UTF-16LE BOM
        let mut u16le = vec![0xFF, 0xFE];
        for u in "字幕".encode_utf16() {
            u16le.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_subtitle_bytes(&u16le), "字幕");
        // UTF-8（带 BOM 去 BOM）
        assert_eq!(decode_subtitle_bytes(b"\xEF\xBB\xBFhello"), "hello");
        // GBK 兜底（Windows 使用系统代码页解码）
        #[cfg(windows)]
        assert_eq!(decode_subtitle_bytes(&[0xD6, 0xD0, 0xCE, 0xC4]), "中文");
    }
}

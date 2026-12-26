//! 字幕抓取引擎纯函数底座（迁移自 `subtitle-fetch.ts` / `subtitle-normal.ts`）：
//! 同目录字幕查找、番号归一、avsubtitles 页面链接/最新中文条目/会话 cookie 解析、
//! 限流/错密判定与基础解码。HTTP 链路、zip 解压与多源检索在后续子片接入。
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

/// `subtitle-fetch.ts#decodeSubtitle` 的 UTF-16LE BOM 与 UTF-8 分支（无 BOM 非法 UTF-8 暂按 U+FFFD 保留）。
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
        // GBK 兜底依赖 Windows 代码页；此处先保留 lossy 结果并在后续引擎子片补齐。
        return text;
    }
    text.strip_prefix('\u{FEFF}').unwrap_or(&text).to_string()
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
}

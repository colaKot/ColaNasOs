//! 日本电影库文件名解析（迁移自 `src/modules/video/media-type.ts`：
//! `parseJpCode`、`isUncensoredName`、`hasChineseSubName`、`parseJpTagsFromName`、`jpMetaOf`）。

const PREFIX_BLACKLIST: &[&str] = &[
    "S", "EP", "E", "PART", "PT", "VOL", "DISC", "CD", "CH", "WEB", "BD", "HD", "FHD", "UHD", "SD",
    "MP4", "MKV", "AVI", "X264", "X265", "H264", "H265", "HEVC", "AV1", "AAC", "DTS", "AC3",
    "FLAC", "HDR", "REMUX", "BLURAY", "XXX",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JpTags {
    pub uncensored: i32,
    pub chinese_sub: i32,
    pub cleaned: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JpMeta {
    pub code: Option<String>,
    pub uncensored: i32,
    pub chinese_sub: i32,
}

fn is_sep(c: char) -> bool {
    matches!(c, '-' | '_' | ' ')
}

fn base_name(rel_path: &str) -> &str {
    rel_path.rsplit('/').next().unwrap_or(rel_path)
}

fn strip_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(idx) if idx > 0 => (&name[..idx], &name[idx..]),
        _ => (name, ""),
    }
}

fn strip_code_ext(name: &str) -> &str {
    match name.rfind('.') {
        Some(idx) if idx + 1 < name.len() => &name[..idx],
        _ => name,
    }
}

fn parse_fc2(base: &str) -> Option<String> {
    let chars: Vec<char> = base.chars().collect();
    let n = chars.len();
    let mut i = 0;
    while i + 3 <= n {
        if chars[i] == 'F' && chars[i + 1] == 'C' && chars[i + 2] == '2' {
            let mut j = i + 3;
            while j < n && is_sep(chars[j]) {
                j += 1;
            }
            if j + 3 <= n && chars[j] == 'P' && chars[j + 1] == 'P' && chars[j + 2] == 'V' {
                j += 3;
                while j < n && is_sep(chars[j]) {
                    j += 1;
                }
            }
            let ds = j;
            while j < n && j - ds < 8 && chars[j].is_ascii_digit() {
                j += 1;
            }
            if j - ds >= 5 {
                let digits: String = chars[ds..j].iter().collect();
                return Some(format!("FC2-PPV-{digits}"));
            }
        }
        i += 1;
    }
    None
}

fn parse_heyzo(base: &str) -> Option<String> {
    let chars: Vec<char> = base.chars().collect();
    let n = chars.len();
    let pat = ['H', 'E', 'Y', 'Z', 'O'];
    let mut i = 0;
    while i + 5 <= n {
        if chars[i..i + 5] == pat {
            let mut j = i + 5;
            while j < n && is_sep(chars[j]) {
                j += 1;
            }
            if j + 2 <= n && chars[j] == 'H' && chars[j + 1] == 'D' {
                let mut k = j + 2;
                while k < n && is_sep(chars[k]) {
                    k += 1;
                }
                if k < n && chars[k].is_ascii_digit() {
                    j = k;
                }
            }
            let ds = j;
            while j < n && j - ds < 5 && chars[j].is_ascii_digit() {
                j += 1;
            }
            if j - ds >= 3 && (j == n || !chars[j].is_ascii_digit()) {
                let digits: String = chars[ds..j].iter().collect();
                return Some(format!("HEYZO-{digits}"));
            }
        }
        i += 1;
    }
    None
}

fn parse_dated(base: &str) -> Option<String> {
    let chars: Vec<char> = base.chars().collect();
    let n = chars.len();
    let mut i = 0;
    while i + 6 + 1 + 3 <= n {
        let prev_ok = i == 0 || !chars[i - 1].is_ascii_digit();
        if prev_ok
            && (0..6).all(|k| chars[i + k].is_ascii_digit())
            && matches!(chars[i + 6], '_' | '-' | '.' | ' ')
            && (0..3).all(|k| chars[i + 7 + k].is_ascii_digit())
            && (i + 10 == n || !chars[i + 10].is_ascii_digit())
        {
            let d: String = chars[i..i + 6].iter().collect();
            let sep = if chars[i + 6] == ' ' {
                '_'
            } else {
                chars[i + 6]
            };
            let tail: String = chars[i + 7..i + 10].iter().collect();
            return Some(format!("{d}{sep}{tail}"));
        }
        i += 1;
    }
    None
}

fn parse_standard(base: &str) -> Option<String> {
    let chars: Vec<char> = base.chars().collect();
    let n = chars.len();
    let mut i = 0;
    while i < n {
        let boundary = i == 0 || !chars[i - 1].is_ascii_alphanumeric();
        if !boundary || !chars[i].is_ascii_uppercase() {
            i += 1;
            continue;
        }
        let ps = i;
        let mut j = i;
        while j < n && j - ps < 6 && chars[j].is_ascii_uppercase() {
            j += 1;
        }
        if j - ps < 2 {
            i += 1;
            continue;
        }
        let prefix: String = chars[ps..j].iter().collect();
        if j < n && is_sep(chars[j]) {
            j += 1;
        }
        let ds = j;
        let mut k = j;
        while k < n && k - ds < 5 && chars[k].is_ascii_digit() {
            k += 1;
        }
        if k - ds < 2 || (k < n && chars[k].is_ascii_digit()) {
            i += 1;
            continue;
        }
        let num: String = chars[ds..k].iter().collect();
        if PREFIX_BLACKLIST.contains(&prefix.as_str()) || num == "2160" {
            i = k;
            continue;
        }
        if (3..=4).contains(&num.len())
            && k < n
            && chars[k] == 'P'
            && (k + 1 == n || !chars[k + 1].is_ascii_alphanumeric())
        {
            i = k;
            continue;
        }
        return Some(format!("{prefix}-{num}"));
    }
    None
}

/// 从路径文件名解析日本作品番号。
pub(crate) fn parse_jp_code(rel_path: &str) -> Option<String> {
    let stem = strip_code_ext(base_name(rel_path));
    let cleaned: String = stem
        .chars()
        .map(|c| {
            if matches!(c, '[' | ']' | '(' | ')' | '（' | '）' | '【' | '】') {
                ' '
            } else {
                c.to_ascii_uppercase()
            }
        })
        .collect();
    if let Some(v) = parse_fc2(&cleaned) {
        return Some(v);
    }
    if let Some(v) = parse_heyzo(&cleaned) {
        return Some(v);
    }
    if let Some(v) = parse_dated(&cleaned) {
        return Some(v);
    }
    parse_standard(&cleaned)
}

pub(crate) fn is_uncensored_name(rel_path: &str) -> bool {
    let lower = rel_path.to_lowercase();
    [
        "无码",
        "無碼",
        "無修正",
        "uncensored",
        "uncut",
        "leak",
        "流出",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

pub(crate) fn has_chinese_sub_name(rel_path: &str) -> bool {
    let lower = rel_path.to_lowercase();
    if ["中字", "中文", "中文字幕", "简中", "繁中"]
        .iter()
        .any(|k| lower.contains(k))
    {
        return true;
    }
    // 对齐 TS `/chs|cht|-c\b|ch\b/`：chs/cht 直接子串匹配；ch 与 -c 需右侧为词边界。
    if lower.contains("chs") || lower.contains("cht") {
        return true;
    }
    let chars: Vec<char> = lower.chars().collect();
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    for (needle, marker) in [("ch", 2usize), ("-c", 2usize)] {
        let nchars: Vec<char> = needle.chars().collect();
        let mut i = 0;
        while i + marker <= chars.len() {
            if chars[i..i + marker] == nchars[..]
                && (i + marker == chars.len() || !is_word(chars[i + marker]))
            {
                return true;
            }
            i += 1;
        }
    }
    false
}

fn strip_tag_suffix(mut s: &str) -> Option<(usize, String)> {
    // 对应 `(?=$|(?:[._-](?:ltx|4k|2160p?|1080p?|720p?|chs|cht))*$)`：从尾部循环剥已知发布后缀。
    loop {
        let sep_idx = s.rfind(['.', '_', '-']);
        let Some(idx) = sep_idx else { break };
        let token = &s[idx + 1..];
        let lower = token.to_ascii_lowercase();
        let known = matches!(
            lower.as_str(),
            "ltx" | "4k" | "2160p" | "2160" | "1080p" | "1080" | "720p" | "720" | "chs" | "cht"
        );
        if !known {
            break;
        }
        s = &s[..idx];
    }
    let lower = s.to_lowercase();
    for tag in ["-uc", "-u", "-c"] {
        if lower.ends_with(tag) {
            let new_len = s.len() - tag.len();
            return Some((new_len, tag[1..].to_ascii_uppercase()));
        }
    }
    None
}

pub(crate) fn parse_jp_tags_from_name(rel_path: &str) -> JpTags {
    let base = base_name(rel_path);
    let (stem, ext) = strip_ext(base);
    let Some((new_len, tag)) = strip_tag_suffix(stem) else {
        return JpTags {
            uncensored: 0,
            chinese_sub: 0,
            cleaned: rel_path.to_string(),
        };
    };
    let cleaned_stem = &stem[..new_len];
    let cleaned_base = format!("{cleaned_stem}{ext}");
    let cleaned = match rel_path.rfind('/') {
        Some(idx) => format!("{}/{cleaned_base}", &rel_path[..idx]),
        None => cleaned_base,
    };
    JpTags {
        uncensored: i32::from(tag == "U" || tag == "UC"),
        chinese_sub: i32::from(tag == "C" || tag == "UC"),
        cleaned,
    }
}

pub(crate) fn jp_meta_of(rel_path: &str, metadata: &[Option<&str>]) -> JpMeta {
    let tags = parse_jp_tags_from_name(rel_path);
    let mut joined = rel_path.to_string();
    for m in metadata.iter().flatten() {
        if !m.is_empty() {
            joined.push(' ');
            joined.push_str(m);
        }
    }
    let code = parse_jp_code(&tags.cleaned);
    let uncensored = if tags.uncensored != 0 || is_uncensored_name(&joined) {
        1
    } else {
        0
    };
    let chinese_sub = if tags.chinese_sub != 0 || has_chinese_sub_name(rel_path) {
        1
    } else {
        0
    };
    JpMeta {
        code,
        uncensored,
        chinese_sub,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jp_code_and_tags_cases() {
        assert_eq!(
            parse_jp_code("a/FC2-PPV-1234567.mp4").as_deref(),
            Some("FC2-PPV-1234567")
        );
        assert_eq!(
            parse_jp_code("heyzo_hd_1031.mp4").as_deref(),
            Some("HEYZO-1031")
        );
        assert_eq!(
            parse_jp_code("010203_001.mp4").as_deref(),
            Some("010203_001")
        );
        assert_eq!(
            parse_jp_code("ABCD-12345.mp4").as_deref(),
            Some("ABCD-12345")
        );
        assert_eq!(parse_jp_code("PGD-720-UC.mp4").as_deref(), Some("PGD-720"));
        assert_eq!(parse_jp_code("SONE-720.mp4").as_deref(), Some("SONE-720"));
        assert_eq!(parse_jp_code("[abc-123].mp4").as_deref(), Some("ABC-123"));
        assert_eq!(
            parse_jp_code("FC2_PPV_123456.mp4").as_deref(),
            Some("FC2-PPV-123456")
        );
        assert_eq!(
            parse_jp_code("010203-001.mp4").as_deref(),
            Some("010203-001")
        );
        assert_eq!(parse_jp_code("ABC 1080P.mp4"), None);
        assert_eq!(parse_jp_code("SONE-720P.mp4"), None);
        assert_eq!(parse_jp_code(".ABC-123"), None);
        assert_eq!(parse_jp_code(".ABC-123.mp4").as_deref(), Some("ABC-123"));
        assert_eq!(parse_jp_code("ABC-123.").as_deref(), Some("ABC-123"));
        let lower_tag = parse_jp_tags_from_name("Movie-uc.1080p.mkv");
        assert_eq!((lower_tag.uncensored, lower_tag.chinese_sub), (1, 1));
        assert_eq!(lower_tag.cleaned, "Movie.mkv");
        let t = parse_jp_tags_from_name("a/ABC-123-UC.4K.mkv");
        assert_eq!((t.uncensored, t.chinese_sub), (1, 1));
        assert_eq!(t.cleaned, "a/ABC-123.mkv");
        let t = parse_jp_tags_from_name("a/ABC-123-C.mkv");
        assert_eq!((t.uncensored, t.chinese_sub), (0, 1));
        let t = parse_jp_tags_from_name("a/ABC-123-U.ltx.mp4");
        assert_eq!((t.uncensored, t.chinese_sub), (1, 0));
        let t = parse_jp_tags_from_name("a/ABC-123.mkv");
        assert_eq!(t.cleaned, "a/ABC-123.mkv");
        let m = jp_meta_of("a/ABC-123-UC.mkv", &[None]);
        assert_eq!(m.code.as_deref(), Some("ABC-123"));
        assert_eq!((m.uncensored, m.chinese_sub), (1, 1));
        assert!(is_uncensored_name("無修正.mp4"));
        assert!(has_chinese_sub_name("movie.chs.mp4"));
        assert!(!has_chinese_sub_name("movie.mp4"));
        assert!(has_chinese_sub_name("moviech.mp4"));
        assert!(!has_chinese_sub_name("chow.mp4"));
        assert!(!has_chinese_sub_name("abc_c.mp4"));
        assert!(has_chinese_sub_name("movie -c.mp4"));
        assert!(has_chinese_sub_name("moviechs.mp4"));
    }
}

#![allow(
    clippy::while_let_on_iterator,
    clippy::type_complexity,
    clippy::collapsible_if,
    clippy::explicit_into_iter_loop,
    clippy::needless_borrow,
    clippy::explicit_auto_deref
)]
//! PT 择种引擎（纯函数，便于单测）。迁移自 `src/modules/pt/selection.ts`。
//!
//! 设计原则：**可解释、可复现、不猜**。标题只用于排序与硬性过滤，
//! 不凭标题文本断定真实画质；被排除的候选必须带可读原因。

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PtMedia {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub original_title: Option<String>,
    #[serde(default)]
    pub year: Option<String>,
    #[serde(default)]
    pub season: Option<i64>,
    #[serde(default)]
    pub genres: Option<Vec<String>>,
    #[serde(default)]
    pub original_language: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PtCandidate {
    #[serde(default)]
    pub site_id: String,
    #[serde(default)]
    pub torrent_id: String,
    #[serde(default)]
    pub info_hash: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub size_bytes: Option<i64>,
    #[serde(default)]
    pub seeders: Option<i64>,
    #[serde(default)]
    pub leechers: Option<i64>,
    #[serde(default)]
    pub resolution: Option<String>,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub matched_by_id: bool,
    #[serde(default)]
    pub download_url: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PtRule {
    #[serde(default)]
    pub max_size_bytes: Option<i64>,
    #[serde(default)]
    pub min_seeders: Option<i64>,
    #[serde(default)]
    pub excluded_keywords: Option<Vec<String>>,
    #[serde(default)]
    pub season: Option<i64>,
    #[serde(default)]
    pub resolution_order: Option<Vec<String>>,
    #[serde(default)]
    pub quality: Option<String>,
    #[serde(default)]
    pub hdr: Option<String>,
    #[serde(default)]
    pub audio_langs: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExcludedCandidate {
    #[serde(flatten)]
    pub candidate: PtCandidate,
    pub excluded_reason: String,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SelectResult {
    pub selected: Option<PtCandidate>,
    pub sorted: Vec<PtCandidate>,
    pub excluded: Vec<ExcludedCandidate>,
    pub reason: String,
}

pub struct FilterVerdict {
    pub pass: bool,
    pub reason: String,
}

impl FilterVerdict {
    fn pass() -> Self {
        FilterVerdict {
            pass: true,
            reason: String::new(),
        }
    }
    fn fail(reason: impl Into<String>) -> Self {
        FilterVerdict {
            pass: false,
            reason: reason.into(),
        }
    }
}

const TITLE_STOPWORDS: &[&str] = &[
    "the", "a", "an", "of", "and", "or", "to", "in", "on", "for", "with", "at", "by", "de", "di",
    "le", "la", "les", "el", "los", "las", "der", "die", "das", "第", "部", "篇", "之", "集", "季",
    "章",
];

pub const TITLE_MATCH_THRESHOLD: f64 = 0.5;
pub const DEFAULT_RESOLUTION_ORDER: [&str; 4] = ["2160p", "1080p", "720p", "480p"];

// ---------------------------------------------------------------- JS 正则语义小工具

/// JS `\b` 里的 word 字符：ASCII 字母数字与下划线
fn is_js_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// 在 `hay`（已小写/大写按调用方需要）里找带 JS `\b` 边界的 `needle`
fn find_word(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let bytes = hay.as_bytes();
    let mut from = 0usize;
    while let Some(pos) = hay[from..].find(needle) {
        let start = from + pos;
        let end = start + needle.len();
        let before_ok = hay[..start]
            .chars()
            .next_back()
            .map(|c| !is_js_word(c))
            .unwrap_or(true);
        let after_ok = hay[end..]
            .chars()
            .next()
            .map(|c| !is_js_word(c))
            .unwrap_or(true);
        if before_ok && after_ok {
            return true;
        }
        // 继续从下一个字符边界找
        let mut next = start + 1;
        while !hay.is_char_boundary(next) {
            next += 1;
        }
        if next >= bytes.len() {
            break;
        }
        from = next;
    }
    false
}

// ---------------------------------------------------------------- 标题归一化与匹配

pub fn normalize_title(title: &str) -> String {
    let lower = title.to_lowercase();
    // 1) 全角空格/空白 → 单空格；2) 分隔符 → 空格
    let mut step1 = String::with_capacity(lower.len());
    for c in lower.chars() {
        if c.is_whitespace()
            || matches!(
                c,
                '.' | '_' | '-' | '[' | ']' | '(' | ')' | '【' | '】' | '（' | '）'
            )
        {
            step1.push(' ');
        } else {
            step1.push(c);
        }
    }
    // 3) 去掉独立年份 (19|20)\d{2}（JS \b 边界 = 非 [A-Za-z0-9_] 相邻）
    let chars: Vec<char> = step1.chars().collect();
    let mut step2 = String::with_capacity(step1.len());
    let mut i = 0usize;
    while i < chars.len() {
        let is_year_start = i + 4 <= chars.len()
            && ((chars[i] == '1' && chars[i + 1] == '9')
                || (chars[i] == '2' && chars[i + 1] == '0'))
            && chars[i + 2].is_ascii_digit()
            && chars[i + 3].is_ascii_digit()
            && (i == 0 || !is_js_word(chars[i - 1]))
            && (i + 4 == chars.len() || !is_js_word(chars[i + 4]));
        if is_year_start {
            step2.push(' ');
            i += 4;
        } else {
            step2.push(chars[i]);
            i += 1;
        }
    }
    // 4) 只留 Unicode 字母/数字与空格
    let mut step3 = String::with_capacity(step2.len());
    for c in step2.chars() {
        if c == ' ' || c.is_alphabetic() || c.is_numeric() {
            step3.push(c);
        }
    }
    // 5) 压缩空白并 trim
    step3.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn season_markers(season: i64) -> Vec<String> {
    if season <= 0 {
        return Vec::new();
    }
    let pad = format!("{season:02}");
    vec![
        format!("s{pad}"),
        format!("s{season}"),
        format!("season {season}"),
        format!("season{season}"),
        format!("第{season}季"),
        format!("第{pad}季"),
    ]
}

/// 由媒体信息生成有序、去重的搜索关键词（season > 0 时只产「按季」关键词）
pub fn build_keyword_variants(media: Option<&PtMedia>, season: i64) -> Vec<String> {
    let Some(media) = media else {
        return Vec::new();
    };
    let title = media.title.as_deref().unwrap_or("").trim().to_string();
    let original = media
        .original_title
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_string();
    let year_full = media.year.as_deref().unwrap_or("").to_string();
    let year: String = year_full.chars().take(4).collect();

    let mut names: Vec<String> = Vec::new();
    if !original.is_empty() {
        names.push(original.clone());
    }
    if !title.is_empty() && title != original {
        names.push(title.clone());
    }

    let mut out: Vec<String> = Vec::new();
    let mut push = |v: &str| {
        let s = v.trim().to_string();
        if !s.is_empty() && !out.contains(&s) {
            out.push(s);
        }
    };

    if season > 0 {
        let pad = format!("{season:02}");
        for n in &names {
            push(&format!("{n} S{pad}"));
            push(&format!("{n} Season {season}"));
        }
        return out;
    }
    if !year.is_empty() {
        for n in &names {
            push(&format!("{n} {year}"));
        }
    }
    for n in &names {
        push(n);
    }
    if out.is_empty() && !year.is_empty() {
        out.push(year);
    }
    out
}

pub fn title_match_score(title: &str, media: Option<&PtMedia>) -> f64 {
    let ct = normalize_title(title);
    let Some(media) = media else {
        return 0.0;
    };
    if ct.is_empty() {
        return 0.0;
    }
    let variants: Vec<String> = [media.title.as_deref(), media.original_title.as_deref()]
        .into_iter()
        .map(|v| normalize_title(v.unwrap_or("")))
        .filter(|v| !v.is_empty())
        .collect();
    let mut best = 0.0f64;
    for v in &variants {
        let tokens: Vec<&str> = v.split(' ').filter(|t| !t.is_empty()).collect();
        if tokens.is_empty() {
            continue;
        }
        let content: Vec<&str> = tokens
            .iter()
            .filter(|t| t.chars().count() > 1 && !TITLE_STOPWORDS.contains(t))
            .copied()
            .collect();
        let pool: Vec<&str> = if content.is_empty() {
            tokens.clone()
        } else {
            content
        };
        let hit = pool.iter().filter(|t| ct.contains(**t)).count();
        let score = hit as f64 / pool.len() as f64;
        if score > best {
            best = score;
        }
    }
    best
}

// ---------------------------------------------------------------- 画质 / HDR / 编码 / 音轨

pub fn quality_height(title: &str) -> Option<i64> {
    let t = title.to_lowercase();
    if find_word(&t, "2160p") || find_word(&t, "4k") || find_word(&t, "uhd") {
        return Some(2160);
    }
    if find_word(&t, "1440p") {
        return Some(1440);
    }
    if find_word(&t, "1080p") {
        return Some(1080);
    }
    if find_word(&t, "720p") {
        return Some(720);
    }
    if find_word(&t, "480p") {
        return Some(480);
    }
    None
}

fn has_dovi(t: &str) -> bool {
    if t.contains("杜比视界") || t.contains("DOVI") || find_word(t, "DV") {
        return true;
    }
    // DOLBY\s*VISION
    let mut from = 0usize;
    while let Some(pos) = t[from..].find("DOLBY") {
        let start = from + pos;
        let rest = &t[start + 5..];
        let trimmed = rest.trim_start();
        if trimmed.starts_with("VISION") {
            return true;
        }
        from = start + 1;
        while !t.is_char_boundary(from) {
            from += 1;
        }
        if from >= t.len() {
            break;
        }
    }
    false
}

/// 是否存在 `HDR10` 且其后**不**紧跟 `+`
fn has_hdr10_plain(t: &str) -> bool {
    let mut from = 0usize;
    while let Some(pos) = t[from..].find("HDR10") {
        let end = from + pos + 5;
        if !t[end..].starts_with('+') {
            return true;
        }
        from = end;
        if from >= t.len() {
            break;
        }
    }
    false
}

/// 0 无 / 1 HDR / 2 HDR10 / 3 HDR10+ / 4 杜比视界（硬过滤门槛用）
pub fn hdr_level(title: &str) -> i64 {
    let t = title.to_uppercase();
    if has_dovi(&t) {
        return 4;
    }
    if t.contains("HDR10+") {
        return 3;
    }
    if has_hdr10_plain(&t) {
        return 2;
    }
    if find_word(&t, "HDR") {
        return 1;
    }
    0
}

/// 择种排序用的 HDR 等级：DV+HDR(5) > DV(4) > HDR10+(3) > HDR10(2) > HDR(1) > 无(0)
pub fn hdr_sort_rank(title: &str) -> i64 {
    let t = title.to_uppercase();
    let dv = has_dovi(&t);
    let hdr10plus = t.contains("HDR10+");
    let hdr10 = has_hdr10_plain(&t);
    let hdr = hdr10plus || hdr10 || find_word(&t, "HDR");
    if dv {
        return if hdr { 5 } else { 4 };
    }
    if hdr10plus {
        return 3;
    }
    if hdr10 {
        return 2;
    }
    if hdr {
        return 1;
    }
    0
}

/// 编码偏好：H.265 / HEVC / x265（2）优于 H.264 / AVC / x264（1）优于未标注（0）
pub fn codec_rank(title: &str) -> i64 {
    let t = title.to_uppercase();
    let is_265 = find_word(&t, "X265")
        || find_word(&t, "H265")
        || find_word(&t, "H.265")
        || find_word(&t, "H 265")
        || find_word(&t, "H-265")
        || find_word(&t, "HEVC");
    if is_265 {
        return 2;
    }
    let is_264 = find_word(&t, "X264")
        || find_word(&t, "H264")
        || find_word(&t, "H.264")
        || find_word(&t, "H 264")
        || find_word(&t, "H-264")
        || find_word(&t, "AVC");
    if is_264 {
        return 1;
    }
    0
}

const AUDIO_KEYWORDS: &[(&str, &[&str])] = &[
    (
        "zh",
        &[
            "中配",
            "国语",
            "国配",
            "普通话",
            "中文配音",
            "mandarin",
            "chinese",
            "chs",
            "chi",
        ],
    ),
    ("zh_tw", &["台配", "台版国语", "繁中配音", "台灣配音"]),
    ("yue", &["粤语", "粵語", "canton", "cantonese"]),
    ("ja", &["日语", "日配", "japanese", "jpn"]),
    ("ko", &["韩语", "韩配", "korean", "kor"]),
    ("en", &["英语", "英配", "english", "eng"]),
    ("fr", &["法语", "french", "fra"]),
    ("de", &["德语", "german", "ger", "deu"]),
    ("es", &["西语", "西班牙语", "spanish", "spa"]),
    ("ru", &["俄语", "russian", "rus"]),
    ("th", &["泰语", "thai", "tha"]),
    ("vi", &["越南语", "vietnamese", "vie"]),
    ("id", &["印尼语", "indonesian", "ind"]),
    ("ar", &["阿拉伯语", "arabic", "ara"]),
    ("hi", &["印地语", "hindi", "hin"]),
];

pub fn detect_audio_langs(title: &str) -> Vec<String> {
    let t = title.to_lowercase();
    let mut out = Vec::new();
    for (code, words) in AUDIO_KEYWORDS {
        if words.iter().any(|w| t.contains(&w.to_lowercase())) {
            out.push((*code).to_string());
        }
    }
    out
}

fn quality_min(quality: Option<&str>) -> i64 {
    match quality.unwrap_or("all") {
        "1080p" => 1080,
        "1440p" => 1440,
        "4k" => 2160,
        _ => 0,
    }
}

fn hdr_min(hdr: Option<&str>) -> i64 {
    match hdr.unwrap_or("all") {
        "hdr" => 1,
        "hdr10" => 2,
        "hdr10plus" => 3,
        "dolby" => 4,
        _ => 0,
    }
}

fn native_audio_lang(original_language: Option<&str>) -> String {
    let raw = original_language.unwrap_or("").trim().to_lowercase();
    let p = raw.split(['-', '_']).next().unwrap_or("").to_string();
    if p.is_empty() {
        return String::new();
    }
    if p == "cn" {
        return "zh".to_string();
    }
    p
}

pub fn apply_smart_filter(
    filter: Option<&PtRule>,
    candidate: &PtCandidate,
    is_animation: bool,
    original_language: Option<&str>,
) -> FilterVerdict {
    let default_rule = PtRule::default();
    let f = filter.unwrap_or(&default_rule);
    let title = candidate.title.as_str();

    let min_h = quality_min(f.quality.as_deref());
    if min_h > 0 {
        match quality_height(title) {
            None => return FilterVerdict::fail("QUALITY_UNKNOWN"),
            Some(h) if h < min_h => return FilterVerdict::fail("QUALITY_TOO_LOW"),
            _ => {}
        }
    }

    let min_hdr = hdr_min(f.hdr.as_deref());
    if min_hdr > 0 && hdr_level(title) < min_hdr {
        return FilterVerdict::fail("HDR_TOO_LOW");
    }

    let langs = f.audio_langs.clone().unwrap_or_default();
    if is_animation && !langs.is_empty() {
        let native = native_audio_lang(original_language);
        if !(!native.is_empty() && langs.iter().any(|l| l == &native)) {
            let found = detect_audio_langs(title);
            if !langs.iter().any(|c| found.contains(c)) {
                return FilterVerdict::fail("AUDIO_MISSING");
            }
        }
    }
    FilterVerdict::pass()
}

pub fn hard_filter(
    rule: &PtRule,
    candidate: &PtCandidate,
    media: Option<&PtMedia>,
) -> FilterVerdict {
    let max_size = rule.max_size_bytes.unwrap_or(0);
    if max_size > 0
        && let Some(sz) = candidate.size_bytes
        && sz > max_size
    {
        return FilterVerdict::fail("SIZE_EXCEEDED");
    }

    let min_seeders = rule.min_seeders.unwrap_or(0);
    if min_seeders > 0 {
        match candidate.seeders {
            None => return FilterVerdict::fail("SEEDERS_UNKNOWN"),
            Some(s) if s < min_seeders => return FilterVerdict::fail("SEEDERS_TOO_LOW"),
            _ => {}
        }
    }

    let excluded: Vec<String> = rule
        .excluded_keywords
        .clone()
        .unwrap_or_default()
        .into_iter()
        .map(|k| k.to_lowercase())
        .filter(|k| !k.is_empty())
        .collect();
    if !excluded.is_empty() {
        let t = candidate.title.to_lowercase();
        if let Some(hit) = excluded.iter().find(|k| t.contains(k.as_str())) {
            return FilterVerdict::fail(format!("EXCLUDED_KEYWORD:{hit}"));
        }
    }

    let need_season = rule.season.unwrap_or(0);
    if need_season > 0 {
        let ct = normalize_title(&candidate.title);
        if !season_markers(need_season)
            .iter()
            .any(|m| ct.contains(m.as_str()))
        {
            return FilterVerdict::fail("SEASON_MISMATCH");
        }
    }

    if let Some(m) = media
        && !candidate.matched_by_id
    {
        let has_variant = [m.title.as_deref(), m.original_title.as_deref()]
            .into_iter()
            .map(|v| normalize_title(v.unwrap_or("")))
            .any(|v| !v.is_empty());
        if has_variant && title_match_score(&candidate.title, media) < TITLE_MATCH_THRESHOLD {
            return FilterVerdict::fail("TITLE_MISMATCH");
        }
    }

    let is_animation = media
        .and_then(|m| m.genres.as_ref())
        .map(|gs| {
            let joined = gs.join(" ");
            joined.to_lowercase().contains("animation") || joined.contains("动画")
        })
        .unwrap_or(false);
    // 注意：TS 用 `(media?.genres || []).some(g => /animation|动画/i.test(String(g)))`，
    // 按单个类型判断；上面 join 与逐个 test 等价（子串匹配不受拼接影响）。
    let smart = apply_smart_filter(
        Some(rule),
        candidate,
        is_animation,
        media.and_then(|m| m.original_language.as_deref()),
    );
    if !smart.pass {
        return smart;
    }
    FilterVerdict::pass()
}

fn resolution_rank(rule: &PtRule, resolution: Option<&str>) -> i64 {
    let order: Vec<String> = rule
        .resolution_order
        .clone()
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.to_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let list: Vec<&str> = if order.is_empty() {
        DEFAULT_RESOLUTION_ORDER.to_vec()
    } else {
        order.iter().map(|s| s.as_str()).collect()
    };
    let res = resolution.unwrap_or("").to_lowercase();
    match list.iter().position(|s| *s == res) {
        Some(i) => i as i64,
        None => 999,
    }
}

fn published_ms(opt: &Option<String>) -> f64 {
    match opt {
        Some(s) if !s.is_empty() => crate::rss::parse_date_ms(s)
            .map(|v| v as f64)
            .unwrap_or(f64::NAN),
        _ => 0.0,
    }
}

pub fn sort_candidates(rule: &PtRule, candidates: &[PtCandidate]) -> Vec<PtCandidate> {
    let mut list: Vec<PtCandidate> = candidates.to_vec();
    list.sort_by(|a, b| {
        use std::cmp::Ordering;
        let ra = resolution_rank(rule, a.resolution.as_deref());
        let rb = resolution_rank(rule, b.resolution.as_deref());
        if ra != rb {
            return ra.cmp(&rb);
        }
        let ha = hdr_sort_rank(&a.title);
        let hb = hdr_sort_rank(&b.title);
        if ha != hb {
            return hb.cmp(&ha);
        }
        let ca = codec_rank(&a.title);
        let cb = codec_rank(&b.title);
        if ca != cb {
            return cb.cmp(&ca);
        }
        let sa = a.seeders.unwrap_or(-1);
        let sb = b.seeders.unwrap_or(-1);
        if sa != sb {
            return sb.cmp(&sa);
        }
        let za = a.size_bytes.map(|v| v as f64).unwrap_or(f64::MAX); // JS MAX_SAFE_INTEGER 近似
        let zb = b.size_bytes.map(|v| v as f64).unwrap_or(f64::MAX);
        if za != zb {
            return if za < zb {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        let pa = published_ms(&a.published_at);
        let pb = published_ms(&b.published_at);
        let d = pb - pa;
        if d.is_nan() || d == 0.0 {
            Ordering::Equal
        } else if d < 0.0 {
            Ordering::Less
        } else {
            Ordering::Greater
        }
    });
    list
}

pub fn dedupe(candidates: &[PtCandidate]) -> Vec<PtCandidate> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<PtCandidate> = Vec::new();
    for c in candidates {
        let key = match c.info_hash.as_deref() {
            Some(h) if !h.is_empty() => format!("ih:{h}"),
            _ => format!("st:{}:{}", c.site_id, c.torrent_id),
        };
        if seen.contains(&key) {
            continue;
        }
        seen.insert(key);
        out.push(c.clone());
    }
    out
}

pub fn select_best(
    rule: &PtRule,
    candidates: &[PtCandidate],
    media: Option<&PtMedia>,
) -> SelectResult {
    let list = dedupe(candidates);
    let mut passed: Vec<PtCandidate> = Vec::new();
    let mut excluded: Vec<ExcludedCandidate> = Vec::new();
    for c in list {
        let verdict = hard_filter(rule, &c, media);
        if verdict.pass {
            passed.push(c);
        } else {
            excluded.push(ExcludedCandidate {
                candidate: c,
                excluded_reason: verdict.reason,
            });
        }
    }
    let sorted = sort_candidates(rule, &passed);
    let selected = sorted.first().cloned();
    let reason = match &selected {
        Some(sel) => {
            let mut parts: Vec<String> = Vec::new();
            if let Some(res) = sel.resolution.as_deref()
                && !res.is_empty()
            {
                parts.push(format!("分辨率 {res}"));
            }
            if let Some(sd) = sel.seeders {
                parts.push(format!("做种 {sd}"));
            }
            if let Some(sz) = sel.size_bytes {
                let gb = sz as f64 / 1024.0 / 1024.0 / 1024.0;
                parts.push(format!("大小 {gb:.2}GB"));
            }
            let tail = if parts.is_empty() {
                "满足规则".to_string()
            } else {
                parts.join("、")
            };
            let mut r = format!("选中 {}：{tail}", sel.title);
            if !excluded.is_empty() {
                r.push_str(&format!("；其余 {} 个候选被排除", excluded.len()));
            }
            r
        }
        None => format!("没有符合条件的候选（排除 {} 个）", excluded.len()),
    };
    SelectResult {
        selected,
        sorted,
        excluded,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(title: &str) -> PtCandidate {
        PtCandidate {
            site_id: "s1".into(),
            torrent_id: format!("t-{title}"),
            title: title.into(),
            ..Default::default()
        }
    }

    #[test]
    fn normalize_title_strips_punct_year_separators() {
        assert_eq!(
            normalize_title("The.Matrix.1999.1080p.BluRay.x264-Group"),
            "the matrix 1080p bluray x264 group"
        );
        assert_eq!(
            normalize_title("【字幕组】某动画 - 第01集"),
            "字幕组 某动画 第01集"
        );
        assert_eq!(normalize_title("   hello   world  "), "hello world");
        // 年份只去独立 4 位数字（前后是 \b 边界）
        assert_eq!(normalize_title("Blade2049"), "blade2049");
    }

    #[test]
    fn keyword_variants_and_season_markers() {
        let m = PtMedia {
            title: Some("三体".into()),
            original_title: Some("Three-Body".into()),
            year: Some("2023-01-15".into()),
            ..Default::default()
        };
        assert_eq!(
            build_keyword_variants(Some(&m), 0),
            vec!["Three-Body 2023", "三体 2023", "Three-Body", "三体"]
        );
        assert_eq!(
            build_keyword_variants(Some(&m), 2),
            vec![
                "Three-Body S02",
                "Three-Body Season 2",
                "三体 S02",
                "三体 Season 2"
            ]
        );
        assert!(season_markers(0).is_empty());
        assert!(season_markers(12).contains(&"s12".to_string()));
        assert!(season_markers(2).contains(&"第02季".to_string()));
    }

    #[test]
    fn quality_hdr_codec_audio_ranks() {
        assert_eq!(quality_height("Movie.2160p.HDR"), Some(2160));
        assert_eq!(quality_height("movie 4k"), Some(2160));
        assert_eq!(quality_height("Movie.1440p"), Some(1440));
        assert_eq!(quality_height("Movie.1080p"), Some(1080));
        assert_eq!(quality_height("Movie.720p"), Some(720));
        assert_eq!(quality_height("Movie.480p"), Some(480));
        assert_eq!(quality_height("Movie.DVDRip"), None);

        assert_eq!(hdr_level("Movie.2020.2160p.DV.HDR.Eng"), 4);
        assert_eq!(hdr_level("Movie.DOVI"), 4);
        assert_eq!(hdr_level("Movie.杜比视界"), 4);
        assert_eq!(hdr_level("Movie.HDR10+"), 3);
        assert_eq!(hdr_level("Movie.HDR10"), 2);
        assert_eq!(hdr_level("Movie.HDR"), 1);
        assert_eq!(hdr_level("Movie"), 0);
        assert_eq!(hdr_sort_rank("Movie.DV.HDR"), 5);
        assert_eq!(hdr_sort_rank("Movie.DV"), 4);
        assert_eq!(hdr_sort_rank("Movie.HDR10+"), 3);
        assert_eq!(hdr_sort_rank("Movie.HDR10"), 2);
        assert_eq!(hdr_sort_rank("Movie.HDR"), 1);

        assert_eq!(codec_rank("Movie HEVC"), 2);
        assert_eq!(codec_rank("Movie.H.265"), 2);
        assert_eq!(codec_rank("Movie x265"), 2);
        assert_eq!(codec_rank("Movie x264"), 1);
        assert_eq!(codec_rank("Movie AVC"), 1);
        assert_eq!(codec_rank("Movie"), 0);

        assert_eq!(detect_audio_langs("某剧 国语 中字"), vec!["zh"]);
        assert_eq!(detect_audio_langs("Anime 日语"), vec!["ja"]);
        assert!(detect_audio_langs("Anime").is_empty());
    }

    #[test]
    fn smart_and_hard_filter_rules() {
        let rule = PtRule {
            quality: Some("4k".into()),
            hdr: Some("hdr10".into()),
            min_seeders: Some(3),
            max_size_bytes: Some(10 * 1024 * 1024 * 1024),
            excluded_keywords: Some(vec!["CAM".into(), "".into()]),
            audio_langs: None,
            season: None,
            resolution_order: None,
        };
        let mut c = cand("Movie.2020.2160p.HDR10.HEVC");
        c.size_bytes = Some(5 * 1024 * 1024 * 1024);
        c.seeders = Some(10);
        assert!(hard_filter(&rule, &c, None).pass);

        let mut low = c.clone();
        low.title = "Movie.2020.1080p.HDR10".into();
        assert_eq!(hard_filter(&rule, &low, None).reason, "QUALITY_TOO_LOW");
        let mut unknown = cand("Movie.CAM");
        unknown.seeders = Some(10);
        unknown.size_bytes = Some(1024);
        assert_eq!(
            hard_filter(&rule, &unknown, None).reason,
            "EXCLUDED_KEYWORD:cam"
        );
        let mut no_seeders = c.clone();
        no_seeders.seeders = None;
        assert_eq!(
            hard_filter(&rule, &no_seeders, None).reason,
            "SEEDERS_UNKNOWN"
        );
        let mut big = c.clone();
        big.size_bytes = Some(20 * 1024 * 1024 * 1024);
        assert_eq!(hard_filter(&rule, &big, None).reason, "SIZE_EXCEEDED");

        // 动画音轨门槛：原声即需求语言时天然满足
        let anim_rule = PtRule {
            audio_langs: Some(vec!["ja".into()]),
            ..Default::default()
        };
        let c2 = cand("Anime.2020.1080p");
        assert!(apply_smart_filter(Some(&anim_rule), &c2, true, Some("ja")).pass);
        assert_eq!(
            apply_smart_filter(Some(&anim_rule), &c2, true, Some("en")).reason,
            "AUDIO_MISSING"
        );
        assert!(apply_smart_filter(Some(&anim_rule), &c2, false, Some("en")).pass);

        // 季标记与标题匹配
        let s_rule = PtRule {
            season: Some(2),
            ..Default::default()
        };
        assert!(hard_filter(&s_rule, &cand("Show.S02.1080p"), None).pass);
        assert_eq!(
            hard_filter(&s_rule, &cand("Show.S01.1080p"), None).reason,
            "SEASON_MISMATCH"
        );
        let media = PtMedia {
            title: Some("三体".into()),
            original_title: Some("Three-Body".into()),
            ..Default::default()
        };
        assert_eq!(
            hard_filter(&PtRule::default(), &cand("Other Show"), Some(&media)).reason,
            "TITLE_MISMATCH"
        );
        let mut by_id = cand("Other Show");
        by_id.matched_by_id = true;
        assert!(hard_filter(&PtRule::default(), &by_id, Some(&media)).pass);
    }

    #[test]
    fn select_best_orders_and_explains() {
        let mut a = cand("Movie.2020.1080p.HDR.x264");
        a.seeders = Some(50);
        a.size_bytes = Some(2 * 1024 * 1024 * 1024);
        a.resolution = Some("1080p".into());
        let mut b = cand("Movie.2020.2160p.DV.HDR.HEVC");
        b.seeders = Some(5);
        b.size_bytes = Some(8 * 1024 * 1024 * 1024);
        b.resolution = Some("2160p".into());
        let mut c = cand("Movie.2020.2160p.HDR10.x265");
        c.seeders = Some(30);
        c.resolution = Some("2160p".into());
        let res = select_best(&PtRule::default(), &[a.clone(), b.clone(), c.clone()], None);
        assert_eq!(res.selected.as_ref().unwrap().title, b.title);
        assert_eq!(res.sorted.len(), 3);
        assert_eq!(res.sorted[0].title, b.title);
        assert!(
            res.reason.starts_with(
                "选中 Movie.2020.2160p.DV.HDR.HEVC：分辨率 2160p、做种 5、大小 8.00GB"
            )
        );

        // 去重：同 infoHash 只保留第一个
        let mut d1 = a.clone();
        d1.info_hash = Some("abc".into());
        let mut d2 = a.clone();
        d2.info_hash = Some("abc".into());
        d2.title = "Dup".into();
        let deduped = dedupe(&[d1, d2]);
        assert_eq!(deduped.len(), 1);
        assert_eq!(deduped[0].title, a.title);

        // 全部被排除
        let rule = PtRule {
            min_seeders: Some(100),
            ..Default::default()
        };
        let none = select_best(&rule, &[a.clone()], None);
        assert!(none.selected.is_none());
        assert_eq!(none.reason, "没有符合条件的候选（排除 1 个）");
        assert_eq!(none.excluded[0].excluded_reason, "SEEDERS_TOO_LOW");
    }
}

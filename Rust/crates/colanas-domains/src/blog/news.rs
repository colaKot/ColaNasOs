//! 新闻抓取、解析、筛选与事件去重（对齐 `src/modules/blog/news.ts`）。

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde_json::{Value, json};

#[derive(Debug, Clone)]
pub struct NewsSource {
    pub name: &'static str,
    pub url: &'static str,
    pub optional: bool,
}

#[derive(Debug, Clone)]
pub struct CategoryDef {
    pub key: &'static str,
    pub spoken: &'static str,
    pub sources: &'static [NewsSource],
}

macro_rules! src {
    ($name:expr, $url:expr) => {
        NewsSource {
            name: $name,
            url: $url,
            optional: false,
        }
    };
    ($name:expr, $url:expr, opt) => {
        NewsSource {
            name: $name,
            url: $url,
            optional: true,
        }
    };
}

pub static CATEGORIES: &[CategoryDef] = &[
    CategoryDef {
        key: "domesticGeneral",
        spoken: "国内综合新闻",
        sources: &[
            src!("中新网国内", "https://www.chinanews.com.cn/rss/china.xml"),
            src!("中新网社会", "https://www.chinanews.com.cn/rss/society.xml"),
            src!("澎湃新闻", "https://www.thepaper.cn/rss", opt),
        ],
    },
    CategoryDef {
        key: "worldGeneral",
        spoken: "国际综合新闻",
        sources: &[
            src!("BBC World", "https://feeds.bbci.co.uk/news/world/rss.xml"),
            src!(
                "CNA Asia",
                "https://www.channelnewsasia.com/api/v1/rss-outbound-feed?_format=xml"
            ),
            src!("The Japan Times", "https://www.japantimes.co.jp/feed/"),
            src!("Al Jazeera", "https://www.aljazeera.com/xml/rss/all.xml"),
            src!("DW World", "https://rss.dw.com/rdf/rss-en-world"),
            src!("France 24", "https://www.france24.com/en/rss"),
            src!("NPR World", "https://feeds.npr.org/1004/rss.xml"),
            src!(
                "CGTN World",
                "https://www.cgtn.com/subscribe/rss/section/world.xml"
            ),
            src!(
                "The Conversation",
                "https://theconversation.com/global/articles.atom"
            ),
        ],
    },
    CategoryDef {
        key: "domesticTech",
        spoken: "国内科技新闻",
        sources: &[
            src!("IT之家", "https://www.ithome.com/rss"),
            src!("InfoQ 中文", "https://www.infoq.cn/feed"),
        ],
    },
    CategoryDef {
        key: "worldTech",
        spoken: "国外科技新闻",
        sources: &[
            src!("TechCrunch", "https://techcrunch.com/feed/"),
            src!("The Verge", "https://www.theverge.com/rss/index.xml"),
            src!(
                "Ars Technica",
                "https://feeds.arstechnica.com/arstechnica/index"
            ),
            src!("Wired", "https://www.wired.com/feed/rss"),
            src!(
                "BBC Technology",
                "https://feeds.bbci.co.uk/news/technology/rss.xml"
            ),
            src!("The Register", "https://www.theregister.com/headlines.atom"),
            src!("Engadget", "https://www.engadget.com/rss.xml"),
        ],
    },
    CategoryDef {
        key: "domesticAi",
        spoken: "国内人工智能新闻",
        sources: &[
            src!("量子位", "https://www.qbitai.com/rss"),
            src!("钛媒体", "https://www.tmtpost.com/rss"),
            src!("机器之心", "https://www.jiqizhixin.com/rss", opt),
        ],
    },
    CategoryDef {
        key: "worldAi",
        spoken: "国际人工智能新闻",
        sources: &[
            src!("OpenAI News", "https://openai.com/blog/rss.xml"),
            src!(
                "MIT Technology Review",
                "https://www.technologyreview.com/feed/"
            ),
            src!("Hugging Face Blog", "https://huggingface.co/blog/feed.xml"),
            src!(
                "Google DeepMind Blog",
                "https://deepmind.google/blog/feed/basic/"
            ),
            src!(
                "VentureBeat AI",
                "https://venturebeat.com/category/ai/feed/",
                opt
            ),
            src!(
                "TechCrunch AI",
                "https://techcrunch.com/category/artificial-intelligence/feed/"
            ),
            src!(
                "The Verge AI",
                "https://www.theverge.com/rss/ai-artificial-intelligence/index.xml"
            ),
            src!("Wired AI", "https://www.wired.com/feed/tag/ai/latest/rss"),
            src!("The Decoder", "https://the-decoder.com/feed/"),
            src!(
                "MIT TR AI",
                "https://www.technologyreview.com/topic/artificial-intelligence/feed/",
                opt
            ),
        ],
    },
    CategoryDef {
        key: "domesticFinance",
        spoken: "国内财经新闻",
        sources: &[
            src!("中新网财经", "https://www.chinanews.com.cn/rss/finance.xml"),
            src!("华尔街见闻", "https://dedicated.wallstreetcn.com/rss.xml"),
            src!(
                "界面新闻（财经）",
                "https://a.jiemian.com/index.php?m=article&a=rss"
            ),
            src!("中国经济网", "https://www.ce.cn/rss", opt),
        ],
    },
    CategoryDef {
        key: "worldFinance",
        spoken: "国外财经新闻",
        sources: &[
            src!(
                "MarketWatch",
                "https://feeds.marketwatch.com/marketwatch/topstories/"
            ),
            src!(
                "CNBC",
                "https://www.cnbc.com/id/100003114/device/rss/rss.html"
            ),
            src!(
                "CGTN Business",
                "https://www.cgtn.com/subscribe/rss/section/business.xml"
            ),
            src!(
                "BBC Business",
                "https://feeds.bbci.co.uk/news/business/rss.xml"
            ),
            src!("HBR", "https://hbr.org/feed", opt),
        ],
    },
];

pub fn category_by_key(key: &str) -> Option<&'static CategoryDef> {
    CATEGORIES.iter().find(|c| c.key == key)
}

#[derive(Debug, Clone)]
pub struct NewsItem {
    pub key: String,
    pub spoken: String,
    pub title: String,
    pub summary: String,
    pub link: String,
    pub source: String,
    pub published: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct ParsedEntry {
    pub title: String,
    pub link: String,
    pub summary: String,
    pub published: Option<i64>,
}

const MAX_XML: usize = 4 * 1024 * 1024;
const TIMEOUT_MS: u64 = 12_000;
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0 Safari/537.36";

fn code_point(n: u32) -> String {
    if n <= 0x10ffff {
        char::from_u32(n).map(|c| c.to_string()).unwrap_or_default()
    } else {
        String::new()
    }
}

fn replace_ci(s: &str, needle: &str, repl: &str) -> String {
    let low = s.to_lowercase();
    let nl = needle.to_lowercase();
    if !low.contains(&nl) {
        return s.to_string();
    }
    let mut out = String::new();
    let rest = s;
    let bytes_low = low.as_bytes();
    let mut offset = 0usize;
    while let Some(pos) = low[offset..].find(&nl) {
        let abs = offset + pos;
        out.push_str(&rest[..abs - offset.min(abs)]);
        // 简化：按字节切片仅在 ASCII 搜索场景使用
        let _ = bytes_low;
        offset = abs;
        break;
    }
    if out.is_empty() {
        // 非 ASCII 场景下退化为不区分大小写的逐字符替换（少见）
        return s.replace(needle, repl);
    }
    out.push_str(repl);
    out.push_str(&s[offset + needle.len()..]);
    out
}

fn find_ci(hay: &str, needle_lower: &str, from: usize) -> Option<usize> {
    if hay.is_char_boundary(from) {
        let sub = &hay[from..];
        let low = sub.to_lowercase();
        // ASCII 分隔标签场景：lowercase 长度通常一致
        if low.len() == sub.len() {
            return low.find(needle_lower).map(|p| p + from);
        }
        let p = sub.find(needle_lower)?;
        return Some(p + from);
    }
    None
}

fn find_ci_bytes(hay: &str, needle_lower: &str, from: usize) -> Option<usize> {
    let bytes = hay.as_bytes();
    let pat = needle_lower.as_bytes();
    if pat.is_empty() || from + pat.len() > bytes.len() {
        return None;
    }
    for i in from..=bytes.len() - pat.len() {
        let mut ok = true;
        for (j, p) in pat.iter().enumerate() {
            let b = bytes[i + j].to_ascii_lowercase();
            if b != *p {
                ok = false;
                break;
            }
        }
        if ok {
            return Some(i);
        }
    }
    None
}

pub fn decode_entities(input: &str) -> String {
    let mut s = input.to_string();
    // CDATA
    while let Some(a) = s.find("<![CDATA[") {
        if let Some(b) = s[a + 9..].find("]]>") {
            let inner = s[a + 9..a + 9 + b].to_string();
            s.replace_range(a..a + 9 + b + 3, &inner);
        } else {
            break;
        }
    }
    s = s.replace("&lt;", "<");
    s = s.replace("&gt;", ">");
    s = s.replace("&quot;", "\"");
    s = s.replace("&#39;", "'");
    // 十六进制实体
    let mut out = String::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '&' && i + 2 < chars.len() {
            let mut j = i + 1;
            if chars[j] == '#' {
                j += 1;
                let mut hex = false;
                if j < chars.len() && (chars[j] == 'x' || chars[j] == 'X') {
                    hex = true;
                    j += 1;
                }
                let start = j;
                while j < chars.len()
                    && (if hex {
                        chars[j].is_ascii_hexdigit()
                    } else {
                        chars[j].is_ascii_digit()
                    })
                {
                    j += 1;
                }
                if j < chars.len() && chars[j] == ';' && j > start {
                    let raw: String = chars[start..j].iter().collect();
                    let val = u32::from_str_radix(&raw, if hex { 16 } else { 10 }).ok();
                    if let Some(v) = val {
                        out.push_str(&code_point(v));
                        i = j + 1;
                        continue;
                    }
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    s = out;
    s = s.replace("&nbsp;", " ");
    s = s.replace("&amp;", "&");
    s
}

fn strip_tags(s: &str) -> String {
    // <script...>...</script> → 空格
    let mut out = String::new();
    let mut i = 0usize;
    let bytes = s.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'<' {
            // script
            if i + 7 <= bytes.len() && s[i..].to_ascii_lowercase().starts_with("<script") {
                if let Some(close) = s[i..].to_ascii_lowercase().find("</script>") {
                    out.push(' ');
                    i += close + 9;
                    continue;
                }
            }
            if let Some(rel) = s[i..].find('>') {
                out.push(' ');
                i += rel + 1;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub fn plain_text(html: &str) -> String {
    let stripped = strip_tags(html);
    let decoded = decode_entities(&stripped);
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn tag_text(block: &str, names: &[&str]) -> String {
    for name in names {
        let open = format!("<{}", name.to_lowercase());
        let Some(mut p) = find_ci_bytes(block, &open, 0) else {
            continue;
        };
        // 确保标签名后是空白或 '>'
        let after = p + open.len();
        let b = block.as_bytes();
        if after < b.len() && !b[after].is_ascii_whitespace() && b[after] != b'>' {
            continue;
        }
        // 跳过属性找到 '>'
        let Some(gt) = block[after..].find('>') else {
            continue;
        };
        let content_start = after + gt + 1;
        let close = format!("</{}>", name.to_lowercase());
        let Some(end_rel) = find_ci_bytes(block, &close, content_start) else {
            continue;
        };
        let raw = &block[content_start..end_rel];
        if !raw.trim().is_empty() {
            return decode_entities(raw);
        }
        p += 1;
        let _ = p;
    }
    String::new()
}

fn atom_link(block: &str) -> String {
    let mut from = 0usize;
    while let Some(p) = find_ci_bytes(block, "<link", from) {
        let after = p + 5;
        let b = block.as_bytes();
        if after < b.len() && !b[after].is_ascii_whitespace() && b[after] != b'>' {
            from = after;
            continue;
        }
        let Some(gt) = block[after..].find('>') else {
            break;
        };
        let tag = &block[after..after + gt];
        for quote in ['"', '\''] {
            let key = "href=";
            if let Some(hp) = find_ci_bytes(tag, key, 0) {
                let rest = &tag[hp + key.len()..];
                let rest = rest.trim_start();
                if rest.starts_with(quote) {
                    if let Some(e) = rest[1..].find(quote) {
                        let href = &rest[1..1 + e];
                        return decode_entities(href).trim().to_string();
                    }
                }
            }
        }
        from = after + gt + 1;
    }
    String::new()
}

fn find_blocks(xml: &str, tag: &str) -> Vec<String> {
    let open_prefix = format!("<{}", tag);
    let close = format!("</{}>", tag);
    let mut out = Vec::new();
    let mut from = 0usize;
    while let Some(p) = find_ci_bytes(xml, &open_prefix, from) {
        let after = p + open_prefix.len();
        let b = xml.as_bytes();
        if after < b.len() && !b[after].is_ascii_whitespace() && b[after] != b'>' {
            from = after;
            continue;
        }
        let Some(gt) = xml[after..].find('>') else {
            break;
        };
        if b.get(after + gt - 1) == Some(&b'/') {
            from = after + gt + 1;
            continue;
        }
        let start = after + gt + 1;
        let Some(end_rel) = find_ci_bytes(xml, &close, start) else {
            break;
        };
        out.push(xml[start..end_rel].to_string());
        from = end_rel + close.len();
    }
    out
}

fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap(y) {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    // Howard Hinnant days_from_civil
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn month_index(name: &str) -> Option<i64> {
    let l = name.to_lowercase();
    let m = [
        ("jan", 1),
        ("feb", 2),
        ("mar", 3),
        ("apr", 4),
        ("may", 5),
        ("jun", 6),
        ("jul", 7),
        ("aug", 8),
        ("sep", 9),
        ("oct", 10),
        ("nov", 11),
        ("dec", 12),
    ];
    for (k, v) in m {
        if l.starts_with(k) {
            return Some(v);
        }
    }
    None
}

fn parse_date_secs(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    // ISO 8601: YYYY-MM-DD[T ]HH:MM(:SS)?(.sss)?(Z|±HH:MM|±HHMM)?
    let b = s.as_bytes();
    if b.len() >= 10 && b[4] == b'-' && b[7] == b'-' && b[0].is_ascii_digit() {
        let y: i64 = s[0..4].parse().ok()?;
        let m: i64 = s[5..7].parse().ok()?;
        let d: i64 = s[8..10].parse().ok()?;
        if !(1..=12).contains(&m) || !(1..=31).contains(&d) || d > days_in_month(y, m) {
            return None;
        }
        let mut secs = days_from_civil(y, m, d) * 86400;
        let rest = s[10..].trim_start_matches(['T', 't', ' ']);
        if !rest.is_empty() {
            let (time, tz) = split_tz(rest);
            let tp: Vec<&str> = time.split(':').collect();
            if tp.len() >= 2 {
                let hh: i64 = tp[0].parse().ok()?;
                let mm: i64 = tp[1].parse().ok()?;
                let ss: f64 = tp.get(2).and_then(|x| x.parse().ok()).unwrap_or(0.0);
                secs += hh * 3600 + mm * 60 + ss.floor() as i64;
            }
            if let Some(off) = tz {
                secs -= off;
            }
        }
        return Some(secs);
    }
    // RFC 822: [Day,] DD Mon YYYY HH:MM(:SS)? (GMT|UTC|±HHMM)
    let clean = s.replace(',', " ");
    let parts: Vec<&str> = clean.split_whitespace().collect();
    for i in 0..parts.len().saturating_sub(2) {
        let maybe_month = month_index(parts[i + 1]);
        if let Some(mon) = maybe_month {
            let mut d_idx = i;
            let day: i64 = parts[i].parse().ok()?;
            if i > 0 && parts[i].chars().all(|c| c.is_ascii_digit()) {
                // skip weekday token
            } else if i == 0 {
                return None;
            } else {
                d_idx = i;
            }
            let y: i64 = parts[i + 2].parse().ok()?;
            if !(1..=31).contains(&day) || !(1970..=9999).contains(&y) {
                return None;
            }
            let mut secs = days_from_civil(y, mon, day) * 86400;
            if let Some(time) = parts.get(i + 3) {
                let tp: Vec<&str> = time.split(':').collect();
                if tp.len() >= 2 {
                    let hh: i64 = tp[0].parse().ok()?;
                    let mm: i64 = tp[1].parse().ok()?;
                    let ss: i64 = tp.get(2).and_then(|x| x.parse().ok()).unwrap_or(0);
                    secs += hh * 3600 + mm * 60 + ss;
                }
            }
            if let Some(tz) = parts.get(i + 4) {
                secs -= tz_offset(tz).unwrap_or(0);
            }
            let _ = d_idx;
            return Some(secs);
        }
    }
    None
}

fn tz_offset(tok: &str) -> Option<i64> {
    let t = tok.trim();
    if t.eq_ignore_ascii_case("GMT") || t.eq_ignore_ascii_case("UTC") || t.eq_ignore_ascii_case("Z")
    {
        return Some(0);
    }
    let (sign, rest) = if let Some(r) = t.strip_prefix('+') {
        (1i64, r)
    } else if let Some(r) = t.strip_prefix('-') {
        (-1i64, r)
    } else {
        return None;
    };
    let digits: String = rest.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() == 4 {
        let hh: i64 = digits[0..2].parse().ok()?;
        let mm: i64 = digits[2..4].parse().ok()?;
        return Some(sign * (hh * 3600 + mm * 60));
    }
    if let Some((h, m)) = rest.split_once(':') {
        let hh: i64 = h.parse().ok()?;
        let mm: i64 = m.parse().ok()?;
        return Some(sign * (hh * 3600 + mm * 60));
    }
    None
}

fn split_tz(rest: &str) -> (&str, Option<i64>) {
    let r = rest.trim();
    if let Some(stripped) = r.strip_suffix('Z').or_else(|| r.strip_suffix('z')) {
        return (stripped.trim(), Some(0));
    }
    if let Some(idx) = r.rfind(['+', '-']) {
        let (t, tz) = r.split_at(idx);
        if tz_offset(tz).is_some() {
            return (t.trim(), tz_offset(tz));
        }
    }
    (r, None)
}

pub fn parse_feed(xml: &str) -> Vec<ParsedEntry> {
    let mut blocks = find_blocks(xml, "item");
    blocks.extend(find_blocks(xml, "entry"));
    let mut out = Vec::new();
    for block in blocks {
        let title = plain_text(&tag_text(&block, &["title"]));
        if title.is_empty() {
            continue;
        }
        let link = {
            let t = tag_text(&block, &["link"]);
            if !t.is_empty() { t } else { atom_link(&block) }
        };
        let summary_text = tag_text(
            &block,
            &["description", "summary", "content:encoded", "content"],
        );
        let summary: String = plain_text(&summary_text).chars().take(400).collect();
        let date_str = tag_text(
            &block,
            &["pubDate", "published", "updated", "dc:date", "date"],
        );
        let published = if date_str.is_empty() {
            None
        } else {
            parse_date_secs(&date_str)
        };
        out.push(ParsedEntry {
            title: title.chars().take(200).collect(),
            link: link.trim().chars().take(500).collect(),
            summary,
            published,
        });
    }
    out
}

// ---------------------------------------------------------------- 筛选

fn has_any(hay: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| hay.contains(n))
}

const FOREIGN_MARKERS: &[&str] = &[
    "美国",
    "美方",
    "美军",
    "白宫",
    "特朗普",
    "美联储",
    "FBI",
    "五角大楼",
    "美众议院",
    "美参议院",
    "众议院",
    "参议院",
    "纳指",
    "道指",
    "标普",
    "日经",
    "日韩",
    "软银",
    "俄罗斯",
    "乌克兰",
    "泽连斯基",
    "普京",
    "克里姆林宫",
    "俄乌",
    "欧洲",
    "以色列",
    "巴勒斯坦",
    "加沙",
    "伊朗",
    "伊拉克",
    "埃及",
    "沙特",
    "也门",
    "胡塞",
    "土耳其",
    "叙利亚",
    "黎巴嫩",
    "日本",
    "韩国",
    "朝鲜",
    "印度",
    "越南",
    "菲律宾",
    "英国",
    "法国",
    "德国",
    "意大利",
    "西班牙",
    "葡萄牙",
    "荷兰",
    "瑞典",
    "瑞士",
    "加拿大",
    "澳大利亚",
    "新西兰",
    "巴西",
    "智利",
    "阿根廷",
    "墨西哥",
    "委内瑞拉",
    "南非",
    "尼日利亚",
    "肯尼亚",
    "印尼",
    "泰国",
    "新加坡",
    "马来西亚",
    "巴基斯坦",
    "阿富汗",
    "欧盟",
    "北约",
    "联合国",
    "欧佩克",
    "OPEC",
    "EIA",
    "苹果",
    "微软",
    "谷歌",
    "OpenAI",
    "Anthropic",
    "英伟达",
    "Nvidia",
    "特斯拉",
    "Meta",
    "亚马逊",
    "三星",
    "索尼",
    "英特尔",
    "高通",
    "AMD",
    "CoreWeave",
    "Discord",
    "Chrome",
    "Netflix",
    "Spotify",
    "Uber",
    "波音",
    "空客",
    "SpaceX",
    "Gartner",
    "Airbnb",
    "彭博社",
    "华尔街日报",
    "路透社",
    "法新社",
    "CNN",
    "BBC",
    "CNBC",
    "MarketWatch",
];

const CHINA_ANCHORS: &[&str] = &[
    "中国",
    "我国",
    "国内",
    "内地",
    "大陆",
    "中方",
    "国务院",
    "中央",
    "发改委",
    "央行",
    "人民银行",
    "工信部",
    "证监会",
    "商务部",
    "财政部",
    "外交部",
    "教育部",
    "公安部",
    "新华社",
    "央视",
    "中共",
    "北京",
    "上海",
    "广东",
    "浙江",
    "江苏",
    "山东",
    "四川",
    "湖北",
    "湖南",
    "河南",
    "河北",
    "福建",
    "安徽",
    "陕西",
    "辽宁",
    "吉林",
    "黑龙江",
    "重庆",
    "天津",
    "深圳",
    "广州",
    "杭州",
    "成都",
    "武汉",
    "南京",
    "苏州",
    "香港",
    "澳门",
    "台湾",
    "华为",
    "小米",
    "阿里",
    "腾讯",
    "字节",
    "火山引擎",
    "百度",
    "比亚迪",
    "格力",
    "美的",
    "中芯",
    "大疆",
    "京东",
    "美团",
    "拼多多",
    "快手",
    "滴滴",
    "科大讯飞",
    "商汤",
    "旷视",
    "蚂蚁",
    "网易",
    "联想",
    "中兴",
    "海尔",
    "宁德",
    "吉利",
    "蔚来",
    "小鹏",
    "理想",
    "鸿蒙",
    "昇腾",
    "寒武纪",
    "地平线",
    "智谱",
    "月之暗面",
    "百川",
    "MiniMax",
    "DeepSeek",
    "通义",
    "文心",
    "豆包",
    "Kimi",
    "中国移动",
    "中国电信",
    "中国联通",
    "国铁",
    "中新网",
];

const ROUNDUP_WORDS: &[&str] = &[
    "早报",
    "晨报",
    "晚报",
    "午报",
    "午间",
    "早餐",
    "速览",
    "一览",
    "盘点",
    "集锦",
    "周报",
    "简报",
    "汇总",
    "要闻",
    "实时更新",
    "滚动播报",
];

const PROMO_WORDS: &[&str] = &[
    "直降",
    "到手价",
    "立减",
    "秒杀",
    "券后",
    "百亿补贴",
    "补贴后",
    "包邮",
    "大促",
    "低至",
    "仅需",
    "元起",
    "元直降",
    "折合",
    "首发价",
    "预售价",
    "好价",
    "促销",
];

const TECH_TOKENS: &[&str] = &[
    "芯片",
    "半导体",
    "光模块",
    "算力",
    "数据中心",
    "服务器",
    "gpu",
    "cpu",
    "npu",
    "内存",
    "存储",
    "操作系统",
    "数据库",
    "编程",
    "编码",
    "开源",
    "代码",
    "漏洞",
    "安全",
    "通信",
    "5g",
    "6g",
    "卫星",
    "航天",
    "火箭",
    "发射",
    "量子",
    "机器人",
    "无人机",
    "自动化",
    "自动驾驶",
    "传感器",
    "电池",
    "光伏",
    "核聚变",
    "新材料",
    "算法",
    "软件",
    "硬件",
    "云计算",
    "边缘计算",
    "浏览器",
    "手机",
    "电脑",
    "笔记本",
    "耳机",
    "相机",
    "显示",
    "屏幕",
    "显卡",
    "制程",
    "晶圆",
    "封装",
    "技术",
    "研发",
    "专利",
    "互联网",
    "平台",
    "大模型",
    "模型",
    "训练",
    "推理",
    "系统",
    "设备",
    "app",
    "收购",
    "初创",
    "人工智能",
    "智能",
];

const AI_TOKENS: &[&str] = &[
    "人工智能",
    "大模型",
    "模型",
    "算法",
    "智能体",
    "agent",
    "机器学习",
    "深度学习",
    "神经网络",
    "算力",
    "推理",
    "训练",
    "多模态",
    "具身",
    "机器人",
    "语音",
    "视觉",
    "芯片",
    "智能",
    "ai",
    "llm",
    "gpt",
    "gemini",
    "claude",
    "copilot",
    "gpu",
];

const US_LOCAL_STATES: &[&str] = &[
    "Alabama",
    "Alaska",
    "Arizona",
    "Arkansas",
    "California",
    "Colorado",
    "Connecticut",
    "Delaware",
    "Florida",
    "Hawaii",
    "Idaho",
    "Illinois",
    "Indiana",
    "Iowa",
    "Kansas",
    "Kentucky",
    "Louisiana",
    "Maine",
    "Maryland",
    "Massachusetts",
    "Michigan",
    "Minnesota",
    "Mississippi",
    "Missouri",
    "Montana",
    "Nebraska",
    "Nevada",
    "Ohio",
    "Oklahoma",
    "Oregon",
    "Pennsylvania",
    "Tennessee",
    "Texas",
    "Utah",
    "Vermont",
    "Virginia",
    "West Virginia",
    "Wisconsin",
    "Wyoming",
    "North Carolina",
    "South Carolina",
    "North Dakota",
    "South Dakota",
    "Rhode Island",
    "New Hampshire",
    "New Jersey",
    "New Mexico",
];

const WORLD_ANCHORS: &[&str] = &[
    "china",
    "chinese",
    "russia",
    "russian",
    "ukraine",
    "europe",
    "european",
    "eu",
    "nato",
    "un",
    "united nations",
    "israel",
    "gaza",
    "palestin",
    "iran",
    "iraq",
    "syria",
    "india",
    "japan",
    "korea",
    "taiwan",
    "trump",
    "white house",
    "congress",
    "senate",
    "pentagon",
    "fed",
    "federal reserve",
    "tariff",
    "sanction",
    "election",
    "nuclear",
    "ai",
    "chip",
    "semiconductor",
    "spacex",
    "nasa",
    "openai",
    "google",
    "apple",
    "microsoft",
    "meta",
    "amazon",
    "tesla",
    "nvidia",
    "texas instruments",
    "iphone",
    "android",
    "satellite",
    "economy",
    "inflation",
    "market",
    "trade",
];

fn contains_word_ci(hay: &str, words: &[&str]) -> bool {
    let low = hay.to_lowercase();
    for w in words {
        let wl = w.to_lowercase();
        let mut from = 0usize;
        while let Some(p) = low[from..].find(&wl) {
            let abs = from + p;
            let before_ok = abs == 0
                || !low.as_bytes()[abs - 1].is_ascii_alphanumeric()
                    && low.as_bytes()[abs - 1] != b'_';
            let after = abs + wl.len();
            let after_ok = after >= low.len()
                || !low.as_bytes()[after].is_ascii_alphanumeric() && low.as_bytes()[after] != b'_';
            if before_ok && after_ok {
                return true;
            }
            from = abs + 1;
            if from >= low.len() {
                break;
            }
        }
    }
    false
}

fn contains_any_ci(hay: &str, words: &[&str]) -> bool {
    let low = hay.to_lowercase();
    words.iter().any(|w| low.contains(&w.to_lowercase()))
}

pub fn screen_item(key: &str, title: &str, summary: &str) -> Option<&'static str> {
    if has_any(title, ROUNDUP_WORDS) {
        return Some("roundup");
    }
    let low_title = title.to_lowercase();
    if has_any(title, PROMO_WORDS)
        || (title.contains("优惠")
            && title
                .chars()
                .zip(title.chars().skip(1))
                .any(|(_, c)| c.is_ascii_digit()))
        || low_title.contains("优惠")
    {
        return Some("promo");
    }
    let is_tech = key == "domesticTech" || key == "worldTech";
    let is_ai = key == "domesticAi" || key == "worldAi";
    if is_tech && !contains_any_ci(title, TECH_TOKENS) {
        return Some("irrelevant");
    }
    if is_ai && !contains_any_ci(title, AI_TOKENS) {
        return Some("irrelevant");
    }
    if key.starts_with("world")
        && contains_word_ci(title, US_LOCAL_STATES)
        && !contains_word_ci(title, WORLD_ANCHORS)
    {
        return Some("usLocal");
    }
    if key.starts_with("domestic") {
        let head: String = title.chars().take(80).collect();
        let head_foreign = contains_any_ci(&head, FOREIGN_MARKERS);
        if head_foreign && !contains_any_ci(&head, CHINA_ANCHORS) {
            return Some("foreign");
        }
        if !contains_any_ci(&head, CHINA_ANCHORS)
            && contains_any_ci(summary, FOREIGN_MARKERS)
            && !contains_any_ci(summary, CHINA_ANCHORS)
        {
            return Some("foreign");
        }
    }
    None
}

// ---------------------------------------------------------------- 去重指纹

fn title_key(title: &str) -> String {
    let s: String = title.chars().filter(|c| c.is_alphanumeric()).collect();
    s.chars().take(60).collect()
}

fn bigrams(key: &str) -> HashSet<String> {
    let chars: Vec<char> = key.chars().collect();
    let mut out = HashSet::new();
    if chars.len() < 2 {
        return out;
    }
    for i in 0..chars.len() - 1 {
        out.insert(chars[i..i + 2].iter().collect());
    }
    out
}

fn stop_words() -> &'static HashSet<&'static str> {
    static S: std::sync::OnceLock<HashSet<&'static str>> = std::sync::OnceLock::new();
    S.get_or_init(|| {
        [
            "the", "a", "an", "and", "or", "but", "of", "for", "to", "in", "on", "at", "by",
            "with", "from", "as", "is", "are", "was", "were", "be", "been", "it", "its", "this",
            "that", "these", "those", "after", "before", "over", "under", "new", "says", "say",
            "said", "amid", "into", "about", "up", "down", "out", "will", "would", "can", "could",
            "has", "have", "had", "more", "than", "one", "two", "not", "no", "you", "your", "we",
            "our", "they", "their", "he", "she", "his", "her", "us", "who", "what", "when",
            "where", "why", "how",
        ]
        .into_iter()
        .collect()
    })
}

fn words_of(title: &str) -> HashSet<String> {
    let chars: Vec<char> = title.to_lowercase().chars().collect();
    let mut out = HashSet::new();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i].is_ascii_lowercase() {
            let start = i;
            let mut j = i + 1;
            while j < chars.len()
                && (chars[j].is_ascii_lowercase()
                    || chars[j].is_ascii_digit()
                    || chars[j] == '\''
                    || chars[j] == '-')
            {
                j += 1;
            }
            if j - start >= 3 {
                let w: String = chars[start..j].iter().collect();
                if !stop_words().contains(w.as_str()) {
                    out.insert(w);
                }
            }
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

fn same_words(a: &HashSet<String>, b: &HashSet<String>) -> bool {
    if a.len() < 3 || b.len() < 3 {
        return false;
    }
    let hit = a.iter().filter(|w| b.contains(*w)).count();
    let m = a.len().min(b.len()) as f64;
    hit as f64 / m >= 0.6
}

fn link_key(link: &str) -> String {
    let l = link.trim().to_lowercase();
    let l = l.split(['?', '#']).next().unwrap_or("").to_string();
    l.trim_end_matches('/').to_string()
}

#[derive(Debug, Clone)]
pub struct EventFingerprint {
    pub key: String,
    pub link: String,
    pub grams: HashSet<String>,
    pub words: HashSet<String>,
    pub latin: HashSet<String>,
}

const LATIN_SKIP: &[&str] = &[
    "ai", "app", "apps", "api", "pc", "tv", "ios", "web", "url", "ceo", "us", "uk", "id", "vs",
];

fn latin_tokens(title: &str) -> HashSet<String> {
    let chars: Vec<char> = title.chars().collect();
    let mut out = HashSet::new();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i].is_ascii_alphabetic() {
            let start = i;
            let mut j = i + 1;
            while j < chars.len()
                && (chars[j].is_ascii_alphanumeric() || matches!(chars[j], '.' | '+' | '#' | '-'))
            {
                j += 1;
            }
            if j - start >= 2 {
                let raw: String = chars[start..j].iter().collect();
                let t = raw
                    .to_lowercase()
                    .trim_end_matches(['.', '+', '#', '-'])
                    .to_string();
                if t.len() >= 2 && !LATIN_SKIP.contains(&t.as_str()) {
                    out.insert(t);
                }
            }
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

pub fn fingerprint_of(title: &str, link: &str) -> EventFingerprint {
    let key = title_key(title);
    EventFingerprint {
        link: link_key(link),
        grams: bigrams(&key),
        words: words_of(title),
        latin: latin_tokens(title),
        key,
    }
}

fn overlap(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let hit = a.iter().filter(|x| b.contains(*x)).count();
    hit as f64 / a.len().min(b.len()) as f64
}

pub fn is_same_event(a: &EventFingerprint, b: &EventFingerprint) -> bool {
    if !a.link.is_empty() && a.link == b.link {
        return true;
    }
    if !a.key.is_empty() && a.key == b.key {
        return true;
    }
    if same_words(&a.words, &b.words) {
        return true;
    }
    let r = overlap(&a.grams, &b.grams);
    if r >= 0.7 {
        return true;
    }
    r >= 0.5 && overlap(&a.latin, &b.latin) > 0.0
}

#[derive(Debug, Clone)]
pub struct RecentNewsItem {
    pub title: String,
    pub link: String,
}

pub fn drop_repeated_events(
    items: &mut Vec<NewsItem>,
    recent: &[RecentNewsItem],
    mut log: Option<&mut (dyn FnMut(&str) + Send)>,
) {
    let mut recent_links: HashSet<String> = HashSet::new();
    let mut recent_keys: HashSet<String> = HashSet::new();
    let mut recent_fps: Vec<EventFingerprint> = Vec::new();
    for r in recent {
        let fp = fingerprint_of(&r.title, &r.link);
        if !fp.link.is_empty() {
            recent_links.insert(fp.link.clone());
        }
        if !fp.key.is_empty() {
            recent_keys.insert(fp.key.clone());
        }
        if !fp.key.is_empty() || !fp.link.is_empty() {
            recent_fps.push(fp);
        }
    }
    let mut kept: Vec<EventFingerprint> = Vec::new();
    let mut out: Vec<NewsItem> = Vec::new();
    let mut dup_batch = 0;
    let mut dup_recent = 0;
    for it in items.drain(..) {
        let fp = fingerprint_of(&it.title, &it.link);
        if fp.key.is_empty() && fp.link.is_empty() {
            out.push(it);
            continue;
        }
        if (!fp.link.is_empty() && recent_links.contains(&fp.link))
            || (!fp.key.is_empty() && recent_keys.contains(&fp.key))
        {
            dup_recent += 1;
            continue;
        }
        if recent_fps.iter().any(|h| is_same_event(&fp, h)) {
            dup_recent += 1;
            continue;
        }
        if kept.iter().any(|k| is_same_event(&fp, k)) {
            dup_batch += 1;
            continue;
        }
        kept.push(fp);
        out.push(it);
    }
    *items = out;
    if (dup_batch > 0 || dup_recent > 0)
        && let Some(l) = log.as_mut()
    {
        l(&format!(
            "[blog] 事件去重：本期内部重复 {dup_batch} 条、近几天已播 {dup_recent} 条（已丢弃）"
        ));
    }
}

// ---------------------------------------------------------------- 抓取

async fn fetch_feed_once(url: &str) -> Result<String, String> {
    let url = url.to_string();
    let res = tokio::task::spawn_blocking(move || {
        let agent = crate::system::with_outbound_proxy(
            ureq::AgentBuilder::new().timeout(Duration::from_millis(TIMEOUT_MS)),
        )
        .build();
        let r = agent
            .get(&url)
            .set("user-agent", UA)
            .set(
                "accept",
                "application/rss+xml, application/atom+xml, application/xml, text/xml, */*",
            )
            .call();
        match r {
            Ok(resp) => {
                let status = resp.status();
                if !(200..300).contains(&status) {
                    return Err(format!("http {status}"));
                }
                let mut text = String::new();
                use std::io::Read;
                resp.into_reader()
                    .take((MAX_XML + 1) as u64)
                    .read_to_string(&mut text)
                    .map_err(|e| e.to_string())?;
                if text.len() > MAX_XML {
                    return Err("feed too large".into());
                }
                Ok(text)
            }
            Err(ureq::Error::Status(code, _)) => Err(format!("http {code}")),
            Err(e) => Err(e.to_string()),
        }
    })
    .await
    .map_err(|e| e.to_string())?;
    res
}

fn retriable(msg: &str) -> bool {
    if let Some(rest) = msg.strip_prefix("http ") {
        if let Ok(code) = rest.trim().parse::<u16>() {
            return code == 429 || code >= 500;
        }
    }
    true
}

async fn fetch_feed(url: &str) -> Result<String, String> {
    let waits = [700u64, 2000u64];
    let mut last = String::new();
    for attempt in 0..3usize {
        match fetch_feed_once(url).await {
            Ok(v) => return Ok(v),
            Err(e) => {
                last = e;
                if attempt >= waits.len() || !retriable(&last) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(waits[attempt])).await;
            }
        }
    }
    Err(last)
}

#[derive(Clone)]
struct PoolEntry {
    title: String,
    link: String,
    summary: String,
    published: Option<i64>,
    source: String,
}

fn dated_within(pool: &[PoolEntry], now_sec: i64, days: i64) -> Vec<PoolEntry> {
    pool.iter()
        .filter(|e| {
            e.published
                .map(|p| p > now_sec - days * 86400)
                .unwrap_or(false)
        })
        .cloned()
        .collect()
}

async fn fetch_pool(
    sources: &[NewsSource],
    mut log: Option<&mut (dyn FnMut(&str) + Send)>,
    quiet: bool,
) -> (Vec<PoolEntry>, Vec<String>, Vec<NewsSource>) {
    let futures = sources.iter().map(|s| {
        let url = s.url.to_string();
        async move { fetch_feed(&url).await.map(|s| parse_feed(&s)) }
    });
    let settled = futures_util::future::join_all(futures).await;
    let mut pool = Vec::new();
    let mut failed = Vec::new();
    let mut failed_sources = Vec::new();
    for (i, r) in settled.into_iter().enumerate() {
        let src = &sources[i];
        match r {
            Ok(entries) => {
                for e in entries {
                    pool.push(PoolEntry {
                        title: e.title,
                        link: e.link,
                        summary: e.summary,
                        published: e.published,
                        source: src.name.to_string(),
                    });
                }
            }
            Err(why) => {
                if !src.optional {
                    failed.push(format!("{}: {why}", src.name));
                    failed_sources.push(src.clone());
                }
                if !quiet {
                    if let Some(l) = log.as_mut() {
                        l(&format!(
                            "[blog] {} 抓取失败{}：{why}",
                            src.name,
                            if src.optional {
                                "（已知失效源，忽略）"
                            } else {
                                ""
                            }
                        ));
                    }
                }
            }
        }
    }
    (pool, failed, failed_sources)
}

fn same_event_sets(
    a: &HashSet<String>,
    b: &HashSet<String>,
    aw: &HashSet<String>,
    bw: &HashSet<String>,
) -> bool {
    if same_words(aw, bw) {
        return true;
    }
    let r = overlap(a, b);
    r >= 0.7
}

pub async fn fetch_news(
    state: &std::sync::Arc<colanas_http::state::KernelState>,
    counts: &super::settings::BlogCounts,
    mut log: Option<&mut (dyn FnMut(&str) + Send)>,
    multiplier: usize,
    recent: &[RecentNewsItem],
) -> (Vec<NewsItem>, Vec<String>) {
    let _ = state;
    let mut log_fn = |m: &str| {
        if let Some(f) = log.as_deref_mut() {
            f(m);
        }
    };
    let mut failed: Vec<String> = Vec::new();
    let mut items: Vec<NewsItem> = Vec::new();
    let mut seen_global: HashSet<String> = HashSet::new();
    let mut seen_global_grams: Vec<HashSet<String>> = Vec::new();
    let mut seen_global_words: Vec<HashSet<String>> = Vec::new();
    let mut dropped = 0usize;
    let mut recent_links: HashSet<String> = HashSet::new();
    let mut recent_keys: HashSet<String> = HashSet::new();
    let mut recent_grams: Vec<HashSet<String>> = Vec::new();
    let mut recent_words: Vec<HashSet<String>> = Vec::new();
    for r in recent {
        let lk = link_key(&r.link);
        if !lk.is_empty() {
            recent_links.insert(lk);
        }
        let key = title_key(&r.title);
        if key.is_empty() {
            continue;
        }
        recent_keys.insert(key.clone());
        recent_grams.push(bigrams(&key));
        recent_words.push(words_of(&r.title));
    }
    let mut recent_dropped = 0usize;
    let windows = [2i64, 5, 10];
    for cat in CATEGORIES {
        let need = counts.get(cat.key);
        if need <= 0 {
            continue;
        }
        let want = (need as usize * multiplier.max(1)).min(15);
        let now_sec = crate::pt::core::now();
        let (mut pool, mut bad, bad_sources) =
            fetch_pool(cat.sources, Some(&mut log_fn), false).await;
        let mut taken = 0usize;
        let mut taken_keys: HashSet<String> = HashSet::new();
        let mut window_days = 2i64;
        let fill = |pool: &Vec<PoolEntry>,
                    window_days: &mut i64,
                    seen_global: &mut HashSet<String>,
                    seen_global_grams: &mut Vec<HashSet<String>>,
                    seen_global_words: &mut Vec<HashSet<String>>,
                    taken: &mut usize,
                    taken_keys: &mut HashSet<String>,
                    items: &mut Vec<NewsItem>,
                    dropped: &mut usize,
                    recent_dropped: &mut usize| {
            for (i, w) in windows.iter().enumerate() {
                *window_days = *w;
                let last = i + 1 == windows.len();
                let mut list = dated_within(pool, now_sec, *w);
                if last && list.len() < want {
                    let undated: Vec<PoolEntry> = pool
                        .iter()
                        .filter(|e| e.published.is_none())
                        .cloned()
                        .collect();
                    list.extend(undated);
                }
                // rank: screen + sort desc
                let mut screened: Vec<PoolEntry> = list
                    .into_iter()
                    .filter(|e| screen_item(cat.key, &e.title, &e.summary).is_none())
                    .collect();
                screened.sort_by_key(|e| std::cmp::Reverse(e.published.unwrap_or(0)));
                // interleave by source
                let mut buckets: Vec<Vec<PoolEntry>> = Vec::new();
                let mut order: HashMap<String, usize> = HashMap::new();
                for e in screened {
                    if let Some(idx) = order.get(&e.source) {
                        buckets[*idx].push(e);
                    } else {
                        order.insert(e.source.clone(), buckets.len());
                        buckets.push(vec![e]);
                    }
                }
                let mut inter: Vec<PoolEntry> = Vec::new();
                if buckets.len() > 1 {
                    let mut qi = 0usize;
                    let blen = buckets.len();
                    loop {
                        let mut any = false;
                        for (bi, b) in buckets.iter_mut().enumerate() {
                            if bi == qi % blen {
                                if !b.is_empty() {
                                    inter.push(b.remove(0));
                                    any = true;
                                }
                            }
                        }
                        if buckets.iter().all(|b| b.is_empty()) {
                            break;
                        }
                        qi += 1;
                        if !any && qi > buckets.len() * 20 {
                            break;
                        }
                    }
                } else if let Some(b) = buckets.first_mut() {
                    inter.append(b);
                }
                for e in inter {
                    if *taken >= want {
                        break;
                    }
                    let key = title_key(&e.title);
                    if key.is_empty() || taken_keys.contains(&key) {
                        continue;
                    }
                    let lk = link_key(&e.link);
                    if (!lk.is_empty() && recent_links.contains(&lk)) || recent_keys.contains(&key)
                    {
                        *recent_dropped += 1;
                        continue;
                    }
                    let grams = bigrams(&key);
                    let words = words_of(&e.title);
                    if seen_global.contains(&key)
                        || seen_global_grams
                            .iter()
                            .zip(seen_global_words.iter())
                            .any(|(g, w)| same_event_sets(&grams, g, &words, w))
                    {
                        *dropped += 1;
                        continue;
                    }
                    if recent_grams
                        .iter()
                        .zip(recent_words.iter())
                        .any(|(g, w)| same_event_sets(&grams, g, &words, w))
                    {
                        *recent_dropped += 1;
                        continue;
                    }
                    seen_global.insert(key.clone());
                    taken_keys.insert(key);
                    seen_global_grams.push(grams);
                    seen_global_words.push(words);
                    items.push(NewsItem {
                        key: cat.key.to_string(),
                        spoken: cat.spoken.to_string(),
                        title: e.title,
                        summary: e.summary,
                        link: e.link,
                        source: e.source,
                        published: e.published,
                    });
                    *taken += 1;
                }
                if *taken >= want {
                    return;
                }
            }
        };
        let recent_before = recent_dropped;
        fill(
            &pool,
            &mut window_days,
            &mut seen_global,
            &mut seen_global_grams,
            &mut seen_global_words,
            &mut taken,
            &mut taken_keys,
            &mut items,
            &mut dropped,
            &mut recent_dropped,
        );
        if taken == 0 && !pool.is_empty() {
            let skipped = recent_dropped - recent_before;
            failed.push(if skipped > 0 {
                format!(
                    "{}: 窗口内 {skipped} 条近几天已播过，没有新条目（源本身是通的）",
                    cat.spoken
                )
            } else {
                format!(
                    "{}: {} 的条目都超过 {window_days} 天",
                    cat.spoken,
                    cat.sources
                        .iter()
                        .map(|s| s.name)
                        .collect::<Vec<_>>()
                        .join("/")
                )
            });
        }
        if taken < want && !bad_sources.is_empty() {
            log_fn(&format!(
                "[blog] {} 只取到 {taken}/{want} 条，4 秒后补抓失败的源",
                cat.spoken
            ));
            tokio::time::sleep(Duration::from_millis(4000)).await;
            let (again_pool, again_failed, _) =
                fetch_pool(&bad_sources, Some(&mut log_fn), false).await;
            if !again_pool.is_empty() {
                pool.extend(again_pool);
                fill(
                    &pool,
                    &mut window_days,
                    &mut seen_global,
                    &mut seen_global_grams,
                    &mut seen_global_words,
                    &mut taken,
                    &mut taken_keys,
                    &mut items,
                    &mut dropped,
                    &mut recent_dropped,
                );
            }
            bad = again_failed;
        }
        failed.extend(bad);
        if (taken as i64) < need {
            failed.push(format!("{}: 只抓到 {taken}/{need} 条", cat.spoken));
        }
    }
    if dropped > 0 {
        log_fn(&format!("[blog] 全局去重：丢弃 {dropped} 条重复素材"));
    }
    if recent_dropped > 0 {
        log_fn(&format!(
            "[blog] 近几天已播过：跳过 {recent_dropped} 条重复素材（不重复播旧闻）"
        ));
    }
    (items, failed)
}

pub fn news_item_to_json(it: &NewsItem) -> Value {
    json!({
        "category": it.spoken,
        "title": it.title,
        "summary": it.summary,
        "link": it.link,
        "source": it.source,
        "published": it.published,
    })
}

#![allow(
    clippy::while_let_on_iterator,
    clippy::type_complexity,
    clippy::collapsible_if,
    clippy::explicit_into_iter_loop,
    clippy::needless_borrow,
    clippy::explicit_auto_deref
)]
//! PT 站点搜索：NexusPHP 兼容站点的通用解析。迁移自 `src/modules/pt/search.ts`。
//!
//! 站点模板差异很大，这里只依赖结构共同点：
//! - 每个种子行里有 `details.php?id=<torrentId>` 与 `download.php?id=<torrentId>`；
//! - 大小是 `1.23 GB` 这类文本；做种/下载是纯数字单元格。

use regex_automata::meta::Regex;
use regex_automata::util::syntax;
use serde::Serialize;

use super::http;
use super::mteam::DEFAULT_UA;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PtSearchItem {
    pub torrent_id: String,
    pub title: String,
    pub size_bytes: Option<f64>,
    pub seeders: Option<f64>,
    pub leechers: Option<f64>,
    pub resolution: Option<String>,
    pub download_url: Option<String>,
    pub detail_url: Option<String>,
    pub published_at: Option<String>,
    pub info_hash: Option<String>,
}

fn compile(pattern: &str, case_insensitive: bool) -> Option<Regex> {
    let cfg = syntax::Config::new().case_insensitive(case_insensitive);
    Regex::builder().syntax(cfg).build(pattern).ok()
}

fn find_capture(text: &str, re: &Regex, group: usize) -> Option<String> {
    let mut caps = re.create_captures();
    re.captures(text, &mut caps);
    let sp = caps.get_group(group)?;
    Some(text[sp.start..sp.end].to_string())
}

fn replace_all(text: &str, re: &Regex, with: &str) -> String {
    let mut out = String::new();
    let mut last = 0usize;
    for m in re.find_iter(text) {
        out.push_str(&text[last..m.start()]);
        out.push_str(with);
        last = m.end();
    }
    out.push_str(&text[last..]);
    out
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

const SIZE_UNITS: &[(&str, f64)] = &[
    ("B", 1.0),
    ("KB", 1024.0),
    ("KIB", 1024.0),
    ("MB", 1024.0 * 1024.0),
    ("MIB", 1024.0 * 1024.0),
    ("GB", 1024.0 * 1024.0 * 1024.0),
    ("GIB", 1024.0 * 1024.0 * 1024.0),
    ("TB", 1024.0 * 1024.0 * 1024.0 * 1024.0),
    ("TIB", 1024.0 * 1024.0 * 1024.0 * 1024.0),
];

pub fn parse_size(text: &str) -> Option<f64> {
    let re = compile(r"([\d.]+)\s*(B|KB|KiB|MB|MiB|GB|GiB|TB|TiB)", true)?;
    let mut caps = re.create_captures();
    re.captures(text, &mut caps);
    let num_sp = caps.get_group(1)?;
    let unit_sp = caps.get_group(2)?;
    let value: f64 = text[num_sp.start..num_sp.end].parse().ok()?;
    let unit_name = text[unit_sp.start..unit_sp.end].to_uppercase();
    let unit = SIZE_UNITS
        .iter()
        .find(|(u, _)| *u == unit_name)
        .map(|(_, f)| *f)?;
    if value.is_finite() {
        Some((value * unit).round())
    } else {
        None
    }
}

fn find_word(hay: &str, needle: &str) -> bool {
    let mut from = 0usize;
    while let Some(pos) = hay[from..].find(needle) {
        let start = from + pos;
        let end = start + needle.len();
        let before_ok = hay[..start]
            .chars()
            .next_back()
            .map(|c| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(true);
        let after_ok = hay[end..]
            .chars()
            .next()
            .map(|c| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(true);
        if before_ok && after_ok {
            return true;
        }
        from = start + 1;
        while !hay.is_char_boundary(from) {
            from += 1;
        }
        if from >= hay.len() {
            break;
        }
    }
    false
}

pub fn resolution_of(title: &str) -> Option<String> {
    let t = title.to_lowercase();
    if find_word(&t, "2160p") || find_word(&t, "4k") || find_word(&t, "uhd") {
        return Some("2160p".into());
    }
    if find_word(&t, "1440p") {
        return Some("1440p".into());
    }
    if find_word(&t, "1080p") {
        return Some("1080p".into());
    }
    if find_word(&t, "720p") {
        return Some("720p".into());
    }
    if find_word(&t, "480p") {
        return Some("480p".into());
    }
    None
}

/// 按 `<tr>` 切块后逐行解析（比整页一个正则稳）
pub fn parse_torrent_page(html: &str, base_url: &str) -> Vec<PtSearchItem> {
    let base = base_url.trim_end_matches('/').to_string();
    let mut out = Vec::new();
    let Some(split_re) = compile(r"<tr[\s>]", true) else {
        return out;
    };
    // JS `html.split(/<tr[\s>]/i).slice(1)`：分隔符被吃掉，取匹配之后的各段
    let mut segments: Vec<&str> = Vec::new();
    let mut last_end: Option<usize> = None;
    for m in split_re.find_iter(html) {
        if let Some(le) = last_end {
            segments.push(&html[le..m.start()]);
        }
        last_end = Some(m.end());
    }
    if let Some(le) = last_end {
        segments.push(&html[le..]);
    }

    let re_detail = compile(r#"href="([^"]*details\.php\?id=(\d+)[^"]*)""#, true);
    let re_download = compile(r#"href="([^"]*download\.php\?id=\d+[^"]*)""#, true);
    let re_title_a = compile(
        r#"<a[^>]+href="[^"]*details\.php\?id=\d+[^"]*"[^>]*>([\s\S]{1,300}?)</a>"#,
        true,
    );
    let re_title_attr = compile(r#"title="([^"]{2,300})""#, true);
    let re_tag = compile(r"<[^>]+>", false);
    let re_td = compile(r"(?s)<td[^>]*>([\s\S]*?)</td>", true);
    let re_size_cell = compile(r"([\d.]+\s*(B|KB|KiB|MB|MiB|GB|GiB|TB|TiB))", true);
    let re_digits = compile(r"^\d+$", false);
    let re_date = compile(r"^\d{4}-\d{2}-\d{2}", false);
    let re_hash = compile(r"([a-f0-9]{40})", true);

    for row in segments {
        let (Some(re_detail), Some(re_download)) = (re_detail.as_ref(), re_download.as_ref())
        else {
            break;
        };
        let Some(detail_url) = find_capture(row, re_detail, 1) else {
            continue;
        };
        let Some(torrent_id) = find_capture(row, re_detail, 2) else {
            continue;
        };
        let download = find_capture(row, re_download, 1);
        let title_raw = re_title_a
            .as_ref()
            .and_then(|re| find_capture(row, re, 1))
            .or_else(|| {
                re_title_attr
                    .as_ref()
                    .and_then(|re| find_capture(row, re, 1))
            })
            .unwrap_or_default();
        let mut title = if let Some(re) = &re_tag {
            replace_all(&title_raw, re, " ")
        } else {
            title_raw
        };
        title = title.replace("&nbsp;", " ").replace("&amp;", "&");
        let title = collapse_ws(&title);
        if title.is_empty() {
            continue;
        }

        let mut cells: Vec<String> = Vec::new();
        if let Some(re_td) = &re_td {
            for caps in re_td.captures_iter(row) {
                if let Some(sp) = caps.get_group(1) {
                    let inner = &row[sp.start..sp.end];
                    let mut cell = if let Some(re_tag) = &re_tag {
                        replace_all(inner, re_tag, " ")
                    } else {
                        inner.to_string()
                    };
                    cell = cell.replace("&nbsp;", " ");
                    cell = cell.trim().to_string();
                    cells.push(cell);
                }
            }
        }
        let size_cell = re_size_cell
            .as_ref()
            .and_then(|re| cells.iter().find(|c| re.is_match(c)));
        let numbers: Vec<f64> = cells
            .iter()
            .filter(|c| re_digits.as_ref().map(|re| re.is_match(c)).unwrap_or(false))
            .filter_map(|c| c.parse::<f64>().ok())
            .collect();
        let seeders = if numbers.len() >= 2 {
            Some(numbers[numbers.len() - 2])
        } else {
            numbers.first().copied()
        };
        let leechers = if numbers.len() >= 2 {
            Some(numbers[numbers.len() - 1])
        } else {
            None
        };
        let download_url = download.map(|d| {
            if d.starts_with("http") {
                d
            } else {
                format!("{base}/{}", d.trim_start_matches('/'))
            }
        });
        let detail_url_full = if detail_url.starts_with("http") {
            detail_url
        } else {
            format!("{base}/{}", detail_url.trim_start_matches('/'))
        };
        let published_at = re_date
            .as_ref()
            .and_then(|re| cells.iter().find(|c| re.is_match(c)))
            .cloned();
        let info_hash = re_hash.as_ref().and_then(|re| find_capture(row, re, 1));
        let resolution = resolution_of(&title);
        out.push(PtSearchItem {
            torrent_id,
            title,
            size_bytes: size_cell.map(|c| parse_size(c)).unwrap_or(None),
            seeders,
            leechers,
            resolution,
            download_url,
            detail_url: Some(detail_url_full),
            published_at,
            info_hash,
        });
    }
    out
}

/// 搜索单个站点；失败返回空（不抛）
pub async fn search_site(
    base_url: &str,
    keyword: &str,
    cookie: Option<&str>,
    user_agent: Option<&str>,
    timeout_ms: Option<u64>,
) -> (Vec<PtSearchItem>, String) {
    let base = base_url.trim_end_matches('/');
    let keyword = keyword.trim();
    if base.is_empty() || keyword.is_empty() {
        return (Vec::new(), "bad_request".into());
    }
    let timeout = timeout_ms.unwrap_or(12_000).max(2000);
    let url = format!(
        "{base}/torrents.php?search={}&search_area=0&search_mode=0",
        crate::music::net::encode_uri_component(keyword)
    );
    let ua = user_agent.filter(|s| !s.is_empty()).unwrap_or(DEFAULT_UA);
    let mut headers = vec![("user-agent".to_string(), ua.to_string())];
    if let Some(c) = cookie.filter(|s| !s.is_empty()) {
        headers.push(("cookie".to_string(), c.to_string()));
    }
    let res = match http::get_bytes(&url, headers, timeout).await {
        Ok(r) => r,
        Err(e) => return (Vec::new(), e.chars().take(120).collect()),
    };
    if !res.ok() {
        return (Vec::new(), format!("http_{}", res.status));
    }
    let html = res.text();
    let items = parse_torrent_page(&html, base);
    let reason = if items.is_empty() { "empty" } else { "ok" };
    (items, reason.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_size_and_resolution() {
        assert_eq!(
            parse_size("1.23 GB"),
            Some((1.23f64 * 1024.0 * 1024.0 * 1024.0).round())
        );
        assert_eq!(parse_size("500 MiB"), Some(500.0 * 1024.0 * 1024.0));
        assert_eq!(parse_size("n/a"), None);
        assert_eq!(
            resolution_of("Movie 2020 1080p BluRay"),
            Some("1080p".into())
        );
        assert_eq!(resolution_of("Movie 4K"), Some("2160p".into()));
        assert_eq!(resolution_of("Movie"), None);
    }

    #[test]
    fn parse_torrent_page_rows() {
        let html = r#"<table>
<tr class="row"><td class="name"><a href="details.php?id=101&hit=1" title="Movie 2020">Movie 2020</a></td>
<td class="size">1.5 GB</td><td>12</td><td>3</td><td>2024-05-01 10:00:00</td></tr>
<tr><td><a href="/details.php?id=102">Show S01 1080p</a> <a href="/download.php?id=102">DL</a></td>
<td>700 MB</td><td>9</td><td>0</td><td>2024-05-02</td><td>abcdef0123456789abcdef0123456789abcdef01</td></tr>
</table>"#;
        let items = parse_torrent_page(html, "https://tracker.test/");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].torrent_id, "101");
        assert_eq!(items[0].title, "Movie 2020");
        assert_eq!(
            items[0].size_bytes,
            Some((1.5f64 * 1024.0 * 1024.0 * 1024.0).round())
        );
        assert_eq!(items[0].seeders, Some(12.0));
        assert_eq!(items[0].leechers, Some(3.0));
        assert_eq!(items[0].resolution, None);
        assert_eq!(
            items[0].detail_url.as_deref(),
            Some("https://tracker.test/details.php?id=101&hit=1")
        );
        assert_eq!(items[0].download_url, None);
        assert_eq!(
            items[0].published_at.as_deref(),
            Some("2024-05-01 10:00:00")
        );

        assert_eq!(items[1].torrent_id, "102");
        assert_eq!(items[1].title, "Show S01 1080p");
        assert_eq!(
            items[1].download_url.as_deref(),
            Some("https://tracker.test/download.php?id=102")
        );
        assert_eq!(items[1].seeders, Some(9.0));
        assert_eq!(items[1].leechers, Some(0.0));
        assert_eq!(
            items[1].info_hash.as_deref(),
            Some("abcdef0123456789abcdef0123456789abcdef01")
        );
    }
}

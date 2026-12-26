//! NFO 元数据解析基础（迁移自 `src/modules/video/nfo.ts#parseNfo` 的字段抽取规则）。
//! 当前仅提供纯解析与文件读取；待扫描引擎接线（applyNfo/封面与演员关联）后再启用。

use std::path::Path;

use serde_json::{Value, json};

use crate::video::sidecars::find_nfo_file;

#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct NfoMeta {
    pub title: Option<String>,
    pub original_title: Option<String>,
    pub year: Option<i64>,
    pub score: Option<f64>,
    pub overview: Option<String>,
    pub runtime: Option<i64>,
    pub release_date: Option<String>,
    pub studio: Option<String>,
    pub genres: Vec<String>,
    pub regions: Vec<String>,
    pub actors: Vec<String>,
    pub actor_thumbs: Vec<(String, String)>,
    pub directors: Vec<String>,
    pub poster: Option<String>,
    pub fanart: Option<String>,
    pub thumb: Option<String>,
    pub imdb_id: Option<String>,
    pub douban_id: Option<String>,
    pub tmdb_id: Option<i64>,
}

fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        let Some(semi) = after.find(';') else {
            out.push_str(after);
            rest = "";
            break;
        };
        let body = &after[1..semi];
        let decoded: Option<String> =
            if let Some(hex) = body.strip_prefix("#x").or_else(|| body.strip_prefix("#X")) {
                u32::from_str_radix(hex, 16)
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| c.to_string())
            } else if let Some(dec) = body.strip_prefix('#') {
                dec.parse::<u32>()
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| c.to_string())
            } else {
                match body.to_ascii_lowercase().as_str() {
                    "amp" => Some("&".to_string()),
                    "lt" => Some("<".to_string()),
                    "gt" => Some(">".to_string()),
                    "quot" => Some("\"".to_string()),
                    "apos" => Some("'".to_string()),
                    "nbsp" => Some(" ".to_string()),
                    _ => None,
                }
            };
        match decoded {
            Some(v) => {
                out.push_str(&v);
                rest = &after[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &after[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn strip_tags(s: &str) -> String {
    let raw = s.trim();
    if raw.starts_with("<![CDATA[") && raw.ends_with("]]>") && raw.len() >= 12 {
        return raw[9..raw.len() - 3].trim().to_string();
    }
    let decoded = decode_entities(s);
    let mut out = String::new();
    let mut in_tag = false;
    for ch in decoded.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn find_tag_block<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let lower = xml.to_ascii_lowercase();
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut from = 0usize;
    while let Some(pos) = lower[from..].find(&open) {
        let start = from + pos;
        let after = start + open.len();
        let first = lower[after..].chars().next();
        if matches!(
            first,
            Some('>') | Some(' ') | Some('\t') | Some('\n') | Some('\r') | Some('/')
        ) {
            let gt = lower[after..].find('>')? + after;
            let end = lower[gt + 1..].find(&close)? + gt + 1;
            return Some(&xml[gt + 1..end]);
        }
        from = after;
    }
    None
}

fn tag_text(xml: &str, tag: &str) -> Option<String> {
    let block = find_tag_block(xml, tag)?;
    let text = strip_tags(block);
    if text.is_empty() { None } else { Some(text) }
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn attr_matches(attrs: &str, attr: &str, value: &str) -> bool {
    let low = attrs.to_ascii_lowercase();
    let attr_l = attr.to_ascii_lowercase();
    let value_l = value.to_ascii_lowercase();
    let bytes = low.as_bytes();
    let value_bytes = value_l.as_bytes();
    let mut from = 0usize;
    while let Some(pos) = low[from..].find(&attr_l) {
        let start = from + pos;
        let after = start + attr_l.len();
        let before_ok = start == 0 || !is_word_byte(bytes[start - 1]);
        if before_ok {
            let mut i = after;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'=' {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                    let quote = bytes[i];
                    i += 1;
                    let end = i + value_bytes.len();
                    if end < bytes.len() && &bytes[i..end] == value_bytes && bytes[end] == quote {
                        return true;
                    }
                }
            }
        }
        from = after;
    }
    false
}

fn tag_block_with_attr<'a>(xml: &'a str, tag: &str, attr: &str, value: &str) -> Option<&'a str> {
    let lower = xml.to_ascii_lowercase();
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut from = 0usize;
    while let Some(pos) = lower[from..].find(&open) {
        let start = from + pos;
        let after = start + open.len();
        let first = lower[after..].chars().next();
        if matches!(
            first,
            Some('>') | Some(' ') | Some('\t') | Some('\n') | Some('\r') | Some('/')
        ) {
            let gt = after + lower[after..].find('>')?;
            if attr_matches(&xml[start..gt], attr, value)
                && let Some(end_rel) = lower[gt + 1..].find(&close)
            {
                return Some(&xml[gt + 1..gt + 1 + end_rel]);
            }
        }
        from = after;
    }
    None
}

fn tag_text_with_attr(xml: &str, tag: &str, attr: &str, value: &str) -> Option<String> {
    let block = tag_block_with_attr(xml, tag, attr, value)?;
    let text = strip_tags(block);
    if text.is_empty() { None } else { Some(text) }
}

fn strip_people_blocks(xml: &str) -> String {
    let lower = xml.to_ascii_lowercase();
    let mut out = String::new();
    let mut last = 0usize;
    loop {
        let mut best: Option<(usize, &str)> = None;
        for tag in ["actor", "director"] {
            let needle = format!("<{tag}");
            let mut from = last;
            while let Some(pos) = lower[from..].find(&needle) {
                let start = from + pos;
                let after = start + needle.len();
                let boundary = lower[after..].chars().next();
                if matches!(
                    boundary,
                    Some('>') | Some(' ') | Some('\t') | Some('\n') | Some('\r') | Some('/')
                ) {
                    if best.is_none_or(|(b, _)| start < b) {
                        best = Some((start, tag));
                    }
                    break;
                }
                from = after;
            }
        }
        let Some((start, tag)) = best else {
            out.push_str(&xml[last..]);
            break;
        };
        out.push_str(&xml[last..start]);
        let Some(gt) = lower[start..].find('>').map(|x| start + x) else {
            out.push_str(&xml[last..]);
            break;
        };
        let close = format!("</{tag}>");
        let Some(end) = lower[gt + 1..].find(&close).map(|x| gt + 1 + x) else {
            out.push_str(&xml[last..]);
            break;
        };
        last = end + close.len();
    }
    out
}

fn tag_all(xml: &str, tag: &str) -> Vec<String> {
    let mut out = Vec::new();
    let lower = xml.to_ascii_lowercase();
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut from = 0usize;
    while let Some(pos) = lower[from..].find(&open) {
        let start = from + pos;
        let after = start + open.len();
        let boundary = lower[after..].chars().next();
        if !matches!(
            boundary,
            Some('>') | Some(' ') | Some('\t') | Some('\n') | Some('\r') | Some('/')
        ) {
            from = after;
            continue;
        }
        let Some(gt_rel) = lower[after..].find('>') else {
            break;
        };
        let gt = after + gt_rel;
        let Some(end_rel) = lower[gt + 1..].find(&close) else {
            break;
        };
        let end = gt + 1 + end_rel;
        let text = strip_tags(&xml[gt + 1..end]);
        if !text.is_empty() && !out.contains(&text) {
            out.push(text);
        }
        from = end + close.len();
    }
    out
}

fn unique_id(xml: &str, kind: &str) -> Option<String> {
    if let Some(v) = tag_text_with_attr(xml, "uniqueid", "type", kind) {
        return Some(v);
    }
    tag_text(xml, &format!("{kind}id"))
}

fn js_float(raw: &str) -> Option<f64> {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
        .collect();
    let bytes = cleaned.as_bytes();
    let mut i = 0usize;
    if i < bytes.len() && bytes[i] == b'-' {
        i += 1;
    }
    let start_digits = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let mut has_digits = i > start_digits;
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        let frac_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        has_digits = has_digits || i > frac_start;
    }
    if !has_digits {
        return None;
    }
    let s = &cleaned[..i];
    let v = s.parse::<f64>().ok()?;
    (v.is_finite()).then_some(v)
}

fn to_number(s: Option<String>) -> Option<i64> {
    s.as_deref().and_then(js_float).map(|v| v.trunc() as i64)
}

fn to_score(s: Option<String>) -> Option<f64> {
    s.as_deref().and_then(js_float).filter(|v| v.is_finite())
}

fn pick_score(xml: &str) -> Option<f64> {
    for name in ["imdb", "themoviedb", "tmdb"] {
        if let Some(block) = tag_block_with_attr(xml, "rating", "name", name) {
            let v = tag_text(block, "value").or_else(|| tag_text(block, "rating"));
            if let Some(n) = to_score(v) {
                return Some(n);
            }
        }
    }
    to_score(tag_text(xml, "rating"))
}

fn pick_art(xml: &str) -> (Option<String>, Option<String>, Option<String>) {
    let poster = tag_text_with_attr(xml, "thumb", "aspect", "poster")
        .or_else(|| tag_text_with_attr(xml, "thumb", "type", "poster"));
    let fanart = tag_text(xml, "fanart");
    let thumb = if poster.is_some() {
        None
    } else {
        let stripped = strip_people_blocks(xml);
        tag_text(&stripped, "thumb")
    };
    (poster, fanart, thumb)
}

fn parse_actor_names(xml: &str) -> Vec<String> {
    let mut out = Vec::new();
    let lower = xml.to_ascii_lowercase();
    let mut from = 0usize;
    while let Some(pos) = lower[from..].find("<actor") {
        let start = from + pos;
        let after = start + 6;
        let boundary = lower[after..].chars().next();
        if !matches!(
            boundary,
            Some('>') | Some(' ') | Some('\t') | Some('\n') | Some('\r')
        ) {
            from = after;
            continue;
        }
        let Some(gt_rel) = lower[after..].find('>') else {
            break;
        };
        let gt = after + gt_rel + 1;
        let Some(end_rel) = lower[gt..].find("</actor>") else {
            break;
        };
        let end = gt + end_rel;
        if let Some(name) = tag_text(&xml[gt..end], "name")
            && !out.contains(&name)
        {
            out.push(name);
        }
        from = end + 8;
    }
    out
}

fn parse_actor_thumbs(xml: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let lower = xml.to_ascii_lowercase();
    let mut from = 0usize;
    while let Some(pos) = lower[from..].find("<actor") {
        let start = from + pos;
        let after = start + 6;
        let boundary = lower[after..].chars().next();
        if !matches!(
            boundary,
            Some('>') | Some(' ') | Some('\t') | Some('\n') | Some('\r')
        ) {
            from = after;
            continue;
        }
        let Some(gt_rel) = lower[after..].find('>') else {
            break;
        };
        let gt = after + gt_rel + 1;
        let Some(end_rel) = lower[gt..].find("</actor>") else {
            break;
        };
        let end = gt + end_rel;
        let inner = &xml[gt..end];
        if let (Some(name), Some(thumb)) = (
            tag_text(inner, "name"),
            tag_text(inner, "thumb").or_else(|| tag_text(inner, "photo")),
        ) && (thumb.to_ascii_lowercase().starts_with("http://")
            || thumb.to_ascii_lowercase().starts_with("https://"))
            && !out.iter().any(|(n, _)| n == &name)
        {
            out.push((name, thumb));
        }
        from = end + 8;
    }
    out
}

pub(crate) fn parse_nfo(xml: &str) -> Option<NfoMeta> {
    if xml.trim().is_empty() {
        return None;
    }
    let title = tag_text(xml, "title");
    let original_title = tag_text(xml, "originaltitle").or_else(|| tag_text(xml, "original_title"));
    let year = to_number(tag_text(xml, "year"));
    let imdb_id = unique_id(xml, "imdb");
    let douban_id = unique_id(xml, "douban");
    let tmdb_id = to_number(unique_id(xml, "tmdb"));
    let truthy_str = |v: &Option<String>| v.as_ref().is_some_and(|s| !s.is_empty());
    let truthy_num = |v: Option<i64>| v.is_some_and(|n| n != 0);
    if !truthy_str(&title)
        && !truthy_num(year)
        && !truthy_str(&imdb_id)
        && !truthy_num(tmdb_id)
        && !truthy_str(&douban_id)
    {
        return None;
    }
    let (poster, fanart, thumb) = pick_art(xml);
    let mut regions = tag_all(xml, "country");
    regions.extend(tag_all(xml, "region"));
    Some(NfoMeta {
        title,
        original_title,
        year,
        score: pick_score(xml),
        overview: tag_text(xml, "plot")
            .or_else(|| tag_text(xml, "outline"))
            .or_else(|| tag_text(xml, "overview")),
        runtime: to_number(tag_text(xml, "runtime")),
        release_date: tag_text(xml, "premiered")
            .or_else(|| tag_text(xml, "releasedate"))
            .or_else(|| tag_text(xml, "release_date")),
        studio: tag_text(xml, "studio"),
        genres: tag_all(xml, "genre"),
        regions,
        actors: parse_actor_names(xml),
        actor_thumbs: parse_actor_thumbs(xml),
        directors: tag_all(xml, "director"),
        poster,
        fanart,
        thumb,
        imdb_id,
        douban_id,
        tmdb_id,
    })
}

pub(crate) fn nfo_json_list(items: &[String]) -> Option<String> {
    if items.is_empty() {
        None
    } else {
        Some(Value::Array(items.iter().map(|s| json!(s)).collect()).to_string())
    }
}

fn is_http_url(s: &str) -> bool {
    let low = s.to_ascii_lowercase();
    low.starts_with("http://") || low.starts_with("https://")
}

fn resolve_art_ref(value: &str, nfo_dir: &Path) -> Option<String> {
    let text = value.trim();
    if text.is_empty() {
        return None;
    }
    if is_http_url(text) {
        return Some(text.to_string());
    }
    let stripped = text.trim_start_matches(['/', '\\']);
    let abs = if stripped.is_empty() {
        nfo_dir.to_path_buf()
    } else {
        nfo_dir.join(stripped)
    };
    Some(abs.to_string_lossy().to_string())
}

fn usable_art(value: &str, nfo_dir: &Path) -> Option<String> {
    let resolved = resolve_art_ref(value, nfo_dir)?;
    if is_http_url(&resolved) || Path::new(&resolved).is_file() {
        Some(resolved)
    } else {
        None
    }
}

fn list_dir_files(dir: &Path) -> std::collections::HashMap<String, String> {
    let mut files = std::collections::HashMap::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for ent in rd.flatten() {
            if ent.file_type().map(|t| t.is_file()).unwrap_or(false) {
                let name = ent.file_name().to_string_lossy().to_string();
                files.insert(name.to_ascii_lowercase(), name);
            }
        }
    }
    files
}

fn find_named_image(dir: &Path, names: &[String]) -> Option<String> {
    let files = list_dir_files(dir);
    if files.is_empty() {
        return None;
    }
    for name in names {
        for ext in [".jpg", ".jpeg", ".png", ".webp"] {
            let key = format!("{name}{ext}").to_ascii_lowercase();
            if let Some(actual) = files.get(&key) {
                return Some(dir.join(actual).to_string_lossy().to_string());
            }
        }
    }
    None
}

fn stem_of(abs: &str) -> String {
    let base = Path::new(abs)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    match base.rfind('.') {
        Some(i) if i > 0 => base[..i].to_string(),
        _ => base,
    }
}

pub(crate) fn find_local_poster(abs: &str) -> Option<String> {
    let p = Path::new(abs);
    let dir = p.parent()?;
    let stem = stem_of(abs);
    let names = [
        format!("{stem}-poster"),
        format!("{stem}.poster"),
        format!("{stem}-post"),
        format!("{stem}.post"),
        format!("{stem}-cover"),
        format!("{stem}-folder"),
        format!("{stem}-thumb"),
        "poster".to_string(),
        "folder".to_string(),
        "cover".to_string(),
        "thumb".to_string(),
        stem,
    ];
    find_named_image(dir, &names)
}

pub(crate) fn find_local_fanart(abs: &str) -> Option<String> {
    let p = Path::new(abs);
    let dir = p.parent()?;
    let stem = stem_of(abs);
    let names = [
        format!("{stem}-fanart"),
        format!("{stem}.fanart"),
        format!("{stem}-backdrop"),
        format!("{stem}-landscape"),
        format!("{stem}-background"),
        format!("{stem}-thumb"),
        "fanart".to_string(),
        "background".to_string(),
        "backdrop".to_string(),
        "landscape".to_string(),
    ];
    find_named_image(dir, &names)
}
pub(crate) struct NfoIngest {
    pub meta: NfoMeta,
    pub mtime_sec: i64,
    pub source_nfo: bool,
}

/// 读取视频旁路 NFO 与本地海报/剧照；有 NFO 元数据或本地图时返回 Some。
fn read_nfo_text(p: &Path) -> Option<String> {
    let bytes = std::fs::read(p).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}
pub(crate) fn ingest_nfo_file(abs: &str) -> Option<NfoIngest> {
    let found = find_nfo_file(abs);
    let mut mtime = 0i64;
    let mut has_nfo = false;
    let mut read_ok = false;
    let mut parsed: Option<NfoMeta> = None;
    let mut nfo_dir: Option<std::path::PathBuf> = None;
    if let Some(nfo) = found {
        let p = Path::new(&nfo);
        nfo_dir = p.parent().map(|d| d.to_path_buf());
        if let Some(raw) = read_nfo_text(p) {
            read_ok = true;
            mtime = std::fs::metadata(p)
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            if let Some(meta) = parse_nfo(&raw) {
                parsed = Some(meta);
                has_nfo = true;
            }
        }
    }
    let mut meta = parsed.unwrap_or_default();
    let dir = nfo_dir.unwrap_or_else(|| {
        Path::new(abs)
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf()
    });
    meta.poster = meta
        .poster
        .as_deref()
        .and_then(|v| usable_art(v, &dir))
        .or_else(|| find_local_poster(abs));
    meta.fanart = meta
        .fanart
        .as_deref()
        .and_then(|v| usable_art(v, &dir))
        .or_else(|| find_local_fanart(abs));
    meta.thumb = meta
        .thumb
        .as_deref()
        .and_then(|v| usable_art(v, &dir))
        .or_else(|| meta.poster.clone());
    if !read_ok && meta.poster.is_none() && meta.fanart.is_none() && meta.thumb.is_none() {
        return None;
    }
    Some(NfoIngest {
        meta,
        mtime_sec: mtime,
        source_nfo: has_nfo,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_basic_fields_and_entities() {
        let xml = r#"<movie>
          <title><![CDATA[ 测试 &amp; 片  ]]></title>
          <originaltitle>Original</originaltitle>
          <year>2024</year>
          <rating>7.5</rating>
          <plot>Line1 &lt;b&gt;x&lt;/b&gt;</plot>
          <runtime>95</runtime>
          <premiered>2024-01-02</premiered>
          <studio>Studio A</studio>
          <genre>动作</genre><genre> 剧情 </genre><genre>动作</genre>
          <country>日本</country><region>东京</region>
          <director>Dir One</director>
          <actor><name>Actor A</name><thumb>http://x/a.jpg</thumb></actor>
          <actor><name>Actor B</name></actor>
          <uniqueid type="imdb">tt1234567</uniqueid>
          <uniqueid type="tmdb">880</uniqueid>
          <doubanid>12345</doubanid>
          <poster>http://x/poster.jpg</poster>
        </movie>"#;
        let m = parse_nfo(xml).unwrap();
        assert_eq!(m.title.as_deref(), Some("测试 &amp; 片"));
        assert_eq!(m.original_title.as_deref(), Some("Original"));
        assert_eq!(m.year, Some(2024));
        assert_eq!(m.score, Some(7.5));
        assert_eq!(m.overview.as_deref(), Some("Line1 x"));
        assert_eq!(m.runtime, Some(95));
        assert_eq!(m.release_date.as_deref(), Some("2024-01-02"));
        assert_eq!(m.studio.as_deref(), Some("Studio A"));
        assert_eq!(m.genres, vec!["动作", "剧情"]);
        assert_eq!(m.regions, vec!["日本", "东京"]);
        assert_eq!(m.actors, vec!["Actor A", "Actor B"]);
        assert_eq!(
            m.actor_thumbs,
            vec![("Actor A".to_string(), "http://x/a.jpg".to_string())]
        );
        assert_eq!(m.directors, vec!["Dir One"]);
        assert_eq!(m.imdb_id.as_deref(), Some("tt1234567"));
        assert_eq!(m.douban_id.as_deref(), Some("12345"));
        assert_eq!(m.tmdb_id, Some(880));
        assert_eq!(m.poster, None);
        assert_eq!(m.thumb, None);
        assert_eq!(
            nfo_json_list(&m.actors).as_deref(),
            Some(r#"["Actor A","Actor B"]"#)
        );
        assert_eq!(
            decode_entities("A&#65;&#x42;&nbsp;C&amp;D&unknown;"),
            "AAB C&D&unknown;"
        );
        assert_eq!(decode_entities("&APOS;&quot;"), "'\"");
    }

    #[test]
    fn parse_none_and_art_aspects() {
        assert!(parse_nfo("").is_none());
        assert!(parse_nfo("<movie><plot>x</plot></movie>").is_none());
        assert!(parse_nfo("<movie><year>0</year><tmdbid>0</tmdbid></movie>").is_none());
        let zero_year =
            parse_nfo("<movie><title>T</title><year>0</year><tmdbid>0</tmdbid></movie>").unwrap();
        assert_eq!(zero_year.year, Some(0));
        assert_eq!(zero_year.tmdb_id, Some(0));
        let xml = "<movie><title>T</title><thumb aspect=\"poster\">p.jpg</thumb><fanart>f.jpg</fanart><thumb aspect=\"fanart\">ignored.jpg</thumb></movie>";
        let m = parse_nfo(xml).unwrap();
        assert_eq!(m.poster.as_deref(), Some("p.jpg"));
        assert_eq!(m.fanart.as_deref(), Some("f.jpg"));
        assert_eq!(m.thumb, None);
        let typed =
            parse_nfo("<movie><title>T</title><thumb type = 'poster'>tp.jpg</thumb></movie>")
                .unwrap();
        assert_eq!(typed.poster.as_deref(), Some("tp.jpg"));
        assert_eq!(typed.thumb, None);
        let people_only = parse_nfo(
            "<movie><title>T</title><actor><name>A</name><thumb>http://x/a.jpg</thumb></actor><director><thumb>http://x/d.jpg</thumb></director></movie>",
        )
        .unwrap();
        assert_eq!(people_only.poster, None);
        assert_eq!(people_only.thumb, None);
        let plain = parse_nfo(
            "<movie><title>T</title><actor><name>A</name><thumb>http://x/a.jpg</thumb></actor><thumb>movie.jpg</thumb></movie>",
        )
        .unwrap();
        assert_eq!(plain.thumb.as_deref(), Some("movie.jpg"));
        let unclosed_actor =
            parse_nfo("<movie><title>T</title><actor><name>A</name><thumb>a.jpg</thumb></movie>")
                .unwrap();
        assert_eq!(unclosed_actor.thumb.as_deref(), Some("a.jpg"));
    }

    #[test]
    fn parse_score_and_loose_numbers() {
        let xml = r#"<movie>
          <title>T</title>
          <year>2024-01-01</year>
          <runtime>95 min</runtime>
          <ratings>
            <rating name="imdb"><value>8.6/10</value></rating>
            <rating name="tmdb"><value>7.1</value></rating>
          </ratings>
        </movie>"#;
        let m = parse_nfo(xml).unwrap();
        assert_eq!(m.year, Some(2024));
        assert_eq!(m.runtime, Some(95));
        assert_eq!(m.score, Some(8.61));
        let fallback = parse_nfo(
            "<movie><title>T</title><ratings><rating name='tmdb'><value>7.2</value></rating></ratings><rating>6.5</rating></movie>",
        )
        .unwrap();
        assert_eq!(fallback.score, Some(7.2));
        let flat = parse_nfo("<movie><title>T</title><rating>6.5</rating></movie>").unwrap();
        assert_eq!(flat.score, Some(6.5));
    }

    #[test]
    fn local_art_fallback_and_remote_keep() {
        let dir = std::env::temp_dir().join(format!("colanas_nfo_art_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let video = dir.join("movie.mkv");
        let nfo = dir.join("movie.nfo");
        std::fs::write(&video, b"x").unwrap();
        std::fs::write(dir.join("movie-poster.jpg"), b"p").unwrap();
        std::fs::write(dir.join("movie-fanart.png"), b"f").unwrap();
        std::fs::write(
            &nfo,
            "<movie><title>T</title><poster>missing.jpg</poster></movie>",
        )
        .unwrap();
        let ing = ingest_nfo_file(&video.to_string_lossy()).unwrap();
        assert!(ing.source_nfo);
        let m = ing.meta;
        assert_eq!(
            m.poster.as_deref(),
            Some(dir.join("movie-poster.jpg").to_string_lossy().as_ref())
        );
        assert_eq!(
            m.fanart.as_deref(),
            Some(dir.join("movie-fanart.png").to_string_lossy().as_ref())
        );
        assert_eq!(m.thumb, m.poster);
        std::fs::write(
            &nfo,
            "<movie><title>T</title><poster>https://x/p.jpg</poster></movie>",
        )
        .unwrap();
        let ing2 = ingest_nfo_file(&video.to_string_lossy()).unwrap();
        assert!(ing2.source_nfo);
        let m2 = ing2.meta;
        assert_eq!(
            m2.poster.as_deref(),
            Some(dir.join("movie-poster.jpg").to_string_lossy().as_ref())
        );
        assert_eq!(m2.thumb, m2.poster);
        let _ = std::fs::remove_file(&nfo);
        let ing3 = ingest_nfo_file(&video.to_string_lossy()).unwrap();
        assert!(!ing3.source_nfo);
        assert_eq!(
            ing3.meta.poster.as_deref(),
            Some(dir.join("movie-poster.jpg").to_string_lossy().as_ref())
        );
        assert_eq!(ing3.meta.thumb, ing3.meta.poster);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_art_leading_slash_cases() {
        let dir = std::env::temp_dir().join(format!("colanas_nfo_artrel_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("p.jpg"), b"p").unwrap();
        let resolved = resolve_art_ref("/p.jpg", &dir).unwrap();
        assert_eq!(Path::new(&resolved), dir.join("p.jpg"));
        let resolved_bs = resolve_art_ref("\\\\p.jpg", &dir).unwrap();
        assert_eq!(Path::new(&resolved_bs), dir.join("p.jpg"));
        assert!(usable_art("/p.jpg", &dir).is_some());
        assert!(usable_art("/missing.jpg", &dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_nfo_text_lossy_cases() {
        let dir = std::env::temp_dir().join(format!("colanas_nfo_lossy_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("movie.nfo");
        let mut bytes = vec![0xb2, 0xe2, 0xca, 0xd4];
        bytes.extend_from_slice(b"<movie><title>Okay</title><year>2024</year></movie>");
        std::fs::write(&p, &bytes).unwrap();
        let text = read_nfo_text(&p).unwrap();
        assert!(text.contains("<title>Okay</title>"));
        let meta = parse_nfo(&text).unwrap();
        assert_eq!(meta.title.as_deref(), Some("Okay"));
        assert_eq!(meta.year, Some(2024));
        assert_eq!(read_nfo_text(&dir.join("missing.nfo")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_nfo_without_art_returns_ingest() {
        let dir = std::env::temp_dir().join(format!("colanas_nfo_bad_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let video = dir.join("clip.mkv");
        std::fs::write(&video, b"x").unwrap();
        assert!(ingest_nfo_file(&video.to_string_lossy()).is_none());
        std::fs::write(dir.join("clip.nfo"), "<movie></movie>").unwrap();
        let ing = ingest_nfo_file(&video.to_string_lossy()).unwrap();
        assert!(!ing.source_nfo);
        assert!(ing.mtime_sec > 0);
        assert!(ing.meta.title.is_none());
        assert!(ing.meta.poster.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

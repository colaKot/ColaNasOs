//! 影视域公共纯函数（迁移自 `src/modules/video/util.ts` 的展示 / 列表工具部分）。
//!
//! P3-T3a 先落地合集 / 智能合集 / 筛选 / 搜索共用部分：`MediaRow` → `toItem`、片名兜底、
//! JSON 数组列解析与 LIKE / FTS 辅助；分页游标与其余辅助留给后续分片按需补。

use base64::Engine as _;
use base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};
use colanas_core::json_util::js_string;
use rusqlite::Row;
use rusqlite::types::ValueRef;
use serde_json::{Map, Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// `crypto.randomBytes(9).toString('base64url')`（12 字符无填充）
pub fn new_id() -> String {
    let a = uuid::Uuid::new_v4();
    URL_SAFE_NO_PAD.encode(&a.as_bytes()[..9])
}

fn fmt_js_num(f: f64) -> String {
    if f.is_finite() && f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 {
        format!("{}", f as i64)
    } else {
        format!("{f}")
    }
}

pub fn opt_str(row: &Row<'_>, name: &str) -> rusqlite::Result<Option<String>> {
    match row.get_ref(name)? {
        ValueRef::Null => Ok(None),
        ValueRef::Integer(i) => Ok(Some(i.to_string())),
        ValueRef::Real(f) => Ok(Some(fmt_js_num(f))),
        ValueRef::Text(t) => Ok(Some(String::from_utf8_lossy(t).to_string())),
        ValueRef::Blob(_) => Ok(None),
    }
}

pub fn opt_i64(row: &Row<'_>, name: &str) -> rusqlite::Result<Option<i64>> {
    match row.get_ref(name)? {
        ValueRef::Null => Ok(None),
        ValueRef::Integer(i) => Ok(Some(i)),
        ValueRef::Real(f) => Ok(Some(f as i64)),
        ValueRef::Text(t) => {
            let s = String::from_utf8_lossy(t);
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(Some(0))
            } else if let Ok(i) = trimmed.parse::<i64>() {
                Ok(Some(i))
            } else {
                Ok(trimmed
                    .parse::<f64>()
                    .ok()
                    .filter(|f| f.is_finite())
                    .map(|f| f as i64))
            }
        }
        ValueRef::Blob(_) => Ok(None),
    }
}

/// 与 `opt_i64` 相同，但列不存在时返回 None（对齐 JS 读不到属性 → undefined）
pub fn opt_i64_maybe(row: &Row<'_>, name: &str) -> rusqlite::Result<Option<i64>> {
    match row.get_ref(name) {
        Err(rusqlite::Error::InvalidColumnName(_)) => Ok(None),
        Err(e) => Err(e),
        Ok(_) => opt_i64(row, name),
    }
}

pub fn opt_f64(row: &Row<'_>, name: &str) -> rusqlite::Result<Option<f64>> {
    match row.get_ref(name)? {
        ValueRef::Null => Ok(None),
        ValueRef::Integer(i) => Ok(Some(i as f64)),
        ValueRef::Real(f) => Ok(Some(f)),
        ValueRef::Text(t) => {
            let s = String::from_utf8_lossy(t);
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(Some(0.0))
            } else {
                Ok(trimmed.parse::<f64>().ok().filter(|f| f.is_finite()))
            }
        }
        ValueRef::Blob(_) => Ok(None),
    }
}

fn is_cjk(c: char) -> bool {
    ('\u{3400}'..='\u{9fff}').contains(&c)
}

/// `src/modules/video/util.ts#zhFromFileTitle`
pub fn zh_from_file_title(raw: &str) -> String {
    let s = raw;
    if !s.chars().any(is_cjk) {
        return String::new();
    }
    let chars: Vec<char> = s.chars().collect();
    for start in 0..chars.len() {
        if chars[start] != '[' && chars[start] != '【' {
            continue;
        }
        let mut end = start + 1;
        while end < chars.len() && chars[end] != ']' && chars[end] != '】' {
            end += 1;
        }
        if end >= chars.len() {
            continue;
        }
        let inner: String = chars[start + 1..end].iter().collect();
        if inner.chars().any(is_cjk) {
            let t = inner.trim();
            if t.chars().count() >= 2 {
                return t.to_string();
            }
        }
    }

    let mut best = String::new();
    let mut best_len = 0usize;
    let mut i = 0usize;
    while i < chars.len() {
        if !is_cjk(chars[i]) {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < chars.len() {
            let c = chars[i];
            if is_cjk(c)
                || c.is_ascii_alphanumeric()
                || matches!(c, '·' | '：' | ':' | '，' | ',' | '、')
                || c.is_whitespace()
            {
                i += 1;
            } else {
                break;
            }
        }
        let raw_seg: String = chars[start..i].iter().collect();
        let trimmed = raw_seg.trim_end_matches(|c: char| {
            c.is_whitespace() || matches!(c, '.' | ',' | '·' | ':' | '：' | '，' | '、')
        });
        let t = trimmed.trim();
        let len = t.chars().count();
        let utf16_len = t.encode_utf16().count();
        if (2..=40).contains(&len) && utf16_len > best_len {
            best = t.to_string();
            best_len = utf16_len;
        }
    }
    best
}

#[derive(Debug, Clone, Default)]
pub struct MediaRow {
    pub id: String,
    pub library_id: String,
    pub rel_path: String,
    pub title: String,
    pub duration: Option<i64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub container: String,
    pub has_subtitle: i64,
    pub size: i64,
    pub mtime: i64,
    pub series: Option<String>,
    pub season: Option<i64>,
    pub episode: Option<i64>,
    pub media_type: Option<String>,
    pub taken_at: Option<i64>,
    pub code: Option<String>,
    pub uncensored: i64,
    pub chinese_sub: i64,
    pub is_4k: i64,
    pub hdr10: i64,
    pub hdr10plus: i64,
    pub hlg: i64,
    pub dolby_vision: i64,
    pub dolby_atmos: i64,
    pub nfo_name: Option<String>,
    pub nfo_original_name: Option<String>,
    pub nfo_year: Option<i64>,
    pub nfo_score: Option<f64>,
    pub nfo_overview: Option<String>,
    pub nfo_runtime: Option<i64>,
    pub nfo_release_date: Option<String>,
    pub nfo_studio: Option<String>,
    pub nfo_genres: Option<String>,
    pub nfo_regions: Option<String>,
    pub nfo_actors: Option<String>,
    pub nfo_directors: Option<String>,
    pub nfo_poster: Option<String>,
    pub nfo_thumb: Option<String>,
    pub nfo_imdb_id: Option<String>,
    pub nfo_douban_id: Option<String>,
    pub nfo_tmdb_id: Option<i64>,
    pub nfo_source: Option<String>,
    pub watched: Option<i64>,
    pub cover_width: Option<i64>,
    pub cover_height: Option<i64>,
}

impl MediaRow {
    /// 从 `select v.*, ... as watched` 的结果行读取（列名与 baseline schema 一致）
    pub fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(MediaRow {
            id: opt_str(row, "id")?.unwrap_or_default(),
            library_id: opt_str(row, "library_id")?.unwrap_or_default(),
            rel_path: opt_str(row, "rel_path")?.unwrap_or_default(),
            title: opt_str(row, "title")?.unwrap_or_default(),
            duration: opt_i64(row, "duration")?,
            width: opt_i64(row, "width")?,
            height: opt_i64(row, "height")?,
            video_codec: opt_str(row, "video_codec")?,
            audio_codec: opt_str(row, "audio_codec")?,
            container: opt_str(row, "container")?.unwrap_or_default(),
            has_subtitle: opt_i64(row, "has_subtitle")?.unwrap_or(0),
            size: opt_i64(row, "size")?.unwrap_or(0),
            mtime: opt_i64(row, "mtime")?.unwrap_or(0),
            series: opt_str(row, "series")?,
            season: opt_i64(row, "season")?,
            episode: opt_i64(row, "episode")?,
            media_type: opt_str(row, "media_type")?,
            taken_at: opt_i64_maybe(row, "taken_at")?,
            code: opt_str(row, "code")?,
            uncensored: opt_i64(row, "uncensored")?.unwrap_or(0),
            chinese_sub: opt_i64(row, "chinese_sub")?.unwrap_or(0),
            is_4k: opt_i64(row, "is_4k")?.unwrap_or(0),
            hdr10: opt_i64(row, "hdr10")?.unwrap_or(0),
            hdr10plus: opt_i64(row, "hdr10plus")?.unwrap_or(0),
            hlg: opt_i64(row, "hlg")?.unwrap_or(0),
            dolby_vision: opt_i64(row, "dolby_vision")?.unwrap_or(0),
            dolby_atmos: opt_i64(row, "dolby_atmos")?.unwrap_or(0),
            nfo_name: opt_str(row, "nfo_name")?,
            nfo_original_name: opt_str(row, "nfo_original_name")?,
            nfo_year: opt_i64(row, "nfo_year")?,
            nfo_score: opt_f64(row, "nfo_score")?,
            nfo_overview: opt_str(row, "nfo_overview")?,
            nfo_runtime: opt_i64(row, "nfo_runtime")?,
            nfo_release_date: opt_str(row, "nfo_release_date")?,
            nfo_studio: opt_str(row, "nfo_studio")?,
            nfo_genres: opt_str(row, "nfo_genres")?,
            nfo_regions: opt_str(row, "nfo_regions")?,
            nfo_actors: opt_str(row, "nfo_actors")?,
            nfo_directors: opt_str(row, "nfo_directors")?,
            nfo_poster: opt_str(row, "nfo_poster")?,
            nfo_thumb: opt_str(row, "nfo_thumb")?,
            nfo_imdb_id: opt_str(row, "nfo_imdb_id")?,
            nfo_douban_id: opt_str(row, "nfo_douban_id")?,
            nfo_tmdb_id: opt_i64(row, "nfo_tmdb_id")?,
            nfo_source: opt_str(row, "nfo_source")?,
            watched: opt_i64_maybe(row, "watched")?,
            cover_width: None,
            cover_height: None,
        })
    }
}

pub fn display_title_of(r: &MediaRow) -> String {
    let nfo = r.nfo_name.as_deref().unwrap_or("").trim();
    if !nfo.is_empty() {
        return nfo.to_string();
    }
    let file = r.title.trim();
    let zh = zh_from_file_title(file);
    if !zh.is_empty() { zh } else { file.to_string() }
}

/// `util.ts#jsonList`：JSON 数组解析；**解析成功但非数组 → 空数组**；解析失败按分隔符拆。
pub fn json_list(raw: Option<&str>) -> Vec<String> {
    let text = raw.unwrap_or("").trim();
    if text.is_empty() {
        return Vec::new();
    }
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Array(arr)) => arr
            .iter()
            .map(|v| js_string(Some(v)).trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        Ok(_) => Vec::new(),
        Err(_) => text
            .split([',', '，', '|'])
            .map(|v| v.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
    }
}

/// `routes/facets.ts#parseGenreList`：JSON 数组优先；**解析失败或非数组都回落到分隔符拆分**。
pub fn facet_parse_genre_list(raw: Option<&str>) -> Vec<String> {
    let text = raw.unwrap_or("").trim();
    if text.is_empty() {
        return Vec::new();
    }
    if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(text) {
        return arr
            .iter()
            .map(|v| js_string(Some(v)).trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
    }
    text.split([',', '，', '|'])
        .map(|v| v.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// `util.ts#toItem`
pub fn to_item(r: &MediaRow) -> Value {
    let media_type = match r.media_type.as_deref() {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => "video".to_string(),
    };
    let has_art = !r.nfo_poster.as_deref().unwrap_or("").trim().is_empty()
        || !r.nfo_thumb.as_deref().unwrap_or("").trim().is_empty();
    let year = r.nfo_year.filter(|v| *v > 0);
    let runtime = r.nfo_runtime.filter(|v| *v > 0);
    let score: Value = match r.nfo_score {
        Some(v) => serde_json::Number::from_f64(v)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        None => Value::Null,
    };
    let mut m = Map::new();
    m.insert("id".into(), json!(r.id));
    m.insert("libraryId".into(), json!(r.library_id));
    m.insert("mediaType".into(), json!(media_type));
    m.insert("path".into(), json!(r.rel_path));
    m.insert("title".into(), json!(display_title_of(r)));
    m.insert("fileTitle".into(), json!(r.title));
    m.insert("durationMs".into(), json!(r.duration));
    m.insert("width".into(), json!(r.width));
    m.insert("height".into(), json!(r.height));
    m.insert("videoCodec".into(), json!(r.video_codec));
    m.insert("audioCodec".into(), json!(r.audio_codec));
    m.insert("container".into(), json!(r.container));
    m.insert("hasSubtitle".into(), json!(r.has_subtitle == 1));
    m.insert("size".into(), json!(r.size));
    m.insert("series".into(), json!(r.series));
    m.insert("season".into(), json!(r.season));
    m.insert("episode".into(), json!(r.episode));
    m.insert("takenAt".into(), json!(r.taken_at));
    m.insert("code".into(), json!(r.code));
    m.insert("uncensored".into(), json!(r.uncensored == 1));
    m.insert("chineseSub".into(), json!(r.chinese_sub == 1));
    m.insert("favorite".into(), json!(false));
    m.insert("is4k".into(), json!(r.is_4k == 1));
    m.insert("hdr10".into(), json!(r.hdr10 == 1));
    m.insert("hdr10plus".into(), json!(r.hdr10plus == 1));
    m.insert("hlg".into(), json!(r.hlg == 1));
    m.insert("dolbyVision".into(), json!(r.dolby_vision == 1));
    m.insert("dolbyAtmos".into(), json!(r.dolby_atmos == 1));
    m.insert("originalName".into(), json!(r.nfo_original_name));
    m.insert("year".into(), json!(year));
    m.insert("score".into(), score);
    m.insert("overview".into(), json!(r.nfo_overview));
    m.insert("runtimeMin".into(), json!(runtime));
    m.insert("releaseDate".into(), json!(r.nfo_release_date));
    m.insert("studio".into(), json!(r.nfo_studio));
    m.insert("genres".into(), json!(json_list(r.nfo_genres.as_deref())));
    m.insert("regions".into(), json!(json_list(r.nfo_regions.as_deref())));
    m.insert("actors".into(), json!(json_list(r.nfo_actors.as_deref())));
    m.insert(
        "directors".into(),
        json!(json_list(r.nfo_directors.as_deref())),
    );
    m.insert("hasArt".into(), json!(has_art));
    m.insert("coverWidth".into(), json!(r.cover_width));
    m.insert("coverHeight".into(), json!(r.cover_height));
    m.insert("imdbId".into(), json!(r.nfo_imdb_id));
    m.insert("doubanId".into(), json!(r.nfo_douban_id));
    m.insert("tmdbId".into(), json!(r.nfo_tmdb_id));
    m.insert("nfoSource".into(), json!(r.nfo_source));
    m.insert("watched".into(), json!(r.watched == Some(1)));
    Value::Object(m)
}

#[derive(Debug, Clone, PartialEq)]
pub enum SortValue {
    Str(String),
    Num(f64),
}

impl SortValue {
    /// `Number(v) || 0`
    pub fn number_or_zero(&self) -> f64 {
        let n = match self {
            SortValue::Num(f) => *f,
            SortValue::Str(s) => {
                let t = s.trim();
                if t.is_empty() {
                    0.0
                } else {
                    t.parse::<f64>().unwrap_or(f64::NAN)
                }
            }
        };
        if n.is_finite() && n != 0.0 { n } else { 0.0 }
    }

    /// JS `String(v)`
    pub fn js_string(&self) -> String {
        match self {
            SortValue::Str(s) => s.clone(),
            SortValue::Num(f) => fmt_js_num(*f),
        }
    }
}

#[derive(Debug, Clone)]
pub struct SortCursor {
    pub value: SortValue,
    pub id: String,
    pub tiebreak: f64,
}

/// `util.ts#encodeSortCursor`：`{v, i, m?}` JSON → base64url
///
/// 注意：serde_json 的 Map 默认按 key 排序，会输出 `{"i":...,"v":...}`，与 TS
/// `JSON.stringify({ v, i, m? })` 的插入顺序不同，进而 base64url 字符串对不上；
/// 因此这里手工按 `v` → `i` → `m?` 顺序拼 JSON 文本。
pub fn encode_sort_cursor(value: &Value, id: &str, tiebreak: Option<f64>) -> String {
    let v_json = serde_json::to_string(value).unwrap_or_else(|_| "null".to_string());
    let i_json = serde_json::to_string(id).unwrap_or_else(|_| "\"\"".to_string());
    let text = match tiebreak.filter(|m| m.is_finite() && *m != 0.0) {
        Some(m) => {
            let m_json = if m.fract() == 0.0 && m.abs() < 9_007_199_254_740_992.0 {
                format!("{}", m as i64)
            } else {
                format!("{m}")
            };
            format!("{{\"v\":{v_json},\"i\":{i_json},\"m\":{m_json}}}")
        }
        None => format!("{{\"v\":{v_json},\"i\":{i_json}}}"),
    };
    URL_SAFE_NO_PAD.encode(text.as_bytes())
}

/// `util.ts#decodeSortCursor`
pub fn decode_sort_cursor(cursor: Option<&str>) -> Option<SortCursor> {
    let cursor = cursor?;
    if cursor.is_empty() {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(cursor)
        .or_else(|_| URL_SAFE.decode(cursor))
        .ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let parsed: Value = serde_json::from_str(&text).ok()?;
    let obj = parsed.as_object()?;
    let id = obj.get("i")?.as_str()?;
    if id.is_empty() {
        return None;
    }
    let tiebreak = match obj.get("m") {
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()).unwrap_or(0.0),
        _ => 0.0,
    };
    let value = match obj.get("v") {
        Some(Value::String(s)) => SortValue::Str(s.clone()),
        Some(Value::Number(n)) => SortValue::Num(n.as_f64().unwrap_or(0.0)),
        _ => SortValue::Str(String::new()),
    };
    Some(SortCursor {
        value,
        id: id.to_string(),
        tiebreak,
    })
}

/// SQLite 值 → JSON（用于列表的 sort_key 表达式列）
pub fn opt_json(row: &Row<'_>, name: &str) -> rusqlite::Result<Value> {
    match row.get_ref(name)? {
        ValueRef::Null => Ok(Value::Null),
        ValueRef::Integer(i) => Ok(json!(i)),
        ValueRef::Real(f) => Ok(serde_json::Number::from_f64(f)
            .map(Value::Number)
            .unwrap_or(Value::Null)),
        ValueRef::Text(t) => Ok(Value::String(String::from_utf8_lossy(t).to_string())),
        ValueRef::Blob(_) => Ok(Value::Null),
    }
}

fn decode_b64url(cursor: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD
        .decode(cursor)
        .or_else(|_| URL_SAFE.decode(cursor))
        .ok()
}

/// `util.ts#decodeCursor`（老标题游标 `{t,i}`）
pub fn decode_title_cursor(cursor: Option<&str>) -> Option<(String, String)> {
    let cursor = cursor?;
    if cursor.is_empty() {
        return None;
    }
    let bytes = decode_b64url(cursor)?;
    let text = String::from_utf8(bytes).ok()?;
    let parsed: Value = serde_json::from_str(&text).ok()?;
    let obj = parsed.as_object()?;
    let t = obj.get("t")?.as_str()?;
    let i = obj.get("i")?.as_str()?;
    Some((t.to_string(), i.to_string()))
}

/// `util.ts#decodeTimeCursor`（`takenAt|id`）
pub fn decode_time_cursor(cursor: Option<&str>) -> Option<(f64, String)> {
    let cursor = cursor?;
    if cursor.is_empty() {
        return None;
    }
    let bytes = decode_b64url(cursor)?;
    let text = String::from_utf8(bytes).ok()?;
    let mut parts = text.split('|');
    let taken_raw = parts.next().unwrap_or("");
    let id = parts.next().unwrap_or("");
    let taken = taken_raw
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|f| f.is_finite())?;
    if id.is_empty() {
        return None;
    }
    Some((taken, id.to_string()))
}

/// `util.ts#likePattern`：转义 `\\ % _` 再包 `%...%`
pub fn like_pattern(q: &str) -> String {
    let mut out = String::from("%");
    for c in q.chars() {
        if matches!(c, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

/// `files/fts.ts#ftsPhrase`：JS `.length` 按 UTF-16 code unit 计
pub fn fts_phrase(term: &str) -> Option<String> {
    if term.encode_utf16().count() < 3 {
        return None;
    }
    Some(format!("\"{}\"", term.replace('"', "\"\"")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zh_title_fallbacks() {
        assert_eq!(zh_from_file_title("Human.Vapor.2026.S01.mkv"), "");
        assert_eq!(
            zh_from_file_title("[七王国的骑士 第一季].A.Knight.mkv"),
            "七王国的骑士 第一季"
        );
        assert_eq!(
            zh_from_file_title("The.Last.of.Us.中文名.S01.mkv"),
            "中文名"
        );
        let mut r = MediaRow {
            title: "  [流浪地球 2].2023.mkv".into(),
            ..Default::default()
        };
        assert_eq!(display_title_of(&r), "流浪地球 2");
        r.nfo_name = Some(" 刮削名 ".into());
        assert_eq!(display_title_of(&r), "刮削名");
    }

    #[test]
    fn json_lists_semantics() {
        assert_eq!(
            json_list(Some("[\"动作\", \" 科幻 \", 1]")),
            vec!["动作", "科幻", "1"]
        );
        assert_eq!(json_list(Some("{\"a\":1}")), Vec::<String>::new());
        assert_eq!(
            json_list(Some("动作,科幻|剧情")),
            vec!["动作", "科幻", "剧情"]
        );
        assert_eq!(facet_parse_genre_list(Some("{\"a\":1}")), vec!["{\"a\":1}"]);
    }

    #[test]
    fn patterns_and_fts() {
        assert_eq!(like_pattern("a%b_c\\d"), "%a\\%b\\_c\\\\d%");
        assert_eq!(fts_phrase("ab"), None);
        assert_eq!(fts_phrase("a\"bc"), Some("\"a\"\"bc\"".into()));
    }

    #[test]
    fn sort_cursor_matches_ts_json_order() {
        let cur = encode_sort_cursor(&json!("Alpha.Show"), "id1", None);
        let raw = URL_SAFE_NO_PAD.decode(cur.as_bytes()).unwrap();
        assert_eq!(
            String::from_utf8(raw).unwrap(),
            r#"{"v":"Alpha.Show","i":"id1"}"#
        );
        let decoded = decode_sort_cursor(Some(&cur)).unwrap();
        assert_eq!(decoded.value, SortValue::Str("Alpha.Show".into()));
        assert_eq!(decoded.id, "id1");
        assert_eq!(decoded.tiebreak, 0.0);

        let cur2 = encode_sort_cursor(&json!(12), "s1", Some(1700000000000.0));
        let raw2 = URL_SAFE_NO_PAD.decode(cur2.as_bytes()).unwrap();
        assert_eq!(
            String::from_utf8(raw2).unwrap(),
            r#"{"v":12,"i":"s1","m":1700000000000}"#
        );
        let d2 = decode_sort_cursor(Some(&cur2)).unwrap();
        assert_eq!(d2.value, SortValue::Num(12.0));
        assert_eq!(d2.tiebreak, 1700000000000.0);
        assert_eq!(d2.value.number_or_zero(), 12.0);
        assert_eq!(d2.value.js_string(), "12");
        assert!(decode_sort_cursor(Some("")).is_none());
        assert!(decode_sort_cursor(Some("not-base64!!")).is_none());
    }
}

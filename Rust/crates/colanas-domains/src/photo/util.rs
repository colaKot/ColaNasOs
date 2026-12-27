//! photo 域公共工具：ID / 游标 / DTO / LIKE 转义 / 路径还原。
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use colanas_core::json_util::{js_number, js_string};
use rusqlite::Row;
use serde_json::{Value, json};
use std::path::Path;

pub fn new_id() -> String {
    let u = uuid::Uuid::new_v4();
    URL_SAFE_NO_PAD.encode(&u.as_bytes()[..9])
}

pub fn q(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

pub fn now_sec() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn js_num(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => {
            let x = js_number(Some(&Value::String(s.clone())));
            if x.is_finite() { Some(x) } else { None }
        }
        Some(Value::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
        Some(Value::Null) | None => None,
        _ => None,
    }
}

pub fn str_of(v: Option<&Value>) -> String {
    js_string(v)
}

pub fn bool_is_true(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Bool(true)))
}

pub fn encode_cursor(taken_at: i64, id: &str) -> String {
    URL_SAFE_NO_PAD.encode(format!("{taken_at}|{id}").as_bytes())
}

pub fn decode_cursor(raw: &str) -> Option<(i64, String)> {
    if raw.is_empty() {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD.decode(raw.as_bytes()).ok()?;
    let s = String::from_utf8(bytes).ok()?;
    let (taken, id) = s.split_once('|')?;
    let n: f64 = taken.parse().ok()?;
    if !n.is_finite() || id.is_empty() {
        return None;
    }
    Some((n as i64, id.to_string()))
}

pub fn like_pattern(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('%');
    for c in raw.chars() {
        if c == '\\' || c == '%' || c == '_' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

pub fn like_pattern_nospace(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '\u{3000}')
        .collect();
    like_pattern(&cleaned)
}

pub fn limit_of(v: Option<&Value>, def: i64, max: i64) -> i64 {
    let raw = js_num(v).unwrap_or(def as f64);
    let n = if raw.is_finite() && raw != 0.0 {
        raw
    } else {
        def as f64
    };
    let n = n.trunc() as i64;
    n.clamp(1, max)
}

pub fn cursor_param(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        _ => str_of(v),
    }
}

/// `photo_items.*` 行转 DTO。查询里必须 select `favorite` 列（可为 0/1）。
pub fn item_from_row(r: &Row) -> rusqlite::Result<Value> {
    let favorite: i64 = r
        .get("user_favorite")
        .or_else(|_| r.get("favorite"))
        .unwrap_or(0);
    let media_kind_raw: Option<String> = r.get("media_kind").ok();
    let media_kind = if media_kind_raw.as_deref() == Some("video") {
        "video"
    } else {
        "image"
    };
    let dur: Option<i64> = r.get("duration_ms").ok().flatten();
    let live_raw: Option<String> = r.get("live_kind").ok().flatten();
    let live_kind = match live_raw.as_deref() {
        Some("motion") => "motion",
        Some("apple") => "apple",
        _ => "",
    };
    Ok(json!({
        "id": r.get::<_, String>("id").unwrap_or_default(),
        "libraryId": r.get::<_, String>("library_id").unwrap_or_default(),
        "path": r.get::<_, String>("rel_path").unwrap_or_default(),
        "takenAt": r.get::<_, i64>("taken_at").unwrap_or(0),
        "size": r.get::<_, i64>("size").unwrap_or(0),
        "width": r.get::<_, Option<i64>>("width").ok().flatten(),
        "height": r.get::<_, Option<i64>>("height").ok().flatten(),
        "mime": r.get::<_, String>("mime").unwrap_or_default(),
        "favorite": favorite == 1,
        "mediaKind": media_kind,
        "durationMs": dur,
        "liveKind": live_kind,
    }))
}

pub fn album_from_row(r: &Row) -> rusqlite::Result<Value> {
    let rules_raw: Option<String> = r.get("rules_json").ok();
    let rules = super::album_rules::parse_album_rules(rules_raw.as_deref());
    let rule_count = rules.len();
    let cover_item: Option<String> = r.get("cover_item_id").ok().flatten();
    Ok(json!({
        "id": r.get::<_, String>("id").unwrap_or_default(),
        "name": r.get::<_, String>("name").unwrap_or_default(),
        "items": r.get::<_, i64>("items").unwrap_or(0),
        "coverPath": r.get::<_, Option<String>>("cover_path").ok().flatten(),
        "createdAt": r.get::<_, i64>("created_at").unwrap_or(0),
        "description": r.get::<_, Option<String>>("description").ok().flatten(),
        "coverItemId": cover_item,
        "sortOrder": r.get::<_, i64>("sort_order").unwrap_or(0),
        "rules": rules,
        "ruleCount": rule_count,
    }))
}

pub fn to_posix_path(p: &str) -> String {
    p.replace('\\', "/")
}

pub fn basename_of(p: &str) -> String {
    let norm = p.replace('\\', "/");
    norm.rsplit('/').next().unwrap_or("").to_string()
}

pub fn relative_between(base: &Path, target: &Path) -> String {
    let b = colanas_domains_paths(base);
    let t = colanas_domains_paths(target);
    let rel = t.strip_prefix(&b).unwrap_or(&t);
    to_posix_path(&rel.to_string_lossy())
}

fn colanas_domains_paths(p: &Path) -> std::path::PathBuf {
    let cleaned = crate::files::fs_root::lexical_clean(p);
    if cfg!(windows) {
        std::path::PathBuf::from(cleaned.to_string_lossy().to_lowercase())
    } else {
        cleaned
    }
}

pub fn string_array(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(a)) => a.iter().map(|x| js_string(Some(x))).collect(),
        _ => Vec::new(),
    }
}

pub fn unique_ids(v: Option<&Value>, cap: usize) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for x in string_array(v) {
        if x.is_empty() {
            continue;
        }
        if seen.insert(x.clone()) {
            out.push(x);
            if out.len() >= cap {
                break;
            }
        }
    }
    out
}

pub fn in_list(ids: &[String]) -> String {
    if ids.is_empty() {
        return "(select null where 0)".to_string();
    }
    format!(
        "({})",
        ids.iter().map(|s| q(s)).collect::<Vec<_>>().join(",")
    )
}

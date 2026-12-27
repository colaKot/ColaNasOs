//! 音乐域公共类型与游标 / JSON 辅助（迁移自 `src/modules/music/util.ts`）。

use base64::Engine as _;
use base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};
use rusqlite::Row;
use rusqlite::types::Value as SqlValue;
use serde_json::{Value, json};

pub use crate::video::util::new_id;
pub use crate::video::util::now_secs;
use crate::video::util::{opt_i64, opt_str};

#[derive(Debug, Clone, Default)]
pub struct TrackRow {
    pub id: String,
    pub library_id: String,
    pub rel_path: String,
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub genre: Option<String>,
    pub track_no: Option<i64>,
    pub year: Option<i64>,
    pub duration: Option<i64>,
    pub bitrate: Option<i64>,
    pub sample_rate: Option<i64>,
    pub channels: Option<String>,
    pub codec: Option<String>,
    pub has_cover: i64,
    pub size: i64,
    pub mtime: i64,
    pub created_at: Option<i64>,
}

impl TrackRow {
    pub fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(TrackRow {
            id: opt_str(row, "id")?.unwrap_or_default(),
            library_id: opt_str(row, "library_id")?.unwrap_or_default(),
            rel_path: opt_str(row, "rel_path")?.unwrap_or_default(),
            title: opt_str(row, "title")?.unwrap_or_default(),
            artist: opt_str(row, "artist")?,
            album: opt_str(row, "album")?,
            album_artist: opt_str(row, "album_artist")?,
            genre: opt_str(row, "genre")?,
            track_no: opt_i64(row, "track_no")?,
            year: opt_i64(row, "year")?,
            duration: opt_i64(row, "duration")?,
            bitrate: opt_i64(row, "bitrate")?,
            sample_rate: opt_i64(row, "sample_rate")?,
            channels: opt_str(row, "channels")?,
            codec: opt_str(row, "codec")?,
            has_cover: opt_i64(row, "has_cover")?.unwrap_or(0),
            size: opt_i64(row, "size")?.unwrap_or(0),
            mtime: opt_i64(row, "mtime")?.unwrap_or(0),
            created_at: opt_i64(row, "created_at").ok().flatten(),
        })
    }
}

fn opt_json<T: Into<Value>>(v: Option<T>) -> Value {
    match v {
        Some(x) => x.into(),
        None => Value::Null,
    }
}

/// `util.ts#toTrack`
pub fn to_track(r: &TrackRow) -> Value {
    json!({
        "id": r.id,
        "libraryId": r.library_id,
        "path": r.rel_path,
        "title": r.title,
        "artist": opt_json(r.artist.clone()),
        "album": opt_json(r.album.clone()),
        "albumArtist": opt_json(r.album_artist.clone()),
        "genre": opt_json(r.genre.clone()),
        "trackNo": opt_json(r.track_no),
        "year": opt_json(r.year),
        "durationMs": opt_json(r.duration),
        "bitrate": opt_json(r.bitrate),
        "sampleRate": opt_json(r.sample_rate),
        "channels": opt_json(r.channels.clone()),
        "codec": opt_json(r.codec.clone()),
        "hasCover": r.has_cover == 1,
        "size": r.size,
    })
}

#[derive(Debug, Clone, Default)]
pub struct PlaylistRow {
    pub id: String,
    pub name: String,
    pub owner_id: String,
    pub created_at: i64,
    pub tracks: i64,
    pub cover_track_id: Option<String>,
}

impl PlaylistRow {
    pub fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(PlaylistRow {
            id: opt_str(row, "id")?.unwrap_or_default(),
            name: opt_str(row, "name")?.unwrap_or_default(),
            owner_id: opt_str(row, "owner_id")?.unwrap_or_default(),
            created_at: opt_i64(row, "created_at")?.unwrap_or(0),
            tracks: opt_i64(row, "tracks").ok().flatten().unwrap_or(0),
            cover_track_id: opt_str(row, "cover_track_id").ok().flatten(),
        })
    }
}

/// `util.ts#toPlaylist`
pub fn to_playlist(r: &PlaylistRow) -> Value {
    json!({
        "id": r.id,
        "name": r.name,
        "tracks": r.tracks,
        "coverTrackId": opt_json(r.cover_track_id.clone()),
        "createdAt": r.created_at,
    })
}

/// 排序键 cursor 的键值：字符串或数字（`{k, i}`）
#[derive(Debug, Clone)]
pub enum SortKey {
    S(String),
    N(f64),
}

impl SortKey {
    pub fn to_sql(&self) -> SqlValue {
        match self {
            SortKey::S(s) => SqlValue::Text(s.clone()),
            SortKey::N(n) => {
                if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
                    SqlValue::Integer(*n as i64)
                } else {
                    SqlValue::Real(*n)
                }
            }
        }
    }
}

fn decode_b64_json(cursor: &str) -> Option<Value> {
    let raw = URL_SAFE_NO_PAD
        .decode(cursor)
        .or_else(|_| URL_SAFE.decode(cursor))
        .ok()?;
    serde_json::from_slice::<Value>(&raw).ok()
}

/// `util.ts#encodeSortCursor`
pub fn encode_sort_cursor(key: &Value, id: &str) -> String {
    let payload = json!({ "k": key, "i": id });
    URL_SAFE_NO_PAD.encode(payload.to_string().as_bytes())
}

/// `util.ts#decodeSortCursor`：`{k: string|number, i: string}`；无效返回 None
pub fn decode_sort_cursor(cursor: Option<&str>) -> Option<(SortKey, String)> {
    let cursor = cursor.filter(|c| !c.is_empty())?;
    let parsed = decode_b64_json(cursor)?;
    let i = match parsed.get("i") {
        Some(Value::String(s)) => s.clone(),
        _ => return None,
    };
    let key = match parsed.get("k") {
        Some(Value::String(s)) => SortKey::S(s.clone()),
        Some(Value::Number(n)) => SortKey::N(n.as_f64()?),
        _ => return None,
    };
    Some((key, i))
}

/// `util.ts#decodeCursor`（旧格式 `{t, i}`：标题序游标 `{title, id}`）；无效返回 None
pub fn decode_legacy_cursor(cursor: Option<&str>) -> Option<(String, String)> {
    let cursor = cursor.filter(|c| !c.is_empty())?;
    let parsed = decode_b64_json(cursor)?;
    let t = match parsed.get("t") {
        Some(Value::String(s)) => s.clone(),
        _ => return None,
    };
    let i = match parsed.get("i") {
        Some(Value::String(s)) => s.clone(),
        _ => return None,
    };
    Some((t, i))
}

/// `util.ts#likePattern`
pub fn like_pattern(q: &str) -> String {
    let mut out = String::from("%");
    for c in q.chars() {
        if c == '\\' || c == '%' || c == '_' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

/// JS `Math.trunc(Number(v))`（NaN → 0）
pub fn to_int(v: Option<&Value>, def: i64) -> i64 {
    let n = match v {
        None | Some(Value::Null) => return def,
        Some(v) => colanas_core::json_util::js_number(Some(v)),
    };
    if !n.is_finite() {
        return def;
    }
    n.trunc() as i64
}

/// JS `String(v ?? '')` 的数组化：`(body.paths || []).map(...)` 容错
pub fn string_array(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(items)) => items
            .iter()
            .map(|x| colanas_core::json_util::js_string(Some(x)))
            .collect(),
        _ => Vec::new(),
    }
}

/// 随机 6 位 base36 后缀（对齐 `Math.random().toString(36).slice(2, 8)` 的形态）
pub fn rand6() -> String {
    let id = uuid::Uuid::new_v4();
    let bytes = id.as_bytes();
    let mut n: u64 = 0;
    for b in &bytes[..6] {
        n = (n << 8) | (*b as u64);
    }
    const ALPHABET: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = String::with_capacity(6);
    let mut v = n;
    for _ in 0..6 {
        out.push(ALPHABET[(v % 36) as usize] as char);
        v /= 36;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sort_cursor_roundtrip_string_and_number() {
        let c = encode_sort_cursor(&json!("标题"), "t1");
        let (k, i) = decode_sort_cursor(Some(&c)).unwrap();
        assert!(matches!(k, SortKey::S(ref s) if s == "标题"));
        assert_eq!(i, "t1");
        let c = encode_sort_cursor(&json!(1234), "t2");
        let (k, i) = decode_sort_cursor(Some(&c)).unwrap();
        assert!(matches!(k, SortKey::N(n) if n == 1234.0));
        assert_eq!(i, "t2");
        assert!(decode_sort_cursor(Some("not-base64!!")).is_none());
        assert!(decode_sort_cursor(Some("e30")).is_none());
    }

    #[test]
    fn like_pattern_escapes_wildcards() {
        assert_eq!(like_pattern("a%b_c\\d"), "%a\\%b\\_c\\\\d%");
    }
}

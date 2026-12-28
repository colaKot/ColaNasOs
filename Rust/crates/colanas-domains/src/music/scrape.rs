//! 音乐在线元数据（歌词 / 封面）：LRCLIB + iTunes Search。
//! 迁移自 `src/modules/music/scrape.ts`。
//!
//! 本地优先：只有旁挂 LRC / 内嵌标签 / 内嵌封面都拿不到才走这里。出站走 `net`（系统代理）。

use serde_json::{Value, json};

use super::net;
use super::search::fold_han;

const UA: &str = "ColaNasOs/1.0 (personal NAS music metadata)";
const JSON_TIMEOUT_MS: u64 = 8000;
const IMAGE_TIMEOUT_MS: u64 = 10_000;
const MAX_LYRIC_RESULTS: usize = 12;
const MAX_IMAGE_BYTES: usize = 6 * 1024 * 1024;

fn norm(s: &str) -> String {
    fold_han(&s.to_lowercase())
        .chars()
        .filter(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || ('\u{4e00}'..='\u{9fff}').contains(c)
        })
        .collect()
}

fn jsnum(f: f64) -> Value {
    if f.is_finite() && f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 {
        json!(f as i64)
    } else if f.is_finite() {
        json!(f)
    } else {
        Value::Null
    }
}

struct JsonResp {
    ok: bool,
    data: Value,
}

async fn get_json(url: &str) -> JsonResp {
    let headers = vec![
        ("user-agent".to_string(), UA.to_string()),
        ("accept".to_string(), "application/json".to_string()),
    ];
    match net::get_text(url.to_string(), headers, JSON_TIMEOUT_MS).await {
        Err(_) => JsonResp {
            ok: false,
            data: Value::Null,
        },
        Ok(resp) => {
            if !resp.ok() {
                return JsonResp {
                    ok: false,
                    data: Value::Null,
                };
            }
            JsonResp {
                ok: true,
                data: serde_json::from_str::<Value>(&resp.body).unwrap_or(Value::Null),
            }
        }
    }
}

// ---------------------------------------------------------------- 歌词

#[derive(Debug, Clone, Default)]
pub struct LyricHit {
    pub id: String,
    pub source: String,
    pub title: String,
    pub album: String,
    pub artist: String,
    pub duration: f64,
    pub preview: String,
    pub lrc: String,
}

impl LyricHit {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "source": self.source,
            "title": self.title,
            "album": self.album,
            "artist": self.artist,
            "duration": jsnum(self.duration),
            "preview": self.preview,
            "lrc": self.lrc,
        })
    }
}

/// `scrape.ts#lyricQueries`：原串优先，再按单词（长度 ≥ 2 个字），去重取前 4
fn lyric_queries(keyword: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![keyword.to_string()];
    for w in keyword.split_whitespace() {
        if w.chars().count() < 2 {
            continue;
        }
        if !out.iter().any(|x| x == w) {
            out.push(w.to_string());
        }
    }
    out.truncate(4);
    out
}

fn preview_of(s: &str) -> String {
    let collapsed: String = {
        let mut out = String::with_capacity(s.len());
        let mut in_ws = false;
        for c in s.chars() {
            if c.is_whitespace() {
                if !in_ws {
                    out.push(' ');
                }
                in_ws = true;
            } else {
                out.push(c);
                in_ws = false;
            }
        }
        out
    };
    collapsed.chars().take(120).collect()
}

/// `scrape.ts#parseLyrics`
pub fn parse_lyrics(data: &Value) -> Vec<LyricHit> {
    let Some(rows) = data.as_array() else {
        return Vec::new();
    };
    let mut out: Vec<LyricHit> = Vec::new();
    for raw in rows {
        if !raw.is_object() {
            continue;
        }
        let lrc =
            colanas_core::json_util::js_string(raw.get("syncedLyrics").filter(|v| !v.is_null()))
                .trim()
                .to_string();
        if lrc.is_empty() {
            continue;
        }
        let title = match raw.get("trackName").filter(|v| !v.is_null()) {
            Some(v) => colanas_core::json_util::js_string(Some(v)),
            None => colanas_core::json_util::js_string(raw.get("name").filter(|v| !v.is_null())),
        };
        let dur_raw = match raw.get("duration").filter(|v| !v.is_null()) {
            Some(v) => colanas_core::json_util::js_number(Some(v)),
            None => 0.0,
        };
        let duration = if dur_raw.is_finite() {
            (dur_raw * 1000.0).round()
        } else {
            f64::NAN
        };
        let plain = raw.get("plainLyrics").filter(|v| !v.is_null());
        let preview_src = match plain {
            Some(v) => colanas_core::json_util::js_string(Some(v)),
            None => lrc.clone(),
        };
        out.push(LyricHit {
            id: colanas_core::json_util::js_string(raw.get("id").filter(|v| !v.is_null())),
            source: "lrclib".to_string(),
            title,
            album: colanas_core::json_util::js_string(
                raw.get("albumName").filter(|v| !v.is_null()),
            ),
            artist: colanas_core::json_util::js_string(
                raw.get("artistName").filter(|v| !v.is_null()),
            ),
            duration,
            preview: preview_of(&preview_src),
            lrc,
        });
        if out.len() >= MAX_LYRIC_RESULTS {
            break;
        }
    }
    out
}

/// `scrape.ts#searchLyrics`
pub async fn search_lyrics(keyword: &str) -> Vec<LyricHit> {
    let q = keyword.trim();
    if q.is_empty() {
        return Vec::new();
    }
    for term in lyric_queries(q) {
        let base = net::env_base("COLANAS_MUSIC_LRCLIB_BASE", "https://lrclib.net");
        let url = format!("{}/api/search?q={}", base, net::encode_uri_component(&term));
        let res = get_json(&url).await;
        if !res.ok {
            continue;
        }
        let hits = parse_lyrics(&res.data);
        if !hits.is_empty() {
            return hits;
        }
    }
    Vec::new()
}

// ---------------------------------------------------------------- 封面

#[derive(Debug, Clone, Default)]
pub struct CoverQuery {
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub duration_ms: Option<f64>,
}

#[derive(Debug, Clone)]
pub enum CoverLookup {
    Ok { url: String, source: String },
    Empty,
    Error { message: String },
}

/// `/\/\d+x\d+bb\./` → 第一处替换为 `/600x600bb.`
fn big_image(u: &str) -> String {
    let bytes = u.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'/' {
            // /digits x digits bb.
            let mut j = i + 1;
            let d1 = j;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > d1 && j < bytes.len() && bytes[j] == b'x' {
                let mut k = j + 1;
                let d2 = k;
                while k < bytes.len() && bytes[k].is_ascii_digit() {
                    k += 1;
                }
                if k > d2 && u[k..].starts_with("bb.") {
                    let mut out = String::new();
                    out.push_str(&u[..i]);
                    out.push_str("/600x600bb.");
                    out.push_str(&u[k + 3..]);
                    return out;
                }
            }
        }
        i += 1;
    }
    u.to_string()
}

fn cover_queries(q: &CoverQuery) -> Vec<String> {
    let title = q.title.trim().to_string();
    let album = q.album.as_deref().unwrap_or("").trim().to_string();
    let artist = q.artist.as_deref().unwrap_or("").trim().to_string();
    let mut raw: Vec<String> = Vec::new();
    let first = if !album.is_empty() {
        album.clone()
    } else {
        title.clone()
    };
    raw.push(first);
    raw.push(title.clone());
    if !artist.is_empty() {
        raw.push(format!("{artist} {title}"));
    }
    let mut out: Vec<String> = Vec::new();
    for x in raw {
        if x.chars().count() < 2 {
            continue;
        }
        if !out.iter().any(|y| y == &x) {
            out.push(x);
        }
    }
    out.truncate(3);
    out
}

async fn itunes(term: &str, entity: &str) -> JsonResp {
    let base = net::env_base("COLANAS_MUSIC_ITUNES_BASE", "https://itunes.apple.com");
    let url = format!(
        "{}/search?term={}&entity={}&limit=20",
        base,
        net::encode_uri_component(term),
        entity
    );
    get_json(&url).await
}

fn results_of(data: &Value) -> Vec<&Value> {
    match data.get("results").and_then(|r| r.as_array()) {
        Some(a) => a.iter().collect(),
        None => Vec::new(),
    }
}

fn str_field(v: &Value, key: &str) -> String {
    colanas_core::json_util::js_string(v.get(key).filter(|x| !x.is_null()))
}

const ALBUM_SUFFIXES: &[&str] = &["single", "ep", "album", "live", "remix", "dj版"];

fn strip_album_suffix(name: &str) -> String {
    for suf in ALBUM_SUFFIXES {
        if let Some(head) = name.strip_suffix(suf) {
            return head.to_string();
        }
    }
    name.to_string()
}

/// `scrape.ts#pickAlbumCover`
pub fn pick_album_cover(data: &Value, q: &CoverQuery, target: &str) -> Option<String> {
    let artist = norm(q.artist.as_deref().unwrap_or(""));
    let mut scored: Vec<(String, i64)> = Vec::new();
    for r in results_of(data) {
        let small = str_field(r, "artworkUrl100");
        let name = norm(&str_field(r, "collectionName"));
        if small.is_empty() || name.is_empty() {
            continue;
        }
        let clean = strip_album_suffix(&name);
        let hit: i64 = if clean == target {
            5
        } else if clean.contains(target) || target.contains(&clean) {
            2
        } else {
            -99
        };
        if hit < 0 {
            continue;
        }
        let a = norm(&str_field(r, "artistName"));
        let artist_ok =
            !artist.is_empty() && !a.is_empty() && (a.contains(&artist) || artist.contains(&a));
        let score = hit + if artist_ok { 2 } else { 0 } + if name.contains(target) { 2 } else { 0 };
        scored.push((big_image(&small), score));
    }
    scored.sort_by_key(|x| std::cmp::Reverse(x.1));
    scored.into_iter().next().map(|(u, _)| u)
}

/// `scrape.ts#pickSongCover`
pub fn pick_song_cover(data: &Value, q: &CoverQuery, title: &str) -> Option<String> {
    let ms = q.duration_ms.unwrap_or(0.0);
    let artist = norm(q.artist.as_deref().unwrap_or(""));
    let mut scored: Vec<(String, i64)> = Vec::new();
    for r in results_of(data) {
        let small = str_field(r, "artworkUrl100");
        let t = norm(&str_field(r, "trackName"));
        if small.is_empty() || t.chars().count() < 2 || title.chars().count() < 2 {
            continue;
        }
        if !(t == title || t.contains(title) || title.contains(&t)) {
            continue;
        }
        let cand_ms = match r.get("trackTimeMillis").filter(|v| !v.is_null()) {
            Some(v) => {
                let n = colanas_core::json_util::js_number(Some(v));
                if n.is_finite() { n } else { 0.0 }
            }
            None => 0.0,
        };
        let dur_ok = ms > 0.0 && cand_ms > 0.0 && (cand_ms - ms).abs() <= 5000.0;
        let a = norm(&str_field(r, "artistName"));
        let artist_ok =
            !artist.is_empty() && !a.is_empty() && (a.contains(&artist) || artist.contains(&a));
        let score = (if t == title { 2 } else { 0 })
            + (if dur_ok { 3 } else { 0 })
            + (if artist_ok { 2 } else { 0 })
            - (if ms > 0.0 && cand_ms > 0.0 && !dur_ok {
                3
            } else {
                0
            });
        if score < 2 {
            continue;
        }
        scored.push((big_image(&small), score));
    }
    scored.sort_by_key(|x| std::cmp::Reverse(x.1));
    scored.into_iter().next().map(|(u, _)| u)
}

/// `scrape.ts#findCoverUrl`
pub async fn find_cover_url(q: &CoverQuery) -> CoverLookup {
    let title = norm(&q.title);
    if title.is_empty() {
        return CoverLookup::Empty;
    }
    let target_album = norm(q.album.as_deref().unwrap_or(""));
    let target = if target_album.is_empty() {
        title.clone()
    } else {
        target_album
    };
    let terms = cover_queries(q);
    let mut saw_error = false;
    for entity in ["album", "song"] {
        for term in &terms {
            let res = itunes(term, entity).await;
            if !res.ok {
                saw_error = true;
                continue;
            }
            let url = if entity == "album" {
                pick_album_cover(&res.data, q, &target)
            } else {
                pick_song_cover(&res.data, q, &title)
            };
            if let Some(u) = url {
                return CoverLookup::Ok {
                    url: u,
                    source: format!("itunes.{entity}"),
                };
            }
        }
    }
    if saw_error {
        CoverLookup::Error {
            message: "itunes unreachable".to_string(),
        }
    } else {
        CoverLookup::Empty
    }
}

/// `scrape.ts#downloadCover`：content-type 必须 `image/`，大小 (0, 6MB]
pub async fn download_cover(url: &str) -> Option<Vec<u8>> {
    let headers = vec![("user-agent".to_string(), UA.to_string())];
    let (resp, bytes) = net::get_bytes(url.to_string(), headers, IMAGE_TIMEOUT_MS)
        .await
        .ok()?;
    if !resp.ok() {
        return None;
    }
    if !resp.content_type.starts_with("image/") {
        return None;
    }
    if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
        return None;
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn big_image_rewrites_size() {
        assert_eq!(
            big_image("https://is1.mzstatic.com/image/thumb/x/100x100bb.jpg"),
            "https://is1.mzstatic.com/image/thumb/x/600x600bb.jpg"
        );
        assert_eq!(big_image("https://x/no-size.jpg"), "https://x/no-size.jpg");
    }

    #[test]
    fn lyric_queries_dedup_and_cap() {
        let q = lyric_queries("鲜花 回春丹乐队 回春丹");
        assert_eq!(q[0], "鲜花 回春丹乐队 回春丹");
        assert!(q.contains(&"鲜花".to_string()));
        assert_eq!(q.len(), 4);
    }

    #[test]
    fn parse_lyrics_skips_plain_only_and_limits() {
        let data = json!([
            {"id": 1, "trackName": "A", "syncedLyrics": null, "plainLyrics": "x"},
            {"id": 2, "trackName": "B", "syncedLyrics": " [00:01]hi ", "duration": 12.5, "plainLyrics": "a\n b"}
        ]);
        let hits = parse_lyrics(&data);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].lrc, "[00:01]hi");
        assert_eq!(hits[0].duration, 12500.0);
        assert_eq!(hits[0].preview, "a b");
    }

    #[test]
    fn pick_album_cover_prefers_clean_match() {
        let q = CoverQuery {
            title: "鲜花".into(),
            artist: Some("回春丹".into()),
            album: Some("鲜花".into()),
            duration_ms: None,
        };
        let data = json!({"results": [
            {"artworkUrl100": "https://x/100x100bb.jpg", "collectionName": "鲜花 - Single", "artistName": "回春丹"},
            {"artworkUrl100": "https://x/100x100bb2.jpg", "collectionName": "别的专辑", "artistName": "回春丹"}
        ]});
        let url = pick_album_cover(&data, &q, "鲜花").unwrap();
        assert_eq!(url, "https://x/600x600bb.jpg");
    }

    #[test]
    fn pick_song_cover_requires_duration_or_title_match() {
        let q = CoverQuery {
            title: "Song".into(),
            artist: Some("A".into()),
            album: None,
            duration_ms: Some(200_000.0),
        };
        let data = json!({"results": [
            {"artworkUrl100": "https://x/100x100bb.jpg", "trackName": "Song", "artistName": "A", "trackTimeMillis": 201000},
            {"artworkUrl100": "https://x/100x100bb3.jpg", "trackName": "Other", "artistName": "A", "trackTimeMillis": 201000}
        ]});
        let url = pick_song_cover(&data, &q, "song").unwrap();
        assert_eq!(url, "https://x/600x600bb.jpg");
    }

    #[test]
    fn cover_queries_order() {
        let q = CoverQuery {
            title: "T".into(),
            artist: Some("A".into()),
            album: Some("Al".into()),
            duration_ms: None,
        };
        // 单字符标题 "T" 被 `[...x].length >= 2` 过滤掉
        assert_eq!(cover_queries(&q), vec!["Al".to_string(), "A T".to_string()]);
        let q2 = CoverQuery {
            title: "Title".into(),
            artist: Some("Art".into()),
            album: Some("Al".into()),
            duration_ms: None,
        };
        assert_eq!(
            cover_queries(&q2),
            vec![
                "Al".to_string(),
                "Title".to_string(),
                "Art Title".to_string()
            ]
        );
    }
}

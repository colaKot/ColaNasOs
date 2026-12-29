//! 音乐兼容适配层（hidden 路由，一）：曲库列表 / 计数 / 详情 / 删除、专辑与艺人聚合与详情、
//! Last.fm 配置 / 绑定 / 记录。迁移自 `src/modules/music/routes/compat.ts` 前半部分。
//!
//! 约定：对外 int id = SQLite `rowid`；时长一律秒；分页外壳 `paginationOf`。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use colanas_core::json_util::{js_number, js_string};
use colanas_http::meta::RouteMeta;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::json_ok;
use colanas_http::state::KernelState;
use rusqlite::types::Value as SqlValue;
use serde_json::{Map, Value, json};

use super::lastfm::{
    LastfmTopTrack, SETTING_LASTFM_KEY, SETTING_LASTFM_SECRET, album_crowd, artist_crowd,
    artist_top_tracks, clear_lastfm_cache, lastfm_account_of, lastfm_auth_session,
    lastfm_auth_start, lastfm_creds, lastfm_now_playing, lastfm_scrobble, norm_track_name,
    peek_pending_token, rank_map, save_lastfm_account, save_pending_token, take_pending_token,
    unlink_lastfm_account, write_music_setting,
};
use super::lyrics::{lrc_text_of, read_lyrics};
use super::search::{fold_han, music_search_rank, music_search_where};
use crate::files::fs_root::{
    absolute_input, files_root, is_absolute_input, resolve_any_path, resolve_in_root,
};
use crate::files::visibility::visibility_of;
use crate::video::sources::path_where;
use crate::video::util::{opt_i64, opt_str};
use crate::video::{payload_of, uid_of};

// ---------------------------------------------------------------- 通用辅助

type AlbumAgg = (
    i64,
    Option<i64>,
    Option<i64>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
);
type ArtistAgg = (i64, Option<i64>, Option<String>, Option<String>);
type ArtistAlbumRow = (String, i64, Option<i64>, Option<String>, Option<String>);

pub(super) fn hidden_meta(scope: &'static str) -> RouteMeta {
    RouteMeta::new(scope)
}

pub(super) fn norm_slashes(p: &str) -> String {
    p.replace('\\', "/")
}

pub(super) fn dir_of(p: &str) -> String {
    let s = norm_slashes(p);
    match s.rfind('/') {
        Some(i) => s[..i].to_string(),
        None => String::new(),
    }
}

pub(super) fn base_of(p: &str) -> String {
    let s = norm_slashes(p);
    match s.rfind('/') {
        Some(i) => s[i + 1..].to_string(),
        None => s,
    }
}

pub(super) fn ext_of(p: &str) -> String {
    let b = base_of(p);
    match b.rfind('.') {
        Some(i) => b[i + 1..].to_lowercase(),
        None => String::new(),
    }
}

pub(super) fn to_sec(ms: Option<i64>) -> i64 {
    let v = (ms.unwrap_or(0) as f64) / 1000.0;
    (v.round() as i64).max(0)
}

/// JS `toInt`：`Number(v)` 后截断，非有限回退默认值
pub(super) fn to_int(v: Option<&Value>, def: i64) -> i64 {
    let n = js_number(v);
    if n.is_finite() { n.trunc() as i64 } else { def }
}

pub(super) fn as_string_array(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(items)) => items
            .iter()
            .map(|x| js_string(Some(x)))
            .filter(|x| !x.trim().is_empty())
            .collect(),
        Some(Value::String(s)) if !s.trim().is_empty() => vec![s.trim().to_string()],
        _ => Vec::new(),
    }
}

/// 取第一个存在的字段（对齐 JS `a ?? b`）
pub(super) fn pick<'a>(body: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    for k in keys {
        if let Some(v) = body.get(*k)
            && !v.is_null()
        {
            return Some(v);
        }
    }
    None
}

pub(super) fn has_any(body: &Value, keys: &[&str]) -> bool {
    keys.iter().any(|k| body.get(*k).is_some())
}

pub(super) fn str_or(v: Option<&Value>, def: &str) -> String {
    match v {
        Some(Value::Null) | None => def.to_string(),
        Some(v) => js_string(Some(v)),
    }
}

pub(super) fn any_eq(col: &str, values: &[String]) -> (String, Vec<SqlValue>) {
    let mut sql = String::from("1 = 0");
    let mut vals: Vec<SqlValue> = Vec::new();
    for v in values {
        sql.push_str(&format!(" or {col} = ?"));
        vals.push(SqlValue::Text(v.clone()));
    }
    (sql, vals)
}

/// 目录前缀匹配
pub(super) fn like_of(p: &str) -> String {
    format!("{}/%", norm_slashes(p).trim_end_matches('/'))
}

pub(super) fn any_like(col: &str, likes: &[String]) -> (String, Vec<SqlValue>) {
    let mut sql = String::from("1 = 0");
    let mut vals: Vec<SqlValue> = Vec::new();
    for l in likes {
        sql.push_str(&format!(" or {col} like ?"));
        vals.push(SqlValue::Text(l.clone()));
    }
    (sql, vals)
}

pub(super) fn pagination_of(total: i64, page: i64, page_size: i64) -> Value {
    let size = if page_size > 0 { page_size } else { 30 };
    let total_pages: i64 = if total <= 0 {
        0
    } else {
        (total as f64 / size as f64).ceil() as i64
    };
    json!({
        "total": total,
        "page": page,
        "limit": size,
        "pageSize": size,
        "totalPages": total_pages,
        "hasNextPage": page < total_pages,
        "hasPrevPage": page > 1,
    })
}

pub(super) fn abs_of_root(root: &str) -> String {
    let raw = root.trim();
    if raw.is_empty() {
        return String::new();
    }
    if is_absolute_input(Some(raw)) {
        return absolute_input(raw);
    }
    match resolve_in_root(&files_root(), Some(raw)) {
        Ok(v) => v,
        Err(_) => raw.to_string(),
    }
}

// ---------------------------------------------------------------- 曲目行与形状

#[derive(Debug, Clone, Default)]
pub(super) struct CompatTrackRow {
    pub index_id: i64,
    pub id: String,
    pub rel_path: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub genre: Option<String>,
    pub track_no: Option<i64>,
    pub year: Option<i64>,
    pub duration: Option<i64>,
    pub bitrate: Option<i64>,
    pub sample_rate: Option<i64>,
    pub has_cover: i64,
    pub size: Option<i64>,
    pub mtime: Option<i64>,
    pub created_at: Option<i64>,
    pub root_path: Option<String>,
    pub codec: Option<String>,
    pub play_count: Option<i64>,
}

impl CompatTrackRow {
    pub fn from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(CompatTrackRow {
            index_id: opt_i64(r, "index_id")?.unwrap_or(0),
            id: opt_str(r, "id")?.unwrap_or_default(),
            rel_path: opt_str(r, "rel_path")?.unwrap_or_default(),
            title: opt_str(r, "title")?,
            artist: opt_str(r, "artist")?,
            album: opt_str(r, "album")?,
            album_artist: opt_str(r, "album_artist")?,
            genre: opt_str(r, "genre")?,
            track_no: opt_i64(r, "track_no")?,
            year: opt_i64(r, "year")?,
            duration: opt_i64(r, "duration")?,
            bitrate: opt_i64(r, "bitrate")?,
            sample_rate: opt_i64(r, "sample_rate")?,
            has_cover: opt_i64(r, "has_cover")?.unwrap_or(0),
            size: opt_i64(r, "size")?,
            mtime: opt_i64(r, "mtime")?,
            created_at: opt_i64(r, "created_at")?,
            root_path: opt_str(r, "root_path").ok().flatten(),
            codec: opt_str(r, "codec").ok().flatten(),
            play_count: opt_i64(r, "play_count").ok().flatten(),
        })
    }
}

/// 热度附加信息
#[derive(Clone, Default)]
pub(super) struct HotExtra {
    pub play_count: i64,
    pub hot: Option<LastfmTopTrack>,
}

fn full_path_of(row: &CompatTrackRow, rel: &str) -> String {
    let root = row
        .root_path
        .as_deref()
        .map(norm_slashes)
        .unwrap_or_default();
    let root_prefix = root.trim_end_matches('/').to_lowercase();
    let already_rooted = is_absolute_input(Some(rel))
        || (!root_prefix.is_empty() && rel.to_lowercase().starts_with(&format!("{root_prefix}/")));
    if root.is_empty() || already_rooted {
        rel.to_string()
    } else {
        format!("{}/{}", root.trim_end_matches('/'), rel)
    }
}

fn year_str(year: Option<i64>) -> Value {
    match year {
        Some(y) => json!(y.to_string()),
        None => json!(""),
    }
}

pub(super) fn to_compat_track(
    row: &CompatTrackRow,
    favorite: bool,
    hot: Option<&HotExtra>,
) -> Value {
    let rel = norm_slashes(&row.rel_path);
    let full = full_path_of(row, &rel);
    let ctime = row.created_at.unwrap_or(0);
    let mtime = row.mtime.unwrap_or(0);
    let play_count = hot.map(|h| h.play_count).or(row.play_count).unwrap_or(0);
    let (hot_rank, hot_playcount, hot_listeners, hot_score) = match hot.and_then(|h| h.hot.as_ref())
    {
        Some(h) => {
            let score = (101.0 - h.rank).clamp(1.0, 100.0);
            (
                json!(h.rank),
                json!(h.playcount),
                json!(h.listeners),
                json!(score),
            )
        }
        None => (json!(0), json!(0), json!(0), json!(0)),
    };
    json!({
        "id": row.index_id,
        "path": dir_of(&rel),
        "filename": base_of(&rel),
        "full_path": full,
        "first_file_path": rel,
        "file_hash": "",
        "title": row.title.clone().unwrap_or_default(),
        "artist": row.artist.clone().unwrap_or_default(),
        "album": row.album.clone().unwrap_or_default(),
        "album_artist": row.album_artist.clone().unwrap_or_default(),
        "year": year_str(row.year),
        "genre": row.genre.clone().unwrap_or_default(),
        "track_no": row.track_no.unwrap_or(0),
        "duration": to_sec(row.duration),
        "size": row.size.unwrap_or(0),
        "ext": ext_of(&rel),
        "has_inner_cover": row.has_cover,
        "show_type": "music",
        "music_count": 0,
        "is_favorite": if favorite { 1 } else { 0 },
        "is_from_file": 1,
        "ctime": ctime,
        "mtime": mtime,
        "birthtime": ctime,
        "bitrate": row.bitrate.unwrap_or(0),
        "sample_rate": row.sample_rate.unwrap_or(0),
        "bit_depth": 0,
        "play_count": play_count,
        "hot_rank": hot_rank,
        "hot_playcount": hot_playcount,
        "hot_listeners": hot_listeners,
        "hot_score": hot_score,
    })
}

pub(super) fn to_slim_track(row: &CompatTrackRow, favorite: bool) -> Value {
    let rel = norm_slashes(&row.rel_path);
    let full = full_path_of(row, &rel);
    json!({
        "id": row.index_id,
        "full_path": full,
        "filename": base_of(&rel),
        "title": row.title.clone().unwrap_or_default(),
        "artist": row.artist.clone().unwrap_or_default(),
        "album": row.album.clone().unwrap_or_default(),
        "year": year_str(row.year),
        "genre": row.genre.clone().unwrap_or_default(),
        "duration": to_sec(row.duration),
        "has_inner_cover": row.has_cover,
        "is_favorite": if favorite { 1 } else { 0 },
        "show_type": "music",
    })
}

// ---------------------------------------------------------------- 去重 / 内存排序

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn has_word(s: &str, word: &str) -> bool {
    let bytes = s.as_bytes();
    let mut from = 0usize;
    while let Some(pos) = s[from..].find(word) {
        let start = from + pos;
        let end = start + word.len();
        let before_ok = if start == 0 {
            true
        } else {
            let ch = s[..start].chars().next_back().unwrap_or(' ');
            !is_word_char(ch)
        };
        let after_ok = if end >= bytes.len() {
            true
        } else {
            let ch = s[end..].chars().next().unwrap_or(' ');
            !is_word_char(ch)
        };
        if before_ok && after_ok {
            return true;
        }
        from = start + 1;
        if from >= s.len() {
            break;
        }
    }
    false
}

fn version_tag_of(title: &str) -> &'static str {
    let s = title.to_lowercase();
    if has_word(&s, "live")
        || s.contains("现场")
        || s.contains("現場")
        || s.contains("演唱會")
        || s.contains("演唱会")
        || s.contains("unplugged")
    {
        return "live";
    }
    if has_word(&s, "acoustic") || s.contains("不插电") || s.contains("不插電") {
        return "acoustic";
    }
    if has_word(&s, "remix") || s.contains("混音") || s.contains("dj版") {
        return "remix";
    }
    if has_word(&s, "instrumental")
        || s.contains("伴奏")
        || s.contains("纯音乐")
        || s.contains("純音樂")
    {
        return "instrumental";
    }
    ""
}

fn norm_for_match(raw: &str) -> String {
    fold_han(&raw.to_lowercase())
        .chars()
        .filter(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || ('\u{4e00}'..='\u{9fff}').contains(c)
        })
        .collect()
}

fn dedupe_key_of(row: &CompatTrackRow) -> String {
    let title = norm_for_match(row.title.as_deref().unwrap_or(""));
    if title.is_empty() {
        return String::new();
    }
    let artist = norm_for_match(row.artist.as_deref().unwrap_or(""));
    format!(
        "{title}|{}|{artist}",
        version_tag_of(row.title.as_deref().unwrap_or(""))
    )
}

pub(super) fn dedupe_by_title(rows: Vec<CompatTrackRow>) -> Vec<CompatTrackRow> {
    let mut order: Vec<String> = Vec::new();
    let mut best: HashMap<String, CompatTrackRow> = HashMap::new();
    for r in rows {
        let key = dedupe_key_of(&r);
        if key.is_empty() {
            continue;
        }
        let newer = match best.get(&key) {
            None => true,
            Some(prev) => {
                let rm = r.mtime.unwrap_or(0);
                let pm = prev.mtime.unwrap_or(0);
                rm > pm || (rm == pm && r.created_at.unwrap_or(0) > prev.created_at.unwrap_or(0))
            }
        };
        if newer {
            if !best.contains_key(&key) {
                order.push(key.clone());
            }
            best.insert(key, r);
        }
    }
    order.into_iter().filter_map(|k| best.remove(&k)).collect()
}

/// 近似 `localeCompare(zh)`：折叠繁简/大小写后按「数字 < 汉字拼音 < 拉丁」排序键比较
fn zh_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    crate::collate::zh_cmp(a, b).then_with(|| a.cmp(b))
}

fn cmp_tracks(
    a: &CompatTrackRow,
    b: &CompatTrackRow,
    sort_key: &str,
    desc: bool,
    hot_of: &dyn Fn(&CompatTrackRow) -> Option<LastfmTopTrack>,
) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let hot_a = hot_of(a);
    let hot_b = hot_of(b);
    match (&hot_a, &hot_b) {
        (Some(x), Some(y)) if x.rank != y.rank => {
            return x.rank.partial_cmp(&y.rank).unwrap_or(Ordering::Equal);
        }
        (Some(_), None) => return Ordering::Less,
        (None, Some(_)) => return Ordering::Greater,
        _ => {}
    }
    let plays = b.play_count.unwrap_or(0).cmp(&a.play_count.unwrap_or(0));
    if plays != Ordering::Equal {
        return plays;
    }
    if sort_key == "album_order" {
        let album = zh_cmp(
            a.album.as_deref().unwrap_or(""),
            b.album.as_deref().unwrap_or(""),
        );
        if album != Ordering::Equal {
            return album;
        }
        let no = a.track_no.unwrap_or(0).cmp(&b.track_no.unwrap_or(0));
        if no != Ordering::Equal {
            return no;
        }
        return zh_cmp(
            a.title.as_deref().unwrap_or(""),
            b.title.as_deref().unwrap_or(""),
        );
    }
    let c = zh_cmp(
        a.title.as_deref().unwrap_or(""),
        b.title.as_deref().unwrap_or(""),
    );
    if desc { c.reverse() } else { c }
}

// ---------------------------------------------------------------- DB 辅助

const TRACK_SEARCH_COLS: &[&str] = &[
    "t.title",
    "t.artist",
    "t.album",
    "t.rel_path",
    "t.search_pinyin",
];

/// 曲目 rowid → uuid
pub(super) async fn ids_of_index(
    state: &Arc<KernelState>,
    index_ids: &[i64],
) -> HashMap<i64, String> {
    let mut clean: Vec<i64> = Vec::new();
    let mut seen: HashSet<i64> = HashSet::new();
    for &n in index_ids {
        if n > 0 && seen.insert(n) {
            clean.push(n);
        }
    }
    if clean.is_empty() {
        return HashMap::new();
    }
    let sql = format!(
        "select rowid as index_id, id from music_tracks where rowid in ({})",
        clean
            .iter()
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(",")
    );
    let res = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query([])?;
            let mut out: Vec<(i64, String)> = Vec::new();
            while let Some(r) = rows.next()? {
                let idx = opt_i64(r, "index_id")?.unwrap_or(0);
                let id = opt_str(r, "id")?.unwrap_or_default();
                out.push((idx, id));
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    res.into_iter().collect()
}

pub(super) async fn favorite_ids(state: &Arc<KernelState>, owner: &str) -> HashSet<String> {
    let owner = owner.to_string();
    state
        .db
        .read(move |conn| {
            let mut stmt =
                conn.prepare("select item_id from music_favorites where owner_id = ?1")?;
            let mut rows = stmt.query(rusqlite::params![owner])?;
            let mut out: HashSet<String> = HashSet::new();
            while let Some(r) = rows.next()? {
                if let Some(v) = opt_str(r, "item_id")? {
                    out.insert(v);
                }
            }
            Ok(out)
        })
        .await
        .unwrap_or_default()
}

async fn library_ids_of_sources(state: &Arc<KernelState>, sources: &[String]) -> Vec<String> {
    if sources.is_empty() {
        return Vec::new();
    }
    let want: HashSet<String> = sources
        .iter()
        .map(|s| norm_slashes(s).trim_end_matches('/').to_string())
        .collect();
    let res = state
        .db
        .read(|conn| {
            let mut stmt = conn.prepare("select id, root_path from music_libraries")?;
            let mut rows = stmt.query([])?;
            let mut out: Vec<(String, String)> = Vec::new();
            while let Some(r) = rows.next()? {
                out.push((
                    opt_str(r, "id")?.unwrap_or_default(),
                    opt_str(r, "root_path")?.unwrap_or_default(),
                ));
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    res.into_iter()
        .filter(|(_, rp)| want.contains(norm_slashes(rp).trim_end_matches('/')))
        .map(|(id, _)| id)
        .collect()
}

async fn collection_where(
    state: &Arc<KernelState>,
    owner: &str,
    collection_id: i64,
) -> (String, Vec<SqlValue>) {
    let owner = owner.to_string();
    let raw: Option<String> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select paths from music_collections where rowid = ?1 and owner_id = ?2",
            )?;
            let mut rows = stmt.query(rusqlite::params![collection_id, owner])?;
            match rows.next()? {
                Some(r) => Ok(opt_str(r, "paths")?),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    let mut paths: Vec<String> = Vec::new();
    if let Some(raw) = raw.as_deref()
        && !raw.is_empty()
        && let Ok(Value::Array(items)) = serde_json::from_str::<Value>(raw)
    {
        paths = items.iter().map(|x| js_string(Some(x))).collect();
    }
    if paths.is_empty() {
        return (String::from("1 = 0"), Vec::new());
    }
    let likes: Vec<String> = paths.iter().map(|p| like_of(p)).collect();
    let (cond, vals) = any_like("rel_path", &likes);
    (format!("({cond})"), vals)
}

/// 按路径找曲目（等值 / 后缀双向兜底）
pub(super) async fn find_track_row(state: &Arc<KernelState>, raw: &str) -> Option<CompatTrackRow> {
    let p = norm_slashes(raw).trim().to_string();
    if p.is_empty() {
        return None;
    }
    state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                r"select t.rowid as index_id, t.*, l.root_path
                    from music_tracks t join music_libraries l on l.id = t.library_id
                   where replace(t.rel_path, '\', '/') = ?1
                      or ?1 like '%/' || replace(t.rel_path, '\', '/')
                      or replace(t.rel_path, '\', '/') like '%/' || ?1
                   order by length(t.rel_path) desc
                   limit 1",
            )?;
            let mut rows = stmt.query(rusqlite::params![p])?;
            match rows.next()? {
                Some(r) => Ok(Some(CompatTrackRow::from_row(r)?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten()
}

/// 歌单 / 合集的预览曲目（前 4 首有封面的优先）
pub(super) async fn previews_of_tracks(
    state: &Arc<KernelState>,
    track_ids: &[String],
) -> Vec<Value> {
    if track_ids.is_empty() {
        return Vec::new();
    }
    let sql = format!(
        "select rowid as index_id, rel_path, has_cover from music_tracks \
          where id in ({}) order by has_cover desc limit 4",
        vec!["?"; track_ids.len()].join(",")
    );
    let vals: Vec<SqlValue> = track_ids
        .iter()
        .map(|t| SqlValue::Text(t.clone()))
        .collect();
    let res: Result<Vec<(i64, String, i64)>, _> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(vals.iter()))?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push((
                    opt_i64(r, "index_id")?.unwrap_or(0),
                    opt_str(r, "rel_path")?.unwrap_or_default(),
                    opt_i64(r, "has_cover")?.unwrap_or(0),
                ));
            }
            Ok(out)
        })
        .await;
    res.unwrap_or_default()
        .into_iter()
        .map(|(id, rel, has_cover)| {
            json!({
                "id": id,
                "path": dir_of(&rel),
                "filename": base_of(&rel),
                "show_type": "music",
                "first_file_path": norm_slashes(&rel),
                "has_inner_cover": has_cover,
            })
        })
        .collect()
}

pub(super) fn owner_of(req: &Request) -> String {
    uid_of(req)
}

pub(super) fn rid_of(req: &Request) -> String {
    request_id_of(req)
}

async fn norm_slashes_list(v: Option<&Value>) -> Vec<String> {
    as_string_array(v)
        .into_iter()
        .map(|p| norm_slashes(&p))
        .collect()
}

// ---------------------------------------------------------------- 曲库列表

async fn compat_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let page = to_int(body.get("page"), 1).max(1);
    let page_size = to_int(pick(&body, &["page_size", "pageSize"]), 30).clamp(1, 500);
    let offset = (page - 1) * page_size;
    let search = str_or(body.get("search"), "").trim().to_string();
    let artists = as_string_array(body.get("artists"));
    let albums = as_string_array(body.get("albums"));
    let genres = as_string_array(body.get("genres"));
    let is_favorite = to_int(pick(&body, &["is_favorite", "isFavorite"]), 0) == 1;
    let is_history = to_int(pick(&body, &["isHistory", "is_history"]), 0) == 1;
    let list_id = to_int(pick(&body, &["list_id", "listId"]), 0);
    let collection_id = to_int(pick(&body, &["collection_id", "collectionId"]), 0);
    let sources = as_string_array(pick(&body, &["sourceList", "source_list"]));
    let sort_key = pick(&body, &["sort_by", "sortBy"])
        .map(|v| js_string(Some(v)))
        .unwrap_or_else(|| "title".to_string())
        .to_lowercase();
    let desc = str_or(pick(&body, &["sort_order", "sortOrder"]), "asc").to_lowercase() == "desc";
    let slim = str_or(body.get("fields"), "").to_lowercase() == "slim";
    let owner = owner_of(&req);

    let vis = visibility_of(&state.config, &payload_of(&req));
    let (vis_sql, vis_vals) = path_where(&vis, "rel_path");
    let mut where_sql = format!("1 = 1 and ({vis_sql})");
    let mut wvals: Vec<SqlValue> = vis_vals;

    if !search.is_empty()
        && let Some((sw, sv)) = music_search_where(TRACK_SEARCH_COLS, &search)
    {
        where_sql.push_str(&format!(" and ({sw})"));
        wvals.extend(sv);
    }
    if !artists.is_empty() {
        let (eq, ev) = any_eq("t.artist", &artists);
        where_sql.push_str(&format!(" and ({eq})"));
        wvals.extend(ev);
    }
    if !albums.is_empty() {
        let (eq, ev) = any_eq("t.album", &albums);
        where_sql.push_str(&format!(" and ({eq})"));
        wvals.extend(ev);
    }
    if !genres.is_empty() {
        let (eq, ev) = any_eq("t.genre", &genres);
        where_sql.push_str(&format!(" and ({eq})"));
        wvals.extend(ev);
    }
    if !sources.is_empty() {
        let lib_ids = library_ids_of_sources(&state, &sources).await;
        if lib_ids.is_empty() {
            where_sql.push_str(" and 1 = 0");
        } else {
            let (eq, ev) = any_eq("t.library_id", &lib_ids);
            where_sql.push_str(&format!(" and ({eq})"));
            wvals.extend(ev);
        }
    }
    if is_favorite {
        where_sql.push_str(
            " and exists (select 1 from music_favorites f where f.item_id = t.id and f.owner_id = ?)",
        );
        wvals.push(SqlValue::Text(owner.clone()));
    }
    if collection_id > 0 {
        let (cw, cv) = collection_where(&state, &owner, collection_id).await;
        where_sql.push_str(&format!(" and ({cw})"));
        wvals.extend(cv);
    }

    let mut playlist_uuid = String::new();
    if list_id > 0 {
        let owner2 = owner.clone();
        let hit: Option<String> = state
            .db
            .read(move |conn| {
                let mut stmt = conn
                    .prepare("select id from music_playlists where rowid = ?1 and owner_id = ?2")?;
                let mut rows = stmt.query(rusqlite::params![list_id, owner2])?;
                match rows.next()? {
                    Some(r) => Ok(opt_str(r, "id")?),
                    None => Ok(None),
                }
            })
            .await
            .ok()
            .flatten();
        playlist_uuid = hit.unwrap_or_default();
        if playlist_uuid.is_empty() {
            return json_ok(json!({
                "items": [],
                "pagination": pagination_of(0, page, page_size),
                "filters": null,
                "validPaths": [],
            }));
        }
    }

    let (from_base, where_base, base_vals): (String, String, Vec<SqlValue>) =
        if !playlist_uuid.is_empty() {
            let w = format!("{where_sql} and pi.playlist_id = ?");
            let mut v = wvals.clone();
            v.push(SqlValue::Text(playlist_uuid.clone()));
            (
                "music_playlist_items pi join music_tracks t on t.id = pi.track_id \
             join music_libraries l on l.id = t.library_id"
                    .to_string(),
                w,
                v,
            )
        } else {
            (
                "music_tracks t join music_libraries l on l.id = t.library_id".to_string(),
                where_sql.clone(),
                wvals.clone(),
            )
        };

    let (expr, _expr_key) = match sort_key.as_str() {
        "artist" => ("coalesce(t.artist, '')", "artist"),
        "album" => ("coalesce(t.album, '')", "album"),
        "year" => ("coalesce(t.year, 0)", "year"),
        "duration" => ("coalesce(t.duration, 0)", "duration"),
        "track_no" => ("coalesce(t.track_no, 0)", "track_no"),
        "ctime" => ("t.created_at", "ctime"),
        "mtime" => ("t.mtime", "mtime"),
        "favorite_time" => ("t.created_at", "favorite_time"),
        _ => ("t.title", "title"),
    };
    let dir = if desc { "desc" } else { "asc" };
    let rank = music_search_rank(TRACK_SEARCH_COLS, &search);
    let (rank_prefix, rank_vals): (String, Vec<SqlValue>) = match &rank {
        Some((sql, vals)) => (format!("{sql}, "), vals.clone()),
        None => (String::new(), Vec::new()),
    };

    let dedupe = to_int(body.get("dedupe"), 0) == 1;
    let hot_mode = sort_key == "hot";
    let artist_name = if artists.len() == 1 {
        artists[0].clone()
    } else {
        String::new()
    };

    // ---------- 分支 1：去重 / 热度（内存排序）
    if !is_history && (dedupe || (hot_mode && !artist_name.is_empty())) {
        let sql = format!(
            "select t.rowid as index_id, t.*, l.root_path, \
                    (select count(*) from music_plays p where p.item_id = t.id) as play_count \
               from {from_base} where {where_base}"
        );
        let rows_res: Result<Vec<CompatTrackRow>, _> = state
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare(&sql)?;
                let mut rows = stmt.query(rusqlite::params_from_iter(base_vals.iter()))?;
                let mut out = Vec::new();
                while let Some(r) = rows.next()? {
                    out.push(CompatTrackRow::from_row(r)?);
                }
                Ok(out)
            })
            .await;
        let rows = match rows_res {
            Ok(v) => v,
            Err(e) => return super::routes::internal(&rid_of(&req), e),
        };
        let mut list = if dedupe { dedupe_by_title(rows) } else { rows };
        let mut hot_source_label = "local".to_string();
        let top: Option<HashMap<String, LastfmTopTrack>> = if hot_mode {
            let res = artist_top_tracks(&state, &artist_name, 100).await;
            let mut items = res.items;
            if !items.is_empty() {
                hot_source_label = "lastfm".to_string();
            } else if res.configured {
                // 已配置 Last.fm Key 但上游拒绝读数据（403 Pro Required）时走备用热度源，
                // 避免「按热度」退化成没有意义的标题顺序；未配置 Key 时保持旧语义（本地播放量）。
                let (alt, source_label) =
                    super::lastfm::artist_top_tracks_fallback_ex(&state, &artist_name, 100).await;
                if !alt.is_empty() {
                    items = alt;
                    if !source_label.is_empty() {
                        hot_source_label = source_label;
                    }
                }
            }
            Some(rank_map(&items))
        } else {
            None
        };
        let hot_of = |r: &CompatTrackRow| -> Option<LastfmTopTrack> {
            let m = top.as_ref()?;
            if m.is_empty() {
                return None;
            }
            m.get(&norm_track_name(r.title.as_deref().unwrap_or("")))
                .cloned()
        };
        list.sort_by(|a, b| cmp_tracks(a, b, &sort_key, desc, &hot_of));
        let total = list.len() as i64;
        let page_rows: Vec<CompatTrackRow> = list
            .into_iter()
            .skip(offset.max(0) as usize)
            .take(page_size as usize)
            .collect();
        let favs = favorite_ids(&state, &owner).await;
        let items: Vec<Value> = page_rows
            .iter()
            .map(|r| {
                let fav = favs.contains(&r.id);
                if slim {
                    to_slim_track(r, fav)
                } else {
                    let hot = HotExtra {
                        play_count: r.play_count.unwrap_or(0),
                        hot: hot_of(r),
                    };
                    to_compat_track(r, fav, Some(&hot))
                }
            })
            .collect();
        let hot_source = hot_source_label;
        return json_ok(json!({
            "items": items,
            "pagination": pagination_of(total, page, page_size),
            "filters": null,
            "validPaths": [],
            "hot_source": hot_source,
        }));
    }

    // ---------- 分支 2/3：SQL 分页
    let count_sql = format!("select count(*) as n from {from_base} where {where_base}");
    let count_vals = base_vals.clone();
    let total_res = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&count_sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(count_vals.iter()))?;
            let n = match rows.next()? {
                Some(r) => opt_i64(r, "n")?.unwrap_or(0),
                None => 0,
            };
            Ok(n)
        })
        .await;
    let total = match total_res {
        Ok(n) => n,
        Err(e) => return super::routes::internal(&rid_of(&req), e),
    };

    let rows_res: Result<Vec<CompatTrackRow>, _> = if is_history {
        let sql = format!(
            "select t.rowid as index_id, t.*, l.root_path, max(p.played_at) as last_played \
               from music_tracks t \
               join music_libraries l on l.id = t.library_id \
               join music_plays p on p.item_id = t.id and p.owner_id = ? \
              where {where_sql} group by t.id \
              order by {rank_prefix}last_played {dir} limit ? offset ?"
        );
        let mut vals: Vec<SqlValue> = vec![SqlValue::Text(owner.clone())];
        vals.extend(wvals.clone());
        vals.extend(rank_vals.clone());
        vals.push(SqlValue::Integer(page_size));
        vals.push(SqlValue::Integer(offset));
        state
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare(&sql)?;
                let mut rows = stmt.query(rusqlite::params_from_iter(vals.iter()))?;
                let mut out = Vec::new();
                while let Some(r) = rows.next()? {
                    out.push(CompatTrackRow::from_row(r)?);
                }
                Ok(out)
            })
            .await
    } else {
        let order_sql = if sort_key == "album_order" {
            "coalesce(t.album, '') asc, coalesce(t.track_no, 0) asc, t.title asc".to_string()
        } else {
            format!("{expr} {dir}")
        };
        let sql = format!(
            "select t.rowid as index_id, t.*, l.root_path from {from_base} where {where_base} \
              order by {rank_prefix}{order_sql}, t.id asc limit ? offset ?"
        );
        let mut vals: Vec<SqlValue> = base_vals.clone();
        vals.extend(rank_vals.clone());
        vals.push(SqlValue::Integer(page_size));
        vals.push(SqlValue::Integer(offset));
        state
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare(&sql)?;
                let mut rows = stmt.query(rusqlite::params_from_iter(vals.iter()))?;
                let mut out = Vec::new();
                while let Some(r) = rows.next()? {
                    out.push(CompatTrackRow::from_row(r)?);
                }
                Ok(out)
            })
            .await
    };
    let rows = match rows_res {
        Ok(v) => v,
        Err(e) => return super::routes::internal(&rid_of(&req), e),
    };
    let favs = favorite_ids(&state, &owner).await;
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            let fav = favs.contains(&r.id);
            if slim {
                to_slim_track(r, fav)
            } else {
                to_compat_track(r, fav, None)
            }
        })
        .collect();
    json_ok(json!({
        "items": items,
        "pagination": pagination_of(total, page, page_size),
        "filters": null,
        "validPaths": [],
    }))
}

async fn compat_list_count(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let sources = as_string_array(pick(&body, &["sourceList", "source_list"]));
    let vis = visibility_of(&state.config, &payload_of(&req));
    let (vis_sql, vis_vals) = path_where(&vis, "rel_path");
    let mut where_sql = format!("1 = 1 and ({vis_sql})");
    let mut vals: Vec<SqlValue> = vis_vals;
    if !sources.is_empty() {
        let lib_ids = library_ids_of_sources(&state, &sources).await;
        if lib_ids.is_empty() {
            where_sql.push_str(" and 1 = 0");
        } else {
            let (eq, ev) = any_eq("library_id", &lib_ids);
            where_sql.push_str(&format!(" and ({eq})"));
            vals.extend(ev);
        }
    }
    let sql = format!("select count(*) as n from music_tracks t where {where_sql}");
    let res = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(vals.iter()))?;
            let n = match rows.next()? {
                Some(r) => opt_i64(r, "n")?.unwrap_or(0),
                None => 0,
            };
            Ok(n)
        })
        .await;
    match res {
        Ok(n) => json_ok(json!({ "songs": n })),
        Err(e) => super::routes::internal(&rid_of(&req), e),
    }
}

async fn compat_detail(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let file_path = norm_slashes(str_or(pick(&body, &["file_path", "filePath"]), "").trim());
    let index_id = to_int(pick(&body, &["index_id", "indexId"]), 0);
    let row: Option<CompatTrackRow> = if index_id > 0 {
        state
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare(
                    "select t.rowid as index_id, t.*, l.root_path \
                       from music_tracks t join music_libraries l on l.id = t.library_id \
                      where t.rowid = ?1",
                )?;
                let mut rows = stmt.query(rusqlite::params![index_id])?;
                match rows.next()? {
                    Some(r) => Ok(Some(CompatTrackRow::from_row(r)?)),
                    None => Ok(None),
                }
            })
            .await
            .ok()
            .flatten()
    } else if !file_path.is_empty() {
        find_track_row(&state, &file_path).await
    } else {
        None
    };
    let Some(row) = row else {
        return json_ok(json!({}));
    };
    let owner = owner_of(&req);
    let favs = favorite_ids(&state, &owner).await;
    let item = to_compat_track(&row, favs.contains(&row.id), None);
    let mut lyrics = String::new();
    if let Ok(abs) = resolve_any_path(&files_root(), Some(&row.rel_path))
        && std::path::Path::new(&abs).exists()
    {
        let res = read_lyrics(&abs, None).await;
        lyrics = lrc_text_of(&res);
    }
    let mut out: Map<String, Value> = match item.clone() {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    out.insert("item".into(), item);
    out.insert("lyrics".into(), json!(lyrics));
    json_ok(Value::Object(out))
}

async fn compat_delete(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let paths = norm_slashes_list(body.get("paths")).await;
    if paths.is_empty() {
        return json_ok(json!({ "ok": true, "affected": 0 }));
    }
    let mut affected = 0i64;
    for rel in &paths {
        let Some(row) = find_track_row(&state, rel).await else {
            continue;
        };
        let id = row.id.clone();
        let res = state
            .db
            .write(move |tx| {
                tx.execute(
                    "delete from music_playlist_items where track_id = ?1",
                    rusqlite::params![id],
                )?;
                tx.execute(
                    "delete from music_favorites where item_id = ?1",
                    rusqlite::params![id],
                )?;
                tx.execute(
                    "delete from music_plays where item_id = ?1",
                    rusqlite::params![id],
                )?;
                tx.execute(
                    "delete from music_tracks where id = ?1",
                    rusqlite::params![id],
                )?;
                Ok(())
            })
            .await;
        if let Err(e) = res {
            return super::routes::internal(&rid_of(&req), e);
        }
        affected += 1;
    }
    json_ok(json!({
        "ok": true,
        "affected": affected,
        "recycled": to_int(body.get("recycle"), 0) == 1,
    }))
}

// ---------------------------------------------------------------- 专辑 / 艺人聚合

async fn aggregate(
    state: &Arc<KernelState>,
    col: &'static str,
    body: &Value,
) -> Result<Value, String> {
    let page = to_int(body.get("page"), 1).max(1);
    let page_size = to_int(pick(body, &["page_size", "pageSize"]), 30).clamp(1, 1000);
    let offset = (page - 1) * page_size;
    let search = str_or(body.get("search"), "").trim().to_string();
    let sources = as_string_array(pick(body, &["sourceList", "source_list"]));
    let sort_key = str_or(pick(body, &["sort_by", "sortBy"]), "").to_lowercase();
    let desc = str_or(pick(body, &["sort_order", "sortOrder"]), "").to_lowercase() == "desc";

    let mut where_sql = format!("{col} is not null and {col} != ''");
    let mut wvals: Vec<SqlValue> = Vec::new();
    if !search.is_empty()
        && let Some((sw, sv)) = music_search_where(&[col], &search)
    {
        where_sql.push_str(&format!(" and {sw}"));
        wvals.extend(sv);
    }
    if !sources.is_empty() {
        let lib_ids = library_ids_of_sources(state, &sources).await;
        if lib_ids.is_empty() {
            where_sql.push_str(" and 1 = 0");
        } else {
            let (eq, ev) = any_eq("library_id", &lib_ids);
            where_sql.push_str(&format!(" and ({eq})"));
            wvals.extend(ev);
        }
    }
    let count_sql = format!(
        "select count(*) as n from (select {col} as k from music_tracks where {where_sql} group by {col})"
    );
    let wv1 = wvals.clone();
    let total: i64 = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&count_sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(wv1.iter()))?;
            let n = match rows.next()? {
                Some(r) => opt_i64(r, "n")?.unwrap_or(0),
                None => 0,
            };
            Ok(n)
        })
        .await
        .map_err(|e| e.to_string())?;

    let order = if sort_key == "count" || sort_key == "tracks" {
        format!("count(*) {}, {col} asc", if desc { "desc" } else { "asc" })
    } else {
        format!("{col} {}", if desc { "desc" } else { "asc" })
    };
    let sql = format!(
        "select {col} as name, count(*) as tracks, min(rel_path) as first_file_path \
           from music_tracks where {where_sql} group by {col} order by {order} limit ? offset ?"
    );
    let mut vals = wvals;
    vals.push(SqlValue::Integer(page_size));
    vals.push(SqlValue::Integer(offset));
    let rows = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(vals.iter()))?;
            let mut out: Vec<(String, String, i64)> = Vec::new();
            while let Some(r) = rows.next()? {
                out.push((
                    opt_str(r, "name")?.unwrap_or_default(),
                    opt_str(r, "first_file_path")?.unwrap_or_default(),
                    opt_i64(r, "tracks")?.unwrap_or(0),
                ));
            }
            Ok(out)
        })
        .await
        .map_err(|e| e.to_string())?;
    let items: Vec<Value> = rows
        .into_iter()
        .filter(|(name, _, _)| !name.is_empty())
        .map(|(name, first, tracks)| {
            json!({
                "key_type": col,
                "name": name,
                "first_file_path": first,
                "index_count": tracks,
            })
        })
        .collect();
    Ok(json!({
        "items": items,
        "pagination": pagination_of(total, page, page_size),
        "validPaths": [],
    }))
}

async fn compat_album_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    match aggregate(&state, "album", &body).await {
        Ok(v) => json_ok(v),
        Err(e) => super::routes::internal(&rid_of(&req), e),
    }
}

async fn compat_artist_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    match aggregate(&state, "artist", &body).await {
        Ok(v) => json_ok(v),
        Err(e) => super::routes::internal(&rid_of(&req), e),
    }
}

async fn compat_album_detail(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let name = str_or(body.get("name"), "").trim().to_string();
    let artist_filter = str_or(body.get("artist"), "").trim().to_string();
    if name.is_empty() {
        return json_ok(json!({ "key_type": "album", "name": "", "found": false }));
    }
    let (where_sql, wvals): (String, Vec<SqlValue>) = if artist_filter.is_empty() {
        (
            String::from("t.album = ?"),
            vec![SqlValue::Text(name.clone())],
        )
    } else {
        (
            String::from("t.album = ? and (t.artist = ? or t.album_artist = ?)"),
            vec![
                SqlValue::Text(name.clone()),
                SqlValue::Text(artist_filter.clone()),
                SqlValue::Text(artist_filter.clone()),
            ],
        )
    };
    let agg_sql = format!(
        "select count(*) as tracks, sum(coalesce(t.duration, 0)) as total_duration, \
                min(nullif(coalesce(t.year, 0), 0)) as year, min(nullif(t.genre, '')) as genre, \
                min(nullif(t.artist, '')) as artist, min(nullif(t.album_artist, '')) as album_artist, \
                min(case when t.has_cover = 1 then t.rel_path end) as cover_path, \
                min(t.rowid) as first_index_id \
           from music_tracks t where {where_sql}"
    );
    let wv1 = wvals.clone();
    let agg_res: Result<Option<AlbumAgg>, _> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&agg_sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(wv1.iter()))?;
            match rows.next()? {
                Some(r) => Ok(Some((
                    opt_i64(r, "tracks")?.unwrap_or(0),
                    opt_i64(r, "total_duration")?,
                    opt_i64(r, "year")?,
                    opt_str(r, "genre")?,
                    opt_str(r, "artist")?,
                    opt_str(r, "album_artist")?,
                    opt_str(r, "cover_path")?,
                    opt_i64(r, "first_index_id")?,
                ))),
                None => Ok(None),
            }
        })
        .await;
    let agg = match agg_res {
        Ok(v) => v,
        Err(e) => return super::routes::internal(&rid_of(&req), e),
    };
    let Some((
        tracks,
        total_duration,
        year,
        genre,
        artist,
        album_artist,
        cover_path,
        first_index_id,
    )) = agg
    else {
        return json_ok(json!({ "key_type": "album", "name": name, "found": false }));
    };
    if tracks == 0 {
        return json_ok(json!({ "key_type": "album", "name": name, "found": false }));
    }
    let any_sql = format!(
        "select t.rel_path from music_tracks t where {where_sql} \
          order by t.has_cover desc, t.track_no asc, t.title asc limit 1"
    );
    let any_path: Option<String> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&any_sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(wvals.iter()))?;
            match rows.next()? {
                Some(r) => Ok(opt_str(r, "rel_path")?),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    let album_artist_out = [
        album_artist,
        artist,
        Some(artist_filter.clone()),
        Some(String::new()),
    ]
    .into_iter()
    .flatten()
    .find(|s| !s.is_empty())
    .unwrap_or_default();
    let crowd = album_crowd(&state, &album_artist_out, &name).await;
    let cover = [cover_path, any_path]
        .into_iter()
        .flatten()
        .find(|s| !s.is_empty())
        .unwrap_or_default();
    json_ok(json!({
        "key_type": "album",
        "name": name,
        "found": true,
        "artist": album_artist_out,
        "cover_path": cover,
        "track_count": tracks,
        "total_duration": (total_duration.unwrap_or(0) as f64 / 1000.0).round() as i64,
        "year": year_str(year),
        "genre": genre.unwrap_or_default(),
        "first_index_id": first_index_id.unwrap_or(0),
        "crowd": crowd.to_json(),
    }))
}

async fn compat_artist_detail(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let name = str_or(body.get("name"), "").trim().to_string();
    if name.is_empty() {
        return json_ok(json!({ "key_type": "artist", "name": "", "found": false }));
    }
    let agg_sql = "select count(*) as tracks, sum(coalesce(t.duration, 0)) as total_duration, \
                          min(nullif(t.genre, '')) as genre, \
                          min(case when t.has_cover = 1 then t.rel_path end) as cover_path \
                     from music_tracks t where t.artist = ?1 or t.album_artist = ?1";
    let name1 = name.clone();
    let agg: Option<ArtistAgg> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(agg_sql)?;
            let mut rows = stmt.query(rusqlite::params![name1])?;
            match rows.next()? {
                Some(r) => Ok(Some((
                    opt_i64(r, "tracks")?.unwrap_or(0),
                    opt_i64(r, "total_duration")?,
                    opt_str(r, "genre")?,
                    opt_str(r, "cover_path")?,
                ))),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    let Some((tracks, total_duration, genre, cover_path)) = agg else {
        return json_ok(json!({ "key_type": "artist", "name": name, "found": false }));
    };
    if tracks == 0 {
        return json_ok(json!({ "key_type": "artist", "name": name, "found": false }));
    }
    let name2 = name.clone();
    let any_path: Option<String> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select t.rel_path from music_tracks t \
                  where t.artist = ?1 or t.album_artist = ?1 \
                  order by t.has_cover desc, t.year desc, t.title asc limit 1",
            )?;
            let mut rows = stmt.query(rusqlite::params![name2])?;
            match rows.next()? {
                Some(r) => Ok(opt_str(r, "rel_path")?),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    let name3 = name.clone();
    let albums: Vec<ArtistAlbumRow> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select t.album as name, count(*) as tracks, \
                        min(nullif(coalesce(t.year, 0), 0)) as year, \
                        min(case when t.has_cover = 1 then t.rel_path end) as cover_path, \
                        min(t.rel_path) as first_path \
                   from music_tracks t \
                  where (t.artist = ?1 or t.album_artist = ?1) \
                    and t.album is not null and t.album != '' \
                  group by t.album order by year desc, name asc limit 200",
            )?;
            let mut rows = stmt.query(rusqlite::params![name3])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push((
                    opt_str(r, "name")?.unwrap_or_default(),
                    opt_i64(r, "tracks")?.unwrap_or(0),
                    opt_i64(r, "year")?,
                    opt_str(r, "cover_path")?,
                    opt_str(r, "first_path")?,
                ));
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let crowd = artist_crowd(&state, &name).await;
    let cover = [cover_path, any_path]
        .into_iter()
        .flatten()
        .find(|s| !s.is_empty())
        .unwrap_or_default();
    let album_count = albums.len() as i64;
    let album_items: Vec<Value> = albums
        .into_iter()
        .map(|(aname, tracks, year, cover_path, first_path)| {
            let c = [cover_path, first_path]
                .into_iter()
                .flatten()
                .find(|s| !s.is_empty())
                .unwrap_or_default();
            json!({
                "name": aname,
                "cover_path": c,
                "year": year_str(year),
                "index_count": tracks,
            })
        })
        .collect();
    json_ok(json!({
        "key_type": "artist",
        "name": name,
        "found": true,
        "cover_path": cover,
        "track_count": tracks,
        "album_count": album_count,
        "total_duration": (total_duration.unwrap_or(0) as f64 / 1000.0).round() as i64,
        "genre": genre.unwrap_or_default(),
        "albums": album_items,
        "crowd": crowd.to_json(),
    }))
}

// ---------------------------------------------------------------- Last.fm

fn mask_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= 8 {
        "*".repeat(chars.len())
    } else {
        let head: String = chars[..4].iter().collect();
        let tail: String = chars[chars.len() - 4..].iter().collect();
        format!("{head}****{tail}")
    }
}

fn lastfm_config_body(
    api_key: &str,
    secret: &str,
    account: Option<&super::lastfm::LastfmAccount>,
) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("configured".into(), json!(!api_key.is_empty()));
    m.insert(
        "api_key_masked".into(),
        json!(if api_key.is_empty() {
            String::new()
        } else {
            mask_key(api_key)
        }),
    );
    m.insert("secret_configured".into(), json!(!secret.is_empty()));
    m.insert("linked".into(), json!(account.is_some()));
    m.insert(
        "username".into(),
        json!(account.map(|a| a.user_name.clone()).unwrap_or_default()),
    );
    m
}

async fn lastfm_config_get(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let (api_key, secret) = lastfm_creds(&state).await;
    let owner = owner_of(&req);
    let account = lastfm_account_of(&state, &owner).await;
    let mut m = lastfm_config_body(&api_key, &secret, account.as_ref());
    m.insert("cache_ttl_artist".into(), json!(7 * 24 * 3600));
    m.insert("cache_ttl_album".into(), json!(24 * 3600));
    json_ok(Value::Object(m))
}

async fn lastfm_config_set(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let key = str_or(pick(&body, &["api_key", "apiKey"]), "")
        .trim()
        .to_string();
    let secret = str_or(pick(&body, &["api_secret", "apiSecret"]), "")
        .trim()
        .to_string();
    if has_any(&body, &["api_key", "apiKey"]) {
        write_music_setting(&state, SETTING_LASTFM_KEY, &key).await;
    }
    if has_any(&body, &["api_secret", "apiSecret"]) {
        write_music_setting(&state, SETTING_LASTFM_SECRET, &secret).await;
    }
    let (api_key, secret) = lastfm_creds(&state).await;
    let owner = owner_of(&req);
    let account = lastfm_account_of(&state, &owner).await;
    json_ok(Value::Object(lastfm_config_body(
        &api_key,
        &secret,
        account.as_ref(),
    )))
}

async fn lastfm_test(State(state): State<Arc<KernelState>>, _req: Request) -> Response {
    let (api_key, _secret) = lastfm_creds(&state).await;
    if api_key.is_empty() {
        return json_ok(
            json!({ "ok": false, "reason": "no_key", "message": "还没有填写 API Key" }),
        );
    }
    let probe = artist_top_tracks(&state, "Coldplay", 3).await;
    if let Some(err) = probe.error {
        return json_ok(json!({ "ok": false, "reason": "upstream", "message": err }));
    }
    let samples: Vec<String> = probe.items.iter().map(|t| t.name.clone()).collect();
    json_ok(json!({ "ok": !probe.items.is_empty(), "samples": samples }))
}

async fn lastfm_cache_clear(State(state): State<Arc<KernelState>>, _req: Request) -> Response {
    let removed = clear_lastfm_cache(&state).await;
    json_ok(json!({ "ok": true, "removed": removed }))
}

async fn lastfm_link_start(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let start = lastfm_auth_start(&state).await;
    if !start.ok
        || start.token.as_deref().unwrap_or("").is_empty()
        || start.url.as_deref().unwrap_or("").is_empty()
    {
        return json_ok(json!({
            "ok": false,
            "error": start.error.unwrap_or_else(|| "auth_failed".to_string()),
        }));
    }
    let token = start.token.unwrap_or_default();
    let url = start.url.unwrap_or_default();
    let owner = owner_of(&req);
    save_pending_token(&state, &token, &owner).await;
    json_ok(json!({ "ok": true, "url": url, "token": token }))
}

const CALLBACK_CSS: &str = "<style>body{font-family:-apple-system,\"Segoe UI\",sans-serif;display:flex;min-height:100vh;\n\
align-items:center;justify-content:center;margin:0;background:#f6f7f9;color:#1b1b1f}\n\
.card{background:#fff;padding:36px 44px;border-radius:16px;box-shadow:0 8px 30px rgba(0,0,0,.08);\n\
text-align:center;max-width:520px}h2{margin:0 0 12px;font-size:20px}\n\
p{margin:0;color:#5b5b66;line-height:1.7}</style>";

fn callback_html(ok: bool, message: &str) -> String {
    format!(
        "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\">\n\
<title>Last.fm 绑定{}</title>\n{CALLBACK_CSS}</head><body><div class=\"card\">\n\
<h2>{}</h2>\n\
<p>{message}</p><p style=\"margin-top:14px\">可以关闭这个页面，回到 ColaNasOs。</p>\n\
</div></body></html>",
        if ok { "成功" } else { "失败" },
        if ok {
            "✅ Last.fm 已绑定"
        } else {
            "⚠️ 绑定失败"
        },
    )
}

fn callback_done(wants_json: bool, ok: bool, message: &str, user_name: &str) -> Response {
    if wants_json {
        return json_ok(json!({ "ok": ok, "message": message, "username": user_name }));
    }
    (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        callback_html(ok, message),
    )
        .into_response()
}

async fn lastfm_link_callback(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let q = parse_query(req.uri().query());
    let token = super::routes::query_str_val(&q, "token").trim().to_string();
    let wants_json = super::routes::query_str_val(&q, "format").to_lowercase() == "json";
    if token.is_empty() {
        return callback_done(wants_json, false, "回调缺少 token 参数。", "");
    }
    let owner_id = take_pending_token(&state, &token).await;
    if owner_id.is_empty() {
        return callback_done(
            wants_json,
            false,
            "这个授权链接已失效，请回到设置页重新点「绑定」。",
            "",
        );
    }
    let session = lastfm_auth_session(&state, &token).await;
    let Some(sk) = session.session_key.clone().filter(|s| !s.is_empty()) else {
        let msg = format!(
            "换取 session 失败：{}",
            session
                .error
                .clone()
                .unwrap_or_else(|| "unknown".to_string())
        );
        return callback_done(wants_json, false, &msg, "");
    };
    if !session.ok {
        let msg = format!(
            "换取 session 失败：{}",
            session
                .error
                .clone()
                .unwrap_or_else(|| "unknown".to_string())
        );
        return callback_done(wants_json, false, &msg, "");
    }
    let uname = session.user_name.clone().unwrap_or_default();
    save_lastfm_account(&state, &owner_id, &sk, &uname).await;
    tracing::info!(owner_id = %owner_id, username = %uname, "music.lastfm.linked");
    let shown = if uname.is_empty() {
        "(未知)"
    } else {
        uname.as_str()
    };
    let msg = format!("绑定账号：{shown}。以后听歌会自动同步播放记录。");
    callback_done(wants_json, true, &msg, &uname)
}

async fn lastfm_link_complete(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let token = str_or(body.get("token"), "").trim().to_string();
    if token.is_empty() {
        return json_ok(json!({ "ok": false, "reason": "no_token" }));
    }
    let me = owner_of(&req);
    let pending_owner = peek_pending_token(&state, &token).await;
    if pending_owner.is_empty() {
        return json_ok(json!({ "ok": false, "reason": "token_expired" }));
    }
    if pending_owner != me {
        return json_ok(json!({ "ok": false, "reason": "token_mismatch" }));
    }
    let session = lastfm_auth_session(&state, &token).await;
    let Some(sk) = session.session_key.clone().filter(|s| !s.is_empty()) else {
        return json_ok(json!({
            "ok": false,
            "reason": session.error.unwrap_or_else(|| "auth_failed".to_string()),
        }));
    };
    if !session.ok {
        return json_ok(json!({
            "ok": false,
            "reason": session.error.unwrap_or_else(|| "auth_failed".to_string()),
        }));
    }
    let uname = session.user_name.clone().unwrap_or_default();
    save_lastfm_account(&state, &me, &sk, &uname).await;
    take_pending_token(&state, &token).await;
    tracing::info!(owner_id = %me, username = %uname, "music.lastfm.linked.via-complete");
    json_ok(json!({ "ok": true, "username": uname }))
}

fn invalid_token_error(err: &str) -> bool {
    let low = err.to_lowercase();
    low.contains("has not been issued") || low.contains("invalid token")
}

async fn lastfm_link_resume(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let me = owner_of(&req);
    if let Some(existing) = lastfm_account_of(&state, &me).await {
        return json_ok(json!({ "ok": true, "linked": true, "username": existing.user_name }));
    }
    let me2 = me.clone();
    let rows: Vec<String> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select key from music_settings \
                  where key like 'lastfm.pending.%' and value = ?1 \
                  order by updated_at desc limit 5",
            )?;
            let mut rows = stmt.query(rusqlite::params![me2])?;
            let mut out: Vec<String> = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(opt_str(r, "key")?.unwrap_or_default());
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let mut last_error = String::new();
    for key in &rows {
        let token = key
            .strip_prefix("lastfm.pending.")
            .unwrap_or("")
            .to_string();
        let session = lastfm_auth_session(&state, &token).await;
        let sk = session.session_key.clone().filter(|s| !s.is_empty());
        if !session.ok || sk.is_none() {
            last_error = session.error.clone().unwrap_or_default();
            if invalid_token_error(&last_error) {
                take_pending_token(&state, &token).await;
            }
            continue;
        }
        let sk = sk.unwrap_or_default();
        let uname = session.user_name.clone().unwrap_or_default();
        save_lastfm_account(&state, &me, &sk, &uname).await;
        take_pending_token(&state, &token).await;
        tracing::info!(owner_id = %me, username = %uname, "music.lastfm.linked.via-resume");
        return json_ok(json!({ "ok": true, "linked": true, "username": uname }));
    }
    let mut m = Map::new();
    m.insert("ok".into(), json!(false));
    m.insert("linked".into(), json!(false));
    m.insert(
        "reason".into(),
        json!(if rows.is_empty() {
            "no_pending"
        } else {
            "not_authorized"
        }),
    );
    if !last_error.is_empty() {
        m.insert("detail".into(), json!(last_error));
    }
    json_ok(Value::Object(m))
}

async fn lastfm_link_unlink(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let me = owner_of(&req);
    unlink_lastfm_account(&state, &me).await;
    json_ok(json!({ "ok": true, "linked": false }))
}

async fn lastfm_link_status(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let me = owner_of(&req);
    let account = lastfm_account_of(&state, &me).await;
    json_ok(json!({
        "linked": account.is_some(),
        "username": account.map(|a| a.user_name).unwrap_or_default(),
    }))
}

fn ts_or_now(v: Option<&Value>) -> f64 {
    let n = js_number(v);
    if n.is_finite() && n != 0.0 {
        n
    } else {
        (crate::video::util::now_secs()) as f64
    }
}

async fn lastfm_scrobble_route(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let me = owner_of(&req);
    let Some(account) = lastfm_account_of(&state, &me).await else {
        return json_ok(json!({ "ok": false, "reason": "not_linked" }));
    };
    let artist = str_or(body.get("artist"), "").trim().to_string();
    let track = str_or(body.get("track"), "").trim().to_string();
    if artist.is_empty() || track.is_empty() {
        return json_ok(json!({ "ok": false, "reason": "bad_params" }));
    }
    let ts = ts_or_now(body.get("timestamp"));
    let album = str_or(body.get("album"), "").trim().to_string();
    let album_opt = if album.is_empty() { None } else { Some(album) };
    let dur = js_number(body.get("duration"));
    let dur_opt = if dur.is_finite() && dur != 0.0 {
        Some(dur)
    } else {
        None
    };
    let result = lastfm_scrobble(
        &state,
        &account.session_key,
        &artist,
        &track,
        album_opt.as_deref(),
        ts,
        dur_opt,
    )
    .await;
    if !result.ok {
        tracing::warn!(error = ?result.error, "music.lastfm.scrobble failed");
    }
    json_ok(result.to_json())
}

async fn lastfm_now_playing_route(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = colanas_http::body_json(&req);
    let me = owner_of(&req);
    let Some(account) = lastfm_account_of(&state, &me).await else {
        return json_ok(json!({ "ok": false, "reason": "not_linked" }));
    };
    let artist = str_or(body.get("artist"), "").trim().to_string();
    let track = str_or(body.get("track"), "").trim().to_string();
    if artist.is_empty() || track.is_empty() {
        return json_ok(json!({ "ok": false, "reason": "bad_params" }));
    }
    let album = str_or(body.get("album"), "").trim().to_string();
    let album_opt = if album.is_empty() { None } else { Some(album) };
    let dur = js_number(body.get("duration"));
    let dur_opt = if dur.is_finite() && dur != 0.0 {
        Some(dur)
    } else {
        None
    };
    let ok = lastfm_now_playing(
        &state,
        &account.session_key,
        &artist,
        &track,
        album_opt.as_deref(),
        dur_opt,
    )
    .await;
    json_ok(json!({ "ok": ok }))
}

// ---------------------------------------------------------------- 注册

pub(super) fn register_metas(state: &KernelState) {
    let m = |method: &str, path: &str, meta: RouteMeta| state.register_meta(method, path, meta);
    let r = || hidden_meta("music:read");
    let w = || hidden_meta("music:write");
    m("POST", "/api/v1/music/compat/list", r());
    m("POST", "/api/v1/music/compat/list/count", r());
    m("POST", "/api/v1/music/compat/detail", r());
    m("POST", "/api/v1/music/compat/delete", w());
    m("POST", "/api/v1/music/compat/album/list", r());
    m("POST", "/api/v1/music/compat/artist/list", r());
    m("POST", "/api/v1/music/compat/album/detail", r());
    m("POST", "/api/v1/music/compat/artist/detail", r());
    m("GET", "/api/v1/music/compat/lastfm/config", r());
    m("POST", "/api/v1/music/compat/lastfm/config", w());
    m("POST", "/api/v1/music/compat/lastfm/test", r());
    m("POST", "/api/v1/music/compat/lastfm/cache/clear", w());
    m("POST", "/api/v1/music/compat/lastfm/link/start", r());
    m(
        "GET",
        "/api/v1/music/compat/lastfm/link/callback",
        RouteMeta::null(),
    );
    m("POST", "/api/v1/music/compat/lastfm/link/complete", w());
    m("POST", "/api/v1/music/compat/lastfm/link/resume", w());
    m("POST", "/api/v1/music/compat/lastfm/link/unlink", w());
    m("GET", "/api/v1/music/compat/lastfm/link/status", r());
    m("POST", "/api/v1/music/compat/lastfm/scrobble", w());
    m("POST", "/api/v1/music/compat/lastfm/now-playing", w());
}

pub fn routes(state: &Arc<KernelState>) -> axum::Router<Arc<KernelState>> {
    register_metas(state);
    use axum::routing::{get, post};
    axum::Router::new()
        .route("/api/v1/music/compat/list", post(compat_list))
        .route("/api/v1/music/compat/list/count", post(compat_list_count))
        .route("/api/v1/music/compat/detail", post(compat_detail))
        .route("/api/v1/music/compat/delete", post(compat_delete))
        .route("/api/v1/music/compat/album/list", post(compat_album_list))
        .route("/api/v1/music/compat/artist/list", post(compat_artist_list))
        .route(
            "/api/v1/music/compat/album/detail",
            post(compat_album_detail),
        )
        .route(
            "/api/v1/music/compat/artist/detail",
            post(compat_artist_detail),
        )
        .route(
            "/api/v1/music/compat/lastfm/config",
            get(lastfm_config_get).post(lastfm_config_set),
        )
        .route("/api/v1/music/compat/lastfm/test", post(lastfm_test))
        .route(
            "/api/v1/music/compat/lastfm/cache/clear",
            post(lastfm_cache_clear),
        )
        .route(
            "/api/v1/music/compat/lastfm/link/start",
            post(lastfm_link_start),
        )
        .route(
            "/api/v1/music/compat/lastfm/link/callback",
            get(lastfm_link_callback),
        )
        .route(
            "/api/v1/music/compat/lastfm/link/complete",
            post(lastfm_link_complete),
        )
        .route(
            "/api/v1/music/compat/lastfm/link/resume",
            post(lastfm_link_resume),
        )
        .route(
            "/api/v1/music/compat/lastfm/link/unlink",
            post(lastfm_link_unlink),
        )
        .route(
            "/api/v1/music/compat/lastfm/link/status",
            get(lastfm_link_status),
        )
        .route(
            "/api/v1/music/compat/lastfm/scrobble",
            post(lastfm_scrobble_route),
        )
        .route(
            "/api/v1/music/compat/lastfm/now-playing",
            post(lastfm_now_playing_route),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_key_matches_ts() {
        assert_eq!(mask_key("12345678"), "********");
        assert_eq!(mask_key("abcdefghij"), "abcd****ghij");
        assert_eq!(mask_key(""), "");
    }

    #[test]
    fn version_tags() {
        assert_eq!(version_tag_of("晴天 (Live)"), "live");
        assert_eq!(version_tag_of("alive song"), "");
        assert_eq!(version_tag_of("夜曲 伴奏"), "instrumental");
        assert_eq!(version_tag_of("Song (Acoustic)"), "acoustic");
        assert_eq!(version_tag_of("Song (Remix)"), "remix");
        assert_eq!(version_tag_of("七里香"), "");
    }

    #[test]
    fn pagination_matches_ts() {
        let p = pagination_of(51, 2, 30);
        assert_eq!(p["total"], 51);
        assert_eq!(p["totalPages"], 2);
        assert_eq!(p["hasNextPage"], false);
        assert_eq!(p["hasPrevPage"], true);
        let p0 = pagination_of(0, 1, 30);
        assert_eq!(p0["totalPages"], 0);
        assert_eq!(p0["hasNextPage"], false);
    }

    #[test]
    fn paths_and_ext() {
        assert_eq!(dir_of("a\\b/c.mp3"), "a/b");
        assert_eq!(base_of("a/b/c.MP3"), "c.MP3");
        assert_eq!(ext_of("a/b/c.MP3"), "mp3");
        assert_eq!(dir_of("c.mp3"), "");
        assert_eq!(ext_of("noext"), "");
    }

    #[test]
    fn to_sec_rounds_ms() {
        assert_eq!(to_sec(Some(249_600)), 250);
        assert_eq!(to_sec(Some(249_400)), 249);
        assert_eq!(to_sec(None), 0);
        assert_eq!(to_sec(Some(-500)), 0);
    }

    #[test]
    fn like_of_strips_trailing_slashes() {
        assert_eq!(like_of("a/b///"), "a/b/%");
        assert_eq!(like_of("a\\b\\"), "a/b/%");
    }

    #[test]
    fn dedupe_keeps_newest_and_distinct_versions() {
        let mk = |id: &str, title: &str, artist: &str, mtime: i64| CompatTrackRow {
            id: id.into(),
            title: Some(title.into()),
            artist: Some(artist.into()),
            mtime: Some(mtime),
            created_at: Some(1),
            ..Default::default()
        };
        let rows = vec![
            mk("a", "晴天", "周杰伦", 10),
            mk("b", "晴天", "周杰倫", 20),
            mk("c", "晴天 (Live)", "周杰伦", 5),
            mk("d", "!!!", "x", 5),
        ];
        let out = dedupe_by_title(rows);
        let ids: Vec<&str> = out.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, vec!["b", "c"]);
    }

    #[test]
    fn any_eq_empty_is_false() {
        let (sql, vals) = any_eq("t.artist", &[]);
        assert_eq!(sql, "1 = 0");
        assert!(vals.is_empty());
    }

    #[test]
    fn zh_cmp_near_icu_zh_order() {
        let mut v = vec![
            "Hello",
            "夜曲",
            "晴天",
            "七里香",
            "Someone Like You",
            "25",
            "21",
        ];
        v.sort_by(|a, b| super::zh_cmp(a, b));
        assert_eq!(
            v,
            vec![
                "21",
                "25",
                "七里香",
                "晴天",
                "夜曲",
                "Hello",
                "Someone Like You"
            ]
        );
        assert_eq!(
            super::zh_cmp("晴天", "晴天 (Live)"),
            std::cmp::Ordering::Less
        );
        assert_eq!(super::zh_cmp("周", "周杰伦"), std::cmp::Ordering::Less);
    }
}

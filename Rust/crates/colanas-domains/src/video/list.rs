//! 影视列表与计数（迁移自 `src/modules/video/routes/items.ts` 的
//! `/video/list` 与 `/video/list/count`，及 `image-scope` / `list-cache` / `stale-cleanup` 支撑）。

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::get;
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::js_string;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, params_from_iter};
use serde_json::{Map, Value as Json, json};

use crate::files::fs_root::files_root;
use crate::files::visibility::visibility_of;
use crate::video::image_scope::{
    hide_same_name_image_cond, image_sort_expr, letter_cond, lib_type_of, normalize_rel_path,
    require_root, roots_of, scope_cond, video_media_sort_expr,
};
use crate::video::jp_filter::{jp_tag_cond, resolution_cond};
use crate::video::jp_rank::with_rank;
use crate::video::list_cache::{
    bind_video_list_cache_invalidation, video_list_cache_clear, video_list_cache_get,
    video_list_cache_key, video_list_cache_set,
};
use crate::video::sources::{
    LibraryRow, SourceRow, effective_sources, load_library, offline_cond, offline_smb_prefixes,
    path_where, source_root_cond, sql_i64, sql_text,
};
use crate::video::stale_cleanup::{
    local_dir_available, local_file_available_batch, prune_video_folders, prune_video_rel_paths,
};
use crate::video::util::{
    MediaRow, SortCursor, SortValue, decode_sort_cursor, decode_time_cursor, decode_title_cursor,
    encode_sort_cursor, fts_phrase, like_pattern, opt_i64, opt_json, opt_str, to_item,
};

#[derive(Clone)]
struct ListRow {
    media: MediaRow,
    sort_key: Json,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RowKind {
    Video,
    Image,
}

fn internal(rid: &str, msg: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(msg.to_string()), rid)
}

fn bad_request(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::BadRequest, msg), rid)
}

fn forbidden(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::Forbidden, msg), rid)
}

fn append_cond(
    where_sql: &mut String,
    params: &mut Vec<SqlValue>,
    cond: &str,
    cond_params: Vec<SqlValue>,
) {
    where_sql.push_str(&format!(" and ({cond})"));
    params.extend(cond_params);
}

fn csv_list(raw: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for part in raw.split(',') {
        let v = part.trim();
        if v.is_empty() || !seen.insert(v.to_string()) {
            continue;
        }
        out.push(v.to_string());
        if out.len() >= 40 {
            break;
        }
    }
    out
}

fn sort_value_sql(v: &SortValue) -> SqlValue {
    match v {
        SortValue::Str(s) => sql_text(s),
        SortValue::Num(f) => {
            if f.is_finite() && f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 {
                sql_i64(*f as i64)
            } else {
                SqlValue::Real(*f)
            }
        }
    }
}

fn keyword_cond(kw_raw: &str, prefix: &str) -> Option<(String, Vec<SqlValue>)> {
    if kw_raw.is_empty() {
        return None;
    }
    let keyword = like_pattern(kw_raw);
    let fts = fts_phrase(kw_raw);
    if let Some(f) = fts {
        return Some((
            format!(
                "({prefix}rowid in (select rowid from video_items_fts where video_items_fts match ?) \
                 or coalesce({prefix}search_pinyin, '') like ? escape '\\')"
            ),
            vec![sql_text(&f), sql_text(&keyword)],
        ));
    }
    let cols = [
        "nfo_name",
        "nfo_original_name",
        "title",
        "rel_path",
        "code",
        "nfo_actors",
        "nfo_directors",
        "search_pinyin",
    ];
    let parts: Vec<String> = cols
        .iter()
        .map(|c| format!("coalesce({prefix}{c}, '') like ? escape '\\'"))
        .collect();
    let mut params = Vec::new();
    for _ in 0..cols.len() {
        params.push(sql_text(&keyword));
    }
    Some((format!("({})", parts.join(" or ")), params))
}

fn image_keyword_cond(keyword: &str, with_pinyin: bool) -> (String, Vec<SqlValue>) {
    if with_pinyin {
        (
            "(i.title like ? escape '\\' or i.rel_path like ? escape '\\' \
              or coalesce(i.search_pinyin, '') like ? escape '\\')"
                .to_string(),
            vec![sql_text(keyword), sql_text(keyword), sql_text(keyword)],
        )
    } else {
        (
            "(i.title like ? escape '\\' or i.rel_path like ? escape '\\')".to_string(),
            vec![sql_text(keyword), sql_text(keyword)],
        )
    }
}

fn like_json_cond(
    column: &str,
    values: &[String],
    dirty_names: bool,
) -> Option<(String, Vec<SqlValue>)> {
    if values.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    let mut params = Vec::new();
    for v in values {
        let mut escaped = String::new();
        for c in v.chars() {
            if c == '%' || c == '_' || c == '\\' {
                escaped.push('\\');
            }
            escaped.push(c);
        }
        let exact_sql = format!("coalesce({column}, '') like ? escape '\\'");
        if dirty_names {
            let loose_sql = format!("coalesce({column}, '') like ? escape '\\'");
            parts.push(format!("({exact_sql} or {loose_sql})"));
            params.push(sql_text(&format!("%\"{escaped}\"%")));
            params.push(sql_text(&format!("%\"{escaped} %")));
        } else {
            parts.push(exact_sql);
            params.push(sql_text(&format!("%\"{escaped}\"%")));
        }
    }
    Some((format!("({})", parts.join(" or ")), params))
}

/// `applyFilters`（仅纯视频库列表使用；列名不带别名）
fn apply_filters(
    query: &Map<String, Json>,
    uid: &str,
    source_root: Option<&str>,
    where_sql: &mut String,
    params: &mut Vec<SqlValue>,
) {
    if let Some(root) = source_root.filter(|r| !r.is_empty()) {
        let (c, p) = source_root_cond(root, "rel_path");
        append_cond(where_sql, params, &c, p);
    }
    let years_raw = crate::video::query_str(query, "years");
    let years: Vec<String> = csv_list(&years_raw)
        .into_iter()
        .filter(|v| !v.is_empty() && v.len() <= 4 && v.bytes().all(|b| b.is_ascii_digit()))
        .collect();
    if !years.is_empty() {
        let nums: Vec<i64> = years
            .iter()
            .filter(|v| *v != "0")
            .filter_map(|v| v.parse().ok())
            .collect();
        let want_empty = years.iter().any(|v| v == "0");
        let mut parts: Vec<String> = Vec::new();
        let mut ps: Vec<SqlValue> = Vec::new();
        if !nums.is_empty() {
            let qs = vec!["?"; nums.len()].join(", ");
            parts.push(format!("nfo_year in ({qs})"));
            for n in nums {
                ps.push(sql_i64(n));
            }
        }
        if want_empty {
            parts.push("(nfo_year is null or nfo_year = 0)".to_string());
        }
        if !parts.is_empty() {
            append_cond(where_sql, params, &format!("({})", parts.join(" or ")), ps);
        }
    }
    let genres = csv_list(&crate::video::query_str(query, "genres"));
    let regions = csv_list(&crate::video::query_str(query, "regions"));
    let actor = csv_list(&crate::video::query_str(query, "actor"));
    let director = csv_list(&crate::video::query_str(query, "director"));
    if let Some((c, p)) = like_json_cond("nfo_genres", &genres, false) {
        append_cond(where_sql, params, &c, p);
    }
    if let Some((c, p)) = like_json_cond("nfo_regions", &regions, false) {
        append_cond(where_sql, params, &c, p);
    }
    if let Some((c, p)) = like_json_cond("nfo_actors", &actor, true) {
        append_cond(where_sql, params, &c, p);
    }
    if let Some((c, p)) = like_json_cond("nfo_directors", &director, true) {
        append_cond(where_sql, params, &c, p);
    }

    let watched = crate::video::query_str(query, "watched")
        .trim()
        .to_lowercase();
    if watched == "true" || watched == "1" {
        append_cond(
            where_sql,
            params,
            "exists(select 1 from video_watch w2 where w2.item_id = video_items.id and w2.owner_id = ?)",
            vec![sql_text(uid)],
        );
    } else if watched == "false" || watched == "0" {
        append_cond(
            where_sql,
            params,
            "not exists(select 1 from video_watch w3 where w3.item_id = video_items.id and w3.owner_id = ?)",
            vec![sql_text(uid)],
        );
    }

    let scraped = crate::video::query_str(query, "scraped")
        .trim()
        .to_lowercase();
    if scraped == "true" || scraped == "1" {
        where_sql.push_str(" and coalesce(nfo_name, '') <> ''");
    } else if scraped == "false" || scraped == "0" {
        where_sql.push_str(" and coalesce(nfo_name, '') = ''");
    }

    let flag = crate::video::query_str(query, "flag").trim().to_lowercase();
    match flag.as_str() {
        "4k" => where_sql.push_str(" and is_4k = 1"),
        "hdr" => {
            where_sql.push_str(" and (hdr10 = 1 or hdr10plus = 1 or hlg = 1 or dolby_vision = 1)")
        }
        "atmos" => where_sql.push_str(" and dolby_atmos = 1"),
        "long" => where_sql.push_str(" and coalesce(duration, 0) >= 7200000"),
        _ => {}
    }
    let resolution = crate::video::query_str(query, "resolution");
    if let Some(c) = resolution_cond(&resolution) {
        where_sql.push_str(&format!(" and {c}"));
    }
    let jp_tag = crate::video::query_str(query, "jpTag");
    if let Some(c) = jp_tag_cond(&jp_tag, "rel_path") {
        where_sql.push_str(&format!(" and {c}"));
    }
}

fn image_media_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MediaRow> {
    Ok(MediaRow {
        id: opt_str(row, "id")?.unwrap_or_default(),
        library_id: opt_str(row, "library_id")?.unwrap_or_default(),
        rel_path: opt_str(row, "rel_path")?.unwrap_or_default(),
        title: opt_str(row, "title")?.unwrap_or_default(),
        width: opt_i64(row, "width")?,
        height: opt_i64(row, "height")?,
        size: opt_i64(row, "size")?.unwrap_or(0),
        mtime: opt_i64(row, "mtime")?.unwrap_or(0),
        media_type: Some("image".to_string()),
        taken_at: opt_i64(row, "taken_at")?,
        ..Default::default()
    })
}

fn load_list_rows(
    conn: &Connection,
    sql: &str,
    params: &[SqlValue],
    kind: RowKind,
) -> rusqlite::Result<Vec<ListRow>> {
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.query(params_from_iter(params.iter()))?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let media = match kind {
            RowKind::Video => MediaRow::from_row(r)?,
            RowKind::Image => image_media_row(r)?,
        };
        let sort_key = opt_json(r, "sort_key")?;
        out.push(ListRow { media, sort_key });
    }
    Ok(out)
}

fn sort_page(rows: Vec<ListRow>, limit: usize, extra: usize) -> (Vec<ListRow>, Option<ListRow>) {
    let has_more = rows.len() > extra;
    let page: Vec<ListRow> = rows.into_iter().take(limit).collect();
    let last = if has_more { page.last().cloned() } else { None };
    (page, last)
}

fn cursor_value(v: Option<&Json>) -> Json {
    match v {
        Some(Json::Null) | None => json!(""),
        Some(other) => other.clone(),
    }
}

fn cursor_next(last: Option<&ListRow>, tie_by_mtime: bool) -> Json {
    match last {
        Some(l) => {
            let m = if tie_by_mtime {
                l.media.mtime as f64
            } else {
                0.0
            };
            json!(encode_sort_cursor(
                &cursor_value(Some(&l.sort_key)),
                &l.media.id,
                Some(m)
            ))
        }
        None => Json::Null,
    }
}

fn drop_shared_artwork(rows: &mut [ListRow], min_shared: usize) {
    let mut counter: HashMap<String, usize> = HashMap::new();
    for r in rows.iter() {
        let rel = r.media.rel_path.replace('\\', "/");
        let dir = match rel.rfind('/') {
            Some(pos) => rel[..=pos].to_string(),
            None => String::new(),
        };
        let poster = r
            .media
            .nfo_poster
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_string();
        if dir.is_empty() || poster.is_empty() {
            continue;
        }
        *counter.entry(format!("{dir}\0{poster}")).or_insert(0) += 1;
    }
    for r in rows.iter_mut() {
        let rel = r.media.rel_path.replace('\\', "/");
        let dir = match rel.rfind('/') {
            Some(pos) => rel[..=pos].to_string(),
            None => String::new(),
        };
        let poster = r
            .media
            .nfo_poster
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_string();
        if dir.is_empty() || poster.is_empty() {
            continue;
        }
        if counter
            .get(&format!("{dir}\0{poster}"))
            .copied()
            .unwrap_or(0)
            >= min_shared
        {
            r.media.nfo_poster = None;
            r.media.nfo_thumb = None;
        }
    }
}

fn poster_keys(r: &MediaRow, root: &str) -> Vec<String> {
    let raw = {
        let p = r.nfo_poster.as_deref().unwrap_or("").trim().to_string();
        if p.is_empty() {
            r.nfo_thumb.as_deref().unwrap_or("").trim().to_string()
        } else {
            p
        }
    };
    if raw.is_empty()
        || raw.to_lowercase().starts_with("http://")
        || raw.to_lowercase().starts_with("https://")
    {
        return Vec::new();
    }
    let abs = raw.replace('\\', "/");
    let mut keys = vec![abs.clone()];
    let lower = abs.to_lowercase();
    let lower_root = root.to_lowercase();
    if lower.starts_with(&format!("{lower_root}/")) && abs.len() > root.len() {
        keys.push(abs[root.len() + 1..].to_string());
    }
    keys
}

async fn attach_cover_size(state: &Arc<KernelState>, rows: &mut [ListRow]) -> Result<(), String> {
    let root = files_root()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_string();
    let targets: Vec<(usize, Vec<String>)> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r.media.media_type.as_deref().unwrap_or("video") != "image")
        .map(|(i, r)| (i, poster_keys(&r.media, &root)))
        .filter(|(_, keys)| !keys.is_empty())
        .collect();
    if targets.is_empty() {
        return Ok(());
    }
    let mut seen = HashSet::new();
    let mut rels: Vec<String> = Vec::new();
    for (_, keys) in &targets {
        for k in keys {
            if seen.insert(k.clone()) {
                rels.push(k.clone());
            }
        }
    }
    let library_id = rows[targets[0].0].media.library_id.clone();
    let chunks: Vec<Vec<String>> = rels.chunks(300).map(|c| c.to_vec()).collect();
    let sizes = state
        .db
        .read(move |conn| {
            let mut map: HashMap<String, (i64, i64)> = HashMap::new();
            for chunk in &chunks {
                let qs = vec!["?"; chunk.len()].join(", ");
                let sql = format!(
                    "select rel_path, width, height from image_items where library_id = ? and rel_path in ({qs})"
                );
                let mut ps: Vec<SqlValue> = vec![sql_text(&library_id)];
                ps.extend(chunk.iter().map(|v| sql_text(v)));
                let mut stmt = conn.prepare(&sql)?;
                let mut rs = stmt.query(params_from_iter(ps.iter()))?;
                while let Some(r) = rs.next()? {
                    let w = opt_i64(r, "width")?.unwrap_or(0);
                    let h = opt_i64(r, "height")?.unwrap_or(0);
                    if w > 0 && h > 0 {
                        let key = opt_str(r, "rel_path")?.unwrap_or_default().replace('\\', "/");
                        map.insert(key, (w, h));
                    }
                }
            }
            Ok(map)
        })
        .await
        .map_err(|e| e.to_string())?;
    if sizes.is_empty() {
        return Ok(());
    }
    for (idx, keys) in targets {
        for k in keys {
            if let Some((w, h)) = sizes.get(&k) {
                rows[idx].media.cover_width = Some(*w);
                rows[idx].media.cover_height = Some(*h);
                break;
            }
        }
    }
    Ok(())
}

async fn filter_missing_rows(
    state: &Arc<KernelState>,
    library_id: Option<&str>,
    rows: Vec<ListRow>,
) -> Result<(Vec<ListRow>, usize), String> {
    if rows.is_empty() {
        return Ok((rows, 0));
    }
    let total = rows.len();
    let paths: Vec<String> = rows.iter().map(|r| r.media.rel_path.clone()).collect();
    // 逐行 stat 是阻塞 IO（D/E/F 是机械盘，视频海报批量生成时 60 个文件能卡 2.6s，
    // 还会占住 tokio worker 连带拖慢别的接口）；放到 blocking 线程池分片并行检查。
    let flags: Vec<bool> = if paths.iter().all(|p| p.is_empty()) {
        vec![true; total]
    } else {
        tokio::task::spawn_blocking(move || {
            let n = paths.len();
            let workers = std::thread::available_parallelism()
                .map(|v| v.get())
                .unwrap_or(4)
                .clamp(2, 8)
                .min(n.max(1));
            if n < 8 || workers <= 1 {
                return local_file_available_batch(&paths);
            }
            let chunk_size = n.div_ceil(workers);
            let mut out = vec![true; n];
            std::thread::scope(|s| {
                let mut handles = Vec::new();
                for (ci, chunk) in paths.chunks(chunk_size).enumerate() {
                    let base = ci * chunk_size;
                    let chunk = chunk.to_vec();
                    handles.push(s.spawn(move || (base, local_file_available_batch(&chunk))));
                }
                for h in handles {
                    if let Ok((base, res)) = h.join() {
                        for (i, v) in res.into_iter().enumerate() {
                            if let Some(slot) = out.get_mut(base + i) {
                                *slot = v;
                            }
                        }
                    }
                }
            });
            out
        })
        .await
        .unwrap_or_else(|_| vec![true; total])
    };
    let mut alive: Vec<ListRow> = Vec::new();
    let mut gone: Vec<ListRow> = Vec::new();
    for (r, ok) in rows.into_iter().zip(flags) {
        let ok = r.media.rel_path.is_empty() || ok;
        if ok {
            alive.push(r);
        } else {
            gone.push(r);
        }
    }
    if gone.is_empty() {
        return Ok((alive, 0));
    }
    let Some(lib_id) = library_id.filter(|s| !s.is_empty()) else {
        return Ok((alive, 0));
    };
    let mut video_rels: Vec<String> = Vec::new();
    let mut image_rels: Vec<String> = Vec::new();
    for r in &gone {
        if r.media.rel_path.is_empty() {
            continue;
        }
        if r.media.media_type.as_deref() == Some("image") {
            image_rels.push(r.media.rel_path.clone());
        } else {
            video_rels.push(r.media.rel_path.clone());
        }
    }
    let lid = lib_id.to_string();
    let pruned = state
        .db
        .write(move |tx| Ok(prune_video_rel_paths(tx, &lid, &video_rels, &image_rels)?))
        .await
        .map_err(|e| e.to_string())?;
    Ok((alive, pruned))
}

struct ListEnv {
    lib: Option<LibraryRow>,
    sources: Vec<SourceRow>,
    offline: Vec<String>,
}

/// 纯视频分支的排序表达式（与 SET 里 SORT_KEYS 一一对应）
fn pure_sort_expr(sort_by: &str, uid: &str) -> (String, Vec<SqlValue>) {
    match sort_by {
        "createTime" => ("created_at".to_string(), Vec::new()),
        "viewTime" => (
            "coalesce((select max(p.updated_at) from video_progress p \
              where p.item_id = video_items.id and p.owner_id = ?), 0)"
                .to_string(),
            vec![sql_text(uid)],
        ),
        "year" => ("coalesce(nfo_year, 0)".to_string(), Vec::new()),
        "score" => ("coalesce(nfo_score, 0)".to_string(), Vec::new()),
        "takenTime" => ("mtime".to_string(), Vec::new()),
        "duration" => ("coalesce(duration, 0)".to_string(), Vec::new()),
        _ => (
            "coalesce(nullif(nfo_name, ''), title)".to_string(),
            Vec::new(),
        ),
    }
}

fn is_sort_key(raw: &str) -> bool {
    matches!(
        raw,
        "name" | "createTime" | "viewTime" | "year" | "score" | "takenTime" | "duration"
    )
}

#[allow(clippy::too_many_arguments)]
async fn build_image_rows(
    state: &Arc<KernelState>,
    vis: &crate::files::visibility::Visibility,
    query: &Map<String, Json>,
    library_id: &str,
    lib_type: &str,
    folder_path: &str,
    folder_mode: &str,
    roots: &[String],
    offline: &[String],
    kw_raw: &str,
    media_sort_by: &str,
    media_order: &str,
    media_cur: Option<&SortCursor>,
    tie_by_mtime: bool,
    extra: i64,
) -> Result<Vec<ListRow>, String> {
    let expr = image_sort_expr("i", media_sort_by);
    let mut where_sql = "1 = 1".to_string();
    let mut params: Vec<SqlValue> = Vec::new();
    let (wp, wp_params) = path_where(vis, "i.rel_path");
    append_cond(&mut where_sql, &mut params, &wp, wp_params);
    if !library_id.is_empty() {
        append_cond(
            &mut where_sql,
            &mut params,
            "i.library_id = ?",
            vec![sql_text(library_id)],
        );
    }
    if !folder_mode.is_empty() {
        let (c, p) = scope_cond("i", folder_path, folder_mode, roots);
        append_cond(&mut where_sql, &mut params, &c, p);
    }
    if !kw_raw.is_empty() {
        let keyword = like_pattern(kw_raw);
        let (c, p) = image_keyword_cond(&keyword, true);
        append_cond(&mut where_sql, &mut params, &c, p);
    }
    if !offline.is_empty() {
        let (c, p) = offline_cond(offline, "i.rel_path");
        append_cond(&mut where_sql, &mut params, &c, p);
    }
    let letter = crate::video::query_str(query, "letter");
    if !letter.is_empty() {
        let (c, p) = letter_cond("i", &letter);
        append_cond(&mut where_sql, &mut params, &c, p);
    }
    if lib_type == "mixed" {
        where_sql.push_str(&format!(" and {}", hide_same_name_image_cond("i")));
    }
    if let Some(cur) = media_cur {
        let cmp = if media_order == "asc" { ">" } else { "<" };
        let val = sort_value_sql(&cur.value);
        let idv = sql_text(&cur.id);
        if tie_by_mtime {
            let tb = sort_value_sql(&SortValue::Num(cur.tiebreak));
            where_sql.push_str(&format!(
                " and (({expr}) {cmp} ? or (({expr}) = ? and (i.mtime {cmp} ? or (i.mtime = ? and i.id > ?))))"
            ));
            params.push(val.clone());
            params.push(val);
            params.push(tb.clone());
            params.push(tb);
            params.push(idv);
        } else {
            where_sql.push_str(&format!(
                " and (({expr}) {cmp} ? or (({expr}) = ? and i.id > ?))"
            ));
            params.push(val.clone());
            params.push(val);
            params.push(idv);
        }
    }
    let mtime_order = if tie_by_mtime {
        format!(", i.mtime {media_order}")
    } else {
        String::new()
    };
    let sql = format!(
        "select i.id, i.library_id, i.rel_path, i.title, i.width, i.height, i.size, i.mtime, \
                i.taken_at, {expr} as sort_key \
           from image_items i where {where_sql} \
          order by {expr} {media_order}{mtime_order}, i.id asc limit ?"
    );
    params.push(sql_i64(extra));
    let res = state
        .db
        .read(move |conn| Ok(load_list_rows(conn, &sql, &params, RowKind::Image)?))
        .await
        .map_err(|e| e.to_string())?;
    Ok(res)
}

#[allow(clippy::too_many_arguments)]
async fn build_mixed_video_rows(
    state: &Arc<KernelState>,
    vis: &crate::files::visibility::Visibility,
    query: &Map<String, Json>,
    uid: &str,
    library_id: &str,
    folder_path: &str,
    folder_mode: &str,
    roots: &[String],
    offline: &[String],
    kw_raw: &str,
    media_sort_by: &str,
    media_order: &str,
    media_cur: Option<&SortCursor>,
    tie_by_mtime: bool,
    extra: i64,
) -> Result<Vec<ListRow>, String> {
    let (expr, expr_params) = video_media_sort_expr("v", media_sort_by, uid);
    let mut params: Vec<SqlValue> = expr_params.clone();
    params.push(sql_text(uid)); // watched exists
    let mut where_sql = "1 = 1".to_string();
    let mut wp_extra: Vec<SqlValue> = Vec::new();
    let (wp, wp_params) = path_where(vis, "v.rel_path");
    append_cond(&mut where_sql, &mut wp_extra, &wp, wp_params);
    if !library_id.is_empty() {
        append_cond(
            &mut where_sql,
            &mut wp_extra,
            "v.library_id = ?",
            vec![sql_text(library_id)],
        );
    }
    if !folder_mode.is_empty() {
        let (c, p) = scope_cond("v", folder_path, folder_mode, roots);
        append_cond(&mut where_sql, &mut wp_extra, &c, p);
    }
    let series = crate::video::query_str(query, "series");
    if series == "none" {
        where_sql.push_str(" and v.series is null");
    } else if !series.trim().is_empty() {
        append_cond(
            &mut where_sql,
            &mut wp_extra,
            "v.series = ?",
            vec![sql_text(series.trim())],
        );
    }
    if !kw_raw.is_empty() {
        let keyword = like_pattern(kw_raw);
        if let Some(f) = fts_phrase(kw_raw) {
            append_cond(
                &mut where_sql,
                &mut wp_extra,
                "(v.rowid in (select rowid from video_items_fts where video_items_fts match ?) \
                  or coalesce(v.search_pinyin, '') like ? escape '\\')",
                vec![sql_text(&f), sql_text(&keyword)],
            );
        } else {
            let cols = [
                "nfo_name",
                "nfo_original_name",
                "title",
                "rel_path",
                "code",
                "nfo_actors",
                "nfo_directors",
                "search_pinyin",
            ];
            let parts: Vec<String> = cols
                .iter()
                .map(|c| format!("coalesce(v.{c}, '') like ? escape '\\'"))
                .collect();
            let mut kp = Vec::new();
            for _ in 0..cols.len() {
                kp.push(sql_text(&keyword));
            }
            append_cond(
                &mut where_sql,
                &mut wp_extra,
                &format!("({})", parts.join(" or ")),
                kp,
            );
        }
    }
    if !offline.is_empty() {
        let (c, p) = offline_cond(offline, "v.rel_path");
        append_cond(&mut where_sql, &mut wp_extra, &c, p);
    }
    if let Some(cur) = media_cur {
        let cmp = if media_order == "asc" { ">" } else { "<" };
        let val = sort_value_sql(&cur.value);
        let idv = sql_text(&cur.id);
        if tie_by_mtime {
            let tb = sort_value_sql(&SortValue::Num(cur.tiebreak));
            where_sql.push_str(&format!(
                " and (({expr}) {cmp} ? or (({expr}) = ? and (v.mtime {cmp} ? or (v.mtime = ? and v.id > ?))))"
            ));
            wp_extra.extend(expr_params.clone());
            wp_extra.push(val.clone());
            wp_extra.extend(expr_params.clone());
            wp_extra.push(val);
            wp_extra.push(tb.clone());
            wp_extra.push(tb);
            wp_extra.push(idv);
        } else {
            where_sql.push_str(&format!(
                " and (({expr}) {cmp} ? or (({expr}) = ? and v.id > ?))"
            ));
            wp_extra.extend(expr_params.clone());
            wp_extra.push(val.clone());
            wp_extra.extend(expr_params.clone());
            wp_extra.push(val);
            wp_extra.push(idv);
        }
    }
    params.extend(wp_extra);
    let mtime_order = if tie_by_mtime {
        format!(", v.mtime {media_order}")
    } else {
        String::new()
    };
    let sql = format!(
        "select v.*, cast(v.mtime / 1000 as integer) as taken_at, {expr} as sort_key, \
                exists(select 1 from video_watch w where w.item_id = v.id and w.owner_id = ?) as watched \
           from video_items v where {where_sql} \
          order by {expr} {media_order}{mtime_order}, v.id asc limit ?"
    );
    params.extend(expr_params);
    params.push(sql_i64(extra));
    let res = state
        .db
        .read(move |conn| Ok(load_list_rows(conn, &sql, &params, RowKind::Video)?))
        .await
        .map_err(|e| e.to_string())?;
    Ok(res)
}

fn merge_rows(
    mut a: Vec<ListRow>,
    mut b: Vec<ListRow>,
    media_order: &str,
    tie_by_mtime: bool,
) -> Vec<ListRow> {
    a.append(&mut b);
    let asc = media_order == "asc";
    a.sort_by(|x, y| {
        let vx = &x.sort_key;
        let vy = &y.sort_key;
        let x_null = matches!(vx, Json::Null);
        let y_null = matches!(vy, Json::Null);
        let key_ord = if x_null && y_null {
            Ordering::Equal
        } else if x_null {
            Ordering::Greater
        } else if y_null {
            Ordering::Less
        } else if let (Some(nx), Some(ny)) = (vx.as_f64(), vy.as_f64()) {
            if vx.is_number() && vy.is_number() {
                if asc {
                    nx.partial_cmp(&ny).unwrap_or(Ordering::Equal)
                } else {
                    ny.partial_cmp(&nx).unwrap_or(Ordering::Equal)
                }
            } else {
                compare_string(vx, vy, asc)
            }
        } else {
            compare_string(vx, vy, asc)
        };
        if key_ord != Ordering::Equal {
            return key_ord;
        }
        if tie_by_mtime {
            let mx = x.media.mtime;
            let my = y.media.mtime;
            if mx != my {
                return if asc { mx.cmp(&my) } else { my.cmp(&mx) };
            }
        }
        x.media.id.cmp(&y.media.id)
    });
    a
}

fn compare_string(vx: &Json, vy: &Json, asc: bool) -> Ordering {
    let sx = js_string(Some(vx));
    let sy = js_string(Some(vy));
    if sx == sy {
        return Ordering::Equal;
    }
    if asc { sx.cmp(&sy) } else { sy.cmp(&sx) }
}

async fn handle_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let query = parse_query(req.uri().query());
    let cursor_raw = crate::video::query_str(&query, "cursor");
    let cursor_opt = if cursor_raw.is_empty() {
        None
    } else {
        Some(cursor_raw.as_str())
    };
    let cur = decode_title_cursor(cursor_opt);
    let time_cursor = decode_time_cursor(cursor_opt);
    let sort_cur_early = decode_sort_cursor(cursor_opt);
    if cursor_opt.is_some() && cur.is_none() && time_cursor.is_none() && sort_cur_early.is_none() {
        return bad_request(&rid, "invalid cursor");
    }
    let limit = crate::video::limit_of(query.get("limit"), 60.0, 200.0) as usize;

    let library_id = crate::video::query_str(&query, "libraryId");
    let lib_id_owned = library_id.clone();
    let env = state
        .db
        .read(move |conn| {
            let lib = if lib_id_owned.is_empty() {
                None
            } else {
                load_library(conn, &lib_id_owned)?
            };
            let sources = match &lib {
                Some(l) => effective_sources(conn, l)?,
                None => Vec::new(),
            };
            let offline = offline_smb_prefixes(conn)?;
            Ok(ListEnv {
                lib,
                sources,
                offline,
            })
        })
        .await;
    let env = match env {
        Ok(e) => e,
        Err(e) => return internal(&rid, e),
    };
    let lib_type = env
        .lib
        .as_ref()
        .map(lib_type_of)
        .unwrap_or_else(|| "movie".to_string());
    let media_type = crate::video::query_str(&query, "mediaType");
    let only_images = media_type == "image" || (media_type != "video" && lib_type == "image");
    let want_image = media_type == "image"
        || (media_type != "video" && (lib_type == "image" || lib_type == "mixed"));
    let want_video = media_type != "image" && lib_type != "image";

    let kw_raw = {
        let raw = crate::video::query_str(&query, "q");
        let t = raw.trim().to_string();
        if t.is_empty() { String::new() } else { t }
    };
    let uid = crate::video::uid_of(&req);
    let payload = crate::video::payload_of(&req);
    let vis = visibility_of(&state.config, &payload);

    let roots = roots_of(&env.sources);
    let folder_res = normalize_rel_path(Some(&crate::video::query_str(&query, "folderPath")));
    let folder_path = match folder_res {
        Ok(p) => p,
        Err(_) => return bad_request(&rid, "invalid folder path"),
    };
    if !folder_path.is_empty() && require_root(&folder_path, &roots).is_err() {
        return forbidden(&rid, "folder outside library");
    }
    let folder_mode_raw = crate::video::query_str(&query, "folderMode");
    let folder_mode = if folder_mode_raw == "exact" || folder_mode_raw == "subtree" {
        folder_mode_raw.as_str()
    } else {
        ""
    };

    if !folder_path.is_empty()
        && let Some(lib) = &env.lib
        && !local_dir_available(&folder_path)
    {
        let lib_id = lib.id.clone();
        let fp = folder_path.clone();
        let removed = state
            .db
            .write(move |tx| Ok(prune_video_folders(tx, &lib_id, &[fp])?))
            .await;
        match removed {
            Ok(n) => {
                if n > 0 {
                    video_list_cache_clear();
                }
                return json_ok(json!({ "items": [], "nextCursor": null }));
            }
            Err(e) => return internal(&rid, e),
        }
    }

    let cache_key = if want_image && env.lib.is_some() {
        Some(video_list_cache_key("list", &query, &uid))
    } else {
        None
    };
    if let Some(key) = &cache_key
        && let Some(cached) = video_list_cache_get(key)
    {
        return json_ok(cached);
    }
    let put = |value: Json, key: &Option<String>| -> Json {
        if let Some(k) = key {
            video_list_cache_set(k.clone(), value.clone());
        }
        value
    };

    let media_sort_raw = crate::video::query_str(&query, "sortBy").trim().to_string();
    let media_sort_by = if matches!(
        media_sort_raw.as_str(),
        "name" | "createTime" | "takenTime" | "viewTime"
    ) {
        media_sort_raw.as_str()
    } else {
        "name"
    };
    let sort_order_raw = crate::video::query_str(&query, "sortOrder");
    let media_order = if sort_order_raw == "asc" || sort_order_raw == "desc" {
        sort_order_raw.as_str()
    } else if media_sort_by == "name" {
        "asc"
    } else {
        "desc"
    };
    let media_cur = decode_sort_cursor(cursor_opt);
    let tie_by_mtime = media_sort_by == "createTime";

    if only_images {
        let rows = match build_image_rows(
            &state,
            &vis,
            &query,
            &library_id,
            &lib_type,
            &folder_path,
            folder_mode,
            &roots,
            &env.offline,
            &kw_raw,
            media_sort_by,
            media_order,
            media_cur.as_ref(),
            tie_by_mtime,
            (limit + 1) as i64,
        )
        .await
        {
            Ok(r) => r,
            Err(e) => return internal(&rid, e),
        };
        let (mut page, last) = sort_page(rows, limit, limit);
        drop_shared_artwork(&mut page, 3);
        let items: Vec<Json> = page.iter().map(|r| to_item(&r.media)).collect();
        let items = with_rank(&state, items).await;
        let value =
            json!({ "items": items, "nextCursor": cursor_next(last.as_ref(), tie_by_mtime) });
        return json_ok(put(value, &cache_key));
    }

    if want_image && want_video {
        let vs = match build_mixed_video_rows(
            &state,
            &vis,
            &query,
            &uid,
            &library_id,
            &folder_path,
            folder_mode,
            &roots,
            &env.offline,
            &kw_raw,
            media_sort_by,
            media_order,
            media_cur.as_ref(),
            tie_by_mtime,
            (limit + 1) as i64,
        )
        .await
        {
            Ok(r) => r,
            Err(e) => return internal(&rid, e),
        };
        let is = match build_image_rows(
            &state,
            &vis,
            &query,
            &library_id,
            &lib_type,
            &folder_path,
            folder_mode,
            &roots,
            &env.offline,
            &kw_raw,
            media_sort_by,
            media_order,
            media_cur.as_ref(),
            tie_by_mtime,
            (limit + 1) as i64,
        )
        .await
        {
            Ok(r) => r,
            Err(e) => return internal(&rid, e),
        };
        let merged = merge_rows(vs, is, media_order, tie_by_mtime);
        let (mut page, last) = sort_page(merged, limit, limit);
        drop_shared_artwork(&mut page, 3);
        let (mut alive, pruned) = match filter_missing_rows(
            &state,
            env.lib.as_ref().map(|l| l.id.as_str()),
            page,
        )
        .await
        {
            Ok(v) => v,
            Err(e) => return internal(&rid, e),
        };
        if pruned > 0 {
            video_list_cache_clear();
        }
        if let Err(e) = attach_cover_size(&state, &mut alive).await {
            return internal(&rid, e);
        }
        let items: Vec<Json> = alive.iter().map(|r| to_item(&r.media)).collect();
        let items = with_rank(&state, items).await;
        let value =
            json!({ "items": items, "nextCursor": cursor_next(last.as_ref(), tie_by_mtime) });
        return json_ok(put(value, &cache_key));
    }

    // ---------------------------------------------------------------- 纯视频库
    let sort_by_raw = crate::video::query_str(&query, "sortBy");
    let sort_by = if is_sort_key(&sort_by_raw) {
        sort_by_raw.as_str()
    } else {
        "name"
    };
    let order = if sort_order_raw == "asc" || sort_order_raw == "desc" {
        sort_order_raw.as_str()
    } else if sort_by == "name" {
        "asc"
    } else {
        "desc"
    };

    let mut where_sql = "1 = 1".to_string();
    let mut where_params: Vec<SqlValue> = Vec::new();
    let (wp, wp_params) = path_where(&vis, "rel_path");
    append_cond(&mut where_sql, &mut where_params, &wp, wp_params);
    if !library_id.is_empty() {
        append_cond(
            &mut where_sql,
            &mut where_params,
            "library_id = ?",
            vec![sql_text(&library_id)],
        );
    }
    let series = crate::video::query_str(&query, "series");
    if series == "none" {
        where_sql.push_str(" and series is null");
    } else if !series.trim().is_empty() {
        append_cond(
            &mut where_sql,
            &mut where_params,
            "series = ?",
            vec![sql_text(series.trim())],
        );
    }
    if let Some((c, p)) = keyword_cond(&kw_raw, "") {
        append_cond(&mut where_sql, &mut where_params, &c, p);
    }
    if !env.offline.is_empty() {
        let (c, p) = offline_cond(&env.offline, "rel_path");
        append_cond(&mut where_sql, &mut where_params, &c, p);
    }
    let mut source_root: Option<String> = None;
    let source_id = crate::video::query_str(&query, "sourceId");
    if !source_id.is_empty() {
        match env.sources.iter().find(|s| s.id == source_id) {
            Some(src) => source_root = Some(src.root_path.clone()),
            None => {
                let value = json!({ "items": [], "nextCursor": null });
                return json_ok(put(value, &cache_key));
            }
        }
    }
    apply_filters(
        &query,
        &uid,
        source_root.as_deref(),
        &mut where_sql,
        &mut where_params,
    );

    let (expr, expr_params) = pure_sort_expr(sort_by, &uid);
    let sort_cur = decode_sort_cursor(cursor_opt);
    if cursor_opt.is_some() && sort_cur.is_none() {
        return bad_request(&rid, "invalid cursor");
    }
    if let Some(cur) = &sort_cur {
        let cmp = if order == "asc" { ">" } else { "<" };
        let val = sort_value_sql(&cur.value);
        where_sql.push_str(&format!(
            " and (({expr}) {cmp} ? or (({expr}) = ? and id > ?))"
        ));
        where_params.extend(expr_params.clone());
        where_params.push(val.clone());
        where_params.extend(expr_params.clone());
        where_params.push(val);
        where_params.push(sql_text(&cur.id));
    }

    let mut all_params: Vec<SqlValue> = expr_params.clone();
    all_params.push(sql_text(&uid));
    all_params.extend(where_params);
    all_params.extend(expr_params.clone());
    all_params.push(sql_i64((limit + 1) as i64));
    let sql = format!(
        "select video_items.*, {expr} as sort_key, \
                exists(select 1 from video_watch w where w.item_id = video_items.id and w.owner_id = ?) as watched \
           from video_items where {where_sql} \
          order by {expr} {order}, id asc limit ?"
    );
    let res = state
        .db
        .read(move |conn| Ok(load_list_rows(conn, &sql, &all_params, RowKind::Video)?))
        .await;
    let res = match res {
        Ok(r) => r,
        Err(e) => return internal(&rid, e),
    };
    let has_more = res.len() > limit;
    let next_row = if has_more {
        res.get(limit.saturating_sub(1)).cloned()
    } else {
        None
    };
    let next_cursor = next_row.as_ref().map(|r| {
        json!(encode_sort_cursor(
            &cursor_value(Some(&r.sort_key)),
            &r.media.id,
            None
        ))
    });
    let mut page: Vec<ListRow> = res.into_iter().take(limit).collect();
    drop_shared_artwork(&mut page, 3);
    let (alive, pruned) =
        match filter_missing_rows(&state, env.lib.as_ref().map(|l| l.id.as_str()), page).await {
            Ok(v) => v,
            Err(e) => return internal(&rid, e),
        };
    if pruned > 0 {
        video_list_cache_clear();
    }
    let items: Vec<Json> = alive.iter().map(|r| to_item(&r.media)).collect();
    let items = with_rank(&state, items).await;
    let value = json!({
        "items": items,
        "nextCursor": next_cursor.unwrap_or(Json::Null),
    });
    json_ok(put(value, &cache_key))
}

async fn handle_count(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let query = parse_query(req.uri().query());
    let library_id = crate::video::query_str(&query, "libraryId");
    let lib_id_owned = library_id.clone();
    let prep = state
        .db
        .read(move |conn| {
            let lib = if lib_id_owned.is_empty() {
                None
            } else {
                load_library(conn, &lib_id_owned)?
            };
            let sources = match &lib {
                Some(l) => effective_sources(conn, l)?,
                None => Vec::new(),
            };
            let offline = offline_smb_prefixes(conn)?;
            Ok(ListEnv {
                lib,
                sources,
                offline,
            })
        })
        .await;
    let env = match prep {
        Ok(e) => e,
        Err(e) => return internal(&rid, e),
    };
    let lib_type = env
        .lib
        .as_ref()
        .map(lib_type_of)
        .unwrap_or_else(|| "movie".to_string());
    let roots = roots_of(&env.sources);
    let folder_path = match normalize_rel_path(Some(&crate::video::query_str(&query, "folderPath")))
    {
        Ok(p) => p,
        Err(_) => return json_ok(json!({ "total": 0, "scraped": 0 })),
    };
    if !folder_path.is_empty() && require_root(&folder_path, &roots).is_err() {
        return json_ok(json!({ "total": 0, "scraped": 0 }));
    }
    let folder_mode_raw = crate::video::query_str(&query, "folderMode");
    let folder_mode = if folder_mode_raw == "exact" || folder_mode_raw == "subtree" {
        folder_mode_raw.as_str()
    } else {
        ""
    };
    let kw_raw = {
        let raw = crate::video::query_str(&query, "q");
        let t = raw.trim().to_string();
        if t.is_empty() { String::new() } else { t }
    };
    let keyword = if kw_raw.is_empty() {
        String::new()
    } else {
        like_pattern(&kw_raw)
    };
    let fts = fts_phrase(&kw_raw);
    let profile = crate::video::payload_of(&req);
    let vis = visibility_of(&state.config, &profile);
    let media_type = crate::video::query_str(&query, "mediaType");
    let want_images = media_type != "video" && (lib_type == "image" || lib_type == "mixed");
    let want_videos = media_type != "image" && lib_type != "image";

    let mut img_sql = String::new();
    let mut img_params: Vec<SqlValue> = Vec::new();
    if want_images {
        let mut where_sql = "1 = 1".to_string();
        let mut ps: Vec<SqlValue> = Vec::new();
        let (wp, wp_params) = path_where(&vis, "i.rel_path");
        append_cond(&mut where_sql, &mut ps, &wp, wp_params);
        if !library_id.is_empty() {
            append_cond(
                &mut where_sql,
                &mut ps,
                "i.library_id = ?",
                vec![sql_text(&library_id)],
            );
        }
        if !folder_mode.is_empty() {
            let (c, p) = scope_cond("i", &folder_path, folder_mode, &roots);
            append_cond(&mut where_sql, &mut ps, &c, p);
        }
        if !keyword.is_empty() {
            let (c, p) = image_keyword_cond(&keyword, false);
            append_cond(&mut where_sql, &mut ps, &c, p);
        }
        if lib_type == "mixed" {
            where_sql.push_str(&format!(" and {}", hide_same_name_image_cond("i")));
        }
        if !env.offline.is_empty() {
            let (c, p) = offline_cond(&env.offline, "i.rel_path");
            append_cond(&mut where_sql, &mut ps, &c, p);
        }
        let letter = crate::video::query_str(&query, "letter");
        if !letter.is_empty() {
            let (c, p) = letter_cond("i", &letter);
            append_cond(&mut where_sql, &mut ps, &c, p);
        }
        img_sql = format!("select count(*) as n from image_items i where {where_sql}");
        img_params = ps;
    }

    let mut vid_sql = String::new();
    let mut vid_params: Vec<SqlValue> = Vec::new();
    if want_videos {
        let mut where_sql = "1 = 1".to_string();
        let mut ps: Vec<SqlValue> = Vec::new();
        let (wp, wp_params) = path_where(&vis, "v.rel_path");
        append_cond(&mut where_sql, &mut ps, &wp, wp_params);
        if !library_id.is_empty() {
            append_cond(
                &mut where_sql,
                &mut ps,
                "v.library_id = ?",
                vec![sql_text(&library_id)],
            );
        }
        if !folder_mode.is_empty() {
            let (c, p) = scope_cond("v", &folder_path, folder_mode, &roots);
            append_cond(&mut where_sql, &mut ps, &c, p);
        }
        let series = crate::video::query_str(&query, "series");
        if series == "none" {
            where_sql.push_str(" and v.series is null");
        } else if !series.trim().is_empty() {
            append_cond(
                &mut where_sql,
                &mut ps,
                "v.series = ?",
                vec![sql_text(series.trim())],
            );
        }
        if !keyword.is_empty() {
            if let Some(f) = &fts {
                append_cond(
                    &mut where_sql,
                    &mut ps,
                    "(v.rowid in (select rowid from video_items_fts where video_items_fts match ?) \
                      or coalesce(v.search_pinyin, '') like ? escape '\\')",
                    vec![sql_text(f), sql_text(&keyword)],
                );
            } else {
                let cols = [
                    "nfo_name",
                    "nfo_original_name",
                    "title",
                    "rel_path",
                    "code",
                    "nfo_actors",
                    "nfo_directors",
                    "search_pinyin",
                ];
                let parts: Vec<String> = cols
                    .iter()
                    .map(|c| format!("coalesce(v.{c}, '') like ? escape '\\'"))
                    .collect();
                let mut kp = Vec::new();
                for _ in 0..cols.len() {
                    kp.push(sql_text(&keyword));
                }
                append_cond(
                    &mut where_sql,
                    &mut ps,
                    &format!("({})", parts.join(" or ")),
                    kp,
                );
            }
        }
        if !env.offline.is_empty() {
            let (c, p) = offline_cond(&env.offline, "v.rel_path");
            append_cond(&mut where_sql, &mut ps, &c, p);
        }
        vid_sql = format!(
            "select count(*) as n, sum(case when coalesce(v.nfo_name, '') <> '' then 1 else 0 end) as scraped \
               from video_items v where {where_sql}"
        );
        vid_params = ps;
    }

    let counts = state
        .db
        .read(move |conn| {
            let mut total: i64 = 0;
            let mut scraped: i64 = 0;
            if !img_sql.is_empty() {
                let mut stmt = conn.prepare(&img_sql)?;
                let mut rs = stmt.query(params_from_iter(img_params.iter()))?;
                if let Some(r) = rs.next()? {
                    total += opt_i64(r, "n")?.unwrap_or(0);
                }
            }
            if !vid_sql.is_empty() {
                let mut stmt = conn.prepare(&vid_sql)?;
                let mut rs = stmt.query(params_from_iter(vid_params.iter()))?;
                if let Some(r) = rs.next()? {
                    total += opt_i64(r, "n")?.unwrap_or(0);
                    scraped += opt_i64(r, "scraped")?.unwrap_or(0);
                }
            }
            Ok((total, scraped))
        })
        .await;
    match counts {
        Ok((total, scraped)) => json_ok(json!({ "total": total, "scraped": scraped })),
        Err(e) => internal(&rid, e),
    }
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new()
        .route("/api/v1/video/list", get(handle_list))
        .route("/api/v1/video/list/count", get(handle_count))
}

pub fn bind_cache(state: &Arc<KernelState>) {
    bind_video_list_cache_invalidation(state);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_list_trims_dedups_and_limits() {
        assert_eq!(csv_list(" 动作 , 科幻,动作,, "), vec!["动作", "科幻"]);
    }
}

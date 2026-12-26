//! 影片详情 / 剧集选集 / 剧集列表（迁移自 `src/modules/video/routes/items.ts` 的
//! `/video/item`、`/video/series/items`、`/video/series` 3 条路由）。

use std::collections::{BTreeMap, HashSet};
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
use serde_json::{Value as Json, json};

use crate::files::visibility::{path_visible, visibility_of};
use crate::video::jp_rank::with_rank;
use crate::video::series_sql::{series_cover_id_sql, series_poster_id_sql, watched_episodes_sql};
use crate::video::sources::{offline_cond, offline_smb_prefixes, path_where, sql_i64, sql_text};
use crate::video::util::{
    MediaRow, decode_sort_cursor, encode_sort_cursor, like_pattern, opt_i64, opt_str, to_item,
};

use crate::video::{limit_of, query_str, uid_of};

const MAX_GAP_SPAN: i64 = 500;
const MAX_GAP_PER_SEASON: usize = 200;

fn bad(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::BadRequest, msg), rid)
}
fn not_found(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::NotFound, msg), rid)
}
fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

fn sql_num(f: f64) -> SqlValue {
    if f.is_finite() && f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 {
        SqlValue::Integer(f as i64)
    } else if f.is_finite() {
        SqlValue::Real(f)
    } else {
        SqlValue::Integer(0)
    }
}

/// `helpers.ts#loadAnyItem`：先视频表，没有再去图片表（转成同构 MediaRow，media_type=image）
pub(crate) fn load_any_item(conn: &Connection, id: &str) -> rusqlite::Result<Option<MediaRow>> {
    let mut stmt = conn.prepare("select * from video_items where id = ?1")?;
    let mut rows = stmt.query([id])?;
    if let Some(r) = rows.next()? {
        return Ok(Some(MediaRow::from_row(r)?));
    }
    let mut stmt = conn.prepare(
        "select id, library_id, rel_path, title, size, mtime, width, height, taken_at, mime
           from image_items where id = ?1",
    )?;
    let mut rows = stmt.query([id])?;
    match rows.next()? {
        Some(r) => Ok(Some(MediaRow {
            id: opt_str(r, "id")?.unwrap_or_default(),
            library_id: opt_str(r, "library_id")?.unwrap_or_default(),
            rel_path: opt_str(r, "rel_path")?.unwrap_or_default(),
            title: opt_str(r, "title")?.unwrap_or_default(),
            duration: None,
            width: opt_i64(r, "width")?,
            height: opt_i64(r, "height")?,
            video_codec: None,
            audio_codec: None,
            container: opt_str(r, "mime")?.unwrap_or_default(),
            has_subtitle: 0,
            size: opt_i64(r, "size")?.unwrap_or(0),
            mtime: opt_i64(r, "mtime")?.unwrap_or(0),
            series: None,
            season: None,
            episode: None,
            media_type: Some("image".to_string()),
            taken_at: opt_i64(r, "taken_at")?,
            ..Default::default()
        })),
        None => Ok(None),
    }
}

async fn item(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let query = parse_query(req.uri().query());
    let id = query_str(&query, "id");
    if id.is_empty() {
        return not_found(&rid, "item not found");
    }
    let payload = crate::video::payload_of(&req);
    let vis = visibility_of(&state.config, &payload);
    let res = state
        .db
        .read(move |conn| Ok(load_any_item(conn, &id)?))
        .await;
    match res {
        Ok(Some(row)) => {
            if !path_visible(&vis, &row.rel_path) {
                return not_found(&rid, "item not found");
            }
            json_ok(to_item(&row))
        }
        Ok(None) => not_found(&rid, "item not found"),
        Err(e) => internal(&rid, e),
    }
}

/// `series.ts#missingEpisodes`：只输出有缺口的季（min+1..max），季按升序
fn missing_episodes(rows: &[MediaRow]) -> Vec<Json> {
    let mut by_season: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    for r in rows {
        let Some(ep) = r.episode else { continue };
        if ep <= 0 {
            continue;
        }
        let season = match r.season {
            Some(s) if s > 0 => s,
            _ => 1,
        };
        by_season.entry(season).or_default().push(ep);
    }
    let mut gaps = Vec::new();
    for (season, episodes) in by_season {
        let Some(&min) = episodes.iter().min() else {
            continue;
        };
        let Some(&max) = episodes.iter().max() else {
            continue;
        };
        if max - min > MAX_GAP_SPAN {
            continue;
        }
        let present: HashSet<i64> = episodes.into_iter().collect();
        let mut missing = Vec::new();
        for ep in (min + 1)..max {
            if !present.contains(&ep) {
                missing.push(ep);
                if missing.len() >= MAX_GAP_PER_SEASON {
                    break;
                }
            }
        }
        if !missing.is_empty() {
            gaps.push(json!({ "season": season, "episodes": missing }));
        }
    }
    gaps
}

async fn series_items(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let query = parse_query(req.uri().query());
    let name = query_str(&query, "name").trim().to_string();
    if name.is_empty() {
        return bad(&rid, "name required");
    }
    let limit = limit_of(query.get("limit"), 500.0, 2000.0);
    let library_id = query_str(&query, "libraryId");
    let payload = crate::video::payload_of(&req);
    let vis = visibility_of(&state.config, &payload);
    let (path_cond, path_params) = path_where(&vis, "rel_path");
    let offline = match state.db.read(|conn| Ok(offline_smb_prefixes(conn)?)).await {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };

    let mut where_sql = String::from("series = ?");
    let mut params: Vec<SqlValue> = vec![sql_text(&name)];
    if !library_id.is_empty() {
        where_sql.push_str(" and library_id = ?");
        params.push(sql_text(&library_id));
    }
    where_sql.push_str(&format!(" and ({path_cond})"));
    params.extend(path_params);
    if !offline.is_empty() {
        let (c, p) = offline_cond(&offline, "rel_path");
        where_sql.push_str(&format!(" and {c}"));
        params.extend(p);
    }
    params.push(sql_i64(limit));
    let sql = format!(
        "select * from video_items
          where {where_sql}
          order by coalesce(season, 0) asc, coalesce(episode, 0) asc, title asc, id asc
          limit ?"
    );

    let db = state.db.clone();
    let rows = match db
        .read(move |conn| {
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query(params_from_iter(params))?;
            let mut out: Vec<MediaRow> = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(MediaRow::from_row(r)?);
            }
            Ok(out)
        })
        .await
    {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    if rows.is_empty() {
        return not_found(&rid, "series not found");
    }
    let missing = missing_episodes(&rows);
    let items: Vec<Json> = rows.iter().map(to_item).collect();
    let items = with_rank(&state, items).await;
    json_ok(json!({ "name": name, "items": items, "missing": missing }))
}

#[derive(Debug, Clone, Default)]
struct SeriesListRow {
    name: String,
    seasons: i64,
    episodes: i64,
    watched_episodes: i64,
    at: i64,
    cover_id: Option<String>,
    poster_id: Option<String>,
}

async fn series_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let query = parse_query(req.uri().query());
    let limit = limit_of(query.get("limit"), 60.0, 200.0);
    let sort_by_raw = query_str(&query, "sortBy");
    let sort_by = match sort_by_raw.as_str() {
        "name" | "updated" | "episodes" | "seasons" => sort_by_raw.as_str(),
        _ => "name",
    };
    let sort_order_raw = query_str(&query, "sortOrder");
    let desc = match sort_order_raw.as_str() {
        "asc" => false,
        "desc" => true,
        _ => sort_by != "name",
    };
    let cursor_opt = query.get("cursor").and_then(|v| v.as_str());
    let cur = decode_sort_cursor(cursor_opt);
    if !cursor_opt.unwrap_or("").is_empty() && cur.is_none() {
        return bad(&rid, "invalid cursor");
    }
    let uid = uid_of(&req);
    let payload = crate::video::payload_of(&req);
    let vis = visibility_of(&state.config, &payload);
    let (path_cond, path_params) = path_where(&vis, "v.rel_path");
    let library_id = query_str(&query, "libraryId");
    let q_raw = query_str(&query, "q");
    let kw_raw = q_raw.trim();
    let watched = match query.get("watched") {
        Some(Json::String(s)) => s.clone(),
        Some(other) => js_string(Some(other)),
        None => "all".to_string(),
    };
    let offline = match state.db.read(|conn| Ok(offline_smb_prefixes(conn)?)).await {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };

    let mut params: Vec<SqlValue> = vec![sql_text(&uid)];
    let mut where_sql = format!("v.series is not null and v.series <> '' and ({path_cond})");
    params.extend(path_params);
    if !library_id.is_empty() {
        where_sql.push_str(" and v.library_id = ?");
        params.push(sql_text(&library_id));
    }
    if !kw_raw.is_empty() {
        let kw = like_pattern(kw_raw);
        where_sql.push_str(
            " and (v.series like ? escape '\\'
                   or v.series in (select x.series from video_items x
                                    where x.series is not null and x.series <> ''
                                      and coalesce(x.search_pinyin, '') like ? escape '\\'))",
        );
        params.push(sql_text(&kw));
        params.push(sql_text(&kw));
    }
    if !offline.is_empty() {
        let (c, p) = offline_cond(&offline, "v.rel_path");
        where_sql.push_str(&format!(" and {c}"));
        params.extend(p);
    }

    let wc = watched_episodes_sql("w");
    let mut haves: Vec<String> = Vec::new();
    match watched.as_str() {
        "unwatched" => haves.push(format!("{wc} = 0")),
        "watched" => haves.push(format!("{wc} = count(*)")),
        "watching" => haves.push(format!("{wc} > 0 and {wc} < count(*)")),
        _ => {}
    }
    let order_id = if desc { "<" } else { ">" };
    if let Some(c) = &cur {
        match sort_by {
            "updated" | "episodes" | "seasons" => {
                let expr = match sort_by {
                    "updated" => "max(v.mtime)",
                    "episodes" => "count(*)",
                    _ => "count(distinct coalesce(v.season, 0))",
                };
                let n = c.value.number_or_zero();
                haves.push(format!(
                    "({expr} {order_id} ? or ({expr} = ? and v.series > ?))"
                ));
                params.push(sql_num(n));
                params.push(sql_num(n));
                params.push(sql_text(&c.id));
            }
            _ => {
                haves.push(format!("v.series {order_id} ?"));
                params.push(sql_text(&c.value.js_string()));
            }
        }
    }
    let having_sql = if haves.is_empty() {
        String::new()
    } else {
        format!(" having {}", haves.join(" and "))
    };
    let dir = if desc { "desc" } else { "asc" };
    let order_by = match sort_by {
        "updated" => format!("max(v.mtime) {dir}, v.series asc"),
        "episodes" => format!("count(*) {dir}, v.series asc"),
        "seasons" => format!("count(distinct coalesce(v.season, 0)) {dir}, v.series asc"),
        _ => format!("v.series {dir}"),
    };
    params.push(sql_i64(limit + 1));
    let sql = format!(
        "select v.series as name,
                count(distinct coalesce(v.season, 0)) as seasons,
                count(*) as episodes,
                {wc} as watched_episodes,
                max(v.mtime) as at,
                {} as cover_id,
                {} as poster_id
           from video_items v
           left join video_watch w on w.item_id = v.id and w.owner_id = ?
          where {where_sql}
          group by v.series{having_sql}
          order by {order_by}
          limit ?",
        series_cover_id_sql("v"),
        series_poster_id_sql("v"),
    );

    let rows_res = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query(params_from_iter(params))?;
            let mut out: Vec<SeriesListRow> = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(SeriesListRow {
                    name: opt_str(r, "name")?.unwrap_or_default(),
                    seasons: opt_i64(r, "seasons")?.unwrap_or(0),
                    episodes: opt_i64(r, "episodes")?.unwrap_or(0),
                    watched_episodes: opt_i64(r, "watched_episodes")?.unwrap_or(0),
                    at: opt_i64(r, "at")?.unwrap_or(0),
                    cover_id: opt_str(r, "cover_id")?,
                    poster_id: opt_str(r, "poster_id")?,
                });
            }
            Ok(out)
        })
        .await;
    let rows = match rows_res {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    let has_more = rows.len() > limit as usize;
    let page: Vec<SeriesListRow> = rows.into_iter().take(limit as usize).collect();
    let next = if has_more && !page.is_empty() {
        page.last()
    } else {
        None
    };
    let next_cursor = next.map(|r| {
        let value = match sort_by {
            "updated" => json!(r.at),
            "episodes" => json!(r.episodes),
            "seasons" => json!(r.seasons),
            _ => json!(r.name),
        };
        encode_sort_cursor(&value, &r.name, None)
    });
    let items: Vec<Json> = page
        .iter()
        .map(|r| {
            json!({
                "name": r.name,
                "seasons": r.seasons,
                "episodes": r.episodes,
                "watchedEpisodes": r.watched_episodes,
                "coverId": r.cover_id,
                "posterId": r.poster_id,
            })
        })
        .collect();
    json_ok(json!({ "items": items, "nextCursor": next_cursor }))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new()
        .route("/api/v1/video/item", get(item))
        .route("/api/v1/video/series/items", get(series_items))
        .route("/api/v1/video/series", get(series_list))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ep(season: Option<i64>, episode: Option<i64>) -> MediaRow {
        MediaRow {
            season,
            episode,
            ..Default::default()
        }
    }

    #[test]
    fn missing_episodes_gaps_and_limits() {
        let rows = vec![
            ep(Some(1), Some(1)),
            ep(Some(1), Some(3)),
            ep(Some(1), Some(5)),
            ep(Some(2), Some(1)),
            ep(Some(2), Some(2)),
            ep(None, Some(0)),
            ep(None, None),
        ];
        let gaps = missing_episodes(&rows);
        assert_eq!(gaps, vec![json!({"season": 1, "episodes": [2, 4]})]);
        // season null/0 归到第 1 季；episode<=0/null 忽略
        let rows2 = vec![ep(None, Some(1)), ep(Some(0), Some(3))];
        assert_eq!(
            missing_episodes(&rows2),
            vec![json!({"season": 1, "episodes": [2]})]
        );
        // 跨度 > 500 不报缺口
        let rows3 = vec![ep(Some(1), Some(1)), ep(Some(1), Some(502))];
        assert!(missing_episodes(&rows3).is_empty());
        // 每季最多 200 条补洞
        let rows4 = vec![ep(Some(1), Some(1)), ep(Some(1), Some(500))];
        let g = missing_episodes(&rows4);
        let eps = g[0]["episodes"].as_array().unwrap();
        assert_eq!(eps.len(), 200);
        assert_eq!(eps[0], json!(2));
        assert_eq!(eps[199], json!(201));
    }
}

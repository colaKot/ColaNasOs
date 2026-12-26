//! 影视智能合集（预设规则，7 个货架；迁移自 `src/modules/video/routes/smart-albums.ts`）。

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::get;
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::js_number;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use rusqlite::params_from_iter;
use rusqlite::types::Value;
use serde_json::{Value as Json, json};

use crate::files::visibility::visibility_of;
use crate::video::cards::{SeriesGroupRow, cover_rows_by_ids, series_card};
use crate::video::series_sql::{series_cover_id_sql, series_poster_id_sql};
use crate::video::sources::{offline_cond, offline_smb_prefixes, path_where, sql_i64, sql_text};
use crate::video::util::{MediaRow, opt_i64, to_item};

use crate::video::{query_str, uid_of};

pub const RULE_KEYS: [&str; 7] = [
    "recent30",
    "unwatched",
    "continue",
    "4k",
    "hdr",
    "atmos",
    "long",
];

fn rule_key_ok(key: &str) -> bool {
    RULE_KEYS.contains(&key)
}

fn rule_where(key: &str, uid: &str, cutoff: i64) -> (String, Vec<Value>) {
    match key {
        "recent30" => ("v.mtime >= ?".to_string(), vec![sql_i64(cutoff)]),
        "unwatched" => (
            "not exists (
               select 1 from video_progress p where p.item_id = v.id and p.owner_id = ?
             )"
            .to_string(),
            vec![sql_text(uid)],
        ),
        "continue" => (
            "exists (
               select 1 from video_progress p
                where p.item_id = v.id and p.owner_id = ? and p.percent > 0 and p.percent < 95
             )"
            .to_string(),
            vec![sql_text(uid)],
        ),
        "4k" => ("v.is_4k = 1".to_string(), Vec::new()),
        "hdr" => (
            "(v.hdr10 = 1 or v.hdr10plus = 1 or v.hlg = 1 or v.dolby_vision = 1)".to_string(),
            Vec::new(),
        ),
        "atmos" => ("v.dolby_atmos = 1".to_string(), Vec::new()),
        "long" => ("coalesce(v.duration, 0) >= 7200000".to_string(), Vec::new()),
        _ => ("1 = 1".to_string(), Vec::new()),
    }
}

fn offline_filter_sql(offline: &[String]) -> (String, Vec<Value>) {
    if offline.is_empty() {
        (String::new(), Vec::new())
    } else {
        let (c, p) = offline_cond(offline, "v.rel_path");
        (format!("and {c}"), p)
    }
}

async fn list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = uid_of(&req);
    let payload = crate::video::payload_of(&req);
    let vis = visibility_of(&state.config, &payload);
    let cutoff = crate::video::util::now_secs() - 30 * 24 * 3600;
    let offline = match state.db.read(|conn| Ok(offline_smb_prefixes(conn)?)).await {
        Ok(v) => v,
        Err(e) => {
            return error_response(&ApiError::internal(e.to_string()), &rid);
        }
    };
    let (path_cond, path_params) = path_where(&vis, "v.rel_path");
    let (off_sql, off_params) = offline_filter_sql(&offline);

    let mut result: Vec<Json> = Vec::new();
    for key in RULE_KEYS {
        let (rule_sql, rule_params) = rule_where(key, &uid, cutoff);
        let sql = format!(
            "select
               (select count(*) from (
                  select 1
                    from video_items v
                   where v.media_type = 'video'
                     {off_sql}
                     and {path_cond}
                     and v.series is not null and v.series <> ''
                     and {rule_sql}
                   group by v.library_id, v.series
               )) +
               (select count(*)
                  from video_items v
                 where v.media_type = 'video'
                   {off_sql}
                   and {path_cond}
                   and (v.series is null or v.series = '')
                   and {rule_sql}
               ) as n"
        );
        let mut params: Vec<Value> = Vec::new();
        // 第一段子查询：offline → path → rule
        params.extend(off_params.iter().cloned());
        params.extend(path_params.iter().cloned());
        params.extend(rule_params.iter().cloned());
        // 第二段子查询：offline → path → rule
        params.extend(off_params.iter().cloned());
        params.extend(path_params.iter().cloned());
        params.extend(rule_params.iter().cloned());
        let n = state
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare(&sql)?;
                let mut rows = stmt.query(params_from_iter(params))?;
                match rows.next()? {
                    Some(r) => Ok(opt_i64(r, "n")?.unwrap_or(0)),
                    None => Ok(0),
                }
            })
            .await;
        match n {
            Ok(count) => result.push(json!({ "key": key, "count": count })),
            Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
        }
    }
    json_ok(json!({ "items": result }))
}

async fn items(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let query = parse_query(req.uri().query());
    let key = query_str(&query, "key");
    if !rule_key_ok(&key) {
        return error_response(
            &ApiError::code(ErrorCode::BadRequest, "unknown smart album"),
            &rid,
        );
    }
    let payload = crate::video::payload_of(&req);
    let uid = payload.sub.clone();
    let cutoff = crate::video::util::now_secs() - 30 * 24 * 3600;
    let limit_raw = match query.get("limit") {
        Some(v) => js_number(Some(v)),
        None => f64::NAN,
    };
    let limit_f = if limit_raw.is_finite() && limit_raw != 0.0 {
        limit_raw
    } else {
        60.0
    };
    let limit = limit_f.clamp(1.0, 200.0).trunc() as i64;
    let library_id = query_str(&query, "libraryId");
    let lib_filter = if library_id.is_empty() {
        (String::new(), Vec::<Value>::new())
    } else {
        (
            "and v.library_id = ?".to_string(),
            vec![sql_text(&library_id)],
        )
    };
    let vis = visibility_of(&state.config, &payload);
    let (path_cond, path_params) = path_where(&vis, "v.rel_path");

    let offline = match state.db.read(|conn| Ok(offline_smb_prefixes(conn)?)).await {
        Ok(v) => v,
        Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
    };
    let (off_sql, off_params) = offline_filter_sql(&offline);
    let (rule_sql, rule_params) = rule_where(&key, &uid, cutoff);

    let res = state
        .db
        .read(move |conn| {
            // 剧聚合：一剧一张卡
            let series_sql = format!(
                "select v.library_id, v.series as name,
                        (select count(distinct coalesce(t.season, 0)) from video_items t
                          where t.library_id = v.library_id and t.series = v.series
                            and t.media_type = 'video') as seasons,
                        (select count(*) from video_items t
                          where t.library_id = v.library_id and t.series = v.series
                            and t.media_type = 'video') as episodes,
                        (select count(*) from video_items t
                           join video_watch w on w.item_id = t.id and w.owner_id = ?
                          where t.library_id = v.library_id and t.series = v.series
                            and t.media_type = 'video') as watched_episodes,
                        {} as cover_id,
                        {} as poster_id,
                        max(v.mtime) as at
                   from video_items v
                  where v.media_type = 'video'
                    {lib_sql}
                    {off_sql}
                    and {path_cond}
                    and v.series is not null and v.series <> ''
                    and {rule_sql}
                  group by v.library_id, v.series
                  order by at desc
                  limit ?",
                series_cover_id_sql("v"),
                series_poster_id_sql("v"),
                lib_sql = lib_filter.0,
            );
            let mut series_params: Vec<Value> = vec![sql_text(&uid)];
            series_params.extend(lib_filter.1.iter().cloned());
            series_params.extend(off_params.iter().cloned());
            series_params.extend(path_params.iter().cloned());
            series_params.extend(rule_params.iter().cloned());
            series_params.push(sql_i64(limit));
            let mut stmt = conn.prepare(&series_sql)?;
            let mut rows = stmt.query(params_from_iter(series_params))?;
            let mut series_rows = Vec::new();
            while let Some(r) = rows.next()? {
                series_rows.push(SeriesGroupRow::from_row(r)?);
            }

            let mut cover_ids: Vec<String> = Vec::new();
            for g in &series_rows {
                if let Some(id) = &g.cover_id
                    && !id.is_empty()
                    && !cover_ids.contains(id)
                {
                    cover_ids.push(id.clone());
                }
            }
            let cover_map = cover_rows_by_ids(conn, &uid, &cover_ids)?;

            let movies_sql = format!(
                "select v.*, exists(select 1 from video_watch w
                                    where w.item_id = v.id and w.owner_id = ?) as watched
                   from video_items v
                  where v.media_type = 'video'
                    {lib_sql}
                    {off_sql}
                    and {path_cond}
                    and (v.series is null or v.series = '')
                    and {rule_sql}
                  order by v.mtime desc, v.id asc
                  limit ?",
                lib_sql = lib_filter.0,
            );
            let mut movie_params: Vec<Value> = vec![sql_text(&uid)];
            movie_params.extend(lib_filter.1.iter().cloned());
            movie_params.extend(off_params.iter().cloned());
            movie_params.extend(path_params.iter().cloned());
            movie_params.extend(rule_params.iter().cloned());
            movie_params.push(sql_i64(limit));
            let mut stmt = conn.prepare(&movies_sql)?;
            let mut rows = stmt.query(params_from_iter(movie_params))?;
            let mut merged: Vec<(i64, Json)> = Vec::new();
            while let Some(r) = rows.next()? {
                let row = MediaRow::from_row(r)?;
                let at = row.mtime;
                merged.push((at, to_item(&row)));
            }
            for g in &series_rows {
                let Some(cid) = &g.cover_id else { continue };
                let Some(row) = cover_map.get(cid) else {
                    continue;
                };
                merged.push((g.at, series_card(g, row)));
            }
            merged.sort_by_key(|a| std::cmp::Reverse(a.0));
            merged.truncate(limit as usize);
            Ok(merged.into_iter().map(|x| x.1).collect::<Vec<_>>())
        })
        .await;
    match res {
        Ok(items) => json_ok(json!({ "items": items, "nextCursor": Json::Null })),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new()
        .route("/api/v1/video/smart-albums", get(list))
        .route("/api/v1/video/smart-albums/items", get(items))
}

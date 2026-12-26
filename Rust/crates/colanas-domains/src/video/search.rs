//! 影视全局搜索（迁移自 `src/modules/video/routes/search.ts`）。

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::get;
use colanas_core::error::ApiError;
use colanas_core::json_util::js_number;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use rusqlite::params_from_iter;
use rusqlite::types::Value;
use serde_json::{Value as Json, json};

use crate::files::visibility::visibility_of;
use crate::video::actor_avatars::actor_avatar_url_of;
use crate::video::series_sql::{series_cover_id_sql, series_poster_id_sql};
use crate::video::sources::{offline_cond, offline_smb_prefixes, path_where, sql_i64, sql_text};
use crate::video::util::{MediaRow, fts_phrase, like_pattern, opt_i64, opt_str, to_item};

use crate::video::{query_str, uid_of};

async fn search(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let query = parse_query(req.uri().query());
    let term = query_str(&query, "q").trim().to_string();
    let limit_raw = match query.get("limit") {
        Some(v) => js_number(Some(v)),
        None => f64::NAN,
    };
    let limit_f = if limit_raw.is_finite() && limit_raw != 0.0 {
        limit_raw
    } else {
        12.0
    };
    let limit = limit_f.clamp(1.0, 50.0).trunc() as i64;
    if term.is_empty() {
        return json_ok(json!({ "query": "", "items": [], "series": [], "actors": [] }));
    }

    let uid = uid_of(&req);
    let payload = crate::video::payload_of(&req);
    let vis = visibility_of(&state.config, &payload);
    let kw = like_pattern(&term);
    let fts = fts_phrase(&term);
    let offline = match state.db.read(|conn| Ok(offline_smb_prefixes(conn)?)).await {
        Ok(v) => v,
        Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
    };
    let (vis_sql, vis_params) = path_where(&vis, "v.rel_path");
    let (off_sql, off_params) = if offline.is_empty() {
        (String::new(), Vec::<Value>::new())
    } else {
        let (c, p) = offline_cond(&offline, "v.rel_path");
        (format!("and {c}"), p)
    };

    let query_owned = term.clone();
    let kw_owned = kw.clone();
    let fts_owned = fts.clone();
    let sql_agent = uid.clone();

    let res = state
        .db
        .read(move |conn| {
            // ------------------------------------------------------------ 影片
            let (item_where, item_params): (String, Vec<Value>) = match &fts_owned {
                Some(f) => (
                    "(v.rowid in (select rowid from video_items_fts where video_items_fts match ?)
                      or coalesce(v.search_pinyin, '') like ? escape '\\')"
                        .to_string(),
                    vec![sql_text(f), sql_text(&kw_owned)],
                ),
                None => (
                    "(coalesce(v.nfo_name, '') like ? escape '\\'
                      or coalesce(v.nfo_original_name, '') like ? escape '\\'
                      or v.title like ? escape '\\'
                      or v.rel_path like ? escape '\\'
                      or coalesce(v.code, '') like ? escape '\\'
                      or coalesce(v.nfo_actors, '') like ? escape '\\'
                      or coalesce(v.nfo_directors, '') like ? escape '\\'
                      or coalesce(v.search_pinyin, '') like ? escape '\\')"
                        .to_string(),
                    vec![
                        sql_text(&kw_owned),
                        sql_text(&kw_owned),
                        sql_text(&kw_owned),
                        sql_text(&kw_owned),
                        sql_text(&kw_owned),
                        sql_text(&kw_owned),
                        sql_text(&kw_owned),
                        sql_text(&kw_owned),
                    ],
                ),
            };
            let item_sql = format!(
                "select * from (
                   select v.*, exists(select 1 from video_watch w
                                       where w.item_id = v.id and w.owner_id = ?) as watched
                     from video_items v
                    where ({vis_sql}) {off_sql} and {item_where}
                 ) v
                 order by
                   case when coalesce(v.nfo_name, '') like ? escape '\\'
                          or v.title like ? escape '\\'
                          or coalesce(v.nfo_original_name, '') like ? escape '\\'
                        then 0 else 1 end,
                   v.mtime desc
                 limit ?"
            );
            let mut item_all: Vec<Value> = vec![sql_text(&sql_agent)];
            item_all.extend(vis_params.iter().cloned());
            item_all.extend(off_params.iter().cloned());
            item_all.extend(item_params);
            item_all.push(sql_text(&kw_owned));
            item_all.push(sql_text(&kw_owned));
            item_all.push(sql_text(&kw_owned));
            item_all.push(sql_i64(limit));
            let mut stmt = conn.prepare(&item_sql)?;
            let mut rows = stmt.query(params_from_iter(item_all))?;
            let mut items: Vec<Json> = Vec::new();
            while let Some(r) = rows.next()? {
                let row = MediaRow::from_row(r)?;
                items.push(to_item(&row));
            }

            // ------------------------------------------------------------ 剧集
            let series_sql = format!(
                "select v.series as name,
                        v.library_id,
                        count(*) as episodes,
                        {} as cover_id,
                        {} as poster_id
                   from video_items v
                  where v.series is not null and v.series <> ''
                    and ({vis_sql}) {off_sql}
                    and (v.series like ? escape '\\'
                         or v.series in (select x.series from video_items x
                                          where x.series is not null and x.series <> ''
                                            and coalesce(x.search_pinyin, '') like ? escape '\\'))
                  group by v.series, v.library_id
                  order by count(*) desc, v.series asc
                  limit ?",
                series_cover_id_sql("v"),
                series_poster_id_sql("v"),
            );
            let mut series_all: Vec<Value> = Vec::new();
            series_all.extend(vis_params.iter().cloned());
            series_all.extend(off_params.iter().cloned());
            series_all.push(sql_text(&kw_owned));
            series_all.push(sql_text(&kw_owned));
            series_all.push(sql_i64(limit));
            let mut stmt = conn.prepare(&series_sql)?;
            let mut rows = stmt.query(params_from_iter(series_all))?;
            let mut series: Vec<Json> = Vec::new();
            while let Some(r) = rows.next()? {
                series.push(json!({
                    "name": opt_str(r, "name")?.unwrap_or_default(),
                    "libraryId": opt_str(r, "library_id")?.unwrap_or_default(),
                    "episodes": opt_i64(r, "episodes")?.unwrap_or(0),
                    "coverId": opt_str(r, "cover_id")?,
                    "posterId": opt_str(r, "poster_id")?,
                }));
            }

            // ------------------------------------------------------------ 演员
            let actor_sql = "select a.id as key, a.name, a.thumb_path, a.avatar_file, a.profile,
                                    (select count(*) from jp_actor_items ai
                                       join video_items i on i.id = ai.item_id
                                      where ai.actor_id = a.id) as count
                               from jp_actors a
                              where a.name like ? escape '\\'
                              order by count desc, a.name asc
                              limit ?";
            let mut stmt = conn.prepare(actor_sql)?;
            let mut rows =
                stmt.query(params_from_iter(vec![sql_text(&kw_owned), sql_i64(limit)]))?;
            let mut actors: Vec<Json> = Vec::new();
            while let Some(r) = rows.next()? {
                let key = opt_str(r, "key")?.unwrap_or_default();
                let thumb = opt_str(r, "thumb_path")?;
                let avatar_file = opt_str(r, "avatar_file")?;
                let profile = opt_str(r, "profile")?;
                let avatar_url = actor_avatar_url_of(
                    &key,
                    thumb.as_deref(),
                    avatar_file.as_deref(),
                    profile.as_deref(),
                );
                actors.push(json!({
                    "key": key,
                    "name": opt_str(r, "name")?.unwrap_or_default(),
                    "avatarUrl": avatar_url,
                    "count": opt_i64(r, "count")?.unwrap_or(0),
                }));
            }

            Ok((items, series, actors))
        })
        .await;
    match res {
        Ok((items, series, actors)) => json_ok(json!({
            "query": query_owned,
            "items": items,
            "series": series,
            "actors": actors,
        })),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new().route("/api/v1/video/search", get(search))
}

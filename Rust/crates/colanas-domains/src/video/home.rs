//! 影视首页与剧集展示信息（迁移自 `src/modules/video/routes/items.ts` 的 `/video/home`
//! 与 `src/modules/video/routes/series-display.ts` 的 `/video/series/display`）。

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::get;
use colanas_core::error::ApiError;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, params_from_iter};
use serde_json::{Map, Value as Json, json};

use crate::files::visibility::{Visibility, path_visible, visibility_of};
use crate::video::image_scope::normalize_lib_type;
use crate::video::series_sql::{series_cover_id_sql, series_poster_id_sql, watched_episodes_sql};
use crate::video::series_title::{load_series_display, localize_home_titles};
use crate::video::sources::{
    normalize_conn_type, offline_cond, offline_smb_prefixes, path_where, sources_of_many, sql_text,
};
use crate::video::util::{MediaRow, opt_f64, opt_i64, opt_str, to_item};
use crate::video::{limit_of, payload_of, uid_of};

const ONLINE_NO: i64 = 2;

struct HomeData {
    sources: Vec<Json>,
    recommend: Vec<Json>,
    recent_play: Vec<Json>,
    recent_add: Vec<Json>,
    progress: Vec<Json>,
}

struct HomeLib {
    id: String,
    name: String,
    lib_type: Option<String>,
    jp_movie: Option<i64>,
    items: Option<i64>,
    conn_type: Option<String>,
    online_state: Option<i64>,
    show_in_home: Option<i64>,
    cover_id: Option<String>,
    image_cover_path: Option<String>,
}

fn lib_type_fields(jp_movie: Option<i64>, lib_type: Option<&str>) -> String {
    if jp_movie == Some(1) {
        "jp_movie".to_string()
    } else {
        normalize_lib_type(lib_type)
    }
}

fn offline_alias_clause(offline: &[String], column: &str) -> (String, Vec<SqlValue>) {
    if offline.is_empty() {
        (String::new(), Vec::new())
    } else {
        let (c, p) = offline_cond(offline, column);
        (format!("and {c}"), p)
    }
}

fn drop_shared_media(rows: &mut [MediaRow], min_shared: usize) {
    let mut counter: HashMap<String, usize> = HashMap::new();
    for r in rows.iter() {
        let rel = r.rel_path.replace('\\', "/");
        let dir = match rel.rfind('/') {
            Some(pos) => rel[..=pos].to_string(),
            None => String::new(),
        };
        let poster = r.nfo_poster.as_deref().unwrap_or("").trim().to_string();
        if dir.is_empty() || poster.is_empty() {
            continue;
        }
        *counter.entry(format!("{dir}\0{poster}")).or_insert(0) += 1;
    }
    for r in rows.iter_mut() {
        let rel = r.rel_path.replace('\\', "/");
        let dir = match rel.rfind('/') {
            Some(pos) => rel[..=pos].to_string(),
            None => String::new(),
        };
        let poster = r.nfo_poster.as_deref().unwrap_or("").trim().to_string();
        if dir.is_empty() || poster.is_empty() {
            continue;
        }
        if counter
            .get(&format!("{dir}\0{poster}"))
            .copied()
            .unwrap_or(0)
            >= min_shared
        {
            r.nfo_poster = None;
            r.nfo_thumb = None;
        }
    }
}

fn load_watched_rows(
    conn: &Connection,
    sql: &str,
    sql_params: &[SqlValue],
) -> rusqlite::Result<Vec<MediaRow>> {
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.query(params_from_iter(sql_params.iter()))?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        out.push(MediaRow::from_row(r)?);
    }
    Ok(out)
}

fn image_row_home(row: &rusqlite::Row<'_>) -> rusqlite::Result<MediaRow> {
    Ok(MediaRow {
        id: opt_str(row, "id")?.unwrap_or_default(),
        library_id: opt_str(row, "library_id")?.unwrap_or_default(),
        rel_path: opt_str(row, "rel_path")?.unwrap_or_default(),
        title: opt_str(row, "title")?.unwrap_or_default(),
        width: opt_i64(row, "width")?,
        height: opt_i64(row, "height")?,
        container: opt_str(row, "mime")?.unwrap_or_default(),
        size: opt_i64(row, "size")?.unwrap_or(0),
        mtime: opt_i64(row, "mtime")?.unwrap_or(0),
        media_type: Some("image".to_string()),
        taken_at: opt_i64(row, "taken_at")?,
        ..Default::default()
    })
}

fn recent_series_of(
    conn: &Connection,
    library_id: &str,
    limit: i64,
    offline: &[String],
    uid: &str,
) -> rusqlite::Result<Vec<Json>> {
    let (offv, offp) = offline_alias_clause(offline, "v.rel_path");
    let grouped_sql = format!(
        "select v.series as name, count(distinct coalesce(v.season, 0)) as seasons, \
                count(*) as episodes, {} as watched_episodes, {} as cover_id, \
                {} as poster_id, max(v.mtime) as at \
           from video_items v \
           left join video_watch w on w.item_id = v.id and w.owner_id = ? \
          where v.library_id = ? and v.media_type = 'video' \
            and v.series is not null and v.series <> '' {offv} \
          group by v.series order by at desc limit ?",
        watched_episodes_sql("w"),
        series_cover_id_sql("v"),
        series_poster_id_sql("v")
    );
    let mut grouped: Vec<(f64, Json)> = Vec::new();
    {
        let mut ps: Vec<SqlValue> = vec![sql_text(uid), sql_text(library_id)];
        ps.extend(offp.clone());
        ps.push(SqlValue::Integer(limit));
        let mut stmt = conn.prepare(&grouped_sql)?;
        let mut rows = stmt.query(params_from_iter(ps.iter()))?;
        while let Some(r) = rows.next()? {
            let name = opt_str(r, "name")?.unwrap_or_default();
            let seasons = opt_i64(r, "seasons")?.unwrap_or(0);
            let episodes = opt_i64(r, "episodes")?.unwrap_or(0);
            let watched_episodes = opt_i64(r, "watched_episodes")?.unwrap_or(0);
            let cover_id = opt_str(r, "cover_id")?;
            let poster_id = opt_str(r, "poster_id")?;
            let at = opt_i64(r, "at")?.unwrap_or(0) as f64;
            grouped.push((
                at,
                json!({
                    "name": name,
                    "seasons": if seasons == 0 { 1 } else { seasons },
                    "episodes": episodes,
                    "watchedEpisodes": watched_episodes,
                    "coverId": cover_id,
                    "posterId": poster_id,
                }),
            ));
        }
    }
    let solos_sql = format!(
        "select v.id, coalesce(nullif(v.nfo_name, ''), v.title) as name, v.mtime as at, \
                case when w.item_id is not null then 1 else 0 end as watched, \
                case when nullif(v.nfo_poster, '') is not null then v.id end as poster_id \
           from video_items v \
           left join video_watch w on w.item_id = v.id and w.owner_id = ? \
          where v.library_id = ? and v.media_type = 'video' \
            and (v.series is null or v.series = '') {offv} \
          order by v.mtime desc limit ?"
    );
    let mut solos: Vec<(f64, Json)> = Vec::new();
    {
        let mut ps: Vec<SqlValue> = vec![sql_text(uid), sql_text(library_id)];
        ps.extend(offp);
        ps.push(SqlValue::Integer(limit));
        let mut stmt = conn.prepare(&solos_sql)?;
        let mut rows = stmt.query(params_from_iter(ps.iter()))?;
        while let Some(r) = rows.next()? {
            let id = opt_str(r, "id")?.unwrap_or_default();
            let name = opt_str(r, "name")?.unwrap_or_default();
            let at = opt_i64(r, "at")?.unwrap_or(0) as f64;
            let watched = opt_i64(r, "watched")?.unwrap_or(0);
            let poster_id = opt_str(r, "poster_id")?;
            solos.push((
                at,
                json!({
                    "name": name,
                    "seasons": 1,
                    "episodes": 1,
                    "watchedEpisodes": if watched == 0 { 0 } else { watched },
                    "coverId": id,
                    "posterId": poster_id,
                }),
            ));
        }
    }
    let mut merged: Vec<(f64, Json)> = Vec::new();
    merged.extend(grouped);
    merged.extend(solos);
    merged.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(Ordering::Equal));
    Ok(merged
        .into_iter()
        .take(limit.max(0) as usize)
        .map(|x| x.1)
        .collect())
}

struct PlayRow {
    media: MediaRow,
    position: String,
    percent: i64,
    updated: i64,
}

fn build_home(
    conn: &Connection,
    vis: &Visibility,
    uid: &str,
    rec_limit: i64,
    play_limit: i64,
    add_limit: i64,
) -> rusqlite::Result<HomeData> {
    let offline = offline_smb_prefixes(conn)?;

    // ---------------------------------------------------------------- 库列表与来源
    let (off_sql_lib, off_params_lib) = offline_alias_clause(&offline, "i.rel_path");
    let lib_sql = format!(
        "select l.id, l.name, l.lib_type, l.jp_movie, l.items, l.conn_type, l.online_state, \
                l.show_in_home, l.sort_order, \
                (select i.id from video_items i where i.library_id = l.id {off_sql_lib} \
                  order by (case when coalesce(nullif(i.nfo_poster, ''), nullif(i.nfo_thumb, '')) is not null \
                                 then 0 else 1 end), i.mtime desc limit 1) as cover_id, \
                (select i.rel_path from image_items i where i.library_id = l.id {off_sql_lib} \
                  order by coalesce(i.taken_at, 0) desc, i.id desc limit 1) as image_cover_path \
           from video_libraries l \
          order by coalesce(l.sort_order, 0) asc, l.created_at asc"
    );
    let mut lib_params: Vec<SqlValue> = Vec::new();
    lib_params.extend(off_params_lib.clone());
    lib_params.extend(off_params_lib);
    let libs: Vec<HomeLib> = {
        let mut stmt = conn.prepare(&lib_sql)?;
        let mut rows = stmt.query(params_from_iter(lib_params.iter()))?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(HomeLib {
                id: opt_str(r, "id")?.unwrap_or_default(),
                name: opt_str(r, "name")?.unwrap_or_default(),
                lib_type: opt_str(r, "lib_type")?,
                jp_movie: opt_i64(r, "jp_movie")?,
                items: opt_i64(r, "items")?,
                conn_type: opt_str(r, "conn_type")?,
                online_state: opt_i64(r, "online_state")?,
                show_in_home: opt_i64(r, "show_in_home")?,
                cover_id: opt_str(r, "cover_id")?,
                image_cover_path: opt_str(r, "image_cover_path")?,
            });
        }
        out
    };
    let lib_ids: Vec<String> = libs.iter().map(|l| l.id.clone()).collect();
    let sources_by_lib = sources_of_many(conn, &lib_ids)?;

    let visible_libs: Vec<&HomeLib> = libs
        .iter()
        .filter(|l| {
            let show_ok = l.show_in_home.unwrap_or(0) != 0;
            let smb_offline = normalize_conn_type(l.conn_type.as_deref()) == "smb"
                && l.online_state.unwrap_or(0) == ONLINE_NO;
            let acl_ok = if vis.unrestricted {
                true
            } else {
                match sources_by_lib.get(&l.id) {
                    Some(rows) if !rows.is_empty() => {
                        rows.iter().any(|s| path_visible(vis, &s.root_path))
                    }
                    _ => path_visible(vis, ""),
                }
            };
            show_ok && !smb_offline && acl_ok
        })
        .collect();
    let visible_ids: Vec<String> = visible_libs.iter().map(|l| l.id.clone()).collect();

    let sources_json: Vec<Json> = visible_libs
        .iter()
        .map(|l| {
            let lt = lib_type_fields(l.jp_movie, l.lib_type.as_deref());
            let cover_truthy = l
                .cover_id
                .as_deref()
                .map(|s| !s.is_empty())
                .unwrap_or(false);
            let image_truthy = l
                .image_cover_path
                .as_deref()
                .map(|s| !s.is_empty())
                .unwrap_or(false);
            let cover_path = if cover_truthy {
                Json::Null
            } else {
                json!(l.image_cover_path)
            };
            let cover_kind = if cover_truthy {
                json!("video")
            } else if image_truthy {
                json!("image")
            } else {
                // TS 响应 schema 里 coverKind 是可选非空字符串，fast-json-stringify 会把 null 输出成 ""
                json!("")
            };
            json!({
                "id": l.id,
                "name": l.name,
                "libType": lt,
                "items": l.items.unwrap_or(0),
                "onlineState": l.online_state.unwrap_or(0),
                "coverId": l.cover_id,
                "coverPath": cover_path,
                "coverKind": cover_kind,
            })
        })
        .collect();

    let (lib_filter, lib_filter_params) = if visible_ids.is_empty() {
        ("and 1 = 0".to_string(), Vec::<SqlValue>::new())
    } else {
        let qs = vec!["?"; visible_ids.len()].join(", ");
        (
            format!("and v.library_id in ({qs})"),
            visible_ids.iter().map(|id| sql_text(id)).collect(),
        )
    };
    let (offv, offv_params) = offline_alias_clause(&offline, "v.rel_path");
    let (pw, pw_params) = path_where(vis, "v.rel_path");

    // ---------------------------------------------------------------- 推荐：电影
    let movie_sql = format!(
        "select v.*, exists(select 1 from video_watch w where w.item_id = v.id and w.owner_id = ?) as watched \
           from video_items v \
          where v.media_type = 'video' {lib_filter} {offv} \
            and (v.series is null or v.series = '') and ({pw}) \
            and not exists(select 1 from video_watch w2 where w2.item_id = v.id and w2.owner_id = ?) \
          order by coalesce(v.nfo_score, 0) desc, v.mtime desc limit ?"
    );
    let mut movie_params: Vec<SqlValue> = vec![sql_text(uid)];
    movie_params.extend(lib_filter_params.clone());
    movie_params.extend(offv_params.clone());
    movie_params.extend(pw_params.clone());
    movie_params.push(sql_text(uid));
    movie_params.push(SqlValue::Integer(rec_limit));
    let mut movie_rows = load_watched_rows(conn, &movie_sql, &movie_params)?;

    // ---------------------------------------------------------------- 推荐：剧集聚合
    let series_sql = format!(
        "select library_id, series as name, count(distinct coalesce(season, 0)) as seasons, \
                count(*) as episodes, sum(watched) as watched_episodes, \
                {} as cover_id, \
                min(case when nullif(nfo_poster, '') is not null then id end) as poster_id, \
                max(case when not watched then coalesce(nfo_score, 0) else -1 end) as rank_score, \
                max(case when not watched then mtime else 0 end) as rank_at \
           from (select v.*, exists(select 1 from video_watch w where w.item_id = v.id and w.owner_id = ?) as watched \
                   from video_items v) v \
          where media_type = 'video' {lib_filter} {offv} and ({pw}) \
            and series is not null and series <> '' \
          group by library_id, series \
         having max(case when not watched then 1 else 0 end) = 1 \
          order by rank_score desc, rank_at desc limit ?",
        series_cover_id_sql("v")
    );
    let mut series_params: Vec<SqlValue> = vec![sql_text(uid)];
    series_params.extend(lib_filter_params.clone());
    series_params.extend(offv_params.clone());
    series_params.extend(pw_params.clone());
    series_params.push(SqlValue::Integer(rec_limit));

    struct SeriesGroup {
        name: String,
        seasons: i64,
        episodes: i64,
        watched_episodes: i64,
        cover_id: Option<String>,
        poster_id: Option<String>,
        rank_score: f64,
        rank_at: f64,
    }
    let series_groups: Vec<SeriesGroup> = {
        let mut stmt = conn.prepare(&series_sql)?;
        let mut rows = stmt.query(params_from_iter(series_params.iter()))?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(SeriesGroup {
                name: opt_str(r, "name")?.unwrap_or_default(),
                seasons: opt_i64(r, "seasons")?.unwrap_or(0),
                episodes: opt_i64(r, "episodes")?.unwrap_or(0),
                watched_episodes: opt_i64(r, "watched_episodes")?.unwrap_or(0),
                cover_id: opt_str(r, "cover_id")?,
                poster_id: opt_str(r, "poster_id")?,
                rank_score: opt_f64(r, "rank_score")?.unwrap_or(0.0),
                rank_at: opt_i64(r, "rank_at")?.unwrap_or(0) as f64,
            });
        }
        out
    };

    let mut cover_ids: Vec<String> = Vec::new();
    let mut seen_cover: HashSet<String> = HashSet::new();
    for g in &series_groups {
        if let Some(cid) = g.cover_id.as_deref()
            && !cid.is_empty()
            && seen_cover.insert(cid.to_string())
        {
            cover_ids.push(cid.to_string());
        }
    }
    let mut cover_by_id: HashMap<String, MediaRow> = HashMap::new();
    if !cover_ids.is_empty() {
        let qs = vec!["?"; cover_ids.len()].join(", ");
        let sql = format!(
            "select v.*, exists(select 1 from video_watch w where w.item_id = v.id and w.owner_id = ?) as watched \
               from video_items v where v.id in ({qs})"
        );
        let mut ps: Vec<SqlValue> = vec![sql_text(uid)];
        ps.extend(cover_ids.iter().map(|id| sql_text(id)));
        for row in load_watched_rows(conn, &sql, &ps)? {
            cover_by_id.insert(row.id.clone(), row);
        }
    }

    let mut ranked: Vec<(f64, f64, Json)> = Vec::new();
    drop_shared_media(&mut movie_rows, 3);
    for r in &movie_rows {
        ranked.push((r.nfo_score.unwrap_or(0.0), r.mtime as f64, to_item(r)));
    }
    for g in &series_groups {
        let Some(row) = g.cover_id.as_deref().and_then(|id| cover_by_id.get(id)) else {
            continue;
        };
        let mut item = to_item(row);
        if let Some(obj) = item.as_object_mut() {
            obj.insert("title".to_string(), json!(g.name));
            obj.insert("season".to_string(), Json::Null);
            obj.insert("episode".to_string(), Json::Null);
            obj.insert(
                "seriesInfo".to_string(),
                json!({
                    "name": g.name,
                    "seasons": if g.seasons == 0 { 1 } else { g.seasons },
                    "episodes": g.episodes,
                    "watchedEpisodes": g.watched_episodes,
                    "coverId": g.cover_id,
                    "posterId": g.poster_id,
                }),
            );
        }
        ranked.push((g.rank_score, g.rank_at, item));
    }
    ranked.sort_by(|a, b| {
        let c = b.0.partial_cmp(&a.0).unwrap_or(Ordering::Equal);
        if c != Ordering::Equal {
            c
        } else {
            b.1.partial_cmp(&a.1).unwrap_or(Ordering::Equal)
        }
    });
    let recommend: Vec<Json> = ranked
        .into_iter()
        .take(rec_limit.max(0) as usize)
        .map(|x| x.2)
        .collect();

    // ---------------------------------------------------------------- 继续观看
    let play_sql = format!(
        "select v.*, p.position as p_position, p.percent as p_percent, p.updated_at as p_updated, \
                exists(select 1 from video_watch w where w.item_id = v.id and w.owner_id = ?) as watched \
           from video_progress p \
           join video_items v on v.id = p.item_id \
          where p.owner_id = ? and p.percent > 0 and p.percent < 95 {lib_filter} {offv} and ({pw}) \
          order by p.updated_at desc limit ?"
    );
    let mut play_params: Vec<SqlValue> = vec![sql_text(uid), sql_text(uid)];
    play_params.extend(lib_filter_params.clone());
    play_params.extend(offv_params.clone());
    play_params.extend(pw_params.clone());
    play_params.push(SqlValue::Integer(play_limit));
    let play_rows: Vec<PlayRow> = {
        let mut stmt = conn.prepare(&play_sql)?;
        let mut rows = stmt.query(params_from_iter(play_params.iter()))?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(PlayRow {
                media: MediaRow::from_row(r)?,
                position: opt_str(r, "p_position")?.unwrap_or_default(),
                percent: opt_i64(r, "p_percent")?.unwrap_or(0),
                updated: opt_i64(r, "p_updated")?.unwrap_or(0),
            });
        }
        out
    };
    let recent_play: Vec<Json> = play_rows.iter().map(|r| to_item(&r.media)).collect();
    let progress: Vec<Json> = play_rows
        .iter()
        .map(|r| {
            json!({
                "itemId": r.media.id,
                "position": r.position,
                "percent": r.percent,
                "updatedAt": r.updated,
            })
        })
        .collect();

    // ---------------------------------------------------------------- 每库最近添加
    let mut recent_add: Vec<Json> = Vec::new();
    for l in visible_libs {
        if l.items.unwrap_or(0) == 0 {
            continue;
        }
        let lt = lib_type_fields(l.jp_movie, l.lib_type.as_deref());
        let mut entries: Vec<(f64, Json)> = Vec::new();
        if lt != "image" {
            let add_v_sql = format!(
                "select v.*, exists(select 1 from video_watch w where w.item_id = v.id and w.owner_id = ?) as watched \
                   from video_items v \
                  where v.library_id = ? and v.media_type = 'video' {offv} and ({pw}) \
                  order by v.mtime desc limit ?"
            );
            let mut ps: Vec<SqlValue> = vec![sql_text(uid), sql_text(&l.id)];
            ps.extend(offv_params.clone());
            ps.extend(pw_params.clone());
            ps.push(SqlValue::Integer(add_limit));
            let mut rows = load_watched_rows(conn, &add_v_sql, &ps)?;
            drop_shared_media(&mut rows, 3);
            for r in &rows {
                entries.push((r.mtime as f64, to_item(r)));
            }
        }
        if lt == "image" || lt == "mixed" {
            let (offi, offi_params) = offline_alias_clause(&offline, "rel_path");
            let (pwi, pwi_params) = path_where(vis, "rel_path");
            let img_sql = format!(
                "select * from image_items where library_id = ? {offi} and ({pwi}) \
                  order by coalesce(taken_at, 0) desc, id desc limit ?"
            );
            let mut ps: Vec<SqlValue> = vec![sql_text(&l.id)];
            ps.extend(offi_params);
            ps.extend(pwi_params);
            ps.push(SqlValue::Integer(add_limit));
            let mut stmt = conn.prepare(&img_sql)?;
            let mut rows = stmt.query(params_from_iter(ps.iter()))?;
            while let Some(r) = rows.next()? {
                let media = image_row_home(r)?;
                let taken = media.taken_at.unwrap_or(0);
                let at = if taken != 0 {
                    taken as f64
                } else if media.mtime != 0 {
                    media.mtime as f64
                } else {
                    0.0
                };
                entries.push((at, to_item(&media)));
            }
        }
        if entries.is_empty() {
            continue;
        }
        entries.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(Ordering::Equal));
        let lib_items: Vec<Json> = entries
            .into_iter()
            .take(add_limit.max(0) as usize)
            .map(|x| x.1)
            .collect();
        let mut row = Map::new();
        row.insert("libraryId".to_string(), json!(l.id));
        row.insert("libraryName".to_string(), json!(l.name));
        row.insert("libType".to_string(), json!(lt));
        row.insert("items".to_string(), json!(lib_items));
        if lt == "tv" || lt == "short_tv" {
            let series = recent_series_of(conn, &l.id, add_limit, &offline, uid)?;
            row.insert("series".to_string(), json!(series));
        }
        recent_add.push(Json::Object(row));
    }

    Ok(HomeData {
        sources: sources_json,
        recommend,
        recent_play,
        recent_add,
        progress,
    })
}

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

async fn handle_home(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let query = parse_query(req.uri().query());
    let rec_limit = limit_of(query.get("recommendLimit"), 11.0, 30.0);
    let play_limit = limit_of(query.get("recentPlayLimit"), 20.0, 50.0);
    let add_limit = limit_of(query.get("recentAddLimit"), 20.0, 50.0);
    let uid = uid_of(&req);
    let payload = payload_of(&req);
    let vis = visibility_of(&state.config, &payload);
    let data = state
        .db
        .read(move |conn| {
            Ok(build_home(
                conn, &vis, &uid, rec_limit, play_limit, add_limit,
            )?)
        })
        .await;
    let mut data = match data {
        Ok(d) => d,
        Err(e) => return internal(&rid, e),
    };
    localize_home_titles(&state, &mut data.recommend).await;
    json_ok(json!({
        "sources": data.sources,
        "recommend": data.recommend,
        "recentPlay": data.recent_play,
        "recentAdd": data.recent_add,
        "progress": data.progress,
    }))
}

async fn handle_series_display(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let rows = state
        .db
        .read(|conn| {
            let mut stmt = conn.prepare(
                "select series as name, min(rel_path) as path
                   from video_items
                  where series is not null and series <> ''
                  group by series",
            )?;
            let mut rs = stmt.query([])?;
            let mut out: Vec<(String, String)> = Vec::new();
            while let Some(r) = rs.next()? {
                out.push((
                    opt_str(r, "name")?.unwrap_or_default(),
                    opt_str(r, "path")?.unwrap_or_default(),
                ));
            }
            Ok(out)
        })
        .await;
    let rows = match rows {
        Ok(r) => r,
        Err(e) => return internal(&rid, e),
    };
    let items = load_series_display(&state, &rows).await;
    json_ok(json!({ "items": items }))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new()
        .route("/api/v1/video/home", get(handle_home))
        .route("/api/v1/video/series/display", get(handle_series_display))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_lib_type_fields() {
        assert_eq!(lib_type_fields(Some(1), Some("movie")), "jp_movie");
        assert_eq!(lib_type_fields(Some(0), Some("mixed")), "mixed");
        assert_eq!(lib_type_fields(None, Some("bogus")), "movie");
        assert_eq!(lib_type_fields(None, None), "movie");
    }
}

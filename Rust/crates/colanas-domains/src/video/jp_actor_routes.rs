//! 日系演员列表 / 作品 / 库自动字幕开关：
//! `GET /video/jp_actor/list`、`GET /video/jp_actor/works`、`POST /video/library/auto_subtitle`
//! （迁移自 `src/modules/video/jp-routes.ts` 对应片段）。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::{get, post};
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::{js_number, js_string};
use colanas_http::query::parse_query;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, params_from_iter};
use serde_json::{Map, Value, json};

use crate::video::actor_avatars::actor_avatar_url_of;
use crate::video::actors::actor_key;
use crate::video::jp_filter::ltx_cond_sql;
use crate::video::sources::{offline_cond, offline_smb_prefixes, source_root_cond};
use crate::video::util::{MediaRow, opt_f64, opt_i64, opt_str, to_item};
use crate::video::{query_str, uid_of};

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

fn not_found(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::NotFound, msg), rid)
}

#[derive(Default)]
struct ActorFilterQ {
    library_id: String,
    resolution: String,
    jp_tag: String,
    genre: String,
    source_id: String,
}

impl ActorFilterQ {
    fn from_query(q: &Map<String, Value>) -> Self {
        ActorFilterQ {
            library_id: query_str(q, "libraryId"),
            resolution: query_str(q, "resolution"),
            jp_tag: query_str(q, "jpTag"),
            genre: query_str(q, "genre"),
            source_id: query_str(q, "sourceId"),
        }
    }
}

fn resolution_cond_alias(key: &str, alias: &str) -> Option<String> {
    match key.trim().to_lowercase().as_str() {
        "4k" | "2160" => Some(format!("{alias}.is_4k = 1")),
        "1080" => Some(format!(
            "({alias}.is_4k = 0 and coalesce({alias}.height, 0) >= 1080)"
        )),
        _ => None,
    }
}

fn jp_tag_cond_alias(tag: &str, alias: &str) -> Option<String> {
    let rel = format!("{alias}.rel_path");
    match tag.trim().to_lowercase().as_str() {
        "uncensored" => Some(format!("{alias}.uncensored = 1")),
        "ltx" => Some(ltx_cond_sql(&rel)),
        "cracked" => Some(format!(
            "({alias}.uncensored = 1 or {})",
            ltx_cond_sql(&rel)
        )),
        _ => None,
    }
}

/// 与 TS `jpActorFilterCond` 同口径（sourceId → resolution → jpTag → genre）。
fn build_filter_cond(
    conn: &Connection,
    q: &ActorFilterQ,
    alias: &str,
) -> rusqlite::Result<(String, Vec<SqlValue>)> {
    let mut conds: Vec<String> = Vec::new();
    let mut params: Vec<SqlValue> = Vec::new();
    if !q.source_id.is_empty() {
        let mut stmt =
            conn.prepare("select id, root_path from video_library_sources where id = ?1")?;
        let mut rows = stmt.query([&q.source_id])?;
        let root: Option<String> = match rows.next()? {
            Some(r) => r.get::<_, Option<String>>(1).ok().flatten(),
            None => None,
        };
        match root {
            Some(root) => {
                let (sql, ps) = source_root_cond(&root, &format!("{alias}.rel_path"));
                conds.push(sql);
                params.extend(ps);
            }
            None => conds.push("1 = 0".to_string()),
        }
    }
    if let Some(sql) = resolution_cond_alias(&q.resolution, alias) {
        conds.push(sql);
    }
    if let Some(sql) = jp_tag_cond_alias(&q.jp_tag, alias) {
        conds.push(sql);
    }
    let genre = q.genre.trim();
    if !genre.is_empty() {
        let escaped: String = genre
            .chars()
            .flat_map(|c| {
                if matches!(c, '%' | '_' | '\\') {
                    vec!['\\', c]
                } else {
                    vec![c]
                }
            })
            .collect();
        conds.push(format!(
            "coalesce({alias}.nfo_genres, '') like ? escape '\\'"
        ));
        params.push(SqlValue::Text(format!("%\"{escaped}\"%")));
    }
    if conds.is_empty() {
        Ok(("1 = 1".to_string(), params))
    } else {
        Ok((conds.join(" and "), params))
    }
}

struct RawActorRow {
    actor_id: String,
    name: String,
    thumb_path: String,
    avatar_file: String,
    profile: Option<String>,
    cover_item_id: Option<String>,
    item_id: String,
    created_at: i64,
    votes: f64,
    score: f64,
    watched: bool,
}

struct SortedActor {
    item: Value,
    name: String,
    favorite: bool,
    unwatched: i64,
    latest: i64,
    hot: f64,
}

struct Agg {
    key: String,
    name: String,
    thumb: String,
    avatar_file: String,
    profile: Option<String>,
    count: i64,
    unwatched: i64,
    hot: f64,
    hot_total: f64,
    score_sum: f64,
    rated: i64,
    latest: i64,
    cover_id: Option<String>,
    cover_hot: f64,
    cover_at: i64,
    hand_cover: Option<String>,
}

fn clamp_list_limit(q: &Map<String, Value>) -> i64 {
    let n = match q.get("limit") {
        Some(v) => js_number(Some(v)),
        None => 0.0,
    };
    if !n.is_finite() || n == 0.0 {
        500
    } else {
        (n.trunc() as i64).clamp(1, 2000)
    }
}

fn profile_num(v: Option<&Value>) -> i64 {
    let n = js_number(v);
    if n.is_finite() && n > 0.0 {
        (n + 0.5).floor() as i64
    } else {
        0
    }
}

fn profile_string(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(v) => js_string(Some(v)),
    }
}

async fn actor_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let limit = clamp_list_limit(&q) as usize;
    let owner = uid_of(&req);
    let include_blocked =
        ["1", "true", "yes"].contains(&query_str(&q, "includeBlocked").to_lowercase().as_str());
    let fq = ActorFilterQ::from_query(&q);

    let owner_for_read = owner.clone();
    let data = state
        .db
        .read(move |conn| {
            let offline = offline_smb_prefixes(conn)?;
            let (filter_sql, filter_params) = build_filter_cond(conn, &fq, "i")?;
            let mut sql = String::from(
                "select a.id as actor_id, a.name, a.thumb_path, a.avatar_file, a.profile, a.cover_item_id, \
                        i.id as item_id, i.created_at, \
                        coalesce(i.jp_hot_votes, 0) as jp_hot_votes, \
                        coalesce(i.jp_hot_score, 0) as jp_hot_score, \
                        exists(select 1 from video_watch w where w.item_id = i.id and w.owner_id = ?) as watched \
                   from jp_actors a \
                   join jp_actor_items ai on ai.actor_id = a.id \
                   join video_items i on i.id = ai.item_id \
                  where i.media_type = 'video'",
            );
            let mut params: Vec<SqlValue> = vec![SqlValue::Text(owner_for_read.clone())];
            if !fq.library_id.is_empty() {
                sql.push_str(" and i.library_id = ?");
                params.push(SqlValue::Text(fq.library_id.clone()));
            }
            if !offline.is_empty() {
                let (off_sql, off_params) = offline_cond(&offline, "i.rel_path");
                sql.push_str(&format!(" and {off_sql}"));
                params.extend(off_params);
            }
            sql.push_str(&format!(" and {filter_sql} limit 60000"));
            params.extend(filter_params);

            let mut rows_out: Vec<RawActorRow> = Vec::new();
            {
                let mut stmt = conn.prepare(&sql)?;
                let mut rows = stmt.query(params_from_iter(params.iter()))?;
                while let Some(r) = rows.next()? {
                    rows_out.push(RawActorRow {
                        actor_id: opt_str(r, "actor_id")?.unwrap_or_default(),
                        name: opt_str(r, "name")?.unwrap_or_default(),
                        thumb_path: opt_str(r, "thumb_path")?.unwrap_or_default(),
                        avatar_file: opt_str(r, "avatar_file")?.unwrap_or_default(),
                        profile: opt_str(r, "profile")?,
                        cover_item_id: opt_str(r, "cover_item_id")?,
                        item_id: opt_str(r, "item_id")?.unwrap_or_default(),
                        created_at: opt_i64(r, "created_at")?.unwrap_or(0),
                        votes: opt_f64(r, "jp_hot_votes")?.unwrap_or(0.0),
                        score: opt_f64(r, "jp_hot_score")?.unwrap_or(0.0),
                        watched: opt_i64(r, "watched")?.unwrap_or(0) != 0,
                    });
                }
            }
            let mut favs: HashSet<String> = HashSet::new();
            {
                let mut stmt =
                    conn.prepare("select actor_key from video_actor_favorite where uid = ?1")?;
                let mut rows = stmt.query([&owner_for_read])?;
                while let Some(r) = rows.next()? {
                    if let Some(v) = r.get::<_, Option<String>>(0)? {
                        favs.insert(v);
                    }
                }
            }
            let mut blocks: HashSet<String> = HashSet::new();
            {
                let mut stmt =
                    conn.prepare("select actor_key from video_actor_block where uid = ?1")?;
                let mut rows = stmt.query([&owner_for_read])?;
                while let Some(r) = rows.next()? {
                    if let Some(v) = r.get::<_, Option<String>>(0)? {
                        blocks.insert(v);
                    }
                }
            }
            Ok((rows_out, favs, blocks, offline))
        })
        .await;
    let (rows, favs, blocks, offline) = match data {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };

    let mut order: Vec<String> = Vec::new();
    let mut map: HashMap<String, Agg> = HashMap::new();
    for r in rows {
        if !include_blocked && blocks.contains(&r.actor_id) {
            continue;
        }
        let g = map.entry(r.actor_id.clone()).or_insert_with(|| {
            order.push(r.actor_id.clone());
            Agg {
                key: r.actor_id.clone(),
                name: r.name.clone(),
                thumb: r.thumb_path.clone(),
                avatar_file: r.avatar_file.clone(),
                profile: r.profile.clone(),
                count: 0,
                unwatched: 0,
                hot: 0.0,
                hot_total: 0.0,
                score_sum: 0.0,
                rated: 0,
                latest: 0,
                cover_id: None,
                cover_hot: -1.0,
                cover_at: -1,
                hand_cover: None,
            }
        });
        let votes = r.votes;
        let score = r.score;
        let at = r.created_at;
        g.count += 1;
        if !r.watched {
            g.unwatched += 1;
        }
        if votes > g.hot {
            g.hot = votes;
        }
        g.hot_total += votes;
        if votes > 0.0 {
            g.score_sum += score;
            g.rated += 1;
        }
        if at > g.latest {
            g.latest = at;
        }
        if let Some(cov) = r.cover_item_id.as_deref()
            && !cov.is_empty()
            && cov == r.item_id
        {
            g.hand_cover = Some(r.item_id.clone());
        }
        let eligible = !r.watched;
        if (eligible || g.unwatched == 0)
            && (votes > g.cover_hot || (votes == g.cover_hot && at > g.cover_at))
        {
            g.cover_id = Some(r.item_id.clone());
            g.cover_hot = votes;
            g.cover_at = at;
        }
    }
    for g in map.values_mut() {
        if let Some(hc) = &g.hand_cover {
            g.cover_id = Some(hc.clone());
        }
    }

    let mut cover_ids: Vec<String> = Vec::new();
    for key in &order {
        if let Some(g) = map.get(key)
            && let Some(cid) = &g.cover_id
            && !cover_ids.contains(cid)
        {
            cover_ids.push(cid.clone());
        }
    }
    let mut covers: HashMap<String, Value> = HashMap::new();
    if !cover_ids.is_empty() {
        let owner2 = owner.clone();
        let covers_res = state
            .db
            .read(move |conn| {
                let ph = std::iter::repeat_n("?", cover_ids.len())
                    .collect::<Vec<_>>()
                    .join(",");
                let mut sql = format!(
                    "select v.*, cast(v.mtime / 1000 as integer) as taken_at, \
                            exists(select 1 from video_watch w where w.item_id = v.id and w.owner_id = ?) as watched, \
                            exists(select 1 from video_favorites f where f.item_id = v.id and f.owner_id = ? and f.media_type = 'video') as favorite \
                       from video_items v where v.id in ({ph})"
                );
                let mut params: Vec<SqlValue> = vec![SqlValue::Text(owner2.clone()), SqlValue::Text(owner2)];
                for id in &cover_ids {
                    params.push(SqlValue::Text(id.clone()));
                }
                if !offline.is_empty() {
                    let (off_sql, off_params) = offline_cond(&offline, "v.rel_path");
                    sql.push_str(&format!(" and {off_sql}"));
                    params.extend(off_params);
                }
                let mut stmt = conn.prepare(&sql)?;
                let mut rows = stmt.query(params_from_iter(params.iter()))?;
                let mut out = Vec::new();
                while let Some(r) = rows.next()? {
                    let fav = opt_i64(r, "favorite")?.unwrap_or(0) == 1;
                    let row = MediaRow::from_row(r)?;
                    let mut item = to_item(&row);
                    if fav && let Some(obj) = item.as_object_mut() {
                        obj.insert("favorite".into(), json!(true));
                    }
                    out.push((row.id.clone(), item));
                }
                Ok(out)
            })
            .await;
        match covers_res {
            Ok(v) => {
                for (id, item) in v {
                    covers.insert(id, item);
                }
            }
            Err(e) => return internal(&rid, e),
        }
    }

    let mut items: Vec<SortedActor> = Vec::new();
    // 有演员还没落盘头像 → 后台排一趟缓存任务（与 TS 相同，重复点击由 enqueueIfIdle 去重）
    if order
        .iter()
        .any(|k| map.get(k).is_some_and(|g| g.avatar_file.is_empty()))
    {
        let _ = state
            .queue
            .enqueue_if_idle(
                "video.actor.avatarCache",
                &json!({ "limit": 600 }),
                None,
                Some(1),
            )
            .await;
    }
    for key in &order {
        let Some(g) = map.get(key) else { continue };
        let favorite = favs.contains(&g.key);
        let blocked = blocks.contains(&g.key);
        let profile_map: Map<String, Value> = g
            .profile
            .as_deref()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .and_then(|v| match v {
                Value::Object(m) => Some(m),
                _ => None,
            })
            .unwrap_or_default();
        let score_avg = if g.rated > 0 {
            ((g.score_sum / g.rated as f64) * 100.0).round() / 100.0
        } else {
            0.0
        };
        let score_avg_val = if score_avg.fract() == 0.0 {
            json!(score_avg as i64)
        } else {
            json!(score_avg)
        };
        let avatar = actor_avatar_url_of(
            &g.key,
            Some(&g.thumb),
            Some(&g.avatar_file),
            g.profile.as_deref(),
        );
        let cover_item = g
            .cover_id
            .as_ref()
            .and_then(|id| covers.get(id).cloned())
            .unwrap_or(Value::Null);
        let hip = profile_map.get("hip").or_else(|| profile_map.get("hips"));
        let item = json!({
            "key": g.key,
            "name": g.name,
            "items": g.count,
            "favorite": favorite,
            "blocked": blocked,
            "avatarUrl": avatar,
            "sampleCover": Value::Null,
            "count": g.count,
            "unwatchedCount": g.unwatched,
            "hot": g.hot as i64,
            "hotTotal": g.hot_total as i64,
            "scoreAvg": score_avg_val,
            "ratedCount": g.rated,
            "latestCreateTime": g.latest,
            "coverItem": cover_item,
            "heightCm": profile_num(profile_map.get("heightCm")),
            "weightKg": profile_num(profile_map.get("weightKg")),
            "bust": profile_num(profile_map.get("bust")),
            "waist": profile_num(profile_map.get("waist")),
            "hip": profile_num(hip),
            "cup": profile_string(profile_map.get("cup")),
            "birthday": profile_string(profile_map.get("birthday")),
            "birthplace": profile_string(profile_map.get("birthplace")),
        });
        items.push(SortedActor {
            item,
            name: g.name.clone(),
            favorite,
            unwatched: g.unwatched,
            latest: g.latest,
            hot: g.hot,
        });
    }
    items.sort_by(|a, b| {
        b.favorite
            .cmp(&a.favorite)
            .then_with(|| (b.unwatched > 0).cmp(&(a.unwatched > 0)))
            .then_with(|| b.unwatched.cmp(&a.unwatched))
            .then_with(|| b.latest.cmp(&a.latest))
            .then_with(|| b.hot.total_cmp(&a.hot))
            .then_with(|| super::subtitles::locale_compare(&a.name, &b.name))
    });
    let out: Vec<Value> = items.into_iter().take(limit).map(|x| x.item).collect();
    json_ok(json!({ "items": out }))
}

fn clamp_works_limit(q: &Map<String, Value>) -> i64 {
    let n = match q.get("limit") {
        Some(v) => js_number(Some(v)),
        None => 0.0,
    };
    if !n.is_finite() || n == 0.0 {
        120
    } else {
        (n.trunc() as i64).clamp(1, 2000)
    }
}

struct WorksQ {
    key: String,
    name: String,
    limit: i64,
    library_id: String,
}

struct WorksCtx<'a> {
    owner: &'a str,
    wq: &'a WorksQ,
    filter_sql: &'a str,
    filter_params: &'a [SqlValue],
    offline: &'a [String],
}

fn select_works_rows(
    conn: &Connection,
    ctx: &WorksCtx<'_>,
    where_sql: &str,
    where_params: &[SqlValue],
) -> rusqlite::Result<Vec<Value>> {
    let owner = ctx.owner;
    let wq = ctx.wq;
    let mut sql = format!(
        "select v.*, cast(v.mtime / 1000 as integer) as taken_at, \
                exists(select 1 from video_watch w where w.item_id = v.id and w.owner_id = ?) as watched, \
                exists(select 1 from video_favorites f where f.item_id = v.id and f.owner_id = ? and f.media_type = 'video') as favorite \
           from video_items v \
          where v.media_type = 'video' and ({where_sql})"
    );
    let mut params: Vec<SqlValue> = vec![
        SqlValue::Text(owner.to_string()),
        SqlValue::Text(owner.to_string()),
    ];
    params.extend(where_params.iter().cloned());
    if !wq.library_id.is_empty() {
        sql.push_str(" and v.library_id = ?");
        params.push(SqlValue::Text(wq.library_id.clone()));
    }
    sql.push_str(&format!(" and {}", ctx.filter_sql));
    params.extend(ctx.filter_params.iter().cloned());
    if !ctx.offline.is_empty() {
        let (off_sql, off_params) = offline_cond(ctx.offline, "v.rel_path");
        sql.push_str(&format!(" and {off_sql}"));
        params.extend(off_params);
    }
    sql.push_str(
        " order by \
           case when exists (select 1 from video_favorites f2 where f2.item_id = v.id and f2.owner_id = ? and f2.media_type = 'video') then 0 else 1 end, \
           case when exists (select 1 from video_watch w2 where w2.item_id = v.id and w2.owner_id = ?) then 1 else 0 end, \
           coalesce(v.jp_hot_votes, 0) desc, \
           coalesce(v.jp_hot_score, 0) desc, \
           coalesce(v.nfo_year, 0) desc, \
           v.created_at desc, \
           v.id desc \
         limit ?",
    );
    params.push(SqlValue::Text(owner.to_string()));
    params.push(SqlValue::Text(owner.to_string()));
    params.push(SqlValue::Integer(wq.limit));
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params_from_iter(params.iter()))?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        let fav = opt_i64(r, "favorite")?.unwrap_or(0) == 1;
        let row = MediaRow::from_row(r)?;
        let mut item = to_item(&row);
        if let Some(obj) = item.as_object_mut() {
            obj.insert("favorite".into(), json!(fav));
        }
        out.push(item);
    }
    Ok(out)
}

async fn actor_works(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let limit = clamp_works_limit(&q);
    let owner = uid_of(&req);
    let raw_key = query_str(&q, "key");
    let raw_name = query_str(&q, "name");
    let name = raw_name.trim().to_string();
    let mut key = raw_key.trim().to_string();
    if key.is_empty() {
        key = actor_key(&name);
    }
    let wq = WorksQ {
        key: key.clone(),
        name: name.clone(),
        limit,
        library_id: query_str(&q, "libraryId"),
    };
    let fq = ActorFilterQ::from_query(&q);
    if key.is_empty() {
        return json_ok(json!({ "items": [], "total": 0 }));
    }
    let wq_owner = owner.clone();
    let result = state
        .db
        .read(move |conn| {
            let offline = offline_smb_prefixes(conn)?;
            let (filter_sql, filter_params) = build_filter_cond(conn, &fq, "v")?;
            let ctx = WorksCtx {
                owner: &wq_owner,
                wq: &wq,
                filter_sql: &filter_sql,
                filter_params: &filter_params,
                offline: &offline,
            };
            let where_link = "v.id in (select item_id from jp_actor_items where actor_id = ?)";
            let mut items =
                select_works_rows(conn, &ctx, where_link, &[SqlValue::Text(wq.key.clone())])?;
            if items.is_empty() && !wq.name.is_empty() {
                let mut stmt =
                    conn.prepare("select count(*) as n from jp_actor_items where actor_id = ?1")?;
                let mut rows = stmt.query([&wq.key])?;
                let linked = match rows.next()? {
                    Some(r) => r.get::<_, i64>(0).unwrap_or(0),
                    None => 0,
                };
                if linked == 0 {
                    items = select_works_rows(
                        conn,
                        &ctx,
                        "v.nfo_actors like ?",
                        &[SqlValue::Text(format!("%{}%", wq.name))],
                    )?;
                }
            }
            Ok(items)
        })
        .await;
    let items = match result {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    let total = items.len();
    json_ok(json!({ "items": items, "total": total }))
}

async fn library_auto_subtitle(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = js_string(body.get("id"));
    let enabled = matches!(body.get("enabled"), Some(Value::Bool(true)));
    let exists = state
        .db
        .read({
            let id = id.clone();
            move |conn| {
                let mut stmt = conn.prepare("select id from video_libraries where id = ?1")?;
                let mut rows = stmt.query([&id])?;
                Ok(rows.next()?.is_some())
            }
        })
        .await;
    match exists {
        Ok(true) => {}
        Ok(false) => return not_found(&rid, "library not found"),
        Err(e) => return internal(&rid, e),
    }
    let id2 = id.clone();
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "update video_libraries set auto_subtitle = ?1 where id = ?2",
                rusqlite::params![if enabled { 1 } else { 0 }, &id2],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return internal(&rid, e);
    }
    if enabled {
        let _ = state
            .queue
            .enqueue_if_idle(
                "video.subtitle.fetch",
                &json!({ "libraryId": id, "force": true }),
                None,
                Some(2),
            )
            .await;
    }
    json_ok(json!({ "ok": true }))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new()
        .route("/api/v1/video/jp_actor/list", get(actor_list))
        .route("/api/v1/video/jp_actor/works", get(actor_works))
        .route(
            "/api/v1/video/library/auto_subtitle",
            post(library_auto_subtitle),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_num_rounds_like_js() {
        assert_eq!(profile_num(Some(&json!("165.6"))), 166);
        assert_eq!(profile_num(Some(&json!(50))), 50);
        assert_eq!(profile_num(Some(&json!(0))), 0);
        assert_eq!(profile_num(None), 0);
    }
}

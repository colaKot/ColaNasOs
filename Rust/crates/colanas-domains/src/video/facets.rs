//! 影视筛选面板（来源 / 标签 / 分辨率计数 + NFO 题材前 30；迁移自
//! `src/modules/video/routes/facets.ts`）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::get;
use colanas_core::error::ApiError;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use rusqlite::params_from_iter;
use rusqlite::types::Value;
use serde_json::{Value as Json, json};

use crate::video::jp_filter::{
    GENRE_FACET_LIMIT, is_single_work_genre, ltx_cond_sql, resolution_cond,
};
use crate::video::sources::{
    effective_sources, load_library, offline_cond, offline_smb_prefixes, source_root_cond, sql_i64,
    sql_text,
};
use crate::video::util::{facet_parse_genre_list, opt_i64, opt_str};

use crate::video::query_str;

const GENRE_TTL: Duration = Duration::from_secs(5 * 60);

type GenreCache = Mutex<HashMap<String, (Instant, Vec<(String, i64)>)>>;

fn genre_cache() -> &'static GenreCache {
    static CACHE: OnceLock<GenreCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn sum_case(cond: &str) -> String {
    format!("sum(case when {cond} then 1 else 0 end)")
}

async fn facets(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let query = parse_query(req.uri().query());
    let library_id = query_str(&query, "libraryId");

    let offline = match state.db.read(|conn| Ok(offline_smb_prefixes(conn)?)).await {
        Ok(v) => v,
        Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
    };

    let lib_opt = if library_id.is_empty() {
        None
    } else {
        let id = library_id.clone();
        match state
            .db
            .read(move |conn| Ok(load_library(conn, &id)?))
            .await
        {
            Ok(v) => v,
            Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
        }
    };
    let lib_id = lib_opt.as_ref().map(|l| l.id.clone()).unwrap_or_default();

    let cache_key = format!("{lib_id}\0{}", offline.join(","));
    let cached = {
        let guard = genre_cache().lock().unwrap_or_else(|e| e.into_inner());
        guard.get(&cache_key).and_then(|(at, rows)| {
            if at.elapsed() < GENRE_TTL {
                Some(rows.clone())
            } else {
                None
            }
        })
    };
    let cache_hit = cached.is_some();

    let data = match state
        .db
        .read(move |conn| {
            let sources: Vec<crate::video::sources::SourceRow> = match &lib_opt {
                Some(lib) => effective_sources(conn, lib)?,
                None => Vec::new(),
            };

            let mut scoped = "1 = 1".to_string();
            let mut scoped_params: Vec<Value> = Vec::new();
            if !lib_id.is_empty() {
                scoped.push_str(" and video_items.library_id = ?");
                scoped_params.push(sql_text(&lib_id));
            }
            if !offline.is_empty() {
                let (c, p) = offline_cond(&offline, "rel_path");
                scoped.push_str(&format!(" and {c}"));
                scoped_params.extend(p);
            }

            // ① 来源计数
            let mut source_counts: HashMap<String, i64> = HashMap::new();
            if !sources.is_empty() {
                let mut cases = Vec::new();
                let mut idx_params: Vec<Value> = Vec::new();
                for (i, s) in sources.iter().enumerate() {
                    let (c, p) = source_root_cond(&s.root_path, "rel_path");
                    cases.push(format!("when {c} then ?"));
                    idx_params.extend(p);
                    idx_params.push(sql_i64(i as i64));
                }
                let idx_expr = format!("case {} else -1 end", cases.join(" "));
                let sql = format!(
                    "select {idx_expr} as idx, count(*) as n
                       from video_items
                      where {scoped}
                      group by idx"
                );
                let mut params = idx_params;
                params.extend(scoped_params.iter().cloned());
                let mut stmt = conn.prepare(&sql)?;
                let mut rows = stmt.query(params_from_iter(params))?;
                while let Some(r) = rows.next()? {
                    let idx = opt_i64(r, "idx")?.unwrap_or(-1);
                    let n = opt_i64(r, "n")?.unwrap_or(0);
                    if idx >= 0 && (idx as usize) < sources.len() {
                        source_counts.insert(sources[idx as usize].id.clone(), n);
                    }
                }
            }

            // ② 标签 / 分辨率计数（单条 SQL 扫一遍）
            let ltx = ltx_cond_sql("rel_path");
            let unc = "uncensored = 1";
            let uhd = resolution_cond("4k").unwrap_or_default();
            let fhd = resolution_cond("1080").unwrap_or_default();
            let sql2 = format!(
                "select {} as uncensored,
                        {} as ltx,
                        {} as ltx_only,
                        {} as uhd,
                        {} as fhd
                   from video_items
                  where {scoped}",
                sum_case(unc),
                sum_case(&ltx),
                sum_case(&format!("{ltx} and not ({unc})")),
                sum_case(&uhd),
                sum_case(&fhd),
            );
            let mut stmt = conn.prepare(&sql2)?;
            let mut rows = stmt.query(params_from_iter(scoped_params.iter().cloned()))?;
            let (uncensored_count, ltx_count, ltx_only, uhd_count, fhd_count) = match rows.next()? {
                Some(r) => (
                    opt_i64(r, "uncensored")?.unwrap_or(0),
                    opt_i64(r, "ltx")?.unwrap_or(0),
                    opt_i64(r, "ltx_only")?.unwrap_or(0),
                    opt_i64(r, "uhd")?.unwrap_or(0),
                    opt_i64(r, "fhd")?.unwrap_or(0),
                ),
                None => (0, 0, 0, 0, 0),
            };

            // ③ 题材（top 30；命中缓存则跳过 SQL 与解析）
            let genres: Vec<(String, i64)> = if let Some(rows) = cached {
                rows
            } else {
                let sql3 = format!(
                    "select nfo_genres from video_items
                      where {scoped} and coalesce(nfo_genres, '') <> ''"
                );
                let mut stmt = conn.prepare(&sql3)?;
                let mut rows = stmt.query(params_from_iter(scoped_params.iter().cloned()))?;
                let mut counter: HashMap<String, i64> = HashMap::new();
                while let Some(r) = rows.next()? {
                    let raw = opt_str(r, "nfo_genres")?;
                    for name in facet_parse_genre_list(raw.as_deref()) {
                        if is_single_work_genre(&name) {
                            continue;
                        }
                        *counter.entry(name).or_insert(0) += 1;
                    }
                }
                let mut list: Vec<(String, i64)> = counter.into_iter().collect();
                // localeCompare 近似：先按大小写折叠主权重，同字母小写排大写前（中文 ICU 排序仍可能不同）
                list.sort_by(|a, b| {
                    b.1.cmp(&a.1)
                        .then_with(|| super::subtitles::locale_compare(&a.0, &b.0))
                });
                list.truncate(GENRE_FACET_LIMIT);
                list
            };

            Ok((
                sources,
                source_counts,
                genres,
                uncensored_count,
                ltx_count,
                ltx_only,
                uhd_count,
                fhd_count,
            ))
        })
        .await
    {
        Ok(v) => v,
        Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
    };
    let (sources, source_counts, genres, uncensored, ltx, ltx_only, uhd, fhd) = data;

    // 缓存写回（对应 TS 的 genreCache.set + size>32 淘汰最旧）
    if !cache_hit {
        let mut guard = genre_cache().lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(cache_key, (Instant::now(), genres.clone()));
        if guard.len() > 32 {
            let oldest = guard
                .iter()
                .min_by_key(|(_, (at, _))| *at)
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                guard.remove(&k);
            }
        }
    }

    let sources_json: Vec<Json> = sources
        .iter()
        .map(|s| {
            json!({
                "id": s.id,
                "count": source_counts.get(&s.id).copied().unwrap_or(0),
            })
        })
        .collect();
    let genres_json: Vec<Json> = genres
        .iter()
        .map(|(name, count)| json!({ "name": name, "count": count }))
        .collect();
    json_ok(json!({
        "sources": sources_json,
        "genres": genres_json,
        "tags": [
            { "key": "uncensored", "count": uncensored },
            { "key": "cracked", "count": uncensored + ltx_only },
            { "key": "ltx", "count": ltx },
        ],
        "resolutions": [
            { "key": "4k", "count": uhd },
            { "key": "1080", "count": fhd },
        ],
    }))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new().route("/api/v1/video/facets", get(facets))
}

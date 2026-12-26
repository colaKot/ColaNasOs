//! 演员头像 TMDB 补源任务：`video.actor.tmdbThumbs`（迁移自 `actor-avatars.ts` 的
//! `fillActorThumbsFromTmdb` 与 `fillActorThumbsBySearch`）。
//!
//! 两阶段：① 按影片 `nfo_tmdb_id` 查 movie credits / tv aggregate_credits，把 cast（前 40）
//! 的 profile_path 写入仍无头像且与影片关联的演员；② 按演员姓名搜 /search/person，
//! 仅认同名（含 also_known_as）或全站唯一有图候选，写 thumb_path 并记 thumb_search_at。
//! 未配置 TMDB Key 时两阶段均跳过返回 0。

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use colanas_core::json_util::{js_number, js_string};
use colanas_core::queue::{FnHandler, TaskContext};
use colanas_http::state::KernelState;
use serde_json::{Value, json};

use crate::discover_remote::{TmdbConfig, is_configured, tmdb_get};
use crate::video::actors::actor_key;
use crate::video::scrape_settings::{tmdb_api_key_of, tmdb_config_of};

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn actor_limit(payload: &Value) -> i64 {
    let n = js_number(payload.get("limit"));
    if !n.is_finite() || n == 0.0 {
        400
    } else {
        n.trunc().clamp(1.0, 20000.0) as i64
    }
}

fn tmdb_num_id(tmdb_id: &str) -> String {
    let trimmed = tmdb_id.trim_end();
    let bytes = trimmed.as_bytes();
    let mut start = bytes.len();
    while start > 0 && bytes[start - 1].is_ascii_digit() {
        start -= 1;
    }
    trimmed[start..].to_string()
}

fn is_tv_id(tmdb_id: &str, media_type: &str) -> bool {
    let low = tmdb_id.trim().to_ascii_lowercase();
    low.starts_with("tv/") || media_type == "tv"
}

fn image_url(cfg: &TmdbConfig, file_path: &str, size: &str) -> String {
    let clean = if file_path.starts_with('/') {
        file_path.to_string()
    } else {
        format!("/{file_path}")
    };
    format!("{}/{}{}", cfg.image_base.trim_end_matches('/'), size, clean)
}

fn query_variants(name: &str) -> Vec<String> {
    let one: String = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = vec![one.clone()];
    let base = one
        .split(['(', '（'])
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    if !base.is_empty() && base != one {
        out.push(base);
    }
    out
}

fn cast_from(data: &Value) -> &[Value] {
    if let Some(arr) = data.get("cast").and_then(|v| v.as_array()) {
        return arr;
    }
    data.get("aggregate_cast")
        .and_then(|v| v.as_array())
        .map(|v| v.as_slice())
        .unwrap_or(&[])
}

struct PhaseResult {
    movies: usize,
    matched: i64,
}

async fn fill_from_tmdb(
    state: &Arc<KernelState>,
    cfg: &TmdbConfig,
    limit: i64,
    ctx: &TaskContext,
) -> PhaseResult {
    let rows = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select id, nfo_tmdb_id as tmdb, media_type from video_items \
                  where coalesce(nfo_tmdb_id, '') <> '' and media_type = 'video' \
                    and exists (\
                      select 1 from jp_actor_items ai join jp_actors a on a.id = ai.actor_id \
                       where ai.item_id = video_items.id and coalesce(a.thumb_path, '') = ''\
                    ) \
                  order by created_at desc limit ?1",
            )?;
            let mut rs = stmt.query([limit])?;
            let mut out: Vec<(String, String, String)> = Vec::new();
            while let Some(r) = rs.next()? {
                out.push((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                ));
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let total = rows.len();
    if total == 0 {
        return PhaseResult {
            movies: 0,
            matched: 0,
        };
    }
    let mut done = 0i64;
    let mut matched = 0i64;
    ctx.progress(0.0, Some(0), Some(total as i64)).await;
    for (item_id, tmdb, media_type) in &rows {
        let num_id = tmdb_num_id(tmdb);
        let is_tv = is_tv_id(tmdb, media_type);
        if !num_id.is_empty() {
            let path: &'static str = if is_tv {
                "/tv/{id}/aggregate_credits"
            } else {
                "/movie/{id}/credits"
            };
            let path = path.replace("{id}", &num_id);
            let params = vec![("language", cfg.language.clone())];
            let res = tokio::task::spawn_blocking({
                let cfg = cfg.clone();
                let path = path.clone();
                move || tmdb_get(&cfg, &path, &params)
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            match res {
                Ok(data) => {
                    let cast = cast_from(&data);
                    for c in cast.iter().take(40) {
                        let name = js_string(c.get("name")).trim().to_string();
                        let profile = js_string(c.get("profile_path")).trim().to_string();
                        if name.is_empty() || profile.is_empty() {
                            continue;
                        }
                        let key = actor_key(&name);
                        if key.is_empty() {
                            continue;
                        }
                        let url = image_url(cfg, &profile, "w185");
                        let updated = now_secs();
                        let item_id2 = item_id.clone();
                        let key2 = key.clone();
                        let changed = state
                            .db
                            .write(move |tx| {
                                let n = tx.execute(
                                    "update jp_actors set thumb_path = ?1, updated_at = ?2 \
                                      where id = ?3 and coalesce(thumb_path, '') = '' \
                                        and exists (select 1 from jp_actor_items ai \
                                                     where ai.actor_id = ?3 and ai.item_id = ?4)",
                                    rusqlite::params![&url, updated, &key2, &item_id2],
                                )? as i64;
                                Ok(n)
                            })
                            .await
                            .unwrap_or(0);
                        matched += changed;
                    }
                }
                Err(e) => {
                    ctx.log(
                        "warn",
                        "tmdb credits failed",
                        Some(json!({"tmdb": tmdb, "err": e})),
                    );
                }
            }
        }
        done += 1;
        if done % 3 == 0 || done == total as i64 {
            let pct = ((done as f64 / total as f64) * 100.0).round();
            ctx.progress(pct, Some(done), Some(total as i64)).await;
        }
    }
    PhaseResult {
        movies: total,
        matched,
    }
}

struct SearchResult {
    matched: i64,
}

async fn fill_by_search(
    state: &Arc<KernelState>,
    cfg: &TmdbConfig,
    limit: i64,
    ctx: &TaskContext,
) -> SearchResult {
    let rows = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select id, name from jp_actors \
                  where coalesce(thumb_path, '') = '' and coalesce(thumb_search_at, 0) = 0 \
                  order by updated_at desc limit ?1",
            )?;
            let mut rs = stmt.query([limit])?;
            let mut out: Vec<(String, String)> = Vec::new();
            while let Some(r) = rs.next()? {
                out.push((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                ));
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let total = rows.len();
    if total == 0 {
        return SearchResult { matched: 0 };
    }
    let mut done = 0i64;
    let mut matched = 0i64;
    ctx.progress(0.0, Some(0), Some(total as i64)).await;
    for (id, name) in &rows {
        let name = name.trim().to_string();
        let mut picked: Option<String> = None;
        if !name.is_empty() {
            let want = actor_key(&name);
            let has_latin = name.chars().any(|c| c.is_ascii_alphabetic());
            let langs: [&'static str; 2] = if has_latin {
                ["en-US", "zh-CN"]
            } else {
                ["zh-CN", "en-US"]
            };
            'outer: for q in query_variants(&name) {
                for language in langs {
                    let params = vec![
                        ("query", q.clone()),
                        ("language", language.to_string()),
                        ("include_adult", "false".to_string()),
                    ];
                    let data = match tokio::task::spawn_blocking({
                        let cfg = cfg.clone();
                        move || tmdb_get(&cfg, "/search/person", &params)
                    })
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()))
                    {
                        Ok(d) => d,
                        Err(e) => {
                            ctx.log(
                                "warn",
                                "tmdb person search failed",
                                Some(json!({"name": name, "err": e})),
                            );
                            continue;
                        }
                    };
                    let results = data
                        .get("results")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    let with_img: Vec<&Value> = results
                        .iter()
                        .filter(|r| !js_string(r.get("profile_path")).trim().is_empty())
                        .collect();
                    let exact = with_img.iter().find(|r| {
                        if actor_key(&js_string(r.get("name"))) == want && !want.is_empty() {
                            return true;
                        }
                        r.get("also_known_as")
                            .and_then(|v| v.as_array())
                            .map(|arr| {
                                arr.iter().any(|n| {
                                    actor_key(&js_string(Some(n))) == want && !want.is_empty()
                                })
                            })
                            .unwrap_or(false)
                    });
                    let cand: Option<&Value> = match exact {
                        Some(c) => Some(*c),
                        None => {
                            if results.len() == 1 && with_img.len() == 1 {
                                Some(with_img[0])
                            } else {
                                None
                            }
                        }
                    };
                    if let Some(c) = cand {
                        picked = Some(js_string(c.get("profile_path")).trim().to_string());
                        break 'outer;
                    }
                }
            }
        }
        let updated = now_secs();
        if let Some(path) = picked {
            let url = image_url(cfg, &path, "w185");
            let id2 = id.clone();
            let changed = state
                .db
                .write(move |tx| {
                    let n = tx.execute(
                        "update jp_actors set thumb_path = ?1, thumb_search_at = ?2, updated_at = ?2 \
                          where id = ?3 and coalesce(thumb_path, '') = ''",
                        rusqlite::params![&url, updated, &id2],
                    )? as i64;
                    Ok(n)
                })
                .await
                .unwrap_or(0);
            matched += changed;
        } else {
            let id2 = id.clone();
            let _ = state
                .db
                .write(move |tx| {
                    tx.execute(
                        "update jp_actors set thumb_search_at = ?1 \
                          where id = ?2 and coalesce(thumb_search_at, 0) = 0",
                        rusqlite::params![updated, &id2],
                    )?;
                    Ok(())
                })
                .await;
        }
        done += 1;
        if done % 5 == 0 || done == total as i64 {
            let pct = ((done as f64 / total as f64) * 100.0).round();
            ctx.progress(pct, Some(done), Some(total as i64)).await;
        }
    }
    SearchResult { matched }
}

pub(crate) fn register_tasks(state: &Arc<KernelState>) {
    let st = state.clone();
    let st_task = st.clone();
    let _ = st.queue.register(
        "video.actor.tmdbThumbs",
        Arc::new(FnHandler(move |payload: Value, ctx: TaskContext| {
            let st = st_task.clone();
            async move {
                let api_key = tmdb_api_key_of(&st);
                if api_key.is_empty() || !is_configured(&tmdb_config_of(&st)) {
                    return Ok(json!(0));
                }
                let cfg = tmdb_config_of(&st);
                let limit = actor_limit(&payload);
                let by_credits = fill_from_tmdb(&st, &cfg, limit, &ctx).await;
                let by_name = fill_by_search(&st, &cfg, limit, &ctx).await;
                let total_matched = by_credits.matched + by_name.matched;
                ctx.log(
                    "info",
                    "video.actor.tmdbThumbs",
                    Some(json!({
                        "byCreditsMovies": by_credits.movies,
                        "byCreditsMatched": by_credits.matched,
                        "byNameMatched": by_name.matched,
                        "matched": total_matched,
                    })),
                );
                if total_matched > 0 {
                    let _ = st
                        .queue
                        .enqueue_if_idle("video.actor.avatarCache", &json!({}), None, Some(1))
                        .await;
                }
                Ok(json!(total_matched))
            }
        })),
        false,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tmdb_helpers() {
        let cfg = TmdbConfig {
            api_key: "k".into(),
            base_url: "https://api".into(),
            language: "zh-CN".into(),
            image_base: "https://img/t/p".into(),
            proxy: None,
        };
        assert_eq!(
            image_url(&cfg, "/a.jpg", "w185"),
            "https://img/t/p/w185/a.jpg"
        );
        assert_eq!(
            image_url(&cfg, "b.png", "w185"),
            "https://img/t/p/w185/b.png"
        );
        assert_eq!(tmdb_num_id("12345"), "12345");
        assert_eq!(tmdb_num_id("tv/12345"), "12345");
        assert_eq!(tmdb_num_id("abc"), "");
        assert!(is_tv_id("TV/1", "video"));
        assert!(is_tv_id("123", "tv"));
        assert!(!is_tv_id("movie/1", "video"));
        assert_eq!(
            query_variants("nao.（小池ひとみ）"),
            vec!["nao.（小池ひとみ）", "nao."]
        );
        assert_eq!(query_variants("  a   b "), vec!["a b"]);
        assert_eq!(actor_limit(&json!({})), 400);
        assert_eq!(actor_limit(&json!({"limit": 0})), 400);
        assert_eq!(actor_limit(&json!({"limit": 99999})), 20000);
        assert_eq!(actor_limit(&json!({"limit": 5})), 5);
    }
}

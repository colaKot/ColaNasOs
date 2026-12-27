#![allow(
    clippy::while_let_on_iterator,
    clippy::type_complexity,
    clippy::collapsible_if,
    clippy::explicit_into_iter_loop,
    clippy::needless_borrow,
    clippy::explicit_auto_deref
)]
//! PT 预览 / 提交 / 状态同步 / 收藏自动下载 / 订阅执行 / 后台任务（OpenAPI 第 3 组）。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Duration;

use axum::extract::{Request, State};
use axum::response::Response;
use colanas_core::error::ApiError;
use colanas_core::json_util::js_string;
use colanas_core::queue::{FnHandler, TaskContext};
use colanas_http::body_json;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use rusqlite::params;
use serde_json::{Map, Value, json};

use super::core::{
    self, DlRow, SubRow, SubmitOpts, archive_completed, archive_target, dl_from_row, first_truthy,
    now, num_or_zero, rand_b64url, sql_to_json, sub_from_row, submit_torrent, tmdb_lookup,
    truthy_str, uid_of,
};
use super::selection::{self, PtCandidate, PtMedia, PtRule};
use super::shared::{self, read_download_settings};
use super::transmission;

// ---------------------------------------------------------------- 通用

fn body_str(body: &Value, key: &str) -> Option<String> {
    body.get(key)
        .filter(|v| !v.is_null())
        .map(|v| js_string(Some(v)))
}

fn value_to_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f.round() as i64)),
        Value::String(s) => s
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|f| f.is_finite())
            .map(|f| f.round() as i64),
        _ => None,
    }
}

fn truncate_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// `a.b ?? fallback`：按顺序取第一个非 null / 存在的字段
fn nullish_str(sources: &[(&Value, &str)]) -> String {
    for (v, key) in sources {
        if let Some(x) = v.get(*key)
            && !x.is_null()
        {
            return js_string(Some(x));
        }
    }
    String::new()
}

fn nullish_value(sources: &[(&Value, &str)]) -> Value {
    for (v, key) in sources {
        if let Some(x) = v.get(*key)
            && !x.is_null()
        {
            return x.clone();
        }
    }
    Value::Null
}

fn norm_name(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect()
}

fn task_of_row(r: &DlRow) -> Value {
    json!({
        "id": r.id,
        "status": r.status.clone().unwrap_or_default(),
        "title": r.title.clone().unwrap_or_default(),
        "info_hash": r.info_hash,
        "torrent_name": r.torrent_name,
        "candidate_id": r.candidate_id.as_ref().map(sql_to_json),
        "create_time": r.created_at,
        "message": r.message.clone().unwrap_or_default(),
    })
}

// ---------------------------------------------------------------- runSubscription

pub async fn run_subscription(
    state: &Arc<KernelState>,
    sub: &SubRow,
    uid: &str,
) -> Result<(bool, String), String> {
    let rule = core::parse_rule(
        &sub.quality,
        &sub.hdr,
        &sub.audio_langs_json,
        &sub.resolution_order_json,
        sub.min_seeders,
        sub.max_size_bytes,
        &sub.excluded_keywords_json,
        sub.season,
    );
    let media = PtMedia {
        title: Some(sub.media_title.clone()),
        original_title: None,
        year: sub.media_year.clone(),
        season: Some(sub.season),
        genres: None,
        original_language: None,
    };
    let found = core::search_all(state, &media, sub.season, None).await;
    let sub_id = sub.id.clone();
    if found.is_empty() {
        let db = state.db.clone();
        let ts = now();
        db.write(move |tx| {
            tx.execute(
                "update pt_subscriptions set last_run_at = ?1, last_result = 'no_candidate' where id = ?2",
                params![ts, sub_id],
            )?;
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())?;
        return Ok((false, "no candidate".to_string()));
    }
    let candidates: Vec<PtCandidate> = found.iter().map(|f| f.to_candidate()).collect();
    let result = selection::select_best(&rule, &candidates, Some(&media));
    let Some(candidate) = result.selected.clone() else {
        let sub_id = sub.id.clone();
        let ts = now();
        let reason = result.reason.clone();
        state
            .db
            .write(move |tx| {
                tx.execute(
                    "update pt_subscriptions set last_run_at = ?1, last_result = ?2 where id = ?3",
                    params![ts, reason, sub_id],
                )?;
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())?;
        return Ok((false, result.reason));
    };

    let cfg = shared::resolve_transmission(state).await;
    let dl = read_download_settings(state);
    let sub_type = if sub.media_type == "tv" || sub.season > 0 {
        "tv"
    } else {
        "movie"
    };
    let target = archive_target(state, sub_type, sub.library_id.as_deref()).await;
    let download_dir = target.1.clone();
    let mut status = "proposed".to_string();
    let mut message = "未配置 transmission：只给出候选".to_string();
    let mut info_hash: Option<String> = None;

    if !dl.auto_download {
        message = "自动下载已关闭：只给出候选".to_string();
    } else if let (Some(cfg), Some(url)) = (
        cfg.as_ref(),
        candidate.download_url.clone().filter(|u| !u.is_empty()),
    ) {
        let added = submit_torrent(
            state,
            cfg,
            &candidate.site_id,
            &candidate.torrent_id,
            &url,
            SubmitOpts {
                download_dir: if download_dir.is_empty() {
                    None
                } else {
                    Some(download_dir.clone())
                },
                paused: false,
            },
        )
        .await;
        status = if added.ok {
            "added".to_string()
        } else {
            "failed".to_string()
        };
        message = added.message.clone();
        info_hash = added.hash.clone();
    }

    let id = rand_b64url(8);
    let uid_c = uid.to_string();
    let sub_id = sub.id.clone();
    let site_id = candidate.site_id.clone();
    let torrent_id = candidate.torrent_id.clone();
    let title = candidate.title.clone();
    let download_url = candidate.download_url.clone();
    let status_c = status.clone();
    let message_c = message.clone();
    let info_hash_c = info_hash.clone();
    let ts = now();
    let media_id = sub.media_id;
    let sub_type_s = sub_type.to_string();
    let library_id = if target.0.is_empty() {
        None
    } else {
        Some(target.0.clone())
    };
    let save_path = if target.1.is_empty() {
        None
    } else {
        Some(target.1.clone())
    };
    state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into pt_downloads
                   (id, uid, subscription_id, site_id, torrent_id, title, download_url,
                    info_hash, status, message, created_at,
                    media_id, media_type, library_id, save_path)
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                params![
                    id,
                    uid_c,
                    sub_id,
                    site_id,
                    torrent_id,
                    title,
                    download_url,
                    info_hash_c,
                    status_c,
                    message_c,
                    ts,
                    media_id,
                    sub_type_s,
                    library_id,
                    save_path
                ],
            )?;
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())?;
    let sub_id = sub.id.clone();
    let last_result = truncate_chars(&format!("{status}: {message}"), 300);
    let ts2 = now();
    state
        .db
        .write(move |tx| {
            tx.execute(
                "update pt_subscriptions set last_run_at = ?1, last_result = ?2 where id = ?3",
                params![ts2, last_result, sub_id],
            )?;
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())?;
    Ok((status == "added", message))
}

// ---------------------------------------------------------------- 榜单快照 / 收藏元数据

async fn catalog_meta(state: &Arc<KernelState>) -> HashMap<String, Value> {
    let mut out: HashMap<String, Value> = HashMap::new();
    let payloads: Vec<String> = state
        .db
        .read(|conn| {
            let mut stmt = conn
                .prepare("select payload from media_catalog order by snapshot_at desc limit 20")?;
            let mut rs = stmt.query_map([], |r| r.get::<_, Option<String>>(0))?;
            let mut rows = Vec::new();
            while let Some(r) = rs.next() {
                rows.push(r?.unwrap_or_default());
            }
            Ok(rows)
        })
        .await
        .unwrap_or_default();
    for payload in payloads {
        let Ok(parsed) = serde_json::from_str::<Value>(&payload) else {
            continue;
        };
        let list: Vec<Value> = if let Some(arr) = parsed.as_array() {
            arr.clone()
        } else if let Some(arr) = parsed.get("items").and_then(|v| v.as_array()) {
            arr.clone()
        } else {
            Vec::new()
        };
        for it in list {
            let id = {
                let mut found = String::new();
                for key in ["id", "tmdbId", "tmdb_id"] {
                    if let Some(v) = it.get(key)
                        && !v.is_null()
                    {
                        found = js_string(Some(v));
                        break;
                    }
                }
                found
            };
            if !id.is_empty() && !out.contains_key(&id) {
                out.insert(id, it);
            }
        }
    }
    out
}

fn parse_favorite_meta(raw: Option<&str>) -> Value {
    let Some(s) = raw else {
        return json!({});
    };
    match serde_json::from_str::<Value>(s) {
        Ok(v) if v.is_object() => v,
        _ => json!({}),
    }
}

fn genre_names(v: Option<&Value>) -> Vec<String> {
    let Some(Value::Array(items)) = v else {
        return Vec::new();
    };
    items
        .iter()
        .map(|g| {
            if g.is_object() {
                js_string(g.get("name"))
            } else {
                js_string(Some(g))
            }
        })
        .map(|s| {
            if s.contains("动画") {
                "Animation".to_string()
            } else {
                s
            }
        })
        .filter(|s| !s.is_empty())
        .collect()
}

async fn tmdb_detail(state: &Arc<KernelState>, path: String) -> Option<Value> {
    let cfg = crate::discover_remote::normalize_config(state.config.get("discover.tmdb").as_ref());
    tokio::task::spawn_blocking(move || crate::discover_remote::tmdb_get(&cfg, &path, &[]))
        .await
        .ok()
        .and_then(|r| r.ok())
}

// ---------------------------------------------------------------- 收藏扫描

async fn scan_favorites(state: &Arc<KernelState>, uid: &str) -> Value {
    let dl = read_download_settings(state);
    if !dl.auto_download {
        return json!({"scanned": 0, "submitted": 0, "owned": 0, "skipped": 0, "auto_download": false});
    }
    let uid_c = uid.to_string();
    let rows: Vec<(String, String, i64, String, Option<String>, Option<String>)> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select uid, media_type, tmdb_id, state, download_task_id, meta from discover_favorites
                  where uid = ?1 and state = 'watching'
                  order by created_at asc limit 50",
            )?;
            let mut rs = stmt.query_map(params![uid_c], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<String>>(3)?.unwrap_or_else(|| "watching".to_string()),
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            })?;
            let mut out = Vec::new();
            while let Some(r) = rs.next() {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let meta = catalog_meta(state).await;
    let cfg = match shared::resolve_transmission(state).await {
        Some(c) => c,
        None => {
            let n = rows.len();
            return json!({"scanned": n, "submitted": 0, "owned": 0, "skipped": n, "auto_download": true});
        }
    };
    let rule = PtRule {
        max_size_bytes: Some(dl.max_size_bytes as i64),
        min_seeders: Some(dl.min_seeders as i64),
        excluded_keywords: Some(dl.excluded_keywords.clone()),
        season: Some(0),
        resolution_order: None,
        quality: Some(dl.quality.clone()),
        hdr: Some(dl.hdr.clone()),
        audio_langs: Some(dl.audio_langs.clone()),
    };
    let mut submitted = 0i64;
    let mut owned = 0i64;
    let mut skipped = 0i64;

    for (_r_uid, r_media_type, r_tmdb_id, _r_state, r_task_id, r_meta) in &rows {
        // 1) 本地已有
        let tmdb_id = *r_tmdb_id;
        let mt_str = if r_media_type.as_str() == "tv" {
            "tv"
        } else {
            "movie"
        };
        let uid_c = uid.to_string();
        let mt_c = r_media_type.clone();
        let hit_res: Result<bool, String> = state
            .db
            .read(move |conn| {
                let mut stmt =
                    conn.prepare("select 1 from video_items where nfo_tmdb_id = ?1 limit 1")?;
                let mut rs = stmt.query(params![tmdb_id])?;
                Ok(rs.next()?.is_some())
            })
            .await
            .map_err(|e| e.to_string());
        if let Ok(true) = hit_res {
            let ts = now();
            let uid_c2 = uid_c.clone();
            let mt_c2 = mt_c.clone();
            let _ = state
                .db
                .write(move |tx| {
                    tx.execute(
                        "update discover_favorites set state = 'owned', updated_at = ?1
                          where uid = ?2 and media_type = ?3 and tmdb_id = ?4",
                        params![ts, uid_c2, mt_c2, tmdb_id],
                    )?;
                    Ok(())
                })
                .await;
            owned += 1;
            continue;
        }

        // 2) 已有活跃下载
        let task_id = r_task_id.clone().unwrap_or_default();
        let active: Result<Option<String>, String> = state
            .db
            .read({
                let uid_c3 = uid_c.clone();
                let mt3 = mt_str.to_string();
                let task_id_c = task_id.clone();
                move |conn| {
                    let mut stmt = conn.prepare(
                        "select d.id from pt_downloads d
                          where d.uid = ?1
                            and d.status in ('added', 'paused', 'downloading')
                            and (
                              (d.media_id = ?2 and coalesce(d.media_type, 'movie') = ?3)
                              or (?4 <> '' and d.id = ?4)
                            )
                          order by d.created_at desc limit 1",
                    )?;
                    let mut rs = stmt.query_map(params![uid_c3, tmdb_id, mt3, task_id_c], |r| {
                        r.get::<_, String>(0)
                    })?;
                    match rs.next() {
                        Some(r) => Ok(Some(r?)),
                        None => Ok(None),
                    }
                }
            })
            .await
            .map_err(|e| e.to_string());
        if let Ok(Some(active_id)) = active {
            let ts = now();
            let uid_c4 = uid_c.clone();
            let mt_c3 = mt_c.clone();
            let _ = state
                .db
                .write(move |tx| {
                    tx.execute(
                        "update discover_favorites
                            set state = 'downloading',
                                download_task_id = coalesce(download_task_id, ?1),
                                updated_at = ?2
                          where uid = ?3 and media_type = ?4
                            and tmdb_id = ?5 and state <> 'downloading'",
                        params![active_id, ts, uid_c4, mt_c3, tmdb_id],
                    )?;
                    Ok(())
                })
                .await;
            skipped += 1;
            continue;
        }

        // 3) 元数据
        let snap = meta
            .get(&tmdb_id.to_string())
            .cloned()
            .unwrap_or_else(|| json!({}));
        let mut own = parse_favorite_meta(r_meta.as_deref());
        let mut title = nullish_str(&[(&snap, "title"), (&snap, "name"), (&own, "title")])
            .trim()
            .to_string();
        let mut original_title = nullish_str(&[
            (&snap, "originalTitle"),
            (&snap, "original_title"),
            (&own, "originalTitle"),
            (&own, "original_title"),
        ])
        .trim()
        .to_string();
        let mut year: String = nullish_str(&[
            (&snap, "releaseDate"),
            (&snap, "release_date"),
            (&own, "releaseDate"),
        ])
        .chars()
        .take(4)
        .collect();
        let genres_val = match snap.get("genres").filter(|v| !v.is_null()) {
            Some(v) => Some(v.clone()),
            None => own.get("genres").filter(|v| !v.is_null()).cloned(),
        };
        let mut genres = genre_names(genres_val.as_ref());
        let mut original_language = nullish_str(&[
            (&snap, "originalLanguage"),
            (&snap, "original_language"),
            (&own, "originalLanguage"),
        ])
        .trim()
        .to_string();

        if original_title.is_empty()
            || (!dl.audio_langs.is_empty() && (genres.is_empty() || original_language.is_empty()))
        {
            let path = format!("/{mt_str}/{tmdb_id}");
            if let Some(d) = tmdb_detail(state, path).await {
                if original_title.is_empty() {
                    original_title = nullish_str(&[(&d, "original_title"), (&d, "original_name")])
                        .trim()
                        .to_string();
                }
                if year.is_empty() {
                    year = nullish_str(&[(&d, "release_date"), (&d, "first_air_date")])
                        .chars()
                        .take(4)
                        .collect();
                }
                if title.is_empty() {
                    title = nullish_str(&[(&d, "title"), (&d, "name")])
                        .trim()
                        .to_string();
                }
                if genres.is_empty() {
                    genres = genre_names(d.get("genres"));
                }
                if original_language.is_empty() {
                    original_language =
                        nullish_str(&[(&d, "original_language")]).trim().to_string();
                }
                let mut merged: Map<String, Value> = own.as_object().cloned().unwrap_or_default();
                merged.insert("title".into(), json!(title));
                merged.insert("originalTitle".into(), json!(original_title));
                merged.insert("releaseDate".into(), json!(year));
                merged.insert("genres".into(), json!(genres));
                merged.insert("originalLanguage".into(), json!(original_language));
                own = Value::Object(merged);
                let meta_text = serde_json::to_string(&own).unwrap_or_else(|_| "{}".to_string());
                let ts = now();
                let uid_c5 = uid_c.clone();
                let mt_c4 = mt_c.clone();
                let _ = state
                    .db
                    .write(move |tx| {
                        tx.execute(
                            "update discover_favorites set meta = ?1
                              where uid = ?2 and media_type = ?3 and tmdb_id = ?4",
                            params![meta_text, uid_c5, mt_c4, tmdb_id],
                        )?;
                        Ok(())
                    })
                    .await;
                let _ = ts;
            }
        }

        if title.is_empty() {
            skipped += 1;
            continue;
        }
        let media = PtMedia {
            title: Some(title.clone()),
            original_title: if original_title.is_empty() {
                None
            } else {
                Some(original_title.clone())
            },
            year: if year.is_empty() {
                None
            } else {
                Some(year.clone())
            },
            season: Some(0),
            genres: Some(genres.clone()),
            original_language: if original_language.is_empty() {
                None
            } else {
                Some(original_language.clone())
            },
        };
        let results = core::search_all(state, &media, 0, None).await;
        let candidates: Vec<PtCandidate> = results.iter().map(|f| f.to_candidate()).collect();
        let picked = selection::select_best(&rule, &candidates, Some(&media));
        let Some(c) = picked.selected.clone() else {
            skipped += 1;
            continue;
        };
        let Some(dl_url) = c.download_url.clone().filter(|u| !u.is_empty()) else {
            skipped += 1;
            continue;
        };
        let target = archive_target(state, mt_str, None).await;
        let added = submit_torrent(
            state,
            &cfg,
            &c.site_id,
            &c.torrent_id,
            &dl_url,
            SubmitOpts {
                download_dir: if target.1.is_empty() {
                    None
                } else {
                    Some(target.1.clone())
                },
                paused: false,
            },
        )
        .await;
        if !added.ok {
            skipped += 1;
            continue;
        }
        let message = truncate_chars(&format!("{}｜{}", picked.reason, added.message), 300);
        let info_hash: Option<String> = added.hash.clone().or_else(|| c.info_hash.clone());
        let idem = match info_hash.as_deref().filter(|s| !s.is_empty()) {
            Some(h) => format!("ih:{}", h.to_lowercase()),
            None => format!("st:{}:{}", c.site_id, c.torrent_id),
        };
        let idem_c = idem.clone();
        let prev: Option<String> = state
            .db
            .read(move |conn| {
                let mut stmt =
                    conn.prepare("select id from pt_downloads where idempotency_key = ?1 limit 1")?;
                let mut rs = stmt.query_map(params![idem_c], |r| r.get::<_, String>(0))?;
                match rs.next() {
                    Some(r) => Ok(Some(r?)),
                    None => Ok(None),
                }
            })
            .await
            .ok()
            .flatten();
        let id = prev.clone().unwrap_or_else(|| rand_b64url(8));
        let ts = now();
        let lib_val = if target.0.is_empty() {
            None
        } else {
            Some(target.0.clone())
        };
        let save_val = if target.1.is_empty() {
            None
        } else {
            Some(target.1.clone())
        };
        if prev.is_some() {
            let id_c = id.clone();
            let msg_c = message.clone();
            let ih_c = info_hash.clone();
            let title_c = c.title.clone();
            let url_c = dl_url.clone();
            let mt_s = mt_str.to_string();
            let _ = state
                .db
                .write(move |tx| {
                    tx.execute(
                        "update pt_downloads
                            set status = 'added', message = ?1, info_hash = ?2,
                                title = ?3, download_url = ?4,
                                media_id = ?5, media_type = ?6,
                                library_id = ?7, save_path = ?8,
                                completed_at = null, scanned_at = null, created_at = ?9
                          where id = ?10",
                        params![
                            msg_c, ih_c, title_c, url_c, tmdb_id, mt_s, lib_val, save_val, ts, id_c
                        ],
                    )?;
                    Ok(())
                })
                .await;
        } else {
            let id_c = id.clone();
            let uid_ins = uid_c.clone();
            let msg_c = message.clone();
            let ih_c = info_hash.clone();
            let title_c = c.title.clone();
            let url_c = dl_url.clone();
            let site_c = c.site_id.clone();
            let torrent_c = c.torrent_id.clone();
            let mt_s = mt_str.to_string();
            let idem_ins = idem.clone();
            let _ = state
                .db
                .write(move |tx| {
                    tx.execute(
                        "insert into pt_downloads
                           (id, uid, site_id, torrent_id, title, download_url, info_hash,
                            status, message, created_at, idempotency_key,
                            media_id, media_type, library_id, save_path)
                         values (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'added', ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                        params![
                            id_c, uid_ins, site_c, torrent_c, title_c, url_c, ih_c, msg_c, ts,
                            idem_ins, tmdb_id, mt_s, lib_val, save_val
                        ],
                    )?;
                    Ok(())
                })
                .await;
        }
        let ts2 = now();
        let id_c = id.clone();
        let uid_c6 = uid_c.clone();
        let mt_c5 = mt_c.clone();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update discover_favorites
                        set state = 'downloading', download_task_id = ?1, updated_at = ?2
                      where uid = ?3 and media_type = ?4 and tmdb_id = ?5",
                    params![id_c, ts2, uid_c6, mt_c5, tmdb_id],
                )?;
                Ok(())
            })
            .await;
        submitted += 1;
    }

    json!({
        "scanned": rows.len(),
        "submitted": submitted,
        "owned": owned,
        "skipped": skipped,
        "auto_download": true,
    })
}

// ---------------------------------------------------------------- preview

pub async fn downloads_preview(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let mut keyword = {
        let k = truthy_str(body.get("keyword"));
        let t = truthy_str(body.get("title"));
        let v = if !k.is_empty() { k } else { t };
        v.trim().to_string()
    };
    let mut original_title = body_str(&body, "originalTitle");
    let mut year = body_str(&body, "year");
    let media_id = body
        .get("mediaId")
        .and_then(|v| v.as_i64())
        .filter(|n| *n > 0);
    let media_type = if body.get("mediaType").and_then(|v| v.as_str()) == Some("tv") {
        "tv"
    } else {
        "movie"
    };
    if keyword.is_empty()
        && let Some(mid) = media_id
    {
        if let Some(detail) = tmdb_detail(&state, format!("/{media_type}/{mid}")).await {
            keyword = first_truthy(&detail, &["title", "name"]).trim().to_string();
            if original_title
                .as_deref()
                .map(|s| s.is_empty())
                .unwrap_or(true)
            {
                original_title = Some(first_truthy(&detail, &["original_title", "original_name"]));
            }
            if year.as_deref().map(|s| s.is_empty()).unwrap_or(true) {
                let date = first_truthy(&detail, &["release_date", "first_air_date"]);
                let first4: String = date.chars().take(4).collect();
                if first4.len() == 4 && first4.chars().all(|c| c.is_ascii_digit()) {
                    year = Some(first4);
                }
            }
        }
    }
    if keyword.is_empty() {
        return json_ok(json!({
            "items": [],
            "excluded": [],
            "sites": [],
            "keyword": "",
            "selected": null,
            "reason": "keyword required",
        }));
    }
    if original_title
        .as_deref()
        .map(|s| s.is_empty())
        .unwrap_or(true)
        && let Some((orig, y)) = tmdb_lookup(&state, &keyword, media_type).await
        && !orig.is_empty()
    {
        original_title = Some(orig);
        let year_empty = year.as_deref().map(|s| s.is_empty()).unwrap_or(true);
        if year_empty && !y.is_empty() {
            year = Some(y);
        }
    }
    let season = num_or_zero(body.get("season")) as i64;
    let mut site_status: Vec<core::SiteStatus> = Vec::new();
    let media = PtMedia {
        title: Some(keyword.clone()),
        original_title: original_title.clone(),
        year: year.clone(),
        season: Some(season),
        genres: None,
        original_language: None,
    };
    let results = core::search_all(&state, &media, season, Some(&mut site_status)).await;

    // (site_id, torrent_id) → (candidate_id, detail_url)
    let mut by_key: HashMap<(String, String), (i64, Option<String>)> = HashMap::new();
    if !results.is_empty() {
        let mut pairs: Vec<rusqlite::types::Value> = Vec::new();
        let mut ph: Vec<&str> = Vec::new();
        for c in &results {
            ph.push("(?, ?)");
            pairs.push(rusqlite::types::Value::Text(c.site_id.clone()));
            pairs.push(rusqlite::types::Value::Text(c.torrent_id.clone()));
        }
        let sql = format!(
            "select rowid as candidate_id, site_id, torrent_id, detail_url from pt_candidates c where (c.site_id, c.torrent_id) in (values {})",
            ph.join(", ")
        );
        let rows: Vec<(i64, String, String, Option<String>)> = state
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare(&sql)?;
                let mut rs = stmt.query_map(rusqlite::params_from_iter(pairs.iter()), |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<String>>(3)?,
                    ))
                })?;
                let mut out = Vec::new();
                while let Some(r) = rs.next() {
                    out.push(r?);
                }
                Ok(out)
            })
            .await
            .unwrap_or_default();
        for (cid, site_id, torrent_id, detail_url) in rows {
            by_key.insert((site_id, torrent_id), (cid, detail_url));
        }
    }

    let mut items: Vec<Value> = Vec::new();
    for c in &results {
        let key = (c.site_id.clone(), c.torrent_id.clone());
        let (cand_id, detail_url) = by_key.get(&key).cloned().unwrap_or((0, None));
        items.push(json!({
            "candidate_id": cand_id,
            "site_id": c.site_id,
            "site_name": c.site_name,
            "torrent_id": c.torrent_id,
            "title": c.title,
            "size_bytes": c.size_bytes,
            "seeders": c.seeders,
            "leechers": c.leechers,
            "resolution": c.resolution,
            "info_hash": c.info_hash,
            "detail_url": detail_url,
            "published_at": c.published_at,
            "download_url": c.download_url,
            "matched_by_id": false,
        }));
    }
    let dl = read_download_settings(&state);
    let rule = PtRule {
        max_size_bytes: Some(dl.max_size_bytes as i64),
        min_seeders: Some(dl.min_seeders as i64),
        excluded_keywords: Some(dl.excluded_keywords.clone()),
        season: Some(season),
        resolution_order: None,
        quality: Some(dl.quality.clone()),
        hdr: Some(dl.hdr.clone()),
        audio_langs: Some(dl.audio_langs.clone()),
    };
    let candidates: Vec<PtCandidate> = items
        .iter()
        .map(|it| PtCandidate {
            site_id: js_string(it.get("site_id")),
            torrent_id: js_string(it.get("torrent_id")),
            info_hash: it
                .get("info_hash")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            title: js_string(it.get("title")),
            size_bytes: it.get("size_bytes").and_then(value_to_i64),
            seeders: it.get("seeders").and_then(value_to_i64),
            leechers: None,
            resolution: it
                .get("resolution")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            published_at: it
                .get("published_at")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            matched_by_id: false,
            download_url: it
                .get("download_url")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
        })
        .collect();
    let selection = selection::select_best(&rule, &candidates, Some(&media));
    let mut item_by_key: HashMap<String, Value> = HashMap::new();
    for (i, cand) in candidates.iter().enumerate() {
        item_by_key.insert(
            format!("{}:{}", cand.site_id, cand.torrent_id),
            items[i].clone(),
        );
    }
    let sorted_items: Vec<Value> = selection
        .sorted
        .iter()
        .filter_map(|c| {
            item_by_key
                .get(&format!("{}:{}", c.site_id, c.torrent_id))
                .cloned()
        })
        .collect();
    let excluded: Vec<Value> = selection
        .excluded
        .iter()
        .map(|c| {
            let key = format!("{}:{}", c.candidate.site_id, c.candidate.torrent_id);
            let mut item = item_by_key.get(&key).cloned().unwrap_or_else(|| json!({}));
            if let Some(o) = item.as_object_mut() {
                o.insert("excluded_reason".into(), json!(c.excluded_reason));
            }
            item
        })
        .collect();
    let selected = sorted_items.first().cloned().unwrap_or(Value::Null);
    let reason = if sorted_items.is_empty() && !excluded.is_empty() {
        "all_filtered"
    } else {
        ""
    };
    let sites: Vec<Value> = site_status
        .iter()
        .map(|s| json!({ "site_id": s.site_id, "site_name": s.site_name, "error": s.error }))
        .collect();
    json_ok(json!({
        "items": sorted_items,
        "excluded": excluded,
        "sites": sites,
        "keyword": keyword,
        "selected": selected,
        "reason": reason,
    }))
}

// ---------------------------------------------------------------- submit

struct CandRow {
    site_id: String,
    torrent_id: String,
    title: String,
    download_url: Option<String>,
    info_hash: Option<String>,
    size_bytes: Option<i64>,
    feed_id: Option<String>,
    guid: Option<String>,
}

pub async fn downloads_submit(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = uid_of(&req);
    let body = body_json(&req);
    let candidate_id: i64 = body
        .get("candidateId")
        .and_then(|v| v.as_i64())
        .filter(|n| *n > 0)
        .unwrap_or(0);
    let rss_entry_id = body_str(&body, "rssEntryId").unwrap_or_default();
    let mut cand: Option<CandRow> = None;
    if candidate_id > 0 {
        let res: Option<CandRow> = state
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare(
                    "select rowid as candidate_id, site_id, torrent_id, title, download_url, info_hash, size_bytes
                       from pt_candidates where rowid = ?1",
                )?;
                let mut rs = stmt.query_map(params![candidate_id], |r| {
                    Ok(CandRow {
                        site_id: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        torrent_id: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        title: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                        download_url: r.get(4)?,
                        info_hash: r.get(5)?,
                        size_bytes: r.get(6)?,
                        feed_id: None,
                        guid: None,
                    })
                })?;
                match rs.next() {
                    Some(r) => Ok(Some(r?)),
                    None => Ok(None),
                }
            })
            .await
            .ok()
            .flatten();
        cand = res;
    } else if !rss_entry_id.is_empty() {
        let guid_c = rss_entry_id.clone();
        let e: Option<(
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<i64>,
            Option<String>,
            String,
        )> = state
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare(
                    "select title, link, enclosure_url, info_hash, size_bytes, feed_id, guid
                           from rss_items where guid = ?1 limit 1",
                )?;
                let mut rs = stmt.query_map(params![guid_c], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, Option<i64>>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                })?;
                match rs.next() {
                    Some(r) => Ok(Some(r?)),
                    None => Ok(None),
                }
            })
            .await
            .ok()
            .flatten();
        if let Some((title, link, enclosure, info_hash, size_bytes, feed_id, guid)) = e {
            let download_url = match enclosure {
                Some(s) => Some(s),
                None => link,
            };
            cand = Some(CandRow {
                site_id: String::new(),
                torrent_id: String::new(),
                title: title.unwrap_or_default(),
                download_url,
                info_hash,
                size_bytes,
                feed_id,
                guid: Some(guid),
            });
        }
    }
    let Some(cand) = cand else {
        return error_response(&ApiError::not_found("candidate not found"), &rid);
    };
    let idem = match cand.info_hash.as_deref().filter(|s| !s.is_empty()) {
        Some(h) => format!("ih:{}", h.to_lowercase()),
        None => {
            let a = if cand.site_id.is_empty() {
                "0".to_string()
            } else {
                cand.site_id.clone()
            };
            let b = if !cand.torrent_id.is_empty() {
                cand.torrent_id.clone()
            } else if let Some(u) = cand.download_url.as_deref().filter(|s| !s.is_empty()) {
                u.to_string()
            } else {
                rss_entry_id.clone()
            };
            format!("st:{a}:{b}")
        }
    };
    let existing: Option<DlRow> = {
        let uid_c = uid.clone();
        let idem_c = idem.clone();
        state
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare(
                    "select * from pt_downloads where uid = ?1 and idempotency_key = ?2 limit 1",
                )?;
                let mut rs = stmt.query_map(params![uid_c, idem_c], dl_from_row)?;
                match rs.next() {
                    Some(r) => Ok(Some(r?)),
                    None => Ok(None),
                }
            })
            .await
            .ok()
            .flatten()
    };
    if let Some(ex) = &existing {
        let st = ex.status.clone().unwrap_or_default();
        if st != "failed" && st != "removed" {
            return json_ok(json!({
                "task": task_of_row(ex),
                "submitted": true,
                "duplicated": true,
            }));
        }
    }

    let cfg = shared::resolve_transmission(&state).await;
    let dl = read_download_settings(&state);
    let save_path = body_str(&body, "savePath")
        .unwrap_or_default()
        .trim()
        .to_string();
    let season = num_or_zero(body.get("season")) as i64;
    let download_dir = if !save_path.is_empty() {
        save_path.clone()
    } else if season > 0 {
        shared::library_root_dir(&state, &dl.tv_library_id).await
    } else {
        shared::library_root_dir(&state, &dl.movie_library_id).await
    };
    let mut status = "proposed".to_string();
    let mut message = "未配置 transmission：只给出候选".to_string();
    let mut info_hash: Option<String> = cand.info_hash.clone();
    if let (Some(cfg), Some(url)) = (
        cfg.as_ref(),
        cand.download_url.clone().filter(|u| !u.is_empty()),
    ) {
        let added = submit_torrent(
            &state,
            cfg,
            &cand.site_id,
            &cand.torrent_id,
            &url,
            SubmitOpts {
                download_dir: if download_dir.is_empty() {
                    None
                } else {
                    Some(download_dir.clone())
                },
                paused: false,
            },
        )
        .await;
        status = if added.ok {
            "added".to_string()
        } else {
            "failed".to_string()
        };
        message = added.message.clone();
        info_hash = added.hash.clone().or(info_hash);
        if added.ok && body.get("paused") == Some(&Value::Bool(true)) {
            if let Some(h) = info_hash.as_deref().filter(|s| !s.is_empty()) {
                let _ =
                    transmission::torrent_action(cfg, "stop", &[h.to_string()], None, false).await;
                status = "paused".to_string();
            }
        }
    }
    let id = existing
        .as_ref()
        .map(|e| e.id.clone())
        .unwrap_or_else(|| rand_b64url(8));
    let ts = now();
    if existing.is_some() {
        let id_c = id.clone();
        let status_c = status.clone();
        let ih = info_hash.clone();
        let msg = message.clone();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update pt_downloads set status = ?1, info_hash = ?2, message = ?3, created_at = ?4 where id = ?5",
                    params![status_c, ih, msg, ts, id_c],
                )?;
                Ok(())
            })
            .await;
    } else {
        let id_c = id.clone();
        let uid_c = uid.clone();
        let site_c = cand.site_id.clone();
        let torrent_c = cand.torrent_id.clone();
        let title_c = cand.title.clone();
        let url_c = cand.download_url.clone();
        let ih = info_hash.clone();
        let status_c = status.clone();
        let msg = message.clone();
        let cand_id_param: Option<String> = if candidate_id > 0 {
            Some(candidate_id.to_string())
        } else {
            None
        };
        let rss_param: Option<String> = if rss_entry_id.is_empty() {
            None
        } else {
            Some(rss_entry_id.clone())
        };
        let idem_c = idem.clone();
        let res = state
            .db
            .write(move |tx| {
                tx.execute(
                    "insert into pt_downloads
                       (id, uid, site_id, torrent_id, title, download_url, info_hash, status,
                        message, created_at, candidate_id, rss_entry_id, idempotency_key)
                     values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                    params![
                        id_c,
                        uid_c,
                        site_c,
                        torrent_c,
                        title_c,
                        url_c,
                        ih,
                        status_c,
                        msg,
                        ts,
                        cand_id_param,
                        rss_param,
                        idem_c
                    ],
                )?;
                Ok(())
            })
            .await;
        if let Err(e) = res {
            return error_response(&ApiError::internal(e.to_string()), &rid);
        }
    }
    if !rss_entry_id.is_empty() {
        let uid_c = uid.clone();
        let guid_c = rss_entry_id.clone();
        let feed_id = cand.feed_id.clone();
        let guid_ins = cand.guid.clone().unwrap_or_else(|| rss_entry_id.clone());
        let ih = info_hash.clone();
        let title_c = cand.title.clone();
        let size_bytes = cand.size_bytes;
        let enclosure = cand.download_url.clone();
        let task_link = id.clone();
        let dl_id = rand_b64url(8);
        let ts2 = now();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update rss_items set state = 'Submitted' where guid = ?1",
                    params![guid_c],
                )?;
                tx.execute(
                    "insert into rss_downloaded
                       (id, uid, feed_id, guid, info_hash, title, size_bytes,
                        enclosure_url, download_task_id, created_at)
                     values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                     on conflict(id) do nothing",
                    params![
                        dl_id, uid_c, feed_id, guid_ins, ih, title_c, size_bytes, enclosure,
                        task_link, ts2
                    ],
                )?;
                Ok(())
            })
            .await;
    }
    let task = json!({
        "id": id,
        "status": status,
        "title": if cand.title.is_empty() { String::new() } else { cand.title.clone() },
        "info_hash": info_hash,
        "torrent_name": null,
        "candidate_id": if candidate_id > 0 { json!(candidate_id) } else { json!(0) },
        "create_time": now(),
        "message": message,
    });
    json_ok(json!({
        "task": task,
        "submitted": status == "added" || status == "paused",
        "duplicated": false,
    }))
}

// ---------------------------------------------------------------- syncDownloads / stampArchived

pub async fn sync_downloads(state: &Arc<KernelState>, uid: &str) -> (i64, i64, Option<String>) {
    let Some(cfg) = shared::resolve_transmission(state).await else {
        return (0, 0, Some("transmission not configured".to_string()));
    };
    let uid_c = uid.to_string();
    let rows: Vec<DlRow> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select * from pt_downloads where uid = ?1
                   and status in ('added', 'paused', 'downloading')
                   and info_hash is not null and info_hash <> '' limit 200",
            )?;
            let mut rs = stmt.query_map(params![uid_c], dl_from_row)?;
            let mut out = Vec::new();
            while let Some(r) = rs.next() {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    if rows.is_empty() {
        return (0, 0, None);
    }
    let hashes: Vec<String> = rows
        .iter()
        .map(|r| r.info_hash.clone().unwrap_or_default())
        .collect();
    let got = transmission::torrent_get(&cfg, &hashes, None).await;
    if !got.ok {
        return (0, 0, Some(got.message));
    }
    let by_hash: HashMap<String, &transmission::TorrentBrief> = got
        .items
        .iter()
        .map(|t| (t.hash_string.to_lowercase(), t))
        .collect();
    let mut updated = 0i64;
    let mut finished = 0i64;
    let mut done_rows: Vec<DlRow> = Vec::new();
    for r in &rows {
        let h = r.info_hash.clone().unwrap_or_default().to_lowercase();
        let Some(t) = by_hash.get(&h) else {
            continue;
        };
        let status = if t.status == 6.0 || t.percent_done >= 1.0 {
            "completed"
        } else if t.status == 0.0 {
            "paused"
        } else {
            "downloading"
        };
        let cur = r.status.clone().unwrap_or_default();
        if status == cur {
            continue;
        }
        let id_c = r.id.clone();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update pt_downloads set status = ?1 where id = ?2",
                    params![status, id_c],
                )?;
                Ok(())
            })
            .await;
        updated += 1;
        if status == "completed" && cur != "completed" {
            finished += 1;
            done_rows.push(r.clone());
        }
    }
    for r in &done_rows {
        let media_id = r.media_id;
        let media_type = if r.media_type.as_deref() == Some("tv") {
            "tv"
        } else {
            "movie"
        };
        let library_id = archive_completed(
            state,
            media_type,
            r.save_path.as_deref().unwrap_or(""),
            r.library_id.as_deref().unwrap_or(""),
        )
        .await;
        let lib_param = if library_id.is_empty() {
            None
        } else {
            Some(library_id.clone())
        };
        let scanned: Option<i64> = if library_id.is_empty() {
            None
        } else {
            Some(now())
        };
        let ts = now();
        let id_c = r.id.clone();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update pt_downloads
                        set completed_at = ?1,
                            library_id = coalesce(?2, library_id),
                            scanned_at = ?3
                      where id = ?4",
                    params![ts, lib_param, scanned, id_c],
                )?;
                Ok(())
            })
            .await;
        let ts2 = now();
        let uid_c = uid.to_string();
        let id_c = r.id.clone();
        let mt_s = media_type.to_string();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update discover_favorites set state = 'downloaded', updated_at = ?1
                      where uid = ?2 and state = 'downloading'
                        and (
                          download_task_id = ?3
                          or (?4 is not null and tmdb_id = ?4 and media_type = ?5)
                        )",
                    params![ts2, uid_c, id_c, media_id, mt_s],
                )?;
                Ok(())
            })
            .await;
    }
    (updated, finished, None)
}

pub async fn stamp_archived(state: &Arc<KernelState>, uid: &str) {
    let cutoff = now() - 7 * 86400;
    let uid_c = uid.to_string();
    let rows: Vec<(String, String, i64, String)> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select id, title, media_id, library_id from pt_downloads
                  where uid = ?1 and status = 'completed'
                    and media_id is not null and library_id is not null and scanned_at is not null
                    and completed_at is not null and completed_at > ?2
                  order by completed_at desc limit 20",
            )?;
            let mut rs = stmt.query_map(params![uid_c, cutoff], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?;
            let mut out = Vec::new();
            while let Some(r) = rs.next() {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let _ = &rows;
    for (id, title, media_id, library_id) in rows {
        let want = norm_name(&title);
        if want.is_empty() {
            continue;
        }
        let items: Vec<(String, String)> = state
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare(
                    "select id, title from video_items
                      where library_id = ?1 and nfo_tmdb_id is null limit 500",
                )?;
                let mut rs = stmt.query_map(params![library_id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    ))
                })?;
                let mut out = Vec::new();
                while let Some(r) = rs.next() {
                    out.push(r?);
                }
                Ok(out)
            })
            .await
            .unwrap_or_default();
        let hit = items.iter().find(|(_, t)| norm_name(t) == want);
        if let Some((hit_id, _)) = hit {
            let hit_id_c = hit_id.clone();
            let _ = state
                .db
                .write(move |tx| {
                    tx.execute(
                        "update video_items set nfo_tmdb_id = ?1 where id = ?2",
                        params![media_id, hit_id_c],
                    )?;
                    Ok(())
                })
                .await;
            tracing::info!(id = %id, item_id = %hit_id, tmdb_id = media_id, "pt archive: stamped tmdb id");
        }
    }
}

pub async fn downloads_sync_status(
    State(state): State<Arc<KernelState>>,
    req: Request,
) -> Response {
    let uid = uid_of(&req);
    let (updated, finished, message) = sync_downloads(&state, &uid).await;
    let mut out = json!({ "updated": updated, "finished": finished });
    if let Some(m) = message
        && let Some(o) = out.as_object_mut()
    {
        o.insert("message".into(), Value::String(m));
    }
    json_ok(out)
}

// ---------------------------------------------------------------- 收藏列表 / 扫描

pub async fn favorites_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = uid_of(&req);
    let query = parse_query(req.uri().query());
    let filter_state = query
        .get("state")
        .map(|v| js_string(Some(v)))
        .unwrap_or_default();
    let uid_c = uid.clone();
    let rows: Vec<(
        String,
        String,
        i64,
        i64,
        Option<String>,
        Option<String>,
        Option<String>,
    )> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select uid, media_type, tmdb_id, created_at, state, download_task_id, meta
                       from discover_favorites where uid = ?1
                      order by created_at desc limit 500",
            )?;
            let mut rs = stmt.query_map(params![uid_c], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                ))
            })?;
            let mut out = Vec::new();
            while let Some(r) = rs.next() {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let meta = catalog_meta(&state).await;
    // 缺元数据：抓 TMDB 详情写回 meta
    let mut rows = rows;
    let missing_idx: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            let meta_empty = r.6.as_deref().map(|s| s.is_empty()).unwrap_or(true);
            meta_empty && !meta.contains_key(&r.2.to_string())
        })
        .map(|(i, _)| i)
        .take(12)
        .collect();
    for i in missing_idx {
        let (_, media_type, tmdb_id, _, _, _, _) = rows[i].clone();
        let mt = if media_type == "tv" { "tv" } else { "movie" };
        if let Some(d) = tmdb_detail(&state, format!("/{mt}/{tmdb_id}")).await {
            let own = json!({
                "title": nullish_str(&[(&d, "title"), (&d, "name")]).trim().to_string(),
                "posterPath": d.get("poster_path").filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null),
                "releaseDate": nullish_str(&[(&d, "release_date"), (&d, "first_air_date")]).trim().to_string(),
            });
            let title_empty = own
                .get("title")
                .and_then(|v| v.as_str())
                .map(|s| s.is_empty())
                .unwrap_or(true);
            if !title_empty {
                let meta_text = serde_json::to_string(&own).unwrap_or_else(|_| "{}".to_string());
                rows[i].6 = Some(meta_text.clone());
                let uid_c = uid.clone();
                let mt_c = media_type.clone();
                let _ = state
                    .db
                    .write(move |tx| {
                        tx.execute(
                            "update discover_favorites set meta = ?1
                              where uid = ?2 and media_type = ?3 and tmdb_id = ?4",
                            params![meta_text, uid_c, mt_c, tmdb_id],
                        )?;
                        Ok(())
                    })
                    .await;
            }
        }
    }
    let mut task_by_id: HashMap<String, (String, i64)> = HashMap::new();
    for (_, _, _, _, _, task_id, _) in &rows {
        let tid = task_id.clone().unwrap_or_default();
        if tid.is_empty() || task_by_id.contains_key(&tid) {
            continue;
        }
        let tid_c = tid.clone();
        let row: Option<(String, i64)> = state
            .db
            .read(move |conn| {
                let mut stmt = conn
                    .prepare("select title, created_at from pt_downloads where id = ?1 limit 1")?;
                let mut rs = stmt.query_map(params![tid_c], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                    ))
                })?;
                match rs.next() {
                    Some(r) => Ok(Some(r?)),
                    None => Ok(None),
                }
            })
            .await
            .ok()
            .flatten();
        if let Some(v) = row {
            task_by_id.insert(tid, v);
        }
    }
    let items: Vec<Value> = rows
        .iter()
        .filter(|r| {
            if filter_state.is_empty() {
                true
            } else {
                let st =
                    r.4.clone()
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "watching".to_string());
                st == filter_state
            }
        })
        .map(|r| {
            let tmdb_id = r.2;
            let m = meta
                .get(&tmdb_id.to_string())
                .cloned()
                .unwrap_or_else(|| json!({}));
            let own = parse_favorite_meta(r.6.as_deref());
            let task_id = r.5.clone().unwrap_or_default();
            let task = task_by_id.get(&task_id);
            let mut title = truthy_str(own.get("title"));
            if title.is_empty() {
                title = truthy_str(m.get("title"));
            }
            if title.is_empty() {
                title = truthy_str(m.get("name"));
            }
            if title.is_empty() {
                title = format!("TMDB #{tmdb_id}");
            }
            let poster = nullish_value(&[
                (&own, "posterPath"),
                (&m, "posterPath"),
                (&m, "poster_path"),
            ]);
            let mut release = truthy_str(own.get("releaseDate"));
            if release.is_empty() {
                release = truthy_str(m.get("releaseDate"));
            }
            if release.is_empty() {
                release = truthy_str(m.get("release_date"));
            }
            let release_val = if release.is_empty() {
                Value::Null
            } else {
                Value::String(release)
            };
            let state_val =
                r.4.clone()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "watching".to_string());
            let task_updated: Value = match task {
                Some((_, ts)) if *ts != 0 => json!(ts),
                _ => Value::Null,
            };
            json!({
                "id": tmdb_id,
                "media_id": tmdb_id,
                "tmdb_id": tmdb_id,
                "media_type": r.1,
                "title": title,
                "poster_path": poster,
                "release_date": release_val,
                "state": state_val,
                "download_task_id": r.5,
                "torrent_name": task.map(|t| t.0.clone()).unwrap_or_default(),
                "task_updated_at": task_updated,
                "create_time": r.3,
            })
        })
        .collect();
    json_ok(json!({ "items": items }))
}

static LAST_FAVORITE_SCAN_AT: AtomicI64 = AtomicI64::new(0);

pub async fn favorites_scan(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = uid_of(&req);
    LAST_FAVORITE_SCAN_AT.store(now(), Ordering::SeqCst);
    let out = scan_favorites(&state, &uid).await;
    json_ok(out)
}

// ---------------------------------------------------------------- 任务 + tick

fn register_tasks(state: &Arc<KernelState>) {
    let st_for_task = state.clone();
    let _ = state.queue.register(
        "pt.subscription",
        Arc::new(FnHandler(move |payload: Value, _ctx: TaskContext| {
            let st = st_for_task.clone();
            async move {
                let id = js_string(payload.get("id"));
                if id.is_empty() {
                    return Ok(Value::Null);
                }
                let row: Option<SubRow> = {
                    let id_c = id.clone();
                    st.db
                        .read(move |conn| {
                            let mut stmt = conn.prepare(
                                "select * from pt_subscriptions where id = ?1 and enabled = 1",
                            )?;
                            let mut rs = stmt.query_map(params![id_c], sub_from_row)?;
                            match rs.next() {
                                Some(r) => Ok(Some(r?)),
                                None => Ok(None),
                            }
                        })
                        .await
                        .ok()
                        .flatten()
                };
                let Some(row) = row else {
                    return Ok(Value::Null);
                };
                let uid = row.uid.clone();
                let _ = run_subscription(&st, &row, &uid).await?;
                Ok(json!({ "id": id }))
            }
        })),
        false,
    );

    let st_for_task = state.clone();
    let _ = state.queue.register(
        "pt.favorite-scan",
        Arc::new(FnHandler(move |_payload: Value, _ctx: TaskContext| {
            let st = st_for_task.clone();
            async move {
                let uids: Vec<String> = st
                    .db
                    .read(|conn| {
                        let mut stmt = conn.prepare(
                            "select distinct uid from discover_favorites where state = 'watching'",
                        )?;
                        let mut rs = stmt.query_map([], |r| r.get::<_, Option<String>>(0))?;
                        let mut out = Vec::new();
                        while let Some(r) = rs.next() {
                            out.push(r?.unwrap_or_default());
                        }
                        Ok(out)
                    })
                    .await
                    .unwrap_or_default();
                let mut total = [0i64; 4]; // scanned, submitted, owned, skipped
                for uid in uids.into_iter().filter(|u| !u.is_empty()) {
                    let r = scan_favorites(&st, &uid).await;
                    total[0] += r.get("scanned").and_then(|v| v.as_i64()).unwrap_or(0);
                    total[1] += r.get("submitted").and_then(|v| v.as_i64()).unwrap_or(0);
                    total[2] += r.get("owned").and_then(|v| v.as_i64()).unwrap_or(0);
                    total[3] += r.get("skipped").and_then(|v| v.as_i64()).unwrap_or(0);
                }
                Ok(json!({
                    "scanned": total[0],
                    "submitted": total[1],
                    "owned": total[2],
                    "skipped": total[3],
                }))
            }
        })),
        false,
    );

    let st_for_task = state.clone();
    let _ = state.queue.register(
        "pt.download-sync",
        Arc::new(FnHandler(move |_payload: Value, _ctx: TaskContext| {
            let st = st_for_task.clone();
            async move {
                let active: Vec<String> = st
                    .db
                    .read(|conn| {
                        let mut stmt = conn.prepare(
                            "select distinct uid from pt_downloads where status in ('added', 'paused', 'downloading')",
                        )?;
                        let mut rs = stmt.query_map([], |r| r.get::<_, Option<String>>(0))?;
                        let mut out = Vec::new();
                        while let Some(r) = rs.next() {
                            out.push(r?.unwrap_or_default());
                        }
                        Ok(out)
                    })
                    .await
                    .unwrap_or_default();
                let cutoff = now() - 7 * 86400;
                let archived: Vec<String> = st
                    .db
                    .read(move |conn| {
                        let mut stmt = conn.prepare(
                            "select distinct uid from pt_downloads
                              where status = 'completed' and scanned_at is not null
                                and completed_at > ?1",
                        )?;
                        let mut rs = stmt.query_map(params![cutoff], |r| r.get::<_, Option<String>>(0))?;
                        let mut out = Vec::new();
                        while let Some(r) = rs.next() {
                            out.push(r?.unwrap_or_default());
                        }
                        Ok(out)
                    })
                    .await
                    .unwrap_or_default();
                let mut seen: HashSet<String> = HashSet::new();
                let mut uids: Vec<String> = Vec::new();
                for u in active.into_iter().chain(archived) {
                    if !u.is_empty() && seen.insert(u.clone()) {
                        uids.push(u);
                    }
                }
                let mut updated = 0i64;
                let mut finished = 0i64;
                for uid in uids {
                    let (u, f, _msg) = sync_downloads(&st, &uid).await;
                    updated += u;
                    finished += f;
                    stamp_archived(&st, &uid).await;
                }
                Ok(json!({ "updated": updated, "finished": finished }))
            }
        })),
        false,
    );
}

async fn tick(state: &Arc<KernelState>) {
    let dl = read_download_settings(state);
    let cutoff = now() as f64 - dl.scan_interval_min * 60.0;
    let rows: Vec<String> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select id from pt_subscriptions where enabled = 1
                   and (last_run_at is null or last_run_at < ?1)
                 order by last_run_at asc limit 20",
            )?;
            let mut rs = stmt.query_map(params![cutoff], |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            while let Some(r) = rs.next() {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    for id in rows {
        let _ = state
            .queue
            .enqueue_if_idle("pt.subscription", &json!({ "id": id }), None, Some(2))
            .await;
    }
    let _ = state
        .queue
        .enqueue_if_idle("pt.download-sync", &json!({}), None, Some(1))
        .await;
    if dl.auto_download {
        let last = LAST_FAVORITE_SCAN_AT.load(Ordering::SeqCst);
        let fresh = if last > 0 {
            let fresh: bool = state
                .db
                .read(move |conn| {
                    let mut stmt = conn.prepare(
                        "select 1 from discover_favorites where state = 'watching' and created_at > ?1 limit 1",
                    )?;
                    let mut rs = stmt.query(params![last])?;
                    Ok(rs.next()?.is_some())
                })
                .await
                .unwrap_or(false);
            fresh
        } else {
            false
        };
        if last <= 0 || last as f64 <= cutoff || fresh {
            LAST_FAVORITE_SCAN_AT.store(now(), Ordering::SeqCst);
            let _ = state
                .queue
                .enqueue_if_idle("pt.favorite-scan", &json!({}), None, Some(1))
                .await;
        }
    }
}

static TIMER_STARTED: AtomicBool = AtomicBool::new(false);
static SHUTDOWN_HOOK: AtomicBool = AtomicBool::new(false);

pub fn ensure_timer(state: &Arc<KernelState>) {
    if !state.background.enabled {
        tracing::info!(
            "[dev] 重叠模式：跳过 PT 订阅 / 收藏 / 进度同步定时器（不接管 transmission）"
        );
        return;
    }
    SHUTDOWN_HOOK.store(true, Ordering::SeqCst);
    if TIMER_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let st = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(15)).await;
        tick(&st).await;
        let mut ticker = tokio::time::interval(Duration::from_secs(60));
        ticker.tick().await;
        loop {
            ticker.tick().await;
            tick(&st).await;
        }
    });
}

pub async fn on_shutdown() {
    if SHUTDOWN_HOOK.load(Ordering::SeqCst) {
        super::daemon::stop_daemon_gracefully().await;
    }
}

pub fn init(state: &Arc<KernelState>) {
    register_tasks(state);
    ensure_timer(state);
}

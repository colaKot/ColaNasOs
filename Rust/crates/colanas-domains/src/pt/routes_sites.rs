#![allow(
    clippy::while_let_on_iterator,
    clippy::type_complexity,
    clippy::collapsible_if,
    clippy::explicit_into_iter_loop,
    clippy::needless_borrow,
    clippy::explicit_auto_deref
)]
//! PT 站点 / 搜索 / 订阅 / 择种规则路由（OpenAPI 第 1 组）。

use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Path, Request, State};
use axum::response::Response;
use colanas_core::error::ApiError;
use colanas_core::json_util::js_string;
use colanas_core::secret::seal_secret;
use colanas_http::body_json;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use rusqlite::params;
use serde_json::{Value, json};

use super::core::{
    self, COOKIE_SALT, SubRow, cookie_of, now, num_or_zero, rand_b64url, sites, sub_from_row,
    sync_default_site, timeout_opt, tmdb_lookup, truthy_str, uid_of,
};
use super::mteam;
use super::routes_jobs as jobs;
use super::search;
use super::selection::PtMedia;

fn body_str(body: &Value, key: &str) -> Option<String> {
    body.get(key)
        .filter(|v| !v.is_null())
        .map(|v| js_string(Some(v)))
}

fn is_http_url(s: &str) -> bool {
    let l = s.to_lowercase();
    l.starts_with("http://") || l.starts_with("https://")
}

// ---------------------------------------------------------------- 站点

pub async fn site_list(State(state): State<Arc<KernelState>>) -> Response {
    let items: Vec<Value> = sites(&state)
        .await
        .into_iter()
        .map(|s| {
            json!({
                "id": s.id,
                "name": s.name,
                "baseUrl": s.base_url,
                "kind": s.kind,
                "enabled": s.enabled == 1,
                "priority": s.priority,
                "hasCookie": s.cookie_enc.as_deref().map(|x| !x.is_empty()).unwrap_or(false),
                "hasApiKey": s.api_key_enc.as_deref().map(|x| !x.is_empty()).unwrap_or(false),
                "downloadClient": s.download_client,
                "lastTestAt": s.last_test_at,
                "lastTestStatus": s.last_test_status,
                "lastTestMessage": s.last_test_message,
                "rssUrl": s.rss_url,
            })
        })
        .collect();
    json_ok(json!({ "items": items }))
}

pub async fn site_test(State(state): State<Arc<KernelState>>, Path(id): Path<String>) -> Response {
    let Some(site) = sites(&state).await.into_iter().find(|s| s.id == id) else {
        return error_response(&ApiError::not_found("site not found"), "");
    };
    let started = Instant::now();
    let mut status = "ok".to_string();
    let mut message;
    let mut count: usize = 0;
    let keyword = "1080p";
    if site.kind == "mteam" {
        match cookie_of(site.api_key_enc.as_deref()) {
            None => {
                status = "no-credential".to_string();
                message = "未配置 API Key".to_string();
            }
            Some(api_key) => {
                let (items, _reason) = mteam::search_m_team(
                    &site.base_url,
                    &api_key,
                    keyword,
                    "all",
                    timeout_opt(site.timeout_ms),
                )
                .await;
                count = items.len();
                message = format!("返回 {count} 条");
            }
        }
    } else {
        match cookie_of(site.cookie_enc.as_deref()) {
            None => {
                status = "no-credential".to_string();
                message = "未配置 Cookie".to_string();
            }
            Some(cookie) => {
                let (items, reason) = search::search_site(
                    &site.base_url,
                    keyword,
                    Some(&cookie),
                    site.ua.as_deref(),
                    timeout_opt(site.timeout_ms),
                )
                .await;
                count = items.len();
                message = if !reason.is_empty() {
                    format!("返回 {count} 条（{reason}）")
                } else {
                    format!("返回 {count} 条")
                };
            }
        }
    }
    let ts = now();
    let site_id = site.id.clone();
    let status_c = status.clone();
    let message_c = message.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "update pt_sites set last_test_at = ?1, last_test_status = ?2, last_test_message = ?3 where id = ?4",
                params![ts, status_c, message_c, site_id],
            )?;
            Ok(())
        })
        .await;
    let elapsed_ms = started.elapsed().as_millis() as i64;
    let _ = &mut message;
    json_ok(json!({
        "ok": status == "ok",
        "siteId": site.id,
        "status": status,
        "message": message,
        "elapsedMs": elapsed_ms,
        "items": count,
    }))
}

pub async fn site_upsert(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    if !body.is_object() {
        return error_response(&ApiError::bad_request("body must be object"), &rid);
    }
    let raw_base = truthy_str(body.get("baseUrl"));
    let raw_base = raw_base.trim();
    let base_url = raw_base.strip_suffix('/').unwrap_or(raw_base).to_string();
    let body_id = body_str(&body, "id").filter(|s| !s.is_empty());
    let name_opt = body_str(&body, "name");
    let name_truthy = name_opt.as_deref().map(|s| !s.is_empty()).unwrap_or(false);
    if body_id.is_none() && (!name_truthy || !is_http_url(&base_url)) {
        return error_response(
            &ApiError::bad_request("name and http baseUrl required"),
            &rid,
        );
    }
    if !raw_base.is_empty() && !is_http_url(&base_url) {
        return error_response(&ApiError::bad_request("baseUrl must be http(s)"), &rid);
    }
    let cookie = body_str(&body, "cookie").filter(|s| !s.is_empty());
    let api_key = body_str(&body, "apiKey").filter(|s| !s.is_empty());
    let cookie_enc = cookie.map(|c| seal_secret(&c, COOKIE_SALT));
    let api_key_enc = api_key.map(|k| seal_secret(&k, COOKIE_SALT));
    let kind = if body.get("kind").and_then(|v| v.as_str()) == Some("mteam") {
        "mteam"
    } else {
        "nexusphp"
    };
    let ts = now();

    if let Some(id) = body_id {
        let id_c = id.clone();
        let exists: Option<String> = state
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare("select id from pt_sites where id = ?1")?;
                let mut rows = stmt.query_map(params![id_c], |r| r.get::<_, String>(0))?;
                match rows.next() {
                    Some(r) => Ok(Some(r?)),
                    None => Ok(None),
                }
            })
            .await
            .ok()
            .flatten();
        if exists.is_none() {
            return error_response(&ApiError::not_found("site not found"), &rid);
        }
        let p_name: Option<String> = body_str(&body, "name");
        let p_base: Option<String> = if base_url.is_empty() {
            None
        } else {
            Some(base_url.clone())
        };
        let p_kind: Option<&str> = if body.get("kind").is_some() {
            Some(kind)
        } else {
            None
        };
        let p_enabled: Option<i64> = if body.get("enabled").is_some() {
            Some(if body.get("enabled") == Some(&Value::Bool(true)) {
                1
            } else {
                0
            })
        } else {
            None
        };
        let p_priority: Option<i64> = body.get("priority").and_then(|v| v.as_i64());
        let p_timeout: Option<i64> = body.get("timeoutMs").and_then(|v| v.as_i64());
        let p_cookie = cookie_enc.clone();
        let p_api = api_key_enc.clone();
        let p_ua = body_str(&body, "userAgent");
        let id_c = id.clone();
        let res = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update pt_sites set
                        name = coalesce(?1, name),
                        base_url = coalesce(?2, base_url),
                        kind = coalesce(?3, kind),
                        enabled = coalesce(?4, enabled),
                        priority = coalesce(?5, priority),
                        timeout_ms = coalesce(?6, timeout_ms),
                        cookie_enc = coalesce(?7, cookie_enc),
                        api_key_enc = coalesce(?8, api_key_enc),
                        ua = coalesce(?9, ua),
                        updated_at = ?10
                      where id = ?11",
                    params![
                        p_name, p_base, p_kind, p_enabled, p_priority, p_timeout, p_cookie, p_api,
                        p_ua, ts, id_c
                    ],
                )?;
                Ok(())
            })
            .await;
        return match res {
            Ok(()) => json_ok(json!({ "ok": true })),
            Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
        };
    }

    let id = rand_b64url(8);
    let name = name_opt.unwrap_or_default();
    let ua = body_str(&body, "userAgent");
    let enabled: i64 = if body.get("enabled") == Some(&Value::Bool(false)) {
        0
    } else {
        1
    };
    let priority = body.get("priority").and_then(|v| v.as_i64()).unwrap_or(100);
    let timeout_ms = body
        .get("timeoutMs")
        .and_then(|v| v.as_i64())
        .unwrap_or(12000);
    let id_c = id.clone();
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into pt_sites
                   (id, name, base_url, kind, cookie_enc, api_key_enc, ua, enabled, priority, timeout_ms,
                    download_client, created_at, updated_at)
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'transmission', ?11, ?11)",
                params![
                    id_c, name, base_url, kind, cookie_enc, api_key_enc, ua, enabled, priority,
                    timeout_ms, ts
                ],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    sync_default_site(&state).await;
    json_ok(json!({ "ok": true }))
}

pub async fn site_delete(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = body_str(&body, "id").unwrap_or_default();
    let res = state
        .db
        .write(move |tx| {
            tx.execute("delete from pt_sites where id = ?1", params![id])?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    sync_default_site(&state).await;
    json_ok(json!({ "ok": true }))
}

// ---------------------------------------------------------------- 搜索

pub async fn search_handler(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let title = js_string(body.get("title")).trim().to_string();
    let mut original_title = body_str(&body, "originalTitle");
    let mut year = body_str(&body, "year");
    let orig_empty = original_title
        .as_deref()
        .map(|s| s.is_empty())
        .unwrap_or(true);
    if orig_empty
        && !title.is_empty()
        && let Some((orig, y)) = tmdb_lookup(&state, &title, "movie").await
        && !orig.is_empty()
    {
        original_title = Some(orig);
        let year_empty = year.as_deref().map(|s| s.is_empty()).unwrap_or(true);
        if year_empty && !y.is_empty() {
            year = Some(y);
        }
    }
    let season = num_or_zero(body.get("season")) as i64;
    let media = PtMedia {
        title: Some(title),
        original_title,
        year,
        season: Some(season),
        genres: None,
        original_language: None,
    };
    let items = core::search_all(&state, &media, season, None).await;
    let items_json: Vec<Value> = items.iter().map(|i| i.to_json()).collect();
    json_ok(json!({ "items": items_json }))
}

// ---------------------------------------------------------------- 订阅

pub async fn subscription_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = uid_of(&req);
    let rows: Vec<SubRow> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select * from pt_subscriptions where uid = ?1
                  order by updated_at desc limit 200",
            )?;
            let mut rs = stmt.query_map(params![uid], sub_from_row)?;
            let mut out = Vec::new();
            while let Some(r) = rs.next() {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let items: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.id,
                "mediaId": r.media_id,
                "mediaType": r.media_type,
                "mediaTitle": r.media_title,
                "mediaYear": r.media_year,
                "posterPath": r.poster_path,
                "ruleId": r.rule_id,
                "libraryId": r.library_id,
                "season": r.season,
                "quality": r.quality,
                "hdr": r.hdr,
                "minSeeders": r.min_seeders,
                "maxSizeBytes": r.max_size_bytes,
                "excludedKeywords": core::parse_json_array(&r.excluded_keywords_json),
                "audioLangs": core::parse_json_array(&r.audio_langs_json),
                "enabled": r.enabled == 1,
                "lastRunAt": r.last_run_at,
                "lastResult": r.last_result,
            })
        })
        .collect();
    json_ok(json!({ "items": items }))
}

pub async fn subscription_upsert(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = uid_of(&req);
    let body = body_json(&req);
    if !body.is_object() {
        return error_response(&ApiError::bad_request("body must be object"), &rid);
    }
    let ts = now();
    let dl = super::shared::read_download_settings(&state);
    let media_id: Option<i64> = body
        .get("mediaId")
        .filter(|v| !v.is_null())
        .and_then(|v| v.as_i64())
        .filter(|n| *n != 0);
    let media_type = if body.get("mediaType").and_then(|v| v.as_str()) == Some("tv") {
        "tv"
    } else {
        "movie"
    };
    let body_media_title = body_str(&body, "mediaTitle");
    let media_title: String = {
        let base = match &body_media_title {
            Some(t) if !t.is_empty() => t.clone(),
            _ => match media_id {
                Some(id) => format!("TMDB {id}"),
                None => String::new(),
            },
        };
        base.chars().take(200).collect()
    };

    // 传了 media_id 但没给片名：回查 TMDB 补标题
    let mut b_media_title = body_media_title.clone();
    if let Some(mid) = media_id {
        let empty_title = b_media_title
            .as_deref()
            .map(|s| s.is_empty())
            .unwrap_or(true);
        if empty_title {
            let cfg = crate::discover_remote::normalize_config(
                state.config.get("discover.tmdb").as_ref(),
            );
            let path = format!("/{media_type}/{mid}");
            let detail = tokio::task::spawn_blocking(move || {
                crate::discover_remote::tmdb_get(&cfg, &path, &[])
            })
            .await
            .ok()
            .and_then(|r| r.ok());
            if let Some(detail) = detail {
                let title = core::first_truthy(&detail, &["title", "name"]);
                if !title.is_empty() {
                    b_media_title = Some(title);
                }
            }
        }
    }
    let final_title: String = {
        let t = match &b_media_title {
            Some(t) if !t.is_empty() => t.clone(),
            _ => match &media_title {
                t if !t.is_empty() => t.clone(),
                _ => {
                    let mid = match media_id {
                        Some(id) => id.to_string(),
                        None => String::new(),
                    };
                    format!("TMDB {mid}")
                }
            },
        };
        t.chars().take(200).collect()
    };

    let body_id = body_str(&body, "id").filter(|s| !s.is_empty());
    if body_id.is_none() && final_title.is_empty() {
        return json_ok(json!({ "ok": false }));
    }

    // 按 media_id 去重
    if body_id.is_none()
        && let Some(mid) = media_id
    {
        let uid_c = uid.clone();
        let mt_c = media_type.to_string();
        let dup: Option<String> = state
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare(
                    "select id from pt_subscriptions where uid = ?1 and media_type = ?2 and media_id = ?3 limit 1",
                )?;
                let mut rows = stmt.query_map(params![uid_c, mt_c, mid], |r| r.get::<_, String>(0))?;
                match rows.next() {
                    Some(r) => Ok(Some(r?)),
                    None => Ok(None),
                }
            })
            .await
            .ok()
            .flatten();
        if let Some(dup_id) = dup {
            let rule_id = body_str(&body, "ruleId");
            let lib = body_str(&body, "libraryId").filter(|s| !s.is_empty());
            let poster = body_str(&body, "posterPath");
            let dup_id_c = dup_id.clone();
            let uid_c = uid.clone();
            let final_title_c = final_title.clone();
            let res = state
                .db
                .write(move |tx| {
                    tx.execute(
                        "update pt_subscriptions
                            set enabled = 1, rule_id = ?1,
                                library_id = coalesce(?2, library_id),
                                poster_path = coalesce(?3, poster_path),
                                media_title = ?4, updated_at = ?5
                          where id = ?6 and uid = ?7",
                        params![rule_id, lib, poster, final_title_c, ts, dup_id_c, uid_c],
                    )?;
                    Ok(())
                })
                .await;
            if let Err(e) = res {
                return error_response(&ApiError::internal(e.to_string()), &rid);
            }
            return json_ok(json!({ "ok": true }));
        }
    }

    let quality = body_str(&body, "quality").unwrap_or_else(|| dl.quality.clone());
    let hdr = body_str(&body, "hdr").unwrap_or_else(|| dl.hdr.clone());
    let audio_langs_value: Value = body
        .get("audioLangs")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or_else(|| json!(dl.audio_langs));
    let resolution_order_value: Value = body
        .get("resolutionOrder")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or_else(|| json!([]));
    let min_seeders: i64 = match body.get("minSeeders") {
        None => dl.min_seeders as i64,
        Some(v) => num_or_zero(Some(v)) as i64,
    };
    let max_size_bytes: i64 = match body.get("maxSizeBytes") {
        None => dl.max_size_bytes as i64,
        Some(v) => num_or_zero(Some(v)) as i64,
    };
    let excluded_value: Value = body
        .get("excludedKeywords")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or_else(|| json!(dl.excluded_keywords));
    let season = num_or_zero(body.get("season")) as i64;
    let enabled: i64 = if body.get("enabled") == Some(&Value::Bool(false)) {
        0
    } else {
        1
    };

    if let Some(id) = body_id {
        let region = body_str(&body, "mediaYear");
        let rule_id = body_str(&body, "ruleId");
        let lib_override: Option<Option<String>> = if body.get("libraryId").is_some() {
            Some(body_str(&body, "libraryId").filter(|s| !s.is_empty()))
        } else {
            None
        };
        let poster = body_str(&body, "posterPath");
        let audio_json = core::json_string_of(&audio_langs_value);
        let res_json = core::json_string_of(&resolution_order_value);
        let excl_json = core::json_string_of(&excluded_value);
        let id_c = id.clone();
        let uid_c = uid.clone();
        let final_title_c = final_title.clone();
        let res = state
            .db
            .write(move |tx| {
                let set_library_sql = if lib_override.is_some() {
                    "library_id = ?9"
                } else {
                    "library_id = library_id"
                };
                let sql = format!(
                    "update pt_subscriptions set
                        media_title = ?1, media_year = ?2,
                        media_id = coalesce(?3, media_id),
                        media_type = ?4,
                        rule_id = coalesce(?5, rule_id),
                        {set_library_sql},
                        poster_path = coalesce(?6, poster_path),
                        season = ?7,
                        quality = ?8, hdr = ?10,
                        audio_langs_json = ?11,
                        resolution_order_json = ?12,
                        min_seeders = ?13,
                        max_size_bytes = ?14,
                        excluded_keywords_json = ?15,
                        enabled = ?16, updated_at = ?17
                      where id = ?18 and uid = ?19"
                );
                let lib_flat = lib_override.unwrap_or(None);
                tx.execute(
                    &sql,
                    params![
                        final_title_c,
                        region,
                        media_id,
                        media_type,
                        rule_id,
                        poster,
                        season,
                        quality,
                        lib_flat,
                        hdr,
                        audio_json,
                        res_json,
                        min_seeders,
                        max_size_bytes,
                        excl_json,
                        enabled,
                        ts,
                        id_c,
                        uid_c
                    ],
                )?;
                Ok(())
            })
            .await;
        return match res {
            Ok(()) => json_ok(json!({ "ok": true })),
            Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
        };
    }

    let id = rand_b64url(8);
    let rule_id = body_str(&body, "ruleId");
    let poster = body_str(&body, "posterPath");
    let library_id = body_str(&body, "libraryId").filter(|s| !s.is_empty());
    let media_year = body_str(&body, "mediaYear");
    let audio_json = core::json_string_of(&audio_langs_value);
    let res_json = core::json_string_of(&resolution_order_value);
    let excl_json = core::json_string_of(&excluded_value);
    let id_c = id.clone();
    let uid_c = uid.clone();
    let final_title_c = final_title.clone();
    let media_type_c = media_type.to_string();
    let quality_c = quality.clone();
    let hdr_c = hdr.clone();
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into pt_subscriptions
                   (id, uid, media_id, media_type, rule_id, poster_path, library_id,
                    media_title, media_year, season, quality, hdr,
                    audio_langs_json, resolution_order_json, min_seeders, max_size_bytes,
                    excluded_keywords_json, enabled, last_run_at, last_result, created_at, updated_at)
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12,
                         ?13, ?14, ?15, ?16, ?17, ?18, null, null, ?19, ?19)",
                params![
                    id_c, uid_c, media_id, media_type_c, rule_id, poster, library_id,
                    final_title_c, media_year, season, quality_c, hdr_c, audio_json, res_json,
                    min_seeders, max_size_bytes, excl_json, enabled, ts
                ],
            )?;
            Ok(())
        })
        .await;
    match res {
        Ok(()) => json_ok(json!({ "ok": true })),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

// ---------------------------------------------------------------- 规则

fn rule_of_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let res_json: String = r
        .get::<_, Option<String>>("resolution_order_json")?
        .unwrap_or_else(|| "[]".to_string());
    let audio_json: String = r
        .get::<_, Option<String>>("audio_langs_json")?
        .unwrap_or_else(|| "[]".to_string());
    let excl_json: String = r
        .get::<_, Option<String>>("excluded_keywords_json")?
        .unwrap_or_else(|| "[]".to_string());
    Ok(json!({
        "id": r.get::<_, String>("id")?,
        "name": r.get::<_, String>("name")?,
        "enabled": r.get::<_, Option<i64>>("enabled")?.unwrap_or(0) == 1,
        "priority": r.get::<_, Option<i64>>("priority")?.unwrap_or(100),
        "quality": r.get::<_, Option<String>>("quality")?.unwrap_or_else(|| "all".to_string()),
        "hdr": r.get::<_, Option<String>>("hdr")?.unwrap_or_else(|| "all".to_string()),
        "resolutionOrder": core::parse_json_array(&res_json),
        "audioLangs": core::parse_json_array(&audio_json),
        "minSeeders": r.get::<_, Option<i64>>("min_seeders")?.unwrap_or(0),
        "maxSizeBytes": r.get::<_, Option<i64>>("max_size_bytes")?.unwrap_or(0),
        "excludedKeywords": core::parse_json_array(&excl_json),
        "createdAt": r.get::<_, Option<i64>>("created_at")?.unwrap_or(0),
        "updatedAt": r.get::<_, Option<i64>>("updated_at")?.unwrap_or(0),
    }))
}

struct RuleRow {
    #[allow(dead_code)]
    id: String,
    name: String,
    enabled: i64,
    priority: i64,
    quality: String,
    hdr: String,
    resolution_order_json: String,
    audio_langs_json: String,
    min_seeders: i64,
    max_size_bytes: i64,
    excluded_keywords_json: String,
}

fn rule_row_from(r: &rusqlite::Row<'_>) -> rusqlite::Result<RuleRow> {
    Ok(RuleRow {
        id: r.get("id")?,
        name: r.get::<_, Option<String>>("name")?.unwrap_or_default(),
        enabled: r.get::<_, Option<i64>>("enabled")?.unwrap_or(0),
        priority: r.get::<_, Option<i64>>("priority")?.unwrap_or(100),
        quality: r
            .get::<_, Option<String>>("quality")?
            .unwrap_or_else(|| "all".to_string()),
        hdr: r
            .get::<_, Option<String>>("hdr")?
            .unwrap_or_else(|| "all".to_string()),
        resolution_order_json: r
            .get::<_, Option<String>>("resolution_order_json")?
            .unwrap_or_else(|| "[]".to_string()),
        audio_langs_json: r
            .get::<_, Option<String>>("audio_langs_json")?
            .unwrap_or_else(|| "[]".to_string()),
        min_seeders: r.get::<_, Option<i64>>("min_seeders")?.unwrap_or(0),
        max_size_bytes: r.get::<_, Option<i64>>("max_size_bytes")?.unwrap_or(0),
        excluded_keywords_json: r
            .get::<_, Option<String>>("excluded_keywords_json")?
            .unwrap_or_else(|| "[]".to_string()),
    })
}

pub async fn rules_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = uid_of(&req);
    let items: Vec<Value> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select * from pt_rules where uid = ?1
                  order by priority asc, created_at asc limit 100",
            )?;
            let mut rs = stmt.query_map(params![uid], rule_of_row)?;
            let mut out = Vec::new();
            while let Some(r) = rs.next() {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    json_ok(json!({ "items": items }))
}

pub async fn rule_add(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = uid_of(&req);
    let body = body_json(&req);
    if !body.is_object() {
        return error_response(&ApiError::bad_request("body must be object"), &rid);
    }
    let dl = super::shared::read_download_settings(&state);
    let id = rand_b64url(8);
    let ts = now();
    let name: String = js_string(body.get("name")).chars().take(64).collect();
    let enabled: i64 = if body.get("enabled") == Some(&Value::Bool(false)) {
        0
    } else {
        1
    };
    let priority = body.get("priority").and_then(|v| v.as_i64()).unwrap_or(100);
    let quality = body_str(&body, "quality").unwrap_or_else(|| dl.quality.clone());
    let hdr = body_str(&body, "hdr").unwrap_or_else(|| dl.hdr.clone());
    let resolution_order = body
        .get("resolutionOrder")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or_else(|| json!([]));
    let audio_langs = body
        .get("audioLangs")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or_else(|| json!(dl.audio_langs));
    let min_seeders = match body.get("minSeeders") {
        Some(v) if !v.is_null() => num_or_zero(Some(v)) as i64,
        _ => dl.min_seeders as i64,
    };
    let max_size_bytes = match body.get("maxSizeBytes") {
        Some(v) if !v.is_null() => num_or_zero(Some(v)) as i64,
        _ => dl.max_size_bytes as i64,
    };
    let excluded = body
        .get("excludedKeywords")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or_else(|| json!(dl.excluded_keywords));
    let id_c = id.clone();
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into pt_rules
                   (id, uid, name, enabled, priority, quality, hdr, resolution_order_json,
                    audio_langs_json, min_seeders, max_size_bytes, excluded_keywords_json,
                    created_at, updated_at)
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?13)",
                params![
                    id_c,
                    uid,
                    name,
                    enabled,
                    priority,
                    quality,
                    hdr,
                    core::json_string_of(&resolution_order),
                    core::json_string_of(&audio_langs),
                    min_seeders,
                    max_size_bytes,
                    core::json_string_of(&excluded),
                    ts
                ],
            )?;
            Ok(())
        })
        .await;
    match res {
        Ok(()) => json_ok(json!({ "ok": true, "id": id })),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

pub async fn rule_update(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = uid_of(&req);
    let body = body_json(&req);
    if !body.is_object() {
        return error_response(&ApiError::bad_request("body must be object"), &rid);
    }
    let id = body_str(&body, "id").unwrap_or_default();
    let row: Option<RuleRow> = {
        let id_c = id.clone();
        let uid_c = uid.clone();
        state
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare("select * from pt_rules where id = ?1 and uid = ?2")?;
                let mut rs = stmt.query_map(params![id_c, uid_c], rule_row_from)?;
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
        return error_response(&ApiError::not_found("rule not found"), &rid);
    };
    let name: String = match body_str(&body, "name") {
        Some(s) => s.chars().take(64).collect(),
        None => row.name.chars().take(64).collect(),
    };
    let enabled: i64 = if body.get("enabled").is_none() {
        row.enabled
    } else if body.get("enabled") == Some(&Value::Bool(true)) {
        1
    } else {
        0
    };
    let priority = body
        .get("priority")
        .filter(|v| !v.is_null())
        .and_then(|v| v.as_i64())
        .unwrap_or(row.priority);
    let quality = body_str(&body, "quality").unwrap_or(row.quality);
    let hdr = body_str(&body, "hdr").unwrap_or(row.hdr);
    let res_json = match body.get("resolutionOrder").filter(|v| !v.is_null()) {
        Some(v) => core::json_string_of(v),
        None => core::json_string_of(&core::parse_json_array(&row.resolution_order_json)),
    };
    let audio_json = match body.get("audioLangs").filter(|v| !v.is_null()) {
        Some(v) => core::json_string_of(v),
        None => core::json_string_of(&core::parse_json_array(&row.audio_langs_json)),
    };
    let min_seeders: i64 = match body.get("minSeeders").filter(|v| !v.is_null()) {
        Some(v) => num_or_zero(Some(v)) as i64,
        None => row.min_seeders,
    };
    let max_size_bytes: i64 = match body.get("maxSizeBytes").filter(|v| !v.is_null()) {
        Some(v) => num_or_zero(Some(v)) as i64,
        None => row.max_size_bytes,
    };
    let excl_json = match body.get("excludedKeywords").filter(|v| !v.is_null()) {
        Some(v) => core::json_string_of(v),
        None => core::json_string_of(&core::parse_json_array(&row.excluded_keywords_json)),
    };
    let ts = now();
    let id_c = id.clone();
    let uid_c = uid.clone();
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "update pt_rules set
                    name = ?1, enabled = ?2, priority = ?3, quality = ?4, hdr = ?5,
                    resolution_order_json = ?6, audio_langs_json = ?7,
                    min_seeders = ?8, max_size_bytes = ?9, excluded_keywords_json = ?10,
                    updated_at = ?11
                  where id = ?12 and uid = ?13",
                params![
                    name,
                    enabled,
                    priority,
                    quality,
                    hdr,
                    res_json,
                    audio_json,
                    min_seeders,
                    max_size_bytes,
                    excl_json,
                    ts,
                    id_c,
                    uid_c
                ],
            )?;
            Ok(())
        })
        .await;
    match res {
        Ok(()) => json_ok(json!({ "ok": true })),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

pub async fn rule_delete(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = uid_of(&req);
    let body = body_json(&req);
    let id = body_str(&body, "id").unwrap_or_default();
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "delete from pt_rules where id = ?1 and uid = ?2",
                params![id, uid],
            )?;
            Ok(())
        })
        .await;
    match res {
        Ok(()) => json_ok(json!({ "ok": true })),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

pub async fn subscription_delete(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = uid_of(&req);
    let body = body_json(&req);
    let id = body_str(&body, "id").unwrap_or_default();
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "delete from pt_subscriptions where id = ?1 and uid = ?2",
                params![id, uid],
            )?;
            Ok(())
        })
        .await;
    match res {
        Ok(()) => json_ok(json!({ "ok": true })),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

pub async fn subscription_run(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = uid_of(&req);
    let body = body_json(&req);
    let id = body_str(&body, "id").unwrap_or_default();
    let sub: Option<SubRow> = {
        let id_c = id.clone();
        let uid_c = uid.clone();
        state
            .db
            .read(move |conn| {
                let mut stmt =
                    conn.prepare("select * from pt_subscriptions where id = ?1 and uid = ?2")?;
                let mut rs = stmt.query_map(params![id_c, uid_c], sub_from_row)?;
                match rs.next() {
                    Some(r) => Ok(Some(r?)),
                    None => Ok(None),
                }
            })
            .await
            .ok()
            .flatten()
    };
    let Some(sub) = sub else {
        return error_response(&ApiError::not_found("subscription not found"), &rid);
    };
    match jobs::run_subscription(&state, &sub, &uid).await {
        Ok((ok, message)) => json_ok(json!({ "ok": ok, "message": message })),
        Err(e) => error_response(&ApiError::internal(e), &rid),
    }
}

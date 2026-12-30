#![allow(
    clippy::while_let_on_iterator,
    clippy::type_complexity,
    clippy::collapsible_if,
    clippy::explicit_into_iter_loop,
    clippy::needless_borrow,
    clippy::explicit_auto_deref
)]
//! PT 下载台账 / Transmission 实时任务 / 限速 / 下载设置 / 连接设置（OpenAPI 第 2 组 + hidden）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{Request, State};
use axum::response::Response;
use colanas_core::auth::sign_token;
use colanas_core::error::ApiError;
use colanas_core::json_util::{js_number, js_string};
use colanas_http::body_json;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use rusqlite::params;
use serde_json::{Value, json};

use super::core::{
    self, DlRow, LIMIT_RULES_KEY, cached_rpc, clear_port_probe, dl_from_row, drop_pt_cache,
    num_or_zero, read_limit_rules, transmission_cfg, uid_of,
};
use super::daemon;
use super::mteam::num_val;
use super::shared;
use super::shared::CONNECTION_KEY;
use super::transmission;

const PT_RPC_TIMEOUT_MS: u64 = 4_000;
const PT_LIST_TIMEOUT_MS: u64 = 8_000;
const PT_RPC_TTL_MS: u64 = 3_000;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(windows)]
fn local_hms(ms: i64) -> String {
    #[repr(C)]
    struct St {
        y: u16,
        mo: u16,
        dow: u16,
        d: u16,
        h: u16,
        mi: u16,
        s: u16,
        ms: u16,
    }
    #[repr(C)]
    struct Tz {
        bias: i32,
        std_name: [u16; 32],
        std_date: St,
        std_bias: i32,
        dst_name: [u16; 32],
        dst_date: St,
        dst_bias: i32,
    }
    unsafe extern "system" {
        fn GetTimeZoneInformation(tz: *mut Tz) -> u32;
    }
    let zero = || St {
        y: 0,
        mo: 0,
        dow: 0,
        d: 0,
        h: 0,
        mi: 0,
        s: 0,
        ms: 0,
    };
    let mut tz = Tz {
        bias: 0,
        std_name: [0; 32],
        std_date: zero(),
        std_bias: 0,
        dst_name: [0; 32],
        dst_date: zero(),
        dst_bias: 0,
    };
    let mode = unsafe { GetTimeZoneInformation(&mut tz) };
    let extra = if mode == 2 { tz.dst_bias } else { 0 };
    // Windows bias：UTC = local + bias（分钟），取负得到本地偏移
    let offset_min = -(tz.bias + tz.std_bias + extra) as i64;
    let total = ms / 1000 + offset_min * 60;
    let day_sec = ((total % 86400) + 86400) % 86400;
    format!(
        "{:02}:{:02}:{:02}",
        day_sec / 3600,
        (day_sec % 3600) / 60,
        day_sec % 60
    )
}

#[cfg(not(windows))]
fn local_hms(ms: i64) -> String {
    let total = ms / 1000;
    let day_sec = ((total % 86400) + 86400) % 86400;
    format!(
        "{:02}:{:02}:{:02}",
        day_sec / 3600,
        (day_sec % 3600) / 60,
        day_sec % 60
    )
}

struct LastGood {
    at_ms: i64,
    session: Value,
    items: Vec<Value>,
}

fn last_good() -> &'static Mutex<HashMap<String, LastGood>> {
    static M: OnceLock<Mutex<HashMap<String, LastGood>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

// ---------------------------------------------------------------- 下载台账

pub async fn downloads_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = uid_of(&req);
    let items: Vec<Value> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select d.*, c.size_bytes as c_size_bytes, c.seeders as c_seeders,
                        c.resolution as c_resolution
                   from pt_downloads d
                   left join pt_candidates c
                     on c.site_id = d.site_id and c.torrent_id = d.torrent_id
                  where d.uid = ?1
                  order by d.created_at desc limit 200",
            )?;
            let mut rs = stmt.query_map(params![uid], |r| {
                let title: String = r.get::<_, Option<String>>("title")?.unwrap_or_default();
                let status: String = r.get::<_, Option<String>>("status")?.unwrap_or_default();
                let info_hash: Option<String> = r.get("info_hash")?;
                let torrent_name: Option<String> = r.get("torrent_name")?;
                let candidate_id: Option<String> = r
                    .get::<_, Option<rusqlite::types::Value>>("candidate_id")?
                    .map(|v| match v {
                        rusqlite::types::Value::Integer(i) => i.to_string(),
                        rusqlite::types::Value::Real(f) => {
                            if f.fract() == 0.0 {
                                format!("{}", f as i64)
                            } else {
                                f.to_string()
                            }
                        }
                        rusqlite::types::Value::Text(s) => s,
                        _ => String::new(),
                    });
                let media_id: Option<f64> = r.get::<_, Option<f64>>("media_id")?;
                let completed_at: Option<f64> = r.get::<_, Option<f64>>("completed_at")?;
                let created_at: f64 = r.get::<_, Option<f64>>("created_at")?.unwrap_or(0.0);
                let can_control = (status == "added" || status == "paused")
                    && info_hash.as_deref().map(|s| !s.is_empty()).unwrap_or(false);
                Ok(json!({
                    "id": r.get::<_, String>("id")?,
                    "title": title,
                    "torrentName": torrent_name.unwrap_or_else(|| title.clone()),
                    "status": status,
                    "message": r.get::<_, Option<String>>("message")?,
                    "infoHash": info_hash,
                    "siteId": r.get::<_, Option<String>>("site_id")?.unwrap_or_default(),
                    "torrentId": r.get::<_, Option<String>>("torrent_id")?.unwrap_or_default(),
                    "candidateId": candidate_id,
                    "rssEntryId": r.get::<_, Option<String>>("rss_entry_id")?,
                    "sizeBytes": r.get::<_, Option<f64>>("c_size_bytes")?,
                    "resolution": r.get::<_, Option<String>>("c_resolution")?,
                    "canControl": can_control,
                    "mediaId": media_id,
                    "mediaType": r.get::<_, Option<String>>("media_type")?,
                    "libraryId": r.get::<_, Option<String>>("library_id")?,
                    "savePath": r.get::<_, Option<String>>("save_path")?,
                    "completedAt": completed_at,
                    "createdAt": created_at,
                    "updatedAt": created_at,
                }))
            })?;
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

// ---------------------------------------------------------------- Transmission 实时任务

pub async fn torrents_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = uid_of(&req);
    let scopes = vec!["pt:read".to_string()];
    let web_ticket = sign_token(&uid, &scopes, &state.secret, Some(12 * 3600));
    let web_ready = !daemon::transmission_web_dir().is_empty();
    let web_path = "/transmission/web/";
    let configured = transmission_cfg(&state).is_some();
    let cfg = shared::resolve_transmission_now(&state).await;
    let Some(cfg) = cfg else {
        let message = if daemon::is_starting() {
            "内置下载器正在启动，请稍候…"
        } else {
            "没探测到下载器：装一个 transmission（默认 127.0.0.1:9091），或在「发现 → 设置」里填 RPC 地址。"
        };
        return json_ok(json!({
            "ok": false,
            "message": message,
            "webPath": web_path,
            "webTicket": web_ticket,
            "webReady": web_ready,
            "session": { "downRate": 0, "upRate": 0, "downLimitKB": 0, "upLimitKB": 0 },
            "items": [],
        }));
    };
    let list_key = format!("list:{}", cfg.url);
    let res = cached_rpc(&list_key, PT_RPC_TTL_MS, || {
        transmission::torrent_list(&cfg, Some(PT_LIST_TIMEOUT_MS))
    })
    .await;
    let mode = shared::downloader_mode();
    let mode_suffix = if mode == "embedded" {
        format!("（内置 transmission 下载器 {}）", cfg.url)
    } else if configured {
        String::new()
    } else {
        format!("（自动发现 {}）", cfg.url)
    };
    if !res.ok {
        let transient = {
            let m = res.message.to_lowercase();
            m.contains("abort") || m.contains("timeout") || m.contains("timed out")
        };
        if !configured && !transient {
            shared::reset_transmission_probe();
        }
        let last = last_good()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&cfg.url)
            .map(|l| (l.at_ms, l.session.clone(), l.items.clone()));
        let (message, session, items) = match last {
            Some((at_ms, session, items)) => (
                format!(
                    "下载器暂时无响应，显示的是 {} 的数据（{}）{}",
                    local_hms(at_ms),
                    res.message,
                    mode_suffix
                ),
                session,
                items,
            ),
            None => (
                format!("下载器暂时无响应：{}{}", res.message, mode_suffix),
                json!({ "downRate": 0, "upRate": 0, "downLimitKB": 0, "upLimitKB": 0 }),
                Vec::new(),
            ),
        };
        return json_ok(json!({
            "ok": false,
            "message": message,
            "webPath": web_path,
            "webTicket": web_ticket,
            "webReady": web_ready,
            "session": session,
            "items": items,
        }));
    }

    // 台账 → 标题 / 海报
    let uid_c = uid.clone();
    let ledger: Vec<(String, Option<String>, Option<String>)> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select d.info_hash, s.poster_path, s.media_title
                   from pt_downloads d
                   left join pt_subscriptions s on s.id = d.subscription_id
                  where d.uid = ?1 and coalesce(d.info_hash, '') <> ''",
            )?;
            let mut rs = stmt.query_map(params![uid_c], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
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
    let mut by_hash: HashMap<String, (Option<String>, String)> = HashMap::new();
    for (h, poster, title) in ledger {
        if h.is_empty() || by_hash.contains_key(&h) {
            continue;
        }
        by_hash.insert(h, (poster, title.unwrap_or_default()));
    }
    let limits_key = format!("limits:{}", cfg.url);
    let limits = cached_rpc(&limits_key, PT_RPC_TTL_MS, || {
        transmission::session_limits(&cfg, Some(PT_RPC_TIMEOUT_MS))
    })
    .await;
    let down_rate: f64 = res.items.iter().map(|t| t.rate_download).sum();
    let up_rate: f64 = res.items.iter().map(|t| t.rate_upload).sum();
    let session = json!({
        "downRate": num_val(down_rate),
        "upRate": num_val(up_rate),
        "downLimitKB": num_val(limits.limits.down_limit_kb),
        "upLimitKB": num_val(limits.limits.up_limit_kb),
    });
    let items: Vec<Value> = res
        .items
        .iter()
        .map(|t| {
            let extra = by_hash.get(&t.hash_string);
            json!({
                "hash": t.hash_string,
                "name": t.name,
                "status": num_val(t.status),
                "percent": num_val(t.percent_done),
                "rateDownload": num_val(t.rate_download),
                "rateUpload": num_val(t.rate_upload),
                "sizeBytes": num_val(t.total_size),
                "downloadedBytes": num_val(t.downloaded_ever),
                "uploadedBytes": num_val(t.uploaded_ever),
                "uploadRatio": num_val(t.upload_ratio),
                "eta": num_val(t.eta),
                "addedAt": num_val(t.added_date),
                "error": t.error_string,
                "downloadDir": t.download_dir,
                "title": extra.map(|e| e.1.clone()).unwrap_or_default(),
                "posterPath": extra.and_then(|e| e.0.clone()),
            })
        })
        .collect();
    last_good()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            cfg.url.clone(),
            LastGood {
                at_ms: now_ms(),
                session: session.clone(),
                items: items.clone(),
            },
        );
    json_ok(json!({
        "ok": true,
        "message": format!("{}{}", res.message, mode_suffix),
        "webPath": web_path,
        "webTicket": web_ticket,
        "webReady": web_ready,
        "session": session,
        "items": items,
    }))
}

pub async fn torrents_peers(State(state): State<Arc<KernelState>>) -> Response {
    let Some(cfg) = shared::resolve_transmission_now(&state).await else {
        return json_ok(json!({ "ok": false, "items": [] }));
    };
    let key = format!("peers:{}", cfg.url);
    let res = cached_rpc(&key, PT_RPC_TTL_MS, || {
        transmission::torrent_peers(&cfg, Some(PT_RPC_TIMEOUT_MS))
    })
    .await;
    let items: Vec<Value> = res
        .items
        .iter()
        .map(|p| {
            json!({
                "hash": p.hash_string,
                "connected": num_val(p.connected),
                "sendingToUs": num_val(p.sending_to_us),
                "gettingFromUs": num_val(p.getting_from_us),
                "webseeds": num_val(p.webseeds),
                "seeders": num_val(p.seeders),
                "leechers": num_val(p.leechers),
                "maxPeers": num_val(p.max_peers),
            })
        })
        .collect();
    json_ok(json!({ "ok": res.ok, "items": items }))
}

pub async fn torrents_net(State(state): State<Arc<KernelState>>) -> Response {
    let port = daemon::peer_port();
    let Some(cfg) = shared::resolve_transmission_now(&state).await else {
        return json_ok(json!({
            "ok": false,
            "peerPort": port,
            "portMap": false,
            "portKnown": false,
            "portOpen": false,
            "upTotal": 0,
            "downTotal": 0,
        }));
    };
    let totals_key = format!("totals:{}", cfg.url);
    let totals = cached_rpc(&totals_key, 10_000, || {
        transmission::session_totals(&cfg, Some(PT_RPC_TIMEOUT_MS))
    })
    .await;
    let limits_key = format!("limits:{}", cfg.url);
    let limits = cached_rpc(&limits_key, PT_RPC_TTL_MS, || {
        transmission::session_limits(&cfg, Some(PT_RPC_TIMEOUT_MS))
    })
    .await;
    let (known, open) = core::port_state(&cfg);
    let active_port: Value = if limits.limits.peer_port > 0.0 {
        num_val(limits.limits.peer_port)
    } else {
        json!(port)
    };
    json_ok(json!({
        "ok": totals.ok,
        "peerPort": active_port,
        "portMap": limits.limits.port_map,
        "portKnown": known,
        "portOpen": open,
        "upTotal": num_val(totals.totals.up_total),
        "downTotal": num_val(totals.totals.down_total),
    }))
}

pub async fn connection_get(State(state): State<Arc<KernelState>>) -> Response {
    let conn = shared::read_connection_settings(&state);
    let port = daemon::peer_port();
    let Some(cfg) = shared::resolve_transmission(&state).await else {
        return json_ok(json!({
            "ok": false,
            "peerPort": conn.peer_port,
            "upnp": conn.upnp,
            "activePort": port,
            "portKnown": false,
            "portOpen": false,
        }));
    };
    let limits_key = format!("limits:{}", cfg.url);
    let limits = cached_rpc(&limits_key, PT_RPC_TTL_MS, || {
        transmission::session_limits(&cfg, Some(PT_RPC_TIMEOUT_MS))
    })
    .await;
    let (known, open) = core::port_state(&cfg);
    let active_port: Value = if limits.limits.peer_port > 0.0 {
        num_val(limits.limits.peer_port)
    } else {
        json!(port)
    };
    json_ok(json!({
        "ok": true,
        "peerPort": conn.peer_port,
        "upnp": conn.upnp,
        "activePort": active_port,
        "portKnown": known,
        "portOpen": open,
    }))
}

pub async fn connection_set(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let mut next = shared::read_connection_settings(&state);
    if let Some(v) = body.get("peerPort").filter(|v| !v.is_null()) {
        let p = js_number(Some(v)).round();
        if !p.is_finite() || p < 1024.0 || p > 65535.0 {
            return error_response(&ApiError::bad_request("peer port must be 1024-65535"), &rid);
        }
        next.peer_port = p as u16;
    }
    if let Some(Value::Bool(b)) = body.get("upnp") {
        next.upnp = *b;
    }
    let payload = json!({ "peerPort": next.peer_port, "upnp": next.upnp });
    if let Err(e) = state.config.set(CONNECTION_KEY, payload).await {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    if let Some(cfg) = shared::resolve_transmission(&state).await {
        let res = transmission::set_session_connection(
            &cfg,
            next.peer_port as i64,
            next.upnp,
            Some(PT_RPC_TIMEOUT_MS),
        )
        .await;
        if !res.ok {
            return error_response(
                &ApiError::bad_request(format!("apply failed: {}", res.message)),
                &rid,
            );
        }
        drop_pt_cache(&format!("limits:{}", cfg.url));
        clear_port_probe(&cfg.url);
    }
    json_ok(json!({ "ok": true, "peerPort": next.peer_port, "upnp": next.upnp }))
}

// ---------------------------------------------------------------- 台账动作

async fn load_dl(state: &Arc<KernelState>, id: &str, uid: &str) -> Option<DlRow> {
    let id_c = id.to_string();
    let uid_c = uid.to_string();
    state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare("select * from pt_downloads where id = ?1 and uid = ?2")?;
            let mut rs = stmt.query_map(params![id_c, uid_c], dl_from_row)?;
            match rs.next() {
                Some(r) => Ok(Some(r?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten()
}

pub async fn downloads_action(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = uid_of(&req);
    let body = body_json(&req);
    let id = js_string(body.get("id"));
    let action = js_string(body.get("action"));
    let Some(row) = load_dl(&state, &id, &uid).await else {
        return error_response(&ApiError::not_found("download not found"), &rid);
    };
    let Some(cfg) = shared::resolve_transmission(&state).await else {
        return error_response(&ApiError::bad_request("transmission not configured"), &rid);
    };
    if action == "retry" {
        let url = row.download_url.clone().unwrap_or_default();
        if url.is_empty() {
            return error_response(
                &ApiError::bad_request("download url missing for this task"),
                &rid,
            );
        }
        let dl = shared::read_download_settings(&state);
        let dir = shared::library_root_dir(&state, &dl.movie_library_id).await;
        let added = core::submit_torrent(
            &state,
            &cfg,
            row.site_id.as_deref().unwrap_or(""),
            row.torrent_id.as_deref().unwrap_or(""),
            &url,
            core::SubmitOpts {
                download_dir: if dir.is_empty() { None } else { Some(dir) },
                paused: false,
            },
        )
        .await;
        let next_status = if added.ok { "added" } else { "failed" };
        let row_id = row.id.clone();
        let msg = added.message.clone();
        let hash = added.hash.clone();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update pt_downloads set status = ?1, message = ?2, info_hash = coalesce(?3, info_hash) where id = ?4",
                    params![next_status, msg, hash, row_id],
                )?;
                Ok(())
            })
            .await;
        if !added.ok {
            return error_response(&ApiError::bad_request(added.message), &rid);
        }
        return json_ok(json!({ "ok": true }));
    }
    let hash = row.info_hash.clone().unwrap_or_default();
    if hash.is_empty() {
        return error_response(
            &ApiError::bad_request("torrent hash missing for this download"),
            &rid,
        );
    }
    let tx_action = if action == "pause" {
        "stop"
    } else if action == "resume" {
        "start"
    } else {
        "remove"
    };
    if tx_action == "remove" {
        let list = transmission::torrent_list(&cfg, Some(PT_RPC_TIMEOUT_MS)).await;
        let alive = list.ok
            && list
                .items
                .iter()
                .any(|t| t.hash_string.to_lowercase() == hash.to_lowercase());
        if !alive {
            let row_id = row.id.clone();
            let _ = state
                .db
                .write(move |tx| {
                    tx.execute(
                        "update pt_downloads set status = 'removed', message = ?1 where id = ?2",
                        params!["下载器里已没有这颗种子，已移除记录", row_id],
                    )?;
                    Ok(())
                })
                .await;
            return json_ok(json!({ "ok": true }));
        }
    }
    let res = transmission::torrent_action(&cfg, tx_action, &[hash], None, false).await;
    if !res.ok {
        return error_response(&ApiError::bad_request(res.message), &rid);
    }
    let next_status = if action == "pause" {
        "paused"
    } else if action == "resume" {
        "added"
    } else {
        "removed"
    };
    let row_id = row.id.clone();
    let msg = res.message.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "update pt_downloads set status = ?1, message = ?2 where id = ?3",
                params![next_status, msg, row_id],
            )?;
            Ok(())
        })
        .await;
    json_ok(json!({ "ok": true }))
}

pub async fn torrents_action(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = uid_of(&req);
    let body = body_json(&req);
    let raw_hashes = body
        .get("hashes")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let hashes: Vec<String> = raw_hashes
        .iter()
        .map(|v| js_string(Some(v)).trim().to_string())
        .filter(|s| !s.is_empty())
        .take(200)
        .collect();
    if hashes.is_empty() {
        return error_response(&ApiError::bad_request("hashes required"), &rid);
    }
    let Some(cfg) = shared::resolve_transmission(&state).await else {
        return error_response(&ApiError::bad_request("transmission not configured"), &rid);
    };
    let action_raw = js_string(body.get("action"));
    let tx_action = match action_raw.as_str() {
        "pause" => "stop",
        "resume" => "start",
        "verify" => "verify",
        _ => "remove",
    };
    let list = transmission::torrent_list(&cfg, Some(PT_RPC_TIMEOUT_MS)).await;
    let id_by_hash: HashMap<String, f64> = list
        .items
        .iter()
        .map(|t| (t.hash_string.clone(), t.id))
        .collect();
    let ids: Vec<String> = hashes
        .iter()
        .filter_map(|h| id_by_hash.get(h).copied())
        .filter(|id| *id > 0.0)
        .map(|id| {
            if id.fract() == 0.0 {
                format!("{}", id as i64)
            } else {
                format!("{id}")
            }
        })
        .collect();
    if ids.is_empty() {
        return error_response(&ApiError::bad_request("torrents not found"), &rid);
    }
    let delete_local = body.get("deleteLocalData") == Some(&Value::Bool(true));
    let res = transmission::torrent_action(&cfg, tx_action, &ids, None, delete_local).await;
    if !res.ok {
        return error_response(&ApiError::bad_request(res.message), &rid);
    }
    let next_status = match action_raw.as_str() {
        "pause" => "paused",
        "resume" => "added",
        "verify" => "added",
        _ => "removed",
    };
    let msg = res.message.clone();
    let hashes_c = hashes.clone();
    let succeeded = ids.len();
    let uid_c = uid.clone();
    let _ = state
        .db
        .write(move |tx| {
            let placeholders = vec!["?"; hashes_c.len()].join(", ");
            let sql = format!(
                "update pt_downloads set status = ?1, message = ?2 where uid = ?3 and info_hash in ({placeholders})"
            );
            let mut vals: Vec<rusqlite::types::Value> = vec![
                rusqlite::types::Value::Text(next_status.to_string()),
                rusqlite::types::Value::Text(msg.clone()),
                rusqlite::types::Value::Text(uid_c.clone()),
            ];
            for h in &hashes_c {
                vals.push(rusqlite::types::Value::Text(h.clone()));
            }
            tx.execute(&sql, rusqlite::params_from_iter(vals.iter()))?;
            Ok(())
        })
        .await;
    json_ok(json!({
        "ok": true,
        "succeeded": succeeded,
        "failed": 0,
        "message": res.message,
    }))
}

// ---------------------------------------------------------------- 限速

pub async fn limit_rules_get(State(state): State<Arc<KernelState>>) -> Response {
    let items = read_limit_rules(&state);
    json_ok(json!({ "items": serde_json::to_value(&items).unwrap_or(Value::Null) }))
}

pub async fn limit_rules_set(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let rules = core::normalize_limit_rules(body.get("items"));
    let val = serde_json::to_value(&rules).unwrap_or_else(|_| json!([]));
    if let Err(e) = state.config.set(LIMIT_RULES_KEY, val).await {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    json_ok(json!({ "items": serde_json::to_value(&rules).unwrap_or(Value::Null) }))
}

pub async fn speed_limit(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let Some(cfg) = shared::resolve_transmission(&state).await else {
        return error_response(&ApiError::bad_request("transmission not configured"), &rid);
    };
    let down_mb = num_or_zero(body.get("downMB")).max(0.0);
    let up_mb = num_or_zero(body.get("upMB")).max(0.0);
    let down_kb = (down_mb * 1024.0).round() as i64;
    let up_kb = (up_mb * 1024.0).round() as i64;
    let res = transmission::set_session_limits(&cfg, down_kb as f64, up_kb as f64, None).await;
    if !res.ok {
        return error_response(&ApiError::bad_request(res.message), &rid);
    }
    drop_pt_cache(&format!("limits:{}", cfg.url));
    json_ok(json!({
        "ok": true,
        "message": "ok",
        "downLimitKB": down_kb,
        "upLimitKB": up_kb,
    }))
}

// ---------------------------------------------------------------- 下载设置

pub async fn download_settings_get(State(state): State<Arc<KernelState>>) -> Response {
    let settings = shared::read_download_settings(&state);
    let movie_dir = shared::library_root_dir(&state, &settings.movie_library_id).await;
    let tv_dir = shared::library_root_dir(&state, &settings.tv_library_id).await;
    json_ok(json!({
        "settings": serde_json::to_value(&settings).unwrap_or(Value::Null),
        "movieDir": movie_dir,
        "tvDir": tv_dir,
    }))
}

pub async fn download_settings_set(
    State(state): State<Arc<KernelState>>,
    req: Request,
) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let current = shared::read_download_settings(&state);
    let mut merged = serde_json::to_value(&current).unwrap_or_else(|_| json!({}));
    if let (Some(dst), Some(src)) = (merged.as_object_mut(), body.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    let next = shared::normalize_download(Some(&merged));
    for (label, id) in [
        ("movieLibraryId", next.movie_library_id.clone()),
        ("tvLibraryId", next.tv_library_id.clone()),
    ] {
        if id.is_empty() {
            continue;
        }
        let id_c = id.clone();
        let exists: bool = state
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare("select 1 from video_libraries where id = ?1")?;
                let mut rs = stmt.query(params![id_c])?;
                Ok(rs.next()?.is_some())
            })
            .await
            .unwrap_or(false);
        if !exists {
            return error_response(&ApiError::bad_request(format!("{label} not found")), &rid);
        }
    }
    let movie_dir = shared::library_root_dir(&state, &next.movie_library_id).await;
    let tv_dir = shared::library_root_dir(&state, &next.tv_library_id).await;
    if !next.movie_library_id.is_empty() && movie_dir.is_empty() {
        return error_response(
            &ApiError::bad_request("movie library path escapes files root"),
            &rid,
        );
    }
    if !next.tv_library_id.is_empty() && tv_dir.is_empty() {
        return error_response(
            &ApiError::bad_request("tv library path escapes files root"),
            &rid,
        );
    }
    let val = serde_json::to_value(&next).unwrap_or_else(|_| json!({}));
    if let Err(e) = state.config.set(shared::DOWNLOAD_KEY, val).await {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    json_ok(json!({
        "settings": serde_json::to_value(&next).unwrap_or(Value::Null),
        "movieDir": movie_dir,
        "tvDir": tv_dir,
    }))
}

// ---------------------------------------------------------------- 设置与探活

pub async fn pt_settings_set(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let url = core::truthy_str(body.get("url")).trim().to_string();
    let username: Value = body
        .get("username")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or(Value::Null);
    let password: Value = body
        .get("password")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or(Value::Null);
    let val = json!({ "url": url, "username": username, "password": password });
    if let Err(e) = state.config.set("pt.transmission", val).await {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    json_ok(json!({ "ok": true }))
}

pub async fn transmission_test(State(state): State<Arc<KernelState>>) -> Response {
    let Some(cfg) = shared::resolve_transmission(&state).await else {
        return json_ok(json!({ "ok": false, "message": "transmission url not configured" }));
    };
    let st = transmission::transmission_status(&cfg, None).await;
    let mut out = json!({ "ok": st.ok, "message": st.message });
    if st.ok
        && let Some(obj) = out.as_object_mut()
    {
        obj.insert("version".into(), Value::String(st.version));
    }
    json_ok(out)
}

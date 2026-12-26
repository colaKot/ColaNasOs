//! SMB 片源可达性探测：
//! `POST /api/v1/video/sources/probe`（迁移自 `routes/library.ts` 对应片段与
//! `smb.ts` 的 parseUnc/probeSmb 子集：只探 445 端口，800ms 超时，15s 进程内缓存）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::post;
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::js_string;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use serde_json::json;

use crate::video::library_crud::build_unc;
use crate::video::sources::{
    LibraryRow, SourceRow, load_library, normalize_conn_type, source_by_id, sources_of, unc_path_of,
};
use crate::video::util::now_secs;

pub(crate) const ONLINE_YES: i64 = 1;
pub(crate) const ONLINE_NO: i64 = 2;
const PROBE_PORT: u16 = 445;
const PROBE_TIMEOUT: Duration = Duration::from_millis(800);
const PROBE_CACHE_MS: u64 = 15_000;

fn bad_request(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::BadRequest, msg), rid)
}

fn not_found(rid: &str, msg: &str) -> Response {
    error_response(&ApiError::code(ErrorCode::NotFound, msg), rid)
}

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

fn normalize_probe_host(host: &str) -> String {
    host.trim()
        .trim_start_matches('\\')
        .trim_end_matches('\\')
        .to_string()
}

/// `smb.ts#parseUnc` 取 host 子集；非法 UNC 返回 None（TS 侧抛错 500）。
pub(crate) fn parse_unc_host(unc: &str) -> Option<String> {
    let t = unc.trim();
    if !t.starts_with("\\\\") {
        return None;
    }
    let rest = t.trim_start_matches('\\');
    let (host, after) = rest.split_once('\\')?;
    let after = after.trim_start_matches('\\');
    let share = after.split('\\').next().unwrap_or("");
    if host.is_empty() || share.is_empty() {
        None
    } else {
        Some(host.to_string())
    }
}

fn unc_of_lib(lib: &LibraryRow) -> Option<String> {
    if normalize_conn_type(lib.conn_type.as_deref()) != "smb" {
        return None;
    }
    if let Some(u) = lib.unc_path.as_deref()
        && !u.is_empty()
    {
        return Some(u.to_string());
    }
    build_unc(
        lib.host.as_deref().unwrap_or(""),
        lib.share.as_deref().unwrap_or(""),
        lib.sub_path.as_deref().unwrap_or(""),
    )
    .ok()
}

type ProbeCache = Mutex<HashMap<String, (Instant, i64)>>;
static PROBE_CACHE: OnceLock<ProbeCache> = OnceLock::new();

pub(crate) async fn probe_smb_with(host: &str, timeout: Duration, cache_ms: u64) -> i64 {
    let h = normalize_probe_host(host);
    if h.is_empty() {
        return ONLINE_NO;
    }
    let cache = PROBE_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    {
        let g = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, state)) = g.get(&h)
            && cache_ms > 0
            && at.elapsed().as_millis() <= cache_ms as u128
        {
            return *state;
        }
    }
    let ok = matches!(
        tokio::time::timeout(
            timeout,
            tokio::net::TcpStream::connect((h.as_str(), PROBE_PORT)),
        )
        .await,
        Ok(Ok(_))
    );
    let state = if ok { ONLINE_YES } else { ONLINE_NO };
    let mut g = cache.lock().unwrap_or_else(|e| e.into_inner());
    g.insert(h, (Instant::now(), state));
    state
}

async fn probe_smb(host: &str) -> i64 {
    probe_smb_with(host, PROBE_TIMEOUT, PROBE_CACHE_MS).await
}

async fn source_probe(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let source_id = js_string(body.get("sourceId"));
    let body_id = js_string(body.get("id"));
    let mut host = js_string(body.get("host")).trim().to_string();
    let mut lib: Option<LibraryRow> = None;
    let mut src: Option<SourceRow> = None;

    if !source_id.is_empty() {
        let src_res = state
            .db
            .read({
                let sid = source_id.clone();
                move |conn| Ok(source_by_id(conn, &sid)?)
            })
            .await;
        match src_res {
            Ok(Some(s)) => {
                let lid = s.library_id.clone();
                src = Some(s);
                let lib_res = state
                    .db
                    .read({
                        let lid = lid.clone();
                        move |conn| Ok(load_library(conn, &lid)?)
                    })
                    .await;
                lib = match lib_res {
                    Ok(v) => v,
                    Err(e) => return internal(&rid, e),
                };
            }
            Ok(None) => return bad_request(&rid, "source not found"),
            Err(e) => return internal(&rid, e),
        }
        let unc = match src.as_ref().and_then(unc_path_of) {
            Some(u) => u,
            None => return bad_request(&rid, "not an smb source"),
        };
        host = match parse_unc_host(&unc) {
            Some(h) => h,
            None => return internal(&rid, "invalid unc"),
        };
    } else if !body_id.is_empty() {
        let lib_res = state
            .db
            .read({
                let lid = body_id.clone();
                move |conn| Ok(load_library(conn, &lid)?)
            })
            .await;
        let loaded = match lib_res {
            Ok(Some(l)) => l,
            Ok(None) => return not_found(&rid, "library not found"),
            Err(e) => return internal(&rid, e),
        };
        let all_res = state
            .db
            .read({
                let lid = loaded.id.clone();
                move |conn| Ok(sources_of(conn, &lid)?)
            })
            .await;
        let all = match all_res {
            Ok(v) => v,
            Err(e) => return internal(&rid, e),
        };
        let picked = all.into_iter().find(|s| unc_path_of(s).is_some());
        let unc = match &picked {
            Some(s) => unc_path_of(s),
            None => unc_of_lib(&loaded),
        };
        let unc = match unc {
            Some(u) => u,
            None => return bad_request(&rid, "not an smb source"),
        };
        host = match parse_unc_host(&unc) {
            Some(h) => h,
            None => return internal(&rid, "invalid unc"),
        };
        src = picked;
        lib = Some(loaded);
    }
    if host.is_empty() {
        return bad_request(&rid, "id or host required");
    }

    let online_state = probe_smb(&host).await;
    let checked_at = now_secs();
    let src_id = src.as_ref().map(|s| s.id.clone());
    let lib_id = lib.as_ref().map(|l| l.id.clone());
    let src_update = src_id.clone();
    let lib_update = lib_id.clone();
    let update_res = state
        .db
        .write(move |tx| {
            if let Some(sid) = &src_update {
                tx.execute(
                    "update video_library_sources set online_state = ?1, online_checked_at = ?2 \
                     where id = ?3",
                    rusqlite::params![online_state, checked_at, sid],
                )?;
            }
            if let Some(lid) = &lib_update {
                tx.execute(
                    "update video_libraries set online_state = ?1, online_checked_at = ?2 \
                     where id = ?3",
                    rusqlite::params![online_state, checked_at, lid],
                )?;
            }
            Ok(())
        })
        .await;
    if let Err(e) = update_res {
        return internal(&rid, e);
    }
    if online_state == ONLINE_YES
        && let Some(lid) = &lib_id
    {
        let _ = state
            .queue
            .enqueue_if_idle("video.scan", &json!({ "libraryId": lid }), None, Some(1))
            .await;
    }
    json_ok(json!({
        "id": lib.as_ref().map(|l| l.id.clone()),
        "sourceId": src.as_ref().map(|s| s.id.clone()),
        "host": host,
        "onlineState": online_state,
        "checkedAt": checked_at,
    }))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new().route("/api/v1/video/sources/probe", post(source_probe))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unc_parsing_and_host_norm() {
        assert_eq!(
            parse_unc_host("\\\\nas\\media\\movies"),
            Some("nas".to_string())
        );
        assert_eq!(
            parse_unc_host("\\\\127.0.0.1\\share"),
            Some("127.0.0.1".to_string())
        );
        assert_eq!(parse_unc_host("not-unc"), None);
        assert_eq!(normalize_probe_host("  \\\\nas\\\\  "), "nas");
    }
}

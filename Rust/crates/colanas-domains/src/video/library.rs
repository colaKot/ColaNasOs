//! 影视库列表与库级开关：`GET /api/v1/video/libraries`、`POST /api/v1/video/libraries/flags`
//! （迁移自 `src/modules/video/routes/library.ts` 的列表与 flags 部分）。

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::{get, post};
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::{js_number, js_string};
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use rusqlite::params;
use rusqlite::types::Value as SqlValue;
use serde_json::{Value as Json, Value, json};

use crate::files::visibility::{path_visible, visibility_of};
use crate::video::image_scope::lib_type_of_fields;
use crate::video::payload_of;
use crate::video::sources::{SourceRow, sources_of, sources_of_many};
use crate::video::util::{opt_i64, opt_str};

#[derive(Clone)]
pub(crate) struct LibFull {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) root_path: String,
    pub(crate) items: i64,
    pub(crate) created_at: i64,
    pub(crate) last_scan_at: Option<i64>,
    pub(crate) lib_type: Option<String>,
    pub(crate) jp_movie: Option<i64>,
    pub(crate) conn_type: Option<String>,
    pub(crate) host: Option<String>,
    pub(crate) share: Option<String>,
    pub(crate) sub_path: Option<String>,
    pub(crate) unc_path: Option<String>,
    pub(crate) smb_user: Option<String>,
    pub(crate) smb_password_enc: Option<String>,
    pub(crate) online_state: Option<i64>,
    pub(crate) online_checked_at: Option<i64>,
    pub(crate) show_in_home: Option<i64>,
    pub(crate) sort_order: Option<i64>,
    pub(crate) audio_normalize: Option<i64>,
    pub(crate) scrape_enabled: Option<i64>,
    pub(crate) auto_scrape: Option<i64>,
    pub(crate) auto_subtitle: Option<i64>,
}

impl LibFull {
    pub(crate) fn from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(LibFull {
            id: opt_str(r, "id")?.unwrap_or_default(),
            name: opt_str(r, "name")?.unwrap_or_default(),
            root_path: opt_str(r, "root_path")?.unwrap_or_default(),
            items: opt_i64(r, "items")?.unwrap_or(0),
            created_at: opt_i64(r, "created_at")?.unwrap_or(0),
            last_scan_at: opt_i64(r, "last_scan_at")?,
            lib_type: opt_str(r, "lib_type")?,
            jp_movie: opt_i64(r, "jp_movie")?,
            conn_type: opt_str(r, "conn_type")?,
            host: opt_str(r, "host")?,
            share: opt_str(r, "share")?,
            sub_path: opt_str(r, "sub_path")?,
            unc_path: opt_str(r, "unc_path")?,
            smb_user: opt_str(r, "smb_user")?,
            smb_password_enc: opt_str(r, "smb_password_enc")?,
            online_state: opt_i64(r, "online_state")?,
            online_checked_at: opt_i64(r, "online_checked_at")?,
            show_in_home: opt_i64(r, "show_in_home")?,
            sort_order: opt_i64(r, "sort_order")?,
            audio_normalize: opt_i64(r, "audio_normalize")?,
            scrape_enabled: opt_i64(r, "scrape_enabled")?,
            auto_scrape: opt_i64(r, "auto_scrape")?,
            auto_subtitle: opt_i64(r, "auto_subtitle")?,
        })
    }
}

fn source_item_of(r: &SourceRow) -> Json {
    let conn_smb = r.conn_type == "smb";
    let checked = r.online_checked_at.filter(|v| *v != 0);
    json!({
        "id": r.id,
        "connType": if conn_smb { "smb" } else { "local" },
        "path": r.root_path,
        "host": r.host,
        "share": r.share,
        "subPath": r.sub_path,
        "username": r.smb_user,
        "onlineState": r.online_state.unwrap_or(0),
        "onlineCheckedAt": checked,
        "items": r.items.unwrap_or(0),
        "lastScanAt": r.last_scan_at,
    })
}

fn nz(v: Option<i64>, default: i64) -> i64 {
    let n = v.unwrap_or(default);
    if n != 0 { n } else { 0 }
}

pub(crate) fn library_item_of(row: &LibFull, sources: &[SourceRow]) -> Json {
    let conn_smb = row.conn_type.as_deref() == Some("smb");
    let checked = row.online_checked_at.filter(|v| *v != 0);
    json!({
        "id": row.id,
        "name": row.name,
        "path": row.root_path,
        "items": row.items,
        "createdAt": row.created_at,
        "lastScanAt": row.last_scan_at,
        "libType": lib_type_of_fields(row.jp_movie, row.lib_type.as_deref()),
        "connType": if conn_smb { "smb" } else { "local" },
        "onlineState": row.online_state.unwrap_or(0),
        "onlineCheckedAt": checked,
        "showInHome": nz(row.show_in_home, 1),
        "sortOrder": nz(row.sort_order, 0),
        "audioNormalize": nz(row.audio_normalize, 0),
        "scrapeEnabled": nz(row.scrape_enabled, 1),
        "autoScrape": nz(row.auto_scrape, 0),
        "autoSubtitle": nz(row.auto_subtitle, 0),
        "sources": sources.iter().map(source_item_of).collect::<Vec<_>>(),
    })
}

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

async fn libraries_get(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let payload = payload_of(&req);
    let vis = visibility_of(&state.config, &payload);
    let data = state
        .db
        .read(move |conn| {
            let libs: Vec<LibFull> = {
                let mut stmt = conn.prepare(
                    "select * from video_libraries
                      order by coalesce(sort_order, 0) asc, created_at asc, name asc
                      limit 500",
                )?;
                let mut rows = stmt.query([])?;
                let mut out = Vec::new();
                while let Some(r) = rows.next()? {
                    out.push(LibFull::from_row(r)?);
                }
                out
            };
            let ids: Vec<String> = libs.iter().map(|l| l.id.clone()).collect();
            let by_lib = sources_of_many(conn, &ids)?;
            let mut counts: HashMap<String, (i64, i64)> = HashMap::new();
            {
                let mut stmt = conn.prepare(
                    "select library_id,
                            sum(case when sub_fetch_state = 0 then 1 else 0 end) as pending,
                            sum(case when sub_fetch_state in (3, 4, 5) then 1 else 0 end) as retry
                       from video_items
                      where media_type = 'video'
                      group by library_id",
                )?;
                let mut rows = stmt.query([])?;
                while let Some(r) = rows.next()? {
                    let lib_id = opt_str(r, "library_id")?.unwrap_or_default();
                    counts.insert(
                        lib_id,
                        (
                            opt_i64(r, "pending")?.unwrap_or(0),
                            opt_i64(r, "retry")?.unwrap_or(0),
                        ),
                    );
                }
            }
            Ok((libs, by_lib, counts))
        })
        .await;
    let (libs, by_lib, counts) = match data {
        Ok(v) => v,
        Err(e) => return internal(&rid, e),
    };
    let mut items: Vec<Json> = Vec::new();
    for row in &libs {
        let sources = by_lib.get(&row.id).cloned().unwrap_or_default();
        let visible = if vis.unrestricted {
            true
        } else if !sources.is_empty() {
            sources.iter().any(|s| path_visible(&vis, &s.root_path))
        } else {
            path_visible(&vis, &row.root_path)
        };
        if !visible {
            continue;
        }
        let filtered: Vec<SourceRow> = if vis.unrestricted {
            sources
        } else {
            sources
                .into_iter()
                .filter(|s| path_visible(&vis, &s.root_path))
                .collect()
        };
        let c = counts.get(&row.id).copied().unwrap_or((0, 0));
        let mut item = library_item_of(row, &filtered);
        if let Some(obj) = item.as_object_mut() {
            obj.insert("subPending".to_string(), json!(c.0));
            obj.insert("subRetry".to_string(), json!(c.1));
        }
        items.push(item);
    }
    json_ok(json!({ "items": items }))
}

async fn libraries_flags(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = js_string(body.get("id"));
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
        Ok(false) => {
            return error_response(
                &ApiError::code(ErrorCode::NotFound, "library not found"),
                &rid,
            );
        }
        Err(e) => return internal(&rid, e),
    }

    let mut sets: Vec<(&'static str, SqlValue)> = Vec::new();
    let flag = |b: bool| SqlValue::Integer(if b { 1 } else { 0 });
    if let Some(Value::Bool(b)) = body.get("showInHome") {
        sets.push(("show_in_home", flag(*b)));
    }
    if let Some(Value::Bool(b)) = body.get("audioNormalize") {
        sets.push(("audio_normalize", flag(*b)));
    }
    if let Some(Value::Bool(b)) = body.get("scrapeEnabled") {
        sets.push(("scrape_enabled", flag(*b)));
    }
    if let Some(Value::Bool(b)) = body.get("autoScrape") {
        sets.push(("auto_scrape", flag(*b)));
    }
    if let Some(Value::Bool(b)) = body.get("autoSubtitle") {
        sets.push(("auto_subtitle", flag(*b)));
    }
    if body.get("sortOrder").is_some() {
        let n = js_number(body.get("sortOrder"));
        let n = if n.is_finite() && n != 0.0 { n } else { 0.0 };
        let order = n.clamp(0.0, 99999.0).trunc() as i64;
        sets.push(("sort_order", SqlValue::Integer(order)));
    }
    let auto_sub_on = matches!(body.get("autoSubtitle"), Some(Value::Bool(true)));

    let id_owned = id.clone();
    let updated = state
        .db
        .write(move |tx| {
            for (col, val) in &sets {
                tx.execute(
                    &format!("update video_libraries set {col} = ?1 where id = ?2"),
                    params![val, &id_owned],
                )?;
            }
            let row: LibFull = {
                let mut stmt = tx.prepare("select * from video_libraries where id = ?1")?;
                let mut rows = stmt.query([&id_owned])?;
                match rows.next()? {
                    Some(r) => LibFull::from_row(r)?,
                    None => return Ok(None),
                }
            };
            let sources = sources_of(tx, &id_owned)?;
            Ok(Some((row, sources)))
        })
        .await;
    let updated = match updated {
        Ok(Some(v)) => v,
        Ok(None) => {
            return error_response(
                &ApiError::code(ErrorCode::NotFound, "library not found"),
                &rid,
            );
        }
        Err(e) => return internal(&rid, e),
    };

    if auto_sub_on {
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
    state.lib_watch.kick("video");
    json_ok(library_item_of(&updated.0, &updated.1))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new()
        .route("/api/v1/video/libraries", get(libraries_get))
        .route("/api/v1/video/libraries/flags", post(libraries_flags))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nz_matches_js_truthy_number() {
        assert_eq!(nz(None, 1), 1);
        assert_eq!(nz(Some(0), 1), 0);
        assert_eq!(nz(Some(5), 1), 5);
        assert_eq!(nz(Some(-2), 0), -2);
    }
}

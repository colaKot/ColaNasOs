//! offline-download 11 条路由（对齐 `src/modules/offline-download/index.ts`）。

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use colanas_core::error::ApiError;
use colanas_core::json_util::{js_number, js_string};
use colanas_http::body_json;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok, json_response};
use colanas_http::state::KernelState;
use colanas_media::MediaBridge;
use colanas_media::play_quality::PLAY_QUALITY;
use rusqlite::params;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};
use tokio_util::io::ReaderStream;

use super::artifacts::{
    ArtifactSpec, artifact_abs_of, artifact_by_cache_key, artifact_by_id, artifact_dir_of,
    artifact_exists, cache_key_of, cleanup_artifacts, guarded_download_stream, mime_of,
    release_artifact, storage_usage_of, touch_artifact,
};
use super::repo::{
    DownloadItemRow, InsertJobInput, JobPatch, JobRow, fail_orphan_job, find_active_job, get_job,
    get_job_by_idempotency, insert_job, job_to_dto, load_download_item, update_job,
};

struct Resolved {
    spec: ArtifactSpec,
    recommended_kbps: i64,
    min_kbps: i64,
    max_kbps: i64,
    estimate_bytes: i64,
}

fn bitrate_for(p: &colanas_media::play_quality::PresetRow, codec: &str) -> i64 {
    p.bitrates
        .get(codec)
        .copied()
        .unwrap_or(p.video_bitrate_kbps)
}

fn heights_for(source_height: i64) -> Vec<i64> {
    let mut set: BTreeSet<i64> = BTreeSet::new();
    for p in &PLAY_QUALITY.presets {
        if p.height == 0 {
            continue;
        }
        if source_height > 0 && p.height > source_height {
            continue;
        }
        set.insert(p.height);
    }
    let mut v: Vec<i64> = set.into_iter().collect();
    v.reverse();
    v
}

fn preset_for_height(height: i64, codec: &str) -> Option<colanas_media::play_quality::PresetRow> {
    let mut rows: Vec<&colanas_media::play_quality::PresetRow> = PLAY_QUALITY
        .presets
        .iter()
        .filter(|p| p.height == height)
        .collect();
    if rows.is_empty() {
        return None;
    }
    rows.sort_by_key(|p| bitrate_for(p, codec));
    Some(rows[rows.len() / 2].clone())
}

fn is_play_codec(codec: &str) -> bool {
    PLAY_QUALITY.codecs.iter().any(|c| c.key == codec)
}

fn resolve_spec(item: &DownloadItemRow, body: &Map<String, Value>) -> Resolved {
    let source_height = item
        .height
        .filter(|h| *h > 0.0)
        .map(|h| h as i64)
        .unwrap_or(0);
    let duration_ms = item.duration.unwrap_or(0.0);
    let audio_index_raw = js_number(body.get("audioIndex"));
    let audio_index = if audio_index_raw.is_finite()
        && audio_index_raw >= 0.0
        && audio_index_raw.fract() == 0.0
    {
        audio_index_raw as i64
    } else {
        0
    };
    let codec_raw = body.get("codec").and_then(|v| v.as_str()).unwrap_or("");
    let preset_raw = body.get("preset").and_then(|v| v.as_str()).unwrap_or("");
    if codec_raw == "original" || preset_raw == "original" {
        return Resolved {
            spec: ArtifactSpec {
                preset: "original".into(),
                codec: "original".into(),
                height: 0,
                video_kbps: 0,
                audio_kbps: 0,
                audio_index,
                container: "mkv".into(),
                subtitle_mode: "none".into(),
            },
            recommended_kbps: 0,
            min_kbps: 0,
            max_kbps: 0,
            estimate_bytes: (item.size * 1.01).round() as i64,
        };
    }
    let codec = if is_play_codec(codec_raw) {
        codec_raw.to_string()
    } else {
        PLAY_QUALITY.default_codec.clone()
    };
    let mut wanted_height = js_number(body.get("height"));
    let wanted_height = if wanted_height > 0.0 {
        wanted_height as i64
    } else {
        if !preset_raw.is_empty() {
            if let Some(explicit) = PLAY_QUALITY.presets.iter().find(|p| p.key == preset_raw) {
                wanted_height = explicit.height as f64;
            }
        }
        if wanted_height > 0.0 {
            wanted_height as i64
        } else {
            PLAY_QUALITY
                .presets
                .iter()
                .find(|p| p.key == "1080p_3m")
                .map(|p| p.height)
                .filter(|h| *h > 0)
                .unwrap_or(1080)
        }
    };
    let allowed = heights_for(source_height);
    let height = allowed
        .iter()
        .copied()
        .find(|h| *h <= wanted_height)
        .or_else(|| allowed.last().copied())
        .unwrap_or(720);
    let row = preset_for_height(height, &codec);
    let base = row.as_ref().map(|r| bitrate_for(r, &codec)).unwrap_or(0);
    let qm = match body.get("qualityMode") {
        Some(Value::String(s)) if !s.is_empty() => s.as_str(),
        Some(Value::Number(n)) if n.as_f64().unwrap_or(0.0) != 0.0 => "",
        _ => "standard",
    };
    let factor = match qm {
        "saver" => 0.6,
        "high" => 1.8,
        _ => 1.0,
    };
    let recommended = ((base as f64) * factor).round().max(1.0) as i64;
    let min_kbps = ((recommended as f64) * 0.4).round().max(120.0) as i64;
    let max_kbps = ((recommended as f64) * 2.5)
        .round()
        .max((min_kbps + 1) as f64) as i64;
    let manual = js_number(body.get("videoKbps"));
    let video_kbps = if manual > 0.0 {
        manual.round().clamp(min_kbps as f64, max_kbps as f64) as i64
    } else {
        recommended
    };
    let audio_raw = js_number(body.get("audioBitrateKbps"));
    let audio_kbps = if audio_raw != 0.0 && audio_raw.is_finite() {
        audio_raw.round() as i64
    } else {
        PLAY_QUALITY.audio_bitrate_kbps
    };
    let subtitle_mode = if body.get("subtitleMode").and_then(|v| v.as_str()) == Some("embed") {
        "embed"
    } else {
        "none"
    };
    let seconds = if duration_ms > 0.0 {
        duration_ms / 1000.0
    } else {
        0.0
    };
    let estimate_bytes =
        (((video_kbps + audio_kbps) as f64 * 1000.0 * seconds) / 8.0 * 1.02).round() as i64;
    Resolved {
        spec: ArtifactSpec {
            preset: row.map(|r| r.key).unwrap_or_else(|| "custom".into()),
            codec,
            height,
            video_kbps,
            audio_kbps,
            audio_index,
            container: "mp4".into(),
            subtitle_mode: subtitle_mode.into(),
        },
        recommended_kbps: recommended,
        min_kbps,
        max_kbps,
        estimate_bytes,
    }
}

fn is_offline_path(rel_path: &str, prefixes: &[String]) -> bool {
    let p = rel_path.replace('\\', "/");
    !p.is_empty()
        && prefixes
            .iter()
            .any(|pre| p.starts_with(&pre.replace('\\', "/")))
}

async fn source_abs_of(
    state: &Arc<KernelState>,
    item: &DownloadItemRow,
) -> Result<String, ApiError> {
    let prefixes = state
        .db
        .read(|conn| crate::video::sources::offline_smb_prefixes(conn).map_err(Into::into))
        .await
        .unwrap_or_default();
    if is_offline_path(&item.rel_path, &prefixes) {
        return Err(ApiError::http(409, "source offline"));
    }
    let root = crate::files::fs_root::files_root();
    let abs = crate::files::fs_root::resolve_any_path(&root, Some(&item.rel_path))
        .map_err(|_| ApiError::http(404, "source missing"))?;
    if tokio::fs::metadata(&abs).await.is_err() {
        return Err(ApiError::http(404, "source missing"));
    }
    Ok(abs)
}

async fn load_item_or404(
    state: &Arc<KernelState>,
    item_id: &str,
) -> Result<DownloadItemRow, ApiError> {
    load_download_item(state, item_id)
        .await
        .ok_or_else(|| ApiError::http(404, "item not found"))
}

fn series_key_of(item: &DownloadItemRow) -> Option<String> {
    item.series
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| format!("{}\u{0}{s}", item.library_id))
}

async fn artifact_dto_for(
    state: &Arc<KernelState>,
    job: &JobRow,
) -> Option<super::artifacts::ArtifactRow> {
    let aid = job.artifact_id.as_deref().filter(|s| !s.is_empty())?;
    let art = artifact_by_id(state, aid).await?;
    if artifact_exists(state, &art).await {
        Some(art)
    } else {
        None
    }
}

pub async fn quote(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let item_id = js_string(body.get("itemId"));
    if item_id.is_empty() {
        return error_response(&ApiError::http(400, "itemId required"), &rid);
    }
    let item = match load_item_or404(&state, &item_id).await {
        Ok(i) => i,
        Err(e) => return error_response(&e, &rid),
    };
    let empty = Map::new();
    let body_obj = body.as_object().unwrap_or(&empty);
    let resolved = resolve_spec(&item, body_obj);
    let cache_key = cache_key_of(&item.id, &resolved.spec);
    let cached_row = artifact_by_cache_key(&state, &cache_key).await;
    let cached_ok = match cached_row.as_ref() {
        Some(a) => artifact_exists(&state, a).await,
        None => false,
    };
    let active = find_active_job(&state, &item.id, &cache_key).await;
    let duration_ms = item.duration.unwrap_or(0.0);
    let bytes = item.size;
    let bitrate_kbps = if duration_ms > 0.0 {
        ((bytes * 8.0) / (duration_ms / 1000.0) / 1000.0).round() as i64
    } else {
        0
    };
    let src_height = item.height.unwrap_or(0.0).max(0.0) as i64;
    let codecs: Vec<String> = std::iter::once("original".to_string())
        .chain(PLAY_QUALITY.codecs.iter().map(|c| c.key.clone()))
        .collect();
    let mut out = Map::new();
    out.insert(
        "source".into(),
        json!({
            "width": item.width.unwrap_or(0.0).max(0.0) as i64,
            "height": src_height,
            "videoCodec": item.video_codec.clone().unwrap_or_default(),
            "audioCodec": item.audio_codec.clone().unwrap_or_default(),
            "durationMs": duration_ms,
            "bytes": bytes,
            "bitrateKbps": bitrate_kbps,
            "hasSubtitle": item.has_subtitle == 1,
        }),
    );
    out.insert(
        "capabilities".into(),
        json!({
            "codecs": codecs,
            "heights": heights_for(src_height),
            "maxHeight": src_height,
        }),
    );
    out.insert("target".into(), resolved.spec.to_json());
    out.insert(
        "limits".into(),
        json!({
            "minKbps": resolved.min_kbps,
            "maxKbps": resolved.max_kbps,
            "recommendedKbps": resolved.recommended_kbps,
        }),
    );
    out.insert(
        "estimate".into(),
        json!({ "bytes": resolved.estimate_bytes }),
    );
    out.insert("cached".into(), json!(cached_ok));
    if let Some(a) = active {
        out.insert("activeJobId".into(), json!(a.id));
    }
    json_ok(Value::Object(out))
}

pub async fn create_job(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let item_id = js_string(body.get("itemId"));
    if item_id.is_empty() {
        return error_response(&ApiError::http(400, "itemId required"), &rid);
    }
    let idem = js_string(body.get("idempotencyKey"));
    if !idem.is_empty() {
        if let Some(hit) = get_job_by_idempotency(&state, &idem).await {
            let art = artifact_dto_for(&state, &hit).await;
            return json_ok(job_to_dto(&hit, art.as_ref()));
        }
    }
    let item = match load_item_or404(&state, &item_id).await {
        Ok(i) => i,
        Err(e) => return error_response(&e, &rid),
    };
    if let Err(e) = source_abs_of(&state, &item).await {
        return error_response(&e, &rid);
    }
    let empty = Map::new();
    let body_obj = body.as_object().unwrap_or(&empty);
    let resolved = resolve_spec(&item, body_obj);
    let cache_key = cache_key_of(&item.id, &resolved.spec);
    let operation = if body.get("operation").and_then(|v| v.as_str()) == Some("replace") {
        "replace"
    } else {
        "create"
    };
    if let Some(active) = find_active_job(&state, &item.id, &cache_key).await {
        let art = artifact_dto_for(&state, &active).await;
        return json_ok(job_to_dto(&active, art.as_ref()));
    }
    let cached_artifact = artifact_by_cache_key(&state, &cache_key).await;
    let cached_ok = match cached_artifact.as_ref() {
        Some(a) => artifact_exists(&state, a).await,
        None => false,
    };
    if cached_ok {
        let art = cached_artifact.unwrap();
        let Some(job) = insert_job(
            &state,
            InsertJobInput {
                item_id: item.id.clone(),
                library_id: item.library_id.clone(),
                series_key: series_key_of(&item),
                cache_key,
                spec: resolved.spec.to_json(),
                operation: operation.to_string(),
                idempotency_key: if idem.is_empty() { None } else { Some(idem) },
                state: "ready".into(),
                progress: 100.0,
                artifact_id: Some(art.id.clone()),
            },
        )
        .await
        else {
            return error_response(&ApiError::internal("insert job failed"), &rid);
        };
        let art_id = art.id.clone();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update offline_artifacts set ref_count = ref_count + 1 where id = ?1",
                    params![art_id],
                )?;
                Ok(())
            })
            .await;
        return json_ok(job_to_dto(&job, Some(&art)));
    }
    let Some(job) = insert_job(
        &state,
        InsertJobInput {
            item_id: item.id.clone(),
            library_id: item.library_id.clone(),
            series_key: series_key_of(&item),
            cache_key,
            spec: resolved.spec.to_json(),
            operation: operation.to_string(),
            idempotency_key: if idem.is_empty() { None } else { Some(idem) },
            state: "queued".into(),
            progress: 0.0,
            artifact_id: None,
        },
    )
    .await
    else {
        return error_response(&ApiError::internal("insert job failed"), &rid);
    };
    let payload = json!({ "jobId": job.id });
    let task_id = match state
        .queue
        .enqueue("offline.encode", &payload, Some(9), Some(1))
        .await
    {
        Ok(t) => t,
        Err(e) => {
            let _ = update_job(
                &state,
                &job.id,
                JobPatch {
                    state: Some("failed".into()),
                    error: Some(Some(e.to_string())),
                    ..Default::default()
                },
            )
            .await;
            return error_response(&ApiError::internal(e.to_string()), &rid);
        }
    };
    update_job(
        &state,
        &job.id,
        JobPatch {
            task_id: Some(task_id.clone()),
            ..Default::default()
        },
    )
    .await;
    let mut updated = job.clone();
    updated.task_id = task_id;
    json_ok(job_to_dto(&updated, None))
}

pub async fn list_jobs(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let q = parse_query(req.uri().query());
    let q_item = js_string(q.get("itemId"));
    let n = js_number(q.get("limit"));
    let limit = if n.is_finite() && n != 0.0 {
        n.min(100.0).max(1.0) as i64
    } else {
        20
    };
    let item_filter = q_item.clone();
    let (rows, total): (Vec<JobRow>, i64) = state
        .db
        .read(move |conn| {
            let mut out = Vec::new();
            let total: i64;
            if !item_filter.is_empty() {
                total = conn.query_row(
                    "select count(*) from offline_jobs where item_id = ?1",
                    params![item_filter],
                    |r| r.get(0),
                )?;
                let mut stmt = conn.prepare(
                    "select * from offline_jobs where item_id = ?1 order by created_at desc limit ?2",
                )?;
                let mut rs = stmt.query_map(params![item_filter, limit], |r| super::repo::job_from_row(r))?;
                while let Some(r) = rs.next() {
                    out.push(r?);
                }
            } else {
                total = conn.query_row("select count(*) from offline_jobs", [], |r| r.get(0))?;
                let mut stmt = conn
                    .prepare("select * from offline_jobs order by created_at desc limit ?1")?;
                let mut rs = stmt.query_map(params![limit], |r| super::repo::job_from_row(r))?;
                while let Some(r) = rs.next() {
                    out.push(r?);
                }
            }
            Ok((out, total))
        })
        .await
        .unwrap_or((Vec::new(), 0));
    let mut items = Vec::new();
    for row in &rows {
        let art = artifact_dto_for(&state, row).await;
        items.push(job_to_dto(row, art.as_ref()));
    }
    json_ok(json!({ "items": items, "total": total }))
}

pub async fn get_job_handler(
    State(state): State<Arc<KernelState>>,
    Path(id): Path<String>,
) -> Response {
    let Some(found) = get_job(&state, &id).await else {
        return error_response(&ApiError::http(404, "job not found"), "");
    };
    let job = fail_orphan_job(&state, found).await;
    let art = artifact_dto_for(&state, &job).await;
    json_ok(job_to_dto(&job, art.as_ref()))
}

pub async fn cancel_job(State(state): State<Arc<KernelState>>, Path(id): Path<String>) -> Response {
    let Some(job) = get_job(&state, &id).await else {
        return error_response(&ApiError::http(404, "job not found"), "");
    };
    if job.state == "ready" || job.state == "canceled" || job.state == "failed" {
        return json_ok(json!({ "ok": true, "affected": 0 }));
    }
    update_job(
        &state,
        &id,
        JobPatch {
            state: Some("canceled".into()),
            error: Some(Some("canceled".into())),
            ..Default::default()
        },
    )
    .await;
    if !job.task_id.is_empty() {
        let _ = state.queue.cancel(&job.task_id).await;
    }
    let dir = artifact_dir_of(&state, &job.cache_key);
    let bridge = MediaBridge::new();
    let _ = bridge.cancel(&dir).await;
    json_ok(json!({ "ok": true, "affected": 1 }))
}

pub async fn storage(State(state): State<Arc<KernelState>>) -> Response {
    json_ok(storage_usage_of(&state).await.to_json())
}

pub async fn cleanup(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let raw = js_number(body.get("olderThanDays"));
    let days = if raw.is_finite() { raw } else { 0.0 };
    let force = body.get("force") == Some(&Value::Bool(true));
    json_ok(cleanup_artifacts(&state, days, force).await)
}

pub async fn release(State(state): State<Arc<KernelState>>, Path(id): Path<String>) -> Response {
    let Some(job) = get_job(&state, &id).await else {
        return json_ok(json!({ "ok": true, "refCount": 0 }));
    };
    let Some(aid) = job.artifact_id.as_deref().filter(|s| !s.is_empty()) else {
        return json_ok(json!({ "ok": true, "refCount": 0 }));
    };
    let n = release_artifact(&state, aid).await;
    json_ok(json!({ "ok": true, "refCount": n }))
}

pub async fn job_artifact(
    State(state): State<Arc<KernelState>>,
    Path(id): Path<String>,
) -> Response {
    let Some(job) = get_job(&state, &id).await else {
        return error_response(&ApiError::http(404, "job not found"), "");
    };
    if job.state != "ready" || job.artifact_id.as_deref().unwrap_or("").is_empty() {
        return error_response(&ApiError::http(409, "artifact not ready"), "");
    }
    let Some(art) = artifact_dto_for(&state, &job).await else {
        return error_response(&ApiError::http(410, "artifact missing"), "");
    };
    let dto = job_to_dto(&job, Some(&art));
    match dto.get("artifact") {
        Some(v) => json_ok(v.clone()),
        None => error_response(&ApiError::http(410, "artifact missing"), ""),
    }
}

pub async fn download_artifact(
    State(state): State<Arc<KernelState>>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    let inm = req
        .headers()
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let mut range_header = req
        .headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let if_range = req
        .headers()
        .get(header::IF_RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let row = artifact_by_id(&state, &id).await;
    let Some(row) = row.filter(|r| r.state == "active") else {
        return error_response(
            &ApiError::not_found("artifact not found"),
            &request_id_of(&req),
        );
    };
    let abs = artifact_abs_of(&state, &row.rel_path);
    let meta = match tokio::fs::metadata(&abs).await {
        Ok(m) if m.is_file() => m,
        _ => {
            return error_response(
                &ApiError::code(
                    colanas_core::error::ErrorCode::Gone,
                    "artifact file missing",
                ),
                &request_id_of(&req),
            );
        }
    };
    let size = meta.len() as i64;
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0);
    let etag = crate::files::download::etag_of(size, mtime_ms);
    let mut res = Response::new(Body::empty());
    let hv = |s: &str| HeaderValue::from_str(s).unwrap_or_else(|_| HeaderValue::from_static(""));
    {
        let h = res.headers_mut();
        h.insert(header::ETAG, hv(&etag));
        h.insert(
            header::LAST_MODIFIED,
            hv(&colanas_http::static_web::http_date(mtime_ms as i64)),
        );
        h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        h.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=0"),
        );
        h.insert("x-artifact-sha256", hv(&row.sha256));
        h.insert(
            header::CONTENT_TYPE,
            hv(if row.mime.is_empty() {
                "application/octet-stream"
            } else {
                &row.mime
            }),
        );
        let fname = crate::music::net::encode_uri_component(&crate::files::download::basename_of(
            &abs.to_string_lossy(),
        ));
        h.insert(
            header::CONTENT_DISPOSITION,
            hv(&format!("attachment; filename=\"{fname}\"")),
        );
    }
    if let Some(inm) = inm {
        if crate::files::download::matches_etag(&inm, &etag) {
            *res.status_mut() = StatusCode::NOT_MODIFIED;
            return res;
        }
    }
    let st = state.clone();
    let aid = row.id.clone();
    tokio::spawn(async move {
        touch_artifact(&st, &aid).await;
    });
    if let (Some(_), Some(ifr)) = (range_header.as_ref(), if_range) {
        if ifr != etag {
            range_header = None;
        }
    }
    let plan = match range_header.as_deref() {
        None => Ok(None),
        Some(h) => match crate::files::download::parse_range(Some(h), size) {
            crate::files::download::RangeResult::None => Ok(None),
            crate::files::download::RangeResult::Unsatisfiable => Err(size),
            crate::files::download::RangeResult::Partial { start, end } => Ok(Some((start, end))),
        },
    };
    let (start, len, status) = match plan {
        Err(total) => {
            *res.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
            res.headers_mut()
                .insert(header::CONTENT_RANGE, hv(&format!("bytes */{total}")));
            return res;
        }
        Ok(None) => (0i64, size, StatusCode::OK),
        Ok(Some((s, e))) => {
            res.headers_mut()
                .insert(header::CONTENT_RANGE, hv(&format!("bytes {s}-{e}/{size}")));
            (s, e - s + 1, StatusCode::PARTIAL_CONTENT)
        }
    };
    *res.status_mut() = status;
    res.headers_mut()
        .insert(header::CONTENT_LENGTH, hv(&len.to_string()));
    let mut file = match tokio::fs::File::open(&abs).await {
        Ok(f) => f,
        Err(_) => {
            return error_response(
                &ApiError::code(
                    colanas_core::error::ErrorCode::Gone,
                    "artifact file missing",
                ),
                &request_id_of(&req),
            );
        }
    };
    if start > 0 {
        let _ = file.seek(SeekFrom::Start(start as u64)).await;
    }
    let limited = file.take(len.max(0) as u64);
    let stream = ReaderStream::new(limited);
    *res.body_mut() = Body::from_stream(guarded_download_stream(&row.id, stream));
    res
}

pub async fn delete_artifact(
    State(state): State<Arc<KernelState>>,
    Path(id): Path<String>,
) -> Response {
    let Some(row) = artifact_by_id(&state, &id).await else {
        return json_ok(json!({ "ok": true, "affected": 0 }));
    };
    if row.ref_count > 0 {
        return error_response(&ApiError::http(409, "artifact in use"), "");
    }
    let abs = artifact_abs_of(&state, &row.rel_path);
    if let Some(dir) = abs.parent() {
        let _ = tokio::fs::remove_dir_all(dir).await;
    }
    let id_c = row.id.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute("delete from offline_artifacts where id = ?1", params![id_c])?;
            Ok(())
        })
        .await;
    json_ok(json!({ "ok": true, "affected": 1 }))
}

#[allow(dead_code)]
fn _mime_helper() -> &'static str {
    mime_of("mp4")
}

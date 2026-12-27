//! 离线下载任务台账（对齐 `src/modules/offline-download/repo.ts`）。

use colanas_core::json_util::{js_number, js_string};
use colanas_http::state::KernelState;
use rusqlite::{Row, params};
use serde_json::{Value, json};

use super::artifacts::{ArtifactRow, ArtifactSpec};

pub fn now() -> i64 {
    crate::pt::core::now()
}

#[derive(Debug, Clone, Default)]
pub struct JobRow {
    pub id: String,
    pub task_id: String,
    pub item_id: String,
    pub library_id: String,
    pub series_key: Option<String>,
    pub cache_key: String,
    pub spec: String,
    pub operation: String,
    pub idempotency_key: Option<String>,
    pub artifact_id: Option<String>,
    pub state: String,
    pub progress: f64,
    pub error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

pub fn job_from_row(r: &Row<'_>) -> rusqlite::Result<JobRow> {
    Ok(JobRow {
        id: r.get::<_, Option<String>>("id")?.unwrap_or_default(),
        task_id: r.get::<_, Option<String>>("task_id")?.unwrap_or_default(),
        item_id: r.get::<_, Option<String>>("item_id")?.unwrap_or_default(),
        library_id: r
            .get::<_, Option<String>>("library_id")?
            .unwrap_or_default(),
        series_key: r.get("series_key")?,
        cache_key: r.get::<_, Option<String>>("cache_key")?.unwrap_or_default(),
        spec: r
            .get::<_, Option<String>>("spec")?
            .unwrap_or_else(|| "{}".into()),
        operation: r.get::<_, Option<String>>("operation")?.unwrap_or_default(),
        idempotency_key: r.get("idempotency_key")?,
        artifact_id: r.get("artifact_id")?,
        state: r.get::<_, Option<String>>("state")?.unwrap_or_default(),
        progress: r.get::<_, Option<f64>>("progress")?.unwrap_or(0.0),
        error: r.get("error")?,
        created_at: r.get::<_, Option<i64>>("created_at")?.unwrap_or(0),
        updated_at: r.get::<_, Option<i64>>("updated_at")?.unwrap_or(0),
    })
}

#[derive(Debug, Clone, Default)]
pub struct DownloadItemRow {
    pub id: String,
    pub library_id: String,
    pub rel_path: String,
    pub title: String,
    pub duration: Option<f64>,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub container: Option<String>,
    pub has_subtitle: i64,
    pub size: f64,
    pub mtime: f64,
    pub series: Option<String>,
    pub season: Option<i64>,
    pub episode: Option<i64>,
}

pub async fn load_download_item(state: &KernelState, item_id: &str) -> Option<DownloadItemRow> {
    let id = item_id.to_string();
    state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select id, library_id, rel_path, title, duration, width, height,
                        video_codec, audio_codec, container, has_subtitle, size, mtime,
                        series, season, episode
                   from video_items where id = ?1",
            )?;
            let mut rs = stmt.query_map(params![id], |r| {
                fn f64_of(r: &Row<'_>, name: &str) -> rusqlite::Result<Option<f64>> {
                    let v: rusqlite::types::Value = r.get(name)?;
                    Ok(match v {
                        rusqlite::types::Value::Integer(i) => Some(i as f64),
                        rusqlite::types::Value::Real(f) => Some(f),
                        _ => None,
                    })
                }
                Ok(DownloadItemRow {
                    id: r.get::<_, Option<String>>("id")?.unwrap_or_default(),
                    library_id: r
                        .get::<_, Option<String>>("library_id")?
                        .unwrap_or_default(),
                    rel_path: r.get::<_, Option<String>>("rel_path")?.unwrap_or_default(),
                    title: r.get::<_, Option<String>>("title")?.unwrap_or_default(),
                    duration: f64_of(r, "duration")?,
                    width: f64_of(r, "width")?,
                    height: f64_of(r, "height")?,
                    video_codec: r.get("video_codec")?,
                    audio_codec: r.get("audio_codec")?,
                    container: r.get("container")?,
                    has_subtitle: r.get::<_, Option<i64>>("has_subtitle")?.unwrap_or(0),
                    size: f64_of(r, "size")?.unwrap_or(0.0),
                    mtime: f64_of(r, "mtime")?.unwrap_or(0.0),
                    series: r.get("series")?,
                    season: r.get("season")?,
                    episode: r.get("episode")?,
                })
            })?;
            match rs.next() {
                Some(r) => Ok(Some(r?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten()
}

pub async fn library_audio_normalize(state: &KernelState, library_id: &str) -> bool {
    let id = library_id.to_string();
    let v: Option<Option<i64>> = state
        .db
        .read(move |conn| {
            let mut stmt =
                conn.prepare("select audio_normalize from video_libraries where id = ?1")?;
            let mut rs = stmt.query_map(params![id], |r| r.get::<_, Option<i64>>(0))?;
            match rs.next() {
                Some(r) => Ok(Some(r?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    v.flatten().unwrap_or(0) == 1
}

pub async fn get_job(state: &KernelState, id: &str) -> Option<JobRow> {
    let id = id.to_string();
    state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare("select * from offline_jobs where id = ?1")?;
            let mut rs = stmt.query_map(params![id], |r| job_from_row(r))?;
            match rs.next() {
                Some(r) => Ok(Some(r?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten()
}

pub async fn get_job_by_idempotency(state: &KernelState, key: &str) -> Option<JobRow> {
    let key = key.to_string();
    state
        .db
        .read(move |conn| {
            let mut stmt =
                conn.prepare("select * from offline_jobs where idempotency_key = ?1 limit 1")?;
            let mut rs = stmt.query_map(params![key], |r| job_from_row(r))?;
            match rs.next() {
                Some(r) => Ok(Some(r?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten()
}

pub async fn find_active_job(
    state: &KernelState,
    item_id: &str,
    cache_key: &str,
) -> Option<JobRow> {
    let item_id = item_id.to_string();
    let cache_key = cache_key.to_string();
    state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select * from offline_jobs
                  where item_id = ?1 and cache_key = ?2 and state in ('queued', 'transcoding')
                  limit 1",
            )?;
            let mut rs = stmt.query_map(params![item_id, cache_key], |r| job_from_row(r))?;
            match rs.next() {
                Some(r) => Ok(Some(r?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten()
}

pub struct InsertJobInput {
    pub item_id: String,
    pub library_id: String,
    pub series_key: Option<String>,
    pub cache_key: String,
    pub spec: Value,
    pub operation: String,
    pub idempotency_key: Option<String>,
    pub state: String,
    pub progress: f64,
    pub artifact_id: Option<String>,
}

pub async fn insert_job(state: &KernelState, input: InsertJobInput) -> Option<JobRow> {
    let id = uuid::Uuid::new_v4().to_string();
    let t = now();
    let id_c = id.clone();
    let spec = serde_json::to_string(&input.spec).unwrap_or_else(|_| "{}".into());
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into offline_jobs
                  (id, task_id, item_id, library_id, series_key, cache_key, spec, operation,
                   idempotency_key, artifact_id, state, progress, created_at, updated_at)
                 values (?1, '', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)",
                params![
                    id_c,
                    input.item_id,
                    input.library_id,
                    input.series_key,
                    input.cache_key,
                    spec,
                    input.operation,
                    input.idempotency_key,
                    input.artifact_id,
                    input.state,
                    input.progress,
                    t
                ],
            )?;
            Ok(())
        })
        .await;
    if res.is_err() {
        return None;
    }
    get_job(state, &id).await
}

#[derive(Debug, Clone, Default)]
pub struct JobPatch {
    pub state: Option<String>,
    pub progress: Option<f64>,
    pub error: Option<Option<String>>,
    pub task_id: Option<String>,
    pub artifact_id: Option<Option<String>>,
}

impl JobPatch {
    pub fn state(s: &str) -> Self {
        JobPatch {
            state: Some(s.to_string()),
            ..Default::default()
        }
    }
}

pub async fn update_job(state: &KernelState, id: &str, patch: JobPatch) {
    let Some(cur) = get_job(state, id).await else {
        return;
    };
    let next_state = patch.state.unwrap_or(cur.state);
    let next_progress = patch.progress.unwrap_or(cur.progress);
    let next_error = match patch.error {
        Some(e) => e,
        None => cur.error,
    };
    let next_task = patch.task_id.unwrap_or(cur.task_id);
    let next_artifact = match patch.artifact_id {
        Some(a) => a,
        None => cur.artifact_id,
    };
    let id_c = cur.id.clone();
    let t = now();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "update offline_jobs
                    set state = ?1, progress = ?2, error = ?3, task_id = ?4, artifact_id = ?5, updated_at = ?6
                  where id = ?7",
                params![
                    next_state,
                    next_progress,
                    next_error,
                    next_task,
                    next_artifact,
                    t,
                    id_c
                ],
            )?;
            Ok(())
        })
        .await;
}

pub async fn fail_orphan_job(state: &KernelState, job: JobRow) -> JobRow {
    if job.state != "queued" && job.state != "transcoding" {
        return job;
    }
    if job.task_id.is_empty() {
        return job;
    }
    let task_id = job.task_id.clone();
    let row: Option<(String, Option<String>)> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare("select state, error from tasks where id = ?1")?;
            let mut rs = stmt.query_map(params![task_id], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?,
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
    match row {
        Some((st, err)) if st == "failed" || st == "canceled" => {
            let error = err.filter(|s| !s.is_empty()).unwrap_or_else(|| {
                if st == "canceled" {
                    "canceled".to_string()
                } else {
                    "encode_task_failed".to_string()
                }
            });
            update_job(
                state,
                &job.id,
                JobPatch {
                    state: Some(st),
                    error: Some(Some(error)),
                    ..Default::default()
                },
            )
            .await;
            get_job(state, &job.id).await.unwrap_or(job)
        }
        None => {
            update_job(
                state,
                &job.id,
                JobPatch {
                    state: Some("failed".into()),
                    error: Some(Some("encode_task_lost".into())),
                    ..Default::default()
                },
            )
            .await;
            get_job(state, &job.id).await.unwrap_or(job)
        }
        _ => job,
    }
}

pub fn parse_spec(raw: &str) -> Option<ArtifactSpec> {
    let v: Value = serde_json::from_str(if raw.is_empty() { "{}" } else { raw }).ok()?;
    let obj = v.as_object()?;
    let int_of = |k: &str| -> i64 { js_number(obj.get(k)).round() as i64 };
    Some(ArtifactSpec {
        preset: js_string(obj.get("preset")),
        codec: js_string(obj.get("codec")),
        height: int_of("height"),
        video_kbps: int_of("videoKbps"),
        audio_kbps: int_of("audioKbps"),
        audio_index: int_of("audioIndex"),
        container: {
            let s = js_string(obj.get("container"));
            if s.is_empty() { "mp4".into() } else { s }
        },
        subtitle_mode: {
            let s = js_string(obj.get("subtitleMode"));
            if s.is_empty() { "none".into() } else { s }
        },
    })
}

fn artifact_dto(a: &ArtifactRow) -> Value {
    json!({
        "id": a.id,
        "size": a.size,
        "sha256": a.sha256,
        "etag": a.etag,
        "mime": a.mime,
        "width": a.width.unwrap_or(0),
        "height": a.height.unwrap_or(0),
        "durationMs": a.duration.unwrap_or(0),
        "videoCodec": a.video_codec.clone().unwrap_or_default(),
        "container": a.container,
        "bitrateKbps": a.bitrate.unwrap_or(0),
    })
}

pub fn job_to_dto(row: &JobRow, artifact: Option<&ArtifactRow>) -> Value {
    let parsed = parse_spec(&row.spec).unwrap_or_default();
    let mut m = serde_json::Map::new();
    m.insert("id".into(), json!(row.id));
    m.insert("itemId".into(), json!(row.item_id));
    m.insert("libraryId".into(), json!(row.library_id));
    if let Some(sk) = row.series_key.as_deref().filter(|s| !s.is_empty()) {
        m.insert("seriesKey".into(), json!(sk));
    }
    m.insert("spec".into(), parsed.to_json());
    m.insert("operation".into(), json!(row.operation));
    m.insert("state".into(), json!(row.state));
    m.insert("progress".into(), json!(row.progress.round() as i64));
    if let Some(err) = row.error.as_deref().filter(|s| !s.is_empty()) {
        m.insert("error".into(), json!(err));
    }
    m.insert("createdAt".into(), json!(row.created_at));
    m.insert("updatedAt".into(), json!(row.updated_at));
    if let Some(a) = artifact {
        m.insert("artifact".into(), artifact_dto(a));
    }
    Value::Object(m)
}

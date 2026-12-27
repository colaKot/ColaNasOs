//! 离线下载域（P3-T6）：把片源转成可整包下载的产物 + `offline.encode` 任务。
#![allow(dead_code, unused_imports, unused_variables, clippy::all)]

pub mod artifacts;
pub mod repo;
pub mod routes;

use std::path::Path;
use std::sync::Arc;

use axum::Router;
use axum::routing::{delete, get, post};
use colanas_core::json_util::js_string;
use colanas_core::queue::{FnHandler, TaskContext};
use colanas_http::meta::RouteMeta;
use colanas_http::state::KernelState;
use colanas_media::play_quality::PLAY_QUALITY;
use colanas_media::{BridgeProgressCallback, EncodeOptions, EncodeProgress, MediaBridge};
use serde_json::{Value, json};

use artifacts::{
    ArtifactInput, artifact_by_cache_key, artifact_dir_of, artifact_exists, sha256_file,
    upsert_artifact,
};
use repo::{
    JobPatch, fail_orphan_job as _unused_fail, get_job, library_audio_normalize,
    load_download_item, parse_spec, update_job,
};

const E400: &[u16] = &[400];
const E404: &[u16] = &[404];

fn register_metas(state: &KernelState) {
    let m = |method: &str, path: &str, meta: RouteMeta| state.register_meta(method, path, meta);
    m(
        "POST",
        "/api/v1/offline-downloads/quote",
        RouteMeta::new("video:read").schema("offline.quote"),
    );
    m(
        "POST",
        "/api/v1/offline-downloads/jobs",
        RouteMeta::new("video:write").schema("offline.job_create"),
    );
    m(
        "GET",
        "/api/v1/offline-downloads/jobs",
        RouteMeta::new("video:read").schema("offline.job_list"),
    );
    m(
        "GET",
        "/api/v1/offline-downloads/jobs/{id}",
        RouteMeta::new("video:read").schema("offline.job_get"),
    );
    m(
        "POST",
        "/api/v1/offline-downloads/jobs/{id}/cancel",
        RouteMeta::new("video:write").schema("offline.ok"),
    );
    m(
        "GET",
        "/api/v1/offline-downloads/storage",
        RouteMeta::new("video:read").schema("offline.storage"),
    );
    m(
        "POST",
        "/api/v1/offline-downloads/storage/cleanup",
        RouteMeta::new("video:write").schema("offline.cleanup"),
    );
    m(
        "POST",
        "/api/v1/offline-downloads/jobs/{id}/release",
        RouteMeta::new("video:write").schema("offline.release"),
    );
    m(
        "GET",
        "/api/v1/offline-downloads/jobs/{id}/artifact",
        RouteMeta::new("video:read").schema("offline.artifact"),
    );
    m(
        "GET",
        "/api/v1/offline-downloads/artifacts/{id}",
        RouteMeta::new("video:read").schema("offline.artifact_download"),
    );
    m(
        "DELETE",
        "/api/v1/offline-downloads/artifacts/{id}",
        RouteMeta::new("video:write").schema("offline.ok"),
    );
    let _ = (E400, E404);
}

async fn run_encode(
    state: Arc<KernelState>,
    payload: Value,
    ctx: TaskContext,
) -> Result<Value, String> {
    let job_id = js_string(payload.get("jobId"));
    if job_id.is_empty() {
        return Ok(json!(0));
    }
    let Some(job) = get_job(&state, &job_id).await else {
        return Ok(json!(0));
    };
    if job.state == "canceled" {
        return Ok(json!(0));
    }
    let Some(item) = load_download_item(&state, &job.item_id).await else {
        update_job(
            &state,
            &job_id,
            JobPatch {
                state: Some("failed".into()),
                error: Some(Some("source_missing".into())),
                ..Default::default()
            },
        )
        .await;
        return Ok(json!(0));
    };
    if let Some(existing) = artifact_by_cache_key(&state, &job.cache_key).await {
        if artifact_exists(&state, &existing).await {
            let aid = existing.id.clone();
            let _ = state
                .db
                .write(move |tx| {
                    tx.execute(
                        "update offline_artifacts set ref_count = ref_count + 1 where id = ?1",
                        rusqlite::params![aid],
                    )?;
                    Ok(())
                })
                .await;
            update_job(
                &state,
                &job_id,
                JobPatch {
                    state: Some("ready".into()),
                    progress: Some(100.0),
                    error: Some(None),
                    artifact_id: Some(Some(existing.id)),
                    ..Default::default()
                },
            )
            .await;
            return Ok(json!(1));
        }
    }
    let spec = match parse_spec(&job.spec) {
        Some(s) => s,
        None => {
            update_job(
                &state,
                &job_id,
                JobPatch {
                    state: Some("failed".into()),
                    error: Some(Some("bad_spec".into())),
                    ..Default::default()
                },
            )
            .await;
            return Ok(json!(0));
        }
    };
    let dir = artifact_dir_of(&state, &job.cache_key);
    update_job(
        &state,
        &job_id,
        JobPatch {
            state: Some("transcoding".into()),
            progress: Some(0.0),
            error: Some(None),
            ..Default::default()
        },
    )
    .await;
    let res: Result<(String, String, f64, String, String, i64), (String, String)> = async {
        // source_abs_of 等价实现
        let prefixes = state
            .db
            .read(|conn| crate::video::sources::offline_smb_prefixes(conn).map_err(Into::into))
            .await
            .unwrap_or_default();
        let p = item.rel_path.replace('\\', "/");
        if !p.is_empty()
            && prefixes
                .iter()
                .any(|pre| p.starts_with(&pre.replace('\\', "/")))
        {
            return Err(("E_SOURCE".into(), "source offline".into()));
        }
        let root = crate::files::fs_root::files_root();
        let abs = match crate::files::fs_root::resolve_any_path(&root, Some(&item.rel_path)) {
            Ok(a) => a,
            Err(_) => return Err(("E_SOURCE".into(), "source missing".into())),
        };
        if tokio::fs::metadata(&abs).await.is_err() {
            return Err(("E_SOURCE".into(), "source missing".into()));
        }
        let normalize = library_audio_normalize(&state, &item.library_id).await;
        let st_prog = state.clone();
        let job_prog = job_id.clone();
        let ctx_prog = ctx.clone();
        let cb: BridgeProgressCallback = Arc::new(move |p: EncodeProgress| {
            let st = st_prog.clone();
            let jid = job_prog.clone();
            tokio::spawn(async move {
                update_job(
                    &st,
                    &jid,
                    JobPatch {
                        progress: Some(p.percent.round()),
                        ..Default::default()
                    },
                )
                .await;
            });
            let c = ctx_prog.clone();
            tokio::spawn(async move {
                c.progress(p.percent, None, None).await;
            });
        });
        let bridge = MediaBridge::new();
        let opts = EncodeOptions {
            preset: spec.preset.clone(),
            codec: Some(spec.codec.clone()),
            height: Some(spec.height as f64),
            video_kbps: Some(spec.video_kbps as f64),
            audio_index: Some(spec.audio_index as f64),
            audio_bitrate_kbps: Some(spec.audio_kbps as f64),
            subtitle_mode: Some(if spec.subtitle_mode == "embed" {
                "embed".into()
            } else {
                "none".into()
            }),
            audio_filter: if normalize && spec.codec != "original" {
                Some("dynaudnorm=f=200:g=15".into())
            } else {
                None
            },
            hwaccel: None,
            hdr_to_sdr: None,
            src_video_codec: item.video_codec.clone().filter(|s| !s.is_empty()),
            duration_ms: Some(item.duration.unwrap_or(0.0)),
            timeout_ms: None,
        };
        let out = bridge
            .encode(&abs, &dir, opts, Some(cb))
            .await
            .map_err(|e| (e.code, e.message))?;
        let stat = tokio::fs::metadata(&out.dst)
            .await
            .map_err(|e| ("E_IO".to_string(), e.to_string()))?;
        let size = stat.len() as i64;
        let sha = sha256_file(&out.dst)
            .await
            .map_err(|e| ("E_IO".to_string(), e))?;
        let rel = crate::files::fs_root::relative_between(
            Path::new(&state.data_dir),
            Path::new(&out.dst),
        )
        .to_string_lossy()
        .replace('\\', "/");
        let (width, height) = if spec.codec == "original" {
            (item.width.map(|v| v as i64), item.height.map(|v| v as i64))
        } else {
            (None, Some(spec.height))
        };
        let duration_ms = if out.duration_ms > 0.0 {
            out.duration_ms as i64
        } else {
            item.duration.unwrap_or(0.0) as i64
        };
        let video_codec = if !out.codec.is_empty() {
            Some(out.codec.clone())
        } else {
            item.video_codec.clone()
        };
        let artifact = upsert_artifact(
            &state,
            ArtifactInput {
                cache_key: job.cache_key.clone(),
                rel_path: rel,
                size,
                sha256: sha,
                etag: crate::files::download::etag_of(size, stat_mtime_ms(&stat)),
                container: out.container.clone(),
                width,
                height,
                duration_ms: Some(duration_ms),
                video_codec,
                audio_codec: Some("aac".into()),
                bitrate_kbps: if spec.codec == "original" {
                    None
                } else {
                    Some(spec.video_kbps)
                },
            },
        )
        .await;
        let Some(artifact) = artifact else {
            return Err(("E_IO".into(), "upsert artifact failed".into()));
        };
        let aid = artifact.id.clone();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update offline_artifacts set ref_count = ref_count + 1 where id = ?1",
                    rusqlite::params![aid],
                )?;
                Ok(())
            })
            .await;
        update_job(
            &state,
            &job_id,
            JobPatch {
                state: Some("ready".into()),
                progress: Some(100.0),
                error: Some(None),
                artifact_id: Some(Some(artifact.id.clone())),
                ..Default::default()
            },
        )
        .await;
        tracing::info!(
            job = %job_id,
            item = %job.item_id,
            bytes = size,
            codec = %out.codec,
            ms = out.ms,
            "offline encode done"
        );
        Ok((
            out.dst,
            out.codec,
            out.duration_ms,
            job.item_id.clone(),
            job_id.clone(),
            1,
        ))
    }
    .await;
    match res {
        Ok(_) => Ok(json!(1)),
        Err((code, message)) => {
            if code == "E_CANCELED" {
                update_job(
                    &state,
                    &job_id,
                    JobPatch {
                        state: Some("canceled".into()),
                        error: Some(Some("canceled".into())),
                        ..Default::default()
                    },
                )
                .await;
                let _ = tokio::fs::remove_dir_all(&dir).await;
                return Ok(json!(0));
            }
            let short: String = message.chars().take(300).collect();
            update_job(
                &state,
                &job_id,
                JobPatch {
                    state: Some("failed".into()),
                    error: Some(Some(short)),
                    ..Default::default()
                },
            )
            .await;
            let _ = tokio::fs::remove_dir_all(&dir).await;
            tracing::warn!(job = %job_id, err = %message, "offline encode failed");
            Ok(json!(0))
        }
    }
}

fn stat_mtime_ms(meta: &std::fs::Metadata) -> f64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

pub fn router(state: &Arc<KernelState>) -> Router<Arc<KernelState>> {
    register_metas(state);
    let st = state.clone();
    let _ = state.queue.register(
        "offline.encode",
        Arc::new(FnHandler(move |payload: Value, ctx: TaskContext| {
            let st = st.clone();
            async move { run_encode(st, payload, ctx).await }
        })),
        false,
    );
    artifacts::start_sweeper(state);
    let _ = PLAY_QUALITY.default_codec.len();
    Router::new()
        .route("/api/v1/offline-downloads/quote", post(routes::quote))
        .route(
            "/api/v1/offline-downloads/jobs",
            post(routes::create_job).get(routes::list_jobs),
        )
        .route(
            "/api/v1/offline-downloads/jobs/{id}",
            get(routes::get_job_handler),
        )
        .route(
            "/api/v1/offline-downloads/jobs/{id}/cancel",
            post(routes::cancel_job),
        )
        .route("/api/v1/offline-downloads/storage", get(routes::storage))
        .route(
            "/api/v1/offline-downloads/storage/cleanup",
            post(routes::cleanup),
        )
        .route(
            "/api/v1/offline-downloads/jobs/{id}/release",
            post(routes::release),
        )
        .route(
            "/api/v1/offline-downloads/jobs/{id}/artifact",
            get(routes::job_artifact),
        )
        .route(
            "/api/v1/offline-downloads/artifacts/{id}",
            get(routes::download_artifact).delete(routes::delete_artifact),
        )
}

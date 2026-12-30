//! photo AI 视觉分析：runAnalyzeBatch / OCR / 活动 / 场景视图 / 以图搜图 + `photo.ai.scan` 任务。
use std::collections::{HashMap, HashSet};
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use futures_util::FutureExt;

use axum::extract::{Request, State};
use axum::response::Response;
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::js_number;
use colanas_core::queue::{FnHandler, TaskContext};
use colanas_http::body_json;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::config::{
    AI_DONE_ACTIVITY, AI_DONE_BASE, AI_DONE_OCR, PhotoAiConfig, ai_config, ai_job_running,
    clear_ai_job, face_min_width_ratio, note_ai_job,
};
use super::faces::{AssignInput, EMB_DIM, FaceBox, assign_cluster, to_buffer, vec_from_json};
use super::sidecar::{Sidecar, ai_available, ensure_sidecar, ffmpeg_path};
use crate::photo::album_rules::apply_album_rules_for_items;
use crate::photo::state::not_trashed;
use crate::photo::util::{in_list, js_num, limit_of, now_sec, q, str_of};

#[derive(Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase")]
struct FaceOut {
    #[serde(default)]
    score: f64,
    #[serde(default)]
    quality: Option<f64>,
    #[serde(default)]
    pose: Option<PoseOut>,
    #[serde(default)]
    emb: Vec<f64>,
    #[serde(default, rename = "box", alias = "box_rect")]
    box_rect: Option<FaceBoxOut>,
    #[serde(default)]
    img_width: Option<f64>,
    #[serde(default)]
    img_height: Option<f64>,
}

#[derive(Deserialize, Default, Clone)]
struct PoseOut {
    #[serde(default)]
    yaw: Option<f64>,
    #[serde(default)]
    roll: Option<f64>,
    #[serde(default)]
    iod: Option<f64>,
}

#[derive(Deserialize, Default, Clone)]
struct FaceBoxOut {
    #[serde(default)]
    left: f64,
    #[serde(default)]
    top: f64,
    #[serde(default)]
    width: f64,
    #[serde(default)]
    height: f64,
}

#[derive(Deserialize, Default, Clone)]
struct SceneOut {
    #[serde(default)]
    label: String,
    #[serde(default)]
    score: f64,
}

#[derive(Deserialize, Default, Clone)]
struct SceneGateOut {
    #[serde(default)]
    exit: String,
}

#[derive(Deserialize, Default, Clone)]
struct OcrOut {
    #[serde(default)]
    text: Option<String>,
}

#[derive(Deserialize, Default, Clone)]
struct ActivityLabelOut {
    #[serde(default)]
    key: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    score: f64,
}

#[derive(Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase")]
struct ActivityOut {
    #[serde(default)]
    labels: Vec<ActivityLabelOut>,
    #[serde(default)]
    top_score: f64,
    #[serde(default)]
    has_activity: bool,
}

#[derive(Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase")]
struct AnalyzeOut {
    #[serde(default)]
    faces: Vec<FaceOut>,
    #[serde(default)]
    scenes: Vec<SceneOut>,
    #[serde(default)]
    scene_gate: Option<SceneGateOut>,
    #[serde(default)]
    embedding: Vec<f64>,
    #[serde(default)]
    ocr: Option<OcrOut>,
    #[serde(default)]
    activity: Option<ActivityOut>,
}

#[derive(Default, Clone)]
pub struct SceneGateCounts {
    pub confident: i64,
    pub ambiguous: i64,
    pub unknown: i64,
}

impl SceneGateCounts {
    fn inc(&mut self, exit: &str) {
        match exit {
            "confident" => self.confident += 1,
            "ambiguous" => self.ambiguous += 1,
            _ => self.unknown += 1,
        }
    }
}

#[derive(Default, Clone)]
struct RowCounts {
    processed: i64,
    faces: i64,
    faces_too_small: i64,
    scenes: i64,
    ocr: i64,
    activities: i64,
    gates: SceneGateCounts,
}

struct AnalyzeRow {
    id: String,
    rel_path: String,
    ai_done_mask: i64,
    labels_locked: i64,
    media_kind: Option<String>,
    duration_ms: Option<i64>,
}

async fn pick_analyze_rows(
    state: &KernelState,
    library_id: &str,
    limit: i64,
    force: bool,
    need_mask: i64,
) -> Vec<AnalyzeRow> {
    let sql = format!(
        "select i.id,i.rel_path,i.ai_done_mask,i.labels_locked,i.media_kind,i.duration_ms
           from photo_items i
          where {} and i.in_trash=0 {}
          order by i.taken_at desc limit {limit}",
        if library_id.is_empty() {
            "1=1".to_string()
        } else {
            format!("i.library_id={}", q(library_id))
        },
        if force {
            String::new()
        } else {
            format!("and i.ai_skip_at=0 and (i.ai_done_mask & {need_mask}) <> {need_mask}")
        }
    );
    state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&sql)?;
            let rows = st.query_map([], |r| {
                Ok(AnalyzeRow {
                    id: r.get(0)?,
                    rel_path: r.get(1)?,
                    ai_done_mask: r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                    labels_locked: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    media_kind: r.get(4)?,
                    duration_ms: r.get(5)?,
                })
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default()
}

async fn extract_video_frame(
    state: &KernelState,
    abs: &str,
    duration_ms: Option<i64>,
) -> Option<PathBuf> {
    let bin = crate::video::ffmpeg_media::ffmpeg_bin_path().or_else(ffmpeg_path)?;
    let dir = state.data_dir.join("photo-ai-frames");
    tokio::fs::create_dir_all(&dir).await.ok()?;
    let out = dir.join(format!(
        "{}-{}.jpg",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let dur = duration_ms.unwrap_or(0).max(0) as f64 / 1000.0;
    let at = if dur > 0.0 { dur * 0.5 } else { 0.5 };
    let status = tokio::process::Command::new(&bin)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-ss",
            &format!("{at}"),
            "-i",
            abs,
            "-frames:v",
            "1",
            "-vf",
            "scale=960:-2",
            &out.to_string_lossy(),
        ])
        .status();
    let ok = match tokio::time::timeout(Duration::from_secs(20), status).await {
        Ok(Ok(s)) if s.success() => tokio::fs::metadata(&out)
            .await
            .map(|m| m.is_file() && m.len() > 0)
            .unwrap_or(false),
        _ => false,
    };
    if ok {
        Some(out)
    } else {
        let _ = tokio::fs::remove_file(&out).await;
        None
    }
}

async fn apply_failure(
    state: &KernelState,
    row: &AnalyzeRow,
    need_base: bool,
    do_ocr: bool,
    do_activity: bool,
    message: &str,
) -> Result<(), String> {
    let now = now_sec();
    if need_base {
        let msg: String = message.chars().take(200).collect();
        let id = q(&row.id);
        state
            .db
            .write(move |tx| {
                tx.execute(
                    &format!(
                        "update photo_items set ai_skip_at={now}, ai_skip_reason={} where id={id}",
                        q(&msg)
                    ),
                    [],
                )?;
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())?;
    } else {
        let gained = (if do_ocr { AI_DONE_OCR } else { 0 })
            | (if do_activity { AI_DONE_ACTIVITY } else { 0 });
        if gained != 0 {
            let id = q(&row.id);
            state
                .db
                .write(move |tx| {
                    tx.execute(
                        &format!(
                            "update photo_items set ai_done_mask = ai_done_mask | {gained} where id={id}"
                        ),
                        [],
                    )?;
                    Ok(())
                })
                .await
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

async fn process_analyze_row(
    state: &KernelState,
    cfg: &PhotoAiConfig,
    s: &Arc<Sidecar>,
    row: &AnalyzeRow,
    force: bool,
    want_ocr: bool,
    want_activity: bool,
    abs: &str,
    analyze_src: &str,
) -> Result<RowCounts, String> {
    let done_mask = row.ai_done_mask;
    let need_base = force || (done_mask & AI_DONE_BASE) == 0;
    let do_ocr = want_ocr && (force || (done_mask & AI_DONE_OCR) == 0);
    let do_activity = want_activity && (force || (done_mask & AI_DONE_ACTIVITY) == 0);
    let labels_locked = row.labels_locked == 1;
    let out_json = s
        .request(
            "analyze",
            json!({
                "src": analyze_src,
                "faces": need_base && cfg.face_enabled,
                "scenes": need_base && cfg.place_enabled,
                "embed": need_base,
                "ocr": do_ocr,
                "activity": do_activity,
            }),
            600_000,
        )
        .await?;
    let out: AnalyzeOut = serde_json::from_value(out_json).unwrap_or_default();
    let mut counts = RowCounts::default();
    let _ = abs;
    if force && need_base {
        let id = q(&row.id);
        state
            .db
            .write(move |tx| {
                tx.execute(&format!("delete from photo_faces where photo_id={id}"), [])?;
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())?;
    }
    if need_base && cfg.face_enabled {
        let mut used: HashSet<String> = HashSet::new();
        for face in &out.faces {
            let iw = face.img_width.unwrap_or(0.0);
            if let Some(b) = &face.box_rect {
                if iw > 0.0 && b.width / iw < face_min_width_ratio() {
                    counts.faces_too_small += 1;
                    continue;
                }
            }
            let emb: Vec<f32> = face.emb.iter().map(|x| *x as f32).collect();
            let mut emb512 = emb.clone();
            emb512.resize(EMB_DIM, 0.0);
            let quality = face.quality.unwrap_or_else(|| (face.score * 100.0).round());
            let box_rect = face.box_rect.as_ref().map(|b| FaceBox {
                left: b.left,
                top: b.top,
                width: b.width,
                height: b.height,
                img_width: face.img_width,
                img_height: face.img_height,
            });
            let pose_yaw = face.pose.as_ref().and_then(|p| p.yaw);
            let pose_roll = face.pose.as_ref().and_then(|p| p.roll);
            let pose_iod = face.pose.as_ref().and_then(|p| p.iod);
            let input = AssignInput {
                quality,
                score: Some(face.score),
                pose_yaw,
                pose_roll,
                pose_iod,
                box_rect,
            };
            if assign_cluster(state, &emb512, &row.id, input, &mut used)
                .await?
                .is_some()
            {
                counts.faces += 1;
            }
        }
    }
    let now = now_sec();
    if need_base && cfg.place_enabled && !labels_locked && !out.scenes.is_empty() {
        let top = &out.scenes[0];
        let id = q(&row.id);
        let label = q(&top.label);
        let score = top.score;
        state
            .db
            .write(move |tx| {
                tx.execute(
                    &format!(
                        "insert into photo_scenes (photo_id,label,score,updated_at) values ({id},{label},{score},{now})
                         on conflict(photo_id) do update set label=excluded.label, score=excluded.score, updated_at=excluded.updated_at"
                    ),
                    [],
                )?;
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())?;
        counts.scenes += 1;
    }
    if need_base && out.scene_gate.is_some() && !labels_locked {
        let exit = out
            .scene_gate
            .as_ref()
            .map(|g| g.exit.clone())
            .unwrap_or_else(|| "unknown".into());
        let id_c = row.id.clone();
        let scenes = out.scenes.clone();
        let exit_c = exit.clone();
        state
            .db
            .write(move |tx| {
                tx.execute(
                    &format!("delete from photo_scene_tags where photo_id={}", q(&id_c)),
                    [],
                )?;
                for sc in &scenes {
                    tx.execute(
                        &format!(
                            "insert into photo_scene_tags (photo_id,label,score,gate,updated_at)
                             values ({},{},{},{},?1)
                             on conflict(photo_id,label) do update set score=excluded.score, gate=excluded.gate, updated_at=excluded.updated_at",
                            q(&id_c),
                            q(&sc.label),
                            sc.score,
                            q(&exit_c)
                        ),
                        rusqlite::params![now],
                    )?;
                }
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())?;
        counts.gates.inc(&exit);
    }
    if need_base && out.embedding.len() == EMB_DIM {
        let vec_f: Vec<f32> = out.embedding.iter().map(|x| *x as f32).collect();
        let buf = to_buffer(&vec_f);
        let row_id = row.id.clone();
        state
            .db
            .write(move |tx| {
                tx.execute(
                    "insert into photo_embeddings (photo_id,dim,vec,updated_at) values (?1,?2,?3,?4)
                     on conflict(photo_id) do update set dim=excluded.dim, vec=excluded.vec, updated_at=excluded.updated_at",
                    rusqlite::params![row_id, EMB_DIM as i64, buf, now],
                )?;
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())?;
        super::photo_vector::invalidate_photo_vector_index();
    }
    if do_ocr {
        if let Some(ocr) = &out.ocr {
            let text = ocr.text.clone().unwrap_or_default().trim().to_string();
            if !text.is_empty() {
                let id = q(&row.id);
                let t = q(&text);
                state
                    .db
                    .write(move |tx| {
                        tx.execute(
                            &format!(
                                "insert into photo_ocr (photo_id,text,updated_at) values ({id},{t},{now})
                                 on conflict(photo_id) do update set text=excluded.text, updated_at=excluded.updated_at"
                            ),
                            [],
                        )?;
                        Ok(())
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                counts.ocr += 1;
            }
        }
    }
    if do_activity && out.activity.is_some() && !labels_locked {
        if force {
            let id = q(&row.id);
            state
                .db
                .write(move |tx| {
                    tx.execute(
                        &format!("delete from photo_activities where photo_id={id}"),
                        [],
                    )?;
                    Ok(())
                })
                .await
                .map_err(|e| e.to_string())?;
        }
        let act = out.activity.as_ref().unwrap();
        if act.has_activity && !act.labels.is_empty() {
            for l in &act.labels {
                let id = q(&row.id);
                let label = q(&l.label);
                let score = l.score;
                state
                    .db
                    .write(move |tx| {
                        tx.execute(
                            &format!(
                                "insert into photo_activities (photo_id,label,score,updated_at) values ({id},{label},{score},{now})
                                 on conflict(photo_id,label) do update set score=excluded.score, updated_at=excluded.updated_at"
                            ),
                            [],
                        )?;
                        Ok(())
                    })
                    .await
                    .map_err(|e| e.to_string())?;
            }
            counts.activities += act.labels.len() as i64;
        }
    }
    counts.processed = 1;
    let gained = (if need_base { AI_DONE_BASE } else { 0 })
        | (if do_ocr { AI_DONE_OCR } else { 0 })
        | (if do_activity { AI_DONE_ACTIVITY } else { 0 });
    let id = q(&row.id);
    if force {
        state
            .db
            .write(move |tx| {
                tx.execute(
                    &format!(
                        "update photo_items set ai_done_mask={gained}, ai_skip_at=0, ai_skip_reason=null where id={id}"
                    ),
                    [],
                )?;
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())?;
    } else if gained != 0 {
        state
            .db
            .write(move |tx| {
                tx.execute(
                    &format!(
                        "update photo_items set ai_done_mask = ai_done_mask | {gained} where id={id}"
                    ),
                    [],
                )?;
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(counts)
}

#[derive(Default, Clone)]
pub struct BatchOut {
    pub processed: i64,
    pub skipped: i64,
    pub faces: i64,
    pub faces_too_small: i64,
    pub scenes: i64,
    pub ocr: i64,
    pub activities: i64,
    pub remaining: i64,
    pub scene_gates: SceneGateCounts,
}

impl BatchOut {
    pub fn to_json(&self) -> Value {
        json!({
            "processed": self.processed,
            "skipped": self.skipped,
            "faces": self.faces,
            "facesTooSmall": self.faces_too_small,
            "scenes": self.scenes,
            "ocr": self.ocr,
            "activities": self.activities,
            "remaining": self.remaining,
            "sceneGates": {
                "confident": self.scene_gates.confident,
                "ambiguous": self.scene_gates.ambiguous,
                "unknown": self.scene_gates.unknown,
            },
        })
    }
}

pub async fn run_analyze_batch(
    state: &KernelState,
    library_id: &str,
    limit_raw: i64,
    force: bool,
    want_ocr_opt: Option<bool>,
    want_activity_opt: Option<bool>,
) -> Result<BatchOut, String> {
    let cfg = ai_config(state);
    let limit = if limit_raw <= 0 {
        10
    } else {
        limit_raw.min(200)
    };
    let want_ocr = want_ocr_opt.unwrap_or(cfg.ocr_enabled) && cfg.ocr_enabled;
    let want_activity = want_activity_opt.unwrap_or(cfg.activity_enabled) && cfg.activity_enabled;
    let need_mask = AI_DONE_BASE
        | if want_ocr { AI_DONE_OCR } else { 0 }
        | if want_activity { AI_DONE_ACTIVITY } else { 0 };
    note_ai_job("face");
    note_ai_job("place");
    note_ai_job("clip");
    if want_ocr {
        note_ai_job("ocr");
    }
    if want_activity {
        note_ai_job("activity");
    }
    let rows = pick_analyze_rows(state, library_id, limit, force, need_mask).await;
    let s = ensure_sidecar(state).await?;
    let root = crate::files::fs_root::files_root();
    let mut out = BatchOut::default();
    let mut row_ids: Vec<String> = Vec::new();
    for row in &rows {
        row_ids.push(row.id.clone());
        let abs = crate::files::fs_root::resolve_any_path(&root, Some(&row.rel_path))
            .unwrap_or_else(|_| row.rel_path.clone());
        if !std::path::Path::new(&abs).exists() {
            out.skipped += 1;
            continue;
        }
        let need_base = force || (row.ai_done_mask & AI_DONE_BASE) == 0;
        let do_ocr = want_ocr && (force || (row.ai_done_mask & AI_DONE_OCR) == 0);
        let do_activity = want_activity && (force || (row.ai_done_mask & AI_DONE_ACTIVITY) == 0);
        let is_video = row.media_kind.as_deref() == Some("video");
        let mut analyze_src = abs.clone();
        let mut frame_cleanup: Option<PathBuf> = None;
        if is_video {
            match extract_video_frame(state, &abs, row.duration_ms).await {
                Some(path) => {
                    analyze_src = path.to_string_lossy().to_string();
                    frame_cleanup = Some(path);
                }
                None => {
                    let now = now_sec();
                    let id = q(&row.id);
                    let _ = state
                        .db
                        .write(move |tx| {
                            tx.execute(
                                &format!(
                                    "update photo_items set ai_skip_at={now}, ai_skip_reason='video frame extract failed' where id={id}"
                                ),
                                [],
                            )?;
                            Ok(())
                        })
                        .await;
                    tracing::warn!(photo_id = %row.id, path = %row.rel_path, "photo.ai skipped: video frame extract failed");
                    out.skipped += 1;
                    continue;
                }
            }
        }
        let res = match AssertUnwindSafe(process_analyze_row(
            state,
            &cfg,
            &s,
            row,
            force,
            want_ocr,
            want_activity,
            &abs,
            &analyze_src,
        ))
        .catch_unwind()
        .await
        {
            Ok(r) => r,
            Err(payload) => {
                let detail = if let Some(s) = payload.downcast_ref::<&str>() {
                    (*s).to_string()
                } else if let Some(s) = payload.downcast_ref::<String>() {
                    s.clone()
                } else {
                    "unknown panic".to_string()
                };
                let msg = format!("photo-ai panic: {detail}");
                tracing::error!(photo_id = %row.id, path = %row.rel_path, error = %msg, "photo.ai row panicked");
                Err(msg)
            }
        };
        if let Some(p) = frame_cleanup {
            let _ = tokio::fs::remove_file(p).await;
        }
        match res {
            Ok(c) => {
                out.processed += c.processed;
                out.faces += c.faces;
                out.faces_too_small += c.faces_too_small;
                out.scenes += c.scenes;
                out.ocr += c.ocr;
                out.activities += c.activities;
                out.scene_gates.confident += c.gates.confident;
                out.scene_gates.ambiguous += c.gates.ambiguous;
                out.scene_gates.unknown += c.gates.unknown;
            }
            Err(msg) => {
                tracing::warn!(photo_id = %row.id, path = %row.rel_path, error = %msg, "photo.ai analyze failed; skipped");
                let _ = apply_failure(state, row, need_base, do_ocr, do_activity, &msg).await;
                out.skipped += 1;
            }
        }
    }
    if !row_ids.is_empty() {
        let ids = row_ids.clone();
        let _ = state
            .db
            .write(move |tx| Ok(apply_album_rules_for_items(tx, &ids)?))
            .await;
    }
    let remaining: i64 = state
        .db
        .read(move |conn| {
            Ok(conn.query_row(
                &format!(
                    "select count(*) from photo_items i
                      where i.in_trash=0 and i.ai_skip_at=0 and (i.ai_done_mask & {need_mask}) <> {need_mask}"
                ),
                [],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap_or(0);
    clear_ai_job("face");
    clear_ai_job("place");
    clear_ai_job("clip");
    if want_ocr {
        clear_ai_job("ocr");
    }
    if want_activity {
        clear_ai_job("activity");
    }
    out.remaining = remaining;
    Ok(out)
}

fn ai_error(message: &str) -> ApiError {
    ApiError::code(ErrorCode::AiUnavailable, message)
}

fn body_num(body: &Value, key: &str) -> Option<f64> {
    js_num(body.get(key))
}

fn body_bool(body: &Value, key: &str) -> bool {
    matches!(body.get(key), Some(Value::Bool(true)))
}

pub async fn ai_analyze(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    if !ai_available() {
        return error_response(&ai_error("缺少模型 / ffmpeg / AI 运行库"), &rid);
    }
    if ffmpeg_path().is_none() {
        return error_response(&ai_error("ffmpeg 不可用"), &rid);
    }
    let cfg = ai_config(&state);
    if cfg.paused {
        return error_response(&ai_error("AI 任务已暂停"), &rid);
    }
    let library_id = str_of(body.get("libraryId"));
    let limit = body_num(&body, "limit").unwrap_or(10.0) as i64;
    let force = body_bool(&body, "force");
    // Fastify/AJV useDefaults=true：缺省 ocr/activity 会被填成 false，原样跟随解析结果
    let want_ocr = Some(body_bool(&body, "ocr"));
    let want_activity = Some(body_bool(&body, "activity"));
    match run_analyze_batch(&state, &library_id, limit, force, want_ocr, want_activity).await {
        Ok(r) => json_ok(r.to_json()),
        Err(e) => error_response(&ApiError::internal(e), &rid),
    }
}

pub async fn ai_scan(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    if !ai_available() {
        return error_response(&ai_error("缺少模型 / ffmpeg / AI 运行库"), &rid);
    }
    let cfg = ai_config(&state);
    if cfg.paused {
        return error_response(&ai_error("AI 任务已暂停"), &rid);
    }
    let raw = body_num(&body, "limit")
        .filter(|x| *x != 0.0)
        .unwrap_or(50.0);
    let limit = (raw as i64).clamp(1, 200);
    // Fastify/AJV useDefaults=true：缺省 ocr/activity 填 false
    let ocr = body_bool(&body, "ocr");
    let activity = body_bool(&body, "activity");
    let payload = json!({
        "force": body_bool(&body, "force"),
        "ocr": ocr,
        "activity": activity,
        "limit": limit,
    });
    match state
        .queue
        .enqueue_if_idle("photo.ai.scan", &payload, None, None)
        .await
    {
        Ok((id, reused)) => json_ok(json!({"jobId": id, "reused": reused})),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

struct PendingRow {
    id: String,
    rel_path: String,
    media_kind: Option<String>,
    duration_ms: Option<i64>,
}

async fn pick_pending_simple(
    state: &KernelState,
    library_id: &str,
    limit: i64,
    force: bool,
    exists_sql: &str,
) -> Vec<PendingRow> {
    let sql = format!(
        "select i.id,i.rel_path,i.media_kind,i.duration_ms from photo_items i
          where {} and i.in_trash=0 {}
          order by i.taken_at desc limit {limit}",
        if library_id.is_empty() {
            "1=1".to_string()
        } else {
            format!("i.library_id={}", q(library_id))
        },
        if force {
            String::new()
        } else {
            exists_sql.to_string()
        }
    );
    state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&sql)?;
            let rows = st.query_map([], |r| {
                Ok(PendingRow {
                    id: r.get(0)?,
                    rel_path: r.get(1)?,
                    media_kind: r.get(2)?,
                    duration_ms: r.get(3)?,
                })
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default()
}

pub async fn ai_ocr(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    if !ai_available() {
        return error_response(&ai_error("缺少模型 / ffmpeg / AI 运行库"), &rid);
    }
    let cfg = ai_config(&state);
    if cfg.paused {
        return error_response(&ai_error("AI 任务已暂停"), &rid);
    }
    if !cfg.ocr_enabled {
        return error_response(&ai_error("OCR 已在 AI 设置中关闭"), &rid);
    }
    note_ai_job("ocr");
    let library_id = str_of(body.get("libraryId"));
    let raw = body_num(&body, "limit")
        .filter(|x| *x != 0.0)
        .unwrap_or(10.0);
    let limit = (raw as i64).min(200);
    let force = body_bool(&body, "force");
    let rows = pick_pending_simple(
        &state,
        &library_id,
        limit,
        force,
        "and not exists (select 1 from photo_ocr o where o.photo_id=i.id)",
    )
    .await;
    let s = match ensure_sidecar(&state).await {
        Ok(s) => s,
        Err(e) => return error_response(&ApiError::internal(e), &rid),
    };
    let root = crate::files::fs_root::files_root();
    let mut processed = 0i64;
    let mut skipped = 0i64;
    let mut ocr_count = 0i64;
    for row in &rows {
        let abs = crate::files::fs_root::resolve_any_path(&root, Some(&row.rel_path))
            .unwrap_or_else(|_| row.rel_path.clone());
        if !std::path::Path::new(&abs).exists() {
            skipped += 1;
            continue;
        }
        let mut src = abs.clone();
        let mut cleanup: Option<PathBuf> = None;
        if row.media_kind.as_deref() == Some("video") {
            match extract_video_frame(&state, &abs, row.duration_ms).await {
                Some(p) => {
                    src = p.to_string_lossy().to_string();
                    cleanup = Some(p);
                }
                None => {
                    skipped += 1;
                    continue;
                }
            }
        }
        let res = s.request("ocr", json!({"src": src}), 600_000).await;
        if let Some(p) = cleanup {
            let _ = tokio::fs::remove_file(p).await;
        }
        match res {
            Ok(v) => {
                let text = v
                    .get("text")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if !text.is_empty() {
                    let id = q(&row.id);
                    let t = q(&text);
                    let now = now_sec();
                    let _ = state
                        .db
                        .write(move |tx| {
                            tx.execute(
                                &format!(
                                    "insert into photo_ocr (photo_id,text,updated_at) values ({id},{t},{now})
                                     on conflict(photo_id) do update set text=excluded.text, updated_at=excluded.updated_at"
                                ),
                                [],
                            )?;
                            Ok(())
                        })
                        .await;
                    ocr_count += 1;
                }
                processed += 1;
            }
            Err(_) => skipped += 1,
        }
    }
    let remaining: i64 = state
        .db
        .read(|conn| {
            Ok(conn.query_row(
                "select count(*) from photo_items i where i.in_trash=0 and not exists (select 1 from photo_ocr o where o.photo_id=i.id)",
                [],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap_or(0);
    clear_ai_job("ocr");
    json_ok(json!({
        "processed": processed,
        "skipped": skipped,
        "faces": 0,
        "scenes": 0,
        "ocr": ocr_count,
        "activities": 0,
        "remaining": remaining,
    }))
}

pub async fn ai_activities(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    if !ai_available() {
        return error_response(&ai_error("缺少模型 / ffmpeg / AI 运行库"), &rid);
    }
    let cfg = ai_config(&state);
    if cfg.paused {
        return error_response(&ai_error("AI 任务已暂停"), &rid);
    }
    if !cfg.activity_enabled {
        return error_response(&ai_error("活动识别已在 AI 设置中关闭"), &rid);
    }
    note_ai_job("activity");
    let library_id = str_of(body.get("libraryId"));
    let raw = body_num(&body, "limit")
        .filter(|x| *x != 0.0)
        .unwrap_or(10.0);
    let limit = (raw as i64).min(200);
    let force = body_bool(&body, "force");
    let rows = pick_pending_simple(
        &state,
        &library_id,
        limit,
        force,
        "and not exists (select 1 from photo_activities a where a.photo_id=i.id)",
    )
    .await;
    let s = match ensure_sidecar(&state).await {
        Ok(s) => s,
        Err(e) => return error_response(&ApiError::internal(e), &rid),
    };
    let root = crate::files::fs_root::files_root();
    let mut processed = 0i64;
    let mut skipped = 0i64;
    let mut activity_count = 0i64;
    for row in &rows {
        let abs = crate::files::fs_root::resolve_any_path(&root, Some(&row.rel_path))
            .unwrap_or_else(|_| row.rel_path.clone());
        if !std::path::Path::new(&abs).exists() {
            skipped += 1;
            continue;
        }
        let mut src = abs.clone();
        let mut cleanup: Option<PathBuf> = None;
        if row.media_kind.as_deref() == Some("video") {
            match extract_video_frame(&state, &abs, row.duration_ms).await {
                Some(p) => {
                    src = p.to_string_lossy().to_string();
                    cleanup = Some(p);
                }
                None => {
                    skipped += 1;
                    continue;
                }
            }
        }
        let res = s.request("activity", json!({"src": src}), 600_000).await;
        if let Some(p) = cleanup {
            let _ = tokio::fs::remove_file(p).await;
        }
        match res {
            Ok(v) => {
                if force {
                    let id = q(&row.id);
                    let _ = state
                        .db
                        .write(move |tx| {
                            tx.execute(
                                &format!("delete from photo_activities where photo_id={id}"),
                                [],
                            )?;
                            Ok(())
                        })
                        .await;
                }
                let has = v
                    .get("hasActivity")
                    .and_then(|x| x.as_bool())
                    .unwrap_or(false);
                let labels = v
                    .get("labels")
                    .and_then(|x| x.as_array())
                    .cloned()
                    .unwrap_or_default();
                if has && !labels.is_empty() {
                    let now = now_sec();
                    for l in &labels {
                        let label = l
                            .get("label")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string();
                        if label.is_empty() {
                            continue;
                        }
                        let score = l.get("score").and_then(|x| x.as_f64()).unwrap_or(0.0);
                        let id = q(&row.id);
                        let lab = q(&label);
                        let _ = state
                            .db
                            .write(move |tx| {
                                tx.execute(
                                    &format!(
                                        "insert into photo_activities (photo_id,label,score,updated_at)
                                         values ({id},{lab},{score},{now})
                                         on conflict(photo_id,label) do update set score=excluded.score, updated_at=excluded.updated_at"
                                    ),
                                    [],
                                )?;
                                Ok(())
                            })
                            .await;
                    }
                    activity_count += labels.len() as i64;
                }
                processed += 1;
            }
            Err(_) => skipped += 1,
        }
    }
    let remaining: i64 = state
        .db
        .read(|conn| {
            Ok(conn.query_row(
                "select count(*) from photo_items i where i.in_trash=0 and not exists (select 1 from photo_activities a where a.photo_id=i.id)",
                [],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap_or(0);
    clear_ai_job("activity");
    json_ok(json!({
        "processed": processed,
        "skipped": skipped,
        "faces": 0,
        "scenes": 0,
        "ocr": 0,
        "activities": activity_count,
        "remaining": remaining,
    }))
}

// ------------------------------------------------------------------ read views

pub struct SummaryCache;
fn summary_cache() -> &'static Mutex<HashMap<String, (Instant, Value)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, Value)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_summary(key: &str) -> Option<Value> {
    let guard = summary_cache().lock().ok()?;
    guard
        .get(key)
        .filter(|(at, _)| at.elapsed() < Duration::from_secs(30))
        .map(|(_, v)| v.clone())
}

fn save_summary(key: &str, data: &Value) {
    if let Ok(mut guard) = summary_cache().lock() {
        if guard.len() > 16 {
            guard.clear();
        }
        guard.insert(key.to_string(), (Instant::now(), data.clone()));
    }
}

fn query_str(query: &Map<String, Value>, key: &str) -> String {
    match query.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(v) => str_of(Some(v)),
        None => String::new(),
    }
}

fn query_num(query: &Map<String, Value>, key: &str) -> Option<f64> {
    match query.get(key) {
        Some(Value::String(s)) => s.trim().parse::<f64>().ok().filter(|x| x.is_finite()),
        _ => js_num(query.get(key)),
    }
}

fn query_true(query: &Map<String, Value>, key: &str) -> bool {
    matches!(query.get(key), Some(Value::Bool(true)))
        || matches!(query.get(key), Some(Value::String(s)) if s == "true" || s == "1")
}

pub async fn activities_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = crate::video::uid_of(&req);
    let query = parse_query(req.uri().query());
    let label = query_str(&query, "label");
    let limit = query_num(&query, "limit")
        .filter(|x| *x != 0.0 && x.is_finite())
        .unwrap_or(60.0)
        .min(200.0) as i64;
    let sql = format!(
        "select i.id, i.rel_path, i.taken_at, a.score
           from photo_activities a join photo_items i on i.id=a.photo_id
          where a.label={} and a.score >= 0.078 and {} and {}
          order by i.taken_at desc limit {limit}",
        q(&label),
        not_trashed("i", &uid),
        crate::photo::state::owner_scope("i", &uid)
    );
    let items = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&sql)?;
            let rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, f64>(3)?,
                ))
            })?;
            let mut out = Vec::new();
            for r in rows {
                let (id, path, taken, score) = r?;
                out.push(json!({"id": id, "path": path, "takenAt": taken, "score": score}));
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    json_ok(json!({"items": items}))
}

pub async fn activities_summary(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = crate::video::uid_of(&req);
    let key = format!("activities|{uid}");
    if let Some(v) = cached_summary(&key) {
        return json_ok(v);
    }
    let lib_ids = library_ids_of(&state, &uid).await;
    let sql = format!(
        "with vis as (
           select a.label, a.photo_id, i.rel_path, i.taken_at
             from photo_activities a join photo_items i on i.id=a.photo_id
            where a.score >= 0.078 and i.library_id in {} and {}
         ),
         ranked as (
           select label, photo_id, rel_path,
                  row_number() over (partition by label order by taken_at desc) as rn
             from vis
         )
         select label, count(*) as n,
                max(case when rn=1 then photo_id end) as cover_id,
                max(case when rn=1 then rel_path end) as cover_path
           from ranked group by label order by n desc limit 100",
        in_list(&lib_ids),
        not_trashed("i", &uid)
    );
    let result = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&sql)?;
            let rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            })?;
            let mut items = Vec::new();
            for r in rows {
                let (label, n, cover_id, cover_path) = r?;
                items.push(json!({
                    "label": label,
                    "count": n,
                    "coverId": cover_id,
                    "coverPath": cover_path,
                }));
            }
            Ok(json!({"items": items}))
        })
        .await
        .unwrap_or_else(|_| json!({"items": []}));
    save_summary(&key, &result);
    json_ok(result)
}

pub async fn scenes_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = crate::video::uid_of(&req);
    let query = parse_query(req.uri().query());
    let label = query_str(&query, "label");
    let limit = query_num(&query, "limit")
        .filter(|x| *x != 0.0 && x.is_finite())
        .unwrap_or(60.0)
        .min(200.0) as i64;
    let sql = format!(
        "select i.id, i.rel_path, i.taken_at, s.score
           from photo_scenes s join photo_items i on i.id=s.photo_id
          where s.label={} and {} and {}
          order by i.taken_at desc limit {limit}",
        q(&label),
        not_trashed("i", &uid),
        crate::photo::state::owner_scope("i", &uid)
    );
    let items = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&sql)?;
            let rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, f64>(3)?,
                ))
            })?;
            let mut out = Vec::new();
            for r in rows {
                let (id, path, taken, score) = r?;
                out.push(json!({"id": id, "path": path, "takenAt": taken, "score": score}));
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    json_ok(json!({"items": items}))
}

pub async fn scenes_summary(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = crate::video::uid_of(&req);
    let key = format!("scenes|{uid}");
    if let Some(v) = cached_summary(&key) {
        return json_ok(v);
    }
    let lib_ids = library_ids_of(&state, &uid).await;
    let sql = format!(
        "select s.label, count(*) as n from photo_scenes s join photo_items i on i.id=s.photo_id
          where {} and i.library_id in {} group by s.label order by n desc limit 100",
        not_trashed("i", &uid),
        in_list(&lib_ids)
    );
    let result = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&sql)?;
            let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
            let mut items = Vec::new();
            for r in rows {
                let (label, count) = r?;
                items.push(json!({"label": label, "count": count}));
            }
            Ok(json!({"items": items}))
        })
        .await
        .unwrap_or_else(|_| json!({"items": []}));
    save_summary(&key, &result);
    json_ok(result)
}

pub async fn scene_tags_summary(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = crate::video::uid_of(&req);
    let key = format!("scene-tags|{uid}");
    if let Some(v) = cached_summary(&key) {
        return json_ok(v);
    }
    let lib_ids = library_ids_of(&state, &uid).await;
    let sql = format!(
        "with vis as (
           select t.label, t.photo_id, t.gate, t.score, i.rel_path, i.taken_at
             from photo_scene_tags t join photo_items i on i.id=t.photo_id
            where i.library_id in {} and {}
         ),
         ranked as (
           select label, photo_id, rel_path, gate,
                  row_number() over (partition by label order by taken_at desc, score desc) as rn
             from vis
         )
         select label, count(*) as n,
                sum(case when gate='confident' then 1 else 0 end) as confident,
                max(case when rn=1 then photo_id end) as cover_id,
                max(case when rn=1 then rel_path end) as cover_path
           from ranked group by label order by n desc limit 120",
        in_list(&lib_ids),
        not_trashed("i", &uid)
    );
    let result = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&sql)?;
            let rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                ))
            })?;
            let mut items = Vec::new();
            for r in rows {
                let (label, n, confident, cover_id, cover_path) = r?;
                let c = confident.unwrap_or(0);
                items.push(json!({
                    "label": label,
                    "count": n,
                    "confident": c,
                    "ambiguous": (n - c).max(0),
                    "coverId": cover_id,
                    "coverPath": cover_path,
                }));
            }
            Ok(json!({"items": items}))
        })
        .await
        .unwrap_or_else(|_| json!({"items": []}));
    save_summary(&key, &result);
    json_ok(result)
}

pub async fn scene_tags_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = crate::video::uid_of(&req);
    let query = parse_query(req.uri().query());
    let label = query_str(&query, "label").trim().to_string();
    let limit = query_num(&query, "limit")
        .filter(|x| *x != 0.0 && x.is_finite())
        .unwrap_or(120.0)
        .clamp(1.0, 500.0) as i64;
    if label.is_empty() {
        return json_ok(json!({"label": "", "items": []}));
    }
    let only_conf = query_true(&query, "onlyConfident");
    let sql = format!(
        "select i.id, i.rel_path, i.taken_at, t.score, t.gate
           from photo_scene_tags t join photo_items i on i.id=t.photo_id
          where t.label={} and {} and {}
            {}
          order by t.score desc limit {limit}",
        q(&label),
        not_trashed("i", &uid),
        crate::photo::state::owner_scope("i", &uid),
        if only_conf {
            "and t.gate='confident'"
        } else {
            ""
        }
    );
    let items = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&sql)?;
            let rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<f64>>(3)?.unwrap_or(0.0),
                    r.get::<_, Option<String>>(4)?,
                ))
            })?;
            let mut out = Vec::new();
            for r in rows {
                let (id, path, taken, score, gate) = r?;
                out.push(
                    json!({"id": id, "path": path, "takenAt": taken, "score": score, "gate": gate}),
                );
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    json_ok(json!({"label": label, "items": items}))
}

pub async fn scene_tags_photo(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = crate::video::uid_of(&req);
    let query = parse_query(req.uri().query());
    let id = query_str(&query, "id").trim().to_string();
    if id.is_empty() {
        return json_ok(json!({"label": "", "items": []}));
    }
    let sql = format!(
        "select t.label, t.score, t.gate, i.rel_path, i.taken_at
           from photo_scene_tags t join photo_items i on i.id=t.photo_id
          where t.photo_id={} and {} and {}
          order by t.score desc limit 20",
        q(&id),
        not_trashed("i", &uid),
        crate::photo::state::owner_scope("i", &uid)
    );
    let id_c = id.clone();
    let items = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&sql)?;
            let rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<f64>>(1)?.unwrap_or(0.0),
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })?;
            let mut out = Vec::new();
            for r in rows {
                let (label, score, gate, path, taken) = r?;
                out.push(json!({
                    "id": id_c,
                    "path": path,
                    "takenAt": taken,
                    "score": score,
                    "gate": gate,
                    "label": label,
                }));
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    json_ok(json!({"label": "", "items": items}))
}

pub async fn similar(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = crate::video::uid_of(&req);
    let query = parse_query(req.uri().query());
    let id = query_str(&query, "id");
    let limit = query_num(&query, "limit")
        .filter(|x| *x != 0.0 && x.is_finite())
        .unwrap_or(12.0)
        .min(100.0) as i64;
    let limit_n = limit.max(1) as usize;
    let min_score = query_num(&query, "minScore").map(|x| x.clamp(0.0, 1.0));
    let base: Option<Vec<u8>> = {
        let id_c = id.clone();
        state
            .db
            .read(move |conn| {
                Ok(conn
                    .query_row(
                        &format!(
                            "select vec from photo_embeddings where photo_id={}",
                            q(&id_c)
                        ),
                        [],
                        |r| r.get::<_, Vec<u8>>(0),
                    )
                    .ok())
            })
            .await
            .unwrap_or(None)
    };
    let Some(base_bytes) = base else {
        return error_response(&ApiError::not_found("embedding not found"), &rid);
    };
    let base_vec = super::faces::from_buffer(&base_bytes);
    let lib_ids = library_ids_of(&state, &uid).await;
    if lib_ids.is_empty() {
        return json_ok(json!({"items": []}));
    }
    let lib_in = in_list(&lib_ids);
    let exclude_id = id.clone();
    // 内存常驻索引只负责打分，权限/回收站过滤放在回表；候选不够就扩大 k 重试（对齐 TS vector-index 流程）。
    let mut scored: Vec<(String, f64)> = Vec::new();
    let mut want = (limit.max(1) * 20).clamp(200, 20_000) as usize;
    for _attempt in 0..4 {
        let (hits, scanned) =
            super::photo_vector::search_photo_vectors(&state, &base_vec, want, &exclude_id).await;
        let cand: Vec<(String, f64)> = hits
            .into_iter()
            .filter(|h| min_score.map(|m| h.score >= m).unwrap_or(true))
            .map(|h| (h.photo_id, h.score))
            .collect();
        if cand.is_empty() {
            return json_ok(json!({"items": []}));
        }
        let cand_ids: Vec<String> = cand.iter().map(|x| x.0.clone()).collect();
        let uid_c = uid.clone();
        let lib_in_c = lib_in.clone();
        let ok_ids: HashSet<String> = state
            .db
            .read(move |conn| {
                let sql = format!(
                    "select i.id from photo_items i
                      where i.id in {} and {} and i.library_id in {lib_in_c}",
                    in_list(&cand_ids),
                    not_trashed("i", &uid_c)
                );
                let mut st = conn.prepare(&sql)?;
                let mapped = st.query_map([], |r| r.get::<_, String>(0))?;
                let mut out = HashSet::new();
                for r in mapped {
                    out.insert(r?);
                }
                Ok(out)
            })
            .await
            .unwrap_or_default();
        scored = cand
            .into_iter()
            .filter(|(pid, _)| ok_ids.contains(pid))
            .take(limit_n)
            .collect();
        if scored.len() >= limit_n || want >= scanned {
            break;
        }
        want = scanned.min(want.saturating_mul(4));
    }
    if scored.is_empty() {
        return json_ok(json!({"items": []}));
    }
    let ids: Vec<String> = scored.iter().map(|x| x.0.clone()).collect();
    let sql = format!(
        "select id, rel_path, taken_at from photo_items where id in {}",
        in_list(&ids)
    );
    let photos_items = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let by_id: HashMap<String, (String, i64)> = photos_items
        .into_iter()
        .map(|(id, path, taken)| (id, (path, taken)))
        .collect();
    let items: Vec<Value> = scored
        .into_iter()
        .filter_map(|(pid, score)| {
            by_id.get(&pid).map(
                |(path, taken)| json!({"id": pid, "path": path, "takenAt": taken, "score": score}),
            )
        })
        .collect();
    json_ok(json!({"items": items}))
}

async fn library_ids_of(state: &KernelState, uid: &str) -> Vec<String> {
    let uid_c = uid.to_string();
    state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&format!(
                "select id from photo_library_scope where owner_id={}",
                q(&uid_c)
            ))?;
            let rows = st.query_map([], |r| r.get::<_, String>(0))?;
            Ok(rows.filter_map(|x| x.ok()).collect::<Vec<String>>())
        })
        .await
        .unwrap_or_default()
}

pub fn register_task(state: &Arc<KernelState>) {
    let st = state.clone();
    if let Err(e) = state.queue.register(
        "photo.ai.scan",
        Arc::new(FnHandler(move |payload: Value, ctx: TaskContext| {
            let st = st.clone();
            async move {
                let opts = payload.as_object().cloned().unwrap_or_default();
                let force = matches!(opts.get("force"), Some(Value::Bool(true)));
                let limit_raw = opts.get("limit").and_then(|v| v.as_f64()).unwrap_or(50.0) as i64;
                let want_ocr = opts.get("ocr").and_then(|v| v.as_bool());
                let want_activity = opts.get("activity").and_then(|v| v.as_bool());
                let mut processed = 0i64;
                let mut total = -1i64;
                for _ in 0..100000 {
                    if ctx.is_canceled().await {
                        break;
                    }
                    if ai_config(&st).paused {
                        ctx.log("info", "AI 任务已暂停，停止本轮", None);
                        break;
                    }
                    let res = run_analyze_batch(
                        &st,
                        "",
                        if limit_raw > 0 { limit_raw } else { 50 },
                        force,
                        want_ocr,
                        want_activity,
                    )
                    .await
                    .map_err(|e| format!("photo.ai.scan failed: {e:?}"))?;
                    processed += res.processed;
                    if total < 0 {
                        total = res.processed + res.remaining;
                    }
                    let done = (total - res.remaining).max(0);
                    let pct = if total > 0 {
                        ((done as f64 / total as f64) * 100.0).min(100.0).floor()
                    } else {
                        0.0
                    };
                    ctx.progress(pct, Some(done), Some(total)).await;
                    ctx.log(
                        "info",
                        &format!(
                            "AI 批次完成 processed={} remaining={}",
                            res.processed, res.remaining
                        ),
                        None,
                    );
                    if res.processed <= 0 || res.remaining <= 0 {
                        break;
                    }
                }
                Ok(json!({"processed": processed}))
            }
        })),
        false,
    ) {
        tracing::warn!(error = %e, "register photo.ai.scan failed");
    }
}

pub async fn enqueue_scan_once(
    state: &KernelState,
    force: bool,
    limit: Option<i64>,
) -> Result<(bool, Option<&'static str>), String> {
    let cfg = ai_config(state);
    if cfg.paused {
        return Ok((false, Some("paused")));
    }
    if !cfg.face_enabled && !cfg.place_enabled {
        return Ok((false, Some("disabled")));
    }
    let need_mask = cfg.needed_mask();
    let busy: i64 = state
        .db
        .read(|conn| {
            Ok(conn.query_row(
                "select count(*) from tasks where type='photo.ai.scan' and state in ('pending','running')",
                [],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap_or(0);
    if busy > 0 {
        return Ok((false, Some("running")));
    }
    let pending: i64 = state
        .db
        .read(move |conn| {
            Ok(conn.query_row(
                &format!(
                    "select count(*) from photo_items i
                      where i.in_trash=0 and i.ai_skip_at=0 and (i.ai_done_mask & {need_mask}) <> {need_mask}"
                ),
                [],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap_or(0);
    if pending <= 0 {
        return Ok((false, Some("done")));
    }
    let payload = json!({
        "force": force,
        "ocr": cfg.ocr_enabled,
        "activity": cfg.activity_enabled,
        "limit": limit.unwrap_or(30),
    });
    state
        .queue
        .enqueue_if_idle("photo.ai.scan", &payload, None, None)
        .await
        .map_err(|e| e.to_string())?;
    Ok((true, None))
}

pub fn _keep_imports(_a: &Connection, _b: &PhotoAiConfig) {
    let _ = (ai_job_running, vec_from_json, limit_of, EMB_DIM);
}

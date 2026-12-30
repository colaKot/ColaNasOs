//! photo AI 设置与运维路由（对齐 `photo/ai/settings.ts` 9 条路由）。
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use axum::extract::{Request, State};
use axum::response::Response;
use colanas_core::access_policy::is_full_access;
use colanas_core::error::{ApiError, ErrorCode};
use colanas_http::body_json;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use serde_json::{Map, Value, json};

use super::config::{
    AI_DONE_ACTIVITY, AI_DONE_BASE, AI_DONE_OCR, ai_config, ai_job_running, config_json,
    note_ai_job, save_ai_config,
};
use super::faces::{
    AssignInput, FaceBox, assign_cluster, from_buffer, load_index, merge_cluster_pair, reset_index,
};
use super::sidecar::{ai_available, ensure_sidecar, stop_sidecar};
use super::vision::enqueue_scan_once;
use crate::photo::state::{not_trashed, owner_scope};
use crate::photo::util::{js_num, q, str_of};

#[derive(Clone)]
struct AiStats {
    total: i64,
    base: i64,
    activity: i64,
    ocr: i64,
    faces: i64,
    clustered: i64,
    face_photos: i64,
    vecs: i64,
    scene_rows: i64,
    act_rows: i64,
    ocr_rows: i64,
    phash: i64,
}

fn stats_cache() -> &'static Mutex<HashMap<String, (Instant, AiStats)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, AiStats)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn n0(v: i64) -> i64 {
    v
}

fn pct(done: i64, total: i64) -> i64 {
    if total <= 0 {
        0
    } else {
        let v = ((done as f64 / total as f64) * 100.0).round().min(100.0);
        v.max(0.0) as i64
    }
}

fn pct_f(done: f64, total: f64) -> i64 {
    if total <= 0.0 {
        0.0_f64.round() as i64
    } else {
        ((done / total) * 100.0).round().min(100.0).max(0.0) as i64
    }
}

fn job_json(
    key: &str,
    label: &str,
    enabled: bool,
    percent: i64,
    done: i64,
    detail: String,
    total_count: i64,
    queue_active: bool,
    phash_running: bool,
    rebuild_running: bool,
) -> Value {
    let status = if !enabled {
        "disabled"
    } else if key == "similar" {
        if phash_running { "running" } else { "idle" }
    } else if key == "faceRebuild" && rebuild_running {
        "running"
    } else if (queue_active || ai_job_running(key)) && total_count > done {
        "running"
    } else {
        "idle"
    };
    json!({
        "key": key,
        "label": label,
        "detail": detail,
        "status": status,
        "pending": (total_count - done).max(0),
        "done": done,
        "total": total_count,
        "percent": percent.clamp(0, 100),
    })
}

pub async fn ai_config_get(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let cfg = ai_config(&state);
    let uid = crate::video::uid_of(&req);
    let cached = stats_cache()
        .lock()
        .ok()
        .and_then(|m| m.get(&uid).cloned())
        .filter(|(at, _)| at.elapsed().as_millis() < 30_000);
    let row = if let Some((_, r)) = cached {
        Some(r)
    } else {
        let uid_c = uid.clone();
        let r: Option<AiStats> = state
            .db
            .read(move |conn| {
                let own = format!("{} and {}", not_trashed("i", &uid_c), owner_scope("i", &uid_c));
                let sql = format!(
                    "select
                      (select count(*) from photo_items i where {own} and i.ai_skip_at = 0),
                      (select count(*) from photo_items i where {own} and (i.ai_done_mask & {AI_DONE_BASE}) <> 0),
                      (select count(*) from photo_items i where {own} and (i.ai_done_mask & {AI_DONE_ACTIVITY}) <> 0),
                      (select count(*) from photo_items i where {own} and (i.ai_done_mask & {AI_DONE_OCR}) <> 0),
                      (select count(*) from photo_faces f join photo_items i on i.id = f.photo_id where {own}),
                      (select count(*) from photo_faces f join photo_items i on i.id = f.photo_id where {own} and f.cluster_id is not null and f.cluster_id <> ''),
                      (select count(distinct f.photo_id) from photo_faces f join photo_items i on i.id = f.photo_id where {own}),
                      (select count(*) from photo_embeddings e join photo_items i on i.id = e.photo_id where {own}),
                      (select count(*) from photo_scenes s join photo_items i on i.id = s.photo_id where {own}),
                      (select count(*) from photo_activities a join photo_items i on i.id = a.photo_id where {own}),
                      (select count(*) from photo_ocr o join photo_items i on i.id = o.photo_id where {own}),
                      (select count(*) from photo_items i where {own} and i.phash is not null and i.phash <> '')"
                );
                Ok(conn
                    .query_row(&sql, [], |r| {
                        Ok(AiStats {
                            total: r.get(0)?,
                            base: r.get(1)?,
                            activity: r.get(2)?,
                            ocr: r.get(3)?,
                            faces: r.get(4)?,
                            clustered: r.get(5)?,
                            face_photos: r.get(6)?,
                            vecs: r.get(7)?,
                            scene_rows: r.get(8)?,
                            act_rows: r.get(9)?,
                            ocr_rows: r.get(10)?,
                            phash: r.get(11)?,
                        })
                    })
                    .ok())
            })
            .await
            .unwrap_or(None);
        if let Some(rr) = &r {
            if let Ok(mut m) = stats_cache().lock() {
                m.insert(uid.clone(), (Instant::now(), rr.clone()));
                if m.len() > 32 {
                    m.retain(|_, (at, _)| at.elapsed().as_secs() < 600);
                }
            }
        }
        r
    };
    let r = row.unwrap_or(AiStats {
        total: 0,
        base: 0,
        activity: 0,
        ocr: 0,
        faces: 0,
        clustered: 0,
        face_photos: 0,
        vecs: 0,
        scene_rows: 0,
        act_rows: 0,
        ocr_rows: 0,
        phash: 0,
    });
    let total = n0(r.total);
    let base = n0(r.base);
    let done_face = base;
    let done_place = base.max(r.scene_rows);
    let done_activity = r.activity;
    let done_ocr = r.ocr;
    let done_clip = base.max(r.vecs);
    let progress_face = pct(done_face, total);
    let progress_place = pct(done_place, total);
    let progress_activity = pct(done_activity, total);
    let progress_ocr = pct(done_ocr, total);
    let progress_clip = pct(done_clip, total);
    let queue_active: i64 = state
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
    let queue_active = queue_active > 0;
    let phash_running_raw = crate::photo::routes_cleanup::phash_running();
    let phash_covered = r.phash;
    let phash_pct = pct(phash_covered, total);
    let phash_pending = (total - phash_covered).max(0);
    let phash_running = phash_running_raw && phash_pending > 0;
    let phash_groups: i64 = {
        let uid_c = uid.clone();
        state
            .db
            .read(move |conn| {
                Ok(conn.query_row(
                    &format!(
                        "select count(*) from photo_phash_groups where owner_id={}",
                        q(&uid_c)
                    ),
                    [],
                    |r| r.get(0),
                )?)
            })
            .await
            .unwrap_or(0)
    };
    let rebuild: Option<(i64, i64, i64, Option<f64>, Option<i64>)> = state
        .db
        .read(|conn| {
            Ok(conn
                .query_row(
                    "select faces, clusters, case when sample_count is null then 0 else 1 end, coverage, finished_at
                       from photo_face_rebuild_runs order by created_at desc limit 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .ok())
        })
        .await
        .unwrap_or(None);
    let rebuild_running = rebuild.as_ref().map(|x| x.4.is_none()).unwrap_or(false);
    let mut jobs: Vec<Value> = Vec::new();
    jobs.push(job_json(
        "face",
        "人脸识别",
        cfg.face_enabled,
        progress_face,
        done_face,
        format!(
            "已检出 {} 张人脸 / {} 张照片",
            n0(r.faces),
            n0(r.face_photos)
        ),
        total,
        queue_active,
        phash_running,
        rebuild_running,
    ));
    jobs.push(job_json(
        "ocr",
        "OCR 文字",
        cfg.ocr_enabled,
        progress_ocr,
        done_ocr,
        format!("有文字的照片 {} 张", n0(r.ocr_rows)),
        total,
        queue_active,
        phash_running,
        rebuild_running,
    ));
    jobs.push(job_json(
        "place",
        "场景识别",
        cfg.place_enabled,
        progress_place,
        done_place,
        format!("场景标签 {} 条", n0(r.scene_rows)),
        total,
        queue_active,
        phash_running,
        rebuild_running,
    ));
    jobs.push(job_json(
        "activity",
        "活动识别",
        cfg.activity_enabled,
        progress_activity,
        done_activity,
        format!("活动标签 {} 条", n0(r.act_rows)),
        total,
        queue_active,
        phash_running,
        rebuild_running,
    ));
    jobs.push(job_json(
        "clip",
        "图像搜索",
        true,
        progress_clip,
        done_clip,
        format!("向量 {} 条（512 维）", n0(r.vecs)),
        total,
        queue_active,
        phash_running,
        rebuild_running,
    ));
    jobs.push(job_json(
        "similar",
        "重复照片",
        cfg.similar_enabled,
        phash_pct,
        phash_covered,
        format!("已算指纹 {} 张 · 相似组 {} 组", n0(r.phash), phash_groups),
        total,
        queue_active,
        phash_running,
        rebuild_running,
    ));
    if let Some((faces, clusters, _, coverage, finished_at)) = rebuild {
        let raw_cov = coverage.unwrap_or(0.0);
        let cov = if raw_cov > 1.0 {
            raw_cov.round() as i64
        } else {
            (raw_cov * 100.0).round() as i64
        };
        let face_total = n0(r.faces);
        let clustered = n0(r.clustered);
        let detail = if finished_at.is_some() {
            format!(
                "上次重建 {} 张人脸 → {} 簇，覆盖 {}%",
                n0(faces),
                n0(clusters),
                cov
            )
        } else {
            format!("重建进行中：{} 张人脸 → {} 簇", n0(faces), n0(clusters))
        };
        jobs.push(job_json(
            "faceRebuild",
            "人脸重建",
            cfg.face_enabled,
            pct_f(clustered as f64, face_total as f64),
            clustered,
            detail,
            face_total,
            queue_active,
            phash_running,
            rebuild_running,
        ));
    }
    json_ok(json!({
        "config": config_json(&cfg),
        "progress": {
            "face": progress_face,
            "place": progress_place,
            "activity": progress_activity,
            "ocr": progress_ocr,
            "clip": progress_clip,
            "similarScan": phash_pct,
            "similarCompare": if phash_running { 0 } else { 100 },
        },
        "queue": {
            "paused": cfg.paused,
            "jobs": jobs,
        },
    }))
}

fn body_bool(body: &Value, key: &str) -> Option<bool> {
    body.get(key).and_then(|v| v.as_bool())
}

fn body_num(body: &Value, key: &str) -> Option<f64> {
    js_num(body.get(key))
}

fn f_clamp(v: f64, min: f64, max: f64) -> f64 {
    v.max(min).min(max)
}

pub async fn ai_config_set(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let mut patch = Map::new();
    for key in [
        "faceEnabled",
        "placeEnabled",
        "activityEnabled",
        "ocrEnabled",
        "similarEnabled",
        "petEnabled",
        "gpuPrefer",
        "paused",
    ] {
        if let Some(v) = body_bool(&body, key) {
            patch.insert(key.to_string(), json!(v));
        }
    }
    if let Some(n) = body_num(&body, "faceMinShowCount") {
        patch.insert("faceMinShowCount".into(), json!(f_clamp(n, 0.0, 1000.0)));
    }
    let has_ms = body_num(&body, "matchSim").is_some();
    let has_mv = body_num(&body, "minVotes").is_some();
    let has_th = body_num(&body, "threads").is_some();
    if has_ms || has_mv || has_th {
        let cur = ai_config(&state).tuning;
        let match_sim = body_num(&body, "matchSim")
            .map(|n| f_clamp(n, 0.3, 0.75))
            .unwrap_or(cur.match_sim);
        let min_votes = body_num(&body, "minVotes")
            .map(|n| f_clamp(n.round(), 1.0, 8.0))
            .unwrap_or(cur.min_votes);
        let threads = body_num(&body, "threads")
            .map(|n| f_clamp(n.round(), 1.0, 8.0))
            .unwrap_or(cur.threads);
        patch.insert(
            "tuning".into(),
            json!({"matchSim": match_sim, "minVotes": min_votes, "threads": threads}),
        );
    }
    let before = ai_config(&state);
    let cfg = save_ai_config(&state, &Value::Object(patch)).await;
    if before.gpu_prefer != cfg.gpu_prefer {
        stop_sidecar().await;
    }
    let _ = enqueue_scan_once(&state, false, None).await;
    let _ = rid;
    json_ok(config_json(&cfg))
}

pub async fn ai_queue_pause(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    // 暂停/恢复是全站相册 AI 队列开关（影响所有用户的识别进度），界面也只给超管显示按钮，
    // 接口同样只允许超管/全权限令牌调用（W-008：此前 photo:write 即可越权调用）。
    let rid = request_id_of(&req);
    let payload = crate::video::payload_of(&req);
    if !is_full_access(&payload) {
        return error_response(&ApiError::forbidden("仅管理员可以暂停或恢复相册 AI 队列"), &rid);
    }
    let body = body_json(&req);
    let patch = json!({"paused": body.get("paused").and_then(|v| v.as_bool()).unwrap_or(false)});
    let cfg = save_ai_config(&state, &patch).await;
    if !cfg.paused {
        let _ = enqueue_scan_once(&state, false, None).await;
    }
    json_ok(config_json(&cfg))
}

pub async fn ai_reset(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let uid = crate::video::uid_of(&req);
    let kind = str_of(body.get("kind"));
    let owner = format!(
        "photo_id in (select id from photo_items where library_id in (select id from photo_library_scope where owner_id={}))",
        q(&uid)
    );
    let item_owner = format!(
        "id in (select id from photo_items where library_id in (select id from photo_library_scope where owner_id={}))",
        q(&uid)
    );
    let locked = "photo_id not in (select id from photo_items where labels_locked = 1)";
    let kind_c = kind.clone();
    let count = state
        .db
        .write(move |tx| {
            let mut n = 0i64;
            if kind_c == "ocr" {
                n = tx
                    .query_row(
                        &format!("select count(*) from photo_ocr where {owner}"),
                        [],
                        |r| r.get(0),
                    )
                    .unwrap_or(0);
                tx.execute(&format!("delete from photo_ocr where {owner}"), [])?;
                tx.execute(
                    &format!(
                        "update photo_items set ai_done_mask = ai_done_mask & ~{AI_DONE_OCR} where {item_owner}"
                    ),
                    [],
                )?;
            } else if kind_c == "place" {
                n = tx
                    .query_row(
                        &format!("select count(*) from photo_scenes where {owner}"),
                        [],
                        |r| r.get(0),
                    )
                    .unwrap_or(0);
                tx.execute(
                    &format!("delete from photo_scene_tags where {owner} and {locked}"),
                    [],
                )?;
                tx.execute(
                    &format!("delete from photo_scenes where {owner} and {locked}"),
                    [],
                )?;
                tx.execute(
                    &format!(
                        "update photo_items set ai_done_mask = ai_done_mask & ~{AI_DONE_BASE}
                          where {item_owner} and labels_locked = 0"
                    ),
                    [],
                )?;
            } else if kind_c == "activity" {
                n = tx
                    .query_row(
                        &format!("select count(*) from photo_activities where {owner}"),
                        [],
                        |r| r.get(0),
                    )
                    .unwrap_or(0);
                tx.execute(
                    &format!("delete from photo_activities where {owner} and {locked}"),
                    [],
                )?;
                tx.execute(
                    &format!(
                        "update photo_items set ai_done_mask = ai_done_mask & ~{AI_DONE_ACTIVITY}
                          where {item_owner} and labels_locked = 0"
                    ),
                    [],
                )?;
            }
            Ok(n)
        })
        .await
        .unwrap_or(0);
    let _ = enqueue_scan_once(&state, false, None).await;
    let message = if kind == "similar" {
        "相似去重请在「相似清理」页处理".to_string()
    } else {
        format!("已清空 {count} 条")
    };
    json_ok(json!({"ok": true, "count": count, "message": message}))
}

pub async fn face_tuning(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let match_sim = {
        let v = body_num(&body, "matchSim")
            .filter(|x| *x != 0.0)
            .unwrap_or(0.45);
        f_clamp(v, 0.3, 0.75)
    };
    let min_votes = {
        let v = body_num(&body, "minVotes")
            .filter(|x| *x != 0.0)
            .unwrap_or(2.0);
        f_clamp(v.round(), 1.0, 8.0)
    };
    let threads = {
        let v = body_num(&body, "threads")
            .filter(|x| *x != 0.0)
            .unwrap_or(3.0);
        f_clamp(v.round(), 1.0, 8.0)
    };
    let patch =
        json!({"tuning": {"matchSim": match_sim, "minVotes": min_votes, "threads": threads}});
    save_ai_config(&state, &patch).await;
    json_ok(json!({"ok": true, "restarted": true}))
}

fn ai_unavailable_underscore(msg: &str) -> ApiError {
    let mut e = ApiError::code(ErrorCode::AiUnavailable, msg);
    e.error = "ai_unavailable".to_string();
    e
}

pub async fn face_rescan_missing(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    if !ai_available() {
        return error_response(
            &ai_unavailable_underscore("缺少模型 / ffmpeg / AI 运行库"),
            &rid,
        );
    }
    let body = body_json(&req);
    let raw = body_num(&body, "limit")
        .filter(|x| *x != 0.0)
        .unwrap_or(200.0);
    let limit = raw.clamp(1.0, 2000.0) as i64;
    let uid = crate::video::uid_of(&req);
    let uid_c = uid.clone();
    let rows: Vec<(String, String)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select i.id, i.rel_path from photo_items i
                  where {} and {}
                    and exists (select 1 from photo_embeddings e where e.photo_id = i.id)
                    and not exists (select 1 from photo_faces f where f.photo_id = i.id)
                  order by i.taken_at desc limit {limit}",
                not_trashed("i", &uid_c),
                owner_scope("i", &uid_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped =
                st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    note_ai_job("face");
    let s = match ensure_sidecar(&state).await {
        Ok(s) => s,
        Err(e) => return error_response(&ApiError::internal(e), &rid),
    };
    let root = crate::files::fs_root::files_root();
    let mut count = 0i64;
    let total_rows = rows.len();
    for (id, rel_path) in &rows {
        let Ok(abs) = crate::files::fs_root::resolve_any_path(&root, Some(rel_path)) else {
            continue;
        };
        if !std::path::Path::new(&abs).exists() {
            continue;
        }
        let out = match s
            .request(
                "analyze",
                json!({"src": abs, "faces": true, "scenes": false, "embed": false, "ocr": false, "activity": false}),
                600_000,
            )
            .await
        {
            Ok(v) => v,
            Err(_) => continue,
        };
        let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
        let faces = out
            .get("faces")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        for face in faces {
            let score = face.get("score").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let quality = face
                .get("quality")
                .and_then(|v| v.as_f64())
                .unwrap_or_else(|| (score * 100.0).round());
            let emb: Vec<f32> = face
                .get("emb")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().map(|x| x.as_f64().unwrap_or(0.0) as f32).collect())
                .unwrap_or_default();
            let mut emb512 = emb;
            emb512.resize(super::faces::EMB_DIM, 0.0);
            let pose = face.get("pose");
            let input = AssignInput {
                quality,
                score: Some(score),
                pose_yaw: pose.and_then(|p| p.get("yaw")).and_then(|v| v.as_f64()),
                pose_roll: pose.and_then(|p| p.get("roll")).and_then(|v| v.as_f64()),
                pose_iod: pose.and_then(|p| p.get("iod")).and_then(|v| v.as_f64()),
                box_rect: None::<FaceBox>,
            };
            if assign_cluster(&state, &emb512, id, input, &mut used)
                .await
                .ok()
                .flatten()
                .is_some()
            {
                count += 1;
            }
        }
    }
    json_ok(json!({
        "ok": true,
        "count": count,
        "message": format!("已重新检测 {total_rows} 张，写入 {count} 张人脸"),
    }))
}

fn env_float(name: &str, fallback: f64) -> f64 {
    std::env::var(name)
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|x| x.is_finite() && *x != 0.0)
        .unwrap_or(fallback)
}

pub async fn face_merge_similar(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let dry_run = body_bool(&body, "dryRun").unwrap_or(false);
    let cluster_sim = env_float("COLANAS_CLUSTER_MERGE_SIM", 0.76);
    load_index(&state).await;
    let clusters: Vec<(String, i64, Vec<f32>)> = state
        .db
        .read(|conn| {
            let mut st = conn.prepare(
                "select id, size, centroid from photo_face_clusters order by size desc limit 500",
            )?;
            let rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                    r.get::<_, Option<Vec<u8>>>(2)?.unwrap_or_default(),
                ))
            })?;
            let mut out = Vec::new();
            for r in rows {
                let (id, size, buf) = r?;
                out.push((id, size, from_buffer(&buf)));
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let mut merged: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut pairs: Vec<(String, String)> = Vec::new();
    for i in 0..clusters.len() {
        if merged.contains(&clusters[i].0) {
            continue;
        }
        for j in (i + 1)..clusters.len() {
            if merged.contains(&clusters[j].0) {
                continue;
            }
            let a = &clusters[i];
            let b = &clusters[j];
            let mut dot = 0f64;
            let n = a.2.len().min(b.2.len());
            for d in 0..n {
                dot += a.2[d] as f64 * b.2[d] as f64;
            }
            if a.2.len() != b.2.len() {
                dot = f64::NAN;
            }
            if dot < cluster_sim {
                continue;
            }
            let a_id = q(&a.0);
            let b_id = q(&b.0);
            let same_photo: i64 = state
                .db
                .read({
                    let sql = format!(
                        "select count(*) from photo_faces fa join photo_faces fb on fb.photo_id = fa.photo_id
                          where fa.cluster_id = {a_id} and fb.cluster_id = {b_id}"
                    );
                    move |conn| Ok(conn.query_row(&sql, [], |r| r.get(0))?)
                })
                .await
                .unwrap_or(0);
            if same_photo > 0 {
                continue;
            }
            let (from, to) = if a.1 >= b.1 {
                (b.0.clone(), a.0.clone())
            } else {
                (a.0.clone(), b.0.clone())
            };
            pairs.push((from.clone(), to));
            merged.insert(from);
            break;
        }
    }
    if dry_run {
        return json_ok(json!({
            "ok": true,
            "count": pairs.len(),
            "message": format!("可合并 {} 对", pairs.len()),
        }));
    }
    let rounds = body_num(&body, "rounds")
        .filter(|x| *x != 0.0)
        .unwrap_or(1.0)
        .clamp(1.0, 5.0) as i64;
    let uid = crate::video::uid_of(&req);
    for _ in 0..rounds {
        for (from, to) in &pairs {
            let alive: i64 = state
                .db
                .read({
                    let sql = format!(
                        "select count(*) from photo_face_clusters where id in ({}, {})",
                        q(from),
                        q(to)
                    );
                    move |conn| Ok(conn.query_row(&sql, [], |r| r.get(0))?)
                })
                .await
                .unwrap_or(0);
            if alive < 2 {
                continue;
            }
            if let Err(e) = merge_cluster_pair(&state, from, to, &uid).await {
                return error_response(&ApiError::internal(e), &rid);
            }
        }
    }
    json_ok(json!({
        "ok": true,
        "count": pairs.len(),
        "message": format!("已合并 {} 对", pairs.len()),
    }))
}

pub async fn face_reset(State(state): State<Arc<KernelState>>) -> Response {
    let before: i64 = state
        .db
        .read(|conn| Ok(conn.query_row("select count(*) from photo_faces", [], |r| r.get(0))?))
        .await
        .unwrap_or(0);
    let _ = state
        .db
        .write(|tx| {
            tx.execute("delete from photo_faces", [])?;
            tx.execute("delete from photo_face_clusters", [])?;
            Ok(())
        })
        .await;
    let _ = state
        .db
        .write(|tx| {
            tx.execute(
                &format!("update photo_items set ai_done_mask = ai_done_mask & ~{AI_DONE_BASE}"),
                [],
            )?;
            Ok(())
        })
        .await;
    reset_index();
    let _ = enqueue_scan_once(&state, false, None).await;
    json_ok(json!({
        "ok": true,
        "count": before,
        "message": "已清空，可重新开始识别",
    }))
}

pub async fn face_purge(State(state): State<Arc<KernelState>>) -> Response {
    let before: i64 = state
        .db
        .read(|conn| Ok(conn.query_row("select count(*) from photo_faces", [], |r| r.get(0))?))
        .await
        .unwrap_or(0);
    let (after, removed) = state
        .db
        .write(move |tx| {
            tx.execute("delete from photo_faces where score < 0.35", [])?;
            let after: i64 = tx.query_row("select count(*) from photo_faces", [], |r| r.get(0))?;
            tx.execute(
                "delete from photo_face_clusters
                  where not exists (select 1 from photo_faces f where f.cluster_id = photo_face_clusters.id)",
                [],
            )?;
            tx.execute(
                "update photo_face_clusters
                    set size = (select count(distinct photo_id) from photo_faces f where f.cluster_id = photo_face_clusters.id)",
                [],
            )?;
            Ok((after, before - after))
        })
        .await
        .unwrap_or((before, 0));
    let _ = after;
    reset_index();
    json_ok(json!({
        "ok": true,
        "count": removed,
        "message": format!("已清理 {removed} 张误检人脸"),
    }))
}

//! 人脸归属：最近邻按组投票 + 中心一致性/歧义门/质量门（对齐 `photo/ai/face.ts`）。
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use colanas_http::state::KernelState;
use serde_json::Value;

use super::config::{
    ai_config, face_ambiguity_margin, face_claim_max_abs_yaw, face_claim_min_quality,
    face_consistency_sim, face_max_group_faces_hard, face_min_quality,
};
use crate::photo::state::not_trashed;
use crate::photo::util::{new_id, now_sec, q};

pub const EMB_DIM: usize = 512;

pub fn to_buffer(vec: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vec.len() * 4);
    for v in vec {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

pub fn from_buffer(buf: &[u8]) -> Vec<f32> {
    buf.chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

pub fn vec_from_json(v: Option<&Value>) -> Vec<f32> {
    match v {
        Some(Value::Array(a)) => a.iter().map(|x| x.as_f64().unwrap_or(0.0) as f32).collect(),
        _ => Vec::new(),
    }
}

pub fn face_quality(quality: Option<f64>, score: f64) -> f64 {
    if let Some(q) = quality {
        if q.is_finite() && q > 0.0 {
            return q.clamp(0.0, 100.0);
        }
    }
    (score.clamp(0.0, 1.0) * 100.0).round()
}

fn dot(a: &[f32], b: &[f32], dim: usize) -> f64 {
    let n = dim.min(a.len()).min(b.len());
    let mut s = 0f64;
    for i in 0..n {
        s += a[i] as f64 * b[i] as f64;
    }
    s
}

fn normalize(v: &mut [f32]) {
    let mut norm = 0f64;
    for x in v.iter() {
        norm += *x as f64 * *x as f64;
    }
    let norm = norm.sqrt();
    if norm > 0.0 && norm.is_finite() {
        for x in v.iter_mut() {
            *x = (*x as f64 / norm) as f32;
        }
    }
}

#[derive(Clone)]
struct FaceRec {
    id: String,
    cluster_id: String,
    emb: Vec<f32>,
    centered: Vec<f32>,
    quality: f64,
    photo_id: String,
}

struct IndexState {
    loaded: bool,
    mean: Vec<f32>,
    faces: Vec<FaceRec>,
}

fn index() -> &'static Mutex<IndexState> {
    static IDX: OnceLock<Mutex<IndexState>> = OnceLock::new();
    IDX.get_or_init(|| {
        Mutex::new(IndexState {
            loaded: false,
            mean: vec![0.0; EMB_DIM],
            faces: Vec::new(),
        })
    })
}

fn center_vec(mean: &[f32], vec: &[f32]) -> Vec<f32> {
    let mut out = vec![0f32; EMB_DIM];
    let d = dot(vec, mean, EMB_DIM);
    let mut norm = 0f64;
    for i in 0..EMB_DIM {
        let x = vec.get(i).copied().unwrap_or(0.0) as f64
            - d * mean.get(i).copied().unwrap_or(0.0) as f64;
        out[i] = x as f32;
        norm += x * x;
    }
    let norm = norm.sqrt();
    if norm > 0.0 && norm.is_finite() {
        for x in out.iter_mut() {
            *x = (*x as f64 / norm) as f32;
        }
    }
    out
}

async fn ensure_loaded(state: &KernelState) {
    {
        let guard = index().lock().unwrap_or_else(|e| e.into_inner());
        if guard.loaded {
            return;
        }
    }
    let rows: Vec<(String, String, Vec<u8>, f64, Option<f64>, String)> = state
        .db
        .read(|conn| {
            let mut st = conn.prepare(
                "select id, cluster_id, emb, score, quality, photo_id from photo_faces where cluster_id is not null",
            )?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                    r.get::<_, f64>(3).unwrap_or(0.0),
                    r.get::<_, Option<f64>>(4).unwrap_or(None),
                    r.get::<_, String>(5)?,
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
    let mut mean = vec![0f32; EMB_DIM];
    if !rows.is_empty() {
        for (_, _, emb, _, _, _) in &rows {
            let v = from_buffer(emb);
            for d in 0..EMB_DIM {
                mean[d] += v.get(d).copied().unwrap_or(0.0) / rows.len() as f32;
            }
        }
        normalize(&mut mean);
    }
    let mut faces = Vec::with_capacity(rows.len());
    for (id, cluster_id, emb, score, quality, photo_id) in rows {
        let mut raw = from_buffer(&emb);
        raw.resize(EMB_DIM, 0.0);
        let centered = center_vec(&mean, &raw);
        faces.push(FaceRec {
            id,
            cluster_id,
            emb: raw,
            centered,
            quality: face_quality(quality, score),
            photo_id,
        });
    }
    let mut guard = index().lock().unwrap_or_else(|e| e.into_inner());
    if !guard.loaded {
        guard.mean = mean;
        guard.faces = faces;
        guard.loaded = true;
    }
}

#[derive(Debug, Clone)]
struct ClaimDecision {
    cluster_id: Option<String>,
    is_new: bool,
    reason: &'static str,
}

fn group_size(faces: &[FaceRec], cid: &str) -> usize {
    faces.iter().filter(|f| f.cluster_id == cid).count()
}

fn centroid_centered(faces: &[FaceRec], cid: &str) -> Option<Vec<f32>> {
    let members: Vec<&FaceRec> = faces.iter().filter(|f| f.cluster_id == cid).collect();
    if members.is_empty() {
        return None;
    }
    let mut c = vec![0f32; EMB_DIM];
    for m in &members {
        for d in 0..EMB_DIM {
            c[d] += m.centered.get(d).copied().unwrap_or(0.0) / members.len() as f32;
        }
    }
    normalize(&mut c);
    Some(c)
}

fn raw_centroid(faces: &[FaceRec], cid: &str) -> Option<Vec<f32>> {
    let members: Vec<&FaceRec> = faces.iter().filter(|f| f.cluster_id == cid).collect();
    if members.is_empty() {
        return None;
    }
    let mut c = vec![0f32; EMB_DIM];
    for m in &members {
        for d in 0..EMB_DIM {
            c[d] += m.emb.get(d).copied().unwrap_or(0.0) / members.len() as f32;
        }
    }
    normalize(&mut c);
    Some(c)
}

struct ClusterMatch {
    id: String,
    best: f64,
    count: i64,
    score: f64,
}

fn claim_decision(
    vec: &[f32],
    quality: f64,
    pose_yaw: Option<f64>,
    used_clusters: Option<&HashSet<String>>,
    params: &super::config::FaceTuning,
) -> ClaimDecision {
    let mut qv = vec.to_vec();
    qv.resize(EMB_DIM, 0.0);
    if quality < face_min_quality() {
        return ClaimDecision {
            cluster_id: None,
            is_new: false,
            reason: "dropped",
        };
    }
    let max_yaw = face_claim_max_abs_yaw();
    let yaw = pose_yaw.filter(|v| v.is_finite()).map(|v| v.abs());
    let pose_ok = max_yaw <= 0.0 || yaw.is_none() || yaw.unwrap() <= max_yaw;
    let can_claim = quality >= face_claim_min_quality() && pose_ok;
    if !can_claim {
        return ClaimDecision {
            cluster_id: None,
            is_new: false,
            reason: if pose_ok {
                "low_quality_hold"
            } else {
                "pose_hold"
            },
        };
    }
    let (mean, faces) = {
        let guard = index().lock().unwrap_or_else(|e| e.into_inner());
        (guard.mean.clone(), guard.faces.clone())
    };
    let q_centered = center_vec(&mean, &qv);
    // perCluster: 保持首次出现顺序
    let mut order: Vec<String> = Vec::new();
    let mut map: HashMap<String, (f64, i64, Vec<f64>)> = HashMap::new();
    let min_q = face_claim_min_quality();
    for f in &faces {
        if f.cluster_id.is_empty() {
            continue;
        }
        if let Some(used) = used_clusters {
            if used.contains(&f.cluster_id) {
                continue;
            }
        }
        if f.quality < min_q {
            continue;
        }
        let sim = dot(&f.centered, &q_centered, EMB_DIM);
        if sim < params.match_sim {
            continue;
        }
        if let Some(rec) = map.get_mut(&f.cluster_id) {
            rec.1 += 1;
            if sim > rec.0 {
                rec.0 = sim;
            }
            let top = &mut rec.2;
            if top.len() < 3 {
                top.push(sim);
                top.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
            } else if sim > top[2] {
                top[2] = sim;
                top.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
            }
        } else {
            order.push(f.cluster_id.clone());
            map.insert(f.cluster_id.clone(), (sim, 1, vec![sim]));
        }
    }
    let mut matches: Vec<ClusterMatch> = order
        .into_iter()
        .filter_map(|id| {
            map.get(&id).map(|(best, count, top)| {
                let s: f64 = top.iter().sum::<f64>() / top.len() as f64;
                ClusterMatch {
                    id,
                    best: *best,
                    count: *count,
                    score: s,
                }
            })
        })
        .collect();
    let mut picked: Option<ClusterMatch> = None;
    let mut runner_up = 0f64;
    for m in matches.drain(..) {
        match &picked {
            None => picked = Some(m),
            Some(p) if m.score > p.score || (m.score == p.score && m.count > p.count) => {
                runner_up = runner_up.max(p.score);
                picked = Some(m);
            }
            Some(_) => {
                if m.score > runner_up {
                    runner_up = m.score;
                }
            }
        }
    }
    let Some(picked) = picked else {
        return ClaimDecision {
            cluster_id: Some(uuid::Uuid::new_v4().to_string()),
            is_new: true,
            reason: "new",
        };
    };
    let size = group_size(&faces, &picked.id) as f64;
    let hard = face_max_group_faces_hard();
    if hard > 0.0 && size >= hard {
        return ClaimDecision {
            cluster_id: None,
            is_new: false,
            reason: "rejected",
        };
    }
    if size < params.min_votes {
        return if picked.best >= params.match_sim {
            ClaimDecision {
                cluster_id: Some(picked.id),
                is_new: false,
                reason: "claimed",
            }
        } else {
            ClaimDecision {
                cluster_id: Some(uuid::Uuid::new_v4().to_string()),
                is_new: true,
                reason: "new",
            }
        };
    }
    if let Some(center) = centroid_centered(&faces, &picked.id) {
        if dot(&q_centered, &center, EMB_DIM) < face_consistency_sim() {
            return ClaimDecision {
                cluster_id: None,
                is_new: false,
                reason: "rejected",
            };
        }
    }
    if runner_up > 0.0 && runner_up >= picked.score - face_ambiguity_margin() {
        return ClaimDecision {
            cluster_id: None,
            is_new: false,
            reason: "rejected",
        };
    }
    if let Some(used) = used_clusters {
        if used.contains(&picked.id) {
            return ClaimDecision {
                cluster_id: None,
                is_new: false,
                reason: "rejected",
            };
        }
    }
    ClaimDecision {
        cluster_id: Some(picked.id),
        is_new: false,
        reason: "claimed",
    }
}

async fn apply_and_insert(
    state: &KernelState,
    emb: &[f32],
    photo_id: &str,
    input: &AssignInput,
    decision: ClaimDecision,
) -> Result<Option<(Option<String>, String)>, String> {
    let quality = face_quality(
        Some(input.quality),
        input.score.unwrap_or(input.quality / 100.0),
    );
    let score = input.score.unwrap_or(quality / 100.0);
    let now = now_sec();
    let face_id = uuid::Uuid::new_v4().to_string();
    let emb_buf = to_buffer(emb);
    let cluster_id = decision.cluster_id.clone();
    if let Some(cid) = &cluster_id {
        let (is_new, w, raw_c) = {
            let guard = index().lock().unwrap_or_else(|e| e.into_inner());
            (
                decision.is_new,
                group_size(&guard.faces, cid),
                raw_centroid(&guard.faces, cid),
            )
        };
        if is_new {
            state
                .db
                .write({
                    let cid = cid.clone();
                    let emb_buf = emb_buf.clone();
                    move |tx| {
                        tx.execute(
                            "insert into photo_face_clusters (id,name,size,cover_photo_id,centroid,created_at,updated_at)
                             values (?1,null,1,null,?2,?3,?3)",
                            rusqlite::params![cid, emb_buf, now],
                        )?;
                        Ok(())
                    }
                })
                .await
                .map_err(|e| e.to_string())?;
        } else {
            let mut merged = vec![0f32; EMB_DIM];
            let mut norm = 0f64;
            for i in 0..EMB_DIM {
                let c = raw_c
                    .as_ref()
                    .and_then(|v| v.get(i))
                    .copied()
                    .unwrap_or(0.0) as f64;
                let e = emb.get(i).copied().unwrap_or(0.0) as f64;
                let m = (c * w as f64 + e) / (w as f64 + 1.0);
                merged[i] = m as f32;
                norm += m * m;
            }
            let norm = norm.sqrt();
            if norm > 0.0 && norm.is_finite() {
                for x in merged.iter_mut() {
                    *x = (*x as f64 / norm) as f32;
                }
            }
            let buf = to_buffer(&merged);
            let cid_c = cid.clone();
            state
                .db
                .write(move |tx| {
                    tx.execute(
                        "update photo_face_clusters set centroid=?1, size=?2, updated_at=?3 where id=?4",
                        rusqlite::params![buf, (w + 1) as i64, now, cid_c],
                    )?;
                    Ok(())
                })
                .await
                .map_err(|e| e.to_string())?;
        }
    }
    let pose_yaw = input.pose_yaw;
    let pose_roll = input.pose_roll;
    let pose_iod = input.pose_iod;
    let box_vals = input.box_vals();
    let cid_param = cluster_id.clone();
    state
        .db
        .write({
            let face_id = face_id.clone();
            let photo_id = photo_id.to_string();
            let emb_buf = emb_buf.clone();
            let cid_param = cid_param.clone();
            let box_vals = box_vals.clone();
            move |tx| {
                tx.execute(
                    "insert into photo_faces
                      (id,photo_id,emb,cluster_id,score,quality,pose_yaw,pose_roll,pose_iod,created_at,
                       box_left,box_top,box_width,box_height,img_width,img_height)
                     values (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)",
                    rusqlite::params![
                        face_id,
                        photo_id,
                        emb_buf,
                        cid_param,
                        score,
                        quality,
                        pose_yaw,
                        pose_roll,
                        pose_iod,
                        now,
                        box_vals[0],
                        box_vals[1],
                        box_vals[2],
                        box_vals[3],
                        box_vals[4],
                        box_vals[5],
                    ],
                )?;
                if let Some(cid) = cid_param {
                    tx.execute(
                        "update photo_face_clusters set cover_photo_id=?1
                          where id=?2 and (cover_photo_id is null or cover_photo_id='')",
                        rusqlite::params![photo_id, cid],
                    )?;
                }
                Ok(())
            }
        })
        .await
        .map_err(|e| e.to_string())?;
    if let Some(cid) = &cluster_id {
        let (mean, quality_v) = {
            let guard = index().lock().unwrap_or_else(|e| e.into_inner());
            (guard.mean.clone(), quality)
        };
        let mut raw = emb.to_vec();
        raw.resize(EMB_DIM, 0.0);
        let centered = center_vec(&mean, &raw);
        let mut guard = index().lock().unwrap_or_else(|e| e.into_inner());
        guard.faces.push(FaceRec {
            id: face_id.clone(),
            cluster_id: cid.clone(),
            emb: raw,
            centered,
            quality: quality_v,
            photo_id: photo_id.to_string(),
        });
    }
    Ok(Some((cluster_id, face_id)))
}

#[derive(Clone)]
pub struct FaceBox {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
    pub img_width: Option<f64>,
    pub img_height: Option<f64>,
}

pub struct AssignInput {
    pub quality: f64,
    pub score: Option<f64>,
    pub pose_yaw: Option<f64>,
    pub pose_roll: Option<f64>,
    pub pose_iod: Option<f64>,
    pub box_rect: Option<FaceBox>,
}

impl AssignInput {
    fn box_vals(&self) -> Vec<Option<i64>> {
        match &self.box_rect {
            Some(b) => vec![
                Some(b.left.round() as i64),
                Some(b.top.round() as i64),
                Some(b.width.round() as i64),
                Some(b.height.round() as i64),
                b.img_width.map(|x| x.round() as i64),
                b.img_height.map(|x| x.round() as i64),
            ],
            None => vec![None; 6],
        }
    }
}

pub async fn assign_cluster(
    state: &KernelState,
    emb: &[f32],
    photo_id: &str,
    input: AssignInput,
    used_cluster_ids: &mut HashSet<String>,
) -> Result<Option<(Option<String>, String)>, String> {
    ensure_loaded(state).await;
    let quality = face_quality(
        Some(input.quality),
        input.score.unwrap_or(input.quality / 100.0),
    );
    let params = ai_config(state).tuning;
    let decision = claim_decision(
        emb,
        quality,
        input.pose_yaw,
        if used_cluster_ids.is_empty() {
            None
        } else {
            Some(used_cluster_ids)
        },
        &params,
    );
    if decision.reason == "dropped" {
        return Ok(None);
    }
    let result = apply_and_insert(state, emb, photo_id, &input, decision).await?;
    if let Some((Some(cid), _)) = &result {
        used_cluster_ids.insert(cid.clone());
    }
    Ok(result)
}

fn empty_index_state(loaded: bool) -> IndexState {
    IndexState {
        loaded,
        mean: vec![0.0; EMB_DIM],
        faces: Vec::new(),
    }
}

/// 对齐 `faceIndex.reset()`：丢掉内存条目并标记已加载（空索引）。
pub fn reset_index() {
    let mut guard = index().lock().unwrap_or_else(|e| e.into_inner());
    *guard = empty_index_state(true);
}

/// 对齐 `faceIndex.invalidate()`：下次访问时从库里重建。
pub fn invalidate_index() {
    let mut guard = index().lock().unwrap_or_else(|e| e.into_inner());
    *guard = empty_index_state(false);
}

pub async fn load_index(state: &KernelState) {
    ensure_loaded(state).await;
}

pub fn set_cluster(face_id: &str, to_id: &str) {
    let mut guard = index().lock().unwrap_or_else(|e| e.into_inner());
    for f in guard.faces.iter_mut() {
        if f.id == face_id {
            f.cluster_id = to_id.to_string();
        }
    }
}

/// 对齐 `mergeClusterPair`：迁移成员 + 写合并日志 + 重算目标簇 size/封面。
pub async fn merge_cluster_pair(
    state: &KernelState,
    from_id: &str,
    to_id: &str,
    owner: &str,
) -> Result<usize, String> {
    let from_c = from_id.to_string();
    let to_c = to_id.to_string();
    let data = state
        .db
        .read(move |conn| {
            let source: Option<(String, Option<String>, Option<Vec<u8>>, Option<String>)> = conn
                .query_row(
                    "select id, name, centroid, cover_face_id from photo_face_clusters where id=?1",
                    rusqlite::params![from_c],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .ok();
            let target: Option<(String, Option<String>)> = conn
                .query_row(
                    "select id, cover_photo_id from photo_face_clusters where id=?1",
                    rusqlite::params![to_c],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .ok();
            Ok((source, target, ()))
        })
        .await
        .map_err(|e| e.to_string())?;
    let (source, target, _) = data;
    let (_, source_name, source_centroid, source_cover_face) = source.ok_or("cluster not found")?;
    let _ = target.ok_or("cluster not found")?;
    let from_c2 = from_id.to_string();
    let faces: Vec<String> = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare("select id from photo_faces where cluster_id=?1")?;
            let rows = st.query_map(rusqlite::params![from_c2], |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .map_err(|e| e.to_string())?;
    let face_count = faces.len() as i64;
    let face_ids_json = serde_json::to_string(&faces).unwrap_or_else(|_| "[]".into());
    let log_id = new_id();
    let now = now_sec();
    let from_c3 = from_id.to_string();
    let to_c3 = to_id.to_string();
    let owner_c = owner.to_string();
    state
        .db
        .write(move |tx| {
            tx.execute(
                &format!(
                    "update photo_faces set cluster_id={} where cluster_id={}",
                    q(&to_c3),
                    q(&from_c3)
                ),
                [],
            )?;
            tx.execute(
                "insert into photo_face_merge_log
                  (id, owner_id, from_id, to_id, from_name, from_cover_face_id, from_centroid,
                   faces, face_ids, created_at)
                 values (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                rusqlite::params![
                    log_id,
                    owner_c,
                    from_c3,
                    to_c3,
                    source_name,
                    source_cover_face,
                    source_centroid,
                    face_count,
                    face_ids_json,
                    now
                ],
            )?;
            tx.execute(
                &format!("delete from photo_face_clusters where id={}", q(&from_c3)),
                [],
            )?;
            tx.execute(
                &format!(
                    "update photo_face_clusters
                        set size = (select count(distinct photo_id) from photo_faces where cluster_id={to}),
                            cover_face_id = coalesce(
                              cover_face_id,
                              (select id from photo_faces where cluster_id={to}
                                order by (coalesce(box_width, 0) * coalesce(box_height, 0)) desc limit 1)),
                            cover_photo_id = coalesce(
                              cover_photo_id,
                              (select photo_id from photo_faces where cluster_id={to} limit 1)),
                            updated_at = {now}
                      where id = {to}",
                    to = q(&to_c3)
                ),
                [],
            )?;
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())?;
    for f in &faces {
        set_cluster(f, to_id);
    }
    Ok(faces.len())
}

pub fn _not_trashed_ref(uid: &str) -> String {
    not_trashed("i", uid)
}

pub fn _q_ref(s: &str) -> String {
    q(s)
}

/// 单簇的成员级匹配统计（对齐 TS `ClusterMatch`）：best / 命中数 / 前 3 均值。
#[derive(Debug, Clone)]
pub struct ClusterMatchStats {
    pub best: f64,
    pub count: i64,
    pub score: f64,
    pub top: Vec<f64>,
}

/// 对齐 `FaceVectorIndex.matchClusters`：每个簇的「最佳成员相似度 + 命中数 + 前 3 均值」。
/// 返回顺序 = 首次遇到该簇的扫描顺序（短名单开启时 = 簇首次出现顺序）。
pub fn match_clusters(
    vec: &[f32],
    min_sim: f64,
    min_quality: f64,
    exclude: Option<&HashSet<String>>,
    shortlist: usize,
) -> Vec<(String, ClusterMatchStats)> {
    let guard = index().lock().unwrap_or_else(|e| e.into_inner());
    let faces = &guard.faces;
    let n = faces.len();
    let mut out: Vec<(String, ClusterMatchStats)> = Vec::new();
    if n == 0 {
        return out;
    }
    let mut raw = vec.to_vec();
    raw.resize(EMB_DIM, 0.0);
    let qv = center_vec(&guard.mean, &raw);

    let mut slots: Vec<usize> = Vec::new();
    let use_shortlist = shortlist > 0;
    if use_shortlist {
        // 按「簇首次出现顺序」分组（对齐 JS Map 的插入序）
        let mut order: Vec<String> = Vec::new();
        let mut sums: HashMap<String, (Vec<f64>, usize, Vec<usize>)> = HashMap::new();
        for (i, f) in faces.iter().enumerate() {
            if f.cluster_id.is_empty() {
                continue;
            }
            if !sums.contains_key(&f.cluster_id) {
                order.push(f.cluster_id.clone());
            }
            let rec = sums
                .entry(f.cluster_id.clone())
                .or_insert_with(|| (vec![0f64; EMB_DIM], 0, Vec::new()));
            for d in 0..EMB_DIM {
                rec.0[d] += f.centered.get(d).copied().unwrap_or(0.0) as f64;
            }
            rec.1 += 1;
            rec.2.push(i);
        }
        let mut scored: Vec<(String, f64)> = Vec::new();
        for cid in &order {
            let Some(rec) = sums.get(cid) else { continue };
            if rec.1 == 0 {
                continue;
            }
            let mut c = vec![0f64; EMB_DIM];
            let mut norm = 0f64;
            for d in 0..EMB_DIM {
                c[d] = rec.0[d] / rec.1 as f64;
                norm += c[d] * c[d];
            }
            let norm = {
                let s = norm.sqrt();
                if s > 0.0 { s } else { 1.0 }
            };
            let mut sim = 0f64;
            for d in 0..EMB_DIM {
                sim += (c[d] / norm) * qv.get(d).copied().unwrap_or(0.0) as f64;
            }
            scored.push((cid.clone(), sim));
        }
        let mut top: Vec<(String, f64)> = Vec::new();
        for (cid, sim) in scored {
            if top.len() < shortlist {
                top.push((cid, sim));
                if top.len() == shortlist {
                    top.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
                }
            } else if sim > top[0].1 {
                top[0] = (cid, sim);
                top.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            }
        }
        let picked: HashSet<String> = top.into_iter().map(|x| x.0).collect();
        for cid in &order {
            if !picked.contains(cid) {
                continue;
            }
            if let Some(rec) = sums.get(cid) {
                for &m in &rec.2 {
                    slots.push(m);
                }
            }
        }
    }

    let total = if use_shortlist { slots.len() } else { n };
    let mut pos_map: HashMap<String, usize> = HashMap::new();
    for s in 0..total {
        let i = if use_shortlist { slots[s] } else { s };
        let f = &faces[i];
        let cid = f.cluster_id.clone();
        if cid.is_empty() {
            continue;
        }
        if let Some(ex) = exclude {
            if ex.contains(&cid) {
                continue;
            }
        }
        if min_quality > 0.0 && f.quality < min_quality {
            continue;
        }
        let mut sim = 0f64;
        for d in 0..EMB_DIM {
            sim += f.centered.get(d).copied().unwrap_or(0.0) as f64
                * qv.get(d).copied().unwrap_or(0.0) as f64;
        }
        if sim < min_sim {
            continue;
        }
        if let Some(&pos) = pos_map.get(&cid) {
            let rec = &mut out[pos].1;
            rec.count += 1;
            if sim > rec.best {
                rec.best = sim;
            }
            if rec.top.len() < 3 {
                rec.top.push(sim);
                rec.top
                    .sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
            } else if sim > rec.top[2] {
                rec.top[2] = sim;
                rec.top
                    .sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
            }
            rec.score = rec.top.iter().sum::<f64>() / rec.top.len() as f64;
        } else {
            pos_map.insert(cid.clone(), out.len());
            out.push((
                cid,
                ClusterMatchStats {
                    best: sim,
                    count: 1,
                    score: sim,
                    top: vec![sim],
                },
            ));
        }
    }
    out
}

/// 对齐 `faceIndex.neighbors(vec, k)`：全局 top-K 近邻的 (clusterId, sim)，按相似度降序。
pub fn neighbor_clusters(vec: &[f32], k: usize) -> Vec<(String, f64)> {
    let guard = index().lock().unwrap_or_else(|e| e.into_inner());
    let faces = &guard.faces;
    let n = faces.len();
    if n == 0 {
        return Vec::new();
    }
    let mut raw = vec.to_vec();
    raw.resize(EMB_DIM, 0.0);
    let qv = center_vec(&guard.mean, &raw);
    let limit = k.max(1).min(n);
    let mut best: Vec<(String, f64)> = Vec::new();
    for f in faces.iter() {
        if f.cluster_id.is_empty() {
            continue;
        }
        let mut sim = 0f64;
        for d in 0..EMB_DIM {
            sim += f.centered.get(d).copied().unwrap_or(0.0) as f64
                * qv.get(d).copied().unwrap_or(0.0) as f64;
        }
        if best.len() < limit {
            best.push((f.cluster_id.clone(), sim));
            best.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        } else if sim > best[0].1 {
            best[0] = (f.cluster_id.clone(), sim);
            best.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        }
    }
    best.reverse();
    best
}

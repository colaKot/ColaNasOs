//! photo 人脸簇管理 15 路由（对齐 `photo/ai/face.ts` + `photo/ai/cluster-scope.ts`）。
//!
//! 覆盖：簇列表 / 簇下照片 / 人脸裁剪图 / 补框 / 解散 / 隐藏 / 二轮收割 / 命名 /
//! 合并 / 移动 / 批量移动 / 批量移除 / 封面 / 合并候选 / 撤消合并。
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};
use std::time::Instant;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::js_string;
use colanas_http::body_json;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use serde_json::{Map, Value, json};
use sha1::{Digest, Sha1};

use super::ai::config::{
    ai_config, face_merge_sim, face_min_width_ratio, face_sweep_fragment_max, face_sweep_margin,
    face_sweep_only_named, face_sweep_sim, face_sweep_third_sim,
};
use super::ai::faces::{
    AssignInput, FaceBox, assign_cluster, from_buffer, invalidate_index, load_index,
    match_clusters, merge_cluster_pair, neighbor_clusters,
};
use super::ai::sidecar::{ensure_sidecar, ffmpeg_path};
use super::retrieval::library_ids_of;
use super::state::not_trashed;
use super::util::{in_list, js_num, new_id, now_sec, q};

fn err(req: &Request, e: ApiError) -> Response {
    error_response(&e, &request_id_of(req))
}

fn qs(query: &Map<String, Value>, key: &str) -> String {
    match query.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(v) => js_string(Some(v)),
        None => String::new(),
    }
}

fn qbool(query: &Map<String, Value>, key: &str) -> bool {
    match query.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "true" || s == "1",
        _ => false,
    }
}

/// JS 模板字符串里的数字形态：整数值不带 `.0`。
fn num_text(x: f64) -> String {
    if x.is_finite() && x.fract() == 0.0 && x.abs() < 9_007_199_254_740_992.0 {
        format!("{}", x as i64)
    } else {
        format!("{x}")
    }
}

/// JS 数字输出：整数值输出为整数（对齐 JSON.stringify）。
fn jn(x: f64) -> Value {
    if x.is_finite() && x.fract() == 0.0 && x.abs() < 9_007_199_254_740_992.0 {
        json!(x as i64)
    } else {
        json!(x)
    }
}

fn clamp_f(v: f64, lo: f64, hi: f64) -> f64 {
    v.max(lo).min(hi)
}

fn body_num(body: &Value, key: &str) -> f64 {
    js_num(body.get(key)).unwrap_or(f64::NAN)
}

fn body_str(body: &Value, key: &str) -> String {
    js_string(body.get(key))
}

fn str_ids(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|x| match x {
                Value::String(s) => Some(s.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn uniq_nonempty(ids: Vec<String>, cap: usize) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for id in ids {
        if id.is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        out.push(id);
        if out.len() >= cap {
            break;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// GET /api/v1/photo/faces/clusters
// ---------------------------------------------------------------------------

pub async fn face_clusters(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let include_hidden = qbool(&query, "includeHidden");
    let named_only = qbool(&query, "namedOnly");
    let cfg = ai_config(&state);
    let min_count = js_num(query.get("minCount"))
        .filter(|n| n.is_finite() && *n != 0.0)
        .unwrap_or(cfg.face_min_show_count as f64);
    let min_count = min_count.max(1.0).min(1000.0).trunc() as i64;
    let limit = js_num(query.get("limit"))
        .filter(|n| n.is_finite() && *n != 0.0)
        .unwrap_or(500.0);
    let limit = clamp_f(limit, 1.0, 5000.0).trunc() as i64;
    let offset = js_num(query.get("cursor"))
        .filter(|n| n.is_finite())
        .unwrap_or(0.0)
        .max(0.0)
        .trunc() as i64;
    let uid = crate::video::uid_of(&req);
    let lib_ids = library_ids_of(&state, &uid).await;
    let uid_c = uid.clone();
    let lib_filter = in_list(&lib_ids);
    let hidden_clause = if include_hidden {
        String::new()
    } else {
        " and hidden = 0".to_string()
    };
    let inner = format!(
        "with visible_face as (
           select f.id as face_id, f.cluster_id, f.photo_id, f.score, f.created_at,
                  coalesce(f.box_width * f.box_height, 0) as area
             from photo_faces f
             join photo_items i on i.id = f.photo_id
            where f.cluster_id is not null
              and i.library_id in {lib_filter}
              and {}
         ),
         ranked as (
           select cluster_id, face_id, photo_id,
                  row_number() over (
                    partition by cluster_id
                    order by coalesce(score, 0) desc, created_at asc
                  ) as rn_cover,
                  row_number() over (
                    partition by cluster_id
                    order by area desc, created_at asc
                  ) as rn_face
             from visible_face
         ),
         agg as (
           select cluster_id,
                  count(distinct photo_id) as size,
                  max(case when rn_cover = 1 then photo_id end) as cover_photo_id,
                  max(case when rn_face = 1 then face_id end) as cover_face_id
             from ranked
            group by cluster_id
         )
         select c.id, c.name, c.hidden,
                coalesce(a.size, 0) as size,
                a.cover_photo_id, a.cover_face_id
           from photo_face_clusters c
           left join agg a on a.cluster_id = c.id",
        not_trashed("i", &uid_c)
    );
    let named_clause = if named_only {
        " and name is not null and name <> ''"
    } else {
        ""
    };
    let where_sql = format!(
        "where (size >= {min_count} or (name is not null and name <> '')){named_clause}{hidden_clause}"
    );
    let uid_c2 = uid.clone();
    let inner_c = inner.clone();
    let where_c = where_sql.clone();
    let rows: Vec<(
        String,
        Option<String>,
        i64,
        Option<String>,
        Option<String>,
        i64,
    )> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select id, name, size, cover_photo_id, cover_face_id, count(*) over () as total
                   from ({inner_c})
                   {where_c}
                  order by size desc, id asc
                  limit {limit} offset {offset}"
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, i64>(2).unwrap_or(0),
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, i64>(5).unwrap_or(0),
                ))
            })?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            let _ = &uid_c2;
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let total = if !rows.is_empty() {
        rows[0].5
    } else {
        let inner_c = inner.clone();
        let where_c = where_sql.clone();
        state
            .db
            .read(move |conn| {
                let sql = format!("select count(*) as n from ({inner_c}) {where_c}");
                conn.query_row(&sql, [], |r| r.get::<_, i64>(0))
                    .map_err(Into::into)
            })
            .await
            .unwrap_or(0)
    };
    let items: Vec<Value> = rows
        .iter()
        .map(|(id, name, size, cp, cf, _)| {
            json!({
                "id": id,
                "name": name,
                "size": size,
                "coverPhotoId": cp,
                "coverFaceId": cf,
            })
        })
        .collect();
    let next_cursor = if items.len() as i64 == limit {
        Some((offset + limit).to_string())
    } else {
        None
    };
    json_ok(json!({
        "total": total,
        "items": items,
        "nextCursor": next_cursor,
    }))
}

// ---------------------------------------------------------------------------
// GET /api/v1/photo/faces
// ---------------------------------------------------------------------------

pub async fn faces_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let cluster_id = qs(&query, "id");
    let with_cluster = qs(&query, "togetherWith").trim().to_string();
    let limit = js_num(query.get("limit"))
        .filter(|n| n.is_finite() && *n != 0.0)
        .unwrap_or(500.0);
    let limit = clamp_f(limit, 1.0, 5000.0).trunc() as i64;
    let offset = js_num(query.get("cursor"))
        .filter(|n| n.is_finite())
        .unwrap_or(0.0)
        .max(0.0)
        .trunc() as i64;
    let uid = crate::video::uid_of(&req);
    let with_filter = if with_cluster.is_empty() {
        String::new()
    } else {
        format!(
            "and exists (select 1 from photo_faces fw where fw.photo_id = i.id and fw.cluster_id = {})",
            q(&with_cluster)
        )
    };
    let uid_c = uid.clone();
    let cid_c = cluster_id.clone();
    let wf_c = with_filter.clone();
    let total: i64 = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select count(*) as n
                   from photo_faces f join photo_items i on i.id = f.photo_id
                  where f.cluster_id = {} and {}
                    and i.library_id in (select id from photo_library_scope where owner_id = {})
                    {wf_c}",
                q(&cid_c),
                not_trashed("i", &uid_c),
                q(&uid_c)
            );
            conn.query_row(&sql, [], |r| r.get::<_, i64>(0))
                .map_err(Into::into)
        })
        .await
        .unwrap_or(0);
    let uid_c = uid.clone();
    let cid_c = cluster_id.clone();
    let wf_c = with_filter.clone();
    let rows: Vec<(
        String,
        String,
        f64,
        String,
        i64,
        Option<f64>,
        Option<f64>,
        Option<f64>,
        Option<f64>,
    )> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select f.id, f.photo_id, f.score, i.rel_path, i.taken_at,
                            f.box_left, f.box_top, f.box_width, f.box_height
                       from photo_faces f join photo_items i on i.id = f.photo_id
                      where f.cluster_id = {} and {}
                        and i.library_id in (select id from photo_library_scope where owner_id = {})
                        {wf_c}
                      order by i.taken_at desc, f.id asc limit {limit} offset {offset}",
                q(&cid_c),
                not_trashed("i", &uid_c),
                q(&uid_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, f64>(2).unwrap_or(0.0),
                    r.get::<_, String>(3).unwrap_or_default(),
                    r.get::<_, i64>(4).unwrap_or(0),
                    r.get::<_, Option<f64>>(5)?,
                    r.get::<_, Option<f64>>(6)?,
                    r.get::<_, Option<f64>>(7)?,
                    r.get::<_, Option<f64>>(8)?,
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
    let items: Vec<Value> = rows
        .iter()
        .map(
            |(id, photo_id, score, rel_path, taken_at, bl, bt, bw, bh)| {
                json!({
                    "id": id,
                    "photoId": photo_id,
                    "path": rel_path,
                    "takenAt": taken_at,
                    "score": jn(*score),
                    "boxLeft": bl.map(|v| jn(v)),
                    "boxTop": bt.map(|v| jn(v)),
                    "boxWidth": bw.map(|v| jn(v)),
                    "boxHeight": bh.map(|v| jn(v)),
                })
            },
        )
        .collect();
    let next_cursor = if items.len() as i64 == limit {
        Some((offset + limit).to_string())
    } else {
        None
    };
    json_ok(json!({
        "total": total,
        "nextCursor": next_cursor,
        "items": items,
    }))
}

// ---------------------------------------------------------------------------
// GET /api/v1/photo/face/image
// ---------------------------------------------------------------------------

static CROP_SEM: LazyLock<tokio::sync::Semaphore> = LazyLock::new(|| {
    let n = std::env::var("COLANAS_FACE_IMAGE_CONCURRENCY")
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v != 0.0)
        .map(|v| v.max(1.0).trunc() as usize)
        .unwrap_or(4);
    tokio::sync::Semaphore::new(n)
});

fn redirect_to(location: &str) -> Response {
    let mut res = Response::new(Body::empty());
    *res.status_mut() = StatusCode::FOUND;
    if let Ok(v) = HeaderValue::from_str(location) {
        res.headers_mut().insert(header::LOCATION, v);
    }
    res
}

fn thumb_url(rel_path: &str, size: i64) -> String {
    format!(
        "/api/v1/files/thumb?path={}&size={size}",
        crate::discover_remote::encode_uri_component(rel_path)
    )
}

struct FaceImageRow {
    rel_path: String,
    box_left: Option<f64>,
    box_top: Option<f64>,
    box_width: Option<f64>,
    box_height: Option<f64>,
    img_width: Option<f64>,
    img_height: Option<f64>,
}

pub async fn face_image(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let face_id = qs(&query, "id").trim().to_string();
    let size = js_num(query.get("size"))
        .filter(|n| n.is_finite() && *n != 0.0)
        .unwrap_or(160.0);
    let size = clamp_f(size, 48.0, 512.0).trunc() as i64;
    if face_id.is_empty() {
        return err(&req, ApiError::bad_request("id required"));
    }
    let fid_c = face_id.clone();
    let row: Option<FaceImageRow> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select f.photo_id, i.rel_path, f.box_left, f.box_top, f.box_width, f.box_height,
                        f.img_width, f.img_height
                   from photo_faces f join photo_items i on i.id = f.photo_id
                  where f.id = {}",
                q(&fid_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok(FaceImageRow {
                    rel_path: r.get::<_, String>(1).unwrap_or_default(),
                    box_left: r.get::<_, Option<f64>>(2)?,
                    box_top: r.get::<_, Option<f64>>(3)?,
                    box_width: r.get::<_, Option<f64>>(4)?,
                    box_height: r.get::<_, Option<f64>>(5)?,
                    img_width: r.get::<_, Option<f64>>(6)?,
                    img_height: r.get::<_, Option<f64>>(7)?,
                })
            })?;
            let mut out = None;
            for r in mapped {
                out = Some(r?);
                break;
            }
            Ok(out)
        })
        .await
        .unwrap_or(None);
    let Some(row) = row else {
        return err(&req, ApiError::not_found("face not found"));
    };
    let has_box = row.box_left.is_some()
        && row.box_top.is_some()
        && row.box_width.unwrap_or(0.0) > 0.0
        && row.box_height.unwrap_or(0.0) > 0.0;
    if !has_box {
        return redirect_to(&thumb_url(&row.rel_path, size));
    }
    let root = crate::files::fs_root::files_root();
    let abs = match crate::files::fs_root::resolve_any_path(&root, Some(&row.rel_path)) {
        Ok(v) => v,
        Err(_) => return err(&req, ApiError::not_found("source missing")),
    };
    let bl = row.box_left.unwrap_or(0.0);
    let bt = row.box_top.unwrap_or(0.0);
    let bw = row.box_width.unwrap_or(0.0);
    let bh = row.box_height.unwrap_or(0.0);
    let hash_input = format!(
        "{face_id}:{}:{}:{}:{}:{size}",
        num_text(bl),
        num_text(bt),
        num_text(bw),
        num_text(bh)
    );
    let digest = Sha1::digest(hash_input.as_bytes());
    let hash: String = hex::encode(digest).chars().take(32).collect();
    let out = state.data_dir.join("faces").join(format!("{hash}.jpg"));
    if !out.exists() {
        let Some(ff) = ffmpeg_path() else {
            return err(
                &req,
                ApiError::code(ErrorCode::MediaUnavailable, "ffmpeg missing"),
            );
        };
        let iw = row.img_width.unwrap_or(0.0);
        let ih = row.img_height.unwrap_or(0.0);
        if iw == 0.0 || ih == 0.0 {
            return redirect_to(&thumb_url(&row.rel_path, size));
        }
        let extend = env_num_or("COLANAS_FACE_IMAGE_EXTEND", 0.2);
        let top_extra = env_num_or("COLANAS_FACE_IMAGE_TOP_EXTRA", 0.12);
        let cx = bl + bw / 2.0;
        let cy = bt + bh / 2.0;
        let base = bw.max(bh);
        let crop_size = ((base * (1.0 + extend * 2.0)).round()).min((2.0f64).max(iw.min(ih)));
        let left = (0.0f64).max((iw - crop_size).min((cx - crop_size / 2.0).round()));
        let top =
            (0.0f64).max((ih - crop_size).min((cy - crop_size / 2.0 - base * top_extra).round()));
        let cs = num_text(crop_size);
        let vf = format!(
            "crop={cs}:{cs}:{}:{},scale={size}:{size}:force_original_aspect_ratio=increase,crop={size}:{size}",
            num_text(left),
            num_text(top)
        );
        let _permit = CROP_SEM.acquire().await.ok();
        if let Some(parent) = out.parent() {
            let _ = tokio::fs::create_dir_all(parent).await;
        }
        let ok = crop_with_ffmpeg(&ff, &abs, &vf, &out).await;
        if !ok {
            return redirect_to(&thumb_url(&row.rel_path, size));
        }
    }
    let etag = format!("\"face-{hash}\"");
    let inm = req
        .headers()
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let mut res = Response::new(Body::empty());
    if let Ok(v) = HeaderValue::from_str(&etag) {
        res.headers_mut().insert(header::ETAG, v);
    }
    if inm.contains(&etag) {
        *res.status_mut() = StatusCode::NOT_MODIFIED;
        return res;
    }
    let bytes = match tokio::fs::read(&out).await {
        Ok(b) => b,
        Err(_) => return err(&req, ApiError::internal("crop failed")),
    };
    *res.status_mut() = StatusCode::OK;
    res.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=604800, immutable"),
    );
    *res.body_mut() = Body::from(bytes);
    res
}

fn env_num_or(name: &str, fallback: f64) -> f64 {
    match std::env::var(name) {
        Ok(raw) if !raw.trim().is_empty() => raw
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|x| x.is_finite())
            .unwrap_or(fallback),
        _ => fallback,
    }
}

async fn crop_with_ffmpeg(ff: &str, abs: &str, vf: &str, out: &std::path::Path) -> bool {
    let status = tokio::process::Command::new(ff)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-i",
            abs,
            "-vf",
            vf,
            "-frames:v",
            "1",
            &out.to_string_lossy(),
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await;
    match status {
        Ok(s) => s.success() && tokio::fs::try_exists(out).await.unwrap_or(false),
        Err(_) => false,
    }
}

// ---------------------------------------------------------------------------
// POST /api/v1/photo/faces/backfill
// ---------------------------------------------------------------------------

pub async fn face_backfill(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let limit = body_num(&body, "limit");
    let limit = if limit.is_finite() && limit != 0.0 {
        clamp_f(limit, 1.0, 5000.0).trunc() as i64
    } else {
        500
    };
    let ids: Vec<String> = str_ids(body.get("photoIds"))
        .into_iter()
        .filter(|v| !v.trim().is_empty())
        .collect();
    let where_ids = if ids.is_empty() {
        String::new()
    } else {
        format!("and i.id in {}", in_list(&ids))
    };
    let rows: Vec<(String, String)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select distinct i.id, i.rel_path
                   from photo_faces f join photo_items i on i.id = f.photo_id
                  where i.in_trash = 0 and f.box_left is null
                    {where_ids}
                  order by i.taken_at desc
                  limit {limit}"
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1).unwrap_or_default(),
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
    let s = match ensure_sidecar(&state).await {
        Ok(s) => s,
        Err(e) => return err(&req, ApiError::internal(e)),
    };
    let root = crate::files::fs_root::files_root();
    let mut photos = 0i64;
    let mut faces = 0i64;
    let mut too_small = 0i64;
    let mut skipped = 0i64;
    let min_ratio = face_min_width_ratio();
    for (photo_id, rel_path) in &rows {
        let Ok(abs) = crate::files::fs_root::resolve_any_path(&root, Some(rel_path)) else {
            skipped += 1;
            continue;
        };
        if !std::path::Path::new(&abs).exists() {
            skipped += 1;
            continue;
        }
        let out = match s
            .request(
                "analyze",
                json!({"src": abs, "faces": true, "scenes": false, "embed": false}),
                600_000,
            )
            .await
        {
            Ok(v) => v,
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
        let _ = state
            .db
            .write({
                let pid = photo_id.clone();
                move |tx| {
                    tx.execute(
                        &format!("delete from photo_faces where photo_id = {}", q(&pid)),
                        [],
                    )?;
                    Ok(())
                }
            })
            .await;
        let mut used: HashSet<String> = HashSet::new();
        let faces_arr = out
            .get("faces")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        for face in &faces_arr {
            let iw = js_num(face.get("imgWidth")).unwrap_or(0.0);
            let box_v = face.get("box").filter(|v| v.is_object());
            let bw = box_v.and_then(|b| js_num(b.get("width"))).unwrap_or(0.0);
            if box_v.is_some() && iw > 0.0 && bw / iw < min_ratio {
                too_small += 1;
                continue;
            }
            let score = js_num(face.get("score")).unwrap_or(0.0);
            let quality = js_num(face.get("quality"))
                .filter(|q| q.is_finite())
                .unwrap_or_else(|| (if score.is_finite() { score } else { 0.0 } * 100.0).round());
            let pose = face.get("pose");
            let pose_yaw = pose
                .and_then(|p| js_num(p.get("yaw")))
                .filter(|v| v.is_finite());
            let pose_roll = pose
                .and_then(|p| js_num(p.get("roll")))
                .filter(|v| v.is_finite());
            let pose_iod = pose
                .and_then(|p| js_num(p.get("iod")))
                .filter(|v| v.is_finite());
            let emb: Vec<f32> = face
                .get("emb")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().map(|x| x.as_f64().unwrap_or(0.0) as f32).collect())
                .unwrap_or_default();
            let box_rect = box_v.map(|b| FaceBox {
                left: js_num(b.get("left")).unwrap_or(0.0),
                top: js_num(b.get("top")).unwrap_or(0.0),
                width: bw,
                height: js_num(b.get("height")).unwrap_or(0.0),
                img_width: if iw > 0.0 { Some(iw) } else { None },
                img_height: {
                    let ih = js_num(face.get("imgHeight")).unwrap_or(0.0);
                    if ih > 0.0 { Some(ih) } else { None }
                },
            });
            let input = AssignInput {
                quality,
                score: Some(if score.is_finite() { score } else { 0.0 }),
                pose_yaw,
                pose_roll,
                pose_iod,
                box_rect,
            };
            match assign_cluster(&state, &emb, photo_id, input, &mut used).await {
                Ok(Some(_)) => faces += 1,
                Ok(None) => {}
                Err(_) => {}
            }
        }
        photos += 1;
    }
    let remaining: i64 = state
        .db
        .read(move |conn| {
            conn.query_row(
                "select count(distinct i.id) as n
                   from photo_faces f join photo_items i on i.id = f.photo_id
                  where i.in_trash = 0 and f.box_left is null",
                [],
                |r| r.get::<_, i64>(0),
            )
            .map_err(Into::into)
        })
        .await
        .unwrap_or(0);
    json_ok(json!({
        "photos": photos,
        "faces": faces,
        "facesTooSmall": too_small,
        "remaining": remaining,
        "skipped": skipped,
    }))
}

// ---------------------------------------------------------------------------
// POST /api/v1/photo/faces/dissolve
// ---------------------------------------------------------------------------

pub async fn face_dissolve(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let id = body_str(&body, "clusterId").trim().to_string();
    if id.is_empty() {
        return err(&req, ApiError::bad_request("clusterId required"));
    }
    let id_c = id.clone();
    let exists: i64 = state
        .db
        .read(move |conn| {
            conn.query_row(
                &format!(
                    "select count(*) as n from photo_face_clusters where id = {}",
                    q(&id_c)
                ),
                [],
                |r| r.get::<_, i64>(0),
            )
            .map_err(Into::into)
        })
        .await
        .unwrap_or(0);
    if exists == 0 {
        return err(&req, ApiError::not_found("cluster not found"));
    }
    let id_w = id.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                &format!(
                    "update photo_faces set cluster_id = null where cluster_id = {}",
                    q(&id_w)
                ),
                [],
            )?;
            tx.execute(
                &format!("delete from photo_face_clusters where id = {}", q(&id_w)),
                [],
            )?;
            Ok(())
        })
        .await;
    invalidate_index();
    json_ok(json!({"ok": true}))
}

// ---------------------------------------------------------------------------
// POST /api/v1/photo/faces/hide
// ---------------------------------------------------------------------------

pub async fn face_hide(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let raw: Vec<String> = str_ids(body.get("ids"))
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let ids = uniq_nonempty(raw, 200);
    let hidden = body.get("hidden") != Some(&Value::Bool(false));
    if ids.is_empty() {
        return json_ok(json!({"ok": true, "affected": 0}));
    }
    let h = if hidden { 1 } else { 0 };
    let ids_w = ids.clone();
    let affected = state
        .db
        .write(move |tx| {
            let sql = format!(
                "update photo_face_clusters set hidden = {h} where id in {}",
                in_list(&ids_w)
            );
            let n = tx.execute(&sql, [])?;
            Ok(n)
        })
        .await
        .unwrap_or(0);
    json_ok(json!({"ok": true, "affected": affected as i64}))
}

// ---------------------------------------------------------------------------
// POST /api/v1/photo/faces/sweep
// ---------------------------------------------------------------------------

fn refresh_cluster_stats(conn: &rusqlite::Connection, cid: &str) -> rusqlite::Result<()> {
    let now = now_sec();
    conn.execute(
        &format!(
            "update photo_face_clusters
                set size = (select count(distinct photo_id) from photo_faces where cluster_id = {}),
                    updated_at = {now}
              where id = {}",
            q(cid),
            q(cid)
        ),
        [],
    )?;
    Ok(())
}

fn fix_cover_face(conn: &rusqlite::Connection, cid: &str) -> rusqlite::Result<()> {
    let now = now_sec();
    conn.execute(
        &format!(
            "update photo_face_clusters
                set cover_face_id = null, cover_photo_id = null, updated_at = {now}
              where id = {}
                and cover_face_id is not null
                and not exists (
                  select 1 from photo_faces f
                   where f.id = photo_face_clusters.cover_face_id
                     and f.cluster_id = {}
                )",
            q(cid),
            q(cid)
        ),
        [],
    )?;
    Ok(())
}

pub async fn face_sweep(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let t0 = Instant::now();
    let frag_raw = body_num(&body, "fragmentMax");
    let fragment_max = if frag_raw.is_finite() {
        frag_raw
    } else {
        face_sweep_fragment_max()
    }
    .max(0.0);
    let limit_raw = body_num(&body, "limit");
    let limit = if limit_raw.is_finite() {
        limit_raw.max(0.0)
    } else {
        0.0
    };
    let only_named_opt = body.get("onlyNamed").and_then(|v| v.as_bool());
    let dry_run = body.get("dryRun") == Some(&Value::Bool(true));

    let mut fragments = 0i64;
    let mut unbound = 0i64;
    if fragment_max > 0.0 {
        // 未命名 + 成员数很少的碎片簇
        let frag_rows: Vec<(String, i64)> = state
            .db
            .read(move |conn| {
                let mut st = conn.prepare(
                    "select c.id, (select count(*) from photo_faces f where f.cluster_id = c.id) as n
                       from photo_face_clusters c
                      where (c.name is null or c.name = '')",
                )?;
                let mapped = st.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1).unwrap_or(0),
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
        let frag: Vec<(String, i64)> = frag_rows
            .into_iter()
            .filter(|(_, n)| (*n as f64) <= fragment_max)
            .collect();
        fragments = frag.len() as i64;
        if !frag.is_empty() && !dry_run {
            let added = state
                .db
                .write(move |tx| {
                    let mut unb = 0i64;
                    for (cid, n) in &frag {
                        unb += *n;
                        tx.execute(
                            &format!(
                                "update photo_faces set cluster_id = null where cluster_id = {}",
                                q(cid)
                            ),
                            [],
                        )?;
                        tx.execute(
                            &format!("delete from photo_face_clusters where id = {}", q(cid)),
                            [],
                        )?;
                    }
                    Ok(unb)
                })
                .await
                .unwrap_or(0);
            unbound += added;
        }
    }

    invalidate_index();
    load_index(&state).await;

    let shortlist = {
        let raw = env_num_or("COLANAS_FACE_SWEEP_SHORTLIST", 48.0);
        let v = if raw != 0.0 { raw } else { 48.0 };
        v.max(16.0).min(128.0) as usize
    };
    let batch = {
        let raw = env_num_or("COLANAS_FACE_SWEEP_BATCH", 2000.0);
        let v = if raw != 0.0 { raw } else { 2000.0 };
        v.max(200.0).min(5000.0) as i64
    };
    let only_named = only_named_opt.unwrap_or_else(face_sweep_only_named);
    let named_ids: HashSet<String> = state
        .db
        .read(|conn| {
            let mut st = conn.prepare(
                "select id from photo_face_clusters where name is not null and name <> ''",
            )?;
            let mapped = st.query_map([], |r| r.get::<_, String>(0))?;
            let mut out = HashSet::new();
            for r in mapped {
                out.insert(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();

    let sweep_sim = face_sweep_sim();
    let third_sim = face_sweep_third_sim();
    let margin = face_sweep_margin();
    let min_sim = sweep_sim.min(third_sim);

    let mut by_cluster: Vec<(String, Vec<String>)> = Vec::new();
    let mut idx_map: HashMap<String, usize> = HashMap::new();
    let mut scanned = 0i64;
    let mut last_id = String::new();
    loop {
        let last_c = last_id.clone();
        let rows: Vec<(String, Vec<u8>)> = state
            .db
            .read(move |conn| {
                let sql = format!(
                    "select id, emb from photo_faces
                      where cluster_id is null and emb is not null and id > {}
                      order by id asc limit {batch}",
                    q(&last_c)
                );
                let mut st = conn.prepare(&sql)?;
                let mapped = st.query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
                })?;
                let mut out = Vec::new();
                for r in mapped {
                    out.push(r?);
                }
                Ok(out)
            })
            .await
            .unwrap_or_default();
        if rows.is_empty() {
            break;
        }
        for (rid, emb) in &rows {
            last_id = rid.clone();
            scanned += 1;
            let vec = from_buffer(emb);
            let per = match_clusters(&vec, min_sim, 0.0, None, shortlist);
            let mut best: Option<(String, f64, f64, Vec<f64>)> = None;
            let mut runner_up = 0f64;
            for (cid, m) in &per {
                if only_named && !named_ids.contains(cid) {
                    continue;
                }
                let better = match &best {
                    None => true,
                    Some((_, _, score, _)) => m.score > *score,
                };
                if better {
                    if let Some((_, _, score, _)) = &best {
                        if *score > runner_up {
                            runner_up = *score;
                        }
                    }
                    best = Some((cid.clone(), m.best, m.score, m.top.clone()));
                } else if m.score > runner_up {
                    runner_up = m.score;
                }
            }
            let Some((cid, b_best, b_score, b_top)) = best else {
                continue;
            };
            if b_best < sweep_sim {
                continue;
            }
            if b_top.len() < 3 || b_top[2] < third_sim {
                continue;
            }
            if runner_up > 0.0 && runner_up >= b_score - margin {
                continue;
            }
            if let Some(&pos) = idx_map.get(&cid) {
                by_cluster[pos].1.push(rid.clone());
            } else {
                idx_map.insert(cid.clone(), by_cluster.len());
                by_cluster.push((cid, vec![rid.clone()]));
            }
        }
        if limit > 0.0 && (scanned as f64) >= limit {
            break;
        }
    }
    let mut assigned = 0i64;
    for (_, list) in &by_cluster {
        assigned += list.len() as i64;
    }
    if !dry_run && assigned > 0 {
        let by_c = by_cluster.clone();
        let _ = state
            .db
            .write(move |tx| {
                for (cid, ids) in &by_c {
                    for id in ids {
                        tx.execute(
                            &format!(
                                "update photo_faces set cluster_id = {} where id = {}",
                                q(cid),
                                q(id)
                            ),
                            [],
                        )?;
                    }
                    refresh_cluster_stats(tx, cid)?;
                }
                Ok(())
            })
            .await;
        invalidate_index();
    }
    let elapsed_ms = t0.elapsed().as_millis() as i64;
    json_ok(json!({
        "candidates": scanned,
        "fragments": fragments,
        "unbound": unbound,
        "assigned": assigned,
        "left": scanned - assigned,
        "elapsedMs": elapsed_ms,
    }))
}

// ---------------------------------------------------------------------------
// POST /api/v1/photo/faces/name
// ---------------------------------------------------------------------------

pub async fn face_name(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let id = body_str(&body, "clusterId");
    let name: String = body_str(&body, "name").trim().chars().take(64).collect();
    let id_c = id.clone();
    let exists: i64 = state
        .db
        .read(move |conn| {
            conn.query_row(
                &format!(
                    "select count(*) as n from photo_face_clusters where id = {}",
                    q(&id_c)
                ),
                [],
                |r| r.get::<_, i64>(0),
            )
            .map_err(Into::into)
        })
        .await
        .unwrap_or(0);
    if exists == 0 {
        return err(&req, ApiError::not_found("cluster not found"));
    }
    let now = now_sec();
    let name_opt: Option<String> = if name.is_empty() { None } else { Some(name) };
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                &format!(
                    "update photo_face_clusters set name = {}, updated_at = {now} where id = {}",
                    match &name_opt {
                        Some(n) => q(n),
                        None => "null".to_string(),
                    },
                    q(&id)
                ),
                [],
            )?;
            Ok(())
        })
        .await;
    json_ok(json!({"ok": true}))
}

// ---------------------------------------------------------------------------
// POST /api/v1/photo/faces/merge
// ---------------------------------------------------------------------------

pub async fn face_merge(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let from_id = body_str(&body, "fromId");
    let to_id = body_str(&body, "toId");
    if from_id.is_empty() || to_id.is_empty() || from_id == to_id {
        return err(&req, ApiError::bad_request("fromId and toId required"));
    }
    let from_c = from_id.clone();
    let to_c = to_id.clone();
    let (target_ok, source_ok): (bool, bool) = state
        .db
        .read(move |conn| {
            let t: i64 = conn
                .query_row(
                    &format!(
                        "select count(*) as n from photo_face_clusters where id = {}",
                        q(&to_c)
                    ),
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap_or(0);
            let s: i64 = conn
                .query_row(
                    &format!(
                        "select count(*) as n from photo_face_clusters where id = {}",
                        q(&from_c)
                    ),
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap_or(0);
            Ok((t > 0, s > 0))
        })
        .await
        .unwrap_or((false, false));
    if !target_ok || !source_ok {
        return err(&req, ApiError::bad_request("cluster not found"));
    }
    load_index(&state).await;
    let owner = crate::video::uid_of(&req);
    match merge_cluster_pair(&state, &from_id, &to_id, &owner).await {
        Ok(moved) => json_ok(json!({"moved": moved as i64, "clusterId": to_id})),
        Err(_) => err(&req, ApiError::bad_request("cluster not found")),
    }
}

// ---------------------------------------------------------------------------
// POST /api/v1/photo/faces/move
// ---------------------------------------------------------------------------

pub async fn face_move(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let face_id = body_str(&body, "faceId");
    if face_id.is_empty() {
        return err(&req, ApiError::bad_request("faceId required"));
    }
    let to_cluster = match body.get("toClusterId") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(v) => Some(js_string(Some(v))),
    };
    let fid_c = face_id.clone();
    let face: Option<Option<String>> = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&format!(
                "select cluster_id from photo_faces where id = {}",
                q(&fid_c)
            ))?;
            let mapped = st.query_map([], |r| r.get::<_, Option<String>>(0))?;
            let mut out = None;
            for r in mapped {
                out = Some(r?);
                break;
            }
            Ok(out)
        })
        .await
        .unwrap_or(None);
    let Some(from_cluster) = face else {
        return err(&req, ApiError::bad_request("face not found"));
    };
    if let Some(tc) = &to_cluster {
        let tc_c = tc.clone();
        let exists: i64 = state
            .db
            .read(move |conn| {
                conn.query_row(
                    &format!(
                        "select count(*) as n from photo_face_clusters where id = {}",
                        q(&tc_c)
                    ),
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .map_err(Into::into)
            })
            .await
            .unwrap_or(0);
        if exists == 0 {
            return err(&req, ApiError::bad_request("target cluster not found"));
        }
    }
    if from_cluster == to_cluster {
        return json_ok(json!({"ok": true, "clusterId": to_cluster}));
    }
    let fid_w = face_id.clone();
    let to_w = to_cluster.clone();
    let from_w = from_cluster.clone();
    let _ = state
        .db
        .write(move |tx| {
            let to_sql = match &to_w {
                Some(c) => q(c),
                None => "null".to_string(),
            };
            tx.execute(
                &format!(
                    "update photo_faces set cluster_id = {to_sql} where id = {}",
                    q(&fid_w)
                ),
                [],
            )?;
            if let Some(fc) = &from_w {
                refresh_cluster_stats(tx, fc)?;
            }
            if let Some(tc) = &to_w {
                refresh_cluster_stats(tx, tc)?;
            }
            Ok(())
        })
        .await;
    invalidate_index();
    load_index(&state).await;
    json_ok(json!({"ok": true, "clusterId": to_cluster}))
}

// ---------------------------------------------------------------------------
// POST /api/v1/photo/faces/batch-move
// ---------------------------------------------------------------------------

pub async fn face_batch_move(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let raw: Vec<String> = str_ids(body.get("faceIds"))
        .into_iter()
        .filter(|x| !x.is_empty())
        .collect();
    let ids = uniq_nonempty(raw, 500);
    if ids.is_empty() {
        return err(&req, ApiError::bad_request("faceIds required"));
    }
    let to_cluster = match body.get("toClusterId") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(v) => Some(js_string(Some(v))),
    };
    if let Some(tc) = &to_cluster {
        let tc_c = tc.clone();
        let exists: i64 = state
            .db
            .read(move |conn| {
                conn.query_row(
                    &format!(
                        "select count(*) as n from photo_face_clusters where id = {}",
                        q(&tc_c)
                    ),
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .map_err(Into::into)
            })
            .await
            .unwrap_or(0);
        if exists == 0 {
            return err(&req, ApiError::bad_request("target cluster not found"));
        }
    }
    let ids_c = ids.clone();
    let rows: Vec<(String, Option<String>)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select id, cluster_id from photo_faces where id in {}",
                in_list(&ids_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
            })?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let changed: Vec<String> = rows
        .iter()
        .filter(|(_, cid)| cid != &to_cluster)
        .map(|(id, _)| id.clone())
        .collect();
    let mut affected_set: Vec<String> = Vec::new();
    for (_, cid) in &rows {
        if let Some(c) = cid {
            if !affected_set.contains(c) {
                affected_set.push(c.clone());
            }
        }
    }
    if let Some(tc) = &to_cluster {
        if !affected_set.contains(tc) {
            affected_set.push(tc.clone());
        }
    }
    let changed_w = changed.clone();
    let to_w = to_cluster.clone();
    let aff_w = affected_set.clone();
    let _ = state
        .db
        .write(move |tx| {
            if !changed_w.is_empty() {
                let to_sql = match &to_w {
                    Some(c) => q(c),
                    None => "null".to_string(),
                };
                tx.execute(
                    &format!(
                        "update photo_faces set cluster_id = {to_sql} where id in {}",
                        in_list(&changed_w)
                    ),
                    [],
                )?;
            }
            for cid in &aff_w {
                refresh_cluster_stats(tx, cid)?;
                fix_cover_face(tx, cid)?;
            }
            Ok(())
        })
        .await;
    invalidate_index();
    load_index(&state).await;
    json_ok(json!({
        "affected": changed.len() as i64,
        "skipped": (ids.len() - changed.len()) as i64,
        "clusters": affected_set.len() as i64,
    }))
}

// ---------------------------------------------------------------------------
// POST /api/v1/photo/faces/batch-remove
// ---------------------------------------------------------------------------

pub async fn face_batch_remove(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let raw: Vec<String> = str_ids(body.get("faceIds"))
        .into_iter()
        .filter(|x| !x.is_empty())
        .collect();
    let ids = uniq_nonempty(raw, 500);
    if ids.is_empty() {
        return err(&req, ApiError::bad_request("faceIds required"));
    }
    let ids_c = ids.clone();
    let rows: Vec<(String, Option<String>)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select id, cluster_id from photo_faces where id in {}",
                in_list(&ids_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
            })?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    if rows.is_empty() {
        return err(&req, ApiError::bad_request("face not found"));
    }
    let real_ids: Vec<String> = rows.iter().map(|(id, _)| id.clone()).collect();
    let mut affected_set: Vec<String> = Vec::new();
    for (_, cid) in &rows {
        if let Some(c) = cid {
            if !affected_set.contains(c) {
                affected_set.push(c.clone());
            }
        }
    }
    let real_w = real_ids.clone();
    let aff_w = affected_set.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                &format!("delete from photo_faces where id in {}", in_list(&real_w)),
                [],
            )?;
            // 一个人脸都没剩的簇直接清掉（与 photoFacePurge 同款口径）
            tx.execute(
                "delete from photo_face_clusters
                  where not exists (
                    select 1 from photo_faces f where f.cluster_id = photo_face_clusters.id
                  )",
                [],
            )?;
            for cid in &aff_w {
                refresh_cluster_stats(tx, cid)?;
                fix_cover_face(tx, cid)?;
            }
            Ok(())
        })
        .await;
    invalidate_index();
    load_index(&state).await;
    json_ok(json!({
        "affected": real_ids.len() as i64,
        "skipped": (ids.len() - real_ids.len()) as i64,
        "clusters": affected_set.len() as i64,
    }))
}

// ---------------------------------------------------------------------------
// POST /api/v1/photo/faces/cover
// ---------------------------------------------------------------------------

pub async fn face_cover(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let cluster_id = body_str(&body, "clusterId");
    let photo_id = body_str(&body, "photoId");
    if cluster_id.is_empty() || photo_id.is_empty() {
        return err(&req, ApiError::bad_request("clusterId/photoId required"));
    }
    let cc = cluster_id.clone();
    let pc = photo_id.clone();
    let face_id: Option<String> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select id from photo_faces
                  where cluster_id = {} and photo_id = {}
                  order by coalesce(box_width * box_height, 0) desc, created_at asc
                  limit 1",
                q(&cc),
                q(&pc)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| r.get::<_, String>(0))?;
            let mut out = None;
            for r in mapped {
                out = Some(r?);
                break;
            }
            Ok(out)
        })
        .await
        .unwrap_or(None);
    let Some(face_id) = face_id else {
        return err(&req, ApiError::bad_request("photo not in cluster"));
    };
    let now = now_sec();
    let cc_w = cluster_id.clone();
    let pc_w = photo_id.clone();
    let fid_w = face_id.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                &format!(
                    "update photo_face_clusters
                        set cover_photo_id = {}, cover_face_id = {}, updated_at = {now}
                      where id = {}",
                    q(&pc_w),
                    q(&fid_w),
                    q(&cc_w)
                ),
                [],
            )?;
            Ok(())
        })
        .await;
    json_ok(json!({"ok": true, "coverPhotoId": photo_id, "coverFaceId": face_id}))
}

// ---------------------------------------------------------------------------
// POST /api/v1/photo/faces/merge-candidates
// ---------------------------------------------------------------------------

struct CandCluster {
    id: String,
    name: Option<String>,
    size: i64,
    vec: Option<Vec<f32>>,
    cover_face_id: Option<String>,
}

pub async fn face_merge_candidates(
    State(state): State<Arc<KernelState>>,
    req: Request,
) -> Response {
    let body = body_json(&req);
    let default_sim = {
        let v = face_merge_sim();
        let v = if v == 0.0 { 0.76 } else { v };
        clamp_f(v, 0.3, 0.99)
    };
    let min_sim_raw = body_num(&body, "minSim");
    let min_sim = clamp_f(
        if min_sim_raw.is_finite() && min_sim_raw != 0.0 {
            min_sim_raw
        } else {
            default_sim
        },
        0.3,
        0.99,
    );
    let ev_raw = body_num(&body, "minEvidence");
    let min_evidence = clamp_f(
        if ev_raw.is_finite() && ev_raw != 0.0 {
            ev_raw
        } else {
            2.0
        },
        1.0,
        50.0,
    )
    .trunc() as i64;
    let lim_raw = body_num(&body, "limit");
    let limit = clamp_f(
        if lim_raw.is_finite() && lim_raw != 0.0 {
            lim_raw
        } else {
            30.0
        },
        1.0,
        200.0,
    )
    .trunc() as i64;

    load_index(&state).await;
    let cluster_rows: Vec<(String, Option<String>, i64, Option<Vec<u8>>, Option<String>)> = state
        .db
        .read(|conn| {
            let mut st = conn.prepare(
                "select id, name, size, centroid, cover_face_id
                   from photo_face_clusters
                  order by size desc
                  limit 2000",
            )?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, i64>(2).unwrap_or(0),
                    r.get::<_, Option<Vec<u8>>>(3)?,
                    r.get::<_, Option<String>>(4)?,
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
    let mut clusters: HashMap<String, CandCluster> = HashMap::new();
    for (id, name, size, centroid, cover_face_id) in &cluster_rows {
        clusters.insert(
            id.clone(),
            CandCluster {
                id: id.clone(),
                name: name.clone(),
                size: *size,
                vec: centroid.as_ref().map(|b| from_buffer(b)),
                cover_face_id: cover_face_id.clone(),
            },
        );
    }
    if clusters.len() < 2 {
        return json_ok(json!({"items": [], "scanned": clusters.len() as i64, "pairs": 0}));
    }
    let face_rows: Vec<(Option<String>, Vec<u8>)> = state
        .db
        .read(|conn| {
            let mut st = conn
                .prepare("select cluster_id, emb from photo_faces where cluster_id is not null")?;
            let mapped = st.query_map([], |r| {
                Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Vec<u8>>(1)?))
            })?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let mut votes: Vec<(String, i64)> = Vec::new();
    let mut vote_idx: HashMap<String, usize> = HashMap::new();
    for (cid, emb) in &face_rows {
        let Some(own) = cid else { continue };
        if own.is_empty() {
            continue;
        }
        let vec = from_buffer(emb);
        let nb = neighbor_clusters(&vec, 24);
        for (n_cid, _sim) in nb {
            if n_cid.is_empty() || &n_cid == own {
                continue;
            }
            if !clusters.contains_key(&n_cid) || !clusters.contains_key(own) {
                continue;
            }
            let key = if own.as_str() < n_cid.as_str() {
                format!("{own}|{n_cid}")
            } else {
                format!("{n_cid}|{own}")
            };
            if let Some(&pos) = vote_idx.get(&key) {
                votes[pos].1 += 1;
            } else {
                vote_idx.insert(key.clone(), votes.len());
                votes.push((key, 1));
            }
        }
    }
    struct Scored {
        from_id: String,
        to_id: String,
        from_name: Option<String>,
        to_name: Option<String>,
        from_size: i64,
        to_size: i64,
        from_cover_face_id: Option<String>,
        to_cover_face_id: Option<String>,
        sim: f64,
        evidence: i64,
    }
    let mut scored: Vec<Scored> = Vec::new();
    for (key, evidence) in &votes {
        if *evidence < min_evidence {
            continue;
        }
        let Some((a_id, b_id)) = key.split_once('|') else {
            continue;
        };
        let (Some(a), Some(b)) = (clusters.get(a_id), clusters.get(b_id)) else {
            continue;
        };
        let (Some(av), Some(bv)) = (&a.vec, &b.vec) else {
            continue;
        };
        let len = av.len().min(bv.len());
        let mut dot = 0f64;
        for d in 0..len {
            dot += av[d] as f64 * bv[d] as f64;
        }
        if dot < min_sim {
            continue;
        }
        let a_bigger = a.size >= b.size;
        let (bigger, smaller) = if a_bigger { (a, b) } else { (b, a) };
        scored.push(Scored {
            from_id: smaller.id.clone(),
            to_id: bigger.id.clone(),
            from_name: smaller.name.clone(),
            to_name: bigger.name.clone(),
            from_size: smaller.size,
            to_size: bigger.size,
            from_cover_face_id: smaller.cover_face_id.clone(),
            to_cover_face_id: bigger.cover_face_id.clone(),
            sim: (dot * 1000.0).round() / 1000.0,
            evidence: *evidence,
        });
    }
    scored.sort_by(|x, y| {
        y.sim
            .partial_cmp(&x.sim)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(y.evidence.cmp(&x.evidence))
    });
    let pairs = scored.len() as i64;
    let mut items: Vec<Value> = Vec::new();
    for p in &scored {
        if items.len() as i64 >= limit {
            break;
        }
        let from_c = p.from_id.clone();
        let to_c = p.to_id.clone();
        let conflict: i64 = state
            .db
            .read(move |conn| {
                let sql = format!(
                    "select count(*) as n from photo_faces fa
                       join photo_faces fb on fb.photo_id = fa.photo_id
                      where fa.cluster_id = {} and fb.cluster_id = {}",
                    q(&from_c),
                    q(&to_c)
                );
                conn.query_row(&sql, [], |r| r.get::<_, i64>(0))
                    .map_err(Into::into)
            })
            .await
            .unwrap_or(0);
        if conflict > 0 {
            continue;
        }
        items.push(json!({
            "fromId": p.from_id,
            "toId": p.to_id,
            "fromName": p.from_name,
            "toName": p.to_name,
            "fromSize": p.from_size,
            "toSize": p.to_size,
            "fromCoverFaceId": p.from_cover_face_id,
            "toCoverFaceId": p.to_cover_face_id,
            "sim": jn(p.sim),
            "evidence": p.evidence,
        }));
    }
    json_ok(json!({
        "items": items,
        "scanned": clusters.len() as i64,
        "pairs": pairs,
    }))
}

// ---------------------------------------------------------------------------
// POST /api/v1/photo/faces/merge-undo
// ---------------------------------------------------------------------------

pub async fn face_merge_undo(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let owner = crate::video::uid_of(&req);
    let lim_raw = body_num(&body, "limit");
    let limit = clamp_f(
        if lim_raw.is_finite() && lim_raw != 0.0 {
            lim_raw
        } else {
            20.0
        },
        1.0,
        100.0,
    )
    .trunc() as i64;
    let ids_raw: Vec<String> = str_ids(body.get("ids"))
        .into_iter()
        .filter(|x| !x.is_empty())
        .collect();
    let ids: Vec<String> = ids_raw.into_iter().take(100).collect();
    let where_ids = if ids.is_empty() {
        String::new()
    } else {
        format!("and id in {}", in_list(&ids))
    };
    let owner_c = owner.clone();
    let logs: Vec<(
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<Vec<u8>>,
        Option<String>,
    )> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select id, from_id, to_id, from_name, from_cover_face_id, from_centroid, face_ids
                       from photo_face_merge_log
                      where undone_at is null and (owner_id = {} or owner_id = '')
                        {where_ids}
                      order by created_at desc
                      limit {limit}",
                q(&owner_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<Vec<u8>>>(5)?,
                    r.get::<_, Option<String>>(6)?,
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
    let mut restored = 0i64;
    let mut moved_faces = 0i64;
    for (log_id, from_id, to_id, from_name, from_cover_face, from_centroid, face_ids) in logs {
        let face_ids_arr: Vec<String> = face_ids
            .as_deref()
            .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
            .unwrap_or_default();
        if face_ids_arr.is_empty() {
            continue;
        }
        let to_c = to_id.clone();
        let still_there: i64 = state
            .db
            .read(move |conn| {
                conn.query_row(
                    &format!(
                        "select count(*) as n from photo_face_clusters where id = {}",
                        q(&to_c)
                    ),
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .map_err(Into::into)
            })
            .await
            .unwrap_or(0);
        if still_there == 0 {
            continue;
        }
        let now = now_sec();
        let from_w = from_id.clone();
        let to_w = to_id.clone();
        let log_w = log_id.clone();
        let fid_w = face_ids_arr.clone();
        let name_w = from_name.clone();
        let cov_w = from_cover_face.clone();
        let cent_w = from_centroid.clone();
        let moved = state
            .db
            .write(move |tx| {
                let n = tx.execute(
                    &format!(
                        "update photo_faces set cluster_id = {}
                          where cluster_id = {} and id in {}",
                        q(&from_w),
                        q(&to_w),
                        in_list(&fid_w)
                    ),
                    [],
                )?;
                tx.execute(
                    &format!(
                        "insert or ignore into photo_face_clusters
                           (id, name, size, cover_photo_id, centroid, created_at, cover_face_id)
                         values ({}, {}, 0, null, {}, {now}, {})",
                        q(&from_w),
                        match &name_w {
                            Some(n) => q(n),
                            None => "null".to_string(),
                        },
                        match &cent_w {
                            Some(b) => format!("x'{}'", hex::encode(b)),
                            None => "null".to_string(),
                        },
                        match &cov_w {
                            Some(v) => q(v),
                            None => "null".to_string(),
                        }
                    ),
                    [],
                )?;
                refresh_cluster_stats(tx, &from_w)?;
                refresh_cluster_stats(tx, &to_w)?;
                tx.execute(
                    &format!(
                        "update photo_face_merge_log set undone_at = {now} where id = {}",
                        q(&log_w)
                    ),
                    [],
                )?;
                Ok(n)
            })
            .await
            .unwrap_or(0);
        moved_faces += moved as i64;
        restored += 1;
    }
    if restored > 0 {
        invalidate_index();
        load_index(&state).await;
    }
    json_ok(json!({"restored": restored, "faces": moved_faces}))
}

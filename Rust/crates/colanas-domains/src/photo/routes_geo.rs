//! photo GPS 补全与视觉候选 8 路由（对齐 `photo/routes/geo.ts`）。
use std::sync::{Arc, LazyLock, Mutex};

use axum::extract::{Request, State};
use axum::response::Response;
use colanas_core::error::ApiError;
use colanas_http::body_json;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use serde_json::{Map, Value, json};

use super::geo::{encode as geohash_encode, nearest_place_name};
use super::state::{favorite_expr, not_trashed, owner_scope};
use super::util::{item_from_row, js_num, limit_of, now_sec, q};

fn err(req: &Request, e: ApiError) -> Response {
    error_response(&e, &request_id_of(req))
}

fn qs(query: &Map<String, Value>, key: &str) -> String {
    match query.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(v) => colanas_core::json_util::js_string(Some(v)),
        None => String::new(),
    }
}

#[derive(Clone, Copy, Default)]
struct VisionState {
    running: bool,
    done: i64,
    total: i64,
    generated: i64,
}

static VISION: LazyLock<Mutex<VisionState>> = LazyLock::new(|| Mutex::new(VisionState::default()));

fn vision_snapshot() -> Value {
    let st = VISION.lock().unwrap_or_else(|e| e.into_inner());
    json!({
        "running": st.running,
        "done": st.done,
        "total": st.total,
        "generated": st.generated,
    })
}

fn set_vision(f: impl FnOnce(&mut VisionState)) {
    let mut st = VISION.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut st);
}

pub async fn geo_missing(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let limit = limit_of(query.get("limit"), 60, 200);
    let offset = js_num(query.get("cursor"))
        .filter(|x| x.is_finite())
        .unwrap_or(0.0)
        .max(0.0)
        .trunc() as i64;
    let uid = crate::video::uid_of(&req);
    let uid_c = uid.clone();
    let rows: Vec<Value> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select photo_items.*, {} as user_favorite
                   from photo_items
                  where {} and (latitude is null or longitude is null)
                    and library_id in (select id from photo_library_scope where owner_id = {})
                  order by taken_at desc, id
                  limit {} offset {}",
                favorite_expr("photo_items", &uid_c),
                not_trashed("photo_items", &uid_c),
                q(&uid_c),
                limit + 1,
                offset
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], item_from_row)?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let has_more = rows.len() as i64 > limit;
    let page: Vec<Value> = rows.into_iter().take(limit as usize).collect();
    json_ok(json!({
        "items": page,
        "nextCursor": if has_more { Some((offset + limit).to_string()) } else { None },
    }))
}

pub async fn geo_set(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let ids: Vec<String> = body
        .get("ids")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .take(500)
                .map(|v| colanas_core::json_util::js_string(Some(v)))
                .collect()
        })
        .unwrap_or_default();
    let lat = body
        .get("latitude")
        .and_then(|v| js_num(Some(v)))
        .unwrap_or(f64::NAN);
    let lng = body
        .get("longitude")
        .and_then(|v| js_num(Some(v)))
        .unwrap_or(f64::NAN);
    if ids.is_empty() {
        return err(&req, ApiError::bad_request("ids required"));
    }
    if !lat.is_finite() || !lng.is_finite() {
        return err(&req, ApiError::bad_request("invalid coordinates"));
    }
    let uid = crate::video::uid_of(&req);
    let list = ids.iter().map(|id| q(id)).collect::<Vec<_>>().join(", ");
    let gh = move |p: i32| q(&geohash_encode(lat, lng, p));
    let uid_c = uid.clone();
    let updated = state
        .db
        .write(move |tx| {
            let sql = format!(
                "update photo_items
                    set latitude = {lat}, longitude = {lng},
                        geohash = {}, geohash2 = {}, geohash3 = {},
                        geohash4 = {}, geohash5 = {}, geohash6 = {}, geohash7 = {}
                  where id in ({list})
                    and library_id in (select id from photo_library_scope where owner_id = {})",
                gh(8),
                gh(2),
                gh(3),
                gh(4),
                gh(5),
                gh(6),
                gh(7),
                q(&uid_c)
            );
            Ok(tx.execute(&sql, [])? as i64)
        })
        .await
        .unwrap_or(0);
    json_ok(json!({"updated": updated}))
}

pub async fn geo_references(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let raw = js_num(query.get("limit")).unwrap_or(0.0);
    let n = if raw.is_finite() && raw != 0.0 {
        raw
    } else {
        20.0
    };
    let limit = n.min(100.0).max(1.0).trunc() as i64;
    let uid = crate::video::uid_of(&req);
    let uid_c = uid.clone();
    let rows: Vec<(String, String, i64, f64, f64, Option<String>)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select id, rel_path, taken_at, latitude, longitude, geohash5
                   from photo_items
                  where {} and latitude is not null and longitude is not null
                    and library_id in (select id from photo_library_scope where owner_id = {})
                  order by taken_at desc limit {limit}",
                not_trashed("photo_items", &uid_c),
                q(&uid_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                    r.get::<_, Option<f64>>(3)?.unwrap_or(0.0),
                    r.get::<_, Option<f64>>(4)?.unwrap_or(0.0),
                    r.get::<_, Option<String>>(5)?,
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
        .into_iter()
        .map(|(id, rel_path, taken_at, latitude, longitude, geohash5)| {
            let place = nearest_place_name(
                geohash5.as_deref().unwrap_or(""),
                Some(latitude),
                Some(longitude),
                "zh-CN",
            );
            json!({
                "id": id,
                "path": rel_path,
                "takenAt": taken_at,
                "latitude": latitude,
                "longitude": longitude,
                "place": place,
            })
        })
        .collect();
    json_ok(json!({"items": items}))
}

pub async fn geo_vision_status(State(_state): State<Arc<KernelState>>) -> Response {
    json_ok(vision_snapshot())
}

pub async fn geo_vision_candidates(
    State(state): State<Arc<KernelState>>,
    req: Request,
) -> Response {
    let query = parse_query(req.uri().query());
    let raw = js_num(query.get("limit")).unwrap_or(0.0);
    let n = if raw.is_finite() && raw != 0.0 {
        raw
    } else {
        30.0
    };
    let limit = n.min(100.0).max(1.0).trunc() as i64;
    let uid = crate::video::uid_of(&req);
    let uid_c = uid.clone();
    let uid_c2 = uid.clone();
    let (rows, total): (
        Vec<(String, String, String, f64, f64, f64, String, String, String)>,
        i64,
    ) = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select c.id, c.photo_id, c.anchor_id, c.latitude, c.longitude, c.similarity, c.status,
                        i.rel_path as path, a.rel_path as anchor_path
                   from photo_gps_candidates c
                   join photo_items i on i.id = c.photo_id
                   join photo_items a on a.id = c.anchor_id
                  where c.owner_id = {} and c.status = 'pending'
                  order by c.similarity desc limit {limit}",
                q(&uid_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    r.get::<_, Option<f64>>(3)?.unwrap_or(0.0),
                    r.get::<_, Option<f64>>(4)?.unwrap_or(0.0),
                    r.get::<_, Option<f64>>(5)?.unwrap_or(0.0),
                    r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(7)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(8)?.unwrap_or_default(),
                ))
            })?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            let total: i64 = conn.query_row(
                &format!(
                    "select count(*) from photo_gps_candidates where owner_id = {} and status = 'pending'",
                    q(&uid_c2)
                ),
                [],
                |r| r.get(0),
            )?;
            Ok((out, total))
        })
        .await
        .unwrap_or((Vec::new(), 0));
    let items: Vec<Value> = rows
        .into_iter()
        .map(
            |(
                id,
                photo_id,
                anchor_id,
                latitude,
                longitude,
                similarity,
                status,
                path,
                anchor_path,
            )| {
                json!({
                    "id": id,
                    "photoId": photo_id,
                    "path": path,
                    "anchorId": anchor_id,
                    "anchorPath": anchor_path,
                    "latitude": latitude,
                    "longitude": longitude,
                    "similarity": similarity,
                    "status": status,
                })
            },
        )
        .collect();
    json_ok(json!({"items": items, "total": total}))
}

pub async fn geo_vision_scan(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = crate::video::uid_of(&req);
    let mut start = false;
    {
        let mut st = VISION.lock().unwrap_or_else(|e| e.into_inner());
        if !st.running {
            st.running = true;
            st.done = 0;
            st.total = 0;
            st.generated = 0;
            start = true;
        }
    }
    let snap = vision_snapshot();
    if start {
        tokio::spawn(run_vision_candidates(state.clone(), uid));
    }
    json_ok(snap)
}

fn parse_vec(buf: &[u8]) -> Vec<f32> {
    buf.chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

async fn run_vision_candidates(state: Arc<KernelState>, uid: String) {
    let missing: Vec<(String, Vec<u8>)> = {
        let uid_c = uid.clone();
        state
            .db
            .read(move |conn| {
                let sql = format!(
                    "select i.id, e.vec
                       from photo_items i join photo_embeddings e on e.photo_id = i.id
                      where {} and e.dim = 512
                        and (i.latitude is null or i.longitude is null)
                        and i.library_id in (select id from photo_library_scope where owner_id = {})
                      order by i.taken_at desc limit 400",
                    not_trashed("i", &uid_c),
                    q(&uid_c)
                );
                let mut st = conn.prepare(&sql)?;
                let mapped = st.query_map([], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<Vec<u8>>>(1)?.unwrap_or_default(),
                    ))
                })?;
                let mut out = Vec::new();
                for r in mapped {
                    out.push(r?);
                }
                Ok(out)
            })
            .await
            .unwrap_or_default()
    };
    set_vision(|st| st.total = missing.len() as i64);
    if missing.is_empty() {
        set_vision(|st| st.running = false);
        return;
    }
    let anchors: Vec<(String, Vec<u8>, f64, f64)> = {
        let uid_c = uid.clone();
        state
            .db
            .read(move |conn| {
                let sql = format!(
                    "select i.id, e.vec, i.latitude, i.longitude
                       from photo_items i join photo_embeddings e on e.photo_id = i.id
                      where {} and e.dim = 512
                        and i.latitude is not null and i.longitude is not null
                        and i.library_id in (select id from photo_library_scope where owner_id = {})
                      order by i.taken_at desc limit 3000",
                    not_trashed("i", &uid_c),
                    q(&uid_c)
                );
                let mut st = conn.prepare(&sql)?;
                let mapped = st.query_map([], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<Vec<u8>>>(1)?.unwrap_or_default(),
                        r.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
                        r.get::<_, Option<f64>>(3)?.unwrap_or(0.0),
                    ))
                })?;
                let mut out = Vec::new();
                for r in mapped {
                    out.push(r?);
                }
                Ok(out)
            })
            .await
            .unwrap_or_default()
    };
    if anchors.is_empty() {
        set_vision(|st| st.running = false);
        return;
    }
    let anchor_vecs: Vec<(String, Vec<f32>, f64, f64)> = anchors
        .into_iter()
        .map(|(id, vec, lat, lng)| (id, parse_vec(&vec), lat, lng))
        .collect();
    for (photo_id, vec_raw) in &missing {
        let vec = parse_vec(vec_raw);
        let mut best: Option<(usize, f32)> = None;
        for (idx, anchor) in anchor_vecs.iter().enumerate() {
            let b = &anchor.1;
            let mut sum = 0.0f32;
            for (i, a) in vec.iter().enumerate() {
                let bv = b.get(i).copied().unwrap_or(f32::NAN);
                sum += *a * bv;
            }
            if best.is_none_or(|(_, s)| sum > s) {
                best = Some((idx, sum));
            }
        }
        if let Some((idx, sim)) = best
            && sim >= 0.92
        {
            let anchor = &anchor_vecs[idx];
            let id = format!(
                "gc_{}",
                uuid::Uuid::new_v4()
                    .to_string()
                    .replace('-', "")
                    .chars()
                    .take(16)
                    .collect::<String>()
            );
            let uid_c = uid.clone();
            let photo_c = photo_id.clone();
            let anchor_id = anchor.0.clone();
            let lat = anchor.2;
            let lng = anchor.3;
            let sim_f = sim as f64;
            let ts = now_sec();
            let res = state
                .db
                .write(move |tx| {
                    tx.execute(
                        &format!(
                            "insert into photo_gps_candidates
                               (id, owner_id, photo_id, anchor_id, latitude, longitude, similarity, status, created_at)
                             values ({}, {}, {}, {}, {lat}, {lng}, {sim_f}, 'pending', {ts})
                             on conflict(owner_id, photo_id) do update set
                               anchor_id = excluded.anchor_id,
                               latitude = excluded.latitude,
                               longitude = excluded.longitude,
                               similarity = excluded.similarity,
                               status = 'pending'",
                            q(&id),
                            q(&uid_c),
                            q(&photo_c),
                            q(&anchor_id)
                        ),
                        [],
                    )?;
                    Ok(())
                })
                .await;
            if res.is_err() {
                set_vision(|st| st.running = false);
                return;
            }
            set_vision(|st| st.generated += 1);
        }
        set_vision(|st| st.done += 1);
    }
    set_vision(|st| st.running = false);
}

pub async fn geo_vision_apply(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let id = body
        .get("id")
        .map(|v| colanas_core::json_util::js_string(Some(v)))
        .unwrap_or_default();
    let uid = crate::video::uid_of(&req);
    let id_c = id.clone();
    let uid_c = uid.clone();
    let row: Option<(String, f64, f64)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select photo_id, latitude, longitude from photo_gps_candidates
                  where id = {} and owner_id = {}",
                q(&id_c),
                q(&uid_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mut rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<f64>>(1)?.unwrap_or(0.0),
                    r.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
                ))
            })?;
            match rows.next() {
                Some(v) => Ok(Some(v?)),
                None => Ok(None),
            }
        })
        .await
        .unwrap_or(None);
    let Some((photo_id, row_lat, row_lng)) = row else {
        return err(&req, ApiError::not_found("candidate not found"));
    };
    let lat = body
        .get("latitude")
        .and_then(|v| js_num(Some(v)))
        .filter(|x| x.is_finite())
        .unwrap_or(row_lat);
    let lng = body
        .get("longitude")
        .and_then(|v| js_num(Some(v)))
        .filter(|x| x.is_finite())
        .unwrap_or(row_lng);
    let g8 = q(&geohash_encode(lat, lng, 8));
    let g2 = q(&geohash_encode(lat, lng, 2));
    let g3 = q(&geohash_encode(lat, lng, 3));
    let g4 = q(&geohash_encode(lat, lng, 4));
    let g5 = q(&geohash_encode(lat, lng, 5));
    let g6 = q(&geohash_encode(lat, lng, 6));
    let g7 = q(&geohash_encode(lat, lng, 7));
    let photo_c = photo_id.clone();
    let uid_c = uid.clone();
    let id_c = id.clone();
    let _ = state
        .db
        .write(move |tx| {
            let sql = format!(
                "update photo_items
                    set latitude = {lat}, longitude = {lng},
                        geohash = {}, geohash2 = {}, geohash3 = {},
                        geohash4 = {}, geohash5 = {}, geohash6 = {}, geohash7 = {}
                  where id = {} and library_id in (select id from photo_library_scope where owner_id = {})",
                g8,
                g2,
                g3,
                g4,
                g5,
                g6,
                g7,
                q(&photo_c),
                q(&uid_c)
            );
            tx.execute(&sql, [])?;
            tx.execute(
                &format!(
                    "update photo_gps_candidates set status = 'accepted', latitude = {lat}, longitude = {lng}
                      where id = {} and owner_id = {}",
                    q(&id_c),
                    q(&uid_c)
                ),
                [],
            )?;
            Ok(())
        })
        .await;
    json_ok(json!({"updated": 1}))
}

pub async fn geo_vision_reject(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let id = body
        .get("id")
        .map(|v| colanas_core::json_util::js_string(Some(v)))
        .unwrap_or_default();
    let uid = crate::video::uid_of(&req);
    let id_c = id.clone();
    let uid_c = uid.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                &format!(
                    "update photo_gps_candidates set status = 'rejected'
                      where id = {} and owner_id = {}",
                    q(&id_c),
                    q(&uid_c)
                ),
                [],
            )?;
            Ok(())
        })
        .await;
    json_ok(json!({"updated": 1}))
}

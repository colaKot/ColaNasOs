//! photo 足迹地图 6 路由（对齐 `photo/map.ts`）：bounds / journey / cells / place / tile-servers。
use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use colanas_core::error::ApiError;
use colanas_core::json_util::js_string;
use colanas_http::body_json;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use serde_json::{Map, Value, json};

use super::geo::{
    covering_cells, describe_place, haversine_km, places_available, precision_for_bounds,
};
use super::state::{not_trashed, owner_scope};
use super::tile_servers::{builtin_tile_servers, current_tile_server, default_tile_server};
use super::util::{decode_cursor, encode_cursor, js_num, q};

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

fn q_num(query: &Map<String, Value>, key: &str) -> Option<f64> {
    query.get(key).and_then(|v| js_num(Some(v)))
}

fn geo_column(precision: i64) -> &'static str {
    match precision {
        2 => "geohash2",
        3 => "geohash3",
        4 => "geohash4",
        5 => "geohash5",
        6 => "geohash6",
        7 => "geohash7",
        _ => "geohash2",
    }
}

fn pick_evenly<T: Clone>(list: &[T], max_count: usize) -> Vec<T> {
    if list.len() <= max_count {
        return list.to_vec();
    }
    let step = list.len() as f64 / max_count as f64;
    let mut out = Vec::with_capacity(max_count);
    for i in 0..max_count {
        let idx = ((i as f64) * step).floor() as usize;
        out.push(list[idx.min(list.len() - 1)].clone());
    }
    out
}

fn thin_evenly<T: Clone>(list: &[T], max_count: usize) -> Vec<T> {
    if list.len() <= max_count {
        return list.to_vec();
    }
    let step = (list.len() - 1) as f64 / (max_count - 1) as f64;
    let mut out = Vec::with_capacity(max_count);
    for i in 0..max_count {
        let idx = ((i as f64) * step).round() as usize;
        out.push(list[idx.min(list.len() - 1)].clone());
    }
    out
}

pub async fn map_bounds(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let nums = [
        q_num(&query, "minLat").unwrap_or(f64::NAN),
        q_num(&query, "minLng").unwrap_or(f64::NAN),
        q_num(&query, "maxLat").unwrap_or(f64::NAN),
        q_num(&query, "maxLng").unwrap_or(f64::NAN),
    ];
    if !nums.iter().all(|n| n.is_finite()) {
        return err(&req, ApiError::bad_request("invalid bounds"));
    }
    let min_lat = nums[0].min(nums[2]);
    let max_lat = nums[0].max(nums[2]);
    let min_lng = nums[1].min(nums[3]);
    let max_lng = nums[1].max(nums[3]);
    let raw_limit = q_num(&query, "limit").unwrap_or(0.0);
    let limit = if raw_limit.is_finite() && raw_limit != 0.0 {
        raw_limit.trunc() as i64
    } else {
        150
    }
    .clamp(1, 2000);
    let lat_span = (max_lat - min_lat).max(0.000001);
    let lng_span = (max_lng - min_lng).max(0.000001);
    let cell_target = ((limit * 14) as f64).max(2000.0);
    let precision = precision_for_bounds(lat_span, lng_span, cell_target) as i64;
    let column = geo_column(precision);
    let cells = match covering_cells(min_lat, min_lng, max_lat, max_lng, precision as i32) {
        Ok(c) => c,
        Err(_) => return err(&req, ApiError::bad_request("bounds too large")),
    };
    let max_query_cells = ((limit * 20).max(800)).min(6000) as usize;
    let query_cells = if cells.len() > max_query_cells {
        pick_evenly(&cells, max_query_cells)
    } else {
        cells
    };
    let lib_id = match query.get("libraryId") {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let uid = crate::video::uid_of(&req);
    let mut picks: Vec<(String, i64, String)> = Vec::new();
    for chunk in query_cells.chunks(500) {
        let in_list = chunk.iter().map(|c| q(c)).collect::<Vec<_>>().join(", ");
        let uid_c = uid.clone();
        let lib_c = lib_id.clone();
        let rows: Vec<(String, i64, String)> = state
            .db
            .read(move |conn| {
                let lib_clause = if lib_c.is_empty() {
                    String::new()
                } else {
                    format!(" and library_id = {}", q(&lib_c))
                };
                let sql = format!(
                    "select cell, n, pick from (
                        select {column} as cell,
                               count(*) over (partition by {column}) as n,
                               id as pick,
                               row_number() over (
                                 partition by {column}
                                 order by taken_at desc, id desc
                               ) as rn
                          from photo_items
                         where {} and {}
                           and {column} in ({in_list}){lib_clause}
                     ) where rn = 1",
                    not_trashed("photo_items", &uid_c),
                    owner_scope("photo_items", &uid_c)
                );
                let mut st = conn.prepare(&sql)?;
                let mapped = st.query_map([], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                        r.get::<_, Option<String>>(2)?.unwrap_or_default(),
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
        picks.extend(rows);
    }
    if picks.is_empty() {
        return json_ok(json!({
            "precision": precision,
            "cells": query_cells.len(),
            "items": [],
        }));
    }
    let ids: Vec<String> = picks.iter().map(|p| p.2.clone()).collect();
    let id_list = ids.iter().map(|id| q(id)).collect::<Vec<_>>().join(", ");
    let photo_rows: Vec<(
        String,
        String,
        Option<f64>,
        Option<f64>,
        i64,
        Option<String>,
    )> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select id, rel_path, latitude, longitude, taken_at, geohash
                   from photo_items where id in ({id_list})"
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<f64>>(2)?,
                    r.get::<_, Option<f64>>(3)?,
                    r.get::<_, Option<i64>>(4)?.unwrap_or(0),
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
    let by_id: HashMap<
        String,
        (
            String,
            String,
            Option<f64>,
            Option<f64>,
            i64,
            Option<String>,
        ),
    > = photo_rows.into_iter().map(|r| (r.0.clone(), r)).collect();
    let mut markers: Vec<Value> = Vec::new();
    for (_, n, pick) in &picks {
        let Some(row) = by_id.get(pick) else { continue };
        let (Some(lat), Some(lng)) = (row.2, row.3) else {
            continue;
        };
        let hash = row.5.clone().unwrap_or_default();
        let cell_key: String = hash.chars().take(precision as usize).collect();
        markers.push(json!({
            "id": row.0,
            "path": row.1,
            "latitude": lat,
            "longitude": lng,
            "takenAt": row.4,
            "photoCount": if *n != 0 { *n } else { 1 },
            "geohash": hash,
            "cellKey": cell_key,
            "cellPrecision": precision,
        }));
    }
    markers.sort_by(|a, b| {
        let ac = a.get("photoCount").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let bc = b.get("photoCount").and_then(|v| v.as_f64()).unwrap_or(0.0);
        bc.partial_cmp(&ac).unwrap_or(std::cmp::Ordering::Equal)
    });
    let items = if markers.len() > limit as usize {
        pick_evenly(&markers, limit as usize)
    } else {
        markers
    };
    json_ok(json!({
        "precision": precision,
        "cells": query_cells.len(),
        "items": items,
    }))
}

pub async fn map_journey(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let from = query.get("from").and_then(|v| js_num(Some(v)));
    let to = query.get("to").and_then(|v| js_num(Some(v)));
    if (query.contains_key("from") && !from.is_some_and(|x| x.is_finite()))
        || (query.contains_key("to") && !to.is_some_and(|x| x.is_finite()))
    {
        return err(&req, ApiError::bad_request("invalid from/to"));
    }
    let from = from.filter(|x| x.is_finite());
    let to = to.filter(|x| x.is_finite());
    let raw_gap = q_num(&query, "gapHours").unwrap_or(0.0);
    let gap_hours = if raw_gap.is_finite() && raw_gap != 0.0 {
        raw_gap
    } else {
        12.0
    }
    .clamp(1.0, 720.0);
    let gap_sec = (gap_hours * 3600.0) as i64;
    let raw_max = q_num(&query, "maxPoints").unwrap_or(0.0);
    let max_points = if raw_max.is_finite() && raw_max != 0.0 {
        raw_max
    } else {
        600.0
    }
    .clamp(2.0, 5000.0) as i64;
    let lib_id = match query.get("libraryId") {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let uid = crate::video::uid_of(&req);
    let uid_c = uid.clone();
    let rows: Vec<(String, String, f64, f64, i64)> = state
        .db
        .read(move |conn| {
            let mut where_sql = format!(
                "{} and latitude is not null and longitude is not null and {}",
                not_trashed("photo_items", &uid_c),
                owner_scope("photo_items", &uid_c)
            );
            if let Some(f) = from {
                where_sql.push_str(&format!(" and taken_at >= {}", f as i64));
            }
            if let Some(t) = to {
                where_sql.push_str(&format!(" and taken_at <= {}", t as i64));
            }
            if !lib_id.is_empty() {
                where_sql.push_str(&format!(" and library_id = {}", q(&lib_id)));
            }
            let sql = format!(
                "select id, rel_path, latitude, longitude, taken_at
                   from photo_items
                  where {where_sql}
                  order by taken_at asc, id asc
                  limit {}",
                max_points * 8
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
                    r.get::<_, Option<f64>>(3)?.unwrap_or(0.0),
                    r.get::<_, Option<i64>>(4)?.unwrap_or(0),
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
    let picked = thin_evenly(&rows, max_points as usize);
    struct Segment {
        start_at: i64,
        end_at: i64,
        distance_km: f64,
        points: Vec<Value>,
    }
    let mut segments: Vec<Segment> = Vec::new();
    let mut last_at = 0i64;
    let mut last_lat = 0.0f64;
    let mut last_lng = 0.0f64;
    let mut total_km = 0.0f64;
    for (id, rel_path, lat, lng, taken_at) in &picked {
        let gap = taken_at - last_at;
        let new_seg = segments.is_empty() || gap > gap_sec;
        if new_seg {
            segments.push(Segment {
                start_at: *taken_at,
                end_at: *taken_at,
                distance_km: 0.0,
                points: Vec::new(),
            });
        } else {
            let km = haversine_km(last_lat, last_lng, *lat, *lng);
            if let Some(seg) = segments.last_mut() {
                seg.distance_km += km;
            }
            total_km += km;
        }
        if let Some(seg) = segments.last_mut() {
            seg.points.push(json!({
                "id": id,
                "path": rel_path,
                "latitude": lat,
                "longitude": lng,
                "takenAt": taken_at,
            }));
            seg.end_at = *taken_at;
        }
        last_at = *taken_at;
        last_lat = *lat;
        last_lng = *lng;
    }
    let round = |n: f64| (n * 10.0).round() / 10.0;
    let seg_values: Vec<Value> = segments
        .into_iter()
        .map(|s| {
            json!({
                "startAt": s.start_at,
                "endAt": s.end_at,
                "distanceKm": round(s.distance_km),
                "points": s.points,
            })
        })
        .collect();
    json_ok(json!({
        "segments": seg_values,
        "points": picked.len(),
        "distanceKm": round(total_km),
        "days": seg_values.len(),
    }))
}

pub async fn map_cells(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let raw_precision = q_num(&query, "precision").unwrap_or(0.0);
    let precision = if raw_precision.is_finite() && raw_precision != 0.0 {
        raw_precision
    } else {
        5.0
    }
    .clamp(2.0, 7.0) as i64;
    let column = geo_column(precision);
    let keys: Vec<String> = qs(&query, "keys")
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .take(4000)
        .collect();
    if keys.is_empty() {
        return err(&req, ApiError::bad_request("keys required"));
    }
    let cursor_raw = qs(&query, "cursor");
    let cur = if cursor_raw.is_empty() {
        None
    } else {
        decode_cursor(&cursor_raw)
    };
    if !cursor_raw.is_empty() && cur.is_none() {
        return err(&req, ApiError::bad_request("invalid cursor"));
    }
    let raw_limit = q_num(&query, "limit").unwrap_or(0.0);
    let limit = if raw_limit.is_finite() && raw_limit != 0.0 {
        raw_limit
    } else {
        120.0
    }
    .clamp(1.0, 500.0) as i64;
    let in_list = keys.iter().map(|k| q(k)).collect::<Vec<_>>().join(", ");
    let uid = crate::video::uid_of(&req);
    let uid_c = uid.clone();
    let base = format!(
        "{} and library_id in (select id from photo_library_scope where owner_id = {} or owner_id = '') and {column} in ({in_list})",
        not_trashed("photo_items", &uid_c),
        q(&uid_c)
    );
    let cur_c = cur.clone();
    let uid_c2 = uid.clone();
    let (total, rows): (
        i64,
        Vec<(
            String,
            String,
            i64,
            Option<f64>,
            Option<f64>,
            Option<String>,
        )>,
    ) = state
        .db
        .read(move |conn| {
            let total: i64 = conn.query_row(
                &format!("select count(*) as n from photo_items where {base}"),
                [],
                |r| r.get(0),
            )?;
            let page_where = match &cur_c {
                Some((taken, id)) => format!(
                    "{base} and (taken_at < {taken} or (taken_at = {taken} and id > {}))",
                    q(id)
                ),
                None => base.clone(),
            };
            let sql = format!(
                "select id, rel_path, taken_at, latitude, longitude, geohash
                       from photo_items where {page_where}
                      order by taken_at desc, id asc limit {}",
                limit + 1
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                    r.get::<_, Option<f64>>(3)?,
                    r.get::<_, Option<f64>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            })?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            let _ = &uid_c2;
            Ok((total, out))
        })
        .await
        .unwrap_or((0, Vec::new()));
    let has_more = rows.len() as i64 > limit;
    let page: Vec<_> = rows.into_iter().take(limit as usize).collect();
    let next_cursor = if has_more && !page.is_empty() {
        page.last().map(|r| encode_cursor(r.2, &r.0))
    } else {
        None
    };
    let items: Vec<Value> = page
        .into_iter()
        .map(|(id, rel_path, taken_at, lat, lng, geohash)| {
            json!({
                "id": id,
                "path": rel_path,
                "takenAt": taken_at,
                "latitude": lat,
                "longitude": lng,
                "geohash": geohash,
            })
        })
        .collect();
    json_ok(json!({"total": total, "items": items, "nextCursor": next_cursor}))
}

fn rows_len<T>(_page: &[T], limit: i64) -> usize {
    limit as usize
}

pub async fn map_place(State(_state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let geohash = qs(&query, "geohash");
    let lat = q_num(&query, "lat");
    let lng = q_num(&query, "lng");
    let locale = match query.get("locale") {
        Some(Value::String(s)) => Some(s.clone()),
        Some(v) => Some(js_string(Some(v))),
        None => None,
    };
    let name = describe_place(&geohash, lat, lng, locale.as_deref());
    json_ok(json!({"name": name, "available": places_available()}))
}

pub async fn map_tile_servers(State(state): State<Arc<KernelState>>) -> Response {
    let current = current_tile_server(&state);
    let mut items: Vec<Value> = Vec::new();
    for (i, s) in builtin_tile_servers().into_iter().enumerate() {
        items.push(json!({
            "id": s.id,
            "name": s.name,
            "url": s.url,
            "coordinate": s.coordinate,
            "maxLevel": s.max_level,
            "isDefault": i == 0,
            "isCurrent": current.id == s.id,
        }));
    }
    if let Some(custom) = state.config.get("photo.map.tileServerCustom")
        && let Some(obj) = custom.as_object()
        && obj
            .get("url")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.is_empty())
    {
        let id = match obj.get("id") {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            Some(v) if !v.is_null() => js_string(Some(v)),
            _ => "custom".to_string(),
        };
        let name = match obj.get("name") {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            Some(v) if !v.is_null() => js_string(Some(v)),
            _ => "自定义底图".to_string(),
        };
        let coordinate = match obj.get("coordinate") {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            Some(v) if !v.is_null() => js_string(Some(v)),
            _ => "WGS-84".to_string(),
        };
        let max_level = obj
            .get("maxLevel")
            .and_then(|v| js_num(Some(v)))
            .filter(|n| n.is_finite() && *n != 0.0)
            .unwrap_or(18.0);
        items.push(json!({
            "id": id,
            "name": name,
            "url": obj.get("url").and_then(|v| v.as_str()).unwrap_or(""),
            "coordinate": coordinate,
            "maxLevel": max_level,
            "isDefault": false,
            "isCurrent": current.id == id,
        }));
    }
    json_ok(json!({"items": items}))
}

pub async fn map_tile_server_set(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let id = match body.get("id") {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Null) | None => String::new(),
        Some(v) => js_string(Some(v)).trim().to_string(),
    };
    if let Some(builtin) = builtin_tile_servers().into_iter().find(|s| s.id == id) {
        let stored = json!({
            "id": builtin.id,
            "name": builtin.name,
            "url": builtin.url,
            "coordinate": builtin.coordinate,
            "maxLevel": builtin.max_level,
        });
        let _ = state.config.set("photo.map.tileServer", stored).await;
        return json_ok(json!({
            "id": builtin.id,
            "name": builtin.name,
            "url": builtin.url,
            "coordinate": builtin.coordinate,
            "maxLevel": builtin.max_level,
            "isDefault": builtin.id == default_tile_server().id,
            "isCurrent": true,
        }));
    }
    let url = match body.get("url") {
        Some(Value::String(s)) if s.contains("{z}") => s.clone(),
        _ => return err(&req, ApiError::bad_request("url template required")),
    };
    let name_raw = match body.get("name") {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(Value::Null) | None | Some(Value::String(_)) => "自定义底图".to_string(),
        Some(v) => js_string(Some(v)),
    };
    let name: String = name_raw.chars().take(64).collect();
    let coordinate = match body.get("coordinate") {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(Value::Null) | None | Some(Value::String(_)) => "WGS-84".to_string(),
        Some(v) => js_string(Some(v)),
    };
    let raw_max = body
        .get("maxLevel")
        .and_then(|v| js_num(Some(v)))
        .filter(|n| n.is_finite() && *n != 0.0)
        .unwrap_or(18.0);
    let max_level = raw_max.clamp(1.0, 22.0) as i64;
    let server_id = if id.is_empty() {
        let hex: String = uuid::Uuid::new_v4()
            .to_string()
            .replace('-', "")
            .chars()
            .take(8)
            .collect();
        format!("custom-{hex}")
    } else {
        id
    };
    let stored = json!({
        "id": server_id,
        "name": name,
        "url": url,
        "coordinate": coordinate,
        "maxLevel": max_level,
    });
    let _ = state
        .config
        .set("photo.map.tileServer", stored.clone())
        .await;
    let _ = state.config.set("photo.map.tileServerCustom", stored).await;
    json_ok(json!({
        "id": server_id,
        "name": name,
        "url": url,
        "coordinate": coordinate,
        "maxLevel": max_level,
        "isDefault": false,
        "isCurrent": true,
    }))
}

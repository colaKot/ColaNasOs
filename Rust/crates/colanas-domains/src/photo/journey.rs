//! photo 旅程回放 14 路由（对齐 `photo/journey/{index,cluster,store,skeleton,naming}.ts`）。
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

use axum::extract::{Path as AxumPath, Request, State};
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
    PlaceNames, encode as geohash_encode, haversine_km, list_china_regions, locate_in_china,
    place_names_of, stop_label_of, trip_title_of,
};
use super::state::{favorite_expr, not_trashed};
use super::util::{js_num, local_utc_offset, new_id, now_sec, q, ymd_compact};

const HOUR: i64 = 3600;
const DAY: i64 = 86_400;

const HOME_MIN_DAYS: i64 = 5;
const HOME_DAY_RATIO: f64 = 0.15;
const LEAVE_HOME_KM: f64 = 40.0;
const RETURN_HOME_KM: f64 = 30.0;
const TRIP_MAX_GAP_SEC: i64 = 30 * DAY;
const GAP_SPLIT_SEC: i64 = 8 * HOUR;
const GAP_SPLIT_KM: f64 = 15.0;
const STOP_GAP_SEC: i64 = 3 * HOUR;
const RADIUS_SMALL_KM: f64 = 0.4;
const RADIUS_MID_KM: f64 = 0.8;
const RADIUS_BIG_KM: f64 = 1.5;
const STOP_MIN_PHOTOS: usize = 2;
const STOP_MIN_DWELL_SEC: i64 = 2 * HOUR;
const DWELL_TAIL_SEC: i64 = 15 * 60;
const MERGE_KM: f64 = 0.3;
const MERGE_GAP_SEC: i64 = 30 * 60;
const LODGING_SEC: i64 = 4 * HOUR;
const NO_GPS_WINDOW_SEC: i64 = 24 * HOUR;
const FRAMES_PER_STOP: usize = 12;
const FRAMES_PER_LEG: usize = 2;

const STATE_VERSION: i64 = 4;
const ROW_CAP: i64 = 200_000;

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

fn jn(x: f64) -> Value {
    if x.is_finite() && x.fract() == 0.0 && x.abs() < 9_007_199_254_740_992.0 {
        json!(x as i64)
    } else {
        json!(x)
    }
}

/// JS `Math.round`（.5 向 +∞）。
fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

fn r6(n: f64) -> f64 {
    js_round(n * 1e6) / 1e6
}

fn round1(n: f64) -> f64 {
    js_round(n * 10.0) / 10.0
}

fn to_base36(n: i64) -> String {
    if n == 0 {
        return "0".to_string();
    }
    let neg = n < 0;
    let mut v = (n as i128).abs();
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out: Vec<u8> = Vec::new();
    while v > 0 {
        out.push(digits[(v % 36) as usize]);
        v /= 36;
    }
    if neg {
        out.push(b'-');
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

fn custom_code(mut e: ApiError, code: &str) -> ApiError {
    e = e.with_extra("code", json!(code));
    e
}

// ---------------------------------------------------------------------------
// skeleton：取数
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct RawPhoto {
    id: String,
    path: String,
    taken_at: i64,
    lat: Option<f64>,
    lng: Option<f64>,
    geohash5: String,
    width: f64,
    height: f64,
    favorite: bool,
    media_kind: String,
    has_face: bool,
    screenshot: bool,
    library_id: String,
}

fn is_screenshot_path(p: &str) -> bool {
    let low = p.to_lowercase();
    low.contains("screenshot")
        || low.contains("截屏")
        || low.contains("截图")
        || low.contains("录屏")
        || low.contains("screenrecord")
        || low.contains("screen_record")
        || low.contains("screen-record")
}

async fn load_photos(
    state: &KernelState,
    uid: &str,
    from: Option<i64>,
    to: Option<i64>,
    library_id: Option<&str>,
) -> Vec<RawPhoto> {
    let uid_c = uid.to_string();
    let lib_c = library_id.map(|s| s.to_string());
    let rows: Vec<(String, String, i64, Option<f64>, Option<f64>, Option<String>, Option<f64>, Option<f64>, Option<String>, Option<i64>, Option<String>, Option<i64>)> = state
        .db
        .read(move |conn| {
            let mut where_sql = format!(
                "{} and i.library_id in (select id from photo_library_scope where owner_id = {})",
                not_trashed("i", &uid_c),
                q(&uid_c)
            );
            if let Some(f) = from {
                where_sql.push_str(&format!(" and i.taken_at >= {f}"));
            }
            if let Some(t) = to {
                where_sql.push_str(&format!(" and i.taken_at <= {t}"));
            }
            if let Some(l) = &lib_c {
                if !l.is_empty() {
                    where_sql.push_str(&format!(" and i.library_id = {}", q(l)));
                }
            }
            let sql = format!(
                "select i.id, i.rel_path, i.taken_at, i.latitude, i.longitude,
                        i.geohash5, i.width, i.height, i.library_id,
                        {} as favorite,
                        coalesce(i.media_kind, 'image') as media_kind,
                        exists (select 1 from photo_faces f where f.photo_id = i.id and f.quality >= 55) as has_face
                   from photo_items i
                  where {where_sql}
                  order by i.taken_at asc, i.id asc
                  limit {ROW_CAP}",
                favorite_expr("i", &uid_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0).unwrap_or_default(),
                    r.get::<_, String>(1).unwrap_or_default(),
                    r.get::<_, i64>(2).unwrap_or(0),
                    r.get::<_, Option<f64>>(3)?,
                    r.get::<_, Option<f64>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<f64>>(6)?,
                    r.get::<_, Option<f64>>(7)?,
                    r.get::<_, Option<String>>(8)?,
                    r.get::<_, Option<i64>>(9)?,
                    r.get::<_, Option<String>>(10)?,
                    r.get::<_, Option<i64>>(11)?,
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
    let mut out: Vec<RawPhoto> = Vec::new();
    for (id, rel_path, taken_at, lat, lng, gh5, width, height, lib, fav, mk, has_face) in rows {
        if let Some(la) = lat {
            if la == 0.0 || !la.is_finite() {
                continue;
            }
        }
        if let Some(ln) = lng {
            if ln == 0.0 || !ln.is_finite() {
                continue;
            }
        }
        let media_kind = if mk.as_deref() == Some("video") {
            "video"
        } else {
            "image"
        };
        out.push(RawPhoto {
            id,
            path: rel_path.clone(),
            taken_at,
            lat,
            lng,
            geohash5: gh5.unwrap_or_default(),
            width: width.unwrap_or(0.0),
            height: height.unwrap_or(0.0),
            favorite: fav.unwrap_or(0) == 1,
            media_kind: media_kind.to_string(),
            has_face: has_face.unwrap_or(0) == 1,
            screenshot: is_screenshot_path(&rel_path),
            library_id: lib.unwrap_or_default(),
        });
    }
    out
}

async fn load_stamp(state: &KernelState, uid: &str, library_id: Option<&str>) -> String {
    let uid_c = uid.to_string();
    let lib_c = library_id.map(|s| s.to_string());
    let row: (i64, Option<i64>) = state
        .db
        .read(move |conn| {
            let mut where_sql = format!(
                "{} and i.library_id in (select id from photo_library_scope where owner_id = {})",
                not_trashed("i", &uid_c),
                q(&uid_c)
            );
            if let Some(l) = &lib_c {
                if !l.is_empty() {
                    where_sql.push_str(&format!(" and i.library_id = {}", q(l)));
                }
            }
            let sql = format!(
                "select count(*) as n, max(i.taken_at) as last from photo_items i where {where_sql}"
            );
            let row = conn.query_row(&sql, [], |r| {
                Ok((r.get::<_, i64>(0).unwrap_or(0), r.get::<_, Option<i64>>(1)?))
            });
            Ok(row.unwrap_or((0, None)))
        })
        .await
        .unwrap_or((0, None));
    format!("{}:{}", row.0, row.1.unwrap_or(0))
}

// ---------------------------------------------------------------------------
// cluster：切 Trip / Stop / Leg
// ---------------------------------------------------------------------------

fn day_index_at(sec: i64, offset_sec: i64) -> i64 {
    (sec + offset_sec).div_euclid(DAY)
}

fn tz_offset_of_lng(lng: f64) -> f64 {
    js_round(lng / 15.0) * 3600.0
}

fn cell_of(p: &RawPhoto, precision: usize) -> String {
    if p.geohash5.chars().count() >= precision {
        p.geohash5.chars().take(precision).collect()
    } else {
        geohash_encode(p.lat.unwrap_or(0.0), p.lng.unwrap_or(0.0), precision as i32)
    }
}

fn home_anchor_of(photos: &[RawPhoto], offset: i64) -> Option<(f64, f64)> {
    let gps: Vec<&RawPhoto> = photos
        .iter()
        .filter(|p| p.lat.is_some() && p.lng.is_some())
        .collect();
    if gps.len() < 20 {
        return None;
    }
    let mut days: Vec<(String, HashSet<i64>)> = Vec::new();
    let mut day_idx: HashMap<String, usize> = HashMap::new();
    let mut all_days: HashSet<i64> = HashSet::new();
    for p in &gps {
        let cell = cell_of(p, 4);
        let day = day_index_at(p.taken_at, offset);
        all_days.insert(day);
        if let Some(&pos) = day_idx.get(&cell) {
            days[pos].1.insert(day);
        } else {
            day_idx.insert(cell.clone(), days.len());
            let mut set = HashSet::new();
            set.insert(day);
            days.push((cell, set));
        }
    }
    let mut best_cell = String::new();
    let mut best_days = 0usize;
    for (cell, set) in &days {
        if set.len() > best_days {
            best_cell = cell.clone();
            best_days = set.len();
        }
    }
    if best_cell.is_empty() || (best_days as i64) < HOME_MIN_DAYS {
        return None;
    }
    if (best_days as f64) / (all_days.len().max(1) as f64) < HOME_DAY_RATIO {
        return None;
    }
    let chosen: Vec<&RawPhoto> = gps
        .iter()
        .copied()
        .filter(|p| cell_of(p, 4) == best_cell)
        .collect();
    let mut lat = 0.0f64;
    let mut lng = 0.0f64;
    for p in &chosen {
        lat += p.lat.unwrap_or(0.0);
        lng += p.lng.unwrap_or(0.0);
    }
    let n = chosen.len().max(1) as f64;
    Some((lat / n, lng / n))
}

#[derive(Clone)]
struct HomeCityHint {
    province: String,
    city: String,
}

fn is_in_home_city(p: &RawPhoto, home: &HomeCityHint) -> bool {
    if home.city.is_empty() {
        return false;
    }
    let Some((province, city, _district)) =
        locate_in_china(p.lat.unwrap_or(0.0), p.lng.unwrap_or(0.0))
    else {
        return false;
    };
    let loc_city = if city.is_empty() {
        province.clone()
    } else {
        city
    };
    if loc_city != home.city {
        return false;
    }
    if !home.province.is_empty() && !province.is_empty() && province != home.province {
        return false;
    }
    true
}

fn split_trips(
    photos: &[RawPhoto],
    home: Option<(f64, f64)>,
    home_city: Option<&HomeCityHint>,
) -> Vec<Vec<RawPhoto>> {
    let mut gps: Vec<RawPhoto> = photos
        .iter()
        .filter(|p| p.lat.is_some() && p.lng.is_some())
        .cloned()
        .collect();
    gps.sort_by(|a, b| a.taken_at.cmp(&b.taken_at).then(a.id.cmp(&b.id)));
    if gps.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<Vec<RawPhoto>> = Vec::new();
    let mut cur: Option<Vec<RawPhoto>> = None;

    if let Some(hc) = home_city {
        if !hc.city.is_empty() {
            for p in gps {
                if is_in_home_city(&p, hc) {
                    if let Some(c) = cur.take() {
                        out.push(c);
                    }
                    continue;
                }
                match cur.as_mut() {
                    None => cur = Some(vec![p]),
                    Some(c) => {
                        let last = c.last().unwrap();
                        if p.taken_at - last.taken_at > TRIP_MAX_GAP_SEC {
                            let c = cur.take().unwrap();
                            out.push(c);
                            cur = Some(vec![p]);
                        } else {
                            c.push(p);
                        }
                    }
                }
            }
            if let Some(c) = cur.take() {
                out.push(c);
            }
            return out;
        }
    }

    if let Some((hlat, hlng)) = home {
        for p in gps {
            let d = haversine_km(p.lat.unwrap_or(0.0), p.lng.unwrap_or(0.0), hlat, hlng);
            match cur.as_mut() {
                None => {
                    if d > LEAVE_HOME_KM {
                        cur = Some(vec![p]);
                    }
                }
                Some(c) => {
                    let last = c.last().unwrap();
                    if p.taken_at - last.taken_at > TRIP_MAX_GAP_SEC {
                        let c = cur.take().unwrap();
                        out.push(c);
                        cur = if d > LEAVE_HOME_KM {
                            Some(vec![p])
                        } else {
                            None
                        };
                        continue;
                    }
                    if d <= RETURN_HOME_KM {
                        let c = cur.take().unwrap();
                        out.push(c);
                        continue;
                    }
                    c.push(p);
                }
            }
        }
        if let Some(c) = cur.take() {
            out.push(c);
        }
        return out;
    }

    let mut cur = vec![gps[0].clone()];
    for i in 1..gps.len() {
        let p = &gps[i];
        let prev = cur.last().unwrap();
        let gap = p.taken_at - prev.taken_at;
        let moved = haversine_km(
            prev.lat.unwrap_or(0.0),
            prev.lng.unwrap_or(0.0),
            p.lat.unwrap_or(0.0),
            p.lng.unwrap_or(0.0),
        );
        if gap > TRIP_MAX_GAP_SEC {
            out.push(std::mem::take(&mut cur));
            cur = vec![p.clone()];
            continue;
        }
        if gap > GAP_SPLIT_SEC && moved > GAP_SPLIT_KM {
            out.push(std::mem::take(&mut cur));
            cur = vec![p.clone()];
            continue;
        }
        cur.push(p.clone());
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[derive(Clone)]
struct StopDraft {
    photos: Vec<RawPhoto>,
    lat: f64,
    lng: f64,
    first_at: i64,
    last_at: i64,
}

fn radius_for(n: usize) -> f64 {
    if n >= 8 {
        RADIUS_BIG_KM
    } else if n >= 3 {
        RADIUS_MID_KM
    } else {
        RADIUS_SMALL_KM
    }
}

fn absorb(draft: &mut StopDraft, p: &RawPhoto) {
    let n = draft.photos.len() as f64;
    draft.photos.push(p.clone());
    draft.lat = (draft.lat * n + p.lat.unwrap_or(0.0)) / (n + 1.0);
    draft.lng = (draft.lng * n + p.lng.unwrap_or(0.0)) / (n + 1.0);
    draft.last_at = p.taken_at;
}

fn draft_of(p: &RawPhoto) -> StopDraft {
    StopDraft {
        photos: vec![p.clone()],
        lat: p.lat.unwrap_or(0.0),
        lng: p.lng.unwrap_or(0.0),
        first_at: p.taken_at,
        last_at: p.taken_at,
    }
}

fn cluster_stops(trip_photos: &[RawPhoto]) -> Vec<StopDraft> {
    let mut drafts: Vec<StopDraft> = Vec::new();
    let mut cur: Option<StopDraft> = None;
    for p in trip_photos {
        let Some(c) = cur.as_mut() else {
            cur = Some(draft_of(p));
            continue;
        };
        let gap = p.taken_at - c.last_at;
        let d = haversine_km(c.lat, c.lng, p.lat.unwrap_or(0.0), p.lng.unwrap_or(0.0));
        if gap <= STOP_GAP_SEC && d <= radius_for(c.photos.len()) {
            absorb(c, p);
        } else {
            drafts.push(cur.take().unwrap());
            cur = Some(draft_of(p));
        }
    }
    if let Some(c) = cur {
        drafts.push(c);
    }
    let mut merged: Vec<StopDraft> = Vec::new();
    for d in drafts {
        let merge = match merged.last() {
            Some(last) => {
                haversine_km(last.lat, last.lng, d.lat, d.lng) < MERGE_KM
                    && d.first_at - last.last_at < MERGE_GAP_SEC
            }
            None => false,
        };
        if merge {
            let last = merged.last_mut().unwrap();
            for p in &d.photos {
                absorb(last, p);
            }
            continue;
        }
        merged.push(d);
    }
    merged
}

fn dwell_min_of(first_at: i64, last_at: i64) -> i64 {
    (js_round((last_at - first_at) as f64 / 60.0 + DWELL_TAIL_SEC as f64 / 60.0)) as i64
}

fn mode_of(km: f64, depart_at: i64, arrive_at: i64) -> String {
    let hours = ((arrive_at - depart_at) as f64 / 3600.0).max(1.0 / 60.0);
    if hours > km / 4.0 + 2.0 {
        return "unknown".to_string();
    }
    let v = km / hours;
    if km > 800.0 && v > 300.0 {
        return "flight".to_string();
    }
    if (200.0..=800.0).contains(&km) && v > 120.0 {
        return "train".to_string();
    }
    if (22.0..=110.0).contains(&v) {
        return "car".to_string();
    }
    if v >= 6.0 && v < 22.0 {
        return "bike".to_string();
    }
    if v < 6.0 && km < 30.0 {
        return "walk".to_string();
    }
    if v > 110.0 && km <= 800.0 {
        return "train".to_string();
    }
    "unknown".to_string()
}

fn pick_frames(photos: &[RawPhoto], max: usize) -> Vec<RawPhoto> {
    if photos.is_empty() || max == 0 {
        return Vec::new();
    }
    let mut sorted: Vec<RawPhoto> = photos.to_vec();
    sorted.sort_by(|a, b| a.taken_at.cmp(&b.taken_at).then(a.id.cmp(&b.id)));
    if sorted.len() <= max {
        return sorted;
    }
    let any_face = sorted.iter().any(|p| p.has_face);
    let score_of = |p: &RawPhoto| -> f64 {
        let px = p.width.max(0.0) * p.height.max(0.0);
        let res = (px / 12_000_000.0).min(1.0);
        if any_face {
            (if p.favorite { 0.4 } else { 0.0 })
                + 0.35 * res
                + (if p.has_face { 0.25 } else { 0.0 })
        } else {
            (if p.favorite { 0.53 } else { 0.0 }) + 0.47 * res
        }
    };
    let buckets = max;
    let mut out: Vec<RawPhoto> = Vec::new();
    let span = (sorted[sorted.len() - 1].taken_at - sorted[0].taken_at).max(1) as f64;
    let mut best: Vec<Option<RawPhoto>> = vec![None; buckets];
    for p in &sorted {
        let idx =
            ((((p.taken_at - sorted[0].taken_at) as f64) / span) * buckets as f64).floor() as usize;
        let idx = idx.min(buckets - 1);
        let replace = match &best[idx] {
            None => true,
            Some(prev) => score_of(p) >= score_of(prev),
        };
        if replace {
            best[idx] = Some(p.clone());
        }
    }
    for p in best.into_iter().flatten() {
        out.push(p);
    }
    let target = max.min(sorted.len());
    if out.len() < target {
        let mut rest: Vec<RawPhoto> = sorted
            .iter()
            .filter(|p| !out.iter().any(|o| o.id == p.id))
            .cloned()
            .collect();
        rest.sort_by(|a, b| {
            score_of(b)
                .partial_cmp(&score_of(a))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        rest.truncate(target - out.len());
        out.extend(rest);
    }
    out.sort_by(|a, b| a.taken_at.cmp(&b.taken_at).then(a.id.cmp(&b.id)));
    out
}

fn frame_of(
    p: &RawPhoto,
    stop_id: &str,
    leg_seq: i64,
    place_name: &str,
    inferred: bool,
) -> TripFrame {
    TripFrame {
        id: p.id.clone(),
        at: p.taken_at,
        path: p.path.clone(),
        latitude: p.lat.map(r6),
        longitude: p.lng.map(r6),
        stop_id: stop_id.to_string(),
        leg_seq,
        place_name: place_name.to_string(),
        inferred,
        media_kind: p.media_kind.clone(),
        width: if p.width != 0.0 {
            Some(p.width as i64)
        } else {
            None
        },
        height: if p.height != 0.0 {
            Some(p.height as i64)
        } else {
            None
        },
    }
}

fn attach_no_gps(
    no_gps: &[RawPhoto],
    stops: &mut [StopDraft],
    trip_start: i64,
    trip_end: i64,
) -> (i64, HashMap<usize, Vec<RawPhoto>>) {
    let mut leg_photos: HashMap<usize, Vec<RawPhoto>> = HashMap::new();
    if no_gps.is_empty() || stops.is_empty() {
        return (0, leg_photos);
    }
    let win = NO_GPS_WINDOW_SEC;
    let mut added = 0i64;
    for p in no_gps {
        if p.taken_at < trip_start - win || p.taken_at > trip_end + win {
            continue;
        }
        let mut hit: Option<usize> = None;
        for (i, s) in stops.iter().enumerate() {
            if p.taken_at >= s.first_at - 600 && p.taken_at <= s.last_at + DWELL_TAIL_SEC {
                hit = Some(i);
                break;
            }
        }
        if let Some(i) = hit {
            let s = &mut stops[i];
            s.photos.push(p.clone());
            s.last_at = s.last_at.max(p.taken_at);
            added += 1;
            continue;
        }
        let mut leg_hit: Option<usize> = None;
        for i in 0..stops.len().saturating_sub(1) {
            if p.taken_at > stops[i].last_at && p.taken_at < stops[i + 1].first_at {
                leg_hit = Some(i);
                break;
            }
        }
        if let Some(i) = leg_hit {
            leg_photos.entry(i).or_default().push(p.clone());
            added += 1;
        }
    }
    (added, leg_photos)
}

// ---------------------------------------------------------------------------
// 数据结构
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct TripStop {
    id: String,
    seq: i64,
    name: String,
    place: String,
    latitude: f64,
    longitude: f64,
    arrive_at: i64,
    leave_at: i64,
    dwell_min: i64,
    photo_count: i64,
    kind: String,
    inferred: bool,
    cover_path: String,
    photos: Vec<RawPhoto>,
}

#[derive(Clone)]
struct TripLeg {
    seq: i64,
    from_stop_id: String,
    to_stop_id: String,
    depart_at: i64,
    arrive_at: i64,
    km: f64,
    mode: String,
    path: Vec<(f64, f64)>,
    photo_count: i64,
    photos: Vec<RawPhoto>,
}

#[derive(Clone)]
struct TripFrame {
    id: String,
    at: i64,
    path: String,
    latitude: Option<f64>,
    longitude: Option<f64>,
    stop_id: String,
    leg_seq: i64,
    place_name: String,
    inferred: bool,
    media_kind: String,
    width: Option<i64>,
    height: Option<i64>,
}

#[derive(Clone)]
struct BuiltTrip {
    id: String,
    title: String,
    pinned: bool,
    start_at: i64,
    end_at: i64,
    days: i64,
    nights: i64,
    km: f64,
    photo_count: i64,
    stop_count: i64,
    origin: Value,
    destination: Value,
    place_chain: Vec<String>,
    cover_path: String,
    mode: String,
    inferred_count: i64,
    cross_city: bool,
    one_day: bool,
    folded: bool,
    stops: Vec<TripStop>,
    legs: Vec<TripLeg>,
    frames: Vec<TripFrame>,
    library_ids: Vec<String>,
}

fn place_obj(names: &PlaceNames, lat: f64, lng: f64) -> Value {
    json!({
        "name": names.name,
        "city": names.city,
        "province": names.province,
        "latitude": jn(lat),
        "longitude": jn(lng),
    })
}

struct SummarizeInput {
    stops: Vec<TripStop>,
    frames: Vec<TripFrame>,
    photo_count: Option<i64>,
    inferred_count: Option<i64>,
    title_override: Option<String>,
    library_ids: Option<Vec<String>>,
}

fn summarize_trip(input: SummarizeInput, offset: i64) -> BuiltTrip {
    let stops = input.stops;
    let frames = input.frames;
    let mut legs: Vec<TripLeg> = Vec::new();
    for i in 1..stops.len() {
        let prev = &stops[i - 1];
        let cur = &stops[i];
        let km = haversine_km(prev.latitude, prev.longitude, cur.latitude, cur.longitude);
        legs.push(TripLeg {
            seq: i as i64,
            from_stop_id: prev.id.clone(),
            to_stop_id: cur.id.clone(),
            depart_at: prev.leave_at,
            arrive_at: cur.arrive_at,
            km: round1(km),
            mode: mode_of(km, prev.leave_at, cur.arrive_at),
            path: vec![
                (r6(prev.latitude), r6(prev.longitude)),
                (r6(cur.latitude), r6(cur.longitude)),
            ],
            photo_count: 0,
            photos: Vec::new(),
        });
    }
    let first = &stops[0];
    let start_at = stops.iter().map(|s| s.arrive_at).min().unwrap_or(0);
    let end_at = stops.iter().map(|s| s.leave_at).max().unwrap_or(0);
    let total_km: f64 = legs.iter().map(|l| l.km).sum();
    let tz = tz_offset_of_lng(first.longitude);
    let days = ((day_index_at(end_at, tz as i64) - day_index_at(start_at, tz as i64)) + 1).max(1);
    let one_day = days <= 1 && end_at - start_at < 20 * HOUR;

    let mut dest_idx = 0usize;
    let mut max_km = -1.0f64;
    for (i, s) in stops.iter().enumerate() {
        let km = haversine_km(first.latitude, first.longitude, s.latitude, s.longitude);
        if km > max_km {
            max_km = km;
            dest_idx = i;
        }
    }
    let dest_stop = &stops[dest_idx];
    let origin_names = place_names_of(first.latitude, first.longitude, "");
    let dest_names = place_names_of(dest_stop.latitude, dest_stop.longitude, "");
    let same_city = !origin_names.city.is_empty()
        && !dest_names.city.is_empty()
        && origin_names.city == dest_names.city;
    let cross_city = !same_city || total_km >= 80.0;

    let mut chain: Vec<String> = Vec::new();
    for s in &stops {
        let label = if !s.name.is_empty() {
            s.name.clone()
        } else {
            s.place.clone()
        };
        if !label.is_empty() && !chain.contains(&label) {
            chain.push(label);
        }
        if chain.len() >= 4 {
            break;
        }
    }
    let mut mode_km: Vec<(String, f64)> = Vec::new();
    for l in &legs {
        if l.mode == "unknown" {
            continue;
        }
        if let Some(pos) = mode_km.iter().position(|(m, _)| *m == l.mode) {
            mode_km[pos].1 += l.km;
        } else {
            mode_km.push((l.mode.clone(), l.km));
        }
    }
    let mut mode = "unknown".to_string();
    let mut mode_best = 0.0f64;
    for (m, km) in &mode_km {
        if *km > mode_best {
            mode_best = *km;
            mode = m.clone();
        }
    }
    let title_auto = trip_title_of(
        &origin_names,
        &dest_names,
        total_km,
        days,
        stops.len() as i64,
        one_day,
        same_city,
        start_at,
        offset,
    );
    let title_override = input.title_override.unwrap_or_default().trim().to_string();

    let photo_count = input
        .photo_count
        .unwrap_or_else(|| stops.iter().map(|s| s.photo_count).sum());
    let out_stops: Vec<TripStop> = stops
        .iter()
        .map(|s| {
            let cover = frames
                .iter()
                .find(|f| f.stop_id == s.id)
                .map(|f| f.path.clone())
                .unwrap_or_default();
            TripStop {
                id: s.id.clone(),
                seq: s.seq,
                name: s.name.clone(),
                place: s.place.clone(),
                latitude: s.latitude,
                longitude: s.longitude,
                arrive_at: s.arrive_at,
                leave_at: s.leave_at,
                dwell_min: ((s.leave_at - s.arrive_at) as f64 / 60.0).round().max(0.0) as i64,
                photo_count: s.photo_count,
                kind: if s.kind.is_empty() {
                    "city".to_string()
                } else {
                    s.kind.clone()
                },
                inferred: false,
                cover_path: cover,
                photos: Vec::new(),
            }
        })
        .collect();
    BuiltTrip {
        id: String::new(),
        title: if title_override.is_empty() {
            title_auto
        } else {
            title_override
        },
        pinned: false,
        start_at,
        end_at,
        days,
        nights: (days - 1).max(0),
        km: round1(total_km),
        photo_count,
        stop_count: out_stops.len() as i64,
        origin: place_obj(&origin_names, r6(first.latitude), r6(first.longitude)),
        destination: place_obj(&dest_names, r6(dest_stop.latitude), r6(dest_stop.longitude)),
        place_chain: chain,
        cover_path: frames.first().map(|f| f.path.clone()).unwrap_or_default(),
        mode,
        inferred_count: input.inferred_count.unwrap_or(0),
        cross_city,
        one_day,
        folded: false,
        stops: out_stops,
        legs,
        frames,
        library_ids: input.library_ids.unwrap_or_default(),
    }
}

fn build_trips(
    photos: &[RawPhoto],
    no_gps: &[RawPhoto],
    min_stops: i64,
    home_city: Option<&HomeCityHint>,
    offset: i64,
) -> Vec<BuiltTrip> {
    let usable: Vec<RawPhoto> = photos.iter().filter(|p| !p.screenshot).cloned().collect();
    let usable_no_gps: Vec<RawPhoto> = no_gps.iter().filter(|p| !p.screenshot).cloned().collect();
    let home = if home_city.is_some_and(|h| !h.city.is_empty()) {
        None
    } else {
        home_anchor_of(&usable, offset)
    };
    let groups = split_trips(&usable, home, home_city);
    let mut trips: Vec<BuiltTrip> = Vec::new();
    let mut used_ids: HashMap<String, i64> = HashMap::new();
    for group in groups {
        if group.is_empty() {
            continue;
        }
        let mut drafts = cluster_stops(&group);
        let start_at = group[0].taken_at;
        let end_at = group[group.len() - 1].taken_at;
        let mut kept: Vec<StopDraft> = Vec::new();
        let mut orphans: Vec<RawPhoto> = Vec::new();
        for d in drafts.drain(..) {
            let dwell = d.last_at - d.first_at;
            if d.photos.len() >= STOP_MIN_PHOTOS || dwell >= STOP_MIN_DWELL_SEC {
                kept.push(d);
            } else {
                orphans.extend(d.photos);
            }
        }
        if kept.is_empty() {
            continue;
        }
        let span: Vec<RawPhoto> = usable_no_gps
            .iter()
            .filter(|p| {
                p.taken_at >= start_at - NO_GPS_WINDOW_SEC
                    && p.taken_at <= end_at + NO_GPS_WINDOW_SEC
            })
            .cloned()
            .collect();
        let (added, leg_photos) = attach_no_gps(&span, &mut kept, start_at, end_at);
        let mut stops: Vec<TripStop> = Vec::new();
        let mut legs: Vec<TripLeg> = Vec::new();
        for i in 0..kept.len() {
            let d = &kept[i];
            let place = place_names_of(d.lat, d.lng, &cell_of(&d.photos[0], 5));
            let dwell_min = dwell_min_of(d.first_at, d.last_at);
            let last_of_day = i == kept.len() - 1
                || day_index_at(kept[i + 1].first_at, offset) > day_index_at(d.last_at, offset);
            let mut kind = "city";
            if dwell_min * 60 >= LODGING_SEC && last_of_day {
                kind = "lodging";
            } else if d.photos.len() >= 10 && dwell_min >= 90 {
                kind = "scenic";
            } else if d.photos.len() <= 2 && dwell_min < 60 {
                kind = "transit";
            }
            let frames_pick = pick_frames(&d.photos, FRAMES_PER_STOP);
            let label = stop_label_of(&place);
            stops.push(TripStop {
                id: (i + 1).to_string(),
                seq: (i + 1) as i64,
                name: label.clone(),
                place: label,
                latitude: r6(d.lat),
                longitude: r6(d.lng),
                arrive_at: d.first_at,
                leave_at: d.last_at,
                dwell_min,
                photo_count: d.photos.len() as i64,
                kind: kind.to_string(),
                inferred: d.photos.iter().any(|p| p.lat.is_none()),
                cover_path: frames_pick
                    .first()
                    .map(|p| p.path.clone())
                    .unwrap_or_default(),
                photos: d.photos.clone(),
            });
            if i > 0 {
                let prev = &kept[i - 1];
                let km = haversine_km(prev.lat, prev.lng, d.lat, d.lng);
                let mut between: Vec<RawPhoto> = orphans
                    .iter()
                    .filter(|p| p.taken_at > prev.last_at && p.taken_at < d.first_at)
                    .cloned()
                    .collect();
                if let Some(extra) = leg_photos.get(&(i - 1)) {
                    between.extend(extra.iter().cloned());
                }
                between.sort_by(|a, b| a.taken_at.cmp(&b.taken_at).then(a.id.cmp(&b.id)));
                let leg_pick = pick_frames(&between, FRAMES_PER_LEG);
                legs.push(TripLeg {
                    seq: i as i64,
                    from_stop_id: i.to_string(),
                    to_stop_id: (i + 1).to_string(),
                    depart_at: prev.last_at,
                    arrive_at: d.first_at,
                    km: round1(km),
                    mode: mode_of(km, prev.last_at, d.first_at),
                    path: vec![(r6(prev.lat), r6(prev.lng)), (r6(d.lat), r6(d.lng))],
                    photo_count: between.len() as i64,
                    photos: leg_pick,
                });
            }
        }
        let mut frames: Vec<TripFrame> = Vec::new();
        for s in &stops {
            for p in pick_frames(&s.photos, FRAMES_PER_STOP) {
                frames.push(frame_of(&p, &s.id, 0, &s.place, p.lat.is_none()));
            }
        }
        for l in &legs {
            for p in &l.photos {
                frames.push(frame_of(p, "", l.seq, "", p.lat.is_none()));
            }
        }
        frames.sort_by(|a, b| a.at.cmp(&b.at).then(a.id.cmp(&b.id)));

        let origin_stop = &stops[0];
        let mut dest_idx = 0usize;
        let mut max_km = -1.0f64;
        for (i, s) in stops.iter().enumerate() {
            let km = haversine_km(
                origin_stop.latitude,
                origin_stop.longitude,
                s.latitude,
                s.longitude,
            );
            if km > max_km {
                max_km = km;
                dest_idx = i;
            }
        }
        let dest_stop = &stops[dest_idx];
        let origin_names = place_names_of(origin_stop.latitude, origin_stop.longitude, "");
        let dest_names = place_names_of(dest_stop.latitude, dest_stop.longitude, "");
        let total_km: f64 = legs.iter().map(|l| l.km).sum();
        let tz = tz_offset_of_lng(group[0].lng.unwrap_or(0.0)) as i64;
        let days = day_index_at(end_at, tz) - day_index_at(start_at, tz) + 1;
        let one_day = days <= 1 && end_at - start_at < 20 * HOUR;
        let same_city = !origin_names.city.is_empty()
            && !dest_names.city.is_empty()
            && origin_names.city == dest_names.city;
        let cross_city = !same_city || total_km >= 80.0;
        let mut chain: Vec<String> = Vec::new();
        for s in &stops {
            let label = if !s.name.is_empty() {
                s.name.clone()
            } else {
                s.place.clone()
            };
            if !label.is_empty() && !chain.contains(&label) {
                chain.push(label);
            }
            if chain.len() >= 4 {
                break;
            }
        }
        let mut mode_km: Vec<(String, f64)> = Vec::new();
        for l in &legs {
            if l.mode == "unknown" {
                continue;
            }
            if let Some(pos) = mode_km.iter().position(|(m, _)| *m == l.mode) {
                mode_km[pos].1 += l.km;
            } else {
                mode_km.push((l.mode.clone(), l.km));
            }
        }
        let mut mode = "unknown".to_string();
        let mut mode_best = 0.0f64;
        for (m, km) in &mode_km {
            if *km > mode_best {
                mode_best = *km;
                mode = m.clone();
            }
        }
        let cell_id = cell_of(&group[0], 5);
        let cell_part = if cell_id.is_empty() {
            "nogeo".to_string()
        } else {
            cell_id
        };
        let id_base = format!(
            "{}_{}_{}",
            ymd_compact(start_at, offset),
            cell_part,
            ymd_compact(end_at, offset)
        );
        let seen = used_ids.get(&id_base).copied().unwrap_or(0) + 1;
        used_ids.insert(id_base.clone(), seen);
        let id = if seen == 1 {
            id_base
        } else {
            format!("{id_base}_{seen}")
        };
        let title = trip_title_of(
            &origin_names,
            &dest_names,
            total_km,
            days,
            stops.len() as i64,
            one_day,
            same_city,
            start_at,
            offset,
        );
        let mut lib_set: Vec<String> = Vec::new();
        for s in &stops {
            for p in &s.photos {
                if !p.library_id.is_empty() && !lib_set.contains(&p.library_id) {
                    lib_set.push(p.library_id.clone());
                }
            }
        }
        lib_set.sort();
        trips.push(BuiltTrip {
            id,
            title,
            pinned: false,
            start_at,
            end_at,
            days,
            nights: (days - 1).max(0),
            km: round1(total_km),
            photo_count: (group.len() as i64) + added,
            stop_count: stops.len() as i64,
            origin: place_obj(&origin_names, origin_stop.latitude, origin_stop.longitude),
            destination: place_obj(&dest_names, r6(dest_stop.latitude), r6(dest_stop.longitude)),
            place_chain: chain,
            cover_path: frames.first().map(|f| f.path.clone()).unwrap_or_default(),
            mode,
            inferred_count: added,
            cross_city,
            one_day,
            folded: (stops.len() as i64) < min_stops,
            stops,
            legs,
            frames,
            library_ids: lib_set,
        });
    }
    trips.sort_by(|a, b| b.start_at.cmp(&a.start_at));
    trips
}

// ---------------------------------------------------------------------------
// 合并 / 拆分 / 打散 操作配方
// ---------------------------------------------------------------------------

fn coverage_of(trip: &BuiltTrip, start: i64, end: i64) -> (f64, i64) {
    let span = (end - start).max(1) as f64;
    let overlap = trip.end_at.min(end) - trip.start_at.max(start);
    let score = if overlap <= 0 {
        0.0
    } else {
        overlap as f64 / span
    };
    (score, trip.end_at - trip.start_at)
}

fn best_match(trips: &[BuiltTrip], start: i64, end: i64) -> Option<usize> {
    let mut best: Option<usize> = None;
    let mut best_score = 0.0f64;
    let mut best_span = -1i64;
    for (i, t) in trips.iter().enumerate() {
        let (score, span) = coverage_of(t, start, end);
        if score > best_score + 1e-9 || ((score - best_score).abs() <= 1e-9 && span > best_span) {
            best = Some(i);
            best_score = score;
            best_span = span;
        }
    }
    if best_score >= 0.5 { best } else { None }
}

fn merge_trips(members: &[BuiltTrip], title: Option<&str>, offset: i64) -> BuiltTrip {
    let mut sorted: Vec<&BuiltTrip> = members.iter().collect();
    sorted.sort_by(|a, b| a.start_at.cmp(&b.start_at));
    let mut stops: Vec<TripStop> = Vec::new();
    let mut frames: Vec<TripFrame> = Vec::new();
    let mut stop_id_map: HashMap<String, String> = HashMap::new();
    for trip in &sorted {
        for stop in &trip.stops {
            let new_id = (stops.len() + 1).to_string();
            stop_id_map.insert(format!("{}:{}", trip.id, stop.id), new_id.clone());
            let mut ns = stop.clone();
            ns.id = new_id;
            ns.seq = (stops.len() + 1) as i64;
            ns.photos = Vec::new();
            stops.push(ns);
        }
        for frame in &trip.frames {
            let mut nf = frame.clone();
            nf.stop_id = if !frame.stop_id.is_empty() {
                stop_id_map
                    .get(&format!("{}:{}", trip.id, frame.stop_id))
                    .cloned()
                    .unwrap_or_default()
            } else {
                String::new()
            };
            frames.push(nf);
        }
    }
    let photo_count: i64 = sorted.iter().map(|t| t.photo_count).sum();
    let inferred_count: i64 = sorted.iter().map(|t| t.inferred_count).sum();
    let mut libs: Vec<String> = Vec::new();
    for t in &sorted {
        for l in &t.library_ids {
            if !libs.contains(l) {
                libs.push(l.clone());
            }
        }
    }
    libs.sort();
    let mut merged = summarize_trip(
        SummarizeInput {
            stops,
            frames,
            photo_count: Some(photo_count),
            inferred_count: Some(inferred_count),
            title_override: title.map(|s| s.to_string()),
            library_ids: Some(libs),
        },
        offset,
    );
    merged.id = sorted[0].id.clone();
    merged.pinned = true;
    merged.folded = false;
    merged
}

fn unmerge_trip(merged: &BuiltTrip, payload: &Value, offset: i64) -> Vec<BuiltTrip> {
    let ranges: Vec<(i64, i64)> = payload
        .get("ranges")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|r| {
                    let arr = r.as_array()?;
                    let s = js_num(arr.first())?;
                    let e = js_num(arr.get(1))?;
                    if s.is_finite() && e.is_finite() {
                        Some((s.trunc() as i64, e.trunc() as i64))
                    } else {
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    if ranges.len() < 2 || merged.stops.is_empty() {
        return vec![merged.clone()];
    }
    let mut buckets: Vec<Vec<TripStop>> = vec![Vec::new(); ranges.len()];
    for stop in &merged.stops {
        let mut idx: Option<usize> = ranges
            .iter()
            .position(|(s, e)| stop.arrive_at >= *s - 300 && stop.arrive_at <= *e + 300);
        if idx.is_none() {
            let mut best = 0usize;
            let mut best_dist = f64::INFINITY;
            for (k, (s, e)) in ranges.iter().enumerate() {
                let d = if stop.arrive_at < *s {
                    (*s - stop.arrive_at) as f64
                } else if stop.arrive_at > *e {
                    (stop.arrive_at - *e) as f64
                } else {
                    0.0
                };
                if d < best_dist {
                    best_dist = d;
                    best = k;
                }
            }
            idx = Some(best);
        }
        buckets[idx.unwrap()].push(stop.clone());
    }
    let members: Vec<Value> = payload
        .get("members")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut out: Vec<BuiltTrip> = Vec::new();
    for (i, bucket) in buckets.into_iter().enumerate() {
        if bucket.is_empty() {
            continue;
        }
        let mut sorted_stops = bucket;
        sorted_stops.sort_by(|a, b| a.arrive_at.cmp(&b.arrive_at));
        let mut id_map: HashMap<String, String> = HashMap::new();
        let mut stops: Vec<TripStop> = Vec::new();
        for (k, s) in sorted_stops.iter().enumerate() {
            let new_id = (k + 1).to_string();
            id_map.insert(s.id.clone(), new_id.clone());
            let mut ns = s.clone();
            ns.id = new_id;
            ns.seq = (k + 1) as i64;
            ns.photos = Vec::new();
            stops.push(ns);
        }
        let min_at = sorted_stops.iter().map(|s| s.arrive_at).min().unwrap_or(0);
        let max_at = sorted_stops.iter().map(|s| s.leave_at).max().unwrap_or(0);
        let mut frames: Vec<TripFrame> = Vec::new();
        for f in &merged.frames {
            if !f.stop_id.is_empty() {
                let Some(mapped) = id_map.get(&f.stop_id) else {
                    continue;
                };
                let mut nf = f.clone();
                nf.stop_id = mapped.clone();
                frames.push(nf);
            } else if f.at >= min_at && f.at <= max_at {
                let mut nf = f.clone();
                nf.stop_id = String::new();
                frames.push(nf);
            }
        }
        let meta = members.get(i);
        let meta_photo = meta
            .and_then(|m| m.get("photoCount"))
            .and_then(|v| js_num(Some(v)));
        let meta_inferred = meta
            .and_then(|m| m.get("inferredCount"))
            .and_then(|v| js_num(Some(v)))
            .unwrap_or(0.0);
        let meta_libs: Option<Vec<String>> = meta
            .and_then(|m| m.get("libraryIds"))
            .and_then(|v| v.as_array())
            .map(|a| a.iter().map(|x| js_string(Some(x))).collect());
        let photo_count = match meta_photo.filter(|v| v.is_finite()) {
            Some(v) => v.trunc() as i64,
            None => sorted_stops.iter().map(|s| s.photo_count).sum(),
        };
        let mut trip = summarize_trip(
            SummarizeInput {
                stops,
                frames,
                photo_count: Some(photo_count),
                inferred_count: Some(meta_inferred.trunc() as i64),
                title_override: None,
                library_ids: Some(meta_libs.unwrap_or_else(|| merged.library_ids.clone())),
            },
            offset,
        );
        trip.id = if i == 0 {
            merged.id.clone()
        } else {
            format!("{}_{}", merged.id, to_base36(ranges[i].0 as i64))
        };
        trip.pinned = true;
        trip.folded = false;
        out.push(trip);
    }
    if out.is_empty() {
        vec![merged.clone()]
    } else {
        out
    }
}

fn split_trip(
    trip: &BuiltTrip,
    at: i64,
    photos: &[RawPhoto],
    keep_id: Option<&str>,
    offset: i64,
) -> Option<(BuiltTrip, BuiltTrip)> {
    let left_raw: Vec<TripStop> = trip
        .stops
        .iter()
        .filter(|s| s.arrive_at < at)
        .cloned()
        .collect();
    let right_raw: Vec<TripStop> = trip
        .stops
        .iter()
        .filter(|s| s.arrive_at >= at)
        .cloned()
        .collect();
    if left_raw.is_empty() || right_raw.is_empty() {
        return None;
    }
    let count_in = |from: i64, to: i64| -> i64 {
        photos
            .iter()
            .filter(|p| p.taken_at >= from && p.taken_at <= to)
            .count() as i64
    };
    let side = |raw: &[TripStop], start: i64, end: i64, frames_in: Vec<TripFrame>| -> BuiltTrip {
        let mut map: HashMap<String, String> = HashMap::new();
        let mut stops: Vec<TripStop> = Vec::new();
        for (i, s) in raw.iter().enumerate() {
            let id = (i + 1).to_string();
            map.insert(s.id.clone(), id.clone());
            let mut ns = s.clone();
            ns.id = id;
            ns.seq = (i + 1) as i64;
            ns.photos = Vec::new();
            stops.push(ns);
        }
        let frames: Vec<TripFrame> = frames_in
            .into_iter()
            .map(|f| {
                let mut nf = f;
                nf.stop_id = if nf.stop_id.is_empty() {
                    String::new()
                } else {
                    map.get(&nf.stop_id).cloned().unwrap_or_default()
                };
                nf
            })
            .collect();
        let mut lib_set: Vec<String> = Vec::new();
        for p in photos {
            if p.taken_at >= start && p.taken_at <= end && !p.library_id.is_empty() {
                if !lib_set.contains(&p.library_id) {
                    lib_set.push(p.library_id.clone());
                }
            }
        }
        lib_set.sort();
        let mut out = summarize_trip(
            SummarizeInput {
                stops,
                frames,
                photo_count: Some(count_in(start, end)),
                inferred_count: None,
                title_override: None,
                library_ids: Some(lib_set),
            },
            offset,
        );
        out.id = trip.id.clone();
        out
    };
    let left_frames: Vec<TripFrame> = trip.frames.iter().filter(|f| f.at < at).cloned().collect();
    let right_frames: Vec<TripFrame> = trip.frames.iter().filter(|f| f.at >= at).cloned().collect();
    let mut left = side(&left_raw, trip.start_at, at, left_frames);
    let right = side(&right_raw, at, trip.end_at, right_frames);
    left.id = keep_id
        .map(|s| s.to_string())
        .unwrap_or_else(|| trip.id.clone());
    let mut right = right;
    right.id = format!("{}_{}", left.id, to_base36(at));
    left.pinned = true;
    right.pinned = true;
    Some((left, right))
}

#[derive(Clone)]
struct OpRow {
    id: String,
    kind: String,
    payload_json: String,
    result_trip_id: String,
    created_at: i64,
}

fn apply_ops(
    mut trips: Vec<BuiltTrip>,
    ops: &[OpRow],
    photos: &[RawPhoto],
    offset: i64,
) -> Vec<BuiltTrip> {
    for op in ops {
        let Ok(payload) = serde_json::from_str::<Value>(&op.payload_json) else {
            continue;
        };
        if payload.is_null() {
            continue;
        }
        match op.kind.as_str() {
            "merge" => {
                let ranges: Vec<(i64, i64)> = payload
                    .get("ranges")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|r| {
                                let arr = r.as_array()?;
                                let s = js_num(arr.first())?;
                                let e = js_num(arr.get(1))?;
                                if s.is_finite() && e.is_finite() {
                                    Some((s.trunc() as i64, e.trunc() as i64))
                                } else {
                                    None
                                }
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let mut member_idx: Vec<usize> = Vec::new();
                for (start, end) in ranges {
                    if let Some(hit) = best_match(&trips, start, end) {
                        if !member_idx.contains(&hit) {
                            member_idx.push(hit);
                        }
                    }
                }
                if member_idx.len() < 2 {
                    continue;
                }
                let members: Vec<BuiltTrip> =
                    member_idx.iter().map(|&i| trips[i].clone()).collect();
                let title = payload
                    .get("title")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let merged = merge_trips(&members, title.as_deref(), offset);
                let mut rest: Vec<BuiltTrip> = Vec::new();
                for (i, t) in trips.into_iter().enumerate() {
                    if !member_idx.contains(&i) {
                        rest.push(t);
                    }
                }
                rest.push(merged);
                trips = rest;
            }
            "split" => {
                let range = payload.get("range").and_then(|v| v.as_array());
                let at = payload.get("at").and_then(|v| js_num(Some(v)));
                let trip_id = payload
                    .get("tripId")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let (Some(range), Some(at)) = (range, at) else {
                    continue;
                };
                if range.len() < 2 || !at.is_finite() {
                    continue;
                }
                let rs = js_num(range.first()).unwrap_or(f64::NAN);
                let re = js_num(range.get(1)).unwrap_or(f64::NAN);
                if !rs.is_finite() || !re.is_finite() {
                    continue;
                }
                let Some(ti) = best_match(&trips, rs.trunc() as i64, re.trunc() as i64) else {
                    continue;
                };
                let (score, _) = coverage_of(&trips[ti], rs.trunc() as i64, re.trunc() as i64);
                if score < 0.98 {
                    continue;
                }
                let at = at.trunc() as i64;
                if at <= trips[ti].start_at + 600 || at >= trips[ti].end_at - 600 {
                    continue;
                }
                let keep = trip_id.as_deref().filter(|s| !s.is_empty());
                let Some(pair) = split_trip(&trips[ti], at, photos, keep, offset) else {
                    continue;
                };
                let mut rest: Vec<BuiltTrip> = Vec::new();
                for (i, t) in trips.into_iter().enumerate() {
                    if i != ti {
                        rest.push(t);
                    }
                }
                rest.push(pair.0);
                rest.push(pair.1);
                trips = rest;
            }
            "unmerge" => {
                let ranges: Vec<(i64, i64)> = payload
                    .get("ranges")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|r| {
                                let arr = r.as_array()?;
                                let s = js_num(arr.first())?;
                                let e = js_num(arr.get(1))?;
                                if s.is_finite() && e.is_finite() {
                                    Some((s.trunc() as i64, e.trunc() as i64))
                                } else {
                                    None
                                }
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if ranges.len() < 2 {
                    continue;
                }
                let start = ranges.iter().map(|r| r.0).min().unwrap_or(0);
                let end = ranges.iter().map(|r| r.1).max().unwrap_or(0);
                let Some(ti) = best_match(&trips, start, end) else {
                    continue;
                };
                let (score, _) = coverage_of(&trips[ti], start, end);
                if score < 0.9 {
                    continue;
                }
                let members = unmerge_trip(&trips[ti], &payload, offset);
                if members.len() < 2 {
                    continue;
                }
                let mut rest: Vec<BuiltTrip> = Vec::new();
                for (i, t) in trips.into_iter().enumerate() {
                    if i != ti {
                        rest.push(t);
                    }
                }
                rest.extend(members);
                trips = rest;
            }
            _ => {}
        }
    }
    trips.sort_by(|a, b| b.start_at.cmp(&a.start_at));
    trips
}

// ---------------------------------------------------------------------------
// DB 行
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct TripRow {
    id: String,
    natural_key: String,
    start_at: i64,
    end_at: i64,
    days: i64,
    nights: i64,
    km: f64,
    photo_count: i64,
    stop_count: i64,
    mode: String,
    origin_json: String,
    destination_json: String,
    place_chain_json: String,
    cover_path: String,
    inferred_count: i64,
    cross_city: i64,
    one_day: i64,
    title_auto: String,
    title_override: String,
    hidden: i64,
    fingerprint: String,
    library_ids_json: String,
}

fn trip_row_from(r: &rusqlite::Row) -> rusqlite::Result<TripRow> {
    Ok(TripRow {
        id: r.get("id")?,
        natural_key: r
            .get::<_, Option<String>>("natural_key")?
            .unwrap_or_default(),
        start_at: r.get::<_, i64>("start_at").unwrap_or(0),
        end_at: r.get::<_, i64>("end_at").unwrap_or(0),
        days: r.get::<_, i64>("days").unwrap_or(1),
        nights: r.get::<_, i64>("nights").unwrap_or(0),
        km: r.get::<_, f64>("km").unwrap_or(0.0),
        photo_count: r.get::<_, i64>("photo_count").unwrap_or(0),
        stop_count: r.get::<_, i64>("stop_count").unwrap_or(0),
        mode: r.get::<_, Option<String>>("mode")?.unwrap_or_default(),
        origin_json: r
            .get::<_, Option<String>>("origin_json")?
            .unwrap_or_default(),
        destination_json: r
            .get::<_, Option<String>>("destination_json")?
            .unwrap_or_default(),
        place_chain_json: r
            .get::<_, Option<String>>("place_chain_json")?
            .unwrap_or_default(),
        cover_path: r
            .get::<_, Option<String>>("cover_path")?
            .unwrap_or_default(),
        inferred_count: r.get::<_, i64>("inferred_count").unwrap_or(0),
        cross_city: r.get::<_, i64>("cross_city").unwrap_or(0),
        one_day: r.get::<_, i64>("one_day").unwrap_or(0),
        title_auto: r
            .get::<_, Option<String>>("title_auto")?
            .unwrap_or_default(),
        title_override: r
            .get::<_, Option<String>>("title_override")?
            .unwrap_or_default(),
        hidden: r.get::<_, i64>("hidden").unwrap_or(0),
        fingerprint: r
            .get::<_, Option<String>>("fingerprint")?
            .unwrap_or_default(),
        library_ids_json: r
            .get::<_, Option<String>>("library_ids_json")?
            .unwrap_or_default(),
    })
}

#[derive(Clone)]
struct StopRow {
    trip_id: String,
    id: String,
    seq: i64,
    name: String,
    name_override: String,
    place: String,
    latitude: f64,
    longitude: f64,
    arrive_at: i64,
    leave_at: i64,
    dwell_min: i64,
    photo_count: i64,
    kind: String,
    inferred: i64,
    cover_path: String,
}

fn stop_row_from(r: &rusqlite::Row) -> rusqlite::Result<StopRow> {
    Ok(StopRow {
        trip_id: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
        id: r.get::<_, String>(1).unwrap_or_default(),
        seq: r.get::<_, i64>(2).unwrap_or(0),
        name: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
        name_override: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
        place: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
        latitude: r.get::<_, f64>(6).unwrap_or(0.0),
        longitude: r.get::<_, f64>(7).unwrap_or(0.0),
        arrive_at: r.get::<_, i64>(8).unwrap_or(0),
        leave_at: r.get::<_, i64>(9).unwrap_or(0),
        dwell_min: r.get::<_, i64>(10).unwrap_or(0),
        photo_count: r.get::<_, i64>(11).unwrap_or(0),
        kind: r.get::<_, Option<String>>(12)?.unwrap_or_default(),
        inferred: r.get::<_, i64>(13).unwrap_or(0),
        cover_path: r.get::<_, Option<String>>(14)?.unwrap_or_default(),
    })
}

#[derive(Clone)]
struct FrameRow {
    id: String,
    at: i64,
    path: String,
    latitude: Option<f64>,
    longitude: Option<f64>,
    stop_id: String,
    leg_seq: i64,
    place_name: String,
    inferred: i64,
    media_kind: String,
    width: Option<i64>,
    height: Option<i64>,
}

fn frame_row_from(r: &rusqlite::Row) -> rusqlite::Result<FrameRow> {
    Ok(FrameRow {
        id: r.get::<_, String>(0).unwrap_or_default(),
        at: r.get::<_, i64>(1).unwrap_or(0),
        path: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
        latitude: r.get::<_, Option<f64>>(3)?,
        longitude: r.get::<_, Option<f64>>(4)?,
        stop_id: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
        leg_seq: r.get::<_, i64>(6).unwrap_or(0),
        place_name: r.get::<_, Option<String>>(7)?.unwrap_or_default(),
        inferred: r.get::<_, i64>(8).unwrap_or(0),
        media_kind: r.get::<_, Option<String>>(9)?.unwrap_or_default(),
        width: r.get::<_, Option<i64>>(10)?,
        height: r.get::<_, Option<i64>>(11)?,
    })
}

fn parse_json_or(text: &str, fallback: Value) -> Value {
    serde_json::from_str::<Value>(if text.is_empty() { "null" } else { text }).unwrap_or(fallback)
}

fn summary_of_row(row: &TripRow, min_stops: i64) -> Value {
    let empty_place =
        json!({"name": "", "city": "", "province": "", "latitude": 0, "longitude": 0});
    let origin = parse_json_or(&row.origin_json, empty_place.clone());
    let origin = if origin.is_object() {
        origin
    } else {
        empty_place.clone()
    };
    let destination = parse_json_or(&row.destination_json, empty_place.clone());
    let destination = if destination.is_object() {
        destination
    } else {
        empty_place
    };
    let place_chain = parse_json_or(&row.place_chain_json, json!([]));
    let place_chain = if place_chain.is_array() {
        place_chain
    } else {
        json!([])
    };
    let libs = parse_json_or(&row.library_ids_json, json!([]));
    let libs: Vec<String> = libs
        .as_array()
        .map(|a| a.iter().map(|x| js_string(Some(x))).collect())
        .unwrap_or_default();
    json!({
        "id": row.id,
        "title": if !row.title_override.is_empty() { row.title_override.clone() } else { row.title_auto.clone() },
        "startAt": row.start_at,
        "endAt": row.end_at,
        "days": row.days,
        "nights": row.nights,
        "km": jn(row.km),
        "photoCount": row.photo_count,
        "stopCount": row.stop_count,
        "origin": origin,
        "destination": destination,
        "placeChain": place_chain,
        "coverPath": row.cover_path,
        "mode": if row.mode.is_empty() { "unknown".to_string() } else { row.mode.clone() },
        "inferredCount": row.inferred_count,
        "crossCity": row.cross_city == 1,
        "oneDay": row.one_day == 1,
        "folded": row.stop_count < min_stops,
        "hidden": row.hidden == 1,
        "libraryIds": libs,
    })
}

fn stops_of_built(t: &BuiltTrip) -> Vec<Value> {
    t.stops
        .iter()
        .map(|s| {
            json!({
                "id": s.id,
                "seq": s.seq,
                "name": s.name,
                "place": s.place,
                "latitude": jn(s.latitude),
                "longitude": jn(s.longitude),
                "arriveAt": s.arrive_at,
                "leaveAt": s.leave_at,
                "dwellMin": s.dwell_min,
                "photoCount": s.photo_count,
                "kind": s.kind,
                "inferred": s.inferred,
                "coverPath": s.cover_path,
            })
        })
        .collect()
}

fn legs_of_built(t: &BuiltTrip) -> Vec<Value> {
    t.legs
        .iter()
        .map(|l| {
            let path: Vec<Value> = l
                .path
                .iter()
                .map(|(la, ln)| json!({"latitude": jn(*la), "longitude": jn(*ln)}))
                .collect();
            json!({
                "seq": l.seq,
                "fromStopId": l.from_stop_id,
                "toStopId": l.to_stop_id,
                "departAt": l.depart_at,
                "arriveAt": l.arrive_at,
                "km": jn(l.km),
                "mode": l.mode,
                "path": path,
                "photoCount": l.photo_count,
            })
        })
        .collect()
}

fn frame_to_json(f: &TripFrame) -> Value {
    let mut m = Map::new();
    m.insert("id".into(), json!(f.id));
    m.insert("at".into(), json!(f.at));
    m.insert("path".into(), json!(f.path));
    if let Some(lat) = f.latitude {
        m.insert("latitude".into(), jn(lat));
    }
    if let Some(lng) = f.longitude {
        m.insert("longitude".into(), jn(lng));
    }
    m.insert("stopId".into(), json!(f.stop_id));
    m.insert("legSeq".into(), json!(f.leg_seq));
    m.insert("placeName".into(), json!(f.place_name));
    m.insert("inferred".into(), json!(f.inferred));
    m.insert(
        "mediaKind".into(),
        json!(if f.media_kind.is_empty() {
            "image".to_string()
        } else {
            f.media_kind.clone()
        }),
    );
    if let Some(w) = f.width {
        m.insert("width".into(), json!(w));
    }
    if let Some(h) = f.height {
        m.insert("height".into(), json!(h));
    }
    Value::Object(m)
}

fn frame_row_to_json(row: &FrameRow) -> Value {
    let mut m = Map::new();
    m.insert("id".into(), json!(row.id));
    m.insert("at".into(), json!(row.at));
    m.insert("path".into(), json!(row.path));
    if let Some(lat) = row.latitude {
        m.insert("latitude".into(), jn(lat));
    }
    if let Some(lng) = row.longitude {
        m.insert("longitude".into(), jn(lng));
    }
    m.insert("stopId".into(), json!(row.stop_id));
    m.insert("legSeq".into(), json!(row.leg_seq));
    m.insert("placeName".into(), json!(row.place_name));
    m.insert("inferred".into(), json!(row.inferred == 1));
    m.insert(
        "mediaKind".into(),
        json!(if row.media_kind.is_empty() {
            "image".to_string()
        } else {
            row.media_kind.clone()
        }),
    );
    if let Some(w) = row.width {
        m.insert("width".into(), json!(w));
    }
    if let Some(h) = row.height {
        m.insert("height".into(), json!(h));
    }
    Value::Object(m)
}

fn stop_to_json(row: &StopRow) -> Value {
    json!({
        "id": row.id,
        "seq": row.seq,
        "name": if !row.name_override.is_empty() { row.name_override.clone() } else { row.name.clone() },
        "place": row.place,
        "latitude": jn(row.latitude),
        "longitude": jn(row.longitude),
        "arriveAt": row.arrive_at,
        "leaveAt": row.leave_at,
        "dwellMin": row.dwell_min,
        "photoCount": row.photo_count,
        "kind": if row.kind.is_empty() { "city".to_string() } else { row.kind.clone() },
        "inferred": row.inferred == 1,
        "coverPath": row.cover_path,
    })
}

fn legs_of_stops(stops: &[StopRow]) -> Vec<Value> {
    let mut legs: Vec<Value> = Vec::new();
    for i in 1..stops.len() {
        let prev = &stops[i - 1];
        let cur = &stops[i];
        let km = haversine_km(prev.latitude, prev.longitude, cur.latitude, cur.longitude);
        legs.push(json!({
            "seq": i as i64,
            "fromStopId": prev.id,
            "toStopId": cur.id,
            "departAt": prev.leave_at,
            "arriveAt": cur.arrive_at,
            "km": jn(round1(km)),
            "mode": mode_of(km, prev.leave_at, cur.arrive_at),
            "path": [
                {"latitude": jn(prev.latitude), "longitude": jn(prev.longitude)},
                {"latitude": jn(cur.latitude), "longitude": jn(cur.longitude)},
            ],
            "photoCount": 0,
        }));
    }
    legs
}

fn summary_of_built(t: &BuiltTrip, min_stops: i64) -> Value {
    json!({
        "id": t.id,
        "title": t.title,
        "startAt": t.start_at,
        "endAt": t.end_at,
        "days": t.days,
        "nights": t.nights,
        "km": jn(t.km),
        "photoCount": t.photo_count,
        "stopCount": t.stop_count,
        "origin": t.origin,
        "destination": t.destination,
        "placeChain": t.place_chain,
        "coverPath": t.cover_path,
        "mode": t.mode,
        "inferredCount": t.inferred_count,
        "crossCity": t.cross_city,
        "oneDay": t.one_day,
        "folded": t.stop_count < min_stops,
        "hidden": false,
        "libraryIds": t.library_ids,
    })
}

// ---------------------------------------------------------------------------
// store：读写
// ---------------------------------------------------------------------------

async fn get_home(state: &KernelState, uid: &str) -> Option<(String, String, bool)> {
    let uid_c = uid.to_string();
    state
        .db
        .read(move |conn| {
            let sql = format!(
                "select province, city, block from photo_journey_home where owner_id = {}",
                q(&uid_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mut rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, i64>(2).unwrap_or(1),
                ))
            })?;
            match rows.next() {
                Some(v) => Ok(Some(v?)),
                None => Ok(None),
            }
        })
        .await
        .unwrap_or(None)
        .map(|(p, c, b)| (p, c, b != 0))
}

async fn set_home(
    state: &KernelState,
    uid: &str,
    province: &str,
    city: &str,
    block: bool,
) -> (String, String, bool) {
    let province = province.trim().to_string();
    let city = city.trim().to_string();
    let b = if block { 1 } else { 0 };
    let ts = now_sec();
    let uid_c = uid.to_string();
    let p = province.clone();
    let c = city.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into photo_journey_home (owner_id, province, city, block, updated_at)
                 values (?1, ?2, ?3, ?4, ?5)
                 on conflict(owner_id) do update set
                   province = excluded.province,
                   city = excluded.city,
                   block = excluded.block,
                   updated_at = excluded.updated_at",
                rusqlite::params![uid_c, p, c, b, ts],
            )?;
            Ok(())
        })
        .await;
    (province, city, block)
}

async fn is_library_visible(state: &KernelState, uid: &str, library_id: &str) -> bool {
    let uid_c = uid.to_string();
    let lib_c = library_id.to_string();
    let n: i64 = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select count(*) as n from photo_library_scope where owner_id = {} and id = {} limit 1",
                q(&uid_c),
                q(&lib_c)
            );
            conn.query_row(&sql, [], |r| r.get::<_, i64>(0))
                .map_err(Into::into)
        })
        .await
        .unwrap_or(0);
    n > 0
}

async fn resolve_trip_id(state: &KernelState, uid: &str, id: &str) -> String {
    let uid_c = uid.to_string();
    let id_c = id.to_string();
    state
        .db
        .read(move |conn| {
            let hit: Option<String> = conn
                .query_row(
                    &format!(
                        "select id from photo_journey_trips where owner_id = {} and id = {}",
                        q(&uid_c),
                        q(&id_c)
                    ),
                    [],
                    |r| r.get::<_, String>(0),
                )
                .ok();
            if let Some(h) = hit {
                return Ok(h);
            }
            let alias: Option<String> = conn
                .query_row(
                    &format!(
                        "select trip_id from photo_journey_trip_alias where owner_id = {} and alias_id = {}",
                        q(&uid_c),
                        q(&id_c)
                    ),
                    [],
                    |r| r.get::<_, String>(0),
                )
                .ok();
            Ok(alias.unwrap_or_default())
        })
        .await
        .unwrap_or_default()
}

async fn get_trip_row(state: &KernelState, uid: &str, id: &str) -> Option<TripRow> {
    let real = resolve_trip_id(state, uid, id).await;
    if real.is_empty() {
        return None;
    }
    let uid_c = uid.to_string();
    state
        .db
        .read(move |conn| {
            let sql = format!(
                "select * from photo_journey_trips where owner_id = {} and id = {}",
                q(&uid_c),
                q(&real)
            );
            let mut st = conn.prepare(&sql)?;
            let mut rows = st.query_map([], trip_row_from)?;
            match rows.next() {
                Some(v) => Ok(Some(v?)),
                None => Ok(None),
            }
        })
        .await
        .unwrap_or(None)
}

async fn stops_of(state: &KernelState, trip_id: &str) -> Vec<StopRow> {
    let tid = trip_id.to_string();
    state
        .db
        .read(move |conn| {
            let sql = format!(
                "select trip_id, id, seq, name, name_override, place, latitude, longitude,
                        arrive_at, leave_at, dwell_min, photo_count, kind, inferred, cover_path
                   from photo_journey_stops where trip_id = {} order by seq asc",
                q(&tid)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], stop_row_from)?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default()
}

async fn frames_of(state: &KernelState, trip_id: &str) -> Vec<FrameRow> {
    let tid = trip_id.to_string();
    state
        .db
        .read(move |conn| {
            let sql = format!(
                "select id, at, path, latitude, longitude, stop_id, leg_seq, place_name, inferred,
                        media_kind, width, height
                   from photo_journey_frames where trip_id = {} order by at asc, id asc",
                q(&tid)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], frame_row_from)?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default()
}

async fn list_trip_rows(
    state: &KernelState,
    uid: &str,
    from: Option<i64>,
    to: Option<i64>,
    include_hidden: bool,
    library_id: Option<&str>,
) -> Vec<TripRow> {
    let uid_c = uid.to_string();
    let lib_c = library_id.map(|s| s.to_string());
    state
        .db
        .read(move |conn| {
            let mut where_sql = format!("owner_id = {}", q(&uid_c));
            if !include_hidden {
                where_sql.push_str(" and hidden = 0");
            }
            if let Some(f) = from {
                where_sql.push_str(&format!(" and end_at >= {f}"));
            }
            if let Some(t) = to {
                where_sql.push_str(&format!(" and start_at <= {t}"));
            }
            if let Some(l) = &lib_c {
                if !l.is_empty() {
                    where_sql.push_str(&format!(
                        " and exists (select 1 from json_each(photo_journey_trips.library_ids_json) je where je.value = {})",
                        q(l)
                    ));
                }
            }
            let sql = format!("select * from photo_journey_trips where {where_sql}");
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], trip_row_from)?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default()
}

async fn set_trip_title(state: &KernelState, uid: &str, id: &str, title: &str) -> bool {
    let real = resolve_trip_id(state, uid, id).await;
    if real.is_empty() {
        return false;
    }
    let ts = now_sec();
    let uid_c = uid.to_string();
    let title_c = title.to_string();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                &format!(
                    "update photo_journey_trips set title_override = {}, updated_at = {ts}
                      where owner_id = {} and id = {}",
                    q(&title_c),
                    q(&uid_c),
                    q(&real)
                ),
                [],
            )?;
            Ok(())
        })
        .await;
    true
}

async fn clear_trip_title(state: &KernelState, uid: &str, id: &str) {
    let real = resolve_trip_id(state, uid, id).await;
    if real.is_empty() {
        return;
    }
    let ts = now_sec();
    let uid_c = uid.to_string();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                &format!(
                    "update photo_journey_trips set title_override = '', updated_at = {ts}
                      where owner_id = {} and id = {}",
                    q(&uid_c),
                    q(&real)
                ),
                [],
            )?;
            Ok(())
        })
        .await;
}

async fn set_trip_hidden(state: &KernelState, uid: &str, id: &str, hidden: bool) -> bool {
    let real = resolve_trip_id(state, uid, id).await;
    if real.is_empty() {
        return false;
    }
    let ts = now_sec();
    let h = if hidden { 1 } else { 0 };
    let uid_c = uid.to_string();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                &format!(
                    "update photo_journey_trips set hidden = {h}, updated_at = {ts}
                      where owner_id = {} and id = {}",
                    q(&uid_c),
                    q(&real)
                ),
                [],
            )?;
            Ok(())
        })
        .await;
    true
}

async fn rename_stop(
    state: &KernelState,
    uid: &str,
    trip_id: &str,
    stop_id: &str,
    name: &str,
) -> Option<StopRow> {
    let real = resolve_trip_id(state, uid, trip_id).await;
    if real.is_empty() {
        return None;
    }
    let real_c = real.clone();
    let stop_c = stop_id.to_string();
    let stop: Option<StopRow> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select trip_id, id, seq, name, name_override, place, latitude, longitude,
                        arrive_at, leave_at, dwell_min, photo_count, kind, inferred, cover_path
                   from photo_journey_stops where trip_id = {} and id = {}",
                q(&real_c),
                q(&stop_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mut rows = st.query_map([], stop_row_from)?;
            match rows.next() {
                Some(v) => Ok(Some(v?)),
                None => Ok(None),
            }
        })
        .await
        .unwrap_or(None);
    let mut stop = stop?;
    let cell = geohash_encode(stop.latitude, stop.longitude, 5);
    let ts = now_sec();
    let uid_c = uid.to_string();
    let name_c = name.to_string();
    let stop_id_c = stop_id.to_string();
    let cell_c = cell.clone();
    let name_w = name.to_string();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                &format!(
                    "update photo_journey_stops set name = {}, name_override = {}
                      where trip_id = {} and id = {}",
                    q(&name_c),
                    q(&name_c),
                    q(&real),
                    q(&stop_id_c)
                ),
                [],
            )?;
            if !cell_c.is_empty() {
                tx.execute(
                    "insert into photo_journey_place_names (owner_id, geohash5, name, updated_at)
                     values (?1, ?2, ?3, ?4)
                     on conflict(owner_id, geohash5) do update set name = excluded.name, updated_at = excluded.updated_at",
                    rusqlite::params![uid_c, cell_c, name_w, ts],
                )?;
            }
            Ok(())
        })
        .await;
    stop.name = name.to_string();
    stop.name_override = name.to_string();
    Some(stop)
}

async fn list_ops(state: &KernelState, uid: &str) -> Vec<OpRow> {
    let uid_c = uid.to_string();
    state
        .db
        .read(move |conn| {
            let sql = format!(
                "select id, owner_id, kind, payload_json, result_trip_id, created_at
                   from photo_journey_trip_ops
                  where owner_id = {}
                  order by created_at asc, rowid asc",
                q(&uid_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok(OpRow {
                    id: r.get::<_, String>(0).unwrap_or_default(),
                    kind: r.get::<_, String>(2).unwrap_or_default(),
                    payload_json: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    result_trip_id: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                    created_at: r.get::<_, i64>(5).unwrap_or(0),
                })
            })?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default()
}

fn op_id(uid: &str) -> String {
    let suffix: String = new_id().chars().take(6).collect();
    format!("op_{}_{}_{}", uid, now_sec(), suffix)
}

async fn invalidate_state(state: &KernelState, uid: &str) {
    let uid_c = uid.to_string();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                &format!(
                    "update photo_journey_state set stamp = '', version = 0 where owner_id = {}",
                    q(&uid_c)
                ),
                [],
            )?;
            Ok(())
        })
        .await;
}

async fn add_merge_op(
    state: &KernelState,
    uid: &str,
    ranges: &[(i64, i64)],
    title: Option<&str>,
    members: &Value,
) {
    let id = op_id(uid);
    let ts = now_sec();
    let uid_c = uid.to_string();
    let payload = json!({
        "ranges": ranges.iter().map(|(s, e)| json!([s, e])).collect::<Vec<_>>(),
        "title": title.unwrap_or(""),
        "members": members,
    });
    let payload_s = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into());
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into photo_journey_trip_ops (id, owner_id, kind, payload_json, result_trip_id, created_at)
                 values (?1, ?2, 'merge', ?3, '', ?4)",
                rusqlite::params![id, uid_c, payload_s, ts],
            )?;
            Ok(())
        })
        .await;
    invalidate_state(state, uid).await;
}

async fn add_unmerge_op(state: &KernelState, uid: &str, payload: &Value) {
    let id = op_id(uid);
    let ts = now_sec();
    let uid_c = uid.to_string();
    let payload_s = serde_json::to_string(payload).unwrap_or_else(|_| "{}".into());
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into photo_journey_trip_ops (id, owner_id, kind, payload_json, result_trip_id, created_at)
                 values (?1, ?2, 'unmerge', ?3, '', ?4)",
                rusqlite::params![id, uid_c, payload_s, ts],
            )?;
            Ok(())
        })
        .await;
    invalidate_state(state, uid).await;
}

async fn add_split_op(
    state: &KernelState,
    uid: &str,
    range: (i64, i64),
    at: i64,
    trip_id: Option<&str>,
) {
    let id = op_id(uid);
    let ts = now_sec();
    let uid_c = uid.to_string();
    let payload = json!({
        "range": [range.0, range.1],
        "at": at,
        "tripId": trip_id.unwrap_or(""),
    });
    let payload_s = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into());
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into photo_journey_trip_ops (id, owner_id, kind, payload_json, result_trip_id, created_at)
                 values (?1, ?2, 'split', ?3, '', ?4)",
                rusqlite::params![id, uid_c, payload_s, ts],
            )?;
            Ok(())
        })
        .await;
    invalidate_state(state, uid).await;
}

async fn all_stops_of_owner(state: &KernelState, uid: &str) -> HashMap<String, Vec<(f64, f64)>> {
    let uid_c = uid.to_string();
    let rows: Vec<(String, f64, f64)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select s.trip_id, s.latitude, s.longitude from photo_journey_stops s
                   join photo_journey_trips t on t.id = s.trip_id
                  where t.owner_id = {}",
                q(&uid_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0).unwrap_or_default(),
                    r.get::<_, f64>(1).unwrap_or(0.0),
                    r.get::<_, f64>(2).unwrap_or(0.0),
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
    let mut out: HashMap<String, Vec<(f64, f64)>> = HashMap::new();
    for (tid, lat, lng) in rows {
        out.entry(tid).or_default().push((lat, lng));
    }
    out
}

async fn clear_journey_derived(state: &KernelState, uid: &str) {
    let uid_c = uid.to_string();
    let _ = state
        .db
        .write(move |tx| {
            for table in [
                "photo_journey_frames",
                "photo_journey_stops",
                "photo_journey_trips",
                "photo_journey_trip_alias",
                "photo_journey_trip_ops",
                "photo_journey_state",
            ] {
                tx.execute(
                    &format!("delete from {table} where owner_id = {}", q(&uid_c)),
                    [],
                )?;
            }
            Ok(())
        })
        .await;
}

struct JourneyStateOut {
    stamp: String,
    trip_count: i64,
    built_at: i64,
    built: bool,
    last_error: String,
    dropped_trips: i64,
}

impl JourneyStateOut {
    fn to_json(&self) -> Value {
        json!({
            "stamp": self.stamp,
            "tripCount": self.trip_count,
            "builtAt": self.built_at,
            "built": self.built,
            "lastError": self.last_error,
            "droppedTrips": self.dropped_trips,
        })
    }
}

async fn state_of(state: &KernelState, uid: &str) -> JourneyStateOut {
    let uid_c = uid.to_string();
    let row: Option<(String, i64, i64, i64, String, i64)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select stamp, trip_count, built_at, version, last_error, dropped_trips
                   from photo_journey_state where owner_id = {} and library_id = ''",
                q(&uid_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mut rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, i64>(1).unwrap_or(0),
                    r.get::<_, i64>(2).unwrap_or(0),
                    r.get::<_, i64>(3).unwrap_or(0),
                    r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                    r.get::<_, i64>(5).unwrap_or(0),
                ))
            })?;
            match rows.next() {
                Some(v) => Ok(Some(v?)),
                None => Ok(None),
            }
        })
        .await
        .unwrap_or(None);
    match row {
        None => JourneyStateOut {
            stamp: String::new(),
            trip_count: 0,
            built_at: 0,
            built: false,
            last_error: String::new(),
            dropped_trips: 0,
        },
        Some((stamp, trip_count, built_at, version, last_error, dropped)) => JourneyStateOut {
            stamp,
            trip_count,
            built_at,
            built: version > 0,
            last_error,
            dropped_trips: dropped,
        },
    }
}

async fn log_journey_op(
    state: &KernelState,
    uid: &str,
    kind: &str,
    item_ids: &[String],
    detail: &Value,
) {
    let id = format!("log_{}_{}_{}", uid, now_sec(), new_id());
    let ts = now_sec();
    let uid_c = uid.to_string();
    let kind_c = kind.to_string();
    let ids_s = serde_json::to_string(item_ids).unwrap_or_else(|_| "[]".into());
    let prev_s = serde_json::to_string(&json!([detail])).unwrap_or_else(|_| "[]".into());
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into photo_operation_log (id, uid, kind, item_ids, prev_json, created_at)
                 values (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![id, uid_c, kind_c, ids_s, prev_s, ts],
            )?;
            Ok(())
        })
        .await;
}

// ---------------------------------------------------------------------------
// persist / ensureBuilt / buildLive
// ---------------------------------------------------------------------------

fn fingerprint_of(trip: &BuiltTrip) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}|{}",
        trip.photo_count,
        trip.stop_count,
        trip.start_at,
        trip.end_at,
        js_round(trip.km * 10.0) as i64,
        trip.cover_path,
        trip.library_ids.join(",")
    )
}

fn overlap_ratio(a_start: i64, a_end: i64, b_start: i64, b_end: i64) -> f64 {
    let overlap = a_end.min(b_end) - a_start.max(b_start);
    if overlap <= 0 {
        return 0.0;
    }
    let min = ((a_end - a_start).min(b_end - b_start)).max(1) as f64;
    overlap as f64 / min
}

fn ymd_of(sec: i64, offset: i64) -> String {
    ymd_compact(sec, offset)
}

fn natural_key_of(trip: &BuiltTrip, offset: i64) -> String {
    let cell = match trip.stops.first() {
        Some(first) => {
            let c = geohash_encode(first.latitude, first.longitude, 5);
            if c.is_empty() { "nogeo".to_string() } else { c }
        }
        None => "nogeo".to_string(),
    };
    format!(
        "{}_{}_{}",
        ymd_of(trip.start_at, offset),
        cell,
        ymd_of(trip.end_at, offset)
    )
}

// ---------------------------------------------------------------------------
// persist / ensureBuilt / buildLive
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct ExistingRow {
    id: String,
    natural_key: String,
    start_at: i64,
    end_at: i64,
    fingerprint: String,
    title_override: String,
    hidden: i64,
    library_ids_json: String,
}

#[derive(Clone)]
struct PlanItem {
    trip_idx: usize,
    id: String,
    natural_key: String,
    base_key: String,
    match_idx: Option<usize>,
}

#[allow(clippy::too_many_arguments)]
async fn persist(
    state: &KernelState,
    uid: &str,
    library_id: &str,
    trips: &[BuiltTrip],
    stamp: &str,
    offset: i64,
) -> Result<(), colanas_db::DbError> {
    let owner = uid.to_string();
    let owner_c = owner.clone();
    let existing: Vec<ExistingRow> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select id, natural_key, start_at, end_at, fingerprint, title_override, hidden, library_ids_json
                   from photo_journey_trips where owner_id = {}",
                q(&owner_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok(ExistingRow {
                    id: r.get::<_, String>(0).unwrap_or_default(),
                    natural_key: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    start_at: r.get::<_, i64>(2).unwrap_or(0),
                    end_at: r.get::<_, i64>(3).unwrap_or(0),
                    fingerprint: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                    title_override: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                    hidden: r.get::<_, i64>(6).unwrap_or(0),
                    library_ids_json: r.get::<_, Option<String>>(7)?.unwrap_or_default(),
                })
            })?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })
        .await?;
    let owner_c = owner.clone();
    let foreign_ids: HashSet<String> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select id from photo_journey_trips where owner_id <> {}",
                q(&owner_c)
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
    let owner_c = owner.clone();
    let visible_libs: HashSet<String> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select id from photo_library_scope where owner_id = {}",
                q(&owner_c)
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
    let owner_c = owner.clone();
    let place_names: HashMap<String, String> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select geohash5, name from photo_journey_place_names where owner_id = {}",
                q(&owner_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0).unwrap_or_default(),
                    r.get::<_, String>(1).unwrap_or_default(),
                ))
            })?;
            let mut out = HashMap::new();
            for r in mapped {
                let (k, v) = r?;
                out.insert(k, v);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();

    let mut used: HashSet<String> = HashSet::new();
    let mut taken: HashSet<String> = existing.iter().map(|r| r.natural_key.clone()).collect();
    let mut key_count: HashMap<String, i64> = HashMap::new();
    let mut plan: Vec<PlanItem> = Vec::new();
    for (ti, trip) in trips.iter().enumerate() {
        let base_key = natural_key_of(trip, offset);
        let mut match_idx: Option<usize> = existing
            .iter()
            .enumerate()
            .find(|(_, r)| !used.contains(&r.id) && r.id == trip.id)
            .map(|(i, _)| i);
        if match_idx.is_none() && !trip.pinned {
            match_idx = existing
                .iter()
                .enumerate()
                .find(|(_, r)| !used.contains(&r.id) && r.natural_key == base_key)
                .map(|(i, _)| i);
        }
        if match_idx.is_none() && !trip.pinned {
            let mut best: Option<usize> = None;
            let mut best_ratio = 0.0f64;
            for (i, r) in existing.iter().enumerate() {
                if used.contains(&r.id) {
                    continue;
                }
                let ratio = overlap_ratio(r.start_at, r.end_at, trip.start_at, trip.end_at);
                if ratio > best_ratio {
                    best_ratio = ratio;
                    best = Some(i);
                }
            }
            if best_ratio >= 0.6 {
                match_idx = best;
            }
        }
        let nth = key_count.get(&base_key).copied().unwrap_or(0) + 1;
        key_count.insert(base_key.clone(), nth);
        let natural_key = if nth == 1 {
            base_key.clone()
        } else {
            format!("{base_key}~{nth}")
        };
        let mut id = match match_idx {
            Some(i) => existing[i].id.clone(),
            None => {
                if !trip.id.is_empty() {
                    trip.id.clone()
                } else {
                    base_key.clone()
                }
            }
        };
        if match_idx.is_none()
            && (foreign_ids.contains(&id) || taken.contains(&id) || used.contains(&id))
        {
            let tag: String = owner
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(6)
                .collect();
            let tag = if tag.is_empty() { "u".to_string() } else { tag };
            let mut n = 2;
            let mut candidate = format!("{id}_{tag}");
            while foreign_ids.contains(&candidate)
                || taken.contains(&candidate)
                || used.contains(&candidate)
            {
                candidate = format!("{id}_{tag}{n}");
                n += 1;
            }
            id = candidate;
        }
        used.insert(id.clone());
        taken.insert(natural_key.clone());
        plan.push(PlanItem {
            trip_idx: ti,
            id,
            natural_key,
            base_key,
            match_idx,
        });
    }
    let planned_ids: HashSet<String> = plan.iter().map(|p| p.id.clone()).collect();

    let owner_w = owner.clone();
    let lib_w = library_id.to_string();
    let stamp_w = stamp.to_string();
    let trips_w: Vec<BuiltTrip> = trips.to_vec();
    let existing_w = existing.clone();
    let place_w = place_names;
    let visible_w = visible_libs;
    let plan_w = plan.clone();
    let planned_w = planned_ids;
    state
        .db
        .write(move |tx| {
            // 阶段一：要原地改自然键的老行先把键挪开（唯一索引会挡住后面的 upsert）
            for p in &plan_w {
                if let Some(mi) = p.match_idx {
                    let old = &existing_w[mi];
                    if old.natural_key != p.natural_key {
                        tx.execute(
                            &format!(
                                "update photo_journey_trips set natural_key = {} where id = {}",
                                q(&format!("tmp#{}", old.id)),
                                q(&old.id)
                            ),
                            [],
                        )?;
                    }
                }
            }
            // 阶段二：落选的老行先挂 alias 再删
            let mut dropped = 0i64;
            for row in &existing_w {
                if planned_w.contains(&row.id) {
                    continue;
                }
                let direct = plan_w
                    .iter()
                    .position(|p| p.base_key == row.natural_key || p.natural_key == row.natural_key);
                let hit = match direct {
                    Some(idx) => Some(idx),
                    None => {
                        let mut best_i: Option<usize> = None;
                        let mut best_r = -1.0f64;
                        for (pi, p) in plan_w.iter().enumerate() {
                            let t = &trips_w[p.trip_idx];
                            let ratio = overlap_ratio(row.start_at, row.end_at, t.start_at, t.end_at);
                            if ratio > best_r {
                                best_r = ratio;
                                best_i = Some(pi);
                            }
                        }
                        best_i
                    }
                };
                if let Some(hi) = hit {
                    let hid = plan_w[hi].id.clone();
                    let ts = now_sec();
                    for alias in [row.id.clone(), row.natural_key.clone()] {
                        tx.execute(
                            "insert into photo_journey_trip_alias (owner_id, alias_id, trip_id, created_at)
                             values (?1, ?2, ?3, ?4)
                             on conflict(owner_id, alias_id) do update set trip_id = excluded.trip_id",
                            rusqlite::params![owner_w, alias, hid, ts],
                        )?;
                    }
                }
                tx.execute(
                    &format!(
                        "delete from photo_journey_stops where trip_id = {} and owner_id = {}",
                        q(&row.id),
                        q(&owner_w)
                    ),
                    [],
                )?;
                tx.execute(
                    &format!(
                        "delete from photo_journey_frames where trip_id = {} and owner_id = {}",
                        q(&row.id),
                        q(&owner_w)
                    ),
                    [],
                )?;
                tx.execute(
                    &format!(
                        "delete from photo_journey_trips where id = {} and owner_id = {}",
                        q(&row.id),
                        q(&owner_w)
                    ),
                    [],
                )?;
                let old_libs: Vec<String> =
                    serde_json::from_str::<Vec<String>>(&row.library_ids_json).unwrap_or_default();
                if old_libs.iter().any(|id| !visible_w.contains(id)) {
                    dropped += 1;
                }
            }
            // 阶段三：upsert 计划内行 + 重写 stops / frames
            for p in &plan_w {
                let trip = &trips_w[p.trip_idx];
                let fp = fingerprint_of(trip);
                let old = p.match_idx.map(|mi| &existing_w[mi]);
                let changed = match old {
                    None => true,
                    Some(o) => o.fingerprint != fp || o.natural_key != p.natural_key,
                };
                if let Some(o) = old {
                    if o.natural_key != p.natural_key {
                        tx.execute(
                            "insert into photo_journey_trip_alias (owner_id, alias_id, trip_id, created_at)
                             values (?1, ?2, ?3, ?4)
                             on conflict(owner_id, alias_id) do update set trip_id = excluded.trip_id",
                            rusqlite::params![owner_w, o.natural_key, p.id, now_sec()],
                        )?;
                    }
                }
                if !changed {
                    continue;
                }
                let now = now_sec();
                let lib0 = trip.library_ids.first().cloned().unwrap_or_default();
                let libs_json = serde_json::to_string(&trip.library_ids).unwrap_or_else(|_| "[]".into());
                let origin_json = serde_json::to_string(&trip.origin).unwrap_or_else(|_| "{}".into());
                let dest_json =
                    serde_json::to_string(&trip.destination).unwrap_or_else(|_| "{}".into());
                let chain_json =
                    serde_json::to_string(&trip.place_chain).unwrap_or_else(|_| "[]".into());
                let hidden_v = old.map(|o| o.hidden).unwrap_or(0);
                tx.execute(
                    "insert into photo_journey_trips (
                        id, natural_key, owner_id, library_id, library_ids_json,
                        start_at, end_at, days, nights, km,
                        photo_count, stop_count, mode, origin_json, destination_json, place_chain_json,
                        cover_path, inferred_count, cross_city, one_day, title_auto, title_override,
                        hidden, fingerprint, version, created_at, updated_at
                      ) values (
                        ?1, ?2, ?3, ?4, ?5,
                        ?6, ?7, ?8, ?9, ?10,
                        ?11, ?12, ?13, ?14, ?15, ?16,
                        ?17, ?18, ?19, ?20, ?21, '',
                        ?22, ?23, 1, ?24, ?24
                      )
                      on conflict(id) do update set
                        natural_key = excluded.natural_key,
                        library_id = excluded.library_id,
                        library_ids_json = excluded.library_ids_json,
                        start_at = excluded.start_at,
                        end_at = excluded.end_at,
                        days = excluded.days,
                        nights = excluded.nights,
                        km = excluded.km,
                        photo_count = excluded.photo_count,
                        stop_count = excluded.stop_count,
                        mode = excluded.mode,
                        origin_json = excluded.origin_json,
                        destination_json = excluded.destination_json,
                        place_chain_json = excluded.place_chain_json,
                        cover_path = excluded.cover_path,
                        inferred_count = excluded.inferred_count,
                        cross_city = excluded.cross_city,
                        one_day = excluded.one_day,
                        title_auto = excluded.title_auto,
                        fingerprint = excluded.fingerprint,
                        updated_at = excluded.updated_at",
                    rusqlite::params![
                        p.id,
                        p.natural_key,
                        owner_w,
                        lib0,
                        libs_json,
                        trip.start_at,
                        trip.end_at,
                        trip.days,
                        trip.nights,
                        trip.km,
                        trip.photo_count,
                        trip.stop_count,
                        trip.mode,
                        origin_json,
                        dest_json,
                        chain_json,
                        trip.cover_path,
                        trip.inferred_count,
                        if trip.cross_city { 1 } else { 0 },
                        if trip.one_day { 1 } else { 0 },
                        trip.title,
                        hidden_v,
                        fp,
                        now,
                    ],
                )?;
                tx.execute(
                    &format!(
                        "delete from photo_journey_stops where trip_id = {} and owner_id = {}",
                        q(&p.id),
                        q(&owner_w)
                    ),
                    [],
                )?;
                tx.execute(
                    &format!(
                        "delete from photo_journey_frames where trip_id = {} and owner_id = {}",
                        q(&p.id),
                        q(&owner_w)
                    ),
                    [],
                )?;
                for stop in &trip.stops {
                    let cell = geohash_encode(stop.latitude, stop.longitude, 5);
                    let override_name = place_w.get(&cell).cloned().unwrap_or_default();
                    let name = if !override_name.is_empty() {
                        override_name.clone()
                    } else {
                        stop.name.clone()
                    };
                    tx.execute(
                        "insert into photo_journey_stops (
                           trip_id, id, owner_id, seq, name, name_override, place, latitude, longitude,
                           arrive_at, leave_at, dwell_min, photo_count, kind, inferred, cover_path
                         ) values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
                         on conflict(trip_id, id) do update set
                           seq = excluded.seq, name = excluded.name, name_override = excluded.name_override,
                           place = excluded.place, latitude = excluded.latitude, longitude = excluded.longitude,
                           arrive_at = excluded.arrive_at, leave_at = excluded.leave_at,
                           dwell_min = excluded.dwell_min, photo_count = excluded.photo_count,
                           kind = excluded.kind, inferred = excluded.inferred, cover_path = excluded.cover_path",
                        rusqlite::params![
                            p.id,
                            stop.id,
                            owner_w,
                            stop.seq,
                            name,
                            override_name,
                            stop.place,
                            r6(stop.latitude),
                            r6(stop.longitude),
                            stop.arrive_at,
                            stop.leave_at,
                            stop.dwell_min,
                            stop.photo_count,
                            stop.kind,
                            if stop.inferred { 1 } else { 0 },
                            stop.cover_path,
                        ],
                    )?;
                }
                for frame in &trip.frames {
                    tx.execute(
                        "insert into photo_journey_frames (
                           trip_id, id, owner_id, at, path, latitude, longitude, stop_id, leg_seq,
                           place_name, inferred, media_kind, width, height
                         ) values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
                         on conflict(trip_id, id) do update set
                           at = excluded.at, path = excluded.path, latitude = excluded.latitude,
                           longitude = excluded.longitude, stop_id = excluded.stop_id,
                           leg_seq = excluded.leg_seq, place_name = excluded.place_name,
                           inferred = excluded.inferred, media_kind = excluded.media_kind,
                           width = excluded.width, height = excluded.height",
                        rusqlite::params![
                            p.id,
                            frame.id,
                            owner_w,
                            frame.at,
                            frame.path,
                            frame.latitude,
                            frame.longitude,
                            frame.stop_id,
                            frame.leg_seq,
                            frame.place_name,
                            if frame.inferred { 1 } else { 0 },
                            frame.media_kind,
                            frame.width,
                            frame.height,
                        ],
                    )?;
                }
            }
            tx.execute(
                "insert into photo_journey_state (owner_id, library_id, stamp, trip_count, built_at, version, last_error, dropped_trips)
                 values (?1, ?2, ?3, ?4, ?5, 1, '', ?6)
                 on conflict(owner_id, library_id) do update set
                   stamp = excluded.stamp, trip_count = excluded.trip_count,
                   built_at = excluded.built_at, version = photo_journey_state.version + 1,
                   last_error = '', dropped_trips = excluded.dropped_trips",
                rusqlite::params![
                    owner_w,
                    lib_w,
                    stamp_w,
                    trips_w.len() as i64,
                    now_sec(),
                    dropped,
                ],
            )?;
            Ok(())
        })
        .await?;
    Ok(())
}

static JOURNEY_LOCKS: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub async fn ensure_built(state: &KernelState, uid: &str, library_id: &str) -> bool {
    let key = format!("{uid}|{library_id}");
    let lock = {
        let mut m = JOURNEY_LOCKS.lock().unwrap_or_else(|e| e.into_inner());
        m.entry(key)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    };
    let _guard = lock.lock().await;
    let offset = local_utc_offset(state).await;
    let home = get_home(state, uid).await;
    let home_city = home.as_ref().and_then(|(p, c, b)| {
        if *b && !c.is_empty() {
            Some(HomeCityHint {
                province: p.clone(),
                city: c.clone(),
            })
        } else {
            None
        }
    });
    let lib_opt = if library_id.is_empty() {
        None
    } else {
        Some(library_id)
    };
    let stamp = format!(
        "{}|v{}|h:{}",
        load_stamp(state, uid, lib_opt).await,
        STATE_VERSION,
        match &home_city {
            Some(h) => format!("{}/{}", h.province, h.city),
            None => String::new(),
        }
    );
    let uid_c = uid.to_string();
    let lib_c = library_id.to_string();
    let state_row: Option<(String, i64)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select stamp, version from photo_journey_state where owner_id = {} and library_id = {}",
                q(&uid_c),
                q(&lib_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mut rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, i64>(1).unwrap_or(0),
                ))
            })?;
            match rows.next() {
                Some(v) => Ok(Some(v?)),
                None => Ok(None),
            }
        })
        .await
        .unwrap_or(None);
    let legacy = state_row
        .as_ref()
        .is_some_and(|(s, v)| *v > 0 && !s.contains(&format!("|v{STATE_VERSION}|")));
    if legacy {
        clear_journey_derived(state, uid).await;
    } else if let Some((s, v)) = &state_row {
        if *v > 0 && *s == stamp {
            return false;
        }
    }
    let run = async {
        let photos = load_photos(state, uid, None, None, lib_opt).await;
        let mut gps: Vec<RawPhoto> = Vec::new();
        let mut no_gps: Vec<RawPhoto> = Vec::new();
        for p in &photos {
            if p.lat.is_some() && p.lng.is_some() {
                gps.push(p.clone());
            } else {
                no_gps.push(p.clone());
            }
        }
        let mut trips = build_trips(&gps, &no_gps, 1, home_city.as_ref(), offset);
        let ops = list_ops(state, uid).await;
        if !ops.is_empty() {
            trips = apply_ops(trips, &ops, &photos, offset);
        }
        persist(state, uid, library_id, &trips, &stamp, offset).await
    };
    match run.await {
        Ok(()) => true,
        Err(e) => {
            let msg = e.to_string();
            let msg: String = msg.chars().take(500).collect();
            let uid_c = uid.to_string();
            let lib_c = library_id.to_string();
            let _ = state
                .db
                .write(move |tx| {
                    tx.execute(
                        "insert into photo_journey_state (owner_id, library_id, stamp, trip_count, built_at, version, last_error)
                         values (?1, ?2, '', 0, ?3, 0, ?4)
                         on conflict(owner_id, library_id) do update set last_error = excluded.last_error",
                        rusqlite::params![uid_c, lib_c, now_sec(), msg],
                    )?;
                    Ok(())
                })
                .await;
            false
        }
    }
}

async fn table_ready(state: &KernelState, uid: &str) -> bool {
    if ensure_built(state, uid, "").await {
        return true;
    }
    let st = state_of(state, uid).await;
    st.built && st.last_error.is_empty()
}

async fn build_live(
    state: &KernelState,
    uid: &str,
    library_id: Option<&str>,
    offset: i64,
) -> Vec<BuiltTrip> {
    let photos = load_photos(state, uid, None, None, library_id).await;
    let mut gps: Vec<RawPhoto> = Vec::new();
    let mut no_gps: Vec<RawPhoto> = Vec::new();
    for p in &photos {
        if p.lat.is_some() && p.lng.is_some() {
            gps.push(p.clone());
        } else {
            no_gps.push(p.clone());
        }
    }
    let home = get_home(state, uid).await;
    let home_city = home.as_ref().and_then(|(p, c, b)| {
        if *b && !c.is_empty() {
            Some(HomeCityHint {
                province: p.clone(),
                city: c.clone(),
            })
        } else {
            None
        }
    });
    let trips = build_trips(&gps, &no_gps, 1, home_city.as_ref(), offset);
    let ops = list_ops(state, uid).await;
    if ops.is_empty() {
        trips
    } else {
        apply_ops(trips, &ops, &photos, offset)
    }
}

// ---------------------------------------------------------------------------
// 游标 / 家屏蔽辅助
// ---------------------------------------------------------------------------

fn encode_cursor(offset: i64) -> String {
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    URL_SAFE_NO_PAD.encode(format!("o{offset}").as_bytes())
}

fn decode_cursor(cursor: &str) -> Option<i64> {
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    if cursor.is_empty() {
        return Some(0);
    }
    let bytes = URL_SAFE_NO_PAD.decode(cursor.as_bytes()).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let rest = text.strip_prefix('o')?;
    let n: f64 = if rest.trim().is_empty() {
        0.0
    } else {
        rest.trim().parse().ok()?
    };
    if n.is_finite() && n >= 0.0 {
        Some(n.trunc() as i64)
    } else {
        None
    }
}

fn encode_frame_cursor(at: i64, id: &str) -> String {
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    URL_SAFE_NO_PAD.encode(format!("{at}|{id}").as_bytes())
}

fn decode_frame_cursor(cursor: &str) -> Option<(i64, String)> {
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    if cursor.is_empty() {
        return Some((0, String::new()));
    }
    let bytes = URL_SAFE_NO_PAD.decode(cursor.as_bytes()).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let mut parts = text.split('|');
    let at = parts.next().unwrap_or("");
    let id = parts.next().unwrap_or("");
    let n: f64 = at.parse().ok()?;
    if !n.is_finite() || id.is_empty() {
        return None;
    }
    Some((n.trunc() as i64, id.to_string()))
}

fn locate_point(lat: f64, lng: f64) -> Option<(String, String)> {
    if !lat.is_finite() || !lng.is_finite() {
        return None;
    }
    let (province, city, _) = locate_in_china(lat, lng)?;
    let city = if city.is_empty() {
        province.clone()
    } else {
        city
    };
    Some((province, city))
}

fn is_home_point(lat: f64, lng: f64, home: &(String, String, bool)) -> bool {
    let (hp, hc, _) = home;
    if hc.is_empty() {
        return false;
    }
    let Some((province, city)) = locate_point(lat, lng) else {
        return false;
    };
    if city != *hc {
        return false;
    }
    if !hp.is_empty() && !province.is_empty() && province != *hp {
        return false;
    }
    true
}

fn is_home_trip(
    sum: &Value,
    home: &(String, String, bool),
    stops: Option<&Vec<(f64, f64)>>,
) -> bool {
    let (hp, hc, _) = home;
    if hc.is_empty() {
        return false;
    }
    if let Some(list) = stops {
        if !list.is_empty() {
            let mut checked = 0;
            for (lat, lng) in list {
                if !lat.is_finite() || !lng.is_finite() {
                    continue;
                }
                checked += 1;
                if !is_home_point(*lat, *lng, home) {
                    return false;
                }
            }
            if checked > 0 {
                return true;
            }
        }
    }
    let o = sum.get("origin").cloned().unwrap_or_else(|| json!({}));
    let d = sum.get("destination").cloned().unwrap_or_else(|| json!({}));
    let oc = o.get("city").and_then(|v| v.as_str()).unwrap_or("");
    let dc = d.get("city").and_then(|v| v.as_str()).unwrap_or("");
    if oc != hc || dc != hc {
        return false;
    }
    if !hp.is_empty() {
        let op = o.get("province").and_then(|v| v.as_str()).unwrap_or("");
        let dp = d.get("province").and_then(|v| v.as_str()).unwrap_or("");
        if !op.is_empty() && !dp.is_empty() {
            return op == hp && dp == hp;
        }
    }
    true
}

fn frame_is_home(
    lat: Option<f64>,
    lng: Option<f64>,
    stop_id: &str,
    stop_points: &HashMap<String, (f64, f64)>,
    home: &(String, String, bool),
) -> bool {
    if let (Some(la), Some(ln)) = (lat, lng) {
        return is_home_point(la, ln, home);
    }
    if !stop_id.is_empty() {
        if let Some((la, ln)) = stop_points.get(stop_id) {
            if la.is_finite() && ln.is_finite() {
                return is_home_point(*la, *ln, home);
            }
        }
    }
    false
}

fn pick_by_range<'a>(rows: &'a [TripRow], start: i64, end: i64) -> Option<&'a TripRow> {
    let span = (end - start).max(1) as f64;
    let mut best: Option<&TripRow> = None;
    let mut best_score = 0.0f64;
    let mut best_span = -1i64;
    for row in rows {
        let overlap = row.end_at.min(end) - row.start_at.max(start);
        if overlap <= 0 {
            continue;
        }
        let score = overlap as f64 / span;
        let row_span = row.end_at - row.start_at;
        if score > best_score + 1e-9 || ((score - best_score).abs() <= 1e-9 && row_span > best_span)
        {
            best = Some(row);
            best_score = score;
            best_span = row_span;
        }
    }
    best
}

// ---------------------------------------------------------------------------
// 路由：GET /api/v1/photo/journey/trips
// ---------------------------------------------------------------------------

pub async fn journey_trips(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let from: Option<i64> = match query.get("from") {
        None => None,
        Some(v) => {
            let n = js_num(Some(v)).unwrap_or(f64::NAN);
            if !n.is_finite() {
                return err(&req, ApiError::bad_request("invalid from/to"));
            }
            Some(n.trunc() as i64)
        }
    };
    let to: Option<i64> = match query.get("to") {
        None => None,
        Some(v) => {
            let n = js_num(Some(v)).unwrap_or(f64::NAN);
            if !n.is_finite() {
                return err(&req, ApiError::bad_request("invalid from/to"));
            }
            Some(n.trunc() as i64)
        }
    };
    if let (Some(f), Some(t)) = (from, to) {
        if f > t {
            return err(&req, ApiError::bad_request("from > to"));
        }
    }
    let min_stops = {
        let n = js_num(query.get("minStops"))
            .filter(|n| n.is_finite() && *n != 0.0)
            .unwrap_or(2.0);
        n.max(1.0).min(50.0).trunc() as i64
    };
    let cross_city_only = qbool(&query, "crossCity");
    let include_hidden = qbool(&query, "includeHidden");
    let sort = {
        let s = qs(&query, "sort");
        if s.is_empty() { "time".to_string() } else { s }
    };
    let limit = {
        let n = js_num(query.get("limit"))
            .filter(|n| n.is_finite() && *n != 0.0)
            .unwrap_or(20.0);
        n.max(1.0).min(100.0).trunc() as i64
    };
    let library_id = match query.get("libraryId") {
        Some(Value::String(s)) => s.trim().to_string(),
        _ => String::new(),
    };
    let cursor_raw = match query.get("cursor") {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let Some(offset_rows) = decode_cursor(&cursor_raw) else {
        return err(&req, ApiError::bad_request("invalid cursor"));
    };
    let uid = crate::video::uid_of(&req);
    if !library_id.is_empty() && !is_library_visible(&state, &uid, &library_id).await {
        return json_ok(json!({
            "items": [],
            "total": 0,
            "folded": 0,
            "hiddenByHome": 0,
            "generatedAt": now_sec(),
        }));
    }
    let offset_tz = local_utc_offset(&state).await;
    let home = get_home(&state, &uid).await;
    let active_home = home.filter(|(_, c, b)| *b && !c.is_empty());
    let ready = table_ready(&state, &uid).await;

    let mut items: Vec<Value>;
    let folded_count: i64;
    let mut all_stops: HashMap<String, Vec<(f64, f64)>> = HashMap::new();
    if ready {
        if let Some(h) = &active_home {
            all_stops = all_stops_of_owner(&state, &uid).await;
            let _ = h;
        }
        let rows = list_trip_rows(
            &state,
            &uid,
            from,
            to,
            include_hidden,
            if library_id.is_empty() {
                None
            } else {
                Some(library_id.as_str())
            },
        )
        .await;
        let all: Vec<(TripRow, Value)> = rows
            .into_iter()
            .map(|row| {
                let sum = summary_of_row(&row, min_stops);
                (row, sum)
            })
            .collect();
        folded_count = all
            .iter()
            .filter(|(_, s)| s.get("folded").and_then(|v| v.as_bool()).unwrap_or(false))
            .count() as i64;
        let mut picked: Vec<(TripRow, Value)> = all
            .into_iter()
            .filter(|(_, s)| !s.get("folded").and_then(|v| v.as_bool()).unwrap_or(false))
            .collect();
        if cross_city_only {
            picked.retain(|(_, s)| {
                s.get("crossCity")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
            });
        }
        match sort.as_str() {
            "km" => picked.sort_by(|a, b| {
                let ka = a.1.get("km").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let kb = b.1.get("km").and_then(|v| v.as_f64()).unwrap_or(0.0);
                kb.partial_cmp(&ka).unwrap_or(std::cmp::Ordering::Equal)
            }),
            "photos" => picked.sort_by(|a, b| {
                let pa = a.1.get("photoCount").and_then(|v| v.as_i64()).unwrap_or(0);
                let pb = b.1.get("photoCount").and_then(|v| v.as_i64()).unwrap_or(0);
                pb.cmp(&pa)
            }),
            _ => picked.sort_by(|a, b| {
                let sa = a.1.get("startAt").and_then(|v| v.as_i64()).unwrap_or(0);
                let sb = b.1.get("startAt").and_then(|v| v.as_i64()).unwrap_or(0);
                sb.cmp(&sa)
            }),
        }
        items = picked.into_iter().map(|(_, s)| s).collect();
    } else {
        let trips = build_live(
            &state,
            &uid,
            if library_id.is_empty() {
                None
            } else {
                Some(library_id.as_str())
            },
            offset_tz,
        )
        .await;
        if active_home.is_some() {
            for t in &trips {
                all_stops.insert(
                    t.id.clone(),
                    t.stops.iter().map(|s| (s.latitude, s.longitude)).collect(),
                );
            }
        }
        folded_count = trips.iter().filter(|t| t.stop_count < min_stops).count() as i64;
        let mut picked: Vec<&BuiltTrip> =
            trips.iter().filter(|t| t.stop_count >= min_stops).collect();
        if !library_id.is_empty() {
            picked.retain(|t| t.library_ids.iter().any(|l| l == &library_id));
        }
        if cross_city_only {
            picked.retain(|t| t.cross_city);
        }
        match sort.as_str() {
            "km" => {
                picked.sort_by(|a, b| b.km.partial_cmp(&a.km).unwrap_or(std::cmp::Ordering::Equal))
            }
            "photos" => picked.sort_by(|a, b| b.photo_count.cmp(&a.photo_count)),
            _ => picked.sort_by(|a, b| b.start_at.cmp(&a.start_at)),
        }
        items = picked
            .into_iter()
            .map(|t| summary_of_built(t, min_stops))
            .collect();
    }
    let mut hidden_by_home = 0i64;
    if let Some(h) = &active_home {
        let mut kept: Vec<Value> = Vec::new();
        for it in items {
            let id = it
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if is_home_trip(&it, h, all_stops.get(&id)) {
                hidden_by_home += 1;
            } else {
                kept.push(it);
            }
        }
        items = kept;
    }
    let total = items.len() as i64;
    let start = (offset_rows as usize).min(items.len());
    let end = ((offset_rows + limit) as usize).min(items.len());
    let page: Vec<Value> = items[start..end].to_vec();
    let mut out = Map::new();
    out.insert("items".into(), json!(page));
    out.insert("total".into(), json!(total));
    out.insert("folded".into(), json!(folded_count));
    out.insert("hiddenByHome".into(), json!(hidden_by_home));
    if (offset_rows + page.len() as i64) < total {
        out.insert(
            "nextCursor".into(),
            json!(encode_cursor(offset_rows + page.len() as i64)),
        );
    }
    out.insert("generatedAt".into(), json!(now_sec()));
    json_ok(Value::Object(out))
}

// ---------------------------------------------------------------------------
// GET /api/v1/photo/journey/trips/{id}
// ---------------------------------------------------------------------------

pub async fn journey_trip(
    State(state): State<Arc<KernelState>>,
    AxumPath(id): AxumPath<String>,
    req: Request,
) -> Response {
    let uid = crate::video::uid_of(&req);
    let offset_tz = local_utc_offset(&state).await;
    let home = get_home(&state, &uid).await;
    let active_home = home.filter(|(_, c, b)| *b && !c.is_empty());
    let ready = table_ready(&state, &uid).await;
    if ready {
        let Some(row) = get_trip_row(&state, &uid, &id).await else {
            return err(
                &req,
                custom_code(ApiError::not_found("trip not found"), "trip-not-found"),
            );
        };
        let raw_stops = stops_of(&state, &row.id).await;
        let mut frames = frames_of(&state, &row.id).await;
        let mut stop_rows = raw_stops.clone();
        if let Some(h) = &active_home {
            let stop_points: HashMap<String, (f64, f64)> = raw_stops
                .iter()
                .map(|s| (s.id.clone(), (s.latitude, s.longitude)))
                .collect();
            stop_rows = raw_stops
                .into_iter()
                .filter(|s| !is_home_point(s.latitude, s.longitude, h))
                .collect();
            frames = frames
                .into_iter()
                .filter(|f| !frame_is_home(f.latitude, f.longitude, &f.stop_id, &stop_points, h))
                .collect();
        }
        let legs = legs_of_stops(&stop_rows);
        let stops_json: Vec<Value> = stop_rows.iter().map(stop_to_json).collect();
        return json_ok(json!({
            "trip": summary_of_row(&row, 1),
            "stops": stops_json,
            "legs": legs,
            "frameCount": frames.len() as i64,
        }));
    }
    let trips = build_live(&state, &uid, None, offset_tz).await;
    let Some(hit) = trips.iter().find(|t| t.id == id) else {
        return err(
            &req,
            custom_code(ApiError::not_found("trip not found"), "trip-not-found"),
        );
    };
    let mut stops_out = stops_of_built(hit);
    let mut legs_out = legs_of_built(hit);
    let mut frames_out: Vec<Value> = hit.frames.iter().map(frame_to_json).collect();
    if let Some(h) = &active_home {
        let stop_points: HashMap<String, (f64, f64)> = hit
            .stops
            .iter()
            .map(|s| (s.id.clone(), (s.latitude, s.longitude)))
            .collect();
        let kept_stops: Vec<&TripStop> = hit
            .stops
            .iter()
            .filter(|s| !is_home_point(s.latitude, s.longitude, h))
            .collect();
        stops_out = kept_stops
            .iter()
            .map(|s| {
                json!({
                    "id": s.id,
                    "seq": s.seq,
                    "name": s.name,
                    "place": s.place,
                    "latitude": jn(s.latitude),
                    "longitude": jn(s.longitude),
                    "arriveAt": s.arrive_at,
                    "leaveAt": s.leave_at,
                    "dwellMin": s.dwell_min,
                    "photoCount": s.photo_count,
                    "kind": s.kind,
                    "inferred": s.inferred,
                    "coverPath": s.cover_path,
                })
            })
            .collect();
        frames_out = frames_out
            .into_iter()
            .filter(|f| {
                let lat = f.get("latitude").and_then(|v| v.as_f64());
                let lng = f.get("longitude").and_then(|v| v.as_f64());
                let stop_id = f.get("stopId").and_then(|v| v.as_str()).unwrap_or("");
                !frame_is_home(lat, lng, stop_id, &stop_points, h)
            })
            .collect();
        let kept_ids: HashSet<&str> = kept_stops.iter().map(|s| s.id.as_str()).collect();
        legs_out = hit
            .legs
            .iter()
            .filter(|l| {
                kept_ids.contains(l.from_stop_id.as_str())
                    && kept_ids.contains(l.to_stop_id.as_str())
            })
            .map(|l| {
                let path: Vec<Value> = l
                    .path
                    .iter()
                    .map(|(la, ln)| json!({"latitude": jn(*la), "longitude": jn(*ln)}))
                    .collect();
                json!({
                    "seq": l.seq,
                    "fromStopId": l.from_stop_id,
                    "toStopId": l.to_stop_id,
                    "departAt": l.depart_at,
                    "arriveAt": l.arrive_at,
                    "km": jn(l.km),
                    "mode": l.mode,
                    "path": path,
                    "photoCount": l.photo_count,
                })
            })
            .collect();
    }
    json_ok(json!({
        "trip": summary_of_built(hit, 1),
        "stops": stops_out,
        "legs": legs_out,
        "frameCount": frames_out.len() as i64,
    }))
}

// ---------------------------------------------------------------------------
// GET /api/v1/photo/journey/trips/{id}/frames
// ---------------------------------------------------------------------------

pub async fn journey_frames(
    State(state): State<Arc<KernelState>>,
    AxumPath(id): AxumPath<String>,
    req: Request,
) -> Response {
    let query = parse_query(req.uri().query());
    let uid = crate::video::uid_of(&req);
    let cursor_raw = match query.get("cursor") {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let Some((cur_at, cur_id)) = decode_frame_cursor(&cursor_raw) else {
        return err(&req, ApiError::bad_request("invalid cursor"));
    };
    let stop_id = match query.get("stopId") {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let limit = {
        let n = js_num(query.get("limit"))
            .filter(|n| n.is_finite() && *n != 0.0)
            .unwrap_or(60.0);
        n.max(1.0).min(200.0).trunc() as i64
    };
    let offset_tz = local_utc_offset(&state).await;
    let home = get_home(&state, &uid).await;
    let active_home = home.filter(|(_, c, b)| *b && !c.is_empty());
    let ready = table_ready(&state, &uid).await;
    let mut frames: Vec<Value>;
    if ready {
        let Some(row) = get_trip_row(&state, &uid, &id).await else {
            return err(
                &req,
                custom_code(ApiError::not_found("trip not found"), "trip-not-found"),
            );
        };
        let mut rows = frames_of(&state, &row.id).await;
        if let Some(h) = &active_home {
            let stop_points: HashMap<String, (f64, f64)> = stops_of(&state, &row.id)
                .await
                .iter()
                .map(|s| (s.id.clone(), (s.latitude, s.longitude)))
                .collect();
            rows = rows
                .into_iter()
                .filter(|f| !frame_is_home(f.latitude, f.longitude, &f.stop_id, &stop_points, h))
                .collect();
        }
        frames = rows.iter().map(frame_row_to_json).collect();
    } else {
        let trips = build_live(&state, &uid, None, offset_tz).await;
        let Some(hit) = trips.iter().find(|t| t.id == id) else {
            return err(
                &req,
                custom_code(ApiError::not_found("trip not found"), "trip-not-found"),
            );
        };
        let mut list: Vec<Value> = hit.frames.iter().map(frame_to_json).collect();
        if let Some(h) = &active_home {
            let stop_points: HashMap<String, (f64, f64)> = hit
                .stops
                .iter()
                .map(|s| (s.id.clone(), (s.latitude, s.longitude)))
                .collect();
            list = list
                .into_iter()
                .filter(|f| {
                    let lat = f.get("latitude").and_then(|v| v.as_f64());
                    let lng = f.get("longitude").and_then(|v| v.as_f64());
                    let sid = f.get("stopId").and_then(|v| v.as_str()).unwrap_or("");
                    !frame_is_home(lat, lng, sid, &stop_points, h)
                })
                .collect();
        }
        frames = list;
    }
    if !stop_id.is_empty() {
        frames.retain(|f| f.get("stopId").and_then(|v| v.as_str()) == Some(stop_id.as_str()));
    }
    let start = if cur_at == 0 && cur_id.is_empty() {
        0usize
    } else {
        let pos = frames.iter().position(|f| {
            let at = f.get("at").and_then(|v| v.as_i64()).unwrap_or(0);
            let id = f.get("id").and_then(|v| v.as_str()).unwrap_or("");
            at > cur_at || (at == cur_at && id > cur_id.as_str())
        });
        pos.unwrap_or(frames.len())
    };
    let total = frames.len();
    let page_end = (start + limit as usize).min(total);
    let page: Vec<Value> = frames[start..page_end].to_vec();
    let last = page.last();
    let mut out = Map::new();
    out.insert("items".into(), json!(page));
    out.insert("total".into(), json!(total as i64));
    if page_end < total {
        if let Some(last) = last {
            let at = last.get("at").and_then(|v| v.as_i64()).unwrap_or(0);
            let lid = last.get("id").and_then(|v| v.as_str()).unwrap_or("");
            out.insert("nextCursor".into(), json!(encode_frame_cursor(at, lid)));
        }
    }
    json_ok(Value::Object(out))
}

// ---------------------------------------------------------------------------
// POST /api/v1/photo/journey/trips/{id}/rename
// ---------------------------------------------------------------------------

pub async fn journey_rename(
    State(state): State<Arc<KernelState>>,
    AxumPath(id): AxumPath<String>,
    req: Request,
) -> Response {
    let body = body_json(&req);
    let uid = crate::video::uid_of(&req);
    let title = js_string(body.get("title")).trim().to_string();
    if title.is_empty() {
        return err(&req, ApiError::bad_request("empty title"));
    }
    table_ready(&state, &uid).await;
    let ok = set_trip_title(&state, &uid, &id, &title).await;
    if !ok {
        return err(
            &req,
            custom_code(ApiError::not_found("trip not found"), "trip-not-found"),
        );
    }
    let Some(row) = get_trip_row(&state, &uid, &id).await else {
        return err(
            &req,
            custom_code(ApiError::not_found("trip not found"), "trip-not-found"),
        );
    };
    log_journey_op(
        &state,
        &uid,
        "journey_rename",
        &[row.id.clone()],
        &json!({"title": title}),
    )
    .await;
    json_ok(json!({"ok": true, "trip": summary_of_row(&row, 1)}))
}

// ---------------------------------------------------------------------------
// POST /api/v1/photo/journey/trips/{id}/hide
// ---------------------------------------------------------------------------

pub async fn journey_hide(
    State(state): State<Arc<KernelState>>,
    AxumPath(id): AxumPath<String>,
    req: Request,
) -> Response {
    let body = body_json(&req);
    let uid = crate::video::uid_of(&req);
    let hidden = body.get("hidden") == Some(&Value::Bool(true));
    table_ready(&state, &uid).await;
    let ok = set_trip_hidden(&state, &uid, &id, hidden).await;
    if !ok {
        return err(
            &req,
            custom_code(ApiError::not_found("trip not found"), "trip-not-found"),
        );
    }
    let Some(row) = get_trip_row(&state, &uid, &id).await else {
        return err(
            &req,
            custom_code(ApiError::not_found("trip not found"), "trip-not-found"),
        );
    };
    log_journey_op(
        &state,
        &uid,
        if hidden {
            "journey_hide"
        } else {
            "journey_unhide"
        },
        &[row.id.clone()],
        &json!({"hidden": hidden}),
    )
    .await;
    json_ok(json!({"ok": true, "trip": summary_of_row(&row, 1)}))
}

// ---------------------------------------------------------------------------
// POST /api/v1/photo/journey/trips/merge
// ---------------------------------------------------------------------------

pub async fn journey_merge(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let uid = crate::video::uid_of(&req);
    let ids: Vec<String> = body
        .get("tripIds")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .map(|v| js_string(Some(v)))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if ids.len() < 2 {
        return err(&req, ApiError::bad_request("need >= 2 trips"));
    }
    let force = body.get("force") == Some(&Value::Bool(true));
    let title_param: Option<String> = body
        .get("title")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    table_ready(&state, &uid).await;
    let mut rows: Vec<TripRow> = Vec::new();
    for id in &ids {
        let Some(row) = get_trip_row(&state, &uid, id).await else {
            return err(
                &req,
                custom_code(ApiError::not_found("trip not found"), "trip-not-found"),
            );
        };
        if !rows.iter().any(|r| r.id == row.id) {
            rows.push(row);
        }
    }
    if rows.len() < 2 {
        return err(&req, ApiError::bad_request("need >= 2 distinct trips"));
    }
    rows.sort_by(|a, b| a.start_at.cmp(&b.start_at));
    if !force {
        for i in 1..rows.len() {
            let prev = &rows[i - 1];
            let cur = &rows[i];
            let gap = cur.start_at - prev.end_at;
            if gap <= 36 * 3600 {
                continue;
            }
            let prev_stops = stops_of(&state, &prev.id).await;
            let cur_stops = stops_of(&state, &cur.id).await;
            let tail = prev_stops.last();
            let head = cur_stops.first();
            let same_cell = match (tail, head) {
                (Some(t), Some(h)) => {
                    geohash_encode(t.latitude, t.longitude, 5)
                        == geohash_encode(h.latitude, h.longitude, 5)
                }
                _ => false,
            };
            if !same_cell {
                return err(
                    &req,
                    custom_code(
                        ApiError::bad_request("trips too far apart (use force)"),
                        "merge-not-adjacent",
                    ),
                );
            }
        }
    }
    let ranges: Vec<(i64, i64)> = rows.iter().map(|r| (r.start_at, r.end_at)).collect();
    let members: Vec<Value> = rows
        .iter()
        .map(|r| {
            let libs: Vec<String> = serde_json::from_str::<Vec<String>>(&r.library_ids_json)
                .unwrap_or_default()
                .into_iter()
                .map(|x| x.to_string())
                .collect();
            json!({
                "start": r.start_at,
                "end": r.end_at,
                "photoCount": r.photo_count,
                "inferredCount": r.inferred_count,
                "libraryIds": libs,
            })
        })
        .collect();
    add_merge_op(
        &state,
        &uid,
        &ranges,
        title_param.as_deref(),
        &Value::Array(members),
    )
    .await;
    ensure_built(&state, &uid, "").await;
    let start = ranges.iter().map(|r| r.0).min().unwrap_or(0);
    let end = ranges.iter().map(|r| r.1).max().unwrap_or(0);
    let after = list_trip_rows(&state, &uid, None, None, true, None).await;
    let Some(merged) = pick_by_range(&after, start, end) else {
        return err(
            &req,
            custom_code(
                ApiError::bad_request("merge produced nothing"),
                "merge-failed",
            ),
        );
    };
    let merged_id = merged.id.clone();
    let merged_row = merged.clone();
    let title_trim = title_param.as_deref().unwrap_or("").trim().to_string();
    if !title_trim.is_empty() {
        set_trip_title(&state, &uid, &merged_id, &title_trim).await;
    }
    let final_row = get_trip_row(&state, &uid, &merged_id)
        .await
        .unwrap_or(merged_row);
    log_journey_op(
        &state,
        &uid,
        "journey_merge",
        &ids,
        &json!({"into": merged_id, "start": start, "end": end}),
    )
    .await;
    json_ok(json!({"ok": true, "trip": summary_of_row(&final_row, 1)}))
}

// ---------------------------------------------------------------------------
// POST /api/v1/photo/journey/trips/{id}/split
// ---------------------------------------------------------------------------

pub async fn journey_split(
    State(state): State<Arc<KernelState>>,
    AxumPath(id): AxumPath<String>,
    req: Request,
) -> Response {
    let body = body_json(&req);
    let uid = crate::video::uid_of(&req);
    let at_raw = js_num(body.get("at")).unwrap_or(f64::NAN);
    if !at_raw.is_finite() {
        return err(&req, ApiError::bad_request("invalid at"));
    }
    let at = at_raw.trunc() as i64;
    table_ready(&state, &uid).await;
    let Some(row) = get_trip_row(&state, &uid, &id).await else {
        return err(
            &req,
            custom_code(ApiError::not_found("trip not found"), "trip-not-found"),
        );
    };
    let start = row.start_at;
    let end = row.end_at;
    if at <= start + 600 || at >= end - 600 {
        return err(
            &req,
            custom_code(
                ApiError::bad_request("split point at edge"),
                "split-at-edge",
            ),
        );
    }
    let stop_rows = stops_of(&state, &row.id).await;
    let left_count = stop_rows.iter().filter(|s| s.arrive_at < at).count();
    if left_count == 0 || left_count == stop_rows.len() {
        return err(
            &req,
            custom_code(
                ApiError::bad_request("split point between stops"),
                "split-no-anchor",
            ),
        );
    }
    add_split_op(&state, &uid, (start, end), at, Some(&row.id)).await;
    ensure_built(&state, &uid, "").await;
    let left = get_trip_row(&state, &uid, &row.id).await;
    let right = get_trip_row(&state, &uid, &format!("{}_{}", row.id, to_base36(at))).await;
    let valid = match (&left, &right) {
        (Some(l), Some(r)) => l.id != r.id && l.start_at <= r.start_at,
        _ => false,
    };
    if !valid {
        return err(
            &req,
            custom_code(
                ApiError::bad_request("split produced nothing"),
                "split-failed",
            ),
        );
    }
    let left = left.unwrap();
    let right = right.unwrap();
    log_journey_op(
        &state,
        &uid,
        "journey_split",
        &[row.id.clone()],
        &json!({"at": at, "left": left.id, "right": right.id}),
    )
    .await;
    json_ok(json!({
        "ok": true,
        "trips": [summary_of_row(&left, 1), summary_of_row(&right, 1)],
    }))
}

// ---------------------------------------------------------------------------
// POST /api/v1/photo/journey/trips/{id}/stops/{stopId}/rename
// ---------------------------------------------------------------------------

pub async fn journey_stop_rename(
    State(state): State<Arc<KernelState>>,
    AxumPath((id, stop_id)): AxumPath<(String, String)>,
    req: Request,
) -> Response {
    let body = body_json(&req);
    let uid = crate::video::uid_of(&req);
    let name = js_string(body.get("name")).trim().to_string();
    if name.is_empty() {
        return err(&req, ApiError::bad_request("empty name"));
    }
    table_ready(&state, &uid).await;
    let Some(row) = rename_stop(&state, &uid, &id, &stop_id, &name).await else {
        return err(
            &req,
            custom_code(ApiError::not_found("stop not found"), "stop-not-found"),
        );
    };
    log_journey_op(
        &state,
        &uid,
        "journey_rename_stop",
        &[stop_id.clone()],
        &json!({"name": name, "tripId": id}),
    )
    .await;
    json_ok(json!({"ok": true, "stop": stop_to_json(&row)}))
}

// ---------------------------------------------------------------------------
// GET /api/v1/photo/journey/state
// ---------------------------------------------------------------------------

pub async fn journey_state(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = crate::video::uid_of(&req);
    let st = state_of(&state, &uid).await;
    json_ok(st.to_json())
}

// ---------------------------------------------------------------------------
// POST /api/v1/photo/journey/trips/{id}/dissolve
// ---------------------------------------------------------------------------

pub async fn journey_dissolve(
    State(state): State<Arc<KernelState>>,
    AxumPath(id): AxumPath<String>,
    req: Request,
) -> Response {
    let uid = crate::video::uid_of(&req);
    table_ready(&state, &uid).await;
    let Some(row) = get_trip_row(&state, &uid, &id).await else {
        return err(
            &req,
            custom_code(ApiError::not_found("trip not found"), "trip-not-found"),
        );
    };
    let row_start = row.start_at;
    let row_end = row.end_at;
    let ops = list_ops(&state, &uid).await;
    let mut undone: HashSet<String> = HashSet::new();
    for op in &ops {
        if op.kind != "unmerge" {
            continue;
        }
        if let Ok(p) = serde_json::from_str::<Value>(&op.payload_json) {
            if let Some(mid) = p.get("mergeOpId").and_then(|v| v.as_str()) {
                if !mid.is_empty() {
                    undone.insert(mid.to_string());
                }
            }
        }
    }
    let mut target: Option<(usize, OpRow, Vec<(i64, i64)>, Option<Value>, f64)> = None;
    for (i, op) in ops.iter().enumerate() {
        if op.kind != "merge" || undone.contains(&op.id) {
            continue;
        }
        let Ok(p) = serde_json::from_str::<Value>(&op.payload_json) else {
            continue;
        };
        let ranges: Vec<(i64, i64)> = p
            .get("ranges")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|r| {
                        let arr = r.as_array()?;
                        let s = js_num(arr.first())?;
                        let e = js_num(arr.get(1))?;
                        if s.is_finite() && e.is_finite() {
                            Some((s.trunc() as i64, e.trunc() as i64))
                        } else {
                            None
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        if ranges.len() < 2 {
            continue;
        }
        let s = ranges.iter().map(|r| r.0).min().unwrap_or(0);
        let e = ranges.iter().map(|r| r.1).max().unwrap_or(0);
        let overlap = row_end.min(e) - row_start.max(s);
        let coverage = if overlap <= 0 {
            0.0
        } else {
            overlap as f64 / (e - s).max(1) as f64
        };
        let row_span = (row_end - row_start).max(1) as f64;
        let member_overlap: i64 = ranges
            .iter()
            .map(|(rs, re)| (row_end.min(*re) - row_start.max(*rs)).max(0))
            .sum();
        let member_ratio = member_overlap as f64 / row_span;
        if (coverage >= 0.9 || member_ratio >= 0.5) && row_start >= s - 3600 && row_end <= e + 3600
        {
            let members = p.get("members").cloned().filter(|v| v.is_array());
            target = Some((i, op.clone(), ranges, members, coverage));
        }
    }
    if let Some((target_idx, target_op, ranges, members, coverage)) = target {
        if coverage < 0.9 {
            return err(
                &req,
                custom_code(
                    ApiError::bad_request("merged trip was split afterwards"),
                    "dissolve-split",
                ),
            );
        }
        for op in ops.iter().skip(target_idx + 1) {
            if op.kind != "split" {
                continue;
            }
            let Ok(p) = serde_json::from_str::<Value>(&op.payload_json) else {
                continue;
            };
            let Some(range) = p.get("range").and_then(|v| v.as_array()) else {
                continue;
            };
            let rs = js_num(range.first()).unwrap_or(f64::NAN);
            let re = js_num(range.get(1)).unwrap_or(f64::NAN);
            if !rs.is_finite() || !re.is_finite() {
                continue;
            }
            let overlap = row_end.min(re.trunc() as i64) - row_start.max(rs.trunc() as i64);
            if overlap > 0 && overlap as f64 / (row_end - row_start).max(1) as f64 >= 0.2 {
                return err(
                    &req,
                    custom_code(
                        ApiError::bad_request("merged trip was split afterwards"),
                        "dissolve-split",
                    ),
                );
            }
        }
        let payload = json!({
            "mergeOpId": target_op.id,
            "ranges": ranges.iter().map(|(s, e)| json!([s, e])).collect::<Vec<_>>(),
            "members": members,
        });
        add_unmerge_op(&state, &uid, &payload).await;
        ensure_built(&state, &uid, "").await;
        clear_trip_title(&state, &uid, &row.id).await;
        let after = list_trip_rows(&state, &uid, None, None, true, None).await;
        let mut restored: Vec<Value> = Vec::new();
        for (s, e) in &ranges {
            let mut best_row: Option<&TripRow> = None;
            let mut best_score = 0.0f64;
            for r in &after {
                let ov = r.end_at.min(*e) - r.start_at.max(*s);
                if ov <= 0 {
                    continue;
                }
                let denom = ((r.end_at - r.start_at).min(*e - *s)).max(1) as f64;
                let score = ov as f64 / denom;
                if score > best_score {
                    best_score = score;
                    best_row = Some(r);
                }
            }
            if let Some(br) = best_row {
                if best_score >= 0.5 {
                    let hit = summary_of_row(br, 1);
                    let hid = hit
                        .get("id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    if !restored
                        .iter()
                        .any(|x| x.get("id").and_then(|v| v.as_str()) == Some(hid.as_str()))
                    {
                        restored.push(hit);
                    }
                }
            }
        }
        restored.sort_by(|a, b| {
            let sa = a.get("startAt").and_then(|v| v.as_i64()).unwrap_or(0);
            let sb = b.get("startAt").and_then(|v| v.as_i64()).unwrap_or(0);
            sa.cmp(&sb)
        });
        if restored.len() < 2 {
            return err(
                &req,
                custom_code(
                    ApiError::bad_request("dissolve produced nothing"),
                    "dissolve-failed",
                ),
            );
        }
        let trip_ids: Vec<Value> = restored
            .iter()
            .map(|t| t.get("id").cloned().unwrap_or(Value::Null))
            .collect();
        log_journey_op(
            &state,
            &uid,
            "journey_dissolve",
            &[row.id.clone()],
            &json!({"mode": "unmerge", "mergeOpId": target_op.id, "trips": trip_ids}),
        )
        .await;
        return json_ok(json!({"ok": true, "trips": restored, "mode": "unmerge"}));
    }

    // 普通趟：按最长一段移动的中点拆成两趟
    let stop_rows = stops_of(&state, &row.id).await;
    if stop_rows.len() < 2 {
        return err(
            &req,
            custom_code(
                ApiError::bad_request("nothing to split"),
                "dissolve-not-possible",
            ),
        );
    }
    let mut best_depart = 0i64;
    let mut best_arrive = 0i64;
    for i in 1..stop_rows.len() {
        let depart = stop_rows[i - 1].leave_at;
        let arrive = stop_rows[i].arrive_at;
        if arrive - depart > best_arrive - best_depart {
            best_depart = depart;
            best_arrive = arrive;
        }
    }
    let at = ((best_depart + best_arrive) as f64 / 2.0).floor() as i64;
    if at <= row_start + 600 || at >= row_end - 600 {
        return err(
            &req,
            custom_code(
                ApiError::bad_request("split point at edge"),
                "split-at-edge",
            ),
        );
    }
    let left_count = stop_rows.iter().filter(|s| s.arrive_at < at).count();
    if left_count == 0 || left_count == stop_rows.len() {
        return err(
            &req,
            custom_code(
                ApiError::bad_request("split point between stops"),
                "split-no-anchor",
            ),
        );
    }
    add_split_op(&state, &uid, (row_start, row_end), at, Some(&row.id)).await;
    ensure_built(&state, &uid, "").await;
    let left = get_trip_row(&state, &uid, &row.id).await;
    let right = get_trip_row(&state, &uid, &format!("{}_{}", row.id, to_base36(at))).await;
    let valid = match (&left, &right) {
        (Some(l), Some(r)) => l.id != r.id && l.start_at <= r.start_at,
        _ => false,
    };
    if !valid {
        return err(
            &req,
            custom_code(
                ApiError::bad_request("split produced nothing"),
                "split-failed",
            ),
        );
    }
    let left = left.unwrap();
    let right = right.unwrap();
    log_journey_op(
        &state,
        &uid,
        "journey_dissolve",
        &[row.id.clone()],
        &json!({"mode": "split", "at": at, "left": left.id, "right": right.id}),
    )
    .await;
    json_ok(json!({
        "ok": true,
        "trips": [summary_of_row(&left, 1), summary_of_row(&right, 1)],
        "mode": "split",
    }))
}

// ---------------------------------------------------------------------------
// GET /api/v1/photo/journey/regions
// ---------------------------------------------------------------------------

pub async fn journey_regions() -> Response {
    json_ok(json!({"items": list_china_regions()}))
}

// ---------------------------------------------------------------------------
// GET / PUT /api/v1/photo/journey/home
// ---------------------------------------------------------------------------

pub async fn journey_home_get(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = crate::video::uid_of(&req);
    let home = get_home(&state, &uid).await;
    match home {
        None => json_ok(json!({"configured": false, "province": "", "city": "", "block": false})),
        Some((province, city, block)) => {
            json_ok(json!({"configured": true, "province": province, "city": city, "block": block}))
        }
    }
}

pub async fn journey_home_put(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let uid = crate::video::uid_of(&req);
    let province = js_string(body.get("province")).trim().to_string();
    let city = js_string(body.get("city")).trim().to_string();
    if province.is_empty() || city.is_empty() {
        return err(
            &req,
            custom_code(
                ApiError::bad_request("province and city required"),
                "home-invalid-region",
            ),
        );
    }
    let regions = list_china_regions();
    if !regions.is_empty() {
        let ok = regions.iter().any(|r| {
            let p = r.get("province").and_then(|v| v.as_str()).unwrap_or("");
            let cities = r
                .get("cities")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            p == province && cities.iter().any(|c| c.as_str() == Some(city.as_str()))
        });
        if !ok {
            return err(
                &req,
                custom_code(
                    ApiError::bad_request("unknown region"),
                    "home-invalid-region",
                ),
            );
        }
    }
    let block = body.get("block") != Some(&Value::Bool(false));
    let prev = get_home(&state, &uid).await;
    let saved = set_home(&state, &uid, &province, &city, block).await;
    let city_changed = match &prev {
        None => true,
        Some((p, c, _)) => p != &saved.0 || c != &saved.1,
    };
    if city_changed {
        clear_journey_derived(&state, &uid).await;
        ensure_built(&state, &uid, "").await;
    }
    log_journey_op(
        &state,
        &uid,
        "journey_home",
        &[],
        &json!({
            "province": saved.0,
            "city": saved.1,
            "block": saved.2,
            "rebuilt": city_changed,
        }),
    )
    .await;
    json_ok(json!({
        "configured": true,
        "province": saved.0,
        "city": saved.1,
        "block": saved.2,
    }))
}

// ---------------------------------------------------------------------------
// POST /api/v1/photo/journey/rebuild
// ---------------------------------------------------------------------------

pub async fn journey_rebuild(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = crate::video::uid_of(&req);
    clear_journey_derived(&state, &uid).await;
    ensure_built(&state, &uid, "").await;
    let st = state_of(&state, &uid).await;
    log_journey_op(
        &state,
        &uid,
        "journey_rebuild",
        &[],
        &json!({"tripCount": st.trip_count, "lastError": st.last_error}),
    )
    .await;
    json_ok(st.to_json())
}

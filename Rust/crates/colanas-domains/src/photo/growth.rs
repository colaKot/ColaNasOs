//! photo 成长轨迹 7 路由（对齐 `growth.ts` + `routes/growth.ts`）。
use std::collections::{HashMap, HashSet};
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
use rusqlite::Row;
use serde_json::{Value, json};

use super::geo::{china_place_path, describe_place, haversine_km};
use super::retrieval::{library_ids_of, owned_cluster_views};
use super::state::{favorite_expr, not_trashed, owner_scope};
use super::util::{
    decode_cursor, encode_cursor, item_from_row, js_num, new_id, now_sec, q, unique_ids,
};

const DAY: i64 = 86_400;
const GAP_DAYS: i64 = 30;
const CANDIDATE_POOL: usize = 12;
const OUTDOOR: &[&str] = &[
    "海",
    "沙滩",
    "沙坑",
    "山",
    "雪",
    "湖",
    "河",
    "森林",
    "草原",
    "公园",
    "花园",
    "菜园",
    "果园",
    "葡萄园",
    "街",
    "户外",
    "风景",
    "景区",
    "景点",
    "广场",
    "地标",
    "天空",
    "云",
    "日落",
    "日出",
    "田野",
    "农田",
    "露天",
    "舞台",
    "索桥",
    "桥",
    "塔",
    "寺庙",
    "教堂",
    "古镇",
    "码头",
    "港口",
    "机场",
    "车站",
    "地铁",
    "球场",
    "操场",
    "停车场",
    "游泳池",
    "泳池",
    "游乐",
    "动物",
    "植物",
    "博物",
    "美术",
    "城市",
    "建筑",
    "屋顶",
    "阳台",
    "露台",
    "教室",
    "校园",
    "field",
    "beach",
    "sea",
    "mountain",
    "snow",
    "lake",
    "river",
    "forest",
    "park",
    "street",
    "outdoor",
    "landscape",
    "sky",
    "city",
    "garden",
    "zoo",
    "museum",
];
const INDOOR: &[&str] = &[
    "室内",
    "客厅",
    "卧室",
    "厨房",
    "卫生间",
    "白墙",
    "病房",
    "美容院",
    "家庭影院",
    "机舱",
    "车厢",
    "办公室",
    "屏幕",
    "文档",
    "截图",
    "indoor",
    "living",
    "bedroom",
    "kitchen",
    "office",
    "wall",
    "screen",
    "document",
];
const BAD: &[&str] = &[
    "截图",
    "文档",
    "屏幕",
    "表情包",
    "二维码",
    "screenshot",
    "document",
    "screen",
    "meme",
    "qrcode",
];

fn any_label(text: &str, pats: &[&str]) -> bool {
    let low = text.to_lowercase();
    pats.iter().any(|p| low.contains(&p.to_lowercase()))
}

#[derive(Clone)]
struct GrowthAsset {
    id: String,
    path: String,
    taken_at: i64,
    lat: Option<f64>,
    lng: Option<f64>,
    geohash4: String,
    geohash5: String,
    width: f64,
    height: f64,
    favorite: bool,
    phash: String,
    quality: f64,
    face_score: f64,
    box_left: f64,
    box_top: f64,
    box_width: f64,
    box_height: f64,
    img_width: f64,
    img_height: f64,
}

#[derive(Clone)]
struct StageDraft {
    place_key: String,
    place_name: String,
    span_kind: String,
    start_at: i64,
    end_at: i64,
    assets: Vec<GrowthAsset>,
}

#[derive(Clone)]
struct Scored {
    asset: GrowthAsset,
    score: f64,
    grade: i64,
    wide: bool,
    reason: Value,
}

#[derive(Clone)]
struct PickResult {
    cover: Option<Scored>,
    secondary: Option<GrowthAsset>,
    candidates: Vec<Scored>,
    hint: String,
}

fn clamp01(n: f64) -> f64 {
    n.clamp(0.0, 1.0)
}

fn round_to(n: f64, d: i32) -> f64 {
    let m = 10f64.powi(d);
    (n * m).round() / m
}

fn normalize_granularity(raw: &str) -> &'static str {
    match raw.trim().to_lowercase().as_str() {
        "month" => "month",
        "quarter" => "quarter",
        "year" => "year",
        "auto" => "auto",
        _ => "auto",
    }
}

fn span_days_for(g: &str, age_months: f64) -> i64 {
    if g == "month" {
        return 30;
    }
    if g == "quarter" {
        return 90;
    }
    if g == "year" {
        return 365;
    }
    if age_months < 12.0 {
        30
    } else if age_months < 36.0 {
        90
    } else if age_months < 72.0 {
        180
    } else {
        365
    }
}

fn span_kind_of(g: &str, days: i64) -> String {
    if g != "auto" {
        return g.to_string();
    }
    if days <= 30 {
        "month".into()
    } else if days <= 90 {
        "quarter".into()
    } else if days <= 180 {
        "halfYear".into()
    } else {
        "year".into()
    }
}

fn resolve_place(a: &GrowthAsset) -> (String, String) {
    let has_gps = match (a.lat, a.lng) {
        (Some(lat), Some(lng))
            if lat.is_finite() && lng.is_finite() && !(lat == 0.0 && lng == 0.0) =>
        {
            (lat, lng)
        }
        _ => return ("unknown".into(), String::new()),
    };
    let path = china_place_path(has_gps.0, has_gps.1);
    if !path.is_empty() {
        let parts: Vec<&str> = path.split(' ').filter(|s| !s.is_empty()).collect();
        let key = parts
            .iter()
            .take(2.min(parts.len()))
            .copied()
            .collect::<Vec<_>>()
            .join(" ");
        let name = if parts.len() >= 2 {
            parts[1].to_string()
        } else {
            parts.first().copied().unwrap_or("").to_string()
        };
        return (key, name);
    }
    let name = describe_place(&a.geohash5, Some(has_gps.0), Some(has_gps.1), Some("zh-CN"));
    let key = if !name.is_empty() {
        name.clone()
    } else if !a.geohash4.is_empty() {
        a.geohash4.clone()
    } else {
        "unknown".into()
    };
    (key, name)
}

fn fnum(v: Option<f64>) -> f64 {
    v.unwrap_or(0.0)
}

async fn load_assets(state: &KernelState, owner: &str, person: &str) -> Vec<GrowthAsset> {
    let owner_c = owner.to_string();
    let person_c = person.to_string();
    let rows = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select i.id, i.rel_path, i.taken_at, i.latitude, i.longitude, i.geohash4, i.geohash5,
                        i.width, i.height, {} as favorite, i.phash,
                        f.quality, f.score, f.box_left, f.box_top, f.box_width, f.box_height,
                        f.img_width, f.img_height
                   from photo_items i
                   join photo_faces f on f.photo_id = i.id and f.cluster_id = {}
                  where {} and coalesce(i.media_kind, 'image') <> 'video'
                    and i.library_id in (select id from photo_library_scope where owner_id = {})
                  order by i.taken_at asc, i.id asc",
                favorite_expr("i", &owner_c),
                q(&person_c),
                not_trashed("i", &owner_c),
                q(&owner_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0).unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                    r.get::<_, Option<f64>>(3)?,
                    r.get::<_, Option<f64>>(4)?,
                    r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                    r.get::<_, Option<f64>>(7)?,
                    r.get::<_, Option<f64>>(8)?,
                    r.get::<_, Option<i64>>(9)?.unwrap_or(0),
                    r.get::<_, Option<String>>(10)?.unwrap_or_default(),
                    r.get::<_, Option<f64>>(11)?,
                    r.get::<_, Option<f64>>(12)?,
                    r.get::<_, Option<f64>>(13)?,
                    r.get::<_, Option<f64>>(14)?,
                    r.get::<_, Option<f64>>(15)?,
                    r.get::<_, Option<f64>>(16)?,
                    r.get::<_, Option<f64>>(17)?,
                    r.get::<_, Option<f64>>(18)?,
                ))
            })?;
            let mut out = Vec::new();
            for v in mapped {
                out.push(v?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let mut by_id: HashMap<String, GrowthAsset> = HashMap::new();
    for (
        id,
        path,
        taken_at,
        lat,
        lng,
        geohash4,
        geohash5,
        width,
        height,
        fav,
        phash,
        quality,
        score,
        bl,
        bt,
        bw,
        bh,
        iw,
        ih,
    ) in rows
    {
        let face_score = fnum(score);
        let quality = {
            let qv = fnum(quality);
            if qv != 0.0 { qv } else { face_score * 100.0 }
        };
        if let Some(prev) = by_id.get(&id) {
            if prev.quality >= quality {
                continue;
            }
        }
        by_id.insert(
            id.clone(),
            GrowthAsset {
                id,
                path,
                taken_at,
                lat,
                lng,
                geohash4,
                geohash5,
                width: fnum(width),
                height: fnum(height),
                favorite: fav == 1,
                phash,
                quality,
                face_score,
                box_left: fnum(bl),
                box_top: fnum(bt),
                box_width: fnum(bw),
                box_height: fnum(bh),
                img_width: fnum(iw),
                img_height: fnum(ih),
            },
        );
    }
    let mut out: Vec<GrowthAsset> = by_id.into_values().collect();
    out.sort_by(|a, b| a.taken_at.cmp(&b.taken_at).then_with(|| a.id.cmp(&b.id)));
    out
}

fn fill_gps_by_neighbor(assets: &mut [GrowthAsset], timeline: &[(i64, f64, f64, String, String)]) {
    if timeline.is_empty() {
        return;
    }
    const WIN: i64 = 24 * 3600;
    for a in assets.iter_mut() {
        if a.lat.is_some() && a.lng.is_some() {
            continue;
        }
        let mut l = 0usize;
        let mut r = timeline.len();
        while l < r {
            let m = (l + r) / 2;
            if timeline[m].0 < a.taken_at {
                l = m + 1;
            } else {
                r = m;
            }
        }
        let before = if l > 0 { Some(&timeline[l - 1]) } else { None };
        let after = if l < timeline.len() {
            Some(&timeline[l])
        } else {
            None
        };
        let pick = match (before, after) {
            (None, Some(after)) => Some(after),
            (Some(before), None) => Some(before),
            (Some(before), Some(after)) => {
                if a.taken_at - before.0 <= after.0 - a.taken_at {
                    Some(before)
                } else {
                    Some(after)
                }
            }
            _ => None,
        };
        if let Some(p) = pick {
            if (p.0 - a.taken_at).abs() > WIN {
                continue;
            }
            a.lat = Some(p.1);
            a.lng = Some(p.2);
            a.geohash4 = p.3.clone();
            a.geohash5 = p.4.clone();
        }
    }
}

async fn load_gps_timeline(
    state: &KernelState,
    owner: &str,
    from: i64,
    to: i64,
) -> Vec<(i64, f64, f64, String, String)> {
    let owner_c = owner.to_string();
    state
        .db
        .read(move |conn| {
            let sql = format!(
                "select taken_at, latitude, longitude, geohash4, geohash5 from photo_items
                  where {} and latitude is not null and longitude is not null
                    and coalesce(media_kind, 'image') <> 'video'
                    and library_id in (select id from photo_library_scope where owner_id = {})
                    and taken_at between {from} and {to}
                  order by taken_at asc",
                not_trashed("photo_items", &owner_c),
                q(&owner_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                    r.get::<_, Option<f64>>(1)?.unwrap_or(0.0),
                    r.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
                    r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                ))
            })?;
            let mut out = Vec::new();
            for v in mapped {
                out.push(v?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default()
}

fn build_stages(assets: &[GrowthAsset], g: &str) -> Vec<StageDraft> {
    let mut out: Vec<StageDraft> = Vec::new();
    let first_at = assets.first().map(|a| a.taken_at).unwrap_or(0);
    let mut cur_idx: Option<usize> = None;
    for a in assets {
        let (pkey, pname) = resolve_place(a);
        let no_gps = pkey == "unknown";
        let age_months = (a.taken_at - first_at) as f64 / (30.0 * DAY as f64);
        let span_days = if cur_idx
            .map(|i| out[i].place_key == "unknown")
            .unwrap_or(false)
        {
            30
        } else {
            span_days_for(g, age_months)
        };
        let split = match cur_idx {
            None => true,
            Some(i) => {
                let cur = &out[i];
                let same_day = a.taken_at / DAY == cur.end_at / DAY;
                (!no_gps && cur.place_key != "unknown" && pkey != cur.place_key)
                    || (a.taken_at - cur.end_at > GAP_DAYS * DAY)
                    || (a.taken_at - cur.start_at > span_days * DAY)
                    || (no_gps && !same_day && cur.place_key != "unknown")
            }
        };
        if split {
            out.push(StageDraft {
                place_key: pkey,
                place_name: pname,
                span_kind: span_kind_of(g, span_days),
                start_at: a.taken_at,
                end_at: a.taken_at,
                assets: Vec::new(),
            });
            cur_idx = Some(out.len() - 1);
        }
        let i = cur_idx.unwrap();
        out[i].assets.push(a.clone());
        out[i].end_at = a.taken_at;
    }
    out
}

async fn load_scene_labels(state: &KernelState, person: &str) -> HashMap<String, HashSet<String>> {
    let p = person.to_string();
    let rows: Vec<(String, String)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select t.photo_id, t.label from photo_scene_tags t
                  where exists (select 1 from photo_faces f where f.photo_id = t.photo_id and f.cluster_id = {p})
                 union all
                 select s.photo_id, s.label from photo_scenes s
                  where exists (select 1 from photo_faces f where f.photo_id = s.photo_id and f.cluster_id = {p})",
                p = q(&p)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                ))
            })?;
            let mut out = Vec::new();
            for v in mapped {
                out.push(v?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let mut out: HashMap<String, HashSet<String>> = HashMap::new();
    for (pid, label) in rows {
        let label = label.trim().to_string();
        if label.is_empty() {
            continue;
        }
        out.entry(pid).or_default().insert(label);
    }
    out
}

fn score_asset(a: &GrowthAsset, labels: &HashSet<String>, center: Option<(f64, f64)>) -> Scored {
    let area = if a.img_width > 0.0 && a.img_height > 0.0 {
        (a.box_width * a.box_height) / (a.img_width * a.img_height)
    } else {
        0.0
    };
    let ratio = clamp01(area);
    let face_quality = clamp01(a.quality / 100.0);
    let cx = if a.img_width > 0.0 {
        (a.box_left + a.box_width / 2.0) / a.img_width
    } else {
        0.5
    };
    let cy = if a.img_height > 0.0 {
        (a.box_top + a.box_height / 2.0) / a.img_height
    } else {
        0.5
    };
    let center_bonus = clamp01(1.0 - ((cx - 0.5).powi(2) + (cy - 0.5).powi(2)).sqrt() * 1.4);
    let composition = clamp01(1.0 - (ratio - 0.20).abs() / 0.30) * 0.6 + center_bonus * 0.4;
    let balance = clamp01(1.0 - (ratio - 0.20).abs() / 0.20);
    let richness = clamp01(labels.len() as f64 / 4.0);
    let label_text = labels.iter().cloned().collect::<Vec<_>>().join(" ");
    let landscape = any_label(&label_text, OUTDOOR);
    let w = if a.width > 0.0 { a.width } else { a.img_width };
    let h = if a.height > 0.0 {
        a.height
    } else {
        a.img_height
    };
    let wide = w > 0.0 && h > 0.0 && w > h;
    let indoor_only = !labels.is_empty() && labels.iter().all(|l| any_label(l, INDOOR));
    let background = if landscape {
        1.0
    } else if indoor_only {
        0.2
    } else if labels.len() >= 2 {
        0.7
    } else if labels.len() == 1 {
        0.45
    } else {
        0.1
    };
    let mut location = 0.5;
    if let (Some((clat, clng)), Some(lat), Some(lng)) = (center, a.lat, a.lng) {
        let d = haversine_km(clat, clng, lat, lng);
        location = if d <= 10.0 {
            1.0
        } else if d <= 30.0 {
            0.6
        } else {
            0.2
        };
    }
    let penalty = (if ratio < 0.03 { 0.2 } else { 0.0 })
        + (if ratio > 0.35 { 0.08 } else { 0.0 })
        + (if ratio > 0.5 { 0.25 } else { 0.0 })
        + (if face_quality < 0.4 { 0.1 } else { 0.0 });
    let score = 0.30 * face_quality
        + 0.20 * balance
        + 0.15 * background
        + 0.10 * composition
        + 0.10 * location
        + 0.10 * richness
        + 0.05 * (if a.favorite { 1.0 } else { 0.0 })
        - penalty;
    let grade = if ratio >= 0.10 && ratio <= 0.30 && background >= 0.6 && face_quality >= 0.5 {
        4
    } else if ratio >= 0.06 && ratio <= 0.45 && face_quality >= 0.4 {
        3
    } else if landscape && ratio < 0.10 {
        2
    } else {
        1
    };
    let mut label_list: Vec<String> = labels.iter().cloned().collect();
    label_list.sort();
    let reason = json!({
        "faceQuality": round_to(face_quality, 3),
        "balance": round_to(balance, 3),
        "composition": round_to(composition, 3),
        "sceneRichness": round_to(richness, 3),
        "background": round_to(background, 3),
        "location": round_to(location, 3),
        "faceAreaRatio": round_to(ratio, 3),
        "orientation": if wide { "landscape" } else { "portrait" },
        "labels": label_list.into_iter().take(8).collect::<Vec<_>>(),
        "grade": if grade == 4 { "scenePortrait" } else if grade == 3 { "portrait" } else if grade == 2 { "scenery" } else { "fallback" },
        "degraded": true,
    });
    Scored {
        asset: a.clone(),
        score: round_to(score, 4),
        grade,
        wide,
        reason,
    }
}

fn pick_cover(
    assets: &[GrowthAsset],
    labels_of: &dyn Fn(&GrowthAsset) -> HashSet<String>,
) -> PickResult {
    let mut lat_sum = 0.0;
    let mut lng_sum = 0.0;
    let mut gps_n = 0;
    for a in assets {
        if let (Some(lat), Some(lng)) = (a.lat, a.lng) {
            if lat.is_finite() && lng.is_finite() && !(lat == 0.0 && lng == 0.0) {
                lat_sum += lat;
                lng_sum += lng;
                gps_n += 1;
            }
        }
    }
    let center = if gps_n > 0 {
        Some((lat_sum / gps_n as f64, lng_sum / gps_n as f64))
    } else {
        None
    };
    let mut scored: Vec<Scored> = Vec::new();
    for a in assets {
        let labels = labels_of(a);
        if labels.iter().any(|l| any_label(l, BAD)) {
            continue;
        }
        let area = if a.img_width > 0.0 && a.img_height > 0.0 {
            (a.box_width * a.box_height) / (a.img_width * a.img_height)
        } else {
            0.0
        };
        if area > 0.6 {
            continue;
        }
        scored.push(score_asset(a, &labels, center));
    }
    if scored.is_empty() {
        for a in assets {
            scored.push(score_asset(a, &labels_of(a), center));
        }
    }
    scored.sort_by(|x, y| {
        (y.wide as i64)
            .cmp(&(x.wide as i64))
            .then(y.grade.cmp(&x.grade))
            .then(
                y.score
                    .partial_cmp(&x.score)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
            .then_with(|| x.asset.id.cmp(&y.asset.id))
    });
    let mut seen_hash: HashSet<String> = HashSet::new();
    let mut unique: Vec<Scored> = Vec::new();
    for s in &scored {
        let h = &s.asset.phash;
        if !h.is_empty() && seen_hash.contains(h) {
            continue;
        }
        if !h.is_empty() {
            seen_hash.insert(h.clone());
        }
        unique.push(s.clone());
    }
    let pool = if unique.is_empty() {
        scored.clone()
    } else {
        unique
    };
    let wide_pool: Vec<&Scored> = pool.iter().filter(|s| s.wide).collect();
    let tall_pool: Vec<&Scored> = pool.iter().filter(|s| !s.wide).collect();
    let cover = wide_pool
        .first()
        .map(|s| (*s).clone())
        .or_else(|| tall_pool.first().map(|s| (*s).clone()));
    let mut secondary: Option<GrowthAsset> = None;
    if let Some(c) = &cover {
        if !c.wide {
            secondary = tall_pool
                .iter()
                .find(|s| {
                    s.asset.id != c.asset.id
                        && (s.asset.phash.is_empty()
                            || c.asset.phash.is_empty()
                            || s.asset.phash != c.asset.phash)
                })
                .map(|s| s.asset.clone());
        }
    }
    let hint = cover
        .as_ref()
        .map(|c| if c.grade < 4 { "noScenePortrait" } else { "" })
        .unwrap_or("")
        .to_string();
    PickResult {
        cover,
        secondary,
        candidates: pool.into_iter().take(CANDIDATE_POOL).collect(),
        hint,
    }
}

#[derive(Clone)]
struct StageRow {
    id: String,
    owner_id: String,
    person_id: String,
    granularity: String,
    seq: i64,
    start_at: i64,
    end_at: i64,
    place_key: String,
    place_name: String,
    span_kind: String,
    cover_asset_id: Option<String>,
    cover_path: String,
    secondary_path: Option<String>,
    cover_score: f64,
    photo_count: i64,
    milestone: String,
    hint: String,
    locked: i64,
    hidden: i64,
    version: i64,
}

impl StageRow {
    fn from_row(r: &Row) -> rusqlite::Result<Self> {
        let s = |n: &str| -> String {
            r.get::<_, Option<String>>(n)
                .ok()
                .flatten()
                .unwrap_or_default()
        };
        Ok(Self {
            id: s("id"),
            owner_id: s("owner_id"),
            person_id: s("person_id"),
            granularity: {
                let v = s("granularity");
                if v.is_empty() { "auto".into() } else { v }
            },
            seq: r.get::<_, Option<i64>>("seq").ok().flatten().unwrap_or(0),
            start_at: r
                .get::<_, Option<i64>>("start_at")
                .ok()
                .flatten()
                .unwrap_or(0),
            end_at: r
                .get::<_, Option<i64>>("end_at")
                .ok()
                .flatten()
                .unwrap_or(0),
            place_key: s("place_key"),
            place_name: s("place_name"),
            span_kind: {
                let v = s("span_kind");
                if v.is_empty() { "auto".into() } else { v }
            },
            cover_asset_id: r.get::<_, Option<String>>("cover_asset_id").ok().flatten(),
            cover_path: s("cover_path"),
            secondary_path: r
                .get::<_, Option<String>>("secondary_path")
                .ok()
                .flatten()
                .filter(|x| !x.is_empty()),
            cover_score: r
                .get::<_, Option<f64>>("cover_score")
                .ok()
                .flatten()
                .unwrap_or(0.0),
            photo_count: r
                .get::<_, Option<i64>>("photo_count")
                .ok()
                .flatten()
                .unwrap_or(0),
            milestone: s("milestone"),
            hint: s("hint"),
            locked: r
                .get::<_, Option<i64>>("locked")
                .ok()
                .flatten()
                .unwrap_or(0),
            hidden: r
                .get::<_, Option<i64>>("hidden")
                .ok()
                .flatten()
                .unwrap_or(0),
            version: r
                .get::<_, Option<i64>>("version")
                .ok()
                .flatten()
                .unwrap_or(0),
        })
    }
}

fn stage_json(
    r: &StageRow,
    cover: Option<(Option<i64>, Option<i64>)>,
    secondary: Option<(Option<i64>, Option<i64>)>,
    extras: Vec<String>,
) -> Value {
    let cover_path = r.cover_path.clone();
    let secondary_path = r.secondary_path.clone().unwrap_or_default();
    let extra_paths: Vec<String> = extras
        .into_iter()
        .filter(|p| !p.is_empty() && p != &cover_path && p != &secondary_path)
        .take(2)
        .collect();
    json!({
        "id": r.id,
        "seq": r.seq,
        "startAt": r.start_at,
        "endAt": r.end_at,
        "placeKey": r.place_key,
        "placeName": r.place_name,
        "spanKind": r.span_kind,
        "coverAssetId": r.cover_asset_id,
        "coverPath": r.cover_path,
        "secondaryPath": r.secondary_path,
        "coverWidth": cover.and_then(|c| c.0),
        "coverHeight": cover.and_then(|c| c.1),
        "secondaryWidth": secondary.and_then(|c| c.0),
        "secondaryHeight": secondary.and_then(|c| c.1),
        "extraPaths": extra_paths,
        "photoCount": r.photo_count,
        "coverScore": r.cover_score,
        "milestone": r.milestone,
        "hint": r.hint,
        "locked": r.locked == 1,
        "hidden": r.hidden == 1,
        "version": r.version,
    })
}

async fn track_fingerprint(state: &KernelState, owner: &str, person: &str) -> (i64, i64) {
    let owner_c = owner.to_string();
    let person_c = person.to_string();
    state
        .db
        .read(move |conn| {
            let sql = format!(
                "select count(distinct i.id), coalesce(max(i.taken_at),0)
                   from photo_items i
                   join photo_faces f on f.photo_id = i.id and f.cluster_id = {}
                  where {} and coalesce(i.media_kind, 'image') <> 'video'
                    and i.library_id in (select id from photo_library_scope where owner_id = {})",
                q(&person_c),
                not_trashed("i", &owner_c),
                q(&owner_c)
            );
            let v = conn.query_row(&sql, [], |r| {
                Ok((
                    r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                ))
            })?;
            Ok(v)
        })
        .await
        .unwrap_or((0, 0))
}

async fn load_stage_rows(
    state: &KernelState,
    owner: &str,
    person: &str,
    granularity: &str,
) -> Vec<StageRow> {
    let owner_c = owner.to_string();
    let person_c = person.to_string();
    let gran_c = granularity.to_string();
    state
        .db
        .read(move |conn| {
            let sql = format!(
                "select * from photo_growth_stages where owner_id = {} and person_id = {} and granularity = {}",
                q(&owner_c),
                q(&person_c),
                q(&gran_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], StageRow::from_row)?;
            let mut out = Vec::new();
            for v in mapped {
                out.push(v?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default()
}

async fn rebuild_track(state: &KernelState, owner: &str, person: &str, granularity: &str) -> Value {
    let mut assets = load_assets(state, owner, person).await;
    if !assets.is_empty() {
        let from = assets[0].taken_at - 86400;
        let to = assets[assets.len() - 1].taken_at + 86400;
        let timeline = load_gps_timeline(state, owner, from, to).await;
        fill_gps_by_neighbor(&mut assets, &timeline);
    }
    let (fp_count, fp_last) = track_fingerprint(state, owner, person).await;
    let drafts = build_stages(&assets, granularity);
    let labels = load_scene_labels(state, person).await;
    let labels_of =
        |a: &GrowthAsset| -> HashSet<String> { labels.get(&a.id).cloned().unwrap_or_default() };
    let old = load_stage_rows(state, owner, person, granularity).await;
    let pins: HashSet<String> = old
        .iter()
        .filter(|r| r.locked == 1 && r.cover_asset_id.is_some())
        .filter_map(|r| r.cover_asset_id.clone())
        .collect();
    let hidden_keys: HashSet<String> = old
        .iter()
        .filter(|r| r.hidden == 1)
        .map(|r| format!("{}|{}", r.place_key, r.start_at.div_euclid(30 * DAY)))
        .collect();
    let version = old.iter().map(|r| r.version).max().unwrap_or(0).max(0) + 1;
    let ts = now_sec();
    let mut seen_places: HashSet<String> = HashSet::new();
    let mut seen_scenery = false;
    let mut prepared: Vec<(
        StageDraft,
        PickResult,
        Option<Scored>,
        Option<GrowthAsset>,
        String,
        i64,
        i64,
    )> = Vec::new();
    for (i, d) in drafts.iter().enumerate() {
        let picked = pick_cover(&d.assets, &labels_of);
        let mut cover = picked.cover.clone();
        let mut secondary = picked.secondary.clone();
        if let Some(pinned) = d.assets.iter().find(|a| pins.contains(&a.id)) {
            let mut s = score_asset(pinned, &labels_of(pinned), None);
            if let Some(obj) = s.reason.as_object_mut() {
                obj.insert("manualPin".into(), json!(true));
            }
            secondary = if s.wide {
                None
            } else {
                picked
                    .candidates
                    .iter()
                    .find(|c| {
                        c.asset.id != pinned.id
                            && !c.wide
                            && (pinned.phash.is_empty()
                                || c.asset.phash.is_empty()
                                || c.asset.phash != pinned.phash)
                    })
                    .map(|c| c.asset.clone())
            };
            cover = Some(s);
        }
        let has_scenery = d
            .assets
            .iter()
            .any(|a| labels_of(a).iter().any(|l| any_label(l, OUTDOOR)));
        let first_place = d.place_key != "unknown" && !seen_places.contains(&d.place_key);
        if d.place_key != "unknown" {
            seen_places.insert(d.place_key.clone());
        }
        let first_scene = has_scenery && !seen_scenery;
        if has_scenery {
            seen_scenery = true;
        }
        let milestone = if first_place {
            "firstPlace"
        } else if first_scene {
            "firstScene"
        } else {
            ""
        };
        let key = format!("{}|{}", d.place_key, d.start_at.div_euclid(30 * DAY));
        let hidden = if hidden_keys.contains(&key) { 1 } else { 0 };
        prepared.push((
            d.clone(),
            picked,
            cover,
            secondary,
            milestone.to_string(),
            hidden,
            (i + 1) as i64,
        ));
    }
    // 先在内存里准备好所有待写行，事务内同步写库。
    let owner_c = owner.to_string();
    let person_c = person.to_string();
    let gran_c = granularity.to_string();
    let stage_rows: Vec<Value> = prepared
        .iter()
        .map(|(stage, picked, cover, secondary, milestone, hidden, seq)| {
            let id = new_id();
            let reason = cover
                .as_ref()
                .map(|c| c.reason.to_string())
                .unwrap_or_else(|| "{}".into());
            json!({
                "id": id,
                "seq": seq,
                "startAt": stage.start_at,
                "endAt": stage.end_at,
                "placeKey": stage.place_key,
                "placeName": stage.place_name,
                "spanKind": stage.span_kind,
                "coverAssetId": cover.as_ref().map(|c| c.asset.id.clone()),
                "coverPath": cover.as_ref().map(|c| c.asset.path.clone()).unwrap_or_default(),
                "secondaryPath": secondary.as_ref().map(|s| s.path.clone()).unwrap_or_default(),
                "coverScore": cover.as_ref().map(|c| c.score).unwrap_or(0.0),
                "reason": reason,
                "photoCount": stage.assets.len() as i64,
                "milestone": milestone,
                "hint": picked.hint,
                "locked": if cover.as_ref().map(|c| pins.contains(&c.asset.id)).unwrap_or(false) { 1 } else { 0 },
                "hidden": hidden,
                "candidates": picked.candidates.iter().map(|c| json!({
                    "assetId": c.asset.id, "score": c.score, "reason": c.reason.to_string(),
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let rows_c = stage_rows.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                &format!(
                    "delete from photo_growth_stage_assets where stage_id in (select id from photo_growth_stages where owner_id = {} and person_id = {} and granularity = {})",
                    q(&owner_c), q(&person_c), q(&gran_c)
                ),
                [],
            )?;
            tx.execute(
                &format!(
                    "delete from photo_growth_stages where owner_id = {} and person_id = {} and granularity = {}",
                    q(&owner_c), q(&person_c), q(&gran_c)
                ),
                [],
            )?;
            for row in &rows_c {
                let id = row["id"].as_str().unwrap_or("");
                let cover_asset = row["coverAssetId"].as_str().map(|s| s.to_string());
                let cover_sql = cover_asset.as_ref().map(|s| q(s)).unwrap_or_else(|| "null".into());
                tx.execute(
                    &format!(
                        "insert into photo_growth_stages
                         (id, owner_id, person_id, granularity, seq, start_at, end_at, place_key, place_name,
                          span_kind, title, subtitle, cover_asset_id, cover_path, secondary_path, cover_score,
                          reason_json, photo_count, milestone, hint, locked, hidden, version, created_at, updated_at)
                         values ({}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, '', {cover_sql}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {version}, {ts}, {ts})",
                        q(id), q(&owner_c), q(&person_c), q(&gran_c),
                        row["seq"], row["startAt"], row["endAt"],
                        q(row["placeKey"].as_str().unwrap_or("")),
                        q(row["placeName"].as_str().unwrap_or("")),
                        q(row["spanKind"].as_str().unwrap_or("")),
                        q(row["placeName"].as_str().unwrap_or("")),
                        q(row["coverPath"].as_str().unwrap_or("")),
                        q(row["secondaryPath"].as_str().unwrap_or("")),
                        row["coverScore"],
                        q(row["reason"].as_str().unwrap_or("{}")),
                        row["photoCount"], q(row["milestone"].as_str().unwrap_or("")),
                        q(row["hint"].as_str().unwrap_or("")),
                        row["locked"], row["hidden"],
                    ),
                    [],
                )?;
                if let Some(cands) = row["candidates"].as_array() {
                    for (idx, c) in cands.iter().enumerate() {
                        tx.execute(
                            &format!(
                                "insert into photo_growth_stage_assets (stage_id, asset_id, rank, score, reason_json) values ({}, {}, {}, {}, {})",
                                q(id), q(c["assetId"].as_str().unwrap_or("")), idx + 1, c["score"], q(c["reason"].as_str().unwrap_or("{}"))
                            ),
                            [],
                        )?;
                    }
                }
            }
            tx.execute(
                &format!(
                    "insert into photo_growth_track_state (owner_id, person_id, granularity, asset_count, last_asset_at, version, built_at)
                     values ({}, {}, {}, {fp_count}, {fp_last}, {version}, {ts})
                     on conflict(owner_id, person_id, granularity) do update set
                       asset_count = excluded.asset_count, last_asset_at = excluded.last_asset_at,
                       version = excluded.version, built_at = excluded.built_at",
                    q(&owner_c), q(&person_c), q(&gran_c)
                ),
                [],
            )?;
            Ok(())
        })
        .await;
    json!({"stages": prepared.len() as i64, "photos": assets.len() as i64, "version": version})
}

async fn ensure_built(state: &KernelState, owner: &str, person: &str, granularity: &str) -> bool {
    let owner_c = owner.to_string();
    let person_c = person.to_string();
    let gran_c = granularity.to_string();
    let state_row: Option<(i64, i64, i64)> = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&format!(
                "select asset_count, last_asset_at, version from photo_growth_track_state
                  where owner_id = {} and person_id = {} and granularity = {}",
                q(&owner_c),
                q(&person_c),
                q(&gran_c)
            ))?;
            let mut rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                ))
            })?;
            match rows.next() {
                Some(v) => Ok(Some(v?)),
                None => Ok(None),
            }
        })
        .await
        .unwrap_or(None);
    let (count, last_at) = track_fingerprint(state, owner, person).await;
    if let Some((ac, la, ver)) = state_row {
        if ver > 0 && ac == count && la == last_at {
            return false;
        }
    }
    rebuild_track(state, owner, person, granularity).await;
    true
}

async fn list_persons(state: &KernelState, owner: &str, limit: i64) -> Vec<Value> {
    let views = owned_cluster_views(state, owner).await;
    let owner_c = owner.to_string();
    let meta: Vec<(String, Option<String>, Option<String>)> = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(
                "select id, name, cover_face_id from photo_face_clusters where hidden = 0",
            )?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })?;
            let mut out = Vec::new();
            for v in mapped {
                out.push(v?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let owner_c2 = owner.to_string();
    let stages: HashMap<String, i64> = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&format!(
                "select person_id, count(*) as n from photo_growth_stages
                  where owner_id = {} and granularity = 'auto' group by person_id",
                q(&owner_c2)
            ))?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                ))
            })?;
            let mut out = HashMap::new();
            for v in mapped {
                let (k, n) = v?;
                out.insert(k, n);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let _ = owner_c;
    let named = |name: &Option<String>| name.as_deref().map(|s| !s.is_empty()).unwrap_or(false);
    let mut rows: Vec<(
        String,
        Option<String>,
        Option<String>,
        i64,
        Option<i64>,
        i64,
    )> = meta
        .into_iter()
        .map(|(id, name, cover)| {
            let view = views.get(&id);
            (
                id.clone(),
                name,
                cover,
                view.map(|v| v.size).unwrap_or(0),
                view.and_then(|v| v.last_at),
                stages.get(&id).copied().unwrap_or(0),
            )
        })
        .filter(|r| r.3 >= 3 || named(&r.1))
        .collect();
    rows.sort_by(|a, b| {
        let an = if named(&a.1) { 0 } else { 1 };
        let bn = if named(&b.1) { 0 } else { 1 };
        an.cmp(&bn).then(b.3.cmp(&a.3))
    });
    rows.truncate(limit as usize);
    rows.into_iter()
        .map(|(id, name, cover, size, last, stage_count)| {
            json!({
                "id": id, "name": name, "size": size,
                "coverFaceId": cover, "stageCount": stage_count, "lastAt": last.unwrap_or(0),
            })
        })
        .collect()
}

async fn load_stage(state: &KernelState, owner: &str, stage_id: &str) -> Option<StageRow> {
    let owner_c = owner.to_string();
    let id_c = stage_id.to_string();
    state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&format!(
                "select * from photo_growth_stages where id = {} and owner_id = {}",
                q(&id_c),
                q(&owner_c)
            ))?;
            let mut rows = st.query_map([], StageRow::from_row)?;
            match rows.next() {
                Some(v) => Ok(Some(v?)),
                None => Ok(None),
            }
        })
        .await
        .unwrap_or(None)
}

fn qs(query: &serde_json::Map<String, Value>, key: &str) -> String {
    match query.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(v) => js_string(Some(v)),
        None => String::new(),
    }
}

fn err(req: &Request, e: ApiError) -> Response {
    error_response(&e, &request_id_of(req))
}

pub async fn persons(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let limit = js_num(query.get("limit"))
        .filter(|n| n.is_finite() && *n != 0.0)
        .unwrap_or(8.0)
        .clamp(1.0, 50.0)
        .trunc() as i64;
    let owner = crate::video::uid_of(&req);
    json_ok(json!({"items": list_persons(&state, &owner, limit).await}))
}

pub async fn items(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let owner = crate::video::uid_of(&req);
    let person = qs(&query, "person").trim().to_string();
    if person.is_empty() {
        return err(&req, ApiError::bad_request("person required"));
    }
    let cursor = qs(&query, "cursor");
    if !cursor.is_empty() && decode_cursor(&cursor).is_none() {
        return err(&req, ApiError::bad_request("invalid cursor"));
    }
    let gran = normalize_granularity(&qs(&query, "granularity"));
    let order = qs(&query, "order");
    let desc = order != "asc";
    let limit = js_num(query.get("limit"))
        .filter(|n| n.is_finite() && *n != 0.0)
        .unwrap_or(20.0)
        .clamp(1.0, 100.0)
        .trunc() as i64;
    let rebuilt = ensure_built(&state, &owner, &person, gran).await;
    let cur = decode_cursor(&cursor);
    let owner_c = owner.clone();
    let person_c = person.clone();
    let gran_c = gran.to_string();
    let rows: Vec<StageRow> = state
        .db
        .read(move |conn| {
            let mut where_sql = format!(
                "owner_id = {} and person_id = {} and granularity = {} and hidden = 0",
                q(&owner_c), q(&person_c), q(&gran_c)
            );
            if let Some((taken, id)) = &cur {
                if desc {
                    where_sql.push_str(&format!(
                        " and (start_at < {taken} or (start_at = {taken} and id > {}))",
                        q(id)
                    ));
                } else {
                    where_sql.push_str(&format!(
                        " and (start_at > {taken} or (start_at = {taken} and id > {}))",
                        q(id)
                    ));
                }
            }
            let sql = format!(
                "select * from photo_growth_stages where {where_sql} order by start_at {}, id asc limit {}",
                if desc { "desc" } else { "asc" },
                limit + 1
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], StageRow::from_row)?;
            let mut out = Vec::new();
            for v in mapped {
                out.push(v?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let page: Vec<StageRow> = rows.iter().take(limit as usize).cloned().collect();
    let last = page.last().cloned();
    // sizes
    let mut by_id: HashMap<String, (Option<i64>, Option<i64>)> = HashMap::new();
    let mut by_path: HashMap<String, (Option<i64>, Option<i64>)> = HashMap::new();
    let ids: Vec<String> = page
        .iter()
        .filter_map(|r| r.cover_asset_id.clone())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let paths: Vec<String> = page
        .iter()
        .filter_map(|r| r.secondary_path.clone())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if !ids.is_empty() || !paths.is_empty() {
        let ids_c = ids.clone();
        let paths_c = paths.clone();
        let (id_rows, path_rows) = state
            .db
            .read(move |conn| {
                let mut id_out = Vec::new();
                if !ids_c.is_empty() {
                    let list = ids_c.iter().map(|x| q(x)).collect::<Vec<_>>().join(", ");
                    let sql = format!(
                        "select i.id, coalesce(i.width,(select max(f.img_width) from photo_faces f where f.photo_id=i.id)),
                                coalesce(i.height,(select max(f.img_height) from photo_faces f where f.photo_id=i.id))
                           from photo_items i where i.id in ({list})"
                    );
                    let mut st = conn.prepare(&sql)?;
                    let mapped = st.query_map([], |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                            r.get::<_, Option<i64>>(1)?,
                            r.get::<_, Option<i64>>(2)?,
                        ))
                    })?;
                    for v in mapped {
                        id_out.push(v?);
                    }
                }
                let mut path_out = Vec::new();
                if !paths_c.is_empty() {
                    let list = paths_c.iter().map(|x| q(x)).collect::<Vec<_>>().join(", ");
                    let sql = format!(
                        "select i.rel_path, coalesce(i.width,(select max(f.img_width) from photo_faces f where f.photo_id=i.id)),
                                coalesce(i.height,(select max(f.img_height) from photo_faces f where f.photo_id=i.id))
                           from photo_items i where i.rel_path in ({list})"
                    );
                    let mut st = conn.prepare(&sql)?;
                    let mapped = st.query_map([], |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                            r.get::<_, Option<i64>>(1)?,
                            r.get::<_, Option<i64>>(2)?,
                        ))
                    })?;
                    for v in mapped {
                        path_out.push(v?);
                    }
                }
                Ok((id_out, path_out))
            })
            .await
            .unwrap_or((Vec::new(), Vec::new()));
        for (id, w, h) in id_rows {
            by_id.insert(id, (w, h));
        }
        for (p, w, h) in path_rows {
            by_path.entry(p).or_insert((w, h));
        }
    }
    let _ = by_path;
    let stage_ids: Vec<String> = page.iter().map(|r| r.id.clone()).collect();
    let extras = load_stage_extras(&state, &owner, &stage_ids).await;
    let owner_c = owner.clone();
    let person_c = person.clone();
    let gran_c = gran.to_string();
    let (summary_agg, person_name): ((i64, i64, i64, i64, i64), Option<String>) = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select count(*), count(distinct case when place_key <> 'unknown' then place_key end),
                        coalesce(sum(photo_count),0), coalesce(min(start_at),0), coalesce(max(end_at),0)
                   from photo_growth_stages where owner_id = {} and person_id = {}
                    and granularity = {} and hidden = 0",
                q(&owner_c), q(&person_c), q(&gran_c)
            );
            let agg: (i64, i64, i64, i64, i64) = conn.query_row(&sql, [], |r| {
                Ok((
                    r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                ))
            })?;
            let name: Option<String> = conn
                .query_row(
                    &format!("select name from photo_face_clusters where id = {}", q(&person_c)),
                    [],
                    |r| r.get::<_, Option<String>>(0),
                )
                .unwrap_or(None);
            Ok((agg, name))
        })
        .await
        .unwrap_or(((0, 0, 0, 0, 0), None));
    let items_final: Vec<Value> = page
        .iter()
        .map(|r| {
            let cover = r
                .cover_asset_id
                .as_ref()
                .and_then(|id| by_id.get(id).copied());
            let secondary = r
                .secondary_path
                .as_ref()
                .and_then(|p| by_path.get(p).copied());
            stage_json(
                r,
                cover,
                secondary,
                extras.get(&r.id).cloned().unwrap_or_default(),
            )
        })
        .collect();
    let next_cursor = if rows.len() as i64 > limit {
        last.as_ref().map(|l| encode_cursor(l.start_at, &l.id))
    } else {
        None
    };
    json_ok(json!({
        "items": items_final,
        "nextCursor": next_cursor,
        "summary": {
            "personId": person,
            "personName": person_name,
            "stageCount": summary_agg.0,
            "cityCount": summary_agg.1,
            "photoCount": summary_agg.2,
            "firstAt": summary_agg.3,
            "lastAt": summary_agg.4,
            "granularity": gran,
            "rebuilt": rebuilt,
        },
    }))
}

async fn load_stage_extras(
    state: &KernelState,
    owner: &str,
    stage_ids: &[String],
) -> HashMap<String, Vec<String>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    if stage_ids.is_empty() {
        return out;
    }
    let owner_c = owner.to_string();
    let list = stage_ids
        .iter()
        .map(|s| q(s))
        .collect::<Vec<_>>()
        .join(", ");
    let rows: Vec<(String, String)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select a.stage_id, i.rel_path
                   from photo_growth_stage_assets a
                   join photo_items i on i.id = a.asset_id
                   join photo_growth_stages s on s.id = a.stage_id
                   left join photo_items c on c.id = s.cover_asset_id
                  where a.stage_id in ({list}) and a.rank between 2 and 6
                    and {} and coalesce(i.media_kind, 'image') <> 'video'
                    and (coalesce(c.width,0) > coalesce(c.height,0)) = (coalesce(i.width,0) > coalesce(i.height,0))
                  order by a.stage_id, a.rank",
                not_trashed("i", &owner_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                ))
            })?;
            let mut out = Vec::new();
            for v in mapped {
                out.push(v?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    for (sid, path) in rows {
        let e = out.entry(sid).or_default();
        if e.len() < 2 && !path.is_empty() && !e.contains(&path) {
            e.push(path);
        }
    }
    out
}

pub async fn stage_photos(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let owner = crate::video::uid_of(&req);
    let stage_id = qs(&query, "stageId");
    let Some(stage) = load_stage(&state, &owner, &stage_id).await else {
        return err(&req, ApiError::bad_request("stage not found"));
    };
    let cursor = qs(&query, "cursor");
    if !cursor.is_empty() && decode_cursor(&cursor).is_none() {
        return err(&req, ApiError::bad_request("invalid cursor"));
    }
    let cur = decode_cursor(&cursor);
    let limit = js_num(query.get("limit"))
        .filter(|n| n.is_finite() && *n != 0.0)
        .unwrap_or(60.0)
        .clamp(1.0, 200.0)
        .trunc() as i64;
    let owner_c = owner.clone();
    let person_c = stage.person_id.clone();
    let start_at = stage.start_at;
    let end_at = stage.end_at;
    let cur_c = cur.clone();
    let rows: Vec<Value> = state
        .db
        .read(move |conn| {
            let mut where_sql = format!(
                "{} and {} and i.taken_at between {start_at} and {end_at}
                 and exists (select 1 from photo_faces f where f.photo_id = i.id and f.cluster_id = {})",
                not_trashed("i", &owner_c),
                owner_scope("i", &owner_c),
                q(&person_c)
            );
            if let Some((taken, id)) = &cur_c {
                where_sql.push_str(&format!(
                    " and (i.taken_at > {taken} or (i.taken_at = {taken} and i.id > {}))",
                    q(id)
                ));
            }
            let sql = format!(
                "select i.*, {} as user_favorite from photo_items i where {where_sql}
                  order by i.taken_at asc, i.id asc limit {}",
                favorite_expr("i", &owner_c),
                limit + 1
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], item_from_row)?;
            let mut out = Vec::new();
            for v in mapped {
                out.push(v?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let page_len = rows.len().min(limit as usize);
    let page: Vec<Value> = rows[..page_len].to_vec();
    let last = page.last().cloned();
    let next_cursor = if rows.len() as i64 > limit {
        last.map(|l| {
            encode_cursor(
                l.get("takenAt").and_then(|v| v.as_i64()).unwrap_or(0),
                l.get("id").and_then(|v| v.as_str()).unwrap_or(""),
            )
        })
    } else {
        None
    };
    let owner_c = owner.clone();
    let person_c = stage.person_id.clone();
    let total: i64 = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select count(*) from photo_items i
                  where {} and {} and i.taken_at between {start_at} and {end_at}
                    and exists (select 1 from photo_faces f where f.photo_id = i.id and f.cluster_id = {})",
                not_trashed("i", &owner_c),
                owner_scope("i", &owner_c),
                q(&person_c)
            );
            let n: i64 = conn.query_row(&sql, [], |r| {
                Ok(r.get::<_, Option<i64>>(0)?.unwrap_or(0))
            })?;
            Ok(n)
        })
        .await
        .unwrap_or(0);
    json_ok(json!({
        "items": page,
        "nextCursor": next_cursor,
        "total": total,
        "stage": stage_json(&stage, None, None, Vec::new()),
    }))
}

pub async fn stage_photos_batch(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let owner = crate::video::uid_of(&req);
    let ids: Vec<String> = qs(&query, "stageIds")
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if ids.is_empty() {
        return err(&req, ApiError::bad_request("stageIds required"));
    }
    if ids.len() > 10 {
        return err(&req, ApiError::bad_request("at most 10 stages per batch"));
    }
    let per_stage = js_num(query.get("limit"))
        .filter(|n| n.is_finite() && *n != 0.0)
        .unwrap_or(8.0)
        .clamp(1.0, 12.0)
        .trunc() as i64;
    let mut uniq = Vec::new();
    let mut seen = HashSet::new();
    for id in ids {
        if seen.insert(id.clone()) {
            uniq.push(id);
        }
    }
    let owner_c = owner.clone();
    let id_list = uniq.iter().map(|s| q(s)).collect::<Vec<_>>().join(", ");
    let id_list_c = id_list.clone();
    let stages: Vec<StageRow> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select * from photo_growth_stages where owner_id = {} and hidden = 0 and id in ({id_list_c})",
                q(&owner_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], StageRow::from_row)?;
            let mut out = Vec::new();
            for v in mapped {
                out.push(v?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let stage_by_id: HashMap<String, StageRow> =
        stages.into_iter().map(|s| (s.id.clone(), s)).collect();
    let owner_c = owner.clone();
    let id_list_c = id_list.clone();
    let rows: Vec<(Value, String, String)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select a.stage_id, a.rank, i.*, {} as user_favorite
                   from photo_growth_stage_assets a
                   join photo_items i on i.id = a.asset_id
                  where a.stage_id in ({id_list_c}) and {} and coalesce(i.media_kind, 'image') <> 'video'
                  order by a.stage_id asc, a.rank asc",
                favorite_expr("i", &owner_c),
                not_trashed("i", &owner_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                let sid: String = r.get::<_, Option<String>>(0)?.unwrap_or_default();
                let item = item_from_row(r)?;
                let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let path = item.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
                Ok((item, sid, id, path))
            })?;
            let mut out = Vec::new();
            for v in mapped {
                let (item, sid, id, path) = v?;
                out.push((item, sid, format!("{id}|{path}")));
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    // 保留原始 id/path 信息用于去重
    let mut by_stage: HashMap<String, Vec<Value>> = HashMap::new();
    for (item, sid, _key) in rows {
        by_stage.entry(sid).or_default().push(item);
    }
    let mut out = Vec::new();
    for id in uniq {
        let Some(stage) = stage_by_id.get(&id) else {
            continue;
        };
        let pool = by_stage.remove(&id).unwrap_or_default();
        let mut picked: Vec<Value> = Vec::new();
        let mut used_ids: HashSet<String> = HashSet::new();
        let mut used_paths: HashSet<String> = HashSet::new();
        let mut push = |item: &Value, picked: &mut Vec<Value>| {
            if picked.len() as i64 >= per_stage {
                return;
            }
            let iid = item.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let path = item.get("path").and_then(|v| v.as_str()).unwrap_or("");
            if used_ids.contains(iid) || used_paths.contains(path) {
                return;
            }
            used_ids.insert(iid.to_string());
            used_paths.insert(path.to_string());
            picked.push(item.clone());
        };
        let cover = pool
            .iter()
            .find(|r| {
                stage
                    .cover_asset_id
                    .as_ref()
                    .map(|c| Some(c.as_str()) == r.get("id").and_then(|v| v.as_str()))
                    .unwrap_or(false)
            })
            .or_else(|| {
                pool.iter().find(|r| {
                    r.get("path").and_then(|v| v.as_str()) == Some(stage.cover_path.as_str())
                })
            });
        if let Some(c) = cover {
            push(c, &mut picked);
        }
        if let Some(sp) = &stage.secondary_path {
            if let Some(s) = pool
                .iter()
                .find(|r| r.get("path").and_then(|v| v.as_str()) == Some(sp.as_str()))
            {
                push(s, &mut picked);
            }
        }
        for r in &pool {
            push(r, &mut picked);
        }
        // 时段补齐
        if picked.len() as i64 >= per_stage {
            // skip
        }
        out.push(json!({
            "stageId": id,
            "items": picked,
            "total": stage.photo_count,
        }));
    }
    json_ok(json!({"items": out}))
}

pub async fn stage_candidates(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let owner = crate::video::uid_of(&req);
    let stage_id = qs(&query, "stageId");
    let Some(stage) = load_stage(&state, &owner, &stage_id).await else {
        return err(&req, ApiError::bad_request("stage not found"));
    };
    let stage_id_c = stage.id.clone();
    let cover_id = stage.cover_asset_id.clone().unwrap_or_default();
    let rows: Vec<(String, f64, String)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select asset_id, score, reason_json from photo_growth_stage_assets
                  where stage_id = {} and asset_id <> {} order by rank asc limit 3",
                q(&stage_id_c),
                q(&cover_id)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<f64>>(1)?.unwrap_or(0.0),
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                ))
            })?;
            let mut out = Vec::new();
            for v in mapped {
                out.push(v?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    if rows.is_empty() {
        return json_ok(json!({"items": []}));
    }
    let ids: Vec<String> = rows.iter().map(|r| r.0.clone()).collect();
    let list = ids.iter().map(|s| q(s)).collect::<Vec<_>>().join(", ");
    let paths: HashMap<String, String> = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&format!(
                "select id, rel_path from photo_items where id in ({list})"
            ))?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                ))
            })?;
            let mut out = HashMap::new();
            for v in mapped {
                let (id, p) = v?;
                out.insert(id, p);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let items: Vec<Value> = rows
        .into_iter()
        .filter_map(|(aid, score, reason_json)| {
            let path = paths.get(&aid).cloned().unwrap_or_default();
            if path.is_empty() {
                return None;
            }
            let grade = serde_json::from_str::<Value>(&reason_json)
                .ok()
                .and_then(|v| {
                    v.get("grade")
                        .and_then(|g| g.as_str())
                        .map(|s| s.to_string())
                })
                .unwrap_or_default();
            Some(json!({"assetId": aid, "path": path, "score": score, "reason": grade}))
        })
        .collect();
    json_ok(json!({"items": items}))
}

pub async fn stage_repin(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let owner = crate::video::uid_of(&req);
    let stage_id = match body.get("stageId") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(v) => js_string(Some(v)),
    };
    let Some(stage) = load_stage(&state, &owner, &stage_id).await else {
        return err(&req, ApiError::bad_request("stage not found"));
    };
    let asset_id = match body.get("assetId") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(v) => js_string(Some(v)),
    };
    let owner_c = owner.clone();
    let aid_c = asset_id.clone();
    let person_c = stage.person_id.clone();
    let start_at = stage.start_at;
    let end_at = stage.end_at;
    let rel_path: Option<String> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select i.rel_path from photo_items i
                  where i.id = {} and {} and {}
                    and i.taken_at between {start_at} and {end_at}
                    and exists (select 1 from photo_faces f where f.photo_id = i.id and f.cluster_id = {})",
                q(&aid_c),
                not_trashed("i", &owner_c),
                owner_scope("i", &owner_c),
                q(&person_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mut rows = st.query_map([], |r| r.get::<_, Option<String>>(0))?;
            match rows.next() {
                Some(v) => Ok(v?.map(Some).unwrap_or(Some(String::new()))),
                None => Ok(None),
            }
        })
        .await
        .unwrap_or(None);
    let Some(path) = rel_path else {
        return err(&req, ApiError::bad_request("asset not in stage"));
    };
    let owner_c = owner.clone();
    let stage_id_c = stage.id.clone();
    let aid_c = asset_id.clone();
    let now = now_sec();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                &format!(
                    "update photo_growth_stages set cover_asset_id = {}, cover_path = {}, locked = 1, updated_at = {now}
                      where id = {} and owner_id = {}",
                    q(&aid_c), q(&path), q(&stage_id_c), q(&owner_c)
                ),
                [],
            )?;
            Ok(())
        })
        .await;
    let updated = load_stage(&state, &owner, &stage.id).await;
    json_ok(json!({"stage": updated.map(|r| stage_json(&r, None, None, Vec::new()))}))
}

pub async fn rebuild(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let owner = crate::video::uid_of(&req);
    let person = match body.get("person") {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Null) | None => String::new(),
        Some(v) => js_string(Some(v)).trim().to_string(),
    };
    if person.is_empty() {
        return err(&req, ApiError::bad_request("person required"));
    }
    let gran = match body.get("granularity") {
        Some(Value::String(s)) => normalize_granularity(s),
        Some(Value::Null) | None => "auto",
        Some(v) => normalize_granularity(&js_string(Some(v))),
    };
    let result = rebuild_track(&state, &owner, &person, gran).await;
    json_ok(result)
}

// 未使用但在部分分支需要的辅助（保持与 util 引入一致）
#[allow(dead_code)]
fn _helpers() -> (String, usize) {
    (new_id(), unique_ids(None, 0).len())
}

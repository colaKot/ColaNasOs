//! photo 记忆 10 路由（对齐 `photo/memories.ts` + `photo/cover.ts`）：
//! 一日一帧 / 人生章节 / 票夹 / 年度记录 / 记忆（候选/已确认/已忽略）+ 落库操作。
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
use regex_automata::meta::Regex;
use regex_automata::util::syntax;
use serde_json::{Map, Value, json};

use super::geo::describe_place;
use super::state::not_trashed;
use super::util::{days_from_civil, js_num, local_utc_offset, new_id, now_sec, q, ymd_dashed};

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

/// JS `Number(v) || def`：非有限或 0 → 默认值。
fn num_or(v: Option<&Value>, def: f64) -> f64 {
    match js_num(v) {
        Some(n) if n.is_finite() && n != 0.0 => n,
        _ => def,
    }
}

#[derive(Clone)]
struct PhotoRow {
    id: String,
    rel_path: String,
    taken_at: i64,
    geohash5: String,
    latitude: Option<f64>,
    longitude: Option<f64>,
    camera: String,
    width: Option<i64>,
    height: Option<i64>,
    media_kind: String,
    duration_ms: i64,
    live_kind: String,
}

/// 本地时区 `YYYY-MM-DD`。
fn day_of(epoch_sec: i64, offset: i64) -> String {
    ymd_dashed(epoch_sec, offset)
}

/// 本地年份。
fn year_of(epoch_sec: i64, offset: i64) -> i64 {
    super::util::ymd_local(epoch_sec, offset).0
}

/// 本地时区某年 [from, to) 的 epoch 秒（对齐 `yearRange`：`new Date(year,0,1)` 本地零点）。
fn year_range(year: i64, offset: i64) -> (i64, i64) {
    let from = days_from_civil(year, 1, 1) * 86_400 - offset;
    let to = days_from_civil(year + 1, 1, 1) * 86_400 - offset;
    (from, to)
}

async fn local_year_now(state: &KernelState, offset: i64) -> i64 {
    let _ = state;
    year_of(now_sec(), offset)
}

async fn photos_between(
    state: &KernelState,
    from: i64,
    to: i64,
    limit: i64,
    uid: &str,
) -> Vec<PhotoRow> {
    let uid_c = uid.to_string();
    state
        .db
        .read(move |conn| {
            let uid_q = q(&uid_c);
            let sql = format!(
                "select id, rel_path, taken_at, geohash5, latitude, longitude, camera, width, height,
                        media_kind, duration_ms, live_kind
                   from photo_items
                  where {} and taken_at >= {from} and taken_at < {to}
                    and ('{uid_c}' = '' or library_id in (select id from photo_library_scope where owner_id = {uid_q}))
                  order by taken_at asc
                  limit {limit}",
                not_trashed("photo_items", &uid_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok(PhotoRow {
                    id: r.get::<_, String>(0)?,
                    rel_path: r.get::<_, String>(1).unwrap_or_default(),
                    taken_at: r.get::<_, i64>(2).unwrap_or(0),
                    geohash5: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    latitude: r.get::<_, Option<f64>>(4)?,
                    longitude: r.get::<_, Option<f64>>(5)?,
                    camera: r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                    width: r.get::<_, Option<i64>>(7)?,
                    height: r.get::<_, Option<i64>>(8)?,
                    media_kind: r
                        .get::<_, Option<String>>(9)?
                        .unwrap_or_else(|| "image".to_string()),
                    duration_ms: r.get::<_, Option<i64>>(10)?.unwrap_or(0),
                    live_kind: r.get::<_, Option<String>>(11)?.unwrap_or_default(),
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

struct Labels {
    scenes: HashMap<String, Vec<String>>,
    activities: HashMap<String, Vec<String>>,
    people: HashMap<String, Vec<String>>,
}

async fn labels_of(state: &KernelState, ids: &[String]) -> Labels {
    let mut scenes: HashMap<String, Vec<String>> = HashMap::new();
    let mut activities: HashMap<String, Vec<String>> = HashMap::new();
    let mut people: HashMap<String, Vec<String>> = HashMap::new();
    if ids.is_empty() {
        return Labels {
            scenes,
            activities,
            people,
        };
    }
    for chunk in ids.chunks(500) {
        let list = super::util::in_list(chunk);
        let ids_c = list.clone();
        let l = state
            .db
            .read(move |conn| {
                let mut sc: Vec<(String, String)> = Vec::new();
                let mut st =
                    conn.prepare(&format!("select photo_id, label from photo_scenes where photo_id in {ids_c}"))?;
                let mapped = st.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0).unwrap_or_default(),
                        r.get::<_, String>(1).unwrap_or_default(),
                    ))
                })?;
                for r in mapped {
                    sc.push(r?);
                }
                let mut ac: Vec<(String, String)> = Vec::new();
                let mut st = conn.prepare(&format!(
                    "select photo_id, label from photo_activities where photo_id in {ids_c} order by score desc"
                ))?;
                let mapped = st.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0).unwrap_or_default(),
                        r.get::<_, String>(1).unwrap_or_default(),
                    ))
                })?;
                for r in mapped {
                    ac.push(r?);
                }
                let mut pe: Vec<(String, String)> = Vec::new();
                let mut st = conn.prepare(&format!(
                    "select distinct f.photo_id, c.name
                       from photo_faces f
                       join photo_face_clusters c on c.id = f.cluster_id
                      where f.photo_id in {ids_c} and c.name is not null and c.name <> ''
                      limit 2000"
                ))?;
                let mapped = st.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0).unwrap_or_default(),
                        r.get::<_, String>(1).unwrap_or_default(),
                    ))
                })?;
                for r in mapped {
                    pe.push(r?);
                }
                Ok((sc, ac, pe))
            })
            .await
            .unwrap_or_default();
        for (pid, label) in l.0 {
            scenes.entry(pid).or_default().push(label);
        }
        for (pid, label) in l.1 {
            let arr = activities.entry(pid).or_default();
            if arr.len() < 4 {
                arr.push(label);
            }
        }
        for (pid, name) in l.2 {
            let arr = people.entry(pid).or_default();
            if !arr.contains(&name) {
                arr.push(name);
            }
        }
    }
    Labels {
        scenes,
        activities,
        people,
    }
}

fn get_labels<'a>(m: &'a HashMap<String, Vec<String>>, id: &str) -> &'a [String] {
    m.get(id).map(|v| v.as_slice()).unwrap_or(&[])
}

fn basename_lower(p: &str) -> String {
    p.rsplit('/').next().unwrap_or("").to_lowercase()
}

fn is_doc_name(filename: &str) -> bool {
    if filename.contains("screenshot") || filename.contains("截图") || filename.contains("scan") {
        return true;
    }
    // /img_20\d{6}_\d{6}\.png/
    if let Some(idx) = filename.find("img_20") {
        let rest = &filename[idx + 5..];
        let b: Vec<char> = rest.chars().collect();
        if b.len() >= 6 + 1 + 6 + 4 {
            let d1 = &b[0..6];
            if d1.iter().all(|c| c.is_ascii_digit()) && b[6] == '_' {
                let d2 = &b[7..13];
                if d2.iter().all(|c| c.is_ascii_digit()) && &b[13..17] == ['.', 'p', 'n', 'g'] {
                    return true;
                }
            }
        }
    }
    false
}

/// JS `parseInt(s.slice(-4), 16)`：取前导合法十六进制位，无则 NaN。
fn parse_hex_suffix(id: &str) -> Option<i64> {
    let n = id.chars().count();
    let tail: String = id.chars().skip(n.saturating_sub(4)).collect();
    let mut acc: i64 = 0;
    let mut any = false;
    for c in tail.chars() {
        if let Some(d) = c.to_digit(16) {
            acc = acc * 16 + d as i64;
            any = true;
        } else {
            // 前导空白 / 正负号在 JS parseInt 里允许；其余字符即停止
            if !any && (c.is_whitespace() || c == '+' || c == '-') {
                continue;
            }
            break;
        }
    }
    if any { Some(acc % 100) } else { None }
}

fn score_of(
    r: &PhotoRow,
    scenes: &[String],
    activities: &[String],
    people: &[String],
    day_count: i64,
) -> f64 {
    let filename = basename_lower(&r.rel_path);
    let is_doc = is_doc_name(&filename);
    let mut score = 0.0f64;
    if !scenes.is_empty() {
        score += 3.0;
    }
    if !activities.is_empty() {
        score += 2.0;
    }
    if !people.is_empty() {
        score += 2.0 + (people.len().min(2) as f64);
    }
    if is_doc {
        score -= 4.0;
    }
    score += (day_count as f64 / 40.0).min(3.0);
    if let Some(h) = parse_hex_suffix(&r.id) {
        score += h as f64 / 1000.0;
    }
    (score * 1000.0).round() / 1000.0
}

fn caption_of(scenes: &[String], activities: &[String], people: &[String]) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if !scenes.is_empty() {
        parts.push(&scenes[0]);
    }
    if !activities.is_empty() {
        parts.push(&activities[0]);
    }
    if parts.is_empty() && people.is_empty() {
        return String::new();
    }
    let joined = parts.join(" · ");
    if people.is_empty() {
        joined
    } else {
        format!("{}，与 {}", joined, people.join("、"))
    }
}

// ---------------------------------------------------------------------------
// coverRanker（对齐 photo/cover.ts：6 级优先序）
// ---------------------------------------------------------------------------

struct CoverRanker {
    face_n: HashMap<String, i64>,
    any_face: HashSet<String>,
    landscape: HashSet<String>,
}

impl CoverRanker {
    fn score_of(&self, id: &str) -> i64 {
        let face_n = self.face_n.get(id).copied().unwrap_or(0);
        let has_any = self.any_face.contains(id);
        let land = self.landscape.contains(id);
        cover_score(face_n, has_any, land)
    }
}

fn cover_score(face_n: i64, has_any_face: bool, landscape: bool) -> i64 {
    let rank = if face_n > 0 {
        if landscape { 1 } else { 2 }
    } else if has_any_face {
        if landscape { 3 } else { 4 }
    } else if landscape {
        5
    } else {
        6
    };
    7 - rank
}

fn is_landscape(w: Option<i64>, h: Option<i64>) -> bool {
    let a = w.unwrap_or(0);
    let b = h.unwrap_or(0);
    a > 0 && b > 0 && a > b
}

async fn cover_ranker(state: &KernelState, ids: &[String]) -> CoverRanker {
    // topFacePresence：前 5 大簇在每张照片里出现的簇数（截到 5）
    let mut face_n: HashMap<String, i64> = HashMap::new();
    let top: Vec<String> = state
        .db
        .read(|conn| {
            let mut st =
                conn.prepare("select id from photo_face_clusters order by size desc limit 5")?;
            let mapped = st.query_map([], |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    if !top.is_empty() {
        let list = super::util::in_list(&top);
        let rows: Vec<(String, i64)> = state
            .db
            .read(move |conn| {
                let mut st = conn.prepare(&format!(
                    "select photo_id, count(distinct cluster_id) as n
                       from photo_faces
                      where cluster_id in {list}
                      group by photo_id"
                ))?;
                let mapped = st.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0).unwrap_or_default(),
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
        for (pid, n) in rows {
            face_n.insert(pid, n.min(5));
        }
    }
    // anyFacePresence(ids)：400 一批
    let mut any_face: HashSet<String> = HashSet::new();
    for chunk in ids.chunks(400) {
        let list = super::util::in_list(chunk);
        let rows: Vec<String> = state
            .db
            .read(move |conn| {
                let mut st = conn.prepare(&format!(
                    "select distinct photo_id from photo_faces where photo_id in {list}"
                ))?;
                let mapped = st.query_map([], |r| r.get::<_, String>(0))?;
                let mut out = Vec::new();
                for r in mapped {
                    out.push(r?);
                }
                Ok(out)
            })
            .await
            .unwrap_or_default();
        for id in rows {
            any_face.insert(id);
        }
    }
    // 横竖屏
    let mut landscape: HashSet<String> = HashSet::new();
    for chunk in ids.chunks(400) {
        let list = super::util::in_list(chunk);
        let rows: Vec<(String, Option<i64>, Option<i64>)> = state
            .db
            .read(move |conn| {
                let mut st = conn.prepare(&format!(
                    "select id, width, height from photo_items where id in {list}"
                ))?;
                let mapped = st.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0).unwrap_or_default(),
                        r.get::<_, Option<i64>>(1)?,
                        r.get::<_, Option<i64>>(2)?,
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
        for (id, w, h) in rows {
            if is_landscape(w, h) {
                landscape.insert(id);
            }
        }
    }
    CoverRanker {
        face_n,
        any_face,
        landscape,
    }
}

// ---------------------------------------------------------------------------
// GET /api/v1/photo/memories/day-frames
// ---------------------------------------------------------------------------

pub async fn day_frames(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let days = num_or(query.get("days"), 30.0).max(1.0).min(365.0).trunc() as i64;
    let uid = crate::video::uid_of(&req);
    let offset = local_utc_offset(&state).await;
    let now = now_sec();
    let rows = photos_between(&state, now - days * 86_400, now + 86_400, 6000, &uid).await;
    if rows.is_empty() {
        return json_ok(json!({"items": []}));
    }
    let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
    let labels = labels_of(&state, &ids).await;
    let mut by_day: Vec<(String, Vec<usize>)> = Vec::new();
    let mut day_idx: HashMap<String, usize> = HashMap::new();
    for (i, r) in rows.iter().enumerate() {
        let day = day_of(r.taken_at, offset);
        if let Some(&pos) = day_idx.get(&day) {
            by_day[pos].1.push(i);
        } else {
            day_idx.insert(day.clone(), by_day.len());
            by_day.push((day, vec![i]));
        }
    }
    let mut items: Vec<Value> = Vec::new();
    for (day, list_idx) in &by_day {
        let mut best: Option<(usize, f64)> = None;
        for &i in list_idx {
            let r = &rows[i];
            let scenes = get_labels(&labels.scenes, &r.id);
            let acts = get_labels(&labels.activities, &r.id);
            let people = get_labels(&labels.people, &r.id);
            let sc = score_of(r, scenes, acts, people, list_idx.len() as i64);
            if best.is_none() || sc > best.unwrap().1 {
                best = Some((i, sc));
            }
        }
        let Some((bi, bscore)) = best else { continue };
        let row = &rows[bi];
        let scenes: Vec<String> = get_labels(&labels.scenes, &row.id).to_vec();
        let acts: Vec<String> = get_labels(&labels.activities, &row.id).to_vec();
        let people: Vec<String> = get_labels(&labels.people, &row.id).to_vec();
        items.push(json!({
            "date": day,
            "photoId": row.id,
            "path": row.rel_path,
            "takenAt": row.taken_at,
            "score": jn(bscore),
            "caption": caption_of(&scenes, &acts, &people),
            "scenes": scenes,
            "activities": acts,
            "people": people,
            "dayPhotoCount": list_idx.len() as i64,
        }));
    }
    items.sort_by(|a, b| {
        let da = a.get("date").and_then(|v| v.as_str()).unwrap_or("");
        let db = b.get("date").and_then(|v| v.as_str()).unwrap_or("");
        if da < db {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Less
        }
    });
    json_ok(json!({"items": items}))
}

fn jn(x: f64) -> Value {
    if x.is_finite() && x.fract() == 0.0 && x.abs() < 9_007_199_254_740_992.0 {
        json!(x as i64)
    } else {
        json!(x)
    }
}

fn pick_ref(row: &PhotoRow) -> Value {
    json!({
        "id": row.id,
        "path": row.rel_path,
        "takenAt": row.taken_at,
        "mediaKind": if row.media_kind.is_empty() { "image" } else { &row.media_kind },
        "durationMs": row.duration_ms,
        "liveKind": row.live_kind,
    })
}

fn top_labels_list(m: &[(String, i64)], n: usize) -> Vec<String> {
    let mut v = m.to_vec();
    v.sort_by(|a, b| b.1.cmp(&a.1));
    v.into_iter().take(n).map(|(label, _)| label).collect()
}

/// 用有序统计表累加 label（对齐 JS Map 的插入序）。
fn bump_list(list: &mut Vec<(String, i64)>, key: &str) {
    if let Some(pos) = list.iter().position(|(k, _)| k == key) {
        list[pos].1 += 1;
    } else {
        list.push((key.to_string(), 1));
    }
}

fn bump_map(map: &mut HashMap<String, i64>, key: &str) {
    *map.entry(key.to_string()).or_insert(0) += 1;
}

// ---------------------------------------------------------------------------
// GET /api/v1/photo/memories/chapters
// ---------------------------------------------------------------------------

pub async fn chapters(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let locale = qs(&query, "locale");
    let uid = crate::video::uid_of(&req);
    let offset = local_utc_offset(&state).await;
    let year = match num_or(query.get("year"), 0.0) {
        y if y != 0.0 => y.trunc() as i64,
        _ => local_year_now(&state, offset).await,
    };
    let limit_days = num_or(query.get("limitDays"), 366.0)
        .max(1.0)
        .min(366.0)
        .trunc() as i64;
    let (from, to) = year_range(year, offset);
    let rows = photos_between(&state, from, to, 20000, &uid).await;
    let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
    let labels = labels_of(&state, &ids).await;
    let cover_of = Arc::new(cover_ranker(&state, &ids).await);

    let mut by_day: Vec<(String, Vec<usize>)> = Vec::new();
    let mut day_idx: HashMap<String, usize> = HashMap::new();
    for (i, r) in rows.iter().enumerate() {
        let day = day_of(r.taken_at, offset);
        if let Some(&pos) = day_idx.get(&day) {
            by_day[pos].1.push(i);
        } else {
            day_idx.insert(day.clone(), by_day.len());
            by_day.push((day, vec![i]));
        }
    }
    by_day.sort_by(|a, b| {
        if a.0 < b.0 {
            std::cmp::Ordering::Less
        } else {
            std::cmp::Ordering::Greater
        }
    });
    let mut days_out: Vec<Value> = Vec::new();
    for (day, list_idx) in &by_day {
        if days_out.len() as i64 >= limit_days {
            break;
        }
        let mut scored: Vec<(usize, f64)> = list_idx
            .iter()
            .map(|&i| {
                let r = &rows[i];
                let sc = score_of(
                    r,
                    get_labels(&labels.scenes, &r.id),
                    get_labels(&labels.activities, &r.id),
                    get_labels(&labels.people, &r.id),
                    list_idx.len() as i64,
                );
                (i, sc)
            })
            .collect();
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let mut best: Vec<(usize, f64, i64)> = scored
            .iter()
            .map(|&(i, sc)| (i, sc, cover_of.score_of(&rows[i].id)))
            .collect();
        best.sort_by(|a, b| {
            b.2.cmp(&a.2)
                .then(b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal))
        });
        let cover_idx = best[0].0;
        let cover = &rows[cover_idx];
        let picks: Vec<Value> = scored
            .iter()
            .take(7)
            .map(|&(i, _)| pick_ref(&rows[i]))
            .collect();

        // 地点：按当天出现最多的 geohash5 取最近地名（最多试 4 个格）
        let mut cell_counts: Vec<(String, i64)> = Vec::new();
        for &i in list_idx {
            let gh = rows[i].geohash5.trim();
            if gh.is_empty() {
                continue;
            }
            bump_list(&mut cell_counts, gh);
        }
        let mut cell_sorted = cell_counts.clone();
        cell_sorted.sort_by(|a, b| b.1.cmp(&a.1));
        let mut place = String::new();
        for (cell, _) in cell_sorted.iter().take(4) {
            let sample = list_idx
                .iter()
                .map(|&i| &rows[i])
                .find(|r| r.geohash5 == *cell);
            let Some(sample) = sample else { continue };
            place = describe_place(
                &sample.geohash5,
                sample.latitude,
                sample.longitude,
                if locale.is_empty() {
                    None
                } else {
                    Some(locale.as_str())
                },
            );
            if !place.is_empty() {
                break;
            }
        }

        let mut scene_counts: Vec<(String, i64)> = Vec::new();
        let mut act_counts: Vec<(String, i64)> = Vec::new();
        let mut people_seen: Vec<String> = Vec::new();
        for &i in list_idx {
            let r = &rows[i];
            for s in get_labels(&labels.scenes, &r.id) {
                bump_list(&mut scene_counts, s);
            }
            for a in get_labels(&labels.activities, &r.id) {
                bump_list(&mut act_counts, a);
            }
            for p in get_labels(&labels.people, &r.id) {
                if !people_seen.contains(p) {
                    people_seen.push(p.clone());
                }
            }
        }
        let scenes = top_labels_list(&scene_counts, 3);
        let activities = top_labels_list(&act_counts, 3);
        let people: Vec<String> = people_seen.into_iter().take(6).collect();
        let mut note_parts: Vec<String> = Vec::new();
        if !place.is_empty() {
            note_parts.push(format!("在{place}"));
        }
        if let Some(s) = scenes.first() {
            note_parts.push(format!("看到{s}"));
        }
        if let Some(a) = activities.first() {
            note_parts.push(format!("在{a}"));
        }
        if !people.is_empty() {
            note_parts.push(format!("同行：{}", people.join("、")));
        }
        let note = if note_parts.is_empty() {
            "这一天的影像还没有标签".to_string()
        } else {
            note_parts.join("，")
        };
        days_out.push(json!({
            "date": day,
            "photoCount": list_idx.len() as i64,
            "cover": pick_ref(cover),
            "coverScore": cover_of.score_of(&cover.id),
            "picks": picks,
            "place": place,
            "scenes": scenes,
            "activities": activities,
            "people": people,
            "note": note,
        }));
    }
    json_ok(json!({
        "year": year,
        "title": format!("{year} · 影像日记"),
        "totalPhotos": rows.len() as i64,
        "days": days_out,
    }))
}

// ---------------------------------------------------------------------------
// GET /api/v1/photo/memories/tickets
// ---------------------------------------------------------------------------

struct Rule {
    key: &'static str,
    label: &'static str,
    strong: &'static [&'static str],
    weak: &'static [&'static str],
}

const TICKET_RULES: &[Rule] = &[
    Rule {
        key: "train",
        label: "火车票",
        strong: &[
            "车次",
            "检票",
            "席别",
            "二等座",
            "一等座",
            "硬座",
            "硬卧",
            "软卧",
        ],
        weak: &["票价", "退票", "改签", "取票", "成人票", "铁路"],
    },
    Rule {
        key: "flight",
        label: "机票",
        strong: &["登机口", "登机牌", "值机", "经济舱", "公务舱", "航班"],
        weak: &["舱位", "机场", "起飞", "降落", "航空"],
    },
    Rule {
        key: "ticket",
        label: "门票 / 票据",
        strong: &["门票", "入场券", "影票", "取票码", "单程票", "索道票"],
        weak: &[],
    },
];

fn compile(pat: &str) -> Option<Regex> {
    Regex::builder()
        .syntax(syntax::Config::new())
        .build(pat)
        .ok()
}

fn cap1(text: &str, re: &Option<Regex>, group: usize) -> String {
    let Some(re) = re else { return String::new() };
    let mut caps = re.create_captures();
    re.captures(text, &mut caps);
    match caps.get_group(group) {
        Some(sp) => text[sp.start..sp.end].to_string(),
        None => String::new(),
    }
}

fn norm_text(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && *c != '\u{3000}')
        .collect()
}

fn clean_station(raw: &str, suffix: &str) -> String {
    let mut core: Vec<char> = raw.chars().collect();
    if core.len() >= 4 && core.len() % 2 == 0 {
        let half = core.len() / 2;
        if core[..half] == core[half..] {
            core = core[half..].to_vec();
        }
    }
    if core.len() < 2 || core.len() > 3 {
        return String::new();
    }
    let core_s: String = core.into_iter().collect();
    if core_s
        .chars()
        .any(|c| "车线铁网接改经客观供安全中到本该台".contains(c))
    {
        return String::new();
    }
    format!("{core_s}{suffix}")
}

fn pad2(v: i64) -> String {
    format!("{v:02}")
}

/// 校验年月日是否为真实存在的日历日期（月份 1–12、当月合法天数、闰年 2 月）。
fn valid_ymd(y: i64, m: i64, d: i64) -> bool {
    if !(2000..=2100).contains(&y) || !(1..=12).contains(&m) || d < 1 {
        return false;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let max_d = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => return false,
    };
    d <= max_d
}

/// 从 OCR 文本里找第一个**合法**日期（`2026年1月5日` / `2026-06-18` / `2026.6.18` 等）。
///
/// 分隔符必须存在且逐位校验月份/日期，避免 `20260901` 这类连续数字被回溯成
/// `2026 年 0 月 9 日`（W-005）—— 找不到合法日期时调用方回退拍摄时间。
fn parse_ticket_ymd(text: &str, date_re: &Option<Regex>) -> Option<(i64, i64, i64)> {
    let re = date_re.as_ref()?;
    for caps in re.captures_iter(text) {
        let (Some(gy), Some(gm), Some(gd)) =
            (caps.get_group(1), caps.get_group(2), caps.get_group(3))
        else {
            continue;
        };
        let y: i64 = text[gy.start..gy.end].parse().unwrap_or(0);
        let m: i64 = text[gm.start..gm.end].parse().unwrap_or(0);
        let d: i64 = text[gd.start..gd.end].parse().unwrap_or(0);
        if valid_ymd(y, m, d) {
            return Some((y, m, d));
        }
    }
    None
}

pub async fn tickets(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let limit = num_or(query.get("limit"), 200.0)
        .max(1.0)
        .min(500.0)
        .trunc() as i64;
    let uid = crate::video::uid_of(&req);
    let offset = local_utc_offset(&state).await;
    let uid_c = uid.clone();
    let rows_res: Result<Vec<(String, String, i64, Option<String>)>, colanas_db::DbError> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select i.id, i.rel_path, i.taken_at, o.text as ocr
                   from photo_items i
                   left join photo_ocr o on o.photo_id = i.id
                  where {}
                    and i.library_id in (select id from photo_library_scope where owner_id = {})
                  order by i.taken_at desc
                  limit 4000",
                not_trashed("i", &uid_c),
                q(&uid_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0).unwrap_or_default(),
                    r.get::<_, String>(1).unwrap_or_default(),
                    r.get::<_, i64>(2).unwrap_or(0),
                    r.get::<_, Option<String>>(3)?,
                ))
            })?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })
        .await;
    let (rows, mut degraded, mut reason) = match rows_res {
        Ok(rows) => {
            let empty_ocr = rows.iter().all(|r| r.3.as_deref().unwrap_or("").is_empty());
            if empty_ocr {
                (
                    rows,
                    true,
                    "尚未运行 OCR（票夹需要先做文字识别）".to_string(),
                )
            } else {
                (rows, false, String::new())
            }
        }
        Err(e) => (Vec::new(), true, e.to_string().chars().take(200).collect()),
    };
    let _ = &mut degraded;
    let _ = &mut reason;

    let train_no = compile(r"(?:^|[^0-9A-Za-z])([GDCKTZ][1-9][0-9]{0,3})(?![0-9])");
    let flight_no = compile(r"((?:CZ|CA|MU|MF|HU|ZH|SC|FM|HO|3U)[1-9][0-9]{2,3})(?![0-9])");
    let date_re = compile(r"(20[0-9]{2})[-年/.]([0-9]{1,2})[-月/.]([0-9]{1,2})");
    let time_re = compile(r"([0-9]{1,2})[:：]([0-9]{1,2})(?![0-9])");
    let station_re = compile(r"([一-龥]{2,4})(站|机场)");
    let seat_class_re = compile(
        r"(商务座|特等座|一等座|二等座|动卧|软卧|硬卧|软座|硬座|无座|超级经济舱|经济舱|公务舱|头等舱)",
    );
    let train_seat_re = compile(r"([0-9]{1,2}车[0-9]{1,3}[A-F]?)");
    let flight_seat_re = compile(r"(?:座位号?|登机口)[:：]?([0-9]{1,2}[A-F])");
    let price_label_re = compile(r"票价[:：]?([0-9]+(?:\.[0-9]{1,2})?)");
    let price_sign_re = compile(r"[¥￥]([0-9]+(?:\.[0-9]{1,2})?)");

    struct Ticket {
        kind: &'static str,
        kind_label: &'static str,
        photo_id: String,
        path: String,
        taken_at: i64,
        date: String,
        time: String,
        from_station: String,
        to_station: String,
        code: String,
        seat_class: String,
        seat: String,
        price: String,
        evidence: Vec<String>,
    }
    let mut out_tickets: Vec<Ticket> = Vec::new();
    for (rid, rel_path, taken_at, ocr) in &rows {
        let text = norm_text(ocr.as_deref().unwrap_or(""));
        if text.chars().count() < 4 {
            continue;
        }
        let mut matched: Option<(&'static str, &'static str, Vec<String>, String)> = None;
        for rule in TICKET_RULES {
            let strong: Vec<String> = rule
                .strong
                .iter()
                .filter(|w| text.contains(**w))
                .map(|w| w.to_string())
                .collect();
            let weak: Vec<String> = rule
                .weak
                .iter()
                .filter(|w| text.contains(**w))
                .map(|w| w.to_string())
                .collect();
            if strong.is_empty() && weak.len() < 2 {
                continue;
            }
            let code = if rule.key == "flight" {
                cap1(&text, &flight_no, 1)
            } else if rule.key == "train" {
                cap1(&text, &train_no, 1)
            } else {
                String::new()
            };
            let mut hits = strong;
            hits.extend(weak);
            matched = Some((rule.key, rule.label, hits, code));
            break;
        }
        let Some((key, label, hits, code)) = matched else {
            continue;
        };
        let want_station = key == "flight"
            || text.contains("车次")
            || text.contains("出发站")
            || text.contains("到达站")
            || text.contains("检票");
        let mut stations: Vec<String> = Vec::new();
        if want_station {
            if let Some(re) = &station_re {
                for caps in re.captures_iter(&text) {
                    let Some(g1) = caps.get_group(1) else {
                        continue;
                    };
                    let Some(g2) = caps.get_group(2) else {
                        continue;
                    };
                    let name = clean_station(&text[g1.start..g1.end], &text[g2.start..g2.end]);
                    if name.is_empty() || stations.contains(&name) {
                        continue;
                    }
                    stations.push(name);
                    if stations.len() >= 2 {
                        break;
                    }
                }
            }
        }
        let date_str = match parse_ticket_ymd(&text, &date_re) {
            Some((y, m, d)) => format!("{y}-{}-{}", pad2(m), pad2(d)),
            None => day_of(*taken_at, offset),
        };
        let mut hhmm = String::new();
        if !cap1(&text, &time_re, 1).is_empty() {
            let h: i64 = cap1(&text, &time_re, 1).parse().unwrap_or(-1);
            let mi: i64 = cap1(&text, &time_re, 2).parse().unwrap_or(-1);
            if (0..=23).contains(&h) && (0..=59).contains(&mi) {
                hhmm = format!("{}:{}", pad2(h), pad2(mi));
            }
        }
        let seat_class = cap1(&text, &seat_class_re, 1);
        let mut seat = cap1(&text, &train_seat_re, 1);
        if seat.is_empty() {
            seat = cap1(&text, &flight_seat_re, 1);
        }
        let mut price = cap1(&text, &price_label_re, 1);
        if price.is_empty() {
            price = cap1(&text, &price_sign_re, 1);
        }
        out_tickets.push(Ticket {
            kind: key,
            kind_label: label,
            photo_id: rid.clone(),
            path: rel_path.clone(),
            taken_at: *taken_at,
            date: date_str,
            time: hhmm,
            from_station: stations.first().cloned().unwrap_or_default(),
            to_station: stations.get(1).cloned().unwrap_or_default(),
            code,
            seat_class,
            seat,
            price,
            evidence: hits.into_iter().take(8).collect(),
        });
        if out_tickets.len() as i64 >= limit {
            break;
        }
    }
    // 行程聚类：按拍摄时间排序，间隔 > 7 天切段
    let mut sorted_idx: Vec<usize> = (0..out_tickets.len()).collect();
    sorted_idx.sort_by(|&a, &b| out_tickets[a].taken_at.cmp(&out_tickets[b].taken_at));
    let mut trips: Vec<(i64, i64, Vec<usize>)> = Vec::new();
    for &i in &sorted_idx {
        let t = out_tickets[i].taken_at;
        match trips.last_mut() {
            None => trips.push((t, t, vec![i])),
            Some(cur) => {
                if (t - cur.1) as f64 / 86_400.0 > 7.0 {
                    trips.push((t, t, vec![i]));
                } else {
                    cur.1 = t;
                    cur.2.push(i);
                }
            }
        }
    }
    let tickets_json: Vec<Value> = out_tickets
        .iter()
        .map(|t| {
            json!({
                "kind": t.kind,
                "kindLabel": t.kind_label,
                "photoId": t.photo_id,
                "path": t.path,
                "takenAt": t.taken_at,
                "date": t.date,
                "time": t.time,
                "fromStation": t.from_station,
                "toStation": t.to_station,
                "code": t.code,
                "seatClass": t.seat_class,
                "seat": t.seat,
                "price": t.price,
                "evidence": t.evidence,
            })
        })
        .collect();
    let trips_json: Vec<Value> = trips
        .iter()
        .enumerate()
        .map(|(i, (start, end, members))| {
            let mut kinds: Vec<&str> = Vec::new();
            for &m in members {
                let k = out_tickets[m].kind;
                if !kinds.contains(&k) {
                    kinds.push(k);
                }
            }
            let from = members
                .iter()
                .map(|&m| out_tickets[m].from_station.clone())
                .find(|s| !s.is_empty())
                .unwrap_or_default();
            let to = members
                .iter()
                .rev()
                .map(|&m| out_tickets[m].to_station.clone())
                .find(|s| !s.is_empty())
                .unwrap_or_default();
            let sd = day_of(*start, offset);
            let ed = day_of(*end, offset);
            json!({
                "index": (i + 1) as i64,
                "start": sd,
                "end": ed,
                "ticketCount": members.len() as i64,
                "kinds": kinds,
                "title": if !from.is_empty() && !to.is_empty() { format!("{from} → {to}") } else { format!("{sd} 的行程") },
            })
        })
        .collect();
    json_ok(json!({
        "tickets": tickets_json,
        "trips": trips_json,
        "degraded": degraded,
        "reason": reason,
        "scanned": rows.len() as i64,
    }))
}

// ---------------------------------------------------------------------------
// GET /api/v1/photo/memories/year-report
// ---------------------------------------------------------------------------

pub async fn year_report(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let locale = qs(&query, "locale");
    let uid = crate::video::uid_of(&req);
    let offset = local_utc_offset(&state).await;
    let year = match num_or(query.get("year"), 0.0) {
        y if y != 0.0 => y.trunc() as i64,
        _ => local_year_now(&state, offset).await,
    };
    let (from, to) = year_range(year, offset);
    let rows = photos_between(&state, from, to, 50000, &uid).await;
    let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
    let labels = labels_of(&state, &ids).await;

    let mut months: Vec<i64> = vec![0; 12];
    let mut day_count: Vec<(String, i64)> = Vec::new();
    let mut cell_count: Vec<(String, i64)> = Vec::new();
    let mut camera_count: Vec<(String, i64)> = Vec::new();
    let mut scene_count: Vec<(String, i64)> = Vec::new();
    let mut act_count: Vec<(String, i64)> = Vec::new();
    let mut people_count: Vec<(String, i64)> = Vec::new();
    let mut cell_map: HashMap<String, i64> = HashMap::new();

    for r in &rows {
        let (_, m, _d) = super::util::ymd_local(r.taken_at, offset);
        if (1..=12).contains(&m) {
            months[(m - 1) as usize] += 1;
        }
        let day = day_of(r.taken_at, offset);
        bump_list(&mut day_count, &day);
        let cell = r.geohash5.trim().to_string();
        if !cell.is_empty() {
            bump_list(&mut cell_count, &cell);
            bump_map(&mut cell_map, &cell);
        }
        let cam = r.camera.trim().to_string();
        if !cam.is_empty() {
            bump_list(&mut camera_count, &cam);
        }
        for s in get_labels(&labels.scenes, &r.id) {
            bump_list(&mut scene_count, s);
        }
        for a in get_labels(&labels.activities, &r.id) {
            bump_list(&mut act_count, a);
        }
        for p in get_labels(&labels.people, &r.id) {
            bump_list(&mut people_count, p);
        }
    }

    let top_label_pairs = |m: &[(String, i64)], n: usize| -> Vec<Value> {
        let mut v = m.to_vec();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        v.into_iter()
            .take(n)
            .map(|(label, count)| json!({"label": label, "count": count}))
            .collect()
    };

    let mut top_cells = cell_count.clone();
    top_cells.sort_by(|a, b| b.1.cmp(&a.1));
    let mut places: Vec<Value> = Vec::new();
    for (cell, count) in top_cells.iter().take(20) {
        let sample = rows.iter().find(|r| r.geohash5 == *cell);
        let name = match sample {
            Some(s) => describe_place(
                cell,
                s.latitude,
                s.longitude,
                if locale.is_empty() {
                    None
                } else {
                    Some(locale.as_str())
                },
            ),
            None => String::new(),
        };
        let cell_c = cell.clone();
        let uid_c = uid.clone();
        let year_rows: Vec<(i64, i64)> = state
            .db
            .read(move |conn| {
                let sql = format!(
                    "select cast(strftime('%Y', taken_at, 'unixepoch', 'localtime') as integer) as y,
                            count(*) as n
                       from photo_items
                      where {} and library_id in (select id from photo_library_scope where owner_id = {})
                        and geohash5 = {}
                      group by y order by y asc",
                    not_trashed("photo_items", &uid_c),
                    q(&uid_c),
                    q(&cell_c)
                );
                let mut st = conn.prepare(&sql)?;
                let mapped = st.query_map([], |r| {
                    Ok((r.get::<_, i64>(0).unwrap_or(0), r.get::<_, i64>(1).unwrap_or(0)))
                })?;
                let mut out = Vec::new();
                for r in mapped {
                    out.push(r?);
                }
                Ok(out)
            })
            .await
            .unwrap_or_default();
        let years: Vec<Value> = year_rows
            .iter()
            .map(|(y, n)| json!({"year": y, "count": n}))
            .collect();
        places.push(json!({
            "geohash5": cell,
            "name": name,
            "count": count,
            "years": years,
        }));
    }

    // 九张代表作
    let landscape_of = |r: &PhotoRow| -> i64 {
        match (r.width, r.height) {
            (Some(w), Some(h)) if w > 0 && h > 0 && w > h => 1,
            _ => 0,
        }
    };
    let mut picks: Vec<Value> = Vec::new();
    if !rows.is_empty() {
        let mut covered: HashSet<String> = HashSet::new();
        for person in top_label_pairs(&people_count, 5) {
            let label = person.get("label").and_then(|v| v.as_str()).unwrap_or("");
            let count = person.get("count").and_then(|v| v.as_i64()).unwrap_or(0);
            if count <= 0 {
                continue;
            }
            let mut candidates: Vec<usize> = rows
                .iter()
                .enumerate()
                .filter(|(_, r)| {
                    !covered.contains(&r.id)
                        && get_labels(&labels.people, &r.id).iter().any(|p| p == label)
                })
                .map(|(i, _)| i)
                .collect();
            if candidates.is_empty() {
                continue;
            }
            candidates.sort_by(|&a, &b| {
                landscape_of(&rows[b])
                    .cmp(&landscape_of(&rows[a]))
                    .then(rows[b].taken_at.cmp(&rows[a].taken_at))
            });
            let pick = &rows[candidates[0]];
            covered.insert(pick.id.clone());
            picks.push(json!({
                "photoId": pick.id,
                "path": pick.rel_path,
                "takenAt": pick.taken_at,
                "reason": label,
            }));
        }
        let need = (9i64 - picks.len() as i64).max(0);
        if need > 0 {
            let rest: Vec<usize> = rows
                .iter()
                .enumerate()
                .filter(|(_, r)| !covered.contains(&r.id))
                .map(|(i, _)| i)
                .collect();
            let mut i = 0i64;
            while i < need && !rest.is_empty() {
                let len = rest.len() as i64;
                let from_i = ((len * i) / need) as usize;
                let to_i = ((len * (i + 1)) / need).max((from_i as i64) + 1) as usize;
                let to_i = to_i.min(rest.len());
                let mut bucket: Vec<usize> = rest[from_i.min(rest.len())..to_i].to_vec();
                if bucket.is_empty() {
                    i += 1;
                    continue;
                }
                bucket.sort_by(|&a, &b| landscape_of(&rows[b]).cmp(&landscape_of(&rows[a])));
                let pick_idx = bucket
                    .into_iter()
                    .find(|&idx| !covered.contains(&rows[idx].id));
                if let Some(pi) = pick_idx {
                    covered.insert(rows[pi].id.clone());
                    picks.push(json!({
                        "photoId": rows[pi].id,
                        "path": rows[pi].rel_path,
                        "takenAt": rows[pi].taken_at,
                        "reason": "",
                    }));
                }
                i += 1;
            }
        }
    }

    let months_json: Vec<Value> = months
        .iter()
        .enumerate()
        .map(|(i, c)| json!({"month": (i + 1) as i64, "count": c}))
        .collect();
    let earliest = if rows.is_empty() {
        None
    } else {
        Some(rows[0].taken_at)
    };
    let latest = if rows.is_empty() {
        None
    } else {
        Some(rows[rows.len() - 1].taken_at)
    };
    json_ok(json!({
        "year": year,
        "totalPhotos": rows.len() as i64,
        "months": months_json,
        "places": places,
        "placeCount": cell_map.len() as i64,
        "scenes": top_label_pairs(&scene_count, 12),
        "activities": top_label_pairs(&act_count, 12),
        "people": top_label_pairs(&people_count, 12),
        "cameras": top_label_pairs(&camera_count, 8),
        "busiestDays": top_label_pairs(&day_count, 5),
        "earliest": earliest,
        "latest": latest,
        "picks": picks,
    }))
}

// ---------------------------------------------------------------------------
// GET /api/v1/photo/memories
// ---------------------------------------------------------------------------

fn base_of_day(
    day: &str,
    list: &[&PhotoRow],
    labels: &Labels,
    locale: &str,
    cover_of: &CoverRanker,
) -> Value {
    let mut scored: Vec<(usize, f64)> = list
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let sc = score_of(
                r,
                get_labels(&labels.scenes, &r.id),
                get_labels(&labels.activities, &r.id),
                get_labels(&labels.people, &r.id),
                list.len() as i64,
            );
            (i, sc)
        })
        .collect();
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut best: Vec<(usize, f64, i64)> = scored
        .iter()
        .map(|&(i, sc)| (i, sc, cover_of.score_of(&list[i].id)))
        .collect();
    best.sort_by(|a, b| {
        b.2.cmp(&a.2)
            .then(b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal))
    });
    let cover = list[best[0].0];

    let mut cell_counts: Vec<(String, i64)> = Vec::new();
    for r in list {
        let gh = r.geohash5.trim();
        if !gh.is_empty() {
            bump_list(&mut cell_counts, gh);
        }
    }
    let mut cell_sorted = cell_counts;
    cell_sorted.sort_by(|a, b| b.1.cmp(&a.1));
    let mut place = String::new();
    for (cell, _) in cell_sorted.iter().take(4) {
        let sample = list.iter().find(|r| r.geohash5 == *cell);
        let Some(sample) = sample else { continue };
        place = describe_place(
            cell,
            sample.latitude,
            sample.longitude,
            if locale.is_empty() {
                None
            } else {
                Some(locale)
            },
        );
        if !place.is_empty() {
            break;
        }
    }

    let mut scene_counts: Vec<(String, i64)> = Vec::new();
    let mut act_counts: Vec<(String, i64)> = Vec::new();
    let mut people_seen: Vec<String> = Vec::new();
    for r in list {
        for s in get_labels(&labels.scenes, &r.id) {
            bump_list(&mut scene_counts, s);
        }
        for a in get_labels(&labels.activities, &r.id) {
            bump_list(&mut act_counts, a);
        }
        for p in get_labels(&labels.people, &r.id) {
            if !people_seen.contains(p) {
                people_seen.push(p.clone());
            }
        }
    }
    let scenes = top_labels_list(&scene_counts, 3);
    let activities = top_labels_list(&act_counts, 3);
    let people: Vec<String> = people_seen.into_iter().take(6).collect();
    let mut note_parts: Vec<String> = Vec::new();
    if !place.is_empty() {
        note_parts.push(format!("在{place}"));
    }
    if let Some(s) = scenes.first() {
        note_parts.push(format!("看到{s}"));
    }
    if let Some(a) = activities.first() {
        note_parts.push(format!("在{a}"));
    }
    if !people.is_empty() {
        note_parts.push(format!("同行：{}", people.join("、")));
    }
    let note = if note_parts.is_empty() {
        "这一天的影像还没有标签".to_string()
    } else {
        note_parts.join("，")
    };
    json!({
        "date": day,
        "photoCount": list.len() as i64,
        "coverPath": cover.rel_path,
        "place": place,
        "scenes": scenes,
        "activities": activities,
        "people": people,
        "note": note,
    })
}

pub async fn memories_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let uid = crate::video::uid_of(&req);
    let offset = local_utc_offset(&state).await;
    let days = num_or(query.get("days"), 3650.0)
        .max(1.0)
        .min(3650.0)
        .trunc() as i64;
    let min_photos = num_or(query.get("minPhotos"), 12.0)
        .max(1.0)
        .min(100.0)
        .trunc() as i64;
    let limit = num_or(query.get("limit"), 40.0).max(1.0).min(100.0).trunc() as i64;
    let offset_rows = num_or(query.get("offset"), 0.0).max(0.0).trunc() as i64;
    let now = now_sec();
    let rows = photos_between(&state, now - days * 86_400, now + 86_400, 20000, &uid).await;
    let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
    let labels = labels_of(&state, &ids).await;
    let cover_of = cover_ranker(&state, &ids).await;

    let uid_c = uid.clone();
    let marks: Vec<(String, String, String, i64)> = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&format!(
                "select day, status, note, updated_at from photo_memory_marks where owner_id = {}",
                q(&uid_c)
            ))?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0).unwrap_or_default(),
                    r.get::<_, String>(1).unwrap_or_default(),
                    r.get::<_, String>(2).unwrap_or_default(),
                    r.get::<_, i64>(3).unwrap_or(0),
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
    let mut marked: HashMap<String, (String, String, i64)> = HashMap::new();
    for (d, st, note, up) in &marks {
        marked.insert(d.clone(), (st.clone(), note.clone(), *up));
    }

    let mut by_day: Vec<(String, Vec<usize>)> = Vec::new();
    let mut day_idx: HashMap<String, usize> = HashMap::new();
    for (i, r) in rows.iter().enumerate() {
        let day = day_of(r.taken_at, offset);
        if let Some(&pos) = day_idx.get(&day) {
            by_day[pos].1.push(i);
        } else {
            day_idx.insert(day.clone(), by_day.len());
            by_day.push((day, vec![i]));
        }
    }

    let mut candidates: Vec<Value> = Vec::new();
    let mut memories: Vec<Value> = Vec::new();
    let mut ignored: Vec<Value> = Vec::new();
    for (day, list_idx) in &by_day {
        let list: Vec<&PhotoRow> = list_idx.iter().map(|&i| &rows[i]).collect();
        let base = base_of_day(day, &list, &labels, "", &cover_of);
        if let Some((status, note, updated_at)) = marked.get(day) {
            let mut item = base.clone();
            if let Some(obj) = item.as_object_mut() {
                let base_note = obj
                    .get("note")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                obj.insert(
                    "note".into(),
                    json!(if note.is_empty() {
                        base_note
                    } else {
                        note.clone()
                    }),
                );
                obj.insert("status".into(), json!(status));
                obj.insert("updatedAt".into(), json!(updated_at));
            }
            if status == "ignored" {
                ignored.push(item);
            } else {
                memories.push(item);
            }
        } else {
            let place_non_empty = base
                .get("place")
                .and_then(|v| v.as_str())
                .map(|s| !s.is_empty())
                .unwrap_or(false);
            let scenes_len = base
                .get("scenes")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            let people_len = base
                .get("people")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            if list.len() as i64 >= min_photos
                && (place_non_empty || scenes_len > 0 || people_len > 0)
            {
                let mut item = base.clone();
                if let Some(obj) = item.as_object_mut() {
                    obj.insert("status".into(), json!("candidate"));
                    obj.insert("updatedAt".into(), json!(0));
                }
                candidates.push(item);
            }
        }
    }
    // 已确认/忽略的日期即使当天照片已不在索引里，也保留在对应列表
    for (day, (status, note, updated_at)) in &marked {
        if day_idx.contains_key(day) {
            continue;
        }
        let item = json!({
            "date": day,
            "photoCount": 0,
            "coverPath": "",
            "place": "",
            "scenes": <Vec<String>>::new(),
            "activities": <Vec<String>>::new(),
            "people": <Vec<String>>::new(),
            "note": note,
            "status": status,
            "updatedAt": updated_at,
        });
        if status == "ignored" {
            ignored.push(item);
        } else {
            memories.push(item);
        }
    }

    // 年度章节
    let mut by_year: Vec<(i64, Vec<usize>)> = Vec::new();
    let mut year_idx: HashMap<i64, usize> = HashMap::new();
    for (i, r) in rows.iter().enumerate() {
        let y = year_of(r.taken_at, offset);
        if let Some(&pos) = year_idx.get(&y) {
            by_year[pos].1.push(i);
        } else {
            year_idx.insert(y, by_year.len());
            by_year.push((y, vec![i]));
        }
    }
    let mut chapters: Vec<Value> = by_year
        .iter()
        .map(|(y, list_idx)| {
            let mut cover_idx = list_idx[0];
            let mut cover_score = cover_of.score_of(&rows[cover_idx].id);
            for &i in list_idx.iter().skip(1) {
                let sc = cover_of.score_of(&rows[i].id);
                if sc > cover_score {
                    cover_score = sc;
                    cover_idx = i;
                }
            }
            let first = &rows[list_idx[0]];
            let last = &rows[*list_idx.last().unwrap()];
            json!({
                "year": y,
                "coverPath": rows[cover_idx].rel_path,
                "photoCount": list_idx.len() as i64,
                "start": day_of(first.taken_at, offset),
                "end": day_of(last.taken_at, offset),
            })
        })
        .collect();
    chapters.sort_by(|a, b| {
        let ya = a.get("year").and_then(|v| v.as_i64()).unwrap_or(0);
        let yb = b.get("year").and_then(|v| v.as_i64()).unwrap_or(0);
        yb.cmp(&ya)
    });

    let sort_desc = |v: &mut Vec<Value>| {
        v.sort_by(|a, b| {
            let da = a.get("date").and_then(|v| v.as_str()).unwrap_or("");
            let db = b.get("date").and_then(|v| v.as_str()).unwrap_or("");
            if da < db {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Less
            }
        });
    };
    sort_desc(&mut candidates);
    sort_desc(&mut memories);
    sort_desc(&mut ignored);
    let total_candidates = candidates.len() as i64;
    let total_memories = memories.len() as i64;
    let total_ignored = ignored.len() as i64;
    let slice = |v: Vec<Value>| -> Vec<Value> {
        let start = (offset_rows as usize).min(v.len());
        let end = (offset_rows + limit).min(v.len() as i64) as usize;
        v[start..end].to_vec()
    };
    json_ok(json!({
        "candidates": slice(candidates),
        "memories": slice(memories),
        "ignored": slice(ignored),
        "chapters": chapters,
        "totalCandidates": total_candidates,
        "totalMemories": total_memories,
        "totalIgnored": total_ignored,
    }))
}

// ---------------------------------------------------------------------------
// POST /photo/memories/{save,ignore,restore,remove} + hidden save-many
// ---------------------------------------------------------------------------

fn note_slice(v: Option<&Value>) -> String {
    let s = match v {
        Some(Value::Null) | None => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => js_string(Some(other)),
    };
    s.chars().take(500).collect()
}

async fn upsert_mark(state: &KernelState, uid: &str, date: &str, status: &str, note: &str) {
    let ts = now_sec();
    let id = new_id();
    let uid_c = uid.to_string();
    let date_c = date.to_string();
    let status_c = status.to_string();
    let note_c = note.to_string();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into photo_memory_marks (id, owner_id, day, status, note, created_at, updated_at)
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?6)
                 on conflict(owner_id, day) do update set
                   status = excluded.status, note = excluded.note, updated_at = excluded.updated_at",
                rusqlite::params![id, uid_c, date_c, status_c, note_c, ts],
            )?;
            Ok(())
        })
        .await;
}

pub async fn memory_save(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let uid = crate::video::uid_of(&req);
    let date = js_string(body.get("date"));
    let note = note_slice(body.get("note"));
    upsert_mark(&state, &uid, &date, "saved", &note).await;
    json_ok(json!({"ok": true, "count": 1}))
}

pub async fn memory_ignore(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let uid = crate::video::uid_of(&req);
    let date = js_string(body.get("date"));
    upsert_mark(&state, &uid, &date, "ignored", "").await;
    json_ok(json!({"ok": true, "count": 1}))
}

pub async fn memory_restore(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let uid = crate::video::uid_of(&req);
    let date = js_string(body.get("date"));
    let ts = now_sec();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "update photo_memory_marks set status = 'saved', updated_at = ?1
                  where owner_id = ?2 and day = ?3",
                rusqlite::params![ts, uid, date],
            )?;
            Ok(())
        })
        .await;
    json_ok(json!({"ok": true, "count": 1}))
}

pub async fn memory_remove(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let uid = crate::video::uid_of(&req);
    let date = js_string(body.get("date"));
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "delete from photo_memory_marks where owner_id = ?1 and day = ?2",
                rusqlite::params![uid, date],
            )?;
            Ok(())
        })
        .await;
    json_ok(json!({"ok": true, "count": 1}))
}

fn is_ymd_date(s: &str) -> bool {
    let b: Vec<char> = s.chars().collect();
    if b.len() != 10 {
        return false;
    }
    for (i, c) in b.iter().enumerate() {
        if i == 4 || i == 7 {
            if *c != '-' {
                return false;
            }
        } else if !c.is_ascii_digit() {
            return false;
        }
    }
    true
}

pub async fn memory_save_many(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let raw_dates: Vec<Value> = body
        .get("dates")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let dates: Vec<String> = raw_dates
        .iter()
        .map(|d| {
            let s = match d {
                Value::Null => String::new(),
                Value::String(s) => s.clone(),
                other => js_string(Some(other)),
            };
            s.trim().to_string()
        })
        .filter(|d| is_ymd_date(d))
        .collect();
    if dates.is_empty() {
        return json_ok(json!({"ok": true, "count": 0}));
    }
    let uid = crate::video::uid_of(&req);
    let ts = now_sec();
    let count = dates.len() as i64;
    let dates_w = dates.clone();
    let _ = state
        .db
        .write(move |tx| {
            for day in &dates_w {
                let id = new_id();
                tx.execute(
                    "insert into photo_memory_marks (id, owner_id, day, status, note, created_at, updated_at)
                     values (?1, ?2, ?3, 'saved', '', ?4, ?4)
                     on conflict(owner_id, day) do update set status = 'saved', updated_at = ?4",
                    rusqlite::params![id, uid, day, ts],
                )?;
            }
            Ok(())
        })
        .await;
    json_ok(json!({"ok": true, "count": count}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticket_date_requires_separators_and_valid_month() {
        let re = compile(r"(20[0-9]{2})[-年/.]([0-9]{1,2})[-月/.]([0-9]{1,2})");
        // 连续数字 20260901 不能被拆成 2026-00-09
        assert_eq!(parse_ticket_ymd("订单20260901完成", &re), None);
        // 第一个匹配非法（0 月）时继续找后面的合法日期
        assert_eq!(
            parse_ticket_ymd("编码202609过期2026-06-18起飞", &re),
            Some((2026, 6, 18))
        );
        assert_eq!(
            parse_ticket_ymd("2026年1月5日 08:00", &re),
            Some((2026, 1, 5))
        );
        assert_eq!(parse_ticket_ymd("2026.2.29", &re), None); // 平年无 2 月 29 日
        assert_eq!(parse_ticket_ymd("2024.2.29", &re), Some((2024, 2, 29)));
        assert_eq!(parse_ticket_ymd("2026-13-01", &re), None);
        assert_eq!(parse_ticket_ymd("2026-04-31", &re), None);
    }
}

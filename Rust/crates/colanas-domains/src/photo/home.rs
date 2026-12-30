//! photo 首页看板 / 那年今日 / 时光对照 3 路由（对齐 `routes/home.ts` + `cover.ts`）。
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use colanas_http::query::parse_query;
use colanas_http::response::json_ok;
use colanas_http::state::KernelState;
use serde_json::{Map, Value, json};

use super::ai::config::ai_config;
use super::retrieval::{library_ids_of, owned_cluster_views};
use super::state::{favorite_expr, not_trashed};
use super::util::{item_from_row, js_num, now_sec, q};
use colanas_core::json_util::js_string;

/// 相册首页看板缓存（对齐 TS `routes/home.ts`：60 秒 TTL、按用户隔离）。
/// 进首页 → 退出 → 再进不必重跑 6 条聚合（实库 6.6 万张实测单次 ~115ms，冷页 ~1s）。
const SUMMARY_TTL_MS: i64 = 60_000;
static SUMMARY_CACHE: std::sync::Mutex<Vec<(String, i64, Value)>> =
    std::sync::Mutex::new(Vec::new());

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn qs(query: &Map<String, Value>, key: &str) -> String {
    match query.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(v) => js_string(Some(v)),
        None => String::new(),
    }
}

fn local_offset() -> i64 {
    crate::video::scan_engine::local_offset_seconds()
}

fn civil_from_days(z0: i64) -> (i64, i64, i64) {
    let z = z0 + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn days_from_civil(y0: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y0 - 1 } else { y0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub(crate) fn local_date(ts: i64) -> (i64, i64, i64) {
    let local = ts + local_offset();
    let days = local.div_euclid(86400);
    civil_from_days(days)
}

fn local_day_start(y: i64, m: i64, d: i64) -> i64 {
    days_from_civil(y, m, d) * 86400 - local_offset()
}

fn lib_filter(lib_ids: &[String]) -> String {
    if lib_ids.is_empty() {
        "0".to_string()
    } else {
        lib_ids
            .iter()
            .map(|id| q(id))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn owner_filter(uid: &str, lib_ids: &[String]) -> String {
    if lib_ids.is_empty() {
        "0".to_string()
    } else {
        format!(
            "{} and library_id in ({})",
            not_trashed("photo_items", uid),
            lib_filter(lib_ids)
        )
    }
}

fn cover_score(face_n: i64, any_face: bool, landscape: bool) -> i64 {
    let rank = if face_n > 0 {
        if landscape { 1 } else { 2 }
    } else if any_face {
        if landscape { 3 } else { 4 }
    } else if landscape {
        5
    } else {
        6
    };
    7 - rank
}

/// 批量给候选照片计算封面 6 级分（对齐 coverRanker）。
async fn cover_ranker(state: &KernelState, ids: &[String]) -> HashMap<String, i64> {
    let mut scores: HashMap<String, i64> = HashMap::new();
    if ids.is_empty() {
        return scores;
    }
    let ids_c = ids.to_vec();
    let (top, top_counts, any_faces, dims): (
        Vec<String>,
        Vec<(String, i64)>,
        Vec<String>,
        Vec<(String, i64, i64)>,
    ) = state
        .db
        .read(move |conn| {
            let mut top = Vec::new();
            {
                let mut st =
                    conn.prepare("select id from photo_face_clusters order by size desc limit 5")?;
                let mapped = st.query_map([], |r| r.get::<_, Option<String>>(0))?;
                for r in mapped {
                    top.push(r?.unwrap_or_default());
                }
            }
            if top.is_empty() {
                return Ok((top, Vec::new(), Vec::new(), Vec::new()));
            }
            let top_in = top.iter().map(|id| q(id)).collect::<Vec<_>>().join(", ");
            let mut top_counts = Vec::new();
            {
                let sql = format!(
                    "select photo_id, count(distinct cluster_id) as n from photo_faces
                      where cluster_id in ({top_in}) group by photo_id"
                );
                let mut st = conn.prepare(&sql)?;
                let mapped = st.query_map([], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                    ))
                })?;
                for r in mapped {
                    top_counts.push(r?);
                }
            }
            let mut any_faces = Vec::new();
            let mut dims = Vec::new();
            for chunk in ids_c.chunks(400) {
                let in_list = chunk.iter().map(|id| q(id)).collect::<Vec<_>>().join(", ");
                {
                    let sql = format!(
                        "select distinct photo_id from photo_faces where photo_id in ({in_list})"
                    );
                    let mut st = conn.prepare(&sql)?;
                    let mapped = st.query_map([], |r| r.get::<_, Option<String>>(0))?;
                    for r in mapped {
                        any_faces.push(r?.unwrap_or_default());
                    }
                }
                {
                    let sql = format!(
                        "select id, width, height from photo_items where id in ({in_list})"
                    );
                    let mut st = conn.prepare(&sql)?;
                    let mapped = st.query_map([], |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                            r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                            r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                        ))
                    })?;
                    for r in mapped {
                        dims.push(r?);
                    }
                }
            }
            Ok((top, top_counts, any_faces, dims))
        })
        .await
        .unwrap_or_default();
    let face_n: HashMap<String, i64> = top_counts
        .into_iter()
        .map(|(id, n)| (id, n.min(5)))
        .collect();
    let any: HashSet<String> = any_faces.into_iter().collect();
    let landscape: HashSet<String> = dims
        .into_iter()
        .filter(|(_, w, h)| *w > 0 && *h > 0 && w > h)
        .map(|(id, _, _)| id)
        .collect();
    for id in ids {
        let s = cover_score(
            face_n.get(id).copied().unwrap_or(0),
            any.contains(id),
            landscape.contains(id),
        );
        scores.insert(id.clone(), s);
    }
    let _ = top;
    scores
}

pub async fn home_summary(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = crate::video::uid_of(&req);
    if let Ok(cache) = SUMMARY_CACHE.lock() {
        let at_now = now_ms();
        if let Some((_, at, val)) = cache.iter().find(|(k, _, _)| k == &uid)
            && at_now - at < SUMMARY_TTL_MS
        {
            return json_ok(val.clone());
        }
    }
    let lib_ids = library_ids_of(&state, &uid).await;
    let owner = owner_filter(&uid, &lib_ids);
    let now = now_sec();
    let (ny, nm, nd) = local_date(now);
    let today_start = local_day_start(ny, nm, nd);
    let since = now - 365 * 86400;
    let ranges: Vec<(i64, i64)> = (ny - 3..=ny)
        .map(|y| {
            let start = local_day_start(y, nm, nd);
            (start, start + 86400)
        })
        .collect();
    let range_sql = ranges
        .iter()
        .map(|(a, b)| format!("(taken_at >= {a} and taken_at < {b})"))
        .collect::<Vec<_>>()
        .join(" or ");
    let fav = favorite_expr("photo_items", &uid);
    let owner_c = owner.clone();
    let uid_c = uid.clone();
    let data = state
        .db
        .read(move |conn| {
            let (n, bytes, videos, today_new, active_days): (i64, Option<i64>, Option<i64>, i64, i64) = conn.query_row(
                &format!(
                    "select count(*), sum(size),
                            sum(case when mime like 'video/%' then 1 else 0 end),
                            sum(case when created_at >= {today_start} then 1 else 0 end),
                            count(distinct date(taken_at, 'unixepoch', 'localtime'))
                       from photo_items where {owner_c}"
                ),
                [],
                |r| {
                    Ok((
                        r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                        r.get::<_, Option<i64>>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                        r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                    ))
                },
            )?;
            let mut years: Vec<(i64, i64)> = Vec::new();
            {
                let mut st = conn.prepare(&format!(
                    "select cast(strftime('%Y', taken_at, 'unixepoch', 'localtime') as integer) as year,
                            count(*) as count from photo_items where {owner_c}
                      group by year order by year desc"
                ))?;
                let mapped = st.query_map([], |r| {
                    Ok((
                        r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                        r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                    ))
                })?;
                for r in mapped {
                    years.push(r?);
                }
            }
            let mut days: Vec<(String, i64)> = Vec::new();
            {
                let mut st = conn.prepare(&format!(
                    "select date(taken_at, 'unixepoch', 'localtime') as date, count(*) as count
                       from photo_items where taken_at >= {since} and {owner_c}
                      group by date order by date asc"
                ))?;
                let mapped = st.query_map([], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                    ))
                })?;
                for r in mapped {
                    days.push(r?);
                }
            }
            let peak: Option<(i64, i64, i64)> = {
                let mut st = conn.prepare(&format!(
                    "select cast(strftime('%Y', taken_at, 'unixepoch', 'localtime') as integer) as year,
                            cast(strftime('%m', taken_at, 'unixepoch', 'localtime') as integer) as month,
                            count(*) as count
                       from photo_items where taken_at >= {since} and {owner_c}
                      group by year, month order by count desc limit 1"
                ))?;
                let mut rows = st.query_map([], |r| {
                    Ok((
                        r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                        r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                        r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                    ))
                })?;
                match rows.next() {
                    Some(v) => Some(v?),
                    None => None,
                }
            };
            let (cities, places, fp_days): (i64, i64, i64) = conn.query_row(
                &format!(
                    "select count(distinct geohash4), count(distinct geohash5),
                            count(distinct date(taken_at, 'unixepoch', 'localtime'))
                       from photo_items
                      where latitude is not null and longitude is not null and {owner_c}"
                ),
                [],
                |r| {
                    Ok((
                        r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                        r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                        r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                    ))
                },
            )?;
            let mut clusters: Vec<(String, Option<String>, Option<String>)> = Vec::new();
            {
                let mut st = conn.prepare(
                    "select id, name, cover_photo_id from photo_face_clusters where hidden = 0",
                )?;
                let mapped = st.query_map([], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                    ))
                })?;
                for r in mapped {
                    clusters.push(r?);
                }
            }
            let mut same_day: Vec<(String, i64, Value)> = Vec::new();
            {
                let sql = format!(
                    "select photo_items.*, {fav} as user_favorite,
                            cast(strftime('%Y', taken_at, 'unixepoch', 'localtime') as integer) as y
                       from photo_items where {owner_c} and ({range_sql})
                      order by taken_at desc limit 120"
                );
                let mut st = conn.prepare(&sql)?;
                let mapped = st.query_map([], |r| {
                    let y: i64 = r.get::<_, Option<i64>>("y")?.unwrap_or(0);
                    // item_from_row 需要先消费一列 y 之外的行：直接用列名读取字段
                    let val = row_to_item(r)?;
                    let id = val.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    Ok((id, y, val))
                })?;
                for r in mapped {
                    same_day.push(r?);
                }
            }
            let _ = uid_c;
            Ok((
                (n, bytes.unwrap_or(0), videos.unwrap_or(0), today_new, active_days),
                years,
                days,
                peak,
                (cities, places, fp_days),
                clusters,
                same_day,
            ))
        })
        .await
        .unwrap_or(((0, 0, 0, 0, 0), Vec::new(), Vec::new(), None, (0, 0, 0), Vec::new(), Vec::new()));
    let (agg, years, days, peak, footprint, clusters, same_day) = data;

    let min_show = ai_config(&state).face_min_show_count.max(1);
    let views = owned_cluster_views(&state, &uid).await;
    let named = |name: &Option<String>| name.as_deref().map(|s| !s.is_empty()).unwrap_or(false);
    let mut own_clusters: Vec<(String, Option<String>, Option<String>, i64, Option<String>)> =
        clusters
            .into_iter()
            .filter_map(|(id, name, fallback_cover)| {
                let v = views.get(&id)?;
                if v.size <= 0 {
                    return None;
                }
                Some((id, name, fallback_cover, v.size, v.cover_photo_id.clone()))
            })
            .collect();
    let pending = own_clusters.iter().filter(|c| !named(&c.1)).count() as i64;
    let mut people_rows: Vec<_> = own_clusters
        .iter()
        .filter(|c| c.3 >= min_show || named(&c.1))
        .cloned()
        .collect();
    own_clusters.clear();
    people_rows.sort_by(|a, b| b.3.cmp(&a.3));
    people_rows.truncate(8);
    let cover_ids: Vec<String> = people_rows
        .iter()
        .map(|c| {
            if let Some(cp) = &c.4 {
                if !cp.is_empty() {
                    return cp.clone();
                }
            }
            c.2.clone().unwrap_or_default()
        })
        .filter(|id| !id.is_empty())
        .collect();
    let cover_paths: HashMap<String, String> = {
        let lib_ids_c = lib_ids.clone();
        let uid_c = uid.clone();
        let ids_c = cover_ids.clone();
        if ids_c.is_empty() {
            HashMap::new()
        } else {
            let list = ids_c.iter().map(|id| q(id)).collect::<Vec<_>>().join(", ");
            let lf = lib_filter(&lib_ids_c);
            state
                .db
                .read(move |conn| {
                    let sql = format!(
                        "select id, rel_path from photo_items where id in ({list})
                           and library_id in ({lf}) and {}",
                        not_trashed("photo_items", &uid_c)
                    );
                    let mut st = conn.prepare(&sql)?;
                    let mapped = st.query_map([], |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                            r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        ))
                    })?;
                    let mut out = HashMap::new();
                    for r in mapped {
                        let (id, p) = r?;
                        out.insert(id, p);
                    }
                    Ok(out)
                })
                .await
                .unwrap_or_default()
        }
    };
    let people_items: Vec<Value> = people_rows
        .into_iter()
        .map(|(id, name, fallback_cover, size, view_cover)| {
            let cover_id = view_cover.filter(|s| !s.is_empty()).or(fallback_cover);
            let cover_path = cover_id
                .as_ref()
                .and_then(|cid| cover_paths.get(cid))
                .cloned()
                .map(Value::String)
                .unwrap_or(Value::Null);
            json!({"id": id, "name": name, "size": size, "coverPath": cover_path})
        })
        .collect();
    let ids: Vec<String> = same_day.iter().map(|r| r.0.clone()).collect();
    let scores = cover_ranker(&state, &ids).await;
    let mut by_year: Vec<(i64, Vec<(String, i64, Value)>)> = Vec::new();
    for (id, y, val) in same_day {
        match by_year.iter_mut().find(|e| e.0 == y) {
            Some(e) => e.1.push((id, y, val)),
            None => by_year.push((y, vec![(id, y, val)])),
        }
    }
    by_year.sort_by(|a, b| b.0.cmp(&a.0));
    let on_this_day: Vec<Value> = by_year
        .into_iter()
        .map(|(year, mut list)| {
            let photo_count = list.len() as i64;
            list.sort_by(|a, b| {
                let sa = scores.get(&a.0).copied().unwrap_or(0);
                let sb = scores.get(&b.0).copied().unwrap_or(0);
                sb.cmp(&sa)
            });
            let items: Vec<Value> = list.into_iter().take(3).map(|r| r.2).collect();
            json!({
                "date": format!("{year}-{nm:02}-{nd:02}"),
                "year": year,
                "photoCount": photo_count,
                "items": items,
            })
        })
        .collect();
    let (n, bytes, videos, today_new, active_days) = agg;
    let value = json!({
        "library": {"photos": n, "videos": videos, "todayNew": today_new, "bytes": bytes},
        "heat": {
            "total": n,
            "activeDays": active_days,
            "byYear": years.into_iter().map(|(year, count)| json!({"year": year, "count": count})).collect::<Vec<_>>(),
            "byDay": days.into_iter().map(|(date, count)| json!({"date": date, "count": count})).collect::<Vec<_>>(),
            "peakMonth": peak.map(|(year, month, count)| json!({"year": year, "month": month, "count": count})),
        },
        "footprint": {"cities": footprint.0, "places": footprint.1, "days": footprint.2},
        "people": {"items": people_items, "pending": pending},
        "onThisDay": on_this_day,
    });
    if let Ok(mut cache) = SUMMARY_CACHE.lock() {
        cache.retain(|(k, _, _)| k != &uid);
        if cache.len() >= 16 {
            cache.clear();
        }
        cache.push((uid, now_ms(), value.clone()));
    }
    json_ok(value)
}

fn row_to_item(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    item_from_row(r)
}

pub async fn on_this_day(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = crate::video::uid_of(&req);
    let query = parse_query(req.uri().query());
    let now = now_sec();
    let (ny, nm, nd) = local_date(now);
    let month = js_num(query.get("month"))
        .map(|v| v as i64)
        .filter(|v| (1..=12).contains(v))
        .unwrap_or(nm);
    let day = js_num(query.get("day"))
        .map(|v| v as i64)
        .filter(|v| (1..=31).contains(v))
        .unwrap_or(nd);
    let per_year = js_num(query.get("perYear"))
        .map(|v| v as i64)
        .filter(|v| *v != 0)
        .unwrap_or(60)
        .clamp(1, 200);
    let mm = format!("{month:02}");
    let dd = format!("{day:02}");
    let day_key = format!("{mm}-{dd}");
    let fav = favorite_expr("photo_items", &uid);
    let uid_c = uid.clone();
    let key_c = day_key.clone();
    let rows: Vec<(String, i64, i64, Value)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select photo_items.*, {fav} as user_favorite,
                        cast(strftime('%Y', taken_at, 'unixepoch', 'localtime') as integer) as y
                   from photo_items
                  where {} and library_id in (select id from photo_library_scope where owner_id = {})
                    and strftime('%m-%d', taken_at, 'unixepoch', 'localtime') = {}
                  order by taken_at desc limit 4000",
                not_trashed("photo_items", &uid_c),
                q(&uid_c),
                q(&key_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                let y = r.get::<_, Option<i64>>("y")?.unwrap_or(0);
                let taken = r.get::<_, Option<i64>>("taken_at")?.unwrap_or(0);
                let val = row_to_item(r)?;
                let id = val.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                Ok((id, y, taken, val))
            })?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let ids: Vec<String> = rows.iter().map(|r| r.0.clone()).collect();
    let scores = cover_ranker(&state, &ids).await;
    let mut by_year: Vec<(i64, Vec<(String, i64, i64, Value)>)> = Vec::new();
    for row in rows {
        match by_year.iter_mut().find(|e| e.0 == row.1) {
            Some(e) => e.1.push(row),
            None => by_year.push((row.1, vec![row])),
        }
    }
    by_year.sort_by(|a, b| b.0.cmp(&a.0));
    let years: Vec<Value> = by_year
        .into_iter()
        .map(|(year, mut list)| {
            let photo_count = list.len() as i64;
            list.sort_by(|a, b| {
                let sa = scores.get(&a.0).copied().unwrap_or(0);
                let sb = scores.get(&b.0).copied().unwrap_or(0);
                sb.cmp(&sa).then(b.2.cmp(&a.2))
            });
            let items: Vec<Value> = list
                .into_iter()
                .take(per_year as usize)
                .map(|r| r.3)
                .collect();
            json!({
                "year": year,
                "date": format!("{year}-{mm}-{dd}"),
                "photoCount": photo_count,
                "items": items,
            })
        })
        .collect();
    json_ok(json!({"years": years}))
}

#[derive(Clone)]
struct FaceInfo {
    id: String,
    photo_id: String,
    cluster_id: Option<String>,
    name: Option<String>,
    score: f64,
    quality: Option<f64>,
    weight: f64,
    area: f64,
}

struct ClusterAgg {
    id: String,
    name: Option<String>,
    photos: HashSet<String>,
    years: Vec<(i64, Vec<(String, String, f64)>)>,
    weight: f64,
}

fn top_faces(faces: &[FaceInfo]) -> Vec<Value> {
    let mut list: Vec<&FaceInfo> = faces.iter().collect();
    list.sort_by(|a, b| {
        b.weight
            .partial_cmp(&a.weight)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    list.into_iter()
        .take(3)
        .map(|f| {
            json!({
                "id": f.id,
                "clusterId": f.cluster_id,
                "name": f.name,
                "score": f.score,
                "quality": f.quality,
                "area": (f.area * 10000.0).round() / 10000.0,
            })
        })
        .collect()
}

pub async fn time_contrast(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = crate::video::uid_of(&req);
    let query = parse_query(req.uri().query());
    let now = now_sec();
    let (_, nm, nd) = local_date(now);
    let month = js_num(query.get("month"))
        .map(|v| v as i64)
        .filter(|v| *v != 0)
        .map(|v| v.clamp(1, 12))
        .unwrap_or(nm);
    let day = js_num(query.get("day"))
        .map(|v| v as i64)
        .filter(|v| *v != 0)
        .map(|v| v.clamp(1, 31))
        .unwrap_or(nd);
    let mm = format!("{month:02}");
    let dd = format!("{day:02}");
    let day_key = format!("{mm}-{dd}");
    let empty = json!({
        "month": month, "day": day, "mode": "none", "person": null, "album": null,
        "reason": "no_face", "similarity": null, "gapYears": 0, "left": null, "right": null, "pairs": [],
    });
    let fav = favorite_expr("photo_items", &uid);
    let uid_c = uid.clone();
    let key_c = day_key.clone();
    let rows: Vec<(String, i64, Value)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select photo_items.*, {fav} as user_favorite,
                        cast(strftime('%Y', taken_at, 'unixepoch', 'localtime') as integer) as y
                   from photo_items
                  where {} and media_kind = 'image'
                    and library_id in (select id from photo_library_scope where owner_id = {})
                    and strftime('%m-%d', taken_at, 'unixepoch', 'localtime') = {}
                  order by taken_at desc limit 4000",
                not_trashed("photo_items", &uid_c),
                q(&uid_c),
                q(&key_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                let y = r.get::<_, Option<i64>>("y")?.unwrap_or(0);
                let val = row_to_item(r)?;
                let id = val
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                Ok((id, y, val))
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
        return json_ok(empty);
    }
    let photo_by_id: HashMap<String, (i64, Value)> = rows
        .iter()
        .map(|(id, y, v)| (id.clone(), (*y, v.clone())))
        .collect();
    let day_ids: Vec<String> = rows.iter().map(|r| r.0.clone()).collect();
    let raw_faces: Vec<(
        String,
        String,
        Option<String>,
        Option<String>,
        f64,
        Option<f64>,
        Option<f64>,
        Option<f64>,
        Option<f64>,
        Option<f64>,
    )> = state
        .db
        .read(move |conn| {
            let mut out = Vec::new();
            for chunk in day_ids.chunks(400) {
                let list = chunk.iter().map(|id| q(id)).collect::<Vec<_>>().join(", ");
                let sql = format!(
                    "select f.id, f.photo_id, f.cluster_id, c.name, f.score, f.quality,
                                f.box_width, f.box_height, f.img_width, f.img_height
                           from photo_faces f
                           left join photo_face_clusters c on c.id = f.cluster_id
                          where f.photo_id in ({list})"
                );
                let mut st = conn.prepare(&sql)?;
                let mapped = st.query_map([], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, Option<f64>>(4)?.unwrap_or(0.0),
                        r.get::<_, Option<f64>>(5)?,
                        r.get::<_, Option<f64>>(6)?,
                        r.get::<_, Option<f64>>(7)?,
                        r.get::<_, Option<f64>>(8)?,
                        r.get::<_, Option<f64>>(9)?,
                    ))
                })?;
                for r in mapped {
                    out.push(r?);
                }
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let mut faces_by_photo: HashMap<String, Vec<FaceInfo>> = HashMap::new();
    for (id, photo_id, cluster_id, name, score, quality, bw, bh, iw, ih) in raw_faces {
        let gw = bw.unwrap_or(0.0);
        let gh = bh.unwrap_or(0.0);
        let iw = iw.unwrap_or(0.0);
        let ih = ih.unwrap_or(0.0);
        let area = if iw > 0.0 && ih > 0.0 {
            gw * gh / (iw * ih)
        } else {
            0.0
        };
        let q = quality.unwrap_or(score);
        let weight = area * (0.25 + 0.75 * q.clamp(0.0, 1.0)) + score * 0.001;
        let entry = FaceInfo {
            id,
            photo_id: photo_id.clone(),
            cluster_id,
            name,
            score,
            quality,
            weight,
            area,
        };
        faces_by_photo.entry(photo_id).or_default().push(entry);
    }
    let mut clusters: Vec<ClusterAgg> = Vec::new();
    let mut cluster_idx: HashMap<String, usize> = HashMap::new();
    let mut photo_ids_order: Vec<String> = faces_by_photo.keys().cloned().collect();
    photo_ids_order.sort_by_key(|pid| {
        rows.iter()
            .position(|(id, _, _)| id == pid)
            .unwrap_or(usize::MAX)
    });
    for photo_id in photo_ids_order {
        let Some((year, _)) = photo_by_id.get(&photo_id).cloned() else {
            continue;
        };
        for f in faces_by_photo.get(&photo_id).cloned().unwrap_or_default() {
            let Some(cid) = f.cluster_id.clone() else {
                continue;
            };
            let idx = match cluster_idx.get(&cid).copied() {
                Some(i) => i,
                None => {
                    clusters.push(ClusterAgg {
                        id: cid.clone(),
                        name: None,
                        photos: HashSet::new(),
                        years: Vec::new(),
                        weight: 0.0,
                    });
                    let i = clusters.len() - 1;
                    cluster_idx.insert(cid, i);
                    i
                }
            };
            let c = &mut clusters[idx];
            if f.name.as_deref().map(|n| !n.is_empty()).unwrap_or(false) {
                c.name = f.name.clone();
            }
            c.photos.insert(photo_id.clone());
            c.weight += f.weight;
            match c.years.iter_mut().find(|e| e.0 == year) {
                Some(e) => e.1.push((photo_id.clone(), f.id.clone(), f.weight)),
                None => c
                    .years
                    .push((year, vec![(photo_id.clone(), f.id.clone(), f.weight)])),
            }
        }
    }
    clusters.sort_by(|a, b| {
        let an = a.name.as_deref().map(|s| !s.is_empty()).unwrap_or(false) as i64;
        let bn = b.name.as_deref().map(|s| !s.is_empty()).unwrap_or(false) as i64;
        bn.cmp(&an).then(b.photos.len().cmp(&a.photos.len())).then(
            b.weight
                .partial_cmp(&a.weight)
                .unwrap_or(std::cmp::Ordering::Equal),
        )
    });
    let side_of = |photo_id: &str,
                   avatar: Option<String>,
                   faces_by_photo: &HashMap<String, Vec<FaceInfo>>|
     -> Value {
        let (year, item) = photo_by_id
            .get(photo_id)
            .cloned()
            .unwrap_or((0, Value::Null));
        let faces = faces_by_photo.get(photo_id).cloned().unwrap_or_default();
        json!({
            "year": year,
            "item": item,
            "faces": top_faces(&faces),
            "faceCount": faces.len() as i64,
            "avatarFaceId": avatar,
        })
    };
    let mut pairs: Vec<Value> = Vec::new();
    for c in &clusters {
        let mut years: Vec<i64> = c.years.iter().map(|e| e.0).collect();
        years.sort_unstable();
        if years.len() < 2 {
            continue;
        }
        let shown: Vec<i64> = years.iter().copied().take(8).collect();
        let mut sides: Vec<Value> = Vec::new();
        let mut cover_face_id: Option<String> = None;
        let mut best_weight = -1.0f64;
        for y in &shown {
            if let Some((_, entries)) = c.years.iter().find(|e| e.0 == *y) {
                let mut sorted = entries.clone();
                sorted.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
                if let Some(pick) = sorted.first() {
                    sides.push(side_of(&pick.0, Some(pick.1.clone()), &faces_by_photo));
                }
                for e in entries {
                    if e.2 > best_weight {
                        best_weight = e.2;
                        cover_face_id = Some(e.1.clone());
                    }
                }
            }
        }
        if sides.len() < 2 {
            continue;
        }
        let last_year = years.last().copied().unwrap_or(0);
        let gap = last_year - years[0];
        let left = sides[0].clone();
        let right = sides[sides.len() - 1].clone();
        let more_years = years.len() as i64 - sides.len() as i64;
        pairs.push(json!({
            "person": {"id": c.id, "name": c.name, "coverFaceId": cover_face_id},
            "photos": c.photos.len() as i64,
            "years": years,
            "gapYears": gap,
            "sides": sides,
            "left": left,
            "right": right,
            "moreYears": more_years,
        }));
        if pairs.len() >= 5 {
            break;
        }
    }
    if pairs.is_empty() {
        return json_ok(empty);
    }
    let first = pairs[0].clone();
    json_ok(json!({
        "month": month,
        "day": day,
        "mode": "person",
        "person": first["person"],
        "album": null,
        "reason": "person",
        "similarity": null,
        "gapYears": first["gapYears"],
        "left": first["left"],
        "right": first["right"],
        "pairs": pairs,
    }))
}

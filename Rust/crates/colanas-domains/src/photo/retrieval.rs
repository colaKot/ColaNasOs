//! photo 检索与操作闭环 8 路由（对齐 `photo/retrieval.ts`）。
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::js_string;
use colanas_http::body_json;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use serde_json::{Map, Value, json};

use super::state::{not_trashed, owner_scope, trash_items};
use super::util::{js_num, new_id, now_sec, q, unique_ids};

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

fn fts_phrase(term: &str) -> Option<String> {
    let t = term.trim();
    if t.chars().count() < 3 {
        return None;
    }
    Some(format!("\"{}\"", t.replace('"', "\"\"")))
}

fn like_pattern(raw: &str) -> String {
    let escaped = raw.replace('%', "\\%").replace('_', "\\_");
    format!("%{escaped}%")
}

#[derive(Clone)]
pub struct ClusterView {
    pub size: i64,
    pub cover_photo_id: Option<String>,
    pub cover_face_id: Option<String>,
    pub last_at: Option<i64>,
}

pub async fn library_ids_of(state: &KernelState, uid: &str) -> Vec<String> {
    let uid_c = uid.to_string();
    state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&format!(
                "select id from photo_library_scope where owner_id = {}",
                q(&uid_c)
            ))?;
            let mapped = st.query_map([], |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default()
}

pub async fn owned_cluster_views(state: &KernelState, uid: &str) -> HashMap<String, ClusterView> {
    let lib_ids = library_ids_of(state, uid).await;
    if lib_ids.is_empty() {
        return HashMap::new();
    }
    let lib_filter = lib_ids
        .iter()
        .map(|id| q(id))
        .collect::<Vec<_>>()
        .join(", ");
    let uid_c = uid.to_string();
    let rows: Vec<(String, i64, Option<String>, Option<String>, Option<i64>)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "with visible_face as (
                   select f.id as face_id, f.cluster_id, f.photo_id, f.score, f.created_at,
                          i.taken_at,
                          coalesce(f.box_width * f.box_height, 0) as area
                     from photo_items i
                     join photo_faces f on f.photo_id = i.id
                    where f.cluster_id is not null
                      and i.library_id in ({lib_filter})
                      and {}
                 ),
                 ranked as (
                   select cluster_id, face_id, photo_id, taken_at,
                          row_number() over (
                            partition by cluster_id
                            order by coalesce(score, 0) desc, created_at asc
                          ) as rn_cover,
                          row_number() over (
                            partition by cluster_id
                            order by area desc, created_at asc
                          ) as rn_face
                     from visible_face
                 )
                 select cluster_id,
                        count(distinct photo_id) as size,
                        max(case when rn_cover = 1 then photo_id end) as cover_photo_id,
                        max(case when rn_face = 1 then face_id end) as cover_face_id,
                        max(taken_at) as last_at
                   from ranked
                  group by cluster_id",
                not_trashed("i", &uid_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<i64>>(4)?,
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
    rows.into_iter()
        .map(|(cid, size, cp, cf, last)| {
            (
                cid,
                ClusterView {
                    size,
                    cover_photo_id: cp,
                    cover_face_id: cf,
                    last_at: last,
                },
            )
        })
        .collect()
}

pub async fn hot_suggestions(state: &KernelState, owner: &str, limit: i64) -> Vec<Value> {
    let mut items: Vec<Value> = Vec::new();
    let views = owned_cluster_views(state, owner).await;
    let persons: Vec<(String, i64)> = {
        let uid_c = owner.to_string();
        let rows: Vec<(String, String)> = state
            .db
            .read(move |conn| {
                let mut st = conn.prepare(
                    "select id, coalesce(name,'') from photo_face_clusters
                      where name is not null and name <> ''",
                )?;
                let mapped = st.query_map([], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    ))
                })?;
                let mut out = Vec::new();
                for r in mapped {
                    out.push(r?);
                }
                let _ = &uid_c;
                Ok(out)
            })
            .await
            .unwrap_or_default();
        let mut list: Vec<(String, i64)> = rows
            .into_iter()
            .map(|(id, name)| {
                let size = views.get(&id).map(|v| v.size).unwrap_or(0);
                (name, size)
            })
            .filter(|(_, size)| *size > 0)
            .collect();
        list.sort_by(|a, b| b.1.cmp(&a.1));
        list.truncate(limit as usize);
        list
    };
    for (name, size) in persons {
        items.push(json!({"kind": "person", "value": name, "count": size}));
    }
    let uid_c = owner.to_string();
    let scenes: Vec<(String, i64)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select s.label, count(*) as n from photo_scenes s
                   join photo_items i on i.id = s.photo_id
                  where {} and {}
                  group by s.label order by n desc limit {limit}",
                not_trashed("i", &uid_c),
                owner_scope("i", &uid_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0),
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
    for (label, n) in scenes {
        items.push(json!({"kind": "scene", "value": label, "count": n}));
    }
    let uid_c = owner.to_string();
    let activities: Vec<(String, i64)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select a.label, count(*) as n from photo_activities a
                   join photo_items i on i.id = a.photo_id
                  where {} and {}
                  group by a.label order by n desc limit {limit}",
                not_trashed("i", &uid_c),
                owner_scope("i", &uid_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0),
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
    for (label, n) in activities {
        items.push(json!({"kind": "activity", "value": label, "count": n}));
    }
    let uid_c = owner.to_string();
    let years: Vec<(String, i64)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select strftime('%Y', taken_at, 'unixepoch') as y, count(*) as n
                   from photo_items
                  where {} and {}
                  group by y order by y desc limit {limit}",
                not_trashed("photo_items", &uid_c),
                owner_scope("photo_items", &uid_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0),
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
    for (y, n) in years {
        items.push(json!({"kind": "year", "value": y, "count": n}));
    }
    items
}

pub async fn search_suggest(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let owner = crate::video::uid_of(&req);
    let raw = match body.get("q") {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Null) | None => String::new(),
        Some(v) => js_string(Some(v)).trim().to_string(),
    };
    let raw_limit = body
        .get("limit")
        .and_then(|v| js_num(Some(v)))
        .filter(|n| n.is_finite() && *n != 0.0)
        .unwrap_or(5.0);
    let limit = raw_limit.clamp(1.0, 20.0).trunc() as i64;
    let like = like_pattern(&raw);
    let fts = fts_phrase(&raw);
    if raw.is_empty() {
        return json_ok(json!({"items": hot_suggestions(&state, &owner, limit).await}));
    }
    let mut items: Vec<Value> = Vec::new();
    let views = owned_cluster_views(&state, &owner).await;
    let like_c = like.clone();
    let rows: Vec<(String, String)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select id, coalesce(name,'') from photo_face_clusters
                  where name like {} escape '\\'",
                q(&like_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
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
    let mut persons: Vec<(String, i64)> = rows
        .into_iter()
        .map(|(id, name)| {
            let size = views.get(&id).map(|v| v.size).unwrap_or(0);
            (name, size)
        })
        .filter(|(_, size)| *size > 0)
        .collect();
    persons.sort_by(|a, b| b.1.cmp(&a.1));
    persons.truncate(limit as usize);
    for (name, size) in persons {
        items.push(json!({"kind": "person", "value": name, "count": size}));
    }
    let uid = owner.clone();
    let like_c = like.clone();
    let limit_c = limit;
    let scenes: Vec<(String, i64)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select s.label, count(*) as n from photo_scenes s
                   join photo_items i on i.id = s.photo_id
                  where s.label like {} escape '\\'
                    and {} and {}
                  group by s.label order by n desc limit {limit_c}",
                q(&like_c),
                not_trashed("i", &uid),
                owner_scope("i", &uid)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0),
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
    for (label, n) in scenes {
        items.push(json!({"kind": "scene", "value": label, "count": n}));
    }
    let uid = owner.clone();
    let like_c = like.clone();
    let limit_c = limit;
    let activities: Vec<(String, i64)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select a.label, count(*) as n from photo_activities a
                   join photo_items i on i.id = a.photo_id
                  where a.label like {} escape '\\'
                    and {} and {}
                  group by a.label order by n desc limit {limit_c}",
                q(&like_c),
                not_trashed("i", &uid),
                owner_scope("i", &uid)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0),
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
    for (label, n) in activities {
        items.push(json!({"kind": "activity", "value": label, "count": n}));
    }
    let uid = owner.clone();
    let like_c = like.clone();
    let limit_c = limit;
    let cameras: Vec<(String, i64)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select camera, count(*) as n from photo_items
                  where {} and {}
                    and camera is not null and camera like {} escape '\\'
                  group by camera order by n desc limit {limit_c}",
                not_trashed("photo_items", &uid),
                owner_scope("photo_items", &uid),
                q(&like_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0),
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
    for (camera, n) in cameras {
        items.push(json!({"kind": "camera", "value": camera, "count": n}));
    }
    let uid = owner.clone();
    let like_c = like.clone();
    let limit_c = limit;
    let files: Vec<(String, i64)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select rel_path as p, count(*) as n from photo_items
                  where {} and {}
                    and rel_path like {} escape '\\'
                  group by rel_path order by n desc limit {limit_c}",
                not_trashed("photo_items", &uid),
                owner_scope("photo_items", &uid),
                q(&like_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0),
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
    for (p, n) in files {
        let parts: Vec<&str> = p.split('/').collect();
        let name = parts
            .last()
            .copied()
            .filter(|s| !s.is_empty())
            .unwrap_or(&p)
            .to_string();
        items.push(json!({"kind": "filename", "value": name, "count": n}));
    }
    let like_c = like.clone();
    let fts_c = fts.clone();
    let limit_c = limit;
    let ocr: Vec<(String, i64)> = state
        .db
        .read(move |conn| {
            let cond = match &fts_c {
                Some(f) => format!(
                    "rowid in (select rowid from photo_ocr_fts where photo_ocr_fts match {})",
                    q(f)
                ),
                None => format!("text like {} escape '\\'", q(&like_c)),
            };
            let sql = format!(
                "select text, count(*) as n from photo_ocr
                  where {cond}
                  group by text order by n desc limit {limit_c}"
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0),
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
    for (text, n) in ocr {
        let value: String = text.chars().take(80).collect();
        items.push(json!({"kind": "ocr", "value": value, "count": n}));
    }
    let uid = owner;
    let like_c = like;
    let limit_c = limit;
    let years: Vec<(String, i64)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select strftime('%Y', taken_at, 'unixepoch') as y, count(*) as n
                   from photo_items
                  where {} and {}
                    and strftime('%Y', taken_at, 'unixepoch') like {} escape '\\'
                  group by y order by y desc limit {limit_c}",
                not_trashed("photo_items", &uid),
                owner_scope("photo_items", &uid),
                q(&like_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0),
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
    for (y, n) in years {
        items.push(json!({"kind": "year", "value": y, "count": n}));
    }
    items.truncate(100);
    json_ok(json!({"items": items}))
}

pub async fn faces_relations(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let raw_limit = js_num(query.get("limit")).unwrap_or(0.0);
    let limit = if raw_limit.is_finite() && raw_limit != 0.0 {
        raw_limit
    } else {
        200.0
    }
    .clamp(1.0, 1000.0)
    .trunc() as i64;
    let raw_offset = js_num(query.get("offset")).unwrap_or(0.0);
    let offset = if raw_offset.is_finite() {
        raw_offset.max(0.0).trunc() as i64
    } else {
        0
    };
    let owner = crate::video::uid_of(&req);
    let owner_c = owner.clone();
    let (total, edges): (i64, Vec<(String, String, i64)>) = state
        .db
        .read(move |conn| {
            let not_t = not_trashed("i", &owner_c);
            let scope = owner_scope("i", &owner_c);
            let total: i64 = conn.query_row(
                &format!(
                    "select count(*) as n from (
                       select fa.cluster_id as a, fb.cluster_id as b
                         from photo_faces fa
                         join photo_faces fb on fb.photo_id = fa.photo_id and fa.cluster_id < fb.cluster_id
                         join photo_items i on i.id = fa.photo_id
                        where {not_t} and {scope}
                          and fa.cluster_id is not null and fb.cluster_id is not null
                        group by fa.cluster_id, fb.cluster_id
                     ) t"
                ),
                [],
                |r| r.get(0),
            )?;
            let sql = format!(
                "select fa.cluster_id as a, fb.cluster_id as b, count(distinct fa.photo_id) as n
                   from photo_faces fa
                   join photo_faces fb on fb.photo_id = fa.photo_id and fa.cluster_id < fb.cluster_id
                   join photo_items i on i.id = fa.photo_id
                  where {not_t} and {scope}
                    and fa.cluster_id is not null and fb.cluster_id is not null
                  group by fa.cluster_id, fb.cluster_id
                  order by n desc, a asc, b asc
                  limit {limit} offset {offset}"
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                ))
            })?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok((total, out))
        })
        .await
        .unwrap_or((0, Vec::new()));
    let mut ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (a, b, _) in &edges {
        if seen.insert(a.clone()) {
            ids.push(a.clone());
        }
        if seen.insert(b.clone()) {
            ids.push(b.clone());
        }
    }
    let views = owned_cluster_views(&state, &owner).await;
    let nodes: Vec<Value> = if ids.is_empty() {
        Vec::new()
    } else {
        let id_list = ids.iter().map(|id| q(id)).collect::<Vec<_>>().join(", ");
        let rows: Vec<(String, String)> = state
            .db
            .read(move |conn| {
                let sql = format!(
                    "select id, coalesce(name,'') from photo_face_clusters where id in ({id_list})"
                );
                let mut st = conn.prepare(&sql)?;
                let mapped = st.query_map([], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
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
        rows.into_iter()
            .map(|(id, name)| {
                let v = views.get(&id);
                json!({
                    "id": id,
                    "name": name,
                    "size": v.map(|x| x.size).unwrap_or(0),
                    "coverFaceId": v.and_then(|x| x.cover_face_id.clone()),
                })
            })
            .collect()
    };
    let edge_values: Vec<Value> = edges
        .into_iter()
        .map(|(a, b, n)| json!({"a": a, "b": b, "photos": n}))
        .collect();
    json_ok(json!({
        "nodes": nodes,
        "edges": edge_values,
        "total": total,
        "offset": offset,
        "limit": limit,
    }))
}

pub async fn trash_preview(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let ids: Vec<String> = body
        .get("ids")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().map(|v| js_string(Some(v))).collect::<Vec<_>>())
        .unwrap_or_default();
    if ids.is_empty() {
        return json_ok(json!({"ids": [], "count": 0, "bytes": 0, "missing": 0}));
    }
    let owner = crate::video::uid_of(&req);
    let list = ids.iter().map(|id| q(id)).collect::<Vec<_>>().join(", ");
    let owner_c = owner.clone();
    let rows: Vec<(String, i64)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select id, size from photo_items
                  where {} and {} and id in ({list})",
                not_trashed("photo_items", &owner_c),
                owner_scope("photo_items", &owner_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0),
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
    let count = rows.len() as i64;
    let bytes: i64 = rows.iter().map(|r| r.1).sum();
    let result_ids: Vec<String> = rows.into_iter().map(|r| r.0).collect();
    json_ok(json!({
        "ids": result_ids,
        "count": count,
        "bytes": bytes,
        "missing": (ids.len() as i64 - count).max(0),
    }))
}

pub async fn trash_apply(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let ids = unique_ids(body.get("ids"), 5000);
    if ids.is_empty() {
        return err(&req, ApiError::bad_request("ids required"));
    }
    let owner = crate::video::uid_of(&req);
    let list = ids.iter().map(|id| q(id)).collect::<Vec<_>>().join(", ");
    let owner_c = owner.clone();
    let rows: Vec<(String, i64, Option<i64>)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select id,
                        coalesce((select s.in_trash from photo_item_user_state s
                                   where s.owner_id = {} and s.item_id = photo_items.id),0) as in_trash,
                        (select s.deleted_at from photo_item_user_state s
                          where s.owner_id = {} and s.item_id = photo_items.id) as deleted_at
                   from photo_items
                  where {} and id in ({list})",
                q(&owner_c),
                q(&owner_c),
                owner_scope("photo_items", &owner_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0),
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
    let operation_id = new_id();
    let ts = now_sec();
    let row_ids: Vec<String> = rows.iter().map(|r| r.0.clone()).collect();
    let item_ids_json = serde_json::to_string(&row_ids).unwrap_or_else(|_| "[]".into());
    let prev_json = serde_json::to_string(
        &rows
            .iter()
            .map(|(id, in_trash, deleted_at)| {
                json!({"id": id, "inTrash": in_trash, "deletedAt": deleted_at})
            })
            .collect::<Vec<_>>(),
    )
    .unwrap_or_else(|_| "[]".into());
    let op_c = operation_id.clone();
    let owner_c = owner.clone();
    let batch = format!("op_{operation_id}");
    let affected = state
        .db
        .write(move |tx| {
            let ids_c = row_ids.clone();
            trash_items(tx, &owner_c, &ids_c, &batch)?;
            tx.execute(
                &format!(
                    "insert into photo_operation_log
                       (id, uid, kind, item_ids, prev_json, created_at, undone_at)
                     values ({}, {}, 'trash', {}, {}, {ts}, null)",
                    q(&op_c),
                    q(&owner_c),
                    q(&item_ids_json),
                    q(&prev_json)
                ),
                [],
            )?;
            Ok(ids_c.len() as i64)
        })
        .await
        .unwrap_or(0);
    json_ok(json!({"operationId": operation_id, "count": affected}))
}

pub async fn operation_undo(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let id = match body.get("id") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(v) => js_string(Some(v)),
    };
    let id_c = id.clone();
    let row: Option<(String, String, String, Option<i64>)> = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&format!(
                "select id, uid, prev_json, undone_at from photo_operation_log where id = {}",
                q(&id_c)
            ))?;
            let mut rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(3)?,
                ))
            })?;
            match rows.next() {
                Some(v) => Ok(Some(v?)),
                None => Ok(None),
            }
        })
        .await
        .unwrap_or(None);
    let Some((row_id, uid, prev_json, undone_at)) = row else {
        return err(&req, ApiError::not_found("operation not found"));
    };
    if undone_at.is_some() {
        let mut e = ApiError::code(ErrorCode::Conflict, "operation already undone");
        e.status = 409;
        return err(&req, e);
    }
    let prev: Vec<(String, i64, Option<i64>)> = match serde_json::from_str::<Value>(&prev_json)
        .ok()
        .as_ref()
        .and_then(|v| v.as_array())
    {
        Some(arr) => arr
            .iter()
            .filter_map(|p| {
                Some((
                    p.get("id")?.as_str()?.to_string(),
                    p.get("inTrash").and_then(|v| v.as_i64()).unwrap_or(0),
                    p.get("deletedAt").and_then(|v| v.as_i64()),
                ))
            })
            .collect(),
        None => Vec::new(),
    };
    let restored = prev.len() as i64;
    let prev_c = prev.clone();
    let uid_c = uid.clone();
    let row_id_c = row_id.clone();
    let _ = state
        .db
        .write(move |tx| {
            let ts = now_sec();
            for (pid, in_trash, deleted_at) in &prev_c {
                tx.execute(
                    &format!(
                        "update photo_item_user_state
                            set in_trash = {}, deleted_at = {}, updated_at = {ts}
                          where owner_id = {} and item_id = {}",
                        in_trash,
                        deleted_at
                            .map(|x| x.to_string())
                            .unwrap_or_else(|| "null".to_string()),
                        q(&uid_c),
                        q(pid)
                    ),
                    [],
                )?;
            }
            tx.execute(
                &format!(
                    "update photo_operation_log set undone_at = {ts} where id = {}",
                    q(&row_id_c)
                ),
                [],
            )?;
            Ok(())
        })
        .await;
    json_ok(json!({"ok": true, "restored": restored}))
}

pub async fn operation_recent(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let raw_limit = js_num(query.get("limit")).unwrap_or(0.0);
    let limit = if raw_limit.is_finite() && raw_limit != 0.0 {
        raw_limit
    } else {
        20.0
    }
    .clamp(1.0, 100.0)
    .trunc() as i64;
    let owner = crate::video::uid_of(&req);
    let owner_c = owner.clone();
    let rows: Vec<(String, String, String, i64, Option<i64>)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select id, kind, item_ids, created_at, undone_at
                   from photo_operation_log
                  where uid = {}
                  order by created_at desc limit {limit}",
                q(&owner_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(4)?,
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
        .map(|(id, kind, item_ids, created_at, undone_at)| {
            let count = serde_json::from_str::<Value>(&item_ids)
                .ok()
                .and_then(|v| v.as_array().map(|a| a.len()))
                .unwrap_or(0) as i64;
            json!({
                "id": id,
                "kind": kind,
                "count": count,
                "createdAt": created_at,
                "undoneAt": undone_at,
            })
        })
        .collect();
    json_ok(json!({"items": items}))
}

pub async fn faces_rescan_preview(State(state): State<Arc<KernelState>>) -> Response {
    let row: (i64, i64, i64, i64, i64) = state
        .db
        .read(|conn| {
            let sql = "select
                (select count(*) from photo_items where in_trash = 0) as photos,
                (select count(*) from photo_faces) as face_rows,
                (select count(*) from photo_face_clusters) as clusters,
                (select count(*) from photo_items i
                  where i.in_trash = 0 and not exists (select 1 from photo_faces f where f.photo_id = i.id)) as missing_faces,
                (select count(*) from photo_items i
                  where i.in_trash = 0 and not exists (select 1 from photo_embeddings e where e.photo_id = i.id)) as pending_embeddings";
            let mut st = conn.prepare(sql)?;
            let mut rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                ))
            })?;
            Ok(rows.next().transpose()?.unwrap_or((0, 0, 0, 0, 0)))
        })
        .await
        .unwrap_or((0, 0, 0, 0, 0));
    json_ok(json!({
        "photos": row.0,
        "faceRows": row.1,
        "clusters": row.2,
        "missingFaces": row.3,
        "pendingEmbeddings": row.4,
        "rescanFaces": row.3,
    }))
}

pub async fn ai_rerun(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let photo_id = match body.get("photoId") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(v) => js_string(Some(v)),
    };
    let pid_c = photo_id.clone();
    let exists: Option<i64> = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&format!(
                "select labels_locked from photo_items where id = {}",
                q(&pid_c)
            ))?;
            let mut rows = st.query_map([], |r| r.get::<_, Option<i64>>(0))?;
            match rows.next() {
                Some(v) => Ok(v?.map(Some).unwrap_or(Some(0))),
                None => Ok(None),
            }
        })
        .await
        .unwrap_or(None);
    let Some(labels_locked) = exists else {
        return err(&req, ApiError::not_found("photo not found"));
    };
    let labels_locked = labels_locked == 1;
    let want_face = !matches!(body.get("face"), Some(Value::Bool(false)));
    let want_place = !matches!(body.get("place"), Some(Value::Bool(false)));
    let want_ocr = matches!(body.get("ocr"), Some(Value::Bool(true)));
    let want_activity = matches!(body.get("activity"), Some(Value::Bool(true)));
    if !want_face && !want_place && !want_ocr && !want_activity {
        return err(&req, ApiError::bad_request("nothing selected"));
    }
    let mut reset_c: Vec<String> = Vec::new();
    let mut ignored_c = Vec::new();
    if want_face {
        reset_c.push("face".to_string());
    }
    if want_place {
        if labels_locked {
            ignored_c.push("place".to_string());
        } else {
            reset_c.push("place".to_string());
        }
    }
    if want_ocr {
        reset_c.push("ocr".to_string());
    }
    if want_activity {
        if labels_locked {
            ignored_c.push("activity".to_string());
        } else {
            reset_c.push("activity".to_string());
        }
    }
    let pid_c = photo_id.clone();
    let _ = state
        .db
        .write(move |tx| {
            if want_face {
                tx.execute(
                    &format!("delete from photo_faces where photo_id = {}", q(&pid_c)),
                    [],
                )?;
            }
            if want_place && !labels_locked {
                tx.execute(
                    &format!("delete from photo_scenes where photo_id = {}", q(&pid_c)),
                    [],
                )?;
            }
            if want_ocr {
                tx.execute(
                    &format!("delete from photo_ocr where photo_id = {}", q(&pid_c)),
                    [],
                )?;
            }
            if want_activity && !labels_locked {
                tx.execute(
                    &format!(
                        "delete from photo_activities where photo_id = {}",
                        q(&pid_c)
                    ),
                    [],
                )?;
            }
            tx.execute(
                &format!(
                    "delete from photo_embeddings where photo_id = {}",
                    q(&pid_c)
                ),
                [],
            )?;
            Ok(())
        })
        .await;
    crate::photo::ai::photo_vector::invalidate_photo_vector_index();
    let reset = reset_c;
    let mut ignored = vec!["tags".to_string(), "describe".to_string()];
    ignored.extend(ignored_c);
    let _ = state.events.emit(
        "photo.rerun",
        Some(json!({"photoId": photo_id, "reset": reset})),
    );
    json_ok(json!({
        "photoId": photo_id,
        "reset": reset,
        "ignored": ignored,
        "queued": true,
    }))
}

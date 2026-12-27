//! 语义搜索：sidecar 词表解析 + 标签/活动/OCR/描述/路径/向量迟到融合（对齐 `photo/ai/semantic.ts`）。
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use colanas_http::query::parse_query;
use colanas_http::response::json_ok;
use colanas_http::state::KernelState;
use rusqlite::Connection;
use serde_json::{Map, Value, json};

use super::config::ai_config;
use super::photo_vector::score_photo_vector;
use super::sidecar::{ai_available, ensure_sidecar};
use crate::photo::state::{not_trashed, owner_scope};
use crate::photo::util::q;

const PET_WORDS: &[&str] = &["宠物", "猫", "狗", "鸟", "兔", "仓鼠", "动物", "喵", "汪"];

fn is_pet(s: &str) -> bool {
    PET_WORDS.iter().any(|w| s.contains(w))
}

#[derive(Clone)]
pub struct SemTag {
    pub label: String,
    pub score: f64,
    pub hits: f64,
    pub from: Vec<String>,
}

#[derive(Clone)]
pub struct SemComp {
    pub key: String,
    pub binding: String,
    pub tag: String,
    pub via: String,
}

#[derive(Clone, Default)]
pub struct ParsedQuery {
    pub normalized: String,
    pub tags: Vec<SemTag>,
    pub unmatched: Vec<String>,
    pub components: Vec<SemComp>,
}

fn apply_pet_filter(mut p: ParsedQuery, enabled: bool) -> ParsedQuery {
    if enabled {
        return p;
    }
    p.tags.retain(|t| !is_pet(&t.label));
    for c in p.components.iter_mut() {
        if is_pet(&c.tag) || is_pet(&c.binding) {
            c.tag = String::new();
            c.via = "filtered_pet".to_string();
        }
    }
    p
}

fn parse_value(v: &Value) -> ParsedQuery {
    let normalized = v
        .get("normalized")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let mut tags = Vec::new();
    if let Some(arr) = v.get("tags").and_then(|x| x.as_array()) {
        for t in arr {
            let label = t
                .get("label")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let score = t.get("score").and_then(|x| x.as_f64()).unwrap_or(0.0);
            let hits = t
                .get("hits")
                .and_then(|x| x.as_f64())
                .filter(|x| *x != 0.0)
                .unwrap_or(1.0);
            let from = t
                .get("from")
                .and_then(|x| x.as_array())
                .map(|a| {
                    a.iter()
                        .map(|x| match x {
                            Value::String(s) => s.clone(),
                            other => other.to_string(),
                        })
                        .collect()
                })
                .unwrap_or_default();
            tags.push(SemTag {
                label,
                score,
                hits,
                from,
            });
        }
    }
    let unmatched = v
        .get("unmatched")
        .and_then(|x| x.as_array())
        .map(|a| {
            a.iter()
                .map(|x| match x {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    let mut components = Vec::new();
    if let Some(arr) = v.get("components").and_then(|x| x.as_array()) {
        for c in arr {
            let get = |k: &str| {
                c.get(k)
                    .map(|x| match x {
                        Value::String(s) => s.clone(),
                        Value::Null => String::new(),
                        other => other.to_string(),
                    })
                    .unwrap_or_default()
            };
            components.push(SemComp {
                key: get("key"),
                binding: get("binding"),
                tag: get("tag"),
                via: get("via"),
            });
        }
    }
    ParsedQuery {
        normalized,
        tags,
        unmatched,
        components,
    }
}

pub async fn parse_query_sidecar(state: &KernelState, query: &str) -> Option<ParsedQuery> {
    if !ai_available() {
        return None;
    }
    let s = ensure_sidecar(state).await.ok()?;
    let v = s
        .request("semantic", json!({"query": query}), 30_000)
        .await
        .ok()?;
    let parsed = parse_value(&v);
    let pet_on = ai_config(state).pet_enabled;
    Some(apply_pet_filter(parsed, pet_on))
}

#[derive(Clone)]
pub struct SemHit {
    pub id: String,
    pub score: f64,
    pub matched: Vec<String>,
}

#[derive(Clone)]
pub struct SemTagDetail {
    pub label: String,
    pub score: f64,
    pub hits: f64,
}

#[derive(Clone, Default)]
pub struct SemScore {
    pub hits: Vec<SemHit>,
    pub tags: Vec<String>,
    pub tags_detail: Vec<SemTagDetail>,
    pub unmatched: Vec<String>,
    pub degraded: bool,
    pub reason: String,
}

fn like_pattern(query: &str) -> String {
    let mut out = String::from("%");
    for c in query.chars() {
        if c.is_whitespace() || c == '\u{3000}' {
            continue;
        }
        if c == '\\' || c == '%' || c == '_' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

fn fts_phrase(query: &str) -> Option<String> {
    let term = query.trim();
    if term.encode_utf16().count() < 3 {
        return None;
    }
    Some(format!("\"{}\"", term.replace('"', "\"\"")))
}

struct ScoreRec {
    score: f64,
    matched: Vec<String>,
    matched_set: HashSet<String>,
}

fn bump(
    id: String,
    value: f64,
    label: &str,
    order: &mut Vec<String>,
    index: &mut HashMap<String, usize>,
    recs: &mut Vec<ScoreRec>,
) {
    if let Some(&i) = index.get(&id) {
        recs[i].score += value;
        if recs[i].matched_set.insert(label.to_string()) {
            recs[i].matched.push(label.to_string());
        }
    } else {
        let i = recs.len();
        index.insert(id.clone(), i);
        order.push(id);
        let mut matched_set = HashSet::new();
        matched_set.insert(label.to_string());
        recs.push(ScoreRec {
            score: value,
            matched: vec![label.to_string()],
            matched_set,
        });
    }
}

fn round3(v: f64) -> f64 {
    format!("{:.3}", v).parse::<f64>().unwrap_or(v)
}

fn read_ids(conn: &Connection, sql: &str) -> Vec<String> {
    let Ok(mut st) = conn.prepare(sql) else {
        return Vec::new();
    };
    let Ok(rows) = st.query_map([], |r| r.get::<_, String>(0)) else {
        return Vec::new();
    };
    rows.filter_map(|x| x.ok()).collect()
}

pub async fn score_semantic(state: &KernelState, q_in: &str, uid: &str, limit_in: f64) -> SemScore {
    let query = q_in.trim().to_string();
    let limit = if limit_in == 0.0 || !limit_in.is_finite() {
        300.0
    } else {
        limit_in
    }
    .clamp(1.0, 300.0) as usize;
    if query.is_empty() {
        return SemScore::default();
    }
    let parsed = parse_query_sidecar(state, &query).await;
    let degraded = parsed.is_none();
    let reason = if degraded {
        "语义词表不可用，已降级为标签 / 文字搜索".to_string()
    } else {
        String::new()
    };
    let mut tags_detail: Vec<SemTagDetail> = Vec::new();
    if let Some(p) = &parsed {
        for t in p.tags.iter().take(8) {
            if !t.label.is_empty() {
                tags_detail.push(SemTagDetail {
                    label: t.label.clone(),
                    score: t.score,
                    hits: t.hits,
                });
            }
        }
    }
    let tags: Vec<String> = tags_detail.iter().map(|t| t.label.clone()).collect();
    let like = like_pattern(&query);
    let fts = fts_phrase(&query);
    let uid_s = uid.to_string();
    let tags_c = tags.clone();
    let like_c = like.clone();
    let fts_c = fts.clone();

    // ---- 标签集合 + OCR / caption / path ----
    let (sets, ocr_rows, caption_rows, path_rows) = state
        .db
        .read(move |conn| {
            let own = format!("{} and {}", not_trashed("i", &uid_s), owner_scope("i", &uid_s));
            let mut sets: Vec<Vec<String>> = Vec::new();
            for tag in &tags_c {
                let mut ids: Vec<String> = Vec::new();
                let mut seen: HashSet<String> = HashSet::new();
                let scene_sql = format!(
                    "select s.photo_id as id from photo_scenes s join photo_items i on i.id = s.photo_id
                      where s.label = {} and {own} limit 5000",
                    q(tag)
                );
                for id in read_ids(conn, &scene_sql) {
                    if seen.insert(id.clone()) {
                        ids.push(id);
                    }
                }
                let act_sql = format!(
                    "select a.photo_id as id from photo_activities a join photo_items i on i.id = a.photo_id
                      where a.label = {} and a.score >= 0.078 and {own} limit 5000",
                    q(tag)
                );
                for id in read_ids(conn, &act_sql) {
                    if seen.insert(id.clone()) {
                        ids.push(id);
                    }
                }
                sets.push(ids);
            }
            let ocr_sql = if let Some(fts) = &fts_c {
                format!(
                    "select o.photo_id as id from photo_ocr o join photo_items i on i.id = o.photo_id
                      where o.rowid in (select rowid from photo_ocr_fts where photo_ocr_fts match {})
                        and {own} limit 3000",
                    q(fts)
                )
            } else {
                format!(
                    "select o.photo_id as id from photo_ocr o join photo_items i on i.id = o.photo_id
                      where o.text like {} escape '\\' and {own} limit 3000",
                    q(&like_c)
                )
            };
            let ocr_rows = read_ids(conn, &ocr_sql);
            let caption_rows = (|| -> Vec<String> {
                let l = q(&like_c);
                let cond = if let Some(fts) = &fts_c {
                    format!(
                        "c.rowid in (select rowid from photo_captions_fts where photo_captions_fts match {})",
                        q(fts)
                    )
                } else {
                    format!("c.caption like {l} escape '\\'")
                };
                let sql = format!(
                    "select c.photo_id as id from photo_captions c join photo_items i on i.id = c.photo_id
                      where ({cond} or c.tags like {l} escape '\\' or c.activity like {l} escape '\\')
                        and {own} limit 3000"
                );
                read_ids(conn, &sql)
            })();
            let path_sql = format!(
                "select i.id from photo_items i where {own} and i.rel_path like {} escape '\\' limit 3000",
                q(&like_c)
            );
            let path_rows = read_ids(conn, &path_sql);
            Ok((sets, ocr_rows, caption_rows, path_rows))
        })
        .await
        .unwrap_or_else(|_| (Vec::new(), Vec::new(), Vec::new(), Vec::new()));

    let non_empty: Vec<&Vec<String>> = sets.iter().filter(|s| !s.is_empty()).collect();
    let mut base: HashSet<String> = HashSet::new();
    if !non_empty.is_empty() {
        base = non_empty[0].iter().cloned().collect();
        for s in non_empty.iter().skip(1) {
            let mut next: HashSet<String> = HashSet::new();
            for id in &base {
                if s.iter().any(|x| x == id) {
                    next.insert(id.clone());
                }
            }
            if next.is_empty() {
                break;
            }
            base = next;
        }
        if base.is_empty() {
            for s in &non_empty {
                for id in s.iter() {
                    base.insert(id.clone());
                }
            }
        }
    }

    let mut order: Vec<String> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut recs: Vec<ScoreRec> = Vec::new();
    // 按 label 集合遍历（sets 与 tags 一一对应；空标签也保留对应关系）
    for (i, ids) in sets.iter().enumerate() {
        let tag_label = tags.get(i).cloned().unwrap_or_default();
        for id in ids {
            if sets.len() > 1 && !base.contains(id) {
                continue;
            }
            bump(
                id.clone(),
                1.0,
                &tag_label,
                &mut order,
                &mut index,
                &mut recs,
            );
        }
    }
    for rec in recs.iter_mut() {
        let n = rec.matched.len();
        rec.score *= 1.0 + 0.35 * (n.saturating_sub(1)) as f64;
    }
    for id in ocr_rows {
        bump(id, 0.8, "ocr", &mut order, &mut index, &mut recs);
    }
    for id in caption_rows {
        bump(id, 0.6, "caption", &mut order, &mut index, &mut recs);
    }
    for id in path_rows {
        bump(id, 0.3, "path", &mut order, &mut index, &mut recs);
    }

    let pet_on = ai_config(state).pet_enabled;
    let mut vec_keys: Vec<String> = Vec::new();
    if let Some(p) = &parsed {
        for t in &p.tags {
            for key in &t.from {
                if (pet_on || !is_pet(key)) && !vec_keys.contains(key) {
                    vec_keys.push(key.clone());
                }
            }
        }
    }
    const VISUAL_BUDGET: usize = 120;
    let room = VISUAL_BUDGET.saturating_sub(recs.len());
    if room > 0 && (!vec_keys.is_empty() || !tags.is_empty()) {
        let vis = score_photo_vector(state, &vec_keys, &tags, uid, room as f64, None).await;
        for h in vis.hits {
            if index.contains_key(&h.id) {
                continue;
            }
            let val = round3(0.15 + h.score * 0.5);
            bump(h.id, val, "视觉相似", &mut order, &mut index, &mut recs);
        }
    }

    let mut idxs: Vec<usize> = (0..recs.len()).collect();
    idxs.sort_by(|&a, &b| {
        recs[b]
            .score
            .partial_cmp(&recs[a].score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.cmp(&b))
    });
    let mut hits: Vec<SemHit> = Vec::new();
    for i in idxs.into_iter().take(limit) {
        hits.push(SemHit {
            id: order[i].clone(),
            score: round3(recs[i].score),
            matched: recs[i].matched.clone(),
        });
    }
    let unmatched = parsed
        .as_ref()
        .map(|p| p.unmatched.clone())
        .unwrap_or_default();
    let final_reason = if hits.is_empty() {
        if reason.is_empty() {
            "没有匹配的照片".to_string()
        } else {
            reason.clone()
        }
    } else {
        reason.clone()
    };
    SemScore {
        hits,
        tags,
        tags_detail,
        unmatched,
        degraded,
        reason: final_reason,
    }
}

fn qs(query: &Map<String, Value>, key: &str) -> String {
    match query.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Array(a)) => a.first().and_then(|x| x.as_str()).unwrap_or("").to_string(),
        _ => String::new(),
    }
}

pub async fn semantic_parse(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let query = parse_query(req.uri().query());
    let q_raw = qs(&query, "q");
    let parsed = parse_query_sidecar(&state, &q_raw).await;
    let Some(parsed) = parsed else {
        return json_ok(json!({
            "ok": false,
            "normalized": q_raw,
            "components": [],
            "unmatched": [],
            "tags": [],
            "reason": "语义词表不可用（缺模型或 sidecar）",
        }));
    };
    let ok = !parsed.tags.is_empty();
    let normalized = if parsed.normalized.is_empty() {
        q_raw
    } else {
        parsed.normalized.clone()
    };
    let components: Vec<Value> = parsed
        .components
        .iter()
        .map(|c| {
            json!({
                "key": c.key,
                "binding": c.binding,
                "tag": c.tag,
                "via": c.via,
            })
        })
        .collect();
    let tags: Vec<Value> = parsed
        .tags
        .iter()
        .map(|t| json!({"label": t.label, "score": t.score, "hits": t.hits}))
        .collect();
    let mut out = json!({
        "ok": ok,
        "normalized": normalized,
        "components": components,
        "unmatched": parsed.unmatched,
        "tags": tags,
    });
    if !ok {
        out.as_object_mut()
            .unwrap()
            .insert("reason".into(), json!("no_component"));
    }
    json_ok(out)
}

pub async fn semantic_search(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = crate::video::uid_of(&req);
    let query = parse_query(req.uri().query());
    let qv = qs(&query, "q").trim().to_string();
    if qv.is_empty() {
        return json_ok(json!({
            "normalized": "",
            "tags": [],
            "unmatched": [],
            "items": [],
            "degraded": false,
            "reason": "",
        }));
    }
    let score = score_semantic(&state, &qv, &uid, 300.0).await;
    let tags_json: Vec<Value> = score
        .tags_detail
        .iter()
        .map(|t| json!({"label": t.label, "score": t.score, "hits": t.hits}))
        .collect();
    if score.hits.is_empty() {
        return json_ok(json!({
            "normalized": qv,
            "tags": tags_json,
            "unmatched": score.unmatched,
            "items": [],
            "degraded": score.degraded,
            "reason": score.reason,
        }));
    }
    let ids: Vec<String> = score.hits.iter().map(|h| h.id.clone()).collect();
    let uid_c = uid.clone();
    let sql = format!(
        "select id, rel_path, taken_at from photo_items
          where id in {} and {}",
        crate::photo::util::in_list(&ids),
        not_trashed("photo_items", &uid_c)
    );
    let photos: Vec<(String, String, i64)> = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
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
    let by_id: HashMap<String, (String, i64)> = photos
        .into_iter()
        .map(|(id, rel, taken)| (id, (rel, taken)))
        .collect();
    let items: Vec<Value> = score
        .hits
        .iter()
        .filter_map(|h| {
            by_id.get(&h.id).map(|(path, taken)| {
                json!({
                    "id": h.id,
                    "path": path,
                    "takenAt": taken,
                    "score": h.score,
                    "matched": h.matched,
                })
            })
        })
        .collect();
    json_ok(json!({
        "normalized": qv,
        "tags": tags_json,
        "unmatched": score.unmatched,
        "items": items,
        "degraded": score.degraded,
        "reason": score.reason,
    }))
}

//! 手机相册备份 4 路由（对齐 `photo/backup.ts`）：check / check_content / commit / status。
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use colanas_core::json_util::js_string;
use colanas_http::body_json;
use colanas_http::response::json_ok;
use colanas_http::state::KernelState;
use serde_json::{Value, json};

use super::content_md5::{FingerprintRow, preserve_original_fingerprint};
use super::deleted_fp::find_deleted_matches;
use super::state::{not_trashed, owner_scope};
use super::util::{now_sec, q};

fn list_i64(vals: &[i64]) -> String {
    vals.iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

fn js_str(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => js_string(Some(other)),
    }
}

fn basename_of(rel_path: &str) -> String {
    let parts: Vec<&str> = rel_path.split('/').collect();
    parts.last().copied().unwrap_or("").to_string()
}

fn valid_md5_lower(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub async fn backup_check(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = crate::video::uid_of(&req);
    let body = body_json(&req);
    let files: Vec<Value> = body
        .get("files")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .take(2000)
        .collect();
    // 1) 内容 MD5 命中（按账号库范围，不排除回收站）
    let mut md5s: Vec<String> = Vec::new();
    for f in &files {
        let m = js_str(f.get("md5")).trim().to_string();
        if !m.is_empty() {
            md5s.push(m);
        }
    }
    let mut md5_set: HashSet<String> = HashSet::new();
    for chunk in md5s.chunks(400) {
        let list = chunk.iter().map(|m| q(m)).collect::<Vec<_>>().join(", ");
        let uid_c = uid.clone();
        let rows: Vec<String> = state
            .db
            .read(move |conn| {
                let sql = format!(
                    "select distinct content_md5 from photo_items
                      where content_md5 in ({list})
                        and library_id in (select id from photo_library_scope where owner_id={})",
                    q(&uid_c)
                );
                let mut st = conn.prepare(&sql)?;
                let mapped = st.query_map([], |r| r.get::<_, String>(0))?;
                let mut out = Vec::new();
                for r in mapped {
                    out.push(r?);
                }
                Ok(out)
            })
            .await
            .unwrap_or_default();
        for r in rows {
            md5_set.insert(r);
        }
    }
    // 2) 同名同大小：按 size / orig_size 撞车筛候选，再比 basename
    let mut sizes: Vec<i64> = Vec::new();
    let mut seen_sizes: HashSet<i64> = HashSet::new();
    for f in &files {
        let s = f.get("size").and_then(|v| v.as_f64()).unwrap_or(0.0) as i64;
        if seen_sizes.insert(s) && sizes.len() < 500 {
            sizes.push(s);
        }
    }
    let mut name_key: HashSet<String> = HashSet::new();
    if !sizes.is_empty() {
        let list = list_i64(&sizes);
        let uid_c = uid.clone();
        let rows: Vec<(String, i64, i64)> = state
            .db
            .read(move |conn| {
                let sql = format!(
                    "select rel_path, size, orig_size from photo_items
                      where {} and {}
                        and (size in ({list}) or orig_size in ({list}))",
                    not_trashed("photo_items", &uid_c),
                    owner_scope("photo_items", &uid_c)
                );
                let mut st = conn.prepare(&sql)?;
                let mapped = st.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                        r.get::<_, Option<i64>>(2)?.unwrap_or(0),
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
        for (rel_path, size, orig_size) in rows {
            let name = basename_of(&rel_path);
            name_key.insert(format!("{name}\u{0}{size}"));
            if orig_size > 0 {
                name_key.insert(format!("{name}\u{0}{orig_size}"));
            }
        }
    }
    let mut exists: Vec<Value> = Vec::new();
    let mut missing: Vec<Value> = Vec::new();
    let mut missing_bytes = 0i64;
    for f in &files {
        let name = js_str(f.get("name"));
        let size = f.get("size").and_then(|v| v.as_f64()).unwrap_or(0.0) as i64;
        let md5 = js_str(f.get("md5"));
        let hit = (!md5.is_empty() && md5_set.contains(&md5))
            || name_key.contains(&format!("{name}\u{0}{size}"));
        let item = json!({"name": name, "size": size, "md5": md5});
        if hit {
            exists.push(item);
        } else {
            missing.push(item);
            missing_bytes += size;
        }
    }
    json_ok(json!({
        "exists": exists,
        "missing": missing,
        "total": files.len(),
        "missingBytes": missing_bytes,
    }))
}

pub async fn backup_check_content(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = crate::video::uid_of(&req);
    let body = body_json(&req);
    let raw_items: Vec<Value> = body
        .get("items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .take(2000)
        .collect();
    let mut requested_sizes: Vec<i64> = Vec::new();
    let mut size_set: HashSet<i64> = HashSet::new();
    let mut wanted_order: Vec<i64> = Vec::new();
    let mut wanted: HashMap<i64, Vec<String>> = HashMap::new();
    let mut all_md5: HashSet<String> = HashSet::new();
    for it in &raw_items {
        let size = it.get("size").and_then(|v| v.as_f64()).unwrap_or(0.0) as i64;
        if size <= 0 {
            continue;
        }
        if size_set.insert(size) {
            requested_sizes.push(size);
        }
        let md5 = js_str(it.get("md5")).trim().to_lowercase();
        if !valid_md5_lower(&md5) {
            continue;
        }
        if !wanted.contains_key(&size) {
            wanted_order.push(size);
            wanted.insert(size, Vec::new());
        }
        if let Some(v) = wanted.get_mut(&size)
            && !v.contains(&md5)
        {
            v.push(md5.clone());
        }
        all_md5.insert(md5);
    }
    if requested_sizes.is_empty() {
        return json_ok(json!({"matched": [], "absent": [], "scanned": 0, "hashed": 0}));
    }
    // 1) size 存在性预检
    let mut present: HashSet<i64> = HashSet::new();
    for chunk in requested_sizes.chunks(300) {
        let list = list_i64(chunk);
        let uid_c = uid.clone();
        let req_set: HashSet<i64> = requested_sizes.iter().copied().collect();
        let rows: Vec<(i64, i64)> = state
            .db
            .read(move |conn| {
                let sql = format!(
                    "select p.size, p.orig_size from photo_items p
                      where {} and {}
                        and (p.size in ({list}) or p.orig_size in ({list}))
                      limit 20000",
                    not_trashed("p", &uid_c),
                    owner_scope("p", &uid_c)
                );
                let mut st = conn.prepare(&sql)?;
                let mapped = st.query_map([], |r| {
                    Ok((
                        r.get::<_, Option<i64>>(0)?.unwrap_or(0),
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
        for (size, orig_size) in rows {
            for v in [size, orig_size] {
                if v > 0 && req_set.contains(&v) {
                    present.insert(v);
                }
            }
        }
    }
    let dead = find_deleted_matches(&state, &uid, &requested_sizes).await;
    for v in &dead.sizes {
        present.insert(*v);
    }
    let absent: Vec<i64> = requested_sizes
        .iter()
        .copied()
        .filter(|s| !present.contains(s))
        .collect();
    // 2) 内容比对（带 md5 且 size 有候选）
    let candidate_sizes: Vec<i64> = wanted_order
        .iter()
        .copied()
        .filter(|s| present.contains(s))
        .collect();
    let mut matched: Vec<String> = Vec::new();
    let mut matched_set: HashSet<String> = HashSet::new();
    let add_matched = |m: String, matched: &mut Vec<String>, set: &mut HashSet<String>| {
        if set.insert(m.clone()) {
            matched.push(m);
        }
    };
    let mut scanned = 0i64;
    let mut hashed = 0i64;
    const HASH_CAP: i64 = 1024;
    for chunk in candidate_sizes.chunks(300) {
        if matched.len() >= all_md5.len() || hashed >= HASH_CAP {
            break;
        }
        let list = list_i64(chunk);
        let uid_c = uid.clone();
        let rows: Vec<FingerprintRow> = state
            .db
            .read(move |conn| {
                let sql = format!(
                    "select p.id, p.rel_path, p.size, p.orig_size, p.content_md5, l.root_path
                       from photo_items p join photo_libraries l on l.id = p.library_id
                      where {} and {}
                        and (p.size in ({list}) or p.orig_size in ({list}))
                      limit 2000",
                    not_trashed("p", &uid_c),
                    owner_scope("p", &uid_c)
                );
                let mut st = conn.prepare(&sql)?;
                let mapped = st.query_map([], |r| {
                    Ok(FingerprintRow {
                        id: r.get(0)?,
                        rel_path: r.get(1)?,
                        size: r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                        orig_size: r.get(3)?,
                        content_md5: r.get(4)?,
                        root_path: r.get(5)?,
                    })
                })?;
                let mut out = Vec::new();
                for r in mapped {
                    out.push(r?);
                }
                Ok(out)
            })
            .await
            .unwrap_or_default();
        for row in rows {
            if hashed >= HASH_CAP {
                break;
            }
            let db_size = row.size;
            let orig_size = row.orig_size.unwrap_or(0);
            let cands = wanted.get(&db_size).or_else(|| wanted.get(&orig_size));
            let Some(cands) = cands else { continue };
            if cands.is_empty() {
                continue;
            }
            scanned += 1;
            let old_md5 = row
                .content_md5
                .clone()
                .unwrap_or_default()
                .trim()
                .to_lowercase();
            let (fp_md5, _fp_orig) = preserve_original_fingerprint(&state, &row).await;
            if !fp_md5.is_empty() && fp_md5 != old_md5 {
                hashed += 1;
            }
            if !fp_md5.is_empty() && cands.contains(&fp_md5) {
                add_matched(fp_md5, &mut matched, &mut matched_set);
            }
        }
    }
    // 墓碑里带 md5 的直接算命中
    for m in &dead.md5s {
        if all_md5.contains(m) {
            add_matched(m.clone(), &mut matched, &mut matched_set);
        }
    }
    // 墓碑只留 size：这个 size 上报什么 md5 都当成已备份过
    for s in &dead.size_only {
        if let Some(cands) = wanted.get(s) {
            for m in cands {
                add_matched(m.clone(), &mut matched, &mut matched_set);
            }
        }
    }
    json_ok(json!({
        "matched": matched,
        "absent": absent,
        "scanned": scanned,
        "hashed": hashed,
    }))
}

pub async fn backup_commit(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = crate::video::uid_of(&req);
    let body = body_json(&req);
    let id = uuid::Uuid::new_v4().to_string();
    let ts = now_sec();
    let source_raw = match body.get("source") {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(Value::Null) | None | Some(Value::String(_)) => "mobile".to_string(),
        Some(other) => js_string(Some(other)),
    };
    let source: String = source_raw.chars().take(64).collect();
    let num = |k: &str| body.get(k).and_then(|v| v.as_f64()).unwrap_or(0.0) as i64;
    let (total, uploaded, skipped, bytes) =
        (num("total"), num("uploaded"), num("skipped"), num("bytes"));
    let id_c = id.clone();
    let uid_c = uid.clone();
    let source_c = source.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into photo_backup_jobs
                  (id, owner_id, source, created_at, finished_at, total, uploaded, skipped, bytes)
                 values (?1,?2,?3,?4,?4,?5,?6,?7,?8)",
                rusqlite::params![id_c, uid_c, source_c, ts, total, uploaded, skipped, bytes],
            )?;
            Ok(())
        })
        .await;
    json_ok(json!({
        "job": {
            "id": id,
            "source": source,
            "createdAt": ts,
            "finishedAt": ts,
            "total": total,
            "uploaded": uploaded,
            "skipped": skipped,
            "bytes": bytes,
        }
    }))
}

pub async fn backup_status(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = crate::video::uid_of(&req);
    let uid_c = uid.clone();
    let rows: Vec<(String, String, i64, Option<i64>, i64, i64, i64, i64)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select id, source, created_at, finished_at, total, uploaded, skipped, bytes
                   from photo_backup_jobs where owner_id={} order by created_at desc limit 20",
                q(&uid_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(5)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(6)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(7)?.unwrap_or(0),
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
        .map(
            |(id, source, created_at, finished_at, total, uploaded, skipped, bytes)| {
                json!({
                    "id": id,
                    "source": source,
                    "createdAt": created_at,
                    "finishedAt": finished_at,
                    "total": total,
                    "uploaded": uploaded,
                    "skipped": skipped,
                    "bytes": bytes,
                })
            },
        )
        .collect();
    json_ok(json!({"items": items}))
}

//! 删除 / 回收站 / 清理 / pHash 12 路由（`routes/delete.ts`、`curation.ts`、`phash.ts`）。
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use super::util::js_num;
use axum::extract::{Request, State};
use axum::response::Response;
use colanas_core::error::ApiError;
use colanas_http::body_json;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use rusqlite::Connection;
use serde_json::{Map, Value, json};

use super::state::{
    not_trashed, owner_scope, record_deleted_fingerprints, remove_items_for_user, trash_items,
};
use super::util::{in_list, limit_of, new_id, now_sec, q, str_of, string_array, unique_ids};

pub(super) const TRASH_RETENTION_DAYS: i64 = 30;

fn photo_item_abs(root_path: &str, rel_path: &str) -> String {
    let raw = rel_path.trim();
    let root = crate::files::fs_root::files_root();
    let mut cands: Vec<String> = Vec::new();
    if crate::files::fs_root::is_absolute_input(Some(raw)) {
        cands.push(
            crate::files::fs_root::resolve_abs(&crate::files::fs_root::absolute_input(raw))
                .to_string_lossy()
                .to_string(),
        );
    }
    if let Ok(v) = crate::files::fs_root::resolve_in_root(&root, Some(raw)) {
        cands.push(v);
    }
    let base = if crate::files::fs_root::is_absolute_input(Some(root_path)) {
        Some(
            crate::files::fs_root::resolve_abs(&crate::files::fs_root::absolute_input(root_path))
                .to_string_lossy()
                .to_string(),
        )
    } else {
        crate::files::fs_root::resolve_in_root(&root, Some(root_path)).ok()
    };
    if let Some(base) = base {
        if let Ok(v) = crate::files::fs_root::resolve_in_root(&base, Some(raw)) {
            cands.push(v);
        }
    }
    if cands.is_empty() {
        return std::path::Path::new(&root)
            .join(raw)
            .to_string_lossy()
            .to_string();
    }
    cands
        .iter()
        .find(|p| std::path::Path::new(p).exists())
        .cloned()
        .unwrap_or_else(|| cands[0].clone())
}

pub(super) fn delete_rows(conn: &Connection, ids: &[String]) -> rusqlite::Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let list = in_list(ids);
    for table in [
        "photo_scenes",
        "photo_activities",
        "photo_ocr",
        "photo_embeddings",
        "photo_faces",
        "photo_gps_candidates",
    ] {
        conn.execute(&format!("delete from {table} where photo_id in {list}"), [])?;
    }
    for table in ["photo_album_items", "photo_item_user_state"] {
        conn.execute(&format!("delete from {table} where item_id in {list}"), [])?;
    }
    conn.execute(&format!("delete from photo_items where id in {list}"), [])?;
    crate::photo::ai::photo_vector::invalidate_photo_vector_index();
    Ok(())
}

fn shared_flags(conn: &Connection, ids: &[String]) -> rusqlite::Result<HashMap<String, bool>> {
    let mut out = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let sql = format!(
        "select i.id, (select count(*) from photo_library_shares s where s.library_id=i.library_id) as n
           from photo_items i where i.id in {}",
        in_list(ids)
    );
    let mut st = conn.prepare(&sql)?;
    let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
    for r in rows {
        let (id, n) = r?;
        out.insert(id, n > 0);
    }
    Ok(out)
}

fn delete_photos_permanently(state: &KernelState, owner: &str, ids: &[String]) -> i64 {
    let _ = state;
    let _ = owner;
    let _ = ids;
    0
}

async fn delete_photos_permanently_async(
    state: &KernelState,
    owner: &str,
    ids: Vec<String>,
) -> i64 {
    if ids.is_empty() {
        return 0;
    }
    let owner_c = owner.to_string();
    state
        .db
        .write(move |tx| {
            let owned: Vec<String> = {
                let sql = format!(
                    "select id from photo_items i where i.id in {} and {}",
                    in_list(&ids),
                    owner_scope("i", &owner_c)
                );
                let mut st = tx.prepare(&sql)?;
                let rows = st.query_map([], |r| r.get::<_, String>(0))?;
                rows.filter_map(|x| x.ok()).collect()
            };
            if owned.is_empty() {
                return Ok(0);
            }
            let _ = record_deleted_fingerprints(tx, &owner_c, &owned);
            let flags = shared_flags(tx, &owned)?;
            let physical: Vec<String> = owned
                .iter()
                .filter(|id| !flags.get(*id).copied().unwrap_or(false))
                .cloned()
                .collect();
            let personal: Vec<String> = owned
                .iter()
                .filter(|id| flags.get(*id).copied().unwrap_or(false))
                .cloned()
                .collect();
            delete_rows(tx, &physical)?;
            let _ = remove_items_for_user(tx, &owner_c, &personal)?;
            Ok(owned.len() as i64)
        })
        .await
        .unwrap_or(0)
}

pub async fn photo_delete(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = crate::video::uid_of(&req);
    let body = body_json(&req);
    let ids = unique_ids(body.get("ids"), 500);
    if ids.is_empty() {
        return error_response(&ApiError::bad_request("ids required"), &rid);
    }
    let to_trash = matches!(body.get("toTrash"), Some(Value::Bool(true)));
    if to_trash {
        let batch_id = new_id();
        let owner_c = owner.clone();
        let batch_c = batch_id.clone();
        let count = state
            .db
            .write(move |tx| {
                let (n, visible) = trash_items(tx, &owner_c, &ids, &batch_c)?;
                if n > 0 {
                    let _ = record_deleted_fingerprints(tx, &owner_c, &visible);
                    tx.execute(
                        "insert into photo_delete_batches (id,owner_id,kind,item_count,created_at)
                         values (?1,?2,'delete',?3,?4)",
                        rusqlite::params![batch_c, owner_c, n as i64, now_sec()],
                    )?;
                }
                Ok(n as i64)
            })
            .await
            .unwrap_or(0);
        return json_ok(json!({
            "count": count,
            "trashed": true,
            "batchId": if count > 0 { Some(batch_id) } else { None },
        }));
    }
    let count = delete_photos_permanently_async(&state, &owner, ids).await;
    json_ok(json!({"count": count, "trashed": false, "batchId": Value::Null}))
}

#[derive(Clone)]
struct PhashState {
    running: bool,
    phase: &'static str,
    done: i64,
    total: i64,
    groups: i64,
    failed: i64,
    owner: String,
}

fn phash_state() -> &'static Mutex<PhashState> {
    static STATE: OnceLock<Mutex<PhashState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(PhashState {
            running: false,
            phase: "idle",
            done: 0,
            total: 0,
            groups: 0,
            failed: 0,
            owner: String::new(),
        })
    })
}

fn phash_hex_bits(hex: &str) -> u64 {
    let s: String = hex.chars().take(16).collect();
    let padded = format!("{s:0<16}");
    u64::from_str_radix(&padded, 16).unwrap_or(0)
}

fn hamming_u64(a: u64, b: u64) -> i64 {
    (a ^ b).count_ones() as i64
}

fn hex_md5_ok(hash: &str) -> bool {
    hash.len() == 16
        && hash
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

async fn phash_of_file(abs: &str) -> Result<String, String> {
    let bin = crate::video::ffmpeg_media::ffmpeg_bin_path()
        .ok_or_else(|| "ffmpeg not found".to_string())?;
    let args = [
        "-hide_banner",
        "-loglevel",
        "error",
        "-i",
        abs,
        "-filter_complex",
        "[0:v]scale=9:8:flags=area,format=gray[out]",
        "-map",
        "[out]",
        "-frames:v",
        "1",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "gray",
        "-",
    ];
    let out = tokio::process::Command::new(&bin)
        .args(args)
        .output()
        .await
        .map_err(|e| e.to_string())?;
    if !out.status.success() || out.stdout.len() < 72 {
        return Err("ffmpeg failed".into());
    }
    let gray = &out.stdout;
    let mut bits = 0u64;
    for y in 0..8 {
        for x in 0..8 {
            let v = if gray[y * 9 + x] > gray[y * 9 + x + 1] {
                1u64
            } else {
                0u64
            };
            bits = (bits << 1) | v;
        }
    }
    Ok(format!("{bits:016x}"))
}

async fn run_phash(state: Arc<KernelState>, uid: String) {
    if let Ok(mut st) = phash_state().lock() {
        *st = PhashState {
            running: true,
            phase: "scan",
            done: 0,
            total: 0,
            groups: 0,
            failed: 0,
            owner: uid.clone(),
        };
    }
    let result: Result<(), String> = async {
        let uid_c = uid.clone();
        let total: i64 = state
            .db
            .read(move |conn| {
                Ok(conn.query_row(
                    &format!(
                        "select count(*) from photo_items where {} and phash_state=0 and media_kind='image' and {}",
                        not_trashed("photo_items", &uid_c),
                        owner_scope("photo_items", &uid_c)
                    ),
                    [],
                    |r| r.get(0),
                )?)
            })
            .await
            .map_err(|e| e.to_string())?;
        if let Ok(mut st) = phash_state().lock() {
            st.total = total;
        }
        loop {
            let uid_c = uid.clone();
            let rows: Vec<(String, String)> = state
                .db
                .read(move |conn| {
                    let sql = format!(
                        "select id, rel_path from photo_items where {} and phash_state=0 and media_kind='image' and {}
                          order by taken_at desc limit 15",
                        not_trashed("photo_items", &uid_c),
                        owner_scope("photo_items", &uid_c)
                    );
                    let mut st = conn.prepare(&sql)?;
                    let mapped = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
                    let mut out = Vec::new();
                    for r in mapped {
                        out.push(r?);
                    }
                    Ok(out)
                })
                .await
                .map_err(|e| e.to_string())?;
            if rows.is_empty() {
                break;
            }
            for (id, rel_path) in rows {
                let root = crate::files::fs_root::files_root();
                let abs = crate::files::fs_root::resolve_any_path(&root, Some(&rel_path))
                    .unwrap_or_else(|_| photo_item_abs("", &rel_path));
                let exists = tokio::fs::metadata(&abs).await.map(|m| m.is_file()).unwrap_or(false);
                if !exists {
                    let id_c = id.clone();
                    let _ = state
                        .db
                        .write(move |tx| {
                            tx.execute(
                                &format!("update photo_items set phash_state=2 where id={}", q(&id_c)),
                                [],
                            )?;
                            Ok(())
                        })
                        .await;
                    if let Ok(mut st) = phash_state().lock() {
                        st.failed += 1;
                        st.done += 1;
                    }
                    continue;
                }
                match phash_of_file(&abs).await {
                    Ok(hash) if hex_md5_ok(&hash) => {
                        let id_c = id.clone();
                        let h_c = hash.clone();
                        let _ = state
                            .db
                            .write(move |tx| {
                                tx.execute(
                                    &format!("update photo_items set phash={}, phash_state=1 where id={}", q(&h_c), q(&id_c)),
                                    [],
                                )?;
                                Ok(())
                            })
                            .await;
                    }
                    _ => {
                        let id_c = id.clone();
                        let _ = state
                            .db
                            .write(move |tx| {
                                tx.execute(
                                    &format!("update photo_items set phash_state=2 where id={}", q(&id_c)),
                                    [],
                                )?;
                                Ok(())
                            })
                            .await;
                        if let Ok(mut st) = phash_state().lock() {
                            st.failed += 1;
                        }
                    }
                }
                if let Ok(mut st) = phash_state().lock() {
                    st.done += 1;
                }
            }
        }
        if let Ok(mut st) = phash_state().lock() {
            st.phase = "compare";
        }
        let uid_c = uid.clone();
        let rows: Vec<(String, String, i64)> = state
            .db
            .write(move |tx| {
                tx.execute(
                    &format!("delete from photo_phash_groups where owner_id={}", q(&uid_c)),
                    [],
                )?;
                let sql = format!(
                    "select id, phash, size from photo_items
                      where {} and phash is not null and phash<>'' and media_kind='image' and {}
                      order by taken_at asc, id asc limit 40000",
                    not_trashed("photo_items", &uid_c),
                    owner_scope("photo_items", &uid_c)
                );
                let mut st = tx.prepare(&sql)?;
                let mapped = st.query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))
                })?;
                let mut out = Vec::new();
                for r in mapped {
                    out.push(r?);
                }
                Ok(out)
            })
            .await
            .map_err(|e| e.to_string())?;
        let mut buckets: Vec<(String, Vec<(String, String, i64)>)> = Vec::new();
        let mut bidx: HashMap<String, usize> = HashMap::new();
        for row in rows {
            let prefix: String = row.1.chars().take(8).collect();
            let idx = *bidx.entry(prefix.clone()).or_insert_with(|| {
                buckets.push((prefix, Vec::new()));
                buckets.len() - 1
            });
            buckets[idx].1.push(row);
        }
        let mut groups_out: Vec<(String, String, Vec<String>, i64)> = Vec::new();
        for (_prefix, list) in buckets {
            if list.len() < 2 || list.len() > 2000 {
                continue;
            }
            let bits: Vec<u64> = list.iter().map(|r| phash_hex_bits(&r.1)).collect();
            let mut used = vec![false; list.len()];
            for i in 0..list.len() {
                if used[i] {
                    continue;
                }
                used[i] = true;
                let mut members = vec![i];
                let mut worst = 0i64;
                for j in i + 1..list.len() {
                    if used[j] {
                        continue;
                    }
                    let d = hamming_u64(bits[i], bits[j]);
                    if d <= 6 {
                        used[j] = true;
                        members.push(j);
                        if d > worst {
                            worst = d;
                        }
                    }
                }
                if members.len() < 2 {
                    continue;
                }
                let group: Vec<&(String, String, i64)> = members.iter().map(|&i| &list[i]).collect();
                let mut leader = group[0];
                for g in group.iter().skip(1) {
                    if g.2 >= leader.2 {
                        leader = g;
                    }
                }
                let ids: Vec<String> = group.iter().map(|r| r.0.clone()).collect();
                groups_out.push((leader.0.clone(), leader.0.clone(), ids, worst));
            }
        }
        let count = groups_out.len() as i64;
        let uid_c = uid.clone();
        let now = now_sec();
        let _ = state
            .db
            .write(move |tx| {
                for (leader, _x, ids, worst) in groups_out {
                    let id = format!(
                        "pg_{}",
                        uuid::Uuid::new_v4().to_string().replace('-', "")[..16].to_string()
                    );
                    let member_json = serde_json::to_string(&ids).unwrap_or_else(|_| "[]".into());
                    tx.execute(
                        "insert into photo_phash_groups (id,owner_id,leader_id,member_ids,distance,created_at)
                         values (?1,?2,?3,?4,?5,?6)",
                        rusqlite::params![id, &uid_c, leader, member_json, worst, now],
                    )?;
                }
                Ok(())
            })
            .await;
        if let Ok(mut st) = phash_state().lock() {
            st.groups = count;
            st.phase = "done";
        }
        Ok(())
    }
    .await;
    if result.is_err() {
        if let Ok(mut st) = phash_state().lock() {
            st.phase = "done";
        }
    }
    if let Ok(mut st) = phash_state().lock() {
        st.running = false;
    }
}

/// AI 设置页进度用：pHash 后台扫描当前是否在跑。
pub fn phash_running() -> bool {
    phash_state().lock().map(|s| s.running).unwrap_or(false)
}

pub async fn phash_status(_state: State<Arc<KernelState>>, _req: Request) -> Response {
    let st = phash_state()
        .lock()
        .map(|s| s.clone())
        .unwrap_or(PhashState {
            running: false,
            phase: "idle",
            done: 0,
            total: 0,
            groups: 0,
            failed: 0,
            owner: String::new(),
        });
    let percent = if st.total <= 0 {
        if st.running { 0 } else { 100 }
    } else {
        ((st.done as f64 / st.total as f64) * 100.0)
            .round()
            .min(100.0) as i64
    };
    json_ok(json!({
        "running": st.running,
        "phase": st.phase,
        "done": st.done,
        "total": st.total,
        "percent": percent,
        "groups": st.groups,
        "failed": st.failed,
        "threshold": 6,
    }))
}

pub async fn phash_scan(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let uid = crate::video::uid_of(&req);
    let start = {
        if let Ok(mut st) = phash_state().lock() {
            if !st.running {
                st.done = 0;
                st.total = 0;
                st.groups = 0;
                st.failed = 0;
                true
            } else {
                false
            }
        } else {
            false
        }
    };
    if start {
        let state_c = state.clone();
        tokio::spawn(async move {
            run_phash(state_c, uid).await;
        });
    }
    json_ok(json!({"started": true}))
}

// ------------------------------------------------------------------ curation preview helpers

#[derive(Clone)]
struct CurItem {
    id: String,
    rel_path: String,
    taken_at: i64,
    size: i64,
    content_md5: Option<String>,
}

fn cur_to_item(r: &CurItem) -> Value {
    json!({
        "id": r.id,
        "path": r.rel_path,
        "takenAt": r.taken_at,
        "size": r.size,
        "absent": false,
    })
}

fn group_payload(key: String, kind: &str, list: &[CurItem], keep_id: String) -> Value {
    let size = list.first().map(|r| r.size).unwrap_or(0);
    let n = list.len() as i64;
    json!({
        "key": key,
        "kind": kind,
        "count": n,
        "bytesEach": size,
        "wastedBytes": (n - 1) * size,
        "keepId": keep_id,
        "ids": list.iter().map(|r| r.id.clone()).collect::<Vec<_>>(),
        "items": list.iter().take(20).map(cur_to_item).collect::<Vec<_>>(),
    })
}

fn content_groups(conn: &Connection, limit: i64, uid: &str) -> Value {
    let nt = not_trashed("photo_items", uid);
    let scope = owner_scope("photo_items", uid);
    let sql = format!(
        "select id, rel_path, taken_at, size, content_md5 from photo_items
          where {nt} and content_md5 is not null and content_md5 <> '' and {scope}
            and content_md5 in (
              select content_md5 from photo_items
               where {nt} and content_md5 is not null and content_md5 <> '' and {scope}
               group by content_md5 having count(*) >= 2
            )
          order by size desc, taken_at asc"
    );
    let mut by_md5: Vec<(String, Vec<CurItem>)> = Vec::new();
    let mut idx: HashMap<String, usize> = HashMap::new();
    if let Ok(mut st) = conn.prepare(&sql) {
        if let Ok(rows) = st.query_map([], |r| {
            Ok(CurItem {
                id: r.get(0)?,
                rel_path: r.get(1)?,
                taken_at: r.get(2)?,
                size: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                content_md5: r.get(4)?,
            })
        }) {
            for row in rows.flatten() {
                let key = row.content_md5.clone().unwrap_or_default();
                if key.is_empty() {
                    continue;
                }
                let i = *idx.entry(key.clone()).or_insert_with(|| {
                    by_md5.push((key.clone(), Vec::new()));
                    by_md5.len() - 1
                });
                by_md5[i].1.push(row);
            }
        }
    }
    let mut groups = Vec::new();
    let mut total_wasted = 0i64;
    for (md5, list) in by_md5 {
        if list.len() < 2 {
            continue;
        }
        let size = list[0].size;
        total_wasted += (list.len() as i64 - 1) * size;
        groups.push(group_payload(
            format!("md5:{md5}"),
            "content",
            &list,
            list[0].id.clone(),
        ));
    }
    groups.sort_by(|a, b| {
        b.get("wastedBytes")
            .and_then(|v| v.as_i64())
            .unwrap_or(0)
            .cmp(&a.get("wastedBytes").and_then(|v| v.as_i64()).unwrap_or(0))
    });
    let total_groups = groups.len();
    if groups.len() > limit as usize {
        groups.truncate(limit as usize);
    }
    json!({
        "groups": groups,
        "totalGroups": total_groups,
        "totalWastedBytes": total_wasted,
    })
}

fn name_groups(conn: &Connection, limit: i64, uid: &str) -> Value {
    let nt = not_trashed("p", uid);
    let scope = owner_scope("p", uid);
    let nt2 = not_trashed("photo_items", uid);
    let scope2 = owner_scope("photo_items", uid);
    let sql = format!(
        "select p.id, p.rel_path, p.taken_at, p.size, p.content_md5 from photo_items p
          where {nt} and {scope}
            and p.size in (
              select size from photo_items where {nt2} and {scope2}
              group by size having count(*) >= 2
            )
          order by p.size desc limit 20000"
    );
    let mut by_key: Vec<(String, Vec<CurItem>)> = Vec::new();
    let mut idx: HashMap<String, usize> = HashMap::new();
    if let Ok(mut st) = conn.prepare(&sql) {
        if let Ok(rows) = st.query_map([], |r| {
            Ok(CurItem {
                id: r.get(0)?,
                rel_path: r.get(1)?,
                taken_at: r.get(2)?,
                size: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                content_md5: r.get(4)?,
            })
        }) {
            for row in rows.flatten() {
                let filename = row.rel_path.rsplit('/').next().unwrap_or("").to_string();
                let key = format!("{filename}\u{0}{}", row.size);
                let i = *idx.entry(key.clone()).or_insert_with(|| {
                    by_key.push((key.clone(), Vec::new()));
                    by_key.len() - 1
                });
                by_key[i].1.push(row);
            }
        }
    }
    let mut groups = Vec::new();
    let mut total_wasted = 0i64;
    for (key, list) in by_key {
        if list.len() < 2 {
            continue;
        }
        let md5s: HashSet<String> = list
            .iter()
            .filter_map(|r| r.content_md5.clone())
            .filter(|s| !s.is_empty())
            .collect();
        let all_have_md5 = list.iter().all(|r| {
            r.content_md5
                .as_deref()
                .map(|s| !s.is_empty())
                .unwrap_or(false)
        });
        if md5s.len() == 1 && all_have_md5 {
            continue;
        }
        let size = list[0].size;
        total_wasted += (list.len() as i64 - 1) * size;
        groups.push(group_payload(
            format!("name:{key}"),
            "name",
            &list,
            list[0].id.clone(),
        ));
    }
    groups.sort_by(|a, b| {
        b.get("wastedBytes")
            .and_then(|v| v.as_i64())
            .unwrap_or(0)
            .cmp(&a.get("wastedBytes").and_then(|v| v.as_i64()).unwrap_or(0))
    });
    let total_groups = groups.len();
    if groups.len() > limit as usize {
        groups.truncate(limit as usize);
    }
    json!({
        "groups": groups,
        "totalGroups": total_groups,
        "totalWastedBytes": total_wasted,
    })
}

fn similar_groups(conn: &Connection, limit: i64, threshold: f64, uid: &str) -> Value {
    let sql = format!(
        "select e.photo_id, e.vec from photo_embeddings e join photo_items i on i.id=e.photo_id
          where {} and {} limit 3000",
        not_trashed("i", uid),
        owner_scope("i", uid)
    );
    let mut raw: Vec<(String, Vec<u8>)> = Vec::new();
    if let Ok(mut st) = conn.prepare(&sql) {
        if let Ok(rows) = st.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
        }) {
            for r in rows.flatten() {
                raw.push(r);
            }
        }
    }
    if raw.len() < 2 {
        return json!({
            "groups": [],
            "totalGroups": 0,
            "totalWastedBytes": 0,
            "note": if raw.is_empty() { "尚未生成图像特征（先跑一次 AI 分析）" } else { "样本不足" },
        });
    }
    let vectors: Vec<(String, Vec<f32>)> = raw
        .into_iter()
        .map(|(id, bytes)| {
            let vec: Vec<f32> = bytes
                .chunks_exact(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect();
            (id, vec)
        })
        .collect();
    let cosine = |a: &[f32], b: &[f32]| -> f64 {
        let mut dot = 0f64;
        let mut na = 0f64;
        let mut nb = 0f64;
        for i in 0..a.len().min(b.len()) {
            dot += a[i] as f64 * b[i] as f64;
            na += a[i] as f64 * a[i] as f64;
            nb += b[i] as f64 * b[i] as f64;
        }
        let denom = na.sqrt() * nb.sqrt();
        if denom == 0.0 { dot } else { dot / denom }
    };
    let mut used = vec![false; vectors.len()];
    let mut buckets: Vec<Vec<usize>> = Vec::new();
    for i in 0..vectors.len() {
        if used[i] {
            continue;
        }
        used[i] = true;
        let mut bucket = vec![i];
        for j in i + 1..vectors.len() {
            if used[j] {
                continue;
            }
            if cosine(&vectors[i].1, &vectors[j].1) >= threshold {
                used[j] = true;
                bucket.push(j);
            }
        }
        if bucket.len() >= 2 {
            buckets.push(bucket);
        }
    }
    let mut all_ids: Vec<String> = Vec::new();
    for b in &buckets {
        for &i in b {
            all_ids.push(vectors[i].0.clone());
        }
    }
    let mut info: HashMap<String, CurItem> = HashMap::new();
    if !all_ids.is_empty() {
        let sql_info = format!(
            "select id, rel_path, taken_at, size, content_md5 from photo_items where id in {}",
            in_list(&all_ids)
        );
        if let Ok(mut st) = conn.prepare(&sql_info) {
            if let Ok(rows) = st.query_map([], |r| {
                Ok(CurItem {
                    id: r.get(0)?,
                    rel_path: r.get(1)?,
                    taken_at: r.get(2)?,
                    size: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    content_md5: r.get(4)?,
                })
            }) {
                for r in rows.flatten() {
                    info.insert(r.id.clone(), r);
                }
            }
        }
    }
    let mut groups = Vec::new();
    let mut total_wasted = 0i64;
    for bucket in buckets {
        let mut items: Vec<CurItem> = bucket
            .iter()
            .filter_map(|&i| info.get(&vectors[i].0).cloned())
            .collect();
        if items.len() < 2 {
            continue;
        }
        items.sort_by_key(|r| r.taken_at);
        let size = items.iter().map(|r| r.size).max().unwrap_or(0);
        let mut sorted_ids: Vec<String> = items.iter().map(|r| r.id.clone()).collect();
        sorted_ids.sort();
        let n = items.len() as i64;
        total_wasted += (n - 1) * size;
        groups.push(json!({
            "key": format!("similar:{}", sorted_ids.first().cloned().unwrap_or_default()),
            "kind": "similar",
            "count": n,
            "bytesEach": size,
            "wastedBytes": (n - 1) * size,
            "keepId": items[0].id,
            "ids": items.iter().map(|r| r.id.clone()).collect::<Vec<_>>(),
            "items": items.iter().take(20).map(cur_to_item).collect::<Vec<_>>(),
        }));
    }
    groups.sort_by(|a, b| {
        b.get("wastedBytes")
            .and_then(|v| v.as_i64())
            .unwrap_or(0)
            .cmp(&a.get("wastedBytes").and_then(|v| v.as_i64()).unwrap_or(0))
    });
    let total_groups = groups.len();
    if groups.len() > limit as usize {
        groups.truncate(limit as usize);
    }
    json!({
        "groups": groups,
        "totalGroups": total_groups,
        "totalWastedBytes": total_wasted,
        "note": "按 CLIP 特征聚类；阈值越低越激进",
    })
}

fn phash_groups(conn: &Connection, limit: i64, threshold: f64, uid: &str) -> Value {
    let sql = format!(
        "select id, leader_id, member_ids, distance from photo_phash_groups
          where owner_id={} order by created_at desc",
        q(uid)
    );
    let mut group_rows: Vec<(String, String, String)> = Vec::new();
    if let Ok(mut st) = conn.prepare(&sql) {
        if let Ok(rows) = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        }) {
            for r in rows.flatten() {
                group_rows.push(r);
            }
        }
    }
    if group_rows.is_empty() {
        let mut v = similar_groups(conn, limit, threshold, uid);
        if let Value::Object(m) = &mut v {
            m.insert(
                "note".into(),
                json!("尚未扫描相似照片（先点「开始扫描」）；当前按 CLIP 特征临时展示"),
            );
        }
        return v;
    }
    let mut all_ids: Vec<String> = Vec::new();
    let mut parsed: Vec<(String, String, Vec<String>)> = Vec::new();
    for (gid, leader, members_raw) in group_rows {
        let mut ids: Vec<String> = Vec::new();
        if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&members_raw) {
            ids = arr
                .iter()
                .map(|x| match x {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .collect();
        }
        for id in &ids {
            all_ids.push(id.clone());
        }
        parsed.push((gid, leader, ids));
    }
    let mut info: HashMap<String, CurItem> = HashMap::new();
    for chunk in all_ids.chunks(500) {
        let sql_info = format!(
            "select id, rel_path, taken_at, size, content_md5 from photo_items
              where {} and id in {}",
            not_trashed("photo_items", uid),
            in_list(&chunk.to_vec())
        );
        if let Ok(mut st) = conn.prepare(&sql_info) {
            if let Ok(rows) = st.query_map([], |r| {
                Ok(CurItem {
                    id: r.get(0)?,
                    rel_path: r.get(1)?,
                    taken_at: r.get(2)?,
                    size: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    content_md5: r.get(4)?,
                })
            }) {
                for r in rows.flatten() {
                    info.insert(r.id.clone(), r);
                }
            }
        }
    }
    let mut groups = Vec::new();
    let mut total_wasted = 0i64;
    for (gid, leader, ids) in parsed {
        let mut items: Vec<CurItem> = ids.iter().filter_map(|id| info.get(id).cloned()).collect();
        if items.len() < 2 {
            continue;
        }
        items.sort_by_key(|r| r.taken_at);
        let size = items.iter().map(|r| r.size).max().unwrap_or(0);
        let keep = items
            .iter()
            .find(|r| r.id == leader)
            .cloned()
            .unwrap_or_else(|| items[0].clone());
        let n = items.len() as i64;
        total_wasted += (n - 1) * size;
        groups.push(json!({
            "key": format!("similar:{gid}"),
            "kind": "similar",
            "count": n,
            "bytesEach": size,
            "wastedBytes": (n - 1) * size,
            "keepId": keep.id,
            "ids": items.iter().map(|r| r.id.clone()).collect::<Vec<_>>(),
            "items": items.iter().take(20).map(cur_to_item).collect::<Vec<_>>(),
        }));
    }
    groups.sort_by(|a, b| {
        b.get("wastedBytes")
            .and_then(|v| v.as_i64())
            .unwrap_or(0)
            .cmp(&a.get("wastedBytes").and_then(|v| v.as_i64()).unwrap_or(0))
    });
    let total_groups = groups.len();
    if groups.len() > limit as usize {
        groups.truncate(limit as usize);
    }
    json!({
        "groups": groups,
        "totalGroups": total_groups,
        "totalWastedBytes": total_wasted,
        "note": "按感知哈希（pHash）分组，汉明距离 ≤ 6",
    })
}

pub async fn cleanup_preview(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = crate::video::uid_of(&req);
    let body = body_json(&req);
    let limit = js_num(body.get("limit"))
        .filter(|x| x.is_finite() && *x != 0.0)
        .unwrap_or(50.0)
        .max(1.0)
        .min(200.0)
        .trunc() as i64;
    let threshold = js_num(body.get("similarity"))
        .filter(|x| x.is_finite() && *x != 0.0)
        .unwrap_or(0.92)
        .clamp(0.5, 0.999);
    let include_similar = !matches!(body.get("includeSimilar"), Some(Value::Bool(false)));
    let uid_c = uid.clone();
    let value = state
        .db
        .read(move |conn| {
            let duplicate = content_groups(conn, limit, &uid_c);
            let name_dup = name_groups(conn, limit, &uid_c);
            let similar = if !include_similar {
                json!({"groups": [], "totalGroups": 0, "totalWastedBytes": 0, "note": "已关闭"})
            } else {
                phash_groups(conn, limit, threshold, &uid_c)
            };
            let nt = not_trashed("photo_items", &uid_c);
            let scope = owner_scope("photo_items", &uid_c);
            let miss: i64 = conn
                .query_row(
                    &format!("select count(*) from photo_items where {nt} and (content_md5 is null or content_md5='') and {scope}"),
                    [],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            let cand: i64 = conn
                .query_row(
                    &format!(
                        "select count(*) from photo_items p where {} and (p.content_md5 is null or p.content_md5='') and {}
                          and p.size in (select size from photo_items where {nt} and {scope} group by size having count(*) >= 2)",
                        not_trashed("p", &uid_c),
                        owner_scope("p", &uid_c)
                    ),
                    [],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            Ok(json!({
                "duplicate": duplicate,
                "nameDuplicate": name_dup,
                "similar": similar,
                "missingMd5": miss,
                "md5Candidates": cand,
            }))
        })
        .await;
    match value {
        Ok(v) => json_ok(v),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

pub async fn cleanup_apply(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = crate::video::uid_of(&req);
    let body = body_json(&req);
    let groups = match body.get("groups") {
        Some(Value::Array(a)) if !a.is_empty() => a.clone(),
        _ => {
            return error_response(&ApiError::bad_request("groups required"), &rid);
        }
    };
    let batch_id = format!(
        "cl_{}",
        uuid::Uuid::new_v4().simple().to_string()[..16].to_string()
    );
    let ts = now_sec();
    let kind: String = str_of(body.get("kind"));
    let kind = if kind.is_empty() {
        "duplicate".to_string()
    } else {
        kind
    };
    let kind: String = kind.chars().take(32).collect();
    let owner_c = owner.clone();
    let batch_c = batch_id.clone();
    let groups_count = groups.len();
    let outcome = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into photo_cleanup_batches (id,kind,owner_id,created_at,summary)
                 values (?1,?2,?3,?4,?5)",
                rusqlite::params![
                    batch_c,
                    kind,
                    owner_c,
                    ts,
                    serde_json::to_string(&json!({"groups": groups_count})).unwrap_or_else(|_| "{}".into())
                ],
            )?;
            let mut trashed = 0i64;
            let mut merged = 0i64;
            for group in &groups {
                let Some(g) = group.as_object() else { continue };
                let keep_id = str_of(g.get("keepId"));
                if keep_id.is_empty() {
                    continue;
                }
                let mut remove_ids: Vec<String> = string_array(g.get("removeIds"))
                    .into_iter()
                    .filter(|id| !id.is_empty() && *id != keep_id)
                    .take(500)
                    .collect();
                if remove_ids.is_empty() {
                    continue;
                }
                for id in &remove_ids {
                    let owned: Option<String> = tx
                        .query_row(
                            &format!(
                                "select id from photo_items where id={} and {}",
                                q(id),
                                owner_scope("photo_items", &owner_c)
                            ),
                            [],
                            |r| r.get(0),
                        )
                        .ok();
                    if owned.is_none() {
                        continue;
                    }
                    let (prev_trash, prev_deleted): (i64, Option<i64>) = tx
                        .query_row(
                            &format!(
                                "select in_trash, deleted_at from photo_item_user_state where owner_id={} and item_id={}",
                                q(&owner_c),
                                q(id)
                            ),
                            [],
                            |r| Ok((r.get::<_, Option<i64>>(0)?.unwrap_or(0), r.get(1)?)),
                        )
                        .unwrap_or((0, None));
                    tx.execute(
                        "insert or replace into photo_cleanup_items
                           (batch_id,item_id,action,keep_id,prev_trash,prev_deleted_at)
                         values (?1,?2,'trash',?3,?4,?5)",
                        rusqlite::params![batch_c, id, keep_id, prev_trash, prev_deleted],
                    )?;
                    tx.execute(
                        "insert into photo_item_user_state (owner_id,item_id,in_trash,deleted_at,removed,updated_at)
                         values (?1,?2,1,?3,0,?3)
                         on conflict(owner_id,item_id) do update set in_trash=1, deleted_at=excluded.deleted_at,
                           removed=0, updated_at=excluded.updated_at",
                        rusqlite::params![owner_c, id, ts],
                    )?;
                    trashed += 1;
                }
                let _ = record_deleted_fingerprints(tx, &owner_c, &remove_ids);
                if !remove_ids.is_empty() {
                    let keep_geo: Option<(f64, f64)> = tx
                        .query_row(
                            &format!(
                                "select latitude, longitude from photo_items where id={} and {}",
                                q(&keep_id),
                                owner_scope("photo_items", &owner_c)
                            ),
                            [],
                            |r| Ok((r.get::<_, Option<f64>>(0)?.unwrap_or(0.0), r.get::<_, Option<f64>>(1)?.unwrap_or(0.0))),
                        )
                        .ok()
                        .and_then(|(lat, lng)| {
                            // 区分 NULL 与 0
                            let is_null: Option<i64> = tx
                                .query_row(
                                    &format!("select latitude is null from photo_items where id={}", q(&keep_id)),
                                    [],
                                    |r| r.get(0),
                                )
                                .ok();
                            if is_null == Some(1) { None } else { Some((lat, lng)) }
                        });
                    let keep_missing = tx
                        .query_row(
                            &format!(
                                "select count(*) from photo_items where id={} and {}",
                                q(&keep_id),
                                owner_scope("photo_items", &owner_c)
                            ),
                            [],
                            |r| r.get::<_, i64>(0),
                        )
                        .unwrap_or(0) == 0;
                    let mut all_fav = vec![keep_id.clone()];
                    all_fav.extend(remove_ids.iter().cloned());
                    let fav: Option<i64> = tx
                        .query_row(
                            &format!(
                                "select max(favorite) from photo_item_user_state where owner_id={} and item_id in {}",
                                q(&owner_c),
                                in_list(&all_fav)
                            ),
                            [],
                            |r| r.get(0),
                        )
                        .ok()
                        .flatten();
                    if fav == Some(1) {
                        tx.execute(
                            "insert into photo_item_user_state (owner_id,item_id,favorite,updated_at)
                             values (?1,?2,1,?3)
                             on conflict(owner_id,item_id) do update set favorite=1, updated_at=excluded.updated_at",
                            rusqlite::params![owner_c, keep_id, ts],
                        )?;
                    }
                    if !keep_missing && keep_geo.is_none() {
                        let geo: Option<(f64, f64, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>)> = tx
                            .query_row(
                                &format!(
                                    "select latitude,longitude,geohash,geohash2,geohash3,geohash4,geohash5,geohash6,geohash7
                                       from photo_items where id in {} and latitude is not null limit 1",
                                    in_list(&remove_ids)
                                ),
                                [],
                                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?)),
                            )
                            .ok();
                        if let Some((lat, lng, h1, h2, h3, h4, h5, h6, h7)) = geo {
                            tx.execute(
                                &format!(
                                    "update photo_items set latitude=?1, longitude=?2, geohash=?3, geohash2=?4,
                                       geohash3=?5, geohash4=?6, geohash5=?7, geohash6=?8, geohash7=?9 where id={}",
                                    q(&keep_id)
                                ),
                                rusqlite::params![lat, lng, h1, h2, h3, h4, h5, h6, h7],
                            )?;
                        }
                    }
                    for id in &remove_ids {
                        tx.execute(
                            &format!(
                                "insert or ignore into photo_album_items (album_id,item_id,added_at)
                                 select album_id, {}, added_at from photo_album_items where item_id={}",
                                q(&keep_id),
                                q(id)
                            ),
                            [],
                        )?;
                    }
                    tx.execute(
                        &format!(
                            "delete from photo_album_items where item_id in {}",
                            in_list(&remove_ids)
                        ),
                        [],
                    )?;
                    for id in &remove_ids {
                        tx.execute(
                            &format!(
                                "insert or ignore into photo_scenes (photo_id,label,score,updated_at)
                                 select {}, label, score, updated_at from photo_scenes where photo_id={}",
                                q(&keep_id),
                                q(id)
                            ),
                            [],
                        )?;
                        tx.execute(
                            &format!(
                                "insert or ignore into photo_activities (photo_id,label,score,updated_at)
                                 select {}, label, score, updated_at from photo_activities where photo_id={}",
                                q(&keep_id),
                                q(id)
                            ),
                            [],
                        )?;
                    }
                    tx.execute(
                        &format!(
                            "update photo_faces set photo_id={} where photo_id in {}",
                            q(&keep_id),
                            in_list(&remove_ids)
                        ),
                        [],
                    )?;
                    merged += 1;
                }
                remove_ids.clear();
            }
            Ok((trashed, merged))
        })
        .await;
    match outcome {
        Ok((trashed, merged)) => json_ok(json!({
            "batchId": batch_id,
            "trashed": trashed,
            "merged": merged,
        })),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

pub async fn cleanup_undo(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let batch_id = str_of(body.get("batchId"));
    let batch_c = batch_id.clone();
    let outcome = state
        .db
        .write(move |tx| {
            let exists: Option<String> = tx
                .query_row(
                    &format!("select id from photo_cleanup_batches where id={}", q(&batch_c)),
                    [],
                    |r| r.get(0),
                )
                .ok();
            if exists.is_none() {
                return Ok(None);
            }
            let items: Vec<(String, i64, Option<i64>)> = {
                let mut st = tx.prepare(&format!(
                    "select item_id, prev_trash, prev_deleted_at from photo_cleanup_items where batch_id={}",
                    q(&batch_c)
                ))?;
                let rows = st.query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0), r.get(2)?))
                })?;
                let mut out = Vec::new();
                for r in rows {
                    out.push(r?);
                }
                out
            };
            let mut restored = 0i64;
            for (item_id, prev_trash, prev_deleted) in items {
                let ts = now_sec();
                tx.execute(
                    &format!(
                        "update photo_item_user_state set in_trash=?1, deleted_at=?2, updated_at=?3 where item_id={}",
                        q(&item_id)
                    ),
                    rusqlite::params![prev_trash, prev_deleted, ts],
                )?;
                restored += 1;
            }
            tx.execute(
                &format!(
                    "update photo_cleanup_batches set undone_at={} where id={}",
                    now_sec(),
                    q(&batch_c)
                ),
                [],
            )?;
            Ok(Some(restored))
        })
        .await;
    match outcome {
        Ok(Some(restored)) => json_ok(json!({"restored": restored, "batchId": batch_id})),
        Ok(None) => error_response(&ApiError::not_found("batch not found"), &rid),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

pub async fn cleanup_batches(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let owner = crate::video::uid_of(&req);
    let sql = format!(
        "select id,kind,created_at,undone_at,summary from photo_cleanup_batches
          where owner_id={} order by created_at desc limit 50",
        q(&owner)
    );
    let items = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(&sql)?;
            let rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })?;
            let mut out = Vec::new();
            for r in rows {
                let (id, kind, created, undone, summary) = r?;
                out.push(json!({
                    "id": id,
                    "kind": kind,
                    "createdAt": created,
                    "undoneAt": undone,
                    "summary": summary,
                }));
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    json_ok(json!({"items": items}))
}

pub async fn cleanup_md5(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = crate::video::uid_of(&req);
    let body = body_json(&req);
    let limit = js_num(body.get("limit"))
        .filter(|x| x.is_finite() && *x != 0.0)
        .unwrap_or(500.0)
        .clamp(1.0, 5000.0)
        .trunc() as i64;
    let uid_c = uid.clone();
    let candidates: Vec<(String, String, String)> = state
        .db
        .read(move |conn| {
            let nt = not_trashed("p", &uid_c);
            let scope = owner_scope("p", &uid_c);
            let nt2 = not_trashed("photo_items", &uid_c);
            let scope2 = owner_scope("photo_items", &uid_c);
            let sql = format!(
                "select p.id, p.rel_path, l.root_path from photo_items p
                   join photo_libraries l on l.id=p.library_id
                  where {nt} and (p.content_md5 is null or p.content_md5='') and {scope}
                    and p.size in (select size from photo_items where {nt2} and {scope2}
                     group by size having count(*) >= 2)
                  limit {limit}"
            );
            let mut st = conn.prepare(&sql)?;
            let rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let mut hashed = 0i64;
    let mut failed = 0i64;
    let mut pending: Vec<(String, String)> = Vec::new();
    for (id, rel_path, root_path) in &candidates {
        let abs = photo_item_abs(root_path, rel_path);
        match tokio::fs::read(&abs).await {
            Ok(bytes) => {
                let md5 = crate::music::md5::md5_hex(&bytes);
                pending.push((id.clone(), md5));
                hashed += 1;
                if pending.len() >= 200 {
                    let batch = std::mem::take(&mut pending);
                    let _ = state
                        .db
                        .write(move |tx| {
                            for (id, md5) in &batch {
                                tx.execute(
                                    &format!(
                                        "update photo_items set content_md5={} where id={}",
                                        q(md5),
                                        q(id)
                                    ),
                                    [],
                                )?;
                            }
                            Ok(())
                        })
                        .await;
                }
            }
            Err(_) => failed += 1,
        }
    }
    if !pending.is_empty() {
        let batch = std::mem::take(&mut pending);
        let _ = state
            .db
            .write(move |tx| {
                for (id, md5) in &batch {
                    tx.execute(
                        &format!(
                            "update photo_items set content_md5={} where id={}",
                            q(md5),
                            q(id)
                        ),
                        [],
                    )?;
                }
                Ok(())
            })
            .await;
    }
    let uid_c = uid.clone();
    let remaining: i64 = state
        .db
        .read(move |conn| {
            let nt = not_trashed("p", &uid_c);
            let scope = owner_scope("p", &uid_c);
            let nt2 = not_trashed("photo_items", &uid_c);
            let scope2 = owner_scope("photo_items", &uid_c);
            let sql = format!(
                "select count(*) from photo_items p where {nt} and (p.content_md5 is null or p.content_md5='') and {scope}
                   and p.size in (select size from photo_items where {nt2} and {scope2}
                    group by size having count(*) >= 2)"
            );
            Ok(conn.query_row(&sql, [], |r| r.get::<_, i64>(0))?)
        })
        .await
        .unwrap_or(0);
    json_ok(json!({
        "candidates": candidates.len(),
        "hashed": hashed,
        "failed": failed,
        "remaining": remaining,
    }))
}

// ------------------------------------------------------------------ trash

pub async fn trash_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = crate::video::uid_of(&req);
    let query = parse_query(req.uri().query());
    let limit = js_num(query.get("limit"))
        .filter(|x| x.is_finite() && *x != 0.0)
        .unwrap_or(60.0)
        .clamp(1.0, 200.0)
        .trunc() as i64;
    let batch_id = match query.get("batchId") {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let batch_filter = if batch_id.is_empty() {
        String::new()
    } else if batch_id == "none" {
        "and s.delete_batch_id is null".into()
    } else {
        format!("and s.delete_batch_id={}", q(&batch_id))
    };
    let offset = js_num(query.get("cursor"))
        .filter(|x| x.is_finite() && *x != 0.0)
        .unwrap_or(0.0)
        .max(0.0)
        .trunc() as i64;
    let uid_c = uid.clone();
    let value = state
        .db
        .read(move |conn| {
            let base = format!(
                "from photo_item_user_state s join photo_items i on i.id=s.item_id
                  where s.owner_id={} and s.in_trash=1 and s.removed=0 and {}{}",
                q(&uid),
                owner_scope("i", &uid),
                if batch_filter.is_empty() {
                    String::new()
                } else {
                    format!(" {batch_filter}")
                }
            );
            let total: i64 =
                conn.query_row(&format!("select count(*) {base}"), [], |r| r.get(0))?;
            let sql = format!(
                "select i.id, i.rel_path, i.taken_at, s.deleted_at, s.delete_batch_id {base}
                 order by s.deleted_at desc, i.id asc limit {limit} offset {offset}"
            );
            let mut st = conn.prepare(&sql)?;
            let rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                ))
            })?;
            let mut items = Vec::new();
            for row in rows {
                let (id, path, taken_at, deleted_at, batch) = row?;
                items.push(json!({
                    "id": id,
                    "path": path,
                    "takenAt": taken_at,
                    "deletedAt": deleted_at,
                    "batchId": batch,
                }));
            }
            let next = if items.len() as i64 == limit {
                Some((offset + limit).to_string())
            } else {
                None
            };
            Ok(json!({"total": total, "items": items, "nextCursor": next}))
        })
        .await;
    match value {
        Ok(v) => json_ok(v),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

pub async fn trash_batches(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = crate::video::uid_of(&req);
    let uid_c = uid.clone();
    let value = state
        .db
        .read(move |conn| {
            let sql_owned = format!(
                "select b.id, b.created_at,
                        (select count(*) from photo_item_user_state s
                          where s.owner_id=b.owner_id and s.delete_batch_id=b.id and s.in_trash=1) as n,
                        (select i.rel_path from photo_item_user_state s
                          join photo_items i on i.id=s.item_id
                          where s.owner_id=b.owner_id and s.delete_batch_id=b.id and s.in_trash=1
                          order by s.deleted_at desc, i.id asc limit 1) as cover
                   from photo_delete_batches b where b.owner_id={} order by b.created_at desc limit 200",
                q(&uid_c)
            );
            let mut items = Vec::new();
            let mut st = conn.prepare(&sql_owned)?;
            let rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            })?;
            let now = now_sec();
            let days_left = |created: Option<i64>| -> Option<i64> {
                created.map(|c| {
                    (((c + TRASH_RETENTION_DAYS * 86400 - now) as f64) / 86400.0)
                        .ceil()
                        .max(0.0) as i64
                })
            };
            let mut total = 0i64;
            for row in rows {
                let (id, created, n, cover) = row?;
                if n <= 0 {
                    continue;
                }
                total += n;
                items.push(json!({
                    "batchId": id,
                    "count": n,
                    "createdAt": created,
                    "coverPath": cover,
                    "daysLeft": days_left(Some(created)),
                }));
            }
            let legacy_sql = format!(
                "select count(*) as n, min(s.deleted_at) as oldest,
                        (select i.rel_path from photo_item_user_state s join photo_items i on i.id=s.item_id
                          where s.owner_id={uid} and s.in_trash=1 and s.delete_batch_id is null and {scope}
                          order by s.deleted_at desc, i.id asc limit 1) as cover
                   from photo_item_user_state s join photo_items i on i.id=s.item_id
                  where s.owner_id={uid} and s.in_trash=1 and s.delete_batch_id is null and {scope}",
                uid = q(&uid_c),
                scope = owner_scope("i", &uid_c)
            );
            let legacy: (i64, Option<i64>, Option<String>) = conn.query_row(&legacy_sql, [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
            if legacy.0 > 0 {
                total += legacy.0;
                items.push(json!({
                    "batchId": Value::Null,
                    "count": legacy.0,
                    "createdAt": legacy.1,
                    "coverPath": legacy.2,
                    "daysLeft": days_left(legacy.1),
                }));
            }
            Ok(json!({"total": total, "items": items}))
        })
        .await;
    match value {
        Ok(v) => json_ok(v),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

pub async fn trash_restore(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let owner = crate::video::uid_of(&req);
    let body = body_json(&req);
    let batch_id = str_of(body.get("batchId"));
    if !batch_id.is_empty() {
        let scope = if batch_id == "none" {
            "s.delete_batch_id is null".to_string()
        } else {
            format!("s.delete_batch_id={}", q(&batch_id))
        };
        let owner_c = owner.clone();
        let batch_c = batch_id.clone();
        let restored = state
            .db
            .write(move |tx| {
                let ts = now_sec();
                let n = tx.execute(
                    &format!(
                        "update photo_item_user_state as s
                            set in_trash=0, deleted_at=null, delete_batch_id=null, updated_at={ts}
                          where {scope} and s.in_trash=1 and s.removed=0 and s.owner_id={}",
                        q(&owner_c)
                    ),
                    [],
                )?;
                if batch_c != "none" {
                    tx.execute(
                        &format!(
                            "update photo_delete_batches set item_count=0 where id={} and owner_id={}",
                            q(&batch_c),
                            q(&owner_c)
                        ),
                        [],
                    )?;
                }
                Ok(n as i64)
            })
            .await
            .unwrap_or(0);
        return json_ok(json!({"restored": restored, "batchId": batch_id}));
    }
    let ids: Vec<String> = string_array(body.get("ids"))
        .into_iter()
        .take(500)
        .collect();
    if ids.is_empty() {
        return error_response(&ApiError::bad_request("ids or batchId required"), &rid);
    }
    let owner_c = owner.clone();
    let restored = state
        .db
        .write(move |tx| {
            let ts = now_sec();
            let n = tx.execute(
                &format!(
                    "update photo_item_user_state
                        set in_trash=0, deleted_at=null, delete_batch_id=null, updated_at={ts}
                      where owner_id={} and in_trash=1 and removed=0 and item_id in {}",
                    q(&owner_c),
                    in_list(&ids)
                ),
                [],
            )?;
            Ok(n as i64)
        })
        .await
        .unwrap_or(0);
    json_ok(json!({"restored": restored, "batchId": ""}))
}

pub async fn trash_empty(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let uid = crate::video::uid_of(&req);
    let body = body_json(&req);
    let batch_id = str_of(body.get("batchId"));
    let batch_cond = if batch_id.is_empty() {
        String::new()
    } else if batch_id == "none" {
        "and s.delete_batch_id is null".into()
    } else {
        format!("and s.delete_batch_id={}", q(&batch_id))
    };
    let uid_c = uid.clone();
    let ids: Vec<String> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select s.item_id from photo_item_user_state s join photo_items i on i.id=s.item_id
                  where s.owner_id={} and s.in_trash=1 and s.removed=0 and {} {}",
                q(&uid_c),
                owner_scope("i", &uid_c),
                batch_cond
            );
            let mut st = conn.prepare(&sql)?;
            let rows = st.query_map([], |r| r.get::<_, String>(0))?;
            Ok(rows.filter_map(|x| x.ok()).collect::<Vec<String>>())
        })
        .await
        .unwrap_or_default();
    if !ids.is_empty() {
        let _ = delete_photos_permanently_async(&state, &uid, ids).await;
    }
    let uid_c = uid.clone();
    if !batch_id.is_empty() {
        if batch_id != "none" {
            let _ = state
                .db
                .write(move |tx| {
                    tx.execute(
                        &format!(
                            "delete from photo_delete_batches where id={} and owner_id={}",
                            q(&batch_id),
                            q(&uid_c)
                        ),
                        [],
                    )?;
                    Ok(())
                })
                .await;
        }
        return json_ok(json!({"ok": true}));
    }
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                &format!(
                    "delete from photo_delete_batches where owner_id={}",
                    q(&uid_c)
                ),
                [],
            )?;
            Ok(())
        })
        .await;
    json_ok(json!({"ok": true}))
}

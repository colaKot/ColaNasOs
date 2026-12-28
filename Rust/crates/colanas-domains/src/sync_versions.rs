//! sync 域 NAS 端历史版本库（对齐 `src/modules/sync/versions.ts`）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use colanas_http::state::KernelState;
use rusqlite::params;
use serde_json::{Value, json};

use crate::files::fs_root::{lexical_clean, relative_between};
use crate::sync::resolve_remote_dir;
use crate::sync::{TaskRow, VersionConfig, parse_task_config};

pub const VERSIONS_DIR_NAME: &str = "sync-versions";

pub fn versions_root(data_dir: &Path) -> PathBuf {
    data_dir.join(VERSIONS_DIR_NAME)
}

fn rand_b64url(n: usize) -> String {
    use base64::Engine as _;
    let mut buf: Vec<u8> = Vec::new();
    while buf.len() < n {
        buf.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    buf.truncate(n);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn to_posix(p: &str) -> String {
    p.replace('\\', "/")
}

fn is_inside(parent: &Path, child: &Path) -> bool {
    let rel = relative_between(&lexical_clean(parent), &lexical_clean(child));
    let s = rel.to_string_lossy();
    !s.is_empty() && s != "." && !s.starts_with("..") && !rel.is_absolute()
}

/// `20261211-024332-123`（毫秒时间戳后缀；日期部分用 UTC，仅作版本文件名）
fn stamp() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO);
    let ms = now.subsec_millis();
    let total_secs = now.as_secs() as i64;
    let days = total_secs.div_euclid(86400);
    let secs_of_day = total_secs.rem_euclid(86400);
    let (y, mo, d) = civil_from_days(days);
    let h = secs_of_day / 3600;
    let mi = (secs_of_day % 3600) / 60;
    let s = secs_of_day % 60;
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}-{ms:03}")
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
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

struct VersionRow {
    id: String,
    task_id: String,
    #[allow(dead_code)]
    uid: String,
    rel_path: String,
    reason: String,
    size: i64,
    mtime_ms: i64,
    created_at: i64,
    stored_rel: String,
}

fn row_from(r: &rusqlite::Row<'_>) -> rusqlite::Result<VersionRow> {
    Ok(VersionRow {
        id: r.get("id")?,
        task_id: r.get("task_id")?,
        uid: r.get("uid")?,
        rel_path: r.get("rel_path")?,
        reason: r.get("reason")?,
        size: r.get("size")?,
        mtime_ms: r.get("mtime_ms")?,
        created_at: r.get("created_at")?,
        stored_rel: r.get("stored_rel")?,
    })
}

fn file_mtime_ms(md: &std::fs::Metadata) -> i64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| {
            (d.as_secs() as f64 * 1000.0 + d.subsec_nanos() as f64 / 1_000_000.0).round() as i64
        })
        .unwrap_or(0)
}

/// 存一份快照（覆盖 / 删除前调用）；失败返回 None，不阻断调用方。
pub async fn snapshot(
    state: &Arc<KernelState>,
    task: &TaskRow,
    rel_path: &str,
    abs_file: &Path,
    reason: &str,
    cfg: Option<&VersionConfig>,
) -> Option<String> {
    let conf = match cfg {
        Some(c) => c.clone(),
        None => parse_task_config(&task.sync_json).versioning,
    };
    if !conf.enabled {
        return None;
    }
    let rel_dir = match rel_path.rsplit_once('/') {
        Some((d, _)) => d.to_string(),
        None => String::new(),
    };
    let root = versions_root(&state.data_dir);
    let mut dir = root.join(&task.id);
    if !rel_dir.is_empty() && rel_dir != "." {
        for seg in rel_dir.split('/') {
            if !seg.is_empty() {
                dir.push(seg);
            }
        }
    }
    let id = rand_b64url(8);
    let id_saved = id.clone();
    let base = rel_path.rsplit('/').next().unwrap_or(rel_path);
    let stored_name = format!("{}-{}", stamp(), base);
    let target = dir.join(&stored_name);
    let abs_c = abs_file.to_path_buf();
    let dir_c = dir.clone();
    let target_c = target.clone();
    let copied = tokio::task::spawn_blocking(move || -> Option<(i64, i64)> {
        let md = std::fs::metadata(&abs_c).ok()?;
        if !md.is_file() {
            return None;
        }
        std::fs::create_dir_all(&dir_c).ok()?;
        std::fs::copy(&abs_c, &target_c).ok()?;
        Some((md.len() as i64, file_mtime_ms(&md)))
    })
    .await
    .ok()
    .flatten();
    let (size, mtime_ms) = copied?;
    let created_at = now_ms();
    let stored_rel = to_posix(&relative_between(&root, &target).to_string_lossy());
    let task_id = task.id.clone();
    let uid = task.uid.clone();
    let rel_path_c = rel_path.to_string();
    let reason_c = reason.to_string();
    let ins = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into sync_versions
                   (id, task_id, uid, rel_path, reason, size, mtime_ms, created_at, stored_rel)
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    id, task_id, uid, rel_path_c, reason_c, size, mtime_ms, created_at, stored_rel
                ],
            )?;
            Ok(())
        })
        .await;
    if ins.is_err() {
        let _ = tokio::fs::remove_file(&target).await;
        return None;
    }
    let _ = prune_versions(state, task, Some(&conf)).await;
    Some(id_saved)
}

/// 按三道上限清理（份数 / 天数 / 总量）。
pub async fn prune_versions(
    state: &Arc<KernelState>,
    task: &TaskRow,
    cfg: Option<&VersionConfig>,
) -> usize {
    let conf = match cfg {
        Some(c) => c.clone(),
        None => parse_task_config(&task.sync_json).versioning,
    };
    if !conf.enabled {
        return 0;
    }
    let task_id = task.id.clone();
    let rows = match state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select * from sync_versions where task_id = ?1 order by created_at desc, id desc",
            )?;
            let mut rows = stmt.query_map(params![task_id], row_from)?;
            let mut out = Vec::new();
            for r in rows.by_ref() {
                out.push(r?);
            }
            Ok(out)
        })
        .await
    {
        Ok(r) => r,
        Err(_) => return 0,
    };
    if rows.is_empty() {
        return 0;
    }

    let mut drop_ids: HashMap<String, VersionRow> = HashMap::new();
    let mut per_path: HashMap<String, i64> = HashMap::new();
    for r in &rows {
        let n = per_path.get(&r.rel_path).copied().unwrap_or(0) + 1;
        per_path.insert(r.rel_path.clone(), n);
        if n > conf.keep_count {
            drop_ids.insert(r.id.clone(), clone_row(r));
        }
    }

    let cutoff = if conf.keep_days > 0 {
        now_ms() - conf.keep_days * 86_400_000
    } else {
        0
    };
    let mut kept: Vec<&VersionRow> = Vec::new();
    for r in &rows {
        if drop_ids.contains_key(&r.id) {
            continue;
        }
        if cutoff > 0 && r.created_at < cutoff {
            drop_ids.insert(r.id.clone(), clone_row(r));
            continue;
        }
        kept.push(r);
    }

    if conf.max_total_mb > 0 {
        let limit = conf.max_total_mb * 1024 * 1024;
        let mut total: i64 = kept.iter().map(|r| r.size).sum();
        let mut i = kept.len();
        while i > 0 && total > limit {
            i -= 1;
            let r = kept[i];
            total -= r.size;
            drop_ids.insert(r.id.clone(), clone_row(r));
        }
    }

    if drop_ids.is_empty() {
        return 0;
    }
    let root = versions_root(&state.data_dir);
    let ids: Vec<String> = drop_ids.keys().cloned().collect();
    let paths: Vec<PathBuf> = drop_ids
        .values()
        .map(|r| {
            let mut abs = root.clone();
            for seg in r.stored_rel.split('/') {
                if !seg.is_empty() {
                    abs.push(seg);
                }
            }
            abs
        })
        .collect();
    let root_c = root.clone();
    let _ = tokio::task::spawn_blocking(move || {
        for abs in paths {
            let _ = std::fs::remove_file(&abs);
        }
        remove_empty_dirs(&root_c);
    })
    .await;
    let _ = state
        .db
        .write(move |tx| {
            for id in &ids {
                tx.execute("delete from sync_versions where id = ?1", params![id])?;
            }
            Ok(())
        })
        .await;
    drop_ids.len()
}

fn clone_row(r: &VersionRow) -> VersionRow {
    VersionRow {
        id: r.id.clone(),
        task_id: r.task_id.clone(),
        uid: r.uid.clone(),
        rel_path: r.rel_path.clone(),
        reason: r.reason.clone(),
        size: r.size,
        mtime_ms: r.mtime_ms,
        created_at: r.created_at,
        stored_rel: r.stored_rel.clone(),
    }
}

fn remove_empty_dirs(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if p.is_dir() {
            remove_empty_dirs(&p);
            let _ = std::fs::remove_dir(&p);
        }
    }
}

pub struct ListOpts {
    pub path: Option<String>,
    pub q: Option<String>,
    pub limit: i64,
    pub cursor: Option<String>,
}

pub async fn list_versions(state: &Arc<KernelState>, task_id: &str, opts: ListOpts) -> Value {
    let limit = opts.limit.clamp(1, 200);
    let exact = opts.path.unwrap_or_default().trim().replace('\\', "/");
    let keyword = opts.q.unwrap_or_default().trim().to_string();
    let task_id_c = task_id.to_string();
    let usage: (i64, i64) = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select count(*) as c, coalesce(sum(size), 0) as b from sync_versions where task_id = ?1",
            )?;
            let mut rows = stmt.query(params![task_id_c])?;
            if let Some(r) = rows.next()? {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
            } else {
                Ok((0, 0))
            }
        })
        .await
        .unwrap_or((0, 0));

    let cursor_cond: Option<(i64, String)> = opts.cursor.as_deref().and_then(|c| {
        let mut it = c.split(':');
        let at_s = it.next().unwrap_or("");
        let cid = it.next().unwrap_or("");
        let at: f64 = at_s.parse().ok()?;
        if at.is_finite() && !cid.is_empty() {
            Some((at as i64, cid.to_string()))
        } else {
            None
        }
    });

    let task_id_c = task_id.to_string();
    let exact_c = exact.clone();
    let kw_c = keyword.clone();
    let rows = state
        .db
        .read(move |conn| {
            let mut sql = String::from("select * from sync_versions where task_id = ?1");
            let mut p: Vec<rusqlite::types::Value> = vec![task_id_c.clone().into()];
            if !exact_c.is_empty() {
                sql.push_str(" and rel_path = ?");
                p.push(exact_c.clone().into());
            }
            if !kw_c.is_empty() {
                sql.push_str(" and rel_path like ?");
                p.push(format!("%{kw_c}%").into());
            }
            if let Some((at, cid)) = &cursor_cond {
                sql.push_str(" and (created_at < ? or (created_at = ? and id < ?))");
                p.push((*at).into());
                p.push((*at).into());
                p.push(cid.clone().into());
            }
            sql.push_str(" order by created_at desc, id desc limit ?");
            p.push((limit + 1).into());
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query_map(rusqlite::params_from_iter(p.iter()), row_from)?;
            let mut out = Vec::new();
            for r in rows.by_ref() {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();

    let has_more = rows.len() as i64 > limit;
    let page: Vec<&VersionRow> = rows.iter().take(limit as usize).collect();
    let next = if has_more && !page.is_empty() {
        let last = page[page.len() - 1];
        Some(format!("{}:{}", last.created_at, last.id))
    } else {
        None
    };
    let items: Vec<Value> = page
        .iter()
        .map(|r| {
            json!({
                "id": r.id,
                "path": r.rel_path,
                "reason": r.reason,
                "size": r.size,
                "mtimeMs": r.mtime_ms,
                "createdAt": r.created_at,
            })
        })
        .collect();
    json!({
        "items": items,
        "usage": {"count": usage.0, "bytes": usage.1},
        "next": next,
    })
}

/// 恢复一条版本到原路径（或指定路径）；覆盖前先把当前内容存成新版本。
pub async fn restore_version(
    state: &Arc<KernelState>,
    task: &TaskRow,
    version_id: &str,
    to_path: Option<&str>,
) -> Option<(String, Option<String>)> {
    let task_id = task.id.clone();
    let vid = version_id.to_string();
    let row = state
        .db
        .read(move |conn| {
            let mut stmt =
                conn.prepare("select * from sync_versions where id = ?1 and task_id = ?2")?;
            let mut rows = stmt.query_map(params![vid, task_id], row_from)?;
            let mut out = None;
            if let Some(r) = rows.next() {
                out = Some(r?);
            }
            Ok(out)
        })
        .await
        .ok()
        .flatten()?;

    let root = versions_root(&state.data_dir);
    let mut src = root.clone();
    for seg in row.stored_rel.split('/') {
        if !seg.is_empty() {
            src.push(seg);
        }
    }
    let src_c = src.clone();
    let src_ok = tokio::task::spawn_blocking(move || {
        std::fs::metadata(&src_c)
            .map(|m| m.is_file())
            .unwrap_or(false)
    })
    .await
    .unwrap_or(false);
    if !src_ok {
        return None;
    }
    let remote_abs = resolve_remote_dir(Some(&task.remote_dir)).ok()?;
    let raw_rel = to_path.unwrap_or(&row.rel_path);
    let rel = raw_rel
        .replace('\\', "/")
        .trim_start_matches('/')
        .to_string();
    let mut dest = PathBuf::from(&remote_abs);
    for seg in rel.split('/') {
        if !seg.is_empty() {
            dest.push(seg);
        }
    }
    let dest_clean = lexical_clean(&dest);
    let remote_clean = lexical_clean(Path::new(&remote_abs));
    if !is_inside(Path::new(&remote_abs), &dest) && dest_clean != remote_clean {
        return None;
    }

    let mut snapshot_id: Option<String> = None;
    let dest_for_meta = dest.clone();
    let dest_is_file = tokio::task::spawn_blocking(move || {
        std::fs::metadata(&dest_for_meta)
            .map(|m| m.is_file())
            .unwrap_or(false)
    })
    .await
    .unwrap_or(false);
    if dest_is_file {
        let rel_of_dest = to_posix(&relative_between(&remote_clean, &dest_clean).to_string_lossy());
        snapshot_id = snapshot(state, task, &rel_of_dest, &dest, "overwrite", None).await;
    }
    let src_c = src.clone();
    let dest_c = dest.clone();
    let mtime_ms = row.mtime_ms;
    let restored = tokio::task::spawn_blocking(move || -> bool {
        if let Some(parent) = dest_c.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::copy(&src_c, &dest_c).is_err() {
            return false;
        }
        if mtime_ms > 0 {
            let t = UNIX_EPOCH + Duration::from_millis(mtime_ms as u64);
            if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&dest_c) {
                let _ = f.set_modified(t);
            }
        }
        true
    })
    .await
    .unwrap_or(false);
    if !restored {
        return None;
    }
    Some((rel, snapshot_id))
}

pub async fn delete_versions(state: &Arc<KernelState>, task_id: &str, ids: &[String]) -> usize {
    if ids.is_empty() {
        return 0;
    }
    let task_id_c = task_id.to_string();
    let ids_c: Vec<String> = ids.to_vec();
    let rows = state
        .db
        .read(move |conn| {
            let placeholders = vec!["?"; ids_c.len()].join(",");
            let sql =
                format!("select * from sync_versions where task_id = ? and id in ({placeholders})");
            let mut params_vec: Vec<rusqlite::types::Value> = vec![task_id_c.into()];
            for i in ids_c {
                params_vec.push(i.into());
            }
            let mut stmt = conn.prepare(&sql)?;
            let mut rows =
                stmt.query_map(rusqlite::params_from_iter(params_vec.iter()), row_from)?;
            let mut out = Vec::new();
            for r in rows.by_ref() {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let root = versions_root(&state.data_dir);
    let del_ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
    let paths: Vec<PathBuf> = rows
        .iter()
        .map(|r| {
            let mut abs = root.clone();
            for seg in r.stored_rel.split('/') {
                if !seg.is_empty() {
                    abs.push(seg);
                }
            }
            abs
        })
        .collect();
    let root_c = root.clone();
    let _ = tokio::task::spawn_blocking(move || {
        for abs in paths {
            let _ = std::fs::remove_file(&abs);
        }
        remove_empty_dirs(&root_c);
    })
    .await;
    if !del_ids.is_empty() {
        let _ = state
            .db
            .write(move |tx| {
                for id in &del_ids {
                    tx.execute("delete from sync_versions where id = ?1", params![id])?;
                }
                Ok(())
            })
            .await;
    }
    rows.len()
}

pub async fn clear_versions(state: &Arc<KernelState>, task_id: &str) -> usize {
    let task_id_c = task_id.to_string();
    let affected = state
        .db
        .write(move |tx| {
            let n = tx.execute(
                "delete from sync_versions where task_id = ?1",
                params![task_id_c],
            )?;
            Ok(n)
        })
        .await
        .unwrap_or(0);
    let dir = versions_root(&state.data_dir).join(task_id);
    let _ = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(dir)).await;
    affected
}

pub async fn prune_all(state: &Arc<KernelState>) -> usize {
    let rows = state
        .db
        .read(|conn| {
            let mut stmt = conn.prepare("select * from sync_tasks")?;
            let mut rows = stmt.query_map([], crate::sync::row_from_conn)?;
            let mut out = Vec::new();
            for r in rows.by_ref() {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let mut removed = 0usize;
    for task in rows {
        let cfg = parse_task_config(&task.sync_json).versioning;
        if !cfg.enabled {
            continue;
        }
        removed += prune_versions(state, &task, Some(&cfg)).await;
    }
    removed
}

/// 找出「这个绝对路径属于哪个开着版本控制的任务」（取最长前缀；uid 过滤上传者）
pub async fn match_versioned_task(
    state: &Arc<KernelState>,
    abs_file: &str,
    uid: &str,
) -> Option<(TaskRow, String, VersionConfig)> {
    let uid_c = uid.to_string();
    let rows = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare("select * from sync_tasks where uid = ?1 or uid = ''")?;
            let mut rows = stmt.query_map(params![uid_c], crate::sync::row_from_conn)?;
            let mut out = Vec::new();
            for r in rows.by_ref() {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .ok()?;
    let mut best: Option<(TaskRow, String, VersionConfig, usize)> = None;
    for task in rows {
        let cfg = parse_task_config(&task.sync_json).versioning;
        if !cfg.enabled {
            continue;
        }
        let Ok(remote_abs) = resolve_remote_dir(Some(&task.remote_dir)) else {
            continue;
        };
        if !is_inside(Path::new(&remote_abs), Path::new(abs_file)) {
            continue;
        }
        let rel = relative_between(
            &lexical_clean(Path::new(&remote_abs)),
            &lexical_clean(Path::new(abs_file)),
        );
        let rel_path = to_posix(&rel.to_string_lossy());
        if rel_path.is_empty() {
            continue;
        }
        let len = remote_abs.chars().count();
        if best.as_ref().map(|b| len > b.3).unwrap_or(true) {
            best = Some((task, rel_path, cfg, len));
        }
    }
    best.map(|(t, p, c, _)| (t, p, c))
}

/// files/merge 覆盖旧文件前调用：匹配版本化任务并存一份 overwrite 快照（失败不阻断上传）
pub async fn run_file_overwrite_hook(state: &Arc<KernelState>, abs: &str, uid: &str) {
    if let Some((task, rel, cfg)) = match_versioned_task(state, abs, uid).await {
        let _ = snapshot(state, &task, &rel, Path::new(abs), "overwrite", Some(&cfg)).await;
    }
}

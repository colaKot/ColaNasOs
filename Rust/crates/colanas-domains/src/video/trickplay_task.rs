//! 进度条缩略图生成任务：`video.trickplay`（迁移自 `trickplay.ts#runTrickplayForLibrary/generateOne` 的核心生成路径）。
//!
//! 仅处理 `duration >= 60000ms` 的影片：离线 SMB 前缀跳过、已有 index.json 跳过；否则用
//! `MediaBridge::trickplay_tile` 抽帧生成 `sNNN.webp/jpg` 到 `<key>.tmp/`，写 index.json 后整目录
//! rename 到正式缓存目录。已含外部 trickplay_out 导入与孤儿缓存清理；未迁移：历史 key 原地迁移、
//! 按「文件名+时长」复用旧图，留待后续分片。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use colanas_core::json_util::js_string;
use colanas_core::queue::{FnHandler, TaskContext};
use colanas_http::state::KernelState;
use colanas_media::{MediaBridge, TrickplayTileOpts};
use serde_json::{Value, json};

use crate::files::fs_root::{files_root, resolve_any_path};
use crate::video::settings::{trickplay_enabled, trickplay_hwaccel_enabled, trickplay_root};
use crate::video::sources::offline_smb_prefixes;
use crate::video::trickplay::trickplay_key;

const MIN_DURATION_MS: i64 = 60_000;
const CELL_W: f64 = 320.0;
const COLS: f64 = 10.0;
const ROWS: f64 = 10.0;

fn interval_sec(duration_ms: i64) -> i64 {
    let minutes = (duration_ms.max(0) as f64) / 60_000.0;
    if minutes > 90.0 {
        30
    } else if minutes > 60.0 {
        25
    } else if minutes > 30.0 {
        20
    } else {
        10
    }
}

fn copy_dir_all(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for ent in fs::read_dir(src)? {
        let ent = ent?;
        let p = ent.path();
        let to = dst.join(ent.file_name());
        if ent.file_type()?.is_dir() {
            copy_dir_all(&p, &to)?;
        } else {
            fs::copy(&p, &to)?;
        }
    }
    Ok(())
}

fn valid_trickplay_index(path: &std::path::Path) -> Option<Value> {
    let text = fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    if v.get("v").and_then(|x| x.as_i64()) != Some(1) {
        return None;
    }
    let nonzero = |k: &str| v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0) > 0.0;
    if !nonzero("sprites") || !nonzero("count") || !nonzero("cellW") || !nonzero("cellH") {
        return None;
    }
    Some(v)
}

/// `trickplay.ts#purgeLibraryTrickplay`：删除库目录下不在 `keep` 集合中的缓存子项，返回删除项数。
pub(crate) fn purge_library_trickplay(root: &Path, keep: &HashSet<String>) -> usize {
    let Ok(rd) = fs::read_dir(root) else {
        return 0;
    };
    let mut purged = 0usize;
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        if keep.contains(&name) {
            continue;
        }
        let p = ent.path();
        let ok = if p.is_dir() {
            fs::remove_dir_all(&p)
        } else {
            fs::remove_file(&p)
        };
        if ok.is_ok() {
            purged += 1;
        }
    }
    purged
}

/// 导入外部生成好的 trickplay_out/<32位hex>/ 到正式缓存（仅扫指定库；导入即搬走）。
pub(crate) async fn import_external_trickplay(
    state: &KernelState,
    only_library_id: &str,
) -> (i64, i64) {
    let libs: Vec<(String, String)> = state
        .db
        .read({
            let only = only_library_id.to_string();
            move |conn| {
                let mut out: Vec<(String, String)> = Vec::new();
                if only.is_empty() {
                    let mut stmt =
                        conn.prepare("select id, coalesce(root_path,'') from video_libraries")?;
                    let mut rs = stmt.query([])?;
                    while let Some(r) = rs.next()? {
                        out.push((r.get(0)?, r.get(1)?));
                    }
                } else {
                    let mut stmt = conn.prepare(
                        "select id, coalesce(root_path,'') from video_libraries where id = ?1",
                    )?;
                    let mut rs = stmt.query([&only])?;
                    while let Some(r) = rs.next()? {
                        out.push((r.get(0)?, r.get(1)?));
                    }
                }
                Ok(out)
            }
        })
        .await
        .unwrap_or_default();
    if libs.is_empty() {
        return (0, 0);
    }
    let items: Vec<(String, String, Option<i64>)> = state
        .db
        .read(|conn| {
            let mut stmt = conn.prepare(
                "select library_id, rel_path, duration from video_items where media_type = 'video'",
            )?;
            let mut rs = stmt.query([])?;
            let mut out = Vec::new();
            while let Some(r) = rs.next()? {
                out.push((r.get(0)?, r.get(1)?, r.get(2)?));
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let mut key_to_lib: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for (lib_id, rel_path, duration) in &items {
        key_to_lib.insert(trickplay_key(rel_path, *duration), lib_id.clone());
    }
    let root_base = PathBuf::from(trickplay_root(state));
    let files_root = files_root();
    let mut imported = 0i64;
    let mut skipped = 0i64;
    let mut seen: HashSet<String> = HashSet::new();
    for (lib_id, rp_raw) in &libs {
        let rp = rp_raw.trim();
        if rp.is_empty() {
            continue;
        }
        let Ok(abs) = resolve_any_path(&files_root, Some(rp)) else {
            continue;
        };
        let scan_dir = PathBuf::from(&abs).join("trickplay_out");
        let Ok(rd) = fs::read_dir(&scan_dir) else {
            continue;
        };
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name.len() != 32
                || !name
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            {
                continue;
            }
            if !seen.insert(name.clone()) {
                continue;
            }
            let src = ent.path();
            if !src.is_dir() {
                continue;
            }
            let Some(target_lib) = key_to_lib.get(&name).cloned() else {
                skipped += 1;
                continue;
            };
            let dst = root_base.join(&target_lib).join(&name);
            if dst.join("index.json").exists() {
                skipped += 1;
                continue;
            }
            let tmp = PathBuf::from(format!("{}.tmp", dst.to_string_lossy()));
            let _ = fs::remove_dir_all(&tmp);
            let ok = (|| -> Result<(), std::io::Error> {
                copy_dir_all(&src, &tmp)?;
                let mut idx = valid_trickplay_index(&tmp.join("index.json")).ok_or_else(|| {
                    std::io::Error::new(std::io::ErrorKind::InvalidData, "bad index")
                })?;
                if let Some(obj) = idx.as_object_mut() {
                    obj.insert("libraryId".into(), Value::String(target_lib.clone()));
                }
                fs::write(tmp.join("index.json"), idx.to_string())?;
                let _ = fs::remove_dir_all(&dst);
                fs::rename(&tmp, &dst)?;
                let _ = fs::remove_dir_all(&src);
                Ok(())
            })();
            match ok {
                Ok(()) => {
                    imported += 1;
                    let _ = lib_id;
                }
                Err(_) => {
                    let _ = fs::remove_dir_all(&tmp);
                    skipped += 1;
                }
            }
        }
    }
    (imported, skipped)
}

fn path_offline(rel: &str, prefixes: &[String]) -> bool {
    let norm = rel.replace('\\', "/");
    prefixes.iter().any(|p| norm.starts_with(p))
}

fn is_net_path(p: &str) -> bool {
    p.starts_with("\\\\") || p.starts_with("//")
}

struct Row {
    id: String,
    rel_path: String,
    duration: i64,
}

async fn generate_one(
    row: &Row,
    library_id: &str,
    dir: &PathBuf,
    hwaccel: bool,
) -> Result<(), String> {
    let abs = resolve_any_path(&files_root(), Some(&row.rel_path))
        .map_err(|_| "resolve failed".to_string())?;
    let duration_ms = row.duration.max(0);
    let interval = interval_sec(duration_ms);
    let span = interval * 100;
    let frames = (duration_ms as f64 / 1000.0 / interval as f64).floor() as i64 + 1;
    let tiles = ((frames + 99) / 100).max(1);
    let tmp = PathBuf::from(format!("{}.tmp", dir.to_string_lossy()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let bridge = MediaBridge::new();
    let mut sprites = 0i64;
    let mut cell_w = CELL_W as u32;
    let mut cell_h = ((CELL_W * 9.0) / 16.0).round() as u32;
    let mut ext = "webp".to_string();
    for n in 0..tiles {
        let dst = tmp.join(format!("s{n:03}"));
        let opts = TrickplayTileOpts {
            start_sec: (n * span) as f64,
            span_sec: span as f64,
            step_sec: Some(interval as f64),
            thumb_w: CELL_W,
            cols: COLS,
            rows: ROWS,
            hwaccel: Some(hwaccel),
        };
        let res = bridge
            .trickplay_tile(&abs, &dst.to_string_lossy(), opts)
            .await
            .map_err(|e| e.to_string())?;
        if n == 0 {
            if res.cell_w > 0 {
                cell_w = res.cell_w;
            }
            if res.cell_h > 0 {
                cell_h = res.cell_h;
            }
            if res.ext == "jpg" {
                ext = "jpg".to_string();
            }
        }
        sprites = n + 1;
    }
    let index = json!({
        "v": 1,
        "libraryId": library_id,
        "name": crate::video::sidecars::js_basename(&row.rel_path.replace('\\', "/")),
        "intervalMs": interval * 1000,
        "cellW": cell_w,
        "cellH": cell_h,
        "cols": COLS as u32,
        "rows": ROWS as u32,
        "count": frames.min(sprites * 100),
        "sprites": sprites,
        "ext": ext,
        "durationMs": duration_ms,
    });
    let tmp_index = tmp.join("index.json.tmp");
    fs::write(&tmp_index, index.to_string()).map_err(|e| e.to_string())?;
    fs::rename(&tmp_index, tmp.join("index.json")).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(dir);
    fs::rename(&tmp, dir).map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) fn register_tasks(state: &Arc<KernelState>) {
    let st = state.clone();
    let st_task = st.clone();
    let _ = st.queue.register(
        "video.trickplay",
        Arc::new(FnHandler(move |payload: Value, ctx: TaskContext| {
            let st = st_task.clone();
            async move {
                if !trickplay_enabled(&st) {
                    return Ok(json!(0));
                }
                let library_id = payload
                    .get("libraryId")
                    .map(|v| js_string(Some(v)))
                    .unwrap_or_default();
                if library_id.is_empty() {
                    return Ok(json!(0));
                }
                let exists = st
                    .db
                    .read({
                        let library_id = library_id.clone();
                        move |conn| {
                            let mut stmt = conn.prepare("select 1 from video_libraries where id = ?1")?;
                            let mut rows = stmt.query([&library_id])?;
                            Ok(rows.next()?.is_some())
                        }
                    })
                    .await
                    .unwrap_or(false);
                if !exists {
                    return Ok(json!(0));
                }
                let (imported, _) = import_external_trickplay(&st, &library_id).await;
                if imported > 0 {
                    ctx.log(
                        "info",
                        "video.trickplay import",
                        Some(json!({"imported": imported})),
                    );
                }
                let mut rows = st
                    .db
                    .read({
                        let library_id = library_id.clone();
                        move |conn| {
                            let mut stmt = conn.prepare(
                                "select id, rel_path, coalesce(duration, 0) from video_items \
                                  where library_id = ?1 and media_type = 'video' and coalesce(duration, 0) >= ?2",
                            )?;
                            let mut rs = stmt.query(rusqlite::params![&library_id, MIN_DURATION_MS])?;
                            let mut out: Vec<Row> = Vec::new();
                            while let Some(r) = rs.next()? {
                                out.push(Row {
                                    id: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                                    rel_path: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                                    duration: r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                                });
                            }
                            Ok(out)
                        }
                    })
                    .await
                    .unwrap_or_default();
                rows.sort_by_key(|r| if is_net_path(&r.rel_path) { 1 } else { 0 });
                let offline = st
                    .db
                    .read(|conn| offline_smb_prefixes(conn).map_err(colanas_db::DbError::from))
                    .await
                    .unwrap_or_default();
                let hw = trickplay_hwaccel_enabled(&st);
                let root = PathBuf::from(trickplay_root(&st)).join(&library_id);
                let mut valid: HashSet<String> = HashSet::new();
                let mut generated = 0i64;
                let mut skipped = 0i64;
                let mut failed = 0i64;
                let total = rows.len();
                for (i, row) in rows.iter().enumerate() {
                    let key = trickplay_key(&row.rel_path, Some(row.duration));
                    valid.insert(key.clone());
                    let dir = root.join(&key);
                    if path_offline(&row.rel_path, &offline)
                        || dir.join("index.json").exists()
                    {
                        skipped += 1;
                    } else if generate_one(row, &library_id, &dir, hw).await.is_ok() {
                        generated += 1;
                    } else {
                        failed += 1;
                        ctx.log(
                            "warn",
                            "trickplay generate failed",
                            Some(json!({"id": row.id})),
                        );
                    }
                    let finished = generated + skipped;
                    let pct = if total > 0 {
                        ((finished as f64 / total as f64) * 100.0).round()
                    } else {
                        100.0
                    };
                    let pct = pct.min(100.0);
                    ctx.progress(pct, Some(finished), Some(total as i64)).await;
                    let _ = i;
                }
                let purged = purge_library_trickplay(&root, &valid);
                ctx.log(
                    "info",
                    "video.trickplay",
                    Some(json!({
                        "library": library_id,
                        "generated": generated,
                        "skipped": skipped,
                        "failed": failed,
                        "purged": purged,
                    })),
                );
                Ok(json!(generated))
            }
        })),
        true,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interval_and_path() {
        assert_eq!(interval_sec(0), 10);
        assert_eq!(interval_sec(30 * 60_000), 10);
        assert_eq!(interval_sec(30 * 60_000 + 1), 20);
        assert_eq!(interval_sec(60 * 60_000 + 1), 25);
        assert_eq!(interval_sec(90 * 60_000 + 1), 30);
        assert!(is_net_path("\\\\nas\\share\\a.mkv"));
        assert!(is_net_path("//nas/share/a.mkv"));
        assert!(!is_net_path("a/b.mkv"));
    }

    #[test]
    fn purge_removes_stale_entries_only() {
        let base = std::env::temp_dir().join(format!("colanas_tp_purge_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("keep")).unwrap();
        fs::create_dir_all(base.join("stale_dir")).unwrap();
        fs::write(base.join("stale_file"), b"x").unwrap();
        let mut keep = HashSet::new();
        keep.insert("keep".to_string());
        let n = purge_library_trickplay(&base, &keep);
        assert_eq!(n, 2);
        assert!(base.join("keep").exists());
        assert!(!base.join("stale_dir").exists());
        assert!(!base.join("stale_file").exists());
        let _ = fs::remove_dir_all(&base);
    }
}

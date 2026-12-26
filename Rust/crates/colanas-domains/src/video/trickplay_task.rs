//! 进度条缩略图生成任务：`video.trickplay`（迁移自 `trickplay.ts#runTrickplayForLibrary/generateOne` 的核心生成路径）。
//!
//! 仅处理 `duration >= 60000ms` 的影片：离线 SMB 前缀跳过、已有 index.json 跳过；否则用
//! `MediaBridge::trickplay_tile` 抽帧生成 `sNNN.webp/jpg` 到 `<key>.tmp/`，写 index.json 后整目录
//! rename 到正式缓存目录。未迁移：历史 key 原地迁移、按「文件名+时长」复用旧图、导入外部 trickplay_out、
//! 清理孤儿缓存；这些留待后续分片，当前生成结果可与客户端 index/sprite 读取兼容。

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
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
                ctx.log(
                    "info",
                    "video.trickplay",
                    Some(json!({
                        "library": library_id,
                        "generated": generated,
                        "skipped": skipped,
                        "failed": failed,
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
}

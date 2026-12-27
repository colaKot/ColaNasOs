//! photo 后台任务（P4-T4g）：启动 AI 自动扫描 / 全库内容指纹回填 / 回收站过期清理 / 待描述清单节流导出。
//!
//! 对齐 TS：
//! - `src/modules/photo/index.ts` 启动钩子（`enqueueScanOnce` + `startContentMd5Backfill` + `purgeExpiredTrash` 每小时）；
//! - `src/modules/photo/content-md5-backfill.ts`（批 60 张、间隔 3s、补完自停、`COLANAS_MD5_BACKFILL=0` 可关）；
//! - `src/modules/photo/captions.ts::kickManifestExport`（10s 节流，合并触发）。
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use colanas_http::state::KernelState;
use serde_json::json;

use super::content_md5::{content_md5_of, photo_item_abs};

const MD5_BATCH: i64 = 60;
const MD5_INTERVAL_MS: u64 = 3000;
const MANIFEST_THROTTLE_MS: u64 = 10_000;

static MD5_LOOP_ACTIVE: AtomicBool = AtomicBool::new(false);
static MANIFEST_ARMED: AtomicBool = AtomicBool::new(false);
static MANIFEST_LAST_MS: AtomicU64 = AtomicU64::new(0);

fn epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 内核启动时的 photo 后台入口（仅在 `state.background.enabled` 时调用）。
///
/// 对应 TS `src/modules/photo/index.ts` 的 background 分支：
/// 1) `enqueueScanOnce`：重启后自动接着识别（开关关 / 暂停 / 已识别完会自行跳过）；
/// 2) `startContentMd5Backfill`：启动即跑、限速分批、重启续跑；
/// 3) `purgeExpiredTrash`：启动先清一次，之后每小时一次。
pub fn spawn_startup(state: &Arc<KernelState>) {
    // 1) AI 自动扫描续跑
    let st = state.clone();
    tokio::spawn(async move {
        match super::ai::vision::enqueue_scan_once(&st, false, None).await {
            Ok((true, _)) => tracing::info!("photo.ai scan autostart enqueued"),
            Ok((false, reason)) => {
                tracing::info!(
                    reason = reason.unwrap_or(""),
                    "photo.ai scan autostart skipped"
                )
            }
            Err(e) => tracing::warn!(error = %e, "photo.ai scan autostart failed"),
        }
    });

    // 2) 内容指纹回填
    kick_content_md5_backfill(state);

    // 3) 回收站过期清理（启动一次 + 每小时）
    let st2 = state.clone();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(3600));
        // 消费 tokio interval 的首次立即触发：先清一次，之后每小时一次
        ticker.tick().await;
        loop {
            purge_expired_trash(&st2, super::routes_cleanup::TRASH_RETENTION_DAYS).await;
            ticker.tick().await;
        }
    });
}

/// 启动（或重启）全库内容指纹回填循环；幂等，已在跑则直接返回。
///
/// 触发点：内核启动、以及每次照片扫描结束后（扫描会新增 `content_md5` 为空的记录）。
pub fn kick_content_md5_backfill(state: &Arc<KernelState>) {
    if std::env::var("COLANAS_MD5_BACKFILL")
        .map(|v| v == "0")
        .unwrap_or(false)
    {
        tracing::info!("photo content_md5 backfill disabled by env");
        return;
    }
    if MD5_LOOP_ACTIVE.swap(true, Ordering::SeqCst) {
        return;
    }
    let st = state.clone();
    tokio::spawn(async move {
        loop {
            match backfill_content_md5_batch(&st, MD5_BATCH).await {
                Ok((done, failed, scanned, remaining)) => {
                    if scanned > 0 {
                        tracing::info!(
                            done,
                            failed,
                            scanned,
                            remaining,
                            "photo content_md5 backfill"
                        );
                    }
                    if done > 0 {
                        kick_manifest_export(&st);
                    }
                    if remaining == 0 {
                        tracing::info!("photo content_md5 backfill completed");
                        break;
                    }
                }
                Err(e) => tracing::warn!(error = %e, "photo content_md5 backfill failed"),
            }
            tokio::time::sleep(Duration::from_millis(MD5_INTERVAL_MS)).await;
        }
        MD5_LOOP_ACTIVE.store(false, Ordering::SeqCst);
    });
}

/// 单批回填：返回 `(done, failed, scanned, remaining)`。
async fn backfill_content_md5_batch(
    state: &KernelState,
    limit: i64,
) -> Result<(i64, i64, i64, i64), String> {
    let rows: Vec<(String, String, String)> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select p.id, p.rel_path, l.root_path
                   from photo_items p join photo_libraries l on l.id = p.library_id
                  where p.in_trash = 0
                    and (p.content_md5 is null or p.content_md5 = '')
                  limit ?1",
            )?;
            let mapped = stmt.query_map([limit], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                ))
            })?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .map_err(|e| e.to_string())?;

    let mut done = 0i64;
    let mut failed = 0i64;
    for (id, rel_path, root_path) in &rows {
        let abs = photo_item_abs(root_path, rel_path);
        let md5 = match content_md5_of(&abs).await {
            Ok(v) => v.trim().to_lowercase(),
            Err(_) => {
                failed += 1;
                continue;
            }
        };
        if md5.len() != 32 || !md5.bytes().all(|b| b.is_ascii_hexdigit()) {
            failed += 1;
            continue;
        }
        let id_c = id.clone();
        let md5_c = md5.clone();
        let ok = state
            .db
            .write(move |tx| {
                let n = tx.execute(
                    "update photo_items set content_md5 = ?1
                      where id = ?2 and (content_md5 is null or content_md5 = '')",
                    rusqlite::params![md5_c, id_c],
                )?;
                Ok(n > 0)
            })
            .await
            .unwrap_or(false);
        if ok {
            done += 1;
        } else {
            failed += 1;
        }
    }

    let remaining: i64 = state
        .db
        .read(|conn| {
            Ok(conn.query_row(
                "select count(*) from photo_items
                  where in_trash = 0 and (content_md5 is null or content_md5 = '')",
                [],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap_or(0);

    Ok((done, failed, rows.len() as i64, remaining))
}

/// 删除超过保留期的回收站条目（跨用户，每批 500 条，最多 20 轮）。返回清理条数。
pub async fn purge_expired_trash(state: &KernelState, days: i64) -> i64 {
    let cutoff = super::util::now_sec() - days * 86400;
    let mut total = 0i64;
    for _round in 0..20 {
        let rows: Vec<(String, String, i64)> = state
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare(
                    "select s.owner_id, s.item_id,
                            (select count(*) from photo_library_shares sh where sh.library_id = i.library_id) as n
                       from photo_item_user_state s
                       join photo_items i on i.id = s.item_id
                      where s.in_trash = 1 and s.removed = 0
                        and s.deleted_at is not null and s.deleted_at < ?1
                      limit 500",
                )?;
                let mapped = stmt.query_map([cutoff], |r| {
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
        if rows.is_empty() {
            break;
        }
        let physical: Vec<String> = rows
            .iter()
            .filter(|(_, _, n)| *n == 0)
            .map(|(_, item_id, _)| item_id.clone())
            .collect();
        let personal: Vec<(String, String)> = rows
            .iter()
            .filter(|(_, _, n)| *n > 0)
            .map(|(owner, item_id, _)| (owner.clone(), item_id.clone()))
            .collect();
        let batch_len = rows.len() as i64;
        let _ = state
            .db
            .write(move |tx| {
                if !physical.is_empty() {
                    let _ = super::state::record_deleted_fingerprints(tx, "", &physical);
                    super::routes_cleanup::delete_rows(tx, &physical)?;
                }
                let now = super::util::now_sec();
                for (owner, item_id) in &personal {
                    tx.execute(
                        "update photo_item_user_state
                            set in_trash = 0, deleted_at = null, delete_batch_id = null,
                                removed = 1, updated_at = ?1
                          where owner_id = ?2 and item_id = ?3",
                        rusqlite::params![now, owner, item_id],
                    )?;
                }
                Ok(())
            })
            .await;
        total += batch_len;
    }
    if total > 0 {
        tracing::info!(total, "photo purge expired trash");
    }
    total
}

/// 把最新待描述清单刷到各源根目录（10s 节流，合并触发；后台写、不阻塞调用方）。
pub fn kick_manifest_export(state: &Arc<KernelState>) {
    if MANIFEST_ARMED.swap(true, Ordering::SeqCst) {
        return;
    }
    let st = state.clone();
    tokio::spawn(async move {
        let now = epoch_ms();
        let last = MANIFEST_LAST_MS.load(Ordering::SeqCst);
        let wait = if last == 0 {
            0
        } else {
            MANIFEST_THROTTLE_MS.saturating_sub(now.saturating_sub(last))
        };
        if wait > 0 {
            tokio::time::sleep(Duration::from_millis(wait)).await;
        }
        MANIFEST_LAST_MS.store(epoch_ms(), Ordering::SeqCst);
        MANIFEST_ARMED.store(false, Ordering::SeqCst);
        let _ = super::captions::export_manifests(&st).await;
    });
}

/// 供测试/诊断：当前回填循环是否在跑。
pub fn md5_backfill_active() -> bool {
    MD5_LOOP_ACTIVE.load(Ordering::SeqCst)
}

/// 供调用方拼接状态摘要（调试用；不参与 HTTP 契约）。
pub fn background_state_json() -> serde_json::Value {
    json!({
        "md5Backfill": MD5_LOOP_ACTIVE.load(Ordering::SeqCst),
        "manifestExportArmed": MANIFEST_ARMED.load(Ordering::SeqCst),
    })
}

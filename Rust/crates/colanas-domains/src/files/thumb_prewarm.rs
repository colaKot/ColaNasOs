//! 相册 320px 缩略图后台预热（对齐 TS `files/thumb-prewarm.ts`）。
//!
//! 用户空闲（最近 20s 没有前台缩略图请求）时，单并发把 `photo_items` 未删除照片的
//! 320px 缩略图生成到磁盘缓存；先排最近照片，视频排最后。启动 20s 后开始，
//! 同时把旧平铺 `<hash>.jpg` 缓存迁移到 `legacy/<前两位>/`。

use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use colanas_http::state::KernelState;

use super::thumb::{
    media_available, migrate_legacy_flat_thumbs, thumb_last_request_at, warm_thumb_cache,
};

const PREWARM_SIZE: f64 = 320.0;
const IDLE_BEFORE_ITEM_MS: i64 = 20_000;
const IDLE_POLL_MS: u64 = 5_000;
const ITEM_GAP_MS: u64 = 20;
const PROGRESS_EVERY: usize = 1000;

fn started() -> &'static Mutex<HashSet<String>> {
    static STARTED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    STARTED.get_or_init(|| Mutex::new(HashSet::new()))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 每个内核数据目录只启动一次（等价 TS `WeakSet` 去重）。
pub fn kick(state: &Arc<KernelState>) {
    let key = state.data_dir.to_string_lossy().to_string();
    {
        let mut set = started().lock().unwrap_or_else(|e| e.into_inner());
        if !set.insert(key) {
            return;
        }
    }
    let st = state.clone();
    tokio::spawn(async move {
        if let Err(err) = run(&st).await {
            tracing::warn!(error = %err, "thumbnail prewarm failed");
        }
    });
}

async fn run(state: &Arc<KernelState>) -> Result<(), String> {
    tokio::time::sleep(Duration::from_millis(20_000)).await;
    if !media_available() {
        return Ok(());
    }
    let data_dir = state.data_dir.to_string_lossy().to_string();
    let moved = tokio::task::spawn_blocking({
        let dir = data_dir.clone();
        move || migrate_legacy_flat_thumbs(&dir)
    })
    .await
    .unwrap_or(0);
    if moved > 0 {
        tracing::info!(moved, "legacy thumbnail cache migrated");
    }
    let paths: Vec<String> = state
        .db
        .read(|conn| {
            let mut stmt = conn.prepare(
                "select rel_path as path
                   from photo_items
                  where in_trash = 0 and rel_path <> ''
                  group by rel_path
                  order by case when max(media_kind) = 'image' then 0 else 1 end,
                           max(taken_at) desc",
            )?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .map_err(|e| e.to_string())?;
    let paths: Vec<String> = paths.into_iter().filter(|p| !p.trim().is_empty()).collect();
    if paths.is_empty() {
        return Ok(());
    }
    let mut generated = 0i64;
    let mut cached = 0i64;
    let mut skipped = 0i64;
    for (i, path) in paths.iter().enumerate() {
        loop {
            if now_ms() - thumb_last_request_at() >= IDLE_BEFORE_ITEM_MS {
                break;
            }
            tokio::time::sleep(Duration::from_millis(IDLE_POLL_MS)).await;
        }
        if !media_available() {
            break;
        }
        match warm_thumb_cache(state, path, PREWARM_SIZE).await {
            "generated" => {
                generated += 1;
                tokio::time::sleep(Duration::from_millis(ITEM_GAP_MS)).await;
            }
            "cached" => cached += 1,
            _ => skipped += 1,
        }
        if (i + 1) % PROGRESS_EVERY == 0 {
            tracing::info!(
                done = i + 1,
                total = paths.len(),
                generated,
                cached,
                skipped,
                "thumbs 320 prewarm progress"
            );
        }
    }
    tracing::info!(
        total = paths.len(),
        generated,
        cached,
        skipped,
        "album 320px thumbnail prewarm finished"
    );
    Ok(())
}

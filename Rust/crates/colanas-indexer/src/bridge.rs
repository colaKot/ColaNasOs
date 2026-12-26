//! `IndexerBridge`（`kernel/sidecar/indexer-bridge.ts` 的 Rust 版）：
//! 单事务 upsert 整批 `files_meta`，再写 `index_progress`；重复/乱序批次直接丢弃。

use std::sync::{Arc, Mutex};
use std::time::Instant;

use colanas_db::Db;
use rusqlite::OptionalExtension;

use crate::types::{BridgeStats, IndexBatch, IndexerError};

const UPSERT: &str = "\
  insert into files_meta (path, size, mtime, updated_at) \
  values (?1, ?2, ?3, ?4) \
  on conflict(path) do update set \
    size = excluded.size, \
    mtime = excluded.mtime, \
    updated_at = excluded.updated_at";

const PROGRESS: &str = "\
  insert into index_progress (root, last_seq, entries, updated_at) \
  values (?1, ?2, ?3, ?4) \
  on conflict(root) do update set \
    last_seq = excluded.last_seq, \
    entries = excluded.entries, \
    updated_at = excluded.updated_at";

struct Inner {
    root: String,
    stats: BridgeStats,
    ready: bool,
}

pub struct IndexerBridge {
    db: Arc<Db>,
    inner: Mutex<Inner>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl IndexerBridge {
    pub fn new(db: Arc<Db>) -> Self {
        Self::with_now(db, Arc::new(crate::walk::now_epoch_ms))
    }

    /// 可注入时钟（`now` 返回毫秒时间戳；对应 TS 构造参数 `now = Date.now`）。
    pub fn with_now(db: Arc<Db>, now: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        IndexerBridge {
            db,
            inner: Mutex::new(Inner {
                root: String::new(),
                stats: BridgeStats::default(),
                ready: false,
            }),
            now,
        }
    }

    fn lock_inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 读取 `index_progress` 断点并设置当前 root；返回 `last_seq`。
    /// 与 TS 一致：`batches` / `maxTxMs` 在同一 bridge 实例上跨次 `loadCheckpoint` 保留。
    pub async fn load_checkpoint(&self, root: &str) -> Result<u64, IndexerError> {
        let root_for_db = root.to_string();
        let row: Option<(i64, i64)> = self
            .db
            .read(move |conn| {
                let found = conn
                    .query_row(
                        "select last_seq, entries from index_progress where root = ?1",
                        rusqlite::params![root_for_db],
                        |r| {
                            Ok((
                                r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                                r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                            ))
                        },
                    )
                    .optional()?;
                Ok(found)
            })
            .await?;
        let (last_seq, entries) = match row {
            Some((s, e)) => (s.max(0) as u64, e),
            None => (0, 0),
        };
        let mut g = self.lock_inner();
        g.root = root.to_string();
        g.stats.last_seq = last_seq;
        g.stats.rows = entries;
        g.ready = true;
        Ok(last_seq)
    }

    /// 应用一批：`seq <= lastSeq` 直接丢弃；整批 `files_meta` upsert 在单事务里完成，
    /// 随后写 `index_progress` 并更新内存统计。
    pub async fn apply(&self, batch: &IndexBatch) -> Result<(), IndexerError> {
        let (ready, last_seq) = {
            let g = self.lock_inner();
            (g.ready, g.stats.last_seq)
        };
        if !ready {
            return Err(IndexerError::scan("loadCheckpoint() 必须先调用"));
        }
        if batch.seq <= last_seq {
            return Ok(());
        }

        let started = Instant::now();
        let applied: i64 = if batch.entries.is_empty() {
            0
        } else {
            let entries = batch.entries.clone();
            let count = entries.len() as i64;
            let now = self.now.clone();
            self.db
                .write(move |tx| {
                    let mut stmt = tx.prepare(UPSERT)?;
                    for r in &entries {
                        let ts = now();
                        stmt.execute(rusqlite::params![r.path, r.size, r.mtime, ts])?;
                    }
                    Ok(count)
                })
                .await?
        };
        let ms = if batch.entries.is_empty() {
            0.0
        } else {
            started.elapsed().as_secs_f64() * 1000.0
        };

        let (root, rows) = {
            let mut g = self.lock_inner();
            g.stats.max_tx_ms = g.stats.max_tx_ms.max(ms);
            g.stats.batches += 1;
            g.stats.rows += applied;
            g.stats.last_seq = batch.seq;
            (g.root.clone(), g.stats.rows)
        };

        let seq = batch.seq as i64;
        let ts = (self.now)();
        self.db
            .write(move |tx| {
                tx.execute(PROGRESS, rusqlite::params![root, seq, rows, ts])?;
                Ok(())
            })
            .await?;
        Ok(())
    }

    pub fn get_stats(&self) -> BridgeStats {
        self.lock_inner().stats.clone()
    }

    pub fn stats(&self) -> BridgeStats {
        self.get_stats()
    }

    pub fn ready(&self) -> bool {
        self.lock_inner().ready
    }
}

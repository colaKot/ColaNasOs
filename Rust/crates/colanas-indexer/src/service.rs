//! `IndexerService`（`kernel/sidecar/indexer-service.ts` 的 Rust 版）：
//! 同一时刻串行一轮扫描；首次 `scan()` 才创建桥（统计默认为零）；单轮硬超时默认 10 分钟；
//! 通过 `index_progress` 断点 + `sinceSeq` 续传，重复扫描幂等。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use colanas_db::Db;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex as AsyncMutex;

use crate::batch::{ScanParams, collect_batches};
use crate::bridge::IndexerBridge;
use crate::types::{BridgeStats, IndexerError};
use crate::walk::{now_epoch_ms, walk_entries};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanResult {
    pub root: String,
    pub entries: i64,
    pub batches: u64,
    #[serde(serialize_with = "crate::types::ser_js_f64")]
    pub max_tx_ms: f64,
    pub ms: i64,
}

struct ServiceInner {
    bridge: Option<Arc<IndexerBridge>>,
    running: bool,
}

pub struct IndexerService {
    db: Arc<Db>,
    timeout_ms: u64,
    scan_lock: AsyncMutex<()>,
    inner: Mutex<ServiceInner>,
}

impl IndexerService {
    pub fn new(db: Arc<Db>) -> Self {
        Self::with_timeout_ms(db, 10 * 60_000)
    }

    /// 单轮扫描硬超时（毫秒），默认 600_000（10 分钟）。
    pub fn with_timeout_ms(db: Arc<Db>, timeout_ms: u64) -> Self {
        IndexerService {
            db,
            timeout_ms,
            scan_lock: AsyncMutex::new(()),
            inner: Mutex::new(ServiceInner {
                bridge: None,
                running: false,
            }),
        }
    }

    fn lock_inner(&self) -> std::sync::MutexGuard<'_, ServiceInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn ensure_started(&self) -> Arc<IndexerBridge> {
        let mut g = self.lock_inner();
        if let Some(b) = g.bridge.clone() {
            g.running = true;
            return b;
        }
        let bridge = Arc::new(IndexerBridge::new(self.db.clone()));
        g.bridge = Some(bridge.clone());
        g.running = true;
        bridge
    }

    /// 对齐 TS `stats()`：未启动 / stop 后返回全零默认值。
    pub fn stats(&self) -> BridgeStats {
        let g = self.lock_inner();
        g.bridge.as_ref().map(|b| b.get_stats()).unwrap_or_default()
    }

    /// 对齐 TS `running`（`sup.state === 'ready'`）：首次 scan 启动后为 true，stop 后 false。
    pub fn running(&self) -> bool {
        self.lock_inner().running
    }

    /// 扫描一个根目录；并发调用按到达顺序排队串行执行。
    pub async fn scan(&self, root: &str) -> Result<ScanResult, IndexerError> {
        let _guard = self.scan_lock.lock().await;
        let bridge = self.ensure_started();
        let checkpoint = bridge.load_checkpoint(root).await?;
        if root.is_empty() {
            return Err(IndexerError::param("root required"));
        }
        let started = now_epoch_ms();
        let timeout_ms = self.timeout_ms;
        if timeout_ms == 0 {
            return Err(IndexerError::new(
                "E_TIMEOUT",
                format!("indexer scan timeout after {timeout_ms}ms"),
            ));
        }
        let root_owned = root.to_string();

        let run = async {
            let root_walk = root_owned.clone();
            let entries = tokio::task::spawn_blocking(move || walk_entries(&root_walk))
                .await
                .map_err(|e| IndexerError::scan(e.to_string()))?;
            let params = ScanParams {
                root: root_owned.clone(),
                batch_size: Some(500.0),
                flush_ms: Some(200.0),
                since_seq: Some(checkpoint as f64),
            };
            let (batches, _summary) = collect_batches(entries, &params);
            for b in &batches {
                if let Err(e) = bridge.apply(b).await {
                    // 与 TS IndexerBridge 的 event listener 一致：应用失败记日志，不中断本轮
                    tracing::error!("indexer batch failed: {}", e.message);
                }
            }
            Ok::<(), IndexerError>(())
        };

        match tokio::time::timeout(Duration::from_millis(timeout_ms), run).await {
            Ok(r) => r?,
            Err(_) => {
                return Err(IndexerError::new(
                    "E_TIMEOUT",
                    format!("indexer scan timeout after {timeout_ms}ms"),
                ));
            }
        }

        let s = bridge.get_stats();
        Ok(ScanResult {
            root: root.to_string(),
            entries: s.rows,
            batches: s.batches,
            max_tx_ms: round2(s.max_tx_ms),
            ms: (now_epoch_ms() - started).max(0),
        })
    }

    /// 停止索引器：丢弃桥与统计（下次 scan 会重新启动）；与 TS stop() 语义一致。
    pub async fn stop(&self) {
        let mut g = self.lock_inner();
        g.bridge = None;
        g.running = false;
    }
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

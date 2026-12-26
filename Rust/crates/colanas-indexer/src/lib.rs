//! colanas-indexer：P3-T2 索引/扫描流水线（替代 indexer sidecar + IndexerBridge）。
//!
//! 语义对照 `sidecars/indexer/main.js`、`kernel/sidecar/indexer-bridge.ts` 与
//! `kernel/sidecar/indexer-service.ts`：
//! - [`walk_entries`] 并行递归遍历（rayon），按目录名排序后深度优先展开，输出相对 `/` 路径；
//! - [`collect_batches`] 对齐 sidecar 的 batch/flush 规则：`batchSize` 或 `flushMs` 触发
//!   `done:false` 批次，结束时先吐残余批次，再补一个 `entries:[], done:true` 的结束批次；
//!   `sinceSeq` 之前的批次照常计数与推进序号，但不下发；
//! - [`IndexerBridge`] 单事务 upsert `files_meta` + 写 `index_progress`（`last_seq/entries/updated_at`），
//!   重复/乱序批次幂等丢弃，统计 `{batches, rows, lastSeq, maxTxMs}`；
//! - [`IndexerService`] 同一时刻串行一轮扫描、首次扫描才启动、单轮默认 10 分钟超时、
//!   扫描断点通过 `sinceSeq` 续传。

mod batch;
mod bridge;
mod service;
mod types;
mod walk;

pub use batch::{ScanParams, ScanSummary, collect_batches, collect_batches_with_clock};
pub use bridge::IndexerBridge;
pub use service::{IndexerService, ScanResult};
pub use types::{BridgeStats, IndexBatch, IndexEntry, IndexerError};
pub use walk::walk_entries;

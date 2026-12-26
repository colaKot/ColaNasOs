//! 批切分：对齐 `sidecars/indexer/main.js` 的 `batchSize` / `flushMs` / `sinceSeq` 规则。

use serde::{Deserialize, Serialize};

use crate::types::{IndexBatch, IndexEntry};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ScanParams {
    pub root: String,
    pub batch_size: Option<f64>,
    pub flush_ms: Option<f64>,
    pub since_seq: Option<f64>,
}

impl ScanParams {
    pub fn new(root: impl Into<String>) -> Self {
        ScanParams {
            root: root.into(),
            ..Default::default()
        }
    }

    /// `Math.max(1, Math.min(Number(params.batchSize) || 500, 2000))`
    pub fn effective_batch_size(&self) -> f64 {
        let n = match self.batch_size {
            Some(v) if v.is_finite() && v != 0.0 => v,
            _ => 500.0,
        };
        n.clamp(1.0, 2000.0)
    }

    /// `Math.max(100, Number(params.flushMs) || 2000)`
    pub fn effective_flush_ms(&self) -> f64 {
        let n = match self.flush_ms {
            Some(v) if v.is_finite() && v != 0.0 => v,
            _ => 2000.0,
        };
        n.max(100.0)
    }

    /// `Math.max(0, Number(params.sinceSeq) || 0)`，按「seq > sinceSeq 才发送」折算成需压制的最大序号。
    pub fn effective_since_seq(&self) -> u64 {
        let n = match self.since_seq {
            Some(v) if v.is_finite() && v != 0.0 => v,
            _ => 0.0,
        };
        n.max(0.0).floor() as u64
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanSummary {
    pub total: u64,
    pub batches: u64,
}

fn flush_batch<F: FnMut() -> i64 + ?Sized>(
    seq: &mut u64,
    batch: &mut Vec<IndexEntry>,
    done: bool,
    since_seq: u64,
    out: &mut Vec<IndexBatch>,
    last_flush: &mut i64,
    now: &mut F,
) {
    *seq += 1;
    if *seq > since_seq {
        out.push(IndexBatch {
            seq: *seq,
            entries: std::mem::take(batch),
            done,
        });
    } else {
        // sinceSeq 之前的批次不下发（但序号与总数照常推进）
        batch.clear();
    }
    *last_flush = now();
}

/// 把已遍历条目按 TS sidecar 的 flush 规则切批；返回只包含 `seq > sinceSeq` 的批次。
/// `now` 以毫秒为单位（可注入假时钟测试 `flushMs`）。
pub fn collect_batches_with_clock(
    entries: Vec<IndexEntry>,
    params: &ScanParams,
    mut now: impl FnMut() -> i64,
) -> (Vec<IndexBatch>, ScanSummary) {
    let batch_size = params.effective_batch_size();
    let flush_ms = params.effective_flush_ms();
    let since_seq = params.effective_since_seq();

    let mut out: Vec<IndexBatch> = Vec::new();
    let mut batch: Vec<IndexEntry> = Vec::new();
    let mut seq: u64 = 0;
    let mut total: u64 = 0;
    let mut last_flush = now();

    for entry in entries {
        batch.push(entry);
        total += 1;
        if batch.len() as f64 >= batch_size || (now() - last_flush) as f64 >= flush_ms {
            flush_batch(
                &mut seq,
                &mut batch,
                false,
                since_seq,
                &mut out,
                &mut last_flush,
                &mut now,
            );
        }
    }
    if !batch.is_empty() {
        flush_batch(
            &mut seq,
            &mut batch,
            false,
            since_seq,
            &mut out,
            &mut last_flush,
            &mut now,
        );
    }
    flush_batch(
        &mut seq,
        &mut batch,
        true,
        since_seq,
        &mut out,
        &mut last_flush,
        &mut now,
    );
    (
        out,
        ScanSummary {
            total,
            batches: seq,
        },
    )
}

/// 生产入口：使用系统时钟（Date.now 毫秒）。
pub fn collect_batches(
    entries: Vec<IndexEntry>,
    params: &ScanParams,
) -> (Vec<IndexBatch>, ScanSummary) {
    collect_batches_with_clock(entries, params, crate::walk::now_epoch_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(n: usize) -> Vec<IndexEntry> {
        (0..n)
            .map(|i| IndexEntry {
                path: format!("f{i:05}.txt"),
                size: i as i64,
                mtime: 1_700_000_000_000,
            })
            .collect()
    }

    #[test]
    fn batches_1200_and_final_empty_done() {
        let params = ScanParams {
            root: "/r".into(),
            batch_size: Some(500.0),
            flush_ms: Some(5000.0),
            since_seq: None,
        };
        let (batches, sum) = collect_batches(entries(1200), &params);
        assert_eq!(sum.total, 1200);
        assert_eq!(sum.batches, 4);
        let lens: Vec<usize> = batches.iter().map(|b| b.entries.len()).collect();
        assert_eq!(lens, vec![500, 500, 200, 0]);
        assert_eq!(
            batches.iter().map(|b| b.done).collect::<Vec<_>>(),
            vec![false, false, false, true]
        );
        assert_eq!(
            batches.iter().map(|b| b.seq).collect::<Vec<_>>(),
            vec![1, 2, 3, 4]
        );
        assert_eq!(batches[0].entries[0].path, "f00000.txt");
        assert_eq!(batches[2].entries[199].path, "f01199.txt");
    }

    #[test]
    fn since_seq_suppresses_but_keeps_counters() {
        let params = ScanParams {
            root: "/r".into(),
            batch_size: Some(500.0),
            flush_ms: Some(5000.0),
            since_seq: Some(2.0),
        };
        let (batches, sum) = collect_batches(entries(1200), &params);
        assert_eq!(sum.total, 1200);
        assert_eq!(sum.batches, 4);
        assert_eq!(batches.len(), 2);
        assert_eq!(batches[0].seq, 3);
        assert_eq!(batches[0].entries.len(), 200);
        assert_eq!(batches[0].entries[0].path, "f01000.txt");
        assert!(!batches[0].done);
        assert_eq!(batches[1].seq, 4);
        assert_eq!(batches[1].entries.len(), 0);
        assert!(batches[1].done);
    }

    #[test]
    fn small_and_empty_trees_always_end_with_empty_done_batch() {
        let params = ScanParams {
            root: "/r".into(),
            batch_size: Some(500.0),
            flush_ms: Some(5000.0),
            since_seq: None,
        };
        let (batches, sum) = collect_batches(entries(35), &params);
        assert_eq!(sum.total, 35);
        assert_eq!(sum.batches, 2);
        assert_eq!(batches[0].entries.len(), 35);
        assert!(!batches[0].done);
        assert_eq!(batches[1].entries.len(), 0);
        assert!(batches[1].done);

        let (batches, sum) = collect_batches(Vec::new(), &params);
        assert_eq!(sum.total, 0);
        assert_eq!(sum.batches, 1);
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].seq, 1);
        assert!(batches[0].entries.is_empty());
        assert!(batches[0].done);

        let params_since = ScanParams {
            since_seq: Some(1.0),
            ..params
        };
        let (batches, sum) = collect_batches(Vec::new(), &params_since);
        assert!(batches.is_empty());
        assert_eq!(sum.batches, 1);
    }

    #[test]
    fn flush_ms_uses_injected_clock() {
        let params = ScanParams {
            root: "/r".into(),
            batch_size: Some(500.0),
            flush_ms: Some(100.0),
            since_seq: None,
        };
        let mut tick: i64 = 0;
        let mut clock = move || {
            let v = tick;
            tick += 60;
            v
        };
        let (batches, sum) = collect_batches_with_clock(entries(3), &params, &mut clock);
        assert_eq!(sum.total, 3);
        assert_eq!(sum.batches, 3);
        let lens: Vec<usize> = batches.iter().map(|b| b.entries.len()).collect();
        assert_eq!(lens, vec![2, 1, 0]);
        assert_eq!(
            batches.iter().map(|b| b.done).collect::<Vec<_>>(),
            vec![false, false, true]
        );
    }

    #[test]
    fn param_clamps_match_js_number_or_default() {
        let p = ScanParams::default();
        assert_eq!(p.effective_batch_size(), 500.0);
        assert_eq!(p.effective_flush_ms(), 2000.0);
        assert_eq!(p.effective_since_seq(), 0);
        let p = ScanParams {
            root: String::new(),
            batch_size: Some(0.0),
            flush_ms: Some(0.0),
            since_seq: Some(-3.0),
        };
        assert_eq!(p.effective_batch_size(), 500.0);
        assert_eq!(p.effective_flush_ms(), 2000.0);
        assert_eq!(p.effective_since_seq(), 0);
        let p = ScanParams {
            root: String::new(),
            batch_size: Some(9999.0),
            flush_ms: Some(50.0),
            since_seq: Some(1.5),
        };
        assert_eq!(p.effective_batch_size(), 2000.0);
        assert_eq!(p.effective_flush_ms(), 100.0);
        assert_eq!(p.effective_since_seq(), 1);
        let p = ScanParams {
            batch_size: Some(-2.0),
            ..Default::default()
        };
        assert_eq!(p.effective_batch_size(), 1.0);
    }
}

//! 缓存命中统计（对齐 `kernel/cache-stats.ts`，纯测量）。
//!
//! 名字约定 `<域>.<对象>`（`files.thumb` / `book.cover` / `music.cover` 等）；
//! `snapshot()` 返回 `{name, hits, misses, hitRate}`（hitRate 保留 3 位小数、按总量降序）；
//! 进程重启清零、`reset()` 清空。

use std::collections::HashMap;
use std::sync::Mutex;

use serde::Serialize;

#[derive(Default, Clone, Copy)]
struct Entry {
    hits: u64,
    misses: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CacheStat {
    pub name: String,
    pub hits: u64,
    pub misses: u64,
    #[serde(rename = "hitRate")]
    pub hit_rate: f64,
}

pub struct CacheStats {
    inner: Mutex<HashMap<String, Entry>>,
}

impl Default for CacheStats {
    fn default() -> Self {
        Self::new()
    }
}

impl CacheStats {
    pub fn new() -> Self {
        CacheStats {
            inner: Mutex::new(HashMap::new()),
        }
    }

    pub fn record(&self, name: &str, hit: bool) {
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.entry(name.to_string()).or_default();
        if hit {
            entry.hits += 1;
        } else {
            entry.misses += 1;
        }
    }

    /// 按总量降序；hitRate = Math.round(rate*1000)/1000（无访问时为 0）
    pub fn snapshot(&self) -> Vec<CacheStat> {
        let map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<(String, Entry)> = map.iter().map(|(k, v)| (k.clone(), *v)).collect();
        out.sort_by(|a, b| {
            let ta = a.1.hits + a.1.misses;
            let tb = b.1.hits + b.1.misses;
            tb.cmp(&ta).then_with(|| a.0.cmp(&b.0))
        });
        out.into_iter()
            .map(|(name, e)| {
                let total = e.hits + e.misses;
                let rate = if total == 0 {
                    0.0
                } else {
                    e.hits as f64 / total as f64
                };
                CacheStat {
                    name,
                    hits: e.hits,
                    misses: e.misses,
                    hit_rate: (rate * 1000.0).round() / 1000.0,
                }
            })
            .collect()
    }

    pub fn reset(&self) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_sorted_and_rounded() {
        let c = CacheStats::new();
        c.record("files.thumb", true);
        c.record("files.thumb", true);
        c.record("files.thumb", false);
        c.record("music.cover", false);
        let snap = c.snapshot();
        assert_eq!(snap[0].name, "files.thumb");
        assert_eq!(snap[0].hit_rate, 0.667);
        assert_eq!(snap[1].hit_rate, 0.0);
        assert_eq!(
            serde_json::to_string(&snap[0]).unwrap(),
            r#"{"name":"files.thumb","hits":2,"misses":1,"hitRate":0.667}"#
        );
        c.reset();
        assert!(c.snapshot().is_empty());
    }
}

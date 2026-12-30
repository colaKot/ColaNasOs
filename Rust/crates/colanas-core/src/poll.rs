//! 远程目录轮询（`kernel/poll.ts` 的 Rust 移植）。
//!
//! SMB / WebDAV / rclone 这类没有可靠 inotify 的后端，靠周期快照 + `size/mtime` 差异产出
//! 与 `fs.watch` 同构的 `FsBatch`：首轮只建基线、串行不重叠、连续失败 2 倍退避（上限 30 分钟）、
//! 规模上限（`maxEntries` / `maxDepth`，超限取前 N 个并告警）。

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::watch::{
    FsBatch, FsEvent, IGNORED_DIR_NAMES, IGNORED_FILE_NAMES, WatchHandler, resolve_root,
};

pub const DEFAULT_POLL_INTERVAL_MS: u64 = 5 * 60 * 1000;
pub const DEFAULT_POLL_MAX_ENTRIES: usize = 8000;
pub const DEFAULT_POLL_MAX_DEPTH: usize = 16;
/// 单轮差异超过它就退化为一条「目录级重扫」
pub const POLL_STORM_EVENTS: usize = 2000;

/// 快照条目
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotEntry {
    pub size: u64,
    pub mtime: i64,
}

/// 有序快照（保留 DFS 发现顺序，用于确定性 diff）
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub order: Vec<String>,
    pub map: HashMap<String, SnapshotEntry>,
}

impl Snapshot {
    pub fn len(&self) -> usize {
        self.order.len()
    }
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }
    pub fn get(&self, rel: &str) -> Option<&SnapshotEntry> {
        self.map.get(rel)
    }
}

/// 快照差异（纯函数）：新增 / 变更 / 消失；`path` 为相对 POSIX 路径，`is_dir` 恒 false。
pub fn diff_snapshot(prev: &Snapshot, next: &Snapshot) -> Vec<FsEvent> {
    let mut out = Vec::new();
    for rel in &next.order {
        let cur = &next.map[rel];
        match prev.map.get(rel) {
            None => out.push(FsEvent {
                kind: "created".to_string(),
                path: rel.clone(),
                is_dir: false,
            }),
            Some(old) if old.size != cur.size || old.mtime != cur.mtime => out.push(FsEvent {
                kind: "modified".to_string(),
                path: rel.clone(),
                is_dir: false,
            }),
            Some(_) => {}
        }
    }
    for rel in &prev.order {
        if !next.map.contains_key(rel) {
            out.push(FsEvent {
                kind: "deleted".to_string(),
                path: rel.clone(),
                is_dir: false,
            });
        }
    }
    out
}

/// `/ready.poll`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PollStats {
    pub roots: usize,
    pub subscribers: usize,
    pub polls: usize,
    pub events: usize,
    pub batches: usize,
    pub failures: usize,
}

/// 订阅参数（对应 TS `PollOptions`）
#[derive(Debug, Clone)]
pub struct PollOptions {
    pub interval_ms: u64,
    pub max_entries: usize,
    pub max_depth: usize,
}

impl Default for PollOptions {
    fn default() -> Self {
        PollOptions {
            interval_ms: DEFAULT_POLL_INTERVAL_MS,
            max_entries: DEFAULT_POLL_MAX_ENTRIES,
            max_depth: DEFAULT_POLL_MAX_DEPTH,
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 一轮目录遍历：`readdir` 顺序、LIFO 栈、跳过符号链接、忽略目录/文件、`maxEntries` / `maxDepth` 上限。
pub fn snapshot(root: &str, max_entries: usize, max_depth: usize) -> Result<Snapshot, String> {
    let mut out = Snapshot::default();
    // (abs, rel, depth)
    let mut stack: Vec<(String, String, usize)> = vec![(root.to_string(), String::new(), 0)];
    while !stack.is_empty() && out.len() < max_entries {
        let (cur_abs, cur_rel, depth) = stack.pop().unwrap();
        let entries = std::fs::read_dir(&cur_abs).map_err(|e| format!("readdir {cur_abs}: {e}"))?;
        for ent in entries {
            if out.len() >= max_entries {
                break;
            }
            let Ok(ent) = ent else { continue };
            let Ok(ft) = ent.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let name = ent.file_name().to_string_lossy().to_string();
            let rel = if cur_rel.is_empty() {
                name.clone()
            } else {
                format!("{cur_rel}/{name}")
            };
            if ft.is_dir() {
                if IGNORED_DIR_NAMES.contains(&name.to_lowercase().as_str()) {
                    continue;
                }
                if depth < max_depth {
                    stack.push((ent.path().to_string_lossy().to_string(), rel, depth + 1));
                }
                continue;
            }
            if !ft.is_file() || IGNORED_FILE_NAMES.contains(&name.to_lowercase().as_str()) {
                continue;
            }
            let Ok(meta) = std::fs::metadata(ent.path()) else {
                continue;
            };
            let size = meta.len();
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            if out
                .map
                .insert(rel.clone(), SnapshotEntry { size, mtime })
                .is_none()
            {
                out.order.push(rel);
            }
        }
    }
    // 上限告警由 run_poll_task 按状态变化节流输出（快照本身是纯函数，不刷日志）
    Ok(out)
}

/// 各根共享的轮询条目
struct PollEntry {
    root: String,
    options: PollOptions,
    handlers: Mutex<Vec<(u64, WatchHandler)>>,
    next_id: AtomicU64,
    stats: Mutex<PollCounters>,
    abort: Mutex<Option<tokio::task::AbortHandle>>,
}

#[derive(Default)]
struct PollCounters {
    polls: usize,
    events: usize,
    batches: usize,
    failures: usize,
}

impl PollEntry {
    fn shutdown(&self) {
        if let Some(a) = self.abort.lock().unwrap_or_else(|e| e.into_inner()).take() {
            a.abort();
        }
        self.handlers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

fn handlers_snapshot(entry: &PollEntry) -> Vec<WatchHandler> {
    entry
        .handlers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(_, h)| h.clone())
        .collect()
}

async fn run_poll_task(entry: Arc<PollEntry>) {
    let interval_ms = entry.options.interval_ms;
    let max_entries = entry.options.max_entries;
    let max_depth = entry.options.max_depth;
    let mut prev: Option<Snapshot> = None;
    let mut failures: u32 = 0;
    let mut delay_ms: u64 = 0;
    let mut limit_warned = false;
    loop {
        if delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        }
        if handlers_snapshot(&entry).is_empty() {
            break;
        }
        let root = entry.root.clone();
        let res = tokio::task::spawn_blocking(move || snapshot(&root, max_entries, max_depth))
            .await
            .unwrap_or_else(|e| Err(format!("snapshot task: {e}")));
        match res {
            Ok(next) => {
                failures = 0;
                let snapshot_len = next.len();
                let hit_limit = snapshot_len >= max_entries;
                if hit_limit && !limit_warned {
                    tracing::warn!(root = %entry.root, max_entries, "poll: entry limit reached");
                }
                limit_warned = hit_limit;
                {
                    let mut st = entry.stats.lock().unwrap_or_else(|e| e.into_inner());
                    st.polls += 1;
                }
                let old = prev.replace(next);
                let Some(old) = old else {
                    tracing::info!(root = %entry.root, entries = snapshot_len, "poll: baseline built");
                    delay_ms = interval_ms;
                    continue;
                };
                let diff = diff_snapshot(&old, prev.as_ref().unwrap());
                if !diff.is_empty() {
                    let batch = if diff.len() > POLL_STORM_EVENTS {
                        FsBatch {
                            root: entry.root.clone(),
                            at: now_ms(),
                            storm: true,
                            events: vec![FsEvent {
                                kind: "rescan".to_string(),
                                path: entry.root.clone(),
                                is_dir: true,
                            }],
                        }
                    } else {
                        let events = diff
                            .into_iter()
                            .map(|e| FsEvent {
                                kind: e.kind,
                                path: Path::new(&entry.root)
                                    .join(&e.path)
                                    .to_string_lossy()
                                    .to_string(),
                                is_dir: false,
                            })
                            .collect::<Vec<_>>();
                        FsBatch {
                            root: entry.root.clone(),
                            at: now_ms(),
                            storm: false,
                            events,
                        }
                    };
                    {
                        let mut st = entry.stats.lock().unwrap_or_else(|e| e.into_inner());
                        st.events += batch.events.len();
                        st.batches += 1;
                    }
                    for h in handlers_snapshot(&entry) {
                        h(batch.clone());
                    }
                }
            }
            Err(e) => {
                failures += 1;
                {
                    let mut st = entry.stats.lock().unwrap_or_else(|e| e.into_inner());
                    st.failures += 1;
                }
                // 连续失败按 2 倍退避（上限 30 分钟）；告警只在前几次和每 4 次时打，
                // 断网的 SMB 根不会每 30 分钟刷一条 warn 把日志页淹没。
                if failures <= 2 || failures % 4 == 0 {
                    tracing::warn!(root = %entry.root, error = %e, failures, "poll failed");
                } else {
                    tracing::debug!(root = %entry.root, error = %e, failures, "poll failed");
                }
            }
        }
        if handlers_snapshot(&entry).is_empty() {
            break;
        }
        let backoff = {
            let factor = 2f64.powi(failures.min(6) as i32);
            let raw = (interval_ms as f64) * factor;
            raw.min((30 * 60 * 1000) as f64)
        };
        delay_ms = if failures > 0 {
            backoff as u64
        } else {
            interval_ms
        };
    }
}

/// 远程目录轮询服务（对应 TS `PollService`）
#[derive(Clone)]
pub struct PollService {
    entries: Arc<Mutex<HashMap<String, Arc<PollEntry>>>>,
    defaults: PollOptions,
}

impl Default for PollService {
    fn default() -> Self {
        Self::new()
    }
}

impl PollService {
    pub fn new() -> Self {
        PollService {
            entries: Arc::new(Mutex::new(HashMap::new())),
            defaults: PollOptions::default(),
        }
    }

    pub fn with_defaults(defaults: PollOptions) -> Self {
        PollService {
            entries: Arc::new(Mutex::new(HashMap::new())),
            defaults,
        }
    }

    pub fn subscribe<F>(&self, root: &str, handler: F, opts: Option<PollOptions>) -> PollSub
    where
        F: Fn(FsBatch) + Send + Sync + 'static,
    {
        let opts = opts.unwrap_or_else(|| self.defaults.clone());
        let abs = resolve_root(root);
        let handler: WatchHandler = Arc::new(handler);
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get(&abs) {
            let id = entry.next_id.fetch_add(1, Ordering::SeqCst) + 1;
            entry
                .handlers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((id, handler));
            return PollSub {
                entries: self.entries.clone(),
                root: abs,
                id,
                active: true,
            };
        }
        let entry = Arc::new(PollEntry {
            root: abs.clone(),
            options: PollOptions {
                interval_ms: opts.interval_ms,
                max_entries: opts.max_entries,
                max_depth: opts.max_depth,
            },
            handlers: Mutex::new(vec![(1, handler)]),
            next_id: AtomicU64::new(1),
            stats: Mutex::new(PollCounters::default()),
            abort: Mutex::new(None),
        });
        let id = 1;
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let join = handle.spawn(run_poll_task(entry.clone()));
            *entry.abort.lock().unwrap_or_else(|e| e.into_inner()) = Some(join.abort_handle());
        }
        map.insert(abs.clone(), entry);
        PollSub {
            entries: self.entries.clone(),
            root: abs,
            id,
            active: true,
        }
    }

    pub fn stats(&self) -> PollStats {
        let map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = PollStats {
            roots: map.len(),
            ..Default::default()
        };
        for entry in map.values() {
            out.subscribers += entry
                .handlers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .len();
            let st = entry.stats.lock().unwrap_or_else(|e| e.into_inner());
            out.polls += st.polls;
            out.events += st.events;
            out.batches += st.batches;
            out.failures += st.failures;
        }
        out
    }

    pub fn stop_all(&self) {
        let entries: Vec<Arc<PollEntry>> = {
            let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            map.drain().map(|(_, e)| e).collect()
        };
        for e in entries {
            e.shutdown();
        }
    }
}

/// 轮询订阅守卫：drop 即退订
pub struct PollSub {
    entries: Arc<Mutex<HashMap<String, Arc<PollEntry>>>>,
    root: String,
    id: u64,
    active: bool,
}

impl PollSub {
    fn release(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let remove = if let Some(entry) = map.get(&self.root) {
            let mut hs = entry.handlers.lock().unwrap_or_else(|e| e.into_inner());
            hs.retain(|(id, _)| *id != self.id);
            hs.is_empty()
        } else {
            false
        };
        if remove && let Some(entry) = map.remove(&self.root) {
            entry.shutdown();
        }
    }
}

impl Drop for PollSub {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    fn snap(pairs: &[(&str, u64, i64)]) -> Snapshot {
        let mut s = Snapshot::default();
        for (rel, size, mtime) in pairs {
            s.order.push(rel.to_string());
            s.map.insert(
                rel.to_string(),
                SnapshotEntry {
                    size: *size,
                    mtime: *mtime,
                },
            );
        }
        s
    }

    #[test]
    fn diff_snapshot_basic() {
        let prev = snap(&[("a.jpg", 1, 10), ("b.jpg", 2, 20), ("c.jpg", 3, 30)]);
        let next = snap(&[("a.jpg", 1, 10), ("b.jpg", 2, 21), ("d.jpg", 4, 40)]);
        let d = diff_snapshot(&prev, &next);
        let kinds: Vec<(&str, &str)> = d
            .iter()
            .map(|e| (e.kind.as_str(), e.path.as_str()))
            .collect();
        assert_eq!(
            kinds,
            vec![
                ("modified", "b.jpg"),
                ("created", "d.jpg"),
                ("deleted", "c.jpg")
            ]
        );
        assert!(d.iter().all(|e| !e.is_dir));
    }

    #[test]
    fn snapshot_skips_ignored_and_respects_limits() {
        let dir = std::env::temp_dir().join(format!(
            "colanas-poll-test-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.jpg"), b"1").unwrap();
        std::fs::write(dir.join("Thumbs.db"), b"1").unwrap();
        std::fs::write(dir.join(".git").join("x.jpg"), b"1").unwrap();
        std::fs::write(dir.join("sub").join("b.jpg"), b"22").unwrap();
        let s = snapshot(&dir.to_string_lossy(), 100, 8).unwrap();
        assert_eq!(s.order.len(), 2);
        let mut names = s.order.clone();
        names.sort();
        assert_eq!(names, vec!["a.jpg", "sub/b.jpg"]);
        assert_eq!(s.get("sub/b.jpg").unwrap().size, 2);
        let s1 = snapshot(&dir.to_string_lossy(), 1, 8).unwrap();
        assert_eq!(s1.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn poll_baseline_then_change() {
        let dir = std::env::temp_dir().join(format!(
            "colanas-poll-svc-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("seed.jpg"), b"x").unwrap();
        let svc = PollService::new();
        let (tx, mut rx) = mpsc::unbounded_channel::<FsBatch>();
        let sub = svc.subscribe(
            &dir.to_string_lossy(),
            move |b| {
                let _ = tx.send(b);
            },
            Some(PollOptions {
                interval_ms: 60,
                ..Default::default()
            }),
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
        let st = svc.stats();
        assert_eq!(st.roots, 1);
        assert!(st.polls >= 1);
        assert_eq!(st.batches, 0, "baseline must not emit events");
        std::fs::write(dir.join("new.jpg"), b"abc").unwrap();
        let batch = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("poll event timeout")
            .expect("channel closed");
        assert!(!batch.storm);
        assert!(
            batch
                .events
                .iter()
                .any(|e| e.kind == "created" && e.path.ends_with("new.jpg"))
        );
        drop(sub);
        assert_eq!(svc.stats().roots, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

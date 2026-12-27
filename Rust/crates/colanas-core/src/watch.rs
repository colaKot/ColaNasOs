//! 文件监控服务（`kernel/fs-watch.ts` 的 Rust 移植）。
//!
//! - 按 `path.resolve(root)` 共享根条目：同一根目录多个订阅者共用一次 `notify` 递归监视，
//!   事件去抖（默认 500 ms）后合并成 `FsBatch` 顺序分发。
//! - 事件风暴判定：去抖窗口内事件数超过 `max(stormMinEvents, round(perSecond*debounce/1000))`
//!   或受影响目录数超过 `stormMinDirs` → 合并成一条 `rescan` 事件。
//! - 忽略规则（`is_ignored_path`）与类型合并规则（`merge_kind`）与 TS 逐条一致。
//!
//! 监听底层用 `notify`（Windows = ReadDirectoryChangesW，Linux = inotify），回调线程只做
//! 「路径过滤 + stat 判定存在/目录」后丢进无界 channel，去抖与分发在 tokio 任务里完成。

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

/// 忽略的文件名（小写比较）
pub const IGNORED_FILE_NAMES: &[&str] = &[".ds_store", "thumbs.db", "desktop.ini", "ehthumbs.db"];
/// 忽略的目录名（小写比较）
pub const IGNORED_DIR_NAMES: &[&str] = &[
    "@eadir",
    "#recycle",
    ".trash",
    "$recycle.bin",
    "system volume information",
    ".git",
    "node_modules",
    "sample",
    ".colanas_ai",
];
/// 兼容别名（TS 里叫 IGNORED_NAMES）
pub const IGNORED_NAMES: &[&str] = IGNORED_FILE_NAMES;

/// 单个文件系统事件（`path` 为绝对路径）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsEvent {
    pub kind: String,
    pub path: String,
    #[serde(rename = "isDir")]
    pub is_dir: bool,
}

/// 一次去抖/合并后的批次
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FsBatch {
    pub root: String,
    pub at: i64,
    pub storm: bool,
    pub events: Vec<FsEvent>,
}

/// `WatchService` 构造参数（对应 TS `WatchOptions`）
#[derive(Debug, Clone)]
pub struct WatchOptions {
    pub debounce_ms: u64,
    pub storm_per_second: f64,
    pub storm_min_events: usize,
    pub storm_min_dirs: usize,
    pub max_depth: usize,
    pub max_dirs: usize,
}

impl Default for WatchOptions {
    fn default() -> Self {
        WatchOptions {
            debounce_ms: 500,
            storm_per_second: 200.0,
            storm_min_events: 40,
            storm_min_dirs: 16,
            max_depth: 32,
            max_dirs: 512,
        }
    }
}

/// `/ready.watch`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchStats {
    pub roots: usize,
    pub subscribers: usize,
    pub events: usize,
    pub batches: usize,
    pub storms: usize,
}

/// 事件回调：同步执行（耗时工作由回调自行 spawn），在监控任务里顺序调用。
pub type WatchHandler = Arc<dyn Fn(FsBatch) + Send + Sync>;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 忽略路径判定（大小写不敏感）：任一路径段命中忽略目录、文件名命中忽略文件，
/// 或是不完整写入产物（`~$` 前缀 / `.part` `.tmp` `.crdownload` 后缀）。
pub fn is_ignored_path(abs: &str) -> bool {
    let lower = abs.to_lowercase();
    let segs: Vec<&str> = lower.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    if segs.iter().any(|s| IGNORED_DIR_NAMES.contains(s)) {
        return true;
    }
    let base = segs.last().copied().unwrap_or("");
    if IGNORED_FILE_NAMES.contains(&base) {
        return true;
    }
    if base.starts_with("~$") {
        return true;
    }
    base.ends_with(".part") || base.ends_with(".tmp") || base.ends_with(".crdownload")
}

/// 同一路径多次事件的类型合并（TS `mergeKind`）
pub fn merge_kind(prev: &str, next: &str) -> String {
    if prev == next {
        return prev.to_string();
    }
    if prev == "rescan" || next == "rescan" {
        return "rescan".to_string();
    }
    // 先删后建 / 改名覆盖：视为修改
    if prev == "deleted" && next == "created" {
        return "modified".to_string();
    }
    // 创建还没落稳就被删：等于没出现过
    if prev == "created" && next == "deleted" {
        return "deleted".to_string();
    }
    if next == "deleted" {
        return "deleted".to_string();
    }
    if prev == "created" {
        return "created".to_string();
    }
    next.to_string()
}

/// 去掉路径末段后的父目录（`path.dirname` 语义）
fn parent_dir_of(p: &str) -> String {
    match Path::new(p).parent() {
        Some(parent) => {
            let s = parent.to_string_lossy().to_string();
            if s.is_empty() { ".".to_string() } else { s }
        }
        None => ".".to_string(),
    }
}

/// 把 pending 合并成一批（TS `coalesceEvents`）：按 path 字典序排序；事件数或目录数超阈值 → rescan。
pub fn coalesce_events(
    pending: &HashMap<String, FsEvent>,
    root: &str,
    opts: &WatchOptions,
) -> FsBatch {
    let mut events: Vec<FsEvent> = pending.values().cloned().collect();
    events.sort_by(|a, b| a.path.cmp(&b.path));
    let per_second = opts.storm_per_second;
    let window = opts.debounce_ms.max(1) as f64 / 1000.0;
    let threshold = opts
        .storm_min_events
        .max((per_second * window).round() as usize);
    let dirs: HashSet<String> = events.iter().map(|e| parent_dir_of(&e.path)).collect();
    let storm = events.len() > threshold || dirs.len() > opts.storm_min_dirs;
    if storm {
        return FsBatch {
            root: root.to_string(),
            at: now_ms(),
            storm: true,
            events: vec![FsEvent {
                kind: "rescan".to_string(),
                path: root.to_string(),
                is_dir: true,
            }],
        };
    }
    FsBatch {
        root: root.to_string(),
        at: now_ms(),
        storm: false,
        events,
    }
}

/// 两个批次合并（TS `mergeBatches`）：任一方为风暴 → rescan；否则按 path 合并类型。
pub fn merge_batches(a: &FsBatch, b: &FsBatch) -> FsBatch {
    if a.storm || b.storm {
        return FsBatch {
            root: a.root.clone(),
            at: now_ms(),
            storm: true,
            events: vec![FsEvent {
                kind: "rescan".to_string(),
                path: a.root.clone(),
                is_dir: true,
            }],
        };
    }
    let mut by_path: HashMap<String, FsEvent> = HashMap::new();
    for ev in a.events.iter().chain(b.events.iter()) {
        by_path
            .entry(ev.path.clone())
            .and_modify(|prev| prev.kind = merge_kind(&prev.kind, &ev.kind))
            .or_insert_with(|| ev.clone());
    }
    let mut events: Vec<FsEvent> = by_path.into_values().collect();
    events.sort_by(|x, y| x.path.cmp(&y.path));
    FsBatch {
        root: a.root.clone(),
        at: now_ms(),
        storm: false,
        events,
    }
}

/// 根路径归一化（`path.resolve` 等价：绝对化 + 去 `.` 段，不解析符号链接）
pub fn resolve_root(root: &str) -> String {
    std::path::absolute(root)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| root.to_string())
}

struct RawEvent {
    path: String,
    kind: &'static str,
    is_dir: bool,
}

struct RootCounters {
    events: usize,
    batches: usize,
    storms: usize,
}

struct RootEntry {
    root: String,
    opts: WatchOptions,
    handlers: Mutex<Vec<(u64, WatchHandler)>>,
    next_id: AtomicU64,
    counters: Mutex<RootCounters>,
    watcher: Mutex<Option<RecommendedWatcher>>,
    abort: Mutex<Option<tokio::task::AbortHandle>>,
}

impl RootEntry {
    fn clear_handlers(&self) -> usize {
        let mut h = self.handlers.lock().unwrap_or_else(|e| e.into_inner());
        let n = h.len();
        h.clear();
        n
    }

    fn shutdown_watcher(&self) {
        if let Some(a) = self.abort.lock().unwrap_or_else(|e| e.into_inner()).take() {
            a.abort();
        }
        if let Some(w) = self
            .watcher
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            drop(w);
        }
    }
}

fn record_pending(pending: &mut HashMap<String, FsEvent>, ev: RawEvent) {
    pending
        .entry(ev.path.clone())
        .and_modify(|prev| {
            prev.kind = merge_kind(&prev.kind, ev.kind);
            prev.is_dir = ev.is_dir;
        })
        .or_insert(FsEvent {
            kind: ev.kind.to_string(),
            path: ev.path,
            is_dir: ev.is_dir,
        });
}

async fn run_root_task(entry: Arc<RootEntry>, mut rx: mpsc::UnboundedReceiver<RawEvent>) {
    let debounce = Duration::from_millis(entry.opts.debounce_ms);
    let mut pending: HashMap<String, FsEvent> = HashMap::new();
    let mut deadline: Option<tokio::time::Instant> = None;
    loop {
        if deadline.is_none() {
            match rx.recv().await {
                Some(ev) => {
                    record_pending(&mut pending, ev);
                    deadline = Some(tokio::time::Instant::now() + debounce);
                }
                None => break,
            }
        }
        let dl = deadline.unwrap_or_else(tokio::time::Instant::now);
        tokio::select! {
            biased;
            maybe = rx.recv() => {
                match maybe {
                    Some(ev) => record_pending(&mut pending, ev),
                    None => break,
                }
            }
            _ = tokio::time::sleep_until(dl), if deadline.is_some() => {
                let batch = coalesce_events(&pending, &entry.root, &entry.opts);
                pending.clear();
                deadline = None;
                {
                    let mut c = entry.counters.lock().unwrap_or_else(|e| e.into_inner());
                    c.events += batch.events.len();
                    c.batches += 1;
                    if batch.storm {
                        c.storms += 1;
                    }
                }
                let handlers: Vec<WatchHandler> = entry
                    .handlers
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                    .map(|(_, h)| h.clone())
                    .collect();
                for h in handlers {
                    h(batch.clone());
                }
            }
        }
    }
}

fn spawn_watcher(root: &str, tx: mpsc::UnboundedSender<RawEvent>) -> Option<RecommendedWatcher> {
    let watch_path = Path::new(root).to_path_buf();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let Ok(ev) = res else { return };
        let base_kind = match ev.kind {
            EventKind::Create(_) => "created",
            EventKind::Remove(_) => "deleted",
            EventKind::Modify(_) => "modified",
            EventKind::Access(_) => return,
            _ => "modified",
        };
        for p in ev.paths {
            let s = p.to_string_lossy().to_string();
            if s.is_empty() || is_ignored_path(&s) {
                continue;
            }
            let meta = std::fs::metadata(&p);
            let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
            // 改名/删除后路径不存在 → deleted
            let kind = if meta.is_err() { "deleted" } else { base_kind };
            let _ = tx.send(RawEvent {
                path: s,
                kind,
                is_dir,
            });
        }
    })
    .ok()?;
    if let Err(e) = watcher.watch(&watch_path, RecursiveMode::Recursive) {
        tracing::warn!(root = %root, error = %e, "fs-watch: watch failed");
        return None;
    }
    Some(watcher)
}

/// 文件监控服务（对应 TS `WatchService`）
#[derive(Clone)]
pub struct WatchService {
    entries: Arc<Mutex<HashMap<String, Arc<RootEntry>>>>,
    opts: WatchOptions,
}

impl Default for WatchService {
    fn default() -> Self {
        Self::new()
    }
}

impl WatchService {
    pub fn new() -> Self {
        Self::with_options(WatchOptions::default())
    }

    pub fn with_options(opts: WatchOptions) -> Self {
        WatchService {
            entries: Arc::new(Mutex::new(HashMap::new())),
            opts,
        }
    }

    /// 订阅根目录；返回的守卫 drop 即退订（最后一个订阅者退订时释放 watcher 与任务）。
    pub fn subscribe<F>(&self, root: &str, handler: F) -> WatchSub
    where
        F: Fn(FsBatch) + Send + Sync + 'static,
    {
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
            return WatchSub {
                entries: self.entries.clone(),
                root: abs,
                id,
                active: true,
            };
        }
        let entry = Arc::new(RootEntry {
            root: abs.clone(),
            opts: self.opts.clone(),
            handlers: Mutex::new(Vec::new()),
            next_id: AtomicU64::new(1),
            counters: Mutex::new(RootCounters {
                events: 0,
                batches: 0,
                storms: 0,
            }),
            watcher: Mutex::new(None),
            abort: Mutex::new(None),
        });
        let id = 1;
        entry
            .handlers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((id, handler));
        let (tx, rx) = mpsc::unbounded_channel::<RawEvent>();
        if let Some(w) = spawn_watcher(&abs, tx) {
            *entry.watcher.lock().unwrap_or_else(|e| e.into_inner()) = Some(w);
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let task_entry = entry.clone();
            let join = handle.spawn(run_root_task(task_entry, rx));
            *entry.abort.lock().unwrap_or_else(|e| e.into_inner()) = Some(join.abort_handle());
        }
        map.insert(abs.clone(), entry);
        WatchSub {
            entries: self.entries.clone(),
            root: abs,
            id,
            active: true,
        }
    }

    pub fn stats(&self) -> WatchStats {
        let map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = WatchStats {
            roots: map.len(),
            ..Default::default()
        };
        for entry in map.values() {
            out.subscribers += entry
                .handlers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .len();
            let c = entry.counters.lock().unwrap_or_else(|e| e.into_inner());
            out.events += c.events;
            out.batches += c.batches;
            out.storms += c.storms;
        }
        out
    }

    /// 内核关闭时释放所有监视与任务（统计随之清空，与 TS `stopAll` 一致）
    pub fn stop_all(&self) {
        let entries: Vec<Arc<RootEntry>> = {
            let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            map.drain().map(|(_, e)| e).collect()
        };
        for entry in entries {
            entry.clear_handlers();
            entry.shutdown_watcher();
        }
    }
}

/// 订阅守卫：drop 时退订
pub struct WatchSub {
    entries: Arc<Mutex<HashMap<String, Arc<RootEntry>>>>,
    root: String,
    id: u64,
    active: bool,
}

impl WatchSub {
    fn release(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let remove = if let Some(entry) = map.get(&self.root) {
            let mut handlers = entry.handlers.lock().unwrap_or_else(|e| e.into_inner());
            handlers.retain(|(id, _)| *id != self.id);
            handlers.is_empty()
        } else {
            false
        };
        if remove && let Some(entry) = map.remove(&self.root) {
            entry.shutdown_watcher();
        }
    }
}

impl Drop for WatchSub {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignored_path_rules() {
        assert!(is_ignored_path("/a/.git/config"));
        assert!(is_ignored_path(r"D:\media\node_modules\x.js"));
        assert!(is_ignored_path("/a/Thumbs.db"));
        assert!(is_ignored_path("/a/~$doc.docx"));
        assert!(is_ignored_path("/a/download.crdownload"));
        assert!(is_ignored_path("/a/x.part"));
        assert!(is_ignored_path("/a/x.tmp"));
        assert!(!is_ignored_path("/a/photo.jpg"));
        assert!(!is_ignored_path("/a/.colanas_ai2/x"));
    }

    #[test]
    fn merge_kind_table() {
        assert_eq!(merge_kind("created", "created"), "created");
        assert_eq!(merge_kind("created", "modified"), "created");
        assert_eq!(merge_kind("created", "deleted"), "deleted");
        assert_eq!(merge_kind("deleted", "created"), "modified");
        assert_eq!(merge_kind("modified", "deleted"), "deleted");
        assert_eq!(merge_kind("deleted", "modified"), "modified");
        assert_eq!(merge_kind("modified", "rescan"), "rescan");
        assert_eq!(merge_kind("modified", "created"), "created");
    }

    #[test]
    fn coalesce_storm_threshold() {
        let opts = WatchOptions::default(); // threshold = max(40, 100) = 100
        let mut pending = HashMap::new();
        for i in 0..100 {
            let p = format!("/root/d{i}/f.jpg");
            pending.insert(
                p.clone(),
                FsEvent {
                    kind: "created".into(),
                    path: p,
                    is_dir: false,
                },
            );
        }
        // 100 条 + 100 个目录 > 16 → storm
        let b = coalesce_events(&pending, "/root", &opts);
        assert!(b.storm);
        assert_eq!(b.events.len(), 1);
        assert_eq!(b.events[0].kind, "rescan");
        assert_eq!(b.events[0].path, "/root");
        assert!(b.events[0].is_dir);

        // 同目录 99 条：不超事件阈值、目录数 1 → 不风暴且按路径排序
        let mut pending2 = HashMap::new();
        for i in 0..99 {
            let p = format!("/root/f{i:03}.jpg");
            pending2.insert(
                p.clone(),
                FsEvent {
                    kind: "modified".into(),
                    path: p,
                    is_dir: false,
                },
            );
        }
        let b2 = coalesce_events(&pending2, "/root", &opts);
        assert!(!b2.storm);
        assert_eq!(b2.events.len(), 99);
        assert!(b2.events.windows(2).all(|w| w[0].path < w[1].path));
    }

    #[test]
    fn merge_batches_rules() {
        let a = FsBatch {
            root: "/r".into(),
            at: 1,
            storm: false,
            events: vec![FsEvent {
                kind: "created".into(),
                path: "/r/a.jpg".into(),
                is_dir: false,
            }],
        };
        let b = FsBatch {
            root: "/r".into(),
            at: 2,
            storm: false,
            events: vec![
                FsEvent {
                    kind: "deleted".into(),
                    path: "/r/a.jpg".into(),
                    is_dir: false,
                },
                FsEvent {
                    kind: "modified".into(),
                    path: "/r/b.jpg".into(),
                    is_dir: false,
                },
            ],
        };
        let m = merge_batches(&a, &b);
        assert!(!m.storm);
        assert_eq!(m.events.len(), 2);
        assert_eq!(m.events[0].kind, "deleted");
        assert_eq!(m.events[1].kind, "modified");
        let storm = FsBatch {
            storm: true,
            events: vec![FsEvent {
                kind: "rescan".into(),
                path: "/r".into(),
                is_dir: true,
            }],
            ..a.clone()
        };
        let m2 = merge_batches(&a, &storm);
        assert!(m2.storm);
        assert_eq!(m2.events[0].kind, "rescan");
    }

    #[tokio::test]
    async fn subscribe_receives_created_event() {
        let dir = std::env::temp_dir().join(format!(
            "colanas-watch-test-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let svc = WatchService::with_options(WatchOptions {
            debounce_ms: 60,
            ..Default::default()
        });
        let (tx, mut rx) = mpsc::unbounded_channel::<FsBatch>();
        let sub = svc.subscribe(&dir.to_string_lossy(), move |b| {
            let _ = tx.send(b);
        });
        let file = dir.join("hello.jpg");
        std::fs::write(&file, b"abc").unwrap();
        let batch = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("watch event timeout")
            .expect("channel closed");
        let target = file.to_string_lossy().to_string();
        assert!(
            batch
                .events
                .iter()
                .any(|e| e.path == target || e.kind == "rescan"),
            "unexpected batch: {batch:?}"
        );
        let st = svc.stats();
        assert_eq!(st.roots, 1);
        assert_eq!(st.subscribers, 1);
        assert!(st.batches >= 1);
        drop(sub);
        assert_eq!(svc.stats().roots, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

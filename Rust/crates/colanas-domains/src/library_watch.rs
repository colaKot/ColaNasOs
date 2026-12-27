//! 媒体库 + 文件监控/轮询的接线（`src/modules/library-watch.ts` 的 Rust 移植）。
//!
//! 约定（逐条对齐 TS）：
//! - 只订阅库根目录；本地库走 `state.watch`（notify），远程根（`remote_root` 非空）走 `state.poll`；
//! - 事件落到某库 → 只重扫受影响的那一层目录（`subDir`），一串目录超过 `maxSubDirs` 退化为整库一次；
//! - 扫描**全局串行**（drain 循环），冷却期内事件只攒着（`lastScanAt + watchCooldownMs`）；
//! - 周期全量校验（默认 6 小时，0 关闭）与每库独立间隔（`interval_of`，下限 60s，0 跟随全局）；
//! - 扫描完成 `events.emit('scan.done', {domain, libraryId, scope, ms, result, at})`；
//! - `policy()` 实时决定「是否自动监视 + 校验间隔」（photo 的 scan-policy 开关）；
//! - 库增删改后调用方 `refresh()` 重新对齐订阅关系。

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use colanas_core::library_watch_registry::LibraryWatchDomain;
use colanas_core::poll::{DEFAULT_POLL_INTERVAL_MS, PollOptions, PollSub};
use colanas_core::watch::{FsBatch, WatchSub, resolve_root};
use colanas_http::state::KernelState;
use serde_json::{Value, json};

pub const DEFAULT_VERIFY_INTERVAL_MS: u64 = 6 * 60 * 60 * 1000;
pub const DEFAULT_MAX_SUB_DIRS: usize = 24;
pub const DEFAULT_WATCH_COOLDOWN_MS: u64 = 5 * 60 * 1000;

/// `LibraryWatchSpec.load` 的返回 Future
pub type BoxFut<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// 运行策略（photo：`scan-policy.ts#watchPolicyOf`）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchPolicy {
    pub watch: bool,
    pub verify_interval_ms: u64,
}

/// 可监控的库行（photo / music / video 各自实现）
pub trait WatchLib: Clone + Send + Sync + 'static {
    /// 订阅键（默认 = id；影视多来源用 `id|sourceRoot`）
    fn watch_key(&self) -> String {
        self.watch_id()
    }
    /// 事件里上报的真实库 id
    fn watch_id(&self) -> String;
    fn watch_name(&self) -> String;
    fn watch_root(&self) -> String;
    /// 1 = 目录变化自动重扫；0 = 跳过
    fn scan_when_change(&self) -> i64 {
        1
    }
    /// 每库独立扫描周期（毫秒），0 = 跟随全局校验
    fn watch_interval_ms(&self) -> i64 {
        0
    }
    /// 非本地根（UNC / 挂载点）→ 改用轮询
    fn watch_remote_root(&self) -> Option<String> {
        None
    }
}

/// 读取库列表（每次 refresh 调用）
pub type LoadFn<T> = Arc<dyn Fn() -> BoxFut<Result<Vec<T>, String>> + Send + Sync>;
/// 扫描单个库（`Some(subDir)` 为库内相对 POSIX 目录，`None` 整库）
pub type ScanFn<T> = Arc<dyn Fn(T, Option<String>) -> BoxFut<Result<Value, String>> + Send + Sync>;
/// 文件名白名单
pub type AcceptFn = Arc<dyn Fn(&str) -> bool + Send + Sync>;
/// 运行时策略回调（photo：自动监视 + 校验间隔）
pub type PolicyFn = Arc<dyn Fn() -> WatchPolicy + Send + Sync>;
/// 每库独立扫描周期回调（毫秒，0 = 跟随全局）
pub type IntervalFn<T> = Arc<dyn Fn(&T) -> i64 + Send + Sync>;

/// 绑定参数（闭包版 `LibraryWatchSpec`）
pub struct LibraryWatchSpec<T: WatchLib> {
    pub domain: &'static str,
    pub load: LoadFn<T>,
    pub scan: ScanFn<T>,
    pub accept: AcceptFn,
    pub max_sub_dirs: usize,
    /// `None` = 读 `COLANAS_VERIFY_INTERVAL_MS` 否则 6 小时
    pub verify_interval_ms: Option<u64>,
    pub watch_cooldown_ms: u64,
    pub policy: Option<PolicyFn>,
    pub interval_of: Option<IntervalFn<T>>,
    /// 仅测试用：覆盖轮询间隔（生产走 `COLANAS_POLL_INTERVAL_MS`）
    pub poll_interval_override: Option<u64>,
}

impl<T: WatchLib> LibraryWatchSpec<T> {
    pub fn new(domain: &'static str, load: LoadFn<T>, scan: ScanFn<T>, accept: AcceptFn) -> Self {
        LibraryWatchSpec {
            domain,
            load,
            scan,
            accept,
            max_sub_dirs: DEFAULT_MAX_SUB_DIRS,
            verify_interval_ms: None,
            watch_cooldown_ms: DEFAULT_WATCH_COOLDOWN_MS,
            policy: None,
            interval_of: None,
            poll_interval_override: None,
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn env_number(name: &str) -> Option<f64> {
    let raw = std::env::var(name).ok()?;
    if raw.trim().is_empty() {
        return Some(0.0);
    }
    raw.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

fn watch_cooldown_from_env() -> Option<u64> {
    env_number("COLANAS_WATCH_COOLDOWN_MS")
        .filter(|n| *n >= 0.0)
        .map(|n| n as u64)
}

fn verify_interval_from_env() -> Option<u64> {
    env_number("COLANAS_VERIFY_INTERVAL_MS")
        .filter(|n| *n >= 0.0)
        .map(|n| n as u64)
}

fn watch_enabled() -> bool {
    std::env::var("COLANAS_WATCH")
        .map(|v| v != "0")
        .unwrap_or(true)
}

fn poll_interval_from_env() -> u64 {
    env_number("COLANAS_POLL_INTERVAL_MS")
        .filter(|n| *n >= 0.0)
        .map(|n| n as u64)
        .unwrap_or(DEFAULT_POLL_INTERVAL_MS)
}

/// 目录级待扫任务
#[derive(Debug, Default, Clone)]
struct PendingTask {
    dirs: Vec<String>,
    full: bool,
}

impl PendingTask {
    fn add_dir(&mut self, dir: &str) {
        if !self.dirs.iter().any(|d| d == dir) {
            self.dirs.push(dir.to_string());
        }
    }
}

#[allow(dead_code)]
enum Sub {
    Watch(WatchSub),
    Poll(PollSub),
}

struct WatchInner<T: WatchLib> {
    state: Arc<KernelState>,
    spec: LibraryWatchSpec<T>,
    max_sub_dirs: usize,
    cooldown_ms: u64,
    default_verify_interval_ms: u64,
    poll_interval_ms: u64,
    mu: Mutex<InnerState<T>>,
}

struct InnerState<T: WatchLib> {
    libs: HashMap<String, T>,
    subs: HashMap<String, Sub>,
    event_roots: HashMap<String, String>,
    pending: Vec<(String, PendingTask)>,
    last_scan_at: HashMap<String, i64>,
    draining: bool,
    cooldown_armed: bool,
    verify_gen: u64,
    per_lib_gen: u64,
    stopped: bool,
}

impl<T: WatchLib> WatchInner<T> {
    fn lock(&self) -> std::sync::MutexGuard<'_, InnerState<T>> {
        self.mu.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn current_policy(&self) -> WatchPolicy {
        match &self.spec.policy {
            Some(f) => f(),
            None => WatchPolicy {
                watch: true,
                verify_interval_ms: self.default_verify_interval_ms,
            },
        }
    }

    fn watching(&self) -> bool {
        self.current_policy().watch
    }

    fn is_stopped(&self) -> bool {
        self.lock().stopped
    }

    fn next_gen(&self, which: GenKind) -> u64 {
        let mut st = self.lock();
        match which {
            GenKind::Verify => {
                st.verify_gen += 1;
                st.verify_gen
            }
            GenKind::PerLib => {
                st.per_lib_gen += 1;
                st.per_lib_gen
            }
        }
    }
}

#[derive(Clone, Copy)]
enum GenKind {
    Verify,
    PerLib,
}

/// 路径归一化（`/` 分隔，去尾部 `/`），用于 `path.relative` 语义比较
fn norm_slash(p: &str) -> String {
    p.replace('\\', "/").trim_end_matches('/').to_string()
}

/// `path.relative(base, path)` 的「同一 / 库内相对 POSIX 路径 / 库外」三态。
/// Windows 盘符与路径比较按 ASCII 大小写不敏感（同 Node win32）。
pub fn relative_inside(base: &str, path: &str) -> Option<String> {
    let b = norm_slash(base);
    let p = norm_slash(path);
    let bl = b.to_ascii_lowercase();
    let pl = p.to_ascii_lowercase();
    if pl == bl {
        return Some(String::new());
    }
    let prefix = if bl.ends_with('/') {
        bl.clone()
    } else {
        format!("{bl}/")
    };
    if pl.starts_with(&prefix) && p.len() >= prefix.len() {
        Some(p[prefix.len()..].to_string())
    } else {
        None
    }
}

fn basename_of(p: &str) -> String {
    p.rsplit(['/', '\\']).next().unwrap_or(p).to_string()
}

fn posix_dirname(rel: &str) -> String {
    match rel.rsplit_once('/') {
        Some((dir, _)) => dir.to_string(),
        None => String::new(),
    }
}

/// 启动一次 drain（调用方已持有锁）：若已在 drain 则直接返回（运行中的循环会吃掉新任务）
fn start_drain<T: WatchLib>(inner: &Arc<WatchInner<T>>, st: &mut InnerState<T>) {
    if st.draining || st.stopped {
        return;
    }
    st.draining = true;
    let weak = Arc::downgrade(inner);
    tokio::spawn(async move {
        drain_loop(weak).await;
    });
}

async fn drain_loop<T: WatchLib>(weak: Weak<WatchInner<T>>) {
    loop {
        let Some(inner) = weak.upgrade() else { return };
        let item = {
            let mut st = inner.lock();
            if st.stopped {
                st.draining = false;
                return;
            }
            if st.pending.is_empty() {
                st.draining = false;
                return;
            }
            let (key, task) = st.pending.remove(0);
            let lib = st.libs.get(&key).cloned();
            (key, task, lib)
        };
        let (key, task, lib) = item;
        let Some(lib) = lib else { continue };
        scan_one(&inner, &lib, &task).await;
        let mut st = inner.lock();
        st.last_scan_at.insert(key, now_ms());
    }
}

async fn scan_one<T: WatchLib>(inner: &Arc<WatchInner<T>>, lib: &T, task: &PendingTask) {
    let started = std::time::Instant::now();
    let dirs = task.dirs.clone();
    let domain = inner.spec.domain;
    if task.full || dirs.len() > inner.max_sub_dirs {
        if !dirs.is_empty() && !task.full {
            tracing::info!(
                domain,
                library = %lib.watch_name(),
                dirs = dirs.len(),
                "watch: too many dirs, fallback to full library scan"
            );
        }
        match (inner.spec.scan)(lib.clone(), None).await {
            Ok(result) => {
                let ms = started.elapsed().as_millis() as i64;
                tracing::info!(domain, library = %lib.watch_name(), ms, "watch: library rescanned");
                emit_scan_done(inner, lib, "full", ms, result);
            }
            Err(e) => {
                tracing::warn!(domain, library = %lib.watch_name(), error = %e, "watch: incremental scan failed");
            }
        }
        return;
    }
    for dir in dirs {
        match (inner.spec.scan)(lib.clone(), Some(dir.clone())).await {
            Ok(result) => {
                let ms = started.elapsed().as_millis() as i64;
                tracing::info!(domain, library = %lib.watch_name(), %dir, ms, "watch: directory rescanned");
                let scope = if dir.is_empty() { "full" } else { "dir" };
                emit_scan_done(inner, lib, scope, ms, result);
            }
            Err(e) => {
                tracing::warn!(domain, library = %lib.watch_name(), error = %e, "watch: incremental scan failed");
                return;
            }
        }
    }
}

fn emit_scan_done<T: WatchLib>(
    inner: &Arc<WatchInner<T>>,
    lib: &T,
    scope: &str,
    ms: i64,
    result: Value,
) {
    inner.state.events.emit(
        "scan.done",
        Some(json!({
            "domain": inner.spec.domain,
            "libraryId": lib.watch_id(),
            "scope": scope,
            "ms": ms,
            "result": result,
            "at": now_ms(),
        })),
    );
}

impl<T: WatchLib> WatchInner<T> {
    /// 冷却结束放行一次 drain
    fn arm_cooldown_release(self: &Arc<Self>, wait_ms: u64) {
        {
            let mut st = self.lock();
            if st.cooldown_armed || st.stopped {
                return;
            }
            st.cooldown_armed = true;
        }
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(wait_ms)).await;
            let Some(inner) = weak.upgrade() else { return };
            let mut st = inner.lock();
            st.cooldown_armed = false;
            if st.stopped || st.pending.is_empty() {
                return;
            }
            start_drain(&inner, &mut st);
        });
    }

    fn schedule(self: &Arc<Self>, lib: &T, dir: Option<String>) {
        let key = lib.watch_key();
        let mut need_wait: Option<u64> = None;
        {
            let mut st = self.lock();
            if st.stopped || !self.watching() {
                return;
            }
            match st.pending.iter_mut().find(|(k, _)| *k == key) {
                Some((_, cur)) => match &dir {
                    None => cur.full = true,
                    Some(d) => cur.add_dir(d),
                },
                None => {
                    let mut t = PendingTask::default();
                    match &dir {
                        None => t.full = true,
                        Some(d) => t.add_dir(d),
                    }
                    st.pending.push((key.clone(), t));
                }
            }
            if self.cooldown_ms > 0 {
                let last = st.last_scan_at.get(&key).copied().unwrap_or(0);
                let wait = self.cooldown_ms as i64 - (now_ms() - last);
                if wait > 0 {
                    need_wait = Some(wait as u64);
                }
            }
            if need_wait.is_none() {
                start_drain(self, &mut st);
            }
        }
        if let Some(w) = need_wait {
            self.arm_cooldown_release(w);
        }
    }

    fn on_batch(self: &Arc<Self>, batch: FsBatch) {
        if self.is_stopped() || !self.watching() {
            return;
        }
        let all: Vec<T> = {
            let st = self.lock();
            st.libs
                .values()
                .filter(|l| l.scan_when_change() != 0)
                .cloned()
                .collect()
        };
        for ev in &batch.events {
            if ev.kind == "rescan" {
                for lib in &all {
                    self.schedule(lib, None);
                }
                continue;
            }
            for lib in &all {
                let base = {
                    let st = self.lock();
                    st.event_roots.get(&lib.watch_key()).cloned()
                };
                let Some(base) = base else { continue };
                let Some(rel) = relative_inside(&base, &ev.path) else {
                    continue;
                };
                if rel.is_empty() {
                    self.schedule(lib, None);
                    continue;
                }
                if ev.is_dir {
                    self.schedule(lib, Some(rel));
                    continue;
                }
                if !(self.spec.accept)(&basename_of(&ev.path)) {
                    continue;
                }
                self.schedule(lib, Some(posix_dirname(&rel)));
            }
        }
    }
}

fn make_batch_handler<T: WatchLib>(
    inner: &Arc<WatchInner<T>>,
) -> impl Fn(FsBatch) + Send + Sync + 'static {
    let weak = Arc::downgrade(inner);
    move |batch| {
        if let Some(inner) = weak.upgrade() {
            inner.on_batch(batch);
        }
    }
}

impl<T: WatchLib> WatchInner<T> {
    /// 按策略重建周期全量校验任务（幂等）
    fn apply_verify_timer(self: &Arc<Self>) {
        let want = self.current_policy().verify_interval_ms;
        let gen_id = self.next_gen(GenKind::Verify);
        let stopped = self.is_stopped();
        if stopped || want == 0 {
            return;
        }
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(want)).await;
                let Some(inner) = weak.upgrade() else { break };
                let (stopped, cur_gen) = {
                    let st = inner.lock();
                    (st.stopped, st.verify_gen)
                };
                if stopped || cur_gen != gen_id {
                    break;
                }
                inner.verify_all();
            }
        });
    }

    /// 周期性全量校验：错峰 0~60s 随机延迟后对每个库整库重扫（0 间隔 / 独立间隔的库跳过）
    fn verify_all(self: &Arc<Self>) {
        if self.is_stopped() {
            return;
        }
        let libs: Vec<T> = self.lock().libs.values().cloned().collect();
        for lib in libs {
            if lib.scan_when_change() == 0 {
                continue;
            }
            if let Some(f) = &self.spec.interval_of
                && f(&lib) > 0
            {
                continue;
            }
            let delay = (rand_unit() * 60_000.0).floor() as u64;
            let weak = Arc::downgrade(self);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(delay)).await;
                if let Some(inner) = weak.upgrade()
                    && !inner.is_stopped()
                {
                    inner.schedule(&lib, None);
                }
            });
        }
    }

    /// 按每库 `interval_of` 重建间隔扫描任务（下限 60s）
    fn apply_per_lib_timers(self: &Arc<Self>) {
        let gen_id = self.next_gen(GenKind::PerLib);
        let (stopped, libs) = {
            let st = self.lock();
            (st.stopped, st.libs.values().cloned().collect::<Vec<T>>())
        };
        if stopped {
            return;
        }
        let Some(interval_of) = self.spec.interval_of.clone() else {
            return;
        };
        for lib in libs {
            let raw = interval_of(&lib);
            if raw <= 0 {
                continue;
            }
            let interval = raw.max(60_000) as u64;
            let key = lib.watch_key();
            let weak = Arc::downgrade(self);
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(interval)).await;
                    let Some(inner) = weak.upgrade() else { break };
                    let (stopped, cur_gen, still) = {
                        let st = inner.lock();
                        (st.stopped, st.per_lib_gen, st.libs.contains_key(&key))
                    };
                    if stopped || cur_gen != gen_id || !still {
                        break;
                    }
                    if lib.scan_when_change() != 0 {
                        inner.schedule(&lib, None);
                    }
                }
            });
        }
    }
}

/// 简单随机数（错峰延迟用；不引入 rand 依赖）
fn rand_unit() -> f64 {
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0) as u64;
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let s = SEQ.fetch_add(1, Ordering::Relaxed);
    let mut x = t
        .wrapping_mul(6364136223846793005)
        .wrapping_add(s.wrapping_mul(1442695040888963407));
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51afd7ed558ccd);
    x ^= x >> 33;
    (x % 1_000_003) as f64 / 1_000_003.0
}

/// 某个域的 libWatch（`LibraryWatch` 接口：`refresh()` / `stop()`）
pub struct LibraryWatch<T: WatchLib> {
    inner: Option<Arc<WatchInner<T>>>,
}

impl<T: WatchLib> Clone for LibraryWatch<T> {
    fn clone(&self) -> Self {
        LibraryWatch {
            inner: self.inner.clone(),
        }
    }
}

impl<T: WatchLib> LibraryWatch<T> {
    /// 绑定（未启用后台模式时返回空壳：refresh 无操作、无定时器）
    pub fn bind(state: &Arc<KernelState>, spec: LibraryWatchSpec<T>) -> Self {
        if !state.background.enabled {
            tracing::info!(
                domain = spec.domain,
                "[dev] 重叠模式：文件监控与周期扫描已跳过"
            );
            return LibraryWatch { inner: None };
        }
        let cooldown_ms = watch_cooldown_from_env().unwrap_or(spec.watch_cooldown_ms);
        let default_verify_interval_ms = spec
            .verify_interval_ms
            .or_else(verify_interval_from_env)
            .unwrap_or(DEFAULT_VERIFY_INTERVAL_MS);
        let poll_interval_ms = spec
            .poll_interval_override
            .unwrap_or_else(poll_interval_from_env);
        let max_sub_dirs = spec.max_sub_dirs;
        let inner = Arc::new(WatchInner {
            state: state.clone(),
            spec,
            max_sub_dirs,
            cooldown_ms,
            default_verify_interval_ms,
            poll_interval_ms,
            mu: Mutex::new(InnerState {
                libs: HashMap::new(),
                subs: HashMap::new(),
                event_roots: HashMap::new(),
                pending: Vec::new(),
                last_scan_at: HashMap::new(),
                draining: false,
                cooldown_armed: false,
                verify_gen: 0,
                per_lib_gen: 0,
                stopped: false,
            }),
        });
        inner.apply_verify_timer();
        LibraryWatch { inner: Some(inner) }
    }

    /// 库增删改 / 策略变更后重新对齐订阅关系与周期任务
    pub async fn refresh(&self) {
        let Some(inner) = &self.inner else { return };
        refresh_inner(inner).await;
    }

    /// 后台刷新（fire-and-forget；`LibraryWatchDomain` 与路由层用）
    pub fn kick_refresh(&self) {
        let Some(inner) = self.inner.clone() else {
            return;
        };
        if let Ok(h) = tokio::runtime::Handle::try_current() {
            h.spawn(async move {
                refresh_inner(&inner).await;
            });
        }
    }

    pub fn stop(&self) {
        let Some(inner) = &self.inner else { return };
        let mut st = inner.lock();
        st.stopped = true;
        st.verify_gen += 1;
        st.per_lib_gen += 1;
        st.subs.clear();
        st.event_roots.clear();
        st.libs.clear();
        st.pending.clear();
        st.cooldown_armed = false;
    }

    /// 当前策略是否处于监视状态（诊断/测试用）
    pub fn is_watching(&self) -> bool {
        match &self.inner {
            Some(inner) => !inner.is_stopped() && inner.watching(),
            None => false,
        }
    }
}

impl<T: WatchLib> LibraryWatchDomain for LibraryWatch<T> {
    fn refresh_in_background(&self) {
        self.kick_refresh();
    }
    fn stop(&self) {
        LibraryWatch::stop(self);
    }
}

fn resolve_event_root<T: WatchLib>(lib: &T) -> Option<String> {
    if let Some(remote) = lib.watch_remote_root() {
        return Some(remote);
    }
    let root = lib.watch_root();
    if root.trim().is_empty() {
        return None;
    }
    let files_root = crate::files::fs_root::files_root();
    match crate::files::fs_root::resolve_any_path(&files_root, Some(&root)) {
        Ok(p) => Some(resolve_root(&p)),
        Err(_) => None,
    }
}

async fn refresh_inner<T: WatchLib>(inner: &Arc<WatchInner<T>>) {
    if inner.is_stopped() {
        return;
    }
    let list = match (inner.spec.load)().await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(domain = inner.spec.domain, error = %e, "watch: load libraries failed");
            return;
        }
    };
    if inner.is_stopped() {
        return;
    }
    let alive: HashSet<String> = list.iter().map(|l| l.watch_key()).collect();
    let mut st = inner.lock();
    // 注意：这里已持有 st 锁，不能再调用 inner.is_stopped()（会再次 lock 造成自死锁）
    if st.stopped {
        return;
    }
    for lib in &list {
        st.libs.insert(lib.watch_key(), lib.clone());
    }
    // 移除已消失的库：退订 + 清基准路径/待办
    let gone: Vec<String> = st
        .subs
        .keys()
        .filter(|k| !alive.contains(*k))
        .cloned()
        .collect();
    for key in gone {
        st.subs.remove(&key);
        st.event_roots.remove(&key);
    }
    let gone_libs: Vec<String> = st
        .libs
        .keys()
        .filter(|k| !alive.contains(*k))
        .cloned()
        .collect();
    for key in gone_libs {
        st.libs.remove(&key);
        st.event_roots.remove(&key);
        st.subs.remove(&key);
    }
    let alive_keys: HashSet<String> = alive.clone();
    st.pending.retain(|(k, _)| alive_keys.contains(k));
    let watching_now = inner.watching();
    if !watching_now {
        st.subs.clear();
        st.event_roots.clear();
        drop(st);
        inner.apply_verify_timer();
        inner.apply_per_lib_timers();
        return;
    }
    let bg = inner.state.background.enabled;
    let watch_ok = bg && watch_enabled();
    let poll_ms = inner.poll_interval_ms;
    let poll_ok = bg && poll_ms > 0;
    for lib in &list {
        let key = lib.watch_key();
        if st.subs.contains_key(&key) {
            continue;
        }
        let Some(base) = resolve_event_root(lib) else {
            continue;
        };
        let remote = lib.watch_remote_root().is_some();
        if remote {
            if !poll_ok {
                continue;
            }
            let h = make_batch_handler(inner);
            let opts = Some(PollOptions {
                interval_ms: poll_ms,
                ..Default::default()
            });
            let sub = inner.state.poll.subscribe(&base, h, opts);
            st.subs.insert(key.clone(), Sub::Poll(sub));
            st.event_roots.insert(key, base);
        } else {
            if !watch_ok {
                continue;
            }
            let h = make_batch_handler(inner);
            let sub: WatchSub = inner.state.watch.subscribe(&base, h);
            st.subs.insert(key.clone(), Sub::Watch(sub));
            st.event_roots.insert(key, base);
        }
    }
    // 定时器重建会再次加锁（next_gen），必须先释放 st
    drop(st);
    inner.apply_verify_timer();
    inner.apply_per_lib_timers();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_inside_rules() {
        assert_eq!(
            relative_inside(r"D:\Media\Lib", r"D:\Media\Lib"),
            Some(String::new())
        );
        assert_eq!(
            relative_inside(r"D:\Media\Lib", r"d:\media\lib\sub\a.jpg"),
            Some("sub/a.jpg".to_string())
        );
        assert_eq!(
            relative_inside(r"D:\Media\Lib", r"D:\Media\Lib2\a.jpg"),
            None
        );
        assert_eq!(relative_inside(r"D:\Media\Lib", r"E:\other\a.jpg"), None);
        assert_eq!(
            relative_inside("/data/lib", "/data/lib/x/y.png"),
            Some("x/y.png".to_string())
        );
        assert_eq!(
            relative_inside("/data/lib/", "/data/lib/x.png"),
            Some("x.png".to_string())
        );
        assert_eq!(relative_inside("/", "/x.png"), Some("x.png".to_string()));
        assert_eq!(basename_of(r"D:\a\b.jpg"), "b.jpg");
        assert_eq!(posix_dirname("a/b/c.jpg"), "a/b");
        assert_eq!(posix_dirname("c.jpg"), "");
    }

    /// 构造一个只用于测试的 KernelState 较繁琐；这里通过 `LibraryWatch::bind` 需要真实 KernelState。
    /// 直接测试相对路径与待办合并/风暴降级路径即可（端到端 watch 在 colanas-core 已覆盖）。
    #[test]
    fn pending_task_dedupe_and_order() {
        let mut p = PendingTask::default();
        p.add_dir("a");
        p.add_dir("b");
        p.add_dir("a");
        assert_eq!(p.dirs, vec!["a".to_string(), "b".to_string()]);
        // 超过 maxSubDirs 由 scan_one 退化整库（逻辑分支见代码）
        assert_eq!(DEFAULT_MAX_SUB_DIRS, 24);
        assert_eq!(DEFAULT_WATCH_COOLDOWN_MS, 5 * 60 * 1000);
        assert_eq!(DEFAULT_VERIFY_INTERVAL_MS, 6 * 60 * 60 * 1000);
    }
}

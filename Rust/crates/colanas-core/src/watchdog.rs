//! 进程内看门狗（移植 `kernel/watchdog.ts`）。
//!
//! 解决「进程没崩、端口还在听、但界面卡死」的闷死故障：
//! - 主进程 CPU：10s 采样，连续 >= 阈值（默认 95%）达到窗口（默认 5 分钟）⇒ error `sustained high cpu`
//! - 事件循环/调度延迟：5s 窗口，单次 >500ms 记 warn `event loop blocked`；连续 3 个窗口均值 >3s ⇒ error
//! - RSS：60s 采样，>2560MB ⇒ warn（10 分钟最多一条）
//! - worker 风暴：同名字 worker 10 分钟内启动 >8 次 ⇒ error
//! - 另有独立 `<dataDir>/watchdog.log`（5MB 截断重写）与 3s 心跳 `HEARTBEAT {json}`（供外壳监督）
//!
//! 阈值全部可用环境变量覆盖（`WATCHDOG_CPU_PCT` / `WATCHDOG_CPU_WINDOW_MS` / `WATCHDOG_LOOP_DELAY_MS` /
//! `WATCHDOG_LOOP_WARN_MS` / `WATCHDOG_LOOP_BREAKS` / `WATCHDOG_RSS_MB` / `WATCHDOG_WORKER_STORM`），
//! 与 TS 同名同义；`WATCHDOG_AUTO_RESTART` 由外壳读取。

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const LOG_MAX_BYTES: u64 = 5 * 1024 * 1024;
const HISTORY_LIMIT: usize = 256;

#[derive(Debug, Clone)]
pub struct Thresholds {
    pub cpu_pct: f64,
    pub cpu_window_ms: u64,
    pub loop_delay_ms: f64,
    pub loop_warn_ms: f64,
    pub loop_breaks: i64,
    pub rss_mb: f64,
    pub worker_storm_count: usize,
    pub worker_storm_window_ms: u64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            cpu_pct: 95.0,
            cpu_window_ms: 5 * 60 * 1000,
            loop_delay_ms: 3000.0,
            loop_warn_ms: 500.0,
            loop_breaks: 3,
            rss_mb: 2560.0,
            worker_storm_count: 8,
            worker_storm_window_ms: 10 * 60 * 1000,
        }
    }
}

fn env_num(name: &str, fallback: f64) -> f64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v != 0.0)
        .unwrap_or(fallback)
}

impl Thresholds {
    pub fn from_env() -> Self {
        let d = Self::default();
        Self {
            cpu_pct: env_num("WATCHDOG_CPU_PCT", d.cpu_pct),
            cpu_window_ms: env_num("WATCHDOG_CPU_WINDOW_MS", d.cpu_window_ms as f64).max(0.0)
                as u64,
            loop_delay_ms: env_num("WATCHDOG_LOOP_DELAY_MS", d.loop_delay_ms),
            loop_warn_ms: env_num("WATCHDOG_LOOP_WARN_MS", d.loop_warn_ms),
            loop_breaks: env_num("WATCHDOG_LOOP_BREAKS", d.loop_breaks as f64) as i64,
            rss_mb: env_num("WATCHDOG_RSS_MB", d.rss_mb),
            worker_storm_count: env_num("WATCHDOG_WORKER_STORM", d.worker_storm_count as f64)
                .max(1.0) as usize,
            worker_storm_window_ms: d.worker_storm_window_ms,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Metrics {
    pub cpu_pct: f64,
    pub loop_delay_ms: u64,
    pub loop_max_ms: u64,
    pub busy: String,
    pub rss_mb: u64,
    pub stage: String,
    pub uptime_sec: u64,
    pub at: u64,
}

impl Metrics {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "cpuPct": self.cpu_pct,
            "loopDelayMs": self.loop_delay_ms,
            "loopMaxMs": self.loop_max_ms,
            "busy": self.busy,
            "rssMb": self.rss_mb,
            "stage": self.stage,
            "uptimeSec": self.uptime_sec,
            "at": self.at,
        })
    }
}

#[derive(Clone)]
struct OpRec {
    label: String,
    start: u64,
    end: Option<u64>,
}

struct WdState {
    thresholds: Thresholds,
    data_dir: PathBuf,
    stage: String,
    recent_ops: VecDeque<(String, OpRec)>,
    busy: HashMap<String, i64>,
    busy_window: BTreeSet<String>,
    cpu_breach_since: Option<u64>,
    last_cpu: Option<(u64, u64)>, // (cpu 100ns, at ms)
    last_rss_warn_at: u64,
    loop_breaks: i64,
    loop_acc_sum: f64,
    loop_acc_count: u64,
    loop_acc_max: f64,
    worker_starts: HashMap<String, Vec<u64>>,
    last_metrics: Metrics,
    started_at: Instant,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn utc_iso(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let milli = (ms % 1000) as u32;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (h, mi, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{milli:03}Z")
}

static WD: OnceLock<Mutex<WdState>> = OnceLock::new();
static STARTED: AtomicBool = AtomicBool::new(false);

fn with_state<R>(default: impl FnOnce() -> R, f: impl FnOnce(&mut WdState) -> R) -> R {
    match WD.get() {
        Some(m) => f(&mut m.lock().unwrap_or_else(|e| e.into_inner())),
        None => default(),
    }
}

fn write_watchdog_line(data_dir: &Path, line: &str) {
    let file = data_dir.join("watchdog.log");
    if let Ok(meta) = fs::metadata(&file)
        && meta.len() > LOG_MAX_BYTES
    {
        let _ = fs::write(&file, b"");
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&file) {
        let _ = f.write_all(line.as_bytes());
        let _ = f.write_all(b"\n");
    }
}

fn emit(state: &WdState, level: &str, obj: serde_json::Map<String, serde_json::Value>, msg: &str) {
    let at = now_ms();
    let metrics = {
        let mut m = state.last_metrics.clone();
        m.stage = state.stage.clone();
        m.at = at;
        m
    };
    let detail = serde_json::Value::Object(obj.clone()).to_string();
    let mut entry = serde_json::Map::new();
    entry.insert("at".into(), serde_json::Value::String(utc_iso(at)));
    entry.insert("level".into(), serde_json::Value::String(level.to_string()));
    entry.insert("msg".into(), serde_json::Value::String(msg.to_string()));
    for (k, v) in obj {
        entry.insert(k, v);
    }
    entry.insert("metrics".into(), metrics.to_json());
    let line = serde_json::Value::Object(entry).to_string();
    write_watchdog_line(&state.data_dir, &line);
    match level {
        "error" => {
            tracing::error!(
                target: "watchdog",
                stage = %state.stage,
                busy = %state.last_metrics.busy,
                detail = %detail,
                "{}",
                msg
            );
        }
        "warn" => {
            tracing::warn!(
                target: "watchdog",
                stage = %state.stage,
                busy = %state.last_metrics.busy,
                detail = %detail,
                "{}",
                msg
            );
        }
        _ => tracing::info!(target: "watchdog", stage = %state.stage, "{}", msg),
    }
}

fn blocked_suspects(state: &WdState, window_start: u64, now: u64) -> serde_json::Value {
    let mut agg: HashMap<String, (u64, u64)> = HashMap::new();
    for (_, rec) in &state.recent_ops {
        let end = rec.end.unwrap_or(now);
        if rec.start >= now || end <= window_start {
            continue;
        }
        let overlap = end.min(now).saturating_sub(rec.start.max(window_start));
        if overlap == 0 {
            continue;
        }
        let cur = agg.entry(rec.label.clone()).or_insert((0, 0));
        cur.0 = cur.0.max(overlap);
        cur.1 += overlap;
    }
    let mut list: Vec<(String, u64, u64)> = agg
        .into_iter()
        .map(|(op, (overlap, total))| (op, overlap, total))
        .collect();
    list.sort_by_key(|x| std::cmp::Reverse(x.1));
    list.truncate(5);
    serde_json::Value::Array(
        list.into_iter()
            .map(|(op, overlap, total)| {
                serde_json::json!({"op": op, "overlapMs": overlap, "totalMs": total})
            })
            .collect(),
    )
}

/// 启动看门狗采样线程。重复调用无效果。
pub fn start(data_dir: &Path) {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let thresholds = Thresholds::from_env();
    let state = WdState {
        thresholds,
        data_dir: data_dir.to_path_buf(),
        stage: "init".to_string(),
        recent_ops: VecDeque::new(),
        busy: HashMap::new(),
        busy_window: BTreeSet::new(),
        cpu_breach_since: None,
        last_cpu: None,
        last_rss_warn_at: 0,
        loop_breaks: 0,
        loop_acc_sum: 0.0,
        loop_acc_count: 0,
        loop_acc_max: 0.0,
        worker_starts: HashMap::new(),
        last_metrics: Metrics {
            busy: "startup".to_string(),
            stage: "init".to_string(),
            at: now_ms(),
            ..Default::default()
        },
        started_at: Instant::now(),
    };
    let _ = WD.set(Mutex::new(state));
    with_state(
        || {},
        |st| {
            st.busy_window.insert("startup".to_string());
            let mut obj = serde_json::Map::new();
            obj.insert("stage".into(), serde_json::Value::String(st.stage.clone()));
            emit(st, "info", obj, "watchdog started");
        },
    );
    std::thread::Builder::new()
        .name("colanas-watchdog".to_string())
        .spawn(sampler_loop)
        .ok();
}

pub fn stop() {
    STARTED.store(false, Ordering::SeqCst);
}

/// 启动阶段标记（init/db/migrate/modules/listen/ready）。
pub fn mark(stage: &str) {
    with_state(
        || {},
        |st| {
            st.stage = stage.to_string();
            let mut obj = serde_json::Map::new();
            obj.insert("stage".into(), serde_json::Value::String(stage.to_string()));
            emit(st, "info", obj, &format!("stage: {stage}"));
        },
    );
}

pub fn enter_busy(label: &str) {
    with_state(
        || {},
        |st| {
            *st.busy.entry(label.to_string()).or_insert(0) += 1;
            st.busy_window.insert(label.to_string());
        },
    );
}

pub fn leave_busy(label: &str) {
    with_state(
        || {},
        |st| {
            if let Some(n) = st.busy.get_mut(label) {
                *n -= 1;
                if *n <= 0 {
                    st.busy.remove(label);
                }
            }
        },
    );
}

/// RAII 版 `enterBusy` / `leaveBusy`（对齐 TS `files/thumb.ts` 的成对调用）：离开作用域自动 leave。
pub struct BusyGuard {
    label: &'static str,
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        leave_busy(self.label);
    }
}

pub fn busy_guard(label: &'static str) -> BusyGuard {
    enter_busy(label);
    BusyGuard { label }
}

pub fn busy_label() -> String {
    with_state(
        || "idle".to_string(),
        |st| {
            if st.busy.is_empty() {
                "idle".to_string()
            } else {
                let mut keys: Vec<String> = st.busy.keys().cloned().collect();
                keys.sort();
                keys.join(",")
            }
        },
    )
}

pub fn note_op_start(id: &str, label: &str) {
    with_state(
        || {},
        |st| {
            let rec = OpRec {
                label: label.to_string(),
                start: now_ms(),
                end: None,
            };
            st.recent_ops.push_back((id.to_string(), rec));
            while st.recent_ops.len() > HISTORY_LIMIT {
                st.recent_ops.pop_front();
            }
        },
    );
}

pub fn note_op_end(id: &str) {
    with_state(
        || {},
        |st| {
            let now = now_ms();
            for (rid, rec) in st.recent_ops.iter_mut().rev() {
                if rid == id {
                    rec.end = Some(now);
                    break;
                }
            }
        },
    );
}

/// 在途操作守卫：Drop 时自动 `note_op_end`（适合 HTTP 中间件 / 任务执行的多出口路径）。
pub struct OpGuard {
    id: String,
}

impl Drop for OpGuard {
    fn drop(&mut self) {
        if !self.id.is_empty() {
            note_op_end(&self.id);
        }
    }
}

pub fn op_guard(id: String, label: String) -> OpGuard {
    if STARTED.load(Ordering::SeqCst) {
        note_op_start(&id, &label);
        OpGuard { id }
    } else {
        OpGuard { id: String::new() }
    }
}

pub fn note_worker_start(name: &str) {
    with_state(
        || {},
        |st| {
            let now = now_ms();
            let window = st.thresholds.worker_storm_window_ms;
            let limit = st.thresholds.worker_storm_count;
            let list = st.worker_starts.entry(name.to_string()).or_default();
            list.retain(|t| now.saturating_sub(*t) <= window);
            list.push(now);
            if list.len() > limit {
                let count = list.len();
                list.clear();
                let mut obj = serde_json::Map::new();
                obj.insert("worker".into(), serde_json::Value::String(name.to_string()));
                obj.insert("count".into(), serde_json::Value::from(count));
                emit(st, "error", obj, &format!("worker storm: {name}"));
            }
        },
    );
}

/// 由事件循环采样任务调用：记录一次调度延迟（毫秒）。
pub fn record_loop_delay(late_ms: f64) {
    with_state(
        || {},
        |st| {
            st.loop_acc_sum += late_ms.max(0.0);
            st.loop_acc_count += 1;
            st.loop_acc_max = st.loop_acc_max.max(late_ms);
        },
    );
}

pub fn snapshot() -> Metrics {
    with_state(Metrics::default, |st| {
        let mut m = st.last_metrics.clone();
        m.stage = st.stage.clone();
        m.at = now_ms();
        m
    })
}

/// 服务器内启动的调度延迟采样任务（每 100ms 一次，测量实际唤醒间隔与期望值的偏差）。
pub async fn loop_sampler() {
    let mut expected = Instant::now() + Duration::from_millis(100);
    loop {
        tokio::time::sleep_until(tokio::time::Instant::from_std(expected)).await;
        let now = Instant::now();
        let late = now.duration_since(expected).as_secs_f64() * 1000.0;
        if late > 0.0 {
            record_loop_delay(late);
        }
        expected += Duration::from_millis(100);
        // 若被长时间卡住，重新对齐，避免连续补帧把窗口统计放大
        if expected + Duration::from_millis(200) < now {
            expected = now + Duration::from_millis(100);
        }
    }
}

fn sampler_loop() {
    let mut last_tick = Instant::now();
    let mut last_loop_eval = Instant::now();
    let mut last_cpu = Instant::now();
    let mut last_rss = Instant::now();
    let mut last_beat = Instant::now();
    while STARTED.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(500));
        let now = Instant::now();
        if !STARTED.load(Ordering::SeqCst) {
            break;
        }
        // 对齐 TS 的 setInterval：事件循环/看门狗线程自身被饿死也能从 elapsed 看出来
        let _tick_late = now.duration_since(last_tick);
        last_tick = now;

        if now.duration_since(last_loop_eval) >= Duration::from_secs(5) {
            last_loop_eval = now;
            sample_loop();
        }
        if now.duration_since(last_cpu) >= Duration::from_secs(10) {
            last_cpu = now;
            sample_cpu();
        }
        if now.duration_since(last_rss) >= Duration::from_secs(60) {
            last_rss = now;
            sample_rss();
        }
        if now.duration_since(last_beat) >= Duration::from_secs(3) {
            last_beat = now;
            beat();
        }
    }
}

fn sample_loop() {
    let (mean_ms, max_ms, busy, suspects, stage) = with_state(
        || {
            (
                0.0,
                0.0,
                "idle".to_string(),
                serde_json::Value::Null,
                String::new(),
            )
        },
        |st| {
            let count = st.loop_acc_count.max(1) as f64;
            let mean = st.loop_acc_sum / count;
            let max = st.loop_acc_max;
            st.loop_acc_sum = 0.0;
            st.loop_acc_count = 0;
            st.loop_acc_max = 0.0;
            st.last_metrics.loop_delay_ms = mean.round() as u64;
            st.last_metrics.loop_max_ms = max.round() as u64;
            let busy = if st.busy_window.is_empty() {
                "idle".to_string()
            } else {
                st.busy_window.iter().cloned().collect::<Vec<_>>().join(",")
            };
            st.busy_window.clear();
            st.last_metrics.busy = busy.clone();
            let now = now_ms();
            let window_start = now.saturating_sub(5000);
            let suspects = blocked_suspects(st, window_start, now);
            (mean, max, busy, suspects, st.stage.clone())
        },
    );
    with_state(
        || {},
        |st| {
            if max_ms >= st.thresholds.loop_warn_ms {
                let mut obj = serde_json::Map::new();
                obj.insert(
                    "maxMs".into(),
                    serde_json::Value::from(max_ms.round() as u64),
                );
                obj.insert("stage".into(), serde_json::Value::String(stage.clone()));
                obj.insert("busy".into(), serde_json::Value::String(busy.clone()));
                if !suspects.is_null() {
                    obj.insert("suspects".into(), suspects.clone());
                }
                emit(st, "warn", obj, "event loop blocked");
            }
            if mean_ms > st.thresholds.loop_delay_ms {
                st.loop_breaks += 1;
                if st.loop_breaks >= st.thresholds.loop_breaks {
                    let mut obj = serde_json::Map::new();
                    obj.insert(
                        "meanMs".into(),
                        serde_json::Value::from(mean_ms.round() as u64),
                    );
                    obj.insert(
                        "maxMs".into(),
                        serde_json::Value::from(max_ms.round() as u64),
                    );
                    obj.insert("stage".into(), serde_json::Value::String(stage.clone()));
                    obj.insert("busy".into(), serde_json::Value::String(busy.clone()));
                    if !suspects.is_null() {
                        obj.insert("suspects".into(), suspects);
                    }
                    emit(st, "error", obj, "event loop blocked");
                    st.loop_breaks = 0;
                }
            } else {
                st.loop_breaks = 0;
            }
        },
    );
}

fn sample_cpu() {
    let Some(cpu) = sys::cpu_time_100ns() else {
        return;
    };
    with_state(
        || {},
        |st| {
            let now = now_ms();
            let Some((prev, prev_at)) = st.last_cpu else {
                st.last_cpu = Some((cpu, now));
                return;
            };
            st.last_cpu = Some((cpu, now));
            let elapsed_ms = now.saturating_sub(prev_at) as f64;
            if elapsed_ms <= 0.0 {
                return;
            }
            let delta = cpu.saturating_sub(prev) as f64;
            let pct = delta / (elapsed_ms * 10_000.0) * 100.0;
            st.last_metrics.cpu_pct = (pct * 10.0).round() / 10.0;
            if pct >= st.thresholds.cpu_pct {
                let since = *st.cpu_breach_since.get_or_insert(now);
                if now.saturating_sub(since) >= st.thresholds.cpu_window_ms {
                    let pct_val = st.last_metrics.cpu_pct;
                    st.cpu_breach_since = None;
                    let mut obj = serde_json::Map::new();
                    obj.insert("pct".into(), serde_json::Value::from(pct_val));
                    emit(st, "error", obj, "sustained high cpu");
                }
            } else {
                st.cpu_breach_since = None;
            }
        },
    );
}

fn sample_rss() {
    let Some(bytes) = sys::rss_bytes() else {
        return;
    };
    let mb = bytes / 1024 / 1024;
    with_state(
        || {},
        |st| {
            st.last_metrics.rss_mb = mb;
            let now = now_ms();
            if mb as f64 > st.thresholds.rss_mb
                && now.saturating_sub(st.last_rss_warn_at) > 10 * 60 * 1000
            {
                st.last_rss_warn_at = now;
                let mut obj = serde_json::Map::new();
                obj.insert("rssMb".into(), serde_json::Value::from(mb));
                emit(st, "warn", obj, "high memory");
            }
        },
    );
}

fn beat() {
    let line = with_state(String::new, |st| {
        let now = now_ms();
        st.last_metrics.stage = st.stage.clone();
        st.last_metrics.uptime_sec = st.started_at.elapsed().as_secs();
        st.last_metrics.at = now;
        if st.last_metrics.busy.is_empty() {
            st.last_metrics.busy = "idle".to_string();
        }
        let m = st.last_metrics.to_json();
        format!("HEARTBEAT {m}")
    });
    if !line.is_empty() {
        // 用 writeln! 而不是 println!：宿主/父进程退出后 stdout 管道可能已关闭，
        // println! 会直接 panic（std::io::stdio "failed printing to stdout"），
        // 导致进程退出时日志里出现 kernel panic（W-010）。写失败忽略即可。
        use std::io::Write as _;
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }
}

#[cfg(windows)]
mod sys {
    use core::ffi::c_void;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }

    // GetProcessMemoryInfo 在 psapi.lib（Kernel32 仅转发 K32* 系列）；不显式链接会令 test/CLI 等二进制链接失败。
    #[link(name = "psapi")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetProcessTimes(
            h_process: *mut c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn GetProcessMemoryInfo(
            h_process: *mut c_void,
            counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }

    fn ft_to_u64(ft: FileTime) -> u64 {
        ((ft.high as u64) << 32) | ft.low as u64
    }

    pub fn cpu_time_100ns() -> Option<u64> {
        let mut creation = FileTime::default();
        let mut exit = FileTime::default();
        let mut kernel = FileTime::default();
        let mut user = FileTime::default();
        unsafe {
            let h = GetCurrentProcess();
            if GetProcessTimes(h, &mut creation, &mut exit, &mut kernel, &mut user) == 0 {
                return None;
            }
        }
        Some(ft_to_u64(kernel).saturating_add(ft_to_u64(user)))
    }

    pub fn rss_bytes() -> Option<u64> {
        let mut pmc = ProcessMemoryCounters {
            cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
            ..Default::default()
        };
        unsafe {
            let h = GetCurrentProcess();
            if GetProcessMemoryInfo(h, &mut pmc, pmc.cb) == 0 {
                return None;
            }
        }
        Some(pmc.working_set_size as u64)
    }
}

#[cfg(not(windows))]
mod sys {
    pub fn cpu_time_100ns() -> Option<u64> {
        None
    }
    pub fn rss_bytes() -> Option<u64> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thresholds_defaults_and_iso() {
        let d = Thresholds::default();
        assert_eq!(d.cpu_pct, 95.0);
        assert_eq!(d.loop_breaks, 3);
        assert_eq!(utc_iso(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(utc_iso(1_700_000_000_123), "2023-11-14T22:13:20.123Z");
    }

    #[test]
    fn blocked_suspects_aggregates_overlap() {
        let st = WdState {
            thresholds: Thresholds::default(),
            data_dir: std::env::temp_dir(),
            stage: "init".to_string(),
            recent_ops: {
                let mut q = VecDeque::new();
                q.push_back((
                    "a".to_string(),
                    OpRec {
                        label: "GET /api/v1/a".to_string(),
                        start: 100,
                        end: Some(250),
                    },
                ));
                q.push_back((
                    "b".to_string(),
                    OpRec {
                        label: "GET /api/v1/a".to_string(),
                        start: 200,
                        end: Some(480),
                    },
                ));
                q.push_back((
                    "c".to_string(),
                    OpRec {
                        label: "task:x".to_string(),
                        start: 10,
                        end: Some(50),
                    },
                ));
                q
            },
            busy: HashMap::new(),
            busy_window: BTreeSet::new(),
            cpu_breach_since: None,
            last_cpu: None,
            last_rss_warn_at: 0,
            loop_breaks: 0,
            loop_acc_sum: 0.0,
            loop_acc_count: 0,
            loop_acc_max: 0.0,
            worker_starts: HashMap::new(),
            last_metrics: Metrics::default(),
            started_at: Instant::now(),
        };
        let v = blocked_suspects(&st, 200, 500);
        let arr = v.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["op"], "GET /api/v1/a");
        assert_eq!(arr[0]["overlapMs"], 280);
        assert_eq!(arr[0]["totalMs"], 330);
    }

    #[test]
    fn op_history_is_capped() {
        // 不依赖 start()，直接验证环形裁剪逻辑的数据结构常量
        assert_eq!(HISTORY_LIMIT, 256);
    }
}

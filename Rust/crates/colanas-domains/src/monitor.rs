//! `/api/v1/system/monitor` 的采样与显卡探针移植（对照 TS `src/modules/system/index.ts` + `kernel/gpu-probe.ts`）。
//!
//! 设计对齐 TS：
//! - CPU 使用率与磁盘列表由后台采样线程每 3 s 采一次（200 ms 两次采样），请求路径只读内存快照；
//! - 进程刚起来还没采到时，首个请求就地算一份；
//! - Windows 显卡信息由常驻 PowerShell 探针（`sidecars/gpu/gpu-probe.ps1`，每 3 s 一行 JSON）产出，
//!   60 s 无请求自动退出、15 s 采样陈旧视为无采样、意外退出 30 s 冷却后才重启；请求路径不产生子进程。

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::response::Response;
use colanas_http::response::json_ok;
use colanas_http::state::KernelState;
use serde_json::{Value, json};

const MONITOR_SAMPLE_MS: u64 = 3_000;
/// 与 Electron 版内核 `process.version` 对齐（ts 侧 `/system/monitor` 的 `node` 字段）
const NODE_COMPAT_VERSION: &str = "v24.22.0";

#[derive(Clone)]
struct Usage {
    total: f64,
    per_core: Vec<f64>,
}

#[derive(Clone)]
struct DiskInfo {
    mount: String,
    total: u64,
    free: u64,
    used: u64,
}

#[derive(Clone)]
struct Snap {
    usage: Usage,
    disks: Vec<DiskInfo>,
    mem_total: u64,
    mem_free: u64,
    data_disk: DiskInfo,
    #[allow(dead_code)]
    at: Instant,
}

static SNAP: OnceLock<Mutex<Option<Snap>>> = OnceLock::new();
static SAMPLER_STARTED: OnceLock<()> = OnceLock::new();
static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

fn snap_cell() -> &'static Mutex<Option<Snap>> {
    SNAP.get_or_init(|| Mutex::new(None))
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn sample_usage() -> Usage {
    let mut sys = sysinfo::System::new();
    sys.refresh_cpu_usage();
    std::thread::sleep(Duration::from_millis(200));
    sys.refresh_cpu_usage();
    let per_core: Vec<f64> = sys
        .cpus()
        .iter()
        .map(|c| round1(f64::from(c.cpu_usage())))
        .collect();
    let total = round1(f64::from(sys.global_cpu_usage()));
    Usage { total, per_core }
}

fn disk_list_from(disks: &sysinfo::Disks) -> Vec<DiskInfo> {
    let mut out: Vec<DiskInfo> = Vec::new();
    if cfg!(windows) {
        // 对齐 TS：按盘符 C..Z 升序；不存在/总容量为 0 的跳过
        let mut by_letter: BTreeMap<char, (u64, u64)> = BTreeMap::new();
        for d in disks.list() {
            let mp = d.mount_point().to_string_lossy().to_string();
            let Some(letter) = mp.chars().next() else {
                continue;
            };
            if !letter.is_ascii_uppercase() {
                continue;
            }
            let total = d.total_space();
            if total == 0 {
                continue;
            }
            by_letter.insert(letter, (total, d.available_space()));
        }
        for (letter, (total, free)) in by_letter {
            out.push(DiskInfo {
                mount: format!("{letter}:"),
                total,
                free,
                used: total.saturating_sub(free),
            });
        }
    } else {
        // POSIX 仅根卷（与 TS diskList 的 ['/'] 一致）
        for d in disks.list() {
            if d.mount_point() == std::path::Path::new("/") {
                let total = d.total_space();
                if total == 0 {
                    continue;
                }
                let free = d.available_space();
                out.push(DiskInfo {
                    mount: "/".to_string(),
                    total,
                    free,
                    used: total.saturating_sub(free),
                });
            }
        }
    }
    out
}

fn ensure_sampler(data_dir: &std::path::Path) {
    let _ = DATA_DIR.set(data_dir.to_path_buf());
    SAMPLER_STARTED.get_or_init(|| {
        std::thread::spawn(|| {
            loop {
                let usage = sample_usage();
                // 磁盘列表与 dataDir 所在卷共用同一次枚举，别再各来一遍
                // `Disks::new_with_refreshed_list()`（Windows 每次都会遍历全部卷，含断开的网络盘）。
                let disks_all = sysinfo::Disks::new_with_refreshed_list();
                let disks = disk_list_from(&disks_all);
                let mut sys = sysinfo::System::new();
                sys.refresh_memory();
                let mem_total = sys.total_memory();
                let mem_free = sys.available_memory();
                drop(sys);
                let data_disk = DATA_DIR
                    .get()
                    .map(|d| data_dir_disk_from(&disks_all, d))
                    .unwrap_or_else(empty_disk);
                if let Ok(mut guard) = snap_cell().lock() {
                    *guard = Some(Snap {
                        usage,
                        disks,
                        mem_total,
                        mem_free,
                        data_disk,
                        at: Instant::now(),
                    });
                }
                std::thread::sleep(Duration::from_millis(MONITOR_SAMPLE_MS));
            }
        });
    });
}

fn empty_disk() -> DiskInfo {
    DiskInfo {
        mount: String::new(),
        total: 0,
        free: 0,
        used: 0,
    }
}

/// `disk` 字段：dataDir 所在卷的容量（对齐 TS `fs.statfsSync(k.paths.dataDir)`）。
/// 复用已枚举好的 `disks`，避免再调一次 `Disks::new_with_refreshed_list()`。
fn data_dir_disk_from(disks: &sysinfo::Disks, data_dir: &std::path::Path) -> DiskInfo {
    let empty = empty_disk();
    let dir_str = data_dir.to_string_lossy().to_string();
    let mut best: Option<&sysinfo::Disk> = None;
    for d in disks.list() {
        let mp = d.mount_point().to_string_lossy().to_string();
        if mp.is_empty() {
            continue;
        }
        if dir_str
            .to_ascii_lowercase()
            .starts_with(&mp.to_ascii_lowercase())
            && best
                .map(|b| mp.len() > b.mount_point().to_string_lossy().len())
                .unwrap_or(true)
        {
            best = Some(d);
        }
    }
    let Some(d) = best else {
        return empty;
    };
    let total = d.total_space();
    if total == 0 {
        return empty;
    }
    let free = d.available_space();
    DiskInfo {
        mount: d.mount_point().to_string_lossy().to_string(),
        total,
        free,
        used: total.saturating_sub(free),
    }
}

// ---------------------------------------------------------------------------
// GPU 探针（Windows 常驻 PowerShell：注册表静态信息 + GPU 性能计数器）
// ---------------------------------------------------------------------------

const GPU_IDLE_STOP: Duration = Duration::from_secs(60);
const GPU_SAMPLE_STALE: Duration = Duration::from_secs(15);
const GPU_RESTART_COOLDOWN: Duration = Duration::from_secs(30);

#[derive(Clone)]
struct GpuStatic {
    name: String,
    driver_version: String,
    mem_total: i64,
}

#[derive(Clone)]
struct GpuSample {
    at: Instant,
    usage: f64,
    mem_used: i64,
}

static GPU_DATA: OnceLock<Mutex<(Option<GpuStatic>, Option<GpuSample>)>> = OnceLock::new();
static GPU_PROC: OnceLock<Mutex<GpuProc>> = OnceLock::new();
static GPU_GEN: AtomicU64 = AtomicU64::new(0);

struct GpuProc {
    child: Option<Child>,
    stopping: bool,
    last_touch: Option<Instant>,
    last_exit_at: Option<Instant>,
    janitor_started: bool,
}

fn gpu_data() -> &'static Mutex<(Option<GpuStatic>, Option<GpuSample>)> {
    GPU_DATA.get_or_init(|| Mutex::new((None, None)))
}

fn gpu_proc() -> &'static Mutex<GpuProc> {
    GPU_PROC.get_or_init(|| {
        Mutex::new(GpuProc {
            child: None,
            stopping: false,
            last_touch: None,
            last_exit_at: None,
            janitor_started: false,
        })
    })
}

fn gpu_script_path() -> PathBuf {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(env) = std::env::var("COLANAS_GPU_PROBE") {
        let t = env.trim();
        if !t.is_empty() {
            candidates.push(PathBuf::from(t));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().skip(1).take(7) {
            // 开发态：<repo>/sidecars/...；打包态：<安装目录>/resources/sidecars/...
            candidates.push(anc.join("sidecars").join("gpu").join("gpu-probe.ps1"));
            candidates.push(
                anc.join("resources")
                    .join("sidecars")
                    .join("gpu")
                    .join("gpu-probe.ps1"),
            );
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("sidecars").join("gpu").join("gpu-probe.ps1"));
    }
    for c in &candidates {
        if c.exists() {
            return c.clone();
        }
    }
    candidates
        .last()
        .cloned()
        .unwrap_or_else(|| PathBuf::from("sidecars/gpu/gpu-probe.ps1"))
}

fn gpu_handle_line(line: &str) {
    let Ok(msg) = serde_json::from_str::<Value>(line) else {
        return;
    };
    let t = msg.get("t").and_then(Value::as_str).unwrap_or("");
    if t == "statics" {
        let list = msg
            .get("adapters")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut adapters: Vec<GpuStatic> = list
            .into_iter()
            .filter_map(|a| {
                let obj = a.as_object()?;
                let name = match obj.get("name") {
                    Some(Value::Null) | None => String::new(),
                    Some(v) => colanas_core::json_util::js_string(Some(v)),
                };
                let driver_version = match obj.get("driverVersion") {
                    Some(Value::Null) | None => String::new(),
                    Some(v) => colanas_core::json_util::js_string(Some(v)),
                };
                let mem_total = match obj.get("memTotal") {
                    Some(v) => {
                        let n = colanas_core::json_util::js_number(Some(v));
                        if n.is_finite() { n as i64 } else { 0 }
                    }
                    None => 0,
                };
                if name.is_empty() {
                    return None;
                }
                Some(GpuStatic {
                    name,
                    driver_version,
                    mem_total,
                })
            })
            .collect();
        adapters.sort_by_key(|a| std::cmp::Reverse(a.mem_total));
        if let Some(main) = adapters.into_iter().next()
            && let Ok(mut d) = gpu_data().lock()
        {
            d.0 = Some(main);
        }
        return;
    }
    if t == "sample" {
        let usage = msg
            .get("usage")
            .map(|v| colanas_core::json_util::js_number(Some(v)))
            .unwrap_or(f64::NAN);
        let mem_used = msg
            .get("memUsed")
            .map(|v| colanas_core::json_util::js_number(Some(v)))
            .unwrap_or(f64::NAN);
        if !usage.is_finite() || !mem_used.is_finite() {
            return;
        }
        let sample = GpuSample {
            at: Instant::now(),
            usage: round1(usage.clamp(0.0, 100.0)),
            mem_used: mem_used.max(0.0).round() as i64,
        };
        if let Ok(mut d) = gpu_data().lock() {
            d.1 = Some(sample);
        }
    }
}

fn gpu_spawn_reader(stdout: std::process::ChildStdout, generation: u64) {
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        let mut buf = String::new();
        for line in reader.lines() {
            let Ok(line) = line else {
                break;
            };
            buf.clear();
            buf.push_str(line.trim());
            if buf.is_empty() {
                continue;
            }
            gpu_handle_line(&buf);
        }
        // 进程退出 / 管道关闭
        if let Ok(mut p) = gpu_proc().lock()
            && GPU_GEN.load(Ordering::SeqCst) == generation
        {
            p.child = None;
            if !p.stopping {
                p.last_exit_at = Some(Instant::now());
            }
            p.stopping = false;
        }
        if let Ok(mut d) = gpu_data().lock() {
            d.1 = None;
        }
    });
}

fn gpu_ensure_started() {
    let mut p = match gpu_proc().lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    if p.child.is_some() || p.stopping {
        return;
    }
    if let Some(t) = p.last_exit_at
        && t.elapsed() < GPU_RESTART_COOLDOWN
    {
        return;
    }
    let script = gpu_script_path();
    if !script.exists() {
        return;
    }
    let spawned = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(&script)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    match spawned {
        Ok(mut child) => {
            let Some(stdout) = child.stdout.take() else {
                p.last_exit_at = Some(Instant::now());
                return;
            };
            let generation = GPU_GEN.fetch_add(1, Ordering::SeqCst) + 1;
            p.child = Some(child);
            p.last_touch = Some(Instant::now());
            drop(p);
            gpu_spawn_reader(stdout, generation);
        }
        Err(_) => {
            p.last_exit_at = Some(Instant::now());
        }
    }
}

fn gpu_stop_locked(p: &mut GpuProc) {
    let child = p.child.take();
    if let Ok(mut d) = gpu_data().lock() {
        d.1 = None;
    }
    let Some(mut child) = child else {
        return;
    };
    p.stopping = true;
    let _ = child.kill();
    let _ = child.wait();
}

fn gpu_ensure_janitor() {
    let need_start = {
        let mut p = match gpu_proc().lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        if p.janitor_started {
            false
        } else {
            p.janitor_started = true;
            true
        }
    };
    if !need_start {
        return;
    }
    std::thread::spawn(|| {
        loop {
            std::thread::sleep(Duration::from_secs(15));
            if let Ok(mut p) = gpu_proc().lock() {
                let idle = p
                    .last_touch
                    .map(|t| t.elapsed() > GPU_IDLE_STOP)
                    .unwrap_or(false);
                if p.child.is_some() && idle {
                    gpu_stop_locked(&mut p);
                }
            }
        }
    });
}

/// 只读缓存；同时把「有人在看」告诉探针，用来推迟空闲退出。非 Windows 返回 null。
fn gpu_info() -> Value {
    if !cfg!(windows) {
        return Value::Null;
    }
    if let Ok(mut p) = gpu_proc().lock() {
        p.last_touch = Some(Instant::now());
    }
    gpu_ensure_started();
    gpu_ensure_janitor();
    let (st, s) = match gpu_data().lock() {
        Ok(d) => (d.0.clone(), d.1.clone()),
        Err(_) => (None, None),
    };
    let placeholder = |st: &Option<GpuStatic>| -> Value {
        match st {
            Some(st) => json!({
                "name": st.name,
                "driverVersion": st.driver_version,
                "usagePercent": 0,
                "memUsed": 0,
                "memTotal": st.mem_total,
            }),
            None => Value::Null,
        }
    };
    let Some(s) = s else {
        return placeholder(&st);
    };
    if s.at.elapsed() > GPU_SAMPLE_STALE {
        return placeholder(&st);
    }
    json!({
        "name": st.as_ref().map(|x| x.name.clone()).filter(|x| !x.is_empty()).unwrap_or_else(|| "GPU".to_string()),
        "driverVersion": st.as_ref().map(|x| x.driver_version.clone()).unwrap_or_default(),
        "usagePercent": s.usage,
        "memUsed": s.mem_used,
        "memTotal": st.as_ref().map(|x| x.mem_total).unwrap_or(0),
    })
}

// ---------------------------------------------------------------------------
// GET /api/v1/system/monitor
// ---------------------------------------------------------------------------

async fn current_snap(data_dir: &std::path::Path) -> Snap {
    ensure_sampler(data_dir);
    if let Ok(g) = snap_cell().lock()
        && let Some(s) = g.as_ref()
    {
        return s.clone();
    }
    // 进程刚起来、后台采样还没完成：就地算一份轻量快照（CPU + 内存）。
    // 磁盘枚举 `Disks::new_with_refreshed_list()` 会遍历所有卷（Windows 含断开的网络卷），
    // 实测可拖 7~11s；这里不再调用，空列表/空盘先顶上，后台采样线程首轮完成后会写回完整快照。
    let snap = tokio::task::spawn_blocking(move || {
        let mut sys = sysinfo::System::new();
        sys.refresh_memory();
        Snap {
            usage: sample_usage(),
            disks: Vec::new(),
            mem_total: sys.total_memory(),
            mem_free: sys.available_memory(),
            data_disk: empty_disk(),
            at: Instant::now(),
        }
    })
    .await
    .unwrap_or_else(|_| Snap {
        usage: Usage {
            total: 0.0,
            per_core: Vec::new(),
        },
        disks: Vec::new(),
        mem_total: 0,
        mem_free: 0,
        data_disk: empty_disk(),
        at: Instant::now(),
    });
    if let Ok(mut g) = snap_cell().lock()
        && g.is_none()
    {
        *g = Some(snap.clone());
    }
    snap
}

pub async fn system_monitor(State(state): State<Arc<KernelState>>) -> Response {
    let snap = current_snap(&state.data_dir).await;
    // GPU 探针首次调用可能拉起 powershell，放 blocking 线程池，别卡 tokio worker
    let gpu = tokio::task::spawn_blocking(gpu_info)
        .await
        .unwrap_or(Value::Null);

    let mem_total = snap.mem_total;
    let mem_free = snap.mem_free;
    let dd = &snap.data_disk;
    let disks: Vec<Value> = snap
        .disks
        .iter()
        .map(|d| {
            json!({
                "mount": d.mount,
                "total": d.total,
                "free": d.free,
                "used": d.used,
            })
        })
        .collect();

    let loadavg: Vec<f64> = if cfg!(windows) {
        vec![0.0, 0.0, 0.0]
    } else {
        let la = sysinfo::System::load_average();
        vec![round2(la.one), round2(la.five), round2(la.fifteen)]
    };

    let uptime = sysinfo::System::uptime();
    let platform = if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "x86_64") {
        "x64"
    } else if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        std::env::consts::ARCH
    };

    json_ok(json!({
        "cpu": {
            "cores": snap.usage.per_core.len(),
            "loadavg": loadavg,
            "usagePercent": snap.usage.total,
            "perCore": snap.usage.per_core,
        },
        "mem": {
            "total": mem_total,
            "free": mem_free,
            "used": mem_total.saturating_sub(mem_free),
        },
        "disk": {
            "total": dd.total,
            "free": dd.free,
            "used": dd.used,
        },
        "disks": disks,
        "gpu": gpu,
        "uptimeSec": uptime,
        "platform": platform,
        "arch": arch,
        "node": NODE_COMPAT_VERSION,
    }))
}

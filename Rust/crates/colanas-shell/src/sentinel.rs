//! 外壳外部哨兵（移植 `electron/kernel-host.ts` 的 SENTINEL_SCRIPT）。
//!
//! 托盘壳启动时以独立进程拉起 `ColaNasOs_Rust.exe --sentinel <config.json>`：
//! - 外壳正常退出 → 先写 `logs/graceful-stop-<shellPid>.flag`，哨兵看到标记写 `sentinel-graceful-stop` 退出；
//! - 外壳异常消失（被结束/崩溃）→ 写 `shell-exited-unexpectedly`、把内核控制台末尾 6000 字保存到
//!   `logs/crash-tail.log`，并在 10 分钟最多 3 次的预算内把外壳重新拉起；
//! - 同一 shellPid 的哨兵单实例（pid 文件）。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

const RESTART_WINDOW_MS: u64 = 10 * 60 * 1000;
const MAX_RESTARTS_IN_WINDOW: usize = 3;
const TAIL_BYTES: usize = 6000;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn stop_flag_path(data_dir: &Path, shell_pid: u32) -> PathBuf {
    data_dir
        .join("logs")
        .join(format!("graceful-stop-{shell_pid}.flag"))
}

/// 外壳优雅退出前调用：写 stopFlag，哨兵据此自行退出而不重启外壳。
pub fn write_stop_flag(data_dir: &Path, shell_pid: u32) {
    let p = stop_flag_path(data_dir, shell_pid);
    if let Some(parent) = p.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(p, now_ms().to_string());
}

/// 外壳启动时调用：写哨兵配置并以 detached 方式拉起 `exe --sentinel <config>`。
pub fn spawn(data_dir: &Path, shell_pid: u32, kernel_pid: u32) -> Result<u32, String> {
    let logs = data_dir.join("logs");
    fs::create_dir_all(&logs).map_err(|e| e.to_string())?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let cfg_name = format!("sentinel-config-{shell_pid}.json");
    // 清理历史 shell 留下的哨兵配置（单实例锁已保证只有一个外壳在跑）
    if let Ok(rd) = fs::read_dir(&logs) {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name.starts_with("sentinel-config-") && name.ends_with(".json") && name != cfg_name {
                let _ = fs::remove_file(ent.path());
            }
        }
    }
    let cfg_path = logs.join(&cfg_name);
    let cfg = json!({
        "dataDir": data_dir.to_string_lossy(),
        "logFile": logs.join("lifecycle.log").to_string_lossy(),
        "shellPid": shell_pid,
        "kernelPid": kernel_pid,
        "stopFlag": stop_flag_path(data_dir, shell_pid).to_string_lossy(),
        "exe": exe.to_string_lossy(),
        "kernelConsole": logs.join("kernel-console.log").to_string_lossy(),
        "version": env!("CARGO_PKG_VERSION"),
    });
    fs::write(&cfg_path, cfg.to_string()).map_err(|e| e.to_string())?;
    let mut cmd = std::process::Command::new(&exe);
    cmd.arg("--sentinel")
        .arg(&cfg_path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    detached(&mut cmd);
    let child = cmd.spawn().map_err(|e| e.to_string())?;
    let pid = child.id();
    drop(child);
    Ok(pid)
}

/// 内核拉起后由外壳调用：把真实 kernelPid 写回哨兵配置，哨兵循环里会刷新用于日志字段。
pub fn update_kernel_pid(data_dir: &Path, shell_pid: u32, kernel_pid: u32) {
    let cfg_path = data_dir
        .join("logs")
        .join(format!("sentinel-config-{shell_pid}.json"));
    let Ok(raw) = fs::read_to_string(&cfg_path) else {
        return;
    };
    let Ok(mut v) = serde_json::from_str::<Value>(&raw) else {
        return;
    };
    if let Some(obj) = v.as_object_mut() {
        obj.insert("kernelPid".to_string(), Value::from(kernel_pid));
        let _ = fs::write(&cfg_path, v.to_string());
    }
}

#[cfg(windows)]
fn detached(cmd: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
}

#[cfg(not(windows))]
fn detached(_cmd: &mut std::process::Command) {}

#[cfg(windows)]
pub fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    if pid == 0 {
        return false;
    }
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if h.is_null() {
            return false;
        }
        let r = WaitForSingleObject(h, 0);
        CloseHandle(h);
        r == WAIT_TIMEOUT
    }
}

#[cfg(not(windows))]
pub fn process_alive(pid: u32) -> bool {
    pid != 0 && Path::new(&format!("/proc/{pid}")).exists()
}

struct SentinelCfg {
    data_dir: PathBuf,
    log_file: PathBuf,
    shell_pid: u32,
    kernel_pid: u32,
    stop_flag: PathBuf,
    exe: PathBuf,
    kernel_console: PathBuf,
    version: String,
}

impl SentinelCfg {
    fn parse(raw: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(raw).ok()?;
        let s = |k: &str| -> String {
            v.get(k)
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_string()
        };
        let data_dir = PathBuf::from(s("dataDir"));
        if data_dir.as_os_str().is_empty() {
            return None;
        }
        let logs = data_dir.join("logs");
        let shell_pid = v.get("shellPid").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
        Some(Self {
            log_file: non_empty_or(s("logFile"), logs.join("lifecycle.log")),
            stop_flag: non_empty_or(s("stopFlag"), stop_flag_path(&data_dir, shell_pid)),
            exe: PathBuf::from(s("exe")),
            kernel_console: non_empty_or(s("kernelConsole"), logs.join("kernel-console.log")),
            version: s("version"),
            kernel_pid: v.get("kernelPid").and_then(|x| x.as_u64()).unwrap_or(0) as u32,
            shell_pid,
            data_dir,
        })
    }

    fn append(&self, event: &str, extra: &Value) {
        let mut obj = json!({
            "at": now_ms(),
            "event": event,
            "shellPid": self.shell_pid,
            "kernelPid": self.kernel_pid,
            "appVersion": self.version,
            "sentinelPid": std::process::id(),
        });
        if let (Some(map), Some(ex)) = (obj.as_object_mut(), extra.as_object()) {
            for (k, v) in ex {
                map.insert(k.clone(), v.clone());
            }
        }
        if let Some(parent) = self.log_file.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log_file)
        {
            let _ = writeln!(f, "{obj}");
        }
    }
}

fn non_empty_or(s: String, fallback: PathBuf) -> PathBuf {
    if s.trim().is_empty() {
        fallback
    } else {
        PathBuf::from(s)
    }
}

fn filter_budget(raw: &str, now: u64) -> Vec<u64> {
    let arr: Vec<u64> = serde_json::from_str::<Vec<Value>>(raw)
        .map(|v| {
            v.into_iter()
                .filter_map(|x| x.as_u64())
                .filter(|t| now.saturating_sub(*t) < RESTART_WINDOW_MS)
                .collect()
        })
        .unwrap_or_default();
    arr
}

fn restart_shell(cfg: &SentinelCfg) -> bool {
    if cfg.exe.as_os_str().is_empty() || !cfg.exe.is_file() {
        cfg.append(
            "shell-restart-unavailable",
            &json!({"exe": cfg.exe.to_string_lossy()}),
        );
        return false;
    }
    let budget_file = cfg.data_dir.join("logs").join("sentinel-restarts.json");
    let now = now_ms();
    let mut arr = fs::read_to_string(&budget_file)
        .map(|raw| filter_budget(&raw, now))
        .unwrap_or_default();
    if arr.len() >= MAX_RESTARTS_IN_WINDOW {
        cfg.append(
            "shell-restart-suppressed",
            &json!({
                "restartsInWindow": arr.len(),
                "windowMs": RESTART_WINDOW_MS,
            }),
        );
        return false;
    }
    arr.push(now);
    let _ = fs::write(
        &budget_file,
        serde_json::to_string(&arr).unwrap_or_default(),
    );
    let mut cmd = std::process::Command::new(&cfg.exe);
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .env_remove("COLANAS_SENTINEL_CONFIG");
    if let Some(dir) = cfg.exe.parent() {
        cmd.current_dir(dir);
    }
    detached(&mut cmd);
    match cmd.spawn() {
        Ok(child) => {
            let pid = child.id();
            drop(child);
            cfg.append("shell-restart-spawned", &json!({"newShellPid": pid}));
            true
        }
        Err(e) => {
            cfg.append("shell-restart-failed", &json!({"error": e.to_string()}));
            false
        }
    }
}

fn tail_file(path: &Path, max_bytes: usize) -> Option<Vec<u8>> {
    let data = fs::read(path).ok()?;
    let start = data.len().saturating_sub(max_bytes);
    Some(data[start..].to_vec())
}

/// 哨兵进程主入口：`ColaNasOs_Rust.exe --sentinel <config.json>`。
pub fn run_sentinel(cfg_path: &str) {
    let Ok(raw) = fs::read_to_string(cfg_path) else {
        return;
    };
    let Some(mut cfg) = SentinelCfg::parse(&raw) else {
        return;
    };
    let pid_file = cfg
        .data_dir
        .join("logs")
        .join(format!("shell-sentinel-{}.pid", cfg.shell_pid));
    if let Some(parent) = pid_file.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let me = std::process::id();
    if let Ok(prev_raw) = fs::read_to_string(&pid_file)
        && let Ok(prev) = prev_raw.trim().parse::<u32>()
        && prev != me
        && process_alive(prev)
    {
        return;
    }
    let _ = fs::write(&pid_file, me.to_string());
    let cfg_path_owned = cfg_path.to_string();
    let cleanup = || {
        if let Ok(prev_raw) = fs::read_to_string(&pid_file)
            && prev_raw.trim().parse::<u32>().ok() == Some(me)
        {
            let _ = fs::remove_file(&pid_file);
        }
        let _ = fs::remove_file(&cfg_path_owned);
    };
    cfg.append("sentinel-started", &json!({}));
    loop {
        std::thread::sleep(std::time::Duration::from_secs(2));
        // 外壳拉起内核后会把真实 kernelPid 写回配置，这里每轮刷新用于事件字段。
        if let Ok(raw) = fs::read_to_string(cfg_path)
            && let Ok(v) = serde_json::from_str::<Value>(&raw)
            && let Some(kp) = v.get("kernelPid").and_then(|x| x.as_u64())
        {
            cfg.kernel_pid = kp as u32;
        }
        if cfg.stop_flag.exists() {
            cfg.append("sentinel-graceful-stop", &json!({}));
            cleanup();
            return;
        }
        if !process_alive(cfg.shell_pid) {
            cfg.append(
                "shell-exited-unexpectedly",
                &json!({"detectedBy": "sentinel"}),
            );
            if let Some(tail) = tail_file(&cfg.kernel_console, TAIL_BYTES) {
                let _ = fs::write(cfg.data_dir.join("logs").join("crash-tail.log"), tail);
            }
            restart_shell(&cfg);
            cleanup();
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_filters_old_entries() {
        let raw = format!("[{},{},{}]", 1000, 5000, 11_900_000);
        let now = 12_000_000;
        let out = filter_budget(&raw, now);
        // 窗口 10 分钟：只有 11_900_000（差 100s）保留
        assert_eq!(out, vec![11_900_000]);
    }

    #[test]
    fn config_parse_defaults() {
        let cfg = SentinelCfg::parse(
            r#"{"dataDir":"C:/tmp/data","shellPid":42,"exe":"C:/app/ColaNasOs_Rust.exe"}"#,
        )
        .unwrap();
        assert_eq!(cfg.shell_pid, 42);
        assert!(cfg.log_file.ends_with("lifecycle.log"));
        assert!(
            cfg.stop_flag
                .to_string_lossy()
                .contains("graceful-stop-42.flag")
        );
    }

    #[test]
    fn process_alive_self_is_true() {
        assert!(process_alive(std::process::id()));
        assert!(!process_alive(0));
    }

    #[test]
    fn stop_flag_path_layout() {
        let p = stop_flag_path(Path::new("C:/data"), 7);
        assert!(
            p.to_string_lossy()
                .replace('\\', "/")
                .ends_with("logs/graceful-stop-7.flag")
        );
    }
}

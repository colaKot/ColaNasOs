//! 子进程/环境辅助：ffmpeg 定位、Windows 隐藏窗口、BelowNormal 优先级助手、capture 与数值格式化。

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn ffmpeg_exe_name() -> &'static str {
    if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    }
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// 与 `sidecars/media/main.js::findFfmpeg` 一致：环境变量 → 仓库 vendor/ffmpeg → PATH 名。
pub fn find_ffmpeg() -> String {
    if let Some(env) = env_nonempty("COLANAS_FFMPEG")
        && Path::new(&env).exists()
    {
        return env;
    }
    let exe = ffmpeg_exe_name();
    let vendor = std::env::current_dir()
        .unwrap_or_default()
        .join("vendor")
        .join("ffmpeg");
    for c in [vendor.join(exe), vendor.join("bin").join(exe)] {
        if c.exists() {
            return c.to_string_lossy().to_string();
        }
    }
    exe.to_string()
}

/// 类似 `which`：用于 `available()` 判断 PATH 上的 ffmpeg（find_ffmpeg 的兜底名也能用）。
pub fn executable_exists(name: &str) -> bool {
    let p = Path::new(name);
    if p.components().count() > 1 || p.is_absolute() {
        return p.is_file();
    }
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".to_string())
            .split(';')
            .map(|s| s.to_string())
            .collect()
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(&paths) {
        let cand = dir.join(name);
        if cand.is_file() {
            return true;
        }
        if cfg!(windows) && !name.contains('.') {
            for ext in &exts {
                let c = dir.join(format!("{name}{ext}"));
                if c.is_file() {
                    return true;
                }
            }
        }
    }
    false
}

pub fn apply_no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        CommandExt::creation_flags(cmd.as_std_mut(), CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

static PRIORITY_HELPER: LazyLock<Mutex<Option<Child>>> = LazyLock::new(|| Mutex::new(None));

/// 抽帧子进程降为 BelowNormal（Windows 常驻 PowerShell 助手 / POSIX renice）。
pub fn lower_child_priority(pid: Option<u32>) {
    let Some(pid) = pid else { return };
    if std::env::var("COLANAS_TRICKPLAY_LOW_PRIORITY")
        .ok()
        .as_deref()
        == Some("0")
    {
        return;
    }
    #[cfg(windows)]
    {
        let mut guard = match PRIORITY_HELPER.lock() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
        let need_spawn = match guard.as_mut() {
            Some(c) => matches!(c.try_wait(), Ok(Some(_)) | Err(_)),
            None => true,
        };
        if need_spawn {
            let script = "while ($null -ne ($line = [Console]::In.ReadLine())) { try { [System.Diagnostics.Process]::GetProcessById([int]$line).PriorityClass = \"BelowNormal\" } catch {} }";
            let cmd = std::process::Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-Command", script])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            *guard = cmd.ok();
        }
        if let Some(child) = guard.as_mut()
            && let Some(stdin) = child.stdin.as_mut()
        {
            let _ = stdin.write_all(format!("{pid}\n").as_bytes());
            let _ = stdin.flush();
        }
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("renice")
            .args(["-n", "10", "-p", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

#[derive(Clone, Debug, Default)]
pub struct CaptureResult {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// 抓取 ffmpeg 输出（不因退出码非 0 抛错），带超时。
pub async fn run_capture(ffmpeg: &str, args: &[String], timeout_ms: u64) -> CaptureResult {
    let mut cmd = Command::new(ffmpeg);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    apply_no_window(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return CaptureResult {
                code: -1,
                stdout: String::new(),
                stderr: e.to_string(),
            };
        }
    };
    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let out_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(p) = &mut out_pipe {
            let _ = p.read_to_end(&mut buf).await;
        }
        buf
    });
    let err_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(p) = &mut err_pipe {
            let _ = p.read_to_end(&mut buf).await;
        }
        buf
    });
    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
    let mut timed_out = false;
    let status = tokio::select! {
        s = child.wait() => s.ok(),
        _ = tokio::time::sleep_until(deadline) => {
            timed_out = true;
            let _ = child.start_kill();
            let _ = child.wait().await;
            None
        }
    };
    let stdout = out_task.await.unwrap_or_default();
    let stderr = err_task.await.unwrap_or_default();
    CaptureResult {
        code: if timed_out {
            -1
        } else {
            status.and_then(|s| s.code()).unwrap_or(-1)
        },
        stdout: String::from_utf8_lossy(&stdout).to_string(),
        stderr: String::from_utf8_lossy(&stderr).to_string(),
    }
}

pub fn js_truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|f| f != 0.0 && !f.is_nan()).unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => true,
    }
}

pub fn js_string(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

/// JS `Number(v)`
pub fn js_number(v: Option<&Value>) -> f64 {
    match v {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                0.0
            } else {
                t.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        _ => f64::NAN,
    }
}

/// JS `Number(v) || default`
pub fn num_or(v: Option<&Value>, default: f64) -> f64 {
    let n = js_number(v);
    if n.is_finite() && n != 0.0 {
        n
    } else {
        default
    }
}

pub fn num_or_opt(v: Option<f64>, default: f64) -> f64 {
    match v {
        Some(n) if n.is_finite() && n != 0.0 => n,
        _ => default,
    }
}

/// JS 数字转字符串（整数不带 `.0`）
pub fn num_str(n: f64) -> String {
    if !n.is_finite() {
        return "NaN".to_string();
    }
    if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

pub fn env_num(name: &str, default: f64) -> f64 {
    match std::env::var(name) {
        Ok(s) => {
            let t = s.trim();
            if t.is_empty() {
                default
            } else {
                let n = t.parse::<f64>().unwrap_or(f64::NAN);
                if n.is_finite() && n != 0.0 {
                    n
                } else {
                    default
                }
            }
        }
        Err(_) => default,
    }
}

pub fn js_round(n: f64) -> f64 {
    n.round()
}

pub fn clamp(n: f64, lo: f64, hi: f64) -> f64 {
    n.max(lo).min(hi)
}

/// 简单临时目录：`<tmp>/colanas-tp-<pid>-<hash>`
pub fn make_temp_dir(prefix: &str) -> PathBuf {
    let mut h = DefaultHasher::new();
    Instant::now().hash(&mut h);
    std::thread::current().id().hash(&mut h);
    let id = h.finish();
    let dir = std::env::temp_dir().join(format!("{prefix}{}-{id:x}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn read_playlist_duration_ms(text: &str) -> u64 {
    let mut sum = 0.0f64;
    let re = regex_automata::meta::Regex::builder()
        .syntax(regex_automata::util::syntax::Config::new())
        .build(r"#EXTINF:([\d.]+)")
        .ok();
    if let Some(re) = re {
        for caps in re.captures_iter(text) {
            if let Some(sp) = caps.get_group(1)
                && let Ok(n) = text[sp.start..sp.end].parse::<f64>()
            {
                sum += n;
            }
        }
    }
    (sum * 1000.0).round() as u64
}

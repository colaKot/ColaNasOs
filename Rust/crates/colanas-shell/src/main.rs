//! ColaNasOs 服务端 Rust 托盘外壳（过渡期 exe `ColaNasOs.exe`）。
//!
//! 对应原 Electron 外壳（`electron/main.ts` + `kernel-host.ts` + `autostart.ts`）的核心能力：
//!   - 托盘图标 + 右键菜单：版本、打开 Web 页面、开机自动启动、检查更新、退出；
//!   - 命名互斥单实例：第二次启动探活已运行端口并直接打开 Web 页面；
//!   - 开机自启：写 HKCU\...\Run（值名 `ColaNasOs`），开关状态落 `config.json#autostart`；
//!   - 内核守护：拉起 `colanas-server.exe serve`，解析 `LISTENING <port>`，异常退出自动重启
//!     （最多 5 次），退出时通过 `POST /__colanas/shutdown` 优雅收尾；
//!   - 生命周期日志：`<dataDir>/logs/lifecycle.log`，可选用 `COLANAS_LAUNCH_LOG` 记录启动阶段。

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use winit::application::ApplicationHandler;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};

mod boot;
mod sentinel;
mod supervisor;

const APP_TITLE: &str = "ColaNasOs 服务端";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const DEFAULT_PORT: u16 = 7788;
const MAX_RESTARTS: u32 = 5;
/// 内核监听后稳定运行这么久才清零崩溃计数 / 标记健康；否则「启动→监听→几秒后崩溃」
/// 会在每次监听时把计数清零，变成无限重启（人脸/视频扫描永远 pending）。
const KERNEL_HEALTHY_SECS: u64 = 60;
const OPEN_DEFER_MS: u64 = 20_000;

const MENU_OPEN: &str = "open";
const MENU_AUTOSTART: &str = "autostart";
const MENU_UPDATE: &str = "update";
const MENU_QUIT: &str = "quit";

static TOKEN_COUNTER: AtomicU64 = AtomicU64::new(0);

fn epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 子进程不创建控制台窗口（Windows `CREATE_NO_WINDOW`）。
/// 内核的 stdout/stderr 已由外壳管道接管，隐藏控制台不影响日志与心跳。
fn hide_console_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

/// 对齐 TS `dialog.showErrorBox`：内核 give-up / 自动回滚时给用户一个醒目提示。
fn notify_error(title: &str, message: &str) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW,
        };
        let t: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let m: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                m.as_ptr(),
                t.as_ptr(),
                MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
            );
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (title, message);
    }
}

fn data_dir() -> PathBuf {
    if let Ok(d) = std::env::var("COLANAS_DATA_DIR")
        && !d.trim().is_empty()
    {
        return PathBuf::from(d);
    }
    if let Ok(appdata) = std::env::var("APPDATA")
        && !appdata.trim().is_empty()
    {
        return PathBuf::from(appdata).join("colanas_os_server");
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".colanas_os_server")
}

fn exe_path() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ColaNasOs.exe"))
}

fn trace(stage: &str) {
    let Ok(log) = std::env::var("COLANAS_LAUNCH_LOG") else {
        return;
    };
    if log.trim().is_empty() {
        return;
    }
    let line = format!("{} {stage}\n", epoch_ms());
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(log) {
        let _ = f.write_all(line.as_bytes());
    }
}

fn lifecycle(data_dir: &Path, event: &str, extra: Value) {
    let file = data_dir.join("logs").join("lifecycle.log");
    if let Some(parent) = file.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut obj = json!({
        "at": epoch_ms(),
        "event": event,
        "pid": std::process::id(),
        "appVersion": VERSION,
    });
    if let (Some(map), Some(extra_map)) = (obj.as_object_mut(), extra.as_object()) {
        for (k, v) in extra_map {
            map.insert(k.clone(), v.clone());
        }
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&file) {
        let _ = f.write_all(format!("{obj}\n").as_bytes());
    }
}

fn read_config(data_dir: &Path) -> serde_json::Map<String, Value> {
    fs::read_to_string(data_dir.join("config.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn autostart_enabled(data_dir: &Path) -> bool {
    read_config(data_dir)
        .get("autostart")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn set_autostart_enabled(data_dir: &Path, enabled: bool) {
    let mut cfg = read_config(data_dir);
    cfg.insert("autostart".to_string(), Value::Bool(enabled));
    cfg.entry("version".to_string()).or_insert(Value::from(2));
    cfg.entry("port".to_string())
        .or_insert(Value::from(DEFAULT_PORT));
    let _ = fs::create_dir_all(data_dir);
    let payload = Value::Object(cfg);
    let _ = fs::write(
        data_dir.join("config.json"),
        serde_json::to_string_pretty(&payload).unwrap_or_default(),
    );
}

fn is_dev_binary() -> bool {
    if std::env::var("COLANAS_DEV_INSTANCE").ok().as_deref() == Some("1") {
        return true;
    }
    let p = exe_path().to_string_lossy().to_lowercase();
    p.contains("\\target\\debug\\") || p.contains("\\target\\release\\")
}

// ---------------------------------------------------------------------------
// Windows 平台：单实例互斥、自启注册表、打开浏览器
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
struct SingleInstance {
    handle: *mut std::ffi::c_void,
}

#[cfg(windows)]
impl Drop for SingleInstance {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

#[cfg(windows)]
fn acquire_single_instance(name: &str) -> Result<Option<SingleInstance>, String> {
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    let wname = wide(name);
    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 0, wname.as_ptr());
        if handle.is_null() {
            return Err(format!("CreateMutexW failed: {}", GetLastError()));
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            windows_sys::Win32::Foundation::CloseHandle(handle);
            return Ok(None);
        }
        Ok(Some(SingleInstance { handle }))
    }
}

#[cfg(not(windows))]
struct SingleInstance;

#[cfg(not(windows))]
fn acquire_single_instance(_name: &str) -> Result<Option<SingleInstance>, String> {
    Ok(Some(SingleInstance))
}

#[cfg(windows)]
fn autostart_value_name() -> String {
    std::env::var("COLANAS_AUTOSTART_NAME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "ColaNasOs".to_string())
}

#[cfg(windows)]
fn autostart_legacy_names() -> &'static [&'static str] {
    &["ColaNasOs_Rust", "electron.app.ColaNasOs 服务端_Rust"]
}

#[cfg(windows)]
fn set_run_value(name: &str, command: &str) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegOpenKeyExW, RegSetValueExW,
    };
    let subkey = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let wname = wide(name);
    let wvalue = wide(command);
    let mut key = std::ptr::null_mut();
    let rc = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut key,
        )
    };
    if rc != 0 {
        return Err(format!("RegOpenKeyExW failed: {rc}"));
    }
    let bytes =
        unsafe { std::slice::from_raw_parts(wvalue.as_ptr().cast::<u8>(), wvalue.len() * 2) };
    let rc = unsafe {
        RegSetValueExW(
            key,
            wname.as_ptr(),
            0,
            REG_SZ,
            bytes.as_ptr(),
            bytes.len() as u32,
        )
    };
    unsafe {
        RegCloseKey(key);
    }
    if rc != 0 {
        return Err(format!("RegSetValueExW failed: {rc}"));
    }
    Ok(())
}

#[cfg(windows)]
fn delete_run_value(name: &str) {
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_SET_VALUE, RegCloseKey, RegDeleteValueW, RegOpenKeyExW,
    };
    let subkey = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let wname = wide(name);
    let mut key = std::ptr::null_mut();
    let rc = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut key,
        )
    };
    if rc != 0 {
        return;
    }
    unsafe {
        RegDeleteValueW(key, wname.as_ptr());
        RegCloseKey(key);
    }
}

#[cfg(windows)]
fn sync_autostart_registry(enabled: bool) {
    if is_dev_binary() {
        return;
    }
    let exe = exe_path();
    let exe_str = exe.to_string_lossy().to_string();
    let name = autostart_value_name();
    if enabled {
        let cmd = format!("\"{exe_str}\"");
        match set_run_value(&name, &cmd) {
            Ok(()) => trace(&format!("autostart=on name={name}")),
            Err(err) => trace(&format!("autostart write failed: {err}")),
        }
        for legacy in autostart_legacy_names() {
            if *legacy != name {
                delete_run_value(legacy);
            }
        }
    } else {
        delete_run_value(&name);
        for legacy in autostart_legacy_names() {
            delete_run_value(legacy);
        }
        trace("autostart=off");
    }
}

#[cfg(not(windows))]
fn sync_autostart_registry(_enabled: bool) {}

fn browser_disabled() -> bool {
    std::env::var("COLANAS_NO_BROWSER").ok().as_deref() == Some("1")
}

#[cfg(windows)]
fn open_url(url: &str) {
    if browser_disabled() {
        trace(&format!("open_url suppressed {url}"));
        return;
    }
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let verb = wide("open");
    let wurl = wide(url);
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            wurl.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if (result as isize) <= 32 {
        trace(&format!("open_url failed code={}", result as isize));
    } else {
        trace(&format!("open_url {url}"));
    }
}

#[cfg(not(windows))]
fn open_url(url: &str) {
    if browser_disabled() {
        trace(&format!("open_url suppressed {url}"));
        return;
    }
    let _ = Command::new("xdg-open").arg(url).spawn();
}

// ---------------------------------------------------------------------------
// 路径与内核环境
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct ShellPaths {
    data_dir: PathBuf,
    resources_dir: PathBuf,
    repo_root: Option<PathBuf>,
    server_exe: PathBuf,
    icon_path: PathBuf,
}

impl ShellPaths {
    fn resolve() -> Self {
        let exe = exe_path();
        let exe_dir = exe
            .parent()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let repo_root = exe_dir.ancestors().find_map(|anc| {
            if anc.join("package.json").is_file() && anc.join("apps").is_dir() {
                Some(anc.to_path_buf())
            } else {
                None
            }
        });
        let resources_dir = if let Ok(v) = std::env::var("COLANAS_RESOURCES_DIR")
            && !v.trim().is_empty()
        {
            PathBuf::from(v)
        } else if exe_dir.join("resources").is_dir() {
            exe_dir.join("resources")
        } else if let Some(repo) = &repo_root {
            repo.join("resources")
        } else {
            exe_dir.join("resources")
        };
        let mut server_candidates = Vec::new();
        if let Ok(v) = std::env::var("COLANAS_RUST_SERVER_EXE")
            && !v.trim().is_empty()
        {
            server_candidates.push(PathBuf::from(v));
        }
        server_candidates.push(resources_dir.join("rust").join("colanas-server.exe"));
        if let Some(repo) = &repo_root {
            for prof in ["release", "debug"] {
                server_candidates.push(
                    repo.join("Rust")
                        .join("target")
                        .join(prof)
                        .join("colanas-server.exe"),
                );
            }
        }
        let server_exe = server_candidates
            .into_iter()
            .find(|p| p.exists())
            .unwrap_or_else(|| resources_dir.join("rust").join("colanas-server.exe"));
        let icon_path = if resources_dir.join("tray.png").exists() {
            resources_dir.join("tray.png")
        } else {
            resources_dir.join("tray16.png")
        };
        Self {
            data_dir: data_dir(),
            resources_dir,
            repo_root,
            server_exe,
            icon_path,
        }
    }

    fn template_dir(&self, packaged_rel: &str, repo_rel: &str) -> Option<PathBuf> {
        let packaged = self.resources_dir.join(packaged_rel);
        if packaged.exists() {
            return Some(packaged);
        }
        self.repo_root.as_ref().map(|r| r.join(repo_rel))
    }

    fn active_version_dir(&self) -> Option<PathBuf> {
        let raw = fs::read_to_string(self.data_dir.join("versions").join("current.json")).ok()?;
        let v: Value = serde_json::from_str(&raw).ok()?;
        let id = v.get("id")?.as_str()?.trim();
        if id.is_empty()
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return None;
        }
        let dir = self.data_dir.join("versions").join(id);
        // 对齐 TS resolveKernelEntry 的完整性校验：必须真有一份 Rust 内核 exe；
        // 缺 exe（例如历史 TS 布局目录或半截目录）返回 None，壳退回安装目录内核。
        boot::version_dir_complete(&dir).then_some(dir)
    }

    fn active_version_semver(&self) -> Option<String> {
        let dir = self.active_version_dir()?;
        let raw = fs::read_to_string(dir.join("version.json")).ok()?;
        let v: Value = serde_json::from_str(&raw).ok()?;
        let s = v.get("semver")?.as_str()?.trim();
        if s.is_empty() {
            None
        } else {
            Some(s.to_string())
        }
    }

    fn active_server_exe(&self) -> PathBuf {
        if let Ok(v) = std::env::var("COLANAS_RUST_SERVER_EXE")
            && !v.trim().is_empty()
            && Path::new(v.trim()).is_file()
        {
            return PathBuf::from(v.trim());
        }
        let mut source = self.server_exe.clone();
        if let Some(vdir) = self.active_version_dir() {
            for rel in [
                "kernel/colanas-server.exe",
                "resources/rust/colanas-server.exe",
                "colanas-server.exe",
            ] {
                let p = vdir.join(rel);
                if p.is_file() {
                    source = p;
                    break;
                }
            }
        }
        // 固定路径启动：避免每个版本换目录（versions/D2000x/kernel/...）导致 Windows 防火墙
        // 把新 exe 当新程序反复弹许可；同一路径允许一次后，升级/重装只需替换该文件。
        match boot::materialize_stable_kernel(&self.data_dir, &source) {
            Ok(stable) => stable,
            Err(err) => {
                trace(&format!(
                    "stable kernel fallback to {}: {err}",
                    source.display()
                ));
                source
            }
        }
    }

    fn active_resources_dir(&self) -> PathBuf {
        if let Some(vdir) = self.active_version_dir() {
            let res = vdir.join("resources");
            if res.is_dir() {
                return res;
            }
        }
        self.resources_dir.clone()
    }

    /// Web 产物目录：版本目录里带 `web/index.html`（Rust 发布布局）时优先用它，否则用安装目录。
    fn active_web_dir(&self) -> Option<PathBuf> {
        if let Some(vdir) = self.active_version_dir() {
            let web = vdir.join("web");
            if web.join("index.html").is_file() {
                return Some(web);
            }
        }
        self.template_dir("web", "apps/colanas_os/build/web")
    }

    /// 契约目录：版本目录里带 `contracts/locales.json` 时优先用它，否则用安装目录。
    fn active_contracts_dir(&self) -> Option<PathBuf> {
        if let Some(vdir) = self.active_version_dir() {
            let c = vdir.join("contracts");
            if c.join("locales.json").is_file() {
                return Some(c);
            }
        }
        self.template_dir("contracts", "contracts")
    }

    fn kernel_env(&self, token: &str) -> Vec<(String, String)> {
        let app_version = self
            .active_version_semver()
            .unwrap_or_else(|| VERSION.to_string());
        let active_resources = self.active_resources_dir();
        let mut env: Vec<(String, String)> = vec![
            (
                "COLANAS_DATA_DIR".to_string(),
                self.data_dir.to_string_lossy().to_string(),
            ),
            ("COLANAS_KERNEL".to_string(), "rust".to_string()),
            ("COLANAS_SHUTDOWN_TOKEN".to_string(), token.to_string()),
            (
                "COLANAS_PARENT_PID".to_string(),
                std::process::id().to_string(),
            ),
            ("COLANAS_APP_VERSION".to_string(), app_version),
            ("COLANAS_SHELL_VERSION".to_string(), VERSION.to_string()),
            (
                "COLANAS_SHELL_EXE".to_string(),
                exe_path().to_string_lossy().to_string(),
            ),
            (
                "COLANAS_RESOURCES_DIR".to_string(),
                active_resources.to_string_lossy().to_string(),
            ),
        ];
        let mut push_if_exists = |key: &str, path: Option<PathBuf>| {
            if let Some(p) = path
                && p.exists()
            {
                env.push((key.to_string(), p.to_string_lossy().to_string()));
            }
        };
        push_if_exists("COLANAS_WEB_DIR", self.active_web_dir());
        push_if_exists("COLANAS_CONTRACTS_DIR", self.active_contracts_dir());
        push_if_exists(
            "COLANAS_GEONAMES",
            self.template_dir("geo/geonames.sqlite", "vendor/geo/geonames.sqlite"),
        );
        push_if_exists(
            "COLANAS_CHINA_DIVISIONS",
            self.template_dir(
                "geo/china-divisions.json",
                "vendor/geo/china-divisions.json",
            ),
        );
        push_if_exists(
            "COLANAS_TRANSMISSION_BIN_DIR",
            self.template_dir("transmission-daemon", "vendor/transmission-win"),
        );
        push_if_exists(
            "COLANAS_TRANSMISSION_WEB_DIR",
            self.template_dir("transmission-web", "vendor/transmission-web"),
        );
        push_if_exists(
            "COLANAS_AI_MEMORY_BIN_DIR",
            self.template_dir("ai-memory", "vendor/ai-memory-win"),
        );
        push_if_exists(
            "COLANAS_MODEL_DIR",
            self.template_dir("models", "vendor/models"),
        );
        push_if_exists(
            "COLANAS_FFMPEG",
            self.template_dir("ffmpeg/ffmpeg.exe", "vendor/ffmpeg/ffmpeg.exe"),
        );
        push_if_exists(
            "COLANAS_GPU_PROBE",
            self.template_dir("sidecars/gpu/gpu-probe.ps1", "sidecars/gpu/gpu-probe.ps1"),
        );
        push_if_exists(
            "COLANAS_ORT_DYLIB",
            self.resources_dir
                .join("rust")
                .join("onnxruntime.dll")
                .exists()
                .then(|| self.resources_dir.join("rust").join("onnxruntime.dll"))
                .or_else(|| {
                    self.repo_root.as_ref().map(|r| {
                        r.join("node_modules")
                            .join("onnxruntime-node")
                            .join("bin")
                            .join("napi-v3")
                            .join("win32")
                            .join("x64")
                            .join("onnxruntime.dll")
                    })
                }),
        );
        env
    }
}

// ---------------------------------------------------------------------------
// 端口探活 / 关停请求
// ---------------------------------------------------------------------------

fn parse_port_from_config(data_dir: &Path) -> Option<u16> {
    read_config(data_dir)
        .get("port")
        .and_then(Value::as_u64)
        .and_then(|v| u16::try_from(v).ok())
        .filter(|p| *p > 0)
}

fn preferred_port(data_dir: &Path) -> u16 {
    if let Ok(p) = std::env::var("PORT")
        && let Ok(n) = p.trim().parse::<u16>()
        && n > 0
    {
        return n;
    }
    parse_port_from_config(data_dir).unwrap_or(DEFAULT_PORT)
}

fn http_health(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(300)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(600)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(600)));
    if stream
        .write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut buf = [0u8; 64];
    let Ok(n) = stream.read(&mut buf) else {
        return false;
    };
    if n == 0 {
        return false;
    }
    let head = String::from_utf8_lossy(&buf[..n]);
    head.starts_with("HTTP/1.1 200") || head.starts_with("HTTP/1.0 200")
}

fn find_running_port(data_dir: &Path) -> Option<u16> {
    let mut ports = Vec::new();
    if let Ok(p) = std::env::var("PORT")
        && let Ok(n) = p.trim().parse::<u16>()
        && n > 0
    {
        ports.push(n);
    }
    if let Some(n) = parse_port_from_config(data_dir) {
        ports.push(n);
    }
    ports.push(DEFAULT_PORT);
    ports.sort_unstable();
    ports.dedup();
    ports.into_iter().find(|p| http_health(*p))
}

fn post_shutdown(port: u16, token: &str) {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(600)) else {
        return;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1200)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(600)));
    let req = format!(
        "POST /__colanas/shutdown HTTP/1.1\r\nHost: 127.0.0.1\r\nx-colanas-shutdown-token: {token}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let _ = stream.write_all(req.as_bytes());
    let mut buf = [0u8; 64];
    let _ = stream.read(&mut buf);
}

fn generate_token() -> String {
    let mut buf = [0u8; 24];
    if getrandom::fill(&mut buf).is_err() {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0) as u64
            ^ TOKEN_COUNTER.fetch_add(1, Ordering::Relaxed);
        buf[..8].copy_from_slice(&n.to_le_bytes());
    }
    let mut out = String::with_capacity(buf.len() * 2);
    for b in buf {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

// ---------------------------------------------------------------------------
// 事件与托盘应用
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum UserEvent {
    Menu(String),
    Tray(TrayIconEvent),
    Listening(u16),
    KernelStdoutLine(String),
    Heartbeat {
        cpu_pct: f64,
        rss_mb: f64,
        loop_delay_ms: f64,
        stage: String,
    },
}

struct Shell {
    paths: ShellPaths,
    proxy: EventLoopProxy<UserEvent>,
    tray: Option<TrayIcon>,
    started: bool,
    child: Option<Child>,
    token: String,
    port: u16,
    ready: bool,
    quitting: bool,
    crashes: u32,
    listening_at: Option<Instant>,
    restart_at: Option<Instant>,
    pending_open: bool,
    pending_open_at: Option<Instant>,
    supervisor: supervisor::Supervisor,
    watchdog_gave_up: bool,
    versioned: bool,
    kernel_pid: u32,
    last_supervisor_check: Instant,
}

impl Shell {
    fn new(paths: ShellPaths, proxy: EventLoopProxy<UserEvent>) -> Self {
        let port = preferred_port(&paths.data_dir);
        let versioned = boot::current_pointer_id(&paths.data_dir).is_some();
        Self {
            paths,
            proxy,
            tray: None,
            started: false,
            child: None,
            token: String::new(),
            port,
            ready: false,
            quitting: false,
            crashes: 0,
            listening_at: None,
            restart_at: None,
            pending_open: false,
            pending_open_at: None,
            supervisor: supervisor::Supervisor::from_env(),
            watchdog_gave_up: false,
            versioned,
            kernel_pid: 0,
            last_supervisor_check: Instant::now(),
        }
    }

    fn tray_tip(&self, status: &str) -> String {
        format!("{APP_TITLE} v{VERSION} — {status}")
    }

    fn update_tooltip(&self, status: &str) {
        if let Some(tray) = &self.tray {
            let _ = tray.set_tooltip(Some(self.tray_tip(status)));
        }
    }

    fn ensure_started(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        self.create_tray();
        self.start_kernel();
    }

    fn create_tray(&mut self) {
        let icon = load_icon(&self.paths.icon_path);
        let menu = build_menu(autostart_enabled(&self.paths.data_dir));
        match TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(self.tray_tip("启动中"))
            .with_icon(icon)
            .with_menu_on_left_click(false)
            .with_menu_on_right_click(true)
            .build()
        {
            Ok(tray) => {
                lifecycle(
                    &self.paths.data_dir,
                    "shell-tray-ready",
                    json!({"resourcesDir": self.paths.resources_dir.to_string_lossy()}),
                );
                self.tray = Some(tray);
            }
            Err(err) => {
                lifecycle(
                    &self.paths.data_dir,
                    "shell-tray-failed",
                    json!({"error": err.to_string()}),
                );
            }
        }
    }

    fn rebuild_menu(&self) {
        if let Some(tray) = &self.tray {
            let menu = build_menu(autostart_enabled(&self.paths.data_dir));
            tray.set_menu(Some(Box::new(menu)));
        }
    }

    fn start_kernel(&mut self) {
        if self.quitting {
            return;
        }
        trace("start_kernel");
        let server_exe = self.paths.active_server_exe();
        if !server_exe.exists() {
            lifecycle(
                &self.paths.data_dir,
                "kernel-missing",
                json!({"exe": server_exe.to_string_lossy()}),
            );
            self.schedule_restart(false);
            return;
        }
        self.token = generate_token();
        let mut cmd = Command::new(&server_exe);
        cmd.arg("serve")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // 内核是 console 子系统 exe；外壳本身是 windows 子系统（无控制台），
        // 不加 CREATE_NO_WINDOW 时 Windows 会给内核弹出黑色控制台窗口。
        hide_console_window(&mut cmd);
        for (k, v) in self.paths.kernel_env(&self.token) {
            cmd.env(k, v);
        }
        if std::env::var("PORT").is_err() {
            cmd.env_remove("PORT");
        }
        match cmd.spawn() {
            Ok(mut child) => {
                let pid = child.id();
                self.kernel_pid = pid;
                self.listening_at = None;
                self.supervisor.reset_after_spawn();
                sentinel::update_kernel_pid(&self.paths.data_dir, std::process::id(), pid);
                if let Some(stdout) = child.stdout.take() {
                    let proxy = self.proxy.clone();
                    std::thread::spawn(move || {
                        let reader = BufReader::new(stdout);
                        for line in reader.lines().map_while(Result::ok) {
                            if let Some(rest) = line.trim().strip_prefix("LISTENING ")
                                && let Ok(port) = rest.trim().parse::<u16>()
                            {
                                let _ = proxy.send_event(UserEvent::Listening(port));
                            } else if let Some(rest) = line.trim().strip_prefix("HEARTBEAT ") {
                                if let Ok(v) = serde_json::from_str::<Value>(rest) {
                                    let ev = UserEvent::Heartbeat {
                                        cpu_pct: v
                                            .get("cpuPct")
                                            .and_then(|x| x.as_f64())
                                            .unwrap_or(0.0),
                                        rss_mb: v
                                            .get("rssMb")
                                            .and_then(|x| x.as_f64())
                                            .unwrap_or(0.0),
                                        loop_delay_ms: v
                                            .get("loopDelayMs")
                                            .and_then(|x| x.as_f64())
                                            .unwrap_or(0.0),
                                        stage: v
                                            .get("stage")
                                            .and_then(|x| x.as_str())
                                            .unwrap_or("")
                                            .to_string(),
                                    };
                                    let _ = proxy.send_event(ev);
                                }
                            } else {
                                let _ = proxy.send_event(UserEvent::KernelStdoutLine(line));
                            }
                        }
                    });
                }
                if let Some(stderr) = child.stderr.take() {
                    let data_dir = self.paths.data_dir.clone();
                    std::thread::spawn(move || {
                        let log_file = data_dir.join("logs").join("kernel-console.log");
                        if let Some(parent) = log_file.parent() {
                            let _ = fs::create_dir_all(parent);
                        }
                        let reader = BufReader::new(stderr);
                        for line in reader.lines().map_while(Result::ok) {
                            if let Ok(mut f) =
                                OpenOptions::new().create(true).append(true).open(&log_file)
                            {
                                let _ = writeln!(f, "{line}");
                            }
                        }
                    });
                }
                lifecycle(
                    &self.paths.data_dir,
                    "kernel-spawned",
                    json!({"pid": pid, "exe": server_exe.to_string_lossy()}),
                );
                self.child = Some(child);
                self.ready = false;
                self.update_tooltip("启动中");
            }
            Err(err) => {
                lifecycle(
                    &self.paths.data_dir,
                    "kernel-spawn-failed",
                    json!({"error": err.to_string(), "exe": server_exe.to_string_lossy()}),
                );
                self.schedule_restart(false);
            }
        }
    }

    fn schedule_restart(&mut self, code_zero: bool) {
        if self.quitting {
            return;
        }
        if code_zero {
            self.crashes = 0;
            self.restart_at = Some(Instant::now() + Duration::from_millis(300));
            self.update_tooltip("内核重启中");
        } else if self.crashes < MAX_RESTARTS {
            self.crashes += 1;
            let delay = (1000u64 << self.crashes.saturating_sub(1).min(3)).min(8000);
            self.restart_at = Some(Instant::now() + Duration::from_millis(delay));
            self.update_tooltip("内核重启中");
        } else {
            lifecycle(
                &self.paths.data_dir,
                "kernel-give-up",
                json!({"crashes": self.crashes}),
            );
            self.update_tooltip("内核已停止");
        }
    }

    fn kill_kernel_tree(&mut self) {
        if let Some(mut child) = self.child.take() {
            let pid = child.id();
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                let _ = Command::new("taskkill")
                    .args(["/PID", &pid.to_string(), "/T", "/F"])
                    .creation_flags(0x0800_0000)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        self.child = None;
        self.ready = false;
        self.kernel_pid = 0;
    }

    /// 重启前自愈判定（仅当存在版本目录指针时生效）：连续 3 次起不来 → 回滚上一版。
    fn heal_before_restart(&mut self) -> bool {
        if !self.versioned {
            return false;
        }
        let decision = boot::prepare_boot(&self.paths.data_dir);
        if !decision.message.is_empty() {
            trace(&format!(
                "heal action={} id={:?} msg={}",
                decision.action, decision.id, decision.message
            ));
        }
        if decision.action == "rollback" {
            lifecycle(
                &self.paths.data_dir,
                "shell-heal-rollback",
                json!({"id": decision.id, "message": decision.message}),
            );
            self.update_tooltip(&format!(
                "已回滚到 {}",
                decision.id.clone().unwrap_or_default()
            ));
            notify_error(
                "ColaNasOs 服务端",
                &format!(
                    "新版本连续启动失败，已自动回滚到 {}。\n更新包与旧版本目录都保留着，排查后可在「设置 → 更新」里重试。",
                    decision.id.clone().unwrap_or_default()
                ),
            );
            true
        } else {
            false
        }
    }

    fn poll_kernel(&mut self) {
        let exit_code: Option<i32> = match self.child.as_mut() {
            Some(child) => match child.try_wait() {
                Ok(Some(status)) => Some(status.code().unwrap_or(-1)),
                Ok(None) => None,
                Err(_) => Some(-1),
            },
            None => None,
        };
        if let Some(code) = exit_code {
            self.child = None;
            self.ready = false;
            self.kernel_pid = 0;
            self.listening_at = None;
            lifecycle(&self.paths.data_dir, "kernel-exit", json!({"code": code}));
            let rolled = self.heal_before_restart();
            if code == 0 {
                self.crashes = 0;
                self.restart_at =
                    Some(Instant::now() + Duration::from_millis(if rolled { 500 } else { 300 }));
                self.update_tooltip("内核重启中");
            } else if rolled || self.crashes < MAX_RESTARTS {
                if rolled {
                    self.crashes = 0;
                } else {
                    self.crashes += 1;
                }
                // 对齐 TS electron/main.ts：指数退避 1s → 2s → 4s → 8s 封顶（回滚固定 500ms）
                let delay = if rolled {
                    500
                } else {
                    (1000u64 << self.crashes.saturating_sub(1).min(3)).min(8000)
                };
                self.restart_at = Some(Instant::now() + Duration::from_millis(delay));
                self.update_tooltip(if rolled {
                    "已回滚到上一版，正在重启"
                } else {
                    "内核重启中"
                });
            } else {
                lifecycle(
                    &self.paths.data_dir,
                    "kernel-give-up",
                    json!({"crashes": self.crashes}),
                );
                self.update_tooltip("内核已停止");
                notify_error(
                    "ColaNasOs 服务端",
                    &format!(
                        "内核连续退出 {} 次，已停止自动重启。\n诊断日志：{}",
                        self.crashes,
                        self.paths
                            .data_dir
                            .join("logs")
                            .join("kernel-console.log")
                            .display()
                    ),
                );
            }
        }
        // 稳定运行满 KERNEL_HEALTHY_SECS 秒才清零崩溃计数 / 给当前版本记健康，
        // 避免启动即崩的内核靠每次监听重置 crash 计数无限重启。
        if self.child.is_some()
            && let Some(since) = self.listening_at
            && since.elapsed() >= Duration::from_secs(KERNEL_HEALTHY_SECS)
        {
            self.crashes = 0;
            self.listening_at = None;
            if self.paths.active_version_dir().is_some()
                && let Some(id) = boot::current_pointer_id(&self.paths.data_dir)
            {
                boot::mark_healthy(&self.paths.data_dir, &id);
            }
            lifecycle(
                &self.paths.data_dir,
                "kernel-stable",
                json!({"uptimeSecs": KERNEL_HEALTHY_SECS}),
            );
            self.update_tooltip("运行中");
        }
        // 外壳心跳监督（5s 一次）：5 分钟无心跳（或 always 模式 CPU 持续 95%）→ 杀进程树重启
        if self.child.is_some()
            && !self.watchdog_gave_up
            && Instant::now().duration_since(self.last_supervisor_check) >= Duration::from_secs(5)
        {
            self.last_supervisor_check = Instant::now();
            let res = self.supervisor.check(epoch_ms());
            match res.action {
                supervisor::Action::Restart => {
                    lifecycle(
                        &self.paths.data_dir,
                        "shell-watchdog-restart",
                        json!({
                            "reason": res.reason,
                            "silentMs": res.silent_ms,
                            "restartsInWindow": res.restarts_in_window,
                        }),
                    );
                    self.crashes = 0;
                    let rolled = self.heal_before_restart();
                    self.kill_kernel_tree();
                    self.restart_at = Some(
                        Instant::now() + Duration::from_millis(if rolled { 500 } else { 300 }),
                    );
                    self.update_tooltip("内核心跳超时，重启中");
                }
                supervisor::Action::Giveup => {
                    self.watchdog_gave_up = true;
                    lifecycle(
                        &self.paths.data_dir,
                        "shell-watchdog-giveup",
                        json!({"reason": res.reason, "silentMs": res.silent_ms}),
                    );
                    self.update_tooltip("内核无响应，已停止自动重启");
                    notify_error(
                        "ColaNasOs 服务端",
                        "内核多次无响应，已停止自动重启（详见 watchdog.log）。",
                    );
                }
                supervisor::Action::None => {}
            }
        }
        if let Some(at) = self.restart_at
            && Instant::now() >= at
        {
            self.restart_at = None;
            self.start_kernel();
        }
        if self.pending_open
            && let Some(at) = self.pending_open_at
            && Instant::now().duration_since(at) >= Duration::from_millis(OPEN_DEFER_MS)
        {
            self.pending_open = false;
            self.pending_open_at = None;
            lifecycle(&self.paths.data_dir, "open-web-timeout", json!({}));
        }
    }

    fn open_web(&mut self) {
        if self.ready {
            let url = format!("http://127.0.0.1:{}/", self.port);
            open_url(&url);
            return;
        }
        if !self.pending_open {
            self.pending_open = true;
            self.pending_open_at = Some(Instant::now());
            trace("openWeb deferred: kernel not ready");
        }
    }

    fn on_listening(&mut self, port: u16) {
        self.port = port;
        self.ready = true;
        // 注意：这里不清零 crashes、不标健康——必须先稳定运行 KERNEL_HEALTHY_SECS 秒，
        // 否则「启动→监听→崩溃」会无限循环重启。
        self.listening_at = Some(Instant::now());
        lifecycle(
            &self.paths.data_dir,
            "kernel-listening",
            json!({"port": port}),
        );
        self.update_tooltip(&format!("http://127.0.0.1:{port}"));
        if self.pending_open {
            self.pending_open = false;
            self.pending_open_at = None;
            let url = format!("http://127.0.0.1:{port}/");
            open_url(&url);
        }
    }

    fn toggle_autostart(&mut self) {
        let enabled = !autostart_enabled(&self.paths.data_dir);
        set_autostart_enabled(&self.paths.data_dir, enabled);
        sync_autostart_registry(enabled);
        lifecycle(
            &self.paths.data_dir,
            "autostart-toggle",
            json!({"enabled": enabled}),
        );
        self.rebuild_menu();
    }

    fn shutdown_and_exit(&mut self, event_loop: &ActiveEventLoop) {
        if self.quitting {
            event_loop.exit();
            return;
        }
        self.quitting = true;
        trace("shutdown");
        sentinel::write_stop_flag(&self.paths.data_dir, std::process::id());
        if self.ready && !self.token.is_empty() {
            post_shutdown(self.port, &self.token);
        }
        if let Some(child) = self.child.as_mut() {
            let deadline = Instant::now() + Duration::from_secs(4);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) => {
                        if Instant::now() >= deadline {
                            let _ = child.kill();
                            let _ = child.wait();
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(80));
                    }
                    Err(_) => break,
                }
            }
        }
        self.child = None;
        self.ready = false;
        lifecycle(&self.paths.data_dir, "shell-exit", json!({"code": 0}));
        event_loop.exit();
    }
}

impl ApplicationHandler<UserEvent> for Shell {
    fn resumed(&mut self, _event_loop: &ActiveEventLoop) {}

    fn window_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _window_id: winit::window::WindowId,
        _event: winit::event::WindowEvent,
    ) {
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        self.ensure_started();
        match event {
            UserEvent::Listening(port) => self.on_listening(port),
            UserEvent::Heartbeat {
                cpu_pct,
                rss_mb,
                loop_delay_ms,
                stage,
            } => {
                self.supervisor.beat(
                    epoch_ms(),
                    supervisor::Metrics {
                        cpu_pct,
                        rss_mb,
                        loop_delay_ms,
                        stage,
                    },
                );
            }
            UserEvent::KernelStdoutLine(line) => {
                if !line.trim().is_empty() {
                    trace(&format!("kernel: {}", line.trim()));
                }
            }
            UserEvent::Menu(id) => match id.as_str() {
                MENU_OPEN => self.open_web(),
                MENU_AUTOSTART => self.toggle_autostart(),
                MENU_UPDATE => {
                    // 更新由内核/Web 设置页承接；这里把用户带到 Web 页面。
                    self.open_web();
                }
                MENU_QUIT => self.shutdown_and_exit(event_loop),
                _ => {}
            },
            UserEvent::Tray(tray_event) => match tray_event {
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
                | TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                } => self.open_web(),
                _ => {}
            },
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.ensure_started();
        self.poll_kernel();
        event_loop.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + Duration::from_millis(250),
        ));
    }
}

fn load_icon(path: &Path) -> Icon {
    if let Ok(img) = image::open(path) {
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        if let Ok(icon) = Icon::from_rgba(rgba.into_raw(), w, h) {
            return icon;
        }
    }
    // 兜底：纯色 32×32 图标，不让托盘创建因图标文件损坏而失败。
    let mut rgba = vec![0u8; 32 * 32 * 4];
    for chunk in rgba.as_chunks_mut::<4>().0 {
        chunk.copy_from_slice(&[0x2f, 0x6f, 0xed, 0xff]);
    }
    Icon::from_rgba(rgba, 32, 32)
        .unwrap_or_else(|_| Icon::from_rgba(vec![0u8; 4], 1, 1).expect("1x1 fallback icon"))
}

fn build_menu(autostart: bool) -> Menu {
    let menu = Menu::new();
    let _ = menu.append(&MenuItem::with_id(
        "version",
        format!("{APP_TITLE} v{VERSION}"),
        false,
        None,
    ));
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&MenuItem::with_id(MENU_OPEN, "打开 Web 页面", true, None));
    let _ = menu.append(&CheckMenuItem::with_id(
        MENU_AUTOSTART,
        "开机自动启动",
        true,
        autostart,
        None,
    ));
    let _ = menu.append(&MenuItem::with_id(
        MENU_UPDATE,
        "检查更新（打开 Web 页面）",
        true,
        None,
    ));
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&MenuItem::with_id(MENU_QUIT, "退出", true, None));
    menu
}

fn single_instance_name() -> String {
    if let Ok(v) = std::env::var("COLANAS_SINGLE_INSTANCE_NAME")
        && !v.trim().is_empty()
    {
        return v;
    }
    let mut name = "ColaNasOs".to_string();
    if let Ok(ud) = std::env::var("COLANAS_USER_DATA_DIR")
        && !ud.trim().is_empty()
    {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let mut h = DefaultHasher::new();
        ud.hash(&mut h);
        name.push_str(&format!("\u{5f}{:x}", h.finish()));
    }
    name
}

fn print_help() {
    println!(
        "{APP_TITLE} v{VERSION}\n\
         用法: ColaNasOs [--version] [--help]\n\
         环境变量: COLANAS_DATA_DIR / COLANAS_RESOURCES_DIR / COLANAS_RUST_SERVER_EXE / PORT / COLANAS_USER_DATA_DIR"
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("{APP_TITLE} v{VERSION}");
        return;
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        return;
    }
    if args.first().map(String::as_str) == Some("--sentinel") {
        let cfg = args.get(1).cloned().unwrap_or_default();
        sentinel::run_sentinel(&cfg);
        return;
    }

    let paths = ShellPaths::resolve();
    let _ = fs::create_dir_all(paths.data_dir.join("logs"));
    trace(&format!("boot pid={}", std::process::id()));
    lifecycle(
        &paths.data_dir,
        "shell-boot",
        json!({
            "packaged": !is_dev_binary(),
            "resourcesDir": paths.resources_dir.to_string_lossy(),
            "serverExe": paths.server_exe.to_string_lossy(),
        }),
    );

    let mutex_name = single_instance_name();
    let instance = match acquire_single_instance(&mutex_name) {
        Ok(v) => v,
        Err(err) => {
            lifecycle(
                &paths.data_dir,
                "single-instance-failed",
                json!({"error": err}),
            );
            eprintln!("[shell] single instance failed: {err}");
            std::process::exit(1);
        }
    };
    if instance.is_none() {
        trace("singleInstance=false");
        lifecycle(&paths.data_dir, "shell-second-instance", json!({}));
        // 已有实例：探活它的端口并直接打开 Web 页面；内核还没 listen 时最多等 10 秒。
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(port) = find_running_port(&paths.data_dir) {
                open_url(&format!("http://127.0.0.1:{port}/"));
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        return;
    }

    // 按 config.json#autostart 对账系统启动项（开发态不动注册表）
    let enabled = autostart_enabled(&paths.data_dir);
    if enabled {
        sync_autostart_registry(true);
    }

    // 外部哨兵（外壳异常消失时被拉起）+ 版本目录自愈链（移植 Electron kernel-host / versioned）
    match sentinel::spawn(&paths.data_dir, std::process::id(), 0) {
        Ok(pid) => lifecycle(
            &paths.data_dir,
            "shell-sentinel-spawned",
            json!({"sentinelPid": pid}),
        ),
        Err(err) => lifecycle(
            &paths.data_dir,
            "shell-sentinel-spawn-failed",
            json!({"error": err}),
        ),
    }
    let _ = boot::prune_versions(&paths.data_dir, 2);
    // 首装播种（Rust 版 seedIfNeeded）：无 versions/current.json 时把安装包内核播种成受管版本目录。
    // 开发态（target/debug 或 COLANAS_DEV_INSTANCE=1）不播种，避免开发二进制混进用户版本目录。
    if !is_dev_binary() {
        match boot::seed_if_needed(&paths.data_dir, &paths.server_exe, VERSION) {
            Ok(Some(id)) => lifecycle(&paths.data_dir, "shell-seed-version-dir", json!({"id": id})),
            Ok(None) => {}
            Err(err) => lifecycle(
                &paths.data_dir,
                "shell-seed-version-dir-failed",
                json!({"error": err}),
            ),
        }
    }
    match boot::prefer_installed_kernel(&paths.data_dir, &paths.server_exe, VERSION) {
        Ok(Some(id)) => {
            lifecycle(
                &paths.data_dir,
                "prefer-installed-kernel",
                json!({"id": id}),
            );
            trace(&format!("prefer-installed-kernel id={id}"));
        }
        Ok(None) => {}
        Err(err) => trace(&format!("prefer-installed-kernel failed: {err}")),
    }
    let decision = boot::prepare_boot(&paths.data_dir);
    trace(&format!(
        "boot={} id={:?} msg={}",
        decision.action, decision.id, decision.message
    ));
    lifecycle(
        &paths.data_dir,
        "boot-decision",
        json!({"action": decision.action, "id": decision.id, "message": decision.message}),
    );

    let event_loop: EventLoop<UserEvent> = match EventLoop::with_user_event().build() {
        Ok(el) => el,
        Err(err) => {
            lifecycle(
                &paths.data_dir,
                "event-loop-failed",
                json!({"error": err.to_string()}),
            );
            eprintln!("[shell] event loop failed: {err}");
            std::process::exit(1);
        }
    };
    let menu_proxy = event_loop.create_proxy();
    MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        let _ = menu_proxy.send_event(UserEvent::Menu(event.id.0.clone()));
    })));
    let tray_proxy = event_loop.create_proxy();
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        let _ = tray_proxy.send_event(UserEvent::Tray(event));
    }));

    let mut app = Shell::new(paths, event_loop.create_proxy());
    if let Err(err) = event_loop.run_app(&mut app) {
        lifecycle(
            &app.paths.data_dir,
            "event-loop-exit-error",
            json!({"error": err.to_string()}),
        );
    }
    drop(instance);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_hex_and_unique() {
        let a = generate_token();
        let b = generate_token();
        assert_eq!(a.len(), 48);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn autostart_config_roundtrip_preserves_other_fields() {
        let dir = std::env::temp_dir().join(format!("colanas-shell-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("config.json"),
            r#"{"version":1,"port":7790,"name":"x"}"#,
        )
        .unwrap();
        assert!(!autostart_enabled(&dir));
        set_autostart_enabled(&dir, true);
        assert!(autostart_enabled(&dir));
        let cfg = read_config(&dir);
        assert_eq!(cfg.get("port").and_then(Value::as_u64), Some(7790));
        assert_eq!(cfg.get("name").and_then(Value::as_str), Some("x"));
        set_autostart_enabled(&dir, false);
        assert!(!autostart_enabled(&dir));
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn run_registry_value_roundtrip() {
        let name = format!("ColaNasOs_Test_{}", std::process::id());
        set_run_value(&name, "\"C:\\test\\ColaNasOs.exe\"").unwrap();
        let out = Command::new("reg")
            .args([
                "query",
                "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run",
                "/v",
                &name,
            ])
            .output()
            .unwrap();
        assert!(out.status.success());
        assert!(String::from_utf8_lossy(&out.stdout).contains("ColaNasOs.exe"));
        delete_run_value(&name);
        let after = Command::new("reg")
            .args([
                "query",
                "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run",
                "/v",
                &name,
            ])
            .output()
            .unwrap();
        assert!(!after.status.success());
    }
}

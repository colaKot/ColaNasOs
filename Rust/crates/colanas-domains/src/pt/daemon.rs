#![allow(
    clippy::while_let_on_iterator,
    clippy::type_complexity,
    clippy::collapsible_if,
    clippy::explicit_into_iter_loop,
    clippy::needless_borrow,
    clippy::explicit_auto_deref
)]
//! 内置 transmission-daemon 管理。迁移自 `src/modules/pt/daemon.ts`。
//!
//! 定位：让「下载器」栏目开箱即用——不再要求用户自己装 transmission。
//! 约束：
//!  - 只监听 127.0.0.1 + 不开鉴权：外部访问一律经内核的 `/transmission/*` 代理；
//!  - 配置文件（`-g`）与下载目录（`-w`）都在 ColaNasOs 数据目录下，卸载即带走；
//!  - 崩了最多重启 3 次，之后把错误抛给上层，不无限重启刷日志；
//!  - detached + 不随内核退出（内核重启后复用同一 session，做种不中断）。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const MAX_RESTARTS: u32 = 3;
const DEFAULT_PEER_PORT: u16 = 51413;

#[derive(Debug, Clone, Default)]
pub struct DaemonOpts {
    pub data_dir: String,
    pub download_dir: String,
    pub port: Option<u16>,
    pub peer_port: Option<u16>,
    pub port_map: bool,
}

struct DaemonState {
    child_pid: u32,
    restarts: u32,
    last_error: String,
    current_port: u16,
    peer_port: u16,
    adopted_pid: u32,
    info_path: String,
    last_opts: DaemonOpts,
    /// 已确认 RPC 可用（本进程拉起或成功 adopt）；用于快速判「就绪」。
    ready: bool,
}

impl Default for DaemonState {
    fn default() -> Self {
        DaemonState {
            child_pid: 0,
            restarts: 0,
            last_error: String::new(),
            current_port: 0,
            peer_port: DEFAULT_PEER_PORT,
            adopted_pid: 0,
            info_path: String::new(),
            last_opts: DaemonOpts::default(),
            ready: false,
        }
    }
}

/// 后台是否正在拉起 daemon（单飞标志）。
static STARTING: AtomicBool = AtomicBool::new(false);

/// 后台任务结束（含 panic）时自动清 STARTING，避免标志卡死。
struct StartingGuard;
impl Drop for StartingGuard {
    fn drop(&mut self) {
        STARTING.store(false, Ordering::SeqCst);
    }
}

/// 当前是否有一次后台启动在进行（用于给请求方返回「启动中」提示）。
pub fn is_starting() -> bool {
    STARTING.load(Ordering::SeqCst) && !with_state(|s| s.ready && s.current_port != 0)
}

fn state() -> &'static Mutex<DaemonState> {
    static S: OnceLock<Mutex<DaemonState>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(DaemonState::default()))
}

fn start_lock() -> &'static tokio::sync::Mutex<()> {
    static L: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    L.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn with_state<T>(f: impl FnOnce(&mut DaemonState) -> T) -> T {
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    f(&mut g)
}

pub fn peer_port() -> u16 {
    with_state(|s| s.peer_port)
}

pub fn daemon_rpc_url() -> String {
    let port = with_state(|s| s.current_port);
    if port != 0 {
        format!("http://127.0.0.1:{port}/transmission/rpc")
    } else {
        String::new()
    }
}

pub struct DaemonStatus {
    pub running: bool,
    pub url: String,
    pub error: String,
}

pub fn daemon_status() -> DaemonStatus {
    with_state(|s| DaemonStatus {
        running: s.child_pid != 0,
        url: if s.current_port != 0 {
            format!("http://127.0.0.1:{}/transmission/rpc", s.current_port)
        } else {
            String::new()
        },
        error: s.last_error.clone(),
    })
}

/// 找内置二进制：env → 仓库 vendor → exe 附近；都没有则回空（退化为探测外部 daemon）
pub fn daemon_bin_path() -> String {
    let name = "transmission-daemon.exe";
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(env_dir) = std::env::var("COLANAS_TRANSMISSION_BIN_DIR")
        && !env_dir.is_empty()
    {
        roots.push(PathBuf::from(env_dir));
    }
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd.join("vendor").join("transmission-win"));
        roots.push(cwd.join("..").join("vendor").join("transmission-win"));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        roots.push(dir.join("vendor").join("transmission-win"));
        roots.push(
            dir.join("..")
                .join("..")
                .join("..")
                .join("vendor")
                .join("transmission-win"),
        );
    }
    for root in roots {
        let file = root.join(name);
        if file.exists() {
            return file.to_string_lossy().to_string();
        }
    }
    String::new()
}

#[derive(Debug, Clone, Default)]
struct DaemonInfo {
    pid: u32,
    port: u16,
}

fn write_daemon_info(pid: u32, port: u16) {
    let info_path = with_state(|s| s.info_path.clone());
    if info_path.is_empty() {
        return;
    }
    let p = Path::new(&info_path);
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let body = format!("{{\"pid\":{pid},\"port\":{port}}}");
    let _ = std::fs::write(p, body);
}

fn read_daemon_info() -> Option<DaemonInfo> {
    let info_path = with_state(|s| s.info_path.clone());
    if info_path.is_empty() {
        return None;
    }
    let raw = std::fs::read_to_string(&info_path).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let pid = v.get("pid").and_then(|p| p.as_f64()).unwrap_or(0.0) as u32;
    if pid == 0 {
        return None;
    }
    let port = v.get("port").and_then(|p| p.as_f64()).unwrap_or(0.0) as u16;
    Some(DaemonInfo { pid, port })
}

fn clear_daemon_info() {
    let info_path = with_state(|s| s.info_path.clone());
    if info_path.is_empty() {
        return;
    }
    let _ = std::fs::remove_file(info_path);
}

/// 端口上正在 LISTENING 的进程 pid（Windows netstat）
fn pid_on_port(port: u16) -> u32 {
    if port == 0 {
        return 0;
    }
    #[cfg(windows)]
    {
        let needle = format!(":{port}");
        let Ok(out) = Command::new("netstat").args(["-ano", "-p", "TCP"]).output() else {
            return 0;
        };
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines() {
            if !line.to_ascii_uppercase().contains("LISTENING") {
                continue;
            }
            // 端口要带边界：`:9091` 不能误命中 `:19091` / `:29091`
            let bound = line.match_indices(&needle).any(|(i, _)| {
                let after = &line[i + needle.len()..];
                after.is_empty()
                    || after
                        .chars()
                        .next()
                        .map(|c| c.is_whitespace())
                        .unwrap_or(false)
            });
            if !bound {
                continue;
            }
            let parts: Vec<&str> = line.split_whitespace().collect();
            if let Some(last) = parts.last()
                && let Ok(pid) = last.parse::<u32>()
                && pid > 0
            {
                return pid;
            }
        }
        0
    }
    #[cfg(not(windows))]
    {
        let _ = port;
        0
    }
}

fn post_session_get_sync(
    url: &str,
    timeout_ms: u64,
    session_id: Option<&str>,
) -> Option<(u16, Option<String>, String)> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_millis(timeout_ms))
        .build();
    let mut req = agent.post(url).set("content-type", "application/json");
    if let Some(sid) = session_id {
        req = req.set("x-transmission-session-id", sid);
    }
    let res = req.send_string(r#"{"method":"session-get"}"#);
    match res {
        Ok(resp) => {
            let status = resp.status();
            let sid = resp
                .header("x-transmission-session-id")
                .map(|s| s.to_string());
            let text = resp.into_string().unwrap_or_default();
            Some((status, sid, text))
        }
        Err(ureq::Error::Status(status, resp)) => {
            let sid = resp
                .header("x-transmission-session-id")
                .map(|s| s.to_string());
            let text = resp.into_string().unwrap_or_default();
            Some((status, sid, text))
        }
        Err(_) => None,
    }
}

/// 端口上的 transmission 是不是「我们拉起来的」：问它自己的 config-dir
fn is_our_instance_sync(port: u16) -> bool {
    let info_path = with_state(|s| s.info_path.clone());
    if port == 0 || info_path.is_empty() {
        return false;
    }
    let want = Path::new(&info_path)
        .parent()
        .map(|p| p.to_string_lossy().replace('\\', "/").to_lowercase())
        .unwrap_or_default();
    let url = format!("http://127.0.0.1:{port}/transmission/rpc");
    let mut sid: Option<String> = None;
    for _ in 0..2 {
        let Some((status, new_sid, text)) = post_session_get_sync(&url, 5000, sid.as_deref())
        else {
            return false;
        };
        if status == 409
            && let Some(s) = new_sid
        {
            sid = Some(s);
            continue;
        }
        let Ok(j) = serde_json::from_str::<serde_json::Value>(&text) else {
            return false;
        };
        let got = j
            .pointer("/arguments/config-dir")
            .map(|v| match v {
                serde_json::Value::String(s) => s.clone(),
                other => colanas_core::json_util::js_string(Some(other)),
            })
            .unwrap_or_default()
            .replace('\\', "/")
            .to_lowercase();
        let got = if got == "undefined" {
            String::new()
        } else {
            got
        };
        return !got.is_empty() && got == want;
    }
    false
}

async fn is_our_instance(port: u16) -> bool {
    tokio::task::spawn_blocking(move || is_our_instance_sync(port))
        .await
        .unwrap_or(false)
}

async fn probe(url: String, timeout_ms: u64) -> bool {
    tokio::task::spawn_blocking(
        move || match post_session_get_sync(&url, timeout_ms, None) {
            Some((status, _, _)) => status == 200 || status == 409,
            None => false,
        },
    )
    .await
    .unwrap_or(false)
}

async fn pick_port(preferred: u16) -> u16 {
    for port in [preferred, 19091, 29091, 39091] {
        let url = format!("http://127.0.0.1:{port}/transmission/rpc");
        if probe(url, 800).await {
            with_state(|s| s.current_port = port);
            return port;
        }
    }
    preferred
}

/// 会话级「做种优先」配置（失败只吞掉，不影响下载/做种本身）
async fn apply_seed_profile(url: &str, peer_port: u16, port_map: bool) {
    let payload = serde_json::json!({
        "method": "session-set",
        "arguments": {
            "peer-port": peer_port,
            "peer-port-random-on-start": false,
            "port-forwarding-enabled": port_map,
            "seed-queue-enabled": false,
            "idle-seeding-limit-enabled": false,
            "start-added-torrents": true,
        }
    });
    let body_text = serde_json::to_string(&payload).unwrap_or_default();
    let url_c = url.to_string();
    let _ = tokio::task::spawn_blocking(move || {
        let mut sid: Option<String> = None;
        for _ in 0..2 {
            let agent = ureq::AgentBuilder::new()
                .timeout(Duration::from_secs(5))
                .build();
            let mut req = agent.post(&url_c).set("content-type", "application/json");
            if let Some(s) = &sid {
                req = req.set("x-transmission-session-id", s);
            }
            let res = req.send_string(&body_text);
            match res {
                Ok(_) => return,
                Err(ureq::Error::Status(409, resp)) => {
                    if let Some(s) = resp.header("x-transmission-session-id") {
                        sid = Some(s.to_string());
                        continue;
                    }
                    return;
                }
                Err(_) => return,
            }
        }
    })
    .await;
}

fn read_log_tail(log_file: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(log_file) else {
        return String::new();
    };
    let chars: Vec<char> = text.chars().collect();
    let start = chars.len().saturating_sub(400);
    let tail: String = chars[start..].iter().collect();
    tail.trim().to_string()
}

fn kill_pid(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_TERMINATE, TerminateProcess,
        };
        unsafe {
            let h = OpenProcess(PROCESS_TERMINATE | PROCESS_QUERY_INFORMATION, 0, pid);
            if !h.is_null() {
                TerminateProcess(h, 1);
                CloseHandle(h);
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .output();
    }
}

/// 确保内置 daemon 在跑（阻塞等待启动完成）；返回 RPC 地址（失败返回 None）。
/// 后台任务 / 非轮询接口用这个，保持原来「首次调用顺便把 daemon 拉起来再继续」的语义。
pub async fn ensure_daemon(opts: DaemonOpts) -> Option<String> {
    if with_state(|s| s.ready && s.current_port != 0) {
        return Some(daemon_rpc_url());
    }
    let _guard = start_lock().lock().await;
    if with_state(|s| s.ready && s.current_port != 0) {
        return Some(daemon_rpc_url());
    }
    ensure_daemon_locked(opts).await
}

/// 非阻塞版：只触发一次后台启动并立即返回 None（就绪时直接给 RPC 地址）。
///
/// 内核刚起（或 daemon 刚退出）时，首次打开 PT 页会同时打来 `/pt/torrents`、`/net`、`/peers`
/// 三个请求；daemon 冷启动实测要 8~10s（加载种子/建会话），之前它们都卡在 `start_lock` 上
/// 等启动完成（日志 8.6~12.8s）。轮询型接口改用这个：立刻返回「启动中」提示，
/// 前端本来每 5s 轮询一次，就绪后自然接上。
pub async fn ensure_daemon_now(opts: DaemonOpts) -> Option<String> {
    if with_state(|s| s.ready && s.current_port != 0) {
        return Some(daemon_rpc_url());
    }
    if !STARTING.swap(true, Ordering::SeqCst) {
        let spawned = match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn(async move {
                    let _reset = StartingGuard;
                    let _guard = start_lock().lock().await;
                    let already = with_state(|s| s.ready && s.current_port != 0);
                    if !already {
                        let _ = ensure_daemon_locked(opts).await;
                    }
                });
                true
            }
            Err(_) => false,
        };
        if !spawned {
            STARTING.store(false, Ordering::SeqCst);
        }
    }
    None
}

async fn ensure_daemon_locked(opts: DaemonOpts) -> Option<String> {
    with_state(|s| {
        s.last_opts = opts.clone();
        if let Some(pp) = opts.peer_port
            && pp > 0
        {
            s.peer_port = pp;
        }
    });
    let bin = daemon_bin_path();
    let config_dir = Path::new(&opts.data_dir).join("transmission");
    let info_path = config_dir.join("daemon.json").to_string_lossy().to_string();
    with_state(|s| s.info_path = info_path.clone());
    let preferred = opts.port.unwrap_or(9091);
    let port = pick_port(preferred).await;
    let port_url = format!("http://127.0.0.1:{port}/transmission/rpc");
    let cur_port = with_state(|s| s.current_port);
    if cur_port != 0 && probe(port_url.clone(), 800).await {
        let has_child = with_state(|s| s.child_pid != 0);
        if !has_child {
            if is_our_instance(port).await {
                let pid = pid_on_port(port);
                with_state(|s| s.adopted_pid = pid);
                if pid != 0 {
                    let _ = tokio::task::spawn_blocking(move || write_daemon_info(pid, port)).await;
                }
                let pp = peer_port();
                apply_seed_profile(&port_url, pp, opts.port_map).await;
            } else {
                with_state(|s| s.adopted_pid = 0);
            }
            with_state(|s| s.ready = true);
            return Some(port_url);
        }
    }
    if bin.is_empty() {
        with_state(|s| s.last_error = "没找到内置 transmission-daemon 二进制".to_string());
        return None;
    }
    let _ = tokio::fs::create_dir_all(&config_dir).await;
    let _ = tokio::fs::create_dir_all(&opts.download_dir).await;

    let mut args: Vec<String> = vec![
        "-f".into(),
        "-g".into(),
        config_dir.to_string_lossy().to_string(),
        "-w".into(),
        opts.download_dir.clone(),
        "-p".into(),
        port.to_string(),
        "-r".into(),
        "127.0.0.1".into(),
        "-T".into(),
    ];
    if !opts.port_map {
        args.push("--no-portmap".into());
    }
    let log_file = config_dir.join("daemon.log");
    let log_file_c = log_file.clone();
    let (log_stdout, log_stderr) = tokio::task::spawn_blocking(move || {
        let out = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_file_c)
            .ok();
        let err = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_file_c)
            .ok();
        (out, err)
    })
    .await
    .unwrap_or((None, None));
    let mut cmd = Command::new(&bin);
    cmd.args(&args)
        .current_dir(Path::new(&bin).parent().unwrap_or_else(|| Path::new(".")));
    cmd.stdin(Stdio::null());
    match log_stdout {
        Some(f) => {
            cmd.stdout(Stdio::from(f));
        }
        None => {
            cmd.stdout(Stdio::null());
        }
    }
    match log_stderr {
        Some(f) => {
            cmd.stderr(Stdio::from(f));
        }
        None => {
            cmd.stderr(Stdio::null());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP（对齐 Node detached: true）
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            with_state(|s| s.last_error = format!("daemon 启动失败：{e}"));
            return None;
        }
    };
    let pid = child.id();
    with_state(|s| {
        s.child_pid = pid;
        s.current_port = port;
        s.adopted_pid = 0;
        s.last_error = String::new();
    });
    if pid != 0 {
        let _ = tokio::task::spawn_blocking(move || write_daemon_info(pid, port)).await;
    }

    // 监控退出：有限次重启（与 TS proc.on('exit') 对齐）
    let log_file_c = log_file.clone();
    let handle = tokio::runtime::Handle::try_current().ok();
    let saved_opts = opts.clone();
    let _ = std::thread::Builder::new()
        .name("pt-daemon-monitor".into())
        .spawn(move || {
            let status = child.wait();
            let code = status.ok().and_then(|s| s.code()).unwrap_or(0);
            let should_restart = {
                let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
                if s.child_pid == pid {
                    s.child_pid = 0;
                    s.ready = false;
                }
                if code != 0 {
                    s.last_error = format!(
                        "daemon 退出（code {}）：{}",
                        code,
                        read_log_tail(&log_file_c)
                    );
                }
                if code != 0 && s.restarts < MAX_RESTARTS {
                    s.restarts += 1;
                    s.current_port = 0;
                    true
                } else {
                    false
                }
            };
            if should_restart && let Some(h) = handle {
                let _ = std::thread::Builder::new()
                    .name("pt-daemon-restart".into())
                    .spawn(move || {
                        let _ = h.block_on(ensure_daemon(saved_opts));
                    });
            }
        });

    // 等它把 RPC 端口开起来
    for _ in 0..40 {
        if probe(port_url.clone(), 800).await {
            let pp = peer_port();
            apply_seed_profile(&port_url, pp, opts.port_map).await;
            with_state(|s| s.ready = true);
            return Some(port_url);
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let log_c = log_file.clone();
    let tail = tokio::task::spawn_blocking(move || read_log_tail(&log_c))
        .await
        .unwrap_or_default();
    with_state(|s| {
        if s.last_error.is_empty() {
            s.last_error = if !tail.is_empty() {
                tail
            } else {
                "daemon 起来了但 RPC 没响应".to_string()
            };
        }
    });
    None
}

/// 停止本进程 spawn 的 daemon
pub fn stop_daemon() {
    let pid = with_state(|s| s.child_pid);
    if pid == 0 {
        return;
    }
    kill_pid(pid);
    with_state(|s| {
        s.child_pid = 0;
        s.current_port = 0;
        s.adopted_pid = 0;
        s.ready = false;
    });
    clear_daemon_info();
}

/// 优雅停止：先让所有活动种子停下来（发 event=stopped），再杀进程
pub async fn stop_daemon_gracefully() {
    let info = tokio::task::spawn_blocking(read_daemon_info)
        .await
        .unwrap_or(None);
    let (cur_port, child_pid, adopted_pid) =
        with_state(|s| (s.current_port, s.child_pid, s.adopted_pid));
    let port = if cur_port != 0 {
        cur_port
    } else {
        info.as_ref().map(|i| i.port).unwrap_or(0)
    };
    let reused_pid = if port != 0 { pid_on_port(port) } else { 0 };
    let confirmed = if reused_pid != 0
        && (adopted_pid == reused_pid || info.as_ref().map(|i| i.pid) == Some(reused_pid))
    {
        reused_pid
    } else {
        0
    };
    let pid = if child_pid != 0 { child_pid } else { confirmed };
    let url = {
        let u = daemon_rpc_url();
        if !u.is_empty() {
            u
        } else if port != 0 {
            format!("http://127.0.0.1:{port}/transmission/rpc")
        } else {
            String::new()
        }
    };
    if url.is_empty() && pid == 0 {
        return;
    }
    if !url.is_empty() {
        let cfg = crate::pt::transmission::TransmissionConfig {
            url: url.clone(),
            username: None,
            password: None,
        };
        let list = crate::pt::transmission::torrent_list(&cfg, None).await;
        let ids: Vec<String> = list
            .items
            .iter()
            .filter(|t| t.status != 0.0)
            .map(|t| {
                if t.id.fract() == 0.0 {
                    format!("{}", t.id as i64)
                } else {
                    format!("{}", t.id)
                }
            })
            .collect();
        if !ids.is_empty() {
            let _ = crate::pt::transmission::torrent_action(&cfg, "stop", &ids, None, false).await;
        }
        tokio::time::sleep(Duration::from_millis(1500)).await;
    }
    if child_pid != 0 {
        stop_daemon();
        return;
    }
    if pid != 0 {
        kill_pid(pid);
    }
    with_state(|s| {
        s.adopted_pid = 0;
        s.current_port = 0;
        s.ready = false;
    });
    clear_daemon_info();
}

/// 官方 / 中文 Web UI 的静态目录；没装时返回空串
pub fn transmission_web_dir() -> String {
    let mut candidates: Vec<String> = Vec::new();
    if let Ok(env_dir) = std::env::var("COLANAS_TRANSMISSION_WEB_DIR")
        && !env_dir.is_empty()
    {
        candidates.push(env_dir);
    }
    let mut push_roots = |base: &Path| {
        candidates.push(
            base.join("vendor")
                .join("transmission-web-control")
                .to_string_lossy()
                .to_string(),
        );
        candidates.push(
            base.join("vendor")
                .join("transmission-web")
                .to_string_lossy()
                .to_string(),
        );
    };
    if let Ok(cwd) = std::env::current_dir() {
        push_roots(&cwd);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        push_roots(&dir.join("..").join("..").join(".."));
    }
    for dir in candidates {
        if Path::new(&dir).join("index.html").exists() {
            return dir;
        }
    }
    String::new()
}

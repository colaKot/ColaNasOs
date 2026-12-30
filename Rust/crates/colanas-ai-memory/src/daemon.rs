//! ai-memory sidecar 守护（对齐 `pt/daemon.rs` 的内置 Transmission 模式）：
//! 二进制定位 → 数据目录/初始化 → 端口挑选/接管 → detached 启动 → 健康检查 → 崩了最多重启 3 次 → 日志尾部。
//!
//! 只绑 `127.0.0.1`，不对外；root bearer token 只从这里读进内存给代理用。

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use colanas_http::state::KernelState;
use serde_json::{Value, json};

use crate::config::{self, AiMemoryConfig};

pub const DEFAULT_PORT: u16 = 49374;
const MAX_RESTARTS: u32 = 3;
const HEALTH_TIMEOUT_MS: u64 = 800;

#[derive(Default)]
struct DaemonState {
    child_pid: u32,
    adopted_pid: u32,
    port: u16,
    restarts: u32,
    last_error: String,
    version: String,
}

fn states() -> &'static Mutex<HashMap<String, Arc<Mutex<DaemonState>>>> {
    static STATES: OnceLock<Mutex<HashMap<String, Arc<Mutex<DaemonState>>>>> = OnceLock::new();
    STATES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn state_for(dir: &Path) -> Arc<Mutex<DaemonState>> {
    let key = dir.to_string_lossy().to_lowercase();
    let mut map = states().lock().unwrap_or_else(|e| e.into_inner());
    map.entry(key)
        .or_insert_with(|| Arc::new(Mutex::new(DaemonState::default())))
        .clone()
}

fn lock(st: &Mutex<DaemonState>) -> MutexGuard<'_, DaemonState> {
    st.lock().unwrap_or_else(|e| e.into_inner())
}

fn start_lock() -> &'static Mutex<()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}

pub fn data_dir(state: &KernelState) -> PathBuf {
    state.data_dir.join("ai-memory")
}

/// 找 ai-memory 二进制：env 指定 → shell 注入的 resources/ai-memory → exe 同级 → 仓库 vendor。
pub fn binary_path() -> Option<PathBuf> {
    if let Ok(v) = std::env::var("COLANAS_AI_MEMORY_BIN")
        && !v.is_empty()
    {
        let p = PathBuf::from(v);
        if p.is_file() {
            return Some(p);
        }
    }
    let name = if cfg!(windows) {
        "ai-memory.exe"
    } else {
        "ai-memory"
    };
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(dir) = std::env::var("COLANAS_AI_MEMORY_BIN_DIR")
        && !dir.is_empty()
    {
        roots.push(PathBuf::from(dir));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        roots.push(dir.join("resources").join("ai-memory"));
        roots.push(dir.join("ai-memory"));
        roots.push(dir.join("vendor").join("ai-memory-win"));
        roots.push(
            dir.join("..")
                .join("..")
                .join("..")
                .join("vendor")
                .join("ai-memory-win"),
        );
    }
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd.join("vendor").join("ai-memory-win"));
        roots.push(cwd.join("..").join("vendor").join("ai-memory-win"));
        roots.push(
            cwd.join("Rust")
                .join("..")
                .join("vendor")
                .join("ai-memory-win"),
        );
    }
    for root in roots {
        let p = root.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// 从二进制同目录的 `VERSION` 文件读版本（`ai-memory 3.8.4` → `3.8.4`）。
pub fn version_of(bin: &Path) -> String {
    let Some(dir) = bin.parent() else {
        return String::new();
    };
    let Ok(text) = fs::read_to_string(dir.join("VERSION")) else {
        return String::new();
    };
    let first = text.lines().next().unwrap_or("");
    first.split_whitespace().nth(1).unwrap_or("").to_string()
}

pub fn token_path(dir: &Path) -> PathBuf {
    dir.join("auth-tokens").join("default")
}

pub fn read_token(dir: &Path) -> Option<String> {
    let t = fs::read_to_string(token_path(dir)).ok()?.trim().to_string();
    if t.is_empty() { None } else { Some(t) }
}

fn info_path(dir: &Path) -> PathBuf {
    dir.join("daemon.json")
}

pub fn read_info(dir: &Path) -> Option<(u32, u16)> {
    let raw = fs::read_to_string(info_path(dir)).ok()?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    let pid = v.get("pid").and_then(Value::as_u64).unwrap_or(0) as u32;
    let port = v.get("port").and_then(Value::as_u64).unwrap_or(0) as u16;
    if pid == 0 || port == 0 {
        None
    } else {
        Some((pid, port))
    }
}

fn write_info(dir: &Path, pid: u32, port: u16) {
    let _ = fs::create_dir_all(dir);
    let body = json!({"pid": pid, "port": port, "ts": now_secs()});
    let _ = fs::write(info_path(dir), body.to_string());
}

fn clear_info(dir: &Path) {
    let _ = fs::remove_file(info_path(dir));
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn probe_health(port: u16) -> bool {
    if port == 0 {
        return false;
    }
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_millis(HEALTH_TIMEOUT_MS))
        .build();
    match agent
        .get(&format!("http://127.0.0.1:{port}/healthz"))
        .call()
    {
        Ok(r) => r.status() == 200,
        Err(_) => false,
    }
}

fn port_free(port: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
}

fn tail_bytes(path: &Path, max: usize) -> String {
    let Ok(mut f) = fs::File::open(path) else {
        return String::new();
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(max as u64);
    let _ = f.seek(SeekFrom::Start(start));
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).trim().to_string()
}

fn tail_log(dir: &Path) -> String {
    let p = dir.join("logs").join("sidecar.log");
    let t = tail_bytes(&p, 900);
    if !t.is_empty() {
        return t;
    }
    // 退路：sidecar 自己写的 logs/ai-memory.log* 里最新的一个
    let logs = dir.join("logs");
    let Ok(rd) = fs::read_dir(&logs) else {
        return String::new();
    };
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    for e in rd.flatten() {
        let p = e.path();
        if p.is_file()
            && let Ok(m) = e.metadata()
            && let Ok(t) = m.modified()
            && newest.as_ref().map(|(nt, _)| t > *nt).unwrap_or(true)
        {
            newest = Some((t, p));
        }
    }
    newest.map(|(_, p)| tail_bytes(&p, 900)).unwrap_or_default()
}

/// 初始化数据目录（只 `init`，绝不 `setup`——`setup` 会装系统服务并给本机 agent 接线）。
fn ensure_initialized(dir: &Path, bin: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("创建数据目录失败：{e}"))?;
    let config_exists = dir.join("config.toml").is_file();
    let token_exists = token_path(dir).is_file();
    if !config_exists || !token_exists {
        let out = Command::new(bin)
            .args(["init", "--data-dir"])
            .arg(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("ai-memory init 启动失败：{e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!(
                "ai-memory init 失败（{}）：{}",
                out.status.code().unwrap_or(-1),
                err.lines().last().unwrap_or("")
            ));
        }
    }
    if !token_path(dir).is_file() {
        let out = Command::new(bin)
            .arg("generate-auth-token")
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("generate-auth-token 启动失败：{e}"))?;
        if !out.status.success() {
            return Err("生成 ai-memory root token 失败".to_string());
        }
        let tok = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if tok.is_empty() {
            return Err("生成 ai-memory root token 为空".to_string());
        }
        if let Some(parent) = token_path(dir).parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建 auth-tokens 失败：{e}"))?;
        }
        fs::write(token_path(dir), &tok).map_err(|e| format!("写入 root token 失败：{e}"))?;
    }
    Ok(())
}

fn apply_env(cmd: &mut Command, cfg: &AiMemoryConfig) {
    // 默认不下载本地 embedding 模型（约 87MB，首次启动会联网）；开启语义检索时才切 local。
    if cfg.embedding_model == "none" {
        cmd.env("AI_MEMORY_EMBEDDING_PROVIDER", "none");
    } else {
        cmd.env("AI_MEMORY_EMBEDDING_PROVIDER", "local");
        cmd.env("AI_MEMORY_EMBEDDING_MODEL", &cfg.embedding_model);
    }
    if cfg.llm_provider == "openai-compat" {
        cmd.env("AI_MEMORY_LLM_PROVIDER", "openai-compat");
        if !cfg.llm_base_url.is_empty() {
            cmd.env("AI_MEMORY_LLM_BASE_URL", &cfg.llm_base_url);
        }
        if !cfg.llm_model.is_empty() {
            cmd.env("AI_MEMORY_LLM_MODEL", &cfg.llm_model);
        }
        if !cfg.llm_api_key.is_empty() {
            cmd.env("LLM_API_KEY", &cfg.llm_api_key);
        }
    }
}

fn spawn_process(dir: &Path, cfg: &AiMemoryConfig, bin: &Path, port: u16) -> Result<Child, String> {
    let logs = dir.join("logs");
    fs::create_dir_all(&logs).map_err(|e| format!("创建 logs 目录失败：{e}"))?;
    let log_path = logs.join("sidecar.log");
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| format!("打开 sidecar 日志失败：{e}"))?;
    let log2 = log
        .try_clone()
        .map_err(|e| format!("复制日志句柄失败：{e}"))?;
    let addr = format!("127.0.0.1:{port}");
    let mut cmd = Command::new(bin);
    cmd.arg("--data-dir")
        .arg(dir)
        .args([
            "serve",
            "--transport",
            "http",
            "--bind",
            &addr,
            "--enable-web",
        ])
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log2));
    apply_env(&mut cmd, cfg);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP：内核重启不杀 sidecar，下次启动接管
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    cmd.spawn().map_err(|e| format!("sidecar 启动失败：{e}"))
}

fn kill_pid(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F", "/T"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// 若 `daemon.json` 记录的实例还健康，就接管它（内核重启后复用，不重复起进程）。
fn try_adopt(st: &Arc<Mutex<DaemonState>>, dir: &Path, bin: Option<&Path>) -> bool {
    let Some((pid, port)) = read_info(dir) else {
        return false;
    };
    if !probe_health(port) {
        clear_info(dir);
        return false;
    }
    let mut s = lock(st);
    s.port = port;
    s.adopted_pid = pid;
    s.child_pid = 0;
    s.last_error.clear();
    if s.version.is_empty()
        && let Some(b) = bin
    {
        s.version = version_of(b);
    }
    true
}

fn monitor_child(
    mut child: Child,
    pid: u32,
    st: Arc<Mutex<DaemonState>>,
    dir: PathBuf,
    cfg: AiMemoryConfig,
    bin: PathBuf,
) {
    let _ = std::thread::Builder::new()
        .name("ai-memory-monitor".into())
        .spawn(move || {
            let status = child.wait();
            let code = status.ok().and_then(|s| s.code()).unwrap_or(0);
            let should_restart = {
                let mut s = lock(&st);
                if s.child_pid == pid {
                    s.child_pid = 0;
                }
                s.port = 0;
                s.adopted_pid = 0;
                clear_info(&dir);
                if code != 0 {
                    let tail = tail_log(&dir);
                    let last = tail.lines().last().unwrap_or("").to_string();
                    s.last_error = format!("sidecar 退出（code {code}）：{last}");
                }
                if code != 0 && s.restarts < MAX_RESTARTS {
                    s.restarts += 1;
                    true
                } else {
                    false
                }
            };
            if should_restart {
                std::thread::sleep(Duration::from_millis(1500));
                let _guard = start_lock().lock().unwrap_or_else(|e| e.into_inner());
                let _ = ensure_running_locked(&st, &dir, &cfg, &bin);
            }
        });
}

fn ensure_running_locked(
    st: &Arc<Mutex<DaemonState>>,
    dir: &Path,
    cfg: &AiMemoryConfig,
    bin: &Path,
) -> Result<u16, String> {
    // 1) 已在跑且健康
    {
        let s = lock(st);
        if s.port != 0 && probe_health(s.port) {
            return Ok(s.port);
        }
    }
    // 2) 可接管
    if try_adopt(st, dir, Some(bin)) {
        let s = lock(st);
        return Ok(s.port);
    }
    // 3) 选端口
    let mut chosen: Option<u16> = None;
    for p in [
        cfg.port,
        cfg.port.saturating_add(1),
        cfg.port.saturating_add(2),
    ] {
        if probe_health(p) {
            continue;
        }
        if port_free(p) {
            chosen = Some(p);
            break;
        }
    }
    let Some(port) = chosen else {
        let msg = format!("没有可用端口（尝试 {} 起 3 个）", cfg.port);
        lock(st).last_error = msg.clone();
        return Err(msg);
    };
    ensure_initialized(dir, bin)?;
    let child = spawn_process(dir, cfg, bin, port)?;
    let pid = child.id();
    {
        let mut s = lock(st);
        s.child_pid = pid;
        s.adopted_pid = 0;
        s.port = port;
        s.last_error.clear();
        s.version = version_of(bin);
    }
    write_info(dir, pid, port);
    monitor_child(
        child,
        pid,
        st.clone(),
        dir.to_path_buf(),
        cfg.clone(),
        bin.to_path_buf(),
    );

    for _ in 0..50 {
        if probe_health(port) {
            return Ok(port);
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    let tail = tail_log(dir);
    let last = tail.lines().last().unwrap_or("").to_string();
    let msg = if last.is_empty() {
        "sidecar 起来了但 /healthz 没响应".to_string()
    } else {
        last
    };
    {
        let mut s = lock(st);
        s.last_error = msg.clone();
        s.port = 0;
        s.child_pid = 0;
    }
    Err(msg)
}

/// 确保 sidecar 在跑；返回端口。
pub fn ensure_started(state: &Arc<KernelState>) -> Result<u16, String> {
    let cfg = config::load(state);
    if !cfg.enabled {
        return Err("AI 记忆已停用".to_string());
    }
    let dir = data_dir(state);
    let Some(bin) = binary_path() else {
        let st = state_for(&dir);
        lock(&st).last_error = "未找到 ai-memory 可执行文件".to_string();
        return Err("未找到 ai-memory 可执行文件".to_string());
    };
    let st = state_for(&dir);
    {
        let s = lock(&st);
        if s.port != 0 && probe_health(s.port) {
            return Ok(s.port);
        }
    }
    if try_adopt(&st, &dir, Some(&bin)) {
        return Ok(lock(&st).port);
    }
    let _guard = start_lock().lock().unwrap_or_else(|e| e.into_inner());
    ensure_running_locked(&st, &dir, &cfg, &bin)
}

/// 停掉 sidecar（手动停止 / 重启用）。
pub fn stop(state: &Arc<KernelState>) {
    let dir = data_dir(state);
    let st = state_for(&dir);
    let (child_pid, adopted_pid) = {
        let s = lock(&st);
        (s.child_pid, s.adopted_pid)
    };
    let info_pid = read_info(&dir).map(|(p, _)| p).unwrap_or(0);
    let pid = if child_pid != 0 {
        child_pid
    } else if adopted_pid != 0 {
        adopted_pid
    } else {
        info_pid
    };
    kill_pid(pid);
    clear_info(&dir);
    let mut s = lock(&st);
    s.child_pid = 0;
    s.adopted_pid = 0;
    s.port = 0;
    s.last_error.clear();
}

/// 重启 sidecar（若配置里已停用则只停）。
pub fn restart(state: &Arc<KernelState>) -> Result<u16, String> {
    stop(state);
    std::thread::sleep(Duration::from_millis(400));
    ensure_started(state)
}

/// `GET /status` 的响应体。
pub fn status_json(state: &Arc<KernelState>) -> Value {
    let cfg = config::load(state);
    let dir = data_dir(state);
    let bin = binary_path();
    let installed = bin.is_some();
    let st = state_for(&dir);
    if installed {
        try_adopt_if_empty(&st, &dir, bin.as_deref());
    }
    let (running, port, restarts, last_error, version) = {
        let mut s = lock(&st);
        let alive = s.port != 0 && probe_health(s.port);
        if !alive && s.port != 0 {
            s.port = 0;
            s.child_pid = 0;
            s.adopted_pid = 0;
        }
        let version = if s.version.is_empty() {
            bin.as_deref().map(version_of).unwrap_or_default()
        } else {
            s.version.clone()
        };
        (alive, s.port, s.restarts, s.last_error.clone(), version)
    };
    json!({
        "enabled": cfg.enabled,
        "installed": installed,
        "running": running,
        "version": version,
        "port": port,
        "bind": if port != 0 { format!("127.0.0.1:{port}") } else { String::new() },
        "dataDir": dir.to_string_lossy(),
        "wikiDir": dir.join("wiki").to_string_lossy(),
        "restarts": restarts,
        "lastError": last_error,
        "config": {
            "port": cfg.port,
            "autoStart": cfg.auto_start,
            "llmProvider": cfg.llm_provider,
            "llmBaseUrl": cfg.llm_base_url,
            "llmModel": cfg.llm_model,
            "apiKeyConfigured": !cfg.llm_api_key.is_empty(),
            "embeddingModel": cfg.embedding_model,
        },
    })
}

fn try_adopt_if_empty(st: &Arc<Mutex<DaemonState>>, dir: &Path, bin: Option<&Path>) -> bool {
    let port = lock(st).port;
    if port != 0 || !dir.join("daemon.json").is_file() {
        return false;
    }
    try_adopt(st, dir, bin)
}

/// 日志尾部（最多 `lines` 行，按 16 KiB 截断）。
pub fn logs_tail(state: &Arc<KernelState>, lines: usize) -> String {
    let dir = data_dir(state);
    let raw = tail_log(&dir);
    let all: Vec<&str> = raw.lines().collect();
    let n = lines.clamp(1, 500);
    let start = all.len().saturating_sub(n);
    all[start..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_parse_from_version_file() {
        let tmp = std::env::temp_dir().join(format!("aim-ver-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp);
        let fake = tmp.join("ai-memory.exe");
        fs::write(&fake, b"").unwrap();
        fs::write(tmp.join("VERSION"), "ai-memory 3.8.4\n来源：x\n").unwrap();
        assert_eq!(version_of(&fake), "3.8.4");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn missing_token_reads_none() {
        let tmp = std::env::temp_dir().join(format!("aim-tok-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp);
        assert!(read_token(&tmp).is_none());
        fs::create_dir_all(tmp.join("auth-tokens")).unwrap();
        fs::write(tmp.join("auth-tokens").join("default"), "  abc123  \n").unwrap();
        assert_eq!(read_token(&tmp).as_deref(), Some("abc123"));
        let _ = fs::remove_dir_all(&tmp);
    }
}

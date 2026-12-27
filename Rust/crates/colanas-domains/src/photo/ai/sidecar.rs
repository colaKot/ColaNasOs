//! photo-ai sidecar NDJSON 桥（对齐 `kernel/sidecar/supervisor.ts` + `photo/ai/sidecar.ts`）。
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use colanas_http::state::KernelState;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::oneshot;

use super::config::ai_config;

pub struct Sidecar {
    stdin: tokio::sync::Mutex<ChildStdin>,
    child: tokio::sync::Mutex<Child>,
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>>,
    alive: Arc<AtomicBool>,
}

fn next_id() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    format!("r{}", SEQ.fetch_add(1, Ordering::Relaxed))
}

fn exists_file(p: &Path) -> bool {
    p.is_file()
}

fn node_bin() -> String {
    std::env::var("COLANAS_NODE_BIN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "node".to_string())
}

pub fn script_path() -> Option<String> {
    if let Ok(env) = std::env::var("COLANAS_PHOTO_AI_SIDECAR") {
        let t = env.trim().to_string();
        if !t.is_empty() && Path::new(&t).is_file() {
            return Some(t);
        }
    }
    let mut cands: Vec<PathBuf> = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        cands.push(cwd.join("sidecars").join("photo-ai").join("main.js"));
        let mut cur = Some(cwd);
        for _ in 0..8 {
            let Some(p) = cur else { break };
            cands.push(p.join("sidecars").join("photo-ai").join("main.js"));
            cur = p.parent().map(|x| x.to_path_buf());
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = exe.parent().map(|p| p.to_path_buf());
        for _ in 0..8 {
            let Some(p) = cur else { break };
            cands.push(p.join("sidecars").join("photo-ai").join("main.js"));
            cur = p.parent().map(|x| x.to_path_buf());
        }
    }
    for c in cands {
        if exists_file(&c) {
            return Some(c.to_string_lossy().to_string());
        }
    }
    None
}

pub fn ffmpeg_path() -> Option<String> {
    if let Ok(env) = std::env::var("COLANAS_FFMPEG") {
        let t = env.trim().to_string();
        if !t.is_empty() {
            return Some(t);
        }
    }
    let exe = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let mut cands: Vec<PathBuf> = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        let mut cur = Some(cwd);
        for _ in 0..7 {
            let Some(p) = cur else { break };
            let vendor = p.join("vendor").join("ffmpeg");
            cands.push(vendor.join(exe));
            cands.push(vendor.join("bin").join(exe));
            cur = p.parent().map(|x| x.to_path_buf());
        }
    }
    for c in cands {
        if exists_file(&c) {
            return Some(c.to_string_lossy().to_string());
        }
    }
    crate::video::ffmpeg_media::ffmpeg_bin_path()
}

pub fn model_root() -> String {
    match std::env::var("COLANAS_MODEL_DIR") {
        Ok(v) if !v.trim().is_empty() => v.trim().to_string(),
        _ => std::env::current_dir()
            .unwrap_or_default()
            .join("vendor")
            .join("models")
            .to_string_lossy()
            .to_string(),
    }
}

pub fn ai_available() -> bool {
    if std::env::var("COLANAS_PHOTO_AI_DISABLED").as_deref() == Ok("1") {
        return false;
    }
    let script_ok = script_path().is_some();
    let ffmpeg_ok = ffmpeg_path().is_some();
    let root = PathBuf::from(model_root());
    script_ok
        && ffmpeg_ok
        && root
            .join("faces")
            .join("edgeface")
            .join("model.onnx")
            .is_file()
        && root
            .join("places365")
            .join("resnet50_places365.onnx")
            .is_file()
}

impl Sidecar {
    async fn send_frame(&self, frame: Value, timeout_ms: u64) -> Result<Value, String> {
        if !self.alive.load(Ordering::SeqCst) {
            return Err("sidecar photo-ai 未运行".into());
        }
        let id = frame
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let (tx, rx) = oneshot::channel();
        {
            let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            p.insert(id.clone(), tx);
        }
        let mut line = serde_json::to_string(&frame).map_err(|e| e.to_string())?;
        line.push('\n');
        {
            let mut stdin = self.stdin.lock().await;
            if let Err(e) = async {
                stdin.write_all(line.as_bytes()).await?;
                stdin.flush().await
            }
            .await
            {
                let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                p.remove(&id);
                self.alive.store(false, Ordering::SeqCst);
                return Err(format!("sidecar photo-ai 写入失败: {e}"));
            }
        }
        let label = if frame.get("type").and_then(|v| v.as_str()) == Some("invoke") {
            frame
                .get("method")
                .and_then(|v| v.as_str())
                .unwrap_or("invoke")
                .to_string()
        } else {
            frame
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("request")
                .to_string()
        };
        match tokio::time::timeout(Duration::from_millis(timeout_ms), rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err("sidecar photo-ai exited".into()),
            Err(_) => {
                let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                p.remove(&id);
                Err(format!("sidecar photo-ai {label} 超时 {timeout_ms}ms"))
            }
        }
    }

    pub async fn request(
        &self,
        method: &str,
        params: Value,
        timeout_ms: u64,
    ) -> Result<Value, String> {
        let id = next_id();
        let frame = json!({
            "type": "invoke",
            "id": id,
            "method": method,
            "params": params,
        });
        self.send_frame(frame, timeout_ms).await
    }

    pub async fn ping(&self, timeout_ms: u64) -> Result<(), String> {
        let id = next_id();
        self.send_frame(json!({"type": "ping", "id": id}), timeout_ms)
            .await
            .map(|_| ())
    }

    async fn shutdown(&self) {
        let id = next_id();
        let _ = self
            .send_frame(json!({"type": "shutdown", "id": id}), 500)
            .await;
        let mut child = self.child.lock().await;
        let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
        let _ = child.kill().await;
        self.alive.store(false, Ordering::SeqCst);
    }
}

static SIDECAR: OnceLock<tokio::sync::Mutex<Option<Arc<Sidecar>>>> = OnceLock::new();
static STARTING: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

fn sidecar_slot() -> &'static tokio::sync::Mutex<Option<Arc<Sidecar>>> {
    SIDECAR.get_or_init(|| tokio::sync::Mutex::new(None))
}

fn start_slot() -> &'static tokio::sync::Mutex<()> {
    STARTING.get_or_init(|| tokio::sync::Mutex::new(()))
}

pub async fn ensure_sidecar(state: &KernelState) -> Result<Arc<Sidecar>, String> {
    {
        let guard = sidecar_slot().lock().await;
        if let Some(s) = guard.as_ref() {
            if s.alive.load(Ordering::SeqCst) {
                return Ok(s.clone());
            }
        }
    }
    let _start_guard = start_slot().lock().await;
    {
        let guard = sidecar_slot().lock().await;
        if let Some(s) = guard.as_ref() {
            if s.alive.load(Ordering::SeqCst) {
                return Ok(s.clone());
            }
        }
    }
    let script = script_path().ok_or_else(|| "找不到 photo-ai sidecar".to_string())?;
    let ffmpeg = ffmpeg_path().ok_or_else(|| "找不到 ffmpeg".to_string())?;
    let cfg = ai_config(state);
    let model_dir = model_root();
    let mut cmd = Command::new(node_bin());
    cmd.arg(&script)
        .env("COLANAS_FFMPEG", &ffmpeg)
        .env("COLANAS_MODEL_DIR", &model_dir)
        .env("COLANAS_SIDECAR", "photo-ai")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if cfg.gpu_prefer {
        cmd.env("COLANAS_PHOTO_AI_GPU", "1");
    } else {
        cmd.env("COLANAS_PHOTO_AI_FORCE_CPU", "1");
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("无法启动 photo-ai sidecar: {e}"))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "photo-ai stdin 不可用".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "photo-ai stdout 不可用".to_string())?;
    let pending: Arc<Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let alive = Arc::new(AtomicBool::new(true));
    let pending_reader = pending.clone();
    let alive_reader = alive.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let text = line.trim();
            if text.is_empty() {
                continue;
            }
            let Ok(msg) = serde_json::from_str::<Value>(text) else {
                continue;
            };
            let Some(id) = msg.get("id").and_then(|v| v.as_str()) else {
                continue;
            };
            let tx = {
                let mut map = pending_reader.lock().unwrap_or_else(|e| e.into_inner());
                map.remove(id)
            };
            if let Some(tx) = tx {
                let ok = msg.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                if ok {
                    let _ = tx.send(Ok(msg.get("result").cloned().unwrap_or(Value::Null)));
                } else {
                    let message = msg
                        .get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("photo-ai error")
                        .to_string();
                    let _ = tx.send(Err(message));
                }
            }
        }
        alive_reader.store(false, Ordering::SeqCst);
        let mut map = pending_reader.lock().unwrap_or_else(|e| e.into_inner());
        for (_, tx) in map.drain() {
            let _ = tx.send(Err("sidecar photo-ai exited".into()));
        }
    });
    let sc = Arc::new(Sidecar {
        stdin: tokio::sync::Mutex::new(stdin),
        child: tokio::sync::Mutex::new(child),
        pending,
        alive,
    });
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut last_err = String::new();
    loop {
        if Instant::now() >= deadline {
            break;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        let ms = remaining.as_millis().min(1000).max(50) as u64;
        match sc.ping(ms).await {
            Ok(()) => {
                let mut slot = sidecar_slot().lock().await;
                *slot = Some(sc.clone());
                return Ok(sc);
            }
            Err(e) => {
                last_err = e;
                if !sc.alive.load(Ordering::SeqCst) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
    sc.alive.store(false, Ordering::SeqCst);
    {
        let mut child = sc.child.lock().await;
        let _ = child.kill().await;
    }
    Err(format!("sidecar photo-ai 在 60000ms 内未就绪：{last_err}"))
}

pub async fn stop_sidecar() {
    let taken = {
        let mut slot = sidecar_slot().lock().await;
        slot.take()
    };
    if let Some(sc) = taken {
        sc.shutdown().await;
    }
}

pub fn _json_object(v: &Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

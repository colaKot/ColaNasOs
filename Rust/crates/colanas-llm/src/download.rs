//! 本地翻译模型 / 语音模型一键下载状态机（对齐 `kernel/llm/download.ts`、`kernel/tts/download.ts`）。
//!
//! 状态每次实时探测磁盘；下载进程通过 `node tool/<x>-model.js --json` 运行，解析 NDJSON 事件。

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, LazyLock, Mutex};

use serde_json::{Value, json};

use crate::paths::{resolve_llm_paths, resolve_tts_paths};

#[derive(Debug, Clone)]
struct RunState {
    downloading: bool,
    percent: f64,
    phase: String,
    task: String,
    error: Option<String>,
}

impl RunState {
    fn idle() -> Self {
        RunState {
            downloading: false,
            percent: 0.0,
            phase: String::new(),
            task: "idle".to_string(),
            error: None,
        }
    }
}

struct Inner {
    child: Option<Child>,
    generation: u64,
    state: RunState,
}

struct Manager {
    home: Option<PathBuf>,
    inner: Arc<Mutex<Inner>>,
}

fn node_bin() -> String {
    std::env::var("COLANAS_NODE_BIN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "node".to_string())
}

fn resolve_script(name: &str, env_key: &str) -> Option<String> {
    if let Ok(env) = std::env::var(env_key) {
        let t = env.trim().to_string();
        if !t.is_empty() && Path::new(&t).exists() {
            return Some(t);
        }
    }
    let mut cands: Vec<PathBuf> = Vec::new();
    if let Ok(res) = std::env::var("COLANAS_RESOURCES_DIR") {
        cands.push(Path::new(&res).join("tool").join(name));
    }
    if let Ok(cwd) = std::env::current_dir() {
        cands.push(cwd.join("tool").join(name));
        let mut cur = Some(cwd);
        for _ in 0..7 {
            let Some(p) = cur else { break };
            cands.push(p.join("tool").join(name));
            cur = p.parent().map(|x| x.to_path_buf());
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = exe.parent().map(|p| p.to_path_buf());
        for _ in 0..7 {
            let Some(p) = cur else { break };
            cands.push(p.join("tool").join(name));
            cur = p.parent().map(|x| x.to_path_buf());
        }
    }
    for c in cands {
        if c.exists() {
            return Some(c.to_string_lossy().to_string());
        }
    }
    None
}

fn spawn_script(
    script: &str,
    dest: &str,
    kind: &'static str,
    home: Option<PathBuf>,
    inner: Arc<Mutex<Inner>>,
) -> Result<Child, String> {
    let generation = {
        let mut g = inner.lock().unwrap_or_else(|e| e.into_inner());
        g.generation += 1;
        g.generation
    };
    let args = [
        script.to_string(),
        "--json".to_string(),
        format!("--dest={dest}"),
    ];
    let mut cmd = Command::new(node_bin());
    cmd.args(&args)
        .env("ELECTRON_RUN_AS_NODE", "1")
        .env("PYTHONUTF8", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().map_err(|e| format!("无法启动下载进程：{e}"))?;
    let stdout = child.stdout.take();
    if let Some(out) = stdout {
        let inner_t = inner.clone();
        let home_t = home.clone();
        std::thread::spawn(move || {
            let reader = BufReader::new(out);
            for line in reader.lines() {
                let Ok(line) = line else { break };
                let line = line.trim().to_string();
                if line.is_empty() {
                    continue;
                }
                on_event(&line, kind, &inner_t, generation);
            }
            // 进程输出结束：检查是否已经发了 done/error
            let installed = match kind {
                "mt" => probe_mt(home_t.as_deref()).0,
                _ => probe_tts(home_t.as_deref()).0,
            };
            let mut g = inner_t.lock().unwrap_or_else(|e| e.into_inner());
            if g.generation != generation {
                return;
            }
            g.child = None;
            if g.state.downloading {
                if installed {
                    g.state = RunState {
                        downloading: false,
                        percent: 100.0,
                        phase: if kind == "mt" {
                            "翻译模型已下载".into()
                        } else {
                            "语音模型已下载".into()
                        },
                        task: "done".into(),
                        error: None,
                    };
                } else {
                    g.state = RunState {
                        downloading: false,
                        percent: g.state.percent,
                        phase: String::new(),
                        task: "error".into(),
                        error: Some(
                            "下载中断（网络或进程被关闭），可重试，已下载的部分会自动续传".into(),
                        ),
                    };
                }
            }
        });
    }
    Ok(child)
}

fn on_event(line: &str, kind: &'static str, inner: &Arc<Mutex<Inner>>, generation: u64) {
    let Ok(ev) = serde_json::from_str::<Value>(line) else {
        return;
    };
    let mut g = inner.lock().unwrap_or_else(|e| e.into_inner());
    if g.generation != generation {
        return;
    }
    let typ = ev.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match typ {
        "phase" => {
            let label = ev.get("label").and_then(|v| v.as_str()).unwrap_or("");
            let phase = if kind == "tts" {
                if label.starts_with("校验") {
                    label.to_string()
                } else {
                    format!("下载 {label}")
                }
            } else if label.starts_with("切换下载源") {
                label.to_string()
            } else {
                format!("下载 {label}")
            };
            let task = ev
                .get("task")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| g.state.task.clone());
            g.state = RunState {
                downloading: true,
                percent: g.state.percent,
                phase,
                task,
                error: None,
            };
        }
        "progress" => {
            let pct = ev
                .get("percent")
                .and_then(|v| v.as_f64())
                .filter(|v| v.is_finite())
                .map(|v| v.clamp(0.0, 100.0))
                .unwrap_or(g.state.percent);
            let task = ev
                .get("task")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| g.state.task.clone());
            let phase = if g.state.phase.is_empty() {
                "下载中".to_string()
            } else {
                g.state.phase.clone()
            };
            g.state = RunState {
                downloading: true,
                percent: pct,
                phase,
                task,
                error: None,
            };
        }
        "done" => {
            g.child = None;
            g.state = RunState {
                downloading: false,
                percent: 100.0,
                phase: if kind == "mt" {
                    "翻译模型已下载".into()
                } else {
                    "语音模型已下载".into()
                },
                task: "done".into(),
                error: None,
            };
        }
        "error" => {
            g.child = None;
            let msg = ev
                .get("message")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("下载失败")
                .to_string();
            g.state = RunState {
                downloading: false,
                percent: g.state.percent,
                phase: String::new(),
                task: "error".into(),
                error: Some(msg),
            };
        }
        _ => {}
    }
}

fn expected_mt_dir(home: Option<&Path>) -> String {
    let base = home
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| {
            std::env::current_dir()
                .map(|c| c.join(".devdata").to_string_lossy().to_string())
                .unwrap_or_else(|_| ".devdata".into())
        });
    Path::new(&base)
        .join("models")
        .join("mt")
        .to_string_lossy()
        .to_string()
}

fn probe_mt(home: Option<&Path>) -> (bool, Option<String>) {
    let p = resolve_llm_paths(home.map(|h| h.to_string_lossy().to_string()).as_deref());
    let installed = p.model_dir.is_some() && p.model.is_some();
    let model_dir = p.model_dir.or_else(|| Some(expected_mt_dir(home)));
    (installed, model_dir)
}

fn tts_expected_dir(home: Option<&Path>) -> String {
    let base = home
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| {
            std::env::current_dir()
                .map(|c| c.join(".devdata").join("tts").to_string_lossy().to_string())
                .unwrap_or_else(|_| ".devdata/tts".into())
        });
    Path::new(&base)
        .join("models")
        .join("qwen3-tts")
        .to_string_lossy()
        .to_string()
}

fn probe_tts(home: Option<&Path>) -> (bool, bool, bool, Option<String>) {
    let p = resolve_tts_paths();
    let bin_ready = p
        .bin
        .as_deref()
        .map(|b| Path::new(b).exists())
        .unwrap_or(false);
    let model_ready = p
        .model
        .as_deref()
        .map(|m| Path::new(m).exists())
        .unwrap_or(false)
        && p.mmproj
            .as_deref()
            .map(|m| Path::new(m).exists())
            .unwrap_or(false);
    let model_dir = p.model_dir.or_else(|| Some(tts_expected_dir(home)));
    (bin_ready && model_ready, bin_ready, model_ready, model_dir)
}

static MT: LazyLock<Mutex<Manager>> = LazyLock::new(|| {
    Mutex::new(Manager {
        home: None,
        inner: Arc::new(Mutex::new(Inner {
            child: None,
            generation: 0,
            state: RunState::idle(),
        })),
    })
});

static TTS: LazyLock<Mutex<Manager>> = LazyLock::new(|| {
    Mutex::new(Manager {
        home: None,
        inner: Arc::new(Mutex::new(Inner {
            child: None,
            generation: 0,
            state: RunState::idle(),
        })),
    })
});

const MT_SIZE_MB: i64 = 1056;

fn mt_status_locked(m: &Manager) -> Value {
    {
        let mut g = m.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.state.downloading && g.child.is_none() {
            g.state = RunState {
                downloading: false,
                percent: 0.0,
                phase: String::new(),
                task: "error".into(),
                error: Some("下载进程已退出，请重试".into()),
            };
        }
    }
    let (installed, model_dir) = probe_mt(m.home.as_deref());
    let mut g = m.inner.lock().unwrap_or_else(|e| e.into_inner());
    if installed && g.state.downloading {
        g.child = None;
        g.state = RunState {
            downloading: false,
            percent: 100.0,
            phase: "翻译模型已下载".into(),
            task: "done".into(),
            error: None,
        };
    }
    let st = if installed {
        RunState {
            downloading: false,
            percent: 100.0,
            phase: "翻译模型已下载".into(),
            task: "done".into(),
            error: None,
        }
    } else {
        g.state.clone()
    };
    json!({
        "installed": installed,
        "downloading": st.downloading,
        "percent": st.percent,
        "phase": st.phase,
        "task": st.task,
        "error": if installed { Value::Null } else { st.error.map(Value::String).unwrap_or(Value::Null) },
        "modelDir": model_dir,
        "sizeMb": MT_SIZE_MB,
    })
}

pub fn configure_mt(data_dir: &str) {
    let mut m = MT.lock().unwrap_or_else(|e| e.into_inner());
    m.home = Some(PathBuf::from(data_dir));
}

pub fn mt_status() -> Value {
    let m = MT.lock().unwrap_or_else(|e| e.into_inner());
    mt_status_locked(&m)
}

pub fn mt_start() -> Value {
    let m = MT.lock().unwrap_or_else(|e| e.into_inner());
    let before = mt_status_locked(&m);
    if before
        .get("installed")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || before
            .get("downloading")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    {
        return before;
    }
    let Some(script) = resolve_script("mt-model.js", "COLANAS_MT_MODEL_SCRIPT") else {
        let mut g = m.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.state = RunState {
            downloading: false,
            percent: 0.0,
            phase: String::new(),
            task: "error".into(),
            error: Some("找不到下载脚本 tool/mt-model.js（安装包可能不完整）".into()),
        };
        drop(g);
        return mt_status_locked(&m);
    };
    let dir = m.home.clone().unwrap_or_else(|| {
        std::env::current_dir()
            .map(|c| c.join(".devdata"))
            .unwrap_or_else(|_| PathBuf::from(".devdata"))
    });
    let dest = dir.to_string_lossy().to_string();
    {
        let mut g = m.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.state = RunState {
            downloading: true,
            percent: 0.0,
            phase: "准备下载".into(),
            task: "model".into(),
            error: None,
        };
    }
    match spawn_script(&script, &dest, "mt", m.home.clone(), m.inner.clone()) {
        Ok(child) => {
            let mut g = m.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.child = Some(child);
        }
        Err(e) => {
            let mut g = m.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.state = RunState {
                downloading: false,
                percent: 0.0,
                phase: String::new(),
                task: "error".into(),
                error: Some(e),
            };
        }
    }
    mt_status_locked(&m)
}

pub fn mt_cancel() -> Value {
    let m = MT.lock().unwrap_or_else(|e| e.into_inner());
    {
        let mut g = m.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.generation += 1;
        if let Some(mut c) = g.child.take() {
            let _ = c.kill();
        }
        let pct = g.state.percent;
        g.state = RunState {
            downloading: false,
            percent: pct,
            phase: "已取消".into(),
            task: "idle".into(),
            error: None,
        };
    }
    mt_status_locked(&m)
}

// ---------------------------------------------------------------- TTS model

pub fn configure_tts(data_dir: &str) {
    let home = Path::new(data_dir).join("tts");
    crate::paths::set_tts_home(&home.to_string_lossy());
    let mut m = TTS.lock().unwrap_or_else(|e| e.into_inner());
    m.home = Some(home);
}

fn tts_status_locked(m: &Manager) -> Value {
    {
        let mut g = m.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.state.downloading && g.child.is_none() {
            g.state = RunState {
                downloading: false,
                percent: 0.0,
                phase: String::new(),
                task: "error".into(),
                error: Some("下载进程已退出，请重试".into()),
            };
        }
    }
    let (installed, bin_ready, model_ready, model_dir) = probe_tts(m.home.as_deref());
    let mut g = m.inner.lock().unwrap_or_else(|e| e.into_inner());
    if installed && g.state.downloading {
        g.child = None;
        g.state = RunState {
            downloading: false,
            percent: 100.0,
            phase: "语音模型已下载".into(),
            task: "done".into(),
            error: None,
        };
    }
    let st = if installed {
        RunState {
            downloading: false,
            percent: 100.0,
            phase: "语音模型已下载".into(),
            task: "done".into(),
            error: None,
        }
    } else {
        g.state.clone()
    };
    json!({
        "installed": installed,
        "downloading": st.downloading,
        "percent": st.percent,
        "phase": st.phase,
        "task": st.task,
        "error": if installed { Value::Null } else { st.error.map(Value::String).unwrap_or(Value::Null) },
        "binReady": bin_ready,
        "modelReady": model_ready,
        "modelDir": model_dir,
    })
}

pub fn tts_status() -> Value {
    let m = TTS.lock().unwrap_or_else(|e| e.into_inner());
    tts_status_locked(&m)
}

pub fn tts_start() -> Value {
    let m = TTS.lock().unwrap_or_else(|e| e.into_inner());
    let before = tts_status_locked(&m);
    if before
        .get("installed")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || before
            .get("downloading")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    {
        return before;
    }
    let Some(script) = resolve_script("tts-model.js", "COLANAS_TTS_MODEL_SCRIPT") else {
        let mut g = m.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.state = RunState {
            downloading: false,
            percent: 0.0,
            phase: String::new(),
            task: "error".into(),
            error: Some("找不到下载脚本 tool/tts-model.js（安装包可能不完整）".into()),
        };
        drop(g);
        return tts_status_locked(&m);
    };
    let home = m.home.clone().unwrap_or_else(|| {
        std::env::current_dir()
            .map(|c| c.join(".devdata").join("tts"))
            .unwrap_or_else(|_| PathBuf::from(".devdata/tts"))
    });
    let dest = home.to_string_lossy().to_string();
    crate::paths::set_tts_home(&dest);
    {
        let mut g = m.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.state = RunState {
            downloading: true,
            percent: 0.0,
            phase: "准备下载".into(),
            task: "bin".into(),
            error: None,
        };
    }
    match spawn_script(&script, &dest, "tts", m.home.clone(), m.inner.clone()) {
        Ok(child) => {
            let mut g = m.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.child = Some(child);
        }
        Err(e) => {
            let mut g = m.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.state = RunState {
                downloading: false,
                percent: 0.0,
                phase: String::new(),
                task: "error".into(),
                error: Some(e),
            };
        }
    }
    tts_status_locked(&m)
}

pub fn tts_cancel() -> Value {
    let m = TTS.lock().unwrap_or_else(|e| e.into_inner());
    {
        let mut g = m.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.generation += 1;
        if let Some(mut c) = g.child.take() {
            let _ = c.kill();
        }
        let pct = g.state.percent;
        g.state = RunState {
            downloading: false,
            percent: pct,
            phase: "已取消".into(),
            task: "idle".into(),
            error: None,
        };
    }
    tts_status_locked(&m)
}

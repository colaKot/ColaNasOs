//! 本地翻译模型 / 语音模型一键下载状态机（对齐 `kernel/llm/download.ts`、`kernel/tts/download.ts`）。
//!
//! P0-B：下载完全在 Rust 线程内完成（`ureq` 流式下载 / Range 续传 / sha256 / zip 解压），
//! 不再启动 `node tool/mt-model.js`、`node tool/tts-model.js` 子进程。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use crate::downloader;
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
    worker: Option<Arc<AtomicBool>>,
    generation: u64,
    state: RunState,
}

struct Manager {
    home: Option<PathBuf>,
    inner: Arc<Mutex<Inner>>,
}

fn lock_inner(inner: &Mutex<Inner>) -> std::sync::MutexGuard<'_, Inner> {
    inner.lock().unwrap_or_else(|e| e.into_inner())
}

fn update_if_current<F: FnOnce(&mut RunState)>(
    inner: &Arc<Mutex<Inner>>,
    generation: u64,
    f: F,
) -> bool {
    let mut g = lock_inner(inner);
    if g.generation != generation {
        return false;
    }
    f(&mut g.state);
    true
}

fn phase_event(inner: &Arc<Mutex<Inner>>, generation: u64, kind: &str, task: &str, label: &str) {
    update_if_current(inner, generation, |st| {
        st.downloading = true;
        st.error = None;
        st.task = task.to_string();
        let with_prefix = if kind == "tts" {
            !label.starts_with("校验")
        } else {
            !label.starts_with("切换下载源")
        };
        st.phase = if with_prefix {
            format!("下载 {label}")
        } else {
            label.to_string()
        };
    });
}

fn progress_event(inner: &Arc<Mutex<Inner>>, generation: u64, percent: f64, task: &str) {
    update_if_current(inner, generation, |st| {
        st.downloading = true;
        st.percent = percent.clamp(0.0, 100.0);
        st.task = task.to_string();
        if st.phase.is_empty() {
            st.phase = "下载中".to_string();
        }
        st.error = None;
    });
}

fn spawn_worker<F>(
    inner: Arc<Mutex<Inner>>,
    generation: u64,
    stop: Arc<AtomicBool>,
    kind: &'static str,
    run: F,
) -> Result<(), String>
where
    F: FnOnce(Arc<Mutex<Inner>>, u64, Arc<AtomicBool>) -> Result<(), String> + Send + 'static,
{
    let inner_t = inner.clone();
    std::thread::Builder::new()
        .name("colanas-model-download".to_string())
        .spawn(move || {
            let result = run(inner_t.clone(), generation, stop);
            let mut g = lock_inner(&inner_t);
            if g.generation != generation {
                return;
            }
            g.worker = None;
            match result {
                Ok(()) => {
                    g.state = RunState {
                        downloading: false,
                        percent: 100.0,
                        phase: if kind == "tts" {
                            "语音模型已下载".to_string()
                        } else {
                            "翻译模型已下载".to_string()
                        },
                        task: "done".to_string(),
                        error: None,
                    };
                }
                Err(e) if e == "已取消" => {
                    g.state = RunState {
                        downloading: false,
                        percent: g.state.percent,
                        phase: "已取消".to_string(),
                        task: "idle".to_string(),
                        error: None,
                    };
                }
                Err(e) => {
                    g.state.downloading = false;
                    g.state.task = "error".to_string();
                    g.state.error = Some(e);
                }
            }
        })
        .map(|_| ())
        .map_err(|e| format!("无法启动下载线程：{e}"))
}

fn begin_run(inner: &Arc<Mutex<Inner>>, initial_task: &str) -> (u64, Arc<AtomicBool>) {
    let mut g = lock_inner(inner);
    g.generation += 1;
    let generation = g.generation;
    let stop = Arc::new(AtomicBool::new(false));
    g.worker = Some(stop.clone());
    g.state = RunState {
        downloading: true,
        percent: 0.0,
        phase: "准备下载".to_string(),
        task: initial_task.to_string(),
        error: None,
    };
    (generation, stop)
}

fn cancel_run(inner: &Arc<Mutex<Inner>>) {
    let mut g = lock_inner(inner);
    g.generation += 1;
    if let Some(stop) = g.worker.take() {
        stop.store(true, Ordering::Relaxed);
    }
    let pct = g.state.percent;
    g.state = RunState {
        downloading: false,
        percent: pct,
        phase: "已取消".to_string(),
        task: "idle".to_string(),
        error: None,
    };
}

// ---------------------------------------------------------------- 翻译模型（MT）

const MT_FILE: &str = "Qwen3-1.7B-Q4_K_M.gguf";
const MT_REPO: &str = "unsloth/Qwen3-1.7B-GGUF";
const MT_SIZE_MB: i64 = 1056;

fn is_gguf(file: &Path, mb: i64) -> bool {
    let Ok(meta) = fs::metadata(file) else {
        return false;
    };
    if (meta.len() as f64) < (mb as f64) * 1024.0 * 1024.0 * 0.8 {
        return false;
    }
    let Ok(mut f) = fs::File::open(file) else {
        return false;
    };
    let mut magic = [0u8; 4];
    use std::io::Read;
    f.read_exact(&mut magic).is_ok() && &magic == b"GGUF"
}

fn expected_mt_dir(home: Option<&Path>) -> String {
    let base = home.map(|p| p.to_path_buf()).unwrap_or_else(|| {
        std::env::current_dir()
            .map(|c| c.join(".devdata"))
            .unwrap_or_else(|_| PathBuf::from(".devdata"))
    });
    base.join("models").join("mt").to_string_lossy().to_string()
}

fn probe_mt(home: Option<&Path>) -> (bool, Option<String>) {
    let p = resolve_llm_paths(home.map(|h| h.to_string_lossy().to_string()).as_deref());
    let installed = p.model_dir.is_some() && p.model.is_some();
    let model_dir = p.model_dir.or_else(|| Some(expected_mt_dir(home)));
    (installed, model_dir)
}

fn run_mt(
    inner: Arc<Mutex<Inner>>,
    generation: u64,
    stop: Arc<AtomicBool>,
    dir: PathBuf,
) -> Result<(), String> {
    fs::create_dir_all(&dir).map_err(|e| format!("创建模型目录失败：{e}"))?;
    let dest = dir.join(MT_FILE);
    if is_gguf(&dest, MT_SIZE_MB) {
        return Ok(());
    }
    phase_event(&inner, generation, "mt", "model", "翻译模型");
    let sources = [
        (
            "modelscope",
            "ModelScope",
            format!("https://modelscope.cn/models/{MT_REPO}/resolve/master/{MT_FILE}"),
        ),
        (
            "hf-mirror",
            "HF 镜像",
            format!("https://hf-mirror.com/{MT_REPO}/resolve/main/{MT_FILE}"),
        ),
        (
            "huggingface",
            "HuggingFace",
            format!("https://huggingface.co/{MT_REPO}/resolve/main/{MT_FILE}"),
        ),
    ];
    let agent = downloader::agent(120);
    let mut last_err = String::new();
    for (i, (_id, label, url)) in sources.iter().enumerate() {
        if stop.load(Ordering::Relaxed) {
            return Err("已取消".to_string());
        }
        let res = downloader::download_file(
            &agent,
            url,
            &dest,
            "ColaNasOs-mt-model/1.0",
            &stop,
            |got, total| {
                let pct = if total > 0 {
                    ((got as f64 / total as f64) * 100.0).min(99.9)
                } else {
                    0.0
                };
                progress_event(&inner, generation, (pct * 10.0).round() / 10.0, "model");
            },
        );
        match res {
            Ok(()) if is_gguf(&dest, MT_SIZE_MB) => return Ok(()),
            Ok(()) => last_err = "下载文件不是完整 GGUF（可能拿到错误页）".to_string(),
            Err(e) if e == "已取消" => return Err(e),
            Err(e) => last_err = e,
        }
        if let Ok(meta) = fs::metadata(&dest)
            && meta.len() < 1024 * 1024
        {
            let _ = fs::remove_file(&dest);
        }
        if i + 1 < sources.len() && !stop.load(Ordering::Relaxed) {
            phase_event(
                &inner,
                generation,
                "mt",
                "model",
                &format!("切换下载源（{label} 不可用）"),
            );
        }
    }
    Err(format!(
        "所有下载源都失败：{}",
        if last_err.is_empty() {
            "未知错误".to_string()
        } else {
            last_err
        }
    ))
}

static MT: LazyLock<Mutex<Manager>> = LazyLock::new(|| {
    Mutex::new(Manager {
        home: None,
        inner: Arc::new(Mutex::new(Inner {
            worker: None,
            generation: 0,
            state: RunState::idle(),
        })),
    })
});

fn mt_status_locked(m: &Manager) -> Value {
    {
        let mut g = lock_inner(&m.inner);
        if g.state.downloading && g.worker.is_none() {
            g.state = RunState {
                downloading: false,
                percent: 0.0,
                phase: String::new(),
                task: "error".to_string(),
                error: Some("下载进程已退出，请重试".to_string()),
            };
        }
    }
    let (installed, model_dir) = probe_mt(m.home.as_deref());
    let mut g = lock_inner(&m.inner);
    if installed && g.state.downloading {
        g.worker = None;
        g.state = RunState {
            downloading: false,
            percent: 100.0,
            phase: "翻译模型已下载".to_string(),
            task: "done".to_string(),
            error: None,
        };
    }
    let st = if installed {
        RunState {
            downloading: false,
            percent: 100.0,
            phase: "翻译模型已下载".to_string(),
            task: "done".to_string(),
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
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || before
            .get("downloading")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    {
        return before;
    }
    let dir = m
        .home
        .as_deref()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| {
            std::env::current_dir()
                .map(|c| c.join(".devdata"))
                .unwrap_or_else(|_| PathBuf::from(".devdata"))
        })
        .join("models")
        .join("mt");
    let (generation, stop) = begin_run(&m.inner, "model");
    let inner = m.inner.clone();
    if let Err(e) = spawn_worker(inner.clone(), generation, stop, "mt", move |i, g, s| {
        run_mt(i, g, s, dir)
    }) {
        let mut st = lock_inner(&inner);
        st.worker = None;
        st.state = RunState {
            downloading: false,
            percent: 0.0,
            phase: String::new(),
            task: "error".to_string(),
            error: Some(e),
        };
    }
    mt_status_locked(&m)
}

pub fn mt_cancel() -> Value {
    let m = MT.lock().unwrap_or_else(|e| e.into_inner());
    cancel_run(&m.inner);
    mt_status_locked(&m)
}

// ---------------------------------------------------------------- 语音模型（TTS）

const TTS_REPO: &str = "ggml-org/Qwen3-TTS-12Hz-1.7B-Base-GGUF";
const TTS_MODEL_FILES: [&str; 2] = [
    "Qwen3-TTS-12Hz-1.7B-Base-Q4_K_M.gguf",
    "mmproj-Qwen3-TTS-12Hz-1.7B-Base-Q8_0.gguf",
];
const TTS_WEIGHTS: [f64; 3] = [3.0, 67.0, 30.0];

fn platform_tag() -> String {
    let os = if cfg!(target_os = "windows") {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else if cfg!(target_arch = "x86_64") {
        "x64"
    } else {
        "unknown"
    };
    format!("{os}-{arch}")
}

fn tts_bin_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "llama-tts.exe"
    } else {
        "llama-tts"
    }
}

fn tts_expected_dir(home: Option<&Path>) -> String {
    let base = home.map(|p| p.to_path_buf()).unwrap_or_else(|| {
        std::env::current_dir()
            .map(|c| c.join(".devdata").join("tts"))
            .unwrap_or_else(|_| PathBuf::from(".devdata").join("tts"))
    });
    base.join("models")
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

fn tts_progress(
    inner: &Arc<Mutex<Inner>>,
    generation: u64,
    task: &str,
    weight: f64,
    done_weight: f64,
    got: u64,
    total: u64,
) {
    let inner_frac = if total > 0 {
        (got as f64 / total as f64).min(1.0)
    } else {
        0.0
    };
    let pct = ((done_weight + inner_frac * weight) * 10.0).round() / 10.0;
    progress_event(inner, generation, pct.min(99.9), task);
}

fn tts_bin_asset() -> Result<String, String> {
    let tag = std::env::var("COLANAS_TTS_BIN_TAG")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "b12138".to_string());
    let suffix = match platform_tag().as_str() {
        "win32-x64" => "bin-win-vulkan-x64.zip",
        "win32-arm64" => "bin-win-vulkan-arm64.zip",
        other => return Err(format!("一键下载目前只支持 Windows NAS（当前 {other}）")),
    };
    Ok(format!("llama-{tag}-{suffix}"))
}

fn fetch_model_hashes(agent: &ureq::Agent) -> HashMap<String, String> {
    let url =
        format!("https://modelscope.cn/api/v1/models/{TTS_REPO}/repo/files?Revision=master&Root=");
    let resp = match agent
        .get(&url)
        .set("User-Agent", "ColaNasOs-tts-model/1.0")
        .timeout(Duration::from_secs(20))
        .call()
    {
        Ok(r) => r,
        Err(_) => return HashMap::new(),
    };
    let text = resp.into_string().unwrap_or_default();
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let mut out = HashMap::new();
    if let Some(files) = v.pointer("/Data/Files").and_then(Value::as_array) {
        for f in files {
            let sha = f
                .get("Sha256")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase();
            let path = f.get("Path").and_then(Value::as_str).unwrap_or("");
            if !sha.is_empty() && !path.is_empty() {
                out.insert(path.to_string(), sha);
            }
        }
    }
    out
}

fn run_tts(
    inner: Arc<Mutex<Inner>>,
    generation: u64,
    stop: Arc<AtomicBool>,
    home: PathBuf,
) -> Result<(), String> {
    fs::create_dir_all(&home).map_err(|e| format!("创建 TTS 目录失败：{e}"))?;
    crate::paths::set_tts_home(&home.to_string_lossy());
    let agent = downloader::agent(120);
    let mut done_weight = 0.0_f64;

    // 1) 推理程序 llama-tts（包内已有则跳过）
    if resolve_tts_paths().bin.is_some() {
        done_weight += TTS_WEIGHTS[0];
    } else {
        phase_event(&inner, generation, "tts", "bin", "推理程序");
        let asset = tts_bin_asset()?;
        let zip_path = home.join(".cache").join(&asset);
        let bin_dir = home.join("llama").join(platform_tag());
        let mut ok = false;
        for mirror in ["https://gh-proxy.com/", "https://ghproxy.net/"] {
            if stop.load(Ordering::Relaxed) {
                return Err("已取消".to_string());
            }
            let url = format!(
                "{mirror}https://github.com/ggml-org/llama.cpp/releases/download/{}/{asset}",
                std::env::var("COLANAS_TTS_BIN_TAG")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "b12138".to_string())
            );
            let dw = done_weight;
            let res = downloader::download_file(
                &agent,
                &url,
                &zip_path,
                "ColaNasOs-tts-model/1.0",
                &stop,
                |got, total| {
                    tts_progress(&inner, generation, "bin", TTS_WEIGHTS[0], dw, got, total);
                },
            );
            match res {
                Ok(()) => {
                    if fs::metadata(&zip_path)
                        .map(|m| m.len() > 1_000_000)
                        .unwrap_or(false)
                    {
                        ok = true;
                        break;
                    }
                    let _ = fs::remove_file(&zip_path);
                }
                Err(e) if e == "已取消" => return Err(e),
                Err(_) => {}
            }
        }
        if !ok {
            return Err("所有 GitHub 镜像都失败，请检查网络后重试".to_string());
        }
        downloader::unzip_to(&zip_path, &bin_dir)?;
        let _ = fs::remove_file(&zip_path);
        if !bin_dir.join(tts_bin_name()).exists() {
            return Err("解压后没找到 llama-tts，包结构可能变了".to_string());
        }
        done_weight += TTS_WEIGHTS[0];
        tts_progress(&inner, generation, "bin", TTS_WEIGHTS[0], done_weight, 1, 1);
    }
    if stop.load(Ordering::Relaxed) {
        return Err("已取消".to_string());
    }

    // 2) 主模型 + 声码器（ModelScope → HF 镜像；sha256 从 ModelScope 元数据现取）
    let hashes = fetch_model_hashes(&agent);
    let model_dir = home.join("models").join("qwen3-tts");
    fs::create_dir_all(&model_dir).map_err(|e| format!("创建 TTS 模型目录失败：{e}"))?;
    for (i, name) in TTS_MODEL_FILES.iter().enumerate() {
        let task_idx = i + 1;
        let task_id = if task_idx == 1 { "model1" } else { "model2" };
        let label = if task_idx == 1 {
            "主模型"
        } else {
            "声码器"
        };
        let weight = TTS_WEIGHTS[task_idx];
        let dest = model_dir.join(name);
        if fs::metadata(&dest)
            .map(|m| m.len() > 10 * 1024 * 1024)
            .unwrap_or(false)
        {
            done_weight += weight;
            continue;
        }
        phase_event(&inner, generation, "tts", task_id, label);
        let sources = [
            format!("https://modelscope.cn/models/{TTS_REPO}/resolve/master/{name}"),
            format!("https://hf-mirror.com/{TTS_REPO}/resolve/main/{name}"),
        ];
        let mut ok = false;
        for base in &sources {
            if stop.load(Ordering::Relaxed) {
                return Err("已取消".to_string());
            }
            let dw = done_weight;
            let res = downloader::download_file(
                &agent,
                base,
                &dest,
                "ColaNasOs-tts-model/1.0",
                &stop,
                |got, total| {
                    tts_progress(&inner, generation, task_id, weight, dw, got, total);
                },
            );
            match res {
                Ok(()) => {
                    if fs::metadata(&dest)
                        .map(|m| m.len() > 10 * 1024 * 1024)
                        .unwrap_or(false)
                    {
                        ok = true;
                        break;
                    }
                }
                Err(e) if e == "已取消" => return Err(e),
                Err(_) => {}
            }
        }
        if !ok {
            return Err(format!("{name} 下载失败"));
        }
        if let Some(want) = hashes.get(*name) {
            phase_event(&inner, generation, "tts", task_id, &format!("校验 {label}"));
            let got = downloader::sha256_file(&dest)?;
            if got != *want {
                let _ = fs::remove_file(&dest);
                return Err(format!(
                    "{name} 校验失败（sha256 不符），已删除损坏文件，请重试"
                ));
            }
        }
        done_weight += weight;
        tts_progress(&inner, generation, task_id, weight, done_weight, 1, 1);
    }
    let mut miss = 0;
    if resolve_tts_paths().bin.is_none() {
        miss += 1;
    }
    for name in TTS_MODEL_FILES {
        if !model_dir.join(name).exists() {
            miss += 1;
        }
    }
    if miss > 0 {
        return Err(format!("下载后仍缺 {miss} 项"));
    }
    Ok(())
}

static TTS: LazyLock<Mutex<Manager>> = LazyLock::new(|| {
    Mutex::new(Manager {
        home: None,
        inner: Arc::new(Mutex::new(Inner {
            worker: None,
            generation: 0,
            state: RunState::idle(),
        })),
    })
});

pub fn configure_tts(data_dir: &str) {
    let home = Path::new(data_dir).join("tts");
    crate::paths::set_tts_home(&home.to_string_lossy());
    let mut m = TTS.lock().unwrap_or_else(|e| e.into_inner());
    m.home = Some(home);
}

fn tts_status_locked(m: &Manager) -> Value {
    {
        let mut g = lock_inner(&m.inner);
        if g.state.downloading && g.worker.is_none() {
            g.state = RunState {
                downloading: false,
                percent: 0.0,
                phase: String::new(),
                task: "error".to_string(),
                error: Some("下载进程已退出，请重试".to_string()),
            };
        }
    }
    let (installed, bin_ready, model_ready, model_dir) = probe_tts(m.home.as_deref());
    let mut g = lock_inner(&m.inner);
    if installed && g.state.downloading {
        g.worker = None;
        g.state = RunState {
            downloading: false,
            percent: 100.0,
            phase: "语音模型已下载".to_string(),
            task: "done".to_string(),
            error: None,
        };
    }
    let st = if installed {
        RunState {
            downloading: false,
            percent: 100.0,
            phase: "语音模型已下载".to_string(),
            task: "done".to_string(),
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
    let mut m = TTS.lock().unwrap_or_else(|e| e.into_inner());
    let before = tts_status_locked(&m);
    if before
        .get("installed")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || before
            .get("downloading")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    {
        return before;
    }
    let home = m.home.clone().unwrap_or_else(|| {
        std::env::current_dir()
            .map(|c| c.join(".devdata").join("tts"))
            .unwrap_or_else(|_| PathBuf::from(".devdata").join("tts"))
    });
    crate::paths::set_tts_home(&home.to_string_lossy());
    m.home = Some(home.clone());
    let (generation, stop) = begin_run(&m.inner, "bin");
    let inner = m.inner.clone();
    if let Err(e) = spawn_worker(inner.clone(), generation, stop, "tts", move |i, g, s| {
        run_tts(i, g, s, home)
    }) {
        let mut st = lock_inner(&inner);
        st.worker = None;
        st.state = RunState {
            downloading: false,
            percent: 0.0,
            phase: String::new(),
            task: "error".to_string(),
            error: Some(e),
        };
    }
    tts_status_locked(&m)
}

pub fn tts_cancel() -> Value {
    let m = TTS.lock().unwrap_or_else(|e| e.into_inner());
    cancel_run(&m.inner);
    tts_status_locked(&m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gguf_magic_check() {
        let dir = std::env::temp_dir().join(format!("colanas-gguf-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let ok = dir.join("ok.gguf");
        fs::write(&ok, b"GGUF1234").unwrap();
        assert!(is_gguf(&ok, 0));
        let bad = dir.join("bad.gguf");
        fs::write(&bad, b"<html>error</html>").unwrap();
        assert!(!is_gguf(&bad, 0));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn expected_dirs_follow_data_layout() {
        let home = Path::new("D:/data");
        assert!(
            expected_mt_dir(Some(home))
                .replace('\\', "/")
                .ends_with("data/models/mt")
        );
        assert!(
            tts_expected_dir(Some(home))
                .replace('\\', "/")
                .ends_with("data/models/qwen3-tts")
        );
    }
}

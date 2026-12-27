//! ort 运行时封装：进程级 Environment、会话缓存、**串行**会话创建（计划书 §5.8）。
//!
//! 与侧车 `main.js` 的 `session(path, key)` 对齐：按 key 缓存同一个 `InferenceSession`，
//! 图优化级别 `all`（`GraphOptimizationLevel::Level3`）；执行器由 [`crate::config::best_eps`]
//! 决定（默认 cpu）。缓存条目用 `Mutex<Session>` 包住，同一会话的推理天然串行。

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;

use crate::AiError;
use crate::config;

static ENV: OnceLock<Environment> = OnceLock::new();
static ENV_LOCK: Mutex<()> = Mutex::new(());
static SESSIONS: OnceLock<Mutex<HashMap<String, Arc<Mutex<Session>>>>> = OnceLock::new();

fn environment() -> Result<&'static Environment, AiError> {
    if let Some(e) = ENV.get() {
        return Ok(e);
    }
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if ENV.get().is_none() {
        // 加载与 onnxruntime-node 1.20.0 同一个动态库（计划书 §5.8 对齐 ORT 1.20）
        let dylib = config::find_ort_dylib().ok_or_else(|| {
            AiError::Ort("onnxruntime 1.20 dylib not found (set COLANAS_ORT_DYLIB)".to_string())
        })?;
        let env = ort::init_from(&dylib)
            .map_err(|e| AiError::Ort(format!("load {}: {e}", dylib.display())))?
            .with_name("colanas-ai")
            .build()
            .map_err(|e| AiError::Ort(e.to_string()))?;
        let _ = ENV.set(env);
    }
    Ok(ENV.get().expect("environment initialized"))
}

fn ort_err(e: impl std::fmt::Display) -> AiError {
    AiError::Ort(e.to_string())
}

/// 取（或首次创建并缓存）模型会话。整个创建过程持有缓存锁，保证**会话创建串行**。
pub fn session(key: &str, path: &Path) -> Result<Arc<Mutex<Session>>, AiError> {
    let cache = SESSIONS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = map.get(key) {
        return Ok(Arc::clone(s));
    }
    if !path.is_file() {
        return Err(AiError::Model(format!(
            "{}: model not found",
            path.display()
        )));
    }
    let env = environment()?;
    let mut builder = Session::builder(env)
        .map_err(ort_err)?
        // 对齐侧车 graphOptimizationLevel: 'all' → ORT_ENABLE_ALL（注意 ort 的 Level3 是 ORT_ENABLE_LAYOUT，1.20 无此级）
        .with_optimization_level(GraphOptimizationLevel::All)
        .map_err(ort_err)?;
    // 仅当 `COLANAS_PHOTO_AI_GPU=1` 且构建编入 cuda 时给会话挂 CUDA EP；默认保持 cpu。
    #[cfg(feature = "cuda")]
    if config::best_eps().contains(&"cuda") {
        builder = builder
            .with_execution_providers([ort::ep::CUDA::default().build()])
            .map_err(ort_err)?;
    }
    let session = builder
        .commit_from_file(path)
        .map_err(|e| AiError::Ort(format!("{}: {e}", path.display())))?;
    let arc = Arc::new(Mutex::new(session));
    map.insert(key.to_string(), Arc::clone(&arc));
    Ok(arc)
}

/// 已创建会话的 key 列表（诊断用）。
pub fn cached_keys() -> Vec<String> {
    match SESSIONS.get() {
        Some(m) => m
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect(),
        None => Vec::new(),
    }
}

/// 清空会话缓存（photo AI 切换 gpuPrefer 或停机时调用；已在执行的会话由调用方 Arc 持有，自然结束）。
pub fn clear_sessions() {
    if let Some(m) = SESSIONS.get() {
        m.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

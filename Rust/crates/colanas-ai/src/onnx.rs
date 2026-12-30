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
use ort::session::builder::{GraphOptimizationLevel, SessionBuilder};

use crate::AiError;
use crate::config;

static ENV: OnceLock<Environment> = OnceLock::new();
static ENV_LOCK: Mutex<()> = Mutex::new(());
static SESSIONS: OnceLock<Mutex<HashMap<String, Arc<Mutex<Session>>>>> = OnceLock::new();

fn base_builder(env: &Environment) -> Result<SessionBuilder, AiError> {
    Session::builder(env)
        .map_err(ort_err)?
        // 对齐侧车 graphOptimizationLevel: 'all' → ORT_ENABLE_ALL（注意 ort 的 Level3 是 ORT_ENABLE_LAYOUT，1.20 无此级）
        .with_optimization_level(GraphOptimizationLevel::All)
        .map_err(ort_err)
}

/// 给 builder 挂载指定加速 EP（dml / cuda）；未编入该 feature 或未知 EP 返回 None。
fn attach_ep(builder: SessionBuilder, ep: &str) -> Result<Option<SessionBuilder>, AiError> {
    match ep {
        #[cfg(feature = "dml")]
        "dml" => {
            let b = builder
                .with_execution_providers([ort::ep::DirectML::default().build()])
                .map_err(ort_err)?;
            Ok(Some(b))
        }
        #[cfg(feature = "cuda")]
        "cuda" => {
            let b = builder
                .with_execution_providers([ort::ep::CUDA::default().build()])
                .map_err(ort_err)?;
            Ok(Some(b))
        }
        _ => {
            let _ = builder;
            Ok(None)
        }
    }
}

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
    let mut eps = config::best_eps();
    // 人脸检测/关键点模型（lmk/edgeface）在 DirectML 上个别样本会漏检（golden 实测 s003 faces 0 vs CPU 4），
    // 这两路固定 CPU 保精度；CLIP/places/OCR/activity 等重模型仍可走 GPU EP。
    if matches!(key, "lmk" | "edgeface") {
        eps = vec!["cpu"];
    }
    let mut session: Option<Session> = None;
    if eps.iter().any(|e| *e != "cpu") {
        // 逐个尝试加速 EP（优先级 dml → cuda）：运行期 ORT DLL 缺少 provider 或模型不兼容时
        // 自动回落到下一个 EP / CPU，不影响默认 CPU 路径与 golden。
        for ep in eps.iter().filter(|e| **e != "cpu") {
            let attempt = (|| -> Result<Session, AiError> {
                let mut b = attach_ep(base_builder(env)?, ep)?
                    .ok_or_else(|| AiError::Ort(format!("EP {ep} 未编入当前构建")))?;
                b.commit_from_file(path)
                    .map_err(|e| AiError::Ort(format!("{}: {e}", path.display())))
            })();
            match attempt {
                Ok(s) => {
                    tracing::info!(key, ep = *ep, "photo-ai session EP active");
                    crate::elog!("[colanas-ai] session {key} using EP {ep}");
                    session = Some(s);
                    break;
                }
                Err(e) => {
                    tracing::warn!(key, ep = *ep, error = %e, "photo-ai EP unavailable, falling back to cpu");
                    crate::elog!("[colanas-ai] EP {ep} unavailable for {key}: {e}; falling back");
                }
            }
        }
    }
    let session = match session {
        Some(s) => s,
        None => {
            let mut b = base_builder(env)?;
            b.commit_from_file(path)
                .map_err(|e| AiError::Ort(format!("{}: {e}", path.display())))?
        }
    };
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

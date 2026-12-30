//! colanas-ai：P4-T3 落地（ort 同进程 + photo-ai：faceLandMark/edgeface/places365/CLIP/OCR/activity/semantic）。
//!
//! 对照 `sidecars/photo-ai/*` 与 `sidecars/ai-infer/main.js`（见计划书 §5.6 / §5.8）：
//! - ONNX Runtime：`ort` crate（2.0.0-rc.15，`load-dynamic` + `api-20`），运行时加载与
//!   onnxruntime-node 1.20.0 同一个动态库（默认 `node_modules/onnxruntime-node/bin/napi-v3/<平台>/<架构>/`，
//!   `COLANAS_ORT_DYLIB` 可覆盖）；**不**用默认下载的 ORT 1.31（量化 CLIP 模型与侧车余弦仅 0.9942，
//!   1.20 同库为 1.000000）；
//! - 执行器（EP）：白名单 `dml/cuda/cpu`，**永不启用 webgpu**；默认 cpu，
//!   `COLANAS_PHOTO_AI_GPU=1` 才尝试加速 EP，`COLANAS_PHOTO_AI_FORCE_CPU=1` 强制 cpu；
//! - 模型文件路径与侧车一致（`COLANAS_MODEL_DIR` / `<repo>/vendor/models`），不改模型文件；
//! - 会话按 key 缓存且**创建串行**（[`onnx::session`]）。
//!
//! 已落地管线：配置/EP 策略、ort 会话管理、ffmpeg raw 解码封装（含 `decode_many` 一次多路解码）、
//! 预处理工具、CLIP 视觉特征、places365 + sceneBlend 场景融合、faceLandMark + edgeface 人脸、
//! activity（SigLIP2）、semantic（查询解析）、ppocrv6 OCR、`pipeline::analyze` 编排。
//! EP：默认编入 DirectML（dml，Windows 任意 DX12 GPU；运行期不可用时自动回落 CPU），可选 feature `cuda`。
//! 未落地：ai-infer（LLM 侧，计划书 §5.6 另述）。

/// 写 stderr 但不 panic：管道被父进程关闭后 `eprintln!` 会直接 panic（std::io::stdio，
/// 见 W-010），这里改走 `writeln!` 并忽略写错误。
#[macro_export]
macro_rules! elog {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}

pub mod activity;
pub mod config;
pub mod faces;
pub mod ffmpeg;
pub mod ocr;
pub mod onnx;
pub mod pipeline;
pub mod preprocess;
pub mod scene;
pub mod semantic;
pub mod vision;

/// colanas-ai 统一错误类型；`code()` 与 photo-ai sidecar 的错误码对齐。
#[derive(Debug, thiserror::Error)]
pub enum AiError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("ort: {0}")]
    Ort(String),
    #[error("model: {0}")]
    Model(String),
    #[error("ffmpeg not found")]
    NoFfmpeg,
    #[error("ffmpeg ({code:?}): {detail}")]
    Ffmpeg { code: Option<i32>, detail: String },
    #[error("{0}")]
    BadParam(&'static str),
    #[error("src not found")]
    NoSrc,
}

impl AiError {
    /// 与 `sidecars/photo-ai/main.js` 的 `err.code` 对应。
    pub fn code(&self) -> &'static str {
        match self {
            AiError::NoFfmpeg => "E_NO_FFMPEG",
            AiError::NoSrc => "E_NO_SRC",
            AiError::BadParam(_) => "E_BAD_PARAM",
            AiError::Io(_) => "E_PHOTO_AI",
            AiError::Ort(_) | AiError::Model(_) | AiError::Ffmpeg { .. } => "E_PHOTO_AI",
        }
    }
}

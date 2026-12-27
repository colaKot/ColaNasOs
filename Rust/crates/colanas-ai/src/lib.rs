//! colanas-ai：P4-T3 落地（ort 同进程 + photo-ai：faceLandMark/edgeface/places365/CLIP/OCR/activity/semantic）。
//!
//! 对照 `sidecars/photo-ai/*` 与 `sidecars/ai-infer/main.js`（见计划书 §5.6 / §5.8）：
//! - ONNX Runtime：`ort` crate（2.0.0-rc.15，随 crate 下载预编译 ORT 1.31；ops 兼容 1.20 产物）；
//! - 执行器（EP）：白名单 `dml/cuda/cpu`，**永不启用 webgpu**；默认 cpu，
//!   `COLANAS_PHOTO_AI_GPU=1` 才尝试加速 EP，`COLANAS_PHOTO_AI_FORCE_CPU=1` 强制 cpu；
//! - 模型文件路径与侧车一致（`COLANS_MODEL_DIR` / `<repo>/vendor/models`），不改模型文件；
//! - 会话按 key 缓存且**创建串行**（[`onnx::session`]）。
//!
//! 当前切片已落地：配置/EP 策略、ort 会话管理、ffmpeg raw 解码封装、预处理工具、CLIP 视觉特征、
//! places365 场景 logits 与标签。人脸（faceLandMark/edgeface）、OCR、活动、语义与 golden 对照留待后续切片。

pub mod config;
pub mod ffmpeg;
pub mod onnx;
pub mod preprocess;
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
}

impl AiError {
    /// 与 `sidecars/photo-ai/main.js` 的 `err.code` 对应。
    pub fn code(&self) -> &'static str {
        match self {
            AiError::NoFfmpeg => "E_NO_FFMPEG",
            AiError::BadParam(_) => "E_BAD_PARAM",
            AiError::Io(_) => "E_PHOTO_AI",
            AiError::Ort(_) | AiError::Model(_) | AiError::Ffmpeg { .. } => "E_PHOTO_AI",
        }
    }
}

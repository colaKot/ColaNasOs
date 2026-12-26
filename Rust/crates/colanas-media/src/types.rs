//! `colanas-media` 公共参数/结果类型（与 `sidecars/media/main.js` 的 JSON 字段逐名对齐）。

use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub type ProgressCallback = Arc<dyn Fn(EncodeProgressData) + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaError {
    pub code: String,
    pub message: String,
}

impl MediaError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        MediaError {
            code: code.to_string(),
            message: message.into(),
        }
    }
    pub fn param(message: impl Into<String>) -> Self {
        Self::new("E_PARAM", message)
    }
    pub fn no_src(src: &str) -> Self {
        Self::new("E_NO_SRC", format!("src not found: {src}"))
    }
    pub fn ffmpeg(message: impl Into<String>) -> Self {
        Self::new("E_FFMPEG", message)
    }
}

impl fmt::Display for MediaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for MediaError {}

pub type MediaResult<T> = Result<T, MediaError>;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ThumbParams {
    pub src: String,
    pub dst: String,
    pub size: Option<f64>,
    pub quality: Option<f64>,
    pub at: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThumbResult {
    pub dst: String,
    pub ms: f64,
    pub attempt: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TrickplayParams {
    pub src: String,
    pub dst: String,
    pub start_sec: Option<f64>,
    pub span_sec: Option<f64>,
    pub step_sec: Option<f64>,
    pub thumb_w: Option<f64>,
    pub cols: Option<f64>,
    pub rows: Option<f64>,
    pub quality: Option<f64>,
    pub hwaccel: Option<bool>,
    /// 本张实际抽几帧（服务端传；不传/<=1 走 fps 兜底路径）
    pub frames: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TrickplayResult {
    pub dst: String,
    pub ext: String,
    pub ms: f64,
    #[serde(rename = "cellW")]
    pub cell_w: u32,
    #[serde(rename = "cellH")]
    pub cell_h: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TranscodeParams {
    pub src: String,
    pub dst: String,
    pub preset: Option<String>,
    pub options: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TranscodeResult {
    pub dst: String,
    pub ms: f64,
    pub reused: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HlsParams {
    pub src: String,
    pub dir: String,
    pub preset: Option<String>,
    pub codec: Option<String>,
    pub height: Option<f64>,
    pub video_kbps: Option<f64>,
    pub subtitle: Option<String>,
    pub audio_filter: Option<String>,
    pub timeout_ms: Option<f64>,
    pub audio_index: Option<f64>,
    pub hdr_to_sdr: Option<bool>,
    pub tone_map: Option<bool>,
    pub passthrough: Option<bool>,
    pub src_video_codec: Option<String>,
    pub src_audio_codec: Option<String>,
    pub seek_ms: Option<f64>,
    pub limit_ms: Option<f64>,
    pub hwaccel: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HlsSourceSummary {
    pub codec: String,
    #[serde(rename = "pixFmt")]
    pub pix_fmt: String,
    #[serde(rename = "dvProfile")]
    pub dv_profile: u32,
    pub hi10p: bool,
    #[serde(rename = "hdrKind")]
    pub hdr_kind: String,
    #[serde(rename = "hasHdrMeta")]
    pub has_hdr_meta: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HlsResult {
    pub dir: String,
    pub segments: usize,
    pub duration_ms: u64,
    pub ms: f64,
    pub codec: String,
    pub container: String,
    pub copy_video: bool,
    pub audio_copy: bool,
    pub playlist: String,
    pub encoder: String,
    pub decoder: String,
    pub pipeline: String,
    pub vendor: String,
    pub source: HlsSourceSummary,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EncodeParams {
    pub src: String,
    pub dir: String,
    pub preset: Option<String>,
    pub codec: Option<String>,
    pub height: Option<f64>,
    pub video_kbps: Option<f64>,
    pub audio_index: Option<f64>,
    pub audio_bitrate_kbps: Option<f64>,
    pub subtitle_mode: Option<String>,
    pub subtitle: Option<String>,
    pub audio_filter: Option<String>,
    pub hwaccel: Option<String>,
    pub hdr_to_sdr: Option<bool>,
    pub tone_map: Option<bool>,
    pub passthrough: Option<bool>,
    pub src_video_codec: Option<String>,
    pub src_audio_codec: Option<String>,
    pub duration_ms: Option<f64>,
    pub timeout_ms: Option<f64>,
    pub file: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EncodeProgressData {
    pub dir: String,
    pub file: String,
    pub percent: f64,
    pub out_time_ms: i64,
    pub total_ms: f64,
    pub speed: String,
    pub elapsed_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EncodeResult {
    pub dir: String,
    pub file: String,
    pub dst: String,
    pub bytes: u64,
    pub duration_ms: f64,
    pub codec: String,
    pub container: String,
    pub encoder: String,
    pub decoder: String,
    pub pipeline: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub degraded_to_cpu: Option<bool>,
    pub ms: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CancelParams {
    pub dir: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CancelResult {
    pub canceled: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SubtitleTracksParams {
    pub src: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubtitleTrackInfo {
    pub index: usize,
    pub lang: Option<String>,
    pub codec: String,
    pub text: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubtitleTracksResult {
    pub tracks: Vec<SubtitleTrackInfo>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExtractSubtitleResult {
    pub dst: String,
    pub ms: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BenchParams {
    pub src: String,
    pub dir: String,
    pub count: Option<f64>,
    pub size: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BenchResult {
    pub count: usize,
    pub ms: f64,
    pub throughput: f64,
    pub concurrency: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Stats {
    pub thumbs: i64,
    pub transcodes: i64,
    pub reused: i64,
    pub fails: i64,
}

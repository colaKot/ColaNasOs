//! colanas-media：P3-T1 媒体引擎（ffmpeg 编排 thumb/trickplay/transcode/hls/subtitle/encode）。
//!
//! 对照 `sidecars/media/main.js` + `gpu-pipeline.js` + `source-probe.js` +
//! `kernel/sidecar/media-bridge.ts`（见计划书 §5.6 / §5.8）。

pub mod bridge;
pub mod engine;
pub mod gpu_pipeline;
pub mod play_quality;
pub mod process;
pub mod source_probe;
pub mod transcode;
pub mod types;

pub use bridge::{
    BridgeProgressCallback, EncodeBridgeResult, EncodeOptions, EncodeProgress, HlsBridgeResult,
    HlsOptions, MediaBridge, ThumbBridgeResult, TranscodeBridgeResult, TrickplayTileOpts,
};
pub use engine::MediaEngine;
pub use source_probe::SourceInfo;
pub use types::*;

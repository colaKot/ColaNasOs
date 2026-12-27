//! 媒体能力桥（逐语义对齐 `kernel/sidecar/media-bridge.ts`）。
//!
//! TS 版本通过 Node 子进程 sidecar 调用 `sidecars/media/main.js`；Rust 版直接持有
//! [`MediaEngine`]，方法名、默认值、返回值归一化与「依赖不可用 → `E_MEDIA_UNAVAILABLE`」
//! 语义保持一致。桥不模拟脚本探测：`available()` 只看禁用开关与 ffmpeg 是否存在。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::engine::MediaEngine;
use crate::process::executable_exists;
use crate::types::{
    CancelParams, EncodeParams, EncodeProgressData, EncodeResult, HlsParams, HlsResult,
    HlsSourceSummary, MediaError, MediaResult, SubtitleTrackInfo, SubtitleTracksParams,
    ThumbParams, TranscodeParams, TrickplayParams, TrickplayResult,
};

pub type BridgeProgressCallback = Arc<dyn Fn(EncodeProgress) + Send + Sync>;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThumbBridgeResult {
    pub ms: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TranscodeBridgeResult {
    pub ms: f64,
    pub reused: bool,
}

#[derive(Clone, Debug, Default)]
pub struct TrickplayTileOpts {
    pub start_sec: f64,
    pub span_sec: f64,
    pub step_sec: Option<f64>,
    pub thumb_w: f64,
    pub cols: f64,
    pub rows: f64,
    pub hwaccel: Option<bool>,
    pub frames: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HlsOptions {
    pub preset: Option<String>,
    pub codec: Option<String>,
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
    /// videoPlayer 透传：转码设置里的 hwaccel（auto/nvenc/qsv/amf/cpu）
    pub hwaccel: Option<String>,
    /// 片源高度（sidecar 时代取 min(片源, 档位)，矮片源不放大）
    pub height: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HlsBridgeResult {
    pub segments: usize,
    pub ms: f64,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_video: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_copy: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encoder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decoder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pipeline: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<HlsSourceSummary>,
}

/// `EncodeOptions`（与 media-bridge.ts 一致；不含引擎层的 toneMap/passthrough/file）。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EncodeOptions {
    pub preset: String,
    pub codec: Option<String>,
    pub height: Option<f64>,
    pub video_kbps: Option<f64>,
    pub audio_index: Option<f64>,
    pub audio_bitrate_kbps: Option<f64>,
    pub subtitle_mode: Option<String>,
    pub audio_filter: Option<String>,
    pub hwaccel: Option<String>,
    pub hdr_to_sdr: Option<bool>,
    pub src_video_codec: Option<String>,
    pub duration_ms: Option<f64>,
    pub timeout_ms: Option<f64>,
}

/// 编码进度（桥层归一化后，不含 dir/file，只有回调所在任务才拿得到）。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EncodeProgress {
    pub percent: f64,
    pub out_time_ms: i64,
    pub total_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed: Option<String>,
    pub elapsed_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EncodeBridgeResult {
    pub dir: String,
    pub file: String,
    pub dst: String,
    pub bytes: u64,
    pub duration_ms: f64,
    pub codec: String,
    pub container: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encoder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decoder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pipeline: Option<String>,
    pub degraded_to_cpu: bool,
    pub ms: i64,
}

pub struct MediaBridge {
    engine: MediaEngine,
    closed: AtomicBool,
    started: AtomicBool,
}

impl Default for MediaBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl MediaBridge {
    pub fn new() -> Self {
        Self::with_engine(MediaEngine::new())
    }

    pub fn with_ffmpeg(ffmpeg: impl Into<String>) -> Self {
        Self::with_engine(MediaEngine::with_ffmpeg(ffmpeg))
    }

    pub fn with_engine(engine: MediaEngine) -> Self {
        MediaBridge {
            engine,
            closed: AtomicBool::new(false),
            started: AtomicBool::new(false),
        }
    }

    pub fn engine(&self) -> &MediaEngine {
        &self.engine
    }

    /// 对齐 `MediaBridge.available()`：关闭 / 禁用开关 / ffmpeg 缺失都返回 false。
    pub fn available(&self) -> bool {
        if self.closed.load(Ordering::SeqCst) {
            return false;
        }
        if std::env::var("COLANAS_MEDIA_SIDECAR_DISABLED")
            .ok()
            .as_deref()
            == Some("1")
        {
            return false;
        }
        executable_exists(self.engine.ffmpeg_path())
    }

    /// 对齐 TS 桥生命周期：首次成功请求前为 `stopped`，启动后可用即 `ready`，停止后回到 `stopped`。
    pub fn state(&self) -> &'static str {
        if !self.closed.load(Ordering::SeqCst)
            && self.started.load(Ordering::SeqCst)
            && self.available()
        {
            "ready"
        } else {
            "stopped"
        }
    }

    fn ensure(&self) -> MediaResult<()> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(MediaError::new(
                "E_MEDIA_UNAVAILABLE",
                "media bridge 已停止",
            ));
        }
        if std::env::var("COLANAS_MEDIA_SIDECAR_DISABLED")
            .ok()
            .as_deref()
            == Some("1")
        {
            return Err(MediaError::new(
                "E_MEDIA_UNAVAILABLE",
                "media bridge 已被 COLANAS_MEDIA_SIDECAR_DISABLED=1 关闭",
            ));
        }
        if !executable_exists(self.engine.ffmpeg_path()) {
            return Err(MediaError::new(
                "E_MEDIA_UNAVAILABLE",
                "未找到 ffmpeg（设置 COLANAS_FFMPEG 或 npm run ffmpeg:fetch）",
            ));
        }
        self.started.store(true, Ordering::SeqCst);
        Ok(())
    }

    pub async fn thumb(
        &self,
        src: &str,
        dst: &str,
        size: f64,
        at_sec: f64,
    ) -> MediaResult<ThumbBridgeResult> {
        self.ensure()?;
        let r = self
            .engine
            .thumb(ThumbParams {
                src: src.to_string(),
                dst: dst.to_string(),
                size: Some(size),
                quality: None,
                at: if at_sec > 0.0 { Some(at_sec) } else { None },
            })
            .await?;
        Ok(ThumbBridgeResult { ms: r.ms })
    }

    pub async fn trickplay_tile(
        &self,
        src: &str,
        dst: &str,
        opts: TrickplayTileOpts,
    ) -> MediaResult<TrickplayResult> {
        self.ensure()?;
        self.engine
            .trickplay(TrickplayParams {
                src: src.to_string(),
                dst: dst.to_string(),
                start_sec: Some(opts.start_sec),
                span_sec: Some(opts.span_sec),
                step_sec: opts.step_sec,
                thumb_w: Some(opts.thumb_w),
                cols: Some(opts.cols),
                rows: Some(opts.rows),
                quality: None,
                hwaccel: opts.hwaccel,
                frames: opts.frames,
            })
            .await
    }

    pub async fn transcode(
        &self,
        src: &str,
        dst: &str,
        preset: &str,
        options: Option<Value>,
    ) -> MediaResult<TranscodeBridgeResult> {
        self.ensure()?;
        let r = self
            .engine
            .transcode(TranscodeParams {
                src: src.to_string(),
                dst: dst.to_string(),
                preset: Some(preset.to_string()),
                options,
            })
            .await?;
        Ok(TranscodeBridgeResult {
            ms: r.ms,
            reused: r.reused,
        })
    }

    pub async fn hls(
        &self,
        src: &str,
        dir: &str,
        opts: HlsOptions,
    ) -> MediaResult<HlsBridgeResult> {
        self.ensure()?;
        let params = HlsParams {
            src: src.to_string(),
            dir: dir.to_string(),
            preset: opts.preset,
            codec: opts.codec,
            subtitle: opts.subtitle,
            audio_filter: opts.audio_filter,
            timeout_ms: opts.timeout_ms,
            audio_index: opts.audio_index,
            hdr_to_sdr: opts.hdr_to_sdr,
            tone_map: opts.tone_map,
            passthrough: opts.passthrough,
            src_video_codec: opts.src_video_codec,
            src_audio_codec: opts.src_audio_codec,
            seek_ms: opts.seek_ms,
            limit_ms: opts.limit_ms,
            hwaccel: opts.hwaccel,
            height: opts.height,
            video_kbps: None,
        };
        let r = self.engine.hls(params).await?;
        Ok(hls_to_bridge(r))
    }

    pub async fn encode(
        &self,
        src: &str,
        dir: &str,
        opts: EncodeOptions,
        on_progress: Option<BridgeProgressCallback>,
    ) -> MediaResult<EncodeBridgeResult> {
        self.ensure()?;
        let dir_owned = dir.to_string();
        let cb = on_progress.map(|cb| {
            let filter_dir = dir_owned.clone();
            Arc::new(move |d: EncodeProgressData| {
                if d.dir != filter_dir {
                    return;
                }
                cb(EncodeProgress {
                    percent: d.percent,
                    out_time_ms: d.out_time_ms,
                    total_ms: d.total_ms,
                    speed: Some(d.speed),
                    elapsed_ms: d.elapsed_ms,
                });
            }) as crate::types::ProgressCallback
        });
        let r = self
            .engine
            .encode(
                EncodeParams {
                    src: src.to_string(),
                    dir: dir.to_string(),
                    preset: Some(opts.preset),
                    codec: opts.codec,
                    height: opts.height,
                    video_kbps: opts.video_kbps,
                    audio_index: opts.audio_index,
                    audio_bitrate_kbps: opts.audio_bitrate_kbps,
                    subtitle_mode: opts.subtitle_mode,
                    subtitle: None,
                    audio_filter: opts.audio_filter,
                    hwaccel: opts.hwaccel,
                    hdr_to_sdr: opts.hdr_to_sdr,
                    tone_map: None,
                    passthrough: None,
                    src_video_codec: opts.src_video_codec,
                    src_audio_codec: None,
                    duration_ms: opts.duration_ms,
                    timeout_ms: opts.timeout_ms,
                    file: None,
                },
                cb,
            )
            .await?;
        Ok(encode_to_bridge(r))
    }

    pub async fn cancel(&self, dir: &str) -> bool {
        if self.closed.load(Ordering::SeqCst) || !self.started.load(Ordering::SeqCst) {
            return false;
        }
        self.engine
            .cancel(CancelParams {
                dir: dir.to_string(),
            })
            .await
            .map(|r| r.canceled)
            .unwrap_or(false)
    }

    /// 文件不可解析 / 任何失败都按「没有字幕轨」返回空数组（与 TS 桥一致，不抛错）。
    pub async fn subtitle_tracks(&self, src: &str) -> Vec<SubtitleTrackInfo> {
        if self.ensure().is_err() {
            return Vec::new();
        }
        self.engine
            .subtitle_tracks(SubtitleTracksParams {
                src: src.to_string(),
            })
            .await
            .map(|r| r.tracks)
            .unwrap_or_default()
    }

    pub async fn extract_subtitle(
        &self,
        src: &str,
        index: i64,
        dst: &str,
        format: &str,
    ) -> MediaResult<()> {
        self.ensure()?;
        self.engine
            .extract_subtitle(src, index, dst, format)
            .await
            .map(|_| ())
    }

    pub async fn stop(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

fn hls_to_bridge(r: HlsResult) -> HlsBridgeResult {
    HlsBridgeResult {
        segments: r.segments,
        ms: r.ms,
        duration_ms: r.duration_ms,
        codec: Some(r.codec),
        container: Some(r.container),
        copy_video: Some(r.copy_video),
        audio_copy: Some(r.audio_copy),
        encoder: Some(r.encoder),
        decoder: Some(r.decoder),
        pipeline: Some(r.pipeline),
        vendor: Some(r.vendor),
        source: Some(r.source),
    }
}

fn encode_to_bridge(r: EncodeResult) -> EncodeBridgeResult {
    EncodeBridgeResult {
        dir: r.dir,
        file: r.file,
        dst: r.dst,
        bytes: r.bytes,
        duration_ms: r.duration_ms,
        codec: r.codec,
        container: r.container,
        encoder: Some(r.encoder),
        decoder: Some(r.decoder),
        pipeline: Some(r.pipeline),
        degraded_to_cpu: r.degraded_to_cpu.unwrap_or(false),
        ms: r.ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_result_defaults_and_shapes() {
        let r = EncodeBridgeResult {
            dir: "d".into(),
            file: "out.mkv".into(),
            dst: "d/out.mkv".into(),
            bytes: 1,
            duration_ms: 1000.0,
            codec: "h264".into(),
            container: "mkv".into(),
            encoder: Some("copy".into()),
            decoder: Some("copy".into()),
            pipeline: Some("copy".into()),
            degraded_to_cpu: false,
            ms: 5,
        };
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["degradedToCpu"], false);
        assert_eq!(v["durationMs"], 1000.0);
        let o: EncodeOptions =
            serde_json::from_value(serde_json::json!({"preset":"720p_3m","videoKbps":1200}))
                .unwrap();
        assert_eq!(o.preset, "720p_3m");
        assert_eq!(o.video_kbps, Some(1200.0));
    }
}

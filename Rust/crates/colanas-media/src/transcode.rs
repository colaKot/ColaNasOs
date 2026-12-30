//! HLS 与单文件 encode 的编码方案（`resolveEncodePlan`）及候选链回退。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::{Value, json};

use crate::engine::{HwEncoders, MediaEngine, ProgressFn, RunRails, WatchCfg};
use crate::gpu_pipeline::{DecodePlan, PipelineCtx, build_plans, cpu_filter, cpu_plan, gpu_filter};
use crate::play_quality::{PLAY_QUALITY, PresetRow};
use crate::process::{now_ms, num_or, num_or_opt, num_str, read_playlist_duration_ms};
use crate::source_probe::SourceInfo;
use crate::types::{
    EncodeParams, EncodeProgressData, EncodeResult, HlsParams, HlsResult, HlsSourceSummary,
    MediaError, MediaResult, ProgressCallback,
};

pub(crate) struct EncodePlanRequest {
    pub src: String,
    pub preset: Option<String>,
    pub codec: Option<String>,
    pub height: Option<f64>,
    pub video_kbps: Option<f64>,
    pub subtitle: Option<String>,
    pub audio_filter: Option<String>,
    pub audio_index: Option<f64>,
    pub hdr_to_sdr: Option<bool>,
    pub tone_map: Option<bool>,
    pub passthrough: Option<bool>,
    pub src_video_codec: Option<String>,
    pub src_audio_codec: Option<String>,
    pub timeout_ms: Option<f64>,
    pub hwaccel: Option<String>,
}

impl From<&HlsParams> for EncodePlanRequest {
    fn from(p: &HlsParams) -> Self {
        EncodePlanRequest {
            src: p.src.clone(),
            preset: p.preset.clone(),
            codec: p.codec.clone(),
            height: p.height,
            video_kbps: p.video_kbps,
            subtitle: p.subtitle.clone(),
            audio_filter: p.audio_filter.clone(),
            audio_index: p.audio_index,
            hdr_to_sdr: p.hdr_to_sdr,
            tone_map: p.tone_map,
            passthrough: p.passthrough,
            src_video_codec: p.src_video_codec.clone(),
            src_audio_codec: p.src_audio_codec.clone(),
            timeout_ms: p.timeout_ms,
            hwaccel: p.hwaccel.clone(),
        }
    }
}

impl From<&EncodeParams> for EncodePlanRequest {
    fn from(p: &EncodeParams) -> Self {
        EncodePlanRequest {
            src: p.src.clone(),
            preset: p.preset.clone(),
            codec: p.codec.clone(),
            height: p.height,
            video_kbps: p.video_kbps,
            subtitle: p.subtitle.clone(),
            audio_filter: p.audio_filter.clone(),
            audio_index: p.audio_index,
            hdr_to_sdr: p.hdr_to_sdr,
            tone_map: p.tone_map,
            passthrough: p.passthrough,
            src_video_codec: p.src_video_codec.clone(),
            src_audio_codec: p.src_audio_codec.clone(),
            timeout_ms: p.timeout_ms,
            hwaccel: p.hwaccel.clone(),
        }
    }
}

#[allow(dead_code)]
pub(crate) struct ResolvedPlan {
    pub preset_row: PresetRow,
    pub height: i64,
    pub source: SourceInfo,
    pub source_needs_tonemap: bool,
    pub hdr_to_sdr: bool,
    pub src_codec: String,
    pub src_mapped: String,
    pub want_codec: String,
    pub copy_video: bool,
    pub target_kbps: f64,
    pub scale: String,
    pub subtitle_filter: String,
    pub tail_parts: Vec<String>,
    pub pipeline_ctx: PipelineCtx,
    pub timeout_ms: u64,
    pub prefer: String,
    pub audio_index: i64,
    pub audio_filter: String,
    pub audio_copy: bool,
    pub passthrough: bool,
    pub hw: HwEncoders,
    pub output_codec: String,
    pub plans: Vec<DecodePlan>,
}

pub(crate) fn escape_filter_path(p: &str) -> String {
    p.replace('\\', "/")
        .replace(':', "\\:")
        .replace('\'', "\\'")
}

fn subtitle_truthy(s: &Option<String>) -> bool {
    s.as_deref().map(|v| !v.is_empty()).unwrap_or(false)
}

fn map_src_codec(codec: &str) -> String {
    if codec.contains("h264") || codec.contains("avc") {
        "h264".to_string()
    } else if codec.contains("hevc") || codec.contains("h265") {
        "h265".to_string()
    } else if codec.contains("av1") {
        "av1".to_string()
    } else {
        String::new()
    }
}

struct HlsAttemptOut {
    segments: usize,
    duration_ms: u64,
    ms: f64,
    codec: String,
    container: String,
    copy_video: bool,
    audio_copy: bool,
    playlist: String,
    encoder: String,
    decoder: String,
    pipeline: String,
    vendor: String,
    source: HlsSourceSummary,
}

struct EncodeCandidateOut {
    codec: String,
    encoder: String,
    decoder: String,
    pipeline: String,
}

impl MediaEngine {
    pub(crate) async fn resolve_encode_plan(
        &self,
        req: &EncodePlanRequest,
        tag: &str,
    ) -> MediaResult<ResolvedPlan> {
        let q = &*PLAY_QUALITY;
        let preset_row = q.preset_row(req.preset.as_deref().unwrap_or("")).clone();
        let src_height = num_or_opt(req.height, 0.0).round() as i64;
        let preset_height = preset_row.height;
        let wanted_height = if src_height > 0 && preset_height > 0 {
            src_height.min(preset_height)
        } else if preset_height != 0 {
            preset_height
        } else {
            src_height
        };
        let height = if wanted_height > 0 {
            wanted_height - wanted_height.rem_euclid(2)
        } else {
            0
        };
        let source = self.probe_source_info(&req.src).await;
        let source_needs_tonemap = source.dv_profile > 0 || source.has_hdr_meta;
        let src_codec_raw = if !source.codec.is_empty() {
            source.codec.clone()
        } else {
            req.src_video_codec.clone().unwrap_or_default()
        };
        let src_codec = src_codec_raw.to_lowercase();
        let src_mapped = map_src_codec(&src_codec);
        let want_codec = match req.codec.as_deref() {
            Some(c) if q.codecs.iter().any(|x| x.key == c) => c.to_string(),
            _ => q.default_codec.clone(),
        };
        let subtitle_on = subtitle_truthy(&req.subtitle);
        let passthrough = req.passthrough == Some(true)
            && preset_row.copy
            && !subtitle_on
            && !src_mapped.is_empty();
        let hdr_to_sdr = !passthrough
            && req.tone_map != Some(false)
            && (req.hdr_to_sdr == Some(true) || source_needs_tonemap);
        if source_needs_tonemap && !passthrough && req.hdr_to_sdr != Some(true) {
            let dv = if source.dv_profile > 0 {
                format!(" P{}", source.dv_profile)
            } else {
                String::new()
            };
            crate::elog!(
                "[media] {tag} 片源是 {}{dv}，库标记缺失，按片源自动启用 HDR→SDR",
                source.hdr_kind
            );
        }
        let copy_video = preset_row.copy
            && !subtitle_on
            && !hdr_to_sdr
            && !src_mapped.is_empty()
            && (passthrough || src_mapped == want_codec);
        let manual_kbps = num_or_opt(req.video_kbps, 0.0);
        let target_kbps = if copy_video {
            0.0
        } else if manual_kbps > 0.0 {
            manual_kbps
        } else {
            let row = preset_row.bitrates.get(&want_codec).copied().unwrap_or(0);
            let v = if row != 0 {
                row
            } else {
                preset_row.video_bitrate_kbps
            };
            if v != 0 { v as f64 } else { 0.0 }
        };
        let scale = if height > 0 {
            format!("scale=-2:{height}")
        } else {
            "scale=iw:-2".to_string()
        };
        let subtitle_filter = if subtitle_on {
            format!(
                "subtitles='{}'",
                escape_filter_path(req.subtitle.as_deref().unwrap_or(""))
            )
        } else {
            String::new()
        };
        let mut tail_parts: Vec<String> = vec![scale.clone()];
        if !subtitle_filter.is_empty() {
            tail_parts.push(subtitle_filter.clone());
        }
        if !copy_video {
            tail_parts.push("format=yuv420p".to_string());
        }
        let timeout_ms = num_or_opt(req.timeout_ms, 0.0).max(30.0 * 60.0 * 1000.0) as u64;
        let prefer = req
            .hwaccel
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "auto".to_string());
        let audio_filter = req
            .audio_filter
            .clone()
            .unwrap_or_default()
            .trim()
            .to_string();
        let audio_index = match req.audio_index {
            Some(an) if an.is_finite() && an.fract() == 0.0 && an >= 0.0 => an as i64,
            _ => 0,
        };
        let src_audio = req
            .src_audio_codec
            .clone()
            .unwrap_or_default()
            .to_lowercase();
        let audio_copy = copy_video
            && audio_filter.is_empty()
            && matches!(
                src_audio.as_str(),
                "aac" | "ac3" | "eac3" | "mp3" | "flac" | "opus" | "alac"
            );
        let hw = self.detect_hw_all().await;
        let output_codec = if copy_video {
            src_mapped.clone()
        } else {
            want_codec.clone()
        };
        let primary_encoder = self
            .video_codec_args(&output_codec, true, &prefer, Some(&hw), 0)
            .1;
        let hwaccels = self.detect_hwaccels().await;
        let filters = self.detect_filters().await;
        let pipeline_ctx = PipelineCtx {
            platform: if cfg!(windows) {
                "win32".to_string()
            } else if cfg!(target_os = "macos") {
                "darwin".to_string()
            } else {
                "linux".to_string()
            },
            hwaccels,
            filters,
            encoder: primary_encoder,
            prefer: prefer.clone(),
            copy_video,
            subtitle_filter: subtitle_filter.clone(),
            hdr_to_sdr,
            height: height.max(0) as u32,
            source: source.clone(),
            tail_parts: tail_parts.clone(),
        };
        let plans = build_plans(&pipeline_ctx);
        Ok(ResolvedPlan {
            preset_row,
            height,
            source,
            source_needs_tonemap,
            hdr_to_sdr,
            src_codec,
            src_mapped,
            want_codec,
            copy_video,
            target_kbps,
            scale,
            subtitle_filter,
            tail_parts,
            pipeline_ctx,
            timeout_ms,
            prefer,
            audio_index,
            audio_filter,
            audio_copy,
            passthrough,
            hw,
            output_codec,
            plans,
        })
    }

    pub async fn hls(&self, params: HlsParams) -> MediaResult<HlsResult> {
        let r = self.hls_inner(params).await;
        if r.is_err() {
            self.bump_fails();
        }
        r
    }

    async fn hls_inner(&self, params: HlsParams) -> MediaResult<HlsResult> {
        if params.src.is_empty() || params.dir.is_empty() {
            return Err(MediaError::param("src/dir required"));
        }
        if !Path::new(&params.src).exists() {
            return Err(MediaError::no_src(&params.src));
        }
        let seek_ms = num_or_opt(params.seek_ms, 0.0).max(0.0);
        let limit_ms = num_or_opt(params.limit_ms, 0.0).max(0.0);
        let mut range_args: Vec<String> = Vec::new();
        if seek_ms > 0.0 {
            range_args.push("-ss".into());
            range_args.push(format!("{:.3}", seek_ms / 1000.0));
        }
        if limit_ms > 0.0 {
            range_args.push("-t".into());
            range_args.push(format!("{:.3}", limit_ms / 1000.0));
        }
        let _ = tokio::fs::create_dir_all(&params.dir).await;
        let canceled = self
            .canceled_hls
            .lock()
            .map(|g| g.contains(&params.dir))
            .unwrap_or(false);
        if canceled {
            return Err(MediaError::new("E_CANCELED", "ffmpeg canceled"));
        }
        let req = EncodePlanRequest::from(&params);
        let resolved = self.resolve_encode_plan(&req, "hls").await?;
        let mut candidates: Vec<(String, bool, DecodePlan)> = Vec::new();
        for plan in &resolved.plans {
            candidates.push((resolved.output_codec.clone(), true, plan.clone()));
        }
        candidates.push((resolved.output_codec.clone(), false, cpu_plan()));
        if resolved.output_codec != "h264" {
            candidates.push(("h264".to_string(), false, cpu_plan()));
        }
        let result = match self
            .run_hls_candidates(
                &params.src,
                &params.dir,
                &range_args,
                &resolved,
                &candidates,
                true,
            )
            .await
        {
            Ok(r) => r,
            Err(err) => {
                if err.code == "E_CANCELED" {
                    return Err(err);
                }
                if resolved.hdr_to_sdr && !resolved.copy_video && !resolved.source_needs_tonemap {
                    crate::elog!(
                        "[media] hls tonemap failed, retry without tonemap: {}",
                        err.message
                    );
                    match self
                        .run_hls_candidates(
                            &params.src,
                            &params.dir,
                            &range_args,
                            &resolved,
                            &candidates,
                            false,
                        )
                        .await
                    {
                        Ok(r) => r,
                        Err(e2) => return Err(e2),
                    }
                } else {
                    return Err(err);
                }
            }
        };
        self.bump(|s| s.transcodes += 1);
        Ok(HlsResult {
            dir: params.dir,
            segments: result.segments,
            duration_ms: result.duration_ms,
            ms: result.ms,
            codec: result.codec,
            container: result.container,
            copy_video: result.copy_video,
            audio_copy: result.audio_copy,
            playlist: result.playlist,
            encoder: result.encoder,
            decoder: result.decoder,
            pipeline: result.pipeline,
            vendor: result.vendor,
            source: result.source,
        })
    }

    async fn run_hls_candidates(
        &self,
        src: &str,
        dir: &str,
        range_args: &[String],
        resolved: &ResolvedPlan,
        candidates: &[(String, bool, DecodePlan)],
        tonemap_on: bool,
    ) -> MediaResult<HlsAttemptOut> {
        let mut last: Option<MediaError> = None;
        for (i, (codec, allow_hw, plan)) in candidates.iter().enumerate() {
            if resolved.copy_video && i > 0 {
                break;
            }
            match self
                .hls_attempt(
                    src, dir, range_args, resolved, codec, *allow_hw, plan, tonemap_on,
                )
                .await
            {
                Ok(out) => return Ok(out),
                Err(err) => {
                    if err.code == "E_CANCELED" {
                        return Err(err);
                    }
                    last = Some(err.clone());
                    if i + 1 < candidates.len() {
                        crate::elog!(
                            "[media] hls {codec}/{}/{} failed, fallback: {}",
                            plan.pipeline,
                            if *allow_hw { "hw" } else { "cpu" },
                            err.message
                        );
                    }
                }
            }
        }
        Err(last.unwrap_or_else(|| MediaError::ffmpeg("hls failed")))
    }

    #[allow(clippy::too_many_arguments)]
    async fn hls_attempt(
        &self,
        src: &str,
        dir: &str,
        range_args: &[String],
        resolved: &ResolvedPlan,
        codec: &str,
        allow_hw: bool,
        plan: &DecodePlan,
        tonemap_on: bool,
    ) -> MediaResult<HlsAttemptOut> {
        let canceled = self
            .canceled_hls
            .lock()
            .map(|g| g.contains(dir))
            .unwrap_or(false);
        if canceled {
            return Err(MediaError::new("E_CANCELED", "ffmpeg canceled"));
        }
        let container = PLAY_QUALITY
            .codecs
            .iter()
            .find(|c| c.key == codec)
            .map(|c| c.container.clone())
            .unwrap_or_else(|| "mpegts".to_string());
        let fmp4 = container == "fmp4";
        let vc = self.video_codec_args(
            codec,
            allow_hw,
            &resolved.prefer,
            Some(&resolved.hw),
            resolved.target_kbps.round() as i64,
        );
        let vf = if plan.gpu {
            gpu_filter(&resolved.pipeline_ctx, tonemap_on)
        } else {
            cpu_filter(&resolved.pipeline_ctx, tonemap_on)
        };
        if let Ok(mut entries) = tokio::fs::read_dir(dir).await {
            while let Ok(Some(e)) = entries.next_entry().await {
                let _ = tokio::fs::remove_file(e.path()).await;
            }
        }
        let mut args: Vec<String> = vec![
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
            "-y".into(),
        ];
        args.extend(range_args.iter().cloned());
        args.extend(plan.input_args.iter().cloned());
        args.extend(
            ["-probesize", "2M", "-analyzeduration", "0", "-i"]
                .iter()
                .map(|s| s.to_string()),
        );
        args.push(src.to_string());
        args.extend([
            "-map".to_string(),
            "0:v:0".to_string(),
            "-map".to_string(),
            format!("0:a:{}?", resolved.audio_index),
            "-sn".to_string(),
            "-dn".to_string(),
        ]);
        if resolved.copy_video {
            args.extend(["-c:v".into(), "copy".into()]);
            if resolved.src_mapped == "h265" {
                args.extend(["-tag:v".into(), "hvc1".into()]);
            }
        } else {
            args.extend(["-vf".into(), vf]);
            args.push("-c:v".into());
            args.extend(vc.0.iter().cloned());
        }
        if !resolved.copy_video {
            args.extend(
                [
                    "-color_primaries",
                    "bt709",
                    "-color_trc",
                    "bt709",
                    "-colorspace",
                    "bt709",
                ]
                .iter()
                .map(|s| s.to_string()),
            );
            if resolved.target_kbps > 0.0 {
                args.extend([
                    "-maxrate".into(),
                    format!("{}k", num_str(resolved.target_kbps)),
                    "-bufsize".into(),
                    format!("{}k", num_str(resolved.target_kbps * 2.0)),
                ]);
            }
        }
        if !resolved.audio_filter.is_empty() {
            args.extend(["-af".into(), resolved.audio_filter.clone()]);
        }
        if !resolved.copy_video {
            args.extend(
                [
                    "-g",
                    "48",
                    "-keyint_min",
                    "48",
                    "-sc_threshold",
                    "0",
                    "-force_key_frames",
                    "expr:gte(t,n_forced*2)",
                ]
                .iter()
                .map(|s| s.to_string()),
            );
        }
        if resolved.audio_copy {
            args.extend(["-c:a".into(), "copy".into()]);
        } else {
            args.extend([
                "-c:a".to_string(),
                "aac".to_string(),
                "-b:a".to_string(),
                format!("{}k", PLAY_QUALITY.audio_bitrate_kbps),
                "-ac".to_string(),
                "2".to_string(),
            ]);
        }
        if !resolved.audio_filter.is_empty() {
            args.extend(["-max_interleave_delta".into(), "0".into()]);
        }
        args.extend(
            [
                "-f",
                "hls",
                "-hls_time",
                "2",
                "-hls_init_time",
                "2",
                "-hls_playlist_type",
                "event",
                "-hls_list_size",
                "0",
                "-hls_flags",
                "temp_file",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        let dir_path = PathBuf::from(dir);
        if fmp4 {
            args.extend([
                "-hls_segment_type".to_string(),
                "fmp4".to_string(),
                "-hls_fmp4_init_filename".to_string(),
                "init.mp4".to_string(),
                "-hls_segment_filename".to_string(),
                dir_path.join("seg%05d.m4s").to_string_lossy().to_string(),
            ]);
        } else {
            args.extend([
                "-hls_segment_filename".to_string(),
                dir_path.join("seg%05d.ts").to_string_lossy().to_string(),
            ]);
        }
        args.push(dir_path.join("index.m3u8").to_string_lossy().to_string());
        let plan_meta = json!({
            "container": if fmp4 { "fmp4" } else { "mpegts" },
            "codec": codec,
            "plan": plan.pipeline,
            "passthrough": resolved.passthrough,
            "copyVideo": resolved.copy_video,
            "audioCopy": resolved.audio_copy,
            "args": args,
        });
        let _ = tokio::fs::write(dir_path.join(".ffmpeg-args.json"), plan_meta.to_string()).await;

        let started = Instant::now();
        let encoder = if resolved.copy_video {
            "copy".to_string()
        } else {
            vc.1.clone()
        };
        let decoder = if resolved.copy_video {
            "copy".to_string()
        } else {
            plan.decoder.clone()
        };
        let pipeline = if resolved.copy_video {
            "copy".to_string()
        } else {
            plan.pipeline.clone()
        };
        let meta = json!({
            "codec": codec,
            "container": if fmp4 { "fmp4" } else { "mpegts" },
            "encoder": encoder,
            "decoder": decoder,
            "pipeline": pipeline,
        });
        let first_ms = num_or(
            std::env::var("COLANAS_HLS_FIRST_SEGMENT_MS")
                .ok()
                .as_deref()
                .map(|s| Value::String(s.to_string()))
                .as_ref(),
            90000.0,
        ) as u64;
        let idle_ms = num_or(
            std::env::var("COLANAS_HLS_STALL_MS")
                .ok()
                .as_deref()
                .map(|s| Value::String(s.to_string()))
                .as_ref(),
            120000.0,
        ) as u64;
        let rails = RunRails {
            timeout_ms: resolved.timeout_ms,
            cwd: Some(dir_path.clone()),
            hls_key: Some(dir.to_string()),
            watch: Some(WatchCfg {
                dir: dir.to_string(),
                first_ms,
                idle_ms,
                meta,
            }),
            progress: None,
            low_priority: false,
        };
        let run_once = async {
            let _permit = self.limit.clone().acquire_owned().await.ok();
            if !resolved.copy_video {
                self.assert_hw_encoder_available(&vc.1)?;
            }
            self.run_ffmpeg(&args, rails.clone()).await
        };
        let res = if plan.gpu {
            let _g = self.gpu_gate.lock().await;
            run_once.await
        } else {
            run_once.await
        };
        if let Err(err) = &res {
            if !resolved.copy_video {
                self.remember_hw_encoder_failure(&vc.1, err);
            }
            return Err(err.clone());
        }
        let playlist_path = dir_path.join("index.m3u8");
        if !playlist_path.exists() {
            return Err(MediaError::ffmpeg("hls output missing"));
        }
        let text = tokio::fs::read_to_string(&playlist_path)
            .await
            .unwrap_or_default();
        if fmp4 && !text.contains("#EXT-X-MAP") {
            return Err(MediaError::ffmpeg("fmp4 playlist missing EXT-X-MAP"));
        }
        let mut segments = 0usize;
        if let Ok(mut rd) = tokio::fs::read_dir(&dir_path).await {
            while let Ok(Some(e)) = rd.next_entry().await {
                let n = e.file_name().to_string_lossy().to_string();
                if n.ends_with(".ts") || n.ends_with(".m4s") {
                    segments += 1;
                }
            }
        }
        let duration_ms = read_playlist_duration_ms(&text);
        Ok(HlsAttemptOut {
            segments,
            duration_ms,
            ms: started.elapsed().as_secs_f64() * 1000.0,
            codec: codec.to_string(),
            container: if fmp4 { "fmp4" } else { "mpegts" }.to_string(),
            copy_video: resolved.copy_video,
            audio_copy: resolved.audio_copy,
            playlist: playlist_path.to_string_lossy().to_string(),
            encoder,
            decoder,
            pipeline,
            vendor: if resolved.copy_video {
                "copy".to_string()
            } else {
                plan.vendor.clone()
            },
            source: HlsSourceSummary {
                codec: resolved.source.codec.clone(),
                pix_fmt: resolved.source.pix_fmt.clone(),
                dv_profile: resolved.source.dv_profile,
                hi10p: resolved.source.hi10p,
                hdr_kind: resolved.source.hdr_kind.clone(),
                has_hdr_meta: resolved.source.has_hdr_meta,
            },
        })
    }

    pub async fn encode(
        &self,
        params: EncodeParams,
        on_progress: Option<ProgressCallback>,
    ) -> MediaResult<EncodeResult> {
        let r = self.encode_inner(params, on_progress).await;
        if r.is_err() {
            self.bump_fails();
        }
        r
    }

    async fn encode_inner(
        &self,
        params: EncodeParams,
        on_progress: Option<ProgressCallback>,
    ) -> MediaResult<EncodeResult> {
        if params.src.is_empty() || params.dir.is_empty() {
            return Err(MediaError::param("src/dir required"));
        }
        if !Path::new(&params.src).exists() {
            return Err(MediaError::no_src(&params.src));
        }
        let _ = tokio::fs::create_dir_all(&params.dir).await;
        if let Ok(mut g) = self.canceled_hls.lock() {
            g.remove(&params.dir);
        }
        let remux = params.preset.as_deref() == Some("original");
        let file = match &params.file {
            Some(f) if !f.is_empty() => f.clone(),
            _ => {
                if remux {
                    "out.mkv".to_string()
                } else {
                    "out.mp4".to_string()
                }
            }
        };
        let dir_path = PathBuf::from(&params.dir);
        let dst_path = dir_path.join(&file);
        let dst = dst_path.to_string_lossy().to_string();
        let part = format!("{dst}.part");
        let _ = tokio::fs::remove_file(&part).await;

        let resolved = if remux {
            None
        } else {
            let req = EncodePlanRequest::from(&params);
            Some(self.resolve_encode_plan(&req, "encode").await?)
        };
        let source = match &resolved {
            Some(r) => r.source.clone(),
            None => self.probe_source_info(&params.src).await,
        };
        let duration_ms = {
            let from_param = num_or_opt(params.duration_ms, 0.0);
            if from_param > 0.0 {
                from_param
            } else if source.duration_ms > 0 {
                source.duration_ms as f64
            } else {
                0.0
            }
        };
        let timeout_ms = {
            let from_param = num_or_opt(params.timeout_ms, 0.0);
            if from_param > 0.0 {
                from_param.round() as u64
            } else {
                (duration_ms * 6.0).max(10.0 * 60.0 * 1000.0).round() as u64
            }
        };
        let started_epoch = now_ms();
        let started = Instant::now();
        let prog_state = Arc::new(Mutex::new((0i64, String::new())));
        let dir_s = params.dir.clone();
        let file_s = file.clone();
        let cb = on_progress.clone();
        let progress: ProgressFn = Arc::new(move |key: &str, value: &str| {
            if key == "speed" {
                if let Ok(mut g) = prog_state.lock() {
                    g.1 = value.to_string();
                }
                return;
            }
            if key != "out_time_us" {
                return;
            }
            let us = match value.trim().parse::<f64>() {
                Ok(n) if n.is_finite() && n > 0.0 => n,
                _ => return,
            };
            let now = now_ms();
            let speed = {
                let Ok(mut g) = prog_state.lock() else { return };
                if now - g.0 < 500 {
                    return;
                }
                g.0 = now;
                g.1.clone()
            };
            let percent = if duration_ms > 0.0 {
                (((us / 1000.0 / duration_ms) * 1000.0).round() / 10.0).min(99.0)
            } else {
                0.0
            };
            let data = EncodeProgressData {
                dir: dir_s.clone(),
                file: file_s.clone(),
                percent,
                out_time_ms: (us / 1000.0).round() as i64,
                total_ms: duration_ms,
                speed,
                elapsed_ms: now - started_epoch,
            };
            if let Some(cb) = &cb {
                cb(data);
            }
        });

        let log_args = |args: &[String], extra: Value| {
            let mut obj = extra.as_object().cloned().unwrap_or_default();
            obj.insert("args".into(), json!(args));
            obj.insert("at".into(), json!(now_ms()));
            let _ = std::fs::write(
                dir_path.join(".encode.json"),
                Value::Object(obj).to_string(),
            );
        };

        if remux {
            let args: Vec<String> = vec![
                "-hide_banner".into(),
                "-loglevel".into(),
                "error".into(),
                "-y".into(),
                "-nostats".into(),
                "-progress".into(),
                "pipe:1".into(),
                "-i".into(),
                params.src.clone(),
                "-map".into(),
                "0:v?".into(),
                "-map".into(),
                "0:a?".into(),
                "-map".into(),
                "0:s?".into(),
                "-map".into(),
                "0:t?".into(),
                "-c".into(),
                "copy".into(),
                "-map_metadata".into(),
                "0".into(),
                "-map_chapters".into(),
                "0".into(),
                "-f".into(),
                "matroska".into(),
                part.clone(),
            ];
            log_args(&args, json!({"mode": "remux"}));
            let rails = RunRails {
                timeout_ms,
                cwd: None,
                hls_key: Some(params.dir.clone()),
                watch: None,
                progress: Some(progress.clone()),
                low_priority: false,
            };
            self.with_limit(&self.encode_limit, || self.run_ffmpeg(&args, rails))
                .await?;
            let ok = tokio::fs::metadata(&part)
                .await
                .map(|m| m.len() > 0)
                .unwrap_or(false);
            if !ok {
                return Err(MediaError::ffmpeg("remux output missing"));
            }
            let _ = tokio::fs::rename(&part, &dst_path).await;
            let bytes = tokio::fs::metadata(&dst_path)
                .await
                .map(|m| m.len())
                .unwrap_or(0);
            self.bump(|s| s.transcodes += 1);
            return Ok(EncodeResult {
                dir: params.dir,
                file,
                dst,
                bytes,
                duration_ms,
                codec: source.codec.clone(),
                container: "mkv".to_string(),
                encoder: "copy".to_string(),
                decoder: "copy".to_string(),
                pipeline: "copy".to_string(),
                degraded_to_cpu: None,
                ms: started.elapsed().as_millis() as i64,
            });
        }

        let resolved = resolved.expect("resolved plan for non-remux");
        let playback_busy = self
            .active_hls
            .lock()
            .map(|m| !m.is_empty())
            .unwrap_or(false);
        let mut candidates: Vec<(String, DecodePlan)> = Vec::new();
        if !playback_busy {
            for plan in &resolved.plans {
                candidates.push((resolved.output_codec.clone(), plan.clone()));
            }
        }
        candidates.push((resolved.output_codec.clone(), cpu_plan()));
        if resolved.output_codec != "h264" {
            candidates.push(("h264".to_string(), cpu_plan()));
        }
        let mut out: Option<EncodeCandidateOut> = None;
        let mut last_err: Option<MediaError> = None;
        for (i, (codec, plan)) in candidates.iter().enumerate() {
            if resolved.copy_video && i > 0 {
                break;
            }
            match self
                .run_encode_candidate(
                    &params,
                    &resolved,
                    codec,
                    plan,
                    timeout_ms,
                    &part,
                    progress.clone(),
                )
                .await
            {
                Ok(o) => {
                    out = Some(o);
                    break;
                }
                Err(err) => {
                    if err.code == "E_CANCELED" {
                        return Err(err);
                    }
                    last_err = Some(err.clone());
                    let _ = tokio::fs::remove_file(&part).await;
                    if i + 1 < candidates.len() {
                        crate::elog!(
                            "[media] encode {codec}/{} failed, fallback: {}",
                            plan.pipeline, err.message
                        );
                    }
                }
            }
        }
        let Some(out) = out else {
            return Err(last_err.unwrap_or_else(|| MediaError::ffmpeg("encode failed")));
        };
        let _ = tokio::fs::rename(&part, &dst_path).await;
        let bytes = tokio::fs::metadata(&dst_path)
            .await
            .map(|m| m.len())
            .unwrap_or(0);
        self.bump(|s| s.transcodes += 1);
        Ok(EncodeResult {
            dir: params.dir,
            file,
            dst,
            bytes,
            duration_ms,
            codec: out.codec,
            container: "mp4".to_string(),
            encoder: out.encoder,
            decoder: out.decoder,
            pipeline: out.pipeline,
            degraded_to_cpu: Some(playback_busy),
            ms: started.elapsed().as_millis() as i64,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_encode_candidate(
        &self,
        params: &EncodeParams,
        resolved: &ResolvedPlan,
        codec: &str,
        plan: &DecodePlan,
        timeout_ms: u64,
        part: &str,
        progress: ProgressFn,
    ) -> MediaResult<EncodeCandidateOut> {
        let vc = self.video_codec_args(
            codec,
            plan.gpu,
            &resolved.prefer,
            Some(&resolved.hw),
            resolved.target_kbps.round() as i64,
        );
        let vf = if plan.gpu {
            gpu_filter(&resolved.pipeline_ctx, true)
        } else {
            cpu_filter(&resolved.pipeline_ctx, true)
        };
        let audio_kbps = num_or_opt(
            params.audio_bitrate_kbps,
            PLAY_QUALITY.audio_bitrate_kbps as f64,
        );
        let embed_subs = params.subtitle_mode.as_deref() == Some("embed");
        let need_hvc1 = codec == "h265" && !vc.0.iter().any(|x| x == "hvc1");
        let mut args: Vec<String> = vec![
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
            "-y".into(),
            "-nostats".into(),
            "-progress".into(),
            "pipe:1".into(),
        ];
        args.extend(plan.input_args.iter().cloned());
        args.extend(
            ["-probesize", "2M", "-analyzeduration", "0", "-i"]
                .iter()
                .map(|s| s.to_string()),
        );
        args.push(params.src.clone());
        args.extend([
            "-map".to_string(),
            "0:v:0".to_string(),
            "-map".to_string(),
            format!("0:a:{}?", resolved.audio_index),
        ]);
        if embed_subs {
            args.extend(["-map".into(), "0:s?".into()]);
        } else {
            args.push("-sn".into());
        }
        args.push("-dn".into());
        if resolved.copy_video {
            args.extend(["-c:v".into(), "copy".into()]);
            if resolved.src_mapped == "h265" {
                args.extend(["-tag:v".into(), "hvc1".into()]);
            }
        } else {
            args.extend(["-vf".into(), vf]);
            args.push("-c:v".into());
            args.extend(vc.0.iter().cloned());
        }
        if !resolved.copy_video {
            args.extend(
                [
                    "-color_primaries",
                    "bt709",
                    "-color_trc",
                    "bt709",
                    "-colorspace",
                    "bt709",
                ]
                .iter()
                .map(|s| s.to_string()),
            );
            if resolved.target_kbps > 0.0 {
                args.extend([
                    "-maxrate".into(),
                    format!("{}k", num_str(resolved.target_kbps)),
                    "-bufsize".into(),
                    format!("{}k", num_str(resolved.target_kbps * 2.0)),
                ]);
            }
        }
        if !resolved.audio_filter.is_empty() {
            args.extend(["-af".into(), resolved.audio_filter.clone()]);
        }
        args.extend([
            "-c:a".to_string(),
            "aac".to_string(),
            "-b:a".to_string(),
            format!("{}k", num_str(audio_kbps)),
            "-ac".to_string(),
            "2".to_string(),
        ]);
        if embed_subs {
            args.extend(["-c:s".into(), "mov_text".into()]);
        }
        if need_hvc1 {
            args.extend(["-tag:v".into(), "hvc1".into()]);
        }
        args.extend([
            "-movflags".to_string(),
            "+faststart".to_string(),
            "-f".to_string(),
            "mp4".to_string(),
            part.to_string(),
        ]);
        let log = json!({
            "mode": "transcode",
            "codec": codec,
            "pipeline": plan.pipeline,
            "targetKbps": resolved.target_kbps,
            "copyVideo": resolved.copy_video,
            "args": args,
            "at": now_ms(),
        });
        let _ = tokio::fs::write(
            PathBuf::from(&params.dir).join(".encode.json"),
            log.to_string(),
        )
        .await;
        let rails = RunRails {
            timeout_ms,
            cwd: None,
            hls_key: Some(params.dir.clone()),
            watch: None,
            progress: Some(progress),
            low_priority: false,
        };
        let run_once = async {
            let _permit = self.encode_limit.clone().acquire_owned().await.ok();
            if !resolved.copy_video {
                self.assert_hw_encoder_available(&vc.1)?;
            }
            self.run_ffmpeg(&args, rails.clone()).await
        };
        let res = if plan.gpu {
            let _g = self.gpu_gate.lock().await;
            run_once.await
        } else {
            run_once.await
        };
        if let Err(err) = &res {
            if !resolved.copy_video {
                self.remember_hw_encoder_failure(&vc.1, err);
            }
            return Err(err.clone());
        }
        let ok = tokio::fs::metadata(part)
            .await
            .map(|m| m.len() > 0)
            .unwrap_or(false);
        if !ok {
            return Err(MediaError::ffmpeg("encode output missing"));
        }
        Ok(EncodeCandidateOut {
            codec: codec.to_string(),
            encoder: if resolved.copy_video {
                "copy".to_string()
            } else {
                vc.1.clone()
            },
            decoder: if resolved.copy_video {
                "copy".to_string()
            } else {
                plan.decoder.clone()
            },
            pipeline: if resolved.copy_video {
                "copy".to_string()
            } else {
                plan.pipeline.clone()
            },
        })
    }
}

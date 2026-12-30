//! `MediaEngine`：ffmpeg 编排核心（thumb / trickplay / transcode / 字幕 / bench / stats / cancel），
//! hls/encode 在 `transcode.rs` 同一 impl 中。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use regex_automata::meta::Regex;
use regex_automata::util::syntax;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{OnceCell, Semaphore, watch};

use crate::process::{
    CaptureResult, apply_no_window, clamp, env_num, executable_exists, find_ffmpeg, js_number,
    js_string, js_truthy, lower_child_priority, make_temp_dir, now_ms, num_or, num_or_opt, num_str,
    run_capture,
};
use crate::source_probe::{SourceInfo, parse_source};
use crate::types::{
    BenchParams, BenchResult, CancelParams, CancelResult, EncodeParams, ExtractSubtitleResult,
    HlsParams, MediaError, MediaResult, Stats, SubtitleTrackInfo, SubtitleTracksParams,
    SubtitleTracksResult, ThumbParams, ThumbResult, TranscodeParams, TranscodeResult,
    TrickplayParams, TrickplayResult,
};

static NEXT_RUN_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[derive(Clone, Debug, Default)]
pub(crate) struct HwEncoders {
    pub h264: Vec<String>,
    pub h265: Vec<String>,
    pub av1: Vec<String>,
}

impl HwEncoders {
    fn kind(&self, kind: &str) -> &Vec<String> {
        match kind {
            "h265" => &self.h265,
            "av1" => &self.av1,
            _ => &self.h264,
        }
    }
    fn kind_mut(&mut self, kind: &str) -> &mut Vec<String> {
        match kind {
            "h265" => &mut self.h265,
            "av1" => &mut self.av1,
            _ => &mut self.h264,
        }
    }
    fn to_value(&self) -> Value {
        json!({"h264": self.h264, "h265": self.h265, "av1": self.av1})
    }
    fn from_value(v: &Value) -> Option<Self> {
        let arr = |key: &str| -> Option<Vec<String>> {
            v.get(key)?
                .as_array()?
                .iter()
                .map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        };
        Some(HwEncoders {
            h264: arr("h264")?,
            h265: arr("h265")?,
            av1: arr("av1")?,
        })
    }
}

#[derive(Clone)]
pub(crate) struct WatchCfg {
    pub dir: String,
    pub first_ms: u64,
    pub idle_ms: u64,
    pub meta: Value,
}

pub(crate) type ProgressFn = Arc<dyn Fn(&str, &str) + Send + Sync>;

#[derive(Clone)]
pub(crate) struct RunRails {
    pub timeout_ms: u64,
    pub cwd: Option<PathBuf>,
    pub hls_key: Option<String>,
    pub watch: Option<WatchCfg>,
    pub progress: Option<ProgressFn>,
    pub low_priority: bool,
}

impl RunRails {
    pub(crate) fn timeout(timeout_ms: u64) -> Self {
        RunRails {
            timeout_ms,
            cwd: None,
            hls_key: None,
            watch: None,
            progress: None,
            low_priority: false,
        }
    }
}

pub(crate) type TranscodeWait = watch::Receiver<Option<Result<TranscodeResult, MediaError>>>;

pub struct MediaEngine {
    pub(crate) ffmpeg: String,
    pub(crate) concurrency: usize,
    pub(crate) stats: Mutex<Stats>,
    pub(crate) limit: Arc<Semaphore>,
    pub(crate) trick_limit: Arc<Semaphore>,
    pub(crate) encode_limit: Arc<Semaphore>,
    pub(crate) gpu_gate: tokio::sync::Mutex<()>,
    pub(crate) inflight: Mutex<HashMap<String, TranscodeWait>>,
    pub(crate) active_hls: Mutex<HashMap<String, (u64, watch::Sender<bool>)>>,
    pub(crate) canceled_hls: Mutex<HashSet<String>>,
    pub(crate) failed_hw_encoders: Mutex<HashSet<String>>,
    pub(crate) video_dim_cache: Mutex<HashMap<String, (u32, u32)>>,
    pub(crate) sprite_dim_cache: Mutex<HashMap<String, (u32, u32)>>,
    pub(crate) trickplay_webp: tokio::sync::Mutex<Option<bool>>,
    pub(crate) hw_all_cache: OnceCell<HwEncoders>,
    pub(crate) hwaccels_cache: Mutex<Option<String>>,
    pub(crate) filters_cache: Mutex<Option<String>>,
    pub(crate) hw_picked: Mutex<Option<Option<String>>>,
    pub(crate) source_cache: Mutex<HashMap<String, (String, SourceInfo)>>,
}

impl Default for MediaEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl MediaEngine {
    pub fn new() -> Self {
        Self::with_ffmpeg(find_ffmpeg())
    }

    pub fn with_ffmpeg(ffmpeg: impl Into<String>) -> Self {
        let c = env_num("COLANAS_MEDIA_CONCURRENCY", 4.0);
        // JS createLimiter(4.2) 在 active=4 时仍允许进位到 5，等价于 ceil；报告值维持整数
        let concurrency = clamp(c, 1.0, 16.0).ceil() as usize;
        let concurrency = concurrency.clamp(1, 16);
        MediaEngine {
            ffmpeg: ffmpeg.into(),
            concurrency,
            stats: Mutex::new(Stats::default()),
            limit: Arc::new(Semaphore::new(concurrency)),
            trick_limit: Arc::new(Semaphore::new(1)),
            encode_limit: Arc::new(Semaphore::new(1)),
            gpu_gate: tokio::sync::Mutex::new(()),
            inflight: Mutex::new(HashMap::new()),
            active_hls: Mutex::new(HashMap::new()),
            canceled_hls: Mutex::new(HashSet::new()),
            failed_hw_encoders: Mutex::new(HashSet::new()),
            video_dim_cache: Mutex::new(HashMap::new()),
            sprite_dim_cache: Mutex::new(HashMap::new()),
            trickplay_webp: tokio::sync::Mutex::new(None),
            hw_all_cache: OnceCell::new(),
            hwaccels_cache: Mutex::new(None),
            filters_cache: Mutex::new(None),
            hw_picked: Mutex::new(None),
            source_cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn ffmpeg_path(&self) -> &str {
        &self.ffmpeg
    }

    pub fn concurrency(&self) -> usize {
        self.concurrency
    }

    /// 依赖是否具备（对齐 `MediaBridge.available()` 的语义：禁用开关 / ffmpeg 存在）。
    pub fn available(&self) -> bool {
        if std::env::var("COLANAS_MEDIA_SIDECAR_DISABLED")
            .ok()
            .as_deref()
            == Some("1")
        {
            return false;
        }
        executable_exists(&self.ffmpeg)
    }

    pub(crate) fn bump(&self, f: impl FnOnce(&mut Stats)) {
        if let Ok(mut s) = self.stats.lock() {
            f(&mut s);
        }
    }

    pub(crate) fn bump_fails(&self) {
        self.bump(|s| s.fails += 1);
    }

    pub(crate) async fn with_limit<T, F, Fut>(&self, limiter: &Arc<Semaphore>, f: F) -> T
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = T>,
    {
        let _permit = limiter.clone().acquire_owned().await.ok();
        f().await
    }

    pub(crate) async fn run_ffmpeg(&self, args: &[String], opts: RunRails) -> MediaResult<()> {
        let mut cmd = Command::new(&self.ffmpeg);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(if opts.progress.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(cwd) = &opts.cwd {
            cmd.current_dir(cwd);
        }
        apply_no_window(&mut cmd);
        let mut child = cmd
            .spawn()
            .map_err(|e| MediaError::new("E_NO_FFMPEG", format!("ffmpeg spawn failed: {e}")))?;
        if opts.low_priority {
            lower_child_priority(child.id());
        }
        let run_id = NEXT_RUN_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        if let Some(key) = &opts.hls_key {
            if let Ok(mut m) = self.active_hls.lock() {
                m.insert(key.clone(), (run_id, cancel_tx.clone()));
            }
            let already = self
                .canceled_hls
                .lock()
                .map(|g| g.contains(key))
                .unwrap_or(false);
            if already {
                let _ = child.start_kill();
            }
        }
        let mut stderr_pipe = child.stderr.take();
        let err_task = tokio::spawn(async move {
            let mut buf: Vec<u8> = Vec::new();
            let mut tmp = [0u8; 4096];
            if let Some(p) = &mut stderr_pipe {
                loop {
                    match p.read(&mut tmp).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            buf.extend_from_slice(&tmp[..n]);
                            if buf.len() > 8192 {
                                let cut = buf.len() - 4096;
                                buf.drain(0..cut);
                            }
                        }
                    }
                }
            }
            String::from_utf8_lossy(&buf).to_string()
        });
        let progress_task = if let Some(cb) = opts.progress.clone() {
            let mut stdout_pipe = child.stdout.take();
            Some(tokio::spawn(async move {
                let mut pbuf = String::new();
                let mut tmp = [0u8; 4096];
                if let Some(p) = &mut stdout_pipe {
                    loop {
                        match p.read(&mut tmp).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                pbuf.push_str(&String::from_utf8_lossy(&tmp[..n]));
                                while let Some(idx) = pbuf.find('\n') {
                                    let line = pbuf[..idx].trim().to_string();
                                    pbuf.drain(0..=idx);
                                    if let Some(eq) = line.find('=')
                                        && eq > 0
                                    {
                                        cb(&line[..eq], &line[eq + 1..]);
                                    }
                                }
                                if pbuf.len() > 8192 {
                                    pbuf.clear();
                                }
                            }
                        }
                    }
                }
            }))
        } else {
            None
        };

        enum Ev {
            Exit(std::io::Result<std::process::ExitStatus>),
            Timeout,
            Cancel,
            Tick,
        }
        let deadline = tokio::time::Instant::now() + Duration::from_millis(opts.timeout_ms);
        let started = Instant::now();
        let mut last_count: usize = 0;
        let mut last_at = started;
        let mut ticker = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(2),
            Duration::from_secs(2),
        );
        let mut timed_out = false;
        let mut stall_msg: Option<&'static str> = None;
        let mut exit_status: Option<std::io::Result<std::process::ExitStatus>> = None;
        loop {
            let ev = tokio::select! {
                res = child.wait() => Ev::Exit(res),
                _ = tokio::time::sleep_until(deadline) => Ev::Timeout,
                _ = wait_cancel(&mut cancel_rx), if opts.hls_key.is_some() => Ev::Cancel,
                _ = ticker.tick(), if opts.watch.is_some() => Ev::Tick,
            };
            match ev {
                Ev::Exit(r) => {
                    exit_status = Some(r);
                    break;
                }
                Ev::Timeout => {
                    timed_out = true;
                    let _ = child.start_kill();
                    let _ = child.wait().await;
                    break;
                }
                Ev::Cancel => {
                    let _ = child.start_kill();
                    let _ = child.wait().await;
                    break;
                }
                Ev::Tick => {
                    let Some(watch) = &opts.watch else { continue };
                    let Some(count) = count_segments_dir(&watch.dir) else {
                        continue;
                    };
                    if count > last_count {
                        let first = last_count == 0;
                        last_count = count;
                        last_at = Instant::now();
                        if first {
                            write_session_meta(watch);
                        }
                        continue;
                    }
                    let now = Instant::now();
                    let stuck = if last_count == 0 {
                        now.duration_since(started).as_millis() as u64 >= watch.first_ms
                    } else {
                        now.duration_since(last_at).as_millis() as u64 >= watch.idle_ms
                    };
                    if stuck {
                        stall_msg = Some(if last_count == 0 {
                            "ffmpeg 首片超时"
                        } else {
                            "ffmpeg 转码停滞"
                        });
                        let _ = child.start_kill();
                        let _ = child.wait().await;
                        break;
                    }
                }
            }
        }
        let err_text = err_task.await.unwrap_or_default();
        if let Some(t) = progress_task {
            let _ = t.await;
        }
        let mut canceled_key = false;
        if let Some(key) = &opts.hls_key {
            if let Ok(mut m) = self.active_hls.lock()
                && m.get(key).map(|v| v.0 == run_id).unwrap_or(false)
            {
                m.remove(key);
            }
            canceled_key = self
                .canceled_hls
                .lock()
                .map(|mut g| g.remove(key))
                .unwrap_or(false);
        }
        if let Some(msg) = stall_msg {
            return Err(MediaError::new("E_STALL", msg));
        }
        if timed_out {
            return Err(MediaError::new("E_TIMEOUT", "ffmpeg timeout"));
        }
        if canceled_key {
            return Err(MediaError::new("E_CANCELED", "ffmpeg canceled"));
        }
        match exit_status {
            Some(Ok(status)) if status.success() => {
                if let Some(watch) = &opts.watch {
                    write_session_meta(watch);
                }
                Ok(())
            }
            Some(Ok(status)) => {
                let code = status
                    .code()
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "null".to_string());
                Err(MediaError::new(
                    "E_FFMPEG",
                    format!("ffmpeg exited {code}: {}", tail_chars(&err_text, 400)),
                ))
            }
            Some(Err(e)) => Err(MediaError::new(
                "E_FFMPEG",
                format!("ffmpeg wait failed: {e}"),
            )),
            None => Err(MediaError::new("E_FFMPEG", "ffmpeg exited null")),
        }
    }

    pub(crate) async fn capture(&self, args: &[String], timeout_ms: u64) -> CaptureResult {
        run_capture(&self.ffmpeg, args, timeout_ms).await
    }

    pub(crate) async fn detect_hwaccels(&self) -> String {
        if let Ok(g) = self.hwaccels_cache.lock()
            && let Some(v) = g.clone()
        {
            return v;
        }
        let r = self
            .capture(&["-hide_banner".into(), "-hwaccels".into()], 10_000)
            .await;
        let v = r.stdout.to_lowercase();
        if let Ok(mut g) = self.hwaccels_cache.lock() {
            *g = Some(v.clone());
        }
        v
    }

    pub(crate) async fn detect_filters(&self) -> String {
        if let Ok(g) = self.filters_cache.lock()
            && let Some(v) = g.clone()
        {
            return v;
        }
        let r = self
            .capture(&["-hide_banner".into(), "-filters".into()], 15_000)
            .await;
        let v = r.stdout.to_lowercase();
        if let Ok(mut g) = self.filters_cache.lock() {
            *g = Some(v.clone());
        }
        v
    }

    pub(crate) async fn encoder_listing(&self) -> String {
        let r = self
            .capture(&["-hide_banner".into(), "-encoders".into()], 15_000)
            .await;
        r.stdout
    }

    pub(crate) async fn probe_encoder(&self, name: &str) -> bool {
        self.run_ffmpeg(
            &[
                "-hide_banner".into(),
                "-loglevel".into(),
                "error".into(),
                "-y".into(),
                "-f".into(),
                "lavfi".into(),
                "-i".into(),
                "testsrc=size=320x240:rate=1".into(),
                "-frames:v".into(),
                "1".into(),
                "-c:v".into(),
                name.into(),
                "-f".into(),
                "null".into(),
                "-".into(),
            ],
            RunRails::timeout(15_000),
        )
        .await
        .is_ok()
    }

    pub(crate) async fn hw_accel_args(&self) -> Vec<String> {
        if let Ok(g) = self.hw_picked.lock()
            && let Some(p) = g.clone()
        {
            return match p {
                Some(x) => vec!["-hwaccel".into(), x],
                None => Vec::new(),
            };
        }
        let accels = self.detect_hwaccels().await;
        let picked = ["d3d11va", "cuda", "qsv", "d3d12va"]
            .iter()
            .find(|x| accels.contains(**x))
            .map(|s| s.to_string());
        if let Ok(mut g) = self.hw_picked.lock() {
            *g = Some(picked.clone());
        }
        match picked {
            Some(x) => vec!["-hwaccel".into(), x],
            None => Vec::new(),
        }
    }

    pub(crate) async fn trickplay_can_webp(&self) -> bool {
        {
            let g = self.trickplay_webp.lock().await;
            if let Some(v) = *g {
                return v;
            }
        }
        let listing = self.encoder_listing().await;
        let ok = regex_is_match(&listing, r"\blibwebp\b", false);
        *self.trickplay_webp.lock().await = Some(ok);
        ok
    }

    pub(crate) async fn probe_image_size(&self, file: &str) -> (u32, u32) {
        let r = self
            .capture(
                &["-hide_banner".into(), "-i".into(), file.to_string()],
                10_000,
            )
            .await;
        regex_dims(&r.stderr, 3, 5)
    }

    pub(crate) async fn probe_video_dim(&self, src: &str) -> (u32, u32) {
        if let Ok(g) = self.video_dim_cache.lock()
            && let Some(d) = g.get(src)
        {
            return *d;
        }
        let r = self
            .capture(
                &["-hide_banner".into(), "-i".into(), src.to_string()],
                15_000,
            )
            .await;
        let d = regex_dims(&r.stderr, 2, 5);
        if d.0 > 0
            && let Ok(mut g) = self.video_dim_cache.lock()
        {
            g.insert(src.to_string(), d);
        }
        d
    }

    pub(crate) async fn probe_source_info(&self, src: &str) -> SourceInfo {
        let meta = match tokio::fs::metadata(src).await {
            Ok(m) => m,
            Err(_) => return SourceInfo::empty(),
        };
        let mtime_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis().to_string())
            .unwrap_or_else(|| "0".to_string());
        let key = format!("{mtime_ms}|{}", meta.len());
        if let Ok(g) = self.source_cache.lock()
            && let Some((k, info)) = g.get(src)
            && k == &key
        {
            return info.clone();
        }
        let r = self
            .capture(
                &[
                    "-hide_banner".into(),
                    "-loglevel".into(),
                    "info".into(),
                    "-i".into(),
                    src.to_string(),
                ],
                20_000,
            )
            .await;
        let info = parse_source(&r.stderr);
        if let Ok(mut g) = self.source_cache.lock() {
            g.insert(src.to_string(), (key, info.clone()));
            if g.len() > 256
                && let Some(first) = g.keys().next().cloned()
            {
                g.remove(&first);
            }
        }
        info
    }

    // -----------------------------------------------------------------------
    // 硬件编码器探测与缓存
    // -----------------------------------------------------------------------

    fn hw_cache_path() -> PathBuf {
        std::env::temp_dir().join("colanas-media-hwenc.json")
    }

    pub(crate) fn hw_cache_key(&self) -> String {
        let Ok(m) = std::fs::metadata(&self.ffmpeg) else {
            return String::new();
        };
        let mtime_ms = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as f64)
            .unwrap_or(0.0);
        format!("{}|{}|{}", self.ffmpeg, m.len(), mtime_ms.round() as i64)
    }

    pub(crate) fn read_hw_cache(&self, key: &str) -> Option<HwEncoders> {
        if key.is_empty() {
            return None;
        }
        let raw = std::fs::read_to_string(Self::hw_cache_path()).ok()?;
        let v: Value = serde_json::from_str(&raw).ok()?;
        if v.get("key").and_then(|k| k.as_str()) != Some(key) {
            return None;
        }
        let at = v.get("at").and_then(|a| a.as_i64())?;
        if now_ms() - at > 7 * 86_400_000 {
            return None;
        }
        let enc = v.get("encoders")?;
        HwEncoders::from_value(enc)
    }

    pub(crate) fn write_hw_cache(&self, key: &str, encoders: &HwEncoders) {
        if key.is_empty() {
            return;
        }
        let body = json!({"key": key, "at": now_ms(), "encoders": encoders.to_value()});
        let _ = std::fs::write(Self::hw_cache_path(), body.to_string());
    }

    pub(crate) async fn detect_hw_all(&self) -> HwEncoders {
        self.hw_all_cache
            .get_or_init(|| async { self.detect_hw_all_uncached().await })
            .await
            .clone()
    }

    async fn detect_hw_all_uncached(&self) -> HwEncoders {
        let cache_key = self.hw_cache_key();
        if let Some(cached) = self.read_hw_cache(&cache_key) {
            return cached;
        }
        let mut out = HwEncoders::default();
        let listing = self.encoder_listing().await;
        let map = [("h264", "h264_"), ("h265", "hevc_"), ("av1", "av1_")];
        let mut candidates: Vec<(&str, String)> = Vec::new();
        for (kind, prefix) in map {
            for vendor in ["nvenc", "qsv", "amf"] {
                let name = format!("{prefix}{vendor}");
                if listing.contains(&name) {
                    candidates.push((kind, name));
                }
            }
        }
        for (kind, name) in candidates {
            if self.probe_encoder(&name).await {
                out.kind_mut(kind).push(name);
            }
        }
        self.write_hw_cache(&cache_key, &out);
        out
    }

    pub(crate) fn remember_hw_encoder_failure(&self, encoder: &str, err: &MediaError) {
        if encoder.is_empty()
            || crate::gpu_pipeline::vendor_of(encoder) == "cpu"
            || !crate::gpu_pipeline::is_hardware_encoder_initialization_failure(&err.message)
        {
            return;
        }
        let inserted = self
            .failed_hw_encoders
            .lock()
            .map(|mut g| g.insert(encoder.to_string()))
            .unwrap_or(false);
        if inserted {
            crate::elog!("[media] disabling {encoder} after encoder initialization failure");
        }
    }

    pub(crate) fn assert_hw_encoder_available(&self, encoder: &str) -> MediaResult<()> {
        let failed = self
            .failed_hw_encoders
            .lock()
            .map(|g| g.contains(encoder))
            .unwrap_or(false);
        if failed {
            return Err(MediaError::new(
                "E_HW_ENCODER_DISABLED",
                format!("hardware encoder {encoder} disabled after initialization failure"),
            ));
        }
        Ok(())
    }

    /// 按 codec 给出编码器参数（不含 `-c:v`），返回 `(args, encoder)`。
    pub(crate) fn video_codec_args(
        &self,
        codec: &str,
        allow_hw: bool,
        prefer: &str,
        hw: Option<&HwEncoders>,
        target_kbps: i64,
    ) -> (Vec<String>, String) {
        let kind = if codec == "h265" {
            "h265"
        } else if codec == "av1" {
            "av1"
        } else {
            "h264"
        };
        let kbps = if target_kbps > 0 { target_kbps } else { 0 };
        let mut enc: Option<String> = None;
        if allow_hw {
            let default = HwEncoders::default();
            let list: Vec<String> = hw
                .unwrap_or(&default)
                .kind(kind)
                .iter()
                .filter(|name| {
                    !self
                        .failed_hw_encoders
                        .lock()
                        .map(|g| g.contains(*name))
                        .unwrap_or(false)
                })
                .cloned()
                .collect();
            if prefer == "cpu" {
                enc = None;
            } else if prefer == "auto" || prefer.is_empty() {
                enc = list.first().cloned();
            } else {
                let suffix = format!("_{prefer}");
                enc = list.into_iter().find(|n| n.ends_with(&suffix));
            }
        }
        if let Some(enc) = enc {
            let mut args: Vec<String> = vec![enc.clone()];
            if kbps > 0 {
                if enc.ends_with("_nvenc") {
                    args.extend(
                        [
                            "-preset", "p4", "-tune", "ll", "-bf", "0", "-rc", "vbr", "-b:v",
                        ]
                        .iter()
                        .map(|s| s.to_string()),
                    );
                    args.push(format!("{kbps}k"));
                    return (args, enc);
                }
                if enc.ends_with("_qsv") {
                    args.extend(
                        [
                            "-preset",
                            "veryfast",
                            "-look_ahead",
                            "0",
                            "-async_depth",
                            "1",
                            "-bf",
                            "0",
                            "-b:v",
                        ]
                        .iter()
                        .map(|s| s.to_string()),
                    );
                    args.push(format!("{kbps}k"));
                    return (args, enc);
                }
                args.extend(
                    [
                        "-usage",
                        "lowlatency",
                        "-quality",
                        "speed",
                        "-rc",
                        "vbr_peak",
                        "-b:v",
                    ]
                    .iter()
                    .map(|s| s.to_string()),
                );
                args.push(format!("{kbps}k"));
                args.push("-maxrate".into());
                args.push(format!("{}k", (kbps as f64 * 1.5).round() as i64));
                args.push("-bufsize".into());
                args.push(format!("{}k", kbps * 2));
                return (args, enc);
            }
            let q = if kind == "h264" { "23" } else { "28" };
            if enc.ends_with("_nvenc") {
                args.extend(["-preset", "p4", "-cq", q].iter().map(|s| s.to_string()));
                return (args, enc);
            }
            if enc.ends_with("_qsv") {
                args.extend(
                    ["-preset", "veryfast", "-global_quality", q]
                        .iter()
                        .map(|s| s.to_string()),
                );
                return (args, enc);
            }
            args.extend(
                ["-quality", "speed", "-qp_i", q]
                    .iter()
                    .map(|s| s.to_string()),
            );
            return (args, enc);
        }
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        if kind == "h265" {
            return (
                s(&[
                    "libx265",
                    "-preset",
                    "ultrafast",
                    "-tune",
                    "zerolatency",
                    "-x265-params",
                    "rc-lookahead=0:bframes=0:scenecut=0",
                    "-crf",
                    "28",
                    "-tag:v",
                    "hvc1",
                ]),
                "libx265".to_string(),
            );
        }
        if kind == "av1" {
            return (
                s(&["libsvtav1", "-preset", "12", "-crf", "32"]),
                "libsvtav1".to_string(),
            );
        }
        (
            s(&[
                "libx264",
                "-preset",
                "veryfast",
                "-tune",
                "zerolatency",
                "-x264-params",
                "rc-lookahead=0:sync-lookahead=0:bframes=0:scenecut=0",
                "-crf",
                "23",
            ]),
            "libx264".to_string(),
        )
    }

    // -----------------------------------------------------------------------
    // thumb
    // -----------------------------------------------------------------------

    pub async fn thumb(&self, params: ThumbParams) -> MediaResult<ThumbResult> {
        let r = self.thumb_inner(params).await;
        if r.is_err() {
            self.bump_fails();
        }
        r
    }

    async fn thumb_inner(&self, params: ThumbParams) -> MediaResult<ThumbResult> {
        if params.src.is_empty() || params.dst.is_empty() {
            return Err(MediaError::param("src/dst required"));
        }
        let size = clamp(num_or_opt(params.size, 256.0), 16.0, 4096.0);
        let quality = clamp(num_or_opt(params.quality, 4.0), 1.0, 31.0);
        let at = params.at.unwrap_or(0.0);
        let at = if at.is_finite() { at } else { 0.0 };
        let attempts = [(at, false, false), (0.0, false, false), (0.0, true, true)];
        let started = Instant::now();
        let mut first_err: Option<MediaError> = None;
        for (i, (a_at, tolerant, tolerant_extra)) in attempts.iter().enumerate() {
            let _ = tokio::fs::remove_file(&params.dst).await;
            let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-y"]
                .iter()
                .map(|s| s.to_string())
                .collect();
            if *tolerant && *tolerant_extra {
                args.extend(["-err_detect".into(), "ignore_err".into()]);
            }
            if *a_at > 0.0 {
                args.extend(["-ss".into(), num_str(*a_at)]);
            }
            args.extend([
                "-i".into(),
                params.src.clone(),
                "-vf".into(),
                format!("scale={}:-2:flags=lanczos,format=yuvj420p", num_str(size)),
                "-frames:v".into(),
                "1".into(),
                "-update".into(),
                "1".into(),
                "-q:v".into(),
                num_str(quality),
                params.dst.clone(),
            ]);
            let res = self
                .with_limit(&self.limit, || {
                    self.run_ffmpeg(&args, RunRails::timeout(120_000))
                })
                .await;
            let ok = res.is_ok()
                && tokio::fs::metadata(&params.dst)
                    .await
                    .map(|m| m.len() > 0)
                    .unwrap_or(false);
            if ok {
                self.bump(|s| s.thumbs += 1);
                return Ok(ThumbResult {
                    dst: params.dst,
                    ms: started.elapsed().as_secs_f64() * 1000.0,
                    attempt: i,
                });
            }
            let err = match res {
                Err(e) => e,
                Ok(()) => MediaError::ffmpeg("thumb output missing or empty"),
            };
            if first_err.is_none() {
                first_err = Some(err);
            }
        }
        Err(MediaError::ffmpeg(format!(
            "thumb failed after 3 attempts: {}",
            first_err.map(|e| e.message).unwrap_or_default()
        )))
    }

    // -----------------------------------------------------------------------
    // trickplay
    // -----------------------------------------------------------------------

    pub async fn trickplay(&self, params: TrickplayParams) -> MediaResult<TrickplayResult> {
        let r = self.trickplay_inner(params).await;
        if r.is_err() {
            self.bump_fails();
        }
        r
    }

    async fn trickplay_inner(&self, params: TrickplayParams) -> MediaResult<TrickplayResult> {
        if params.src.is_empty() || params.dst.is_empty() {
            return Err(MediaError::param("src/dst required"));
        }
        let start_sec = num_or_opt(params.start_sec, 0.0).max(0.0);
        let span_sec = clamp(num_or_opt(params.span_sec, 1000.0), 1.0, 3600.0);
        let step_sec = clamp(num_or_opt(params.step_sec, 10.0).round(), 1.0, 120.0);
        let thumb_w = clamp(num_or_opt(params.thumb_w, 160.0).round(), 64.0, 480.0);
        let cols = clamp(num_or_opt(params.cols, 10.0).round(), 1.0, 16.0) as usize;
        let rows = clamp(num_or_opt(params.rows, 10.0).round(), 1.0, 16.0) as usize;
        let quality = clamp(num_or_opt(params.quality, 75.0).round(), 40.0, 95.0);
        let tp_threads = clamp(env_num("COLANAS_TRICKPLAY_THREADS", 1.0).round(), 1.0, 8.0) as i64;
        let tp_workers =
            clamp(env_num("COLANAS_TRICKPLAY_WORKERS", 3.0).round(), 1.0, 8.0) as usize;
        let forced = std::env::var("COLANAS_TRICKPLAY_FORMAT")
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        let ext = if forced == "jpg" || forced == "jpeg" {
            "jpg".to_string()
        } else if forced == "webp" || self.trickplay_can_webp().await {
            "webp".to_string()
        } else {
            "jpg".to_string()
        };
        let out = format!("{}.{}", params.dst, ext);
        let common = vec![
            "-hide_banner".to_string(),
            "-loglevel".into(),
            "error".into(),
            "-nostdin".into(),
            "-y".into(),
            "-ss".into(),
            num_str(start_sec),
            "-t".into(),
            num_str(span_sec),
            "-i".into(),
            params.src.clone(),
            "-vf".into(),
            format!(
                "fps=1/{},scale={}:-2:flags=bilinear,tile={}x{}:padding=0:margin=0",
                num_str(step_sec),
                num_str(thumb_w),
                cols,
                rows
            ),
            "-frames:v".into(),
            "1".into(),
            "-an".into(),
            "-sn".into(),
            "-dn".into(),
            "-threads".into(),
            tp_threads.to_string(),
            "-pix_fmt".into(),
            "yuv420p".into(),
        ];
        let encoder_args: Vec<String> = if ext == "webp" {
            vec![
                "-c:v".into(),
                "libwebp".into(),
                "-quality".into(),
                num_str(quality),
                "-compression_level".into(),
                "4".into(),
            ]
        } else {
            vec!["-c:v".into(), "mjpeg".into(), "-q:v".into(), "5".into()]
        };
        let env_pref = std::env::var("COLANAS_TRICKPLAY_HWACCEL")
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        let want_hw = if !env_pref.is_empty() {
            !matches!(env_pref.as_str(), "0" | "off" | "none" | "cpu" | "false")
        } else if params.hwaccel == Some(true) {
            true
        } else if params.hwaccel == Some(false) {
            false
        } else {
            let dim = self.probe_video_dim(&params.src).await;
            dim.0 >= 2560 || dim.1 >= 1440
        };
        let hw_first = want_hw;
        let hw_args = if want_hw {
            self.hw_accel_args().await
        } else {
            Vec::new()
        };
        let hw_disabled = if !env_pref.is_empty() {
            !want_hw
        } else {
            params.hwaccel == Some(false)
        };
        let seek_hw_args = if hw_disabled {
            Vec::new()
        } else {
            self.hw_accel_args().await
        };
        let started = Instant::now();
        let frames = {
            let f = num_or_opt(params.frames, 0.0).round();
            clamp(f.max(0.0), 0.0, (cols * rows) as f64) as usize
        };
        let dim_key = format!("{}|{}", params.src, num_str(thumb_w));
        if frames > 1 {
            self.wait_hls_idle(300_000).await;
            let seek_res = {
                let _permit = self.trick_limit.clone().acquire_owned().await.ok();
                self.seek_sample_sprite(
                    &params.src,
                    &out,
                    start_sec,
                    step_sec,
                    frames,
                    cols,
                    rows,
                    thumb_w,
                    &encoder_args,
                    tp_threads,
                    tp_workers,
                    &seek_hw_args,
                )
                .await
            };
            match seek_res {
                Ok(()) => {
                    if tokio::fs::metadata(&out)
                        .await
                        .map(|m| m.len() > 0)
                        .unwrap_or(false)
                    {
                        let (w, h) = self.sprite_dims(&dim_key, &out, cols, rows, thumb_w).await;
                        return Ok(TrickplayResult {
                            dst: out,
                            ext,
                            ms: started.elapsed().as_secs_f64() * 1000.0,
                            cell_w: w,
                            cell_h: h,
                        });
                    }
                }
                Err(e) => {
                    crate::elog!("[trickplay] seek sampling failed: {}", e.message);
                }
            }
        }
        let mut variants: Vec<Vec<String>> = Vec::new();
        let mut add_variant = |args: Vec<String>| {
            let key = args.join(" ");
            if !variants.iter().any(|v| v.join(" ") == key) {
                variants.push(args);
            }
        };
        let mut hw_key: Vec<String> = hw_args.clone();
        if !hw_args.is_empty() {
            hw_key.extend(["-skip_frame".into(), "nokey".into()]);
        }
        if !hw_args.is_empty() && hw_first {
            add_variant(hw_key);
            add_variant(vec!["-skip_frame".into(), "nokey".into()]);
            add_variant(hw_args.clone());
            add_variant(Vec::new());
        } else {
            add_variant(vec!["-skip_frame".into(), "nokey".into()]);
            if !hw_args.is_empty() {
                add_variant(hw_key);
            }
            add_variant(Vec::new());
            if !hw_args.is_empty() {
                add_variant(hw_args.clone());
            }
        }
        self.wait_hls_idle(300_000).await;
        {
            let _permit = self.trick_limit.clone().acquire_owned().await.ok();
            if let Some(parent) = Path::new(&out).parent() {
                let _ = tokio::fs::create_dir_all(parent).await;
            }
            let mut last_err: Option<MediaError> = None;
            for extra in &variants {
                let mut args: Vec<String> = extra.clone();
                args.extend(common.iter().cloned());
                args.extend(encoder_args.iter().cloned());
                args.push(out.clone());
                let r = self
                    .run_ffmpeg(
                        &args,
                        RunRails {
                            timeout_ms: 5 * 60_000,
                            cwd: None,
                            hls_key: None,
                            watch: None,
                            progress: None,
                            low_priority: true,
                        },
                    )
                    .await;
                match r {
                    Ok(()) => {
                        if tokio::fs::metadata(&out)
                            .await
                            .map(|m| m.len() > 0)
                            .unwrap_or(false)
                        {
                            last_err = None;
                            break;
                        }
                        last_err = Some(MediaError::new("E_MEDIA", "empty sprite"));
                    }
                    Err(e) => last_err = Some(e),
                }
            }
            if let Some(e) = last_err {
                return Err(e);
            }
        }
        let (cell_w, cell_h) = self.sprite_dims(&dim_key, &out, cols, rows, thumb_w).await;
        Ok(TrickplayResult {
            dst: out,
            ext,
            ms: started.elapsed().as_secs_f64() * 1000.0,
            cell_w,
            cell_h,
        })
    }

    async fn sprite_dims(
        &self,
        dim_key: &str,
        out: &str,
        cols: usize,
        rows: usize,
        thumb_w: f64,
    ) -> (u32, u32) {
        let cached = self
            .sprite_dim_cache
            .lock()
            .ok()
            .and_then(|g| g.get(dim_key).copied());
        let dim = match cached {
            Some(d) => d,
            None => {
                let d = self.probe_image_size(out).await;
                if d.0 > 0
                    && let Ok(mut g) = self.sprite_dim_cache.lock()
                {
                    g.insert(dim_key.to_string(), d);
                }
                d
            }
        };
        let cell_w = if dim.0 > 0 {
            ((dim.0 as f64) / (cols as f64)).round() as u32
        } else {
            thumb_w.round() as u32
        };
        let cell_h = if dim.0 > 0 {
            ((dim.1 as f64) / (rows as f64)).round() as u32
        } else {
            ((thumb_w * 9.0) / 16.0).round() as u32
        };
        (cell_w, cell_h)
    }

    #[allow(clippy::too_many_arguments)]
    async fn seek_sample_sprite(
        &self,
        src: &str,
        out: &str,
        start_sec: f64,
        step_sec: f64,
        frames: usize,
        cols: usize,
        rows: usize,
        thumb_w: f64,
        encoder_args: &[String],
        threads: i64,
        workers: usize,
        hw_args: &[String],
    ) -> MediaResult<()> {
        let dir = make_temp_dir("colanas-tp-");
        let result = self
            .seek_sample_inner(
                &dir,
                src,
                out,
                start_sec,
                step_sec,
                frames,
                cols,
                rows,
                thumb_w,
                encoder_args,
                threads,
                workers,
                hw_args,
            )
            .await;
        let _ = tokio::fs::remove_dir_all(&dir).await;
        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn seek_sample_inner(
        &self,
        dir: &Path,
        src: &str,
        out: &str,
        start_sec: f64,
        step_sec: f64,
        frames: usize,
        cols: usize,
        rows: usize,
        thumb_w: f64,
        encoder_args: &[String],
        threads: i64,
        workers: usize,
        hw_args: &[String],
    ) -> MediaResult<()> {
        use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
        let next = AtomicUsize::new(0);
        let last_ok = AtomicI64::new(-1);
        let hw_broken = AtomicBool::new(hw_args.is_empty());
        let worker_count = workers.max(1).min(frames.max(1));
        let frame_path = |i: usize| dir.join(format!("f{i:04}.png"));
        let frame_args = |use_hw: bool, t: f64, file: &Path| -> Vec<String> {
            let mut a: Vec<String> = vec![
                "-hide_banner".into(),
                "-loglevel".into(),
                "error".into(),
                "-nostdin".into(),
                "-y".into(),
                "-threads".into(),
                threads.to_string(),
            ];
            if use_hw {
                a.extend(hw_args.iter().cloned());
            }
            a.extend([
                "-skip_frame".into(),
                "nokey".into(),
                "-ss".into(),
                num_str(t.max(0.0)),
                "-i".into(),
                src.to_string(),
                "-frames:v".into(),
                "1".into(),
                "-vf".into(),
                format!("scale={}:-2:flags=bilinear", num_str(thumb_w)),
                "-an".into(),
                "-sn".into(),
                "-dn".into(),
                file.to_string_lossy().to_string(),
            ]);
            a
        };
        let grab = |t: f64, file: PathBuf, use_hw: bool| {
            let args = frame_args(use_hw, t, &file);
            async move {
                let r = self
                    .run_ffmpeg(
                        &args,
                        RunRails {
                            timeout_ms: 60_000,
                            cwd: None,
                            hls_key: None,
                            watch: None,
                            progress: None,
                            low_priority: true,
                        },
                    )
                    .await;
                if r.is_err() {
                    return false;
                }
                tokio::fs::metadata(&file)
                    .await
                    .map(|m| m.len() > 0)
                    .unwrap_or(false)
            }
        };
        let mut futs = Vec::new();
        for _ in 0..worker_count {
            futs.push(async {
                loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    if i >= frames {
                        break;
                    }
                    let t = start_sec + i as f64 * step_sec;
                    let file = frame_path(i);
                    let broken = hw_broken.load(Ordering::SeqCst);
                    let mut ok = grab(t, file.clone(), !broken).await;
                    if !ok && !hw_broken.load(Ordering::SeqCst) {
                        ok = grab(t, file.clone(), true).await;
                    }
                    if !ok && !hw_broken.load(Ordering::SeqCst) {
                        hw_broken.store(true, Ordering::SeqCst);
                        ok = grab(t, file.clone(), false).await;
                    }
                    if ok {
                        last_ok.fetch_max(i as i64, Ordering::SeqCst);
                    }
                }
            });
        }
        join_all(futs).await;
        let last = last_ok.load(Ordering::SeqCst);
        if last < 0 {
            return Err(MediaError::new("E_MEDIA", "no frames sampled"));
        }
        let mut filler = frame_path(last as usize);
        for i in 0..cols * rows {
            let f = frame_path(i);
            if !f.exists() {
                let _ = tokio::fs::copy(&filler, &f).await;
            } else {
                filler = f;
            }
        }
        let mut args: Vec<String> = vec![
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
            "-nostdin".into(),
            "-y".into(),
            "-i".into(),
            dir.join("f%04d.png").to_string_lossy().to_string(),
            "-vf".into(),
            format!("tile={cols}x{rows}:padding=0:margin=0"),
            "-frames:v".into(),
            "1".into(),
            "-pix_fmt".into(),
            "yuv420p".into(),
        ];
        args.extend(encoder_args.iter().cloned());
        args.push(out.to_string());
        self.run_ffmpeg(
            &args,
            RunRails {
                timeout_ms: 120_000,
                cwd: None,
                hls_key: None,
                watch: None,
                progress: None,
                low_priority: true,
            },
        )
        .await
    }

    pub(crate) async fn wait_hls_idle(&self, max_ms: u64) {
        let started = Instant::now();
        loop {
            let active = self
                .active_hls
                .lock()
                .map(|m| !m.is_empty())
                .unwrap_or(false);
            if !active || started.elapsed().as_millis() as u64 >= max_ms {
                return;
            }
            tokio::time::sleep(Duration::from_millis(15_000)).await;
        }
    }

    // -----------------------------------------------------------------------
    // transcode
    // -----------------------------------------------------------------------

    pub async fn transcode(&self, params: TranscodeParams) -> MediaResult<TranscodeResult> {
        let r = self.transcode_inner(params).await;
        if r.is_err() {
            self.bump_fails();
        }
        r
    }

    async fn transcode_inner(&self, params: TranscodeParams) -> MediaResult<TranscodeResult> {
        if params.src.is_empty() || params.dst.is_empty() {
            return Err(MediaError::param("src/dst required"));
        }
        if !Path::new(&params.src).exists() {
            return Err(MediaError::no_src(&params.src));
        }
        let preset_key = match &params.preset {
            Some(p) if !p.is_empty() => p.clone(),
            _ => "default".to_string(),
        };
        let opts = params.options.filter(|v| !v.is_null());
        let opts_json = opts
            .as_ref()
            .map(|v| serde_json::to_string(v).unwrap_or_else(|_| "null".into()))
            .unwrap_or_else(|| "null".to_string());
        let key = format!("{}|{}|{}|{}", params.src, params.dst, preset_key, opts_json);
        {
            let existing = self.inflight.lock().ok().and_then(|g| g.get(&key).cloned());
            if let Some(mut rx) = existing {
                self.bump(|s| s.reused += 1);
                let waited = rx
                    .wait_for(|v| v.is_some())
                    .await
                    .ok()
                    .and_then(|v| v.clone());
                return match waited {
                    Some(Ok(mut r)) => {
                        r.reused = true;
                        Ok(r)
                    }
                    Some(Err(e)) => Err(e),
                    None => Err(MediaError::new("E_MEDIA", "transcode inflight ended")),
                };
            }
        }
        let (tx, rx) = watch::channel(None);
        if let Ok(mut g) = self.inflight.lock() {
            g.insert(key.clone(), rx);
        }
        let args = transcode_args(
            &params.src,
            &params.dst,
            params.preset.as_deref(),
            opts.as_ref(),
        );
        let started = Instant::now();
        let res = self
            .with_limit(&self.limit, || {
                self.run_ffmpeg(&args, RunRails::timeout(120_000))
            })
            .await;
        let out = match res {
            Ok(()) => {
                self.bump(|s| s.transcodes += 1);
                Ok(TranscodeResult {
                    dst: params.dst,
                    ms: started.elapsed().as_secs_f64() * 1000.0,
                    reused: false,
                })
            }
            Err(e) => Err(e),
        };
        if let Ok(mut g) = self.inflight.lock() {
            g.remove(&key);
        }
        let _ = tx.send(Some(out.clone()));
        out
    }

    // -----------------------------------------------------------------------
    // subtitleTracks / extractSubtitle
    // -----------------------------------------------------------------------

    pub async fn subtitle_tracks(
        &self,
        params: SubtitleTracksParams,
    ) -> MediaResult<SubtitleTracksResult> {
        let r = self.subtitle_tracks_inner(params).await;
        if r.is_err() {
            self.bump_fails();
        }
        r
    }

    async fn subtitle_tracks_inner(
        &self,
        params: SubtitleTracksParams,
    ) -> MediaResult<SubtitleTracksResult> {
        if params.src.is_empty() {
            return Err(MediaError::param("src required"));
        }
        if !Path::new(&params.src).exists() {
            return Err(MediaError::no_src(&params.src));
        }
        let r = self
            .capture(
                &[
                    "-hide_banner".into(),
                    "-loglevel".into(),
                    "info".into(),
                    "-i".into(),
                    params.src.clone(),
                ],
                60_000,
            )
            .await;
        let mut tracks: Vec<SubtitleTrackInfo> = Vec::new();
        for raw_line in r.stderr.split('\n') {
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            if let Some((lang, codec)) = parse_subtitle_line(line) {
                let text = TEXT_SUBTITLE_CODECS.contains(&codec.as_str());
                tracks.push(SubtitleTrackInfo {
                    index: tracks.len(),
                    lang,
                    codec,
                    text,
                });
            }
        }
        Ok(SubtitleTracksResult { tracks })
    }

    pub async fn extract_subtitle(
        &self,
        src: &str,
        index: i64,
        dst: &str,
        format: &str,
    ) -> MediaResult<ExtractSubtitleResult> {
        let r = self
            .extract_subtitle_inner(Some(src), Some(index), Some(dst), Some(format))
            .await;
        if r.is_err() {
            self.bump_fails();
        }
        r
    }

    pub(crate) async fn extract_subtitle_inner(
        &self,
        src: Option<&str>,
        index: Option<i64>,
        dst: Option<&str>,
        format: Option<&str>,
    ) -> MediaResult<ExtractSubtitleResult> {
        let src = src.unwrap_or("");
        let dst = dst.unwrap_or("");
        let index = index.unwrap_or(-1);
        if src.is_empty() || dst.is_empty() || index < 0 {
            return Err(MediaError::param("src/dst/index required"));
        }
        if !Path::new(src).exists() {
            return Err(MediaError::no_src(src));
        }
        let fmt = if format.unwrap_or("srt").to_lowercase() == "webvtt" {
            "webvtt"
        } else {
            "srt"
        };
        if let Some(parent) = Path::new(dst).parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = tokio::fs::create_dir_all(parent).await;
        }
        let args = vec![
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
            "-y".into(),
            "-i".into(),
            src.to_string(),
            "-map".into(),
            format!("0:s:{index}"),
            "-c:s".into(),
            fmt.to_string(),
            dst.to_string(),
        ];
        self.with_limit(&self.limit, || {
            self.run_ffmpeg(&args, RunRails::timeout(300_000))
        })
        .await?;
        if !Path::new(dst).exists() {
            return Err(MediaError::ffmpeg("subtitle output missing"));
        }
        Ok(ExtractSubtitleResult {
            dst: dst.to_string(),
            ms: 0,
        })
    }

    // -----------------------------------------------------------------------
    // cancel / bench / stats
    // -----------------------------------------------------------------------

    pub async fn cancel(&self, params: CancelParams) -> MediaResult<CancelResult> {
        let r = self.cancel_inner(params).await;
        if r.is_err() {
            self.bump_fails();
        }
        r
    }

    async fn cancel_inner(&self, params: CancelParams) -> MediaResult<CancelResult> {
        if params.dir.is_empty() {
            return Err(MediaError::param("dir required"));
        }
        if let Ok(mut g) = self.canceled_hls.lock() {
            g.insert(params.dir.clone());
        }
        let sender = self
            .active_hls
            .lock()
            .ok()
            .and_then(|g| g.get(&params.dir).map(|v| v.1.clone()));
        if let Some(tx) = sender {
            let _ = tx.send(true);
        }
        Ok(CancelResult { canceled: true })
    }

    pub async fn bench(&self, params: BenchParams) -> MediaResult<BenchResult> {
        let r = self.bench_inner(params).await;
        if r.is_err() {
            self.bump_fails();
        }
        r
    }

    async fn bench_inner(&self, params: BenchParams) -> MediaResult<BenchResult> {
        if params.src.is_empty() || params.dir.is_empty() {
            return Err(MediaError::param("src/dir required"));
        }
        let count = clamp(num_or_opt(params.count, 500.0), 1.0, 5000.0) as usize;
        let size = clamp(num_or_opt(params.size, 256.0), 16.0, 4096.0);
        let _ = tokio::fs::create_dir_all(&params.dir).await;
        let started = Instant::now();
        let src = params.src.clone();
        let dir = PathBuf::from(&params.dir);
        let futs = (0..count).map(|i| {
            let dst = dir.join(format!("t{i:04}.jpg"));
            let src = src.clone();
            async move {
                // 直接走 thumb_inner：内部失败不计 stats.fails，整个 bench 失败才由 bench 外层计一次
                self.thumb_inner(ThumbParams {
                    src,
                    dst: dst.to_string_lossy().to_string(),
                    size: Some(size),
                    quality: None,
                    at: None,
                })
                .await
            }
        });
        let results = join_all(futs).await;
        for r in results {
            r?;
        }
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        let throughput = if ms > 0.0 {
            (count as f64 / ms) * 1000.0
        } else {
            0.0
        };
        Ok(BenchResult {
            count,
            ms,
            throughput,
            concurrency: self.concurrency,
        })
    }

    pub async fn stats(&self) -> Value {
        let s = self.stats.lock().map(|g| g.clone()).unwrap_or_default();
        let accels = self.detect_hwaccels().await;
        let filters = self.detect_filters().await;
        let source_cache = self.source_cache.lock().map(|g| g.len()).unwrap_or(0);
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        json!({
            "thumbs": s.thumbs,
            "transcodes": s.transcodes,
            "reused": s.reused,
            "fails": s.fails,
            "ffmpeg": self.ffmpeg,
            "concurrency": self.concurrency,
            "cpus": cpus,
            "gpuDecode": {
                "platform": if cfg!(windows) { "win32" } else { std::env::consts::OS },
                "d3d11va": accels.contains("d3d11va"),
                "cuda": accels.contains("cuda"),
                "qsv": accels.contains("qsv"),
                "filters": {
                    "scale_d3d11": filters.contains("scale_d3d11"),
                    "tonemap_d3d11": filters.contains("tonemap_d3d11"),
                    "scale_cuda": filters.contains("scale_cuda"),
                    "tonemap_cuda": filters.contains("tonemap_cuda"),
                    "scale_qsv": filters.contains("scale_qsv"),
                    "vpp_qsv": filters.contains("vpp_qsv"),
                    "libplacebo": filters.contains("libplacebo"),
                },
                "sourceCache": source_cache,
            }
        })
    }

    // -----------------------------------------------------------------------
    // invoke（按 sidecar handlers 键分发，保留兼容入口）
    // -----------------------------------------------------------------------

    pub async fn invoke(&self, method: &str, params: Value) -> MediaResult<Value> {
        let to_val = |r: MediaResult<Value>| r;
        match method {
            "ping" => Ok(Value::String("pong".into())),
            "thumb" => match serde_json::from_value::<ThumbParams>(params) {
                Ok(p) => to_val(
                    self.thumb(p)
                        .await
                        .map(|v| serde_json::to_value(v).unwrap_or(Value::Null)),
                ),
                Err(e) => {
                    self.bump_fails();
                    Err(MediaError::param(e.to_string()))
                }
            },
            "trickplay" => match serde_json::from_value::<TrickplayParams>(params) {
                Ok(p) => to_val(
                    self.trickplay(p)
                        .await
                        .map(|v| serde_json::to_value(v).unwrap_or(Value::Null)),
                ),
                Err(e) => {
                    self.bump_fails();
                    Err(MediaError::param(e.to_string()))
                }
            },
            "transcode" => match serde_json::from_value::<TranscodeParams>(params) {
                Ok(p) => to_val(
                    self.transcode(p)
                        .await
                        .map(|v| serde_json::to_value(v).unwrap_or(Value::Null)),
                ),
                Err(e) => {
                    self.bump_fails();
                    Err(MediaError::param(e.to_string()))
                }
            },
            "hls" => match serde_json::from_value::<HlsParams>(params) {
                Ok(p) => to_val(
                    self.hls(p)
                        .await
                        .map(|v| serde_json::to_value(v).unwrap_or(Value::Null)),
                ),
                Err(e) => {
                    self.bump_fails();
                    Err(MediaError::param(e.to_string()))
                }
            },
            "encode" => match serde_json::from_value::<EncodeParams>(params) {
                Ok(p) => to_val(
                    self.encode(p, None)
                        .await
                        .map(|v| serde_json::to_value(v).unwrap_or(Value::Null)),
                ),
                Err(e) => {
                    self.bump_fails();
                    Err(MediaError::param(e.to_string()))
                }
            },
            "cancel" => match serde_json::from_value::<CancelParams>(params) {
                Ok(p) => to_val(
                    self.cancel(p)
                        .await
                        .map(|v| serde_json::to_value(v).unwrap_or(Value::Null)),
                ),
                Err(e) => {
                    self.bump_fails();
                    Err(MediaError::param(e.to_string()))
                }
            },
            "subtitleTracks" => match serde_json::from_value::<SubtitleTracksParams>(params) {
                Ok(p) => to_val(
                    self.subtitle_tracks(p)
                        .await
                        .map(|v| serde_json::to_value(v).unwrap_or(Value::Null)),
                ),
                Err(e) => {
                    self.bump_fails();
                    Err(MediaError::param(e.to_string()))
                }
            },
            "extractSubtitle" => {
                let src = params.get("src").and_then(|x| x.as_str());
                let dst = params.get("dst").and_then(|x| x.as_str());
                let fmt = params
                    .get("format")
                    .and_then(|x| x.as_str())
                    .map(|s| s.to_string());
                let idx = params.get("index").map(|x| {
                    let n = js_number(Some(x));
                    if n.is_finite() && n.fract() == 0.0 {
                        n as i64
                    } else {
                        -1
                    }
                });
                let r = self
                    .extract_subtitle_inner(src, idx, dst, fmt.as_deref())
                    .await;
                match r {
                    Ok(v) => Ok(serde_json::to_value(v).unwrap_or(Value::Null)),
                    Err(e) => {
                        self.bump_fails();
                        Err(e)
                    }
                }
            }
            "bench" => match serde_json::from_value::<BenchParams>(params) {
                Ok(p) => to_val(
                    self.bench(p)
                        .await
                        .map(|v| serde_json::to_value(v).unwrap_or(Value::Null)),
                ),
                Err(e) => {
                    self.bump_fails();
                    Err(MediaError::param(e.to_string()))
                }
            },
            "stats" => Ok(self.stats().await),
            _ => Err(MediaError::new(
                "E_METHOD",
                format!("unknown method: {method}"),
            )),
        }
    }
}
async fn wait_cancel(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow() {
            return;
        }
        if rx.changed().await.is_err() {
            return;
        }
    }
}

fn write_session_meta(watch: &WatchCfg) {
    let mut obj = match &watch.meta {
        Value::Object(m) => m.clone(),
        _ => serde_json::Map::new(),
    };
    obj.insert("at".into(), json!(now_ms()));
    let p = Path::new(&watch.dir).join(".session.json");
    let _ = std::fs::write(p, Value::Object(obj).to_string());
}

fn count_segments_dir(dir: &str) -> Option<usize> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut count = 0usize;
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.ends_with(".ts") || name.ends_with(".m4s") {
            count += 1;
        }
    }
    Some(count)
}

fn tail_chars(s: &str, n: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= n {
        s.to_string()
    } else {
        chars[chars.len() - n..].iter().collect()
    }
}

fn regex_is_match(text: &str, pattern: &str, case_insensitive: bool) -> bool {
    let cfg = syntax::Config::new().case_insensitive(case_insensitive);
    let Ok(re) = Regex::builder().syntax(cfg).build(pattern) else {
        return false;
    };
    let mut caps = re.create_captures();
    re.captures(text, &mut caps);
    caps.is_match()
}

fn regex_dims(text: &str, min_w: usize, max_w: usize) -> (u32, u32) {
    let pattern = format!(r"(\d{{{min_w},{max_w}}})x(\d{{{min_w},{max_w}}})");
    let Ok(re) = Regex::builder()
        .syntax(syntax::Config::new())
        .build(&pattern)
    else {
        return (0, 0);
    };
    let mut caps = re.create_captures();
    re.captures(text, &mut caps);
    let Some(w) = caps.get_group(1) else {
        return (0, 0);
    };
    let Some(h) = caps.get_group(2) else {
        return (0, 0);
    };
    (
        text[w.start..w.end].parse::<u32>().unwrap_or(0),
        text[h.start..h.end].parse::<u32>().unwrap_or(0),
    )
}

fn parse_subtitle_line(line: &str) -> Option<(Option<String>, String)> {
    let re = Regex::builder()
        .syntax(syntax::Config::new())
        .build(r"Stream #\d+:(\d+)(?:\[[^\]]*\])?(?:\(([^)]+)\))?: Subtitle: ([^\s(]+)")
        .ok()?;
    let mut caps = re.create_captures();
    re.captures(line, &mut caps);
    caps.get_group(3)?;
    let lang = caps
        .get_group(2)
        .map(|sp| line[sp.start..sp.end].to_string())
        .filter(|s| !s.is_empty());
    let codec = caps
        .get_group(3)
        .map(|sp| line[sp.start..sp.end].to_lowercase())
        .unwrap_or_default();
    Some((lang, codec))
}

const TEXT_SUBTITLE_CODECS: &[&str] = &[
    "subrip",
    "srt",
    "ass",
    "ssa",
    "mov_text",
    "webvtt",
    "text",
    "microdvd",
    "subviewer",
    "subviewer1",
    "sami",
    "realtext",
    "jacosub",
    "vplayer",
];

/// `transcodeArgs(params)`（旧 preset 与参数化 options 两套）
pub(crate) fn transcode_args(
    src: &str,
    dst: &str,
    preset: Option<&str>,
    options: Option<&Value>,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-y".into(),
        "-i".into(),
        src.to_string(),
    ];
    let Some(o) = options else {
        if preset == Some("web720") {
            args.extend(
                [
                    "-vf",
                    "scale=-2:720",
                    "-c:v",
                    "libx264",
                    "-preset",
                    "veryfast",
                    "-crf",
                    "23",
                ]
                .iter()
                .map(|s| s.to_string()),
            );
        } else if preset == Some("audio") {
            args.extend(
                ["-vn", "-c:a", "aac", "-b:a", "192k"]
                    .iter()
                    .map(|s| s.to_string()),
            );
        } else {
            args.extend(["-c", "copy"].iter().map(|s| s.to_string()));
        }
        args.push(dst.to_string());
        return args;
    };
    let mode_raw = js_string(o.get("mode"));
    let mode = if mode_raw == "audio" {
        "audio"
    } else if mode_raw == "image" {
        "image"
    } else {
        "video"
    };
    if mode == "image" {
        let size = num_or(o.get("size"), 0.0);
        if size > 0.0 {
            args.extend([
                "-vf".into(),
                format!("scale='min({},iw)':-2:flags=lanczos", num_str(size)),
            ]);
        }
        let quality = clamp(num_or(o.get("quality"), 80.0), 1.0, 100.0);
        let q = clamp((31.0 - (quality / 100.0) * 29.0).round(), 2.0, 31.0);
        args.extend(
            [
                "-frames:v",
                "1",
                "-q:v",
                &num_str(q),
                "-map_metadata",
                "0",
                "-an",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        args.push(dst.to_string());
        return args;
    }
    if mode == "audio" {
        let fmt = js_string(o.get("format")).to_lowercase();
        let codec = match fmt.as_str() {
            "mp3" => "libmp3lame",
            "m4a" | "aac" => "aac",
            "flac" => "flac",
            "ogg" => "libvorbis",
            "wav" => "pcm_s16le",
            "opus" => "libopus",
            "wma" => "wmav2",
            _ => "aac",
        };
        args.extend(["-vn".into(), "-c:a".into(), codec.into()]);
        let sample_rate = num_or(o.get("sampleRate"), 0.0);
        if sample_rate > 0.0 {
            args.extend(["-ar".into(), num_str(sample_rate)]);
        }
        match o.get("channels").and_then(|v| v.as_str()).unwrap_or("") {
            "mono" => args.extend(["-ac".into(), "1".into()]),
            "stereo" => args.extend(["-ac".into(), "2".into()]),
            _ => {}
        }
        let bitrate = num_or(o.get("bitrateKbps"), 0.0);
        if bitrate > 0.0 {
            args.extend(["-b:a".into(), format!("{}k", num_str(bitrate))]);
        }
        let threads = num_or(o.get("threads"), 0.0);
        if threads > 0.0 {
            args.extend(["-threads".into(), num_str(threads)]);
        }
        args.push(dst.to_string());
        return args;
    }
    let vcodec_raw = if js_truthy(o.get("vcodec")) {
        js_string(o.get("vcodec"))
    } else {
        "h264".to_string()
    };
    let vcodec = if vcodec_raw == "copy" {
        "copy"
    } else if vcodec_raw == "h265" {
        "libx265"
    } else {
        "libx264"
    };
    let acodec_raw = if js_truthy(o.get("acodec")) {
        js_string(o.get("acodec"))
    } else {
        "aac".to_string()
    };
    let acodec = if acodec_raw == "copy" {
        "copy"
    } else if acodec_raw == "mp3" {
        "libmp3lame"
    } else {
        "aac"
    };
    let resolution = if js_truthy(o.get("resolution")) {
        js_string(o.get("resolution"))
    } else {
        "source".to_string()
    };
    if resolution != "source" && vcodec != "copy" {
        if resolution == "8k" {
            args.extend(["-vf".into(), "scale=7680:-2".into()]);
        } else if resolution == "4k" {
            args.extend(["-vf".into(), "scale=3840:-2".into()]);
        } else {
            let height = match resolution.as_str() {
                "1080p" => Some(1080),
                "720p" => Some(720),
                "480p" => Some(480),
                "320p" => Some(320),
                "240p" => Some(240),
                _ => None,
            };
            if let Some(h) = height {
                args.extend(["-vf".into(), format!("scale=-2:{h}")]);
            }
        }
    }
    if vcodec != "copy" {
        args.extend(["-c:v".into(), vcodec.into()]);
        let vbitrate = num_or(o.get("vbitrateKbps"), 0.0);
        if vbitrate > 0.0 {
            args.extend(["-b:v".into(), format!("{}k", num_str(vbitrate))]);
        }
    } else {
        args.extend(["-c:v".into(), "copy".into()]);
    }
    if acodec != "copy" {
        args.extend(["-c:a".into(), acodec.into()]);
        let abrate = num_or(o.get("abrateKbps"), 0.0);
        if abrate > 0.0 {
            args.extend(["-b:a".into(), format!("{}k", num_str(abrate))]);
        }
    } else {
        args.extend(["-c:a".into(), "copy".into()]);
    }
    let fps = num_or(o.get("fps"), 0.0);
    if fps > 0.0 {
        args.extend(["-r".into(), num_str(fps)]);
    }
    let threads = num_or(o.get("threads"), 0.0);
    if threads > 0.0 {
        args.extend(["-threads".into(), num_str(threads)]);
    }
    let format = js_string(o.get("format")).to_lowercase();
    if format == "gif" {
        args.extend(["-loop".into(), "0".into(), "-an".into()]);
    }
    if format == "webp" {
        args.push("-an".into());
    }
    args.push(dst.to_string());
    args
}

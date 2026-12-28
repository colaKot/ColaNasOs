//! Qwen3-TTS 本地合成引擎（对齐 `kernel/tts/engine.ts`）。

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::process::Command;
use tokio::sync::Notify;

use crate::paths::resolve_tts_paths;

pub type LogFn = Arc<dyn Fn(&str, &str) + Send + Sync>;
pub type ProgressFn = Arc<dyn Fn(usize, usize) + Send + Sync>;

#[derive(Clone)]
pub struct TtsEngineOptions {
    pub bin_path: String,
    pub model_path: String,
    pub mmproj_path: String,
    pub ffmpeg: String,
    pub work_dir: String,
    pub cache_dir: String,
    pub ngl: Option<i32>,
    pub threads: Option<u32>,
    pub chunk_chars: Option<usize>,
    pub lang: Option<String>,
    pub log: Option<LogFn>,
}

pub struct SynthParams {
    pub text: String,
    pub voice_path: String,
    pub speed: f64,
    pub wav: String,
    pub mp3: Option<String>,
    pub mp3_bitrate: Option<String>,
    pub on_progress: Option<ProgressFn>,
}

#[derive(Debug, Clone)]
pub struct SynthResult {
    pub duration_sec: f64,
    pub sample_rate: i64,
    pub parts: usize,
    pub han: usize,
    pub wav: String,
    pub wav_bytes: u64,
    pub mp3: Option<String>,
    pub mp3_bytes: u64,
}

const SAMPLE_RATE: i64 = 24000;
const BYTES_PER_SEC: f64 = (SAMPLE_RATE * 2) as f64;
const FRAME_RATE: f64 = 12.0;
const GAP_SEC: f64 = 0.18;
const PARA_GAP_SEC: f64 = 0.45;
const CHUNK_TIMEOUT_MS: u64 = 10 * 60 * 1000;
const MP3_LOUDNESS_FILTER: &str = "volume=2.0,alimiter=limit=0.79:level=false";
const FRAMES_PER_CHAR: f64 = 3.6;
const MAX_PREDICT: f64 = 8192.0;
const TEMPO_CALIBRATION: f64 = 0.8;

pub fn effective_tempo(speed: f64) -> f64 {
    let raw = if speed.is_finite() {
        speed.clamp(0.5, 2.0)
    } else {
        1.0
    };
    (raw * TEMPO_CALIBRATION).clamp(0.5, 2.0)
}

pub fn han_count(s: &str) -> usize {
    s.chars()
        .filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c))
        .count()
}

pub fn predict_frames(text: &str) -> i64 {
    let chars = text.chars().count() as f64;
    let n = (chars * FRAMES_PER_CHAR).ceil();
    n.clamp(96.0, MAX_PREDICT) as i64
}

pub fn halve_for_retry(text: &str) -> Option<(String, String)> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return None;
    }
    let mid = chars.len() / 2;
    let marks = [
        '。', '！', '？', '；', '!', '?', ';', '\n', '，', '、', ',', ' ',
    ];
    for m in marks {
        let mut best: Option<usize> = None;
        let lo = mid.saturating_sub(80);
        let hi = (chars.len() - 1).min(mid + 80);
        for (i, &ch) in chars.iter().enumerate().take(hi + 1).skip(lo) {
            if ch == m {
                let better = match best {
                    None => true,
                    Some(b) => (i as i64 - mid as i64).abs() < (b as i64 - mid as i64).abs(),
                };
                if better {
                    best = Some(i);
                }
            }
        }
        if let Some(b) = best
            && b >= 8
            && b <= chars.len().saturating_sub(9)
        {
            let left: String = chars[..=b].iter().collect();
            let right: String = chars[b + 1..].iter().collect();
            return Some((left.trim().to_string(), right.trim().to_string()));
        }
    }
    if chars.len() < 40 {
        return None;
    }
    let left: String = chars[..mid].iter().collect();
    let right: String = chars[mid..].iter().collect();
    Some((left.trim().to_string(), right.trim().to_string()))
}

pub fn split_for_failure_retry(text: &str) -> Option<Vec<String>> {
    let clean = text.trim();
    if clean.is_empty() {
        return None;
    }
    let mut sentences: Vec<String> = Vec::new();
    let mut buf = String::new();
    for ch in clean.chars() {
        buf.push(ch);
        if matches!(ch, '。' | '！' | '？' | '!' | '?' | '；' | ';' | '\n') {
            let t = buf.trim().to_string();
            if t.chars().count() >= 2 {
                sentences.push(t);
            }
            buf.clear();
        }
    }
    if !buf.trim().is_empty() {
        let t = buf.trim().to_string();
        if t.chars().count() >= 2 {
            sentences.push(t);
        }
    }
    if sentences.len() >= 2 {
        return Some(sentences);
    }
    if clean
        .chars()
        .any(|c| matches!(c, '，' | ',' | '、' | '：' | ':'))
    {
        let mut parts: Vec<String> = Vec::new();
        let mut cur = String::new();
        for ch in clean.chars() {
            cur.push(ch);
            if matches!(ch, '，' | ',' | '、' | '：' | ':') {
                let t = cur.trim().to_string();
                if t.chars().count() >= 2 {
                    parts.push(t);
                }
                cur.clear();
            }
        }
        if !cur.trim().is_empty() {
            let t = cur.trim().to_string();
            if t.chars().count() >= 2 {
                parts.push(t);
            }
        }
        if parts.len() >= 2 {
            return Some(parts);
        }
    }
    let chars: Vec<char> = clean.chars().collect();
    if chars.len() < 10 {
        return None;
    }
    let mid = chars.len() / 2;
    let left: String = chars[..mid].iter().collect();
    let right: String = chars[mid..].iter().collect();
    let left = left.trim().to_string();
    let right = right.trim().to_string();
    if left.chars().count() < 5 || right.chars().count() < 5 {
        return None;
    }
    Some(vec![left, right])
}

pub fn split_text(text: &str, limit: usize) -> Vec<String> {
    let collapsed = text
        .replace(['\r', '\t', '\u{000b}', '\u{000c}'], " ")
        .lines()
        .map(|l| l.trim().to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let clean = collapsed.trim().to_string();
    if clean.is_empty() {
        return Vec::new();
    }
    let mut sentences: Vec<String> = Vec::new();
    let mut buf = String::new();
    for ch in clean.chars() {
        buf.push(ch);
        if "。！？!?；;\n".contains(ch) {
            sentences.push(std::mem::take(&mut buf));
        }
    }
    if !buf.trim().is_empty() {
        sentences.push(buf);
    }
    let mut pieces: Vec<String> = Vec::new();
    for raw in sentences {
        let mut s = raw.trim().to_string();
        while s.chars().count() > limit {
            let chars: Vec<char> = s.chars().collect();
            let mut cut: i64 = -1;
            let scan = limit.min(chars.len());
            for (i, c) in chars.iter().take(scan).enumerate() {
                if "，,、：: ".contains(*c) {
                    cut = i as i64;
                }
            }
            let cut_idx = if cut > (limit as f64 * 0.5) as i64 {
                (cut + 1) as usize
            } else {
                limit
            };
            let cut_idx = cut_idx.min(chars.len());
            let head: String = chars[..cut_idx].iter().collect();
            let tail: String = chars[cut_idx..].iter().collect();
            pieces.push(head.trim().to_string());
            s = tail.trim().to_string();
        }
        if !s.is_empty() {
            pieces.push(s);
        }
    }
    let mut merged: Vec<String> = Vec::new();
    let mut cur = String::new();
    for p in pieces {
        let too_long = !cur.is_empty() && cur.chars().count() + p.chars().count() > limit;
        if too_long {
            merged.push(std::mem::take(&mut cur));
            cur = p;
        } else {
            cur.push_str(&p);
        }
    }
    if !cur.is_empty() {
        merged.push(cur);
    }
    merged
        .into_iter()
        .filter(|p| !p.trim().is_empty())
        .collect()
}

pub fn split_paragraphs(text: &str, limit: usize) -> Vec<Vec<String>> {
    let clean = text.replace("\r\n", "\n").replace('\r', "\n");
    let clean = clean.trim();
    if clean.is_empty() {
        return Vec::new();
    }
    clean
        .split("\n\n")
        .map(|p| split_text(p, limit))
        .filter(|c| !c.is_empty())
        .collect()
}

fn wav_data_range(file: &str) -> Result<(u64, u64), String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(file).map_err(|e| e.to_string())?;
    let mut head = [0u8; 12];
    f.read_exact(&mut head).map_err(|e| e.to_string())?;
    if &head[..4] != b"RIFF" {
        return Err(format!("不是 wav：{file}"));
    }
    let size = std::fs::metadata(file).map(|m| m.len()).unwrap_or(0);
    let mut off: u64 = 12;
    while off + 8 <= size {
        let mut hdr = [0u8; 8];
        f.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
        f.read_exact(&mut hdr).map_err(|e| e.to_string())?;
        let id = &hdr[..4];
        let len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as u64;
        if id == b"data" {
            return Ok((off + 8, len.min(size.saturating_sub(off + 8))));
        }
        off += 8 + len + (len % 2);
    }
    Err(format!("wav 里没有 data 块：{file}"))
}

fn wav_data_bytes(file: &str) -> u64 {
    wav_data_range(file).map(|(_, l)| l).unwrap_or(0)
}

pub fn wav_looks_like_speech(file: &str) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok((off, len)) = wav_data_range(file) else {
        return false;
    };
    if len < 4800 {
        return false;
    }
    let Ok(mut f) = std::fs::File::open(file) else {
        return false;
    };
    let want = len.min(8 * 1024 * 1024);
    let buf_len = (want - (want % 2)) as usize;
    let mut buf = vec![0u8; buf_len];
    if f.seek(SeekFrom::Start(off)).is_err() || f.read_exact(&mut buf).is_err() {
        return false;
    }
    let n = (buf.len() / 2) as f64;
    if n == 0.0 {
        return false;
    }
    let mut sum = 0.0f64;
    let mut hot = 0usize;
    for i in (0..buf.len()).step_by(2) {
        let v = i16::from_le_bytes([buf[i], buf[i + 1]]) as f64 / 32768.0;
        sum += v;
        if v > 0.98 || v < -0.98 {
            hot += 1;
        }
    }
    (sum / n).abs() <= 0.05 && (hot as f64 / n) <= 0.2
}

pub struct TtsEngine {
    opts: Mutex<TtsEngineOptions>,
    cpu_only: AtomicBool,
    closed: AtomicBool,
    cancel: Notify,
}

impl TtsEngine {
    pub fn new(opts: TtsEngineOptions) -> Self {
        TtsEngine {
            opts: Mutex::new(opts),
            cpu_only: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            cancel: Notify::new(),
        }
    }

    pub fn refresh_paths(&self) {
        let p = resolve_tts_paths();
        let mut o = self.opts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(b) = p.bin {
            o.bin_path = b;
        }
        if let Some(m) = p.model {
            o.model_path = m;
        }
        if let Some(m) = p.mmproj {
            o.mmproj_path = m;
        }
        if let Some(f) = p.ffmpeg {
            o.ffmpeg = f;
        }
    }

    pub fn status(&self) -> (bool, Option<String>) {
        if self.closed.load(Ordering::SeqCst) {
            return (false, Some("引擎已停止".into()));
        }
        if std::env::var("COLANAS_TTS_DISABLED").unwrap_or_default() == "1" {
            return (false, Some("已被 COLANAS_TTS_DISABLED=1 关闭".into()));
        }
        let o = self.opts.lock().unwrap_or_else(|e| e.into_inner());
        let mut miss: Vec<String> = Vec::new();
        if !Path::new(&o.bin_path).exists() {
            miss.push(format!("llama-tts（{}）", o.bin_path));
        }
        if !Path::new(&o.model_path).exists() {
            miss.push(format!("talker 模型（{}）", o.model_path));
        }
        if !Path::new(&o.mmproj_path).exists() {
            miss.push(format!("mmproj（{}）", o.mmproj_path));
        }
        if !miss.is_empty() {
            let how = "请点页面上的「一键下载」（源码用户也可执行 npm run tts:model）";
            return (false, Some(format!("缺少 {}；{how}", miss.join("、"))));
        }
        (true, None)
    }

    fn chunk_chars(&self) -> usize {
        let o = self.opts.lock().unwrap_or_else(|e| e.into_inner());
        let n = std::env::var("COLANAS_TTS_CHUNK")
            .ok()
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or_else(|| o.chunk_chars.unwrap_or(300) as f64);
        n.clamp(80.0, 1200.0) as usize
    }

    fn vulkan_enabled(&self) -> bool {
        std::env::var("COLANAS_TTS_VULKAN").unwrap_or_default() == "1"
    }

    fn ngl(&self) -> i32 {
        if !self.vulkan_enabled() {
            return 0;
        }
        let o = self.opts.lock().unwrap_or_else(|e| e.into_inner());
        std::env::var("COLANAS_TTS_NGL")
            .ok()
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .map(|v| v as i32)
            .unwrap_or(o.ngl.unwrap_or(99))
    }

    fn threads(&self) -> u32 {
        let o = self.opts.lock().unwrap_or_else(|e| e.into_inner());
        std::env::var("COLANAS_TTS_THREADS")
            .ok()
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| v as u32)
            .unwrap_or(o.threads.unwrap_or(8))
    }

    fn log(&self, level: &str, msg: &str) {
        let o = self.opts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(log) = &o.log {
            log(level, msg);
        }
    }

    async fn exec(
        &self,
        cmd: &str,
        args: &[String],
        timeout_ms: u64,
        tts_env: bool,
    ) -> Result<(i32, String, String), String> {
        let mut c = Command::new(cmd);
        c.args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        if tts_env && !self.vulkan_enabled() {
            c.env("GGML_VK_VISIBLE_DEVICES", "");
        }
        let child = c.spawn().map_err(|e| e.to_string())?;
        let fut = async {
            let out = child.wait_with_output().await.map_err(|e| e.to_string())?;
            let code = out.status.code().unwrap_or(-1);
            let stdout = String::from_utf8_lossy(&out.stdout).to_string();
            let stderr = String::from_utf8_lossy(&out.stderr).to_string();
            Ok::<(i32, String, String), String>((code, stdout, stderr))
        };
        let canceled = self.cancel.notified();
        tokio::pin!(canceled);
        tokio::select! {
            r = fut => r,
            _ = tokio::time::sleep(Duration::from_millis(timeout_ms)) => {
                Err(format!("\n[超时 {}s，已强制结束]", timeout_ms / 1000))
            }
            _ = &mut canceled => Err("已取消".to_string()),
        }
    }

    async fn synth_chunk(
        &self,
        text: &str,
        voice_path: &str,
        out_wav: &str,
        max_frames: Option<i64>,
    ) -> Result<(), String> {
        let o = {
            let g = self.opts.lock().unwrap_or_else(|e| e.into_inner());
            g.clone()
        };
        let threads = self.threads();
        let ngl = if self.cpu_only.load(Ordering::SeqCst) {
            0
        } else {
            self.ngl()
        };
        let frames = max_frames
            .filter(|f| *f > 0)
            .unwrap_or_else(|| predict_frames(text));
        let args: Vec<String> = vec![
            "-m".into(),
            o.model_path.clone(),
            "-mm".into(),
            o.mmproj_path.clone(),
            "-p".into(),
            text.to_string(),
            "--tts-lang".into(),
            o.lang.clone().unwrap_or_else(|| "zh".into()),
            "--tts-speaker-file".into(),
            voice_path.to_string(),
            "-ngl".into(),
            ngl.to_string(),
            "-t".into(),
            threads.to_string(),
            "-n".into(),
            frames.to_string(),
            "-o".into(),
            out_wav.to_string(),
        ];
        let flaw = |code: i32| -> Option<String> {
            if code != 0 {
                return Some(format!("退出码 {code}"));
            }
            if !Path::new(out_wav).exists() {
                return Some("没有输出文件".into());
            }
            if !wav_looks_like_speech(out_wav) {
                return Some("输出是噪声（直流偏置/满幅异常）".into());
            }
            None
        };
        let mut r = self
            .exec(&o.bin_path, &args, CHUNK_TIMEOUT_MS, true)
            .await?;
        let mut why = flaw(r.0);
        if why.is_some() && !self.cpu_only.load(Ordering::SeqCst) {
            let tail: Vec<String> =
                r.2.lines()
                    .chain(r.1.lines())
                    .filter(|l| !l.trim().is_empty())
                    .map(|s| s.to_string())
                    .collect();
            let tail = tail
                .iter()
                .rev()
                .take(4)
                .cloned()
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("\n");
            self.cpu_only.store(true, Ordering::SeqCst);
            self.log(
                "warn",
                &format!(
                    "[tts] GPU 合成失败（{}），已切到 CPU：{tail}",
                    why.clone().unwrap_or_default()
                ),
            );
            let _ = tokio::fs::remove_file(out_wav).await;
            let mut args0 = args.clone();
            if let Some(i) = args0.iter().position(|a| a == "-ngl")
                && i + 1 < args0.len()
            {
                args0[i + 1] = "0".into();
            }
            r = self
                .exec(&o.bin_path, &args0, CHUNK_TIMEOUT_MS, true)
                .await?;
            why = flaw(r.0);
        }
        if let Some(w) = why {
            let tail: Vec<String> =
                r.2.lines()
                    .chain(r.1.lines())
                    .filter(|l| !l.trim().is_empty())
                    .map(|s| s.to_string())
                    .collect();
            let tail = tail
                .iter()
                .rev()
                .take(6)
                .cloned()
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("\n");
            return Err(format!(
                "语音合成失败（{w}）：{}",
                if tail.is_empty() {
                    "没有输出"
                } else {
                    &tail
                }
            ));
        }
        Ok(())
    }

    async fn synth_guarded(
        &self,
        text: &str,
        voice_path: &str,
        dir: &str,
        tag: &str,
        depth: usize,
    ) -> Result<(Vec<String>, u64, bool), String> {
        let cap = predict_frames(text);
        let out = Path::new(dir)
            .join(format!("{tag}.wav"))
            .to_string_lossy()
            .to_string();
        if let Err(e) = self.synth_chunk(text, voice_path, &out, Some(cap)).await {
            if e == "已取消" {
                return Err(e);
            }
            let pieces = if depth < 5 {
                split_for_failure_retry(text)
            } else {
                None
            };
            let Some(pieces) = pieces else {
                let short: String = text.chars().take(40).collect();
                return Err(format!("{e}（文本：{short}…）"));
            };
            let _ = tokio::fs::remove_file(&out).await;
            self.log(
                "warn",
                &format!(
                    "[tts] {tag} 合成失败（{} 字），切成 {} 段重试：{e}",
                    text.chars().count(),
                    pieces.len()
                ),
            );
            let mut files = Vec::new();
            let mut bytes = 0u64;
            for (i, p) in pieces.iter().enumerate() {
                let one = Box::pin(self.synth_guarded(
                    p,
                    voice_path,
                    dir,
                    &format!("{tag}_{i}"),
                    depth + 1,
                ))
                .await?;
                files.extend(one.0);
                bytes += one.1;
            }
            return Ok((files, bytes, true));
        }
        let bytes = wav_data_bytes(&out);
        let frames = (bytes as f64 / 2.0 / SAMPLE_RATE as f64) * FRAME_RATE;
        if frames >= cap as f64 * 0.97
            && depth < 3
            && let Some((left, right)) = halve_for_retry(text)
        {
            let _ = tokio::fs::remove_file(&out).await;
            self.log(
                "warn",
                &format!(
                    "[tts] {tag} 顶到 {cap} 帧上限（{} 字），对半重切",
                    text.chars().count()
                ),
            );
            let l =
                Box::pin(self.synth_guarded(&left, voice_path, dir, &format!("{tag}a"), depth + 1))
                    .await?;
            let r = Box::pin(self.synth_guarded(
                &right,
                voice_path,
                dir,
                &format!("{tag}b"),
                depth + 1,
            ))
            .await?;
            let mut files = l.0;
            files.extend(r.0);
            return Ok((files, l.1 + r.1, true));
        }
        self.fade_edges(&out).await;
        Ok((vec![out], bytes, false))
    }

    async fn make_silence(&self, file: &str, seconds: f64) -> Result<(), String> {
        let o = {
            let g = self.opts.lock().unwrap_or_else(|e| e.into_inner());
            g.clone()
        };
        let args: Vec<String> = vec![
            "-y".into(),
            "-loglevel".into(),
            "error".into(),
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            format!("anullsrc=r={SAMPLE_RATE}:cl=mono"),
            "-t".into(),
            seconds.to_string(),
            "-ar".into(),
            SAMPLE_RATE.to_string(),
            "-ac".into(),
            "1".into(),
            "-c:a".into(),
            "pcm_s16le".into(),
            file.to_string(),
        ];
        let r = self.exec(&o.ffmpeg, &args, CHUNK_TIMEOUT_MS, false).await?;
        if r.0 != 0 {
            return Err(format!("silence failed: {}", r.2));
        }
        Ok(())
    }

    async fn fade_edges(&self, file: &str) {
        let o = {
            let g = self.opts.lock().unwrap_or_else(|e| e.into_inner());
            g.clone()
        };
        let tmp = format!("{file}.fade.wav");
        let args: Vec<String> = vec![
            "-y".into(),
            "-loglevel".into(),
            "error".into(),
            "-i".into(),
            file.to_string(),
            "-af".into(),
            "afade=t=in:st=0:d=0.012,areverse,afade=t=in:st=0:d=0.012,areverse".into(),
            "-ar".into(),
            SAMPLE_RATE.to_string(),
            "-ac".into(),
            "1".into(),
            "-c:a".into(),
            "pcm_s16le".into(),
            tmp.clone(),
        ];
        let ok = match self.exec(&o.ffmpeg, &args, CHUNK_TIMEOUT_MS, false).await {
            Ok(r) => r.0 == 0 && tokio::fs::try_exists(&tmp).await.unwrap_or(false),
            Err(_) => false,
        };
        if !ok {
            let _ = tokio::fs::remove_file(&tmp).await;
            return;
        }
        let _ = tokio::fs::remove_file(file).await;
        let _ = tokio::fs::rename(&tmp, file).await;
    }

    pub async fn synth(&self, p: SynthParams) -> Result<SynthResult, String> {
        let (available, reason) = self.status();
        if !available {
            return Err(reason.unwrap_or_else(|| "语音合成不可用".into()));
        }
        if !tokio::fs::try_exists(&p.voice_path).await.unwrap_or(false) {
            return Err(format!("参考音色不存在：{}", p.voice_path));
        }
        let text = p.text.trim().to_string();
        if text.is_empty() {
            return Err("text 不能为空".into());
        }
        if !Path::new(&p.wav).is_absolute() {
            return Err("wav 必须是绝对路径".into());
        }
        let limit = self.chunk_chars();
        let mut plan: Vec<(String, bool)> = Vec::new();
        for para in split_paragraphs(&text, limit) {
            let n = para.len();
            for (i, chunk) in para.into_iter().enumerate() {
                plan.push((chunk, i + 1 == n));
            }
        }
        if plan.is_empty() {
            return Err("没有可合成的文本".into());
        }
        if let Some(dir) = Path::new(&p.wav).parent() {
            tokio::fs::create_dir_all(dir)
                .await
                .map_err(|e| e.to_string())?;
        }
        let o = {
            let g = self.opts.lock().unwrap_or_else(|e| e.into_inner());
            g.clone()
        };
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let part_dir = Path::new(&o.work_dir).join(format!("p-{millis}"));
        tokio::fs::create_dir_all(&part_dir)
            .await
            .map_err(|e| e.to_string())?;
        let part_dir_s = part_dir.to_string_lossy().to_string();
        let result: Result<SynthResult, String> = async {
            let silence = part_dir.join("_gap.wav").to_string_lossy().to_string();
            let para_silence = part_dir.join("_pgap.wav").to_string_lossy().to_string();
            self.make_silence(&silence, GAP_SEC).await?;
            self.make_silence(&para_silence, PARA_GAP_SEC).await?;
            let mut parts: Vec<String> = Vec::new();
            let mut gap_after: Vec<String> = Vec::new();
            let mut pcm_bytes: u64 = 0;
            for (i, (t, para_end)) in plan.iter().enumerate() {
                if self.closed.load(Ordering::SeqCst) {
                    return Err("已取消".into());
                }
                let tag = format!("part{i:04}");
                let one = self
                    .synth_guarded(t, &p.voice_path, &part_dir_s, &tag, 0)
                    .await?;
                let n = one.0.len();
                for (j, f) in one.0.into_iter().enumerate() {
                    parts.push(f);
                    let last = j + 1 == n;
                    gap_after.push(if last && *para_end {
                        para_silence.clone()
                    } else {
                        silence.clone()
                    });
                }
                pcm_bytes += one.1;
                if let Some(cb) = &p.on_progress {
                    cb(i + 1, plan.len());
                }
            }
            let list_file = part_dir.join("concat.txt");
            let mut lines: Vec<String> = Vec::new();
            for (i, part) in parts.iter().enumerate() {
                lines.push(format!("file '{}'", part.replace('\\', "/")));
                if let Some(gap) = gap_after.get(i) {
                    lines.push(format!("file '{}'", gap.replace('\\', "/")));
                }
            }
            tokio::fs::write(&list_file, lines.join("\n"))
                .await
                .map_err(|e| e.to_string())?;
            let speed = effective_tempo(p.speed);
            let filters = if (speed - 1.0).abs() > 0.01 {
                vec!["-filter:a".to_string(), format!("atempo={speed:.3}")]
            } else {
                Vec::new()
            };
            let mut wav_args: Vec<String> = vec![
                "-y".into(),
                "-loglevel".into(),
                "error".into(),
                "-f".into(),
                "concat".into(),
                "-safe".into(),
                "0".into(),
                "-i".into(),
                list_file.to_string_lossy().to_string(),
            ];
            wav_args.extend(filters);
            wav_args.extend([
                "-ar".into(),
                SAMPLE_RATE.to_string(),
                "-ac".into(),
                "1".into(),
                "-c:a".into(),
                "pcm_s16le".into(),
                p.wav.clone(),
            ]);
            let rw = self
                .exec(&o.ffmpeg, &wav_args, CHUNK_TIMEOUT_MS, false)
                .await?;
            if rw.0 != 0 {
                let tail: String =
                    rw.2.chars()
                        .rev()
                        .take(400)
                        .collect::<String>()
                        .chars()
                        .rev()
                        .collect();
                return Err(format!("拼接失败：{tail}"));
            }
            let duration_sec = pcm_bytes as f64 / BYTES_PER_SEC / speed;
            let mut mp3: Option<String> = None;
            let mut mp3_bytes: u64 = 0;
            if let Some(mp3_path) = &p.mp3 {
                if let Some(dir) = Path::new(mp3_path).parent() {
                    tokio::fs::create_dir_all(dir)
                        .await
                        .map_err(|e| e.to_string())?;
                }
                let bitrate = p.mp3_bitrate.clone().unwrap_or_else(|| "q2".into());
                let enc: Vec<String> = if bitrate.ends_with('k') {
                    vec![
                        "-codec:a".into(),
                        "libmp3lame".into(),
                        "-b:a".into(),
                        bitrate,
                    ]
                } else {
                    vec![
                        "-codec:a".into(),
                        "libmp3lame".into(),
                        "-qscale:a".into(),
                        bitrate.trim_start_matches('q').to_string(),
                    ]
                };
                let mut args = vec![
                    "-y".into(),
                    "-loglevel".into(),
                    "error".into(),
                    "-i".into(),
                    p.wav.clone(),
                    "-af".into(),
                    MP3_LOUDNESS_FILTER.into(),
                ];
                args.extend(enc);
                args.push(mp3_path.clone());
                let rm = self.exec(&o.ffmpeg, &args, CHUNK_TIMEOUT_MS, false).await?;
                if rm.0 == 0 && tokio::fs::try_exists(mp3_path).await.unwrap_or(false) {
                    mp3 = Some(mp3_path.clone());
                    mp3_bytes = tokio::fs::metadata(mp3_path)
                        .await
                        .map(|m| m.len())
                        .unwrap_or(0);
                }
            }
            let wav_bytes = tokio::fs::metadata(&p.wav)
                .await
                .map(|m| m.len())
                .unwrap_or(0);
            Ok(SynthResult {
                duration_sec: (duration_sec * 1000.0).round() / 1000.0,
                sample_rate: SAMPLE_RATE,
                parts: plan.len(),
                han: han_count(&text),
                wav: p.wav.clone(),
                wav_bytes,
                mp3,
                mp3_bytes,
            })
        }
        .await;
        let _ = tokio::fs::remove_dir_all(&part_dir).await;
        result
    }

    pub async fn warmup(&self, voice_path: Option<&str>) -> bool {
        let (available, _) = self.status();
        if !available {
            return false;
        }
        let o = {
            let g = self.opts.lock().unwrap_or_else(|e| e.into_inner());
            g.clone()
        };
        let marker = Path::new(&o.cache_dir).join(".warm");
        if tokio::fs::try_exists(&marker).await.unwrap_or(false) {
            return true;
        }
        let voice = voice_path.unwrap_or("").trim();
        if voice.is_empty() || !tokio::fs::try_exists(voice).await.unwrap_or(false) {
            return false;
        }
        if tokio::fs::create_dir_all(&o.cache_dir).await.is_err() {
            return false;
        }
        let tmp = Path::new(&o.cache_dir).join("warm.wav");
        let tmp_s = tmp.to_string_lossy().to_string();
        match self.synth_chunk("预热", voice, &tmp_s, None).await {
            Ok(()) => {
                let _ = tokio::fs::remove_file(&tmp).await;
                let millis = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0);
                let _ = tokio::fs::write(&marker, millis.to_string()).await;
                self.log("info", "[tts] 模型预热完成（Vulkan 着色器已缓存）");
                true
            }
            Err(e) => {
                self.log("warn", &format!("[tts] 预热失败：{e}"));
                false
            }
        }
    }

    pub async fn stop(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.cancel.notify_waiters();
    }
}

//! Web 端「边转码边推流」的音频兜底（迁移自 `src/modules/media/audio-stream.ts`）。
//!
//! 浏览器解码不了 APE / WMA / ALAC / AIFF 时：把源实时解成 PCM WAV 往响应里推，
//! 保留源采样率 / 声道，16bit 源无损、24bit 按 24bit 输出；写响应头前就能算出
//! 总字节数，因此支持 Range 拖动（按字节偏移换算时间点重新拉起 ffmpeg）。

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{LazyLock, Mutex};
use std::time::UNIX_EPOCH;

use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use futures_util::StreamExt;
use serde_json::Value;
use tokio::io::AsyncReadExt;

use crate::files::download::{RangeResult, parse_range};
use crate::video::ffmpeg_media::{ffmpeg_bin_path, run_ffprobe_out};

const PROBE_CACHE_MAX: usize = 300;
const PROBE_TIMEOUT_MS: u64 = 8_000;
const SILENCE_CAP: i64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AudioProbe {
    pub duration_ms: i64,
    pub sample_rate: i64,
    pub channels: i64,
    /// 16 或 24（bit）
    pub bits: u8,
    /// WAV 文件总字节数（含 44 字节头）
    pub total_bytes: i64,
}

struct ProbeEntry {
    stamp: String,
    probe: Option<AudioProbe>,
}

static PROBE_CACHE: LazyLock<Mutex<HashMap<String, ProbeEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn prune_probe_cache(map: &mut HashMap<String, ProbeEntry>) {
    if map.len() <= PROBE_CACHE_MAX {
        return;
    }
    let overflow = map.len() - PROBE_CACHE_MAX;
    let keys: Vec<String> = map.keys().take(overflow).cloned().collect();
    for k in keys {
        map.remove(&k);
    }
}

fn js_num_str(v: Option<&Value>) -> f64 {
    let n = colanas_core::json_util::js_number(v);
    if n.is_finite() { n } else { 0.0 }
}

/// `audio-stream.ts#probeAudio`：结果按「路径 + mtime + size」缓存
pub async fn probe_audio_stream(src: &str) -> Option<AudioProbe> {
    let st = tokio::fs::metadata(src).await.ok()?;
    let mtime_ms = st
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| (d.as_secs_f64() * 1000.0).floor() as i64)
        .unwrap_or(0);
    let stamp = format!("{mtime_ms}:{}", st.len());
    {
        let map = PROBE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = map.get(src)
            && hit.stamp == stamp
        {
            return hit.probe.clone();
        }
    }

    let args: Vec<String> = vec![
        "-v".into(),
        "error".into(),
        "-select_streams".into(),
        "a:0".into(),
        "-show_entries".into(),
        "stream=sample_rate,channels,bits_per_raw_sample,bits_per_sample:format=duration".into(),
        "-of".into(),
        "json".into(),
        src.to_string(),
    ];
    let (code, stdout) = run_ffprobe_out(&args, PROBE_TIMEOUT_MS).await;
    let mut probe: Option<AudioProbe> = None;
    if code == Some(0)
        && !stdout.is_empty()
        && let Ok(json) = serde_json::from_str::<Value>(&stdout)
    {
        let s = json
            .get("streams")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first());
        let duration_ms =
            (js_num_str(json.get("format").and_then(|f| f.get("duration"))) * 1000.0).round();
        let raw_rate = js_num_str(s.and_then(|s| s.get("sample_rate")));
        let channels = js_num_str(s.and_then(|s| s.get("channels")));
        let raw_bits_raw = js_num_str(s.and_then(|s| s.get("bits_per_raw_sample")));
        let raw_bits = if raw_bits_raw != 0.0 {
            raw_bits_raw
        } else {
            let b = js_num_str(s.and_then(|s| s.get("bits_per_sample")));
            if b != 0.0 { b } else { 16.0 }
        };
        if duration_ms.is_finite() && duration_ms > 0.0 && raw_rate > 0.0 && channels > 0.0 {
            let sample_rate = raw_rate.clamp(8000.0, 96000.0);
            let ch = channels.clamp(1.0, 2.0);
            let bits: u8 = if raw_bits > 16.0 { 24 } else { 16 };
            let block_align = ch * (bits as f64 / 8.0);
            let total_bytes = 44.0 + ((duration_ms / 1000.0) * sample_rate).floor() * block_align;
            probe = Some(AudioProbe {
                duration_ms: duration_ms as i64,
                sample_rate: sample_rate as i64,
                channels: ch as i64,
                bits,
                total_bytes: total_bytes as i64,
            });
        }
    }
    {
        let mut map = PROBE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        map.insert(
            src.to_string(),
            ProbeEntry {
                stamp,
                probe: probe.clone(),
            },
        );
        prune_probe_cache(&mut map);
    }
    probe
}

/// 44 字节标准 PCM WAV 头
pub fn wav_header(data_bytes: u32, sample_rate: u32, channels: u16, bits: u16) -> [u8; 44] {
    let mut h = [0u8; 44];
    let block_align = channels * (bits / 8);
    let byte_rate = sample_rate * block_align as u32;
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(36u32.wrapping_add(data_bytes)).to_le_bytes());
    h[8..12].copy_from_slice(b"WAVE");
    h[12..16].copy_from_slice(b"fmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes());
    h[22..24].copy_from_slice(&channels.to_le_bytes());
    h[24..28].copy_from_slice(&sample_rate.to_le_bytes());
    h[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    h[32..34].copy_from_slice(&block_align.to_le_bytes());
    h[34..36].copy_from_slice(&bits.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data_bytes.to_le_bytes());
    h
}

fn header_value(s: &str) -> HeaderValue {
    HeaderValue::from_str(s).unwrap_or_else(|_| HeaderValue::from_static(""))
}

struct WavStream {
    child: Option<tokio::process::Child>,
    stdout: Option<tokio::process::ChildStdout>,
    sent: i64,
    limit: i64,
    silence_left: i64,
}

impl Drop for WavStream {
    fn drop(&mut self) {
        if let Some(c) = &mut self.child {
            let _ = c.start_kill();
        }
    }
}

/// 把音频实时解成 PCM WAV 推给客户端。
/// 返回 `None` 表示没有接管（探测失败 / 找不到 ffmpeg），调用方回退原始文件。
pub async fn stream_wav(src: &str, range_header: Option<&str>) -> Option<Response> {
    let probe = probe_audio_stream(src).await?;
    let bin = ffmpeg_bin_path()?;

    let total = probe.total_bytes;
    let (start, end, is_range) = match parse_range(range_header, total) {
        RangeResult::Unsatisfiable => {
            let mut res = Response::new(Body::empty());
            *res.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
            res.headers_mut().insert(
                header::CONTENT_RANGE,
                header_value(&format!("bytes */{total}")),
            );
            return Some(res);
        }
        RangeResult::Partial { start, end } => (start, end, true),
        RangeResult::None => (0, total - 1, false),
    };

    let bytes_per_sec =
        probe.sample_rate as f64 * probe.channels as f64 * (probe.bits as f64 / 8.0);
    let limit = end - start + 1;
    let mut sent = 0i64;

    let mut res = Response::new(Body::empty());
    *res.status_mut() = if is_range {
        StatusCode::PARTIAL_CONTENT
    } else {
        StatusCode::OK
    };
    res.headers_mut()
        .insert(header::CONTENT_TYPE, header_value("audio/wav"));
    res.headers_mut()
        .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    res.headers_mut()
        .insert(header::CONTENT_LENGTH, header_value(&limit.to_string()));
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=0"),
    );
    if is_range {
        res.headers_mut().insert(
            header::CONTENT_RANGE,
            header_value(&format!("bytes {start}-{end}/{total}")),
        );
    }

    let mut head_chunk: Vec<Vec<u8>> = Vec::new();
    if start < 44 {
        let header = wav_header(
            (total - 44).max(0) as u32,
            probe.sample_rate as u32,
            probe.channels as u16,
            probe.bits as u16,
        );
        let from = start.max(0) as usize;
        let to = (end + 1).min(44) as usize;
        if to > from {
            let part = header[from..to].to_vec();
            sent += part.len() as i64;
            head_chunk.push(part);
        }
        if sent >= limit {
            let chunk = head_chunk.remove(0);
            *res.body_mut() = Body::from(chunk);
            return Some(res);
        }
    }

    let data_offset = (start - 44).max(0);
    let seek_sec = data_offset as f64 / bytes_per_sec;
    let pcm_format = if probe.bits == 24 { "s24le" } else { "s16le" };
    let mut args: Vec<String> = vec!["-v".into(), "error".into()];
    if seek_sec > 0.0 {
        args.push("-ss".into());
        args.push(format!("{seek_sec:.3}"));
    }
    args.extend([
        "-i".into(),
        src.to_string(),
        "-vn".into(),
        "-ac".into(),
        probe.channels.to_string(),
        "-ar".into(),
        probe.sample_rate.to_string(),
        "-f".into(),
        pcm_format.to_string(),
        "-acodec".into(),
        if probe.bits == 24 {
            "pcm_s24le".to_string()
        } else {
            "pcm_s16le".to_string()
        },
        "pipe:1".to_string(),
    ]);

    let mut cmd = tokio::process::Command::new(&bin);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;

    let st = WavStream {
        child: Some(child),
        stdout: Some(stdout),
        sent,
        limit,
        silence_left: 0,
    };

    let pcm = futures_util::stream::unfold(st, |mut st| async move {
        loop {
            if st.sent >= st.limit {
                return None;
            }
            let remain = st.limit - st.sent;
            if let Some(out) = st.stdout.as_mut() {
                let want = remain.min(256 * 1024) as usize;
                let mut buf = vec![0u8; want];
                match out.read(&mut buf).await {
                    Ok(0) | Err(_) => {
                        st.stdout = None;
                        st.silence_left = remain.min(SILENCE_CAP);
                        continue;
                    }
                    Ok(n) => {
                        buf.truncate(n);
                        st.sent += n as i64;
                        return Some((Ok::<Vec<u8>, std::io::Error>(buf), st));
                    }
                }
            }
            if st.silence_left > 0 {
                let n = st.silence_left.min(256 * 1024) as usize;
                st.silence_left -= n as i64;
                st.sent += n as i64;
                return Some((Ok(vec![0u8; n]), st));
            }
            return None;
        }
    });

    let body_stream =
        futures_util::stream::iter(head_chunk.into_iter().map(Ok::<Vec<u8>, std::io::Error>))
            .chain(pcm);
    *res.body_mut() = Body::from_stream(body_stream);
    Some(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_header_layout() {
        let h = wav_header(1000, 44100, 2, 16);
        assert_eq!(&h[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes([h[4], h[5], h[6], h[7]]), 1036);
        assert_eq!(&h[8..12], b"WAVE");
        assert_eq!(&h[12..16], b"fmt ");
        assert_eq!(u16::from_le_bytes([h[22], h[23]]), 2);
        assert_eq!(u32::from_le_bytes([h[24], h[25], h[26], h[27]]), 44100);
        assert_eq!(u32::from_le_bytes([h[28], h[29], h[30], h[31]]), 44100 * 4);
        assert_eq!(u16::from_le_bytes([h[32], h[33]]), 4);
        assert_eq!(u16::from_le_bytes([h[34], h[35]]), 16);
        assert_eq!(&h[36..40], b"data");
        assert_eq!(u32::from_le_bytes([h[40], h[41], h[42], h[43]]), 1000);
    }

    #[test]
    fn wav_header_24bit() {
        let h = wav_header(0, 48000, 1, 24);
        assert_eq!(u16::from_le_bytes([h[32], h[33]]), 3);
        assert_eq!(u16::from_le_bytes([h[34], h[35]]), 24);
    }

    #[test]
    fn probe_cache_prunes_to_max() {
        let mut map: HashMap<String, ProbeEntry> = HashMap::new();
        for i in 0..305 {
            map.insert(
                format!("k{i}"),
                ProbeEntry {
                    stamp: String::new(),
                    probe: None,
                },
            );
        }
        prune_probe_cache(&mut map);
        assert_eq!(map.len(), PROBE_CACHE_MAX);
    }
}

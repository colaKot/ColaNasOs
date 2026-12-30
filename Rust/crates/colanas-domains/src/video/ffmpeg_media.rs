//! 视频域 ffmpeg / ffprobe 子进程辅助（迁移自 `ffmpeg.ts#parseAudioTracks/probeAudioTracks/writePoster`
//! 与 `media/ffmpeg-run.ts` 的候选二进制定位、超时与抽帧并发上限）。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use colanas_core::json_util::{js_number, js_string};
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::sync::Semaphore;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn exe_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

fn candidates() -> Vec<String> {
    let mut list: Vec<String> = Vec::new();
    if let Ok(env) = std::env::var("COLANAS_FFMPEG") {
        let t = env.trim();
        if !t.is_empty() {
            list.push(t.to_string());
        }
    }
    let vendor: PathBuf = std::env::current_dir()
        .unwrap_or_default()
        .join("vendor")
        .join("ffmpeg");
    let exe = exe_name("ffmpeg");
    list.push(vendor.join(&exe).to_string_lossy().to_string());
    list.push(vendor.join("bin").join(&exe).to_string_lossy().to_string());
    if std::env::var("COLANAS_FFMPEG_ALLOW_PATH").as_deref() == Ok("1") {
        list.push(exe);
    }
    list
}

static RESOLVED_BIN: LazyLock<Mutex<Option<String>>> = LazyLock::new(|| Mutex::new(None));

fn get_resolved() -> Option<String> {
    RESOLVED_BIN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

fn set_resolved(bin: &str) {
    let mut g = RESOLVED_BIN.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        *g = Some(bin.to_string());
    }
}

struct ProcOutput {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn build_command(bin: &str, args: &[String], stdout: bool, stderr: bool) -> Command {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(if stdout {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(if stderr {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

async fn run_once(
    bin: &str,
    args: &[String],
    timeout_ms: u64,
    want_stdout: bool,
    want_stderr: bool,
) -> Result<ProcOutput, ()> {
    let child = match build_command(bin, args, want_stdout, want_stderr).spawn() {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(bin, error = %e, "media tool spawn failed");
            return Err(());
        }
    };
    let fut = child.wait_with_output();
    match tokio::time::timeout(Duration::from_millis(timeout_ms), fut).await {
        Ok(Ok(out)) => Ok(ProcOutput {
            code: out.status.code(),
            stdout: String::from_utf8_lossy(&out.stdout).to_string(),
            stderr: String::from_utf8_lossy(&out.stderr).to_string(),
        }),
        Ok(Err(e)) => {
            tracing::warn!(bin, error = %e, "media tool wait failed");
            Ok(ProcOutput {
                code: None,
                stdout: String::new(),
                stderr: String::new(),
            })
        }
        Err(_) => {
            tracing::warn!(bin, timeout_ms, "media tool timed out");
            Ok(ProcOutput {
                code: None,
                stdout: String::new(),
                stderr: String::new(),
            })
        }
    }
}

/// `ffmpeg-run.ts#runFfmpeg`：按候选顺序尝试，只有 spawn 失败才换下一个；首次成功即记住。
pub(crate) async fn run_ffmpeg(args: &[String], timeout_ms: u64) -> (Option<i32>, String) {
    let bins = match get_resolved() {
        Some(b) => vec![b],
        None => candidates(),
    };
    for bin in bins {
        if let Ok(r) = run_once(&bin, args, timeout_ms, false, true).await {
            set_resolved(&bin);
            return (r.code, r.stderr);
        }
    }
    (None, String::new())
}

/// `ffmpeg-run.ts#runFfprobe`：ffprobe 与 ffmpeg 同目录；base 取已记住二进制或候选首项。
async fn run_ffprobe(args: &[String], timeout_ms: u64) -> String {
    let base = get_resolved().unwrap_or_else(|| {
        candidates()
            .into_iter()
            .next()
            .unwrap_or_else(|| exe_name("ffmpeg"))
    });
    let dir = Path::new(&base).parent().unwrap_or_else(|| Path::new("."));
    let bin = dir.join(exe_name("ffprobe")).to_string_lossy().to_string();
    match run_once(&bin, args, timeout_ms, true, false).await {
        Ok(r) => r.stdout,
        Err(()) => String::new(),
    }
}

/// 供音乐域音频流复用：跑 ffprobe，返回 (exit_code, stdout)
pub(crate) async fn run_ffprobe_out(args: &[String], timeout_ms: u64) -> (Option<i32>, String) {
    let base = get_resolved().unwrap_or_else(|| {
        candidates()
            .into_iter()
            .next()
            .unwrap_or_else(|| exe_name("ffmpeg"))
    });
    let dir = Path::new(&base).parent().unwrap_or_else(|| Path::new("."));
    let bin = dir.join(exe_name("ffprobe")).to_string_lossy().to_string();
    match run_once(&bin, args, timeout_ms, true, false).await {
        Ok(r) => (r.code, r.stdout),
        Err(()) => (None, String::new()),
    }
}

/// `audio-stream.ts#ffmpegBin`：已记住的二进制 → 环境变量 → vendor 目录里存在的文件 → PATH 兜底
pub(crate) fn ffmpeg_bin_path() -> Option<String> {
    if let Some(b) = get_resolved() {
        return Some(b);
    }
    if let Ok(env) = std::env::var("COLANAS_FFMPEG") {
        let t = env.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    let vendor: PathBuf = std::env::current_dir()
        .unwrap_or_default()
        .join("vendor")
        .join("ffmpeg");
    let exe = exe_name("ffmpeg");
    for p in [
        vendor.join(&exe),
        vendor.join("bin").join(&exe),
        vendor.join("ffmpeg"),
        vendor.join("bin").join("ffmpeg"),
    ] {
        if p.is_file() {
            return Some(p.to_string_lossy().to_string());
        }
    }
    if std::env::var("COLANAS_FFMPEG_ALLOW_PATH").as_deref() == Ok("1") {
        return Some("ffmpeg".to_string());
    }
    None
}

#[derive(Default, Clone, Debug)]
pub(crate) struct VideoProbeMeta {
    pub duration_ms: Option<i64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub has_subtitle: bool,
    pub is_4k: bool,
    pub hdr10: bool,
    pub hdr10plus: bool,
    pub hlg: bool,
    pub dolby_vision: bool,
    pub dolby_atmos: bool,
}

/// 基础视频元数据探测（ffprobe -of json -show_format -show_streams）。
pub(crate) async fn probe_video_meta(abs: &str) -> VideoProbeMeta {
    let args = vec![
        "-v".to_string(),
        "error".to_string(),
        "-print_format".to_string(),
        "json".to_string(),
        "-show_format".to_string(),
        "-show_streams".to_string(),
        abs.to_string(),
    ];
    let out = run_ffprobe(&args, 10_000).await;
    if out.trim().is_empty() {
        tracing::warn!(path = %abs, "video probe failed: ffprobe returned no output");
        return VideoProbeMeta::default();
    }
    if serde_json::from_str::<Value>(&out).is_err() {
        let preview: String = out.chars().take(200).collect();
        tracing::warn!(path = %abs, response = %preview, "video probe failed: invalid ffprobe JSON");
        return VideoProbeMeta::default();
    }
    parse_video_meta(&out)
}

/// 解析 ffprobe JSON 为 `VideoProbeMeta`（纯函数，便于单测）。
pub(crate) fn parse_video_meta(out: &str) -> VideoProbeMeta {
    let Ok(v) = serde_json::from_str::<Value>(out) else {
        return VideoProbeMeta::default();
    };
    let mut meta = VideoProbeMeta::default();
    if let Some(dur) = v
        .get("format")
        .and_then(|f| f.get("duration"))
        .and_then(|d| {
            d.as_str()
                .and_then(|s| s.parse::<f64>().ok())
                .or_else(|| d.as_f64())
        })
        && dur.is_finite()
        && dur > 0.0
    {
        meta.duration_ms = Some((dur * 1000.0).round() as i64);
    }
    if let Some(streams) = v.get("streams").and_then(|s| s.as_array()) {
        let streams_lower = Value::Array(streams.clone()).to_string().to_lowercase();
        meta.dolby_vision = streams_lower.contains("dovi configuration record")
            || streams_lower.contains("dv_profile")
            || streams_lower.contains("dolby vision");
        meta.hdr10plus = streams_lower.contains("hdr10+")
            || streams_lower.contains("smpte st 2094")
            || streams_lower.contains("hdr10plus");
        meta.hlg = streams_lower.contains("arib-std-b67") || streams_lower.contains("hlg");
        meta.hdr10 = streams_lower.contains("smpte2084")
            || streams_lower.contains("mastering display metadata");
        let mut seen_video = false;
        let mut seen_audio = false;
        for s in streams {
            let kind = s.get("codec_type").and_then(|c| c.as_str()).unwrap_or("");
            let first_audio = kind == "audio" && !seen_audio;
            if first_audio && s.to_string().to_lowercase().contains("atmos") {
                meta.dolby_atmos = true;
            }
            let codec = s
                .get("codec_name")
                .and_then(|c| c.as_str())
                .map(|c| c.to_string());
            if kind == "video" && !seen_video {
                seen_video = true;
                meta.video_codec = codec;
                meta.width = s.get("width").and_then(|x| x.as_i64());
                meta.height = s.get("height").and_then(|x| x.as_i64());
                if let Some(w) = meta.width
                    && w >= 3840
                {
                    meta.is_4k = true;
                }
                if let Some(h) = meta.height
                    && h >= 2160
                {
                    meta.is_4k = true;
                }
            } else if kind == "audio" && !seen_audio {
                seen_audio = true;
                meta.audio_codec = codec;
            } else if kind == "subtitle" {
                meta.has_subtitle = true;
            }
        }
    }
    meta
}

/// `ffmpeg.ts#parseAudioTracks`：`ffprobe -of json` 的 streams → 音轨列表。
pub(crate) fn parse_audio_tracks(json_str: &str) -> Vec<Value> {
    let Ok(parsed) = serde_json::from_str::<Value>(json_str) else {
        return Vec::new();
    };
    let Some(streams) = parsed.get("streams").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out: Vec<Value> = Vec::new();
    for s in streams {
        let st = s.as_object();
        let tags = st.and_then(|m| m.get("tags")).and_then(|v| v.as_object());
        let disp = st
            .and_then(|m| m.get("disposition"))
            .and_then(|v| v.as_object());
        let get = |m: Option<&serde_json::Map<String, Value>>, k: &str| -> Option<Value> {
            m.and_then(|x| x.get(k)).cloned()
        };
        let str_of = |v: Option<&Value>| -> Value {
            let t = js_string(v).trim().to_string();
            if t.is_empty() {
                Value::Null
            } else {
                Value::String(t)
            }
        };
        let num_of = |v: Option<&Value>| -> Value {
            let n = js_number(v);
            if n.is_finite() && n > 0.0 {
                if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
                    json!(n as i64)
                } else {
                    json!(n)
                }
            } else {
                Value::Null
            }
        };
        let codec_v = get(st, "codec_name");
        let lang_v = get(tags, "language");
        let title_v = get(tags, "title");
        let channels_v = get(st, "channels");
        let layout_v = get(st, "channel_layout");
        let default_v = get(disp, "default");
        let is_default = js_number(default_v.as_ref()) == 1.0;
        out.push(json!({
            "index": out.len(),
            "codec": str_of(codec_v.as_ref()),
            "language": str_of(lang_v.as_ref()),
            "title": str_of(title_v.as_ref()),
            "channels": num_of(channels_v.as_ref()),
            "channelLayout": str_of(layout_v.as_ref()),
            "isDefault": is_default,
        }));
    }
    out
}

/// `ffmpeg.ts#probeAudioTracks`：失败/超时返回空列表，不抛错。
pub(crate) async fn probe_audio_tracks(abs: &str, timeout_ms: u64) -> Vec<Value> {
    let args: Vec<String> = [
        "-v",
        "error",
        "-select_streams",
        "a",
        "-show_entries",
        "stream=codec_name,channels,channel_layout:stream_tags=language,title:stream_disposition=default",
        "-of",
        "json",
        abs,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let stdout = run_ffprobe(&args, timeout_ms).await;
    parse_audio_tracks(&stdout)
}

static POSTER_SLOTS: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(2));

/// `ffmpeg.ts#writePoster`：抽一帧缩放到宽 640 的 JPEG；并发上限 2。
pub(crate) async fn write_poster(
    abs: &str,
    out: &str,
    duration_ms: Option<i64>,
    size: u32,
) -> bool {
    let seek = if duration_ms.is_some_and(|d| d > 6000) {
        3
    } else {
        0
    };
    let _permit = POSTER_SLOTS.acquire().await.ok();
    let args: Vec<String> = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-y".to_string(),
        "-ss".to_string(),
        seek.to_string(),
        "-i".to_string(),
        abs.to_string(),
        "-frames:v".to_string(),
        "1".to_string(),
        "-vf".to_string(),
        format!("scale={size}:-2"),
        "-q:v".to_string(),
        "4".to_string(),
        out.to_string(),
    ];
    let (code, _stderr) = run_ffmpeg(&args, 20_000).await;
    let ok = code == Some(0);
    drop(_permit);
    if !ok {
        return false;
    }
    let exists_nonempty = tokio::fs::metadata(out)
        .await
        .map(|m| m.len() > 0)
        .unwrap_or(false);
    if exists_nonempty {
        return true;
    }
    let _ = tokio::fs::remove_file(out).await;
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_audio_tracks_cases() {
        assert!(parse_audio_tracks("not json").is_empty());
        assert!(parse_audio_tracks("{}").is_empty());
        assert!(parse_audio_tracks("{\"streams\":5}").is_empty());
        let s = r#"{"streams":[
          {"codec_name":"aac","channels":2,"channel_layout":"stereo","tags":{"language":"jpn","title":"  Main  "},"disposition":{"default":1}},
          {"codec_name":" pcm ","channels":"0","channel_layout":"","tags":null,"disposition":{"default":0}},
          null
        ]}"#;
        let out = parse_audio_tracks(s);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0]["index"], 0);
        assert_eq!(out[0]["codec"], "aac");
        assert_eq!(out[0]["language"], "jpn");
        assert_eq!(out[0]["title"], "Main");
        assert_eq!(out[0]["channels"], 2);
        assert_eq!(out[0]["channelLayout"], "stereo");
        assert_eq!(out[0]["isDefault"], true);
        assert_eq!(out[1]["index"], 1);
        assert_eq!(out[1]["codec"], "pcm");
        assert_eq!(out[1]["language"], Value::Null);
        assert_eq!(out[1]["channels"], Value::Null);
        assert_eq!(out[1]["channelLayout"], Value::Null);
        assert_eq!(out[1]["isDefault"], false);
        assert_eq!(out[2]["index"], 2);
        assert_eq!(out[2]["codec"], Value::Null);
    }
    #[test]
    fn parse_video_meta_cases() {
        let empty = parse_video_meta("not json");
        assert_eq!(empty.duration_ms, None);
        assert!(!empty.is_4k);
        let s = r#"{"format":{"duration":"123.456"},"streams":[
          {"codec_type":"audio","codec_name":"eac3","profile":"Dolby Digital Plus + Dolby Atmos"},
          {"codec_type":"video","codec_name":"hevc","width":3840,"height":2160,"color_transfer":"smpte2084",
           "side_data_list":[{"side_data_type":"DOVI configuration record"}]},
          {"codec_type":"subtitle","codec_name":"subrip"},
          {"codec_type":"video","codec_name":"mjpeg","width":640,"height":360}
        ]}"#;
        let m = parse_video_meta(s);
        assert_eq!(m.duration_ms, Some(123456));
        assert_eq!(m.video_codec.as_deref(), Some("hevc"));
        assert_eq!(m.audio_codec.as_deref(), Some("eac3"));
        assert_eq!(m.width, Some(3840));
        assert_eq!(m.height, Some(2160));
        assert!(m.is_4k);
        assert!(m.has_subtitle);
        assert!(m.hdr10);
        assert!(m.dolby_vision);
        assert!(m.dolby_atmos);
        assert!(!m.hdr10plus);
        assert!(!m.hlg);
        let s_hdr = r#"{"streams":[{"codec_type":"video","codec_name":"hevc","width":1920,"height":1080,
          "side_data_list":[{"side_data_type":"SMPTE ST 2094"},{"side_data_type":"arib-std-b67"}]}]}"#;
        let mh = parse_video_meta(s_hdr);
        assert!(mh.hdr10plus);
        assert!(mh.hlg);
        assert!(!mh.dolby_vision);
        assert!(!mh.dolby_atmos);
        let s2 = r#"{"format":{"duration":"bad"},"streams":[{"codec_type":"video","codec_name":"h264","width":1920,"height":1080}]}"#;
        let m2 = parse_video_meta(s2);
        assert_eq!(m2.duration_ms, None);
        assert!(!m2.is_4k);
        assert!(!m2.has_subtitle);
        assert_eq!(m2.audio_codec, None);
        let zero = parse_video_meta(r#"{"format":{"duration":"0"},"streams":[]}"#);
        assert_eq!(zero.duration_ms, None);
        let first_no_codec = parse_video_meta(
            r#"{"streams":[
              {"codec_type":"video","width":800,"height":600},
              {"codec_type":"video","codec_name":"mjpeg","width":640,"height":360}
            ]}"#,
        );
        assert_eq!(first_no_codec.video_codec, None);
        assert_eq!(first_no_codec.width, Some(800));
        assert_eq!(first_no_codec.height, Some(600));
        let first_audio_no_codec = parse_video_meta(
            r#"{"streams":[
              {"codec_type":"audio","channels":2},
              {"codec_type":"audio","codec_name":"aac"}
            ]}"#,
        );
        assert_eq!(first_audio_no_codec.audio_codec, None);
        let second_audio_atmos = parse_video_meta(
            r#"{"streams":[
              {"codec_type":"audio","codec_name":"eac3"},
              {"codec_type":"audio","codec_name":"truehd","profile":"Dolby Atmos"}
            ]}"#,
        );
        assert!(!second_audio_atmos.dolby_atmos);
        assert_eq!(second_audio_atmos.audio_codec.as_deref(), Some("eac3"));
    }
}

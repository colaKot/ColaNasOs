//! ffmpeg / ffprobe 子进程封装：与 `sidecars/photo-ai/main.js` 的 `rawRgb` / `rawGray` / `probeSize`
//! 及 `ocr.js::rawRgb` / `decodeMany` 参数逐项一致（同一套 swscale 滤镜，输出逐字节一致）。
//!
//! `decode_many` 一次解码多路输出：侧车走额外 pipe fd（3/4/5…），Rust 改为把各路写到临时文件
//! （`-map [o_i] … -f rawvideo -pix_fmt rgb24 -y <tmp>`），仍是同一次解码、同一 filtergraph、同一
//! 输出字节；失败时由调用方退回逐路 `raw_rgb` / `raw_rgb_cover`。

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::AiError;
use crate::config;

/// Windows 下不弹黑窗口（对齐 `windowsHide: true`）。
fn no_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn tail_chars(s: &str, n: usize) -> String {
    let count = s.chars().count();
    if count <= n {
        s.to_string()
    } else {
        s.chars().skip(count - n).collect()
    }
}

/// `rawRgb`：等比缩放最长边到 `size`、pad 成 `size×size`（黑边），输出 RGB24 raw（恰 `size*size*3` 字节）。
pub fn raw_rgb(ffmpeg: &Path, src: &Path, size: u32) -> Result<Vec<u8>, AiError> {
    let filter = format!(
        "[0:v]scale={size}:{size}:force_original_aspect_ratio=decrease,pad={size}:{size}:(ow-iw)/2:(oh-ih)/2,format=rgb24[out]"
    );
    let mut args: Vec<OsString> = vec!["-hide_banner".into(), "-loglevel".into(), "error".into()];
    for a in config::hwaccel_args() {
        args.push(a.into());
    }
    for a in [
        "-i",
        src.to_string_lossy().as_ref(),
        "-filter_complex",
        &filter,
        "-map",
        "[out]",
        "-frames:v",
        "1",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgb24",
        "-",
    ] {
        args.push(a.into());
    }
    let mut cmd = Command::new(ffmpeg);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let out = no_window(&mut cmd).output()?;
    let expected = (size as usize) * (size as usize) * 3;
    if !out.status.success() || out.stdout.len() < expected {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(AiError::Ffmpeg {
            code: out.status.code(),
            detail: format!("raw failed: {}", tail_chars(&err, 200)),
        });
    }
    Ok(out.stdout[..expected].to_vec())
}

/// `rawGray`：area 缩放成 `w×h` 灰度 raw（9×8 dHash 用）。
pub fn raw_gray(ffmpeg: &Path, src: &Path, w: u32, h: u32) -> Result<Vec<u8>, AiError> {
    let filter = format!("[0:v]scale={w}:{h}:flags=area,format=gray[out]");
    let mut args: Vec<OsString> = vec!["-hide_banner".into(), "-loglevel".into(), "error".into()];
    for a in config::hwaccel_args() {
        args.push(a.into());
    }
    for a in [
        "-i",
        src.to_string_lossy().as_ref(),
        "-filter_complex",
        &filter,
        "-map",
        "[out]",
        "-frames:v",
        "1",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "gray",
        "-",
    ] {
        args.push(a.into());
    }
    let mut cmd = Command::new(ffmpeg);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let out = no_window(&mut cmd).output()?;
    let expected = (w as usize) * (h as usize);
    if !out.status.success() || out.stdout.len() < expected {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(AiError::Ffmpeg {
            code: out.status.code(),
            detail: format!("gray failed: {}", tail_chars(&err, 200)),
        });
    }
    Ok(out.stdout[..expected].to_vec())
}

/// `ocr.js::rawRgb(src, ffmpeg, w, h)`：`-vf scale=w:h` 直接缩放到指定尺寸，返回全部 stdout。
/// 注意：OCR 这条不走 `-filter_complex`、也不加硬解参数（与侧车 ocr.js 一致）。
pub fn raw_rgb_scaled(ffmpeg: &Path, src: &Path, w: u32, h: u32) -> Result<Vec<u8>, AiError> {
    let vf = format!("scale={w}:{h}");
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(src)
        .args([
            "-vf",
            &vf,
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let out = no_window(&mut cmd).output()?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(AiError::Ffmpeg {
            code: out.status.code(),
            detail: format!("raw failed: {}", tail_chars(&err, 200)),
        });
    }
    Ok(out.stdout)
}

/// `decodeMany` 单路任务描述（对照 `main.js::decodeMany(src, jobs)`）。
#[derive(Debug, Clone)]
pub struct DecodeJob {
    pub key: String,
    pub bytes: usize,
    pub filter: String,
}

static DECODE_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_dir_for_decode() -> PathBuf {
    let seq = DECODE_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "colanas-ai-dec-{}-{nanos}-{seq}",
        std::process::id()
    ))
}

/// 一次 ffmpeg 解码、多路输出（对齐侧车 `decodeMany`）。
///
/// filtergraph：`[0:v]split=N[s0][s1]…;[s_i]<filter>[o_i];…`，每路 `-map [o_i] -frames:v 1
/// -f rawvideo -pix_fmt rgb24 -y <临时文件>`；成功后按 `bytes` 截断读出并清理临时目录。
/// 任一失败/长度不足返回 Err（调用方按侧车同样语义回退逐路解码）。
pub fn decode_many(
    ffmpeg: &Path,
    src: &Path,
    jobs: &[DecodeJob],
) -> Result<HashMap<String, Vec<u8>>, AiError> {
    if jobs.is_empty() {
        return Ok(HashMap::new());
    }
    let n = jobs.len();
    let split: String = (0..n).map(|i| format!("[s{i}]")).collect();
    let chains: Vec<String> = jobs
        .iter()
        .enumerate()
        .map(|(i, j)| format!("[s{i}]{}[o{i}]", j.filter))
        .collect();
    let fc = format!("[0:v]split={n}{split};{}", chains.join(";"));
    let tmp_dir = temp_dir_for_decode();
    std::fs::create_dir_all(&tmp_dir)?;
    let files: Vec<PathBuf> = (0..n).map(|i| tmp_dir.join(format!("o{i}.rgb"))).collect();
    let mut args: Vec<OsString> = vec!["-hide_banner".into(), "-loglevel".into(), "error".into()];
    for a in config::hwaccel_args() {
        args.push(a.into());
    }
    args.push("-i".into());
    args.push(src.as_os_str().to_os_string());
    args.push("-filter_complex".into());
    args.push(fc.into());
    for (i, f) in files.iter().enumerate() {
        for a in [
            "-map".to_string(),
            format!("[o{i}]"),
            "-frames:v".to_string(),
            "1".to_string(),
            "-f".to_string(),
            "rawvideo".to_string(),
            "-pix_fmt".to_string(),
            "rgb24".to_string(),
            "-y".to_string(),
        ] {
            args.push(a.into());
        }
        args.push(f.as_os_str().to_os_string());
    }
    let mut cmd = Command::new(ffmpeg);
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let out = no_window(&mut cmd).output();
    let cleanup = || {
        let _ = std::fs::remove_dir_all(&tmp_dir);
    };
    let out = match out {
        Ok(o) => o,
        Err(e) => {
            cleanup();
            return Err(e.into());
        }
    };
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        cleanup();
        return Err(AiError::Ffmpeg {
            code: out.status.code(),
            detail: format!("multi raw failed: {}", tail_chars(&err, 200)),
        });
    }
    let mut result = HashMap::new();
    for (i, job) in jobs.iter().enumerate() {
        let data = match std::fs::read(&files[i]) {
            Ok(d) => d,
            Err(e) => {
                cleanup();
                return Err(e.into());
            }
        };
        if data.len() < job.bytes {
            cleanup();
            return Err(AiError::Model(format!(
                "ffmpeg multi raw short: {} {}<{}",
                job.key,
                data.len(),
                job.bytes
            )));
        }
        result.insert(job.key.clone(), data[..job.bytes].to_vec());
    }
    cleanup();
    Ok(result)
}

/// `probeSize`：`ffprobe -v error -select_streams v:0 -show_entries stream=width,height -of csv=p=0 src`。
/// 任何失败（含未装 ffprobe）返回 `None`，与侧车一致。
pub fn probe_size(ffprobe: &Path, src: &Path) -> Option<(u32, u32)> {
    let mut cmd = Command::new(ffprobe);
    cmd.args([
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_entries",
        "stream=width,height",
        "-of",
        "csv=p=0",
    ])
    .arg(src)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    let out = no_window(&mut cmd).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().next()?.trim();
    let mut it = line.split(',');
    let w: u32 = it.next()?.trim().parse().ok()?;
    let h: u32 = it.next()?.trim().parse().ok()?;
    if w == 0 || h == 0 { None } else { Some((w, h)) }
}

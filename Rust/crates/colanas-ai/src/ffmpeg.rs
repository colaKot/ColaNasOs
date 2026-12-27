//! ffmpeg / ffprobe 子进程封装：与 `sidecars/photo-ai/main.js` 的 `rawRgb` / `rawGray` / `probeSize`
//! 参数逐项一致（同一套 swscale 滤镜，输出逐字节一致）。
//!
//! 注：一次多路输出（`decodeMany`）是侧车的性能优化，不改变输出像素；
//! 这里先提供逐路解码，多路合并留待后续切片（语义相同）。

use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Stdio};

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

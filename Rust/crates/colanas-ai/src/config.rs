//! colanas-ai 公共配置：模型目录、ffmpeg/ffprobe 定位、执行器（EP）策略、检测输入尺度。
//!
//! 与 `sidecars/photo-ai/main.js` 逐项对齐：
//! - 模型根：`COLANAS_MODEL_DIR` 覆盖，默认 `<repo>/vendor/models`；
//! - ffmpeg：`COLANAS_FFMPEG` 覆盖，默认 `<repo>/vendor/ffmpeg[ /bin]/ffmpeg[.exe]`；
//! - EP：白名单 `dml/cuda/cpu`，**永不启用 webgpu**；默认 cpu；
//!   `COLANAS_PHOTO_AI_FORCE_CPU=1` 强制 cpu；`COLANAS_PHOTO_AI_GPU=1` 才放行白名单内已编译的加速 EP；
//! - 硬解：`COLANAS_PHOTO_AI_HWDEC`（默认空，不走硬解）。

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

/// 与侧车一致的 EP 白名单（顺序即优先级）。webgpu 永久排除。
pub const EP_ALLOW: &[&str] = &["dml", "cuda", "cpu"];

/// 当前构建实际编入的 EP（优先级 dml > cuda > cpu）：
/// - dml：`ort/directml`（Windows 默认编入）；
/// - cuda：`ort/cuda`（可选 feature）；
/// - cpu 永远可用，作为回落兜底。
#[cfg(all(feature = "dml", feature = "cuda"))]
const COMPILED_EPS: &[&str] = &["dml", "cuda", "cpu"];
#[cfg(all(feature = "dml", not(feature = "cuda")))]
const COMPILED_EPS: &[&str] = &["dml", "cpu"];
#[cfg(all(not(feature = "dml"), feature = "cuda"))]
const COMPILED_EPS: &[&str] = &["cuda", "cpu"];
#[cfg(not(any(feature = "dml", feature = "cuda")))]
const COMPILED_EPS: &[&str] = &["cpu"];

/// 当前构建编入的 EP 列表（诊断/测试用）。
pub fn compiled_eps() -> &'static [&'static str] {
    COMPILED_EPS
}

fn env_string(name: &str) -> Option<String> {
    match std::env::var(name) {
        Ok(v) if !v.is_empty() => Some(v),
        _ => None,
    }
}

/// 进程内内核调用方（photo AI 配置 `gpuPrefer`）的显式覆盖：
/// 0 = 跟随环境变量，1 = 强制 CPU，2 = 优先 GPU（仍只放行编译进来的 EP 白名单）。
static GPU_OVERRIDE: AtomicU8 = AtomicU8::new(0);
/// 一旦检测到上次 GPU 推理期间进程异常退出（例如 AMD 显卡 DirectML 驱动崩溃），
/// 本进程强制 CPU；下次启动由 logs/photo-ai-gpu.safe 继续保持，避免反复崩溃。
static GPU_SAFE_CPU: AtomicBool = AtomicBool::new(false);

pub fn enable_cpu_safe_mode() {
    GPU_SAFE_CPU.store(true, Ordering::SeqCst);
}

pub fn cpu_safe_mode() -> bool {
    GPU_SAFE_CPU.load(Ordering::SeqCst)
}

/// 对齐侧车 `bestEps()`：默认 `["cpu"]`；只有显式 `COLANAS_PHOTO_AI_GPU=1` 且未 `FORCE_CPU` 时才放行白名单内可用 EP。
pub fn best_eps() -> Vec<&'static str> {
    if GPU_SAFE_CPU.load(Ordering::SeqCst) {
        return vec!["cpu"];
    }
    let ov = GPU_OVERRIDE.load(Ordering::Relaxed);
    if ov == 1 {
        return vec!["cpu"];
    }
    if ov == 0 {
        if env_string("COLANAS_PHOTO_AI_FORCE_CPU").as_deref() == Some("1") {
            return vec!["cpu"];
        }
        if env_string("COLANAS_PHOTO_AI_GPU").as_deref() != Some("1") {
            return vec!["cpu"];
        }
    }
    let allowed: Vec<&'static str> = EP_ALLOW
        .iter()
        .copied()
        .filter(|e| COMPILED_EPS.contains(e))
        .collect();
    if allowed.is_empty() {
        vec!["cpu"]
    } else {
        allowed
    }
}

/// 内核态配置 `gpuPrefer` 覆盖（不改进程环境变量，避免并发 set_var 风险）。
pub fn set_gpu_preference(prefer_gpu: bool) {
    GPU_OVERRIDE.store(if prefer_gpu { 2 } else { 1 }, Ordering::Relaxed);
}

pub fn clear_gpu_preference() {
    GPU_OVERRIDE.store(0, Ordering::Relaxed);
}

/// 从可执行文件与当前工作目录逐级向上找仓库根（含 `vendor/models` 或 `vendor/ffmpeg` 的目录）。
fn repo_root() -> Option<PathBuf> {
    static ROOT: OnceLock<Option<PathBuf>> = OnceLock::new();
    ROOT.get_or_init(|| {
        let mut starts: Vec<PathBuf> = Vec::new();
        if let Ok(exe) = std::env::current_exe() {
            starts.push(exe);
        }
        if let Ok(cwd) = std::env::current_dir() {
            starts.push(cwd);
        }
        for start in starts {
            for anc in start.ancestors().skip(1) {
                if anc.join("vendor").join("models").is_dir()
                    || anc.join("vendor").join("ffmpeg").is_dir()
                {
                    return Some(anc.to_path_buf());
                }
            }
        }
        None
    })
    .clone()
}

/// 模型根目录：`COLANAS_MODEL_DIR` 优先，其次 `<repo>/vendor/models`。
pub fn model_root() -> PathBuf {
    if let Some(v) = env_string("COLANAS_MODEL_DIR") {
        return PathBuf::from(v);
    }
    match repo_root() {
        Some(r) => r.join("vendor").join("models"),
        None => PathBuf::from("vendor").join("models"),
    }
}

fn exe_name(stem: &str) -> String {
    if cfg!(windows) {
        format!("{stem}.exe")
    } else {
        stem.to_string()
    }
}

/// 对齐侧车 `findFfmpeg()`。
pub fn find_ffmpeg() -> Option<PathBuf> {
    let exe = exe_name("ffmpeg");
    if let Some(env) = env_string("COLANAS_FFMPEG") {
        let p = PathBuf::from(env);
        if p.is_file() {
            return Some(p);
        }
    }
    let root = repo_root()?;
    [
        root.join("vendor").join("ffmpeg").join(&exe),
        root.join("vendor").join("ffmpeg").join("bin").join(&exe),
    ]
    .into_iter()
    .find(|c| c.is_file())
}

/// 对齐侧车 `findFfprobe()`：先找 ffmpeg 同目录，再找仓库 vendor 目录。
pub fn find_ffprobe() -> Option<PathBuf> {
    let exe = exe_name("ffprobe");
    if let Some(ff) = find_ffmpeg()
        && let Some(dir) = ff.parent()
    {
        let sibling = dir.join(&exe);
        if sibling.is_file() {
            return Some(sibling);
        }
    }
    let root = repo_root()?;
    [
        root.join("vendor").join("ffmpeg").join(&exe),
        root.join("vendor").join("ffmpeg").join("bin").join(&exe),
    ]
    .into_iter()
    .find(|c| c.is_file())
}

/// 硬解参数前缀（对齐 `HWACCEL_ARGS`）：只加在 `-i` 之前，不设 `-hwaccel_output_format`。
pub fn hwaccel_args() -> Vec<String> {
    match env_string("COLANAS_PHOTO_AI_HWDEC") {
        Some(v) => vec!["-hwaccel".to_string(), v],
        None => Vec::new(),
    }
}

/// 检测输入边长：跟随原图，最长边向上取 32 的倍数，夹在 [256, 960]（对齐 `detectSize`）。
pub fn detect_size(ow: u32, oh: u32) -> u32 {
    let max_side = ow.max(oh);
    let bumped = max_side.div_ceil(32) * 32;
    bumped.clamp(256, 960)
}

/// 等比缩放 + 居中 pad 的仿射参数（对齐 `affineOf` 与 ffmpeg 滤镜 `force_original_aspect_ratio=decrease` + `pad=(ow-iw)/2`）。
/// 全部用 f64 保存：JS 的 `Math.min/Math.round/Math.floor` 都是 double 运算，
/// 用 f32 会让个别坐标在 `.5` 边界上差 1px（实测 video.png 人脸框宽 140 vs 139）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Affine {
    pub scale: f64,
    pub pad_x: f64,
    pub pad_y: f64,
}

pub fn affine_of(ow: u32, oh: u32, target: u32) -> Affine {
    let (ow_f, oh_f, t_f) = (ow as f64, oh as f64, target as f64);
    let scale = 1.0_f64.min(t_f / ow_f).min(t_f / oh_f);
    let new_w = ((ow_f * scale).round() as i64).max(1);
    let new_h = ((oh_f * scale).round() as i64).max(1);
    let pad_x = (((target as i64 - new_w) as f64) / 2.0).floor();
    let pad_y = (((target as i64 - new_h) as f64) / 2.0).floor();
    Affine {
        scale,
        pad_x,
        pad_y,
    }
}

/// onnxruntime 动态库名（随平台）。
fn ort_dylib_name() -> &'static str {
    if cfg!(windows) {
        "onnxruntime.dll"
    } else if cfg!(target_os = "macos") {
        "libonnxruntime.dylib"
    } else {
        "libonnxruntime.so"
    }
}

/// 找 onnxruntime 1.20 动态库（计划书 §5.8：运行时对齐 onnxruntime-node 1.20.0）：
/// 1. `COLANAS_ORT_DYLIB` 显式覆盖；
/// 2. 可执行文件同目录（安装包形态）；
/// 3. 仓库内 `node_modules/onnxruntime-node/bin/napi-v3/<平台>/<架构>/`（开发态，先换 napi-v3 不变）；
/// 4. 仓库 `vendor/onnxruntime/`（如后续单独分发）。
pub fn find_ort_dylib() -> Option<PathBuf> {
    let name = ort_dylib_name();
    if let Some(v) = env_string("COLANAS_ORT_DYLIB") {
        let p = PathBuf::from(v);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let p = dir.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    let (plat, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    let (plat_dir, arch_dir) = match plat {
        "windows" => ("win32", "x64"),
        "macos" => ("darwin", if arch == "aarch64" { "arm64" } else { "x64" }),
        _ => ("linux", if arch == "aarch64" { "arm64" } else { "x64" }),
    };
    let mut starts: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        starts.push(exe);
    }
    if let Ok(cwd) = std::env::current_dir() {
        starts.push(cwd);
    }
    for start in starts {
        for anc in start.ancestors().skip(1) {
            let cand = anc
                .join("node_modules")
                .join("onnxruntime-node")
                .join("bin")
                .join("napi-v3")
                .join(plat_dir)
                .join(arch_dir)
                .join(name);
            if cand.is_file() {
                return Some(cand);
            }
            let cand2 = anc.join("vendor").join("onnxruntime").join(name);
            if cand2.is_file() {
                return Some(cand2);
            }
        }
    }
    None
}

/// 路径是否存在（供调用方给出与侧车一致的错误码）。
pub fn exists(p: &Path) -> bool {
    p.exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ep_allow_matches_sidecar_priority() {
        assert_eq!(EP_ALLOW, &["dml", "cuda", "cpu"]);
    }

    #[test]
    fn compiled_eps_contains_cpu_and_compiled_features() {
        let eps = compiled_eps();
        assert_eq!(eps.last(), Some(&"cpu"));
        #[cfg(feature = "dml")]
        assert!(eps.contains(&"dml"));
        #[cfg(feature = "cuda")]
        assert!(eps.contains(&"cuda"));
        #[cfg(not(feature = "dml"))]
        assert!(!eps.contains(&"dml"));
        #[cfg(not(feature = "cuda"))]
        assert!(!eps.contains(&"cuda"));
    }
}

//! 本地模型路径解析（对齐 `kernel/llm/paths.ts` 与 `kernel/tts/paths.ts`）。

use std::path::{Path, PathBuf};
use std::sync::RwLock;

fn platform_tag() -> String {
    let os = if cfg!(target_os = "windows") {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else if cfg!(target_arch = "x86_64") {
        "x64"
    } else {
        "unknown"
    };
    format!("{os}-{arch}")
}

fn resources_dir() -> Option<String> {
    std::env::var("COLANAS_RESOURCES_DIR")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn exe_ancestors() -> Vec<String> {
    let mut out = Vec::new();
    let Ok(exe) = std::env::current_exe() else {
        return out;
    };
    let mut cur = exe.parent().map(|p| p.to_path_buf());
    for _ in 0..7 {
        let Some(p) = cur else { break };
        out.push(p.to_string_lossy().to_string());
        cur = p.parent().map(|x| x.to_path_buf());
    }
    out
}

fn base_roots(data_dir: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |p: String| {
        if !p.is_empty() && !out.contains(&p) {
            out.push(p);
        }
    };
    if let Some(home) = TTS_HOME.read().ok().and_then(|g| g.clone()) {
        push(home);
    }
    if let Ok(env) = std::env::var("COLANAS_TTS_HOME") {
        let t = env.trim().to_string();
        if !t.is_empty() {
            push(t);
        }
    }
    if let Some(res) = resources_dir() {
        push(res);
    }
    if let Some(d) = data_dir.filter(|s| !s.is_empty()) {
        push(d.to_string());
    }
    if let Ok(cwd) = std::env::current_dir() {
        push(cwd.to_string_lossy().to_string());
    }
    for a in exe_ancestors() {
        push(a);
    }
    // 旧版 TS 内核的数据目录里可能已有下载好的语音 / 翻译模型；
    // 放在当前目录候选之后，作为只读兜底，避免升级后再下一遍 1.4GB / 1.1GB。
    for legacy in legacy_roots() {
        push(legacy);
    }
    out
}

fn appdata_base() -> Option<PathBuf> {
    if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join("Library").join("Application Support"))
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share"))
            })
    }
}

fn legacy_roots_for(base: Option<PathBuf>) -> Vec<String> {
    let Some(base) = base else {
        return Vec::new();
    };
    let legacy = base.join("colanas_os_server");
    vec![
        legacy.to_string_lossy().to_string(),
        legacy.join("tts").to_string_lossy().to_string(),
    ]
}

fn legacy_roots() -> Vec<String> {
    let env = env_trim("COLANAS_LEGACY_DATA_DIR");
    if !env.is_empty() {
        return legacy_roots_for(Some(PathBuf::from(env)));
    }
    legacy_roots_for(appdata_base())
}

fn first_file(cands: &[PathBuf]) -> Option<String> {
    for p in cands {
        if std::fs::metadata(p).map(|m| m.is_file()).unwrap_or(false) {
            return Some(p.to_string_lossy().to_string());
        }
    }
    None
}

fn first_dir(cands: &[PathBuf]) -> Option<String> {
    for p in cands {
        if std::fs::metadata(p).map(|m| m.is_dir()).unwrap_or(false) {
            return Some(p.to_string_lossy().to_string());
        }
    }
    None
}

fn env_trim(key: &str) -> String {
    std::env::var(key)
        .ok()
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn bin_name(base: &str) -> String {
    if cfg!(target_os = "windows") {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

#[derive(Debug, Clone, Default)]
pub struct LlmPaths {
    pub bin: Option<String>,
    pub model_dir: Option<String>,
    pub model: Option<String>,
}

fn llm_bin_path() -> Option<String> {
    let env = env_trim("COLANAS_LLM_BIN");
    if !env.is_empty() {
        return first_file(&[PathBuf::from(env)]);
    }
    let tag = platform_tag();
    let name = bin_name("llama-server");
    let mut cands = Vec::new();
    for root in base_roots(None) {
        let r = Path::new(&root);
        cands.push(r.join("llama").join(&tag).join(&name));
        cands.push(r.join("llama").join(&name));
        cands.push(r.join("vendor").join("llama").join(&tag).join(&name));
    }
    first_file(&cands)
}

fn llm_model_dir(data_dir: Option<&str>) -> Option<String> {
    let env = env_trim("COLANAS_MT_DIR");
    if !env.is_empty() {
        return first_dir(&[PathBuf::from(env)]);
    }
    let mut cands = Vec::new();
    for root in base_roots(data_dir) {
        let r = Path::new(&root);
        cands.push(r.join("models").join("mt"));
        cands.push(r.join("vendor").join("models").join("mt"));
    }
    first_dir(&cands)
}

pub(crate) fn pick_gguf(dir: &str) -> Option<String> {
    let names = std::fs::read_dir(dir).ok()?;
    let mut hits: Vec<String> = names
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.to_lowercase().ends_with(".gguf"))
        .collect();
    let score = |n: &str| -> i32 {
        let l = n.to_lowercase();
        let tier = if l.contains("1.7b") {
            0
        } else if l.contains("0.6b") {
            1
        } else {
            2
        };
        let quant = if l.contains("q4_k_m") {
            0
        } else if l.contains("q5_k_m") {
            1
        } else if l.contains("q4_k_s") {
            2
        } else if l.contains("q8_0") {
            3
        } else {
            4
        };
        tier * 10 + quant
    };
    hits.sort_by_key(|n| score(n));
    if hits.is_empty() {
        return None;
    }
    let mut p = PathBuf::from(dir);
    p.push(&hits[0]);
    Some(p.to_string_lossy().to_string())
}

pub fn resolve_llm_paths(data_dir: Option<&str>) -> LlmPaths {
    let model_dir = llm_model_dir(data_dir);
    let model = model_dir.as_deref().and_then(pick_gguf);
    LlmPaths {
        bin: llm_bin_path(),
        model_dir,
        model,
    }
}

// ---------------------------------------------------------------- TTS paths

static TTS_HOME: RwLock<Option<String>> = RwLock::new(None);

pub fn set_tts_home(dir: &str) {
    if let Ok(mut g) = TTS_HOME.write() {
        *g = Some(dir.to_string());
    }
}

#[derive(Debug, Clone, Default)]
pub struct TtsPaths {
    pub bin: Option<String>,
    pub model_dir: Option<String>,
    pub model: Option<String>,
    pub mmproj: Option<String>,
    pub voices_dir: Option<String>,
    pub ffmpeg: Option<String>,
}

fn tts_bin_path() -> Option<String> {
    let env = env_trim("COLANAS_TTS_BIN");
    if !env.is_empty() {
        return first_file(&[PathBuf::from(env)]);
    }
    let tag = platform_tag();
    let name = bin_name("llama-tts");
    let mut cands = Vec::new();
    for root in base_roots(None) {
        let r = Path::new(&root);
        cands.push(r.join("llama").join(&tag).join(&name));
        cands.push(r.join("llama").join(&name));
        cands.push(r.join("vendor").join("llama").join(&tag).join(&name));
    }
    first_file(&cands)
}

fn tts_model_dir() -> Option<String> {
    let env = env_trim("COLANAS_TTS_MODEL_DIR");
    if !env.is_empty() {
        return first_dir(&[PathBuf::from(env)]);
    }
    let mut cands = Vec::new();
    for root in base_roots(None) {
        let r = Path::new(&root);
        cands.push(r.join("models").join("qwen3-tts"));
        cands.push(r.join("vendor").join("models").join("qwen3-tts"));
    }
    first_dir(&cands)
}

fn pick_tts_gguf(dir: &str, prefix: &str, exclude: Option<&str>) -> Option<String> {
    let names = std::fs::read_dir(dir).ok()?;
    let pl = prefix.to_lowercase();
    let mut hits: Vec<String> = names
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| {
            let l = n.to_lowercase();
            l.ends_with(".gguf")
                && l.starts_with(&pl)
                && !exclude.map(|x| n.contains(x)).unwrap_or(false)
        })
        .collect();
    let score = |n: &str| -> i32 {
        let l = n.to_lowercase();
        if l.contains("q4_k_m") {
            0
        } else if l.contains("q5_k_m") {
            1
        } else if l.contains("q4_k_s") {
            2
        } else if l.contains("q8_0") {
            3
        } else {
            4
        }
    };
    hits.sort_by_key(|n| score(n));
    if hits.is_empty() {
        return None;
    }
    let mut p = PathBuf::from(dir);
    p.push(&hits[0]);
    Some(p.to_string_lossy().to_string())
}

fn builtin_voices_dir() -> Option<String> {
    let env = env_trim("COLANAS_TTS_VOICES_DIR");
    if !env.is_empty() {
        return first_dir(&[PathBuf::from(env)]);
    }
    let mut cands = Vec::new();
    for root in base_roots(None) {
        let r = Path::new(&root);
        cands.push(r.join("voices"));
        cands.push(r.join("vendor").join("voices"));
    }
    first_dir(&cands)
}

fn ffmpeg_path() -> Option<String> {
    let env = env_trim("COLANAS_FFMPEG");
    if !env.is_empty() && Path::new(&env).exists() {
        return Some(env);
    }
    let name = bin_name("ffmpeg");
    let mut cands = Vec::new();
    for root in base_roots(None) {
        let r = Path::new(&root);
        cands.push(r.join("ffmpeg").join(&name));
        cands.push(r.join("ffmpeg").join("bin").join(&name));
        cands.push(r.join("vendor").join("ffmpeg").join(&name));
        cands.push(r.join("vendor").join("ffmpeg").join("bin").join(&name));
    }
    if let Some(hit) = first_file(&cands) {
        return Some(hit);
    }
    Some(name)
}

pub fn resolve_tts_paths() -> TtsPaths {
    let model_dir = tts_model_dir();
    let model = model_dir
        .as_deref()
        .and_then(|d| pick_tts_gguf(d, "Qwen3-TTS", Some("mmproj")));
    let mmproj = model_dir
        .as_deref()
        .and_then(|d| pick_tts_gguf(d, "mmproj", None));
    TtsPaths {
        bin: tts_bin_path(),
        model_dir,
        model,
        mmproj,
        voices_dir: builtin_voices_dir(),
        ffmpeg: ffmpeg_path(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_roots_include_ts_data_dir_and_tts_home() {
        let base = PathBuf::from("base_root");
        let legacy = base.join("colanas_os_server");
        assert_eq!(
            legacy_roots_for(Some(base)),
            vec![
                legacy.to_string_lossy().to_string(),
                legacy.join("tts").to_string_lossy().to_string(),
            ]
        );
        assert!(legacy_roots_for(None).is_empty());
    }
}

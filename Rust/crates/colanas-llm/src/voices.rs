//! 参考音色库（对齐 `kernel/tts/voices.ts`）。

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

pub const MAX_VOICE_BYTES: usize = 12 * 1024 * 1024;
const VOICE_EXT: &str = ".wav";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TtsVoice {
    pub id: String,
    pub gender: String,
    pub builtin: bool,
    pub label: String,
}

pub fn default_voice_id() -> String {
    "default".to_string()
}

fn safe_id(raw: &str) -> String {
    let mut s: String = raw
        .chars()
        .map(|c| {
            if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
                || c.is_whitespace()
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    if s.to_lowercase().ends_with(VOICE_EXT) {
        s.truncate(s.len() - 4);
    }
    s.chars().take(40).collect()
}

fn list_dir(dir: Option<&str>) -> Vec<String> {
    let Some(dir) = dir else {
        return Vec::new();
    };
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<String> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.to_lowercase().ends_with(VOICE_EXT))
        .collect();
    out.sort();
    out
}

fn builtin_gender(id: &str) -> &'static str {
    match id {
        "default" | "warm" => "female",
        "deep" => "male",
        _ => "unknown",
    }
}

pub fn list_voices(builtin_dir: Option<&str>, user_dir: Option<&str>) -> Vec<TtsVoice> {
    let mut out: Vec<TtsVoice> = Vec::new();
    for name in list_dir(builtin_dir) {
        let id = safe_id(&name);
        out.push(TtsVoice {
            gender: builtin_gender(&id).to_string(),
            id,
            builtin: true,
            label: String::new(),
        });
    }
    let builtin_ids: Vec<String> = out.iter().map(|v| v.id.clone()).collect();
    for name in list_dir(user_dir) {
        let id = safe_id(&name);
        let final_id = if builtin_ids.contains(&id) {
            format!("u_{id}")
        } else {
            id.clone()
        };
        out.push(TtsVoice {
            id: final_id,
            gender: "unknown".to_string(),
            builtin: false,
            label: id,
        });
    }
    out
}

pub fn resolve_voice(
    builtin_dir: Option<&str>,
    user_dir: Option<&str>,
    id: &str,
) -> Option<(TtsVoice, String)> {
    let want = safe_id(id);
    if want.is_empty() {
        return None;
    }
    for v in list_voices(builtin_dir, user_dir) {
        if v.id != want {
            continue;
        }
        let file = if v.builtin {
            Path::new(builtin_dir?)
                .join(format!("{}{}", v.id, VOICE_EXT))
                .to_string_lossy()
                .to_string()
        } else {
            let base = v.id.strip_prefix("u_").unwrap_or(&v.id);
            Path::new(user_dir?)
                .join(format!("{}{}", base, VOICE_EXT))
                .to_string_lossy()
                .to_string()
        };
        if Path::new(&file).exists() {
            return Some((v, file));
        }
    }
    None
}

fn run_ffmpeg(ffmpeg: &str, args: &[String]) -> Result<(), String> {
    let out = std::process::Command::new(ffmpeg)
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let tail: String = stderr
            .chars()
            .rev()
            .take(400)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        Err(format!(
            "ffmpeg 失败（{}）：{}",
            out.status.code().unwrap_or(-1),
            tail
        ))
    }
}

pub fn save_user_voice(
    ffmpeg: &str,
    user_dir: &str,
    raw_name: &str,
    input_path: &str,
) -> Result<TtsVoice, String> {
    let id = safe_id(raw_name);
    if id.is_empty() {
        return Err("音色名不合法".to_string());
    }
    std::fs::create_dir_all(user_dir).map_err(|e| e.to_string())?;
    let dst = PathBuf::from(user_dir).join(format!("{id}{VOICE_EXT}"));
    let dst_s = dst.to_string_lossy().to_string();
    let args: Vec<String> = vec![
        "-y",
        "-loglevel",
        "error",
        "-i",
        input_path,
        "-t",
        "30",
        "-ar",
        "24000",
        "-ac",
        "1",
        "-c:a",
        "pcm_s16le",
        &dst_s,
    ]
    .into_iter()
    .map(String::from)
    .collect();
    run_ffmpeg(ffmpeg, &args)?;
    let size = std::fs::metadata(&dst).map(|m| m.len()).unwrap_or(0);
    if size < 8 * 1024 {
        let _ = std::fs::remove_file(&dst);
        return Err("参考音太短（至少 2 秒），模型学不到音色".to_string());
    }
    Ok(TtsVoice {
        id: id.clone(),
        gender: "unknown".to_string(),
        builtin: false,
        label: id,
    })
}

pub fn remove_user_voice(user_dir: &str, id: &str) -> bool {
    let clean = safe_id(id);
    let base = clean.strip_prefix("u_").unwrap_or(&clean);
    let file = Path::new(user_dir).join(format!("{base}{VOICE_EXT}"));
    if !file.exists() {
        return false;
    }
    std::fs::remove_file(file).is_ok()
}

pub fn voice_json(v: &TtsVoice) -> Value {
    json!({
        "id": v.id,
        "gender": v.gender,
        "builtin": v.builtin,
        "label": v.label,
    })
}

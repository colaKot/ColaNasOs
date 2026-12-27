//! 音频按需转码（迁移自 `src/modules/music/transcode.ts`）。
//!
//! 浏览器不认 APE / WMA / ALAC / AIFF 等格式：Web 端请求 `format=auto` 时按扩展名 / codec
//! 判断是否需要转码并缓存（无损源 → FLAC，其余 → AAC m4a），再交给 Range 下载接口。

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use colanas_core::cache_stats::CacheStats;
use colanas_media::MediaBridge;
use sha1::{Digest, Sha1};
use tokio::sync::Semaphore;

use super::ffmpeg::extension_of;

const WEB_UNSAFE_EXTENSIONS: &[&str] = &["ape", "wma", "aiff", "aif", "alac"];
const WEB_UNSAFE_CODECS: &[&str] = &[
    "ape",
    "wmalossless",
    "wmav1",
    "wmav2",
    "wmapro",
    "alac",
    "tta",
    "wavpack",
    "pcm_s16be",
    "pcm_s24be",
    "pcm_s32be",
    "dsd_lsbf",
    "dsd_msbf",
    "ac3",
    "eac3",
    "dts",
    "truehd",
];

/// 无损来源：转 FLAC 而不是 AAC
const LOSSLESS_EXTENSIONS: &[&str] = &["ape", "alac", "aiff", "aif", "tta", "wv", "tak", "shn"];
const LOSSLESS_CODECS: &[&str] = &[
    "ape",
    "alac",
    "wmalossless",
    "tta",
    "wavpack",
    "pcm_s16be",
    "pcm_s24be",
    "pcm_s32be",
    "dsd_lsbf",
    "dsd_msbf",
];

/// 是否需要为 Web 端转码
pub fn needs_audio_transcode(rel_path: &str, codec: Option<&str>) -> bool {
    if WEB_UNSAFE_EXTENSIONS.contains(&extension_of(rel_path).as_str()) {
        return true;
    }
    let codec = codec.unwrap_or("").to_lowercase();
    !codec.is_empty() && WEB_UNSAFE_CODECS.contains(&codec.as_str())
}

/// Web 端转码是否应输出无损 FLAC
pub fn prefers_lossless_transcode(rel_path: &str, codec: Option<&str>) -> bool {
    if LOSSLESS_EXTENSIONS.contains(&extension_of(rel_path).as_str()) {
        return true;
    }
    let codec = codec.unwrap_or("").to_lowercase();
    !codec.is_empty() && LOSSLESS_CODECS.contains(&codec.as_str())
}

/// `transcode.ts#transcodeCacheKey`：sha1(`${rel_path}:${mtime}:audio`) 前 32 位 hex
pub fn transcode_cache_key(rel_path: &str, mtime: i64) -> String {
    let mut h = Sha1::new();
    h.update(format!("{rel_path}:{mtime}:audio").as_bytes());
    let hex = hex_encode(&h.finalize());
    hex[..32].to_string()
}

pub fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// `transcode.ts#transcodeCacheDir`
pub fn transcode_cache_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("music-transcode")
}

static TRANSCODE_SLOT: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(2));
const MAX_CACHE_FILES: usize = 300;

async fn prune(dir: &Path) {
    let Ok(mut rd) = tokio::fs::read_dir(dir).await else {
        return;
    };
    let mut names: Vec<(PathBuf, std::time::SystemTime)> = Vec::new();
    while let Ok(Some(ent)) = rd.next_entry().await {
        let name = ent.file_name().to_string_lossy().to_string();
        if !(name.ends_with(".m4a") || name.ends_with(".flac")) {
            continue;
        }
        let path = ent.path();
        let mt = tokio::fs::metadata(&path)
            .await
            .and_then(|m| m.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        names.push((path, mt));
    }
    if names.len() <= MAX_CACHE_FILES {
        return;
    }
    names.sort_by_key(|a| a.1);
    let overflow = names.len() - MAX_CACHE_FILES;
    for (p, _) in names.into_iter().take(overflow) {
        let _ = tokio::fs::remove_file(p).await;
    }
}

/// `transcode.ts#ensureTranscoded`：返回缓存文件绝对路径；ffmpeg 不可用或失败返回 None
pub async fn ensure_transcoded(
    cache: &CacheStats,
    data_dir: &Path,
    src: &str,
    rel_path: &str,
    mtime: i64,
    codec: Option<&str>,
) -> Option<String> {
    let dir = transcode_cache_dir(data_dir);
    let _ = tokio::fs::create_dir_all(&dir).await;
    if let Some(dir_s) = dir.to_str() {
        crate::files::fs_root::register_extra_root(dir_s);
    }

    let lossless = prefers_lossless_transcode(rel_path, codec);
    let out = dir.join(format!(
        "{}.{}",
        transcode_cache_key(rel_path, mtime),
        if lossless { "flac" } else { "m4a" }
    ));
    let out_s = out.to_string_lossy().to_string();
    if let Ok(st) = tokio::fs::metadata(&out).await
        && st.len() > 0
    {
        cache.record("music.transcode", true);
        return Some(out_s);
    }

    cache.record("music.transcode", false);
    let ok = {
        let _permit = TRANSCODE_SLOT.acquire().await;
        let bridge = MediaBridge::new();
        let res = if lossless {
            bridge
                .transcode(
                    src,
                    &out_s,
                    "audio",
                    Some(serde_json::json!({"mode": "audio", "format": "flac"})),
                )
                .await
        } else {
            bridge.transcode(src, &out_s, "audio", None).await
        };
        match res {
            Ok(_) => matches!(tokio::fs::metadata(&out).await, Ok(st) if st.len() > 0),
            Err(_) => {
                let _ = tokio::fs::remove_file(&out).await;
                false
            }
        }
    };
    if !ok {
        return None;
    }
    prune(&dir).await;
    Some(out_s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcode_decision_by_extension_and_codec() {
        assert!(needs_audio_transcode("a/b.ape", None));
        assert!(needs_audio_transcode("a/b.mp3", Some("WMALOSSLESS")));
        assert!(!needs_audio_transcode("a/b.mp3", Some("mp3")));
        assert!(!needs_audio_transcode("a/b.flac", None));
        assert!(prefers_lossless_transcode("a/b.APE", None));
        assert!(prefers_lossless_transcode("a/b.m4a", Some("alac")));
        assert!(!prefers_lossless_transcode("a/b.wma", Some("wmav2")));
    }

    #[test]
    fn cache_key_is_sha1_prefix_32() {
        let k = transcode_cache_key("a/b.ape", 123);
        assert_eq!(k.len(), 32);
        assert_eq!(k, transcode_cache_key("a/b.ape", 123));
        assert_ne!(k, transcode_cache_key("a/b.ape", 124));
    }
}

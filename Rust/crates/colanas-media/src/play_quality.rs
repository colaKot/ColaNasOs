//! 画质档位表（`include_str!` 搬运 `sidecars/media/play-quality.generated.json`）。

use std::collections::HashMap;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

const RAW: &str = include_str!("../../../../sidecars/media/play-quality.generated.json");

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetRow {
    pub key: String,
    pub label: String,
    pub height: i64,
    #[serde(default)]
    pub copy: bool,
    pub video_bitrate_kbps: i64,
    #[serde(default)]
    pub bitrates: HashMap<String, i64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodecRow {
    pub key: String,
    pub label: String,
    pub container: String,
    #[serde(default)]
    pub bitrate_factor: f64,
    #[serde(default)]
    pub selectable: bool,
    #[serde(default)]
    pub transcode: bool,
    #[serde(default)]
    pub note: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayQuality {
    pub default_preset: String,
    pub default_codec: String,
    pub audio_bitrate_kbps: i64,
    pub presets: Vec<PresetRow>,
    pub codecs: Vec<CodecRow>,
}

pub static PLAY_QUALITY: LazyLock<PlayQuality> =
    LazyLock::new(|| serde_json::from_str(RAW).expect("valid play-quality.generated.json"));

impl PlayQuality {
    /// `PLAY_QUALITY.presets.find(key) || default || presets[0]`
    pub fn preset_row(&self, key: &str) -> &PresetRow {
        self.presets
            .iter()
            .find(|p| p.key == key)
            .or_else(|| self.presets.iter().find(|p| p.key == self.default_preset))
            .unwrap_or(&self.presets[0])
    }

    pub fn codec_row(&self, key: &str) -> Option<&CodecRow> {
        self.codecs.iter().find(|c| c.key == key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_shape() {
        let q = &*PLAY_QUALITY;
        assert_eq!(q.default_preset, "1080p_3m");
        assert_eq!(q.default_codec, "h265");
        assert_eq!(q.audio_bitrate_kbps, 128);
        assert_eq!(q.presets.len(), 14);
        assert_eq!(q.codecs.len(), 3);
        assert!(q.preset_row("original").copy);
        assert_eq!(q.preset_row("missing").key, "1080p_3m");
        assert_eq!(q.codec_row("h265").unwrap().container, "fmp4");
        assert!(q.codec_row("h264").is_some());
        assert!(q.codec_row("av1").is_some());
        assert!(q.codec_row("vp9").is_none());
    }
}

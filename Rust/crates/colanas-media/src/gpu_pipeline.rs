//! 硬件转码链路决策（逐语义迁移 `sidecars/media/gpu-pipeline.js`）。
//!
//! 纯函数：按硬件编码器厂商与 ffmpeg 能力（`-hwaccels` / `-filters`）决定解码/滤镜链：
//! 硬件零拷贝 → 普通硬解 → CPU 软解（含 tonemap / libplacebo 回退）。

use crate::source_probe::SourceInfo;

pub const TONEMAP_CHAIN: &[&str] = &[
    "zscale=t=linear:npl=100",
    "format=gbrpf32le",
    "tonemap=tonemap=hable:desat=0",
    "zscale=p=bt709:t=bt709:m=bt709:r=tv",
    "format=yuv420p",
];

pub const PQ_MARK: &str =
    "setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc:range=pc";

#[derive(Clone, Debug, PartialEq)]
pub struct DecodePlan {
    pub decoder: String,
    pub vendor: String,
    pub pipeline: String,
    pub input_args: Vec<String>,
    pub gpu: bool,
}

pub fn cpu_plan() -> DecodePlan {
    DecodePlan {
        decoder: "cpu".into(),
        vendor: "cpu".into(),
        pipeline: "cpu".into(),
        input_args: Vec::new(),
        gpu: false,
    }
}

#[derive(Clone, Debug)]
pub struct PipelineCtx {
    pub platform: String,
    pub hwaccels: String,
    pub filters: String,
    pub encoder: String,
    pub prefer: String,
    pub copy_video: bool,
    pub subtitle_filter: String,
    pub hdr_to_sdr: bool,
    pub height: u32,
    pub source: SourceInfo,
    pub tail_parts: Vec<String>,
}

impl PipelineCtx {
    pub fn default_platform() -> String {
        if cfg!(target_os = "windows") {
            "win32".to_string()
        } else {
            std::env::consts::OS.to_string()
        }
    }
}

pub fn has_cap(text: &str, name: &str) -> bool {
    text.to_lowercase().contains(&name.to_lowercase())
}

pub fn vendor_of(encoder: &str) -> &'static str {
    if encoder.ends_with("_amf") {
        "amd"
    } else if encoder.ends_with("_nvenc") {
        "nvidia"
    } else if encoder.ends_with("_qsv") {
        "intel"
    } else {
        "cpu"
    }
}

pub fn is_hardware_encoder_initialization_failure(message: &str) -> bool {
    let m = message.to_lowercase();
    m.contains("could not open encoder before eof")
        || m.contains("error while opening encoder")
        || m.contains("error initializing output stream")
}

fn size_expr(ctx: &PipelineCtx) -> (&'static str, String) {
    if ctx.height > 0 {
        ("-2", ctx.height.to_string())
    } else {
        ("iw", "ih".to_string())
    }
}

pub fn cpu_tonemap_usable(ctx: &PipelineCtx) -> bool {
    ctx.source.has_hdr_meta && ctx.source.dv_profile == 0
}

pub fn placebo_filter(ctx: &PipelineCtx, tonemap_on: bool) -> String {
    let tail = ctx.tail_parts.join(",");
    if !(tonemap_on && ctx.hdr_to_sdr) {
        return tail;
    }
    let (w, h) = size_expr(ctx);
    let mut parts: Vec<String> = vec![
        PQ_MARK.to_string(),
        format!(
            "libplacebo=w={w}:h={h}:format=yuv420p:color_primaries=bt709:color_trc=bt709:colorspace=bt709:tonemapping=5"
        ),
    ];
    if !ctx.subtitle_filter.is_empty() {
        parts.push(ctx.subtitle_filter.clone());
    }
    parts.push("format=yuv420p".to_string());
    parts.join(",")
}

pub fn cpu_filter(ctx: &PipelineCtx, tonemap_on: bool) -> String {
    let tail = ctx.tail_parts.clone();
    if tonemap_on && ctx.hdr_to_sdr {
        if cpu_tonemap_usable(ctx) {
            let mut parts: Vec<String> = TONEMAP_CHAIN.iter().map(|s| s.to_string()).collect();
            parts.extend(tail);
            return parts.join(",");
        }
        if has_cap(&ctx.filters, "libplacebo") {
            return placebo_filter(ctx, true);
        }
        let mut parts: Vec<String> = vec![PQ_MARK.to_string()];
        parts.extend(TONEMAP_CHAIN.iter().map(|s| s.to_string()));
        parts.extend(tail);
        return parts.join(",");
    }
    tail.join(",")
}

pub fn gpu_filter(ctx: &PipelineCtx, tonemap_on: bool) -> String {
    let v = vendor_of(&ctx.encoder);
    let (w, h) = size_expr(ctx);
    let hdr = tonemap_on && ctx.hdr_to_sdr;
    let mut parts: Vec<String> = Vec::new();
    if v == "amd" {
        if hdr {
            parts.push("tonemap_d3d11=tonemap=hable".to_string());
        }
        parts.push(format!("scale_d3d11=w={w}:h={h}:format=nv12"));
    } else if v == "nvidia" {
        if hdr {
            parts.push("tonemap_cuda=tonemap=bt2390:apply_dovi=1:format=nv12".to_string());
        }
        parts.push(format!("scale_cuda=w={w}:h={h}:format=nv12"));
    } else if v == "intel" {
        if hdr {
            parts.push(format!(
                "vpp_qsv=tonemap=1:w=-1:h={h}:format=nv12:out_color_matrix=bt709:out_color_primaries=bt709:out_color_transfer=bt709"
            ));
        } else {
            parts.push(format!("scale_qsv=w=-1:h={h}:format=nv12"));
        }
    }
    if !ctx.subtitle_filter.is_empty() {
        parts.push("hwdownload".to_string());
        parts.push("format=nv12".to_string());
        parts.push(ctx.subtitle_filter.clone());
        parts.push("format=nv12".to_string());
    }
    parts.join(",")
}

pub fn hardware_decode_allowed(ctx: &PipelineCtx) -> bool {
    !ctx.source.hi10p
}

pub fn can_use_gpu_zero_copy(ctx: &PipelineCtx) -> bool {
    if ctx.prefer == "cpu" || ctx.copy_video || !hardware_decode_allowed(ctx) {
        return false;
    }
    let v = vendor_of(&ctx.encoder);
    let is_dv = ctx.source.dv_profile > 0;
    if v == "amd" {
        if is_dv {
            return false;
        }
        return ctx.platform == "win32"
            && has_cap(&ctx.hwaccels, "d3d11va")
            && has_cap(&ctx.filters, "scale_d3d11");
    }
    if v == "nvidia" {
        return has_cap(&ctx.hwaccels, "cuda") && has_cap(&ctx.filters, "scale_cuda");
    }
    if v == "intel" {
        if is_dv {
            return false;
        }
        return has_cap(&ctx.hwaccels, "qsv") && has_cap(&ctx.filters, "scale_qsv");
    }
    false
}

pub fn can_use_hw_decode(ctx: &PipelineCtx) -> bool {
    if ctx.prefer == "cpu" || ctx.copy_video || !hardware_decode_allowed(ctx) {
        return false;
    }
    let enc = &ctx.encoder;
    let cpu_encoder =
        enc.starts_with("libx264") || enc.starts_with("libx265") || enc.starts_with("libsvtav1");
    if !cpu_encoder {
        return false;
    }
    if ctx.platform == "win32" && has_cap(&ctx.hwaccels, "d3d11va") {
        return true;
    }
    has_cap(&ctx.hwaccels, "cuda") || has_cap(&ctx.hwaccels, "qsv")
}

pub fn hardware_plan(ctx: &PipelineCtx) -> DecodePlan {
    let v = vendor_of(&ctx.encoder);
    let method = if v == "amd" {
        "d3d11va"
    } else if v == "nvidia" {
        "cuda"
    } else {
        "qsv"
    };
    let frames = if v == "amd" {
        "d3d11"
    } else if v == "nvidia" {
        "cuda"
    } else {
        "qsv"
    };
    DecodePlan {
        decoder: method.to_string(),
        vendor: v.to_string(),
        pipeline: if ctx.subtitle_filter.is_empty() {
            "gpu-zero-copy".to_string()
        } else {
            "gpu-hybrid".to_string()
        },
        input_args: vec![
            "-hwaccel".to_string(),
            method.to_string(),
            "-hwaccel_output_format".to_string(),
            frames.to_string(),
        ],
        gpu: true,
    }
}

pub fn hw_decode_plan(ctx: &PipelineCtx) -> DecodePlan {
    let mut method = "d3d11va";
    if !(ctx.platform == "win32" && has_cap(&ctx.hwaccels, "d3d11va")) {
        method = if has_cap(&ctx.hwaccels, "cuda") {
            "cuda"
        } else {
            "qsv"
        };
    }
    let vendor = if method == "cuda" {
        "nvidia"
    } else if method == "qsv" {
        "intel"
    } else {
        "amd"
    };
    DecodePlan {
        decoder: method.to_string(),
        vendor: vendor.to_string(),
        pipeline: "hw-decode".to_string(),
        input_args: vec!["-hwaccel".to_string(), method.to_string()],
        gpu: false,
    }
}

pub fn build_plans(ctx: &PipelineCtx) -> Vec<DecodePlan> {
    let mut plans = Vec::new();
    if can_use_gpu_zero_copy(ctx) {
        plans.push(hardware_plan(ctx));
    } else if can_use_hw_decode(ctx) {
        plans.push(hw_decode_plan(ctx));
    }
    plans.push(cpu_plan());
    plans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(encoder: &str) -> PipelineCtx {
        PipelineCtx {
            platform: "win32".into(),
            hwaccels: "d3d11va\ncuda\nqsv\n".into(),
            filters:
                "scale_d3d11 tonemap_d3d11 scale_cuda tonemap_cuda scale_qsv vpp_qsv libplacebo"
                    .into(),
            encoder: encoder.into(),
            prefer: "auto".into(),
            copy_video: false,
            subtitle_filter: String::new(),
            hdr_to_sdr: false,
            height: 1080,
            source: SourceInfo::empty(),
            tail_parts: vec!["scale=-2:1080".into(), "format=yuv420p".into()],
        }
    }

    #[test]
    fn vendor_and_failure_matching() {
        assert_eq!(vendor_of("h264_amf"), "amd");
        assert_eq!(vendor_of("hevc_nvenc"), "nvidia");
        assert_eq!(vendor_of("av1_qsv"), "intel");
        assert_eq!(vendor_of("libx264"), "cpu");
        assert!(is_hardware_encoder_initialization_failure(
            "ffmpeg exited 1: Could not open encoder before EOF"
        ));
        assert!(!is_hardware_encoder_initialization_failure(
            "ffmpeg exited 1: no such file"
        ));
    }

    #[test]
    fn cpu_filter_variants() {
        let mut c = ctx("libx264");
        assert_eq!(cpu_filter(&c, true), "scale=-2:1080,format=yuv420p");
        c.hdr_to_sdr = true;
        c.source.has_hdr_meta = true;
        assert_eq!(
            cpu_filter(&c, true),
            "zscale=t=linear:npl=100,format=gbrpf32le,tonemap=tonemap=hable:desat=0,zscale=p=bt709:t=bt709:m=bt709:r=tv,format=yuv420p,scale=-2:1080,format=yuv420p"
        );
        c.source.dv_profile = 5;
        c.source.has_hdr_meta = true;
        assert!(cpu_filter(&c, true).starts_with("setparams=color_primaries=bt2020"));
        c.filters = String::new();
        assert!(
            cpu_filter(&c, true)
                .starts_with("setparams=color_primaries=bt2020:color_trc=smpte2084")
        );
        assert!(cpu_filter(&c, true).contains(",zscale=t=linear:npl=100,"));
    }

    #[test]
    fn gpu_filters_by_vendor() {
        let mut c = ctx("h264_amf");
        c.hdr_to_sdr = true;
        assert_eq!(
            gpu_filter(&c, true),
            "tonemap_d3d11=tonemap=hable,scale_d3d11=w=-2:h=1080:format=nv12"
        );
        c.encoder = "hevc_nvenc".into();
        assert_eq!(
            gpu_filter(&c, true),
            "tonemap_cuda=tonemap=bt2390:apply_dovi=1:format=nv12,scale_cuda=w=-2:h=1080:format=nv12"
        );
        c.encoder = "av1_qsv".into();
        assert_eq!(gpu_filter(&c, false), "scale_qsv=w=-1:h=1080:format=nv12");
        c.subtitle_filter = "subtitles='/a.srt'".into();
        let f = gpu_filter(&c, false);
        assert!(f.ends_with("hwdownload,format=nv12,subtitles='/a.srt',format=nv12"));
    }

    #[test]
    fn plans_and_dv_rules() {
        let mut c = ctx("h264_amf");
        let plans = build_plans(&c);
        assert_eq!(plans.len(), 2);
        assert!(plans[0].gpu);
        assert_eq!(plans[0].pipeline, "gpu-zero-copy");
        assert_eq!(plans[1], cpu_plan());
        c.source.dv_profile = 5;
        let plans = build_plans(&c);
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0], cpu_plan());
        c.encoder = "libx265".into();
        let plans = build_plans(&c);
        assert_eq!(plans[0].pipeline, "hw-decode");
        assert_eq!(plans[0].input_args, vec!["-hwaccel", "d3d11va"]);
        c.source.hi10p = true;
        assert_eq!(build_plans(&c).len(), 1);
        c.prefer = "cpu".into();
        assert_eq!(build_plans(&c).len(), 1);
    }
}

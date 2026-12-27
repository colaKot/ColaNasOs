//! 侧车预处理函数的逐行移植：`chwTensor`、`l2normalize`、`alignTo112`、`lumaNormalizeRgbInplace` 等。

/// `chwTensor`：rgb 0~255 uint8 → CHW float32（按 mean/std 归一化；先 /255）。
/// `rgb` 长度至少 `size*size*3`；按前 `size*size*3` 字节解释。
///
/// 注意：JS 侧先在 **double** 里完成 `/255 - mean) / std`，写入 `Float32Array` 时才舍入一次；
/// 这里必须同样用 f64 中间运算、最后 `as f32`，否则某些样本的末位差异会翻转量化模型边界，
/// 实测 face1.jpg 上 CLIP 余弦会从 1.0 掉到 0.9949。
pub fn rgb_to_chw(rgb: &[u8], size: usize, mean: [f64; 3], std: [f64; 3]) -> Vec<f32> {
    let hw = size * size;
    let mut out = vec![0.0_f32; 3 * hw];
    let n = hw.min(rgb.len() / 3);
    for i in 0..n {
        let r = rgb[i * 3] as f64 / 255.0;
        let g = rgb[i * 3 + 1] as f64 / 255.0;
        let b = rgb[i * 3 + 2] as f64 / 255.0;
        out[i] = ((r - mean[0]) / std[0]) as f32;
        out[hw + i] = ((g - mean[1]) / std[1]) as f32;
        out[2 * hw + i] = ((b - mean[2]) / std[2]) as f32;
    }
    out
}

/// `l2normalize`：模长为 0 时按 1 处理（不产出 NaN）。
pub fn l2_normalize(vec: &[f32]) -> Vec<f32> {
    let mut sum = 0.0_f32;
    for v in vec {
        sum += v * v;
    }
    let norm = if sum > 0.0 { sum.sqrt() } else { 1.0 };
    vec.iter().map(|v| v / norm).collect()
}

/// 余弦相似度（与 `scene-blend.js::cosine` 同口径：点积除以两模长，模长 0 时返回 0）。
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    let (mut dot, mut na, mut nb) = (0.0_f32, 0.0_f32, 0.0_f32);
    for i in 0..n {
        dot += a[i] * b[i];
        na += a[i] * a[i];
        nb += b[i] * b[i];
    }
    let den = na.sqrt() * nb.sqrt();
    if den > 0.0 { dot / den } else { 0.0 }
}

/// `lumaNormalizeRgbInplace`：把对齐人脸的 Y 均值拉到 127.5（std 64），逐通道同比例缩放。
/// 对齐 EdgeFace 预处理（`COLANAS_FACE_LUMA_NORM` 默认开）。
pub fn luma_normalize_rgb_inplace(rgb: &mut [u8]) {
    let pixels = rgb.len() / 3;
    if pixels == 0 {
        return;
    }
    let mut sum = 0.0_f64;
    let mut sum2 = 0.0_f64;
    let n = rgb.len() - rgb.len() % 3;
    let mut i = 0;
    while i + 2 < n {
        let y = 0.299 * rgb[i] as f64 + 0.587 * rgb[i + 1] as f64 + 0.114 * rgb[i + 2] as f64;
        sum += y;
        sum2 += y * y;
        i += 3;
    }
    let mean = sum / pixels as f64;
    let variance = (sum2 / pixels as f64 - mean * mean).max(0.0);
    let std = variance.sqrt();
    if std <= 1e-6 {
        return;
    }
    let scale = 64.0 / std;
    let offset = 127.5 - scale * mean;
    for v in rgb.iter_mut() {
        let out = (*v as f64 * scale + offset).round();
        *v = if out <= 0.0 {
            0
        } else if out >= 255.0 {
            255
        } else {
            out as u8
        };
    }
}

/// `alignTo112`：224² RGB → 112² RGB（2× 下采样取左上像素，不插值），可选亮度归一化。
pub fn alias_to_112(rgb224: &[u8], luma_norm: bool) -> Vec<u8> {
    const SRC: usize = 224;
    const DST: usize = 112;
    let mut rgb112 = vec![0u8; DST * DST * 3];
    for y in 0..DST {
        for x in 0..DST {
            let si = (y * 2 * SRC + x * 2) * 3;
            let di = (y * DST + x) * 3;
            if si + 2 < rgb224.len() {
                rgb112[di] = rgb224[si];
                rgb112[di + 1] = rgb224[si + 1];
                rgb112[di + 2] = rgb224[si + 2];
            }
        }
    }
    if luma_norm {
        luma_normalize_rgb_inplace(&mut rgb112);
    }
    rgb112
}

/// EdgeFace 112² 输入：`(x-127.5)/127.5` CHW float32。
pub fn edgeface_chw(rgb112: &[u8]) -> Vec<f32> {
    const DST: usize = 112;
    let hw = DST * DST;
    let mut out = vec![0.0_f32; 3 * hw];
    for i in 0..hw {
        out[i] = ((rgb112[i * 3] as f64 - 127.5) / 127.5) as f32;
        out[hw + i] = ((rgb112[i * 3 + 1] as f64 - 127.5) / 127.5) as f32;
        out[2 * hw + i] = ((rgb112[i * 3 + 2] as f64 - 127.5) / 127.5) as f32;
    }
    out
}

//! PP-OCRv6 文字识别（对照 `sidecars/photo-ai/ocr.js`，纯 Rust + ffmpeg raw）。
//!
//! 流程：det（DB 文本检测）→ 二值化 + 连通域 → 框扩展 → rec（CTC 识别）。
//!
//! 口径：
//! - 检测输入：最长边 ≤ 960、宽高取 32 的倍数；mean/std 用 ImageNet 值；**BGR** 通道序；
//! - 二值化阈值 v6 0.20；框最小 6px；按面积/周长做 DB unclip 扩展（1.5）；
//! - 识别输入高 48、宽按比例（8..960）；mean/std 0.5；
//! - CTC 解码：argmax → 合并重复 → 去 blank(0)，字典下标 = idx-1；
//! - 方向分类（cls）暂不启用（与侧车一致）。
//!
//! 数值口径注意：JS 预处理都在 double 中计算、写 `Float32Array` 时舍入一次；本模块同样用
//! f64 中间运算（ChwBgr 的 `/255 - mean) / std`、双线性缩放的加权和、`Math.round`）。

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use ort::value::Tensor;

use crate::AiError;
use crate::config;
use crate::onnx;

const REC_H: u32 = 48;
const REC_MAX_W: u32 = 960;
const IMAGENET_MEAN: [f64; 3] = [0.485, 0.456, 0.406];
const IMAGENET_STD: [f64; 3] = [0.229, 0.224, 0.225];
const REC_MEAN: [f64; 3] = [0.5, 0.5, 0.5];
const REC_STD: [f64; 3] = [0.5, 0.5, 0.5];

#[derive(Debug, Clone, Default)]
pub struct OcrBox {
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
}

#[derive(Debug, Clone, Default)]
pub struct OcrLine {
    pub text: String,
    pub score: f64,
    pub box_: OcrBox,
}

#[derive(Debug, Clone, Default)]
pub struct OcrResult {
    pub text: String,
    pub lines: Vec<OcrLine>,
}

fn env_num(name: &str, default: f64) -> f64 {
    match std::env::var(name) {
        Ok(v) if !v.is_empty() => match v.trim().parse::<f64>() {
            Ok(n) if n.is_finite() => n,
            _ => default,
        },
        _ => default,
    }
}

fn limit_side() -> f64 {
    env_num("COLANAS_OCR_LIMIT_SIDE", 960.0)
}
fn det_bin_thresh() -> f64 {
    env_num("COLANAS_OCR_DET_THRESH", 0.2)
}
fn det_box_thresh() -> f64 {
    env_num("COLANAS_OCR_BOX_THRESH", 0.3)
}
fn det_min_size() -> f64 {
    env_num("COLANAS_OCR_MIN_SIZE", 6.0)
}
fn det_unclip() -> f64 {
    env_num("COLANAS_OCR_UNCLIP", 1.5)
}

fn dir() -> PathBuf {
    config::model_root().join("ppocrv6")
}

fn model_path(part: &str) -> PathBuf {
    dir().join(part).join(format!("{part}.onnx"))
}

fn dict_path() -> PathBuf {
    dir().join("ppocrv6_dict.txt")
}

/// `ocr.available()`。
pub fn available() -> bool {
    model_path("det").is_file() && model_path("rec").is_file() && dict_path().is_file()
}

fn dict() -> Result<&'static [String], AiError> {
    static DICT: OnceLock<Result<Vec<String>, String>> = OnceLock::new();
    let res = DICT.get_or_init(|| {
        let text = std::fs::read_to_string(dict_path()).map_err(|e| format!("dict: {e}"))?;
        let mut lines: Vec<String> = text
            .split('\n')
            .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
            .collect();
        if lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        Ok(lines)
    });
    match res {
        Ok(v) => Ok(v),
        Err(e) => Err(AiError::Model(e.clone())),
    }
}

/// `dictSize()`（诊断/测试用）。
pub fn dict_size() -> Result<usize, AiError> {
    Ok(dict()?.len())
}

fn align32(v: f64) -> f64 {
    ((v / 32.0).round() * 32.0).max(32.0)
}

/// 检测输入几何：等比缩到 `LIMIT_SIDE` 内，再对齐到 32 的倍数（`ocr.js::geometry`）。
pub fn geometry(w: u32, h: u32) -> (u32, u32) {
    let max_side = w.max(h) as f64;
    let scale = (1.0_f64).min(limit_side() / max_side);
    let det_w = align32((w as f64 * scale).round().max(1.0));
    let det_h = align32((h as f64 * scale).round().max(1.0));
    (det_w as u32, det_h as u32)
}

/// `Math.round`（JS：正数 half-up；负数 half-toward +∞）。
fn js_round(x: f64) -> f64 {
    if x >= 0.0 {
        (x + 0.5).floor()
    } else {
        (x - 0.5).ceil()
    }
}

/// RGB24 → CHW float32（PP-OCR 用 BGR 序；f64 中间运算，末尾舍入一次）。
pub fn chw_bgr(rgb: &[u8], w: usize, h: usize, mean: [f64; 3], std: [f64; 3]) -> Vec<f32> {
    let hw = w * h;
    let mut out = vec![0.0_f32; 3 * hw];
    for i in 0..hw {
        let base = i * 3;
        if base + 2 >= rgb.len() {
            break;
        }
        // B,G,R 落到通道 0,1,2
        out[i] = ((rgb[base + 2] as f64 / 255.0 - mean[0]) / std[0]) as f32;
        out[hw + i] = ((rgb[base + 1] as f64 / 255.0 - mean[1]) / std[1]) as f32;
        out[2 * hw + i] = ((rgb[base] as f64 / 255.0 - mean[2]) / std[2]) as f32;
    }
    out
}

/// 双线性缩放（RGB24，`ocr.js::resizeRgb` 的逐行移植）。
pub fn resize_rgb(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    let mut out = vec![0u8; dw * dh * 3];
    let x_ratio = sw as f64 / dw as f64;
    let y_ratio = sh as f64 / dh as f64;
    let max_x = sw.saturating_sub(1);
    let max_y = sh.saturating_sub(1);
    for y in 0..dh {
        let sy = ((y as f64 + 0.5) * y_ratio - 0.5).clamp(0.0, max_y as f64);
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(max_y);
        let wy = sy - y0 as f64;
        for x in 0..dw {
            let sx = ((x as f64 + 0.5) * x_ratio - 0.5).clamp(0.0, max_x as f64);
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(max_x);
            let wx = sx - x0 as f64;
            let i00 = (y0 * sw + x0) * 3;
            let i10 = (y0 * sw + x1) * 3;
            let i01 = (y1 * sw + x0) * 3;
            let i11 = (y1 * sw + x1) * 3;
            let o = (y * dw + x) * 3;
            for c in 0..3 {
                let top = src[i00 + c] as f64 * (1.0 - wx) + src[i10 + c] as f64 * wx;
                let bottom = src[i01 + c] as f64 * (1.0 - wx) + src[i11 + c] as f64 * wx;
                out[o + c] = js_round(top * (1.0 - wy) + bottom * wy).clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

#[derive(Debug, Clone, Copy)]
pub struct RawBox {
    min_x: i64,
    min_y: i64,
    max_x: i64,
    max_y: i64,
    score: f64,
    count: u64,
}

impl RawBox {
    /// (min_x, min_y, max_x, max_y, score, count)
    pub fn parts(&self) -> (i64, i64, i64, i64, f64, u64) {
        (
            self.min_x, self.min_y, self.max_x, self.max_y, self.score, self.count,
        )
    }
}

/// 概率图 → 二值图 → 四邻域连通域 → 框（坐标为检测输入尺寸）。
pub fn detect_boxes(prob: &[f32], w: usize, h: usize) -> Vec<RawBox> {
    let bin = det_bin_thresh();
    let min_size = det_min_size();
    let box_thresh = det_box_thresh();
    let n = w * h;
    let mut mask = vec![false; n];
    for (i, m) in mask.iter_mut().enumerate() {
        *m = prob.get(i).copied().unwrap_or(0.0) as f64 >= bin;
    }
    let mut visited = vec![false; n];
    let mut stack: Vec<usize> = Vec::new();
    let mut boxes: Vec<RawBox> = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let idx = y * w + x;
            if !mask[idx] || visited[idx] {
                continue;
            }
            stack.clear();
            stack.push(idx);
            visited[idx] = true;
            let (mut min_x, mut max_x, mut min_y, mut max_y) = (x, x, y, y);
            let mut count: u64 = 0;
            let mut score_sum = 0.0_f64;
            while let Some(cur) = stack.pop() {
                let cy = cur / w;
                let cx = cur - cy * w;
                count += 1;
                score_sum += prob.get(cur).copied().unwrap_or(0.0) as f64;
                if cx < min_x {
                    min_x = cx;
                }
                if cx > max_x {
                    max_x = cx;
                }
                if cy < min_y {
                    min_y = cy;
                }
                if cy > max_y {
                    max_y = cy;
                }
                let neighbors = [
                    (cx.wrapping_sub(1), cy, cx > 0),
                    (cx + 1, cy, cx + 1 < w),
                    (cx, cy.wrapping_sub(1), cy > 0),
                    (cx, cy + 1, cy + 1 < h),
                ];
                for (nx, ny, ok) in neighbors {
                    if !ok {
                        continue;
                    }
                    let ni = ny * w + nx;
                    if mask[ni] && !visited[ni] {
                        visited[ni] = true;
                        stack.push(ni);
                    }
                }
            }
            let bw = (max_x - min_x + 1) as f64;
            let bh = (max_y - min_y + 1) as f64;
            if bw < min_size || bh < min_size || count < 8 {
                continue;
            }
            let score = score_sum / count as f64;
            if score < box_thresh {
                continue;
            }
            boxes.push(RawBox {
                min_x: min_x as i64,
                min_y: min_y as i64,
                max_x: max_x as i64,
                max_y: max_y as i64,
                score,
                count,
            });
        }
    }
    boxes
}

/// DB unclip：按面积/周长估算向外扩张量，再夹到图内。
pub fn unclip(b: &RawBox, w: i64, h: i64) -> RawBox {
    let bw = (b.max_x - b.min_x + 1) as f64;
    let bh = (b.max_y - b.min_y + 1) as f64;
    let area = bw * bh;
    let perimeter = 2.0 * (bw + bh);
    let delta = if perimeter > 0.0 {
        (area * det_unclip()) / perimeter
    } else {
        0.0
    };
    RawBox {
        min_x: 0.max((b.min_x as f64 - delta).floor() as i64),
        min_y: 0.max((b.min_y as f64 - delta).floor() as i64),
        max_x: (w - 1).min((b.max_x as f64 + delta).ceil() as i64),
        max_y: (h - 1).min((b.max_y as f64 + delta).ceil() as i64),
        score: b.score,
        count: b.count,
    }
}

struct Item {
    b: RawBox,
    cy: f64,
    cx: f64,
}

struct Line {
    cy: f64,
    items: Vec<Item>,
}

/// 按行分组排序：先按 y 中心分行，行内按 x（`ocr.js::sortBoxes`）。
pub fn sort_boxes(boxes: Vec<RawBox>) -> Vec<RawBox> {
    if boxes.len() <= 1 {
        return boxes;
    }
    let mut items: Vec<Item> = boxes
        .iter()
        .map(|b| Item {
            b: *b,
            cy: (b.min_y + b.max_y) as f64 / 2.0,
            cx: (b.min_x + b.max_x) as f64 / 2.0,
        })
        .collect();
    items.sort_by(|a, b| a.cy.partial_cmp(&b.cy).unwrap_or(std::cmp::Ordering::Equal));
    let mut lines: Vec<Line> = Vec::new();
    for item in items {
        let thresh = 8.0_f64.max((item.b.max_y - item.b.min_y) as f64 * 0.6);
        let item_cy = item.cy;
        let pos = lines.iter().position(|l| (l.cy - item_cy).abs() < thresh);
        if let Some(i) = pos {
            let l = &mut lines[i];
            l.items.push(item);
            let n = l.items.len() as f64;
            l.cy = (l.cy * (n - 1.0) + item_cy) / n;
        } else {
            lines.push(Line {
                cy: item_cy,
                items: vec![item],
            });
        }
    }
    lines.sort_by(|a, b| a.cy.partial_cmp(&b.cy).unwrap_or(std::cmp::Ordering::Equal));
    let mut out = Vec::new();
    for l in lines {
        let mut items = l.items;
        items.sort_by(|a, b| a.cx.partial_cmp(&b.cx).unwrap_or(std::cmp::Ordering::Equal));
        out.extend(items.into_iter().map(|i| i.b));
    }
    out
}

/// CTC argmax 解码。
pub fn decode_ctc(logits: &[f32], time_steps: usize, classes: usize) -> Result<String, AiError> {
    let chars = dict()?;
    let mut out = String::new();
    let mut prev: i64 = -1;
    for t in 0..time_steps {
        let base = t * classes;
        if classes == 0 || base >= logits.len() {
            break;
        }
        let avail = classes.min(logits.len() - base);
        let mut best = 0usize;
        let mut best_val = logits[base];
        for c in 1..avail {
            if logits[base + c] > best_val {
                best_val = logits[base + c];
                best = c;
            }
        }
        if best as i64 == prev {
            continue;
        }
        prev = best as i64;
        if best == 0 {
            continue;
        }
        if let Some(ch) = chars.get(best - 1) {
            out.push_str(ch);
        }
    }
    Ok(out)
}

fn ort_err(e: impl std::fmt::Display) -> AiError {
    AiError::Ort(e.to_string())
}

/// 取会话的首个输出名。
fn first_output_name(sess: &ort::session::Session) -> Result<String, AiError> {
    sess.outputs()
        .first()
        .map(|o| o.name().to_string())
        .ok_or_else(|| AiError::Model("session has no outputs".to_string()))
}

/// 识别一张图（`ocr.recognize(src, ffmpeg, ffprobe, pre)`）。
///
/// `size`：原图尺寸（缺省用 ffprobe 探测，失败 → Err Model("probe failed")）。
/// `pre_raw`：主进程 `decodeMany` 已解出的检测尺度 RGB24（长度够 detW*detH*3 时直接复用）。
pub fn recognize(
    src: &Path,
    size: Option<(u32, u32)>,
    pre_raw: Option<&[u8]>,
) -> Result<OcrResult, AiError> {
    if !available() {
        return Err(AiError::Model("ocr model not available".to_string()));
    }
    let ffmpeg = config::find_ffmpeg().ok_or(AiError::NoFfmpeg)?;
    let size = match size {
        Some(s) => Some(s),
        None => {
            let ffprobe =
                config::find_ffprobe().ok_or_else(|| AiError::Model("probe failed".to_string()))?;
            crate::ffmpeg::probe_size(&ffprobe, src)
        }
    };
    let (ow, oh) = size.ok_or_else(|| AiError::Model("probe failed".to_string()))?;
    let (det_w, det_h) = geometry(ow, oh);
    let raw_w = det_w as usize;
    let raw_h = det_h as usize;
    let need = raw_w * raw_h * 3;
    let raw: Vec<u8> = match pre_raw {
        Some(r) if r.len() >= need => r[..need].to_vec(),
        _ => crate::ffmpeg::raw_rgb_scaled(&ffmpeg, src, det_w, det_h)?,
    };
    if raw.len() != need {
        return Err(AiError::Model(format!(
            "ffmpeg raw size mismatch: {}",
            raw.len()
        )));
    }

    // ── det ────────────────────────────────────────────────────────────
    let det = onnx::session("ocr-det", &model_path("det"))?;
    let det_input = chw_bgr(&raw, raw_w, raw_h, IMAGENET_MEAN, IMAGENET_STD);
    let (prob, pw, ph) = {
        let mut guard = det.lock().unwrap_or_else(|e| e.into_inner());
        let out_name = first_output_name(&guard)?;
        let tensor = Tensor::from_array(([1usize, 3, raw_h, raw_w], det_input)).map_err(ort_err)?;
        let outputs = guard.run(ort::inputs!["x" => tensor]).map_err(ort_err)?;
        let (shape, data) = outputs[out_name.as_str()]
            .try_extract_tensor::<f32>()
            .map_err(ort_err)?;
        let dims: &[i64] = shape;
        let len = dims.len();
        let ph = if len >= 2 { dims[len - 2] as usize } else { 0 };
        let pw = if len >= 1 { dims[len - 1] as usize } else { 0 };
        (data.to_vec(), pw, ph)
    };

    let found = detect_boxes(&prob, pw, ph);
    if found.is_empty() {
        return Ok(OcrResult::default());
    }

    // ── rec ────────────────────────────────────────────────────────────
    let rec = onnx::session("ocr-rec", &model_path("rec"))?;
    let mut lines: Vec<OcrLine> = Vec::new();
    for box_ in sort_boxes(found).into_iter().take(64) {
        let b = unclip(&box_, pw as i64, ph as i64);
        let x1 = (b.min_x as f64 / pw as f64) * raw_w as f64;
        let x2 = ((b.max_x + 1) as f64 / pw as f64) * raw_w as f64;
        let y1 = (b.min_y as f64 / ph as f64) * raw_h as f64;
        let y2 = ((b.max_y + 1) as f64 / ph as f64) * raw_h as f64;
        let cw = 4.0_f64.max(js_round(x2 - x1)) as usize;
        let chh = 4.0_f64.max(js_round(y2 - y1)) as usize;
        // 裁剪（与侧车逐像素一致：基准为 round(x1)/round(y1)，越界夹到最后一行/列）
        let mut crop = vec![0u8; cw * chh * 3];
        let base_x = js_round(x1) as usize;
        let base_y = js_round(y1) as usize;
        for y in 0..chh {
            let sy = (raw_h - 1).min(base_y + y);
            for x in 0..cw {
                let sx = (raw_w - 1).min(base_x + x);
                let si = (sy * raw_w + sx) * 3;
                let di = (y * cw + x) * 3;
                crop[di] = raw[si];
                crop[di + 1] = raw[si + 1];
                crop[di + 2] = raw[si + 2];
            }
        }
        let rec_w = (REC_MAX_W as f64)
            .min(8.0_f64.max(js_round((cw as f64 / chh as f64) * REC_H as f64)))
            as usize;
        let rec_h = REC_H as usize;
        let rec_rgb = if cw == rec_w && chh == rec_h {
            crop
        } else {
            resize_rgb(&crop, cw, chh, rec_w, rec_h)
        };
        let input = chw_bgr(&rec_rgb, rec_w, rec_h, REC_MEAN, REC_STD);
        let text = {
            let mut guard = rec.lock().unwrap_or_else(|e| e.into_inner());
            let out_name = first_output_name(&guard)?;
            let tensor = Tensor::from_array(([1usize, 3, rec_h, rec_w], input)).map_err(ort_err)?;
            let outputs = guard.run(ort::inputs!["x" => tensor]).map_err(ort_err)?;
            let (shape, data) = outputs[out_name.as_str()]
                .try_extract_tensor::<f32>()
                .map_err(ort_err)?;
            let dims: &[i64] = shape;
            let (t, c) = if dims.len() == 3 {
                (dims[1] as usize, dims[2] as usize)
            } else {
                (0, 0)
            };
            if t == 0 || c == 0 {
                continue;
            }
            decode_ctc(data, t, c)?
        };
        if text.trim().is_empty() {
            continue;
        }
        lines.push(OcrLine {
            text,
            score: (box_.score * 1000.0).round() / 1000.0,
            box_: OcrBox {
                x: js_round(x1) as i64,
                y: js_round(y1) as i64,
                w: cw as i64,
                h: chh as i64,
            },
        });
    }
    let text = lines
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    Ok(OcrResult { text, lines })
}

//! 图片元数据解析（EXIF 经 kamadak-exif；GPS/文件名日期/配对视频/内嵌动态照片）+ 视频 ffprobe + geohash。
use std::collections::HashMap;
use std::path::Path;

use exif::Tag;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};

pub const MEDIA_VER: i64 = 4;
pub const LIVE_MIN_BYTES: u64 = 64 * 1024;
pub const PAIR_MIN_BYTES: u64 = 32 * 1024;
pub const TAIL_SCAN_BYTES: u64 = 4 * 1024 * 1024;
const HEAD_BYTES: u64 = 256 * 1024;
const EXIF_PARSE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(1500);

fn mime_by_ext(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "avif" => "image/avif",
        "mp4" => "video/mp4",
        "m4v" => "video/x-m4v",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "avi" => "video/x-msvideo",
        "wmv" => "video/x-ms-wmv",
        "flv" => "video/x-flv",
        "3gp" => "video/3gpp",
        "mpg" | "mpeg" => "video/mpeg",
        "mts" | "m2ts" => "video/mp2t",
        "ogv" => "video/ogg",
        _ => return None,
    })
}

pub fn extension_of(file: &str) -> String {
    let base = file.rsplit(['/', '\\']).next().unwrap_or("");
    match base.rfind('.') {
        Some(i) => base[i + 1..].to_lowercase(),
        None => String::new(),
    }
}

pub fn is_video_file(file: &str) -> bool {
    matches!(
        extension_of(file).as_str(),
        "mp4"
            | "m4v"
            | "mov"
            | "mkv"
            | "webm"
            | "avi"
            | "wmv"
            | "flv"
            | "3gp"
            | "mpg"
            | "mpeg"
            | "mts"
            | "m2ts"
            | "ogv"
    )
}

pub fn is_image_file(file: &str) -> bool {
    matches!(
        extension_of(file).as_str(),
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "heic" | "heif" | "avif"
    )
}

pub fn is_media_file(file: &str) -> bool {
    is_image_file(file) || is_video_file(file)
}

pub fn mime_of(file: &str) -> String {
    mime_by_ext(&extension_of(file))
        .unwrap_or("application/octet-stream")
        .to_string()
}

#[derive(Debug, Clone)]
pub struct ImageMeta {
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub taken_at: Option<i64>,
    pub mime: String,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub camera: Option<String>,
    pub make: Option<String>,
    pub lens: Option<String>,
    pub software: Option<String>,
    pub orientation: Option<i64>,
    pub iso: Option<i64>,
    pub f_number: Option<f64>,
    pub exposure_time: Option<f64>,
    pub focal_length: Option<f64>,
    pub media_kind: &'static str,
    pub duration_ms: Option<i64>,
    pub live_kind: &'static str,
    pub live_size: Option<i64>,
    pub live_offset: Option<i64>,
    pub live_vendor: String,
    pub live_path: String,
}

impl ImageMeta {
    fn empty(file: &str) -> Self {
        Self {
            width: None,
            height: None,
            taken_at: parse_file_name_date(file),
            mime: mime_of(file),
            latitude: None,
            longitude: None,
            camera: None,
            make: None,
            lens: None,
            software: None,
            orientation: None,
            iso: None,
            f_number: None,
            exposure_time: None,
            focal_length: None,
            media_kind: if is_video_file(file) {
                "video"
            } else {
                "image"
            },
            duration_ms: None,
            live_kind: "",
            live_size: None,
            live_offset: None,
            live_vendor: String::new(),
            live_path: String::new(),
        }
    }
}

fn civil_to_days(y: i64, m: i64, d: i64) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = m + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn local_epoch(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> i64 {
    let days = civil_to_days(y, mo, d);
    days * 86400 + h * 3600 + mi * 60 + s - crate::video::scan_engine::local_offset_seconds()
}

fn valid_date(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> bool {
    if !(1970..=2200).contains(&y) || !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return false;
    }
    if !(0..=23).contains(&h) || !(0..=59).contains(&mi) || !(0..=59).contains(&s) {
        return false;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let maxd = match mo {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => 0,
    };
    d <= maxd
}

fn parse_exif_date_parts(text: &str) -> Option<(i64, i64, i64, i64, i64, i64)> {
    let t = text.trim();
    let b = t.as_bytes();
    if b.len() < 19
        || !b[..19].iter().all(|c| c.is_ascii())
        || b[4] != b':'
        || b[7] != b':'
        || (b[10] != b' ' && b[10] != b'T')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let y: i64 = t[0..4].parse().ok()?;
    let mo: i64 = t[5..7].parse().ok()?;
    let d: i64 = t[8..10].parse().ok()?;
    let h: i64 = t[11..13].parse().ok()?;
    let mi: i64 = t[14..16].parse().ok()?;
    let s: i64 = t[17..19].parse().ok()?;
    if !valid_date(y, mo, d, h, mi, s) {
        return None;
    }
    Some((y, mo, d, h, mi, s))
}

/// EXIF OffsetTime*：`±HH:MM` → 相对 UTC 的秒数（`+09:00` → 32400）。
fn parse_offset_time(text: &str) -> Option<i64> {
    let t = text.trim();
    let b = t.as_bytes();
    if b.len() != 6
        || !b.iter().all(|c| c.is_ascii())
        || (b[0] != b'+' && b[0] != b'-')
        || b[3] != b':'
    {
        return None;
    }
    let hh: i64 = t[1..3].parse().ok()?;
    let mm: i64 = t[4..6].parse().ok()?;
    if hh > 14 || mm > 59 {
        return None;
    }
    let secs = hh * 3600 + mm * 60;
    Some(if b[0] == b'-' { -secs } else { secs })
}

fn exif_field<'a>(e: &'a exif::Exif, tag: Tag) -> Option<&'a exif::Field> {
    e.fields().find(|f| f.tag == tag)
}

fn exif_ascii_trim(e: &exif::Exif, tag: Tag) -> Option<String> {
    let f = exif_field(e, tag)?;
    let exif::Value::Ascii(v) = &f.value else {
        return None;
    };
    let s = String::from_utf8_lossy(v.first()?);
    let t = s.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

fn exif_uint(e: &exif::Exif, tag: Tag) -> Option<i64> {
    let f = exif_field(e, tag)?;
    f.value.get_uint(0).map(|v| v as i64)
}

fn exif_rational_f64(e: &exif::Exif, tag: Tag) -> Option<f64> {
    let f = exif_field(e, tag)?;
    let exif::Value::Rational(v) = &f.value else {
        return None;
    };
    let x = v.first()?.to_f64();
    if x.is_finite() && x > 0.0 {
        Some(x)
    } else {
        None
    }
}

fn exif_gps_coord(e: &exif::Exif, val_tag: Tag, ref_tag: Tag) -> Option<f64> {
    let f = exif_field(e, val_tag)?;
    let exif::Value::Rational(v) = &f.value else {
        return None;
    };
    if v.len() < 3 {
        return None;
    }
    let (d, m, s) = (v[0].to_f64(), v[1].to_f64(), v[2].to_f64());
    if !(d.is_finite() && m.is_finite() && s.is_finite()) {
        return None;
    }
    let mut deg = d + m / 60.0 + s / 3600.0;
    if exif_ascii_trim(e, ref_tag)
        .map(|r| r.eq_ignore_ascii_case("S") || r.eq_ignore_ascii_case("W"))
        .unwrap_or(false)
    {
        deg = -deg;
    }
    Some(deg)
}

fn exif_taken_at(e: &exif::Exif) -> Option<i64> {
    let mut parts = None;
    for tag in [Tag::DateTimeOriginal, Tag::DateTimeDigitized, Tag::DateTime] {
        if let Some(s) = exif_ascii_trim(e, tag) {
            if let Some(p) = parse_exif_date_parts(&s) {
                parts = Some(p);
                break;
            }
        }
    }
    let (y, mo, d, h, mi, s) = parts?;
    let offset = [Tag::OffsetTimeOriginal, Tag::OffsetTime]
        .into_iter()
        .find_map(|t| exif_ascii_trim(e, t).and_then(|s| parse_offset_time(&s)));
    match offset {
        Some(off) => Some(civil_to_days(y, mo, d) * 86400 + h * 3600 + mi * 60 + s - off),
        None => Some(local_epoch(y, mo, d, h, mi, s)),
    }
}

/// 用 kamadak-exif 从容器/原始 EXIF 流读取字段，映射到 ParsedImage（width/height 由调用方填）。
fn parse_exif_from_reader<R: std::io::BufRead + std::io::Seek>(r: &mut R) -> ParsedImage {
    let exif = match exif::Reader::new()
        .continue_on_error(true)
        .read_from_container(r)
    {
        Ok(e) => e,
        Err(e) => match e.distill_partial_result(|_| {}) {
            Ok(p) => p,
            Err(_) => return ParsedImage::default(),
        },
    };
    let mut out = ParsedImage::default();
    if let (Some(lat), Some(lng)) = (
        exif_gps_coord(&exif, Tag::GPSLatitude, Tag::GPSLatitudeRef),
        exif_gps_coord(&exif, Tag::GPSLongitude, Tag::GPSLongitudeRef),
    ) {
        if (-90.0..=90.0).contains(&lat)
            && (-180.0..=180.0).contains(&lng)
            && !(lat == 0.0 && lng == 0.0)
        {
            out.latitude = Some(lat);
            out.longitude = Some(lng);
        }
    }
    out.taken_at = exif_taken_at(&exif);
    out.camera = exif_ascii_trim(&exif, Tag::Model);
    out.make = exif_ascii_trim(&exif, Tag::Make);
    out.lens =
        exif_ascii_trim(&exif, Tag::LensModel).or_else(|| exif_ascii_trim(&exif, Tag::LensMake));
    out.software = exif_ascii_trim(&exif, Tag::Software);
    out.orientation = exif_uint(&exif, Tag::Orientation).filter(|v| (1..=8).contains(v));
    out.iso = exif_uint(&exif, Tag::PhotographicSensitivity).filter(|v| *v > 0);
    out.f_number = exif_rational_f64(&exif, Tag::FNumber);
    out.exposure_time = exif_rational_f64(&exif, Tag::ExposureTime);
    out.focal_length = exif_rational_f64(&exif, Tag::FocalLength);
    out
}

/// 文件名日期：IMG_20240102_123456 / 2024-01-02 12.34.56 / 20240102
pub fn parse_file_name_date(file: &str) -> Option<i64> {
    let base_full = file.rsplit(['/', '\\']).next().unwrap_or("");
    let base = match base_full.rfind('.') {
        Some(i) => &base_full[..i],
        None => base_full,
    };
    let bytes = base.as_bytes();
    let digits_at = |start: usize, n: usize| -> Option<i64> {
        if start + n > bytes.len() {
            return None;
        }
        let s = base.get(start..start + n)?;
        if !s.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        s.parse().ok()
    };
    for i in 0..bytes.len() {
        if bytes[i] != b'1' && bytes[i] != b'2' {
            continue;
        }
        if i + 2 <= bytes.len()
            && !(bytes[i] == b'1' && bytes[i + 1] == b'9'
                || bytes[i] == b'2' && bytes[i + 1] == b'0')
        {
            continue;
        }
        let Some(y) = digits_at(i, 4) else { continue };
        let mut p = i + 4;
        if p < bytes.len() && matches!(bytes[p], b'-' | b'_' | b'.') {
            p += 1;
        }
        let Some(mo) = digits_at(p, 2) else { continue };
        p += 2;
        if p < bytes.len() && matches!(bytes[p], b'-' | b'_' | b'.') {
            p += 1;
        }
        let Some(d) = digits_at(p, 2) else { continue };
        p += 2;
        let mut h = 0i64;
        let mut mi = 0i64;
        let mut sec = 0i64;
        let mut q = p;
        if q < bytes.len() && matches!(bytes[q], b'-' | b'_' | b' ' | b'T' | b'.') {
            q += 1;
            if let Some(hh) = digits_at(q, 2) {
                let mut q2 = q + 2;
                if q2 < bytes.len() && matches!(bytes[q2], b'-' | b'_' | b':' | b'.') {
                    q2 += 1;
                }
                if let Some(mm) = digits_at(q2, 2) {
                    let mut q3 = q2 + 2;
                    if q3 < bytes.len() && matches!(bytes[q3], b'-' | b'_' | b':' | b'.') {
                        q3 += 1;
                    }
                    if let Some(ss) = digits_at(q3, 2) {
                        let end = q3 + 2;
                        let boundary = end >= bytes.len() || !bytes[end].is_ascii_digit();
                        if boundary {
                            h = hh;
                            mi = mm;
                            sec = ss;
                        }
                    }
                }
            }
        }
        if valid_date(y, mo, d, h, mi, sec) {
            return Some(local_epoch(y, mo, d, h, mi, sec));
        }
    }
    None
}

fn be_u16(b: &[u8], p: usize) -> Option<u16> {
    let s = b.get(p..p + 2)?;
    Some(u16::from_be_bytes([s[0], s[1]]))
}

fn be_u32(b: &[u8], p: usize) -> Option<u32> {
    let s = b.get(p..p + 4)?;
    Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

#[derive(Default)]
struct ParsedImage {
    taken_at: Option<i64>,
    latitude: Option<f64>,
    longitude: Option<f64>,
    camera: Option<String>,
    make: Option<String>,
    lens: Option<String>,
    software: Option<String>,
    orientation: Option<i64>,
    iso: Option<i64>,
    f_number: Option<f64>,
    exposure_time: Option<f64>,
    focal_length: Option<f64>,
}

impl ParsedImage {
    fn is_empty(&self) -> bool {
        self.taken_at.is_none()
            && self.latitude.is_none()
            && self.longitude.is_none()
            && self.camera.is_none()
            && self.make.is_none()
            && self.lens.is_none()
            && self.software.is_none()
            && self.orientation.is_none()
            && self.iso.is_none()
            && self.f_number.is_none()
            && self.exposure_time.is_none()
            && self.focal_length.is_none()
    }
}

/// JPEG SOF 宽高（返回 (width, height)）。
fn jpeg_dimensions(buf: &[u8]) -> (Option<i64>, Option<i64>) {
    let mut off = 2usize;
    while off + 4 <= buf.len() {
        if buf[off] != 0xff {
            off += 1;
            continue;
        }
        let marker = buf[off + 1];
        if marker == 0xd8 || marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            off += 2;
            continue;
        }
        let length = be_u16(buf, off + 2).unwrap_or(0) as usize;
        if length < 2 {
            break;
        }
        let seg = off + 4;
        if (0xc0..=0xcf).contains(&marker) && marker != 0xc4 && marker != 0xc8 && marker != 0xcc {
            if seg + 7 <= buf.len() {
                return (
                    be_u16(buf, seg + 3).map(|x| x as i64),
                    be_u16(buf, seg + 1).map(|x| x as i64),
                );
            }
        }
        if marker == 0xda {
            break;
        }
        off += 2 + length;
    }
    (None, None)
}

fn png_dimensions(buf: &[u8]) -> (Option<i64>, Option<i64>) {
    if buf.len() < 24 || be_u32(buf, 0) != Some(0x89504e47) {
        return (None, None);
    }
    (
        be_u32(buf, 16).map(|x| x as i64),
        be_u32(buf, 20).map(|x| x as i64),
    )
}

/// 非 JPEG/PNG 图片的像素宽高：用 imagesize 只读已入内存的头部（WebP/HEIC/HEIF/AVIF/TIFF）。
fn imagesize_dimensions(head: &[u8], ext: &str) -> (Option<i64>, Option<i64>) {
    if !matches!(ext, "webp" | "heic" | "heif" | "avif" | "tif" | "tiff") {
        return (None, None);
    }
    match imagesize::blob_size(head) {
        Ok(sz) => (Some(sz.width as i64), Some(sz.height as i64)),
        Err(_) => (None, None),
    }
}

/// 头部缓冲不够时的文件兜底（spawn_blocking + 超时）。
async fn imagesize_dimensions_from_file(path: &str) -> (Option<i64>, Option<i64>) {
    let p = path.to_string();
    let job = tokio::task::spawn_blocking(move || {
        imagesize::size(&p)
            .ok()
            .map(|sz| (Some(sz.width as i64), Some(sz.height as i64)))
    });
    match tokio::time::timeout(EXIF_PARSE_TIMEOUT, job).await {
        Ok(Ok(Some(v))) => v,
        _ => (None, None),
    }
}

/// 按扩展名读取容器 EXIF：JPEG/TIFF 走已读入的内存缓冲，PNG/WebP/HEIC 走文件 + 超时。
async fn parse_container_exif(
    path: &str,
    ext: &str,
    head: &[u8],
    jb: Option<&[u8]>,
) -> ParsedImage {
    let started = std::time::Instant::now();
    let (parsed, outcome) = match ext {
        "jpg" | "jpeg" => {
            let buf = jb.unwrap_or(head);
            (
                parse_exif_from_reader(&mut std::io::Cursor::new(buf)),
                "mem",
            )
        }
        "tif" | "tiff" => (
            parse_exif_from_reader(&mut std::io::Cursor::new(head)),
            "mem",
        ),
        "png" | "webp" | "heic" | "heif" | "avif" => {
            let p = path.to_string();
            let job = tokio::task::spawn_blocking(move || {
                let f = std::fs::File::open(&p).ok()?;
                let mut br = std::io::BufReader::with_capacity(64 * 1024, f);
                Some(parse_exif_from_reader(&mut br))
            });
            match tokio::time::timeout(EXIF_PARSE_TIMEOUT, job).await {
                Ok(Ok(Some(m))) => (m, "file"),
                Ok(Ok(None)) => (ParsedImage::default(), "err"),
                Ok(Err(_)) => (ParsedImage::default(), "err"),
                Err(_) => (ParsedImage::default(), "timeout"),
            }
        }
        _ => (ParsedImage::default(), "skip"),
    };
    let outcome = match outcome {
        "mem" | "file" if parsed.is_empty() => "empty",
        "mem" | "file" => "ok",
        other => other,
    };
    tracing::debug!(
        ext,
        ms = started.elapsed().as_millis() as u64,
        outcome,
        "exif parse"
    );
    parsed
}
fn find_sub(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() || from >= hay.len() {
        return None;
    }
    hay[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

fn contains_ascii_ci(hay: &[u8], needle: &str) -> bool {
    let n = needle.as_bytes();
    if n.is_empty() || hay.len() < n.len() {
        return false;
    }
    hay.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

fn text_of(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| b as char).collect()
}

fn parse_u64_after(text: &str, marker: &str) -> Option<u64> {
    let idx = text.find(marker)?;
    let rest = &text[idx + marker.len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse().ok()
}

fn motion_photo_values(text: &str) -> Vec<i64> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("MotionPhoto=\"") {
        let after = &rest[i + "MotionPhoto=\"".len()..];
        let val: String = after
            .chars()
            .take_while(|c| *c == '-' || c.is_ascii_digit())
            .collect();
        if !val.is_empty() {
            if let Ok(n) = val.parse::<i64>() {
                out.push(n);
            }
        }
        rest = &after[val.len()..];
    }
    out
}

fn motion_photo_rejected(text: &str) -> bool {
    let vals = motion_photo_values(text);
    !vals.is_empty() && vals.iter().any(|v| *v <= 0)
}

fn declares_motion_photo(text: &str) -> bool {
    motion_photo_values(text).iter().any(|v| *v > 0)
}

fn parse_item_length(text: &str) -> Option<u64> {
    let bytes = text.as_bytes();
    let mut from = 0usize;
    while let Some(i) = find_sub(bytes, b"Item:Mime=\"video/", from) {
        let window = &text[i..(i + 240).min(text.len())];
        if let Some(v) = parse_u64_after(window, "Item:Length=\"") {
            return Some(v);
        }
        from = i + 1;
    }
    from = 0;
    while let Some(i) = find_sub(bytes, b"Item:Length=\"", from) {
        let window = &text[i..(i + 240).min(text.len())];
        if window.contains("Item:Mime=\"video/") || window.contains("Item:Semantic=\"MotionPhoto\"")
        {
            if let Some(v) = parse_u64_after(window, "Item:Length=\"") {
                return Some(v);
            }
        }
        from = i + 1;
    }
    from = 0;
    while let Some(i) = find_sub(bytes, b"Item:Semantic=\"MotionPhoto\"", from) {
        let window = &text[i..(i + 240).min(text.len())];
        if let Some(v) = parse_u64_after(window, "Item:Length=\"") {
            return Some(v);
        }
        from = i + 1;
    }
    None
}

fn parse_micro_video_offset(text: &str) -> Option<u64> {
    parse_u64_after(text, "GCamera:MicroVideoOffset=\"")
}

fn print_ascii(bytes: &[u8]) -> bool {
    !bytes.is_empty() && bytes.iter().all(|&c| (0x20..=0x7e).contains(&c))
}

fn scan_ftyp(tail: &[u8], file_size: u64) -> Option<(u64, u64)> {
    let tail_start = file_size.saturating_sub(tail.len() as u64);
    let mut from = 0usize;
    while from < tail.len() {
        let Some(p) = find_sub(tail, b"ftyp", from) else {
            return None;
        };
        if p >= 4 {
            let box_size = be_u32(tail, p - 4).unwrap_or(0) as u64;
            let brand_ok = tail.get(p + 4..p + 8).map(print_ascii).unwrap_or(false);
            if (16..=1 << 20).contains(&box_size)
                && (p - 4) + box_size as usize <= tail.len()
                && brand_ok
            {
                let offset = tail_start + (p - 4) as u64;
                let size = file_size.saturating_sub(offset);
                if offset > 0 && size >= LIVE_MIN_BYTES {
                    return Some((offset, size));
                }
            }
        }
        from = p + 4;
    }
    None
}

fn has_live_hint(head: &[u8], file_name: &str) -> bool {
    if contains_ascii_ci(head, "MotionPhoto")
        || contains_ascii_ci(head, "MicroVideo")
        || contains_ascii_ci(head, "SEFT")
    {
        return true;
    }
    let base = file_name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .to_string();
    let lower = base.to_lowercase();
    lower.starts_with("mvimg_")
        || lower.ends_with(".mp.jpg")
        || lower.ends_with(".mp.jpeg")
        || lower.ends_with(".mp")
}

fn find_mpvd_box(head: &[u8], file_size: u64) -> Option<(u64, u64)> {
    let idx = find_sub(head, b"mpvd", 0)?;
    if idx < 4 {
        return None;
    }
    let box_start = idx - 4;
    let box_size = be_u32(head, box_start)? as u64;
    let size = box_size.saturating_sub(8);
    if size < LIVE_MIN_BYTES {
        return None;
    }
    if box_start as u64 + box_size > file_size {
        return None;
    }
    let offset = box_start as u64 + 8;
    if offset + size > file_size {
        return None;
    }
    Some((offset, size))
}

fn detect_trailing_jpeg_mp4(buf: &[u8], file_size: u64) -> Option<(u64, u64, String)> {
    if buf.len() < 4 || buf[0] != 0xff || buf[1] != 0xd8 {
        return None;
    }
    let mut from = 0usize;
    while from < buf.len() {
        let Some(p) = find_sub(buf, b"ftyp", from) else {
            return None;
        };
        from = p + 4;
        if p < 4 {
            continue;
        }
        let offset = p - 4;
        let box_size = be_u32(buf, offset).unwrap_or(0) as u64;
        if !(16..=1 << 20).contains(&box_size) {
            continue;
        }
        if offset as u64 + box_size > buf.len() as u64 {
            continue;
        }
        if !buf.get(p + 4..p + 8).map(print_ascii).unwrap_or(false) {
            continue;
        }
        if offset as u64 + LIVE_MIN_BYTES > file_size {
            continue;
        }
        let mut eoi = None;
        for i in (0..offset).rev() {
            if i + 2 <= offset && buf[i] == 0xff && buf[i + 1] == 0xd9 {
                eoi = Some(i);
                break;
            }
        }
        let Some(eoi) = eoi else { continue };
        let gap = offset.saturating_sub(eoi + 2);
        if gap > 4096 {
            continue;
        }
        return Some((offset as u64, file_size - offset as u64, "generic".into()));
    }
    None
}

fn detect_embedded_video(
    head: &[u8],
    file_size: u64,
    tail: Option<&[u8]>,
    ext: &str,
) -> Option<(u64, u64, String)> {
    let text = text_of(head);
    if motion_photo_rejected(&text) {
        return None;
    }
    let clamped = |offset: i64, size: i64, vendor: &str| -> Option<(u64, u64, String)> {
        if size < LIVE_MIN_BYTES as i64 || offset < 0 || offset as u64 + size as u64 > file_size {
            return None;
        }
        Some((offset as u64, size as u64, vendor.to_string()))
    };
    if let Some(item_len) = parse_item_length(&text) {
        return clamped(
            file_size as i64 - item_len as i64,
            item_len as i64,
            "google",
        );
    }
    if !declares_motion_photo(&text) {
        if let Some(mv) = parse_micro_video_offset(&text) {
            return clamped(file_size as i64 - mv as i64, mv as i64, "google");
        }
    }
    if let Some(t) = tail {
        if let Some((offset, size)) = scan_ftyp(t, file_size) {
            let tail_text = text_of(t);
            let vendor = if contains_ascii_ci(head, "MotionPhoto_Data")
                || contains_ascii_ci(head, "SEFT")
                || contains_ascii_ci(head, "Samsung")
                || contains_ascii_ci(tail_text.as_bytes(), "MotionPhoto_Data")
                || contains_ascii_ci(tail_text.as_bytes(), "SEFT")
            {
                "samsung"
            } else {
                "generic"
            };
            return clamped(offset as i64, size as i64, vendor);
        }
    }
    if let Some((offset, size)) = find_mpvd_box(head, file_size) {
        let vendor = if contains_ascii_ci(head, "Huawei")
            || contains_ascii_ci(head, "Harmony")
            || contains_ascii_ci(head, "com.huawei")
            || contains_ascii_ci(head, "hwmp")
        {
            "huawei"
        } else if matches!(ext, "heic" | "heif" | "avif") {
            "heic"
        } else {
            "generic"
        };
        return clamped(offset as i64, size as i64, vendor);
    }
    None
}

pub async fn read_image_meta(file: &str, file_size: Option<u64>) -> ImageMeta {
    let mut size = file_size.unwrap_or(0);
    let mut head = Vec::new();
    let mut tail: Option<Vec<u8>> = None;
    let mut trailing: Option<(u64, u64, String)> = None;
    let mut jb: Option<Vec<u8>> = None;
    let read_res: Result<(), std::io::Error> = async {
        let mut f = tokio::fs::File::open(file).await?;
        let mut buf = vec![0u8; HEAD_BYTES as usize];
        let n = f.read(&mut buf).await?;
        buf.truncate(n);
        if size == 0 {
            size = f.metadata().await?.len();
        }
        let ext = extension_of(file);
        if has_live_hint(&buf, file) {
            if size > HEAD_BYTES {
                let tail_len = size.min(TAIL_SCAN_BYTES);
                let mut tb = vec![0u8; tail_len as usize];
                f.seek(SeekFrom::Start(size - tail_len)).await?;
                let mut read_total = 0usize;
                while read_total < tb.len() {
                    let r = f.read(&mut tb[read_total..]).await?;
                    if r == 0 {
                        break;
                    }
                    read_total += r;
                }
                tb.truncate(read_total);
                tail = Some(tb);
            } else {
                tail = Some(buf.clone());
            }
        } else if matches!(ext.as_str(), "jpg" | "jpeg") && size > 3 * 1024 * 1024 {
            let want = size.min(4 * 1024 * 1024);
            if want > buf.len() as u64 {
                let mut jb4 = vec![0u8; want as usize];
                f.seek(SeekFrom::Start(0)).await?;
                let mut total = 0usize;
                while total < jb4.len() {
                    let r = f.read(&mut jb4[total..]).await?;
                    if r == 0 {
                        break;
                    }
                    total += r;
                }
                jb4.truncate(total);
                trailing = detect_trailing_jpeg_mp4(&jb4, size);
                jb = Some(jb4);
            } else {
                trailing = detect_trailing_jpeg_mp4(&buf, size);
            }
        }
        head = buf;
        Ok(())
    }
    .await;
    if read_res.is_err() {
        return ImageMeta::empty(file);
    }
    let ext = extension_of(file);
    let is_jpeg = matches!(ext.as_str(), "jpg" | "jpeg")
        || (head.first() == Some(&0xff) && head.get(1) == Some(&0xd8));
    let is_png = ext == "png" || (head.len() >= 8 && be_u32(&head, 0) == Some(0x89504e47));
    let (mut width, mut height) = if is_jpeg {
        jpeg_dimensions(&head)
    } else if is_png {
        png_dimensions(&head)
    } else {
        imagesize_dimensions(&head, &ext)
    };
    if width.is_none()
        && matches!(
            ext.as_str(),
            "webp" | "heic" | "heif" | "avif" | "tif" | "tiff"
        )
    {
        (width, height) = imagesize_dimensions_from_file(file).await;
    }
    let parsed = parse_container_exif(file, &ext, &head, jb.as_deref()).await;
    let live = if let Some(t) = trailing {
        Some(t)
    } else {
        detect_embedded_video(&head, size, tail.as_deref(), &ext)
    };
    let (live_size, live_offset, live_vendor) = match live {
        Some((offset, sz, vendor)) => (Some(sz as i64), Some(offset as i64), vendor),
        None => (None, None, String::new()),
    };
    ImageMeta {
        width,
        height,
        taken_at: parsed.taken_at.or_else(|| parse_file_name_date(file)),
        mime: mime_of(file),
        latitude: parsed.latitude,
        longitude: parsed.longitude,
        camera: parsed.camera,
        make: parsed.make,
        lens: parsed.lens,
        software: parsed.software,
        orientation: parsed.orientation,
        iso: parsed.iso,
        f_number: parsed.f_number,
        exposure_time: parsed.exposure_time,
        focal_length: parsed.focal_length,
        media_kind: "image",
        duration_ms: None,
        live_kind: if live_size.is_some() { "motion" } else { "" },
        live_size,
        live_offset,
        live_vendor,
        live_path: String::new(),
    }
}

fn parse_iso_utc(text: &str) -> Option<i64> {
    let t = text.trim();
    let b = t.as_bytes();
    if b.len() < 19
        || b[4] != b'-'
        || b[7] != b'-'
        || (b[10] != b'T' && b[10] != b' ')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let y: i64 = t[0..4].parse().ok()?;
    let mo: i64 = t[5..7].parse().ok()?;
    let d: i64 = t[8..10].parse().ok()?;
    let h: i64 = t[11..13].parse().ok()?;
    let mi: i64 = t[14..16].parse().ok()?;
    let s: i64 = t[17..19].parse().ok()?;
    if !valid_date(y, mo, d, h, mi, s) {
        return None;
    }
    let days = civil_to_days(y, mo, d);
    let mut epoch = days * 86400 + h * 3600 + mi * 60 + s;
    // 时区偏移（+08:00 / -05:00）
    let rest = &t[19..];
    if let Some(pos) = rest.find('+').or_else(|| rest.find('-')) {
        let sign = if rest.as_bytes()[pos] == b'+' { 1 } else { -1 };
        let tz = &rest[pos + 1..];
        if tz.len() >= 2 {
            let hh: i64 = tz[0..2].parse().unwrap_or(0);
            let mm: i64 = tz.get(3..5).and_then(|x| x.parse().ok()).unwrap_or(0);
            epoch -= sign * (hh * 3600 + mm * 60);
        }
    }
    Some(epoch)
}

async fn read_video_meta(abs: &str) -> ImageMeta {
    let args: Vec<String> = [
        "-v",
        "error",
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
        "-select_streams",
        "v:0",
        abs,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let (_code, stdout) = crate::video::ffmpeg_media::run_ffprobe_out(&args, 20_000).await;
    let mut width: Option<i64> = None;
    let mut height: Option<i64> = None;
    let mut duration_ms: Option<i64> = None;
    let mut taken_at: Option<i64> = None;
    if let Ok(j) = serde_json::from_str::<Value>(&stdout) {
        let s = j
            .get("streams")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first());
        if let Some(s) = s {
            width = s.get("width").and_then(|v| v.as_i64());
            height = s.get("height").and_then(|v| v.as_i64());
            let mut rot = s
                .get("tags")
                .and_then(|t| t.get("rotate"))
                .and_then(|v| v.as_str())
                .and_then(|x| x.parse::<f64>().ok())
                .filter(|x| x.is_finite() && *x != 0.0)
                .map(|x| (x.abs() as i64) % 360);
            if rot.is_none() {
                if let Some(list) = s.get("side_data_list").and_then(|v| v.as_array()) {
                    for d in list {
                        if let Some(r) = d.get("rotation").and_then(|v| v.as_f64()) {
                            if r != 0.0 {
                                rot = Some((r.abs() as i64) % 360);
                                break;
                            }
                        }
                    }
                }
            }
            if matches!(rot, Some(90) | Some(270)) {
                std::mem::swap(&mut width, &mut height);
            }
        }
        let dur = s
            .and_then(|x| x.get("duration"))
            .or_else(|| j.get("format").and_then(|f| f.get("duration")))
            .and_then(|v| match v {
                Value::String(t) => t.parse::<f64>().ok(),
                Value::Number(n) => n.as_f64(),
                _ => None,
            });
        if let Some(d) = dur {
            if d.is_finite() && d > 0.0 {
                duration_ms = Some((d * 1000.0).round() as i64);
            }
        }
        let ct = j
            .get("format")
            .and_then(|f| f.get("tags"))
            .and_then(|t| t.get("creation_time"))
            .or_else(|| {
                s.and_then(|x| x.get("tags"))
                    .and_then(|t| t.get("creation_time"))
            })
            .and_then(|v| v.as_str());
        if let Some(ct) = ct {
            taken_at = parse_iso_utc(ct);
        }
    }
    ImageMeta {
        width,
        height,
        taken_at,
        mime: mime_of(abs),
        latitude: None,
        longitude: None,
        camera: None,
        make: None,
        lens: None,
        software: None,
        orientation: None,
        iso: None,
        f_number: None,
        exposure_time: None,
        focal_length: None,
        media_kind: "video",
        duration_ms,
        live_kind: "",
        live_size: None,
        live_offset: None,
        live_vendor: String::new(),
        live_path: String::new(),
    }
}

#[derive(Clone)]
pub struct PairHit {
    pub path: String,
    pub size: u64,
}

pub fn build_pair_index(dir: &Path) -> HashMap<String, PairHit> {
    let mut out = HashMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    let mut by_stem: HashMap<String, Vec<(String, String)>> = HashMap::new();
    let rank = |ext: &str| match ext {
        ".mov" => 0,
        ".mp4" => 1,
        ".m4v" => 2,
        _ => 99,
    };
    for e in entries.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_string();
        let ext = Path::new(&name)
            .extension()
            .map(|x| format!(".{}", x.to_string_lossy().to_lowercase()))
            .unwrap_or_default();
        if !matches!(ext.as_str(), ".mov" | ".mp4" | ".m4v") {
            continue;
        }
        let stem = Path::new(&name)
            .file_stem()
            .map(|x| x.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        by_stem.entry(stem).or_default().push((ext, name));
    }
    for (stem, mut cands) in by_stem {
        cands.sort_by(|a, b| {
            rank(&a.0)
                .cmp(&rank(&b.0))
                .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
        });
        for (_ext, name) in cands {
            let p = dir.join(&name);
            if let Ok(st) = std::fs::metadata(&p) {
                if st.is_file() && st.len() >= PAIR_MIN_BYTES {
                    out.insert(
                        stem.clone(),
                        PairHit {
                            path: p.to_string_lossy().to_string(),
                            size: st.len(),
                        },
                    );
                    break;
                }
            }
        }
    }
    out
}

pub async fn read_media_meta(abs: &str, size: u64, paired: Option<&PairHit>) -> ImageMeta {
    if is_video_file(abs) {
        return read_video_meta(abs).await;
    }
    let mut meta = read_image_meta(abs, Some(size)).await;
    if meta.live_kind.is_empty() && is_image_file(abs) {
        let hit = if let Some(p) = paired {
            Some(p.clone())
        } else {
            let path = Path::new(abs);
            let dir = path.parent().unwrap_or(Path::new("."));
            let stem = path
                .file_stem()
                .map(|x| x.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            build_pair_index(dir).get(&stem).cloned()
        };
        if let Some(hit) = hit {
            meta.live_kind = "apple";
            meta.live_size = Some(hit.size as i64);
            meta.live_path = hit.path;
        }
    }
    meta
}

const BASE32: &[u8] = b"0123456789bcdefghjkmnpqrstuvwxyz";

pub fn geohash_encode(lat: f64, lng: f64, precision: i32) -> String {
    if !lat.is_finite() || !lng.is_finite() || !(1..=12).contains(&precision) {
        return String::new();
    }
    let lat_bits = (5 * precision) / 2;
    let lng_bits = (5 * precision + 1) / 2;
    let cell_lat = 180.0 / (2f64.powi(lat_bits));
    let cell_lng = 360.0 / (2f64.powi(lng_bits));
    let max_lat = 2i64.pow(lat_bits as u32) - 1;
    let max_lng = 2i64.pow(lng_bits as u32) - 1;
    let lat_idx = (((lat + 90.0) / cell_lat).floor() as i64).clamp(0, max_lat);
    let lng_idx = (((lng + 180.0) / cell_lng).floor() as i64).clamp(0, max_lng);
    let total = (5 * precision) as usize;
    let mut out = String::new();
    let mut acc = 0u8;
    let mut used = 0;
    for i in 0..total {
        let bit = if i % 2 == 0 {
            let pos = lng_bits as usize - 1 - (i / 2);
            ((lng_idx >> pos) & 1) as u8
        } else {
            let pos = lat_bits as usize - 1 - (i / 2);
            ((lat_idx >> pos) & 1) as u8
        };
        acc = (acc << 1) | bit;
        used += 1;
        if used == 5 {
            out.push(BASE32[acc as usize] as char);
            acc = 0;
            used = 0;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geohash_known_vector() {
        assert_eq!(geohash_encode(57.64911, 10.40744, 11), "u4pruydqqvj");
    }

    #[test]
    fn filename_date_compact() {
        assert_eq!(
            parse_file_name_date("IMG_20240102_123456.jpg"),
            Some(local_epoch(2024, 1, 2, 12, 34, 56))
        );
        assert_eq!(
            parse_file_name_date("2024-01-02 12.34.56.png"),
            Some(local_epoch(2024, 1, 2, 12, 34, 56))
        );
        assert_eq!(parse_file_name_date("plain.jpg"), None);
    }

    #[test]
    fn extension_and_mime() {
        assert_eq!(mime_of("a/B.JPG"), "image/jpeg");
        assert!(is_media_file("x.mp4"));
        assert!(!is_media_file("x.insv"));
    }

    // ---------- EXIF fixture builders ----------

    fn u16_b(le: bool, v: u16) -> [u8; 2] {
        if le { v.to_le_bytes() } else { v.to_be_bytes() }
    }

    fn u32_b(le: bool, v: u32) -> [u8; 4] {
        if le { v.to_le_bytes() } else { v.to_be_bytes() }
    }

    fn rat_b(le: bool, n: u32, d: u32) -> [u8; 8] {
        let mut out = [0u8; 8];
        out[..4].copy_from_slice(&u32_b(le, n));
        out[4..].copy_from_slice(&u32_b(le, d));
        out
    }

    struct TiffBuilder {
        le: bool,
        ifd0: Vec<(u16, u16, u32, Vec<u8>)>,
        exif: Vec<(u16, u16, u32, Vec<u8>)>,
        gps: Vec<(u16, u16, u32, Vec<u8>)>,
    }

    impl TiffBuilder {
        fn new(le: bool) -> Self {
            Self {
                le,
                ifd0: Vec::new(),
                exif: Vec::new(),
                gps: Vec::new(),
            }
        }

        fn ifd0(&mut self, tag: u16, ty: u16, count: u32, data: &[u8]) -> &mut Self {
            self.ifd0.push((tag, ty, count, data.to_vec()));
            self
        }

        fn exif(&mut self, tag: u16, ty: u16, count: u32, data: &[u8]) -> &mut Self {
            self.exif.push((tag, ty, count, data.to_vec()));
            self
        }

        fn gps(&mut self, tag: u16, ty: u16, count: u32, data: &[u8]) -> &mut Self {
            self.gps.push((tag, ty, count, data.to_vec()));
            self
        }

        fn build(&self) -> Vec<u8> {
            let le = self.le;
            let mut ifd0 = self.ifd0.clone();
            let has_exif = !self.exif.is_empty();
            let has_gps = !self.gps.is_empty();
            if has_exif {
                ifd0.push((0x8769, 4, 1, Vec::new()));
            }
            if has_gps {
                ifd0.push((0x8825, 4, 1, Vec::new()));
            }
            let dir_size = |n: usize| 2 + n * 12 + 4;
            let ifd0_off = 8usize;
            let exif_off = if has_exif {
                ifd0_off + dir_size(ifd0.len())
            } else {
                0
            };
            let gps_off = if has_gps {
                ifd0_off
                    + dir_size(ifd0.len())
                    + if has_exif {
                        dir_size(self.exif.len())
                    } else {
                        0
                    }
            } else {
                0
            };
            let data_base = ifd0_off
                + dir_size(ifd0.len())
                + if has_exif {
                    dir_size(self.exif.len())
                } else {
                    0
                }
                + if has_gps { dir_size(self.gps.len()) } else { 0 };

            let mut data: Vec<u8> = Vec::new();
            let encode = |entries: &[(u16, u16, u32, Vec<u8>)],
                          ptrs: &[(u16, u32)],
                          data: &mut Vec<u8>|
             -> Vec<u8> {
                let mut out = Vec::new();
                out.extend_from_slice(&u16_b(le, entries.len() as u16));
                for (tag, ty, count, val) in entries {
                    out.extend_from_slice(&u16_b(le, *tag));
                    out.extend_from_slice(&u16_b(le, *ty));
                    out.extend_from_slice(&u32_b(le, *count));
                    if let Some((_, off)) = ptrs.iter().find(|(t, _)| t == tag) {
                        out.extend_from_slice(&u32_b(le, *off));
                    } else if val.len() <= 4 && !val.is_empty() {
                        let mut v = val.clone();
                        v.resize(4, 0);
                        out.extend_from_slice(&v);
                    } else {
                        let off = data_base + data.len();
                        out.extend_from_slice(&u32_b(le, off as u32));
                        data.extend_from_slice(val);
                        if data.len() % 2 == 1 {
                            data.push(0);
                        }
                    }
                }
                out.extend_from_slice(&u32_b(le, 0));
                out
            };

            let mut ptrs0: Vec<(u16, u32)> = Vec::new();
            if has_exif {
                ptrs0.push((0x8769, exif_off as u32));
            }
            if has_gps {
                ptrs0.push((0x8825, gps_off as u32));
            }
            let e0 = encode(&ifd0, &ptrs0, &mut data);
            let e1 = if has_exif {
                encode(&self.exif, &[], &mut data)
            } else {
                Vec::new()
            };
            let e2 = if has_gps {
                encode(&self.gps, &[], &mut data)
            } else {
                Vec::new()
            };

            let mut out = Vec::new();
            if le {
                out.extend_from_slice(&[b'I', b'I', 0x2A, 0x00]);
            } else {
                out.extend_from_slice(&[b'M', b'M', 0x00, 0x2A]);
            }
            out.extend_from_slice(&u32_b(le, 8));
            out.extend_from_slice(&e0);
            out.extend_from_slice(&e1);
            out.extend_from_slice(&e2);
            out.extend_from_slice(&data);
            out
        }
    }

    fn jpeg_with_exif(tiff: &[u8]) -> Vec<u8> {
        let mut j = vec![0xFFu8, 0xD8];
        let len = 2 + 6 + tiff.len();
        j.extend_from_slice(&[0xFF, 0xE1]);
        j.extend_from_slice(&(len as u16).to_be_bytes());
        j.extend_from_slice(b"Exif\0\0");
        j.extend_from_slice(tiff);
        // SOF0: 8-bit, height=1080, width=1920, 1 component
        let h: u16 = 1080;
        let w: u16 = 1920;
        let sof = [
            8u8,
            (h >> 8) as u8,
            (h & 0xff) as u8,
            (w >> 8) as u8,
            (w & 0xff) as u8,
            1,
            1,
            0x11,
            0,
        ];
        j.extend_from_slice(&[0xFF, 0xC0]);
        j.extend_from_slice(&((sof.len() + 2) as u16).to_be_bytes());
        j.extend_from_slice(&sof);
        j.extend_from_slice(&[0xFF, 0xD9]);
        j
    }

    fn gps_triple(le: bool, d: u32, m: u32, s: u32) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&rat_b(le, d, 1));
        v.extend_from_slice(&rat_b(le, m, 1));
        v.extend_from_slice(&rat_b(le, s, 1));
        v
    }

    fn png_with_exif(tiff: &[u8]) -> Vec<u8> {
        fn chunk(out: &mut Vec<u8>, ty: &[u8; 4], data: &[u8]) {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(ty);
            out.extend_from_slice(data);
            let mut c = flate2::Crc::new();
            c.update(ty);
            c.update(data);
            out.extend_from_slice(&c.sum().to_be_bytes());
        }
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&800u32.to_be_bytes());
        ihdr.extend_from_slice(&600u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        chunk(&mut out, b"IHDR", &ihdr);
        chunk(&mut out, b"eXIf", tiff);
        chunk(&mut out, b"IEND", &[]);
        out
    }

    fn webp_with_exif(tiff: &[u8]) -> Vec<u8> {
        let padded = tiff.len() + (tiff.len() % 2);
        let vp8x: [u8; 10] = [
            0x08,
            0,
            0,
            0, // flags: EXIF bit set, 3 reserved bytes
            (800 - 1) as u8,
            ((800 - 1) >> 8) as u8,
            ((800 - 1) >> 16) as u8,
            (600 - 1) as u8,
            ((600 - 1) >> 8) as u8,
            ((600 - 1) >> 16) as u8,
        ];
        let riff_payload_len = 4 + 8 + vp8x.len() + 8 + padded;
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(riff_payload_len as u32).to_le_bytes());
        out.extend_from_slice(b"WEBP");
        out.extend_from_slice(b"VP8X");
        out.extend_from_slice(&(vp8x.len() as u32).to_le_bytes());
        out.extend_from_slice(&vp8x);
        out.extend_from_slice(b"EXIF");
        out.extend_from_slice(&(tiff.len() as u32).to_le_bytes());
        out.extend_from_slice(tiff);
        if tiff.len() % 2 == 1 {
            out.push(0);
        }
        out
    }

    #[test]
    fn exif_maps_camera_fields_le_and_be() {
        let model = b"iPhone 15 Pro\0";
        let lens = b"iPhone 15 Pro back triple camera\0";
        let software = b"17.5.1\0";
        let make = b"Apple\0";
        let dt = b"2024:01:02 12:00:00\0";
        for le in [true, false] {
            let mut tb = TiffBuilder::new(le);
            tb.ifd0(0x010F, 2, make.len() as u32, make)
                .ifd0(0x0110, 2, model.len() as u32, model)
                .ifd0(0x0131, 2, software.len() as u32, software)
                .ifd0(0x0112, 3, 1, &u16_b(le, 6))
                .exif(0x8827, 3, 1, &u16_b(le, 100))
                .exif(0xA434, 2, lens.len() as u32, lens)
                .exif(0x829D, 5, 1, &rat_b(le, 178, 100))
                .exif(0x829A, 5, 1, &rat_b(le, 1, 120))
                .exif(0x920A, 5, 1, &rat_b(le, 6765, 1000))
                .exif(0x9003, 2, dt.len() as u32, dt);
            let m = parse_exif_from_reader(&mut std::io::Cursor::new(jpeg_with_exif(&tb.build())));
            assert_eq!(m.camera.as_deref(), Some("iPhone 15 Pro"));
            assert_eq!(m.make.as_deref(), Some("Apple"));
            assert_eq!(m.software.as_deref(), Some("17.5.1"));
            assert_eq!(m.lens.as_deref(), Some("iPhone 15 Pro back triple camera"));
            assert_eq!(m.orientation, Some(6));
            assert_eq!(m.iso, Some(100));
            assert!((m.f_number.unwrap() - 1.78).abs() < 1e-9);
            assert!((m.exposure_time.unwrap() - 1.0 / 120.0).abs() < 1e-9);
            assert!((m.focal_length.unwrap() - 6.765).abs() < 1e-9);
        }
    }

    #[test]
    fn exif_ascii_trims_nul_and_blank() {
        let model = b"Pixel 8 \0";
        let blank = b"   \0";
        let nul = b"\0";
        let mut tb = TiffBuilder::new(true);
        tb.ifd0(0x0110, 2, model.len() as u32, model)
            .ifd0(0x0131, 2, blank.len() as u32, blank)
            .exif(0xA434, 2, nul.len() as u32, nul);
        let m = parse_exif_from_reader(&mut std::io::Cursor::new(jpeg_with_exif(&tb.build())));
        assert_eq!(m.camera.as_deref(), Some("Pixel 8"));
        assert_eq!(m.software, None);
        assert_eq!(m.lens, None);
    }

    #[test]
    fn exif_maps_gps_and_negative_ref() {
        for le in [true, false] {
            let lat = gps_triple(le, 31, 14, 15);
            let lng = gps_triple(le, 121, 28, 30);
            let mut tb = TiffBuilder::new(le);
            tb.gps(0x0001, 2, 2, b"N\0")
                .gps(0x0002, 5, 3, &lat)
                .gps(0x0003, 2, 2, b"W\0")
                .gps(0x0004, 5, 3, &lng);
            let m = parse_exif_from_reader(&mut std::io::Cursor::new(jpeg_with_exif(&tb.build())));
            let want_lat = 31.0 + 14.0 / 60.0 + 15.0 / 3600.0;
            let want_lng = -(121.0 + 28.0 / 60.0 + 30.0 / 3600.0);
            assert!((m.latitude.unwrap() - want_lat).abs() < 1e-6);
            assert!((m.longitude.unwrap() - want_lng).abs() < 1e-6);
        }
    }

    #[test]
    fn exif_rejects_zero_gps_and_out_of_range() {
        for le in [true, false] {
            // (0,0) → 都 None
            let zero = gps_triple(le, 0, 0, 0);
            let mut tb = TiffBuilder::new(le);
            tb.gps(0x0001, 2, 2, b"N\0")
                .gps(0x0002, 5, 3, &zero)
                .gps(0x0003, 2, 2, b"E\0")
                .gps(0x0004, 5, 3, &zero);
            let m = parse_exif_from_reader(&mut std::io::Cursor::new(jpeg_with_exif(&tb.build())));
            assert_eq!(m.latitude, None);
            assert_eq!(m.longitude, None);

            // lat=91 越界，lng=10 合法 → 两者都 None
            let lat91 = gps_triple(le, 91, 0, 0);
            let lng10 = gps_triple(le, 10, 0, 0);
            let mut tb = TiffBuilder::new(le);
            tb.gps(0x0001, 2, 2, b"N\0")
                .gps(0x0002, 5, 3, &lat91)
                .gps(0x0003, 2, 2, b"E\0")
                .gps(0x0004, 5, 3, &lng10);
            let m = parse_exif_from_reader(&mut std::io::Cursor::new(jpeg_with_exif(&tb.build())));
            assert_eq!(m.latitude, None);
            assert_eq!(m.longitude, None);
        }
    }

    #[test]
    fn exif_taken_at_uses_offset_time_when_present() {
        let dt = b"2024:01:02 12:00:00\0";
        let off = b"+09:00\0";
        let mut tb = TiffBuilder::new(true);
        tb.exif(0x9003, 2, dt.len() as u32, dt)
            .exif(0x9011, 2, off.len() as u32, off);
        let m = parse_exif_from_reader(&mut std::io::Cursor::new(jpeg_with_exif(&tb.build())));
        assert_eq!(
            m.taken_at,
            Some(civil_to_days(2024, 1, 2) * 86400 + 3 * 3600)
        );
    }

    #[test]
    fn exif_taken_at_without_offset_matches_local_epoch() {
        let dt = b"2024:01:02 12:00:00\0";
        let mut tb = TiffBuilder::new(true);
        tb.exif(0x9003, 2, dt.len() as u32, dt);
        let m = parse_exif_from_reader(&mut std::io::Cursor::new(jpeg_with_exif(&tb.build())));
        assert_eq!(m.taken_at, Some(local_epoch(2024, 1, 2, 12, 0, 0)));
    }

    #[test]
    fn exif_bad_date_rejected() {
        for raw in [
            &b"1899:01:01 00:00:00\0"[..],
            &b"2024:13:01 00:00:00\0"[..],
            &b"2024:02:30 00:00:00\0"[..],
        ] {
            let mut tb = TiffBuilder::new(true);
            tb.exif(0x9003, 2, raw.len() as u32, raw);
            let m = parse_exif_from_reader(&mut std::io::Cursor::new(jpeg_with_exif(&tb.build())));
            assert_eq!(m.taken_at, None);
        }
    }

    #[test]
    fn exif_iso_zero_becomes_none() {
        let mut tb = TiffBuilder::new(true);
        tb.exif(0x8827, 3, 1, &u16_b(true, 0))
            .exif(0x829D, 5, 1, &rat_b(true, 0, 1))
            .exif(0x829A, 5, 1, &rat_b(true, 1, 0));
        let m = parse_exif_from_reader(&mut std::io::Cursor::new(jpeg_with_exif(&tb.build())));
        assert_eq!(m.iso, None);
        assert_eq!(m.f_number, None);
        assert_eq!(m.exposure_time, None);
    }

    // ---------- Task 2 tests ----------

    #[test]
    fn jpeg_and_png_dimensions_read_from_headers() {
        let tiff = TiffBuilder::new(true).build();
        assert_eq!(
            jpeg_dimensions(&jpeg_with_exif(&tiff)),
            (Some(1920), Some(1080))
        );
        assert_eq!(
            png_dimensions(&png_with_exif(&tiff)),
            (Some(800), Some(600))
        );
    }

    #[tokio::test]
    async fn read_image_meta_jpeg_parses_exif_and_dims() {
        let model = b"iPhone 15 Pro\0";
        let dt = b"2024:01:02 12:00:00\0";
        let mut tb = TiffBuilder::new(true);
        tb.ifd0(0x0110, 2, model.len() as u32, model)
            .exif(0x9003, 2, dt.len() as u32, dt);
        let dir = std::env::temp_dir().join(format!("colanas_exif_t1_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.jpg");
        std::fs::write(&path, jpeg_with_exif(&tb.build())).unwrap();
        let m = read_image_meta(path.to_str().unwrap(), None).await;
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(m.width, Some(1920));
        assert_eq!(m.height, Some(1080));
        assert_eq!(m.camera.as_deref(), Some("iPhone 15 Pro"));
        assert_eq!(m.taken_at, Some(local_epoch(2024, 1, 2, 12, 0, 0)));
        assert_eq!(m.mime, "image/jpeg");
    }

    #[tokio::test]
    async fn read_image_meta_jpeg_falls_back_to_filename_date() {
        let h: u16 = 1080;
        let w: u16 = 1920;
        let sof = [
            8u8,
            (h >> 8) as u8,
            (h & 0xff) as u8,
            (w >> 8) as u8,
            (w & 0xff) as u8,
            1,
            1,
            0x11,
            0,
        ];
        let mut jpeg = vec![0xFFu8, 0xD8, 0xFF, 0xC0];
        jpeg.extend_from_slice(&((sof.len() + 2) as u16).to_be_bytes());
        jpeg.extend_from_slice(&sof);
        jpeg.extend_from_slice(&[0xFF, 0xD9]);
        let dir = std::env::temp_dir().join(format!("colanas_exif_t2_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("IMG_20240102_123456.jpg");
        std::fs::write(&path, &jpeg).unwrap();
        let m = read_image_meta(path.to_str().unwrap(), None).await;
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(m.taken_at, Some(local_epoch(2024, 1, 2, 12, 34, 56)));
    }

    #[test]
    fn motion_photo_detection_still_works_after_refactor() {
        let mut head = vec![0u8; 64];
        head.extend_from_slice(b"GCamera:MicroVideoOffset=\"100000\"");
        assert_eq!(
            detect_embedded_video(&head, 200_000, None, "jpg"),
            Some((100_000, 100_000, "google".into()))
        );
    }

    // ---------- Task 3 tests ----------

    #[tokio::test]
    async fn parse_container_exif_png_and_webp_via_file() {
        let model = b"iPhone 15 Pro\0";
        let dt = b"2024:01:02 12:00:00\0";
        let mut tb = TiffBuilder::new(true);
        tb.ifd0(0x0110, 2, model.len() as u32, model)
            .exif(0x9003, 2, dt.len() as u32, dt);
        let tiff = tb.build();
        let dir = std::env::temp_dir().join(format!("colanas_exif_t3_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png_path = dir.join("a.png");
        let webp_path = dir.join("a.webp");
        std::fs::write(&png_path, png_with_exif(&tiff)).unwrap();
        std::fs::write(&webp_path, webp_with_exif(&tiff)).unwrap();
        let mp = parse_container_exif(png_path.to_str().unwrap(), "png", &[], None).await;
        let mw = parse_container_exif(webp_path.to_str().unwrap(), "webp", &[], None).await;
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(mp.camera.as_deref(), Some("iPhone 15 Pro"));
        assert!(mp.taken_at.is_some());
        assert_eq!(mw.camera.as_deref(), Some("iPhone 15 Pro"));
        assert!(mw.taken_at.is_some());
    }

    #[tokio::test]
    async fn parse_container_exif_heic_fixture_parsed() {
        let p = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/exif/sample_heic.heic"
        );
        let m = parse_container_exif(p, "heic", &[], None).await;
        assert_eq!(m.camera.as_deref(), Some("iPhone 15 Pro"));
        assert_eq!(
            m.taken_at,
            Some(civil_to_days(2024, 1, 2) * 86400 + 3 * 3600)
        );
        let lat = m.latitude.unwrap();
        let lng = m.longitude.unwrap();
        assert!((lat - (31.0 + 14.0 / 60.0 + 15.0 / 3600.0)).abs() < 1e-6);
        assert!((lng - (121.0 + 28.0 / 60.0 + 30.0 / 3600.0)).abs() < 1e-6);
    }

    #[tokio::test]
    async fn parse_container_exif_unknown_ext_and_missing_file_default() {
        assert_eq!(
            parse_container_exif("Z:\\nope\\x.jpg", "jpg", b"", None)
                .await
                .camera,
            None
        );
        assert_eq!(
            parse_container_exif("Z:\\nope\\x.heic", "heic", b"", None)
                .await
                .taken_at,
            None
        );
        let m = parse_container_exif("x.bmp", "bmp", b"BM...", None).await;
        assert!(m.taken_at.is_none() && m.camera.is_none());
    }

    // ---------- Task 4 tests ----------

    fn parse_bounded(jpeg: Vec<u8>) -> (ParsedImage, u128) {
        let (tx, rx) = std::sync::mpsc::channel();
        let start = std::time::Instant::now();
        let handle = std::thread::spawn(move || {
            let m = parse_exif_from_reader(&mut std::io::Cursor::new(&jpeg));
            let _ = tx.send(m);
        });
        let m = rx
            .recv_timeout(std::time::Duration::from_millis(1000))
            .expect("parser hung on malformed input");
        let _ = handle.join();
        (m, start.elapsed().as_millis())
    }

    #[test]
    fn malformed_tiff_never_panics() {
        // 1) truncated TIFF
        let truncated = jpeg_with_exif(b"II*\x00\x08\x00\x00\x00\x02\x00");
        let (m, _) = parse_bounded(truncated);
        assert!(m.is_empty());

        // 2) huge IFD count without entry data
        let huge = jpeg_with_exif(b"II*\x00\x08\x00\x00\x00\xff\xff");
        let (m, ms) = parse_bounded(huge);
        assert!(m.is_empty());
        assert!(ms < 500, "huge count took {ms}ms");

        // 3) self-referencing Exif IFD pointer (0x8769 -> offset 8 itself)
        let self_ref = jpeg_with_exif(
            b"II*\x00\x08\x00\x00\x00\x01\x00\x69\x87\x04\x00\x01\x00\x00\x00\x08\x00\x00\x00\x00\x00\x00\x00",
        );
        let (m, ms) = parse_bounded(self_ref);
        assert!(m.is_empty());
        assert!(ms < 500, "self-ref IFD took {ms}ms");
    }

    #[tokio::test]
    async fn parse_container_exif_bounded_time() {
        assert_eq!(EXIF_PARSE_TIMEOUT, std::time::Duration::from_millis(1500));
        let mut fake = b"\x00\x00\x00\x18ftypheic\x00\x00\x00\x00mif1heic".to_vec();
        fake.resize(256 * 1024, 0);
        for (i, b) in fake.iter_mut().enumerate().skip(24) {
            *b = (i.wrapping_mul(37) & 0xff) as u8;
        }
        let dir = std::env::temp_dir().join(format!("colanas_exif_t4_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fake.heic");
        std::fs::write(&path, &fake).unwrap();
        let start = std::time::Instant::now();
        let m = parse_container_exif(path.to_str().unwrap(), "heic", &[], None).await;
        let elapsed = start.elapsed();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            elapsed < std::time::Duration::from_secs(3),
            "took {elapsed:?}"
        );
        assert!(m.is_empty());
    }

    // ---------- Task 5 test ----------

    #[test]
    fn media_ver_bumped_for_exif_rescan() {
        assert_eq!(MEDIA_VER, 4);
    }

    // ---------- O2 (phase 2) tests ----------

    #[test]
    fn imagesize_dimensions_covers_webp_heic_tiff_headers() {
        let tiff = TiffBuilder::new(true).build();
        let webp = webp_with_exif(&tiff);
        assert_eq!(imagesize_dimensions(&webp, "webp"), (Some(800), Some(600)));
        let heic = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/exif/sample_heic.heic"
        ))
        .unwrap();
        assert_eq!(imagesize_dimensions(&heic, "heic"), (Some(64), Some(64)));
        assert_eq!(imagesize_dimensions(b"not an image", "webp"), (None, None));
        assert_eq!(imagesize_dimensions(&webp, "bmp"), (None, None));
    }

    #[tokio::test]
    async fn read_image_meta_webp_and_heic_have_dimensions() {
        let model = b"iPhone 15 Pro\0";
        let mut tb = TiffBuilder::new(true);
        tb.ifd0(0x0110, 2, model.len() as u32, model);
        let tiff = tb.build();
        let dir = std::env::temp_dir().join(format!("colanas_exif_o2_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let webp_path = dir.join("a.webp");
        std::fs::write(&webp_path, webp_with_exif(&tiff)).unwrap();
        let mw = read_image_meta(webp_path.to_str().unwrap(), None).await;
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(mw.width, Some(800));
        assert_eq!(mw.height, Some(600));
        assert_eq!(mw.camera.as_deref(), Some("iPhone 15 Pro"));

        let heic_path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/exif/sample_heic.heic"
        );
        let mh = read_image_meta(heic_path, None).await;
        assert_eq!(mh.width, Some(64));
        assert_eq!(mh.height, Some(64));
        assert_eq!(mh.camera.as_deref(), Some("iPhone 15 Pro"));
    }

    #[tokio::test]
    async fn read_image_meta_tiff_has_dimensions() {
        let mut tb = TiffBuilder::new(true);
        tb.ifd0(0x0100, 4, 1, &u32_b(true, 1600))
            .ifd0(0x0101, 4, 1, &u32_b(true, 900));
        let dir = std::env::temp_dir().join(format!("colanas_exif_o2t_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.tif");
        std::fs::write(&p, tb.build()).unwrap();
        let m = read_image_meta(p.to_str().unwrap(), None).await;
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(m.width, Some(1600));
        assert_eq!(m.height, Some(900));
    }

    #[tokio::test]
    async fn imagesize_file_fallback_reads_dimensions() {
        let tiff = TiffBuilder::new(true).build();
        let dir = std::env::temp_dir().join(format!("colanas_exif_o2f_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.webp");
        std::fs::write(&p, webp_with_exif(&tiff)).unwrap();
        let got = imagesize_dimensions_from_file(p.to_str().unwrap()).await;
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got, (Some(800), Some(600)));
    }
}

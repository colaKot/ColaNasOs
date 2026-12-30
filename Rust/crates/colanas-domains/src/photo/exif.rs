//! 图片元数据解析（EXIF 经 kamadak-exif；GPS/文件名日期/配对视频/内嵌动态照片）+ 视频 ffprobe + geohash。
use std::collections::HashMap;
use std::path::Path;

use exif::Tag;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};

pub const MEDIA_VER: i64 = 3;
pub const LIVE_MIN_BYTES: u64 = 64 * 1024;
pub const PAIR_MIN_BYTES: u64 = 32 * 1024;
pub const TAIL_SCAN_BYTES: u64 = 4 * 1024 * 1024;
const HEAD_BYTES: u64 = 256 * 1024;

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

fn parse_exif_date(text: &str) -> Option<i64> {
    let (y, mo, d, h, mi, s) = parse_exif_date_parts(text)?;
    Some(local_epoch(y, mo, d, h, mi, s))
}

/// EXIF OffsetTime*：`±HH:MM` → 相对 UTC 的秒数（`+09:00` → 32400）。
fn parse_offset_time(text: &str) -> Option<i64> {
    let t = text.trim();
    let b = t.as_bytes();
    if b.len() != 6 || !b.iter().all(|c| c.is_ascii()) || (b[0] != b'+' && b[0] != b'-') || b[3] != b':' {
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
    let exif::Value::Ascii(v) = &f.value else { return None };
    let s = String::from_utf8_lossy(v.first()?);
    let t = s.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    if t.is_empty() { None } else { Some(t.to_string()) }
}

fn exif_uint(e: &exif::Exif, tag: Tag) -> Option<i64> {
    let f = exif_field(e, tag)?;
    f.value.get_uint(0).map(|v| v as i64)
}

fn exif_rational_f64(e: &exif::Exif, tag: Tag) -> Option<f64> {
    let f = exif_field(e, tag)?;
    let exif::Value::Rational(v) = &f.value else { return None };
    let x = v.first()?.to_f64();
    if x.is_finite() && x > 0.0 { Some(x) } else { None }
}

fn exif_gps_coord(e: &exif::Exif, val_tag: Tag, ref_tag: Tag) -> Option<f64> {
    let f = exif_field(e, val_tag)?;
    let exif::Value::Rational(v) = &f.value else { return None };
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
    let exif = match exif::Reader::new().continue_on_error(true).read_from_container(r) {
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
    out.lens = exif_ascii_trim(&exif, Tag::LensModel).or_else(|| exif_ascii_trim(&exif, Tag::LensMake));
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

fn s_or_zero(v: i64) -> i64 {
    v
}

struct Tiff<'a> {
    buf: &'a [u8],
    little: bool,
}

impl<'a> Tiff<'a> {
    fn u16_at(&self, p: usize) -> Option<u16> {
        let b = self.buf.get(p..p + 2)?;
        Some(if self.little {
            u16::from_le_bytes([b[0], b[1]])
        } else {
            u16::from_be_bytes([b[0], b[1]])
        })
    }
    fn u32_at(&self, p: usize) -> Option<u32> {
        let b = self.buf.get(p..p + 4)?;
        Some(if self.little {
            u32::from_le_bytes([b[0], b[1], b[2], b[3]])
        } else {
            u32::from_be_bytes([b[0], b[1], b[2], b[3]])
        })
    }
}

fn tiff_view(buf: &[u8], tiff_start: usize) -> Option<Tiff<'_>> {
    if tiff_start + 8 > buf.len() {
        return None;
    }
    let order = &buf[tiff_start..tiff_start + 2];
    let little = match order {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    Some(Tiff { buf, little })
}

fn ascii_value(buf: &[u8], v: &Tiff<'_>, entry: usize, tiff_start: usize) -> String {
    let Some(count) = v.u32_at(entry + 4) else {
        return String::new();
    };
    let count = count as usize;
    if count == 0 {
        return String::new();
    }
    let start = if count <= 4 {
        section(entry + 8, count)
    } else {
        let off = v.u32_at(entry + 8).unwrap_or(0) as usize;
        section(tiff_start + off, count)
    };
    let Some(raw) = start.and_then(|(s, c)| buf.get(s..s + c)) else {
        return String::new();
    };
    let text: String = raw
        .iter()
        .map(|&b| b as char)
        .collect::<String>()
        .trim_end_matches('\0')
        .trim()
        .to_string();
    text
}

fn section(start: usize, count: usize) -> Option<(usize, usize)> {
    if count == 0 {
        None
    } else {
        Some((start, count))
    }
}

fn rational_at(buf: &[u8], v: &Tiff<'_>, offset: usize) -> f64 {
    let Some(num) = v.u32_at(offset) else {
        return 0.0;
    };
    let Some(den) = v.u32_at(offset + 4) else {
        return 0.0;
    };
    if den == 0 {
        0.0
    } else {
        num as f64 / den as f64
    }
}

fn dms_to_deg(buf: &[u8], v: &Tiff<'_>, entry: usize, tiff_start: usize) -> Option<f64> {
    let count = v.u32_at(entry + 4)?;
    if count < 3 {
        return None;
    }
    let base = tiff_start + v.u32_at(entry + 8)? as usize;
    let deg = rational_at(buf, v, base);
    let min = rational_at(buf, v, base + 8);
    let sec = rational_at(buf, v, base + 16);
    if !deg.is_finite() || !min.is_finite() || !sec.is_finite() {
        return None;
    }
    let value = deg + min / 60.0 + sec / 3600.0;
    if value.is_finite() && value >= 0.0 {
        Some(value)
    } else {
        None
    }
}

fn read_tiff_gps(buf: &[u8], tiff_start: usize, ifd0_off: usize) -> Option<(f64, f64)> {
    let v = tiff_view(buf, tiff_start)?;
    let ifd0 = tiff_start + ifd0_off;
    let count = v.u16_at(ifd0)? as usize;
    let mut gps_ifd = 0usize;
    for i in 0..count {
        let entry = ifd0 + 2 + i * 12;
        if entry + 12 > buf.len() {
            return None;
        }
        if v.u16_at(entry)? == 0x8825 {
            gps_ifd = v.u32_at(entry + 8)? as usize;
            break;
        }
    }
    if gps_ifd == 0 {
        return None;
    }
    let gps = tiff_start + gps_ifd;
    let gps_count = v.u16_at(gps)? as usize;
    let (mut lat_ref, mut lng_ref) = (String::new(), String::new());
    let (mut lat, mut lng) = (None, None);
    for i in 0..gps_count {
        let entry = gps + 2 + i * 12;
        if entry + 12 > buf.len() {
            break;
        }
        match v.u16_at(entry)? {
            0x0001 => lat_ref = ascii_value(buf, &v, entry, tiff_start).to_uppercase(),
            0x0003 => lng_ref = ascii_value(buf, &v, entry, tiff_start).to_uppercase(),
            0x0002 => lat = dms_to_deg(buf, &v, entry, tiff_start),
            0x0004 => lng = dms_to_deg(buf, &v, entry, tiff_start),
            _ => {}
        }
    }
    let mut lat = lat?;
    let mut lng = lng?;
    if lat_ref == "S" {
        lat = -lat;
    }
    if lng_ref == "W" {
        lng = -lng;
    }
    if lat.abs() > 90.0 || lng.abs() > 180.0 || (lat == 0.0 && lng == 0.0) {
        return None;
    }
    Some((lat, lng))
}

fn ifd_entries(buf: &[u8], v: &Tiff<'_>, ifd: usize) -> Option<usize> {
    if ifd + 2 > buf.len() {
        return None;
    }
    v.u16_at(ifd).map(|n| n as usize)
}

fn read_tiff_date(buf: &[u8], tiff_start: usize, ifd0_off: usize) -> Option<i64> {
    let v = tiff_view(buf, tiff_start)?;
    let ifd0 = tiff_start + ifd0_off;
    let count = ifd_entries(buf, &v, ifd0)?;
    let mut exif_ifd = 0usize;
    for i in 0..count {
        let entry = ifd0 + 2 + i * 12;
        if entry + 12 > buf.len() {
            return None;
        }
        if v.u16_at(entry)? == 0x8769 {
            exif_ifd = v.u32_at(entry + 8)? as usize;
            break;
        }
    }
    if exif_ifd == 0 {
        return None;
    }
    let exif = tiff_start + exif_ifd;
    let ec = ifd_entries(buf, &v, exif)?;
    for i in 0..ec {
        let entry = exif + 2 + i * 12;
        if entry + 12 > buf.len() {
            return None;
        }
        let tag = v.u16_at(entry)?;
        if tag != 0x9003 && tag != 0x9004 {
            continue;
        }
        let off = tiff_start + v.u32_at(entry + 8)? as usize;
        if off + 19 > buf.len() {
            return None;
        }
        let text: String = buf[off..off + 19].iter().map(|&b| b as char).collect();
        return parse_exif_date(&text);
    }
    None
}

fn read_tiff_ascii(buf: &[u8], tiff_start: usize, ifd0_off: usize, tag: u16) -> Option<String> {
    let v = tiff_view(buf, tiff_start)?;
    let ifd0 = tiff_start + ifd0_off;
    let count = ifd_entries(buf, &v, ifd0)?;
    for i in 0..count {
        let entry = ifd0 + 2 + i * 12;
        if entry + 12 > buf.len() {
            return None;
        }
        if v.u16_at(entry)? == tag {
            let s = ascii_value(buf, &v, entry, tiff_start);
            return if s.is_empty() { None } else { Some(s) };
        }
    }
    None
}

fn tiff_short(v: &Tiff<'_>, entry: usize) -> Option<i64> {
    if v.u16_at(entry + 2)? != 3 {
        return None;
    }
    v.u16_at(entry + 8).map(|x| x as i64)
}

fn tiff_rational(buf: &[u8], v: &Tiff<'_>, entry: usize, tiff_start: usize) -> Option<f64> {
    if v.u16_at(entry + 2)? != 5 {
        return None;
    }
    let off = tiff_start + v.u32_at(entry + 8)? as usize;
    let value = rational_at(buf, v, off);
    if value.is_finite() && value > 0.0 {
        Some(value)
    } else {
        None
    }
}

#[derive(Default)]
struct TiffDetails {
    make: Option<String>,
    lens: Option<String>,
    software: Option<String>,
    orientation: Option<i64>,
    iso: Option<i64>,
    f_number: Option<f64>,
    exposure_time: Option<f64>,
    focal_length: Option<f64>,
}

fn read_tiff_details(buf: &[u8], tiff_start: usize, ifd0_off: usize) -> Option<TiffDetails> {
    let v = tiff_view(buf, tiff_start)?;
    let ifd0 = tiff_start + ifd0_off;
    let count = ifd_entries(buf, &v, ifd0)?;
    let mut out = TiffDetails::default();
    let mut exif_ifd = 0usize;
    for i in 0..count {
        let entry = ifd0 + 2 + i * 12;
        if entry + 12 > buf.len() {
            break;
        }
        match v.u16_at(entry)? {
            0x010f => {
                let s = ascii_value(buf, &v, entry, tiff_start);
                out.make = if s.is_empty() { None } else { Some(s) };
            }
            0x0131 => {
                let s = ascii_value(buf, &v, entry, tiff_start);
                out.software = if s.is_empty() { None } else { Some(s) };
            }
            0x0112 => out.orientation = tiff_short(&v, entry),
            0x8769 => exif_ifd = v.u32_at(entry + 8)? as usize,
            _ => {}
        }
    }
    if exif_ifd == 0 {
        return Some(out);
    }
    let exif = tiff_start + exif_ifd;
    let ec = ifd_entries(buf, &v, exif)?;
    for i in 0..ec {
        let entry = exif + 2 + i * 12;
        if entry + 12 > buf.len() {
            break;
        }
        match v.u16_at(entry)? {
            0x829d => out.f_number = tiff_rational(buf, &v, entry, tiff_start),
            0x829a => out.exposure_time = tiff_rational(buf, &v, entry, tiff_start),
            0x8827 => out.iso = tiff_short(&v, entry),
            0x920a => out.focal_length = tiff_rational(buf, &v, entry, tiff_start),
            0xa434 => {
                let s = ascii_value(buf, &v, entry, tiff_start);
                out.lens = if s.is_empty() { None } else { Some(s) };
            }
            _ => {}
        }
    }
    Some(out)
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
    width: Option<i64>,
    height: Option<i64>,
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

fn parse_jpeg(buf: &[u8]) -> ParsedImage {
    let mut out = ParsedImage::default();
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
                out.height = be_u16(buf, seg + 1).map(|x| x as i64);
                out.width = be_u16(buf, seg + 3).map(|x| x as i64);
            }
        }
        if marker == 0xe1 && seg + 6 <= buf.len() && &buf[seg..seg + 4] == b"Exif" {
            let tiff_start = seg + 6;
            if tiff_start + 8 <= buf.len() {
                let little = &buf[tiff_start..tiff_start + 2] == b"II";
                let ifd0 = if little {
                    be_u32_le(buf, tiff_start + 4)
                } else {
                    be_u32(buf, tiff_start + 4)
                }
                .unwrap_or(0) as usize;
                if let Some(t) = read_tiff_date(buf, tiff_start, ifd0) {
                    out.taken_at = Some(t);
                }
                if let Some((lat, lng)) = read_tiff_gps(buf, tiff_start, ifd0) {
                    out.latitude = Some(lat);
                    out.longitude = Some(lng);
                }
                if let Some(cam) = read_tiff_ascii(buf, tiff_start, ifd0, 0x0110) {
                    out.camera = Some(cam);
                }
                if let Some(d) = read_tiff_details(buf, tiff_start, ifd0) {
                    out.make = d.make;
                    out.lens = d.lens;
                    out.software = d.software;
                    out.orientation = d.orientation;
                    out.iso = d.iso;
                    out.f_number = d.f_number;
                    out.exposure_time = d.exposure_time;
                    out.focal_length = d.focal_length;
                }
            }
        }
        if marker == 0xda {
            break;
        }
        off += 2 + length;
    }
    out
}

fn be_u32_le(b: &[u8], p: usize) -> Option<u32> {
    let s = b.get(p..p + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn parse_png(buf: &[u8]) -> ParsedImage {
    if buf.len() < 24 || be_u32(buf, 0) != Some(0x89504e47) {
        return ParsedImage::default();
    }
    ParsedImage {
        width: be_u32(buf, 16).map(|x| x as i64),
        height: be_u32(buf, 20).map(|x| x as i64),
        ..Default::default()
    }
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
                let mut jb = vec![0u8; want as usize];
                f.seek(SeekFrom::Start(0)).await?;
                let mut total = 0usize;
                while total < jb.len() {
                    let r = f.read(&mut jb[total..]).await?;
                    if r == 0 {
                        break;
                    }
                    total += r;
                }
                jb.truncate(total);
                trailing = detect_trailing_jpeg_mp4(&jb, size);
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
    let parsed = if is_jpeg {
        parse_jpeg(&head)
    } else if is_png {
        parse_png(&head)
    } else {
        ParsedImage::default()
    };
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
        width: parsed.width,
        height: parsed.height,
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
            Self { le, ifd0: Vec::new(), exif: Vec::new(), gps: Vec::new() }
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
            let exif_off = if has_exif { ifd0_off + dir_size(ifd0.len()) } else { 0 };
            let gps_off = if has_gps {
                ifd0_off + dir_size(ifd0.len()) + if has_exif { dir_size(self.exif.len()) } else { 0 }
            } else {
                0
            };
            let data_base = ifd0_off
                + dir_size(ifd0.len())
                + if has_exif { dir_size(self.exif.len()) } else { 0 }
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
            let e1 = if has_exif { encode(&self.exif, &[], &mut data) } else { Vec::new() };
            let e2 = if has_gps { encode(&self.gps, &[], &mut data) } else { Vec::new() };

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
        let sof = [8u8, (h >> 8) as u8, (h & 0xff) as u8, (w >> 8) as u8, (w & 0xff) as u8, 1, 1, 0x11, 0];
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
        assert_eq!(m.taken_at, Some(civil_to_days(2024, 1, 2) * 86400 + 3 * 3600));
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
}

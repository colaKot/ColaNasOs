//! 静态 Web 托管（对齐 `kernel/static-web.ts`）：
//! - 只兜底「未匹配任何内核路由」的非 `/api` GET/HEAD
//! - 预压 `.br` / `.gz` 选件（不压缩、只查文件）、`vary: accept-encoding`
//! - 版本化 URL（`/v/<buildId>/...`、`/canvaskit/<hash>/...`、`?v=<buildId>`）+ `build-stamp.json` 命中才 immutable
//! - 弱 ETag `W/"<size hex>[-br|-gzip]-<floor(mtimeMs) hex>"` + `If-None-Match` / `If-Modified-Since` → 304
//! - 带扩展名（≠ .html）的资源缺失 → 404 `text/plain` `not found`；其余未命中 → `index.html`（no-store）

use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use axum::body::Body;
use axum::http::{HeaderMap, Method, header};
use axum::response::Response;

use crate::response::text_response;
use crate::state::KernelState;

fn mime_of(ext: &str) -> &'static str {
    match ext {
        ".html" => "text/html; charset=utf-8",
        ".js" | ".mjs" => "text/javascript; charset=utf-8",
        ".css" => "text/css; charset=utf-8",
        ".json" | ".map" => "application/json; charset=utf-8",
        ".png" => "image/png",
        ".jpg" | ".jpeg" => "image/jpeg",
        ".gif" => "image/gif",
        ".webp" => "image/webp",
        ".svg" => "image/svg+xml",
        ".ico" => "image/x-icon",
        ".wasm" => "application/wasm",
        ".ttf" => "font/ttf",
        ".otf" => "font/otf",
        ".woff" => "font/woff",
        ".woff2" => "font/woff2",
        ".txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn is_compressible(ext: &str) -> bool {
    matches!(
        ext,
        ".js"
            | ".mjs"
            | ".css"
            | ".json"
            | ".map"
            | ".svg"
            | ".txt"
            | ".wasm"
            | ".ttf"
            | ".otf"
            | ".symbols"
    )
}

const IMMUTABLE: &str = "public, max-age=31536000, immutable";
const REVALIDATE: &str = "no-cache";

struct Stamp {
    build_id: String,
    canvaskit: String,
}

fn read_stamp(root: &Path) -> Option<Stamp> {
    let raw = std::fs::read_to_string(root.join("build-stamp.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let build_id = v.get("buildId")?.as_str()?.to_string();
    if build_id.is_empty() {
        return None;
    }
    let canvaskit = v
        .get("canvaskit")
        .map(crate::json_string)
        .unwrap_or_default();
    Some(Stamp {
        build_id,
        canvaskit,
    })
}

fn weak_etag(size: u64, mtime_ms: i64, enc: &str) -> String {
    let suffix = if enc == "identity" {
        String::new()
    } else {
        format!("-{enc}")
    };
    format!("W/\"{:x}{}-{:x}\"", size, suffix, mtime_ms.max(0))
}

fn pick_encoding(header_val: Option<&str>, ext: &str) -> &'static str {
    if !is_compressible(ext) {
        return "identity";
    }
    let Some(header_val) = header_val else {
        return "identity";
    };
    let ae = header_val.to_lowercase();
    if ae.is_empty() {
        return "identity";
    }
    fn rejects(ae: &str, name: &str) -> bool {
        let bytes = ae.as_bytes();
        let mut start = 0usize;
        while let Some(idx) = ae[start..].find(name) {
            let pos = start + idx;
            let before_ok =
                pos == 0 || matches!(bytes[pos - 1], b',' | b';' | b' ' | b'\t' | b'\n' | b'\r');
            let after = ae[pos + name.len()..].trim_start();
            let after_ok = after.starts_with(';') && after[1..].trim_start().starts_with("q=0");
            if before_ok && after_ok {
                return true;
            }
            start = pos + name.len();
        }
        false
    }
    if ae.contains("br") && !rejects(&ae, "br") {
        return "br";
    }
    if ae.contains("gzip") && !rejects(&ae, "gzip") {
        return "gzip";
    }
    "identity"
}

fn etag_matches(header_val: Option<&str>, etag: &str) -> bool {
    let Some(h) = header_val else {
        return false;
    };
    fn bare(t: &str) -> &str {
        let t = t.trim();
        t.strip_prefix("W/").unwrap_or(t)
    }
    let target = bare(etag);
    h.split(',').any(|t| {
        let v = t.trim();
        v == "*" || bare(v) == target
    })
}

fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 构造 HTTP 日期（IMF-fixdate，UTC），如 `Wed, 21 Oct 2015 07:28:00 GMT`
pub fn http_date(ms: i64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let wd = DAYS[days.rem_euclid(7) as usize];
    // civil_from_days (Howard Hinnant)
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!(
        "{wd}, {d:02} {} {year:04} {:02}:{:02}:{:02} GMT",
        MONTHS[(m - 1) as usize],
        sod / 3600,
        (sod % 3600) / 60,
        sod % 60
    )
}

/// 解析 IMF-fixdate → epoch ms（解析失败返回 None）
pub fn parse_http_date(s: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let s = s.trim();
    let mut parts = s.split_whitespace();
    let _wd = parts.next()?;
    let d: i64 = parts.next()?.parse().ok()?;
    let mon = parts.next()?;
    let m = MONTHS.iter().position(|x| *x == mon)? as i64 + 1;
    let y: i64 = parts.next()?.parse().ok()?;
    let hms: Vec<&str> = parts.next()?.split(':').collect();
    if hms.len() != 3 {
        return None;
    }
    let hh: i64 = hms[0].parse().ok()?;
    let mm: i64 = hms[1].parse().ok()?;
    let ss: i64 = hms[2].parse().ok()?;
    // days_from_civil
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = if y2 >= 0 { y2 } else { y2 - 399 } / 400;
    let yoe = y2 - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some((days * 86_400 + hh * 3600 + mm * 60 + ss) * 1000)
}

/// 解析 Web 产物目录：`COLANAS_WEB_DIR` 优先；否则在 cwd / exe 祖先目录里找
/// `apps/colanas_os/build/web` 或 `web`（安装包形态），需存在 `index.html`。
pub fn resolve_web_dir() -> Option<PathBuf> {
    let has_index = |d: &Path| d.join("index.html").is_file();
    if let Ok(dir) = std::env::var("COLANAS_WEB_DIR")
        && !dir.trim().is_empty()
    {
        let p = PathBuf::from(dir);
        return if has_index(&p) { Some(p) } else { None };
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("apps/colanas_os/build/web"));
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent().map(Path::to_path_buf);
        let mut depth = 0;
        while let Some(d) = dir {
            candidates.push(d.join("web"));
            candidates.push(d.join("resources").join("web"));
            candidates.push(d.join("apps").join("colanas_os").join("build").join("web"));
            if depth >= 4 {
                break;
            }
            depth += 1;
            dir = d.parent().map(Path::to_path_buf);
        }
    }
    candidates.into_iter().find(|d| has_index(d))
}

fn has_escape(rel: &Path) -> bool {
    rel.components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    })
}

fn decode_path(url_path: &str) -> Option<String> {
    percent_encoding::percent_decode_str(url_path)
        .decode_utf8()
        .ok()
        .map(|s| s.to_string())
}

/// 处理未匹配的非 `/api` GET/HEAD 请求。
pub async fn serve(
    state: &KernelState,
    method: &Method,
    url_path: &str,
    query: &serde_json::Map<String, serde_json::Value>,
    headers: &HeaderMap,
    request_id: &str,
) -> Response {
    let Some(root) = state.web_dir.clone() else {
        // 没有 Web 产物：Fastify 默认 404 形态（Route <METHOD>:<path> not found）
        let err = colanas_core::error::ApiError::route_not_found(method.as_str(), url_path);
        return crate::response::error_response(&err, request_id);
    };

    let Some(decoded) = decode_path(url_path) else {
        let err = colanas_core::error::ApiError::bad_request("bad path");
        return crate::response::error_response(&err, request_id);
    };

    let mut rel = decoded.trim_start_matches(['/', '\\']).to_string();
    let mut immutable = false;
    let current = read_stamp(&root);

    // /v/<buildId 6-32 [0-9a-z]>/... 或 /canvaskit/<8-16 [0-9a-f]>/...
    if let Some(rest) = decoded.strip_prefix("/v/") {
        if let Some((id, tail)) = rest.split_once('/')
            && (6..=32).contains(&id.len())
            && id
                .chars()
                .all(|c| c.is_ascii_digit() || c.is_ascii_lowercase())
        {
            if let Some(cur) = &current {
                immutable = cur.build_id == id;
            }
            rel = tail.to_string();
        }
    } else if let Some(rest) = decoded.strip_prefix("/canvaskit/")
        && let Some((id, tail)) = rest.split_once('/')
        && (8..=16).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        if let Some(cur) = &current {
            immutable = cur.canvaskit == id;
        }
        rel = format!("canvaskit/{tail}");
    }

    if !immutable
        && let (Some(cur), Some(serde_json::Value::String(v))) = (&current, query.get("v"))
        && !v.is_empty()
        && v == &cur.build_id
    {
        immutable = true;
    }

    let rel_path = Path::new(&rel);
    if has_escape(rel_path) {
        let err = colanas_core::error::ApiError::code(
            colanas_core::error::ErrorCode::Forbidden,
            "path escapes web root",
        );
        return crate::response::error_response(&err, request_id);
    }
    let file = root.join(rel_path);
    if !file.starts_with(&root) {
        let err = colanas_core::error::ApiError::code(
            colanas_core::error::ErrorCode::Forbidden,
            "path escapes web root",
        );
        return crate::response::error_response(&err, request_id);
    }

    if let Ok(meta) = tokio::fs::metadata(&file).await
        && meta.is_file()
    {
        return send_file(method, &file, &meta, immutable, headers).await;
    }

    // SPA 兜底：带扩展名（≠ .html）的资源缺失 → 404 text/plain；其余给 index.html（no-store）
    let ext = file
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .unwrap_or_default();
    if !ext.is_empty() && ext != ".html" {
        return text_response(404, "text/plain; charset=utf-8", "not found");
    }
    match tokio::fs::read(root.join("index.html")).await {
        Ok(bytes) => {
            let mut res = Response::new(Body::from(bytes));
            res.headers_mut().insert(
                header::CONTENT_TYPE,
                header::HeaderValue::from_static("text/html; charset=utf-8"),
            );
            res.headers_mut().insert(
                header::CACHE_CONTROL,
                header::HeaderValue::from_static("no-store"),
            );
            res
        }
        Err(_) => {
            let err = colanas_core::error::ApiError::route_not_found(method.as_str(), url_path);
            crate::response::error_response(&err, request_id)
        }
    }
}

async fn send_file(
    method: &Method,
    file: &Path,
    stat: &std::fs::Metadata,
    immutable: bool,
    headers: &HeaderMap,
) -> Response {
    let ext = file
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .unwrap_or_default();
    let ae = headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok());
    let mut enc = pick_encoding(ae, &ext);
    let mut body_path: PathBuf = file.to_path_buf();
    let mut body_stat = stat.clone();
    if enc != "identity" {
        let candidate = PathBuf::from(format!(
            "{}{}",
            file.to_string_lossy(),
            if enc == "br" { ".br" } else { ".gz" }
        ));
        match tokio::fs::metadata(&candidate).await {
            Ok(s) if s.is_file() && s.len() > 0 => {
                body_path = candidate;
                body_stat = s;
            }
            _ => enc = "identity",
        }
    }

    let size = stat.len();
    let mt = mtime_ms(stat);
    let etag = weak_etag(size, mt, enc);
    let inm = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok());
    let ims = headers
        .get(header::IF_MODIFIED_SINCE)
        .and_then(|v| v.to_str().ok());

    let mut fresh = etag_matches(inm, &etag);
    if !fresh
        && inm.is_none()
        && let Some(ims) = ims
        && let Some(since) = parse_http_date(ims)
        && (mtime_ms(&body_stat) / 1000) * 1000 <= since
    {
        fresh = true;
    }

    let mut res = if fresh {
        let mut r = Response::new(Body::empty());
        *r.status_mut() = axum::http::StatusCode::NOT_MODIFIED;
        r
    } else if method == Method::HEAD {
        let mut r = Response::new(Body::empty());
        r.headers_mut()
            .insert(header::CONTENT_LENGTH, header::HeaderValue::from(size));
        r
    } else {
        match tokio::fs::read(&body_path).await {
            Ok(bytes) => {
                let len = bytes.len();
                let mut r = Response::new(Body::from(bytes));
                r.headers_mut()
                    .insert(header::CONTENT_LENGTH, header::HeaderValue::from(len));
                r
            }
            Err(_) => text_response(404, "text/plain; charset=utf-8", "not found"),
        }
    };
    if fresh {
        return res;
    }
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static(mime_of(&ext)),
    );
    h.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static(if immutable { IMMUTABLE } else { REVALIDATE }),
    );
    if let Ok(v) = header::HeaderValue::from_str(&etag) {
        h.insert(header::ETAG, v);
    }
    if let Ok(v) = header::HeaderValue::from_str(&http_date(mt)) {
        h.insert(header::LAST_MODIFIED, v);
    }
    if is_compressible(&ext) {
        h.insert(
            header::VARY,
            header::HeaderValue::from_static("accept-encoding"),
        );
    }
    if enc != "identity" {
        h.insert(
            header::CONTENT_ENCODING,
            header::HeaderValue::from_static(if enc == "br" { "br" } else { "gzip" }),
        );
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodings_and_etags() {
        assert_eq!(pick_encoding(Some("gzip, br"), ".js"), "br");
        assert_eq!(pick_encoding(Some("gzip, br;q=0"), ".js"), "gzip");
        assert_eq!(pick_encoding(Some("gzip;q=0"), ".js"), "identity");
        assert_eq!(pick_encoding(Some("br"), ".png"), "identity");
        assert_eq!(pick_encoding(None, ".js"), "identity");

        let etag = weak_etag(0x1f4, 0x18f0a, "br");
        assert_eq!(etag, "W/\"1f4-br-18f0a\"");
        assert!(etag_matches(Some("W/\"1f4-br-18f0a\""), &etag));
        assert!(etag_matches(Some("\"1f4-br-18f0a\""), &etag));
        assert!(etag_matches(Some("*"), &etag));
        assert!(!etag_matches(Some("\"other\""), &etag));
    }

    #[test]
    fn http_date_roundtrip() {
        // 2015-10-21T07:28:00Z = 1445412480000
        assert_eq!(
            http_date(1_445_412_480_000),
            "Wed, 21 Oct 2015 07:28:00 GMT"
        );
        assert_eq!(
            parse_http_date("Wed, 21 Oct 2015 07:28:00 GMT"),
            Some(1_445_412_480_000)
        );
        assert_eq!(parse_http_date("bad"), None);
    }
}

//! GET /api/v1/files/download：Range + ETag + If-None-Match / If-Range + 流式输出（对齐 `download.ts`）。

use std::io::SeekFrom;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use colanas_core::error::ApiError;
use colanas_core::transfer_store::{AdvanceOpts, TransferStore};
use futures_util::Stream;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

use super::fs_root::{
    absolute_input, files_root, http_error, is_absolute_input, resolve_abs, resolve_in_root,
};

const MIME: &[(&str, &str)] = &[
    (".txt", "text/plain; charset=utf-8"),
    (".md", "text/markdown; charset=utf-8"),
    (".json", "application/json; charset=utf-8"),
    (".html", "text/html; charset=utf-8"),
    (".css", "text/css; charset=utf-8"),
    (".js", "text/javascript; charset=utf-8"),
    (".jpg", "image/jpeg"),
    (".jpeg", "image/jpeg"),
    (".png", "image/png"),
    (".gif", "image/gif"),
    (".webp", "image/webp"),
    (".avif", "image/avif"),
    (".heic", "image/heic"),
    (".svg", "image/svg+xml"),
    (".mp4", "video/mp4"),
    (".mkv", "video/x-matroska"),
    (".webm", "video/webm"),
    (".mov", "video/quicktime"),
    (".mp3", "audio/mpeg"),
    (".flac", "audio/flac"),
    (".aac", "audio/aac"),
    (".wav", "audio/wav"),
    (".m4a", "audio/mp4"),
    (".m4b", "audio/mp4"),
    (".ogg", "audio/ogg"),
    (".oga", "audio/ogg"),
    (".opus", "audio/ogg"),
    (".wma", "audio/x-ms-wma"),
    (".aiff", "audio/aiff"),
    (".aif", "audio/aiff"),
    (".ape", "audio/x-ape"),
    (".mka", "audio/x-matroska"),
    (".pdf", "application/pdf"),
    (".zip", "application/zip"),
    (".7z", "application/x-7z-compressed"),
    (".gz", "application/gzip"),
    (".tar", "application/x-tar"),
];

pub fn basename_of(p: &str) -> String {
    let norm = p.replace('\\', "/");
    let b = norm.as_bytes();
    // Node path.win32.basename 把开头盘符 `C:` 当根前缀：`C:`/`C:/` 为空串，`C:foo` 为 foo
    let s = if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        &norm[2..]
    } else {
        &norm[..]
    };
    let trimmed = s.trim_end_matches('/');
    trimmed.rsplit('/').next().unwrap_or("").to_string()
}

pub fn ext_lower(file: &str) -> String {
    let name = basename_of(file);
    // Node path.extname("..") 为空串（首尾双点特判）；其余按最后一个非首字符点截取
    if name == ".." {
        return String::new();
    }
    match name.rfind('.') {
        Some(cut) if cut > 0 => name[cut..].to_lowercase(),
        _ => String::new(),
    }
}

pub fn content_type_of(file: &str) -> String {
    let ext = ext_lower(file);
    MIME.iter()
        .find(|(e, _)| *e == ext)
        .map(|(_, m)| (*m).to_string())
        .unwrap_or_else(|| "application/octet-stream".to_string())
}

/// 强 ETag：尺寸 + mtime（十六进制），文件一变即变
pub fn etag_of(size: i64, mtime_ms: f64) -> String {
    format!("\"{:x}-{:x}\"", size, mtime_ms.floor() as i64)
}

pub fn matches_etag(header_val: &str, etag: &str) -> bool {
    header_val
        .split(',')
        .map(|s| s.trim())
        .any(|s| s == etag || s == "*" || s.strip_prefix("W/").map(|w| w == etag).unwrap_or(false))
}

pub enum RangeResult {
    None,
    Unsatisfiable,
    Partial { start: i64, end: i64 },
}

/// 解析单段 Range：多段 / 非法语法 → None（走 200 全量）
pub fn parse_range(header_val: Option<&str>, size: i64) -> RangeResult {
    let Some(raw) = header_val else {
        return RangeResult::None;
    };
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix("bytes=") else {
        return RangeResult::None;
    };
    let Some((raw_start, raw_end)) = rest.split_once('-') else {
        return RangeResult::None;
    };
    let digits = |s: &str| s.chars().all(|c| c.is_ascii_digit());
    if !digits(raw_start) || !digits(raw_end) {
        return RangeResult::None;
    }
    if raw_start.is_empty() && raw_end.is_empty() {
        return RangeResult::None;
    }
    if raw_start.is_empty() {
        let Ok(suffix) = raw_end.parse::<f64>() else {
            return RangeResult::Unsatisfiable;
        };
        if !suffix.is_finite() || suffix <= 0.0 || size == 0 {
            return RangeResult::Unsatisfiable;
        }
        let start = ((size as f64) - suffix).max(0.0) as i64;
        return RangeResult::Partial {
            start,
            end: size - 1,
        };
    }
    let start = raw_start.parse::<f64>().unwrap_or(f64::NAN);
    let end = if raw_end.is_empty() {
        size - 1
    } else {
        raw_end.parse::<f64>().unwrap_or(0.0).min((size - 1) as f64) as i64
    };
    let start_i = if start.is_finite() {
        start as i64
    } else {
        i64::MAX
    };
    if start_i >= size || start_i > end {
        return RangeResult::Unsatisfiable;
    }
    RangeResult::Partial {
        start: start_i,
        end,
    }
}

const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// `inline|attachment; filename="…"; filename*=UTF-8''<encodeURIComponent>`
pub fn disposition(name: &str, inline: bool) -> String {
    let fallback: String = name
        .chars()
        .map(|c| {
            let cp = c as u32;
            if (0x20..=0x7e).contains(&cp) && c != '"' && c != '\\' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let encoded = utf8_percent_encode(name, URI_COMPONENT).to_string();
    format!(
        "{}; filename=\"{}\"; filename*=UTF-8''{}",
        if inline { "inline" } else { "attachment" },
        fallback,
        encoded
    )
}

/// 下载跟踪（传输中心）：会话 id 在 onStart 时建好；每 ≥1 MiB 或 ≥800ms 落一次库；结束收口。
pub struct TrackerCtx {
    pub store: TransferStore,
    pub owner: String,
    pub origin: String,
    pub device: String,
    pub abs_posix: String,
}

enum TrackEvent {
    Bytes(usize),
    End(bool, i64),
}

struct CountedStream<S> {
    inner: S,
    tx: tokio::sync::mpsc::UnboundedSender<TrackEvent>,
    sent: i64,
    finished: bool,
}

impl<S: Stream<Item = Result<Bytes, std::io::Error>> + Unpin> Stream for CountedStream<S> {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Bytes, std::io::Error>>> {
        match Pin::new(&mut self.inner).poll_next(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Some(Ok(chunk))) => {
                self.sent += chunk.len() as i64;
                let _ = self.tx.send(TrackEvent::Bytes(chunk.len()));
                Poll::Ready(Some(Ok(chunk)))
            }
            Poll::Ready(Some(Err(e))) => {
                if !self.finished {
                    self.finished = true;
                    let _ = self.tx.send(TrackEvent::End(false, self.sent));
                }
                Poll::Ready(Some(Err(e)))
            }
            Poll::Ready(None) => {
                if !self.finished {
                    self.finished = true;
                    let _ = self.tx.send(TrackEvent::End(true, self.sent));
                }
                Poll::Ready(None)
            }
        }
    }
}

impl<S> Drop for CountedStream<S> {
    fn drop(&mut self) {
        if !self.finished {
            self.finished = true;
            let _ = self.tx.send(TrackEvent::End(false, self.sent));
        }
    }
}

async fn spawn_tracker(
    ctx: TrackerCtx,
    session_id: String,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<TrackEvent>,
) {
    let mut pending: i64 = 0;
    let mut last = Instant::now();
    loop {
        match rx.recv().await {
            Some(TrackEvent::Bytes(n)) => {
                pending += n as i64;
                if pending >= 1024 * 1024 || last.elapsed() >= Duration::from_millis(800) {
                    let flush = pending;
                    pending = 0;
                    last = Instant::now();
                    ctx.store
                        .advance(
                            &session_id,
                            AdvanceOpts {
                                bytes: Some(flush),
                                ..Default::default()
                            },
                        )
                        .await;
                }
            }
            Some(TrackEvent::End(completed, sent)) => {
                if pending > 0 {
                    ctx.store
                        .advance(
                            &session_id,
                            AdvanceOpts {
                                bytes: Some(pending),
                                ..Default::default()
                            },
                        )
                        .await;
                }
                if completed {
                    ctx.store.finish(&session_id, Some(sent)).await;
                } else {
                    ctx.store.fail(&session_id, "客户端中断").await;
                }
                break;
            }
            None => break,
        }
    }
}

fn header_str(v: &str) -> HeaderValue {
    HeaderValue::from_str(v).unwrap_or_else(|_| HeaderValue::from_static(""))
}

fn set_header(res: &mut Response, name: header::HeaderName, value: &str) {
    res.headers_mut().insert(name, header_str(value));
}

pub struct DownloadReq {
    pub path: Option<String>,
    pub inline: bool,
    pub range: Option<String>,
    pub if_range: Option<String>,
    pub if_none_match: Option<String>,
}

/// 下载响应（不含操作日志；日志与跟踪由调用方编排）
pub async fn download_response(
    req: &DownloadReq,
    tracker: Option<TrackerCtx>,
) -> Result<Response, ApiError> {
    let root = files_root();
    let raw = req.path.as_deref().unwrap_or("");
    let abs = if is_absolute_input(Some(raw)) {
        resolve_abs(&absolute_input(raw))
    } else {
        std::path::PathBuf::from(resolve_in_root(&root, Some(raw))?)
    };
    let abs_s = abs.to_string_lossy().to_string();

    let st = match tokio::fs::metadata(&abs).await {
        Ok(st) => st,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(http_error(404, "path not found"));
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err(http_error(403, "permission denied"));
        }
        Err(e) => return Err(ApiError::internal(e.to_string())),
    };
    if st.is_dir() {
        return Err(http_error(400, "path is a directory"));
    }

    let size = st.len() as i64;
    let mtime_ms = st
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0);
    let etag = etag_of(size, mtime_ms);

    let mut res = Response::new(Body::empty());
    set_header(&mut res, header::ETAG, &etag);
    set_header(
        &mut res,
        header::LAST_MODIFIED,
        &colanas_http::static_web::http_date(mtime_ms.floor() as i64),
    );
    set_header(&mut res, header::ACCEPT_RANGES, "bytes");
    set_header(&mut res, header::CACHE_CONTROL, "private, max-age=0");

    if let Some(inm) = &req.if_none_match
        && matches_etag(inm, &etag)
    {
        *res.status_mut() = StatusCode::NOT_MODIFIED;
        return Ok(res);
    }

    let ctype = content_type_of(&abs_s);
    let disp = disposition(&basename_of(&abs_s), req.inline);
    set_header(&mut res, header::CONTENT_TYPE, &ctype);
    set_header(&mut res, header::CONTENT_DISPOSITION, &disp);

    // If-Range 不匹配 → 忽略 Range，返回全量
    let mut range_header = req.range.clone();
    if let (Some(_), Some(ifr)) = (range_header.as_ref(), req.if_range.as_deref())
        && ifr != etag
    {
        range_header = None;
    }

    let plan: Result<Option<(i64, i64)>, i64> = match range_header.as_deref() {
        None => Ok(None),
        Some(h) => match parse_range(Some(h), size) {
            RangeResult::None => Ok(None),
            RangeResult::Unsatisfiable => Err(size),
            RangeResult::Partial { start, end } => Ok(Some((start, end))),
        },
    };

    let (start, len) = match plan {
        Err(total) => {
            *res.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
            set_header(&mut res, header::CONTENT_RANGE, &format!("bytes */{total}"));
            set_header(&mut res, header::CONTENT_LENGTH, "0");
            return Ok(res);
        }
        Ok(None) => {
            *res.status_mut() = StatusCode::OK;
            set_header(&mut res, header::CONTENT_LENGTH, &size.to_string());
            (0i64, size)
        }
        Ok(Some((s, e))) => {
            *res.status_mut() = StatusCode::PARTIAL_CONTENT;
            let cr = format!("bytes {s}-{e}/{size}");
            set_header(&mut res, header::CONTENT_RANGE, &cr);
            set_header(&mut res, header::CONTENT_LENGTH, &(e - s + 1).to_string());
            (s, e - s + 1)
        }
    };

    // 传输跟踪：会话在开始回传前建立
    let mut counters: Option<(tokio::sync::mpsc::UnboundedSender<TrackEvent>, i64)> = None;
    if let Some(ctx) = tracker {
        let session = ctx
            .store
            .begin(colanas_core::transfer_store::BeginInput {
                owner: ctx.owner.clone(),
                direction: "download".to_string(),
                path: ctx.abs_posix.clone(),
                size: Some(len),
                total_chunks: Some(0),
                origin: Some(ctx.origin.clone()),
                device: Some(ctx.device.clone()),
                ..Default::default()
            })
            .await
            .unwrap_or_else(|_| colanas_core::transfer_store::TransferSession {
                id: String::new(),
                owner: ctx.owner.clone(),
                direction: "download".into(),
                path: ctx.abs_posix.clone(),
                name: String::new(),
                size: len,
                transferred: 0,
                total_chunks: 0,
                done_chunks: Vec::new(),
                state: "active".into(),
                origin: ctx.origin.clone(),
                device: ctx.device.clone(),
                scope: "user".into(),
                error: None,
                created_at: 0,
                updated_at: 0,
                finished_at: None,
            });
        if !session.id.is_empty() {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            let store = ctx.store.clone();
            let sid = session.id.clone();
            let ctx2 = TrackerCtx {
                store,
                owner: ctx.owner,
                origin: ctx.origin,
                device: ctx.device,
                abs_posix: ctx.abs_posix,
            };
            tokio::spawn(spawn_tracker(ctx2, sid, rx));
            counters = Some((tx, 0));
        }
    }
    let mut file = tokio::fs::File::open(&abs)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    if start > 0 {
        file.seek(SeekFrom::Start(start as u64))
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?;
    }
    let limited = file.take(len.max(0) as u64);
    let base = ReaderStream::new(limited);
    let body = match counters {
        Some((tx, sent)) => Body::from_stream(CountedStream {
            inner: base,
            tx,
            sent,
            finished: false,
        }),
        None => Body::from_stream(base),
    };
    *res.body_mut() = body;
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ext_lower_matches_node_extname_edges() {
        assert_eq!(ext_lower("dir/a.b.MKV"), ".mkv");
        assert_eq!(ext_lower(".hidden"), "");
        assert_eq!(ext_lower(".."), "");
        assert_eq!(ext_lower("dir/.."), "");
        assert_eq!(ext_lower("..."), ".");
        assert_eq!(ext_lower("a."), ".");
        assert_eq!(ext_lower("noext"), "");
        assert_eq!(basename_of("C:"), "");
        assert_eq!(basename_of("C:\\"), "");
        assert_eq!(basename_of("C:/"), "");
        assert_eq!(basename_of("C:foo"), "foo");
        assert_eq!(basename_of("C:dir\\foo.MKV"), "foo.MKV");
        assert_eq!(ext_lower("C:foo.MKV"), ".mkv");
    }
}

//! 相册网页上传 `POST /api/v1/photo/upload`（对齐 `photo/routes/upload.ts`）。
use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use colanas_core::error::{ApiError, ErrorCode};
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use serde_json::{Value, json};

use super::exif::is_image_file;
use super::routes_library::{load_library, row_to_library};
use super::scan::scan_library;
use super::util::q;

const MAX_UPLOAD_BYTES: usize = 64 * 1024 * 1024;
const MAX_NAME_LEN: usize = 200;

fn err(req: &Request, e: ApiError) -> Response {
    error_response(&e, &request_id_of(req))
}

fn q_str(query: &serde_json::Map<String, Value>, key: &str) -> String {
    match query.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| match v {
                Value::String(s) => s.clone(),
                other => colanas_core::json_util::js_string(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(v) => colanas_core::json_util::js_string(Some(v)),
        None => String::new(),
    }
}

fn safe_name(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let base = std::path::Path::new(raw)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let cleaned: String = base.chars().filter(|c| (*c as u32) > 0x1f).collect();
    cleaned.trim().chars().take(MAX_NAME_LEN).collect()
}

fn extname(name: &str) -> String {
    match name.rfind('.') {
        Some(cut) if cut > 0 => name[cut..].to_string(),
        _ => String::new(),
    }
}

async fn unique_target(dir_abs: &std::path::Path, name: &str) -> PathBuf {
    let ext = extname(name);
    let stem = if ext.is_empty() {
        name.to_string()
    } else {
        name[..name.len() - ext.len()].to_string()
    };
    let mut candidate = dir_abs.join(name);
    for i in 1..=100 {
        if tokio::fs::metadata(&candidate).await.is_err() {
            return candidate;
        }
        candidate = dir_abs.join(format!("{stem}-{i}{ext}"));
    }
    candidate
}

async fn default_dir(state: &KernelState) -> String {
    let ym: String = state
        .db
        .read(|conn| {
            let v: Option<String> = conn
                .query_row("select strftime('%Y-%m', 'now', 'localtime')", [], |r| {
                    r.get(0)
                })
                .unwrap_or(None);
            Ok(v.unwrap_or_default())
        })
        .await
        .unwrap_or_default();
    let ym = if ym.is_empty() {
        "1970-01".to_string()
    } else {
        ym
    };
    format!("手机上传/{ym}")
}

pub async fn photo_upload(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let query = parse_query(req.uri().query());
    let library_id = q_str(&query, "libraryId");
    let row = {
        let id_c = library_id.clone();
        state
            .db
            .read(move |conn| {
                let sql = format!("select * from photo_libraries where id = {}", q(&id_c));
                let mut st = conn.prepare(&sql)?;
                let mut rows = st.query_map([], |r| row_to_library(r))?;
                match rows.next() {
                    Some(v) => Ok(Some(v?)),
                    None => Ok(None),
                }
            })
            .await
            .unwrap_or(None)
    };
    let Some(row) = row else {
        return err(&req, ApiError::not_found("library not found"));
    };
    let name = safe_name(&q_str(&query, "fileName"));
    if name.is_empty() || !is_image_file(&name) {
        return err(
            &req,
            ApiError::code(ErrorCode::Unsupported, "unsupported image type"),
        );
    }
    let dir_raw = {
        let d = q_str(&query, "dir");
        if d.is_empty() {
            default_dir(&state).await
        } else {
            d
        }
    };
    let rel_dir = dir_raw.replace('\\', "/").trim_matches('/').to_string();
    if rel_dir.is_empty() || rel_dir.split('/').any(|seg| seg == ".." || seg.is_empty()) {
        return err(&req, ApiError::bad_request("invalid dir"));
    }
    let root_abs: PathBuf = if crate::files::fs_root::is_absolute_input(Some(&row.root_path)) {
        crate::files::fs_root::resolve_abs(&crate::files::fs_root::absolute_input(&row.root_path))
    } else {
        match crate::files::fs_root::resolve_in_root(
            &crate::files::fs_root::files_root(),
            Some(&row.root_path),
        ) {
            Ok(v) => PathBuf::from(v),
            Err(_) => return err(&req, ApiError::not_found("source missing")),
        }
    };
    let root_abs = crate::files::fs_root::lexical_clean(&root_abs);
    let dir_abs = crate::files::fs_root::lexical_clean(&root_abs.join(&rel_dir));
    if dir_abs != root_abs && !dir_abs.starts_with(&root_abs) {
        return err(&req, ApiError::bad_request("dir escapes library"));
    }
    if let Err(e) = tokio::fs::create_dir_all(&dir_abs).await {
        return err(&req, ApiError::internal(e.to_string()));
    }
    let target = unique_target(&dir_abs, &name).await;

    // 流式落盘（对齐 TS pipeline(req.raw → limit → createWriteStream)），避免 64 MiB 照片上传
    // 在中间件与 handler 各占一份完整内存。
    {
        use futures_util::StreamExt;
        use tokio::io::AsyncWriteExt;
        let mut file = match tokio::fs::File::create(&target).await {
            Ok(f) => f,
            Err(e) => return error_response(&ApiError::bad_request(e.to_string()), &rid),
        };
        let mut stream = req.into_body().into_data_stream();
        let mut size = 0usize;
        loop {
            let chunk = match stream.next().await {
                Some(Ok(c)) => c,
                Some(Err(e)) => {
                    drop(file);
                    let _ = tokio::fs::remove_file(&target).await;
                    return error_response(&ApiError::bad_request(e.to_string()), &rid);
                }
                None => break,
            };
            if size + chunk.len() > MAX_UPLOAD_BYTES {
                drop(file);
                let _ = tokio::fs::remove_file(&target).await;
                return error_response(
                    &ApiError::code(ErrorCode::TooLarge, "image exceeds 64 MB"),
                    &rid,
                );
            }
            if let Err(e) = file.write_all(&chunk).await {
                drop(file);
                let _ = tokio::fs::remove_file(&target).await;
                return error_response(&ApiError::bad_request(e.to_string()), &rid);
            }
            size += chunk.len();
        }
        if let Err(e) = file.flush().await {
            drop(file);
            let _ = tokio::fs::remove_file(&target).await;
            return error_response(&ApiError::bad_request(e.to_string()), &rid);
        }
        drop(file);
    }
    let size = tokio::fs::metadata(&target)
        .await
        .map(|m| m.len() as i64)
        .unwrap_or(0);
    let indexed = match scan_library(&state, &row, 20000, Some(&rel_dir), false, false).await {
        r => r.added,
    };
    let file_name = target
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    json_ok(json!({
        "ok": true,
        "path": format!("{rel_dir}/{file_name}"),
        "indexed": indexed,
        "size": size,
    }))
}

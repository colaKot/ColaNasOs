//! 分片上传：check（秒传预检 + 已收分片）/ chunk（落单分片）/ merge（合并·校验·原子落盘）（对齐 `upload.ts`）。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use axum::body::Bytes;
use colanas_core::error::ApiError;
use colanas_core::json_util::js_number;
use colanas_http::state::KernelState;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::fs_root::{http_error, resolve_write_target};

/// 单分片请求体上限
pub const CHUNK_BODY_LIMIT: usize = 64 * 1024 * 1024;
/// 建议分片大小（客户端可自定，仅作提示）
pub const DEFAULT_CHUNK_SIZE: i64 = 4 * 1024 * 1024;

pub fn uploads_root(data_dir: &str) -> PathBuf {
    Path::new(data_dir).join("tmp").join("uploads")
}

/// 上传会话 id：只依赖目标相对路径（sha256 hex 前 32 位）
pub fn upload_id_for(rel: &str) -> String {
    let mut h = Sha256::new();
    h.update(rel.as_bytes());
    hex::encode(h.finalize())[..32].to_string()
}

async fn uploaded_indexes(dir: &Path) -> Result<Vec<i64>, std::io::Error> {
    let mut rd = match tokio::fs::read_dir(dir).await {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut out = Vec::new();
    while let Some(ent) = rd.next_entry().await? {
        let name = ent.file_name().to_string_lossy().to_string();
        if let Some(stem) = name.strip_suffix(".part")
            && !stem.is_empty()
            && stem.chars().all(|c| c.is_ascii_digit())
            && let Ok(n) = stem.parse::<i64>()
        {
            out.push(n);
        }
    }
    out.sort_unstable();
    Ok(out)
}

pub async fn sha256_file(path: &Path) -> Result<String, std::io::Error> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn val_str(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Null) | None => None,
        Some(other) => Some(colanas_core::json_util::js_string(Some(other))),
    }
}

fn body_path(body: &Value) -> Option<String> {
    body.as_object().and_then(|o| val_str(o.get("path")))
}

fn body_num(body: &Value, key: &str) -> Option<f64> {
    let o = body.as_object()?;
    let v = o.get(key)?;
    let n = js_number(Some(v));
    if n.is_finite() { Some(n) } else { None }
}

fn body_hash(body: &Value) -> Option<String> {
    body.as_object()
        .and_then(|o| o.get("hash"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
}

fn query_num(q: &Map<String, Value>, key: &str) -> Option<f64> {
    let v = q.get(key)?;
    let n = js_number(Some(v));
    if n.is_finite() { Some(n) } else { None }
}

fn query_str(q: &Map<String, Value>, key: &str) -> Option<String> {
    val_str(q.get(key))
}

/// TS `st.size === (body.size ?? st.size)`：缺失或 null 回落现有文件大小（视为存在）；
/// 只有 JSON Number 且精确等于文件字节数才算秒传命中（小数/字符串/布尔等严格不等）。
fn existing_size_matches(len: u64, raw: Option<&Value>) -> bool {
    match raw {
        None | Some(Value::Null) => true,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|v| v == len as f64),
        _ => false,
    }
}

fn js_template_string(v: &Value) -> String {
    match v {
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(_) | Value::Object(_) => "[object Object]".to_string(),
    }
}

fn zero_total_size_ok(raw: Option<&Value>) -> bool {
    match raw {
        None | Some(Value::Null) => true,
        Some(Value::Number(n)) => n.as_f64() == Some(0.0),
        _ => false,
    }
}

/// POST /files/check：秒传判定 + 已上传分片列表（断点续传）
pub async fn check(data_dir: &str, body: &Value) -> Result<Value, ApiError> {
    let path_in = body_path(body);
    let (abs, rel) = resolve_write_target(path_in.as_deref())?;
    let size_raw = body.as_object().and_then(|o| o.get("size"));

    let exists = match tokio::fs::metadata(&abs).await {
        Ok(st) => !st.is_dir() && existing_size_matches(st.len(), size_raw),
        Err(_) => false,
    };

    let id = upload_id_for(&rel);
    let uploaded = if exists {
        Vec::new()
    } else {
        uploaded_indexes(&uploads_root(data_dir).join(&id))
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?
    };
    Ok(json!({
        "path": rel,
        "exists": exists,
        "uploadId": id,
        "uploaded": uploaded,
        "chunkSize": DEFAULT_CHUNK_SIZE,
    }))
}

/// POST /files/chunk：落单分片（先写 .tmp 再 rename，避免半片）
pub async fn chunk(
    data_dir: &str,
    q: &Map<String, Value>,
    raw: Option<&Bytes>,
) -> Result<Value, ApiError> {
    let path_in = query_str(q, "path");
    let (_, rel) = resolve_write_target(path_in.as_deref())?;

    let index_f = query_num(q, "index");
    let total_f = query_num(q, "total");
    let index_ok = index_f
        .map(|f| f.fract() == 0.0 && f >= 0.0)
        .unwrap_or(false);
    if !index_ok {
        return Err(http_error(400, "invalid chunk index"));
    }
    let index = index_f.unwrap_or(0.0) as i64;
    if let Some(t) = total_f
        && (t.fract() != 0.0 || t <= 0.0 || (index as f64) >= t)
    {
        return Err(http_error(400, "chunk index out of range"));
    }
    let Some(payload) = raw.filter(|b| !b.is_empty()) else {
        return Err(http_error(400, "empty chunk"));
    };

    let id = upload_id_for(&rel);
    let dir = uploads_root(data_dir).join(&id);
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let final_path = dir.join(format!("{index}.part"));
    let tmp = dir.join(format!("{index}.part.tmp"));
    tokio::fs::write(&tmp, payload.as_ref())
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    tokio::fs::rename(&tmp, &final_path)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(json!({
        "ok": true,
        "uploadId": id,
        "index": index,
        "size": payload.len(),
    }))
}

/// 写入后统一对齐修改时间（同步业务靠它让两端 mtime 一致）
pub async fn apply_mtime(abs: &str, mtime_ms: Option<f64>) {
    let Some(ms) = mtime_ms else { return };
    if !ms.is_finite() || ms <= 0.0 {
        return;
    }
    let when = UNIX_EPOCH + Duration::from_secs_f64(ms / 1000.0);
    let abs = abs.to_string();
    let _ = tokio::task::spawn_blocking(move || {
        if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&abs) {
            let _ = f.set_modified(when);
        }
    })
    .await;
}

async fn is_file(target: &str) -> bool {
    matches!(tokio::fs::metadata(target).await, Ok(st) if st.is_file())
}

/// 覆盖前留底钩子（同步的 NAS 端版本库）
async fn run_overwrite_hook(state: &Arc<KernelState>, abs: &str, uid: &str) {
    crate::sync_versions::run_file_overwrite_hook(state, abs, uid).await;
}

/// POST /files/merge：按序拼接 → 校验 → 原子落盘（幂等）
pub async fn merge(
    state: &Arc<KernelState>,
    data_dir: &str,
    body: &Value,
    uid: &str,
) -> Result<Value, ApiError> {
    let path_in = body_path(body);
    let (abs, rel) = resolve_write_target(path_in.as_deref())?;

    let total_f = body_num(body, "total");
    let total_ok = total_f
        .map(|f| f.fract() == 0.0 && f >= 0.0)
        .unwrap_or(false);
    if !total_ok {
        return Err(http_error(400, "invalid total"));
    }
    let total = total_f.unwrap_or(0.0) as i64;
    let size_raw = body.as_object().and_then(|o| o.get("size"));
    let mtime_ms = body_num(body, "mtimeMs");
    let hash = body_hash(body);
    // TS `total === 0 && (body.size ?? 0) !== 0`：缺省/null 视为 0；只有 Number 0 严格相等
    if total == 0 && !zero_total_size_ok(size_raw) {
        return Err(http_error(400, "invalid total"));
    }

    // 空文件：没有分片，直接落盘空文件
    if total == 0 {
        if let Some(parent) = Path::new(&abs).parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| ApiError::internal(e.to_string()))?;
        }
        if is_file(&abs).await {
            run_overwrite_hook(state, &abs, uid).await;
        }
        tokio::fs::write(&abs, b"")
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?;
        apply_mtime(&abs, mtime_ms).await;
        return Ok(json!({"ok": true, "path": rel, "size": 0, "skipped": false}));
    }

    let id = upload_id_for(&rel);
    let dir = uploads_root(data_dir).join(&id);

    // 幂等：目标已存在且尺寸 / hash 一致 → 直接成功
    if let Ok(st) = tokio::fs::metadata(&abs).await
        && !st.is_dir()
        && existing_size_matches(st.len(), size_raw)
    {
        let hash_ok = match &hash {
            None => true,
            Some(h) => sha256_file(Path::new(&abs))
                .await
                .map(|a| a == h.to_lowercase())
                .unwrap_or(false),
        };
        if hash_ok {
            let _ = tokio::fs::remove_dir_all(&dir).await;
            apply_mtime(&abs, mtime_ms).await;
            return Ok(json!({"ok": true, "path": rel, "size": st.len() as i64, "skipped": true}));
        }
    }

    let have = uploaded_indexes(&dir)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let missing: Vec<String> = (0..total)
        .filter(|i| !have.contains(i))
        .map(|i| i.to_string())
        .collect();
    if !missing.is_empty() {
        return Err(http_error(
            409,
            &format!("missing chunks: {}", missing.join(",")),
        ));
    }

    let merged = dir.join("merged.bin");
    {
        let mut out = tokio::fs::File::create(&merged)
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?;
        for i in 0..total {
            let part = tokio::fs::read(dir.join(format!("{i}.part")))
                .await
                .map_err(|e| ApiError::internal(e.to_string()))?;
            out.write_all(&part)
                .await
                .map_err(|e| ApiError::internal(e.to_string()))?;
        }
        out.flush()
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?;
    }

    let merged_len = tokio::fs::metadata(&merged)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
        .len() as i64;
    // TS `if (body.size !== undefined && st.size !== body.size)`：缺省跳过；null/字符串/小数等
    // 因严格不等于 number 的 merged_len 都返回 422（error 里 expected 用 JS 模板串格式）。
    if let Some(raw) = size_raw {
        let exact = match raw {
            Value::Number(n) => n.as_f64().is_some_and(|v| v == merged_len as f64),
            _ => false,
        };
        if !exact {
            let expected = js_template_string(raw);
            let _ = tokio::fs::remove_file(&merged).await;
            return Err(http_error(
                422,
                &format!("size mismatch: expected {expected}, got {merged_len}"),
            ));
        }
    }
    if let Some(h) = &hash {
        let actual = sha256_file(&merged)
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?;
        if actual != h.to_lowercase() {
            let _ = tokio::fs::remove_file(&merged).await;
            return Err(http_error(
                422,
                &format!("hash mismatch: expected {h}, got {actual}"),
            ));
        }
    }

    if let Some(parent) = Path::new(&abs).parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?;
    }
    if is_file(&abs).await {
        run_overwrite_hook(state, &abs, uid).await;
    }
    if let Err(e) = tokio::fs::rename(&merged, &abs).await {
        if e.kind() == std::io::ErrorKind::CrossesDevices {
            // 跨卷（Node EXDEV）：跨卷回退 copy + rm；不能把其它平台同号错误（如 Unix EEXIST 17）当跨盘
            tokio::fs::copy(&merged, &abs)
                .await
                .map_err(|e| ApiError::internal(e.to_string()))?;
            let _ = tokio::fs::remove_file(&merged).await;
        } else {
            return Err(ApiError::internal(e.to_string()));
        }
    }
    let _ = tokio::fs::remove_dir_all(&dir).await;
    apply_mtime(&abs, mtime_ms).await;
    Ok(json!({"ok": true, "path": rel, "size": merged_len, "skipped": false}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn existing_size_matches_cases() {
        let len = 1024u64;
        assert!(existing_size_matches(len, None));
        assert!(existing_size_matches(len, Some(&Value::Null)));
        assert!(existing_size_matches(len, Some(&json!(1024))));
        assert!(!existing_size_matches(len, Some(&json!(1024.5))));
        assert!(!existing_size_matches(len, Some(&json!(1025))));
        assert!(!existing_size_matches(len, Some(&json!("1024"))));
        assert!(!existing_size_matches(len, Some(&json!(true))));
        assert!(zero_total_size_ok(None));
        assert!(zero_total_size_ok(Some(&Value::Null)));
        assert!(zero_total_size_ok(Some(&json!(0))));
        assert!(zero_total_size_ok(Some(&json!(0.0))));
        assert!(!zero_total_size_ok(Some(&json!("0"))));
        assert!(!zero_total_size_ok(Some(&json!(false))));
        assert!(!zero_total_size_ok(Some(&json!(1))));
    }
}

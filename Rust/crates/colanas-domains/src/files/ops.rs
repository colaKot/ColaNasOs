//! 文件域写操作：新建目录 / 重命名 / 移动（含复制）/ 删除（进回收站）/ 回收站管理（对齐 `ops.ts`）。
//!
//! 安全约定（三条，全部落在 `resolve_in_root` + `assert_safe_target` 上）：
//! 1. 一律先 `resolve_in_root`，越界抛 403；
//! 2. 根目录本身、回收站目录本身永远不可删不可移；
//! 3. 删除默认进回收站（`.colanas-trash/<批次>/<原相对路径>`），`permanent: true` 才真删。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use colanas_core::error::ApiError;
use colanas_core::json_util::js_string;
use colanas_db::Db;
use rusqlite::params;
use serde_json::{Value, json};

use super::fs_root::{
    assert_not_internal, files_root, http_error, lexical_clean, relative_between, resolve_in_root,
    resolve_write_path, to_posix,
};

/// 回收站目录名（位于 files 根下）
pub const TRASH_DIR: &str = ".colanas-trash";
/// 单次批量操作上限
const MAX_BATCH: usize = 500;

#[derive(Debug, Clone)]
pub struct OpFailure {
    pub path: String,
    pub error: String,
}

#[derive(Debug, Clone, Default)]
pub struct OpResult {
    pub done: Vec<String>,
    pub failed: Vec<OpFailure>,
    pub trashed_to: Option<String>,
}

impl OpResult {
    pub fn to_json(&self) -> Value {
        let mut m = serde_json::Map::new();
        m.insert("done".into(), json!(self.done));
        m.insert(
            "failed".into(),
            Value::Array(
                self.failed
                    .iter()
                    .map(|f| json!({"path": f.path, "error": f.error}))
                    .collect(),
            ),
        );
        if let Some(t) = &self.trashed_to {
            m.insert("trashedTo".into(), json!(t));
        }
        Value::Object(m)
    }
}

fn path_str(p: &Path) -> String {
    p.to_string_lossy().to_string()
}

fn clean(s: &str) -> PathBuf {
    lexical_clean(Path::new(s))
}

fn rel_of(root: &str, abs: &str) -> String {
    to_posix(&relative_between(&clean(root), &clean(abs)).to_string_lossy())
}

/// 根目录 / 回收站本身不可删不可移
fn assert_safe_target(root: &str, abs: &str) -> Result<String, ApiError> {
    let rel = rel_of(root, abs);
    if rel.is_empty() || rel == "." || clean(abs) == clean(root) {
        return Err(http_error(
            400,
            "refuse to operate on the files root itself",
        ));
    }
    if rel == TRASH_DIR || rel.starts_with(&format!("{TRASH_DIR}/")) {
        return Err(http_error(400, "refuse to operate on the trash directory"));
    }
    Ok(rel)
}

/// 写操作的目标校验（新建目录 / 重命名共用）：根外（整机绝对路径）只拦数据目录内部
fn assert_writable_target(
    root: &str,
    abs: &str,
    data_dir: Option<&str>,
) -> Result<String, ApiError> {
    assert_not_internal(data_dir, abs)?;
    let rel = rel_of(root, abs);
    if !rel.is_empty() && rel != "." && (rel.starts_with("..") || Path::new(&rel).is_absolute()) {
        return Ok(to_posix(abs));
    }
    assert_safe_target(root, abs)
}

/// 文件名只允许单段
fn assert_plain_name(name: &str) -> Result<String, ApiError> {
    let v = name.trim();
    if v.is_empty() {
        return Err(http_error(400, "name required"));
    }
    if v == "." || v == ".." {
        return Err(http_error(400, "invalid name"));
    }
    if v.contains('/') || v.contains('\\') {
        return Err(http_error(400, "name must not contain path separators"));
    }
    if v.chars().count() > 255 {
        return Err(http_error(400, "name too long"));
    }
    Ok(v.to_string())
}

fn exists_blocking(p: &str) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

fn remove_any(src: &Path) -> std::io::Result<()> {
    let md = std::fs::symlink_metadata(src)?;
    if md.is_dir() {
        std::fs::remove_dir_all(src)
    } else {
        std::fs::remove_file(src)
    }
}

fn copy_recursive(src: &Path, dest: &Path) -> std::io::Result<()> {
    let md = std::fs::symlink_metadata(src)?;
    if md.is_dir() {
        std::fs::create_dir_all(dest)?;
        for ent in std::fs::read_dir(src)? {
            let ent = ent?;
            copy_recursive(&ent.path(), &dest.join(ent.file_name()))?;
        }
        Ok(())
    } else {
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(src, dest)?;
        Ok(())
    }
}

pub(crate) fn move_path_sync(src: &Path, dest: &Path) -> std::io::Result<()> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::rename(src, dest) {
        Ok(()) => Ok(()),
        // EXDEV：Windows ERROR_NOT_SAME_DEVICE = 17，Unix EXDEV = 18
        Err(e) if e.raw_os_error() == Some(17) || e.raw_os_error() == Some(18) => {
            let src = src.to_path_buf();
            let dest = dest.to_path_buf();
            copy_recursive(&src, &dest)?;
            remove_any(&src)?;
            Ok(())
        }
        Err(e) => Err(e),
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    match tokio::task::spawn_blocking(f).await {
        Ok(r) => r,
        Err(e) => Err(ApiError::internal(e.to_string())),
    }
}

fn body_str(body: &Value, key: &str) -> Option<String> {
    let v = body.as_object()?.get(key)?;
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Null => None,
        other => Some(js_string(Some(other))),
    }
}

fn body_str_list(body: &Value, key: &str) -> Vec<String> {
    body.as_object()
        .and_then(|o| o.get(key))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// 索引表跟着文件走：删掉受影响前缀，避免 /files/search 返回幽灵条目
async fn forget_index(db: &Arc<Db>, rel_prefixes: Vec<String>) {
    let rels: Vec<String> = rel_prefixes.into_iter().filter(|r| !r.is_empty()).collect();
    if rels.is_empty() {
        return;
    }
    let db2 = db.clone();
    let _ = db2
        .write(move |tx| {
            for rel in &rels {
                tx.execute(
                    "delete from files_meta where path = ?1 or path like ?2",
                    params![rel, format!("{rel}/%")],
                )?;
            }
            Ok(())
        })
        .await;
}

/// POST /files/mkdir —— `{ path }`，中间层自动补齐
pub async fn mkdir(body: &Value, data_dir: Option<&str>) -> Result<Value, ApiError> {
    let root = files_root();
    let target = resolve_write_path(&root, body_str(body, "path").as_deref())?;
    let rel = assert_writable_target(&root, &target, data_dir)?;
    let target_c = target.clone();
    blocking(move || {
        if exists_blocking(&target_c) {
            return Err(http_error(409, "already exists"));
        }
        std::fs::create_dir_all(&target_c).map_err(|e| ApiError::internal(e.to_string()))?;
        Ok(())
    })
    .await?;
    Ok(json!({"path": rel}))
}

/// POST /files/rename —— `{ path, name }`，同目录改名
pub async fn rename(body: &Value, db: &Arc<Db>, data_dir: Option<&str>) -> Result<Value, ApiError> {
    let root = files_root();
    let src = resolve_write_path(&root, body_str(body, "path").as_deref())?;
    let from = assert_writable_target(&root, &src, data_dir)?;
    let name = assert_plain_name(&body_str(body, "name").unwrap_or_default())?;
    let src_path = clean(&src);
    let parent = src_path
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let dest = clean(&Path::new(&parent).join(&name).to_string_lossy());
    let dest_s = path_str(&dest);
    let to = assert_writable_target(&root, &dest_s, data_dir)?;
    let src_s = path_str(&src_path);
    let dest_c = dest_s.clone();
    blocking(move || {
        if !exists_blocking(&src_s) {
            return Err(http_error(404, "path not found"));
        }
        if exists_blocking(&dest_c) {
            return Err(http_error(409, "target already exists"));
        }
        std::fs::rename(&src_s, &dest_c).map_err(|e| ApiError::internal(e.to_string()))?;
        Ok(())
    })
    .await?;
    forget_index(db, vec![from.clone(), to.clone()]).await;
    Ok(json!({"path": to, "from": from}))
}

/// POST /files/move —— `{ paths, to, copy? }`：批量，单条失败不影响其它条
pub async fn move_paths(body: &Value, db: &Arc<Db>) -> Result<OpResult, ApiError> {
    let root = files_root();
    let paths = body_str_list(body, "paths");
    if paths.is_empty() {
        return Err(http_error(400, "paths required"));
    }
    if paths.len() > MAX_BATCH {
        return Err(http_error(
            400,
            &format!("too many paths (max {MAX_BATCH})"),
        ));
    }
    let dest_dir = resolve_in_root(&root, body_str(body, "to").as_deref())?;
    let dest_rel = rel_of(&root, &dest_dir);
    if dest_rel == TRASH_DIR || dest_rel.starts_with(&format!("{TRASH_DIR}/")) {
        return Err(http_error(400, "refuse to move into the trash directory"));
    }
    let dest_meta = tokio::fs::metadata(&dest_dir).await.ok();
    if !matches!(&dest_meta, Some(m) if m.is_dir()) {
        return Err(http_error(400, "target must be an existing directory"));
    }
    let copy = body
        .as_object()
        .and_then(|o| o.get("copy"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let root_c = root.clone();
    let dest_dir_c = std::path::PathBuf::from(&dest_dir);
    let out = blocking(move || {
        let mut done: Vec<String> = Vec::new();
        let mut failed: Vec<OpFailure> = Vec::new();
        let mut touched: Vec<String> = Vec::new();
        for input in &paths {
            let step = (|| -> Result<(String, String), ApiError> {
                let src = resolve_in_root(&root_c, Some(input))?;
                let src_rel = assert_safe_target(&root_c, &src)?;
                if !exists_blocking(&src) {
                    return Err(http_error(404, "path not found"));
                }
                let rel_back =
                    relative_between(&clean(&src), &clean(&dest_dir_c.to_string_lossy()));
                let rb = rel_back.to_string_lossy().to_string();
                if !rb.starts_with("..") && !rel_back.is_absolute() {
                    return Err(http_error(400, "cannot move a directory into itself"));
                }
                let base = super::download::basename_of(&src);
                let dest = dest_dir_c.join(&base);
                let dest_s = path_str(&dest);
                if exists_blocking(&dest_s) {
                    return Err(http_error(409, "target already exists"));
                }
                if copy {
                    copy_recursive(&clean(&src), &dest)
                        .map_err(|e| ApiError::internal(e.to_string()))?;
                } else {
                    move_path_sync(&clean(&src), &dest)
                        .map_err(|e| ApiError::internal(e.to_string()))?;
                }
                Ok((src_rel, rel_of(&root_c, &dest_s)))
            })();
            match step {
                Ok((src_rel, dest_rel)) => {
                    done.push(input.clone());
                    touched.push(src_rel);
                    touched.push(dest_rel);
                }
                Err(e) => failed.push(OpFailure {
                    path: input.clone(),
                    error: e.message.clone(),
                }),
            }
        }
        Ok((done, failed, touched))
    })
    .await?;
    let (done, failed, touched) = out;
    forget_index(db, touched).await;
    Ok(OpResult {
        done,
        failed,
        trashed_to: None,
    })
}

/// UTC 批次戳：`YYYYMMDD-HHMMSS`（等价 `new Date().toISOString().replace(/[-:]/g,'').replace(/\..+$/,'').replace('T','-')`）
pub fn utc_batch_stamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    // civil_from_days (Howard Hinnant)
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    format!("{y:04}{mo:02}{d:02}-{h:02}{m:02}{s:02}")
}

/// POST /files/delete —— `{ paths, permanent? }`：默认移入 `.colanas-trash/<批次>/<原相对路径>`
pub async fn delete(body: &Value, db: &Arc<Db>) -> Result<OpResult, ApiError> {
    let root = files_root();
    let paths = body_str_list(body, "paths");
    if paths.is_empty() {
        return Err(http_error(400, "paths required"));
    }
    if paths.len() > MAX_BATCH {
        return Err(http_error(
            400,
            &format!("too many paths (max {MAX_BATCH})"),
        ));
    }
    let permanent = body
        .as_object()
        .and_then(|o| o.get("permanent"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let batch = utc_batch_stamp();
    let batch_dir = Path::new(&root).join(TRASH_DIR).join(&batch);

    let root_c = root.clone();
    let paths_c = paths.clone();
    let batch_dir_c = batch_dir.clone();
    let (done, failed) = blocking(move || {
        let mut done: Vec<String> = Vec::new();
        let mut failed: Vec<OpFailure> = Vec::new();
        for input in &paths_c {
            let step = (|| -> Result<(), ApiError> {
                let src = resolve_in_root(&root_c, Some(input))?;
                let rel = assert_safe_target(&root_c, &src)?;
                if !exists_blocking(&src) {
                    return Err(http_error(404, "path not found"));
                }
                if permanent {
                    remove_any(&clean(&src)).map_err(|e| ApiError::internal(e.to_string()))?;
                } else {
                    let dest = batch_dir_c.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
                    move_path_sync(&clean(&src), &dest)
                        .map_err(|e| ApiError::internal(e.to_string()))?;
                }
                Ok(())
            })();
            match step {
                Ok(()) => done.push(input.clone()),
                Err(e) => failed.push(OpFailure {
                    path: input.clone(),
                    error: e.message.clone(),
                }),
            }
        }
        Ok((done, failed))
    })
    .await?;
    let forget: Vec<String> = paths
        .iter()
        .map(|p| p.trim_start_matches(['/', '\\']).to_string())
        .collect();
    forget_index(db, forget).await;
    Ok(OpResult {
        done,
        failed,
        trashed_to: if permanent { None } else { Some(batch) },
    })
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct TrashItem {
    pub name: String,
    pub dir: bool,
    pub size: i64,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct TrashBatch {
    pub batch: String,
    pub items: Vec<TrashItem>,
}

/// GET /files/trash —— 列出回收站批次与条目（一层，供客户端还原）
pub async fn trash_list() -> Value {
    let base = Path::new(&files_root()).join(TRASH_DIR);
    let out = blocking(move || {
        let mut batches: Vec<TrashBatch> = Vec::new();
        let Ok(rd) = std::fs::read_dir(&base) else {
            return Ok(
                serde_json::to_value(serde_json::json!({"batches": batches}))
                    .unwrap_or(Value::Null),
            );
        };
        let mut dirs: Vec<String> = Vec::new();
        for ent in rd.flatten() {
            if ent.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                dirs.push(ent.file_name().to_string_lossy().to_string());
            }
        }
        dirs.sort();
        dirs.reverse();
        fn walk(abs: &Path, rel: &str, items: &mut Vec<TrashItem>) {
            let Ok(rd) = std::fs::read_dir(abs) else {
                return;
            };
            for ent in rd.flatten() {
                let name = ent.file_name().to_string_lossy().to_string();
                let child = if rel.is_empty() {
                    name
                } else {
                    format!("{rel}/{name}")
                };
                let ft = ent.file_type().ok();
                if ft.map(|t| t.is_dir()).unwrap_or(false) {
                    items.push(TrashItem {
                        name: child.clone(),
                        dir: true,
                        size: 0,
                    });
                    walk(&ent.path(), &child, items);
                } else {
                    let size = std::fs::metadata(ent.path())
                        .map(|m| m.len() as i64)
                        .unwrap_or(0);
                    items.push(TrashItem {
                        name: child,
                        dir: false,
                        size,
                    });
                }
            }
        }
        for batch in dirs {
            let mut items: Vec<TrashItem> = Vec::new();
            walk(&base.join(&batch), "", &mut items);
            batches.push(TrashBatch { batch, items });
        }
        Ok(serde_json::to_value(serde_json::json!({"batches": batches})).unwrap_or(Value::Null))
    })
    .await;
    out.unwrap_or_else(|_| json!({"batches": []}))
}

/// POST /files/trash/restore —— `{ batch, paths }` 还原到原相对路径
pub async fn trash_restore(body: &Value) -> Result<OpResult, ApiError> {
    let root = files_root();
    let batch = assert_plain_name(&body_str(body, "batch").unwrap_or_default())?;
    let paths = body_str_list(body, "paths");
    if paths.is_empty() {
        return Err(http_error(400, "paths required"));
    }
    let root_c = root.clone();
    let batch_c = batch.clone();
    let paths_c = paths.clone();
    let (done, failed) = blocking(move || {
        let mut done: Vec<String> = Vec::new();
        let mut failed: Vec<OpFailure> = Vec::new();
        let base = Path::new(&root_c).join(TRASH_DIR).join(&batch_c);
        for rel in &paths_c {
            let step = (|| -> Result<String, ApiError> {
                let clean_rel = rel.trim_start_matches(['/', '\\']);
                let src = base.join(clean_rel.replace('/', std::path::MAIN_SEPARATOR_STR));
                let dest =
                    Path::new(&root_c).join(clean_rel.replace('/', std::path::MAIN_SEPARATOR_STR));
                let src_s = path_str(&src);
                let dest_s = path_str(&dest);
                if !exists_blocking(&src_s) {
                    return Err(http_error(404, "trash item not found"));
                }
                if exists_blocking(&dest_s) {
                    return Err(http_error(409, "target already exists"));
                }
                move_path_sync(&src, &dest).map_err(|e| ApiError::internal(e.to_string()))?;
                Ok(clean_rel.to_string())
            })();
            match step {
                Ok(clean_rel) => done.push(clean_rel),
                Err(e) => failed.push(OpFailure {
                    path: rel.clone(),
                    error: e.message.clone(),
                }),
            }
        }
        Ok((done, failed))
    })
    .await?;
    Ok(OpResult {
        done,
        failed,
        trashed_to: None,
    })
}

/// POST /files/trash/empty —— 清空回收站（可指定批次；不指定就全清）
pub async fn trash_empty(body: &Value) -> Result<Value, ApiError> {
    let root = files_root();
    let base = Path::new(&root).join(TRASH_DIR);
    let raw_batch = body_str(body, "batch").unwrap_or_default();
    let target = if !raw_batch.is_empty() {
        let name = assert_plain_name(&raw_batch)?;
        base.join(name)
    } else {
        base.clone()
    };
    let rel = relative_between(&base, &target);
    let rel_s = rel.to_string_lossy().to_string();
    if rel_s.starts_with("..") || rel.is_absolute() {
        return Err(http_error(400, "invalid batch"));
    }
    let had_batch = !raw_batch.is_empty();
    let removed = blocking(move || {
        let entries = std::fs::read_dir(&target).map(|rd| rd.count()).unwrap_or(0);
        if target.exists() {
            let _ = remove_any(&target);
        }
        if !had_batch {
            let _ = std::fs::create_dir_all(&base);
        }
        Ok(entries)
    })
    .await?;
    Ok(json!({"removed": removed}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_stamp_shape() {
        let s = utc_batch_stamp();
        assert_eq!(s.len(), 15);
        assert_eq!(&s[8..9], "-");
        assert!(s[..8].chars().all(|c| c.is_ascii_digit()));
        assert!(s[9..].chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn plain_name_rules() {
        let e = assert_plain_name("").unwrap_err();
        assert_eq!(e.message, "name required");
        let e = assert_plain_name("..").unwrap_err();
        assert_eq!(e.message, "invalid name");
        let e = assert_plain_name("x/y").unwrap_err();
        assert_eq!(e.message, "name must not contain path separators");
        assert_eq!(assert_plain_name(" ok ").unwrap(), "ok");
    }
}

//! 缩略图缓存目录迁移任务：`video.trickplay.relocate`（迁移自 `trickplay.ts#relocateTrickplayCache`）。
//!
//! 把当前根下每个库目录搬到 `<to>/trickplay`（同名目录先删后搬；rename 跨卷失败时逐文件复制并回报
//! 字节进度），全部成功后写回配置 `video.trickplay.cacheDir=parent`，最后删除旧根。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use colanas_core::json_util::js_string;
use colanas_core::queue::{FnHandler, TaskContext};
use colanas_http::state::KernelState;
use serde_json::{Value, json};

use crate::video::settings::{set_trickplay_cache_dir, trickplay_root};

fn absolute_like_resolve(p: &Path) -> PathBuf {
    match fs::canonicalize(p) {
        Ok(c) => c,
        Err(_) => std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf()),
    }
}

fn norm_for_cmp(p: &Path) -> String {
    let mut s = p.to_string_lossy().replace('\\', "/");
    while s.len() > 1 && s.ends_with('/') && !s.ends_with(":/") {
        s.pop();
    }
    s.to_ascii_lowercase()
}

fn is_inside(child: &Path, base: &Path) -> bool {
    let c = norm_for_cmp(child);
    let b = norm_for_cmp(base);
    let bpref = if b.ends_with('/') {
        b.clone()
    } else {
        format!("{b}/")
    };
    c.starts_with(&bpref) && c != b
}

fn tree_bytes(p: &Path) -> u64 {
    let Ok(st) = fs::metadata(p) else {
        return 0;
    };
    if !st.is_dir() {
        return st.len();
    }
    let mut sum = 0u64;
    if let Ok(rd) = fs::read_dir(p) {
        for ent in rd.flatten() {
            sum += tree_bytes(&ent.path());
        }
    }
    sum
}

struct RelocateProgress<'a> {
    ctx: Option<&'a TaskContext>,
    done: u64,
    total: u64,
}

impl RelocateProgress<'_> {
    async fn report(&self) {
        if let Some(ctx) = self.ctx {
            let pct = if self.total > 0 {
                ((self.done as f64 / self.total as f64) * 100.0)
                    .round()
                    .min(100.0)
            } else {
                100.0
            };
            ctx.progress(pct, Some(self.done as i64), Some(self.total as i64))
                .await;
        }
    }
}

async fn copy_tree_moving(
    src: &Path,
    dst: &Path,
    prog: &mut RelocateProgress<'_>,
) -> Result<(), String> {
    let meta = fs::metadata(src).map_err(|e| e.to_string())?;
    if meta.is_dir() {
        fs::create_dir_all(dst).map_err(|e| e.to_string())?;
        let rd = fs::read_dir(src).map_err(|e| e.to_string())?;
        for ent in rd {
            let ent = ent.map_err(|e| e.to_string())?;
            let child_src = ent.path();
            let child_dst = dst.join(ent.file_name());
            Box::pin(copy_tree_moving(&child_src, &child_dst, prog)).await?;
        }
        let _ = fs::remove_dir_all(src);
        return Ok(());
    }
    fs::copy(src, dst).map_err(|e| e.to_string())?;
    prog.done += meta.len();
    prog.report().await;
    let _ = fs::remove_file(src);
    Ok(())
}

async fn move_entry(src: &Path, dst: &Path, prog: &mut RelocateProgress<'_>) -> Result<(), String> {
    let size = tree_bytes(src);
    match fs::rename(src, dst) {
        Ok(()) => {
            prog.done += size;
            prog.report().await;
            Ok(())
        }
        Err(err) => {
            // TS 只在 Node 报 EXDEV 时跨盘复制：Windows 为 ERROR_NOT_SAME_DEVICE=17，
            // Unix 为 EXDEV=18；不能把另一平台的错误码也当跨盘。
            let cross = if cfg!(windows) {
                err.raw_os_error() == Some(17)
            } else {
                err.raw_os_error() == Some(18)
            };
            if !cross {
                return Err(err.to_string());
            }
            copy_tree_moving(src, dst, prog).await
        }
    }
}

pub(crate) fn register_tasks(state: &Arc<KernelState>) {
    let st = state.clone();
    let st_task = st.clone();
    let _ = st.queue.register(
        "video.trickplay.relocate",
        Arc::new(FnHandler(move |payload: Value, ctx: TaskContext| {
            let st = st_task.clone();
            async move {
                let raw_to = payload
                    .get("to")
                    .map(|v| js_string(Some(v)))
                    .unwrap_or_default();
                let to = raw_to.trim();
                if to.is_empty() {
                    return Ok(json!(0));
                }
                let parent: PathBuf = absolute_like_resolve(&PathBuf::from(to));
                let target = parent.join("trickplay");
                let from = absolute_like_resolve(&PathBuf::from(trickplay_root(&st)));
                if norm_for_cmp(&target) == norm_for_cmp(&from) {
                    return Err("trickplay cache dir unchanged".to_string());
                }
                if is_inside(&target, &from) || is_inside(&from, &target) {
                    return Err("trickplay cache dir overlaps".to_string());
                }
                fs::create_dir_all(&target).map_err(|e| e.to_string())?;
                let mut names: Vec<PathBuf> = Vec::new();
                match fs::read_dir(&from) {
                    Ok(rd) => {
                        for ent in rd {
                            let ent = ent.map_err(|e| e.to_string())?;
                            names.push(ent.path());
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.to_string()),
                }
                let total: u64 = names.iter().map(|p| tree_bytes(p)).sum();
                let mut prog = RelocateProgress {
                    ctx: Some(&ctx),
                    done: 0,
                    total,
                };
                prog.report().await;
                for src in &names {
                    let name = src.file_name().unwrap_or_default();
                    let dst = target.join(name);
                    let _ = fs::remove_dir_all(&dst);
                    let _ = fs::remove_file(&dst);
                    move_entry(src, &dst, &mut prog).await?;
                }
                set_trickplay_cache_dir(&st, &parent.to_string_lossy()).await?;
                let _ = fs::remove_dir_all(&from);
                ctx.progress(100.0, Some(total as i64), Some(total as i64))
                    .await;
                let moved = names.len();
                ctx.log(
                    "info",
                    "video.trickplay.relocate",
                    Some(json!({
                        "from": from.to_string_lossy(),
                        "to": target.to_string_lossy(),
                        "moved": moved,
                        "bytes": total,
                    })),
                );
                Ok(json!(moved))
            }
        })),
        false,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn tree_bytes_and_move_entry() {
        let base = std::env::temp_dir().join(format!(
            "colanas-tp-reloc-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let src = base.join("src");
        let dst = base.join("dst");
        fs::create_dir_all(src.join("lib/key")).unwrap();
        fs::write(src.join("lib/key/a.bin"), vec![1u8; 10]).unwrap();
        fs::write(src.join("lib/key/b.bin"), vec![2u8; 5]).unwrap();
        assert_eq!(tree_bytes(&src), 15);
        let mut prog = RelocateProgress {
            ctx: None,
            done: 0,
            total: 15,
        };
        move_entry(&src, &dst, &mut prog).await.unwrap();
        assert_eq!(prog.done, 15);
        assert!(!src.exists());
        assert_eq!(tree_bytes(&dst), 15);
        assert!(is_inside(Path::new("/a/b/trickplay"), Path::new("/a/b")));
        assert!(!is_inside(Path::new("/a/b"), Path::new("/a/b")));
        let _ = fs::remove_dir_all(&base);
    }
}

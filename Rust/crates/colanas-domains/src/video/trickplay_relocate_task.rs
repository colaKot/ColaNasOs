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

/// 阻塞版递归拷贝并删除源（只在 `spawn_blocking` 线程中调用）：每搬完一个文件回调一次字节数。
fn copy_tree_moving_sync(
    src: &Path,
    dst: &Path,
    on_file: &mut dyn FnMut(u64),
) -> Result<u64, String> {
    let meta = fs::metadata(src).map_err(|e| e.to_string())?;
    if meta.is_dir() {
        fs::create_dir_all(dst).map_err(|e| e.to_string())?;
        let rd = fs::read_dir(src).map_err(|e| e.to_string())?;
        let mut moved = 0u64;
        for ent in rd {
            let ent = ent.map_err(|e| e.to_string())?;
            let child_src = ent.path();
            let child_dst = dst.join(ent.file_name());
            moved += copy_tree_moving_sync(&child_src, &child_dst, on_file)?;
        }
        let _ = fs::remove_dir_all(src);
        return Ok(moved);
    }
    fs::copy(src, dst).map_err(|e| e.to_string())?;
    let _ = fs::remove_file(src);
    on_file(meta.len());
    Ok(meta.len())
}

async fn copy_tree_moving(
    src: &Path,
    dst: &Path,
    prog: &mut RelocateProgress<'_>,
) -> Result<(), String> {
    let src_c = src.to_path_buf();
    let dst_c = dst.to_path_buf();
    // 跨盘复制时按文件上报进度（旧实现整个顶层目录复制完才跳一次进度，大目录会长时间卡住）。
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<u64>();
    let mut join = tokio::task::spawn_blocking(move || {
        copy_tree_moving_sync(&src_c, &dst_c, &mut |n| {
            let _ = tx.send(n);
        })
    });
    let mut rx_open = true;
    loop {
        tokio::select! {
            biased;
            msg = rx.recv(), if rx_open => {
                match msg {
                    Some(n) => {
                        prog.done += n;
                        prog.report().await;
                    }
                    None => rx_open = false,
                }
            }
            res = &mut join => {
                let r = res.map_err(|e| e.to_string())?;
                while let Ok(n) = rx.try_recv() {
                    prog.done += n;
                }
                prog.report().await;
                return r.map(|_| ());
            }
        }
    }
}

async fn move_entry(src: &Path, dst: &Path, prog: &mut RelocateProgress<'_>) -> Result<(), String> {
    let src_c = src.to_path_buf();
    let size = tokio::task::spawn_blocking(move || tree_bytes(&src_c))
        .await
        .unwrap_or(0);
    let src_c = src.to_path_buf();
    let dst_c = dst.to_path_buf();
    let renamed = tokio::task::spawn_blocking(move || fs::rename(&src_c, &dst_c))
        .await
        .map_err(|e| e.to_string())?;
    match renamed {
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
                let to_c = to.to_string();
                let from_root = trickplay_root(&st);
                let (parent, from) = tokio::task::spawn_blocking(move || {
                    (
                        absolute_like_resolve(&PathBuf::from(to_c)),
                        absolute_like_resolve(&PathBuf::from(from_root)),
                    )
                })
                .await
                .map_err(|e| e.to_string())?;
                let target = parent.join("trickplay");
                if norm_for_cmp(&target) == norm_for_cmp(&from) {
                    return Err("trickplay cache dir unchanged".to_string());
                }
                if is_inside(&target, &from) || is_inside(&from, &target) {
                    return Err("trickplay cache dir overlaps".to_string());
                }
                let from_c = from.clone();
                let target_c = target.clone();
                let (names, total) =
                    tokio::task::spawn_blocking(move || -> Result<(Vec<PathBuf>, u64), String> {
                        fs::create_dir_all(&target_c).map_err(|e| e.to_string())?;
                        let mut names: Vec<PathBuf> = Vec::new();
                        match fs::read_dir(&from_c) {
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
                        Ok((names, total))
                    })
                    .await
                    .map_err(|e| e.to_string())??;
                let mut prog = RelocateProgress {
                    ctx: Some(&ctx),
                    done: 0,
                    total,
                };
                prog.report().await;
                for src in &names {
                    let name = src.file_name().unwrap_or_default();
                    let dst = target.join(name);
                    let dst_c = dst.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = fs::remove_dir_all(&dst_c);
                        let _ = fs::remove_file(&dst_c);
                    })
                    .await;
                    move_entry(src, &dst, &mut prog).await?;
                }
                set_trickplay_cache_dir(&st, &parent.to_string_lossy()).await?;
                let from_c = from.clone();
                let _ = tokio::task::spawn_blocking(move || fs::remove_dir_all(&from_c)).await;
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

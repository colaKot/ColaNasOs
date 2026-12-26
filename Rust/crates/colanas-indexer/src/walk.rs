//! 并行目录遍历（rayon）：保留 TS `walk` 的深度优先顺序（目录内按名字排序、目录先于/递归位置展开），
//! 文件 stat 并行执行；输出相对路径统一 `/` 分隔、mtime 毫秒向下取整。
//!
//! 偏差：TS 用 `String.prototype.localeCompare`（ICU 排序，大小写与标点/重音规则与码点不同）；
//! Rust 侧使用 Unicode 码点序（`str::cmp`）。常见纯小写 ASCII 文件名下顺序一致；含大小写混排、
//! 重音或中文标点时排序可能不同（确定性不受影响，重启 sinceSeq 续传仍按同一顺序）。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rayon::prelude::*;

use crate::types::IndexEntry;

struct Child {
    name: String,
    path: PathBuf,
    is_dir: bool,
    is_file: bool,
}

fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn collect_dir(dir: &Path, rel: &str) -> Vec<IndexEntry> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut children: Vec<Child> = Vec::new();
    for e in rd.flatten() {
        // 与 Node Dirent 一致：不跟随 symlink（isDirectory/isFile 对 symlink 均为 false）
        let Ok(ft) = e.file_type() else { continue };
        if !ft.is_dir() && !ft.is_file() {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_string();
        children.push(Child {
            name,
            path: e.path(),
            is_dir: ft.is_dir(),
            is_file: ft.is_file(),
        });
    }
    children.sort_by(|a, b| a.name.cmp(&b.name));

    let parts: Vec<Vec<IndexEntry>> = children
        .par_iter()
        .map(|c| {
            let child_rel = if rel.is_empty() {
                c.name.clone()
            } else {
                format!("{rel}/{}", c.name)
            };
            if c.is_dir {
                collect_dir(&c.path, &child_rel)
            } else if c.is_file {
                match std::fs::metadata(&c.path) {
                    Ok(meta) => vec![IndexEntry {
                        path: child_rel,
                        size: meta.len() as i64,
                        mtime: mtime_ms(&meta),
                    }],
                    Err(_) => Vec::new(),
                }
            } else {
                Vec::new()
            }
        })
        .collect();

    let total: usize = parts.iter().map(Vec::len).sum();
    let mut out = Vec::with_capacity(total);
    for mut p in parts {
        out.append(&mut p);
    }
    out
}

/// 并行遍历 `root`，返回相对 `root` 的文件条目（`/` 分隔、目录名排序后 DFS 展开）。
pub fn walk_entries(root: &str) -> Vec<IndexEntry> {
    if root.is_empty() {
        return Vec::new();
    }
    collect_dir(Path::new(root), "")
}

/// JS `Math.floor(st.mtimeMs)` 的本地时间戳辅助（供测试与外部复用）。
pub fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_dir(tag: &str) -> PathBuf {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let p = std::env::temp_dir().join(format!(
            "colanas-indexer-walk-{tag}-{}-{n}",
            std::process::id()
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn walk_sorted_dfs_posix_paths() {
        let root = temp_dir("dfs");
        fs::create_dir_all(root.join("a").join("nested")).unwrap();
        fs::create_dir_all(root.join("b")).unwrap();
        fs::write(root.join("z.txt"), b"zz").unwrap();
        fs::write(root.join("a").join("2.txt"), b"22").unwrap();
        fs::write(root.join("a").join("10.txt"), b"101010").unwrap();
        fs::write(root.join("a").join("nested").join("x.bin"), b"x").unwrap();
        fs::write(root.join("b").join("m.txt"), b"m").unwrap();

        let entries = walk_entries(&root.to_string_lossy());
        let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        // 目录名排序后 DFS：a(10,2,nested/x) → b/m → z
        assert_eq!(
            paths,
            vec!["a/10.txt", "a/2.txt", "a/nested/x.bin", "b/m.txt", "z.txt"]
        );
        assert_eq!(entries[0].size, 6);
        assert_eq!(entries[1].size, 2);
        assert!(entries[0].mtime > 1_600_000_000_000);
        assert!(entries.iter().all(|e| !e.path.contains('\\')));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn walk_empty_or_missing_root_returns_empty() {
        let missing = std::env::temp_dir().join("colanas-indexer-missing-root-no-such");
        assert!(walk_entries(&missing.to_string_lossy()).is_empty());
        assert!(walk_entries("").is_empty());
        let empty = temp_dir("empty");
        assert!(walk_entries(&empty.to_string_lossy()).is_empty());
        let _ = fs::remove_dir_all(&empty);
    }
}

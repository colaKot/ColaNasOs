//! 影视库索引的懒清理（迁移自 `src/modules/video/stale-cleanup.ts`）。
//!
//! 只处理本地路径；SMB 来源（`//...`）或盘符离线时保守返回 true，不拿断盘当删除。

use std::path::{Path, PathBuf};

use rusqlite::types::Value;
use rusqlite::{Connection, params, params_from_iter};

use crate::files::fs_root::{
    absolute_input, files_root, is_absolute_input, resolve_abs, resolve_any_path,
};
use crate::video::sources::sql_text;

fn normalize_slash(p: &str) -> String {
    p.replace('\\', "/").trim_end_matches('/').to_string()
}

pub fn is_remote_rel_path(p: &str) -> bool {
    normalize_slash(p).starts_with("//")
}

fn local_absolute_path(rel: &str) -> Option<PathBuf> {
    if is_absolute_input(Some(rel)) {
        return Some(resolve_abs(&absolute_input(rel)));
    }
    if !cfg!(windows) && rel.starts_with('/') {
        return Some(PathBuf::from(rel));
    }
    let stripped = rel.trim_start_matches('/');
    resolve_any_path(&files_root(), Some(stripped))
        .ok()
        .map(PathBuf::from)
}

fn drive_root_available(abs: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::Component;
        if let Some(Component::Prefix(prefix)) = abs.components().next() {
            let mut root = PathBuf::from(prefix.as_os_str());
            root.push(std::path::MAIN_SEPARATOR_STR);
            return std::fs::metadata(&root).is_ok();
        }
    }
    let _ = abs;
    true
}

fn path_available(p: &str, kind: &str) -> bool {
    let rel = normalize_slash(p);
    if rel.is_empty() || is_remote_rel_path(&rel) {
        return true;
    }
    let Some(abs) = local_absolute_path(&rel) else {
        return true;
    };
    if !drive_root_available(&abs) {
        return true;
    }
    match std::fs::metadata(&abs) {
        Ok(meta) => {
            if kind == "dir" {
                meta.is_dir()
            } else {
                meta.is_file()
            }
        }
        Err(_) => false,
    }
}

/// 本地路径是否存在文件；批量版按盘符缓存「盘根可访问」结果，避免每行重复 stat 盘符。
pub fn local_file_available_batch(paths: &[String]) -> Vec<bool> {
    use std::collections::HashMap;
    let mut drive_cache: HashMap<char, bool> = HashMap::new();
    paths
        .iter()
        .map(|p| {
            let rel = normalize_slash(p);
            if rel.is_empty() || is_remote_rel_path(&rel) {
                return true;
            }
            let Some(abs) = local_absolute_path(&rel) else {
                return true;
            };
            #[cfg(windows)]
            {
                use std::path::Component;
                if let Some(Component::Prefix(prefix)) = abs.components().next() {
                    let s = prefix.as_os_str().to_string_lossy();
                    if let Some(ch) = s.chars().find(|c| c.is_ascii_alphabetic()) {
                        let ok = *drive_cache.entry(ch).or_insert_with(|| {
                            let mut root = PathBuf::from(prefix.as_os_str());
                            root.push(std::path::MAIN_SEPARATOR_STR);
                            std::fs::metadata(&root).is_ok()
                        });
                        if !ok {
                            return true;
                        }
                    }
                }
            }
            match std::fs::metadata(&abs) {
                Ok(meta) => meta.is_file(),
                Err(_) => false,
            }
        })
        .collect()
}

/// 本地路径是否仍然存在（目录）；SMB / 盘符离线时保守返回 true
pub fn local_dir_available(p: &str) -> bool {
    path_available(p, "dir")
}

/// 本地路径是否仍然存在（文件）；SMB / 盘符离线时保守返回 true
pub fn local_file_available(p: &str) -> bool {
    path_available(p, "file")
}

fn refresh_library_count(conn: &Connection, library_id: &str) -> rusqlite::Result<()> {
    conn.execute(
        "update video_libraries
            set items = (select count(*) from video_items where library_id = video_libraries.id)
                      + (select count(*) from image_items where library_id = video_libraries.id)
          where id = ?1",
        [library_id],
    )?;
    Ok(())
}

/// 清掉指定目录 / 目录前缀下的图片与视频索引
pub fn prune_video_folders(
    conn: &Connection,
    library_id: &str,
    folders: &[String],
) -> rusqlite::Result<usize> {
    let mut removed = 0usize;
    for raw in folders {
        let folder = normalize_slash(raw);
        if folder.is_empty() {
            continue;
        }
        let prefix = format!("{folder}/");
        let plen = prefix.encode_utf16().count() as i64;
        let vid_cond = "substr(video_items.dir_path, 1, ?1) = ?2";
        let img_cond = "substr(image_items.dir_path, 1, ?1) = ?2";
        conn.execute(
            &format!(
                "delete from video_progress
                  where item_id in (select id from video_items
                                     where library_id = ?3 and {vid_cond})"
            ),
            params![plen, prefix, library_id],
        )?;
        conn.execute(
            &format!(
                "delete from jp_actor_items
                  where item_id in (select id from video_items
                                     where library_id = ?3 and {vid_cond})"
            ),
            params![plen, prefix, library_id],
        )?;
        let vres = conn.execute(
            &format!("delete from video_items where library_id = ?3 and {vid_cond}"),
            params![plen, prefix, library_id],
        )?;
        let ires = conn.execute(
            &format!("delete from image_items where library_id = ?3 and {img_cond}"),
            params![plen, prefix, library_id],
        )?;
        removed += vres + ires;
    }
    if removed > 0 {
        refresh_library_count(conn, library_id)?;
    }
    Ok(removed)
}

/// 精确按 rel_path 删除已不存在的文件行（用于列表页兜底清理）
pub fn prune_video_rel_paths(
    conn: &Connection,
    library_id: &str,
    video_rels: &[String],
    image_rels: &[String],
) -> rusqlite::Result<usize> {
    const BATCH: usize = 200;
    let mut removed = 0usize;
    for chunk in video_rels.chunks(BATCH) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let mut params_v: Vec<Value> = vec![sql_text(library_id)];
        params_v.extend(chunk.iter().map(|p| sql_text(p)));
        let mut params_p: Vec<Value> = vec![sql_text(library_id)];
        params_p.extend(chunk.iter().map(|p| sql_text(p)));
        let mut params_d: Vec<Value> = vec![sql_text(library_id)];
        params_d.extend(chunk.iter().map(|p| sql_text(p)));
        conn.execute(
            &format!(
                "delete from video_progress
                  where item_id in (select id from video_items
                                     where library_id = ? and rel_path in ({placeholders}))"
            ),
            params_from_iter(params_v.iter()),
        )?;
        conn.execute(
            &format!(
                "delete from jp_actor_items
                  where item_id in (select id from video_items
                                     where library_id = ? and rel_path in ({placeholders}))"
            ),
            params_from_iter(params_p.iter()),
        )?;
        let vres = conn.execute(
            &format!(
                "delete from video_items where library_id = ? and rel_path in ({placeholders})"
            ),
            params_from_iter(params_d.iter()),
        )?;
        removed += vres;
    }
    for chunk in image_rels.chunks(BATCH) {
        let placeholders = vec!["?"; chunk.len()].join(", ");
        let mut params_d: Vec<Value> = vec![sql_text(library_id)];
        params_d.extend(chunk.iter().map(|p| sql_text(p)));
        let ires = conn.execute(
            &format!(
                "delete from image_items where library_id = ? and rel_path in ({placeholders})"
            ),
            params_from_iter(params_d.iter()),
        )?;
        removed += ires;
    }
    if removed > 0 {
        refresh_library_count(conn, library_id)?;
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_drive_input_normalized() {
        let p = local_absolute_path("/D:/Photos").unwrap();
        assert_eq!(p, resolve_abs("D:/Photos"));
        let unc = local_absolute_path("//host/share/x").unwrap();
        assert_eq!(unc, PathBuf::from("\\\\host\\share\\x"));
    }
}

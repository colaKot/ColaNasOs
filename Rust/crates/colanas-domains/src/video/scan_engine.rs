//! 本地视频扫描基础引擎（迁移自 `scan.ts#scanVideoLibrary/scanOneSource` 的本地视频子集）。
//!
//! 目前仅支持本地文件系统来源：递归遍历库根，识别常见视频扩展名，按 size+mtime 判断
//! 未变跳过，否则 upsert `video_items` 基础字段（id=`libraryId_base64url(fullRel)`，标题为文件名去扩展名，
//! container 为扩展名），可选清理已消失条目。未迁移： ffprobe 元数据、NFO/海报解析与回填、图片扫描、
//! SMB 探测/会话、来源统计与多来源细分、按 limit 截断以外的全部细节。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use serde_json::{Value, json};

use crate::files::fs_root::{files_root, resolve_any_path};
use crate::video::ffmpeg_media::probe_video_meta;
use crate::video::sources::LibraryRow;

const VIDEO_EXTS: &[&str] = &[
    "mkv", "mp4", "avi", "mov", "wmv", "flv", "ts", "m2ts", "webm", "rmvb", "rm", "mpg", "mpeg",
    "m4v", "iso",
];

fn video_container(name: &str) -> Option<String> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    if VIDEO_EXTS.contains(&ext.as_str()) {
        Some(ext)
    } else {
        None
    }
}

fn title_of(rel: &str) -> String {
    let base = rel.rsplit('/').next().unwrap_or(rel);
    match base.rsplit_once('.') {
        Some((stem, _)) => stem.to_string(),
        None => base.to_string(),
    }
}

fn dir_path_of(full_rel: &str) -> String {
    match full_rel.rsplit_once('/') {
        Some((dir, _)) => format!("{dir}/"),
        None => String::new(),
    }
}

fn item_id_of(library_id: &str, full_rel: &str) -> String {
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(full_rel.as_bytes());
    format!("{library_id}_{b64}")
}

fn walk_video_files(root: &Path, rel_base: &str, out: &mut Vec<(String, PathBuf)>, limit: usize) {
    if out.len() >= limit {
        return;
    }
    let Ok(rd) = fs::read_dir(root) else {
        return;
    };
    for ent in rd.flatten() {
        if out.len() >= limit {
            break;
        }
        let p = ent.path();
        let name = ent.file_name().to_string_lossy().to_string();
        let rel = if rel_base.is_empty() {
            name.clone()
        } else {
            format!("{rel_base}/{name}")
        };
        let Ok(ft) = ent.file_type() else {
            continue;
        };
        if ft.is_dir() {
            walk_video_files(&p, &rel, out, limit);
        } else if ft.is_file() && video_container(&name).is_some() {
            out.push((rel, p));
        }
    }
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

struct WriteRow {
    id: String,
    library_id: String,
    full_rel: String,
    dir_path: String,
    title: String,
    container: String,
    size: i64,
    mtime: i64,
    now: i64,
    probe: crate::video::ffmpeg_media::VideoProbeMeta,
}

pub(crate) struct ScanSummary {
    pub videos: i64,
    pub added: i64,
    pub updated: i64,
    pub skipped: i64,
    pub probed: i64,
    pub missing: i64,
    pub pruned: i64,
    pub errors: Vec<String>,
}

pub(crate) async fn scan_library_basic(
    state: &std::sync::Arc<colanas_http::state::KernelState>,
    lib: &LibraryRow,
    limit: i64,
    prune: bool,
) -> ScanSummary {
    let mut sum = ScanSummary {
        videos: 0,
        added: 0,
        updated: 0,
        skipped: 0,
        probed: 0,
        missing: 0,
        pruned: 0,
        errors: Vec::new(),
    };
    let abs_str = match resolve_any_path(&files_root(), Some(&lib.root_path)) {
        Ok(a) => a,
        Err(_) => {
            sum.errors.push(format!("{}: invalid path", lib.root_path));
            return sum;
        }
    };
    let root = PathBuf::from(&abs_str);
    if !root.exists() {
        sum.errors
            .push(format!("{}: path not found", lib.root_path));
        return sum;
    }
    let max_files = usize::try_from(limit.clamp(1, 200000)).unwrap_or(200000);
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    walk_video_files(&root, "", &mut files, max_files);
    let existing: HashMap<String, (String, Option<i64>, Option<i64>)> = state
        .db
        .read({
            let lib_id = lib.id.clone();
            move |conn| {
                let mut stmt = conn.prepare(
                    "select id, rel_path, size, mtime from video_items where library_id = ?1 and media_type = 'video'",
                )?;
                let mut rs = stmt.query([&lib_id])?;
                let mut out = HashMap::new();
                while let Some(r) = rs.next()? {
                    let id: String = r.get(0)?;
                    let rel: String = r.get(1)?;
                    out.insert(rel, (id, r.get(2)?, r.get(3)?));
                }
                Ok(out)
            }
        })
        .await
        .unwrap_or_default();
    sum.videos = files.len() as i64;
    let now = now_secs();
    let mut seen: HashSet<String> = HashSet::new();
    let mut writes: Vec<WriteRow> = Vec::new();
    for (rel_inside, abs) in &files {
        let full_rel = if lib.root_path.ends_with('/') {
            format!("{}{}", lib.root_path, rel_inside)
        } else {
            format!("{}/{}", lib.root_path, rel_inside)
        };
        seen.insert(full_rel.clone());
        let Ok(meta) = fs::metadata(abs) else {
            continue;
        };
        let size = meta.len() as i64;
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        if let Some((_, esize, emtime)) = existing.get(&full_rel)
            && *esize == Some(size)
            && *emtime == Some(mtime)
        {
            sum.skipped += 1;
            continue;
        }
        if existing.contains_key(&full_rel) {
            sum.updated += 1;
        } else {
            sum.added += 1;
        }
        let id = existing
            .get(&full_rel)
            .map(|(id, _, _)| id.clone())
            .unwrap_or_else(|| item_id_of(&lib.id, &full_rel));
        let container = video_container(rel_inside).unwrap_or_default();
        let probe = probe_video_meta(&abs.to_string_lossy()).await;
        if probe.duration_ms.is_some() {
            sum.probed += 1;
        }
        writes.push(WriteRow {
            id,
            library_id: lib.id.clone(),
            full_rel: full_rel.clone(),
            dir_path: dir_path_of(&full_rel),
            title: title_of(rel_inside),
            container,
            size,
            mtime,
            now,
            probe,
        });
    }
    if !writes.is_empty() {
        let res = state
            .db
            .write(move |tx| {
                for w in &writes {
                    tx.execute(
                        "insert into video_items (id, library_id, rel_path, dir_path, title, container, size, mtime, created_at, media_type, duration, width, height, video_codec, audio_codec, has_subtitle, is_4k) \
                         values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'video', ?10, ?11, ?12, ?13, ?14, ?15, ?16) \
                         on conflict(library_id, rel_path) do update set \
                          dir_path = excluded.dir_path, title = excluded.title, container = excluded.container, \
                          size = excluded.size, mtime = excluded.mtime, duration = excluded.duration, width = excluded.width, \
                          height = excluded.height, video_codec = excluded.video_codec, audio_codec = excluded.audio_codec, \
                          has_subtitle = excluded.has_subtitle, is_4k = excluded.is_4k",
                        rusqlite::params![
                            w.id, w.library_id, w.full_rel, w.dir_path, w.title, w.container, w.size, w.mtime, w.now,
                            w.probe.duration_ms, w.probe.width, w.probe.height, w.probe.video_codec, w.probe.audio_codec,
                            if w.probe.has_subtitle { 1 } else { 0 }, if w.probe.is_4k { 1 } else { 0 }
                        ],
                    )?;
                }
                Ok(())
            })
            .await;
        if let Err(e) = res {
            sum.errors
                .push(format!("{}: write failed: {e}", lib.root_path));
            return sum;
        }
    }
    let missing: Vec<String> = existing
        .keys()
        .filter(|rel| !seen.contains(*rel))
        .cloned()
        .collect();
    sum.missing = missing.len() as i64;
    if prune && !missing.is_empty() {
        let lib_id = lib.id.clone();
        let res = state
            .db
            .write(move |tx| {
                let mut n = 0i64;
                for rel in &missing {
                    n += tx.execute(
                        "delete from video_items where library_id = ?1 and rel_path = ?2 and media_type = 'video'",
                        rusqlite::params![&lib_id, rel],
                    )? as i64;
                }
                Ok(n)
            })
            .await;
        match res {
            Ok(n) => sum.pruned = n,
            Err(e) => sum
                .errors
                .push(format!("{}: prune failed: {e}", lib.root_path)),
        }
    }
    sum
}

pub(crate) fn scan_totals_json(libraries: i64, sum: &ScanSummary) -> Value {
    json!({
        "libraries": libraries,
        "videos": sum.videos,
        "images": 0,
        "added": sum.added,
        "updated": sum.updated,
        "skipped": sum.skipped,
        "probed": sum.probed,
        "missing": sum.missing,
        "pruned": sum.pruned,
        "nfoFilled": 0,
        "errors": sum.errors,
    })
}

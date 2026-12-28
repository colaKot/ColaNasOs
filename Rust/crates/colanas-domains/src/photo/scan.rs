//! 相册目录扫描（与 TS `scan.ts` 1:1 对齐）。
use std::collections::{HashMap, HashSet};
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use colanas_http::state::KernelState;

use super::album_rules::apply_album_rules_for_items;
use super::exif::{
    MEDIA_VER, build_pair_index, geohash_encode, is_media_file, is_video_file, read_media_meta,
};
use super::state::record_deleted_fingerprints;
use super::util::{in_list, now_sec, q};
use crate::files::walk::{WalkEntry, load_ignore_patterns, walk_sorted_files};

#[derive(Debug, Clone)]
pub struct LibraryRow {
    pub id: String,
    pub name: String,
    pub root_path: String,
    pub owner_id: String,
    pub created_at: i64,
    pub last_scan_at: Option<i64>,
    pub items: i64,
    pub shared: bool,
}

#[derive(Debug, Default, Clone)]
pub struct ScanResult {
    pub images: i64,
    pub added: i64,
    pub updated: i64,
    pub skipped: i64,
    pub missing: i64,
    pub pruned: i64,
}

struct ExistingRow {
    rel_path: String,
    size: i64,
    mtime: i64,
    taken_at: i64,
    media_ver: i64,
    live_kind: Option<String>,
    media_kind: Option<String>,
    duration_ms: Option<i64>,
    width: Option<i64>,
}

struct Need {
    rel: String,
    full_rel: String,
    abs: String,
    size: u64,
    mtime: i64,
    paired: Option<super::exif::PairHit>,
    prev_exists: bool,
}

/// COLANAS_PARSE_WORKERS（默认 4，与既有扫描并发口径一致；上限 64）。
fn parse_workers() -> usize {
    std::env::var("COLANAS_PARSE_WORKERS")
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v != 0.0)
        .map(|v| v.max(1.0).min(64.0).trunc() as usize)
        .unwrap_or(4)
}
/// COLANAS_PARSE_BATCH（默认 100 条落库一批；上限 5000）。
fn parse_batch() -> usize {
    std::env::var("COLANAS_PARSE_BATCH")
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v != 0.0)
        .map(|v| v.max(1.0).min(5000.0).trunc() as usize)
        .unwrap_or(100)
}

fn walk_files_blocking(base: &Path, root: &Path, rel_prefix: &str, limit: usize) -> Vec<WalkEntry> {
    let patterns = load_ignore_patterns(root);
    walk_sorted_files(base, rel_prefix, &patterns, Some(limit), is_media_file)
}

fn rel_key(rel: &str) -> String {
    rel.replace('\\', "/").to_lowercase()
}

type PairCache = HashMap<String, Option<super::exif::PairHit>>;

fn build_pair_cache(files: &[WalkEntry], base: &Path) -> (PairCache, HashSet<String>) {
    let mut pair_index_by_dir: HashMap<String, HashMap<String, super::exif::PairHit>> =
        HashMap::new();
    let mut pair_cache: PairCache = HashMap::new();
    let mut paired_rel: HashSet<String> = HashSet::new();
    for scanned in files {
        let abs0 = &scanned.abs;
        let abs0_str = abs0.to_string_lossy().to_string();
        if is_video_file(&abs0_str) {
            continue;
        }
        let dir0 = abs0.parent().unwrap_or(Path::new(".")).to_path_buf();
        let dir_key = dir0.to_string_lossy().to_string();
        let index = pair_index_by_dir
            .entry(dir_key)
            .or_insert_with(|| build_pair_index(&dir0));
        let stem0 = abs0
            .file_stem()
            .map(|x| x.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let hit = index.get(&stem0).cloned();
        if let Some(h) = &hit {
            if let Ok(relv) = Path::new(&h.path).strip_prefix(base) {
                paired_rel.insert(rel_key(&relv.to_string_lossy()));
            }
        }
        pair_cache.insert(abs0_str, hit);
    }
    (pair_cache, paired_rel)
}

pub async fn scan_library(
    state: &KernelState,
    lib: &LibraryRow,
    limit: i64,
    sub_dir: Option<&str>,
    opts_prune: bool,
    opts_force: bool,
) -> ScanResult {
    let root = crate::files::fs_root::files_root();
    let root_abs: String = if crate::files::fs_root::is_absolute_input(Some(&lib.root_path)) {
        let abs = crate::files::fs_root::resolve_abs(&crate::files::fs_root::absolute_input(
            &lib.root_path,
        ))
        .to_string_lossy()
        .to_string();
        crate::files::fs_root::register_extra_root(&abs);
        abs
    } else {
        match crate::files::fs_root::resolve_in_root(&root, Some(&lib.root_path)) {
            Ok(v) => v,
            Err(_) => return ScanResult::default(),
        }
    };
    let prefix = sub_dir
        .unwrap_or("")
        .trim_matches('/')
        .trim_matches('\\')
        .to_string();
    let base_abs = if prefix.is_empty() {
        root_abs.clone()
    } else {
        match crate::files::fs_root::resolve_in_root(&root_abs, Some(&prefix)) {
            Ok(v) => v,
            Err(_) => return ScanResult::default(),
        }
    };
    let lim = limit.clamp(1, 60000) as usize;
    let base_for_walk = base_abs.clone();
    let root_for_walk = root_abs.clone();
    let prefix_for_walk = prefix.clone();
    let (files, pair_cache, paired_rel) = tokio::task::spawn_blocking(move || {
        let base_path = Path::new(&base_for_walk);
        let files =
            walk_files_blocking(base_path, Path::new(&root_for_walk), &prefix_for_walk, lim);
        let (pair_cache, paired_rel) = build_pair_cache(&files, base_path);
        (files, pair_cache, paired_rel)
    })
    .await
    .unwrap_or_default();

    let lib_id = lib.id.clone();
    let existing_rows: Vec<ExistingRow> = match state
        .db
        .read(move |conn| {
            let mut st = conn.prepare(
                "select rel_path,size,mtime,taken_at,media_ver,live_kind,media_kind,duration_ms,width
                   from photo_items where library_id=?1",
            )?;
            let rows = st.query_map([&lib_id], |r| {
                Ok(ExistingRow {
                    rel_path: r.get(0)?,
                    size: r.get(1)?,
                    mtime: r.get(2)?,
                    taken_at: r.get(3)?,
                    media_ver: r.get(4)?,
                    live_kind: r.get(5)?,
                    media_kind: r.get(6)?,
                    duration_ms: r.get(7)?,
                    width: r.get(8)?,
                })
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await
    {
        Ok(v) => v,
        Err(_) => Vec::new(),
    };
    let mut existing: HashMap<String, ExistingRow> = HashMap::new();
    for r in existing_rows {
        existing.insert(r.rel_path.clone(), r);
    }

    let mut result = ScanResult {
        images: files.len() as i64,
        ..Default::default()
    };
    let scan_now = now_sec();
    let mut seen: HashSet<String> = HashSet::new();
    let mut needs: Vec<Need> = Vec::new();

    for scanned in &files {
        let rel = if prefix.is_empty() {
            scanned.rel.clone()
        } else {
            format!("{prefix}/{}", scanned.rel)
        };
        let abs_path = scanned.abs.clone();
        let abs = abs_path.to_string_lossy().to_string();
        let mtime = scanned.mtime;
        let full_rel = format!("{}/{}", lib.root_path, rel)
            .trim_start_matches('/')
            .to_string();
        seen.insert(full_rel.clone());
        if is_video_file(&abs) && paired_rel.contains(&rel_key(&scanned.rel)) {
            continue;
        }
        let prev = existing.get(&full_rel);
        let prev_plausible = prev
            .map(|p| p.taken_at > 86400 && p.taken_at < scan_now + 2 * 86400)
            .unwrap_or(false);
        let probe_missing = prev
            .map(|p| {
                p.media_kind.as_deref() == Some("video")
                    && (p.duration_ms.unwrap_or(0) <= 0 || p.width.is_none())
            })
            .unwrap_or(false);
        let prev_fresh = prev
            .map(|p| p.media_ver >= MEDIA_VER && !probe_missing)
            .unwrap_or(false);
        let paired_now = pair_cache.get(&abs).cloned().flatten();
        let live_backfilled = paired_now.is_some()
            && prev
                .map(|p| p.live_kind.as_deref().unwrap_or("").is_empty())
                .unwrap_or(false);
        if !opts_force
            && !live_backfilled
            && prev.is_some()
            && prev_plausible
            && prev_fresh
            && prev.map(|p| p.size) == Some(scanned.size as i64)
            && prev.map(|p| p.mtime) == Some(mtime)
        {
            result.skipped += 1;
            continue;
        }
        needs.push(Need {
            rel,
            full_rel,
            abs,
            size: scanned.size,
            mtime,
            paired: paired_now,
            prev_exists: prev.is_some(),
        });
    }

    let mut batch: Vec<super::exif::ImageMeta> = Vec::new();
    let mut batch_meta: Vec<(String, String, u64, i64, bool)> = Vec::new();
    let now = now_sec();
    // 与 TS parsePool/ffprobe limiter 对齐：小批并发解析，避免逐张串行拖慢大相册扫描，
    // 同时限制并发文件句柄 / ffprobe 进程数。
    for chunk in needs.chunks(parse_workers()) {
        let metas = futures_util::future::join_all(
            chunk
                .iter()
                .map(|item| read_media_meta(&item.abs, item.size, item.paired.as_ref())),
        )
        .await;
        for (item, meta) in chunk.iter().zip(metas) {
            batch.push(meta);
            batch_meta.push((
                item.rel.clone(),
                item.full_rel.clone(),
                item.size,
                item.mtime,
                item.prev_exists,
            ));
            if batch.len() >= parse_batch() {
                flush_batch(
                    state,
                    lib,
                    &mut batch,
                    &mut batch_meta,
                    &mut result,
                    now,
                    scan_now,
                )
                .await;
            }
        }
    }
    if !batch.is_empty() {
        flush_batch(
            state,
            lib,
            &mut batch,
            &mut batch_meta,
            &mut result,
            now,
            scan_now,
        )
        .await;
    }

    let missing: Vec<String> = if prefix.is_empty() {
        existing
            .keys()
            .filter(|p| !seen.contains(*p))
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    result.missing = missing.len() as i64;
    if !missing.is_empty() && opts_prune && prefix.is_empty() {
        result.pruned = prune_missing(state, &lib.id, &missing).await;
    }

    let lib_id2 = lib.id.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "update photo_libraries set last_scan_at=?1,
                   items=(select count(*) from photo_items where library_id=?2)
                 where id=?2",
                rusqlite::params![scan_now, lib_id2],
            )?;
            Ok(())
        })
        .await;
    result
}

#[allow(clippy::too_many_arguments)]
async fn flush_batch(
    state: &KernelState,
    lib: &LibraryRow,
    batch: &mut Vec<super::exif::ImageMeta>,
    metas: &mut Vec<(String, String, u64, i64, bool)>,
    result: &mut ScanResult,
    created_at: i64,
    now_sec: i64,
) {
    if batch.is_empty() {
        return;
    }
    let lib_id = lib.id.clone();
    let items = std::mem::take(batch);
    let raw = std::mem::take(metas);
    let outcome = state
        .db
        .write(move |tx| {
            let mut ids: Vec<String> = Vec::new();
            let mut added = 0i64;
            let mut updated = 0i64;
            for (meta, (rel, full_rel, size, mtime, prev)) in items.iter().zip(raw.iter()) {
                let raw_taken = meta.taken_at;
                let plausible = raw_taken
                    .map(|t| t > 86400 && t < now_sec + 2 * 86400)
                    .unwrap_or(false);
                let taken_at = if plausible {
                    raw_taken.unwrap_or(0)
                } else {
                    *mtime / 1000
                };
                let gh = |p: i32| -> Option<String> {
                    match (meta.latitude, meta.longitude) {
                        (Some(lat), Some(lon)) => Some(geohash_encode(lat, lon, p)),
                        _ => None,
                    }
                };
                let id = format!(
                    "{}_{}",
                    lib_id,
                    URL_SAFE_NO_PAD.encode(rel.as_bytes())
                );
                tx.execute(
                    "insert into photo_items
                      (id,library_id,rel_path,taken_at,size,mtime,width,height,mime,created_at,
                       latitude,longitude,geohash,geohash2,geohash3,geohash4,geohash5,geohash6,geohash7,
                       camera,media_kind,duration_ms,live_kind,live_size,live_ms,
                       live_offset,live_vendor,live_path,media_ver)
                     values (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,null,?25,?26,?27,?28)
                     on conflict(library_id,rel_path) do update set
                       taken_at=excluded.taken_at,
                       size=excluded.size,
                       orig_size=case when photo_items.orig_size=0 and photo_items.size<>excluded.size then photo_items.size else photo_items.orig_size end,
                       mtime=excluded.mtime, width=excluded.width, height=excluded.height, mime=excluded.mime,
                       latitude=excluded.latitude, longitude=excluded.longitude,
                       geohash=excluded.geohash, geohash2=excluded.geohash2, geohash3=excluded.geohash3,
                       geohash4=excluded.geohash4, geohash5=excluded.geohash5, geohash6=excluded.geohash6,
                       geohash7=excluded.geohash7, camera=excluded.camera, media_kind=excluded.media_kind,
                       duration_ms=excluded.duration_ms, live_kind=excluded.live_kind,
                       live_size=excluded.live_size, live_ms=excluded.live_ms,
                       live_offset=excluded.live_offset, live_vendor=excluded.live_vendor,
                       live_path=excluded.live_path, media_ver=excluded.media_ver",
                    rusqlite::params![
                        id,
                        &lib_id,
                        full_rel,
                        taken_at,
                        *size as i64,
                        *mtime,
                        meta.width,
                        meta.height,
                        &meta.mime,
                        created_at,
                        meta.latitude,
                        meta.longitude,
                        gh(8),
                        gh(2),
                        gh(3),
                        gh(4),
                        gh(5),
                        gh(6),
                        gh(7),
                        meta.camera.as_deref(),
                        meta.media_kind,
                        meta.duration_ms,
                        meta.live_kind,
                        meta.live_size,
                        meta.live_offset,
                        meta.live_vendor.as_str(),
                        meta.live_path.as_str(),
                        MEDIA_VER,
                    ],
                )?;
                ids.push(id);
                if *prev {
                    updated += 1;
                } else {
                    added += 1;
                }
            }
            let _ = apply_album_rules_for_items(tx, &ids);
            Ok((added, updated))
        })
        .await;
    if let Ok((added, updated)) = outcome {
        result.added += added;
        result.updated += updated;
    }
}

async fn prune_missing(state: &KernelState, library_id: &str, rel_paths: &[String]) -> i64 {
    let mut removed = 0i64;
    for chunk in rel_paths.chunks(400) {
        let lib_id = library_id.to_string();
        let chunk_vec: Vec<String> = chunk.to_vec();
        let n = state
            .db
            .write(move |tx| {
                let list = in_list(&chunk_vec);
                let ids: Vec<String> = {
                    let sql = format!(
                        "select id from photo_items where library_id={} and rel_path in {list}",
                        q(&lib_id)
                    );
                    let mut st = tx.prepare(&sql)?;
                    let rows = st.query_map([], |r| r.get::<_, String>(0))?;
                    rows.filter_map(|x| x.ok()).collect()
                };
                let _ = record_deleted_fingerprints(tx, "", &ids);
                tx.execute(
                    &format!(
                        "delete from photo_album_items where item_id in (select id from photo_items where library_id={} and rel_path in {list})",
                        q(&lib_id)
                    ),
                    [],
                )?;
                tx.execute(
                    &format!(
                        "delete from photo_item_user_state where item_id in (select id from photo_items where library_id={} and rel_path in {list})",
                        q(&lib_id)
                    ),
                    [],
                )?;
                let n = tx.execute(
                    &format!(
                        "delete from photo_items where library_id={} and rel_path in {list}",
                        q(&lib_id)
                    ),
                    [],
                )?;
                Ok(n as i64)
            })
            .await
            .unwrap_or(0);
        if n > 0 {
            crate::photo::ai::photo_vector::invalidate_photo_vector_index();
        }
        removed += n;
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn walk_respects_root_ignore_and_system_dirs() {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "colanas-photo-scan-walk-{}-{n}",
            std::process::id()
        ));
        let sub = root.join("sub");
        fs::create_dir_all(sub.join("keep")).unwrap();
        fs::create_dir_all(sub.join("skip")).unwrap();
        fs::create_dir_all(sub.join("sample")).unwrap();
        fs::write(sub.join("keep/a.jpg"), b"a").unwrap();
        fs::write(sub.join("skip/b.jpg"), b"b").unwrap();
        fs::write(sub.join("sample/c.jpg"), b"c").unwrap();
        fs::write(sub.join("Thumbs.db"), b"x").unwrap();
        fs::write(root.join(".colanasignore"), "sub/skip/\n").unwrap();
        let got = walk_files_blocking(&sub, &root, "sub", 100);
        let rels: Vec<&str> = got.iter().map(|e| e.rel.as_str()).collect();
        assert_eq!(rels, vec!["keep/a.jpg"]);
        let _ = fs::remove_dir_all(&root);
    }
}

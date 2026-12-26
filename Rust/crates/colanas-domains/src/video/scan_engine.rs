//! 本地视频扫描基础引擎（迁移自 `scan.ts#scanVideoLibrary/scanOneSource` 的本地视频子集）。
//!
//! 目前支持本地文件系统来源：递归遍历库根，识别常见视频扩展名，按 size+mtime 判断未变跳过，
//! 否则 upsert `video_items` 基础字段、ffprobe 基础元数据与旁路 NFO 基础字段（nfo_* 落库），
//! 可选清理已消失条目。未迁移：完整 NFO 演员关联/海报可用性、图片与混合库扫描、SMB 探测/会话、
//! 多源统计与联动细节。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use serde_json::{Value, json};

use crate::files::fs_root::{files_root, resolve_any_path};
use crate::video::ffmpeg_media::probe_video_meta;
use crate::video::nfo_ingest::{NfoIngest, find_local_poster, ingest_nfo_file, nfo_json_list};
use crate::video::sidecars::find_nfo_file;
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

fn nfo_mtime_secs(abs: &str) -> Option<i64> {
    let p = find_nfo_file(abs)?;
    let m = fs::metadata(&p).ok()?.modified().ok()?;
    Some(m.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64)
}
fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Clone)]
struct ExistingVal {
    id: String,
    size: Option<i64>,
    mtime: Option<i64>,
    nfo_updated_at: Option<i64>,
    nfo_source: Option<String>,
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
    nfo: Option<NfoIngest>,
}

/// `scan.ts#applyNfo` 的 NFO 字段落库：强来源 nfo 时 source/updated_at 固定写；
/// 磁盘 NFO mtime 晚于上次入库时间则覆盖，否则仅补空位（coalesce）。
fn apply_nfo(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
    ing: &NfoIngest,
    now: i64,
) -> rusqlite::Result<()> {
    let meta = &ing.meta;
    let nfo_mtime = ing.mtime_sec;
    let strong = if ing.source_nfo { 1i64 } else { 0i64 };
    let source = if ing.source_nfo { "nfo" } else { "none" };
    let genres = nfo_json_list(&meta.genres);
    let regions = nfo_json_list(&meta.regions);
    let actors = nfo_json_list(&meta.actors);
    let directors = nfo_json_list(&meta.directors);
    tx.execute(
        "update video_items set \
         nfo_name = case when ?1 > coalesce(nfo_updated_at, 0) then ?2 else coalesce(?2, nfo_name) end, \
         nfo_original_name = case when ?1 > coalesce(nfo_updated_at, 0) then ?3 else coalesce(?3, nfo_original_name) end, \
         nfo_year = case when ?1 > coalesce(nfo_updated_at, 0) then ?4 else coalesce(?4, nfo_year) end, \
         nfo_score = case when ?1 > coalesce(nfo_updated_at, 0) then ?5 else coalesce(?5, nfo_score) end, \
         nfo_overview = case when ?1 > coalesce(nfo_updated_at, 0) then ?6 else coalesce(?6, nfo_overview) end, \
         nfo_runtime = case when ?1 > coalesce(nfo_updated_at, 0) then ?7 else coalesce(?7, nfo_runtime) end, \
         nfo_release_date = case when ?1 > coalesce(nfo_updated_at, 0) then ?8 else coalesce(?8, nfo_release_date) end, \
         nfo_studio = case when ?1 > coalesce(nfo_updated_at, 0) then ?9 else coalesce(?9, nfo_studio) end, \
         nfo_genres = case when ?1 > coalesce(nfo_updated_at, 0) then ?10 else coalesce(?10, nfo_genres) end, \
         nfo_regions = case when ?1 > coalesce(nfo_updated_at, 0) then ?11 else coalesce(?11, nfo_regions) end, \
         nfo_actors = case when ?1 > coalesce(nfo_updated_at, 0) then ?12 else coalesce(?12, nfo_actors) end, \
         nfo_directors = case when ?1 > coalesce(nfo_updated_at, 0) then ?13 else coalesce(?13, nfo_directors) end, \
         nfo_poster = case when ?1 > coalesce(nfo_updated_at, 0) then ?14 else coalesce(?14, nfo_poster) end, \
         nfo_fanart = case when ?1 > coalesce(nfo_updated_at, 0) then ?15 else coalesce(?15, nfo_fanart) end, \
         nfo_thumb = case when ?1 > coalesce(nfo_updated_at, 0) then ?16 else coalesce(?16, nfo_thumb) end, \
         nfo_imdb_id = case when ?1 > coalesce(nfo_updated_at, 0) then ?17 else coalesce(?17, nfo_imdb_id) end, \
         nfo_douban_id = case when ?1 > coalesce(nfo_updated_at, 0) then ?18 else coalesce(?18, nfo_douban_id) end, \
         nfo_tmdb_id = case when ?1 > coalesce(nfo_updated_at, 0) then ?19 else coalesce(?19, nfo_tmdb_id) end, \
         nfo_source = case when ?1 > coalesce(nfo_updated_at, 0) or ?22 = 1 then ?23 \
                           else coalesce(nfo_source, 'none') end, \
         nfo_updated_at = case when ?1 > coalesce(nfo_updated_at, 0) or ?22 = 1 then ?20 \
                               else nfo_updated_at end \
         where id = ?21",
        rusqlite::params![
            nfo_mtime,
            meta.title,
            meta.original_title,
            meta.year,
            meta.score,
            meta.overview,
            meta.runtime,
            meta.release_date,
            meta.studio,
            genres,
            regions,
            actors,
            directors,
            meta.poster,
            meta.fanart,
            meta.thumb,
            meta.imdb_id,
            meta.douban_id,
            meta.tmdb_id,
            now,
            id,
            strong,
            source
        ],
    )?;
    if !meta.actors.is_empty() {
        // `jp-links.ts#syncActorLinks`：NFO 带演员时重建该条目的演员关联；无 actorThumbs 时 thumb 传 null。
        tx.execute(
            "delete from jp_actor_items where item_id = ?1",
            rusqlite::params![id],
        )?;
        let mut seen: HashSet<String> = HashSet::new();
        let thumbs: HashMap<&str, &str> = meta
            .actor_thumbs
            .iter()
            .map(|(n, t)| (n.as_str(), t.as_str()))
            .collect();
        for raw in &meta.actors {
            let name = raw.trim();
            if name.is_empty() {
                continue;
            }
            let key = crate::video::actors::actor_key(name);
            if key.is_empty() || !seen.insert(key.clone()) {
                continue;
            }
            let thumb = thumbs.get(name).copied();
            tx.execute(
                "insert into jp_actors (id, name, thumb_path, updated_at) values (?1, ?2, ?3, ?4) \
                 on conflict(id) do update set name = excluded.name, \
                 thumb_path = coalesce(nullif(excluded.thumb_path, ''), jp_actors.thumb_path), \
                 updated_at = excluded.updated_at",
                rusqlite::params![&key, name, thumb, now],
            )?;
            tx.execute(
                "insert or ignore into jp_actor_items (actor_id, item_id) values (?1, ?2)",
                rusqlite::params![&key, id],
            )?;
            if seen.len() >= 32 {
                break;
            }
        }
    }
    Ok(())
}

pub(crate) struct ScanSummary {
    pub videos: i64,
    pub added: i64,
    pub updated: i64,
    pub skipped: i64,
    pub probed: i64,
    pub nfo_filled: i64,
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
        nfo_filled: 0,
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
    let existing: HashMap<String, ExistingVal> = state
        .db
        .read({
            let lib_id = lib.id.clone();
            move |conn| {
                let mut stmt = conn.prepare(
                    "select id, rel_path, size, mtime, nfo_updated_at, nfo_source from video_items where library_id = ?1 and media_type = 'video'",
                )?;
                let mut rs = stmt.query([&lib_id])?;
                let mut out = HashMap::new();
                while let Some(r) = rs.next()? {
                    let id: String = r.get(0)?;
                    let rel: String = r.get(1)?;
                    out.insert(
                        rel,
                        ExistingVal {
                            id,
                            size: r.get(2)?,
                            mtime: r.get(3)?,
                            nfo_updated_at: r.get(4)?,
                            nfo_source: r.get(5)?,
                        },
                    );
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
    let mut backfills: Vec<(String, NfoIngest, i64)> = Vec::new();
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
        if let Some(prev) = existing.get(&full_rel)
            && prev.size == Some(size)
            && prev.mtime == Some(mtime)
        {
            sum.skipped += 1;
            let abs_s = abs.to_string_lossy();
            let nfo_mtime = nfo_mtime_secs(&abs_s);
            let had_no_nfo = matches!(prev.nfo_source.as_deref(), None | Some("") | Some("none"));
            let edited = nfo_mtime
                .map(|m| m > prev.nfo_updated_at.unwrap_or(0))
                .unwrap_or(false);
            let local_meta = nfo_mtime.is_some() || find_local_poster(&abs_s).is_some();
            if (edited || (had_no_nfo && local_meta))
                && let Some(ing) = ingest_nfo_file(&abs_s)
            {
                backfills.push((prev.id.clone(), ing, now));
                sum.nfo_filled += 1;
            }
            continue;
        }
        if existing.contains_key(&full_rel) {
            sum.updated += 1;
        } else {
            sum.added += 1;
        }
        let id = existing
            .get(&full_rel)
            .map(|v| v.id.clone())
            .unwrap_or_else(|| item_id_of(&lib.id, &full_rel));
        let container = video_container(rel_inside).unwrap_or_default();
        let probe = probe_video_meta(&abs.to_string_lossy()).await;
        let nfo = ingest_nfo_file(&abs.to_string_lossy());
        if probe.duration_ms.is_some() {
            sum.probed += 1;
        }
        if nfo.is_some() {
            sum.nfo_filled += 1;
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
            nfo,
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
                    if let Some(ing) = &w.nfo {
                        apply_nfo(tx, &w.id, ing, w.now)?;
                    }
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
    if !backfills.is_empty() {
        let res = state
            .db
            .write(move |tx| {
                for (id, ing, now) in &backfills {
                    apply_nfo(tx, id, ing, *now)?;
                }
                Ok(())
            })
            .await;
        if let Err(e) = res {
            sum.errors
                .push(format!("{}: nfo backfill failed: {e}", lib.root_path));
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
        "nfoFilled": sum.nfo_filled,
        "errors": sum.errors,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::nfo_ingest::NfoMeta;

    fn ing(meta: NfoMeta, mtime: i64, source_nfo: bool) -> NfoIngest {
        NfoIngest {
            meta,
            mtime_sec: mtime,
            source_nfo,
        }
    }

    #[test]
    fn apply_nfo_edited_and_coalesce() {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "create table video_items (id text primary key, nfo_name text, nfo_original_name text, \
             nfo_year integer, nfo_score real, nfo_overview text, nfo_runtime integer, \
             nfo_release_date text, nfo_studio text, nfo_genres text, nfo_regions text, \
             nfo_actors text, nfo_directors text, nfo_poster text, nfo_fanart text, nfo_thumb text, \
             nfo_imdb_id text, nfo_douban_id text, nfo_tmdb_id integer, nfo_source text, nfo_updated_at integer); \
             create table jp_actors (id text primary key, name text, thumb_path text, updated_at integer); \
             create table jp_actor_items (actor_id text, item_id text, primary key (actor_id, item_id)); \
             insert into video_items (id) values ('i1');",
        )
        .unwrap();
        {
            let tx = conn.transaction().unwrap();
            let meta = NfoMeta {
                title: Some("A".into()),
                year: Some(2020),
                actors: vec!["X".into()],
                actor_thumbs: vec![("X".into(), "https://img/x.jpg".into())],
                ..Default::default()
            };
            apply_nfo(&tx, "i1", &ing(meta, 100, true), 200).unwrap();
            tx.commit().unwrap();
        }
        let (name, source, updated): (Option<String>, Option<String>, Option<i64>) = conn
            .query_row(
                "select nfo_name, nfo_source, nfo_updated_at from video_items where id = 'i1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(name.as_deref(), Some("A"));
        assert_eq!(source.as_deref(), Some("nfo"));
        assert_eq!(updated, Some(200));
        let (actors_n, actor_id): (i64, String) = conn
            .query_row(
                "select count(*), max(actor_id) from jp_actor_items where item_id = 'i1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(actors_n, 1);
        assert_eq!(actor_id, "x");
        let thumb: Option<String> = conn
            .query_row("select thumb_path from jp_actors where id = 'x'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(thumb.as_deref(), Some("https://img/x.jpg"));
        {
            let tx = conn.transaction().unwrap();
            let meta = NfoMeta {
                year: Some(2021),
                overview: Some("plot".into()),
                ..Default::default()
            };
            apply_nfo(&tx, "i1", &ing(meta, 50, true), 300).unwrap();
            tx.commit().unwrap();
        }
        let (name, year, overview, updated): (Option<String>, Option<i64>, Option<String>, Option<i64>) = conn
            .query_row(
                "select nfo_name, nfo_year, nfo_overview, nfo_updated_at from video_items where id = 'i1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(name.as_deref(), Some("A"));
        let actors_n: i64 = conn
            .query_row(
                "select count(*) from jp_actor_items where item_id = 'i1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(actors_n, 1);
        assert_eq!(year, Some(2021));
        assert_eq!(overview.as_deref(), Some("plot"));
        assert_eq!(updated, Some(300));
        {
            let tx = conn.transaction().unwrap();
            let meta = NfoMeta {
                title: Some("B".into()),
                ..Default::default()
            };
            apply_nfo(&tx, "i1", &ing(meta, 400, true), 500).unwrap();
            tx.commit().unwrap();
        }
        let (name, overview): (Option<String>, Option<String>) = conn
            .query_row(
                "select nfo_name, nfo_overview from video_items where id = 'i1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(name.as_deref(), Some("B"));
        assert_eq!(overview, None);
        {
            let tx = conn.transaction().unwrap();
            let meta = NfoMeta {
                poster: Some("local.jpg".into()),
                ..Default::default()
            };
            apply_nfo(&tx, "i1", &ing(meta, 0, false), 600).unwrap();
            tx.commit().unwrap();
        }
        let (poster, source, updated): (Option<String>, Option<String>, Option<i64>) = conn
            .query_row(
                "select nfo_poster, nfo_source, nfo_updated_at from video_items where id = 'i1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(poster.as_deref(), Some("local.jpg"));
        assert_eq!(source.as_deref(), Some("nfo"));
        assert_eq!(updated, Some(500));
    }
}

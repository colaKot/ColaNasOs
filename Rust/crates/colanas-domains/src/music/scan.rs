//! 音乐库扫描：库目录 → music_tracks（迁移自 `src/modules/music/scan.ts`）。
//!
//! - 增量：size/mtime 未变直接跳过
//! - 元数据由 ffmpeg `-i` 解析（tags / 时长 / 采样率 / 内嵌封面标记）
//! - probe 并发 4，写库 100 条/事务；每 200 条落库，不封顶也不爆内存

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use colanas_core::json_util::{js_number, js_string};
use colanas_core::queue::{FnHandler, TaskContext};
use colanas_http::state::KernelState;
use futures_util::future::join_all;
use rusqlite::params;
use rusqlite::types::Value as SqlValue;
use serde_json::{Value, json};

use super::ffmpeg::{AudioMeta, is_audio_file, probe_audio, title_of};
use crate::files::fs_root::{files_root, resolve_any_path, resolve_in_root};
use crate::files::walk::{load_ignore_patterns, walk_sorted_files};
use crate::video::pinyin::pinyin_key;
use crate::video::util::now_secs;

const UPSERT_BATCH: usize = 100;
const PROBE_CONCURRENCY: usize = 4;
const SCAN_CHUNK: usize = 200;
const PROBE_TIMEOUT_MS: u64 = 15_000;

#[derive(Debug, Clone, Default)]
pub struct MusicLibraryRow {
    pub id: String,
    pub name: String,
    pub root_path: String,
    pub created_at: i64,
    pub last_scan_at: Option<i64>,
    pub items: i64,
    pub scan_when_start: Option<i64>,
    pub scan_when_change: Option<i64>,
    pub scan_interval_ms: Option<i64>,
}

impl MusicLibraryRow {
    pub fn from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(MusicLibraryRow {
            id: crate::video::util::opt_str(r, "id")?.unwrap_or_default(),
            name: crate::video::util::opt_str(r, "name")?.unwrap_or_default(),
            root_path: crate::video::util::opt_str(r, "root_path")?.unwrap_or_default(),
            created_at: crate::video::util::opt_i64(r, "created_at")?.unwrap_or(0),
            last_scan_at: crate::video::util::opt_i64(r, "last_scan_at")?,
            items: crate::video::util::opt_i64(r, "items")?.unwrap_or(0),
            scan_when_start: crate::video::util::opt_i64(r, "scan_when_start")
                .ok()
                .flatten(),
            scan_when_change: crate::video::util::opt_i64(r, "scan_when_change")
                .ok()
                .flatten(),
            scan_interval_ms: crate::video::util::opt_i64(r, "scan_interval_ms")
                .ok()
                .flatten(),
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MusicScanResult {
    pub tracks: i64,
    pub added: i64,
    pub updated: i64,
    pub skipped: i64,
    pub probed: i64,
    pub missing: i64,
    pub pruned: i64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MusicScanTotal {
    pub libraries: i64,
    pub tracks: i64,
    pub added: i64,
    pub updated: i64,
    pub skipped: i64,
    pub probed: i64,
    pub missing: i64,
    pub pruned: i64,
}

impl MusicScanTotal {
    pub fn to_json(&self) -> Value {
        json!({
            "libraries": self.libraries,
            "tracks": self.tracks,
            "added": self.added,
            "updated": self.updated,
            "skipped": self.skipped,
            "probed": self.probed,
            "missing": self.missing,
            "pruned": self.pruned,
        })
    }
}

#[derive(Clone)]
struct Candidate {
    rel: String,
    full_rel: String,
    abs: String,
    size: i64,
    mtime: i64,
}

fn track_id_of(lib_id: &str, rel: &str) -> String {
    format!("{lib_id}_{}", URL_SAFE_NO_PAD.encode(rel.as_bytes()))
}

struct UpsertRow {
    id: String,
    library_id: String,
    rel_path: String,
    title: String,
    artist: Option<String>,
    album: Option<String>,
    album_artist: Option<String>,
    genre: Option<String>,
    track_no: Option<i64>,
    year: Option<i64>,
    duration: Option<i64>,
    bitrate: Option<i64>,
    sample_rate: Option<i64>,
    channels: Option<String>,
    codec: Option<String>,
    has_cover: i64,
    size: i64,
    mtime: i64,
    created_at: i64,
    search_pinyin: String,
}

const UPSERT_SQL: &str = "insert into music_tracks \
  (id, library_id, rel_path, title, artist, album, album_artist, genre, track_no, \
   year, duration, bitrate, sample_rate, channels, codec, has_cover, size, mtime, created_at, \
   search_pinyin) \
  values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20) \
  on conflict(library_id, rel_path) do update set \
   search_pinyin = excluded.search_pinyin, \
   title = excluded.title, \
   artist = excluded.artist, \
   album = excluded.album, \
   album_artist = excluded.album_artist, \
   genre = excluded.genre, \
   track_no = excluded.track_no, \
   year = excluded.year, \
   duration = excluded.duration, \
   bitrate = excluded.bitrate, \
   sample_rate = excluded.sample_rate, \
   channels = excluded.channels, \
   codec = excluded.codec, \
   has_cover = excluded.has_cover, \
   size = excluded.size, \
   mtime = excluded.mtime";

fn sql_val(v: &UpsertRow) -> Vec<SqlValue> {
    let opt_text = |o: &Option<String>| match o {
        Some(s) => SqlValue::Text(s.clone()),
        None => SqlValue::Null,
    };
    let opt_int = |o: Option<i64>| match o {
        Some(n) => SqlValue::Integer(n),
        None => SqlValue::Null,
    };
    vec![
        SqlValue::Text(v.id.clone()),
        SqlValue::Text(v.library_id.clone()),
        SqlValue::Text(v.rel_path.clone()),
        SqlValue::Text(v.title.clone()),
        opt_text(&v.artist),
        opt_text(&v.album),
        opt_text(&v.album_artist),
        opt_text(&v.genre),
        opt_int(v.track_no),
        opt_int(v.year),
        opt_int(v.duration),
        opt_int(v.bitrate),
        opt_int(v.sample_rate),
        opt_text(&v.channels),
        opt_text(&v.codec),
        SqlValue::Integer(v.has_cover),
        SqlValue::Integer(v.size),
        SqlValue::Integer(v.mtime),
        SqlValue::Integer(v.created_at),
        SqlValue::Text(v.search_pinyin.clone()),
    ]
}

async fn flush_buffer(
    state: &Arc<KernelState>,
    lib_id: &str,
    buffer: &mut Vec<Candidate>,
    result: &mut MusicScanResult,
) {
    if buffer.is_empty() {
        return;
    }
    let batch = std::mem::take(buffer);
    let mut probed: Vec<(Candidate, AudioMeta)> = Vec::with_capacity(batch.len());
    for window in batch.chunks(PROBE_CONCURRENCY) {
        let items: Vec<Candidate> = window.to_vec();
        let futs = items.into_iter().map(|c| async move {
            let meta = probe_audio(&c.abs, PROBE_TIMEOUT_MS).await;
            (c, meta)
        });
        probed.extend(join_all(futs).await);
    }
    for (_, m) in &probed {
        if m.duration_ms.is_some() {
            result.probed += 1;
        }
    }
    let now_sec = now_secs();
    for chunk in probed.chunks(UPSERT_BATCH) {
        let rows: Vec<UpsertRow> = chunk
            .iter()
            .map(|(c, m)| {
                let title = match &m.title {
                    Some(t) if !t.is_empty() => t.clone(),
                    _ => title_of(&c.rel),
                };
                let search_pinyin = pinyin_key(&[
                    Some(title.as_str()),
                    m.artist.as_deref(),
                    m.album.as_deref(),
                ]);
                UpsertRow {
                    id: track_id_of(lib_id, &c.rel),
                    library_id: lib_id.to_string(),
                    rel_path: c.full_rel.clone(),
                    title,
                    artist: m.artist.clone(),
                    album: m.album.clone(),
                    album_artist: m.album_artist.clone(),
                    genre: m.genre.clone(),
                    track_no: m.track_no,
                    year: m.year,
                    duration: m.duration_ms,
                    bitrate: m.bitrate,
                    sample_rate: m.sample_rate,
                    channels: m.channels.clone(),
                    codec: m.codec.clone(),
                    has_cover: if m.has_cover { 1 } else { 0 },
                    size: c.size,
                    mtime: c.mtime,
                    created_at: now_sec,
                    search_pinyin,
                }
            })
            .collect();
        let _ = state
            .db
            .write(move |tx| {
                for row in &rows {
                    let vals = sql_val(row);
                    tx.execute(UPSERT_SQL, rusqlite::params_from_iter(vals.iter()))?;
                }
                Ok(())
            })
            .await;
    }
}

/// `scan.ts#pruneMissingMusic`：先清歌单成员再删主行，400 条一批
async fn prune_missing_music(
    state: &Arc<KernelState>,
    library_id: &str,
    rel_paths: &[String],
) -> i64 {
    const BATCH: usize = 400;
    let mut removed = 0i64;
    for chunk in rel_paths.chunks(BATCH) {
        let placeholders: Vec<String> = (0..chunk.len()).map(|i| format!("?{}", i + 2)).collect();
        let list = placeholders.join(", ");
        let sql_items = format!(
            "delete from music_playlist_items where track_id in \
             (select id from music_tracks where library_id = ?1 and rel_path in ({list}))"
        );
        let sql_tracks =
            format!("delete from music_tracks where library_id = ?1 and rel_path in ({list})");
        let lib_id = library_id.to_string();
        let paths: Vec<String> = chunk.to_vec();
        let n = state
            .db
            .write(move |tx| {
                let mut vals: Vec<SqlValue> = vec![SqlValue::Text(lib_id)];
                for p in &paths {
                    vals.push(SqlValue::Text(p.clone()));
                }
                tx.execute(&sql_items, rusqlite::params_from_iter(vals.iter()))?;
                let res = tx.execute(&sql_tracks, rusqlite::params_from_iter(vals.iter()))?;
                Ok(res as i64)
            })
            .await
            .unwrap_or(0);
        removed += n;
    }
    removed
}

/// `scan.ts#scanMusicLibrary`
pub async fn scan_music_library(
    state: &Arc<KernelState>,
    lib: &MusicLibraryRow,
    limit: i64,
    sub_dir: Option<&str>,
    prune: bool,
) -> MusicScanResult {
    let zero = MusicScanResult::default();
    let root = files_root();
    let Ok(root_abs) = resolve_any_path(&root, Some(&lib.root_path)) else {
        return zero;
    };
    let prefix = sub_dir
        .unwrap_or("")
        .trim_matches(|c| c == '/' || c == '\\')
        .to_string();
    let base_abs = if prefix.is_empty() {
        root_abs.clone()
    } else {
        match resolve_in_root(&root_abs, Some(&prefix)) {
            Ok(v) => v,
            Err(_) => return zero,
        }
    };

    // 现有索引：rel_path -> (size, mtime)
    let lib_id = lib.id.clone();
    let existing_list: Vec<(String, i64, i64)> = state
        .db
        .read(move |conn| {
            let mut stmt = conn
                .prepare("select rel_path, size, mtime from music_tracks where library_id = ?1")?;
            let mut rows = stmt.query(params![lib_id])?;
            let mut out: Vec<(String, i64, i64)> = Vec::new();
            while let Some(r) = rows.next()? {
                let rel: String = crate::video::util::opt_str(r, "rel_path")?.unwrap_or_default();
                let size = crate::video::util::opt_i64(r, "size")?.unwrap_or(0);
                let mtime = crate::video::util::opt_i64(r, "mtime")?.unwrap_or(0);
                out.push((rel, size, mtime));
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let mut existing: HashMap<String, (i64, i64)> = HashMap::with_capacity(existing_list.len());
    for (rel, size, mtime) in &existing_list {
        existing.insert(rel.clone(), (*size, *mtime));
    }

    let mut result = MusicScanResult::default();
    let now_sec = now_secs();
    let mut seen: HashSet<String> = HashSet::new();
    let mut buffer: Vec<Candidate> = Vec::new();

    let walk_root = base_abs.clone();
    let ignore_root = root_abs.clone();
    let walk_prefix = prefix.clone();
    let lim = if limit > 0 {
        Some(limit as usize)
    } else {
        None
    };
    let entries = tokio::task::spawn_blocking(move || {
        let patterns = load_ignore_patterns(std::path::Path::new(&ignore_root));
        walk_sorted_files(
            std::path::Path::new(&walk_root),
            &walk_prefix,
            &patterns,
            lim,
            is_audio_file,
        )
    })
    .await
    .unwrap_or_default();

    for e in entries {
        let rel = if prefix.is_empty() {
            e.rel
        } else {
            format!("{prefix}/{}", e.rel)
        };
        let abs = e.abs.to_string_lossy().to_string();
        let full_rel = format!("{}/{}", lib.root_path, rel);
        let full_rel = full_rel.trim_start_matches('/').to_string();
        let size = e.size as i64;
        let mtime = e.mtime;
        seen.insert(full_rel.clone());
        result.tracks += 1;
        if let Some((prev_size, prev_mtime)) = existing.get(&full_rel)
            && *prev_size == size
            && *prev_mtime == mtime
        {
            result.skipped += 1;
            continue;
        }
        if existing.contains_key(&full_rel) {
            result.updated += 1;
        } else {
            result.added += 1;
        }
        buffer.push(Candidate {
            rel,
            full_rel,
            abs,
            size,
            mtime,
        });
        if buffer.len() >= SCAN_CHUNK {
            flush_buffer(state, &lib.id, &mut buffer, &mut result).await;
        }
    }
    flush_buffer(state, &lib.id, &mut buffer, &mut result).await;

    // 只有整库扫描才能判定「索引里有、磁盘上已没有」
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
    if !missing.is_empty() && prune && prefix.is_empty() {
        result.pruned = prune_missing_music(state, &lib.id, &missing).await;
    }

    let lib_id = lib.id.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "update music_libraries \
                   set last_scan_at = ?2, \
                       items = (select count(*) from music_tracks where library_id = ?1) \
                 where id = ?1",
                params![lib_id, now_sec],
            )?;
            Ok(())
        })
        .await;

    result
}

// ---------------------------------------------------------------- 库加载

pub async fn load_library(state: &KernelState, id: &str) -> Option<MusicLibraryRow> {
    let id = id.to_string();
    state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare("select * from music_libraries where id = ?1")?;
            let mut rows = stmt.query(params![id])?;
            match rows.next()? {
                Some(r) => Ok(Some(MusicLibraryRow::from_row(r)?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten()
}

pub async fn list_libraries(state: &KernelState) -> Vec<MusicLibraryRow> {
    state
        .db
        .read(|conn| {
            let mut stmt =
                conn.prepare("select * from music_libraries order by created_at, name limit 500")?;
            let mut rows = stmt.query([])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(MusicLibraryRow::from_row(r)?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default()
}

pub async fn all_libraries(state: &KernelState) -> Vec<MusicLibraryRow> {
    state
        .db
        .read(|conn| {
            let mut stmt = conn.prepare("select * from music_libraries")?;
            let mut rows = stmt.query([])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(MusicLibraryRow::from_row(r)?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default()
}

/// `routes/library.ts#runMusicScan`：同步路由与任务共用。`library_id` 给定但库不存在 → `None`
pub async fn run_music_scan(
    state: &Arc<KernelState>,
    library_id: Option<&str>,
    limit: i64,
    prune: bool,
) -> Option<MusicScanTotal> {
    let libs: Vec<MusicLibraryRow> = match library_id.filter(|s| !s.is_empty()) {
        Some(id) => vec![load_library(state, id).await?],
        None => all_libraries(state).await,
    };
    let mut total = MusicScanTotal {
        libraries: libs.len() as i64,
        ..Default::default()
    };
    for lib in &libs {
        let r = scan_music_library(state, lib, limit, None, prune).await;
        total.tracks += r.tracks;
        total.added += r.added;
        total.updated += r.updated;
        total.skipped += r.skipped;
        total.probed += r.probed;
        total.missing += r.missing;
        total.pruned += r.pruned;
        state.events.emit(
            "scan.done",
            Some(json!({
                "domain": "music",
                "libraryId": lib.id,
                "added": r.added,
                "updated": r.updated,
                "missing": r.missing,
            })),
        );
    }
    tracing::info!(total = ?total, "music.scan");
    Some(total)
}

/// 解析扫描入参（`MusicScanInput`）：`{libraryId?, limit?, prune?}`
pub fn scan_input_of(payload: &Value) -> (Option<String>, i64, bool) {
    let library_id = payload
        .get("libraryId")
        .filter(|v| !v.is_null())
        .map(|v| js_string(Some(v)))
        .filter(|s| !s.is_empty());
    let limit = match payload.get("limit").filter(|v| !v.is_null()) {
        Some(v) => {
            let n = js_number(Some(v));
            if n.is_finite() { n.trunc() as i64 } else { 0 }
        }
        None => 0,
    };
    let prune = payload.get("prune") == Some(&Value::Bool(true));
    (library_id, limit, prune)
}

/// 注册 `music.scan` 任务（对齐 TS `k.tasks.register('music.scan', ...)`）
pub fn register_tasks(state: &Arc<KernelState>) {
    let st = state.clone();
    let st_for_task = st.clone();
    let _ = st.queue.register(
        "music.scan",
        Arc::new(FnHandler(move |payload: Value, ctx: TaskContext| {
            let st = st_for_task.clone();
            async move {
                let (library_id, limit, prune) = scan_input_of(&payload);
                let total = match run_music_scan(&st, library_id.as_deref(), limit, prune).await {
                    Some(t) => t,
                    None => return Err("library not found".to_string()),
                };
                ctx.log(
                    "info",
                    "music.scan done",
                    Some(json!({
                        "libraries": total.libraries,
                        "tracks": total.tracks,
                        "added": total.added,
                        "updated": total.updated,
                        "missing": total.missing,
                        "pruned": total.pruned,
                    })),
                );
                Ok(json!(total.tracks))
            }
        })),
        false,
    );
}

/// 启动时把「开了启动扫描」的来源各入队一次（对齐 TS `enqueueStartupScan`）
pub fn enqueue_startup_scan(state: &Arc<KernelState>) {
    if !state.background.enabled {
        tracing::info!("[dev] 重叠模式：跳过音乐启动扫描");
        return;
    }
    let st = state.clone();
    tokio::spawn(async move {
        let ids: Vec<String> = st
            .db
            .read(|conn| {
                let mut stmt = conn.prepare(
                    "select id from music_libraries where coalesce(scan_when_start, 1) <> 0",
                )?;
                let mut rows = stmt.query([])?;
                let mut out = Vec::new();
                while let Some(r) = rows.next()? {
                    out.push(crate::video::util::opt_str(r, "id")?.unwrap_or_default());
                }
                Ok(out)
            })
            .await
            .unwrap_or_default();
        for id in ids {
            match st
                .queue
                .enqueue_if_idle("music.scan", &json!({"libraryId": id}), None, Some(1))
                .await
            {
                Ok((task_id, reused)) => {
                    tracing::info!(libraryId = %id, taskId = %task_id, reused, "music.scan.startup");
                }
                Err(e) => {
                    tracing::warn!(error = %e, "music.scan.startup.enqueue failed");
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_id_is_urlsafe_base64() {
        assert_eq!(track_id_of("lib1", "a.mp3"), "lib1_YS5tcDM");
        assert_eq!(
            track_id_of("lib1", "dir/歌.flac"),
            format!("lib1_{}", URL_SAFE_NO_PAD.encode("dir/歌.flac".as_bytes()))
        );
    }

    #[test]
    fn scan_input_parsing() {
        let (id, limit, prune) =
            scan_input_of(&json!({"libraryId": "l1", "limit": 50, "prune": true}));
        assert_eq!(id.as_deref(), Some("l1"));
        assert_eq!(limit, 50);
        assert!(prune);
        let (id, limit, prune) = scan_input_of(&json!({}));
        assert!(id.is_none());
        assert_eq!(limit, 0);
        assert!(!prune);
    }
}

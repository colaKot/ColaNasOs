//! music 域 libWatch 接线（对齐 TS `src/modules/music/index.ts` 的 `bindLibraryWatch` 调用）。
//!
//! - 轮询 `music_libraries` 全表；
//! - 增量扫描 `scan_music_library(state, lib, 0, subDir, prune=false)`；
//! - 白名单 `isAudioFile(name)`；
//! - 每库独立周期 `scan_interval_ms`（0 = 跟随全局 6h 校验）；
//! - 冷却 10 分钟（本机来源多，fs.watch 容易被封面读取/杀毒/索引触发整库重扫）。

use std::sync::Arc;

use colanas_http::state::KernelState;
use serde_json::{Value, json};

use crate::library_watch::{BoxFut, LibraryWatch, LibraryWatchSpec, WatchLib};

use super::ffmpeg::is_audio_file;
use super::scan::{MusicLibraryRow, scan_music_library};

const MUSIC_WATCH_COOLDOWN_MS: u64 = 10 * 60 * 1000;

#[derive(Clone)]
pub struct MusicWatchLib(pub MusicLibraryRow);

impl WatchLib for MusicWatchLib {
    fn watch_id(&self) -> String {
        self.0.id.clone()
    }
    fn watch_name(&self) -> String {
        self.0.name.clone()
    }
    fn watch_root(&self) -> String {
        self.0.root_path.clone()
    }
    fn scan_when_change(&self) -> i64 {
        // TS: `l.scan_when_change !== 0`（NULL / 缺省按自动）
        self.0.scan_when_change.unwrap_or(1)
    }
    fn watch_interval_ms(&self) -> i64 {
        self.0.scan_interval_ms.unwrap_or(0)
    }
}

pub fn bind(state: &Arc<KernelState>) -> LibraryWatch<MusicWatchLib> {
    let st_load = state.clone();
    let load = Arc::new(move || -> BoxFut<Result<Vec<MusicWatchLib>, String>> {
        let st = st_load.clone();
        Box::pin(async move {
            let rows: Vec<MusicLibraryRow> = st
                .db
                .read(|conn| {
                    let mut stmt = conn.prepare("select * from music_libraries")?;
                    let mut rs = stmt.query([])?;
                    let mut out = Vec::new();
                    while let Some(r) = rs.next()? {
                        out.push(MusicLibraryRow::from_row(r)?);
                    }
                    Ok(out)
                })
                .await
                .map_err(|e| e.to_string())?;
            Ok(rows.into_iter().map(MusicWatchLib).collect())
        })
    });
    let st_scan = state.clone();
    let scan = Arc::new(
        move |lib: MusicWatchLib, sub_dir: Option<String>| -> BoxFut<Result<Value, String>> {
            let st = st_scan.clone();
            Box::pin(async move {
                let r = scan_music_library(&st, &lib.0, 0, sub_dir.as_deref(), false).await;
                Ok(json!({
                    "tracks": r.tracks,
                    "added": r.added,
                    "updated": r.updated,
                    "skipped": r.skipped,
                    "probed": r.probed,
                    "missing": r.missing,
                    "pruned": r.pruned,
                }))
            })
        },
    );
    let accept = Arc::new(|name: &str| is_audio_file(name));
    let interval_of = Arc::new(|lib: &MusicWatchLib| lib.watch_interval_ms());
    let mut spec = LibraryWatchSpec::new("music", load, scan, accept);
    spec.watch_cooldown_ms = MUSIC_WATCH_COOLDOWN_MS;
    spec.interval_of = Some(interval_of);
    LibraryWatch::bind(state, spec)
}

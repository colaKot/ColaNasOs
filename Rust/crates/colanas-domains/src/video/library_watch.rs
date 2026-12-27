//! video 域 libWatch 接线（对齐 TS `src/modules/video/index.ts` 的 `bindLibraryWatch` 调用）。
//!
//! - 一个库 N 个来源 → 展开成 N 条订阅记录（复合键 `id|watchRoot`，事件里仍报真实库 id）；
//! - 本地来源走 `state.watch`（notify），SMB 来源（`unc_path_of` 非空）走 `state.poll`；
//! - 白名单：视频 / 图片 / `.nfo`（nfo 不入库但补一份也要触发增量扫描）；
//! - 触发扫描：`scan_library_basic_for_source(state, lib, Some(watchRoot), subDir, 200000, prune=true)`
//!   —— 整来源扫描清理已删条目；`subDir` 增量只扫受影响目录（不 prune；目录被删时按前缀清理，
//!   等价 TS `bindLibraryWatch.scan` / `scanVideoLibrary` 语义）。
//! - 扫描后的自动刮削 / 图集 / 字幕钩子与 TS `bindLibraryWatch.scan` 对齐接入。

use std::collections::HashMap;
use std::sync::Arc;

use colanas_http::state::KernelState;
use serde_json::{Value, json};

use crate::library_watch::{BoxFut, LibraryWatch, LibraryWatchSpec, WatchLib};

use super::scan_engine::{scan_library_basic_for_source, watch_accept_name};
use super::sources::{LibraryRow, SourceRow, fallback_source, sources_of_many, unc_path_of};

#[derive(Clone)]
pub struct VideoWatchLib {
    pub id: String,
    pub name: String,
    pub lib: LibraryRow,
    pub watch_root: String,
    pub remote: Option<String>,
}

impl WatchLib for VideoWatchLib {
    fn watch_key(&self) -> String {
        format!("{}|{}", self.id, self.watch_root)
    }
    fn watch_id(&self) -> String {
        self.id.clone()
    }
    fn watch_name(&self) -> String {
        self.name.clone()
    }
    fn watch_root(&self) -> String {
        self.watch_root.clone()
    }
    fn watch_remote_root(&self) -> Option<String> {
        self.remote.clone()
    }
}

fn row_to_lib(r: &rusqlite::Row<'_>) -> rusqlite::Result<LibraryRow> {
    use crate::video::util::{opt_i64, opt_str};
    Ok(LibraryRow {
        id: opt_str(r, "id")?.unwrap_or_default(),
        root_path: opt_str(r, "root_path")?.unwrap_or_default(),
        lib_type: opt_str(r, "lib_type")?,
        jp_movie: opt_i64(r, "jp_movie")?,
        conn_type: opt_str(r, "conn_type")?,
        host: opt_str(r, "host")?,
        share: opt_str(r, "share")?,
        sub_path: opt_str(r, "sub_path")?,
        unc_path: opt_str(r, "unc_path")?,
        smb_user: opt_str(r, "smb_user")?,
        smb_password_enc: opt_str(r, "smb_password_enc")?,
        online_state: opt_i64(r, "online_state")?,
        online_checked_at: opt_i64(r, "online_checked_at")?,
        items: opt_i64(r, "items")?,
        last_scan_at: opt_i64(r, "last_scan_at")?,
        created_at: opt_i64(r, "created_at")?,
    })
}

type LibRows = Vec<(LibraryRow, String)>;
type SourcesByLib = HashMap<String, Vec<SourceRow>>;
type LoadedRows = (LibRows, SourcesByLib);

pub fn bind(state: &Arc<KernelState>) -> LibraryWatch<VideoWatchLib> {
    let st_load = state.clone();
    let load = Arc::new(move || -> BoxFut<Result<Vec<VideoWatchLib>, String>> {
        let st = st_load.clone();
        Box::pin(async move {
            let loaded: LoadedRows = st
                .db
                .read(|conn| {
                    let mut stmt = conn.prepare(
                        "select id, coalesce(name,'') as name, root_path, lib_type, jp_movie, conn_type, host,
                                share, sub_path, unc_path, smb_user, smb_password_enc, online_state,
                                online_checked_at, items, last_scan_at, created_at
                           from video_libraries",
                    )?;
                    let mapped = stmt.query_map([], |r| {
                        Ok((row_to_lib(r)?, r.get::<_, String>("name")?))
                    })?;
                    let mut libs: Vec<(LibraryRow, String)> = Vec::new();
                    for r in mapped {
                        libs.push(r?);
                    }
                    let ids: Vec<String> = libs.iter().map(|(l, _)| l.id.clone()).collect();
                    let by_lib = sources_of_many(conn, &ids)?;
                    Ok((libs, by_lib))
                })
                .await
                .map_err(|e| e.to_string())?;
            let (libs, by_lib) = loaded;
            let mut out: Vec<VideoWatchLib> = Vec::new();
            for (lib, name) in libs {
                let srcs = by_lib.get(&lib.id).cloned().unwrap_or_default();
                if srcs.is_empty() {
                    let fb = fallback_source(&lib);
                    let remote = unc_path_of(&fb);
                    out.push(VideoWatchLib {
                        id: lib.id.clone(),
                        name: if name.is_empty() {
                            lib.id.clone()
                        } else {
                            name
                        },
                        watch_root: fb.root_path.clone(),
                        remote,
                        lib,
                    });
                    continue;
                }
                for src in srcs {
                    let remote = unc_path_of(&src);
                    out.push(VideoWatchLib {
                        id: lib.id.clone(),
                        name: if name.is_empty() {
                            lib.id.clone()
                        } else {
                            name.clone()
                        },
                        watch_root: src.root_path.clone(),
                        remote,
                        lib: lib.clone(),
                    });
                }
            }
            Ok(out)
        })
    });
    let st_scan = state.clone();
    let scan = Arc::new(
        move |lib: VideoWatchLib, sub_dir: Option<String>| -> BoxFut<Result<Value, String>> {
            let st = st_scan.clone();
            Box::pin(async move {
                let r = scan_library_basic_for_source(
                    &st,
                    &lib.lib,
                    Some(&lib.watch_root),
                    sub_dir.as_deref(),
                    200000,
                    true,
                )
                .await;
                // 扫描后钩子（对齐 TS `bindLibraryWatch.scan`）：自动刮削 / trickplay / 自动字幕。
                let lib_id = lib.id.clone();
                let flags: (Option<i64>, Option<i64>) = st
                    .db
                    .read({
                        let id = lib_id.clone();
                        move |conn| {
                            let mut stmt = conn.prepare(
                                "select auto_scrape, auto_subtitle from video_libraries where id = ?1",
                            )?;
                            let mut rows = stmt.query([&id])?;
                            match rows.next()? {
                                Some(row) => Ok((
                                    row.get::<_, Option<i64>>(0)?,
                                    row.get::<_, Option<i64>>(1)?,
                                )),
                                None => Ok((None, None)),
                            }
                        }
                    })
                    .await
                    .unwrap_or((None, None));
                if flags.0.unwrap_or(0) == 1 {
                    let pending = if r.added > 0 {
                        true
                    } else {
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs() as i64)
                            .unwrap_or(0);
                        let cutoff = now - 7 * 86_400;
                        let id2 = lib_id.clone();
                        st.db
                            .read(move |conn| {
                                crate::video::auto_scrape::has_pending_scrape(conn, &id2, cutoff)
                                    .map_err(colanas_db::DbError::from)
                            })
                            .await
                            .unwrap_or(false)
                    };
                    if pending {
                        let _ = st
                            .queue
                            .enqueue_if_idle(
                                "video.scrape.auto",
                                &json!({"libraryId": lib_id}),
                                None,
                                Some(1),
                            )
                            .await;
                    }
                }
                if crate::video::settings::trickplay_enabled(&st) && (r.added > 0 || r.updated > 0)
                {
                    let _ = st
                        .queue
                        .enqueue_if_idle(
                            "video.trickplay",
                            &json!({"libraryId": lib_id}),
                            None,
                            Some(2),
                        )
                        .await;
                }
                if flags.1.unwrap_or(0) == 1 && r.added > 0 {
                    let _ = st
                        .queue
                        .enqueue_if_idle(
                            "video.subtitle.fetch",
                            &json!({"libraryId": lib_id}),
                            None,
                            Some(2),
                        )
                        .await;
                }
                Ok(json!({
                    "videos": r.videos,
                    "images": r.images,
                    "added": r.added,
                    "updated": r.updated,
                    "skipped": r.skipped,
                    "probed": r.probed,
                    "nfoFilled": r.nfo_filled,
                    "missing": r.missing,
                    "pruned": r.pruned,
                    "errors": r.errors,
                }))
            })
        },
    );
    let accept = Arc::new(|name: &str| watch_accept_name(name));
    let spec = LibraryWatchSpec::new("video", load, scan, accept);
    LibraryWatch::bind(state, spec)
}

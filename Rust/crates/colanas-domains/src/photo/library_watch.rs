//! photo 域 libWatch 接线（对齐 TS `src/modules/photo/index.ts` 的 `bindLibraryWatch` 调用）。
//!
//! - 轮询 `photo_libraries` 全表（含共享来源；同源共享的行在表里只存一条物理库）；
//! - 增量扫描 `scan_library(state, lib, 60000, subDir, prune=false, force=false)`；
//! - 白名单 `isMediaFile(name) && !shouldSkipName(k, name)`（视频也算，见 TS 注释）；
//! - 策略 `watchPolicyOf(k)`：`autoWatch` + `verifyHours*3600000`；
//! - 冷却 10 分钟（相册库最大，防缩略图/杀毒/索引触发反复重扫）。

use std::sync::Arc;

use colanas_http::state::KernelState;
use serde_json::{Value, json};

use crate::library_watch::{BoxFut, LibraryWatch, LibraryWatchSpec, WatchLib, WatchPolicy};

use super::exif::is_media_file;
use super::routes_library::row_to_library;
use super::routes_misc::{read_scan_policy, should_skip_name};
use super::scan::{LibraryRow, scan_library};

const PHOTO_WATCH_COOLDOWN_MS: u64 = 10 * 60 * 1000;
const PHOTO_SCAN_LIMIT: i64 = 60000;

#[derive(Clone)]
pub struct PhotoWatchLib(pub LibraryRow);

impl WatchLib for PhotoWatchLib {
    fn watch_id(&self) -> String {
        self.0.id.clone()
    }
    fn watch_name(&self) -> String {
        self.0.name.clone()
    }
    fn watch_root(&self) -> String {
        self.0.root_path.clone()
    }
}

/// `scan-policy.ts#watchPolicyOf`
pub fn watch_policy_of(state: &KernelState) -> WatchPolicy {
    let (auto_watch, verify_hours, _) = read_scan_policy(state);
    WatchPolicy {
        watch: auto_watch,
        verify_interval_ms: if verify_hours > 0 {
            (verify_hours as u64) * 3_600_000
        } else {
            0
        },
    }
}

pub fn bind(state: &Arc<KernelState>) -> LibraryWatch<PhotoWatchLib> {
    let st_load = state.clone();
    let load = Arc::new(move || -> BoxFut<Result<Vec<PhotoWatchLib>, String>> {
        let st = st_load.clone();
        Box::pin(async move {
            let rows: Vec<LibraryRow> = st
                .db
                .read(|conn| {
                    let mut stmt = conn.prepare(
                        "select id,name,root_path,owner_id,created_at,last_scan_at,items,0 as shared \
                           from photo_libraries",
                    )?;
                    let mapped = stmt.query_map([], row_to_library)?;
                    let mut out = Vec::new();
                    for r in mapped {
                        out.push(r?);
                    }
                    Ok(out)
                })
                .await
                .map_err(|e| e.to_string())?;
            Ok(rows.into_iter().map(PhotoWatchLib).collect())
        })
    });
    let st_scan = state.clone();
    let scan = Arc::new(
        move |lib: PhotoWatchLib, sub_dir: Option<String>| -> BoxFut<Result<Value, String>> {
            let st = st_scan.clone();
            Box::pin(async move {
                let r = scan_library(
                    &st,
                    &lib.0,
                    PHOTO_SCAN_LIMIT,
                    sub_dir.as_deref(),
                    false,
                    false,
                )
                .await;
                Ok(json!({
                    "images": r.images,
                    "added": r.added,
                    "updated": r.updated,
                    "skipped": r.skipped,
                    "missing": r.missing,
                    "pruned": r.pruned,
                }))
            })
        },
    );
    let st_acc = state.clone();
    let accept =
        Arc::new(move |name: &str| is_media_file(name) && !should_skip_name(&st_acc, name));
    let st_pol = state.clone();
    let policy = Arc::new(move || watch_policy_of(&st_pol));
    let mut spec = LibraryWatchSpec::new("photo", load, scan, accept);
    spec.watch_cooldown_ms = PHOTO_WATCH_COOLDOWN_MS;
    spec.policy = Some(policy);
    LibraryWatch::bind(state, spec)
}

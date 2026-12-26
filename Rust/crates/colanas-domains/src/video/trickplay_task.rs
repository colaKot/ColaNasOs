//! 进度条缩略图生成任务：`video.trickplay`（迁移自 `trickplay.ts#runTrickplayForLibrary/generateOne` 的核心生成路径）。
//!
//! 仅处理 `duration >= 60000ms` 的影片：离线 SMB 前缀跳过、已有 index.json 跳过；否则用
//! `MediaBridge::trickplay_tile` 抽帧生成 `sNNN.webp/jpg` 到 `<key>.tmp/`，写 index.json 后整目录
//! rename 到正式缓存目录。已含外部 trickplay_out 导入、孤儿缓存清理、历史 key 迁移与按片长复用旧图。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use colanas_core::json_util::{js_number, js_string};
use colanas_core::queue::{FnHandler, TaskContext};
use colanas_http::state::KernelState;
use colanas_media::{MediaBridge, TrickplayTileOpts};
use serde_json::{Value, json};

use crate::files::fs_root::{files_root, resolve_any_path};
use crate::video::settings::{trickplay_enabled, trickplay_hwaccel_enabled, trickplay_root};
use crate::video::sources::offline_smb_prefixes;
use crate::video::trickplay::{legacy_trickplay_keys, trickplay_key};

const MIN_DURATION_MS: i64 = 60_000;
const CELL_W: f64 = 320.0;
const COLS: f64 = 10.0;
const ROWS: f64 = 10.0;

/// 本张雪碧图实际要抽几帧（最后一张可能不满 100）；对齐 TS
/// `Math.max(1, Math.min(cols*rows, frames - n*cols*rows))`。
fn sprite_frames_for(frames: i64, n: i64, per_sprite: i64) -> i64 {
    (frames - n * per_sprite).clamp(1, per_sprite)
}

fn interval_sec(duration_ms: i64) -> i64 {
    let minutes = (duration_ms.max(0) as f64) / 60_000.0;
    if minutes > 90.0 {
        30
    } else if minutes > 60.0 {
        25
    } else if minutes > 30.0 {
        20
    } else {
        10
    }
}

fn copy_dir_all(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for ent in fs::read_dir(src)? {
        let ent = ent?;
        let p = ent.path();
        let to = dst.join(ent.file_name());
        if ent.file_type()?.is_dir() {
            copy_dir_all(&p, &to)?;
        } else {
            fs::copy(&p, &to)?;
        }
    }
    Ok(())
}

fn json_truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => true,
    }
}

fn trickplay_index_obj_ok(obj: &serde_json::Map<String, Value>) -> bool {
    obj.get("v").and_then(|x| x.as_f64()) == Some(1.0)
        && ["sprites", "count", "cellW", "cellH"]
            .iter()
            .all(|k| json_truthy(obj.get(*k)))
}

fn valid_trickplay_index(path: &std::path::Path) -> Option<Value> {
    let text = fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let obj = v.as_object()?;
    if !trickplay_index_obj_ok(obj) {
        return None;
    }
    Some(v)
}

#[derive(Clone)]
struct ReuseEntry {
    dir: PathBuf,
    cell_w: Option<f64>,
    cell_h: Option<f64>,
    name: String,
}

fn json_number_of(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64(),
        _ => None,
    }
}

fn js_round_i(n: f64) -> i64 {
    if n >= 0.0 {
        (n + 0.5).floor() as i64
    } else {
        (n + 0.5).ceil() as i64
    }
}

fn read_index_obj(dir: &Path) -> Option<serde_json::Map<String, Value>> {
    let raw = fs::read_to_string(dir.join("index.json")).ok()?;
    let Value::Object(obj) = serde_json::from_str::<Value>(&raw).ok()? else {
        return None;
    };
    if !trickplay_index_obj_ok(&obj) {
        return None;
    }
    Some(obj)
}

/// `trickplay.ts#buildReuseIndex`：按片长秒聚合库缓存目录的 index 元数据。
fn build_reuse_index(root: &Path) -> HashMap<i64, Vec<ReuseEntry>> {
    let mut index: HashMap<i64, Vec<ReuseEntry>> = HashMap::new();
    let Ok(rd) = fs::read_dir(root) else {
        return index;
    };
    for ent in rd.flatten() {
        let dir = ent.path();
        let Some(obj) = read_index_obj(&dir) else {
            continue;
        };
        let duration_ms = js_number(obj.get("durationMs"));
        if !duration_ms.is_finite() || duration_ms <= 0.0 {
            continue;
        }
        let sec = js_round_i(duration_ms / 1000.0);
        let cell_w = json_number_of(obj.get("cellW"));
        let cell_h = json_number_of(obj.get("cellH"));
        // TS `idx.name || ''`：只有非空字符串能匹配行文件名，其它类型不会被 strict !== 放过
        let name = match obj.get("name") {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            _ => String::new(),
        };
        index.entry(sec).or_default().push(ReuseEntry {
            dir,
            cell_w,
            cell_h,
            name,
        });
    }
    index
}

/// `trickplay.ts#pickReusableDir`：文件名 + 时长（秒）+ 单帧宽 320 一致；优先同宽高比（cellH 相同）。
fn pick_reusable_dir(
    index: &HashMap<i64, Vec<ReuseEntry>>,
    row: &Row,
    self_dir: &Path,
) -> Option<PathBuf> {
    let name = row
        .rel_path
        .replace('\\', "/")
        .rsplit('/')
        .find(|s| !s.is_empty())
        .unwrap_or("")
        .to_string();
    let sec = js_round_i(row.duration as f64 / 1000.0);
    let cands = index.get(&sec)?;
    let my_cell_h = if row.width > 0 && row.height > 0 {
        (js_round_i((320.0 * row.height as f64 / row.width as f64) / 2.0) * 2) as f64
    } else {
        0.0
    };
    let mut first: Option<PathBuf> = None;
    for c in cands {
        if c.dir == self_dir || c.name != name || c.cell_w != Some(CELL_W) {
            continue;
        }
        if my_cell_h > 0.0 && c.cell_h == Some(my_cell_h) {
            return Some(c.dir.clone());
        }
        if first.is_none() {
            first = Some(c.dir.clone());
        }
    }
    first
}

/// `trickplay.ts#copyTrickplayDir`：复制源目录到 `<dst>.tmp`，改写 index.durationMs 后替换 dst。
fn copy_trickplay_dir(src_dir: &Path, dst_dir: &Path, duration_ms: i64) -> std::io::Result<()> {
    let mut idx = read_index_obj(src_dir).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "source trickplay index missing",
        )
    })?;
    let tmp = PathBuf::from(format!("{}.tmp", dst_dir.display()));
    let _ = fs::remove_dir_all(&tmp);
    copy_dir_all(src_dir, &tmp)?;
    idx.insert("durationMs".to_string(), Value::from(duration_ms));
    let text = serde_json::to_string(&Value::Object(idx))
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    if let Err(e) = fs::write(tmp.join("index.json"), text) {
        let _ = fs::remove_dir_all(&tmp);
        return Err(e);
    }
    let _ = fs::remove_dir_all(dst_dir);
    if let Err(e) = fs::rename(&tmp, dst_dir) {
        let _ = fs::remove_dir_all(&tmp);
        return Err(e);
    }
    Ok(())
}

/// `trickplay.ts#migrateLegacyCache`：旧 key 目录若规格一致则原地 rename 到新 key，并把 index.json 的 name 改为当前文件名。
fn migrate_legacy_cache(lib_root: &Path, row: &Row, new_key: &str) -> bool {
    let new_dir = lib_root.join(new_key);
    if new_dir.join("index.json").exists() {
        return false;
    }
    let name = row
        .rel_path
        .replace('\\', "/")
        .rsplit('/')
        .find(|s| !s.is_empty())
        .unwrap_or("")
        .to_string();
    for legacy in legacy_trickplay_keys(&row.rel_path, row.size, row.mtime) {
        if legacy == new_key {
            continue;
        }
        let old_dir = lib_root.join(&legacy);
        let Ok(raw) = fs::read_to_string(old_dir.join("index.json")) else {
            continue;
        };
        let Ok(Value::Object(idx)) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let cell_w_ok = idx.get("cellW").and_then(|v| v.as_f64()) == Some(320.0);
        let shape_ok = ["sprites", "count", "cellW", "cellH"].iter().all(|k| {
            idx.get(*k)
                .map(|v| match v {
                    Value::Null => false,
                    Value::Bool(b) => *b,
                    Value::Number(n) => n.as_f64().unwrap_or(0.0) != 0.0,
                    Value::String(s) => !s.is_empty(),
                    _ => true,
                })
                .unwrap_or(false)
        });
        let v_ok = idx.get("v").and_then(|v| v.as_f64()) == Some(1.0);
        if !v_ok || !cell_w_ok || !shape_ok || fs::rename(&old_dir, &new_dir).is_err() {
            continue;
        }
        let cur_name = idx.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if cur_name != name {
            let mut updated = idx;
            updated.insert("name".to_string(), Value::String(name.clone()));
            if let Ok(text) = serde_json::to_string(&Value::Object(updated)) {
                let _ = fs::write(new_dir.join("index.json"), text);
            }
        }
        return true;
    }
    false
}

/// `trickplay.ts#purgeLibraryTrickplay`：删除库目录下不在 `keep` 集合中的缓存子项，返回删除项数。
pub(crate) fn purge_library_trickplay(root: &Path, keep: &HashSet<String>) -> usize {
    let Ok(rd) = fs::read_dir(root) else {
        return 0;
    };
    let mut purged = 0usize;
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        if keep.contains(&name) {
            continue;
        }
        let p = ent.path();
        let ok = if p.is_dir() {
            fs::remove_dir_all(&p)
        } else {
            fs::remove_file(&p)
        };
        if ok.is_ok() {
            purged += 1;
        }
    }
    purged
}

/// 导入外部生成好的 trickplay_out/<32位hex>/ 到正式缓存（仅扫指定库；导入即搬走）。
pub(crate) async fn import_external_trickplay(
    state: &KernelState,
    only_library_id: &str,
) -> (i64, i64) {
    let libs: Vec<(String, String)> = state
        .db
        .read({
            let only = only_library_id.to_string();
            move |conn| {
                let mut out: Vec<(String, String)> = Vec::new();
                if only.is_empty() {
                    let mut stmt =
                        conn.prepare("select id, coalesce(root_path,'') from video_libraries")?;
                    let mut rs = stmt.query([])?;
                    while let Some(r) = rs.next()? {
                        out.push((r.get(0)?, r.get(1)?));
                    }
                } else {
                    let mut stmt = conn.prepare(
                        "select id, coalesce(root_path,'') from video_libraries where id = ?1",
                    )?;
                    let mut rs = stmt.query([&only])?;
                    while let Some(r) = rs.next()? {
                        out.push((r.get(0)?, r.get(1)?));
                    }
                }
                Ok(out)
            }
        })
        .await
        .unwrap_or_default();
    if libs.is_empty() {
        return (0, 0);
    }
    let items: Vec<(String, String, Option<i64>)> = state
        .db
        .read(|conn| {
            let mut stmt = conn.prepare(
                "select library_id, rel_path, duration from video_items where media_type = 'video'",
            )?;
            let mut rs = stmt.query([])?;
            let mut out = Vec::new();
            while let Some(r) = rs.next()? {
                out.push((r.get(0)?, r.get(1)?, r.get(2)?));
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let mut key_to_lib: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for (lib_id, rel_path, duration) in &items {
        key_to_lib.insert(trickplay_key(rel_path, *duration), lib_id.clone());
    }
    let root_base = PathBuf::from(trickplay_root(state));
    let files_root = files_root();
    let mut imported = 0i64;
    let mut skipped = 0i64;
    let mut seen: HashSet<String> = HashSet::new();
    for (lib_id, rp_raw) in &libs {
        let rp = rp_raw.trim();
        if rp.is_empty() {
            continue;
        }
        let Ok(abs) = resolve_any_path(&files_root, Some(rp)) else {
            continue;
        };
        let scan_dir = PathBuf::from(&abs).join("trickplay_out");
        let Ok(rd) = fs::read_dir(&scan_dir) else {
            continue;
        };
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name.len() != 32
                || !name
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            {
                continue;
            }
            if seen.contains(&name) {
                continue;
            }
            let src = ent.path();
            if !src.is_dir() {
                continue;
            }
            let Some(target_lib) = key_to_lib.get(&name).cloned() else {
                skipped += 1;
                continue;
            };
            let dst = root_base.join(&target_lib).join(&name);
            if dst.join("index.json").exists() {
                seen.insert(name.clone());
                skipped += 1;
                continue;
            }
            let tmp = PathBuf::from(format!("{}.tmp", dst.to_string_lossy()));
            let _ = fs::remove_dir_all(&tmp);
            let ok = (|| -> Result<(), std::io::Error> {
                copy_dir_all(&src, &tmp)?;
                let mut idx = valid_trickplay_index(&tmp.join("index.json")).ok_or_else(|| {
                    std::io::Error::new(std::io::ErrorKind::InvalidData, "bad index")
                })?;
                if let Some(obj) = idx.as_object_mut() {
                    obj.insert("libraryId".into(), Value::String(target_lib.clone()));
                }
                fs::write(tmp.join("index.json"), idx.to_string())?;
                let _ = fs::remove_dir_all(&dst);
                fs::rename(&tmp, &dst)?;
                let _ = fs::remove_dir_all(&src);
                Ok(())
            })();
            match ok {
                Ok(()) => {
                    imported += 1;
                    seen.insert(name.clone());
                    let _ = lib_id;
                }
                Err(_) => {
                    let _ = fs::remove_dir_all(&tmp);
                    skipped += 1;
                }
            }
        }
    }
    (imported, skipped)
}

fn path_offline(rel: &str, prefixes: &[String]) -> bool {
    let norm = rel.replace('\\', "/");
    prefixes.iter().any(|p| norm.starts_with(p))
}

fn is_net_path(p: &str) -> bool {
    p.starts_with("\\\\") || p.starts_with("//")
}

#[derive(Clone)]
struct Row {
    id: String,
    rel_path: String,
    duration: i64,
    size: i64,
    mtime: i64,
    width: i64,
    height: i64,
}

async fn generate_one(
    row: &Row,
    library_id: &str,
    dir: &PathBuf,
    hwaccel: bool,
) -> Result<(), String> {
    let tmp = PathBuf::from(format!("{}.tmp", dir.to_string_lossy()));
    let res = generate_one_into(row, library_id, dir, hwaccel, &tmp).await;
    if res.is_err() {
        // TS generateOne 在 catch 中删除 `<dir>.tmp`，避免失败残留半成品占用磁盘
        let _ = fs::remove_dir_all(&tmp);
    }
    res
}

async fn generate_one_into(
    row: &Row,
    library_id: &str,
    dir: &PathBuf,
    hwaccel: bool,
    tmp: &PathBuf,
) -> Result<(), String> {
    let abs = resolve_any_path(&files_root(), Some(&row.rel_path))
        .map_err(|_| "resolve failed".to_string())?;
    let duration_ms = row.duration.max(0);
    let interval = interval_sec(duration_ms);
    let span = interval * 100;
    let per_sprite = (COLS * ROWS) as i64;
    let frames = (duration_ms as f64 / 1000.0 / interval as f64).floor() as i64 + 1;
    let tiles = ((frames + per_sprite - 1) / per_sprite).max(1);
    let _ = fs::remove_dir_all(tmp);
    fs::create_dir_all(tmp).map_err(|e| e.to_string())?;
    let bridge = MediaBridge::new();
    let mut sprites = 0i64;
    let mut cell_w = CELL_W as u32;
    let mut cell_h = ((CELL_W * 9.0) / 16.0).round() as u32;
    let mut ext = "webp".to_string();
    for n in 0..tiles {
        let dst = tmp.join(format!("s{n:03}"));
        let opts = TrickplayTileOpts {
            start_sec: (n * span) as f64,
            span_sec: span as f64,
            step_sec: Some(interval as f64),
            thumb_w: CELL_W,
            cols: COLS,
            rows: ROWS,
            hwaccel: Some(hwaccel),
            frames: Some(sprite_frames_for(frames, n, per_sprite) as f64),
        };
        let res = bridge
            .trickplay_tile(&abs, &dst.to_string_lossy(), opts)
            .await
            .map_err(|e| e.to_string())?;
        if n == 0 {
            if res.cell_w > 0 {
                cell_w = res.cell_w;
            }
            if res.cell_h > 0 {
                cell_h = res.cell_h;
            }
            if res.ext == "jpg" {
                ext = "jpg".to_string();
            }
        }
        sprites = n + 1;
    }
    let index = json!({
        "v": 1,
        "libraryId": library_id,
        "name": crate::video::sidecars::js_basename(&row.rel_path.replace('\\', "/")),
        "intervalMs": interval * 1000,
        "cellW": cell_w,
        "cellH": cell_h,
        "cols": COLS as u32,
        "rows": ROWS as u32,
        "count": frames.min(sprites * per_sprite),
        "sprites": sprites,
        "ext": ext,
        "durationMs": duration_ms,
    });
    let tmp_index = tmp.join("index.json.tmp");
    fs::write(&tmp_index, index.to_string()).map_err(|e| e.to_string())?;
    fs::rename(&tmp_index, tmp.join("index.json")).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(dir);
    fs::rename(tmp, dir).map_err(|e| e.to_string())?;
    Ok(())
}

/// 启动 15s 后导入一次外部 trickplay_out 缓存（对齐 TS index.ts 启动的延时导入，不自动全量生成）。
pub(crate) fn schedule_startup_import(state: &Arc<KernelState>) {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let st = state.clone();
    handle.spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(15)).await;
        let (imported, _skipped) = import_external_trickplay(&st, "").await;
        if imported > 0 {
            tracing::info!(imported, "video.trickplay import on boot");
        }
    });
}

pub(crate) fn register_tasks(state: &Arc<KernelState>) {
    let st = state.clone();
    let st_task = st.clone();
    let _ = st.queue.register(
        "video.trickplay",
        Arc::new(FnHandler(move |payload: Value, ctx: TaskContext| {
            let st = st_task.clone();
            async move {
                if !trickplay_enabled(&st) {
                    return Ok(json!(0));
                }
                let library_id = payload
                    .get("libraryId")
                    .map(|v| js_string(Some(v)))
                    .unwrap_or_default();
                if library_id.is_empty() {
                    return Ok(json!(0));
                }
                let exists = st
                    .db
                    .read({
                        let library_id = library_id.clone();
                        move |conn| {
                            let mut stmt = conn.prepare("select 1 from video_libraries where id = ?1")?;
                            let mut rows = stmt.query([&library_id])?;
                            Ok(rows.next()?.is_some())
                        }
                    })
                    .await
                    .unwrap_or(false);
                if !exists {
                    return Ok(json!(0));
                }
                let (imported, _) = import_external_trickplay(&st, &library_id).await;
                if imported > 0 {
                    ctx.log(
                        "info",
                        "video.trickplay import",
                        Some(json!({"imported": imported})),
                    );
                }
                let mut rows = st
                    .db
                    .read({
                        let library_id = library_id.clone();
                        move |conn| {
                            let mut stmt = conn.prepare(
                                "select id, rel_path, coalesce(duration, 0), coalesce(size, 0), coalesce(mtime, 0), coalesce(width, 0), coalesce(height, 0) from video_items \
                                  where library_id = ?1 and media_type = 'video' and coalesce(duration, 0) >= ?2",
                            )?;
                            let mut rs = stmt.query(rusqlite::params![&library_id, MIN_DURATION_MS])?;
                            let mut out: Vec<Row> = Vec::new();
                            while let Some(r) = rs.next()? {
                                out.push(Row {
                                    id: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                                    rel_path: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                                    duration: r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                                    size: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                                    mtime: r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                                    width: r.get::<_, Option<i64>>(5)?.unwrap_or(0),
                                    height: r.get::<_, Option<i64>>(6)?.unwrap_or(0),
                                });
                            }
                            Ok(out)
                        }
                    })
                    .await
                    .unwrap_or_default();
                rows.sort_by_key(|r| if is_net_path(&r.rel_path) { 1 } else { 0 });
                let offline = st
                    .db
                    .read(|conn| offline_smb_prefixes(conn).map_err(colanas_db::DbError::from))
                    .await
                    .unwrap_or_default();
                let hw = trickplay_hwaccel_enabled(&st);
                let root = PathBuf::from(trickplay_root(&st)).join(&library_id);
                let mut valid: HashSet<String> = HashSet::new();
                let mut generated = 0i64;
                let mut skipped = 0i64;
                let mut failed = 0i64;
                let mut reused = 0i64;
                for row in &rows {
                    let key = trickplay_key(&row.rel_path, Some(row.duration));
                    if !root.join(&key).join("index.json").exists() {
                        let _ = migrate_legacy_cache(&root, row, &key);
                    }
                }
                let reuse_index = build_reuse_index(&root);
                let total = rows.len();
                for (i, row) in rows.iter().enumerate() {
                    let key = trickplay_key(&row.rel_path, Some(row.duration));
                    valid.insert(key.clone());
                    let dir = root.join(&key);
                    if path_offline(&row.rel_path, &offline) || dir.join("index.json").exists() {
                        skipped += 1;
                    } else {
                        let mut reused_ok = false;
                        if let Some(src) = pick_reusable_dir(&reuse_index, row, &dir)
                            && copy_trickplay_dir(&src, &dir, row.duration).is_ok()
                        {
                            reused += 1;
                            reused_ok = true;
                        }
                        if !reused_ok {
                            if generate_one(row, &library_id, &dir, hw).await.is_ok() {
                                generated += 1;
                            } else {
                                failed += 1;
                                ctx.log(
                                    "warn",
                                    "trickplay generate failed",
                                    Some(json!({"id": row.id})),
                                );
                            }
                        }
                    }
                    let finished = generated + skipped + reused;
                    let pct = if total > 0 {
                        ((finished as f64 / total as f64) * 100.0).round()
                    } else {
                        100.0
                    };
                    let pct = pct.min(100.0);
                    ctx.progress(pct, Some(finished), Some(total as i64)).await;
                    let _ = i;
                }
                let purged = purge_library_trickplay(&root, &valid);
                ctx.log(
                    "info",
                    "video.trickplay",
                    Some(json!({
                        "library": library_id,
                        "generated": generated,
                        "skipped": skipped,
                        "failed": failed,
                        "reused": reused,
                        "purged": purged,
                    })),
                );
                Ok(json!(generated))
            }
        })),
        true,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sprite_frames_cases() {
        assert_eq!(sprite_frames_for(1, 0, 100), 1);
        assert_eq!(sprite_frames_for(100, 0, 100), 100);
        assert_eq!(sprite_frames_for(101, 0, 100), 100);
        assert_eq!(sprite_frames_for(101, 1, 100), 1);
        assert_eq!(sprite_frames_for(250, 2, 100), 50);
    }

    #[test]
    fn interval_and_path() {
        assert_eq!(interval_sec(0), 10);
        assert_eq!(interval_sec(30 * 60_000), 10);
        assert_eq!(interval_sec(30 * 60_000 + 1), 20);
        assert_eq!(interval_sec(60 * 60_000 + 1), 25);
        assert_eq!(interval_sec(90 * 60_000 + 1), 30);
        assert!(is_net_path("\\\\nas\\share\\a.mkv"));
        assert!(is_net_path("//nas/share/a.mkv"));
        assert!(!is_net_path("a/b.mkv"));
    }

    #[test]
    fn purge_removes_stale_entries_only() {
        let base = std::env::temp_dir().join(format!("colanas_tp_purge_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("keep")).unwrap();
        fs::create_dir_all(base.join("stale_dir")).unwrap();
        fs::write(base.join("stale_file"), b"x").unwrap();
        let mut keep = HashSet::new();
        keep.insert("keep".to_string());
        let n = purge_library_trickplay(&base, &keep);
        assert_eq!(n, 2);
        assert!(base.join("keep").exists());
        assert!(!base.join("stale_dir").exists());
        assert!(!base.join("stale_file").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn migrate_legacy_key_and_rewrite_name() {
        let base = std::env::temp_dir().join(format!("colanas_tp_mig_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let row = Row {
            id: "i1".into(),
            rel_path: "lib/a/b.mkv".into(),
            duration: 120_000,
            size: 999,
            mtime: 12345,
            width: 1920,
            height: 1080,
        };
        let new_key = trickplay_key(&row.rel_path, Some(row.duration));
        let legacy = legacy_trickplay_keys(&row.rel_path, row.size, row.mtime);
        assert_eq!(legacy.len(), 2);
        assert!(legacy.iter().all(|k| k.len() == 32));
        let old = base.join(&legacy[1]);
        fs::create_dir_all(&old).unwrap();
        fs::write(
            old.join("index.json"),
            r#"{"v":1,"name":"old.mkv","sprites":3,"count":5,"cellW":320,"cellH":180}"#,
        )
        .unwrap();
        assert!(migrate_legacy_cache(&base, &row, &new_key));
        assert!(!old.exists());
        let raw = fs::read_to_string(base.join(&new_key).join("index.json")).unwrap();
        let v: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(v["name"], "b.mkv");
        // v 不是 1 的旧目录不迁移（对齐 TS readTrickplayIndex 的 v 校验）
        let row2 = Row {
            id: "i1b".into(),
            rel_path: "lib/a/c.mkv".into(),
            duration: 120_000,
            size: 999,
            mtime: 12345,
            width: 1920,
            height: 1080,
        };
        let new_key2 = trickplay_key(&row2.rel_path, Some(row2.duration));
        let old2 = base.join(&legacy_trickplay_keys(&row2.rel_path, row2.size, row2.mtime)[1]);
        fs::create_dir_all(&old2).unwrap();
        fs::write(
            old2.join("index.json"),
            r#"{"v":2,"name":"old.mkv","sprites":3,"count":5,"cellW":320,"cellH":180}"#,
        )
        .unwrap();
        assert!(!migrate_legacy_cache(&base, &row2, &new_key2));
        assert!(old2.exists());
        assert!(!base.join(&new_key2).exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn reuse_pick_prefers_ratio_and_copy_rewrites_duration() {
        let base = std::env::temp_dir().join(format!("colanas_tp_reuse_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        for (d, cell_h) in [("aaaa", 180), ("bbbb", 240)] {
            let dir = base.join(d);
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("index.json"),
                format!(
                    r#"{{"v":1,"name":"b.mkv","sprites":1,"count":1,"cellW":320,"cellH":{cell_h},"durationMs":120000}}"#
                ),
            )
            .unwrap();
            fs::write(dir.join("s000.webp"), b"img").unwrap();
        }
        let index = build_reuse_index(&base);
        let row = Row {
            id: "i2".into(),
            rel_path: "lib/b.mkv".into(),
            duration: 120_000,
            size: 1,
            mtime: 2,
            width: 1920,
            height: 1080,
        };
        let dst = base.join("newkey");
        let pick = pick_reusable_dir(&index, &row, &dst).unwrap();
        assert_eq!(pick, base.join("aaaa"));
        copy_trickplay_dir(&pick, &dst, 123_456).unwrap();
        assert!(!base.join("newkey.tmp").exists());
        let v: Value =
            serde_json::from_str(&fs::read_to_string(dst.join("index.json")).unwrap()).unwrap();
        assert_eq!(v["durationMs"], 123_456);
        assert!(dst.join("s000.webp").exists());
        let other = Row {
            rel_path: "lib/c.mkv".into(),
            ..row.clone()
        };
        assert!(pick_reusable_dir(&index, &other, &dst).is_none());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn index_version_accepts_float_one_and_truthy_fields() {
        let base = std::env::temp_dir().join(format!("colanas_tp_idx_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        fs::write(
            base.join("index.json"),
            r#"{"v":1.0,"sprites":"3","count":5,"cellW":320,"cellH":180}"#,
        )
        .unwrap();
        assert!(valid_trickplay_index(&base.join("index.json")).is_some());
        assert!(read_index_obj(&base).is_some());
        fs::write(
            base.join("index.json"),
            r#"{"v":2,"sprites":3,"count":5,"cellW":320,"cellH":180}"#,
        )
        .unwrap();
        assert!(valid_trickplay_index(&base.join("index.json")).is_none());
        assert!(read_index_obj(&base).is_none());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn build_reuse_accepts_string_duration() {
        let base =
            std::env::temp_dir().join(format!("colanas_tp_build_idx_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let d = base.join("d1");
        fs::create_dir_all(&d).unwrap();
        fs::write(
            d.join("index.json"),
            r#"{"v":1,"sprites":3,"count":5,"cellW":320,"cellH":180,"name":"Movie.mkv","durationMs":"123456"}"#,
        )
        .unwrap();
        let index = build_reuse_index(&base);
        let list = index
            .get(&123)
            .expect("string durationMs should be coerced");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "Movie.mkv");
        assert_eq!(list[0].cell_w, Some(320.0));
        assert_eq!(list[0].cell_h, Some(180.0));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn reuse_pick_requires_strict_numeric_cell_w() {
        let base =
            std::env::temp_dir().join(format!("colanas_tp_strict_cw_{}", std::process::id()));
        let row = Row {
            id: "i3".into(),
            rel_path: "lib/Movie.mkv".into(),
            duration: 123_456,
            size: 1,
            mtime: 2,
            width: 1920,
            height: 1080,
        };
        let mut index = std::collections::HashMap::new();
        index.insert(
            123,
            vec![ReuseEntry {
                dir: base.join("d2"),
                cell_w: Some(320.4),
                cell_h: Some(180.0),
                name: "Movie.mkv".into(),
            }],
        );
        assert!(pick_reusable_dir(&index, &row, &base.join("self")).is_none());
    }
}

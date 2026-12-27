//! 视频库扫描引擎（迁移自 `scan.ts#scanVideoLibrary/scanOneSource`）。
//!
//! 支持本地与 SMB 多来源（探测/会话）、视频与图片/混合库、ffprobe 元数据、
//! 本地 NFO 全字段落库与演员关联、size+mtime 幂等跳过、HDR 元数据重探、
//! 删除清理（整来源 prune + 子目录被删按目录前缀清理）以及 libWatch 的 `subDir`
//! 目录级增量扫描（子目录扫描不 prune，统计口径对齐 TS）。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use serde_json::{Value, json};

use crate::files::fs_root::{
    absolute_input, files_root, is_absolute_input, register_extra_root, resolve_any_path,
};
use crate::video::ffmpeg_media::probe_video_meta;
use crate::video::jp::{JpMeta, jp_meta_of};
use crate::video::library_crud::open_smb_password;
use crate::video::naming::parse_episode;
use crate::video::nfo_ingest::{NfoIngest, find_local_poster, ingest_nfo_file, nfo_json_list};
use crate::video::pinyin::pinyin_key;
use crate::video::sidecars::find_nfo_file;
use crate::video::smb_heartbeat::ensure_smb_session;
use crate::video::source_probe::{ONLINE_NO, parse_unc_host, probe_smb_with};
use crate::video::sources::{
    LibraryRow, SourceRow, effective_sources, fallback_source, unc_path_of,
};

const VIDEO_EXTS: &[&str] = &[
    "mp4", "m4v", "mkv", "avi", "mov", "wmv", "flv", "webm", "ts", "mpg", "mpeg", "rmvb", "rm",
];

const IGNORED_DIR_NAMES: &[&str] = &[
    "@eadir",
    "#recycle",
    ".trash",
    "$recycle.bin",
    "system volume information",
    ".git",
    "node_modules",
    "sample",
    ".colanas_ai",
];
const IGNORED_FILE_NAMES: &[&str] = &[".ds_store", "thumbs.db", "desktop.ini", "ehthumbs.db"];
const MAX_WALK_DEPTH: usize = 32;

fn is_ignored_dir_name(name: &str) -> bool {
    IGNORED_DIR_NAMES.contains(&name.to_ascii_lowercase().as_str())
}

fn is_ignored_file_name(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    IGNORED_FILE_NAMES.contains(&l.as_str())
        || l.starts_with("~$")
        || l.ends_with(".part")
        || l.ends_with(".tmp")
        || l.ends_with(".crdownload")
}

/// TS 扫描写入的 mtime 统一为 `Math.floor(st.mtimeMs)`（毫秒），列表 taken_at 以 /1000 换算。
fn mtime_ms_of(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Clone, Debug)]
enum IgnoreTok {
    Lit(char),
    AnyChar,
    Star,
    AnyAll,
    AnyDirs,
}

#[derive(Clone, Debug)]
struct IgnorePattern {
    tokens: Vec<IgnoreTok>,
    anchored: bool,
    dir_only: bool,
    negate: bool,
}

fn lower_chars(s: &str) -> Vec<char> {
    s.chars().flat_map(|c| c.to_lowercase()).collect()
}

fn compile_ignore_line(raw: &str) -> Option<IgnorePattern> {
    let mut p = raw.trim();
    if p.is_empty() || p.starts_with('#') {
        return None;
    }
    let mut negate = false;
    if let Some(rest) = p.strip_prefix('!') {
        negate = true;
        p = rest.trim();
        if p.is_empty() {
            return None;
        }
    }
    p = p.trim_end();
    let mut anchored = false;
    if let Some(rest) = p.strip_prefix('/') {
        anchored = true;
        p = rest;
    }
    let mut dir_only = false;
    if p.ends_with('/') {
        dir_only = true;
        p = p.trim_end_matches('/');
    }
    if p.is_empty() {
        return None;
    }
    anchored = anchored || p.contains('/');
    let chars = lower_chars(p);
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '*' {
            if chars.get(i + 1) == Some(&'*') {
                if chars.get(i + 2) == Some(&'/') {
                    tokens.push(IgnoreTok::AnyDirs);
                    i += 3;
                } else {
                    tokens.push(IgnoreTok::AnyAll);
                    i += 2;
                }
            } else {
                tokens.push(IgnoreTok::Star);
                i += 1;
            }
        } else if c == '?' {
            tokens.push(IgnoreTok::AnyChar);
            i += 1;
        } else {
            tokens.push(IgnoreTok::Lit(c));
            i += 1;
        }
    }
    Some(IgnorePattern {
        tokens,
        anchored,
        dir_only,
        negate,
    })
}

fn parse_ignore_text(text: &str) -> Vec<IgnorePattern> {
    let mut out = Vec::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some(p) = compile_ignore_line(line) {
            out.push(p);
        }
    }
    out
}

fn load_ignore_patterns(root: &Path) -> Vec<IgnorePattern> {
    for name in [".colanasignore", ".libignore"] {
        let p = root.join(name);
        let Ok(md) = fs::metadata(&p) else {
            continue;
        };
        if !md.is_file() {
            continue;
        }
        let Ok(bytes) = fs::read(&p) else {
            return Vec::new();
        };
        let text = String::from_utf8_lossy(&bytes);
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        return parse_ignore_text(text);
    }
    Vec::new()
}

fn glob_match(tokens: &[IgnoreTok], text: &[char]) -> bool {
    fn go(
        tokens: &[IgnoreTok],
        text: &[char],
        ti: usize,
        si: usize,
        memo: &mut Vec<Vec<u8>>,
    ) -> bool {
        let cached = memo[ti][si];
        if cached != 0 {
            return cached == 2;
        }
        let res = if ti == tokens.len() {
            si == text.len()
        } else {
            match &tokens[ti] {
                IgnoreTok::Lit(c) => {
                    si < text.len() && text[si] == *c && go(tokens, text, ti + 1, si + 1, memo)
                }
                IgnoreTok::AnyChar => {
                    si < text.len() && text[si] != '/' && go(tokens, text, ti + 1, si + 1, memo)
                }
                IgnoreTok::Star => {
                    let mut k = si;
                    loop {
                        if go(tokens, text, ti + 1, k, memo) {
                            break true;
                        }
                        if k >= text.len() || text[k] == '/' {
                            break false;
                        }
                        k += 1;
                    }
                }
                IgnoreTok::AnyAll => {
                    let mut k = si;
                    loop {
                        if go(tokens, text, ti + 1, k, memo) {
                            break true;
                        }
                        if k >= text.len() {
                            break false;
                        }
                        k += 1;
                    }
                }
                IgnoreTok::AnyDirs => {
                    if go(tokens, text, ti + 1, si, memo) {
                        true
                    } else {
                        let mut k = si + 1;
                        let mut ok = false;
                        while k <= text.len() {
                            if text[k - 1] == '/' && go(tokens, text, ti + 1, k, memo) {
                                ok = true;
                                break;
                            }
                            k += 1;
                        }
                        ok
                    }
                }
            }
        };
        memo[ti][si] = if res { 2 } else { 1 };
        res
    }
    let mut memo = vec![vec![0u8; text.len() + 1]; tokens.len() + 1];
    go(tokens, text, 0, 0, &mut memo)
}

fn ignore_matches_self(r: &IgnorePattern, text: &[char]) -> bool {
    if r.anchored {
        return glob_match(&r.tokens, text);
    }
    if glob_match(&r.tokens, text) {
        return true;
    }
    for i in 1..text.len() {
        if text[i - 1] == '/' && glob_match(&r.tokens, &text[i..]) {
            return true;
        }
    }
    false
}

fn ignore_matches_desc(r: &IgnorePattern, text: &[char]) -> bool {
    for i in 1..text.len() {
        if text[i] == '/' && ignore_matches_self(r, &text[..i]) {
            return true;
        }
    }
    false
}

fn ignored_by(patterns: &[IgnorePattern], rel: &str, is_dir: bool) -> bool {
    if patterns.is_empty() {
        return false;
    }
    let norm = rel.replace('\\', "/");
    let norm = norm.trim_start_matches('/');
    let text = lower_chars(norm);
    for r in patterns.iter().rev() {
        if ignore_matches_desc(r, &text) {
            return !r.negate;
        }
        if ignore_matches_self(r, &text) && (!r.dir_only || is_dir) {
            return !r.negate;
        }
    }
    false
}

/// libWatch 白名单：视频 / 图片会入库；`.nfo` 不入库但触发增量扫描（补一份 nfo 界面要刷新）
pub(crate) fn watch_accept_name(name: &str) -> bool {
    video_container(name).is_some()
        || image_mime_of(name).is_some()
        || name.to_ascii_lowercase().ends_with(".nfo")
}

fn video_container(name: &str) -> Option<String> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    if VIDEO_EXTS.contains(&ext.as_str()) {
        Some(ext)
    } else {
        None
    }
}

/// TS `imageTitleOf`：basename 去掉末尾 `\.[^.]+`（不 trim，点开头文件得到空串）。
fn image_title_of(rel: &str) -> String {
    let base = rel.rsplit('/').next().unwrap_or(rel);
    if let Some(idx) = base.rfind('.')
        && idx + 1 < base.len()
    {
        return base[..idx].to_string();
    }
    base.to_string()
}

fn title_of(rel: &str) -> String {
    let base = rel.rsplit('/').next().unwrap_or(rel);
    let without_ext = match base.rfind('.') {
        Some(idx) => &base[..idx],
        None => base,
    };
    let trimmed = without_ext.trim();
    if trimmed.is_empty() {
        base.to_string()
    } else {
        trimmed.to_string()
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

/// 对齐 `walk.ts#walkFiles`：显式栈 DFS（当前目录先出文件，子目录按 readdir 顺序入栈、
/// 后进先出弹出），到 limit 即停；与 TS 保持相同截断集合。
fn walk_video_files(
    root: &Path,
    rel_base: &str,
    out: &mut Vec<(String, PathBuf)>,
    limit: usize,
    depth: usize,
    patterns: &[IgnorePattern],
) {
    let mut stack: Vec<(PathBuf, String, usize)> =
        vec![(root.to_path_buf(), rel_base.to_string(), depth)];
    while let Some((cur_abs, cur_rel, cur_depth)) = stack.pop() {
        if out.len() >= limit {
            break;
        }
        let Ok(rd) = fs::read_dir(&cur_abs) else {
            continue;
        };
        for ent in rd.flatten() {
            if out.len() >= limit {
                break;
            }
            let Ok(ft) = ent.file_type() else {
                continue;
            };
            let name = ent.file_name().to_string_lossy().to_string();
            let rel = if cur_rel.is_empty() {
                name.clone()
            } else {
                format!("{cur_rel}/{name}")
            };
            if ft.is_dir() {
                if !is_ignored_dir_name(&name)
                    && !ignored_by(patterns, &rel, true)
                    && cur_depth < MAX_WALK_DEPTH
                {
                    stack.push((ent.path(), rel, cur_depth + 1));
                }
            } else if ft.is_file()
                && !is_ignored_file_name(&name)
                && video_container(&name).is_some()
                && !ignored_by(patterns, &rel, false)
            {
                out.push((rel, ent.path()));
            }
        }
    }
}

fn should_backfill_nfo(
    nfo_source: Option<&str>,
    nfo_mtime: Option<i64>,
    nfo_updated_at: Option<i64>,
    local_meta: bool,
) -> bool {
    let never_checked = nfo_source.is_none();
    let had_no_nfo = nfo_source == Some("none");
    let edited = nfo_mtime
        .map(|m| m > nfo_updated_at.unwrap_or(0))
        .unwrap_or(false);
    never_checked || (had_no_nfo && local_meta) || edited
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
    hdr_meta_v: Option<i64>,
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
    search_pinyin: String,
    series: Option<String>,
    season: Option<i32>,
    episode: Option<i32>,
    code: Option<String>,
    uncensored: i32,
    chinese_sub: i32,
}

/// `scan.ts#applyNfo` 的 NFO 字段落库：强来源 nfo 时 source/updated_at 固定写；
/// 磁盘 NFO mtime 晚于上次入库时间则覆盖，否则仅补空位（coalesce）。
fn apply_nfo(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
    ing: &NfoIngest,
    now: i64,
) -> rusqlite::Result<usize> {
    let meta = &ing.meta;
    let nfo_mtime = ing.mtime_sec;
    let strong = if ing.source_nfo { 1i64 } else { 0i64 };
    let source = if ing.source_nfo { "nfo" } else { "none" };
    let genres = nfo_json_list(&meta.genres);
    let regions = nfo_json_list(&meta.regions);
    let actors = nfo_json_list(&meta.actors);
    let directors = nfo_json_list(&meta.directors);
    let affected = tx.execute(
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
    if meta.title.is_some() || meta.original_title.is_some() {
        // `nfo-ingest.ts#refreshSearchPinyin`：NFO 标题变化后按 DB 现值的名称/标题/剧集/番号重算搜索拼音。
        let row = tx
            .query_row(
                "select nfo_name, nfo_original_name, title, series, code from video_items where id = ?1",
                [id],
                |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    ))
                },
            )
            .ok();
        if let Some((n, o, t, s, c)) = row {
            let key = pinyin_key(&[
                n.as_deref(),
                o.as_deref(),
                t.as_deref(),
                s.as_deref(),
                c.as_deref(),
            ]);
            tx.execute(
                "update video_items set search_pinyin = ?1 where id = ?2",
                rusqlite::params![key, id],
            )?;
        }
    }
    if meta.actors.iter().any(|n| !n.trim().is_empty()) {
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
    Ok(affected)
}

pub(crate) struct ScanSummary {
    pub videos: i64,
    pub images: i64,
    pub added: i64,
    pub updated: i64,
    pub skipped: i64,
    pub probed: i64,
    pub nfo_filled: i64,
    pub missing: i64,
    pub pruned: i64,
    pub errors: Vec<String>,
}

fn digits_at(b: &[u8], i: usize, n: usize) -> Option<u32> {
    if i + n > b.len() {
        return None;
    }
    let mut v = 0u32;
    for &c in &b[i..i + n] {
        if !c.is_ascii_digit() {
            return None;
        }
        v = v * 10 + (c - b'0') as u32;
    }
    Some(v)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

#[cfg(windows)]
pub(crate) fn local_offset_seconds() -> i64 {
    #[repr(C)]
    struct SystemTime {
        w_year: u16,
        w_month: u16,
        w_day_of_week: u16,
        w_day: u16,
        w_hour: u16,
        w_minute: u16,
        w_second: u16,
        w_milliseconds: u16,
    }
    #[repr(C)]
    struct Tz {
        bias: i32,
        standard_name: [u16; 32],
        standard_date: SystemTime,
        standard_bias: i32,
        daylight_name: [u16; 32],
        daylight_date: SystemTime,
        daylight_bias: i32,
    }
    unsafe extern "system" {
        fn GetTimeZoneInformation(tz: *mut Tz) -> u32;
    }
    let mut tz: Tz = unsafe { std::mem::zeroed() };
    let r = unsafe { GetTimeZoneInformation(&mut tz) };
    let bias = match r {
        1 => tz.bias + tz.standard_bias,
        2 => tz.bias + tz.daylight_bias,
        _ => tz.bias,
    };
    -(bias as i64) * 60
}

#[cfg(not(windows))]
pub(crate) fn local_offset_seconds() -> i64 {
    0
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// `exif.ts#parseFileNameDate`：从文件名解析日期/时间并转为本地时区 epoch 秒。
fn parse_file_name_date(file: &str) -> Option<i64> {
    let base = file.rsplit(['/', '\\']).next().unwrap_or(file);
    let stem = match base.rfind('.') {
        Some(i) if i + 1 < base.len() => &base[..i],
        _ => base,
    };
    let b = stem.as_bytes();
    let mut i = 0usize;
    while i + 8 <= b.len() {
        if (b[i] == b'1' || b[i] == b'2')
            && (b[i + 1] == b'9' || b[i + 1] == b'0')
            && let Some(y) = digits_at(b, i, 4)
        {
            let mut j = i + 4;
            if matches!(b.get(j), Some(b'-' | b'_' | b'.')) {
                j += 1;
            }
            let Some(mo) = digits_at(b, j, 2) else {
                i += 1;
                continue;
            };
            j += 2;
            if matches!(b.get(j), Some(b'-' | b'_' | b'.')) {
                j += 1;
            }
            let Some(d) = digits_at(b, j, 2) else {
                i += 1;
                continue;
            };
            j += 2;
            let mut t = j;
            if matches!(b.get(t), Some(b'-' | b'_' | b' ' | b'T' | b'.')) {
                t += 1;
            }
            let hms = if let Some(h) = digits_at(b, t, 2) {
                let mut t2 = t + 2;
                if matches!(b.get(t2), Some(b'-' | b'_' | b'.' | b':')) {
                    t2 += 1;
                }
                if let Some(mi) = digits_at(b, t2, 2) {
                    let mut t3 = t2 + 2;
                    if matches!(b.get(t3), Some(b'-' | b'_' | b'.' | b':')) {
                        t3 += 1;
                    }
                    digits_at(b, t3, 2).map(|s| (h, mi, s))
                } else {
                    None
                }
            } else {
                None
            };
            let y = y as i64;
            let mo = mo as i64;
            let d = d as i64;
            if !(1..=12).contains(&mo) || d < 1 || d > days_in_month(y, mo) {
                return None;
            }
            let (h, mi, s) = match hms {
                Some((h, mi, s)) => {
                    let (h, mi, s) = (h as i64, mi as i64, s as i64);
                    if h > 23 || mi > 59 || s > 59 {
                        return None;
                    }
                    (h, mi, s)
                }
                None => (0, 0, 0),
            };
            let wall = days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + s;
            return Some(wall - local_offset_seconds());
        }
        i += 1;
    }
    None
}

fn be16(data: &[u8], off: usize) -> Option<u32> {
    if off + 2 > data.len() {
        return None;
    }
    Some(u16::from_be_bytes([data[off], data[off + 1]]) as u32)
}

fn tiff_u16(data: &[u8], off: usize, little: bool) -> Option<u32> {
    if off + 2 > data.len() {
        return None;
    }
    Some(if little {
        u16::from_le_bytes([data[off], data[off + 1]]) as u32
    } else {
        u16::from_be_bytes([data[off], data[off + 1]]) as u32
    })
}

fn tiff_u32(data: &[u8], off: usize, little: bool) -> Option<u32> {
    if off + 4 > data.len() {
        return None;
    }
    Some(if little {
        u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
    } else {
        u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
    })
}

fn parse_exif_date_str(raw: &[u8]) -> Option<i64> {
    if raw.len() < 19 {
        return None;
    }
    let s = &raw[..19];
    if s[4] != b':' || s[7] != b':' || s[10] != b' ' || s[13] != b':' || s[16] != b':' {
        return None;
    }
    let num = |off: usize, n: usize| -> Option<i64> {
        let mut v = 0i64;
        for &c in &s[off..off + n] {
            if !c.is_ascii_digit() {
                return None;
            }
            v = v * 10 + (c - b'0') as i64;
        }
        Some(v)
    };
    let y = num(0, 4)?;
    let mo = num(5, 2)?;
    let d = num(8, 2)?;
    let h = num(11, 2)?;
    let mi = num(14, 2)?;
    let sec = num(17, 2)?;
    if !(1..=12).contains(&mo) || d < 1 || d > days_in_month(y, mo) {
        return None;
    }
    if h > 23 || mi > 59 || sec > 59 {
        return None;
    }
    let wall = days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + sec;
    Some(wall - local_offset_seconds())
}

fn tiff_date_ascii(data: &[u8], tiff_start: usize, value_off: u32, count: u32) -> Option<i64> {
    if count < 19 {
        return None;
    }
    let off = tiff_start.checked_add(value_off as usize)?;
    let end = off.checked_add(19)?;
    if end > data.len() {
        return None;
    }
    parse_exif_date_str(&data[off..end])
}

fn parse_tiff_exif_datetime(data: &[u8], tiff_start: usize) -> Option<i64> {
    if tiff_start + 8 > data.len() {
        return None;
    }
    let little = match &data[tiff_start..tiff_start + 2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    if tiff_u16(data, tiff_start + 2, little)? != 42 {
        return None;
    }
    let ifd0 = tiff_u32(data, tiff_start + 4, little)? as usize;
    let count = tiff_u16(data, tiff_start + ifd0, little)? as usize;
    let base = tiff_start + ifd0 + 2;
    if base + count * 12 > data.len() {
        return None;
    }
    let mut exif_ifd: Option<usize> = None;
    let mut ifd0_date: Option<i64> = None;
    for i in 0..count {
        let e = base + i * 12;
        let tag = tiff_u16(data, e, little)? as u16;
        let typ = tiff_u16(data, e + 2, little)? as u16;
        let cnt = tiff_u32(data, e + 4, little)?;
        if tag == 0x8769 && typ == 4 && cnt == 1 {
            exif_ifd = tiff_u32(data, e + 8, little).map(|v| v as usize);
        } else if tag == 0x0132 && typ == 2 {
            let voff = tiff_u32(data, e + 8, little)?;
            ifd0_date = tiff_date_ascii(data, tiff_start, voff, cnt);
        }
    }
    if let Some(ptr) = exif_ifd {
        let off = tiff_start.checked_add(ptr)?;
        let ec = tiff_u16(data, off, little)? as usize;
        let eb = off + 2;
        if eb + ec * 12 <= data.len() {
            let mut digitized: Option<i64> = None;
            for i in 0..ec {
                let e = eb + i * 12;
                let tag = tiff_u16(data, e, little)? as u16;
                let typ = tiff_u16(data, e + 2, little)? as u16;
                let cnt = tiff_u32(data, e + 4, little)?;
                if typ != 2 {
                    continue;
                }
                let voff = tiff_u32(data, e + 8, little)?;
                if tag == 0x9003 {
                    if let Some(ts) = tiff_date_ascii(data, tiff_start, voff, cnt) {
                        return Some(ts);
                    }
                } else if tag == 0x9004 {
                    digitized = tiff_date_ascii(data, tiff_start, voff, cnt);
                }
            }
            if let Some(ts) = digitized {
                return Some(ts);
            }
        }
    }
    ifd0_date
}

fn jpeg_exif_taken_at(data: &[u8]) -> Option<i64> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return None;
    }
    let mut i = 2usize;
    while i + 4 <= data.len() {
        if data[i] != 0xFF {
            i += 1;
            continue;
        }
        while i < data.len() && data[i] == 0xFF {
            i += 1;
        }
        if i >= data.len() {
            break;
        }
        let marker = data[i];
        i += 1;
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            continue;
        }
        let len = be16(data, i)? as usize;
        if len < 2 || i + len > data.len() {
            break;
        }
        if marker == 0xE1 && len >= 8 && &data[i + 2..i + 8] == b"Exif\0\0" {
            let tiff_start = i + 8;
            if let Some(ts) = parse_tiff_exif_datetime(data, tiff_start) {
                return Some(ts);
            }
        }
        i += len;
    }
    None
}

fn webp_exif_taken_at(data: &[u8]) -> Option<i64> {
    if data.len() < 20 || &data[..4] != b"RIFF" || &data[8..12] != b"WEBP" {
        return None;
    }
    let mut i = 12usize;
    while i + 8 <= data.len() {
        let fourcc = &data[i..i + 4];
        let sz = u32::from_le_bytes([data[i + 4], data[i + 5], data[i + 6], data[i + 7]]) as usize;
        let start = i + 8;
        if start + sz > data.len() {
            break;
        }
        if fourcc == b"EXIF" {
            let d = &data[start..start + sz];
            let tiff_start = if d.len() >= 6 && &d[..6] == b"Exif\0\0" {
                6
            } else {
                0
            };
            if let Some(ts) = parse_tiff_exif_datetime(d, tiff_start) {
                return Some(ts);
            }
        }
        i = start + sz + (sz & 1);
    }
    None
}

fn png_exif_taken_at(data: &[u8]) -> Option<i64> {
    if data.len() < 20 || data[..8] != [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A] {
        return None;
    }
    let mut i = 8usize;
    while i + 12 <= data.len() {
        let len = u32::from_be_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]) as usize;
        if i + 12 + len > data.len() {
            break;
        }
        if &data[i + 4..i + 8] == b"eXIf"
            && len >= 8
            && let Some(ts) = parse_tiff_exif_datetime(&data[i + 8..i + 8 + len], 0)
        {
            return Some(ts);
        }
        i += 12 + len;
    }
    None
}

#[derive(Debug, Clone)]
struct BmffBox {
    kind: [u8; 4],
    payload_start: usize,
    payload_end: usize,
}

fn be16_at(d: &[u8], p: usize) -> Option<u16> {
    d.get(p..p + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn be32_at(d: &[u8], p: usize) -> Option<u32> {
    d.get(p..p + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_var_be(d: &[u8], p: &mut usize, size: usize) -> Option<u64> {
    if size == 0 {
        return Some(0);
    }
    if size > 8 || *p + size > d.len() {
        return None;
    }
    let mut v = 0u64;
    for b in &d[*p..*p + size] {
        v = (v << 8) | u64::from(*b);
    }
    *p += size;
    Some(v)
}

fn bmff_boxes(d: &[u8], mut p: usize, end: usize) -> Vec<BmffBox> {
    let end = end.min(d.len());
    let mut out = Vec::new();
    while p + 8 <= end {
        let Some(size32) = be32_at(d, p) else { break };
        let kind = [d[p + 4], d[p + 5], d[p + 6], d[p + 7]];
        let mut header = 8usize;
        let total = if size32 == 1 {
            let Some(large) = d.get(p + 8..p + 16).map(|b| {
                let mut a = [0u8; 8];
                a.copy_from_slice(b);
                u64::from_be_bytes(a)
            }) else {
                break;
            };
            header = 16;
            large as usize
        } else if size32 == 0 {
            end - p
        } else {
            size32 as usize
        };
        if total < header || p + total > end {
            break;
        }
        out.push(BmffBox {
            kind,
            payload_start: p + header,
            payload_end: p + total,
        });
        p += total;
    }
    out
}

fn heif_exif_item_ids(d: &[u8], start: usize, end: usize) -> Vec<u32> {
    let mut out = Vec::new();
    if start + 6 > end {
        return out;
    }
    let version = d[start];
    let mut q = start + 4;
    let count = if version == 0 {
        let Some(c) = be16_at(d, q) else { return out };
        q += 2;
        usize::from(c)
    } else {
        let Some(c) = be32_at(d, q) else { return out };
        q += 4;
        c as usize
    };
    let boxes = bmff_boxes(d, q, end);
    for (idx, b) in boxes.into_iter().enumerate() {
        if idx >= count.max(1) || &b.kind != b"infe" {
            continue;
        }
        let p = b.payload_start;
        if p + 8 > b.payload_end {
            continue;
        }
        let ver = d[p];
        let mut q = p + 4;
        let id = if ver >= 3 {
            let Some(v) = be32_at(d, q) else { continue };
            q += 4;
            v
        } else {
            let Some(v) = be16_at(d, q) else { continue };
            q += 2;
            u32::from(v)
        };
        if ver >= 2 {
            // item_protection_index (16) + item_type (32)
            q += 2;
            let item_type = d.get(q..q + 4);
            if item_type == Some(b"Exif") {
                out.push(id);
            }
        } else {
            // version 0/1：protection_index(16) + item_name(cstr) + content_type(cstr)
            q += 2;
            while q < b.payload_end && d[q] != 0 {
                q += 1;
            }
            q = q.saturating_add(1);
            let ct_start = q;
            while q < b.payload_end && d[q] != 0 {
                q += 1;
            }
            let ct = &d[ct_start.min(b.payload_end)..q.min(b.payload_end)];
            if ct.eq_ignore_ascii_case(b"Exif") {
                out.push(id);
            }
        }
    }
    out
}

#[derive(Debug, Clone)]
struct IlocItem {
    method: u8,
    base_offset: u64,
    extents: Vec<(u64, u64)>,
}

fn heif_iloc_items(d: &[u8], start: usize, end: usize) -> Vec<(u32, IlocItem)> {
    let mut out = Vec::new();
    if start + 8 > end {
        return out;
    }
    let version = d[start];
    let mut q = start + 4;
    let offset_size = usize::from(d[q] >> 4);
    let length_size = usize::from(d[q] & 0x0f);
    let base_offset_size = usize::from(d[q + 1] >> 4);
    let index_size = if version == 1 || version == 2 {
        usize::from(d[q + 1] & 0x0f)
    } else {
        0
    };
    q += 2;
    let count = if version < 2 {
        let Some(c) = be16_at(d, q) else { return out };
        q += 2;
        usize::from(c)
    } else {
        let Some(c) = be32_at(d, q) else { return out };
        q += 4;
        c as usize
    };
    for _ in 0..count {
        if q >= end {
            break;
        }
        let item_id = if version < 2 {
            let Some(v) = be16_at(d, q) else { break };
            q += 2;
            u32::from(v)
        } else {
            let Some(v) = be32_at(d, q) else { break };
            q += 4;
            v
        };
        let mut method = 0u8;
        if version == 1 || version == 2 {
            let Some(v) = be16_at(d, q) else { break };
            q += 2;
            method = (v & 0x0f) as u8;
        }
        if q + 2 > end {
            break;
        }
        q += 2; // data_reference_index
        let Some(base_offset) = read_var_be(d, &mut q, base_offset_size) else {
            break;
        };
        let Some(extent_count) = be16_at(d, q) else {
            break;
        };
        q += 2;
        let mut extents = Vec::new();
        let mut ok = true;
        for _ in 0..extent_count {
            if version == 1 || version == 2 {
                if q + index_size > end {
                    ok = false;
                    break;
                }
                q += index_size;
            }
            let Some(off) = read_var_be(d, &mut q, offset_size) else {
                ok = false;
                break;
            };
            let Some(len) = read_var_be(d, &mut q, length_size) else {
                ok = false;
                break;
            };
            extents.push((off, len));
        }
        if !ok {
            break;
        }
        out.push((
            item_id,
            IlocItem {
                method,
                base_offset,
                extents,
            },
        ));
    }
    out
}

/// 按 ISO BMFF `meta / iinf(infe Exif) / iloc` 读取 HEIF/AVIF 的 Exif 项并解析拍摄时间。
fn heif_meta_exif_taken_at(data: &[u8]) -> Option<i64> {
    let top = bmff_boxes(data, 0, data.len());
    let meta = top.iter().find(|b| &b.kind == b"meta")?;
    if meta.payload_start + 4 > meta.payload_end {
        return None;
    }
    let children = bmff_boxes(data, meta.payload_start + 4, meta.payload_end);
    let iinf = children.iter().find(|b| &b.kind == b"iinf")?;
    let iloc = children.iter().find(|b| &b.kind == b"iloc")?;
    let idat = children.iter().find(|b| &b.kind == b"idat");
    let ids = heif_exif_item_ids(data, iinf.payload_start, iinf.payload_end);
    if ids.is_empty() {
        return None;
    }
    let items = heif_iloc_items(data, iloc.payload_start, iloc.payload_end);
    for (id, item) in items {
        if !ids.contains(&id) {
            continue;
        }
        let base = match item.method {
            0 => 0usize,
            1 => idat?.payload_start,
            _ => continue,
        };
        if item.extents.is_empty() {
            continue;
        }
        let mut item_data: Vec<u8> = Vec::new();
        let mut ok = true;
        for (off, len) in &item.extents {
            let Ok(start) = usize::try_from(base as u64 + item.base_offset + *off) else {
                ok = false;
                break;
            };
            let Ok(length) = usize::try_from(*len) else {
                ok = false;
                break;
            };
            if start > data.len() || start.saturating_add(length) > data.len() {
                ok = false;
                break;
            }
            item_data.extend_from_slice(&data[start..start + length]);
        }
        if !ok || item_data.len() < 8 {
            continue;
        }
        if let Some(off4) = be32_at(&item_data, 0) {
            let tiff_pos = 4usize.saturating_add(off4 as usize);
            if let Some(rest) = item_data.get(tiff_pos..)
                && rest.len() >= 8
                && (&rest[..4] == b"II*\0" || &rest[..4] == b"MM\0*")
                && let Some(ts) = parse_tiff_exif_datetime(rest, 0)
            {
                return Some(ts);
            }
        }
        if item_data.len() >= 8
            && (&item_data[4..8] == b"II*\0" || &item_data[4..8] == b"MM\0*")
            && let Some(ts) = parse_tiff_exif_datetime(&item_data[4..], 0)
        {
            return Some(ts);
        }
    }
    None
}

/// HEIF/AVIF 的 EXIF 优先按 meta/iinf/iloc 解析；若文件结构非标准则回退为扫描文件前
/// 8MB 查找 `Exif\0\0` 标记且紧跟 TIFF 头的近似路径。
fn scan_tiff_exif_taken_at(data: &[u8]) -> Option<i64> {
    if let Some(ts) = heif_meta_exif_taken_at(data) {
        return Some(ts);
    }
    const MARK: &[u8] = b"Exif\0\0";
    let limit = data.len().min(8 * 1024 * 1024);
    if limit < MARK.len() + 8 {
        return None;
    }
    let mut i = 0;
    while i + MARK.len() + 8 <= limit {
        if &data[i..i + MARK.len()] == MARK {
            let p = i + MARK.len();
            if (&data[p..p + 4] == b"II*\0" || &data[p..p + 4] == b"MM\0*")
                && let Some(ts) = parse_tiff_exif_datetime(&data[p..], 0)
            {
                return Some(ts);
            }
        }
        i += 1;
    }
    None
}

fn image_taken_at(abs: &str, rel: &str) -> Option<i64> {
    if let Ok(data) = fs::read(abs) {
        if image_mime_of(rel) == Some("image/tiff")
            && let Some(ts) = parse_tiff_exif_datetime(&data, 0)
        {
            return Some(ts);
        }
        if image_mime_of(rel) == Some("image/png")
            && let Some(ts) = png_exif_taken_at(&data)
        {
            return Some(ts);
        }
        if image_mime_of(rel) == Some("image/webp")
            && let Some(ts) = webp_exif_taken_at(&data)
        {
            return Some(ts);
        }
        if matches!(
            image_mime_of(rel),
            Some("image/heic" | "image/heif" | "image/avif")
        ) && let Some(ts) = scan_tiff_exif_taken_at(&data)
        {
            return Some(ts);
        }
        if let Some(ts) = jpeg_exif_taken_at(&data) {
            return Some(ts);
        }
    }
    parse_file_name_date(rel)
}

struct ImageWriteRow {
    id: String,
    library_id: String,
    full_rel: String,
    dir_path: String,
    title: String,
    natural_name: String,
    filename_fl: String,
    size: i64,
    mtime: i64,
    taken_at: Option<i64>,
    width: Option<i64>,
    height: Option<i64>,
    mime: String,
    now: i64,
}

fn hdr_meta_stale(version: Option<i64>) -> bool {
    version.unwrap_or(0) < 1
}

fn wants_video_scan(lib_type: &str) -> bool {
    lib_type != "image"
}

fn wants_image_scan(lib_type: &str) -> bool {
    matches!(lib_type, "image" | "mixed")
}

fn image_mime_of(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())?;
    Some(match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "avif" => "image/avif",
        _ => return None,
    })
}

fn walk_image_files(
    root: &Path,
    rel_base: &str,
    out: &mut Vec<(String, PathBuf)>,
    limit: usize,
    depth: usize,
    patterns: &[IgnorePattern],
) {
    // 同 walkFiles：readdir 原序 + 显式栈 LIFO，与 walk_video_files / TS 截断口径一致
    let mut stack: Vec<(PathBuf, String, usize)> =
        vec![(root.to_path_buf(), rel_base.to_string(), depth)];
    while let Some((cur_abs, cur_rel, cur_depth)) = stack.pop() {
        if out.len() >= limit {
            break;
        }
        let Ok(rd) = fs::read_dir(&cur_abs) else {
            continue;
        };
        for ent in rd.flatten() {
            if out.len() >= limit {
                break;
            }
            let Ok(ft) = ent.file_type() else {
                continue;
            };
            let name = ent.file_name().to_string_lossy().to_string();
            let rel = if cur_rel.is_empty() {
                name.clone()
            } else {
                format!("{cur_rel}/{name}")
            };
            if ft.is_dir() {
                if !is_ignored_dir_name(&name)
                    && !ignored_by(patterns, &rel, true)
                    && cur_depth < MAX_WALK_DEPTH
                {
                    stack.push((ent.path(), rel, cur_depth + 1));
                }
            } else if ft.is_file()
                && !is_ignored_file_name(&name)
                && image_mime_of(&name).is_some()
                && !ignored_by(patterns, &rel, false)
            {
                out.push((rel, ent.path()));
            }
        }
    }
}

fn natural_key_of(title: &str) -> String {
    let lower = title.to_lowercase();
    let mut out = String::new();
    let mut digits = String::new();
    for ch in lower.chars() {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else {
            if !digits.is_empty() {
                out.push_str(&format!("{digits:0>6}"));
                digits.clear();
            }
            out.push(ch);
        }
    }
    if !digits.is_empty() {
        out.push_str(&format!("{digits:0>6}"));
    }
    out
}

fn first_letter_of(title: &str) -> String {
    match title.trim().chars().next() {
        Some(ch) if ch.is_ascii_alphabetic() => ch.to_ascii_uppercase().to_string(),
        _ => "#".to_string(),
    }
}

fn jpeg_sof_dims(data: &[u8]) -> (Option<i64>, Option<i64>) {
    let mut i = 2usize;
    while i + 3 < data.len() {
        if data[i] != 0xFF {
            i += 1;
            continue;
        }
        while i < data.len() && data[i] == 0xFF {
            i += 1;
        }
        if i >= data.len() {
            break;
        }
        let marker = data[i];
        i += 1;
        if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            continue;
        }
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if i + 1 >= data.len() {
            break;
        }
        let len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
        if len < 2 || i + len > data.len() {
            break;
        }
        if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) && len >= 7 {
            let h = u16::from_be_bytes([data[i + 3], data[i + 4]]) as i64;
            let w = u16::from_be_bytes([data[i + 5], data[i + 6]]) as i64;
            return (Some(w), Some(h));
        }
        i += len;
    }
    (None, None)
}

fn tiff_dimensions(data: &[u8]) -> Option<(i64, i64)> {
    if data.len() < 8 {
        return None;
    }
    let little = match &data[..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let magic = if little {
        u16::from_le_bytes([data[2], data[3]]) as u32
    } else {
        u16::from_be_bytes([data[2], data[3]]) as u32
    };
    if magic != 42 {
        return None;
    }
    let ifd = if little {
        u32::from_le_bytes([data[4], data[5], data[6], data[7]]) as usize
    } else {
        u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize
    };
    if ifd + 2 > data.len() {
        return None;
    }
    let count = if little {
        u16::from_le_bytes([data[ifd], data[ifd + 1]]) as usize
    } else {
        u16::from_be_bytes([data[ifd], data[ifd + 1]]) as usize
    };
    let base = ifd + 2;
    if base + count * 12 > data.len() {
        return None;
    }
    let mut w: Option<i64> = None;
    let mut h: Option<i64> = None;
    for i in 0..count {
        let e = base + i * 12;
        let tag = if little {
            u16::from_le_bytes([data[e], data[e + 1]])
        } else {
            u16::from_be_bytes([data[e], data[e + 1]])
        };
        let typ = if little {
            u16::from_le_bytes([data[e + 2], data[e + 3]])
        } else {
            u16::from_be_bytes([data[e + 2], data[e + 3]])
        };
        if tag != 0x0100 && tag != 0x0101 {
            continue;
        }
        let v = if typ == 3 {
            if little {
                u16::from_le_bytes([data[e + 8], data[e + 9]]) as i64
            } else {
                u16::from_be_bytes([data[e + 8], data[e + 9]]) as i64
            }
        } else if typ == 4 {
            if little {
                u32::from_le_bytes([data[e + 8], data[e + 9], data[e + 10], data[e + 11]]) as i64
            } else {
                u32::from_be_bytes([data[e + 8], data[e + 9], data[e + 10], data[e + 11]]) as i64
            }
        } else {
            continue;
        };
        if tag == 0x0100 {
            w = Some(v);
        } else {
            h = Some(v);
        }
    }
    match (w, h) {
        (Some(w), Some(h)) if w > 0 && h > 0 => Some((w, h)),
        _ => None,
    }
}

fn heif_dimensions(data: &[u8]) -> Option<(i64, i64)> {
    if data.len() < 16 || &data[4..8] != b"ftyp" {
        return None;
    }
    let mut i = 8usize;
    while i + 16 <= data.len() {
        if &data[i..i + 4] == b"ispe" {
            let w =
                u32::from_be_bytes([data[i + 8], data[i + 9], data[i + 10], data[i + 11]]) as i64;
            let h =
                u32::from_be_bytes([data[i + 12], data[i + 13], data[i + 14], data[i + 15]]) as i64;
            if w > 0 && h > 0 {
                return Some((w, h));
            }
        }
        i += 1;
    }
    None
}

fn webp_dimensions(data: &[u8]) -> Option<(i64, i64)> {
    if data.len() < 30 || &data[..4] != b"RIFF" || &data[8..12] != b"WEBP" {
        return None;
    }
    match &data[12..16] {
        b"VP8X" => {
            let w = 1 + (data[24] as i64 | (data[25] as i64) << 8 | (data[26] as i64) << 16);
            let h = 1 + (data[27] as i64 | (data[28] as i64) << 8 | (data[29] as i64) << 16);
            Some((w, h))
        }
        b"VP8 " if data.len() >= 30 && data[23..26] == [0x9D, 0x01, 0x2A] => {
            let w = (u16::from_le_bytes([data[26], data[27]]) & 0x3FFF) as i64;
            let h = (u16::from_le_bytes([data[28], data[29]]) & 0x3FFF) as i64;
            Some((w, h))
        }
        b"VP8L" if data.len() >= 25 && data[20] == 0x2F => {
            let bits = u32::from_le_bytes([data[21], data[22], data[23], data[24]]);
            let w = (bits & 0x3FFF) as i64 + 1;
            let h = ((bits >> 14) & 0x3FFF) as i64 + 1;
            Some((w, h))
        }
        _ => None,
    }
}

fn image_dimensions(abs: &str) -> (Option<i64>, Option<i64>) {
    let Ok(data) = fs::read(abs) else {
        return (None, None);
    };
    if data.len() >= 24 && data[..8] == [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A] {
        let w = u32::from_be_bytes([data[16], data[17], data[18], data[19]]) as i64;
        let h = u32::from_be_bytes([data[20], data[21], data[22], data[23]]) as i64;
        return (Some(w), Some(h));
    }
    if data.len() >= 10 && (&data[..6] == b"GIF87a" || &data[..6] == b"GIF89a") {
        let w = u16::from_le_bytes([data[6], data[7]]) as i64;
        let h = u16::from_le_bytes([data[8], data[9]]) as i64;
        return (Some(w), Some(h));
    }
    if data.len() >= 4 && data[0] == 0xFF && data[1] == 0xD8 {
        return jpeg_sof_dims(&data);
    }
    if let Some((w, h)) = webp_dimensions(&data) {
        return (Some(w), Some(h));
    }
    if data.len() >= 26 && &data[..2] == b"BM" {
        let w = i32::from_le_bytes([data[18], data[19], data[20], data[21]]).unsigned_abs() as i64;
        let h = i32::from_le_bytes([data[22], data[23], data[24], data[25]]).unsigned_abs() as i64;
        return (Some(w), Some(h));
    }
    if let Some((w, h)) = tiff_dimensions(&data) {
        return (Some(w), Some(h));
    }
    if let Some((w, h)) = heif_dimensions(&data) {
        return (Some(w), Some(h));
    }
    (None, None)
}

struct VideoProbePending {
    rel_inside: String,
    abs: PathBuf,
    id: String,
    full_rel: String,
    title: String,
    container: String,
    size: i64,
    mtime: i64,
}

fn source_rel_prefix(root: &str) -> String {
    format!("{}/", root.trim_end_matches('/'))
}

/// TS `fullRel = `${rootKey}/${rel}``，rootKey = root_path.replace(/\/+$/, '')。
fn full_rel_of(root: &str, rel_inside: &str) -> String {
    format!("{}/{}", root.trim_end_matches('/'), rel_inside)
}

fn empty_scan_summary() -> ScanSummary {
    ScanSummary {
        videos: 0,
        images: 0,
        added: 0,
        updated: 0,
        skipped: 0,
        probed: 0,
        nfo_filled: 0,
        missing: 0,
        pruned: 0,
        errors: Vec::new(),
    }
}

fn merge_scan_summary(acc: &mut ScanSummary, part: ScanSummary) {
    acc.videos += part.videos;
    acc.images += part.images;
    acc.added += part.added;
    acc.updated += part.updated;
    acc.skipped += part.skipped;
    acc.probed += part.probed;
    acc.nfo_filled += part.nfo_filled;
    acc.missing += part.missing;
    acc.pruned += part.pruned;
    acc.errors.extend(part.errors);
}

async fn persist_smb_probe_status(
    state: &std::sync::Arc<colanas_http::state::KernelState>,
    src: &SourceRow,
    lib: &LibraryRow,
    status: i64,
    checked_at: i64,
) {
    let sid = src.id.clone();
    let lid = lib.id.clone();
    let is_primary = src.root_path == lib.root_path;
    let _ = state
        .db
        .write(move |tx| {
            if !sid.is_empty() {
                tx.execute(
                    "update video_library_sources set online_state = ?1, online_checked_at = ?2 \
                     where id = ?3",
                    rusqlite::params![status, checked_at, sid],
                )?;
            }
            if is_primary {
                tx.execute(
                    "update video_libraries set online_state = ?1, online_checked_at = ?2 \
                     where id = ?3",
                    rusqlite::params![status, checked_at, lid],
                )?;
            }
            Ok(())
        })
        .await;
}

pub(crate) async fn scan_library_basic(
    state: &std::sync::Arc<colanas_http::state::KernelState>,
    lib: &LibraryRow,
    limit: i64,
    prune: bool,
) -> ScanSummary {
    scan_library_basic_for_source(state, lib, None, None, limit, prune).await
}

/// 同 `scan_library_basic`，但 `source_root` 非空时只扫该来源（libWatch 多来源按来源订阅）；
/// `sub_dir` 非空时只扫该来源下的相对目录（POSIX 分隔符，文件监控增量触发；不 prune）。
pub(crate) async fn scan_library_basic_for_source(
    state: &std::sync::Arc<colanas_http::state::KernelState>,
    lib: &LibraryRow,
    source_root: Option<&str>,
    sub_dir: Option<&str>,
    limit: i64,
    prune: bool,
) -> ScanSummary {
    let lib_owned = lib.clone();
    let sources: Vec<SourceRow> = state
        .db
        .read(move |conn| Ok(effective_sources(conn, &lib_owned)?))
        .await
        .unwrap_or_default();
    let mut targets: Vec<SourceRow> = if sources.is_empty() {
        vec![fallback_source(lib)]
    } else {
        sources
    };
    if let Some(want) = source_root {
        let norm = |s: &str| {
            s.replace('\\', "/")
                .trim_end_matches('/')
                .to_ascii_lowercase()
        };
        let w = norm(want);
        targets.retain(|t| norm(&t.root_path) == w);
    }
    let mut acc = empty_scan_summary();
    for src in targets {
        let root = src.root_path.clone();
        let is_smb = unc_path_of(&src).is_some();
        if is_absolute_input(Some(&root)) {
            register_extra_root(&absolute_input(&root));
        }
        if let Some(unc) = unc_path_of(&src) {
            if let Some(host) = parse_unc_host(&unc) {
                let online = probe_smb_with(&host, Duration::from_millis(1000), 0).await;
                let checked_at = now_secs();
                persist_smb_probe_status(state, &src, lib, online, checked_at).await;
                if online == ONLINE_NO {
                    continue;
                }
            }
            let pass = open_smb_password(src.smb_password_enc.as_deref());
            let _ = ensure_smb_session(&root, src.smb_user.as_deref(), &pass).await;
            let access_ok = resolve_any_path(&files_root(), Some(&root))
                .ok()
                .map(|p| fs::metadata(&p).is_ok())
                .unwrap_or(false);
            if !access_ok {
                let checked_at = now_secs();
                persist_smb_probe_status(state, &src, lib, ONLINE_NO, checked_at).await;
                acc.errors.push(format!("{root}: path not found"));
                continue;
            }
        }
        let mut one = lib.clone();
        one.root_path = root;
        let part = scan_library_one(state, &one, limit, prune, sub_dir, is_smb).await;
        if is_smb && !part.errors.is_empty() {
            let checked_at = now_secs();
            persist_smb_probe_status(state, &src, lib, ONLINE_NO, checked_at).await;
        }
        merge_scan_summary(&mut acc, part);
    }
    acc
}

async fn scan_library_one(
    state: &std::sync::Arc<colanas_http::state::KernelState>,
    lib: &LibraryRow,
    limit: i64,
    prune: bool,
    sub_dir: Option<&str>,
    is_smb: bool,
) -> ScanSummary {
    let mut sum = ScanSummary {
        videos: 0,
        images: 0,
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
    let sub_prefix = sub_dir
        .map(|s| s.replace('\\', "/").trim_matches('/').to_string())
        .filter(|s| !s.is_empty());
    let prune_missing = prune && sub_prefix.is_none();
    // 监控报告的是「某个子目录被删了」：目录已不存在时按目录前缀清掉索引行（仅本地来源，
    // 远程盘断开不能误删；对齐 TS scanVideoLibrary 的 pruneVideoFolders 分支）。
    let base_root = if let Some(prefix) = &sub_prefix {
        let resolved = resolve_any_path(&abs_str, Some(prefix))
            .map(PathBuf::from)
            .unwrap_or_else(|_| root.join(prefix));
        if !resolved.exists() {
            if !is_smb {
                let folder_rel = full_rel_of(&lib.root_path, prefix);
                let lib_id = lib.id.clone();
                let n = state
                    .db
                    .write(move |tx| Ok(prune_video_folder(tx, &lib_id, &folder_rel)?))
                    .await
                    .unwrap_or(0);
                sum.pruned = n;
                sum.missing = n;
            }
            return sum;
        }
        resolved
    } else {
        root.clone()
    };
    let walk_base = sub_prefix.as_deref().unwrap_or("");
    let max_files = usize::try_from(limit.clamp(1, 200000)).unwrap_or(200000);
    let lib_type = crate::video::image_scope::lib_type_of(lib);
    let wants_video = wants_video_scan(&lib_type);
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    if wants_video {
        let walk_root = base_root.clone();
        let walk_prefix = walk_base.to_string();
        files = tokio::task::spawn_blocking(move || {
            let ignore_patterns = load_ignore_patterns(&walk_root);
            let mut out = Vec::new();
            walk_video_files(
                &walk_root,
                &walk_prefix,
                &mut out,
                max_files,
                0,
                &ignore_patterns,
            );
            out
        })
        .await
        .unwrap_or_default();
    }
    let source_prefix = source_rel_prefix(&lib.root_path);
    // 子目录增量扫叠加 prefix，避免把整个来源几千行都拉进内存（对齐 TS rowPrefix）。
    let row_prefix = if let Some(prefix) = &sub_prefix {
        format!("{source_prefix}{prefix}/")
    } else {
        source_prefix.clone()
    };
    let existing: HashMap<String, ExistingVal> = if wants_video {
        state
            .db
            .read({
                let lib_id = lib.id.clone();
                let prefix = row_prefix.clone();
                move |conn| {
                    let mut stmt = conn.prepare(
                        "select id, rel_path, size, mtime, nfo_updated_at, nfo_source, hdr_meta_v from video_items where library_id = ?1 and media_type = 'video' and substr(rel_path, 1, length(?2)) = ?2",
                    )?;
                    let mut rs = stmt.query([&lib_id, &prefix])?;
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
                                hdr_meta_v: r.get(6)?,
                            },
                        );
                    }
                    Ok(out)
                }
            })
            .await
            .unwrap_or_default()
    } else {
        HashMap::new()
    };
    let now = now_secs();
    let mut seen: HashSet<String> = HashSet::new();
    let mut writes: Vec<WriteRow> = Vec::new();
    let mut pending: Vec<VideoProbePending> = Vec::new();
    let mut backfills: Vec<(String, NfoIngest, i64)> = Vec::new();
    for (rel_inside, abs) in &files {
        let full_rel = full_rel_of(&lib.root_path, rel_inside);
        let Ok(meta) = fs::metadata(abs) else {
            continue;
        };
        seen.insert(full_rel.clone());
        let size = meta.len() as i64;
        let mtime = mtime_ms_of(&meta);
        let same_file = existing
            .get(&full_rel)
            .is_some_and(|p| p.size == Some(size) && p.mtime == Some(mtime));
        let stale_hdr = existing
            .get(&full_rel)
            .is_some_and(|p| hdr_meta_stale(p.hdr_meta_v));
        if same_file
            && !stale_hdr
            && let Some(prev) = existing.get(&full_rel)
        {
            sum.skipped += 1;
            let abs_s = abs.to_string_lossy();
            let nfo_mtime = nfo_mtime_secs(&abs_s);
            let local_meta = find_nfo_file(&abs_s).is_some() || find_local_poster(&abs_s).is_some();
            if should_backfill_nfo(
                prev.nfo_source.as_deref(),
                nfo_mtime,
                prev.nfo_updated_at,
                local_meta,
            ) {
                let ing = ingest_nfo_file(&abs_s).unwrap_or_else(|| NfoIngest {
                    meta: crate::video::nfo_ingest::NfoMeta::default(),
                    mtime_sec: 0,
                    source_nfo: false,
                });
                backfills.push((prev.id.clone(), ing, now));
            }
            continue;
        }
        if existing.contains_key(&full_rel) {
            if !same_file {
                sum.updated += 1;
            }
        } else {
            sum.added += 1;
        }
        let id = existing
            .get(&full_rel)
            .map(|v| v.id.clone())
            .unwrap_or_else(|| item_id_of(&lib.id, &full_rel));
        let container = video_container(rel_inside).unwrap_or_default();
        pending.push(VideoProbePending {
            rel_inside: rel_inside.clone(),
            abs: abs.clone(),
            id,
            full_rel: full_rel.clone(),
            title: title_of(rel_inside),
            container,
            size,
            mtime,
        });
    }
    // TS collect：result.videos = needs.length + videoExisting.size（needs 为新/变化/旧口径重探数）。
    sum.videos = pending.len() as i64 + existing.len() as i64;
    // 与 TS worker 池口径一致：每批 4 个并发执行 ffprobe（NFO 同步读），再顺序组装写库行。
    for chunk in pending.chunks(4) {
        let futs = chunk.iter().map(|p| {
            let abs = p.abs.clone();
            async move {
                let abs_s = abs.to_string_lossy().to_string();
                let probe = probe_video_meta(&abs_s).await;
                let nfo = ingest_nfo_file(&abs_s);
                (probe, nfo)
            }
        });
        let results = futures_util::future::join_all(futs).await;
        for (p, (probe, nfo)) in chunk.iter().zip(results) {
            let ep = parse_episode(&p.rel_inside);
            let jp_meta = if lib_type == "jp_movie" {
                jp_meta_of(
                    &p.rel_inside,
                    &[
                        nfo.as_ref().and_then(|i| i.meta.title.as_deref()),
                        nfo.as_ref().and_then(|i| i.meta.original_title.as_deref()),
                    ],
                )
            } else {
                JpMeta {
                    code: None,
                    uncensored: 0,
                    chinese_sub: 0,
                }
            };
            let search_pinyin = pinyin_key(&[
                nfo.as_ref().and_then(|i| i.meta.title.as_deref()),
                nfo.as_ref().and_then(|i| i.meta.original_title.as_deref()),
                Some(p.title.as_str()),
                ep.series.as_deref(),
                jp_meta.code.as_deref(),
            ]);
            if probe.duration_ms.is_some() {
                sum.probed += 1;
            }
            writes.push(WriteRow {
                id: p.id.clone(),
                library_id: lib.id.clone(),
                full_rel: p.full_rel.clone(),
                dir_path: dir_path_of(&p.full_rel),
                title: p.title.clone(),
                container: p.container.clone(),
                size: p.size,
                mtime: p.mtime,
                now,
                probe,
                nfo,
                search_pinyin,
                series: ep.series,
                season: ep.season,
                episode: ep.episode,
                code: jp_meta.code,
                uncensored: jp_meta.uncensored,
                chinese_sub: jp_meta.chinese_sub,
            });
        }
    }
    if !writes.is_empty() {
        let res = state
            .db
            .write(move |tx| {
                for w in &writes {
                    tx.execute(
                        "insert into video_items (id, library_id, rel_path, dir_path, title, container, size, mtime, created_at, media_type, duration, width, height, video_codec, audio_codec, has_subtitle, is_4k, search_pinyin, series, season, episode, code, uncensored, chinese_sub, hdr10, hdr10plus, hlg, dolby_vision, dolby_atmos, hdr_meta_v) \
                         values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'video', ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, 1) \
                         on conflict(library_id, rel_path) do update set \
                          dir_path = excluded.dir_path, title = excluded.title, container = excluded.container, \
                          media_type = excluded.media_type, size = excluded.size, mtime = excluded.mtime, duration = excluded.duration, width = excluded.width, \
                          height = excluded.height, video_codec = excluded.video_codec, audio_codec = excluded.audio_codec, \
                          has_subtitle = excluded.has_subtitle, is_4k = excluded.is_4k, search_pinyin = excluded.search_pinyin, series = excluded.series, season = excluded.season, episode = excluded.episode, code = excluded.code, uncensored = excluded.uncensored, chinese_sub = excluded.chinese_sub, hdr10 = excluded.hdr10, hdr10plus = excluded.hdr10plus, hlg = excluded.hlg, dolby_vision = excluded.dolby_vision, dolby_atmos = excluded.dolby_atmos, hdr_meta_v = 1",
                        rusqlite::params![
                            w.id, w.library_id, w.full_rel, w.dir_path, w.title, w.container, w.size, w.mtime, w.now,
                            w.probe.duration_ms, w.probe.width, w.probe.height, w.probe.video_codec, w.probe.audio_codec,
                            if w.probe.has_subtitle { 1 } else { 0 }, if w.probe.is_4k { 1 } else { 0 },
                            w.search_pinyin, w.series, w.season, w.episode, w.code, w.uncensored, w.chinese_sub,
                            if w.probe.hdr10 { 1 } else { 0 }, if w.probe.hdr10plus { 1 } else { 0 },
                            if w.probe.hlg { 1 } else { 0 }, if w.probe.dolby_vision { 1 } else { 0 },
                            if w.probe.dolby_atmos { 1 } else { 0 }
                        ],
                    )?;
                    let empty_ing = NfoIngest {
                        meta: crate::video::nfo_ingest::NfoMeta::default(),
                        mtime_sec: 0,
                        source_nfo: false,
                    };
                    let ing = w.nfo.as_ref().unwrap_or(&empty_ing);
                    apply_nfo(tx, &w.id, ing, w.now)?;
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
                let mut filled = 0usize;
                for (id, ing, now) in &backfills {
                    filled += apply_nfo(tx, id, ing, *now)?;
                }
                Ok(filled)
            })
            .await;
        match res {
            Ok(n) => sum.nfo_filled += n as i64,
            Err(e) => sum
                .errors
                .push(format!("{}: nfo backfill failed: {e}", lib.root_path)),
        }
    }
    if prune_missing {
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
                .write(move |tx| Ok(prune_video_missing(tx, &lib_id, &missing)?))
                .await;
            match res {
                Ok(n) => sum.pruned = n,
                Err(e) => sum
                    .errors
                    .push(format!("{}: prune failed: {e}", lib.root_path)),
            }
        }
    }
    if wants_image_scan(&lib_type) {
        let walk_root = base_root.clone();
        let walk_prefix = walk_base.to_string();
        let image_files: Vec<(String, PathBuf)> = tokio::task::spawn_blocking(move || {
            let ignore_patterns = load_ignore_patterns(&walk_root);
            let mut out = Vec::new();
            walk_image_files(
                &walk_root,
                &walk_prefix,
                &mut out,
                max_files,
                0,
                &ignore_patterns,
            );
            out
        })
        .await
        .unwrap_or_default();
        let image_existing: HashMap<String, (String, Option<i64>, Option<i64>)> = state
            .db
            .read({
                let lib_id = lib.id.clone();
                let prefix = row_prefix.clone();
                move |conn| {
                    let mut stmt = conn.prepare(
                        "select id, rel_path, size, mtime from image_items where library_id = ?1 and substr(rel_path, 1, length(?2)) = ?2",
                    )?;
                    let mut rs = stmt.query([&lib_id, &prefix])?;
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
        let mut seen_img: HashSet<String> = HashSet::new();
        let mut img_writes: Vec<ImageWriteRow> = Vec::new();
        for (rel_inside, abs) in &image_files {
            let full_rel = full_rel_of(&lib.root_path, rel_inside);
            let Ok(meta) = fs::metadata(abs) else {
                continue;
            };
            seen_img.insert(full_rel.clone());
            let size = meta.len() as i64;
            let mtime = mtime_ms_of(&meta);
            if let Some((_, esize, emtime)) = image_existing.get(&full_rel)
                && *esize == Some(size)
                && *emtime == Some(mtime)
            {
                sum.skipped += 1;
                continue;
            }
            if image_existing.contains_key(&full_rel) {
                sum.updated += 1;
            } else {
                sum.added += 1;
            }
            let title = image_title_of(rel_inside);
            let (width, height) = image_dimensions(&abs.to_string_lossy());
            let id = image_existing
                .get(&full_rel)
                .map(|(id, _, _)| id.clone())
                .unwrap_or_else(|| {
                    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD
                        .encode(full_rel.as_bytes());
                    format!("{}_img_{}", lib.id, b64)
                });
            img_writes.push(ImageWriteRow {
                id,
                library_id: lib.id.clone(),
                full_rel: full_rel.clone(),
                dir_path: dir_path_of(&full_rel),
                natural_name: natural_key_of(&title),
                filename_fl: first_letter_of(&title),
                title,
                size,
                mtime,
                taken_at: image_taken_at(&abs.to_string_lossy(), rel_inside),
                width,
                height,
                mime: image_mime_of(rel_inside)
                    .unwrap_or("application/octet-stream")
                    .to_string(),
                now,
            });
        }
        // TS collect：result.images = needs.length + imageExisting.size。
        sum.images = img_writes.len() as i64 + image_existing.len() as i64;
        if !img_writes.is_empty() {
            let res = state
                .db
                .write(move |tx| {
                    for w in &img_writes {
                        tx.execute(
                            "insert into image_items (id, library_id, rel_path, dir_path, title, natural_name, filename_fl, \
                             taken_at, size, mtime, width, height, mime, created_at) \
                             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14) \
                             on conflict(library_id, rel_path) do update set \
                              dir_path = excluded.dir_path, title = excluded.title, natural_name = excluded.natural_name, \
                              filename_fl = excluded.filename_fl, taken_at = excluded.taken_at, size = excluded.size, \
                              mtime = excluded.mtime, width = excluded.width, height = excluded.height, mime = excluded.mime",
                            rusqlite::params![
                                w.id,
                                w.library_id,
                                w.full_rel,
                                w.dir_path,
                                w.title,
                                w.natural_name,
                                w.filename_fl,
                                w.taken_at,
                                w.size,
                                w.mtime,
                                w.width,
                                w.height,
                                w.mime,
                                w.now
                            ],
                        )?;
                    }
                    Ok(())
                })
                .await;
            if let Err(e) = res {
                sum.errors
                    .push(format!("{}: image write failed: {e}", lib.root_path));
            }
        }
        if prune_missing {
            let missing_img: Vec<String> = image_existing
                .keys()
                .filter(|rel| !seen_img.contains(*rel))
                .cloned()
                .collect();
            sum.missing += missing_img.len() as i64;
            if prune && !missing_img.is_empty() {
                let lib_id = lib.id.clone();
                let res = state
                    .db
                    .write(move |tx| {
                        let mut n = 0i64;
                        for rel in &missing_img {
                            n += tx.execute(
                                "delete from image_items where library_id = ?1 and rel_path = ?2",
                                rusqlite::params![&lib_id, rel],
                            )? as i64;
                        }
                        Ok(n)
                    })
                    .await;
                match res {
                    Ok(n) => sum.pruned += n,
                    Err(e) => sum
                        .errors
                        .push(format!("{}: image prune failed: {e}", lib.root_path)),
                }
            }
        }
    }
    sum
}

fn prune_video_missing(
    conn: &rusqlite::Connection,
    library_id: &str,
    rels: &[String],
) -> rusqlite::Result<i64> {
    let mut n = 0i64;
    for rel in rels {
        conn.execute(
            "delete from video_progress where item_id in \
             (select id from video_items where library_id = ?1 and rel_path = ?2)",
            rusqlite::params![library_id, rel],
        )?;
        conn.execute(
            "delete from jp_actor_items where item_id in \
             (select id from video_items where library_id = ?1 and rel_path = ?2)",
            rusqlite::params![library_id, rel],
        )?;
        n += conn.execute(
            "delete from video_items where library_id = ?1 and rel_path = ?2",
            rusqlite::params![library_id, rel],
        )? as i64;
    }
    Ok(n)
}

/// 目录被删时按目录前缀清理视频/图片索引（对齐 TS `pruneVideoFolders`），
/// 同步清观看进度与演员关联，避免留下孤儿行。
fn prune_video_folder(
    conn: &rusqlite::Connection,
    library_id: &str,
    folder_rel: &str,
) -> rusqlite::Result<i64> {
    let prefix = format!("{folder_rel}/");
    let match_expr = "(rel_path = ?2 or substr(rel_path, 1, length(?3)) = ?3)";
    conn.execute(
        &format!(
            "delete from video_progress where item_id in \
             (select id from video_items where library_id = ?1 and {match_expr})"
        ),
        rusqlite::params![library_id, folder_rel, prefix],
    )?;
    conn.execute(
        &format!(
            "delete from jp_actor_items where item_id in \
             (select id from video_items where library_id = ?1 and {match_expr})"
        ),
        rusqlite::params![library_id, folder_rel, prefix],
    )?;
    let v = conn.execute(
        &format!("delete from video_items where library_id = ?1 and {match_expr}"),
        rusqlite::params![library_id, folder_rel, prefix],
    )? as i64;
    let i = conn.execute(
        &format!("delete from image_items where library_id = ?1 and {match_expr}"),
        rusqlite::params![library_id, folder_rel, prefix],
    )? as i64;
    Ok(v + i)
}

pub(crate) fn scan_totals_json(libraries: i64, sum: &ScanSummary) -> Value {
    json!({
        "libraries": libraries,
        "videos": sum.videos,
        "images": sum.images,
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
             nfo_imdb_id text, nfo_douban_id text, nfo_tmdb_id integer, nfo_source text, nfo_updated_at integer, \
             search_pinyin text, title text, series text, code text); \
             create table jp_actors (id text primary key, name text, thumb_path text, updated_at integer); \
             create table jp_actor_items (actor_id text, item_id text, primary key (actor_id, item_id)); \
             insert into video_items (id) values ('i1'), ('i2');
             insert into video_items (id, nfo_name, nfo_overview, nfo_source, nfo_updated_at) \
             values ('i3', 'Old', 'plot', 'nfo', 100);",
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
            let affected = apply_nfo(&tx, "i1", &ing(meta, 100, true), 200).unwrap();
            assert_eq!(affected, 1);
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
        let py: Option<String> = conn
            .query_row(
                "select search_pinyin from video_items where id = 'i1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(py.as_deref(), Some("a"));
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
            // TS jsonOf(["   "]) 返回 null ⇒ ing.actors 为 null，不应清空已有演员关联。
            let tx = conn.transaction().unwrap();
            let meta = NfoMeta {
                actors: vec!["   ".into()],
                ..Default::default()
            };
            apply_nfo(&tx, "i1", &ing(meta, 50, true), 250).unwrap();
            tx.commit().unwrap();
        }
        let actors_after_blank: i64 = conn
            .query_row(
                "select count(*) from jp_actor_items where item_id = 'i1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(actors_after_blank, 1);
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
        {
            let tx = conn.transaction().unwrap();
            apply_nfo(&tx, "i2", &ing(NfoMeta::default(), 0, false), 600).unwrap();
            tx.commit().unwrap();
        }
        let (empty_source, empty_updated): (Option<String>, Option<i64>) = conn
            .query_row(
                "select nfo_source, nfo_updated_at from video_items where id = 'i2'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(empty_source.as_deref(), Some("none"));
        assert_eq!(empty_updated, None);
        {
            let tx = conn.transaction().unwrap();
            apply_nfo(&tx, "i3", &ing(NfoMeta::default(), 200, false), 600).unwrap();
            tx.commit().unwrap();
        }
        let (i3_name, i3_overview, i3_source, i3_updated): (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<i64>,
        ) = conn
            .query_row(
                "select nfo_name, nfo_overview, nfo_source, nfo_updated_at from video_items where id = 'i3'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(i3_name, None);
        assert_eq!(i3_overview, None);
        assert_eq!(i3_source.as_deref(), Some("none"));
        assert_eq!(i3_updated, Some(600));
    }

    #[test]
    fn image_helpers_and_dimensions() {
        assert_eq!(image_mime_of("a.JPG"), Some("image/jpeg"));
        assert_eq!(image_mime_of("a.webp"), Some("image/webp"));
        assert_eq!(image_mime_of("a.mkv"), None);
        assert_eq!(natural_key_of("IMG_12"), "img_000012");
        assert_eq!(first_letter_of(" photo"), "P");
        assert_eq!(first_letter_of("照片"), "#");
        let dir = std::env::temp_dir().join(format!("colanas_img_dim_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut png = vec![0u8; 24];
        png[..8].copy_from_slice(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);
        png[16..20].copy_from_slice(&640u32.to_be_bytes());
        png[20..24].copy_from_slice(&480u32.to_be_bytes());
        let png_p = dir.join("a.png");
        fs::write(&png_p, &png).unwrap();
        assert_eq!(
            image_dimensions(&png_p.to_string_lossy()),
            (Some(640), Some(480))
        );
        let mut jpg = vec![
            0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 0x1E, 0x00, 0x28,
        ];
        jpg.resize(21, 0);
        let jpg_p = dir.join("b.jpg");
        fs::write(&jpg_p, &jpg).unwrap();
        assert_eq!(
            image_dimensions(&jpg_p.to_string_lossy()),
            (Some(40), Some(30))
        );
        let mut webp = vec![0u8; 30];
        webp[..4].copy_from_slice(b"RIFF");
        webp[8..12].copy_from_slice(b"WEBP");
        webp[12..16].copy_from_slice(b"VP8X");
        webp[24..27].copy_from_slice(&[99, 0, 0]);
        webp[27..30].copy_from_slice(&[49, 0, 0]);
        let webp_p = dir.join("c.webp");
        fs::write(&webp_p, &webp).unwrap();
        assert_eq!(
            image_dimensions(&webp_p.to_string_lossy()),
            (Some(100), Some(50))
        );
        let mut bmp = vec![0u8; 26];
        bmp[..2].copy_from_slice(b"BM");
        bmp[18..22].copy_from_slice(&320i32.to_le_bytes());
        bmp[22..26].copy_from_slice(&240i32.to_le_bytes());
        let bmp_p = dir.join("d.bmp");
        fs::write(&bmp_p, &bmp).unwrap();
        assert_eq!(
            image_dimensions(&bmp_p.to_string_lossy()),
            (Some(320), Some(240))
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn nfo_backfill_condition_cases() {
        assert!(should_backfill_nfo(None, None, None, false));
        assert!(!should_backfill_nfo(Some("nfo"), None, Some(100), false));
        assert!(should_backfill_nfo(Some("none"), None, None, true));
        assert!(!should_backfill_nfo(Some("none"), None, None, false));
        assert!(should_backfill_nfo(
            Some("nfo"),
            Some(101),
            Some(100),
            false
        ));
        assert!(!should_backfill_nfo(
            Some("nfo"),
            Some(100),
            Some(100),
            false
        ));
        assert!(should_backfill_nfo(
            Some("none"),
            Some(101),
            Some(100),
            false
        ));
        assert!(!should_backfill_nfo(Some(""), None, None, true));
    }

    #[test]
    fn filename_date_cases() {
        let full = Some(
            days_from_civil(2024, 1, 2) * 86_400 + 12 * 3600 + 34 * 60 + 56
                - local_offset_seconds(),
        );
        assert_eq!(parse_file_name_date("photos/IMG_20240102_123456.jpg"), full);
        let day = Some(days_from_civil(2024, 1, 2) * 86_400 - local_offset_seconds());
        assert_eq!(parse_file_name_date("2024-01-02.png"), day);
        assert_eq!(parse_file_name_date("20240102.jpg"), day);
        assert_eq!(parse_file_name_date("2024-13-01.jpg"), None);
        assert_eq!(parse_file_name_date("IMG_20240230_120000.jpg"), None);
        assert_eq!(parse_file_name_date("IMG_20240102_250000.jpg"), None);
        assert_eq!(parse_file_name_date("no_date.jpg"), None);
        assert_eq!(parse_file_name_date(".20240102"), None);
        assert_eq!(parse_file_name_date(".20240102.jpg"), day);
        assert_eq!(parse_file_name_date("20240102."), day);
    }

    #[test]
    fn jpeg_exif_datetime_cases() {
        let mut tiff = vec![0u8; 64];
        tiff[0..2].copy_from_slice(b"II");
        tiff[2..4].copy_from_slice(&42u16.to_le_bytes());
        tiff[4..8].copy_from_slice(&8u32.to_le_bytes());
        tiff[8..10].copy_from_slice(&1u16.to_le_bytes());
        tiff[10..12].copy_from_slice(&0x8769u16.to_le_bytes());
        tiff[12..14].copy_from_slice(&4u16.to_le_bytes());
        tiff[14..18].copy_from_slice(&1u32.to_le_bytes());
        tiff[18..22].copy_from_slice(&26u32.to_le_bytes());
        tiff[26..28].copy_from_slice(&1u16.to_le_bytes());
        tiff[28..30].copy_from_slice(&0x9003u16.to_le_bytes());
        tiff[30..32].copy_from_slice(&2u16.to_le_bytes());
        tiff[32..36].copy_from_slice(&20u32.to_le_bytes());
        tiff[36..40].copy_from_slice(&44u32.to_le_bytes());
        tiff[44..64].copy_from_slice(b"2023:05:06 07:08:09\0");
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
        jpeg.extend_from_slice(&((2 + 6 + tiff.len()) as u16).to_be_bytes());
        jpeg.extend_from_slice(b"Exif\0\0");
        jpeg.extend_from_slice(&tiff);
        let expected =
            days_from_civil(2023, 5, 6) * 86_400 + 7 * 3600 + 8 * 60 + 9 - local_offset_seconds();
        assert_eq!(jpeg_exif_taken_at(&jpeg), Some(expected));
        assert_eq!(jpeg_exif_taken_at(&[0xFF, 0xD8, 0xFF, 0xD9]), None);
        assert_eq!(parse_exif_date_str(b"2023:13:06 07:08:09"), None);
        let dir = std::env::temp_dir().join(format!("colanas_exif_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("IMG_20240102_123456.jpg");
        fs::write(&p, &jpeg).unwrap();
        assert_eq!(
            image_taken_at(&p.to_string_lossy(), "IMG_20240102_123456.jpg"),
            Some(expected)
        );
        // HEIF/AVIF：简化处理为在文件前 8MB 内扫描 TIFF 头（不解析 meta/iinf/iloc 盒子）。
        let mut heic = vec![0u8; 12];
        heic[4..8].copy_from_slice(b"ftyp");
        heic.extend_from_slice(b"Exif\0\0");
        heic.extend_from_slice(&tiff);
        assert_eq!(scan_tiff_exif_taken_at(&heic), Some(expected));
        let mut bare = vec![0u8; 4];
        bare.extend_from_slice(&tiff);
        assert_eq!(scan_tiff_exif_taken_at(&bare), None);
        let heic_p = dir.join("no_date.heic");
        fs::write(&heic_p, &heic).unwrap();
        assert_eq!(
            image_taken_at(&heic_p.to_string_lossy(), "no_date.heic"),
            Some(expected)
        );
        let mut tiff_img = [0u8; 38];
        tiff_img[..2].copy_from_slice(b"II");
        tiff_img[2..4].copy_from_slice(&42u16.to_le_bytes());
        tiff_img[4..8].copy_from_slice(&8u32.to_le_bytes());
        tiff_img[8..10].copy_from_slice(&2u16.to_le_bytes());
        tiff_img[10..12].copy_from_slice(&0x0100u16.to_le_bytes());
        tiff_img[12..14].copy_from_slice(&3u16.to_le_bytes());
        tiff_img[14..18].copy_from_slice(&1u32.to_le_bytes());
        tiff_img[18..20].copy_from_slice(&800u16.to_le_bytes());
        tiff_img[22..24].copy_from_slice(&0x0101u16.to_le_bytes());
        tiff_img[24..26].copy_from_slice(&3u16.to_le_bytes());
        tiff_img[26..30].copy_from_slice(&1u32.to_le_bytes());
        tiff_img[30..32].copy_from_slice(&600u16.to_le_bytes());
        let tif_p = dir.join("e.tif");
        fs::write(&tif_p, tiff_img).unwrap();
        assert_eq!(
            image_dimensions(&tif_p.to_string_lossy()),
            (Some(800), Some(600))
        );
        let mut heif = vec![0u8; 28];
        heif[4..8].copy_from_slice(b"ftyp");
        heif[16..20].copy_from_slice(b"ispe");
        heif[24..28].copy_from_slice(&1920u32.to_be_bytes());
        heif.extend_from_slice(&1080u32.to_be_bytes());
        let heif_p = dir.join("f.heic");
        fs::write(&heif_p, &heif).unwrap();
        assert_eq!(
            image_dimensions(&heif_p.to_string_lossy()),
            (Some(1920), Some(1080))
        );
        let exif_tif = dir.join("x.tif");
        fs::write(&exif_tif, &tiff).unwrap();
        assert_eq!(
            image_taken_at(&exif_tif.to_string_lossy(), "x.tif"),
            Some(expected)
        );
        let mut png_exif = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        png_exif.extend_from_slice(&(tiff.len() as u32).to_be_bytes());
        png_exif.extend_from_slice(b"eXIf");
        png_exif.extend_from_slice(&tiff);
        png_exif.extend_from_slice(&[0, 0, 0, 0]);
        let exif_png = dir.join("x.png");
        fs::write(&exif_png, &png_exif).unwrap();
        assert_eq!(
            image_taken_at(&exif_png.to_string_lossy(), "x.png"),
            Some(expected)
        );
        let mut webp_exif = Vec::new();
        webp_exif.extend_from_slice(b"RIFF");
        webp_exif.extend_from_slice(&0u32.to_le_bytes());
        webp_exif.extend_from_slice(b"WEBP");
        webp_exif.extend_from_slice(b"EXIF");
        webp_exif.extend_from_slice(&70u32.to_le_bytes());
        webp_exif.extend_from_slice(b"Exif\0\0");
        webp_exif.extend_from_slice(&tiff);
        let riff_len = (webp_exif.len() - 8) as u32;
        webp_exif[4..8].copy_from_slice(&riff_len.to_le_bytes());
        let exif_webp = dir.join("x.webp");
        fs::write(&exif_webp, &webp_exif).unwrap();
        assert_eq!(
            image_taken_at(&exif_webp.to_string_lossy(), "x.webp"),
            Some(expected)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn library_type_scan_switches() {
        assert!(!wants_video_scan("image"));
        assert!(wants_image_scan("image"));
        assert!(wants_video_scan("mixed"));
        assert!(wants_image_scan("mixed"));
        assert!(wants_video_scan("movie"));
        assert!(!wants_image_scan("movie"));
        assert!(wants_video_scan("jp_movie"));
        assert!(!wants_image_scan("jp_movie"));
    }

    #[test]
    fn heif_meta_exif_cases() {
        let mut tiff = vec![0u8; 46];
        tiff[0..2].copy_from_slice(b"II");
        tiff[2..4].copy_from_slice(&42u16.to_le_bytes());
        tiff[4..8].copy_from_slice(&8u32.to_le_bytes());
        tiff[8..10].copy_from_slice(&1u16.to_le_bytes());
        tiff[10..12].copy_from_slice(&0x0132u16.to_le_bytes());
        tiff[12..14].copy_from_slice(&2u16.to_le_bytes());
        tiff[14..18].copy_from_slice(&20u32.to_le_bytes());
        tiff[18..22].copy_from_slice(&26u32.to_le_bytes());
        tiff[26..45].copy_from_slice(b"2023:05:06 07:08:09");
        let mut exif_item = 6u32.to_be_bytes().to_vec();
        exif_item.extend_from_slice(b"Exif\0\0");
        exif_item.extend_from_slice(&tiff);
        let boxed = |kind: &[u8; 4], payload: &[u8]| -> Vec<u8> {
            let mut v = ((8 + payload.len()) as u32).to_be_bytes().to_vec();
            v.extend_from_slice(kind);
            v.extend_from_slice(payload);
            v
        };
        let build = |offset: u32| -> Vec<u8> {
            let mut iinf_payload = vec![0u8; 4];
            iinf_payload.extend_from_slice(&1u16.to_be_bytes());
            let mut infe_payload = vec![2u8, 0, 0, 0];
            infe_payload.extend_from_slice(&1u16.to_be_bytes());
            infe_payload.extend_from_slice(&0u16.to_be_bytes());
            infe_payload.extend_from_slice(b"Exif");
            infe_payload.push(0);
            iinf_payload.extend_from_slice(&boxed(b"infe", &infe_payload));
            let iinf = boxed(b"iinf", &iinf_payload);

            let mut iloc_payload = vec![0u8; 4];
            iloc_payload.extend_from_slice(&[0x44, 0x40]);
            iloc_payload.extend_from_slice(&1u16.to_be_bytes());
            iloc_payload.extend_from_slice(&1u16.to_be_bytes());
            iloc_payload.extend_from_slice(&0u16.to_be_bytes());
            iloc_payload.extend_from_slice(&0u32.to_be_bytes());
            iloc_payload.extend_from_slice(&2u16.to_be_bytes());
            iloc_payload.extend_from_slice(&offset.to_be_bytes());
            iloc_payload.extend_from_slice(&10u32.to_be_bytes());
            iloc_payload.extend_from_slice(&(offset + 10).to_be_bytes());
            iloc_payload.extend_from_slice(&((exif_item.len() - 10) as u32).to_be_bytes());
            let iloc = boxed(b"iloc", &iloc_payload);

            let mut meta_payload = vec![0u8; 4];
            meta_payload.extend_from_slice(&iinf);
            meta_payload.extend_from_slice(&iloc);
            let meta = boxed(b"meta", &meta_payload);
            let ftyp = boxed(b"ftyp", b"heic\0\0\0\0");
            let mdat = boxed(b"mdat", &exif_item);
            let mut out = ftyp;
            out.extend_from_slice(&meta);
            out.extend_from_slice(&mdat);
            out
        };
        let draft = build(0);
        let offset = draft.len() - exif_item.len();
        let file = build(offset as u32);
        let top = bmff_boxes(&file, 0, file.len());
        assert_eq!(top.len(), 3);
        assert_eq!(&top[1].kind, b"meta");
        let ch = bmff_boxes(&file, top[1].payload_start + 4, top[1].payload_end);
        assert_eq!(ch.len(), 2);
        let ids = heif_exif_item_ids(&file, ch[0].payload_start, ch[0].payload_end);
        assert_eq!(ids, vec![1]);
        let items = heif_iloc_items(&file, ch[1].payload_start, ch[1].payload_end);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].1.method, 0);
        assert_eq!(
            items[0].1.extents,
            vec![
                (offset as u64, 10u64),
                (offset as u64 + 10, (exif_item.len() - 10) as u64)
            ]
        );
        let expected =
            days_from_civil(2023, 5, 6) * 86_400 + 7 * 3600 + 8 * 60 + 9 - local_offset_seconds();
        assert_eq!(parse_tiff_exif_datetime(&tiff, 0), Some(expected));
        assert_eq!(heif_meta_exif_taken_at(&file), Some(expected));
        assert_eq!(scan_tiff_exif_taken_at(&file), Some(expected));
        // method 1：Exif 数据放在 meta 内 idat 盒，iloc version=1 + construction_method=1。
        let mut iinf_payload = vec![0u8; 4];
        iinf_payload.extend_from_slice(&1u16.to_be_bytes());
        let mut infe_payload = vec![2u8, 0, 0, 0];
        infe_payload.extend_from_slice(&1u16.to_be_bytes());
        infe_payload.extend_from_slice(&0u16.to_be_bytes());
        infe_payload.extend_from_slice(b"Exif");
        infe_payload.push(0);
        iinf_payload.extend_from_slice(&boxed(b"infe", &infe_payload));
        let iinf = boxed(b"iinf", &iinf_payload);

        let mut iloc1_payload = vec![1u8, 0, 0, 0];
        iloc1_payload.extend_from_slice(&[0x44, 0x40]);
        iloc1_payload.extend_from_slice(&1u16.to_be_bytes());
        iloc1_payload.extend_from_slice(&1u16.to_be_bytes());
        iloc1_payload.extend_from_slice(&1u16.to_be_bytes()); // construction_method = 1
        iloc1_payload.extend_from_slice(&0u16.to_be_bytes());
        iloc1_payload.extend_from_slice(&0u32.to_be_bytes());
        iloc1_payload.extend_from_slice(&1u16.to_be_bytes());
        iloc1_payload.extend_from_slice(&0u32.to_be_bytes());
        iloc1_payload.extend_from_slice(&(exif_item.len() as u32).to_be_bytes());
        let iloc1 = boxed(b"iloc", &iloc1_payload);
        let idat = boxed(b"idat", &exif_item);
        let mut meta1_payload = vec![0u8; 4];
        meta1_payload.extend_from_slice(&iinf);
        meta1_payload.extend_from_slice(&iloc1);
        meta1_payload.extend_from_slice(&idat);
        let mut file_idat = boxed(b"ftyp", b"heic\0\0\0\0");
        file_idat.extend_from_slice(&boxed(b"meta", &meta1_payload));
        assert_eq!(heif_meta_exif_taken_at(&file_idat), Some(expected));
        assert_eq!(scan_tiff_exif_taken_at(&file_idat), Some(expected));
    }

    #[test]
    fn hdr_meta_version_stale_cases() {
        assert!(hdr_meta_stale(None));
        assert!(hdr_meta_stale(Some(0)));
        assert!(!hdr_meta_stale(Some(1)));
        assert!(!hdr_meta_stale(Some(2)));
    }

    #[test]
    fn merge_scan_summary_cases() {
        let mut a = empty_scan_summary();
        a.videos = 2;
        a.added = 1;
        a.errors.push("a: err".into());
        let mut b = empty_scan_summary();
        b.videos = 3;
        b.images = 4;
        b.skipped = 1;
        b.errors.push("b: err".into());
        merge_scan_summary(&mut a, b);
        assert_eq!(a.videos, 5);
        assert_eq!(a.images, 4);
        assert_eq!(a.added, 1);
        assert_eq!(a.skipped, 1);
        assert_eq!(a.errors.len(), 2);
        assert_eq!(source_rel_prefix("movies/"), "movies/");
        assert_eq!(source_rel_prefix("movies"), "movies/");
        assert_eq!(source_rel_prefix(""), "/");
    }

    #[test]
    fn video_exts_match_ts_scan_set() {
        assert_eq!(video_container("a.mkv").as_deref(), Some("mkv"));
        assert_eq!(video_container("a.mp4").as_deref(), Some("mp4"));
        assert_eq!(video_container("a.m4v").as_deref(), Some("m4v"));
        assert_eq!(video_container("a.rmvb").as_deref(), Some("rmvb"));
        assert_eq!(video_container("a.ts").as_deref(), Some("ts"));
        assert_eq!(video_container("a.m2ts"), None);
        assert_eq!(video_container("a.iso"), None);
        assert_eq!(video_container("a.3gp"), None);
        assert_eq!(video_container("a.ogv"), None);
    }

    #[test]
    fn title_of_cases() {
        assert_eq!(title_of("dir/ Movie .mkv"), "Movie");
        assert_eq!(title_of(".mkv"), ".mkv");
        assert_eq!(title_of("noext"), "noext");
        assert_eq!(title_of("  spaced  .mp4"), "spaced");
        assert_eq!(title_of("a/b.c.mkv"), "b.c");
        assert_eq!(title_of("   .mkv"), "   .mkv");
        assert_eq!(image_title_of("dir/.hidden"), "");
        assert_eq!(image_title_of("a."), "a.");
        assert_eq!(image_title_of(" a .jpg"), " a ");
        assert_eq!(image_title_of("noext"), "noext");
        assert_eq!(image_title_of("a..jpg"), "a.");
    }

    #[test]
    fn walk_ignore_name_cases() {
        assert!(is_ignored_dir_name("@eaDir"));
        assert!(is_ignored_dir_name("#recycle"));
        assert!(is_ignored_dir_name("SAMPLE"));
        assert!(is_ignored_dir_name(".colanas_ai"));
        assert!(!is_ignored_dir_name("samples"));
        assert!(is_ignored_file_name("Thumbs.db"));
        assert!(is_ignored_file_name("~$draft.mkv"));
        assert!(is_ignored_file_name("movie.tmp"));
        assert!(is_ignored_file_name("movie.crdownload"));
        assert!(is_ignored_file_name("x.part"));
        assert!(!is_ignored_file_name("movie.mkv"));
        assert_eq!(MAX_WALK_DEPTH, 32);
    }

    #[test]
    fn colanasignore_cases() {
        let patterns = parse_ignore_text(
            "# comment\nold/\n*.iso\n/预告/\nA/B\nbuild/\n!build/keep/\n**/tmp/*.mkv\n",
        );
        assert!(ignored_by(&patterns, "old", true));
        assert!(!ignored_by(&patterns, "old", false));
        assert!(ignored_by(&patterns, "sub/OLD/a.mkv", false));
        assert!(ignored_by(&patterns, "a.ISO", false));
        assert!(ignored_by(&patterns, "sub/a.iso", false));
        assert!(ignored_by(&patterns, "预告", true));
        assert!(!ignored_by(&patterns, "sub/预告", true));
        assert!(ignored_by(&patterns, "预告/x.mkv", false));
        assert!(!ignored_by(&patterns, "sub/预告/x.mkv", false));
        assert!(ignored_by(&patterns, "A/B", false));
        assert!(ignored_by(&patterns, "a/B/c.mkv", false));
        assert!(!ignored_by(&patterns, "x/A/B", false));
        assert!(ignored_by(&patterns, "build/a.mkv", false));
        assert!(!ignored_by(&patterns, "build/keep", true));
        assert!(!ignored_by(&patterns, "build/keep/a.mkv", false));
        assert!(ignored_by(&patterns, "tmp/a.mkv", false));
        assert!(ignored_by(&patterns, "x/y/tmp/a.mkv", false));
        assert!(!ignored_by(&patterns, "x/tmp/sub/a.mkv", false));
        assert!(!ignored_by(&patterns, "", false));
    }

    #[test]
    fn load_ignore_patterns_from_disk() {
        let dir = std::env::temp_dir().join(format!(
            "colanas-walk-{}-{}",
            std::process::id(),
            now_secs()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("keep")).unwrap();
        fs::create_dir_all(dir.join("skip")).unwrap();
        fs::write(dir.join("keep/a.mkv"), b"x").unwrap();
        fs::write(dir.join("skip/b.mkv"), b"x").unwrap();
        let bom_text = "\u{feff}# comment\r\nskip/\r\n";
        fs::write(dir.join(".colanasignore"), bom_text.as_bytes()).unwrap();
        let pats = load_ignore_patterns(&dir);
        let mut out = Vec::new();
        walk_video_files(&dir, "", &mut out, 100, 0, &pats);
        let rels: Vec<String> = out.into_iter().map(|(r, _)| r).collect();
        assert!(rels.iter().any(|r| r == "keep/a.mkv"));
        assert!(!rels.iter().any(|r| r.starts_with("skip")));

        fs::remove_file(dir.join(".colanasignore")).unwrap();
        fs::write(dir.join(".libignore"), b"keep/\n").unwrap();
        let pats = load_ignore_patterns(&dir);
        let mut out = Vec::new();
        walk_video_files(&dir, "", &mut out, 100, 0, &pats);
        let rels: Vec<String> = out.into_iter().map(|(r, _)| r).collect();
        assert!(rels.iter().any(|r| r == "skip/b.mkv"));
        assert!(!rels.iter().any(|r| r.starts_with("keep")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mtime_units_are_milliseconds() {
        let dir = std::env::temp_dir().join(format!(
            "colanas-mtime-{}-{}",
            std::process::id(),
            now_secs()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.mkv");
        fs::write(&p, b"x").unwrap();
        let meta = fs::metadata(&p).unwrap();
        let ms = mtime_ms_of(&meta);
        let expected = meta
            .modified()
            .unwrap()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        assert_eq!(ms, expected);
        assert!(ms > 1_000_000_000_000, "mtime should be milliseconds");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_video_missing_cleans_relations() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "create table video_items (id text, library_id text, rel_path text); \
             create table video_progress (item_id text); \
             create table jp_actor_items (actor_id text, item_id text); \
             insert into video_items values ('i1', 'lib1', 'a.mkv'), ('i2', 'lib1', 'b.mkv'), ('i3', 'lib2', 'a.mkv'); \
             insert into video_progress values ('i1'), ('i3'); \
             insert into jp_actor_items values ('a', 'i1'), ('a', 'i2'), ('a', 'i3');",
        )
        .unwrap();
        let n = prune_video_missing(&conn, "lib1", &["a.mkv".to_string()]).unwrap();
        assert_eq!(n, 1);
        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("select count(*) from video_items where id = 'i1'"), 0);
        assert_eq!(
            count("select count(*) from video_items where id in ('i2','i3')"),
            2
        );
        assert_eq!(
            count("select count(*) from video_progress where item_id = 'i1'"),
            0
        );
        assert_eq!(
            count("select count(*) from video_progress where item_id = 'i3'"),
            1
        );
        assert_eq!(
            count("select count(*) from jp_actor_items where item_id = 'i1'"),
            0
        );
        assert_eq!(
            count("select count(*) from jp_actor_items where item_id in ('i2','i3')"),
            2
        );
    }

    #[test]
    fn full_rel_cases() {
        assert_eq!(full_rel_of("D:/lib", "a/b.mkv"), "D:/lib/a/b.mkv");
        assert_eq!(full_rel_of("D:/lib/", "a.mkv"), "D:/lib/a.mkv");
        assert_eq!(full_rel_of("D:/lib///", "a.mkv"), "D:/lib/a.mkv");
        assert_eq!(full_rel_of("", "a.mkv"), "/a.mkv");
    }

    #[test]
    fn walk_uses_ts_lifo_stack_order() {
        let base = std::env::temp_dir().join(format!(
            "colanas_walk_order_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("dir_a")).unwrap();
        fs::create_dir_all(base.join("dir_b")).unwrap();
        for (p, name) in [
            ("root.mkv", "root.mkv"),
            ("dir_a/x.mkv", "dir_a/x.mkv"),
            ("dir_b/y.mkv", "dir_b/y.mkv"),
            ("root.png", "root.png"),
            ("dir_a/x.png", "dir_a/x.png"),
            ("dir_b/y.png", "dir_b/y.png"),
        ] {
            fs::write(base.join(p), name.as_bytes()).unwrap();
        }
        // 以实际 readdir 目录顺序计算 TS 的 LIFO 期望（不假设文件系统排序）
        let dirs: Vec<String> = fs::read_dir(&base)
            .unwrap()
            .flatten()
            .filter(|e| e.file_type().map(|f| f.is_dir()).unwrap_or(false))
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(dirs.len(), 2);
        let fname_of = |d: &str| if d == "dir_a" { "x" } else { "y" };
        let last = &dirs[1];
        let first = &dirs[0];
        let expected_video = vec![
            "root.mkv".to_string(),
            format!("{last}/{}.mkv", fname_of(last)),
            format!("{first}/{}.mkv", fname_of(first)),
        ];
        let expected_image = vec![
            "root.png".to_string(),
            format!("{last}/{}.png", fname_of(last)),
            format!("{first}/{}.png", fname_of(first)),
        ];
        let mut vout = Vec::new();
        walk_video_files(&base, "", &mut vout, 100, 0, &[]);
        let vrels: Vec<String> = vout.into_iter().map(|(r, _)| r).collect();
        assert_eq!(vrels, expected_video);
        let mut iout = Vec::new();
        walk_image_files(&base, "", &mut iout, 100, 0, &[]);
        let irels: Vec<String> = iout.into_iter().map(|(r, _)| r).collect();
        assert_eq!(irels, expected_image);
        // limit 截断：根文件先出，再是最后入栈的目录（TS 同一份顺序）
        let mut cut = Vec::new();
        walk_video_files(&base, "", &mut cut, 2, 0, &[]);
        let cut_rels: Vec<String> = cut.into_iter().map(|(r, _)| r).collect();
        assert_eq!(cut_rels, expected_video[..2].to_vec());
        let _ = fs::remove_dir_all(&base);
    }
}

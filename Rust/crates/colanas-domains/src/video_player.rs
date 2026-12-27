//! videoPlayer 域（对照 TS `src/modules/videoPlayer/index.ts` + `playlist.ts`）：
//! HLS 转码会话 —— 建会话（后台 ffmpeg → HLS）、查状态、HLS 播放列表与分片（公开，凭短期令牌）。
//!
//! - `POST /api/v1/player/sessions`：建会话（同参数复用 / 旧会话抢占 / 分段续转）
//! - `GET  /api/v1/player/sessions`：查状态（含播放地址、已转出时长、续段判定）
//! - `GET  /api/v1/player/hls/{session}/{file}`：m3u8 / init.mp4 / 分片（hidden 路由）

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::{Path as AxumPath, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::get;
use colanas_core::auth::sign_token;
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::json_util::{js_number, js_string};
use colanas_http::body_json;
use colanas_http::meta::RouteMeta;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_media::play_quality::PLAY_QUALITY;
use colanas_media::{HlsOptions, MediaBridge};
use rusqlite::{Row, params};
use serde_json::{Map, Value, json};

use crate::files::fs_root::{files_root, resolve_any_path};
use crate::video::actor_avatars::encode_uri_component;
use crate::video::ffmpeg_media::probe_video_meta;
use crate::video::sources::offline_smb_prefixes;
use crate::video::subtitles::{embedded_index, ensure_embedded_file, list_subtitles};
use crate::video::util::{now_secs, opt_i64, opt_str};

const DEFAULT_LEAD_MINUTES: f64 = 3.0;
/// HLS 分片时长（毫秒）：必须与媒体引擎的 `-hls_time` 一致（2s）
const SEG_MS: f64 = 2000.0;
const HLS_TTL_DONE_SEC: i64 = 6 * 3600;
const HLS_TTL_PAUSED_SEC: i64 = 24 * 3600;
const HLS_TTL_STALE_SEC: i64 = 24 * 3600;
const HLS_SWEEP_MS: u64 = 30 * 60 * 1000;
const POLL_ACTIVE_MS: i64 = 120_000;
const AHEAD_FACTOR: f64 = 1.5;

const ERROR_SCHEMAS_CREATE: &[u16] = &[400, 404, 503];
const ERROR_SCHEMAS_GET: &[u16] = &[404];

struct PlayerGlobals {
    jobs: Mutex<HashSet<String>>,
    claiming: AtomicBool,
    last_poll: Mutex<HashMap<String, (i64, f64)>>,
    active_out_dir: Mutex<HashMap<String, String>>,
    started: AtomicBool,
}

static G: LazyLock<PlayerGlobals> = LazyLock::new(|| PlayerGlobals {
    jobs: Mutex::new(HashSet::new()),
    claiming: AtomicBool::new(false),
    last_poll: Mutex::new(HashMap::new()),
    active_out_dir: Mutex::new(HashMap::new()),
    started: AtomicBool::new(false),
});

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// `Math.round`：向 +∞ 取半（-2.5 → -2），与 Rust `f64::round` 不同
fn js_round(n: f64) -> f64 {
    if n.is_finite() { (n + 0.5).floor() } else { n }
}

/// `Math.max(1, Math.min(Number(env.COLANAS_PLAYER_JOBS) || 2, 4))`
fn max_jobs() -> f64 {
    static V: OnceLock<f64> = OnceLock::new();
    *V.get_or_init(|| {
        let raw = match std::env::var("COLANAS_PLAYER_JOBS") {
            Ok(s) => js_number(Some(&Value::String(s))),
            Err(_) => f64::NAN,
        };
        let n = if raw.is_finite() && raw != 0.0 {
            raw
        } else {
            2.0
        };
        n.clamp(1.0, 4.0)
    })
}

// ---------------------------------------------------------------- 会话行

#[derive(Clone, Debug, Default)]
struct SessionRow {
    id: String,
    item_id: String,
    preset: String,
    codec: Option<String>,
    container: Option<String>,
    subtitle: Option<String>,
    audio_normalize: Option<i64>,
    audio_normalize_effective: Option<i64>,
    audio_downmix: Option<i64>,
    audio_index: Option<i64>,
    tone_map: Option<i64>,
    force_sdr: Option<i64>,
    hdr_to_sdr: Option<i64>,
    lead_ms: Option<i64>,
    start_ms: Option<i64>,
    status: String,
    segments: i64,
    error: Option<String>,
    created_at: i64,
    updated_at: i64,
}

fn session_from_row(row: &Row<'_>) -> rusqlite::Result<SessionRow> {
    Ok(SessionRow {
        id: opt_str(row, "id")?.unwrap_or_default(),
        item_id: opt_str(row, "item_id")?.unwrap_or_default(),
        preset: opt_str(row, "preset")?.unwrap_or_default(),
        codec: opt_str(row, "codec")?,
        container: opt_str(row, "container")?,
        subtitle: opt_str(row, "subtitle")?,
        audio_normalize: opt_i64(row, "audio_normalize")?,
        audio_normalize_effective: opt_i64(row, "audio_normalize_effective")?,
        audio_downmix: opt_i64(row, "audio_downmix")?,
        audio_index: opt_i64(row, "audio_index")?,
        tone_map: opt_i64(row, "tone_map")?,
        force_sdr: opt_i64(row, "force_sdr")?,
        hdr_to_sdr: opt_i64(row, "hdr_to_sdr")?,
        lead_ms: opt_i64(row, "lead_ms")?,
        start_ms: opt_i64(row, "start_ms")?,
        status: opt_str(row, "status")?.unwrap_or_default(),
        segments: opt_i64(row, "segments")?.unwrap_or(0),
        error: opt_str(row, "error")?,
        created_at: opt_i64(row, "created_at")?.unwrap_or(0),
        updated_at: opt_i64(row, "updated_at")?.unwrap_or(0),
    })
}

// ---------------------------------------------------------------- 路径 / 令牌

fn dir_writable(p: &Path) -> bool {
    match std::fs::metadata(p) {
        Ok(m) => m.is_dir() && !m.permissions().readonly(),
        Err(_) => false,
    }
}

/// HLS 分片根目录：与 pump 一致地解析 `video.transcode.tempDir`，无效则回落 `<dataDir>/hls`
fn hls_root_of(state: &KernelState) -> PathBuf {
    let tconf = state.config.get("video.transcode").unwrap_or(Value::Null);
    let custom = tconf
        .get("tempDir")
        .map(|v| js_string(Some(v)))
        .unwrap_or_default();
    let custom_root = custom.trim().to_string();
    if !custom_root.is_empty() {
        let p = PathBuf::from(&custom_root);
        if dir_writable(&p) {
            return p;
        }
    }
    state.data_dir.join("hls")
}

fn session_dir_of(state: &KernelState, id: &str) -> PathBuf {
    hls_root_of(state).join(id)
}

fn url_of(id: &str, token: Option<&str>) -> String {
    match token {
        Some(t) if !t.is_empty() => format!(
            "/api/v1/player/hls/{id}/index.m3u8?t={}",
            encode_uri_component(t)
        ),
        _ => format!("/api/v1/player/hls/{id}/index.m3u8"),
    }
}

/// HLS 地址凭**短期签名令牌**访问（不再依赖裸会话 UUID）
fn hls_token(state: &KernelState, id: &str) -> String {
    sign_token(
        &format!("hls:{id}"),
        &["video:read".to_string()],
        &state.secret,
        Some(6 * 3600),
    )
}

/// 播放中「这一轮实际用上的编码」：sidecar 首片落盘时写 `<hls 目录>/.session.json`
fn actual_codec_of(state: &KernelState, id: &str) -> (Option<String>, Option<String>) {
    let roots = [
        session_dir_of(state, id),
        state.data_dir.join("hls").join(id),
    ];
    for root in roots {
        let mut dirs = vec![root.clone()];
        if let Ok(rd) = std::fs::read_dir(&root) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().to_string();
                if is_part_name(&n) {
                    dirs.push(root.join(&n));
                }
            }
        }
        for dir in dirs {
            if let Ok(text) = std::fs::read_to_string(dir.join(".session.json"))
                && let Ok(j) = serde_json::from_str::<Value>(&text)
                && let Some(codec) = j
                    .get("codec")
                    .and_then(|c| c.as_str())
                    .filter(|s| !s.is_empty())
            {
                let container = j
                    .get("container")
                    .and_then(|c| c.as_str())
                    .map(|s| s.to_string());
                return (Some(codec.to_string()), container);
            }
        }
    }
    (None, None)
}

fn to_item(r: &SessionRow, token: Option<&str>, transcoded_ms: i64) -> Value {
    let mut o = Map::new();
    o.insert("id".into(), json!(r.id));
    o.insert("itemId".into(), json!(r.item_id));
    o.insert("preset".into(), json!(r.preset));
    o.insert("codec".into(), json!(r.codec));
    o.insert("container".into(), json!(r.container));
    o.insert("subtitle".into(), json!(r.subtitle));
    o.insert("status".into(), json!(r.status));
    o.insert("segments".into(), json!(r.segments));
    o.insert("transcodedMs".into(), json!(transcoded_ms));
    o.insert("leadMs".into(), json!(r.lead_ms.unwrap_or(0)));
    o.insert("startedMs".into(), json!(r.start_ms.unwrap_or(0)));
    o.insert("error".into(), json!(r.error));
    o.insert("url".into(), json!(url_of(&r.id, token)));
    o.insert("createdAt".into(), json!(r.created_at));
    o.insert("updatedAt".into(), json!(r.updated_at));
    o.insert("audioIndex".into(), json!(r.audio_index.unwrap_or(0)));
    o.insert(
        "audioNormalize".into(),
        match r.audio_normalize {
            None => Value::Null,
            Some(v) => json!(v == 1),
        },
    );
    if let Some(v) = r.audio_normalize_effective {
        o.insert("audioNormalizeEffective".into(), json!(v == 1));
    }
    o.insert(
        "toneMap".into(),
        match r.tone_map {
            None => Value::Null,
            Some(v) => json!(v == 1),
        },
    );
    o.insert("hdrToSdr".into(), json!(r.hdr_to_sdr.unwrap_or(0) == 1));
    Value::Object(o)
}

async fn status_of(state: &Arc<KernelState>, id: &str) -> Option<String> {
    let id = id.to_string();
    state
        .db
        .read(move |conn| {
            let mut st = conn.prepare("select status from player_sessions where id = ?1")?;
            let mut rows = st.query([&id])?;
            match rows.next()? {
                Some(r) => Ok(Some(r.get::<_, String>(0)?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten()
}

// ---------------------------------------------------------------- 播放列表（对照 playlist.ts）

struct PlaylistPart {
    name: String,
    text: String,
}

fn is_part_name(n: &str) -> bool {
    n.len() > 1 && n.starts_with('p') && n[1..].bytes().all(|b| b.is_ascii_digit())
}

fn part_dirs(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(root) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if is_part_name(&n) {
                names.push(n);
            }
        }
    }
    names.sort_by_key(|n| n[1..].parse::<i64>().unwrap_or(0));
    names
}

/// 分段续转：按 p0 / p1 / ... 读出各段自己的播放列表（只有写出 #EXTINF 的段才算数）
fn parts_of(state: &KernelState, id: &str) -> Vec<PlaylistPart> {
    let roots = [
        session_dir_of(state, id),
        state.data_dir.join("hls").join(id),
    ];
    for root in roots {
        let names = part_dirs(&root);
        if names.is_empty() {
            continue;
        }
        let mut out: Vec<PlaylistPart> = Vec::new();
        for name in names {
            if let Ok(text) = std::fs::read_to_string(root.join(&name).join("index.m3u8"))
                && text.contains("#EXTINF")
            {
                out.push(PlaylistPart { name, text });
            }
        }
        if !out.is_empty() {
            return out;
        }
    }
    Vec::new()
}

/// `lead_ms=0` 的老会话产物在会话根目录（没有 pN），整片模式把根 index.m3u8 当成一段
fn whole_playlist_of(state: &KernelState, id: &str) -> Vec<PlaylistPart> {
    for root in [
        session_dir_of(state, id),
        state.data_dir.join("hls").join(id),
    ] {
        if let Ok(text) = std::fs::read_to_string(root.join("index.m3u8"))
            && text.contains("#EXTINF")
        {
            return vec![PlaylistPart {
                name: String::new(),
                text,
            }];
        }
    }
    Vec::new()
}

fn produced_parts_of(state: &KernelState, id: &str, lead_ms: i64) -> Vec<PlaylistPart> {
    if lead_ms > 0 {
        parts_of(state, id)
    } else {
        whole_playlist_of(state, id)
    }
}

fn parse_extinf_line(trimmed: &str) -> Option<f64> {
    let rest = trimmed.strip_prefix("#EXTINF:")?;
    let s = rest.trim_start();
    let mut end = 0usize;
    for (i, ch) in s.char_indices() {
        if ch.is_ascii_digit() || ch == '.' {
            end = i + ch.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }
    Some(
        s[..end]
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .unwrap_or(0.0),
    )
}

/// 一段播放列表里所有 #EXTINF 的时长合计（毫秒）
fn playlist_duration_ms(text: &str) -> i64 {
    let mut ms = 0.0f64;
    for raw in text.split('\n') {
        if let Some(v) = parse_extinf_line(raw.trim()) {
            ms += v * 1000.0;
        }
    }
    js_round(ms) as i64
}

fn transcoded_ms_of(parts: &[PlaylistPart]) -> i64 {
    parts.iter().map(|p| playlist_duration_ms(&p.text)).sum()
}

fn segment_count_of(parts: &[PlaylistPart]) -> i64 {
    parts
        .iter()
        .map(|p| p.text.matches("#EXTINF").count() as i64)
        .sum()
}

fn with_part(file: &str, part: &str) -> String {
    let sep = if file.contains('?') { '&' } else { '?' };
    format!("{file}{sep}part={}", encode_uri_component(part))
}

fn basename_of(uri: &str) -> String {
    let last = uri.rsplit(['\\', '/']).next().unwrap_or("");
    if last.is_empty() {
        uri.to_string()
    } else {
        last.to_string()
    }
}

/// 多段拼成一份 EVENT 播放列表（末尾不写 ENDLIST；MAP 只写第一段）
fn merge_playlists(parts: &[PlaylistPart]) -> String {
    let mut target: f64 = 6.0;
    for part in parts {
        for raw in part.text.split('\n') {
            let t = raw.trim();
            if let Some(v) = parse_extinf_line(t) {
                target = target.max(v.ceil().max(0.0));
            }
        }
    }
    let head: Vec<String> = vec![
        "#EXTM3U".to_string(),
        "#EXT-X-VERSION:7".to_string(),
        format!("#EXT-X-TARGETDURATION:{}", fmt_js_num(target)),
        "#EXT-X-MEDIA-SEQUENCE:0".to_string(),
        "#EXT-X-PLAYLIST-TYPE:EVENT".to_string(),
        "#EXT-X-START:TIME-OFFSET=0".to_string(),
    ];
    let mut body: Vec<String> = Vec::new();
    let mut map_written = false;
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            body.push("#EXT-X-DISCONTINUITY".to_string());
        }
        for raw in part.text.replace('\r', "").split('\n') {
            let line = raw.trim();
            if line.is_empty() || line == "#EXTM3U" {
                continue;
            }
            if [
                "#EXT-X-VERSION",
                "#EXT-X-TARGETDURATION",
                "#EXT-X-MEDIA-SEQUENCE",
                "#EXT-X-PLAYLIST-TYPE",
                "#EXT-X-ENDLIST",
            ]
            .iter()
            .any(|p| line.starts_with(p))
            {
                continue;
            }
            if line.starts_with("#EXT-X-MAP") {
                if map_written {
                    continue;
                }
                map_written = true;
                let uri = extract_uri_attr(line).unwrap_or_else(|| "init.mp4".to_string());
                body.push(format!(
                    "#EXT-X-MAP:URI=\"{}\"",
                    with_part(&basename_of(&uri), &part.name)
                ));
                continue;
            }
            if line.starts_with('#') {
                body.push(line.to_string());
                continue;
            }
            body.push(with_part(&basename_of(line), &part.name));
        }
    }
    let mut out = head;
    out.extend(body);
    out.push(String::new());
    out.join("\n")
}

fn fmt_js_num(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

fn extract_uri_attr(line: &str) -> Option<String> {
    let start = line.find("URI=\"")? + 5;
    let end = line[start..].find('"')? + start;
    Some(line[start..end].to_string())
}

/// 静态点播播放列表：按片源时长预列全部分片名（VOD + ENDLIST）；时长未知 → EVENT 不写 ENDLIST
fn static_vod_playlist_text(
    total_ms: i64,
    segments_hint: i64,
    container: Option<&str>,
    lead_ms: i64,
    start_ms: i64,
    token: &str,
) -> String {
    let unknown = total_ms <= 0;
    let container = container.unwrap_or("fmp4");
    let fmp4 = container == "fmp4";
    let ext = if fmp4 { "m4s" } else { "ts" };
    let seg_per_part: i64 = if lead_ms > 0 {
        std::cmp::max(1, (lead_ms as f64 / SEG_MS).ceil() as i64)
    } else {
        0
    };
    let remain_ms = std::cmp::max(0, total_ms - start_ms) as f64;
    let total_segs: i64 = if remain_ms > 0.0 {
        std::cmp::max(1, (remain_ms / SEG_MS).ceil() as i64)
    } else {
        std::cmp::max(1, segments_hint)
    };
    let t = encode_uri_component(token);
    let mut lines: Vec<String> = vec![
        "#EXTM3U".to_string(),
        format!("#EXT-X-VERSION:{}", if fmp4 { 7 } else { 3 }),
        format!("#EXT-X-TARGETDURATION:{}", fmt_js_num(SEG_MS / 1000.0)),
        "#EXT-X-MEDIA-SEQUENCE:0".to_string(),
        format!(
            "#EXT-X-PLAYLIST-TYPE:{}",
            if unknown { "EVENT" } else { "VOD" }
        ),
        "#EXT-X-START:TIME-OFFSET=0".to_string(),
    ];
    if fmp4 {
        let mid = if seg_per_part > 0 { "?part=p0&" } else { "?" };
        lines.push(format!("#EXT-X-MAP:URI=\"init.mp4{mid}t={t}\""));
    }
    let mut last_part: Option<String> = None;
    for i in 0..total_segs {
        let (part, local) = if seg_per_part > 0 {
            (format!("p{}", i / seg_per_part), i % seg_per_part)
        } else {
            (String::new(), i)
        };
        let q = if part.is_empty() {
            format!("?t={t}")
        } else {
            format!("?part={part}&t={t}")
        };
        if last_part.as_deref() != Some(part.as_str()) {
            if last_part.is_some() {
                lines.push("#EXT-X-DISCONTINUITY".to_string());
            }
            last_part = Some(part);
        }
        let dur = if !unknown && i == total_segs - 1 {
            ((remain_ms - i as f64 * SEG_MS) / 1000.0).max(0.1)
        } else {
            SEG_MS / 1000.0
        };
        lines.push(format!("#EXTINF:{dur:.3},"));
        lines.push(format!("seg{local:05}.{ext}{q}"));
    }
    if !unknown {
        lines.push("#EXT-X-ENDLIST".to_string());
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

async fn source_duration_ms_of(state: &Arc<KernelState>, item_id: &str) -> i64 {
    let item_id = item_id.to_string();
    let res = state
        .db
        .read(move |conn| {
            let mut st = conn.prepare("select duration from video_items where id = ?1")?;
            let mut rows = st.query([&item_id])?;
            match rows.next()? {
                Some(r) => Ok(opt_i64(r, "duration")?.unwrap_or(0)),
                None => Ok(0),
            }
        })
        .await;
    match res {
        Ok(v) => v.max(0),
        Err(_) => 0,
    }
}

/// 时长没入库时现场 ffprobe 一次并写回 `video_items`
async fn heal_duration_of(state: &Arc<KernelState>, item_id: &str) -> i64 {
    let Some(rel) = item_path(state, item_id).await else {
        return 0;
    };
    let Ok(abs) = resolve_any_path(&files_root(), Some(&rel)) else {
        return 0;
    };
    let meta = probe_video_meta(&abs).await;
    let ms = meta.duration_ms.unwrap_or(0);
    if ms <= 0 {
        return 0;
    }
    let iid = item_id.to_string();
    let (width, height, vcodec, acodec) = (
        meta.width,
        meta.height,
        meta.video_codec.clone(),
        meta.audio_codec.clone(),
    );
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "update video_items
                    set duration = ?1,
                        width = coalesce(width, ?2),
                        height = coalesce(height, ?3),
                        video_codec = coalesce(video_codec, ?4),
                        audio_codec = coalesce(audio_codec, ?5)
                  where id = ?6",
                params![ms, width, height, vcodec, acodec, iid],
            )?;
            Ok(())
        })
        .await;
    tracing::info!(
        item = %item_id,
        duration_ms = ms,
        height = ?meta.height,
        codec = ?meta.video_codec,
        "[player] 片源时长缺失，已现场探测并写回"
    );
    ms
}

async fn build_static_vod_playlist(
    state: &Arc<KernelState>,
    session: &str,
    row: &SessionRow,
    token: &str,
) -> Option<String> {
    let mut total_ms = source_duration_ms_of(state, &row.item_id).await;
    if total_ms <= 0 {
        total_ms = heal_duration_of(state, &row.item_id).await;
    }
    let (_actual_codec, actual_container) = actual_codec_of(state, session);
    let container = actual_container
        .or_else(|| row.container.clone())
        .unwrap_or_else(|| "fmp4".to_string());
    let lead_ms = std::cmp::max(0, row.lead_ms.unwrap_or(0));
    let start_ms = std::cmp::max(0, row.start_ms.unwrap_or(0));
    Some(static_vod_playlist_text(
        total_ms,
        row.segments,
        Some(&container),
        lead_ms,
        start_ms,
        token,
    ))
}

// ---------------------------------------------------------------- 并发控制与转码 pump

fn should_keep_ahead(pos: f64, transcoded_ms: f64, lead_ms: f64) -> bool {
    if lead_ms <= 0.0 {
        return false;
    }
    transcoded_ms - pos <= js_round(lead_ms * AHEAD_FACTOR)
}

async fn claim_job(state: &Arc<KernelState>) -> Option<SessionRow> {
    let job: Option<SessionRow> = state
        .db
        .read(|conn| {
            let mut st = conn.prepare(
                "select * from player_sessions where status = 'pending'
                  order by created_at desc, updated_at desc, rowid desc limit 1",
            )?;
            let mut rows = st.query([])?;
            match rows.next()? {
                Some(r) => Ok(Some(session_from_row(r)?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    let job = job?;
    let id = job.id.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "update player_sessions set status = 'running', updated_at = ?1
                  where id = ?2 and status = 'pending'",
                params![now_secs(), id],
            )?;
            Ok(())
        })
        .await;
    Some(job)
}

struct JobError {
    message: String,
    canceled: bool,
}

impl JobError {
    fn failed(m: impl Into<String>) -> Self {
        JobError {
            message: m.into(),
            canceled: false,
        }
    }
}

struct MediaFlags {
    hdr10: Option<i64>,
    hdr10plus: Option<i64>,
    hlg: Option<i64>,
    dolby_vision: Option<i64>,
    video_codec: Option<String>,
    audio_codec: Option<String>,
}

fn is_offline_path(rel_path: &str, prefixes: &[String]) -> bool {
    let p = rel_path.replace('\\', "/");
    !p.is_empty()
        && prefixes
            .iter()
            .any(|pre| p.starts_with(&pre.replace('\\', "/")))
}

async fn run_job_inner(state: &Arc<KernelState>, job: &SessionRow) -> Result<(), JobError> {
    let root = files_root();
    let rel = item_path(state, &job.item_id)
        .await
        .ok_or_else(|| JobError::failed("video item not found"))?;
    let src = resolve_any_path(&root, Some(&rel)).map_err(|e| JobError::failed(e.message))?;
    let prefixes = state
        .db
        .read(|conn| Ok(offline_smb_prefixes(conn)?))
        .await
        .unwrap_or_default();
    if is_offline_path(&rel, &prefixes) {
        return Err(JobError::failed("source offline"));
    }
    let tconf = state.config.get("video.transcode").unwrap_or(Value::Null);
    let hwaccel = {
        let v = tconf
            .get("hwaccel")
            .map(|v| js_string(Some(v)))
            .unwrap_or_default();
        if v.is_empty() { "auto".to_string() } else { v }
    };
    let dir = hls_root_of(state).join(&job.id);
    let flag: Option<i64> = {
        let iid = job.item_id.clone();
        state
            .db
            .read(move |conn| {
                let mut st = conn.prepare(
                    "select l.audio_normalize from video_items i
                       join video_libraries l on l.id = i.library_id
                      where i.id = ?1",
                )?;
                let mut rows = st.query([&iid])?;
                match rows.next()? {
                    Some(r) => Ok(opt_i64(r, "audio_normalize")?),
                    None => Ok(None),
                }
            })
            .await
            .ok()
            .flatten()
    };
    let normalize = match job.audio_normalize_effective {
        Some(v) => v == 1,
        None => match job.audio_normalize {
            Some(v) => v == 1,
            None => flag == Some(1),
        },
    };
    let media: MediaFlags = {
        let iid = job.item_id.clone();
        state
            .db
            .read(move |conn| {
                let mut st = conn.prepare(
                    "select is_4k, hdr10, hdr10plus, hlg, dolby_vision, dolby_atmos,
                            video_codec, audio_codec
                       from video_items where id = ?1",
                )?;
                let mut rows = st.query([&iid])?;
                match rows.next()? {
                    Some(r) => Ok(MediaFlags {
                        hdr10: opt_i64(r, "hdr10")?,
                        hdr10plus: opt_i64(r, "hdr10plus")?,
                        hlg: opt_i64(r, "hlg")?,
                        dolby_vision: opt_i64(r, "dolby_vision")?,
                        video_codec: opt_str(r, "video_codec")?,
                        audio_codec: opt_str(r, "audio_codec")?,
                    }),
                    None => Ok(MediaFlags {
                        hdr10: None,
                        hdr10plus: None,
                        hlg: None,
                        dolby_vision: None,
                        video_codec: None,
                        audio_codec: None,
                    }),
                }
            })
            .await
            .unwrap_or(MediaFlags {
                hdr10: None,
                hdr10plus: None,
                hlg: None,
                dolby_vision: None,
                video_codec: None,
                audio_codec: None,
            })
    };
    let on = |v: Option<i64>| v == Some(1);
    let tone_map_enabled = job.tone_map.is_none() || job.tone_map == Some(1);
    let source_hdr =
        on(media.dolby_vision) || on(media.hdr10) || on(media.hdr10plus) || on(media.hlg);
    let tone_map_requested = job.tone_map.is_some() && job.tone_map == Some(1);
    let passthrough = job.preset == "original" && !(tone_map_requested && source_hdr);
    let hdr_to_sdr = !passthrough && (job.force_sdr == Some(1) || (tone_map_enabled && source_hdr));
    let requested_codec = job.codec.clone().unwrap_or_else(|| "h264".to_string());
    let effective_codec = requested_codec;
    let audio_index = job.audio_index.unwrap_or(0) as f64;
    {
        let jid = job.id.clone();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update player_sessions set hdr_to_sdr = ?1 where id = ?2",
                    params![if hdr_to_sdr { 1i64 } else { 0 }, jid],
                )?;
                Ok(())
            })
            .await;
    }
    let mut filters: Vec<String> = Vec::new();
    if normalize {
        filters.push("dynaudnorm".to_string());
    }
    if job.audio_downmix == Some(1) {
        filters.push("aformat=channel_layouts=stereo".to_string());
    }
    let lead_ms = std::cmp::max(0, job.lead_ms.unwrap_or(0));
    let start_ms = std::cmp::max(0, job.start_ms.unwrap_or(0));
    let parts = produced_parts_of(state, &job.id, lead_ms);
    let already_ms = transcoded_ms_of(&parts);
    let transcoded_ms = start_ms + already_ms;
    let total_ms = if lead_ms > 0 {
        source_duration_ms_of(state, &job.item_id).await
    } else {
        0
    };
    let out_dir = if lead_ms > 0 {
        dir.join(format!("p{}", parts.len()))
    } else {
        dir.clone()
    };
    lock(&G.active_out_dir).insert(job.id.clone(), out_dir.to_string_lossy().to_string());
    let bridge = MediaBridge::new();
    let res = bridge
        .hls(
            &src,
            &out_dir.to_string_lossy(),
            HlsOptions {
                preset: Some(job.preset.clone()),
                codec: Some(effective_codec.clone()),
                subtitle: job.subtitle.clone(),
                audio_filter: if filters.is_empty() {
                    None
                } else {
                    Some(filters.join(","))
                },
                timeout_ms: None,
                audio_index: Some(audio_index),
                hdr_to_sdr: Some(hdr_to_sdr),
                tone_map: Some(tone_map_enabled),
                passthrough: Some(passthrough),
                src_video_codec: media.video_codec.clone(),
                src_audio_codec: media.audio_codec.clone(),
                seek_ms: if lead_ms > 0 || start_ms > 0 {
                    Some(transcoded_ms as f64)
                } else {
                    None
                },
                limit_ms: if lead_ms > 0 {
                    Some(lead_ms as f64)
                } else {
                    None
                },
                hwaccel: Some(hwaccel.clone()),
                height: None,
            },
        )
        .await
        .map_err(|e| JobError {
            canceled: e.code == "E_CANCELED",
            message: e.message.clone(),
        })?;
    tracing::info!(
        session = %job.id,
        encoder = ?res.encoder,
        decoder = ?res.decoder,
        pipeline = ?res.pipeline,
        vendor = ?res.vendor,
        hdr_to_sdr,
        audio_normalize = normalize,
        codec = ?res.codec,
        ms = res.ms,
        "player hls done"
    );
    let done_parts = produced_parts_of(state, &job.id, lead_ms);
    let done_ms = start_ms + transcoded_ms_of(&done_parts);
    let more = lead_ms > 0 && total_ms > 0 && done_ms < total_ms - 1000;
    let poll = lock(&G.last_poll).get(&job.id).copied();
    let keep_going = more
        && poll
            .map(|(at, pos)| {
                now_ms() - at < POLL_ACTIVE_MS
                    && should_keep_ahead(pos, done_ms as f64, lead_ms as f64)
            })
            .unwrap_or(false);
    let segments = if lead_ms > 0 {
        segment_count_of(&done_parts)
    } else {
        res.segments as i64
    };
    let status = if more {
        if keep_going { "pending" } else { "paused" }
    } else {
        "done"
    };
    let codec_final = res.codec.clone().unwrap_or_else(|| effective_codec.clone());
    let container_final = res.container.clone().unwrap_or_else(|| "fmp4".to_string());
    let jid = job.id.clone();
    state
        .db
        .write(move |tx| {
            tx.execute(
                "update player_sessions
                    set status = ?1, segments = ?2, codec = ?3, container = ?4, updated_at = ?5
                  where id = ?6 and status <> 'canceled'",
                params![
                    status,
                    segments,
                    codec_final,
                    container_final,
                    now_secs(),
                    jid
                ],
            )?;
            Ok(())
        })
        .await
        .map_err(|e| JobError::failed(e.to_string()))?;
    Ok(())
}

async fn run_job(state: Arc<KernelState>, job: SessionRow) {
    let outcome = run_job_inner(&state, &job).await;
    if let Err(err) = outcome {
        if !err.canceled {
            tracing::warn!(session = %job.id, err = %err.message, "player hls failed");
        }
        let id = job.id.clone();
        let canceled = err.canceled;
        let message = if canceled {
            "superseded".to_string()
        } else {
            err.message.chars().take(500).collect::<String>()
        };
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update player_sessions set status = ?1, error = ?2, updated_at = ?3 where id = ?4",
                    params![
                        if canceled { "canceled" } else { "failed" },
                        message,
                        now_secs(),
                        id
                    ],
                )?;
                Ok(())
            })
            .await;
    }
    lock(&G.active_out_dir).remove(&job.id);
}

fn pump(state: Arc<KernelState>) {
    if G.claiming.swap(true, Ordering::SeqCst) {
        return;
    }
    tokio::spawn(async move {
        loop {
            if (lock(&G.jobs).len() as f64) >= max_jobs() {
                break;
            }
            let Some(job) = claim_job(&state).await else {
                break;
            };
            let id = job.id.clone();
            lock(&G.jobs).insert(id.clone());
            let st = state.clone();
            tokio::spawn(async move {
                run_job(st.clone(), job).await;
                lock(&G.jobs).remove(&id);
                pump(st);
            });
        }
        G.claiming.store(false, Ordering::SeqCst);
    });
}

// ---------------------------------------------------------------- 抢占 / 交接 / 清理

fn session_out_dir_of(state: &KernelState, id: &str) -> PathBuf {
    if let Some(remembered) = lock(&G.active_out_dir).get(id).cloned() {
        return PathBuf::from(remembered);
    }
    let parts = parts_of(state, id);
    let base = session_dir_of(state, id);
    if parts.is_empty() {
        base
    } else {
        base.join(format!("p{}", parts.len()))
    }
}

/// 会话是否已经有可播的播放列表（分段 / 整片两种目录都算）
fn has_playable_playlist(state: &KernelState, id: &str) -> bool {
    for root in [
        session_dir_of(state, id),
        state.data_dir.join("hls").join(id),
    ] {
        if let Ok(text) = std::fs::read_to_string(root.join("index.m3u8"))
            && text.contains("#EXTINF")
        {
            return true;
        }
        for name in part_dirs(&root) {
            if let Ok(text) = std::fs::read_to_string(root.join(&name).join("index.m3u8"))
                && text.contains("#EXTINF")
            {
                return true;
            }
        }
    }
    false
}

async fn kill_session(state: &Arc<KernelState>, id: &str, dir: &str) {
    let id_owned = id.to_string();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "update player_sessions set status = 'canceled', error = 'superseded', updated_at = ?1
                  where id = ?2 and status <> 'canceled'",
                params![now_secs(), id_owned],
            )?;
            Ok(())
        })
        .await;
    let bridge = MediaBridge::new();
    let _ = bridge.cancel(dir).await;
    tracing::info!(session = %id, dir = %dir, "[player] 取消旧转码");
}

struct Handoff {
    old_id: String,
    old_dir: String,
}

async fn cancel_when_replacement_ready(state: Arc<KernelState>, handoff: Handoff, new_id: String) {
    let deadline = now_ms() + 5_000;
    while now_ms() < deadline {
        tokio::time::sleep(Duration::from_millis(350)).await;
        let jid = new_id.clone();
        let st: Option<String> = state
            .db
            .read(move |conn| {
                let mut s = conn.prepare("select status from player_sessions where id = ?1")?;
                let mut rows = s.query([&jid])?;
                match rows.next()? {
                    Some(r) => Ok(Some(r.get::<_, String>(0)?)),
                    None => Ok(None),
                }
            })
            .await
            .ok()
            .flatten();
        let Some(st) = st else { return };
        if st == "failed" || st == "canceled" {
            tracing::info!(
                old = %handoff.old_id,
                session = %new_id,
                "[player] 新会话未就绪，保留旧会话继续播"
            );
            return;
        }
        if has_playable_playlist(&state, &new_id) || st == "done" {
            kill_session(&state, &handoff.old_id, &handoff.old_dir).await;
            return;
        }
    }
    kill_session(&state, &handoff.old_id, &handoff.old_dir).await;
}

async fn supersede_older(state: &Arc<KernelState>, item_id: &str) -> Option<Handoff> {
    let iid = item_id.to_string();
    let rows: Vec<(String, String)> = state
        .db
        .read(move |conn| {
            let mut s = conn.prepare(
                "select id, status from player_sessions
                  where item_id = ?1 and status in ('pending', 'running', 'paused')",
            )?;
            let mut r = s.query([&iid])?;
            let mut out = Vec::new();
            while let Some(row) = r.next()? {
                out.push((row.get::<_, String>(0)?, row.get::<_, String>(1)?));
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let now = now_ms();
    let mut keep: Option<(String, i64)> = None;
    for (id, status) in &rows {
        if status != "running" {
            continue;
        }
        if let Some((at, _)) = lock(&G.last_poll).get(id).copied() {
            if now - at > 15_000 {
                continue;
            }
            if keep.as_ref().map(|k| at > k.1).unwrap_or(true) {
                keep = Some((id.clone(), at));
            }
        }
    }
    let mut handoff: Option<Handoff> = None;
    for (id, status) in &rows {
        lock(&G.last_poll).remove(id);
        if status == "paused" {
            continue;
        }
        let dir = session_out_dir_of(state, id).to_string_lossy().to_string();
        if status == "running" && keep.as_ref().map(|k| &k.0 == id).unwrap_or(false) {
            tracing::info!(session = %id, dir = %dir, "[player] 旧转码延后取消（等新会话首片）");
            handoff = Some(Handoff {
                old_id: id.clone(),
                old_dir: dir,
            });
            continue;
        }
        kill_session(state, id, &dir).await;
    }
    handoff
}

async fn reclaim_gpu_from_stale_items(state: &Arc<KernelState>, keep_item_id: &str) -> usize {
    let kid = keep_item_id.to_string();
    let rows: Vec<(String, String)> = state
        .db
        .read(move |conn| {
            let mut s = conn.prepare(
                "select id, item_id from player_sessions
                  where status = 'running' and item_id <> ?1",
            )?;
            let mut r = s.query([&kid])?;
            let mut out = Vec::new();
            while let Some(row) = r.next()? {
                out.push((row.get::<_, String>(0)?, row.get::<_, String>(1)?));
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let now = now_ms();
    let mut killed = 0usize;
    for (id, item) in rows {
        if let Some((at, _)) = lock(&G.last_poll).get(&id).copied()
            && now - at <= 10_000
        {
            continue;
        }
        lock(&G.last_poll).remove(&id);
        let dir = session_out_dir_of(state, &id).to_string_lossy().to_string();
        kill_session(state, &id, &dir).await;
        killed += 1;
        tracing::info!(session = %id, item = %item, "[player] 收掉上一部片的转码（腾出 GPU 闸）");
    }
    killed
}

async fn item_path(state: &Arc<KernelState>, item_id: &str) -> Option<String> {
    let iid = item_id.to_string();
    state
        .db
        .read(move |conn| {
            let mut s = conn.prepare("select rel_path from video_items where id = ?1")?;
            let mut r = s.query([&iid])?;
            match r.next()? {
                Some(row) => Ok(opt_str(row, "rel_path")?),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten()
}

async fn sweep_hls(state: &Arc<KernelState>) -> usize {
    let t = now_secs();
    let rows: Vec<String> = state
        .db
        .read(move |conn| {
            let mut s = conn.prepare(
                "select id from player_sessions
                  where (status in ('done', 'failed', 'canceled') and updated_at < ?1)
                     or (status = 'paused' and updated_at < ?2)
                     or (status in ('pending', 'running') and created_at < ?3)",
            )?;
            let mut r = s.query(params![
                t - HLS_TTL_DONE_SEC,
                t - HLS_TTL_PAUSED_SEC,
                t - HLS_TTL_STALE_SEC
            ])?;
            let mut out = Vec::new();
            while let Some(row) = r.next()? {
                out.push(row.get::<_, String>(0)?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let root = hls_root_of(state);
    if !rows.is_empty() {
        let root_c = root.clone();
        let rows_c = rows.clone();
        let _ = tokio::task::spawn_blocking(move || {
            for id in &rows_c {
                let _ = std::fs::remove_dir_all(root_c.join(id));
            }
        })
        .await;
    }
    for id in &rows {
        let id2 = id.clone();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute("delete from player_sessions where id = ?1", [&id2])?;
                Ok(())
            })
            .await;
    }
    // 孤儿目录：会话行已经不在了，按最后修改时间收
    let alive: HashSet<String> = state
        .db
        .read(|conn| {
            let mut s = conn.prepare("select id from player_sessions")?;
            let mut r = s.query([])?;
            let mut out = HashSet::new();
            while let Some(row) = r.next()? {
                out.insert(row.get::<_, String>(0)?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let root_c = root.clone();
    let _ = tokio::task::spawn_blocking(move || {
        let Ok(rd) = std::fs::read_dir(&root_c) else {
            return;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if alive.contains(&name) {
                continue;
            }
            let dir = root_c.join(&name);
            let Ok(md) = std::fs::metadata(&dir) else {
                continue;
            };
            if !md.is_dir() {
                continue;
            }
            let mtime_ms = md
                .modified()
                .ok()
                .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            if t * 1000 - mtime_ms < HLS_TTL_STALE_SEC * 1000 {
                continue;
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    })
    .await;
    if !rows.is_empty() {
        tracing::info!(removed = rows.len(), "player hls sessions swept");
    }
    rows.len()
}

// ---------------------------------------------------------------- 响应辅助

fn hls_bytes_response(bytes: Vec<u8>, content_type: &'static str) -> Response {
    let mut res = Response::new(Body::from(bytes));
    *res.status_mut() = StatusCode::OK;
    res.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

/// `reply.code(404).send({ error: Err.notFound })`（无 message）
fn not_found_bare(rid: &str) -> Response {
    let err = ApiError::code(ErrorCode::NotFound, ErrorCode::NotFound.message()).without_message();
    error_response(&err, rid)
}

// ---------------------------------------------------------------- 路由处理

async fn player_session_create(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let item_id = body
        .get("id")
        .map(|v| js_string(Some(v)))
        .unwrap_or_default();
    let item = if !item_id.is_empty() {
        item_path(&state, &item_id).await
    } else {
        None
    };
    let Some(item) = item else {
        return error_response(
            &ApiError::code(ErrorCode::NotFound, "video not found"),
            &rid,
        );
    };
    if !MediaBridge::new().available() {
        return error_response(
            &ApiError::code(ErrorCode::MediaUnavailable, "缺少 ffmpeg / media sidecar"),
            &rid,
        );
    }
    let src_abs = match resolve_any_path(&files_root(), Some(&item)) {
        Ok(p) => p,
        Err(e) => return error_response(&e, &rid),
    };
    let prefixes = state
        .db
        .read(|conn| Ok(offline_smb_prefixes(conn)?))
        .await
        .unwrap_or_default();
    if is_offline_path(&item, &prefixes) {
        return error_response(&ApiError::code(ErrorCode::NotFound, "source offline"), &rid);
    }
    if !Path::new(&src_abs).exists() {
        return error_response(
            &ApiError::code(ErrorCode::NotFound, "source file missing"),
            &rid,
        );
    }
    // 字幕：内嵌轨（#embedded:N）先抽缓存；外挂字幕只认同目录、且在字幕列表里的文件名
    let mut subtitle: Option<String> = None;
    let sub_raw = body
        .get("subtitle")
        .map(|v| js_string(Some(v)))
        .unwrap_or_default();
    if !sub_raw.is_empty() {
        if let Some(emb) = embedded_index(&sub_raw) {
            let mt: i64 = {
                let iid = item_id.clone();
                state
                    .db
                    .read(move |conn| {
                        let mut s = conn.prepare("select mtime from video_items where id = ?1")?;
                        let mut r = s.query([&iid])?;
                        match r.next()? {
                            Some(row) => Ok(opt_i64(row, "mtime")?.unwrap_or(0)),
                            None => Ok(0),
                        }
                    })
                    .await
                    .unwrap_or(0)
            };
            match ensure_embedded_file(&state.data_dir, &src_abs, mt, emb).await {
                Some(p) => subtitle = Some(p.to_string_lossy().to_string()),
                None => {
                    return error_response(
                        &ApiError::code(ErrorCode::BadRequest, "subtitle not found"),
                        &rid,
                    );
                }
            }
        } else {
            let hit = list_subtitles(Path::new(&src_abs))
                .into_iter()
                .find(|s| s.name == sub_raw);
            match hit {
                Some(h) => {
                    let dir = Path::new(&src_abs)
                        .parent()
                        .map(|p| p.to_path_buf())
                        .unwrap_or_default();
                    subtitle = Some(dir.join(&h.name).to_string_lossy().to_string());
                }
                None => {
                    return error_response(
                        &ApiError::code(ErrorCode::BadRequest, "subtitle not found"),
                        &rid,
                    );
                }
            }
        }
    }
    let id = uuid::Uuid::new_v4().to_string();
    let ts = now_secs();
    let pq = &*PLAY_QUALITY;
    let codec_raw = body
        .get("codec")
        .map(|v| js_string(Some(v)))
        .unwrap_or_default();
    let codec = if pq.codec_row(&codec_raw).is_some() {
        codec_raw
    } else {
        pq.default_codec.clone()
    };
    let preset_raw = body
        .get("preset")
        .map(|v| js_string(Some(v)))
        .unwrap_or_default();
    let preset = if pq.presets.iter().any(|p| p.key == preset_raw) {
        preset_raw
    } else {
        pq.default_preset.clone()
    };
    let audio_normalize: Option<i64> = body
        .get("audioNormalize")
        .and_then(|v| v.as_bool())
        .map(|b| if b { 1 } else { 0 });
    let audio_downmix: Option<i64> = body
        .get("audioDownmix")
        .and_then(|v| v.as_bool())
        .map(|b| if b { 1 } else { 0 });
    let library_flags: Option<i64> = {
        let iid = item_id.clone();
        state
            .db
            .read(move |conn| {
                let mut s = conn.prepare(
                    "select l.audio_normalize from video_items i
                       join video_libraries l on l.id = i.library_id
                      where i.id = ?1",
                )?;
                let mut r = s.query([&iid])?;
                match r.next()? {
                    Some(row) => Ok(opt_i64(row, "audio_normalize")?),
                    None => Ok(None),
                }
            })
            .await
            .ok()
            .flatten()
    };
    let audio_normalize_effective: i64 = match audio_normalize {
        None => {
            if library_flags == Some(1) {
                1
            } else {
                0
            }
        }
        Some(v) => v,
    };
    let n = body
        .get("audioIndex")
        .map(|v| js_number(Some(v)))
        .unwrap_or(f64::NAN);
    let audio_index: i64 = if n.is_finite() && n.fract() == 0.0 && n >= 0.0 {
        n as i64
    } else {
        0
    };
    let tone_map: Option<i64> = body
        .get("toneMap")
        .and_then(|v| v.as_bool())
        .map(|b| if b { 1 } else { 0 });
    let force_sdr: i64 = if body.get("forceSdr").and_then(|v| v.as_bool()) == Some(true) {
        1
    } else {
        0
    };
    let raw_lead = match body.get("leadMinutes") {
        Some(Value::Null) | None => DEFAULT_LEAD_MINUTES,
        Some(v) => js_number(Some(v)),
    };
    let lead_min = if raw_lead.is_finite() && raw_lead > 0.0 {
        js_round(raw_lead).min(60.0)
    } else {
        DEFAULT_LEAD_MINUTES
    };
    let lead_ms = (lead_min * 60_000.0) as i64;
    let src_ms = source_duration_ms_of(&state, &item_id).await;
    let raw_start_num = body
        .get("startMs")
        .map(|v| js_number(Some(v)))
        .unwrap_or(f64::NAN);
    let raw_start_num = if raw_start_num.is_finite() && raw_start_num != 0.0 {
        raw_start_num
    } else {
        0.0
    };
    let raw_start = std::cmp::max(0, js_round(raw_start_num) as i64);
    let start_ms = if src_ms > 0 {
        std::cmp::min(raw_start, std::cmp::max(0, src_ms - 1000))
    } else {
        raw_start
    };
    // 同参数会话复用（done 秒开；pending/running 共用产物边转边播）
    let dupe: Option<SessionRow> = {
        let p_item = item_id.clone();
        let p_preset = preset.clone();
        let p_codec = codec.clone();
        let p_sub = subtitle.clone().unwrap_or_default();
        let an = audio_normalize.unwrap_or(-1);
        let ad = audio_downmix.unwrap_or(0);
        let tm = tone_map.unwrap_or(-1);
        state
            .db
            .read(move |conn| {
                let mut s = conn.prepare(
                    "select * from player_sessions
                      where item_id = ?1 and preset = ?2 and codec = ?3
                        and coalesce(audio_index, 0) = ?4
                        and coalesce(audio_normalize, -1) = ?5
                        and coalesce(audio_normalize_effective, -1) = ?6
                        and coalesce(audio_downmix, 0) = ?7
                        and coalesce(tone_map, -1) = ?8
                        and coalesce(force_sdr, 0) = ?9
                        and coalesce(subtitle, '') = ?10
                        and coalesce(lead_ms, 0) = ?11
                        and coalesce(start_ms, 0) = ?12
                        and status in ('pending', 'running', 'paused', 'done')
                        and created_at > ?13
                      order by created_at desc limit 1",
                )?;
                let mut r = s.query(params![
                    p_item,
                    p_preset,
                    p_codec,
                    audio_index,
                    an,
                    audio_normalize_effective,
                    ad,
                    tm,
                    force_sdr,
                    p_sub,
                    lead_ms,
                    start_ms,
                    ts - 7 * 86400
                ])?;
                match r.next()? {
                    Some(row) => Ok(Some(session_from_row(row)?)),
                    None => Ok(None),
                }
            })
            .await
            .ok()
            .flatten()
    };
    if let Some(dupe) = dupe {
        pump(state.clone());
        let token = hls_token(&state, &dupe.id);
        return json_ok(json!({
            "id": dupe.id,
            "url": url_of(&dupe.id, Some(&token)),
            "startedMs": dupe.start_ms.unwrap_or(0),
        }));
    }
    let handoff = supersede_older(&state, &item_id).await;
    let _ = reclaim_gpu_from_stale_items(&state, &item_id).await;
    let insert_res = {
        let (p_id, p_item, p_preset, p_codec, p_sub) = (
            id.clone(),
            item_id.clone(),
            preset.clone(),
            codec.clone(),
            subtitle.clone(),
        );
        state
            .db
            .write(move |tx| {
                tx.execute(
                    "insert into player_sessions
                       (id, item_id, preset, codec, subtitle, audio_normalize, audio_normalize_effective,
                        audio_downmix, audio_index, tone_map, force_sdr, hdr_to_sdr, lead_ms, start_ms,
                        status, created_at, updated_at)
                     values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, 'pending', ?15, ?16)",
                    params![
                        p_id,
                        p_item,
                        p_preset,
                        p_codec,
                        p_sub,
                        audio_normalize,
                        audio_normalize_effective,
                        audio_downmix,
                        audio_index,
                        tone_map,
                        force_sdr,
                        force_sdr,
                        lead_ms,
                        start_ms,
                        ts,
                        ts
                    ],
                )?;
                Ok(())
            })
            .await
    };
    if let Err(e) = insert_res {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    tracing::info!(
        session = %id,
        item = %item_id,
        preset = %preset,
        codec = %codec,
        "player session created"
    );
    if let Some(handoff) = handoff {
        let st = state.clone();
        let new_id = id.clone();
        tokio::spawn(async move {
            cancel_when_replacement_ready(st, handoff, new_id).await;
        });
    }
    pump(state.clone());
    let token = hls_token(&state, &id);
    json_ok(json!({
        "id": id,
        "url": url_of(&id, Some(&token)),
        "startedMs": start_ms,
    }))
}

async fn player_session_get(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let pos_num = q.get("pos").map(|v| js_number(Some(v))).unwrap_or(f64::NAN);
    let pos = if pos_num.is_finite() && pos_num != 0.0 {
        pos_num.max(0.0)
    } else {
        0.0
    };
    let id = q.get("id").map(|v| js_string(Some(v))).unwrap_or_default();
    let row: Option<SessionRow> = {
        let id2 = id.clone();
        state
            .db
            .read(move |conn| {
                let mut s = conn.prepare("select * from player_sessions where id = ?1")?;
                let mut r = s.query([&id2])?;
                match r.next()? {
                    Some(row) => Ok(Some(session_from_row(row)?)),
                    None => Ok(None),
                }
            })
            .await
            .ok()
            .flatten()
    };
    let Some(mut row) = row else {
        return error_response(
            &ApiError::code(ErrorCode::NotFound, "session not found"),
            &rid,
        );
    };
    {
        let mut lp = lock(&G.last_poll);
        lp.insert(row.id.clone(), (now_ms(), pos));
        if lp.len() > 64 {
            let cutoff = now_ms() - 30 * 60_000;
            lp.retain(|_, (at, _)| *at > cutoff);
        }
    }
    let lead_ms = std::cmp::max(0, row.lead_ms.unwrap_or(0));
    let start_ms = std::cmp::max(0, row.start_ms.unwrap_or(0));
    let parts = produced_parts_of(&state, &row.id, lead_ms);
    let done_ms = transcoded_ms_of(&parts);
    let transcoded_ms = start_ms + done_ms;
    if lead_ms > 0 && row.status == "paused" && done_ms > 0 {
        let total = source_duration_ms_of(&state, &row.item_id).await;
        let threshold = 30_000.0_f64.max(js_round(lead_ms as f64 / 2.0));
        if (transcoded_ms as f64) < (total as f64) - 1000.0
            && (pos + threshold >= transcoded_ms as f64
                || should_keep_ahead(pos, transcoded_ms as f64, lead_ms as f64))
        {
            let jid = row.id.clone();
            let _ = state
                .db
                .write(move |tx| {
                    tx.execute(
                        "update player_sessions set status = 'pending', updated_at = ?1
                          where id = ?2 and status = 'paused'",
                        params![now_secs(), jid],
                    )?;
                    Ok(())
                })
                .await;
            row.status = "pending".to_string();
            pump(state.clone());
        }
    }
    if row.status == "running" || row.status == "pending" || row.status == "paused" {
        let (ac, ac_container) = actual_codec_of(&state, &row.id);
        if let Some(ac) = ac
            && row.codec.as_deref() != Some(ac.as_str())
        {
            row.codec = Some(ac);
            if let Some(c) = ac_container {
                row.container = Some(c);
            }
            let jid = row.id.clone();
            let codec_v = row.codec.clone();
            let container_v = row.container.clone();
            let _ = state
                .db
                .write(move |tx| {
                    tx.execute(
                        "update player_sessions set codec = ?1, container = ?2 where id = ?3",
                        params![codec_v, container_v, jid],
                    )?;
                    Ok(())
                })
                .await;
        }
    }
    let token = hls_token(&state, &row.id);
    json_ok(to_item(&row, Some(&token), transcoded_ms))
}

fn valid_session_id(s: &str) -> bool {
    s.len() == 36 && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

fn valid_hls_file(file: &str) -> bool {
    if file == "index.m3u8" || file == "init.mp4" {
        return true;
    }
    let Some(rest) = file.strip_prefix("seg") else {
        return false;
    };
    let Some((digits, ext)) = rest.split_once('.') else {
        return false;
    };
    digits.len() == 5 && digits.bytes().all(|b| b.is_ascii_digit()) && (ext == "ts" || ext == "m4s")
}

fn valid_part(part: &str) -> bool {
    part.len() >= 2
        && part.len() <= 4
        && part.starts_with('p')
        && part[1..].bytes().all(|b| b.is_ascii_digit())
}

fn with_token(line: &str, token: &str) -> String {
    if line.is_empty() {
        return line.to_string();
    }
    let t = encode_uri_component(token);
    if line.starts_with('#') {
        if let Some(start) = line.find("URI=\"") {
            let rest_start = start + 5;
            if let Some(rel_end) = line[rest_start..].find('"') {
                let end = rest_start + rel_end;
                let uri = &line[rest_start..end];
                if uri.is_empty() {
                    return line.to_string();
                }
                let sep = if uri.contains('?') { '&' } else { '?' };
                let mut out = String::new();
                out.push_str(&line[..rest_start]);
                out.push_str(uri);
                out.push(sep);
                out.push_str("t=");
                out.push_str(&t);
                out.push_str(&line[end..]);
                return out;
            }
        }
        return line.to_string();
    }
    let sep = if line.contains('?') { '&' } else { '?' };
    format!("{line}{sep}t={t}")
}

fn produced_of(p: &Path) -> i64 {
    match std::fs::read_dir(p) {
        Ok(rd) => rd
            .flatten()
            .filter(|e| {
                let n = e.file_name().to_string_lossy().to_string();
                let Some(rest) = n.strip_prefix("seg") else {
                    return false;
                };
                let Some((d, ext)) = rest.split_once('.') else {
                    return false;
                };
                d.len() == 5
                    && d.bytes().all(|b| b.is_ascii_digit())
                    && (ext == "m4s" || ext == "ts")
            })
            .count() as i64,
        Err(_) => -1,
    }
}

async fn player_hls_file(
    State(state): State<Arc<KernelState>>,
    AxumPath((session, file)): AxumPath<(String, String)>,
    req: Request,
) -> Response {
    let rid = request_id_of(&req);
    if !valid_session_id(&session) || !valid_hls_file(&file) {
        return not_found_bare(&rid);
    }
    let session_status: Option<String> = {
        let sid = session.clone();
        state
            .db
            .read(move |conn| {
                let mut s = conn.prepare("select status from player_sessions where id = ?1")?;
                let mut r = s.query([&sid])?;
                match r.next()? {
                    Some(row) => Ok(Some(row.get::<_, String>(0)?)),
                    None => Ok(None),
                }
            })
            .await
            .ok()
            .flatten()
    };
    let Some(session_status) = session_status else {
        return error_response(
            &ApiError::code(ErrorCode::NotFound, "session not ready"),
            &rid,
        );
    };
    if session_status == "failed" || session_status == "canceled" {
        return error_response(
            &ApiError::code(ErrorCode::NotFound, "session not ready"),
            &rid,
        );
    }
    let mut live_status = session_status.clone();
    let q = parse_query(req.uri().query());
    let part_raw = q
        .get("part")
        .map(|v| js_string(Some(v)))
        .unwrap_or_default();
    let part = if valid_part(&part_raw) {
        part_raw
    } else {
        String::new()
    };
    let hls_root = hls_root_of(&state);
    let scope = |root: PathBuf| {
        if part.is_empty() {
            root
        } else {
            root.join(&part)
        }
    };
    let mut abs = scope(hls_root.join(&session)).join(&file);
    if !abs.exists() {
        let fallback = scope(state.data_dir.join("hls").join(&session)).join(&file);
        if fallback.exists() {
            abs = fallback;
        }
    }
    let is_playlist = file == "index.m3u8";
    let mut passthrough_list: Option<Vec<u8>> = None;
    if is_playlist {
        let sid = session.clone();
        let full: Option<SessionRow> = state
            .db
            .read(move |conn| {
                let mut s = conn.prepare("select * from player_sessions where id = ?1")?;
                let mut r = s.query([&sid])?;
                match r.next()? {
                    Some(row) => Ok(Some(session_from_row(row)?)),
                    None => Ok(None),
                }
            })
            .await
            .ok()
            .flatten();
        if let Some(full) = full {
            if full.preset == "original" {
                let parts = produced_parts_of(
                    &state,
                    &session,
                    std::cmp::max(0, full.lead_ms.unwrap_or(0)),
                );
                if !parts.is_empty() {
                    passthrough_list = Some(merge_playlists(&parts).into_bytes());
                }
            } else {
                let token = hls_token(&state, &session);
                if let Some(vod) = build_static_vod_playlist(&state, &session, &full, &token).await
                {
                    tracing::info!(
                        session = %session,
                        codec = ?full.codec,
                        container = ?full.container,
                        lead_ms = ?full.lead_ms,
                        start_ms = ?full.start_ms,
                        segments = vod.matches("#EXTINF").count(),
                        "[player] 静态 VOD 播放列表已生成"
                    );
                    return hls_bytes_response(vod.into_bytes(), "application/vnd.apple.mpegurl");
                }
            }
        }
    }
    let parts = if is_playlist {
        parts_of(&state, &session)
    } else {
        Vec::new()
    };
    let mut body: Option<Vec<u8>> = passthrough_list.or_else(|| {
        if is_playlist && !parts.is_empty() {
            Some(merge_playlists(&parts).into_bytes())
        } else {
            None
        }
    });
    let is_init = file == "init.mp4";
    let wait_start = now_ms();
    let produced_before = produced_of(&scope(hls_root_of(&state).join(&session)));
    let want_index: i64 = file
        .strip_prefix("seg")
        .and_then(|r| r.split('.').next())
        .and_then(|d| d.parse::<i64>().ok())
        .unwrap_or(-1);
    let mut waited_ms: i64 = 0;
    if body.is_none() && is_init {
        tracing::info!(
            session = %session,
            part = %part,
            status = %live_status,
            produced_before,
            "[player] init 缺片，开始等待"
        );
    }
    if body.is_none() {
        if !is_playlist && !part.is_empty() && live_status == "paused" {
            let have = parts_of(&state, &session);
            let cur = format!("p{}", have.len().saturating_sub(1));
            if part == format!("p{}", have.len()) || part == cur {
                let sid = session.clone();
                let _ = state
                    .db
                    .write(move |tx| {
                        tx.execute(
                            "update player_sessions set status = 'pending', updated_at = ?1
                              where id = ?2 and status = 'paused'",
                            params![now_secs(), sid],
                        )?;
                        Ok(())
                    })
                    .await;
                live_status = "pending".to_string();
                pump(state.clone());
            }
        }
        let wait_ms: i64 = if is_playlist { 2_000 } else { 30_000 };
        let deadline = now_ms() + wait_ms;
        loop {
            body = tokio::fs::read(&abs).await.ok();
            waited_ms = now_ms() - wait_start;
            let ready = if is_playlist {
                body.as_ref()
                    .map(|b| String::from_utf8_lossy(b).contains("#EXTINF"))
                    .unwrap_or(false)
            } else {
                body.as_ref().map(|b| !b.is_empty()).unwrap_or(false)
            };
            if ready {
                break;
            }
            let still_working = live_status == "pending" || live_status == "running";
            if (is_playlist && !still_working) || now_ms() >= deadline {
                break;
            }
            if !is_playlist && (live_status == "done" || session_status == "done") {
                break;
            }
            let st = status_of(&state, &session).await;
            if st.as_deref() == Some("failed") || st.as_deref() == Some("canceled") {
                break;
            }
            if st.as_deref() == Some("pending") || st.as_deref() == Some("running") {
                live_status = st.unwrap_or_default();
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
    if is_init {
        tracing::info!(
            session = %session,
            part = %part,
            waited_ms = now_ms() - wait_start,
            ok = body.is_some(),
            bytes = body.as_ref().map(|b| b.len()).unwrap_or(0),
            status = %live_status,
            "[player] init 交付"
        );
    }
    if !is_playlist && body.is_some() && waited_ms > 1000 {
        tracing::info!(
            session = %session,
            file = %file,
            part = %part,
            waited_ms,
            want_index,
            produced_before,
            status = %live_status,
            "[player] 分片慢交付（播放器超前）"
        );
    }
    let Some(body) = body else {
        if !is_playlist {
            tracing::warn!(
                session = %session,
                file = %file,
                part = %part,
                status = %session_status,
                live_status = %live_status,
                waited_ms,
                want_index,
                produced_before,
                "[player] 分片等待超时"
            );
        }
        if is_playlist && (live_status == "pending" || live_status == "running") {
            let text = format!(
                "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:{}\n\
                 #EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:EVENT\n\
                 #EXT-X-START:TIME-OFFSET=0\n",
                fmt_js_num(SEG_MS / 1000.0)
            );
            return hls_bytes_response(text.into_bytes(), "application/vnd.apple.mpegurl");
        }
        return not_found_bare(&rid);
    };
    let ct: &'static str = if file.ends_with(".m3u8") {
        "application/vnd.apple.mpegurl"
    } else if file.ends_with(".m4s") {
        "video/iso.segment"
    } else if file.ends_with(".mp4") {
        "video/mp4"
    } else {
        "video/mp2t"
    };
    if file.ends_with(".m3u8") {
        let token = hls_token(&state, &session);
        let text = String::from_utf8_lossy(&body).to_string();
        let mut lines: Vec<String> = text
            .replace("\r\n", "\n")
            .split('\n')
            .map(|l| with_token(&l.replace('\r', ""), &token))
            .collect();
        if !lines.iter().any(|l| l.starts_with("#EXT-X-START")) {
            let idx = match lines.iter().position(|l| l.trim() == "#EXTM3U") {
                Some(i) => i + 1,
                None => 0,
            };
            lines.insert(idx, "#EXT-X-START:TIME-OFFSET=0".to_string());
        }
        return hls_bytes_response(lines.join("\n").into_bytes(), ct);
    }
    hls_bytes_response(body, ct)
}

// ---------------------------------------------------------------- 注册 / 路由

fn register_metas(state: &KernelState) {
    let m = |method: &str, path: &str, meta: RouteMeta| state.register_meta(method, path, meta);
    m(
        "POST",
        "/api/v1/player/sessions",
        RouteMeta::new("video:write")
            .schema("player.session_create")
            .error_schemas(ERROR_SCHEMAS_CREATE),
    );
    m(
        "GET",
        "/api/v1/player/sessions",
        RouteMeta::new("video:read")
            .schema("player.session_get")
            .error_schemas(ERROR_SCHEMAS_GET),
    );
    m(
        "GET",
        "/api/v1/player/hls/{session}/{file}",
        RouteMeta::null(),
    );
}

fn startup(state: &Arc<KernelState>) {
    if !state.background.enabled {
        tracing::info!("[dev] 重叠模式：跳过播放器会话领取与 HLS 分片清理");
        return;
    }
    if G.started.swap(true, Ordering::SeqCst) {
        return;
    }
    let st = state.clone();
    tokio::spawn(async move {
        let _ = st
            .db
            .write(|tx| {
                tx.execute(
                    "update player_sessions set status = 'pending' where status = 'running'",
                    [],
                )?;
                Ok(())
            })
            .await;
        pump(st.clone());
    });
    let st2 = state.clone();
    tokio::spawn(async move {
        loop {
            sweep_hls(&st2).await;
            tokio::time::sleep(Duration::from_millis(HLS_SWEEP_MS)).await;
        }
    });
}

pub fn router(state: &Arc<KernelState>) -> axum::Router<Arc<KernelState>> {
    register_metas(state);
    startup(state);
    axum::Router::new()
        .route(
            "/api/v1/player/sessions",
            get(player_session_get).post(player_session_create),
        )
        .route("/api/v1/player/hls/{session}/{file}", get(player_hls_file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlist_duration_counts_extinf() {
        let text = "#EXTM3U\n#EXTINF:2.000,\nseg00000.m4s\n#EXTINF:2.000,\nseg00001.m4s\n";
        assert_eq!(playlist_duration_ms(text), 4000);
        assert_eq!(playlist_duration_ms("#EXTM3U\n"), 0);
    }

    #[test]
    fn merge_playlists_inserts_discontinuity_and_single_map() {
        let p0 = PlaylistPart {
            name: "p0".into(),
            text: "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:2\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:2.000,\nseg00000.m4s\n#EXTINF:2.000,\nseg00001.m4s\n#EXT-X-ENDLIST\n".into(),
        };
        let p1 = PlaylistPart {
            name: "p1".into(),
            text: "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:2\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:2.000,\nseg00000.m4s\n".into(),
        };
        let out = merge_playlists(&[p0, p1]);
        assert!(out.starts_with("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:6\n"));
        assert!(out.contains("#EXT-X-DISCONTINUITY\n"));
        assert_eq!(out.matches("#EXT-X-MAP").count(), 1);
        assert!(out.contains("#EXT-X-MAP:URI=\"init.mp4?part=p0\""));
        assert!(out.contains("seg00000.m4s?part=p0"));
        assert!(out.contains("seg00000.m4s?part=p1"));
        assert!(!out.contains("#EXT-X-ENDLIST"));
    }

    #[test]
    fn static_vod_known_duration_lists_all_segments() {
        let out = static_vod_playlist_text(6000, 0, Some("fmp4"), 180_000, 0, "tok");
        assert!(out.contains("#EXT-X-PLAYLIST-TYPE:VOD\n"));
        assert!(out.contains("#EXT-X-ENDLIST\n"));
        assert!(out.contains("#EXT-X-MAP:URI=\"init.mp4?part=p0&t=tok\"\n"));
        assert_eq!(out.matches("#EXTINF").count(), 3);
        // 3 片全部属于 p0，跨段才插 DISCONTINUITY
        assert_eq!(out.matches("#EXT-X-DISCONTINUITY").count(), 0);
        assert!(out.contains("#EXTINF:2.000,\nseg00000.m4s?part=p0&t=tok\n"));
        assert!(out.contains("#EXTINF:2.000,\nseg00002.m4s?part=p0&t=tok\n"));
        // tfmp4 档位到 p1 的分段：片数 180s/2s=90… 用 lead=6000 切成 3 片一段验证
        let seg = static_vod_playlist_text(12000, 0, Some("mpegts"), 6000, 0, "tok");
        assert!(seg.contains("#EXT-X-VERSION:3\n"));
        assert!(seg.contains("#EXT-X-TARGETDURATION:2\n"));
        assert!(seg.contains("seg00002.ts?part=p0&t=tok\n#EXT-X-DISCONTINUITY\n#EXTINF:2.000,\nseg00000.ts?part=p1&t=tok\n"));
        assert!(!seg.contains("init.mp4"));
    }

    #[test]
    fn static_vod_unknown_duration_is_event_without_endlist() {
        let out = static_vod_playlist_text(0, 2, Some("fmp4"), 180_000, 0, "t");
        assert!(out.contains("#EXT-X-PLAYLIST-TYPE:EVENT\n"));
        assert!(!out.contains("#EXT-X-ENDLIST"));
        assert_eq!(out.matches("#EXTINF").count(), 2);
    }

    #[test]
    fn static_vod_last_segment_shorter_and_start_offset() {
        let out = static_vod_playlist_text(5500, 0, Some("fmp4"), 180_000, 2000, "t");
        assert_eq!(out.matches("#EXTINF").count(), 2);
        assert!(out.contains("#EXTINF:1.500,"));
        assert!(out.ends_with("#EXT-X-ENDLIST\n"));
    }

    #[test]
    fn with_token_adds_query_and_handles_uri_attr() {
        assert_eq!(with_token("seg00000.m4s", "a b"), "seg00000.m4s?t=a%20b");
        assert_eq!(
            with_token("seg00000.m4s?part=p0", "x"),
            "seg00000.m4s?part=p0&t=x"
        );
        assert_eq!(
            with_token("#EXT-X-MAP:URI=\"init.mp4?part=p0\"", "x"),
            "#EXT-X-MAP:URI=\"init.mp4?part=p0&t=x\""
        );
        assert_eq!(with_token("#EXTM3U", "x"), "#EXTM3U");
    }

    #[test]
    fn validators_match_ts_patterns() {
        assert!(valid_session_id("01234567-89ab-cdef-0123-456789abcdef"));
        assert!(!valid_session_id("nope"));
        assert!(valid_hls_file("index.m3u8"));
        assert!(valid_hls_file("init.mp4"));
        assert!(valid_hls_file("seg00000.ts"));
        assert!(valid_hls_file("seg99999.m4s"));
        assert!(!valid_hls_file("seg0000.ts"));
        assert!(!valid_hls_file("../x.m3u8"));
        assert!(valid_part("p0"));
        assert!(valid_part("p999"));
        assert!(!valid_part("p1000"));
        assert!(!valid_part("p"));
        assert!(!valid_part("x1"));
    }
}

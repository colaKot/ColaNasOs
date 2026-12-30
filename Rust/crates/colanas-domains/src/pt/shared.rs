#![allow(
    clippy::while_let_on_iterator,
    clippy::type_complexity,
    clippy::collapsible_if,
    clippy::explicit_into_iter_loop,
    clippy::needless_borrow,
    clippy::explicit_auto_deref
)]
//! PT / RSS 共用：下载设置、影视库根目录、下载器解析。迁移自 `src/modules/pt/shared.ts`。

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use colanas_core::json_util::{js_f64, js_number};
use colanas_http::state::KernelState;
use rusqlite::params;
use serde::Serialize;
use serde_json::Value;

use super::daemon::{DaemonOpts, ensure_daemon, ensure_daemon_now, is_starting};
use super::transmission::TransmissionConfig;
use crate::files::fs_root::{files_root, resolve_any_path};

pub const DOWNLOAD_KEY: &str = "pt.download";
pub const CONNECTION_KEY: &str = "pt.connection";
pub const DEFAULT_PEER_PORT: u16 = 51413;

/// 上传连接设置（下载 App「设置」页）：peer 端口 + 是否让 daemon 自动做端口映射
#[derive(Debug, Clone, Copy)]
pub struct ConnectionSettings {
    pub peer_port: u16,
    pub upnp: bool,
}

pub fn read_connection_settings(state: &KernelState) -> ConnectionSettings {
    let raw = state.config.get(CONNECTION_KEY).unwrap_or(Value::Null);
    let obj = raw.as_object();
    let port_f = obj
        .and_then(|o| o.get("peerPort"))
        .map(|v| js_number(Some(v)))
        .unwrap_or(0.0);
    let port_num = if port_f.is_finite() {
        port_f.round()
    } else {
        0.0
    };
    let peer_port = if (1024.0..=65535.0).contains(&port_num) {
        port_num as u16
    } else {
        DEFAULT_PEER_PORT
    };
    let upnp = obj
        .and_then(|o| o.get("upnp"))
        .map(|v| *v == Value::Bool(true))
        .unwrap_or(false);
    ConnectionSettings { peer_port, upnp }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadSettings {
    pub movie_library_id: String,
    pub tv_library_id: String,
    pub site_ids: Vec<String>,
    pub quality: String,
    pub hdr: String,
    pub audio_langs: Vec<String>,
    #[serde(serialize_with = "js_f64::serialize")]
    pub max_size_bytes: f64,
    #[serde(serialize_with = "js_f64::serialize")]
    pub min_seeders: f64,
    pub excluded_keywords: Vec<String>,
    #[serde(serialize_with = "js_f64::serialize")]
    pub scan_interval_min: f64,
    pub auto_download: bool,
}

impl Default for DownloadSettings {
    fn default() -> Self {
        DownloadSettings {
            movie_library_id: String::new(),
            tv_library_id: String::new(),
            site_ids: Vec::new(),
            quality: "all".into(),
            hdr: "all".into(),
            audio_langs: Vec::new(),
            max_size_bytes: 0.0,
            min_seeders: 3.0,
            excluded_keywords: Vec::new(),
            scan_interval_min: 360.0,
            auto_download: true,
        }
    }
}

/// JS `String(v)`（null → "null"；与 `js_string` 的 `?? ''` 语义不同）
fn js_string_strict(v: &Value) -> String {
    match v {
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(|x| {
                if x.is_null() {
                    String::new()
                } else {
                    js_string_strict(x)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

fn arr_of(v: Option<&Value>, max: usize) -> Vec<String> {
    let Some(Value::Array(items)) = v else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let s = js_string_strict(item).trim().to_string();
        if s.is_empty() {
            continue;
        }
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out.truncate(max);
    out
}

fn slice_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn field_string(r: &serde_json::Map<String, Value>, key: &str, def: &str) -> String {
    match r.get(key) {
        None | Some(Value::Null) => def.to_string(),
        Some(v) => js_string_strict(v),
    }
}

const QUALITIES: &[&str] = &["all", "1080p", "1440p", "4k"];
const HDRS: &[&str] = &["all", "hdr", "hdr10", "hdr10plus", "dolby"];

pub fn normalize_download(raw: Option<&Value>) -> DownloadSettings {
    let empty = serde_json::Map::new();
    let r = raw.and_then(|v| v.as_object()).unwrap_or(&empty);
    let quality = field_string(r, "quality", "all");
    let hdr = field_string(r, "hdr", "all");
    let max_size = {
        let n = r
            .get("maxSizeBytes")
            .map(|v| js_number(Some(v)))
            .unwrap_or(0.0);
        let n = if n.is_nan() || n == 0.0 { 0.0 } else { n };
        n.max(0.0)
    };
    let min_seeders = {
        let n = r
            .get("minSeeders")
            .map(|v| js_number(Some(v)))
            .unwrap_or(0.0);
        let n = if n.is_nan() || n == 0.0 { 0.0 } else { n };
        n.clamp(0.0, 1000.0)
    };
    let scan_interval = {
        let n = r
            .get("scanIntervalMin")
            .map(|v| js_number(Some(v)))
            .unwrap_or(0.0);
        let n = if n.is_nan() || n == 0.0 { 360.0 } else { n };
        n.clamp(5.0, 360.0)
    };
    let auto_download = r
        .get("autoDownload")
        .map(|v| *v != Value::Bool(false))
        .unwrap_or(true);
    DownloadSettings {
        movie_library_id: slice_chars(&field_string(r, "movieLibraryId", ""), 64),
        tv_library_id: slice_chars(&field_string(r, "tvLibraryId", ""), 64),
        site_ids: arr_of(r.get("siteIds"), 100),
        quality: if QUALITIES.contains(&quality.as_str()) {
            quality
        } else {
            "all".to_string()
        },
        hdr: if HDRS.contains(&hdr.as_str()) {
            hdr
        } else {
            "all".to_string()
        },
        audio_langs: arr_of(r.get("audioLangs"), 20),
        max_size_bytes: max_size,
        min_seeders,
        excluded_keywords: arr_of(r.get("excludedKeywords"), 100),
        scan_interval_min: scan_interval,
        auto_download,
    }
}

pub fn read_download_settings(state: &KernelState) -> DownloadSettings {
    let v = state.config.get(DOWNLOAD_KEY);
    normalize_download(v.as_ref())
}

/// 影视库根 → 绝对路径；库不存在或越界返回空串
pub async fn library_root_dir(state: &Arc<KernelState>, id: &str) -> String {
    if id.is_empty() {
        return String::new();
    }
    let id_c = id.to_string();
    let root: Option<String> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare("select root_path from video_libraries where id = ?1")?;
            let mut rs = stmt.query(params![id_c])?;
            if let Some(r) = rs.next()? {
                Ok(r.get::<_, Option<String>>(0).unwrap_or(None))
            } else {
                Ok(None)
            }
        })
        .await
        .unwrap_or(None);
    let Some(root_path) = root else {
        return String::new();
    };
    if root_path.is_empty() {
        return String::new();
    }
    resolve_any_path(&files_root(), Some(&root_path)).unwrap_or_default()
}

/// 「默认下载目录」：下载设置里配的电影库根，其次剧集库根，都没配退到 `<dataDir>/downloads`
pub async fn default_download_dir(state: &Arc<KernelState>) -> String {
    let dl = read_download_settings(state);
    let movie = library_root_dir(state, &dl.movie_library_id).await;
    if !movie.is_empty() {
        return movie;
    }
    let tv = library_root_dir(state, &dl.tv_library_id).await;
    if !tv.is_empty() {
        return tv;
    }
    PathBuf::from(&state.data_dir)
        .join("downloads")
        .to_string_lossy()
        .to_string()
}

/// 用户填的目录 → 绝对路径；空串原样返回
pub fn normalize_dir(input: &str) -> String {
    let s = input.trim();
    if s.is_empty() {
        return String::new();
    }
    match std::path::absolute(s) {
        Ok(p) => p.to_string_lossy().to_string(),
        Err(_) => s.to_string(),
    }
}

/// 目录 → 影视库（按 root_path 精确匹配）
pub async fn library_of_dir(state: &Arc<KernelState>, dir: &str) -> Option<(String, String)> {
    let target = normalize_dir(dir).replace('\\', "/").to_lowercase();
    if target.is_empty() {
        return None;
    }
    let rows: Vec<(String, Option<String>, String)> = state
        .db
        .read(|conn| {
            let mut stmt = conn.prepare("select id, lib_type, root_path from video_libraries")?;
            let mut rs = stmt.query([])?;
            let mut out = Vec::new();
            while let Some(r) = rs.next()? {
                out.push((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                ));
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    for (id, lib_type, root_path) in rows {
        let root = normalize_dir(&root_path).replace('\\', "/").to_lowercase();
        if !root.is_empty() && root == target {
            let t = lib_type.unwrap_or_default();
            let t = if t.is_empty() { "movie".to_string() } else { t };
            return Some((id, t));
        }
    }
    None
}

// ---------------------------------------------------------------- 下载器解析

struct SharedState {
    mode: String,
    probed_at: i64,
    probed_cfg: Option<TransmissionConfig>,
}

fn shared_state() -> &'static Mutex<SharedState> {
    static S: OnceLock<Mutex<SharedState>> = OnceLock::new();
    S.get_or_init(|| {
        Mutex::new(SharedState {
            mode: "none".into(),
            probed_at: 0,
            probed_cfg: None,
        })
    })
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 最近一次解析出来的下载器来源（/pt/torrents 用它拼提示语）
pub fn downloader_mode() -> String {
    let g = shared_state().lock().unwrap_or_else(|e| e.into_inner());
    g.mode.clone()
}

/// 清掉「本机探测」缓存
pub fn reset_transmission_probe() {
    let mut g = shared_state().lock().unwrap_or_else(|e| e.into_inner());
    g.probed_at = 0;
    g.probed_cfg = None;
    g.mode = "none".to_string();
}

/// 探 127.0.0.1:9091 / 9092 的 RPC；结果缓存 60s
async fn probe_local_transmission() -> Option<TransmissionConfig> {
    let now = now_ms();
    {
        let g = shared_state().lock().unwrap_or_else(|e| e.into_inner());
        if now - g.probed_at < 60_000 {
            return g.probed_cfg.clone();
        }
    }
    for port in [9091u16, 9092u16] {
        let url = format!("http://127.0.0.1:{port}/transmission/rpc");
        let u = url.clone();
        let ok = tokio::task::spawn_blocking(move || {
            let agent = ureq::AgentBuilder::new()
                .timeout(std::time::Duration::from_millis(1200))
                .build();
            match agent
                .post(&u)
                .set("content-type", "application/json")
                .send_string(r#"{"method":"session-get"}"#)
            {
                Ok(resp) => {
                    let s = resp.status();
                    s == 200 || s == 409
                }
                Err(ureq::Error::Status(s, _)) => s == 200 || s == 409,
                Err(_) => false,
            }
        })
        .await
        .unwrap_or(false);
        if ok {
            let cfg = TransmissionConfig {
                url,
                username: None,
                password: None,
            };
            let mut g = shared_state().lock().unwrap_or_else(|e| e.into_inner());
            g.probed_at = now;
            g.probed_cfg = Some(cfg.clone());
            return Some(cfg);
        }
    }
    let mut g = shared_state().lock().unwrap_or_else(|e| e.into_inner());
    g.probed_at = now;
    g.probed_cfg = None;
    None
}

fn set_mode(mode: &str) {
    let mut g = shared_state().lock().unwrap_or_else(|e| e.into_inner());
    g.mode = mode.to_string();
}

/// 下载器解析顺序：用户手填的 RPC → 随包内置 daemon（自动拉起）→ 本机探测
pub async fn resolve_transmission(state: &Arc<KernelState>) -> Option<TransmissionConfig> {
    resolve_transmission_inner(state, false).await
}

/// 轮询型接口（PT 页的 torrents / peers / net）用：内置 daemon 尚未就绪时不阻塞等待，
/// 只触发一次后台启动并立即返回 None（调用方回「启动中」，前端下一次 5s 轮询自然接上）。
pub async fn resolve_transmission_now(state: &Arc<KernelState>) -> Option<TransmissionConfig> {
    resolve_transmission_inner(state, true).await
}

async fn resolve_transmission_inner(
    state: &Arc<KernelState>,
    non_blocking: bool,
) -> Option<TransmissionConfig> {
    if let Some(v) = state.config.get("pt.transmission")
        && let Some(obj) = v.as_object()
    {
        let url = obj
            .get("url")
            .filter(|u| !u.is_null())
            .map(|u| match u {
                Value::String(s) => s.clone(),
                other => js_string_strict(other),
            })
            .unwrap_or_default();
        if !url.is_empty() {
            set_mode("external");
            let username = obj
                .get("username")
                .filter(|x| !x.is_null())
                .map(|x| match x {
                    Value::String(s) => s.clone(),
                    other => js_string_strict(other),
                });
            let password = obj
                .get("password")
                .filter(|x| !x.is_null())
                .map(|x| match x {
                    Value::String(s) => s.clone(),
                    other => js_string_strict(other),
                });
            return Some(TransmissionConfig {
                url,
                username,
                password,
            });
        }
    }
    let dir = default_download_dir(state).await;
    let conn = read_connection_settings(state);
    let opts = DaemonOpts {
        data_dir: state.data_dir.to_string_lossy().to_string(),
        download_dir: dir,
        port: None,
        peer_port: Some(conn.peer_port),
        port_map: conn.upnp,
    };
    let embedded = if non_blocking {
        ensure_daemon_now(opts).await
    } else {
        ensure_daemon(opts).await
    };
    if let Some(url) = embedded {
        set_mode("embedded");
        return Some(TransmissionConfig {
            url,
            username: None,
            password: None,
        });
    }
    // 内置 daemon 正在后台拉起（刚启动/刚崩溃自拉起）：不去探测别的端口，直接让调用方回「启动中」。
    if non_blocking && is_starting() {
        set_mode("embedded");
        return None;
    }
    let found = probe_local_transmission().await;
    set_mode(if found.is_some() { "external" } else { "none" });
    found
}

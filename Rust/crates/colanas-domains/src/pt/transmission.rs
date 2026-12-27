#![allow(
    clippy::while_let_on_iterator,
    clippy::type_complexity,
    clippy::collapsible_if,
    clippy::explicit_into_iter_loop,
    clippy::needless_borrow,
    clippy::explicit_auto_deref
)]
//! Transmission RPC 客户端。迁移自 `src/modules/pt/transmission.ts`。
//!
//! 坑：Transmission 要求先拿 `X-Transmission-Session-Id`（首次请求返回 409 并带该头），
//! 第二次请求必须带上它；忘记重试会得到 409 而不是明确错误。

use std::time::Duration;

use base64::Engine;
use colanas_core::json_util::{js_f64, js_number};
use serde::Serialize;
use serde_json::{Map, Value, json};

#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct TransmissionConfig {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
}

impl TransmissionConfig {
    pub fn is_configured(&self) -> bool {
        !self.url.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct TransmissionResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    pub message: String,
}

impl TransmissionResult {
    fn fail(message: impl Into<String>) -> Self {
        TransmissionResult {
            ok: false,
            message: message.into(),
            ..Default::default()
        }
    }
}

fn basic_auth(cfg: &TransmissionConfig) -> Option<String> {
    let user = cfg.username.as_deref().unwrap_or("");
    if user.is_empty() {
        return None;
    }
    let pass = cfg.password.as_deref().unwrap_or("");
    let token = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
    Some(format!("Basic {token}"))
}

fn clip_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

pub struct RpcResponse {
    pub status: u16,
    pub session_id: Option<String>,
    pub json: Option<Value>,
}

fn parse_rpc_result(status: u16, session_id: Option<String>, body: &str) -> RpcResponse {
    let json = serde_json::from_str::<Value>(body).ok();
    RpcResponse {
        status,
        session_id,
        json,
    }
}

/// 同步 RPC（阻塞；调用方在 async 上下文里用 `rpc` 包一层 spawn_blocking）
fn rpc_sync(
    cfg: &TransmissionConfig,
    body: &Value,
    timeout_ms: Option<u64>,
    session_id: Option<&str>,
) -> Result<RpcResponse, String> {
    let url = cfg.url.trim_end_matches('/').to_string();
    let timeout = Duration::from_millis(timeout_ms.unwrap_or(10_000).max(2000));
    let body_text = serde_json::to_string(body).unwrap_or_else(|_| "{}".to_string());
    let auth = basic_auth(cfg);
    let sid = session_id.map(|s| s.to_string());
    let http_resp = {
        let agent = ureq::AgentBuilder::new().timeout(timeout).build();
        let mut req = agent.post(&url).set("content-type", "application/json");
        if let Some(a) = &auth {
            req = req.set("authorization", a);
        }
        if let Some(s) = &sid
            && !s.is_empty()
        {
            req = req.set("x-transmission-session-id", s);
        }
        let res = req.send_string(&body_text);
        match res {
            Ok(resp) => {
                let status = resp.status();
                let header_sid = resp
                    .header("x-transmission-session-id")
                    .map(|s| s.to_string());
                let text = resp.into_string().unwrap_or_default();
                Ok((status, header_sid, text))
            }
            Err(ureq::Error::Status(status, resp)) => {
                let header_sid = resp
                    .header("x-transmission-session-id")
                    .map(|s| s.to_string());
                let text = resp.into_string().unwrap_or_default();
                Ok((status, header_sid, text))
            }
            Err(e) => Err(e.to_string()),
        }
    }?;
    Ok(parse_rpc_result(http_resp.0, http_resp.1, &http_resp.2))
}

/// RPC 可重试（409 → 带 session-id 重发一次）。返回 (status, json)
async fn rpc(
    cfg: &TransmissionConfig,
    body: Value,
    timeout_ms: Option<u64>,
    session_id: Option<String>,
) -> Result<RpcResponse, String> {
    let cfg_c = cfg.clone();
    let body_c = body.clone();
    let sid = session_id.clone();
    let res =
        tokio::task::spawn_blocking(move || rpc_sync(&cfg_c, &body_c, timeout_ms, sid.as_deref()))
            .await
            .map_err(|e| e.to_string())??;
    if res.status == 409
        && let Some(sid) = res.session_id.clone()
        && !sid.is_empty()
    {
        let cfg_c = cfg.clone();
        let sid2 = Some(sid);
        return tokio::task::spawn_blocking(move || {
            rpc_sync(&cfg_c, &body, timeout_ms, sid2.as_deref())
        })
        .await
        .map_err(|e| e.to_string())?;
    }
    Ok(res)
}

fn field_num(t: &Value, key: &str, def: f64) -> f64 {
    match t.get(key) {
        None | Some(Value::Null) => def,
        Some(v) => js_number(Some(v)),
    }
}

fn field_str(t: &Value, key: &str) -> String {
    match t.get(key) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => colanas_core::json_util::js_string(Some(other)),
    }
}

fn err_msg(e: String) -> String {
    clip_chars(&e, 160)
}

#[derive(Default)]
pub struct AddTorrentOpts {
    pub timeout_ms: Option<u64>,
    pub download_dir: Option<String>,
    pub paused: bool,
    /// 内核代抓后的 .torrent 二进制 base64；提供时走 metainfo
    pub metainfo: Option<String>,
}

pub async fn add_torrent(
    cfg: &TransmissionConfig,
    filename: &str,
    opts: AddTorrentOpts,
) -> TransmissionResult {
    if !cfg.is_configured() {
        return TransmissionResult::fail("transmission url not configured");
    }
    let has_metainfo = opts
        .metainfo
        .as_deref()
        .map(|s| !s.is_empty())
        .unwrap_or(false);
    if !has_metainfo && filename.is_empty() {
        return TransmissionResult::fail("torrent url required");
    }
    let mut args = Map::new();
    if has_metainfo {
        args.insert("metainfo".into(), json!(opts.metainfo));
    } else {
        args.insert("filename".into(), json!(filename));
    }
    args.insert("paused".into(), json!(opts.paused));
    if let Some(dir) = opts.download_dir.as_deref()
        && !dir.is_empty()
    {
        args.insert("download-dir".into(), json!(dir));
    }
    let payload = json!({"method": "torrent-add", "arguments": Value::Object(args)});
    let res = match rpc(cfg, payload, opts.timeout_ms, None).await {
        Ok(r) => r,
        Err(e) => return TransmissionResult::fail(err_msg(e)),
    };
    if res.status != 200 {
        return TransmissionResult::fail(format!("transmission http {}", res.status));
    }
    let result = res
        .json
        .as_ref()
        .and_then(|j| j.get("result"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if result != "success" {
        let msg = match res.json.as_ref().and_then(|j| j.get("result")) {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            Some(v) if !v.is_null() => colanas_core::json_util::js_string(Some(v)),
            _ => "rpc failed".to_string(),
        };
        return TransmissionResult::fail(msg);
    }
    let arguments = res
        .json
        .as_ref()
        .and_then(|j| j.get("arguments"))
        .cloned()
        .unwrap_or(Value::Null);
    let added_opt =
        |key: &str| -> Option<Value> { arguments.get(key).filter(|v| !v.is_null()).cloned() };
    let added = added_opt("torrent-added").or_else(|| added_opt("torrent-duplicate"));
    let duplicate = added_opt("torrent-duplicate").is_some();
    let id = added
        .as_ref()
        .and_then(|a| a.get("id"))
        .filter(|v| !v.is_null())
        .cloned();
    let name = added
        .as_ref()
        .and_then(|a| a.get("name"))
        .filter(|v| !v.is_null())
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => colanas_core::json_util::js_string(Some(&other)),
        });
    let hash = added
        .as_ref()
        .and_then(|a| a.get("hashString"))
        .filter(|v| !v.is_null())
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => colanas_core::json_util::js_string(Some(&other)),
        });
    TransmissionResult {
        ok: true,
        id,
        name,
        hash,
        message: if duplicate {
            "duplicate".into()
        } else {
            "added".into()
        },
    }
}

pub async fn torrent_action(
    cfg: &TransmissionConfig,
    action: &str,
    hash: &[String],
    timeout_ms: Option<u64>,
    delete_local_data: bool,
) -> TransmissionResult {
    if !cfg.is_configured() {
        return TransmissionResult::fail("transmission url not configured");
    }
    let mut ids: Vec<Value> = Vec::new();
    for h in hash {
        let t = h.trim();
        if t.is_empty() {
            continue;
        }
        if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()) {
            if let Ok(n) = t.parse::<i64>() {
                ids.push(json!(n));
                continue;
            }
        }
        ids.push(json!(t));
    }
    if ids.is_empty() {
        return TransmissionResult::fail("torrent hash required");
    }
    let method = match action {
        "start" => "torrent-start",
        "stop" => "torrent-stop",
        "verify" => "torrent-verify",
        _ => "torrent-remove",
    };
    let mut args = Map::new();
    args.insert("ids".into(), Value::Array(ids));
    if action == "remove" {
        args.insert("delete-local-data".into(), json!(delete_local_data));
    }
    let timeout = timeout_ms.or(if action == "remove" {
        Some(180_000)
    } else {
        None
    });
    let payload = json!({"method": method, "arguments": Value::Object(args)});
    let res = match rpc(cfg, payload, timeout, None).await {
        Ok(r) => r,
        Err(e) => return TransmissionResult::fail(err_msg(e)),
    };
    if res.status != 200 {
        return TransmissionResult::fail(format!("transmission http {}", res.status));
    }
    let result = res
        .json
        .as_ref()
        .and_then(|j| j.get("result"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if result != "success" {
        let msg = match res.json.as_ref().and_then(|j| j.get("result")) {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            Some(v) if !v.is_null() => colanas_core::json_util::js_string(Some(v)),
            _ => "rpc failed".to_string(),
        };
        return TransmissionResult::fail(msg);
    }
    TransmissionResult {
        ok: true,
        message: "ok".into(),
        ..Default::default()
    }
}

pub struct TransmissionStatus {
    pub ok: bool,
    pub message: String,
    pub version: String,
}

pub async fn transmission_status(
    cfg: &TransmissionConfig,
    timeout_ms: Option<u64>,
) -> TransmissionStatus {
    if !cfg.is_configured() {
        return TransmissionStatus {
            ok: false,
            message: "transmission url not configured".into(),
            version: String::new(),
        };
    }
    let res = match rpc(cfg, json!({"method": "session-get"}), timeout_ms, None).await {
        Ok(r) => r,
        Err(e) => {
            return TransmissionStatus {
                ok: false,
                message: err_msg(e),
                version: String::new(),
            };
        }
    };
    let result_ok = res
        .json
        .as_ref()
        .and_then(|j| j.get("result"))
        .and_then(|v| v.as_str())
        == Some("success");
    if res.status != 200 || !result_ok {
        return TransmissionStatus {
            ok: false,
            message: format!("transmission http {}", res.status),
            version: String::new(),
        };
    }
    let version = res
        .json
        .as_ref()
        .and_then(|j| j.pointer("/arguments/version"))
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => colanas_core::json_util::js_string(Some(other)),
        })
        .unwrap_or_default();
    TransmissionStatus {
        ok: true,
        message: "ok".into(),
        version,
    }
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct TorrentBrief {
    #[serde(serialize_with = "js_f64::serialize")]
    pub id: f64,
    #[serde(rename = "hashString")]
    pub hash_string: String,
    #[serde(serialize_with = "js_f64::serialize")]
    pub status: f64,
    #[serde(rename = "percentDone", serialize_with = "js_f64::serialize")]
    pub percent_done: f64,
    pub name: String,
}

pub struct TorrentGetResult {
    pub ok: bool,
    pub message: String,
    pub items: Vec<TorrentBrief>,
}

fn result_is_success(res: &RpcResponse) -> bool {
    res.json
        .as_ref()
        .and_then(|j| j.get("result"))
        .and_then(|v| v.as_str())
        == Some("success")
}

fn torrents_array(res: &RpcResponse) -> Vec<Value> {
    res.json
        .as_ref()
        .and_then(|j| j.pointer("/arguments/torrents"))
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
}

pub async fn torrent_get(
    cfg: &TransmissionConfig,
    hashes: &[String],
    timeout_ms: Option<u64>,
) -> TorrentGetResult {
    if !cfg.is_configured() {
        return TorrentGetResult {
            ok: false,
            message: "transmission url not configured".into(),
            items: Vec::new(),
        };
    }
    if hashes.is_empty() {
        return TorrentGetResult {
            ok: true,
            message: "ok".into(),
            items: Vec::new(),
        };
    }
    let payload = json!({
        "method": "torrent-get",
        "arguments": {"ids": hashes, "fields": ["hashString", "status", "percentDone", "name"]}
    });
    let res = match rpc(cfg, payload, timeout_ms, None).await {
        Ok(r) => r,
        Err(e) => {
            return TorrentGetResult {
                ok: false,
                message: err_msg(e),
                items: Vec::new(),
            };
        }
    };
    if res.status != 200 || !result_is_success(&res) {
        return TorrentGetResult {
            ok: false,
            message: format!("transmission http {}", res.status),
            items: Vec::new(),
        };
    }
    let items = torrents_array(&res)
        .iter()
        .map(|t| TorrentBrief {
            id: field_num(t, "id", 0.0),
            hash_string: field_str(t, "hashString"),
            status: field_num(t, "status", 0.0),
            percent_done: field_num(t, "percentDone", 0.0),
            name: field_str(t, "name"),
        })
        .collect();
    TorrentGetResult {
        ok: true,
        message: "ok".into(),
        items,
    }
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TorrentPeers {
    pub hash_string: String,
    #[serde(serialize_with = "js_f64::serialize")]
    pub connected: f64,
    #[serde(serialize_with = "js_f64::serialize")]
    pub sending_to_us: f64,
    #[serde(serialize_with = "js_f64::serialize")]
    pub getting_from_us: f64,
    #[serde(serialize_with = "js_f64::serialize")]
    pub webseeds: f64,
    #[serde(serialize_with = "js_f64::serialize")]
    pub seeders: f64,
    #[serde(serialize_with = "js_f64::serialize")]
    pub leechers: f64,
    #[serde(serialize_with = "js_f64::serialize")]
    pub max_peers: f64,
}

pub struct TorrentPeersResult {
    pub ok: bool,
    pub message: String,
    pub items: Vec<TorrentPeers>,
}

pub async fn torrent_peers(
    cfg: &TransmissionConfig,
    timeout_ms: Option<u64>,
) -> TorrentPeersResult {
    if !cfg.is_configured() {
        return TorrentPeersResult {
            ok: false,
            message: "transmission url not configured".into(),
            items: Vec::new(),
        };
    }
    let payload = json!({
        "method": "torrent-get",
        "arguments": {"fields": [
            "hashString", "peersConnected", "peersSendingToUs", "peersGettingFromUs",
            "webseedsSendingToUs", "seeders", "leechers", "maxConnectedPeers"
        ]}
    });
    let res = match rpc(cfg, payload, timeout_ms, None).await {
        Ok(r) => r,
        Err(e) => {
            return TorrentPeersResult {
                ok: false,
                message: err_msg(e),
                items: Vec::new(),
            };
        }
    };
    if res.status != 200 || !result_is_success(&res) {
        return TorrentPeersResult {
            ok: false,
            message: format!("transmission http {}", res.status),
            items: Vec::new(),
        };
    }
    let items = torrents_array(&res)
        .iter()
        .map(|t| TorrentPeers {
            hash_string: field_str(t, "hashString"),
            connected: field_num(t, "peersConnected", 0.0),
            sending_to_us: field_num(t, "peersSendingToUs", 0.0),
            getting_from_us: field_num(t, "peersGettingFromUs", 0.0),
            webseeds: field_num(t, "webseedsSendingToUs", 0.0),
            seeders: field_num(t, "seeders", 0.0),
            leechers: field_num(t, "leechers", 0.0),
            max_peers: field_num(t, "maxConnectedPeers", 0.0),
        })
        .collect();
    TorrentPeersResult {
        ok: true,
        message: "ok".into(),
        items,
    }
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TorrentInfo {
    #[serde(serialize_with = "js_f64::serialize")]
    pub id: f64,
    pub hash_string: String,
    pub name: String,
    #[serde(serialize_with = "js_f64::serialize")]
    pub status: f64,
    #[serde(serialize_with = "js_f64::serialize")]
    pub percent_done: f64,
    #[serde(serialize_with = "js_f64::serialize")]
    pub rate_download: f64,
    #[serde(serialize_with = "js_f64::serialize")]
    pub rate_upload: f64,
    #[serde(serialize_with = "js_f64::serialize")]
    pub total_size: f64,
    #[serde(serialize_with = "js_f64::serialize")]
    pub downloaded_ever: f64,
    #[serde(serialize_with = "js_f64::serialize")]
    pub uploaded_ever: f64,
    #[serde(serialize_with = "js_f64::serialize")]
    pub upload_ratio: f64,
    #[serde(serialize_with = "js_f64::serialize")]
    pub eta: f64,
    #[serde(serialize_with = "js_f64::serialize")]
    pub added_date: f64,
    #[serde(serialize_with = "js_f64::serialize")]
    pub error: f64,
    pub error_string: String,
    pub download_dir: String,
}

pub struct TorrentListResult {
    pub ok: bool,
    pub message: String,
    pub items: Vec<TorrentInfo>,
}

pub async fn torrent_list(cfg: &TransmissionConfig, timeout_ms: Option<u64>) -> TorrentListResult {
    if !cfg.is_configured() {
        return TorrentListResult {
            ok: false,
            message: "transmission url not configured".into(),
            items: Vec::new(),
        };
    }
    let payload = json!({
        "method": "torrent-get",
        "arguments": {"fields": [
            "id", "hashString", "name", "status", "percentDone", "rateDownload", "rateUpload",
            "totalSize", "downloadedEver", "uploadedEver", "uploadRatio", "eta", "addedDate",
            "error", "errorString", "downloadDir"
        ]}
    });
    let res = match rpc(cfg, payload, timeout_ms, None).await {
        Ok(r) => r,
        Err(e) => {
            return TorrentListResult {
                ok: false,
                message: err_msg(e),
                items: Vec::new(),
            };
        }
    };
    if res.status != 200 || !result_is_success(&res) {
        return TorrentListResult {
            ok: false,
            message: format!("transmission http {}", res.status),
            items: Vec::new(),
        };
    }
    let items = torrents_array(&res)
        .iter()
        .map(|t| TorrentInfo {
            id: field_num(t, "id", 0.0),
            hash_string: field_str(t, "hashString"),
            name: field_str(t, "name"),
            status: field_num(t, "status", 0.0),
            percent_done: field_num(t, "percentDone", 0.0),
            rate_download: field_num(t, "rateDownload", 0.0),
            rate_upload: field_num(t, "rateUpload", 0.0),
            total_size: field_num(t, "totalSize", 0.0),
            downloaded_ever: field_num(t, "downloadedEver", 0.0),
            uploaded_ever: field_num(t, "uploadedEver", 0.0),
            upload_ratio: field_num(t, "uploadRatio", 0.0),
            eta: field_num(t, "eta", -1.0),
            added_date: field_num(t, "addedDate", 0.0),
            error: field_num(t, "error", 0.0),
            error_string: field_str(t, "errorString"),
            download_dir: field_str(t, "downloadDir"),
        })
        .collect();
    TorrentListResult {
        ok: true,
        message: "ok".into(),
        items,
    }
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SessionLimits {
    #[serde(serialize_with = "js_f64::serialize")]
    pub down_limit_kb: f64,
    #[serde(serialize_with = "js_f64::serialize")]
    pub up_limit_kb: f64,
    #[serde(serialize_with = "js_f64::serialize")]
    pub peer_port: f64,
    pub port_map: bool,
}

pub struct SessionLimitsResult {
    pub ok: bool,
    pub message: String,
    pub limits: SessionLimits,
}

pub async fn session_limits(
    cfg: &TransmissionConfig,
    timeout_ms: Option<u64>,
) -> SessionLimitsResult {
    let empty = SessionLimits::default();
    if !cfg.is_configured() {
        return SessionLimitsResult {
            ok: false,
            message: "transmission url not configured".into(),
            limits: empty,
        };
    }
    let res = match rpc(cfg, json!({"method": "session-get"}), timeout_ms, None).await {
        Ok(r) => r,
        Err(e) => {
            return SessionLimitsResult {
                ok: false,
                message: err_msg(e),
                limits: empty,
            };
        }
    };
    if res.status != 200 || !result_is_success(&res) {
        return SessionLimitsResult {
            ok: false,
            message: format!("transmission http {}", res.status),
            limits: empty,
        };
    }
    let null = Value::Null;
    let args = res
        .json
        .as_ref()
        .and_then(|j| j.get("arguments"))
        .unwrap_or(&null);
    let down_enabled = args
        .get("speed-limit-down-enabled")
        .map(|v| matches!(v, Value::Bool(true)) || js_number(Some(v)) != 0.0)
        .unwrap_or(false);
    let up_enabled = args
        .get("speed-limit-up-enabled")
        .map(|v| matches!(v, Value::Bool(true)) || js_number(Some(v)) != 0.0)
        .unwrap_or(false);
    let down = if down_enabled {
        field_num(args, "speed-limit-down", 0.0)
    } else {
        0.0
    };
    let up = if up_enabled {
        field_num(args, "speed-limit-up", 0.0)
    } else {
        0.0
    };
    let down_kb = if down.is_finite() && down > 0.0 {
        down.round()
    } else {
        0.0
    };
    let up_kb = if up.is_finite() && up > 0.0 {
        up.round()
    } else {
        0.0
    };
    let peer_port_raw = field_num(args, "peer-port", 0.0);
    let peer_port = if peer_port_raw == 0.0 || !peer_port_raw.is_finite() {
        0.0
    } else {
        peer_port_raw
    };
    let port_map = args
        .get("port-forwarding-enabled")
        .map(|v| *v == Value::Bool(true))
        .unwrap_or(false);
    SessionLimitsResult {
        ok: true,
        message: "ok".into(),
        limits: SessionLimits {
            down_limit_kb: down_kb,
            up_limit_kb: up_kb,
            peer_port,
            port_map,
        },
    }
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SessionTotals {
    #[serde(serialize_with = "js_f64::serialize")]
    pub up_total: f64,
    #[serde(serialize_with = "js_f64::serialize")]
    pub down_total: f64,
}

pub struct SessionTotalsResult {
    pub ok: bool,
    pub message: String,
    pub totals: SessionTotals,
}

pub async fn session_totals(
    cfg: &TransmissionConfig,
    timeout_ms: Option<u64>,
) -> SessionTotalsResult {
    let empty = SessionTotals::default();
    if !cfg.is_configured() {
        return SessionTotalsResult {
            ok: false,
            message: "transmission url not configured".into(),
            totals: empty,
        };
    }
    let res = match rpc(cfg, json!({"method": "session-stats"}), timeout_ms, None).await {
        Ok(r) => r,
        Err(e) => {
            return SessionTotalsResult {
                ok: false,
                message: err_msg(e),
                totals: empty,
            };
        }
    };
    if res.status != 200 || !result_is_success(&res) {
        return SessionTotalsResult {
            ok: false,
            message: format!("transmission http {}", res.status),
            totals: empty,
        };
    }
    let null = Value::Null;
    let cumulative = res
        .json
        .as_ref()
        .and_then(|j| j.pointer("/arguments/cumulative-stats"))
        .unwrap_or(&null);
    let up = field_num(cumulative, "uploadedBytes", 0.0);
    let down = field_num(cumulative, "downloadedBytes", 0.0);
    SessionTotalsResult {
        ok: true,
        message: "ok".into(),
        totals: SessionTotals {
            up_total: if up.is_finite() { up } else { 0.0 },
            down_total: if down.is_finite() { down } else { 0.0 },
        },
    }
}

pub struct PortTestResult {
    pub ok: bool,
    pub message: String,
    pub open: bool,
}

pub async fn port_test(cfg: &TransmissionConfig, timeout_ms: Option<u64>) -> PortTestResult {
    if !cfg.is_configured() {
        return PortTestResult {
            ok: false,
            message: "transmission url not configured".into(),
            open: false,
        };
    }
    let res = match rpc(cfg, json!({"method": "port-test"}), timeout_ms, None).await {
        Ok(r) => r,
        Err(e) => {
            return PortTestResult {
                ok: false,
                message: err_msg(e),
                open: false,
            };
        }
    };
    if res.status != 200 || !result_is_success(&res) {
        return PortTestResult {
            ok: false,
            message: format!("transmission http {}", res.status),
            open: false,
        };
    }
    let open = res
        .json
        .as_ref()
        .and_then(|j| j.pointer("/arguments/port-is-open"))
        .map(|v| *v == Value::Bool(true))
        .unwrap_or(false);
    PortTestResult {
        ok: true,
        message: "ok".into(),
        open,
    }
}

pub async fn set_session_connection(
    cfg: &TransmissionConfig,
    peer_port: i64,
    port_map: bool,
    timeout_ms: Option<u64>,
) -> TransmissionResult {
    if !cfg.is_configured() {
        return TransmissionResult::fail("transmission url not configured");
    }
    let port = peer_port;
    if !(1024..=65535).contains(&port) {
        return TransmissionResult::fail("peer port out of range");
    }
    let payload = json!({
        "method": "session-set",
        "arguments": {
            "peer-port": port,
            "peer-port-random-on-start": false,
            "port-forwarding-enabled": port_map,
        }
    });
    let res = match rpc(cfg, payload, timeout_ms, None).await {
        Ok(r) => r,
        Err(e) => return TransmissionResult::fail(err_msg(e)),
    };
    if res.status != 200 {
        return TransmissionResult::fail(format!("transmission http {}", res.status));
    }
    if !result_is_success(&res) {
        let msg = match res.json.as_ref().and_then(|j| j.get("result")) {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            Some(v) if !v.is_null() => colanas_core::json_util::js_string(Some(v)),
            _ => "rpc failed".to_string(),
        };
        return TransmissionResult::fail(msg);
    }
    TransmissionResult {
        ok: true,
        message: "ok".into(),
        ..Default::default()
    }
}

pub async fn set_session_limits(
    cfg: &TransmissionConfig,
    down_limit_kb: f64,
    up_limit_kb: f64,
    timeout_ms: Option<u64>,
) -> TransmissionResult {
    if !cfg.is_configured() {
        return TransmissionResult::fail("transmission url not configured");
    }
    let down = down_limit_kb.max(0.0).round();
    let up = up_limit_kb.max(0.0).round();
    let down = if down.is_finite() { down } else { 0.0 };
    let up = if up.is_finite() { up } else { 0.0 };
    let payload = json!({
        "method": "session-set",
        "arguments": {
            "speed-limit-down": down,
            "speed-limit-down-enabled": down > 0.0,
            "speed-limit-up": up,
            "speed-limit-up-enabled": up > 0.0,
        }
    });
    let res = match rpc(cfg, payload, timeout_ms, None).await {
        Ok(r) => r,
        Err(e) => return TransmissionResult::fail(err_msg(e)),
    };
    if res.status != 200 {
        return TransmissionResult::fail(format!("transmission http {}", res.status));
    }
    if !result_is_success(&res) {
        let msg = match res.json.as_ref().and_then(|j| j.get("result")) {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            Some(v) if !v.is_null() => colanas_core::json_util::js_string(Some(v)),
            _ => "rpc failed".to_string(),
        };
        return TransmissionResult::fail(msg);
    }
    TransmissionResult {
        ok: true,
        message: "ok".into(),
        ..Default::default()
    }
}

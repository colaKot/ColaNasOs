#![allow(
    clippy::while_let_on_iterator,
    clippy::type_complexity,
    clippy::collapsible_if,
    clippy::explicit_into_iter_loop,
    clippy::needless_borrow,
    clippy::explicit_auto_deref
)]
//! M-Team 专有 API（非 NexusPHP HTML）。迁移自 `src/modules/pt/mteam.ts`。
//!
//! `POST {base}/api/torrent/search`，头 `x-api-key`；分页 JSON。
//! 失败一律返回空 + 原因（订阅不会被一个站点的 API 变更拖死）。

use colanas_core::json_util::{js_number, js_string};
use serde::Serialize;
use serde_json::{Value, json};

use super::http;

pub const DEFAULT_UA: &str = "Mozilla/5.0 (compatible; ColaNasOs/1.0)";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MTeamTorrent {
    pub torrent_id: String,
    pub title: String,
    pub size_bytes: Value,
    pub seeders: Value,
    pub leechers: Value,
    pub download_url: String,
    pub info_hash: Option<String>,
    pub published_at: Option<String>,
}

pub fn num_val(v: f64) -> Value {
    if v.is_finite() && v.fract() == 0.0 && v.abs() < 9_007_199_254_740_992.0 {
        json!(v as i64)
    } else if v.is_finite() {
        json!(v)
    } else {
        Value::Null
    }
}

pub fn category_ids(kind: &str) -> Vec<String> {
    match kind {
        "movie" => vec!["401".into()],
        "tv" => vec!["402".into()],
        "animation" => vec!["404".into()],
        "documentary" => vec!["403".into()],
        _ => Vec::new(),
    }
}

fn encode_uri(s: &str) -> String {
    crate::music::net::encode_uri_component(s)
}

pub fn download_url(base_url: &str, torrent_id: &str, api_key: &str) -> String {
    let base = base_url.trim_end_matches('/');
    format!(
        "{base}/api/torrent/download/{}?apiKey={}",
        encode_uri(torrent_id),
        encode_uri(api_key)
    )
}

fn truthy_str(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => js_string(Some(other)),
    }
}

/// JS `a ?? b` 对 JSON 值的取值
fn coalesce<'a>(v: Option<&'a Value>, fallback: Option<&'a Value>) -> Option<&'a Value> {
    match v {
        Some(x) if !x.is_null() => Some(x),
        _ => fallback,
    }
}

/// 解析 M-Team 搜索响应（结构可能微调，字段都做可选处理）
pub fn parse_m_team(json_in: &Value, base_url: &str, api_key: &str) -> Vec<MTeamTorrent> {
    let Some(list) = json_in.pointer("/data/data").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for raw in list {
        let item = raw;
        let id = truthy_str(item.get("id")).trim().to_string();
        let title = truthy_str(item.get("name")).trim().to_string();
        if id.is_empty() || title.is_empty() {
            continue;
        }
        let size = js_number(item.get("size"));
        let status = item.get("status");
        let status_obj = status.and_then(|s| s.as_object());
        let seeders_raw = coalesce(
            status_obj.and_then(|o| o.get("seeders")),
            item.get("seeders"),
        );
        let leechers_raw = coalesce(
            status_obj.and_then(|o| o.get("leechers")),
            item.get("leechers"),
        );
        let seeders = js_number(seeders_raw);
        let leechers = js_number(leechers_raw);
        let size_bytes = if size.is_finite() && size > 0.0 {
            num_val(size)
        } else {
            Value::Null
        };
        let seeders_v = if seeders.is_finite() {
            num_val(seeders)
        } else {
            Value::Null
        };
        let leechers_v = if leechers.is_finite() {
            num_val(leechers)
        } else {
            Value::Null
        };
        let infohash = truthy_str(coalesce(item.get("infoHash"), item.get("info_hash")));
        let published = truthy_str(coalesce(item.get("createdDate"), item.get("created_at")));
        out.push(MTeamTorrent {
            torrent_id: id.clone(),
            title,
            size_bytes,
            seeders: seeders_v,
            leechers: leechers_v,
            download_url: download_url(base_url, &id, api_key),
            info_hash: if infohash.is_empty() {
                None
            } else {
                Some(infohash)
            },
            published_at: if published.is_empty() {
                None
            } else {
                Some(published)
            },
        });
    }
    out
}

fn slice_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn js_num_text(v: f64) -> String {
    if v.is_nan() {
        "NaN".to_string()
    } else if v.is_infinite() {
        if v > 0.0 {
            "Infinity".into()
        } else {
            "-Infinity".into()
        }
    } else if v.fract() == 0.0 && v.abs() < 9_007_199_254_740_992.0 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

/// 换取 M-Team 种子的完整下载直链（`POST /api/torrent/genDlToken`，form-urlencoded）
pub async fn gen_dl_token(
    base_url: &str,
    api_key: &str,
    torrent_id: &str,
    timeout_ms: Option<u64>,
) -> Option<String> {
    let base = base_url.trim_end_matches('/');
    if base.is_empty() || api_key.is_empty() || torrent_id.is_empty() {
        return None;
    }
    let timeout = timeout_ms.unwrap_or(12_000).max(3000);
    let form = crate::music::net::form_encode(&[("id".to_string(), torrent_id.to_string())]);
    let headers = vec![
        (
            "content-type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        ),
        ("x-api-key".to_string(), api_key.to_string()),
        ("user-agent".to_string(), DEFAULT_UA.to_string()),
    ];
    let url = format!("{base}/api/torrent/genDlToken");
    let res = http::post_bytes(&url, headers, form.into_bytes(), timeout)
        .await
        .ok()?;
    if !res.ok() {
        return None;
    }
    let json: Value = serde_json::from_slice(&res.body).ok()?;
    let code = js_number(json.get("code"));
    let code = if code.is_nan() { 0.0 } else { code };
    let data = json.get("data");
    let has_data = data
        .map(|d| !d.is_null() && d != &Value::Bool(false))
        .unwrap_or(false);
    if code != 0.0 && !has_data {
        return None;
    }
    let url = match data {
        Some(Value::String(s)) => s.trim().to_string(),
        _ => String::new(),
    };
    let lower = url.to_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        Some(url)
    } else {
        None
    }
}

/// 由内核代抓 .torrent 二进制（校验 bencode 头 `d`）
pub async fn fetch_torrent_bytes(
    url: &str,
    api_key: Option<&str>,
    cookie: Option<&str>,
    user_agent: Option<&str>,
    timeout_ms: Option<u64>,
) -> Option<Vec<u8>> {
    let url = url.trim();
    let lower = url.to_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return None;
    }
    let timeout = timeout_ms.unwrap_or(20_000).max(3000);
    let ua = user_agent.filter(|s| !s.is_empty()).unwrap_or(DEFAULT_UA);
    let mut headers = vec![
        ("user-agent".to_string(), ua.to_string()),
        (
            "accept".to_string(),
            "application/x-bittorrent, */*".to_string(),
        ),
    ];
    if let Some(k) = api_key.filter(|s| !s.is_empty()) {
        headers.push(("x-api-key".to_string(), k.to_string()));
    }
    if let Some(c) = cookie.filter(|s| !s.is_empty()) {
        headers.push(("cookie".to_string(), c.to_string()));
    }
    let res = http::get_bytes(url, headers, timeout).await.ok()?;
    if !res.ok() {
        return None;
    }
    if res.body.len() < 32 || res.body[0] != b'd' {
        return None;
    }
    Some(res.body)
}

/// 搜索 M-Team；返回 (items, reason)
pub async fn search_m_team(
    base_url: &str,
    api_key: &str,
    keyword: &str,
    kind: &str,
    timeout_ms: Option<u64>,
) -> (Vec<MTeamTorrent>, String) {
    let base = base_url.trim_end_matches('/');
    let keyword = keyword.trim();
    if base.is_empty() || api_key.is_empty() || keyword.is_empty() {
        return (Vec::new(), "bad_request".into());
    }
    let timeout = timeout_ms.unwrap_or(12_000).max(3000);
    let payload = json!({
        "mode": "normal",
        "categories": category_ids(kind),
        "keyword": keyword,
        "page": 1,
        "size": 50,
        "pageNumber": 1,
        "pageSize": 50,
        "visible": 1,
    });
    let body = serde_json::to_string(&payload).unwrap_or_default();
    let headers = vec![
        ("content-type".to_string(), "application/json".to_string()),
        ("x-api-key".to_string(), api_key.to_string()),
        ("user-agent".to_string(), DEFAULT_UA.to_string()),
    ];
    let url = format!("{base}/api/torrent/search");
    let res = match http::post_bytes(&url, headers, body.into_bytes(), timeout).await {
        Ok(r) => r,
        Err(e) => return (Vec::new(), slice_chars(&e, 120)),
    };
    if !res.ok() {
        return (Vec::new(), format!("http_{}", res.status));
    }
    let json_in: Value = match serde_json::from_slice(&res.body) {
        Ok(v) => v,
        Err(e) => return (Vec::new(), slice_chars(&e.to_string(), 120)),
    };
    let api_code = js_number(json_in.get("code"));
    let api_code = if api_code.is_nan() { 0.0 } else { api_code };
    let has_data = json_in
        .get("data")
        .map(|d| !d.is_null() && d != &Value::Bool(false))
        .unwrap_or(false);
    if api_code != 0.0 && !has_data {
        let msg = truthy_str(json_in.get("message"));
        return (
            Vec::new(),
            format!("api_{}:{}", js_num_text(api_code), slice_chars(&msg, 60)),
        );
    }
    let items = parse_m_team(&json_in, base, api_key);
    let reason = if items.is_empty() { "empty" } else { "ok" };
    (items, reason.to_string())
}

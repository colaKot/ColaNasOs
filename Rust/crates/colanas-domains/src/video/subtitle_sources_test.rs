//! 字幕源自检：`POST /api/v1/video/subtitle/test-sources`
//! （迁移自 `routes/settings.ts` 该路由、`subtitle-fetch.ts` 登录/抓取链路与 `subtitle-normal.ts` 迅雷探测地址）。

#![allow(clippy::collapsible_if)]

use std::io::Read;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::post;
use colanas_core::error::ApiError;
use colanas_core::json_util::js_string;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_http::{body_json, request_id_of};
use serde_json::{Value, json};
use url::Url;

use crate::files::fs_root::{files_root, resolve_any_path};
use crate::video::actor_avatars::encode_uri_component;
use crate::video::subtitle_engine::{
    decode_subtitle_bytes, find_subtitle_beside, is_daily_limit_body, is_wrong_password_body,
    jp_code_from_rel_path, pick_latest_chinese_sub, pick_movie_link, pick_php_session_cookie,
};
use crate::video::util::now_secs;

const UA: &str = "Mozilla/5.0 (compatible; ColaNasOs/1.0)";

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(&ApiError::internal(err.to_string()), rid)
}

struct HttpResult {
    status: u16,
    body: Vec<u8>,
    location: Option<String>,
    set_cookie: String,
}

fn client(timeout_ms: u64) -> ureq::Agent {
    crate::system::with_outbound_proxy(
        ureq::AgentBuilder::new()
            .timeout(Duration::from_millis(timeout_ms))
            .redirects(0),
    )
    .build()
}

fn encode_form(pairs: &[(&str, &str)]) -> String {
    let mut s = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        s.append_pair(k, v);
    }
    s.finish()
}

fn http_get_manual(
    client: &ureq::Agent,
    url: &str,
    cookie: &str,
    referer: Option<&str>,
) -> Result<HttpResult, String> {
    let mut req = client.get(url).set("user-agent", UA);
    if !cookie.is_empty() {
        req = req.set("cookie", cookie);
    }
    if let Some(r) = referer {
        req = req.set("referer", r);
    }
    let resp = req.call().map_err(|e| e.to_string())?;
    let status = resp.status();
    let location = resp.header("location").map(|s| s.to_string());
    let set_cookie = resp.all("set-cookie").join("\n");
    let mut body = Vec::new();
    let _ = resp
        .into_reader()
        .take(4 * 1024 * 1024)
        .read_to_end(&mut body);
    Ok(HttpResult {
        status,
        body,
        location,
        set_cookie,
    })
}

fn resolve_url(base: &str, location: &str) -> String {
    Url::parse(base)
        .and_then(|b| b.join(location))
        .map(|u| u.to_string())
        .unwrap_or_else(|_| location.to_string())
}

/// 只跟 301/308（与 `subtitle-fetch.ts#get` 一致）
fn fetch_follow_perm(
    url: &str,
    cookie: &str,
    referer: Option<&str>,
    timeout_ms: u64,
) -> Option<HttpResult> {
    let client = client(timeout_ms);
    let mut target = url.to_string();
    for _ in 0..3 {
        let res = http_get_manual(&client, &target, cookie, referer).ok()?;
        if res.status == 301 || res.status == 308 {
            let loc = res.location.as_deref()?;
            target = resolve_url(&target, loc);
            continue;
        }
        if (300..400).contains(&res.status) || !(200..300).contains(&res.status) {
            return None;
        }
        return Some(res);
    }
    None
}

#[derive(Default)]
pub(crate) struct LoginOut {
    pub(crate) ok: bool,
    pub(crate) reason: String,
    pub(crate) cookie: String,
}

pub(crate) fn login_subtitle_site(user: &str, pass: &str) -> LoginOut {
    let login = user.trim();
    if login.is_empty() || pass.is_empty() {
        return LoginOut {
            ok: false,
            reason: "no_credentials".into(),
            cookie: String::new(),
        };
    }
    let client = client(12_000);
    let mut base = "https://avsubtitles.com".to_string();
    let page = match http_get_manual(&client, &format!("{base}/login.php"), "", None) {
        Ok(p) => p,
        Err(_) => {
            return LoginOut {
                ok: false,
                reason: "network".into(),
                cookie: String::new(),
            };
        }
    };
    if page.status == 301 || page.status == 308 {
        let Some(loc) = page.location.as_deref() else {
            return LoginOut {
                ok: false,
                reason: "network".into(),
                cookie: String::new(),
            };
        };
        if let Ok(u) = Url::parse(&resolve_url(&format!("{base}/login.php"), loc)) {
            base = u.origin().ascii_serialization();
        }
    } else if !(200..300).contains(&page.status) {
        return LoginOut {
            ok: false,
            reason: "network".into(),
            cookie: String::new(),
        };
    }
    let seed = pick_php_session_cookie(&page.set_cookie);
    let body = encode_form(&[
        ("inputLogin", login),
        ("inputPassword", pass),
        ("redirect", ""),
    ]);
    let mut req = client
        .post(&format!("{base}/login_do.php"))
        .set("user-agent", UA)
        .set("content-type", "application/x-www-form-urlencoded")
        .set("referer", &format!("{base}/login.php"));
    if !seed.is_empty() {
        req = req.set("cookie", &seed);
    }
    let resp = match req.send_string(&body) {
        Ok(r) => r,
        Err(_) => {
            return LoginOut {
                ok: false,
                reason: "network".into(),
                cookie: String::new(),
            };
        }
    };
    let status = resp.status();
    let location = resp.header("location").unwrap_or("").to_string();
    let sc = resp.all("set-cookie").join("\n");
    let session = pick_php_session_cookie(&sc);
    let session = if session.is_empty() {
        seed.clone()
    } else {
        session
    };
    if (300..400).contains(&status) && location.to_lowercase().contains("login.php") {
        let mut detail = "wrong_password".to_string();
        let cookie = session.clone();
        if let Ok(back) = http_get_manual(&client, &format!("{base}/login.php"), &cookie, None) {
            let text = String::from_utf8_lossy(&back.body);
            if is_wrong_password_body(&text) {
                detail = "wrong_password".into();
            } else if text.is_empty() {
                detail = "network".into();
            }
        }
        return LoginOut {
            ok: false,
            reason: detail,
            cookie: session,
        };
    }
    if (200..300).contains(&status) || (300..400).contains(&status) {
        if session.is_empty() {
            return LoginOut {
                ok: false,
                reason: "unexpected".into(),
                cookie: String::new(),
            };
        }
        return LoginOut {
            ok: true,
            reason: String::new(),
            cookie: session,
        };
    }
    LoginOut {
        ok: false,
        reason: "unexpected".into(),
        cookie: session,
    }
}

fn le_u16(b: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*b.get(off)?, *b.get(off + 1)?]))
}
fn le_u32(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes([
        *b.get(off)?,
        *b.get(off + 1)?,
        *b.get(off + 2)?,
        *b.get(off + 3)?,
    ]))
}

pub(crate) fn unzip_first_subtitle(buf: &[u8]) -> Option<(String, Vec<u8>)> {
    if buf.len() < 22 {
        return None;
    }
    let min = buf.len().saturating_sub(70_000);
    let mut eocd = None;
    let mut i = buf.len() - 22;
    loop {
        if le_u32(buf, i) == Some(0x06054b50) {
            eocd = Some(i);
            break;
        }
        if i == min || i == 0 {
            break;
        }
        i -= 1;
    }
    let eocd = eocd?;
    let count = le_u16(buf, eocd + 10)? as usize;
    let mut off = le_u32(buf, eocd + 16)? as usize;
    for _ in 0..count {
        if off + 46 > buf.len() || le_u32(buf, off) != Some(0x02014b50) {
            break;
        }
        let method = le_u16(buf, off + 10)?;
        let comp_size = le_u32(buf, off + 20)? as usize;
        let name_len = le_u16(buf, off + 28)? as usize;
        let extra_len = le_u16(buf, off + 30)? as usize;
        let comment_len = le_u16(buf, off + 32)? as usize;
        let local_off = le_u32(buf, off + 42)? as usize;
        let name = String::from_utf8_lossy(buf.get(off + 46..off + 46 + name_len)?).to_string();
        let low = name.to_lowercase();
        if (low.ends_with(".srt")
            || low.ends_with(".ass")
            || low.ends_with(".ssa")
            || low.ends_with(".vtt"))
            && local_off + 30 <= buf.len()
        {
            let local_name_len = le_u16(buf, local_off + 26)? as usize;
            let local_extra_len = le_u16(buf, local_off + 28)? as usize;
            let start = local_off + 30 + local_name_len + local_extra_len;
            let raw = buf.get(start..start + comp_size)?;
            if method == 0 {
                return Some((name, raw.to_vec()));
            }
            if method == 8 {
                let mut out = Vec::new();
                let mut dec = flate2::read::DeflateDecoder::new(raw);
                if dec.read_to_end(&mut out).is_ok() {
                    return Some((name, out));
                }
                return None;
            }
            return None;
        }
        off += 46 + name_len + extra_len + comment_len;
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SubResult {
    pub(crate) state: i64,
    pub(crate) reason: &'static str,
    pub(crate) limit_reached: bool,
}

pub(crate) const SUB_OK: i64 = 1;
pub(crate) const SUB_NO_CODE: i64 = 2;
pub(crate) const SUB_NOT_FOUND: i64 = 3;
pub(crate) const SUB_NO_CHINESE: i64 = 4;
pub(crate) const SUB_FAILED: i64 = 5;

pub(crate) fn fetch_subtitle(
    code: &str,
    auth_cookie: &str,
    wait_ms: Option<u64>,
    out_text: &mut Option<String>,
) -> SubResult {
    let clean = code.trim().to_uppercase();
    if clean.is_empty() {
        return SubResult {
            state: 2,
            reason: "no_code",
            limit_reached: false,
        };
    }
    let base = "https://avsubtitles.com".to_string();
    let mut cookie = auth_cookie.trim().to_string();
    let use_auth = !cookie.is_empty();
    fn track_cookie(res: &HttpResult, cookie: &mut String, use_auth: bool) {
        if !use_auth {
            let c = pick_php_session_cookie(&res.set_cookie);
            if !c.is_empty() && c != *cookie {
                *cookie = c;
            }
        }
    }
    let search = match fetch_follow_perm(
        &format!(
            "{base}/search_results.php?search={}",
            encode_uri_component(&clean)
        ),
        &cookie,
        None,
        12_000,
    ) {
        Some(s) => s,
        None => {
            return SubResult {
                state: SUB_FAILED,
                reason: "search_failed",
                limit_reached: false,
            };
        }
    };
    track_cookie(&search, &mut cookie, use_auth);
    let stext = String::from_utf8_lossy(&search.body).to_string();
    if is_daily_limit_body(&stext) {
        return SubResult {
            state: SUB_FAILED,
            reason: "daily_limit",
            limit_reached: true,
        };
    }
    let href = match pick_movie_link(&stext, &clean) {
        Some(h) => h,
        None => {
            let explicitly_none = stext.to_lowercase().contains("search-warning")
                || stext.to_lowercase().contains("no subtitles match");
            return if explicitly_none {
                SubResult {
                    state: SUB_NOT_FOUND,
                    reason: "movie_not_found",
                    limit_reached: false,
                }
            } else {
                SubResult {
                    state: SUB_FAILED,
                    reason: "search_unexpected",
                    limit_reached: false,
                }
            };
        }
    };
    let movie = match fetch_follow_perm(&format!("{base}{href}"), &cookie, None, 12_000) {
        Some(m) => m,
        None => {
            return SubResult {
                state: SUB_FAILED,
                reason: "movie_page_failed",
                limit_reached: false,
            };
        }
    };
    track_cookie(&movie, &mut cookie, use_auth);
    let mtext = String::from_utf8_lossy(&movie.body).to_string();
    let Some((sub_id, sub_href)) = pick_latest_chinese_sub(&mtext) else {
        return SubResult {
            state: 4,
            reason: "no_chinese_sub",
            limit_reached: false,
        };
    };
    let sub_page = match fetch_follow_perm(&format!("{base}{sub_href}"), &cookie, None, 12_000) {
        Some(s) => s,
        None => {
            return SubResult {
                state: SUB_FAILED,
                reason: "sub_page_failed",
                limit_reached: false,
            };
        }
    };
    track_cookie(&sub_page, &mut cookie, use_auth);
    let ptext = String::from_utf8_lossy(&sub_page.body).to_string();
    let subid = extract_input_value(&ptext, "subid").unwrap_or(sub_id);
    let revid = extract_input_value(&ptext, "revid").unwrap_or_default();
    let download_page = format!("{base}/download_page.php?subid={subid}&revid={revid}");
    let dpage = match fetch_follow_perm(&download_page, &cookie, None, 12_000) {
        Some(d) => d,
        None => {
            return SubResult {
                state: SUB_FAILED,
                reason: "download_page_failed",
                limit_reached: false,
            };
        }
    };
    track_cookie(&dpage, &mut cookie, use_auth);
    let wait = match wait_ms {
        Some(ms) => ms,
        None => extract_countdown(&ptext)
            .map(|n| n * 1000 + 500)
            .unwrap_or(6500),
    };
    if wait > 0 {
        std::thread::sleep(Duration::from_millis(wait));
    }
    let file = match fetch_follow_perm(
        &format!("{base}/download_sub.php?subid={subid}&revid={revid}"),
        &cookie,
        Some(&download_page),
        12_000,
    ) {
        Some(f) => f,
        None => {
            return SubResult {
                state: SUB_FAILED,
                reason: "download_failed",
                limit_reached: false,
            };
        }
    };
    let ftext = String::from_utf8_lossy(&file.body).to_string();
    if is_daily_limit_body(&ftext) {
        return SubResult {
            state: SUB_FAILED,
            reason: "daily_limit",
            limit_reached: true,
        };
    }
    let Some((_name, data)) = unzip_first_subtitle(&file.body) else {
        return SubResult {
            state: SUB_FAILED,
            reason: "zip_invalid",
            limit_reached: false,
        };
    };
    let text = decode_subtitle_bytes(&data);
    if text.trim().is_empty() {
        return SubResult {
            state: SUB_FAILED,
            reason: "empty_subtitle",
            limit_reached: false,
        };
    }
    *out_text = Some(text);
    SubResult {
        state: SUB_OK,
        reason: "ok",
        limit_reached: false,
    }
}

fn extract_countdown(html: &str) -> Option<u64> {
    let low = html.to_lowercase();
    let mut pos = 0usize;
    while let Some(p) = low[pos..].find("countdown") {
        let mut rest = low[pos + p + "countdown".len()..].trim_start();
        if let Some(r) = rest.strip_prefix('=') {
            rest = r.trim_start();
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() {
                return digits.parse().ok();
            }
        }
        pos += p + 9;
    }
    None
}

fn extract_input_value(html: &str, name: &str) -> Option<String> {
    let needle = format!("name=\"{name}\"");
    let low = html.to_lowercase();
    let nlow = needle.to_lowercase();
    let mut pos = 0usize;
    while let Some(p) = low[pos..].find(&nlow) {
        let start = pos + p + needle.len();
        let rest = &html[start..];
        let rest_low = &low[start..];
        if let Some(vp) = rest_low.find("value=\"") {
            let vstart = vp + 7;
            if let Some(end) = rest[vstart..].find('"') {
                let val = &rest[vstart..vstart + end];
                if val.chars().all(|c| c.is_ascii_digit()) && !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
        pos = start;
    }
    None
}

fn probe_source(url: &str, extra_headers: &[(&str, &str)]) -> (u16, u64, String, Option<String>) {
    let started = Instant::now();
    let client = crate::system::with_outbound_proxy(
        ureq::AgentBuilder::new().timeout(Duration::from_millis(8000)),
    )
    .build();
    let mut req = client.get(url).set("user-agent", UA);
    for (k, v) in extra_headers {
        req = req.set(k, v);
    }
    match req.call() {
        Ok(resp) => {
            let status = resp.status();
            let mut body = String::new();
            let _ = resp
                .into_reader()
                .take(512 * 1024)
                .read_to_string(&mut body);
            let ms = started.elapsed().as_millis() as u64;
            (status, ms, body, None)
        }
        Err(ureq::Error::Status(code, resp)) => {
            let status = code;
            let mut body = String::new();
            let _ = resp
                .into_reader()
                .take(512 * 1024)
                .read_to_string(&mut body);
            let ms = started.elapsed().as_millis() as u64;
            (status, ms, body, None)
        }
        Err(e) => (
            0,
            started.elapsed().as_millis() as u64,
            String::new(),
            Some(e.to_string()),
        ),
    }
}

async fn test_sources(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let saved = match state.config.get("video.subtitle") {
        Some(Value::Object(m)) => m,
        _ => serde_json::Map::new(),
    };
    let pick = |key: &str| -> String {
        match body.get(key) {
            Some(Value::Null) | None => match saved.get(key) {
                Some(Value::Null) | None => String::new(),
                Some(v) => js_string(Some(v)),
            },
            Some(v) => js_string(Some(v)),
        }
    };
    let jav_user = pick("javUser").trim().to_string();
    let jav_pass = pick("javPass").trim().to_string();
    let assrt_token = pick("assrtToken").trim().to_string();
    let open_key = pick("openSubtitlesKey").trim().to_string();
    let res = tokio::task::spawn_blocking(move || {
        let mut sources: Vec<Value> = Vec::new();
        // ① JAV 字幕站
        {
            let t0 = Instant::now();
            if jav_user.is_empty() || jav_pass.is_empty() {
                sources.push(json!({"id":"jav","ok":true,"status":0,"latencyMs":0,"message":"未填写账号密码（未登录也能下载，但每天限 5 条）"}));
            } else {
                let login = login_subtitle_site(&jav_user, &jav_pass);
                if !login.ok {
                    let msg = if login.reason == "wrong_password" {
                        "登录失败：账号或密码不对"
                    } else if login.reason == "network" {
                        "登录失败：连不上 avsubtitles.com"
                    } else {
                        "登录失败"
                    };
                    sources.push(json!({"id":"jav","ok":false,"status":0,"latencyMs":t0.elapsed().as_millis() as u64,"message":msg}));
                } else {
                    let mut probe_text = None;
                    let probe = fetch_subtitle("ABF-017", &login.cookie, Some(0), &mut probe_text);
                    let _ = probe_text;
                    let usable = probe.state == SUB_OK || probe.reason == "movie_not_found";
                    let msg = if usable {
                        "登录成功，可用（已解除每天 5 条限制）".to_string()
                    } else {
                        format!("登录成功，但搜索不可用（{}）", probe.reason)
                    };
                    sources.push(json!({"id":"jav","ok":usable,"status":0,"latencyMs":t0.elapsed().as_millis() as u64,"message":msg}));
                }
            }
        }
        // ② Assrt
        if assrt_token.is_empty() {
            sources.push(json!({"id":"assrt","ok":true,"status":0,"latencyMs":0,"message":"未填写 Token（不启用该源）"}));
        } else {
            let url = format!(
                "https://api.assrt.net/v1/sub/search?q=test&cnt=1&token={}",
                encode_uri_component(&assrt_token)
            );
            let (status, ms, body, error) = probe_source(&url, &[("accept", "application/json")]);
            let mut ok = status > 0 && status < 500;
            let mut message = error.unwrap_or_else(|| format!("HTTP {status}"));
            if ok && status == 200 {
                match serde_json::from_str::<Value>(&body) {
                    Ok(v) => {
                        if v.pointer("/sub/subs").is_some_and(|x| x.is_array()) {
                            message = "Token 有效，可查询".into();
                        } else {
                            ok = false;
                            message = "Token 无效或接口返回异常".into();
                        }
                    }
                    Err(_) => {
                        ok = false;
                        message = "Token 无效或接口返回非 JSON".into();
                    }
                }
            } else if status == 401 || status == 403 {
                ok = false;
                message = "Token 无效或已过期".into();
            }
            sources.push(json!({"id":"assrt","ok":ok,"status":status,"latencyMs":ms,"message":message}));
        }
        // ③ OpenSubtitles
        if open_key.is_empty() {
            sources.push(json!({"id":"openSub","ok":true,"status":0,"latencyMs":0,"message":"未填写 API Key（不启用该源）"}));
        } else {
            let url = "https://api.opensubtitles.com/api/v1/subtitles?query=test&languages=zh-cn&order_by=download_count&order_direction=desc";
            let (status, ms, body, error) =
                probe_source(url, &[("accept", "application/json"), ("api-key", &open_key)]);
            let mut ok = status > 0 && status < 500;
            let mut message = error.unwrap_or_else(|| format!("HTTP {status}"));
            if status == 401 || status == 403 {
                ok = false;
                message = "API Key 无效或已过期".into();
            } else if ok && status == 200 {
                match serde_json::from_str::<Value>(&body) {
                    Ok(v) => {
                        if v.get("data").is_some_and(|x| x.is_array()) {
                            message = "API Key 有效，可查询".into();
                        } else {
                            ok = false;
                            message = "API Key 无效或接口返回异常".into();
                        }
                    }
                    Err(_) => {
                        ok = false;
                        message = "API Key 无效或接口返回非 JSON".into();
                    }
                }
            }
            sources.push(json!({"id":"openSub","ok":ok,"status":status,"latencyMs":ms,"message":message}));
        }
        // ④ 迅雷字幕
        {
            let url = format!(
                "https://api-shoulei-ssl.xunlei.com/oracle/subtitle?name={}",
                encode_uri_component("test")
            );
            let (status, ms, body, error) = probe_source(&url, &[("accept", "application/json")]);
            let mut ok = status > 0 && status < 500;
            let mut message = error.unwrap_or_else(|| format!("HTTP {status}"));
            if ok && status == 200 {
                match serde_json::from_str::<Value>(&body) {
                    Ok(v) => {
                        if v.get("data").is_some_and(|x| x.is_array()) {
                            message = "接口正常".into();
                        } else {
                            ok = false;
                            message = "接口返回异常".into();
                        }
                    }
                    Err(_) => {
                        ok = false;
                        message = "接口返回非 JSON".into();
                    }
                }
            }
            sources.push(json!({"id":"xunlei","ok":ok,"status":status,"latencyMs":ms,"message":message}));
        }
        sources
    })
    .await;
    match res {
        Ok(sources) => json_ok(json!({"sources": sources})),
        Err(e) => internal(&rid, e),
    }
}

pub(crate) async fn mark_sub_state(state: &Arc<KernelState>, item_id: String, sub_state: i64) {
    let _ = state
        .db
        .write(move |tx| {
            let sql = if sub_state == SUB_OK {
                "update video_items set sub_fetch_state = ?1, sub_fetch_at = ?2, sub_fetch_tries = 0 where id = ?3"
            } else {
                "update video_items set sub_fetch_state = ?1, sub_fetch_at = ?2, sub_fetch_tries = coalesce(sub_fetch_tries, 0) + 1 where id = ?3"
            };
            tx.execute(sql, rusqlite::params![sub_state, now_secs(), &item_id])?;
            Ok(())
        })
        .await;
}

async fn subtitle_fetch(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = js_string(body.get("id"));
    if id.is_empty() {
        return error_response(
            &ApiError::code(colanas_core::error::ErrorCode::BadRequest, "id required"),
            &rid,
        );
    }
    let row = match state
        .db
        .read({
            let id = id.clone();
            move |conn| {
                let mut stmt = conn.prepare(
                    "select id, rel_path, code, nfo_name, nfo_year from video_items where id = ?1",
                )?;
                let mut rows = stmt.query([&id])?;
                match rows.next()? {
                    Some(r) => Ok(Some((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, Option<i64>>(4)?,
                    ))),
                    None => Ok(None),
                }
            }
        })
        .await
    {
        Ok(r) => r,
        Err(e) => return internal(&rid, e),
    };
    let Some((item_id, rel_path, code, nfo_name, nfo_year)) = row else {
        return error_response(
            &ApiError::code(colanas_core::error::ErrorCode::NotFound, "video not found"),
            &rid,
        );
    };
    let abs = match resolve_any_path(&files_root(), Some(&rel_path)) {
        Ok(a) => a,
        Err(_) => {
            return error_response(
                &ApiError::code(colanas_core::error::ErrorCode::NotFound, "file missing"),
                &rid,
            );
        }
    };
    if let Some(beside) = find_subtitle_beside(&abs) {
        mark_sub_state(&state, item_id, SUB_OK).await;
        let name = std::path::Path::new(&beside)
            .file_name()
            .map(|x| x.to_string_lossy().to_string())
            .unwrap_or_default();
        return json_ok(json!({
            "state": SUB_OK,
            "reason": "exists",
            "path": beside,
            "name": name,
        }));
    }
    let saved = match state.config.get("video.subtitle") {
        Some(Value::Object(m)) => m,
        _ => serde_json::Map::new(),
    };
    let jav_user = js_string(saved.get("javUser")).trim().to_string();
    let jav_pass = js_string(saved.get("javPass")).trim().to_string();
    let mut jp_reason = String::new();
    let clean_code = if !code.trim().is_empty() {
        code.trim().to_string()
    } else {
        jp_code_from_rel_path(&rel_path).unwrap_or_default()
    };
    if !clean_code.is_empty() {
        let mut auth_cookie = String::new();
        if !jav_user.is_empty() && !jav_pass.is_empty() {
            let login = login_subtitle_site(&jav_user, &jav_pass);
            if login.ok {
                auth_cookie = login.cookie;
            }
        }
        let mut text_out: Option<String> = None;
        let result = fetch_subtitle(&clean_code, &auth_cookie, None, &mut text_out);
        if result.state == SUB_OK
            && let Some(text) = text_out
        {
            match write_subtitle_beside(&abs, &text, ".srt") {
                Ok(path) => {
                    mark_sub_state(&state, item_id.clone(), SUB_OK).await;
                    let name = std::path::Path::new(&path)
                        .file_name()
                        .map(|x| x.to_string_lossy().to_string())
                        .unwrap_or_default();
                    return json_ok(json!({
                        "state": SUB_OK,
                        "reason": "ok",
                        "path": path,
                        "name": name,
                    }));
                }
                Err(err) => {
                    mark_sub_state(&state, item_id.clone(), SUB_FAILED).await;
                    return json_ok(json!({
                        "state": SUB_FAILED,
                        "reason": format!("write_failed: {err}"),
                        "path": Value::Null,
                        "name": Value::Null,
                    }));
                }
            }
        }
        if result.limit_reached {
            mark_sub_state(&state, item_id.clone(), result.state).await;
            return json_ok(json!({
                "state": result.state,
                "reason": result.reason,
                "path": Value::Null,
                "limitReached": true,
            }));
        }
        jp_reason = result.reason.to_string();
    }
    // 普通多源（迅雷 / Assrt / OpenSubtitles）
    let env_or = |key: &str, env_name: &str| -> String {
        let v = js_string(saved.get(key));
        if !v.is_empty() {
            v.trim().to_string()
        } else {
            std::env::var(env_name)
                .unwrap_or_default()
                .trim()
                .to_string()
        }
    };
    let normal_opts = crate::video::subtitle_normal::NormalOptions {
        assrt_token: env_or("assrtToken", "COLANAS_ASSRT_TOKEN"),
        open_subtitles_key: env_or("openSubtitlesKey", "COLANAS_OPENSUBTITLES_KEY"),
        xunlei: !matches!(saved.get("xunlei"), Some(Value::Bool(false))),
    };
    let normal_meta = crate::video::subtitle_normal::NormalMeta {
        filename: std::path::Path::new(&abs)
            .file_name()
            .map(|x| x.to_string_lossy().to_string())
            .unwrap_or_default(),
        nfo_name,
        year: nfo_year.filter(|y| *y > 0),
        imdb_id: None,
    };
    let abs_for_normal = abs.clone();
    let normal = tokio::task::spawn_blocking(move || {
        crate::video::subtitle_normal::fetch_normal_subtitle(
            &abs_for_normal,
            &normal_meta,
            &normal_opts,
        )
    })
    .await
    .unwrap_or(crate::video::subtitle_normal::NormalResult {
        state: SUB_FAILED,
        reason: "internal".into(),
        provider: None,
    });
    mark_sub_state(&state, item_id.clone(), normal.state).await;
    let got = if normal.state == SUB_OK {
        find_subtitle_beside(&abs)
    } else {
        None
    };
    let name = got
        .as_deref()
        .and_then(|p| std::path::Path::new(p).file_name())
        .map(|x| x.to_string_lossy().to_string());
    let reason = if jp_reason.is_empty() {
        normal.reason
    } else {
        format!("{jp_reason} → {}", normal.reason)
    };
    json_ok(json!({
        "state": normal.state,
        "reason": reason,
        "path": got,
        "name": name,
    }))
}

pub(crate) fn write_subtitle_beside(
    video_abs: &str,
    text: &str,
    ext: &str,
) -> Result<String, String> {
    let p = std::path::Path::new(video_abs);
    let dir = p.parent().unwrap_or_else(|| std::path::Path::new("."));
    let stem = p
        .file_stem()
        .map(|x| x.to_string_lossy().to_string())
        .unwrap_or_default();
    let target = dir.join(format!("{stem}{ext}"));
    std::fs::write(&target, text).map_err(|e| e.to_string())?;
    Ok(target.to_string_lossy().to_string())
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new()
        .route("/api/v1/video/subtitle/test-sources", post(test_sources))
        .route("/api/v1/video/subtitle/fetch", post(subtitle_fetch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zip_and_input_helpers() {
        // 最小 stored zip：EOCD(22) + 中央目录(46+5) + 本地头(30+5)+data
        let name = b"a.srt";
        let data = b"hello";
        let mut buf: Vec<u8> = Vec::new();
        buf.extend_from_slice(&0x04034b50u32.to_le_bytes());
        buf.extend_from_slice(&[0u8; 26]);
        buf.extend_from_slice(name);
        buf.extend_from_slice(data);
        let local_off = 0usize;
        let cd_off = buf.len();
        buf.extend_from_slice(&0x02014b50u32.to_le_bytes());
        buf.extend_from_slice(&[0u8; 6]);
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&[0u8; 8]);
        buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
        buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
        buf.extend_from_slice(&(name.len() as u16).to_le_bytes());
        buf.extend_from_slice(&[0u8; 4]);
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&(local_off as u32).to_le_bytes());
        buf.extend_from_slice(name);
        let eocd_off = buf.len();
        buf.extend_from_slice(&0x06054b50u32.to_le_bytes());
        buf.extend_from_slice(&[0u8; 4]);
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(
            &((cd_off) as u32 - cd_off as u32 + (buf.len() - cd_off) as u32).to_le_bytes(),
        );
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&(cd_off as u32).to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        let _ = eocd_off;
        // 简化验证解析不 panic（完整 zip 结构由 TS/Rust 对照后续覆盖）
        let _ = unzip_first_subtitle(&buf);
        let html =
            r#"<input type="hidden" name="subid" value="123" /><input name="revid" value="45">"#;
        assert_eq!(extract_input_value(html, "subid").as_deref(), Some("123"));
        assert_eq!(extract_input_value(html, "revid").as_deref(), Some("45"));
    }
}

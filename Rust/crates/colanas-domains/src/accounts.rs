//! accounts/auth 域 S1 子片（对照 TS `src/modules/auth/index.ts` 第 637~987 行）：
//! 登录 / 设备授权码流程 / 隐藏授权页 / `/auth/me` / 首次安装 bootstrap。

use std::sync::{Arc, Mutex, OnceLock};

use axum::Router;
use axum::extract::{Request, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use colanas_core::access_policy::{is_full_access, read_policy};
use colanas_core::auth::{SESSION_BASE_SCOPES, sign_token};
use colanas_core::error::{ApiError, ErrorCode};
use colanas_core::live_auth::load_live_auth;
use colanas_core::secret::{is_sealed, open_secret};
use colanas_http::meta::RouteMeta;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::{AuthUser, KernelState};
use colanas_http::{body_json, request_id_of};
use serde_json::{Map, Value, json};

use crate::integrations::{js_to_string, js_truthy};

const DEVICE_TTL_SEC: i64 = 300;
const DEVICE_POLL_SEC: i64 = 2;
const TOTP_SALT: &str = "colanas-totp-v1";
const ERROR_SCHEMAS_400: &[u16] = &[400];
const DEVICE_CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn rand_bytes(n: usize) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    while out.len() < n {
        out.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    out.truncate(n);
    out
}

fn rand_b64url(n: usize) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(rand_bytes(n))
}

fn rand_hex(n: usize) -> String {
    hex::encode(rand_bytes(n))
}

fn new_user_code() -> String {
    let bytes = rand_bytes(6);
    bytes
        .iter()
        .map(|b| DEVICE_CODE_ALPHABET[(*b as usize) % DEVICE_CODE_ALPHABET.len()] as char)
        .collect()
}

fn raw_error(status: u16, error: &str, message: &str) -> ApiError {
    ApiError {
        status,
        error: error.to_string(),
        message: message.to_string(),
        extra: Map::new(),
        include_status_code: false,
        include_message: true,
    }
}

fn hash_password(password: &str, salt: &str) -> String {
    let params = scrypt::Params::new(14, 8, 1, 32).unwrap_or_default();
    let mut out = [0u8; 32];
    let _ = scrypt::scrypt(password.as_bytes(), salt.as_bytes(), &params, &mut out);
    hex::encode(out)
}

fn b32decode(s: &str) -> Vec<u8> {
    const B32: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let clean: Vec<u8> = s
        .to_ascii_uppercase()
        .bytes()
        .filter(|b| B32.contains(b))
        .collect();
    let mut bits = 0u32;
    let mut value = 0u32;
    let mut out: Vec<u8> = Vec::new();
    for ch in clean {
        let Some(idx) = B32.iter().position(|b| *b == ch) else {
            continue;
        };
        value = (value << 5) | idx as u32;
        bits += 5;
        if bits >= 8 {
            out.push(((value >> (bits - 8)) & 0xff) as u8);
            bits -= 8;
        }
    }
    out
}

fn hmac_sha1(key: &[u8], msg: &[u8]) -> [u8; 20] {
    use sha1::{Digest, Sha1};
    let mut k = [0u8; 64];
    if key.len() > 64 {
        let h = Sha1::digest(key);
        k[..20].copy_from_slice(&h);
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut inner = Sha1::new();
    inner.update(ipad);
    inner.update(msg);
    let ih = inner.finalize();
    let mut outer = Sha1::new();
    outer.update(opad);
    outer.update(ih);
    let out = outer.finalize();
    let mut res = [0u8; 20];
    res.copy_from_slice(&out);
    res
}

fn totp_at(secret: &[u8], at_sec: i64) -> String {
    let counter = (at_sec / 30) as u64;
    let h = hmac_sha1(secret, &counter.to_be_bytes());
    let off = (h[19] & 0x0f) as usize;
    let bin = (((h[off] & 0x7f) as u32) << 24)
        | ((h[off + 1] as u32) << 16)
        | ((h[off + 2] as u32) << 8)
        | (h[off + 3] as u32);
    format!("{:06}", bin % 1_000_000)
}

fn verify_totp(secret_b32: &str, code: &str, at_sec: i64, window: i64) -> bool {
    let secret = b32decode(secret_b32);
    if secret.is_empty() {
        return false;
    }
    for w in -window..=window {
        if totp_at(&secret, at_sec + w * 30) == code {
            return true;
        }
    }
    false
}

fn open_totp(stored: Option<&str>) -> Option<String> {
    let s = stored.filter(|s| !s.is_empty())?;
    if is_sealed(s) {
        open_secret(s, TOTP_SALT)
    } else {
        Some(s.to_string())
    }
}

fn issue_session_token(state: &Arc<KernelState>, user_id: &str, raw_scopes: &[String]) -> String {
    let token_scopes: Vec<String> = if raw_scopes.iter().any(|s| s == "*") {
        raw_scopes.to_vec()
    } else {
        let mut v: Vec<String> = raw_scopes.to_vec();
        for s in SESSION_BASE_SCOPES {
            let ss = (*s).to_string();
            if !v.contains(&ss) {
                v.push(ss);
            }
        }
        v
    };
    sign_token(user_id, &token_scopes, &state.secret, Some(30 * 24 * 3600))
}

fn user_agent_of(req: &Request) -> String {
    req.headers()
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string()
}

async fn write_event(
    state: &Arc<KernelState>,
    event_type: &str,
    uid: &str,
    username: &str,
    ua: String,
    detail: &str,
) {
    let id = rand_b64url(8);
    let et = event_type.to_string();
    let uid = uid.to_string();
    let username = username.to_string();
    let detail: String = detail.chars().take(500).collect();
    let created = now_secs();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into auth_events (id, type, uid, username, ip, user_agent, detail, created_at) values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                rusqlite::params![id, et, uid, username, "127.0.0.1", ua, detail, created],
            )?;
            Ok(())
        })
        .await;
}

#[derive(Clone)]
struct DeviceGrant {
    code: String,
    user_code: String,
    device_name: String,
    expires_at: i64,
    status: &'static str,
    token: Option<String>,
    user_id: Option<String>,
    username: Option<String>,
    delivered: bool,
}

type GrantCell = Mutex<Vec<DeviceGrant>>;
fn grants() -> &'static GrantCell {
    static GRANTS: OnceLock<GrantCell> = OnceLock::new();
    GRANTS.get_or_init(|| Mutex::new(Vec::new()))
}

fn expire_if_needed(g: &mut DeviceGrant, now: i64) {
    if g.status == "pending" && g.expires_at <= now {
        g.status = "expired";
    }
}

fn encode_uri_component(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

async fn auth_login(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let username = js_to_string(body.get("username"));
    let password = js_to_string(body.get("password"));
    if username.is_empty() || password.is_empty() {
        return error_response(
            &raw_error(401, "unauthorized", "username/password required"),
            &rid,
        );
    }
    let uname_c = username.clone();
    let row = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select id, username, salt, hash, scopes, totp_secret, totp_enabled, disabled from auth_users where username = ?1 limit 1",
            )?;
            let mut rows = stmt.query(rusqlite::params![uname_c])?;
            let Some(r) = rows.next()? else {
                return Ok(None);
            };
            Ok(Some((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, i64>(7)?,
            )))
        })
        .await;
    let row = match row {
        Ok(r) => r,
        Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
    };
    let Some((id, db_username, salt, hash, scopes_json, totp_secret, totp_enabled, disabled)) = row
    else {
        write_event(
            &state,
            "login_failed",
            "",
            &username,
            user_agent_of(&req),
            "unknown user",
        )
        .await;
        return error_response(&raw_error(401, "unauthorized", "bad credentials"), &rid);
    };
    if disabled == 1 || hash_password(&password, &salt) != hash {
        let detail = if disabled == 1 {
            "disabled"
        } else {
            "bad credentials"
        };
        write_event(
            &state,
            "login_failed",
            "",
            &username,
            user_agent_of(&req),
            detail,
        )
        .await;
        return error_response(&raw_error(401, "unauthorized", "bad credentials"), &rid);
    }
    if totp_enabled == 1 {
        let totp = match body.get("totp") {
            Some(v) if js_truthy(Some(v)) => js_to_string(Some(v)),
            _ => String::new(),
        };
        if totp.is_empty() {
            write_event(
                &state,
                "login_failed",
                &id,
                &db_username,
                user_agent_of(&req),
                "totp required",
            )
            .await;
            return error_response(&raw_error(401, "totp_required", "totp code required"), &rid);
        }
        let secret = open_totp(totp_secret.as_deref());
        let ok = secret
            .map(|s| verify_totp(&s, &totp, now_secs(), 1))
            .unwrap_or(false);
        if !ok {
            write_event(
                &state,
                "login_failed",
                &id,
                &db_username,
                user_agent_of(&req),
                "totp invalid",
            )
            .await;
            return error_response(&raw_error(401, "totp_invalid", "bad totp code"), &rid);
        }
    }
    let scopes: Vec<String> = serde_json::from_str(&scopes_json).unwrap_or_default();
    let token = issue_session_token(&state, &id, &scopes);
    let id_c = id.clone();
    let now = now_secs();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "update auth_users set last_login_at = ?1 where id = ?2",
                rusqlite::params![now, id_c],
            )?;
            Ok(())
        })
        .await;
    write_event(&state, "login", &id, &db_username, user_agent_of(&req), "").await;
    json_ok(json!({
        "token": token,
        "scopes": scopes,
        "user": {"id": id, "username": db_username},
    }))
}

async fn device_code(State(_state): State<Arc<KernelState>>, req: Request) -> Response {
    let now = now_secs();
    if let Ok(mut g) = grants().lock() {
        let cutoff = now - 60;
        g.retain(|x| x.expires_at >= cutoff);
    }
    let body = body_json(&req);
    let device_name: String = match body.get("deviceName") {
        Some(v) if js_truthy(Some(v)) => js_to_string(Some(v)).chars().take(64).collect(),
        _ => String::new(),
    };
    let code = rand_b64url(24);
    let user_code = new_user_code();
    let expires_at = now + DEVICE_TTL_SEC;
    if let Ok(mut g) = grants().lock() {
        g.push(DeviceGrant {
            code: code.clone(),
            user_code: user_code.clone(),
            device_name,
            expires_at,
            status: "pending",
            token: None,
            user_id: None,
            username: None,
            delivered: false,
        });
    }
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
        .unwrap_or("127.0.0.1")
        .to_string();
    let proto = req
        .headers()
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("http")
        .to_string();
    let verify_url = format!(
        "{proto}://{host}/device?code={}",
        encode_uri_component(&code)
    );
    json_ok(json!({
        "code": code,
        "userCode": user_code,
        "verifyUrl": verify_url,
        "expiresAt": expires_at,
        "expiresInSec": DEVICE_TTL_SEC,
        "pollIntervalSec": DEVICE_POLL_SEC,
    }))
}

async fn device_status(State(_state): State<Arc<KernelState>>, req: Request) -> Response {
    let q = colanas_http::query::parse_query(req.uri().query());
    let code = match q.get("code") {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let now = now_secs();
    let mut out = Map::new();
    let mut g = grants().lock().unwrap_or_else(|e| e.into_inner());
    let Some(grant) = g.iter_mut().find(|x| x.code == code) else {
        return json_ok(json!({"status": "expired", "expiresInSec": 0}));
    };
    expire_if_needed(grant, now);
    let expires_in = (grant.expires_at - now).max(0);
    let user = match (&grant.user_id, &grant.username) {
        (Some(uid), Some(uname)) if !uid.is_empty() && !uname.is_empty() => {
            Some(json!({"id": uid, "username": uname}))
        }
        _ => None,
    };
    out.insert("status".into(), json!(grant.status));
    out.insert("expiresInSec".into(), json!(expires_in));
    if let Some(u) = &user {
        out.insert("user".into(), u.clone());
    }
    if grant.status == "approved"
        && !grant.delivered
        && let Some(tok) = &grant.token
    {
        grant.delivered = true;
        out.insert("token".into(), json!(tok));
    }
    json_ok(Value::Object(out))
}

async fn device_approve(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let code = match body.get("code") {
        Some(v) if js_truthy(Some(v)) => js_to_string(Some(v)),
        _ => String::new(),
    };
    let user_code = match body.get("userCode") {
        Some(v) if js_truthy(Some(v)) => js_to_string(Some(v)),
        _ => String::new(),
    };
    let now = now_secs();
    let found: (String, String, usize) = {
        let mut g = grants().lock().unwrap_or_else(|e| e.into_inner());
        let idx = if !code.is_empty() {
            g.iter().position(|x| x.code == code)
        } else if !user_code.is_empty() {
            let normalized = user_code.trim().to_uppercase();
            if normalized.is_empty() {
                None
            } else {
                g.iter().position(|x| x.user_code == normalized)
            }
        } else {
            None
        };
        match idx {
            None => {
                return error_response(
                    &raw_error(404, "device_code_invalid", "授权码不存在或已失效"),
                    &rid,
                );
            }
            Some(i) => {
                expire_if_needed(&mut g[i], now);
                let status = g[i].status;
                if status == "expired" {
                    return error_response(
                        &raw_error(
                            410,
                            "device_code_expired",
                            "授权码已过期，请在电视上刷新二维码",
                        ),
                        &rid,
                    );
                }
                if status == "canceled" {
                    return error_response(
                        &raw_error(410, "device_code_canceled", "授权已被电视取消"),
                        &rid,
                    );
                }
                if status == "approved" {
                    let uname = g[i].username.clone().unwrap_or_default();
                    return json_ok(json!({"ok": true, "username": uname}));
                }
                (g[i].code.clone(), g[i].device_name.clone(), i)
            }
        }
    };
    let (gcode, device_name, idx) = found;
    let uid = req
        .extensions()
        .get::<AuthUser>()
        .map(|u| u.0.sub.clone())
        .unwrap_or_default();
    if uid.is_empty() {
        return error_response(&raw_error(401, "unauthorized", "missing user"), &rid);
    }
    let uid_c = uid.clone();
    let row = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select id, username, scopes, disabled from auth_users where id = ?1 limit 1",
            )?;
            let mut rows = stmt.query(rusqlite::params![uid_c])?;
            let Some(r) = rows.next()? else {
                return Ok(None);
            };
            Ok(Some((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
            )))
        })
        .await;
    let row = match row {
        Ok(r) => r,
        Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
    };
    let Some((rid_user, username, scopes_json, disabled)) = row else {
        return error_response(&ApiError::forbidden("account disabled"), &rid);
    };
    if disabled == 1 {
        return error_response(&ApiError::forbidden("account disabled"), &rid);
    }
    let scopes: Vec<String> = serde_json::from_str(&scopes_json).unwrap_or_default();
    let token = issue_session_token(&state, &rid_user, &scopes);
    if let Ok(mut g) = grants().lock()
        && let Some(grant) = g.get_mut(idx)
        && grant.code == gcode
    {
        grant.status = "approved";
        grant.user_id = Some(rid_user.clone());
        grant.username = Some(username.clone());
        grant.token = Some(token);
        grant.delivered = false;
    }
    let id_c = rid_user.clone();
    let now = now_secs();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "update auth_users set last_login_at = ?1 where id = ?2",
                rusqlite::params![now, id_c],
            )?;
            Ok(())
        })
        .await;
    let detail = if device_name.is_empty() {
        "device".to_string()
    } else {
        format!("device:{device_name}")
    };
    write_event(
        &state,
        "login",
        &rid_user,
        &username,
        user_agent_of(&req),
        &detail,
    )
    .await;
    json_ok(json!({"ok": true, "username": username}))
}

async fn device_cancel(State(_state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let code = js_to_string(body.get("code"));
    if let Ok(mut g) = grants().lock()
        && let Some(grant) = g.iter_mut().find(|x| x.code == code)
        && grant.status == "pending"
    {
        grant.status = "canceled";
        grant.token = None;
    }
    json_ok(json!({"ok": true}))
}

async fn device_page() -> Response {
    (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        include_str!("device_authorize_page.html"),
    )
        .into_response()
}

async fn auth_me(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let Some(user) = req.extensions().get::<AuthUser>().map(|u| u.0.clone()) else {
        return error_response(&ApiError::unauthorized("missing bearer token"), &rid);
    };
    let uid = user.sub.clone();
    let uid_c = uid.clone();
    let username = match state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare("select username from auth_users where id = ?1 limit 1")?;
            let mut rows = stmt.query(rusqlite::params![uid_c])?;
            match rows.next()? {
                Some(r) => Ok(Some(r.get::<_, String>(0)?)),
                None => Ok(None),
            }
        })
        .await
    {
        Ok(v) => v.unwrap_or_default(),
        Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
    };
    let policy = match read_policy(&state.config, &uid) {
        Ok(p) => p,
        Err(e) => return error_response(&ApiError::internal(e), &rid),
    };
    let live = load_live_auth(&state.db, &uid).await;
    let scopes = live
        .map(|l| l.scopes)
        .unwrap_or_else(|| user.scopes.clone());
    let is_admin = scopes.iter().any(|s| s == "*") || is_full_access(&user);
    let allowed_apps = match &policy.apps {
        Some(apps) => json!(apps),
        None => Value::Null,
    };
    let path_rules: Vec<Value> = policy.paths.iter().map(|p| p.to_json()).collect();
    json_ok(json!({
        "id": uid,
        "username": username,
        "scopes": scopes,
        "isAdmin": is_admin,
        "allowedApps": allowed_apps,
        "pathRules": path_rules,
    }))
}

async fn count_users(state: &Arc<KernelState>) -> Result<i64, ApiError> {
    state
        .db
        .read(|conn| {
            let mut stmt = conn.prepare("select count(*) from auth_users")?;
            let n: i64 = stmt.query_row([], |r| r.get(0))?;
            Ok(n)
        })
        .await
        .map_err(|e| ApiError::internal(e.to_string()))
}

async fn bootstrap_get(State(state): State<Arc<KernelState>>) -> Response {
    match count_users(&state).await {
        Ok(n) => json_ok(json!({"needsSetup": n == 0, "users": n})),
        Err(e) => error_response(&e, ""),
    }
}

async fn bootstrap_post(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let username = js_to_string(body.get("username"));
    let password = js_to_string(body.get("password"));
    if username.is_empty() || password.is_empty() {
        return error_response(
            &ApiError::code(ErrorCode::BadRequest, "username/password required"),
            &rid,
        );
    }
    let salt = rand_hex(16);
    let id = rand_b64url(8);
    let hash = hash_password(&password, &salt);
    let now = now_secs();
    let id_c = id.clone();
    let username_c = username.clone();
    let ins = state
        .db
        .write(move |tx| {
            let affected = tx.execute(
                "insert into auth_users (id, username, salt, hash, scopes, totp_secret, totp_enabled, disabled, created_at) select ?1, ?2, ?3, ?4, ?5, null, 0, 0, ?6 where not exists (select 1 from auth_users)",
                rusqlite::params![id_c, username_c, salt, hash, "[\"*\"]", now],
            )?;
            Ok(affected)
        })
        .await;
    match ins {
        Ok(0) => error_response(
            &ApiError::code(ErrorCode::Conflict, "already initialized"),
            &rid,
        ),
        Ok(_) => json_ok(json!({
            "id": id,
            "username": username,
            "scopes": ["*"],
            "totpEnabled": false,
            "disabled": false,
            "phone": "",
            "remark": "",
            "lastLoginAt": null,
            "createdAt": now_secs(),
        })),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

fn register_metas(state: &KernelState) {
    let m = |method: &str, path: &str, meta: RouteMeta| state.register_meta(method, path, meta);
    m(
        "POST",
        "/api/v1/auth/login",
        RouteMeta::null().schema("auth.login"),
    );
    m(
        "POST",
        "/api/v1/auth/device/code",
        RouteMeta::null().schema("auth.device_code"),
    );
    m(
        "GET",
        "/api/v1/auth/device/status",
        RouteMeta::null().schema("auth.device_status"),
    );
    m(
        "POST",
        "/api/v1/auth/device/approve",
        RouteMeta::null().schema("auth.device_approve"),
    );
    m(
        "POST",
        "/api/v1/auth/device/cancel",
        RouteMeta::null().schema("auth.device_cancel"),
    );
    m("GET", "/device", RouteMeta::null());
    m("GET", "/api/v1/auth/me", RouteMeta::null());
    m("GET", "/api/v1/auth/bootstrap", RouteMeta::null());
    m(
        "POST",
        "/api/v1/auth/bootstrap",
        RouteMeta::null()
            .schema("auth.bootstrap")
            .error_schemas(ERROR_SCHEMAS_400),
    );
}

// ---------------------------------------------------------------------------
// S2：账号管理（users create/list/policy/disable/update/delete、login-records、audit-logs）
// ---------------------------------------------------------------------------

struct AdminUserRow {
    id: String,
    username: String,
    scopes: String,
    totp_enabled: i64,
    disabled: i64,
    phone: String,
    remark: String,
    last_login_at: Option<i64>,
    created_at: i64,
}

fn to_user_item(r: &AdminUserRow) -> Value {
    let scopes: Vec<String> = serde_json::from_str(&r.scopes).unwrap_or_default();
    json!({
        "id": r.id,
        "username": r.username,
        "scopes": scopes,
        "totpEnabled": r.totp_enabled == 1,
        "disabled": r.disabled == 1,
        "phone": r.phone,
        "remark": r.remark,
        "lastLoginAt": r.last_login_at,
        "createdAt": r.created_at,
    })
}

async fn load_user(state: &Arc<KernelState>, uid: &str) -> Result<Option<AdminUserRow>, ApiError> {
    let uid = uid.to_string();
    state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select id, username, scopes, totp_enabled, disabled, phone, remark, last_login_at, created_at from auth_users where id = ?1 limit 1",
            )?;
            let mut rows = stmt.query(rusqlite::params![uid])?;
            let Some(r) = rows.next()? else {
                return Ok(None);
            };
            Ok(Some(AdminUserRow {
                id: r.get(0)?,
                username: r.get(1)?,
                scopes: r.get(2)?,
                totp_enabled: r.get(3)?,
                disabled: r.get(4)?,
                phone: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                remark: r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                last_login_at: r.get(7)?,
                created_at: r.get(8)?,
            }))
        })
        .await
        .map_err(|e| ApiError::internal(e.to_string()))
}

async fn user_create(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let username = js_to_string(body.get("username"));
    let password = js_to_string(body.get("password"));
    if username.is_empty() || password.is_empty() {
        return error_response(
            &ApiError::code(ErrorCode::BadRequest, "用户名和密码都要填"),
            &rid,
        );
    }
    let username = username.trim().to_string();
    let uname_c = username.clone();
    let exists = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare("select 1 from auth_users where username = ?1 limit 1")?;
            let mut rows = stmt.query(rusqlite::params![uname_c])?;
            Ok(rows.next()?.is_some())
        })
        .await;
    match exists {
        Ok(true) => {
            return error_response(&raw_error(400, "conflict", "这个用户名已经有人用了"), &rid);
        }
        Ok(false) => {}
        Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
    }
    let salt = rand_hex(16);
    let id = rand_b64url(8);
    let scopes: Vec<Value> = body
        .get("scopes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let phone: String = js_to_string(body.get("phone"))
        .trim()
        .chars()
        .take(32)
        .collect();
    let remark: String = js_to_string(body.get("remark"))
        .trim()
        .chars()
        .take(200)
        .collect();
    let hash = hash_password(&password, &salt);
    let scopes_json = Value::Array(scopes.clone()).to_string();
    let now = now_secs();
    let (id_c, uname_c, scopes_json_c, phone_c, remark_c) = (
        id.clone(),
        username.clone(),
        scopes_json.clone(),
        phone.clone(),
        remark.clone(),
    );
    let ins = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into auth_users (id, username, salt, hash, scopes, totp_secret, totp_enabled, disabled, phone, remark, last_login_at, created_at) values (?1, ?2, ?3, ?4, ?5, null, 0, 0, ?6, ?7, null, ?8)",
                rusqlite::params![id_c, uname_c, salt, hash, scopes_json_c, phone_c, remark_c, now],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = ins {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    write_event(
        &state,
        "user_create",
        &id,
        &username,
        user_agent_of(&req),
        &json!({"scopes": scopes}).to_string(),
    )
    .await;
    json_ok(json!({
        "id": id,
        "username": username,
        "scopes": scopes,
        "totpEnabled": false,
        "disabled": false,
        "phone": phone,
        "remark": remark,
        "lastLoginAt": null,
        "createdAt": now_secs(),
    }))
}

async fn user_list(State(state): State<Arc<KernelState>>) -> Response {
    let res = state
        .db
        .read(|conn| {
            let mut stmt = conn.prepare(
                "select id, username, scopes, totp_enabled, disabled, phone, remark, last_login_at, created_at from auth_users order by created_at",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(AdminUserRow {
                    id: r.get(0)?,
                    username: r.get(1)?,
                    scopes: r.get(2)?,
                    totp_enabled: r.get(3)?,
                    disabled: r.get(4)?,
                    phone: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                    remark: r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                    last_login_at: r.get(7)?,
                    created_at: r.get(8)?,
                })
            })?;
            let mut v = Vec::new();
            for row in rows {
                v.push(row?);
            }
            Ok(v)
        })
        .await;
    match res {
        Ok(rows) => {
            let items: Vec<Value> = rows.iter().map(to_user_item).collect();
            json_ok(json!({"items": items}))
        }
        Err(e) => error_response(&ApiError::internal(e.to_string()), ""),
    }
}

async fn user_policy_get(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = colanas_http::query::parse_query(req.uri().query());
    let uid = match q.get("uid") {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    match load_user(&state, &uid).await {
        Ok(None) => return error_response(&ApiError::not_found("user not found"), &rid),
        Err(e) => return error_response(&e, &rid),
        Ok(Some(_)) => {}
    }
    let policy = match read_policy(&state.config, &uid) {
        Ok(p) => p,
        Err(e) => return error_response(&ApiError::internal(e), &rid),
    };
    let allowed_apps = match &policy.apps {
        Some(apps) => json!(apps),
        None => Value::Null,
    };
    let paths: Vec<Value> = policy.paths.iter().map(|p| p.to_json()).collect();
    json_ok(json!({"uid": uid, "allowedApps": allowed_apps, "paths": paths}))
}

async fn user_policy_set(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let uid = js_to_string(body.get("uid"));
    match load_user(&state, &uid).await {
        Ok(None) => return error_response(&ApiError::not_found("user not found"), &rid),
        Err(e) => return error_response(&e, &rid),
        Ok(Some(_)) => {}
    }
    let current = match read_policy(&state.config, &uid) {
        Ok(p) => p,
        Err(e) => return error_response(&ApiError::internal(e), &rid),
    };
    let apps: Option<Vec<String>> = match body.get("allowedApps") {
        None => current.apps.clone(),
        Some(Value::Null) => None,
        Some(Value::Array(arr)) => {
            let mut out: Vec<String> = Vec::new();
            for v in arr {
                let s = js_to_string(Some(v)).trim().to_string();
                if !s.is_empty() && !out.contains(&s) {
                    out.push(s);
                }
            }
            if out.is_empty() { None } else { Some(out) }
        }
        Some(_) => None,
    };
    let mut paths: Vec<Value> = Vec::new();
    let paths_err: Option<String> = match body.get("paths") {
        None => {
            paths = current.paths.iter().map(|p| p.to_json()).collect();
            None
        }
        Some(Value::Array(arr)) => {
            let mut err: Option<String> = None;
            for item in arr {
                let Some(o) = item.as_object() else { continue };
                let path = o.get("path").and_then(Value::as_str).unwrap_or("");
                let actions: Option<Vec<colanas_core::access_policy::PathAction>> =
                    o.get("actions").and_then(Value::as_array).map(|a| {
                        a.iter()
                            .filter_map(|x| {
                                x.as_str()
                                    .and_then(colanas_core::access_policy::PathAction::parse)
                            })
                            .collect()
                    });
                let access = o.get("access").and_then(Value::as_str);
                match colanas_core::access_policy::normalize_path_rule(
                    path,
                    actions.as_ref(),
                    access,
                ) {
                    Ok(rule) => paths.push(rule.to_json()),
                    Err(e) => {
                        err = Some(e);
                        break;
                    }
                }
            }
            err
        }
        Some(_) => {
            paths = Vec::new();
            None
        }
    };
    if let Some(e) = paths_err {
        return error_response(&ApiError::code(ErrorCode::BadRequest, e), &rid);
    }
    let mut obj = Map::new();
    obj.insert(
        "apps".into(),
        match &apps {
            Some(a) => json!(a),
            None => Value::Null,
        },
    );
    obj.insert("paths".into(), Value::Array(paths.clone()));
    let key = format!("{}{}", colanas_core::access_policy::POLICY_KEY_PREFIX, uid);
    if let Err(e) = state.config.set(&key, Value::Object(obj)).await {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    write_event(&state, "policy_update", &uid, "", user_agent_of(&req), "").await;
    let allowed_apps = match &apps {
        Some(a) => json!(a),
        None => Value::Null,
    };
    json_ok(json!({"uid": uid, "allowedApps": allowed_apps, "paths": paths}))
}

async fn user_disable(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = js_to_string(body.get("id"));
    if id.is_empty() {
        return error_response(&ApiError::not_found("id required"), &rid);
    }
    let disabled = body
        .get("disabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let id_c = id.clone();
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "update auth_users set disabled = ?1 where id = ?2",
                rusqlite::params![if disabled { 1i64 } else { 0i64 }, id_c],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    colanas_core::live_auth::invalidate_live_auth(Some(&id));
    json_ok(json!({"ok": true}))
}

async fn user_update(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = js_to_string(body.get("id"));
    let row = if id.is_empty() {
        None
    } else {
        match load_user(&state, &id).await {
            Ok(r) => r,
            Err(e) => return error_response(&e, &rid),
        }
    };
    let Some(row) = row else {
        return error_response(&ApiError::not_found("user not found"), &rid);
    };
    let mut changes: Vec<&'static str> = Vec::new();
    let raw_username = body.get("username").map(js_string_like).unwrap_or_default();
    if !raw_username.is_empty() && raw_username != row.username {
        let next_name = raw_username.trim().to_string();
        let dup = state
            .db
            .read({
                let next_c = next_name.clone();
                let row_id = row.id.clone();
                move |conn| {
                    let mut stmt = conn.prepare(
                        "select 1 from auth_users where username = ?1 and id <> ?2 limit 1",
                    )?;
                    let mut rows = stmt.query(rusqlite::params![next_c, row_id])?;
                    Ok(rows.next()?.is_some())
                }
            })
            .await;
        match dup {
            Ok(true) => {
                return error_response(&raw_error(400, "conflict", "这个用户名已经有人用了"), &rid);
            }
            Ok(false) => {}
            Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
        }
        let row_id = row.id.clone();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update auth_users set username = ?1 where id = ?2",
                    rusqlite::params![next_name, row_id],
                )?;
                Ok(())
            })
            .await;
        changes.push("username");
    }
    if let Some(pw) = body
        .get("password")
        .filter(|v| js_truthy(Some(v)))
        .map(|v| js_to_string(Some(v)))
        && !pw.is_empty()
    {
        let salt = rand_hex(16);
        let hash = hash_password(&pw, &salt);
        let row_id = row.id.clone();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update auth_users set salt = ?1, hash = ?2 where id = ?3",
                    rusqlite::params![salt, hash, row_id],
                )?;
                Ok(())
            })
            .await;
        changes.push("password");
    }
    if let Some(v) = body.get("phone")
        && !v.is_null()
    {
        let phone: String = js_to_string(Some(v)).trim().chars().take(32).collect();
        let row_id = row.id.clone();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update auth_users set phone = ?1 where id = ?2",
                    rusqlite::params![phone, row_id],
                )?;
                Ok(())
            })
            .await;
        changes.push("phone");
    }
    if let Some(v) = body.get("remark")
        && !v.is_null()
    {
        let remark: String = js_to_string(Some(v)).trim().chars().take(200).collect();
        let row_id = row.id.clone();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "update auth_users set remark = ?1 where id = ?2",
                    rusqlite::params![remark, row_id],
                )?;
                Ok(())
            })
            .await;
        changes.push("remark");
    }
    if let Some(v) = body.get("scopes")
        && !v.is_null()
    {
        let arr = v.as_array().cloned().unwrap_or_default();
        let mut scopes: Vec<String> = Vec::new();
        for x in arr {
            let s = js_to_string(Some(&x)).trim().to_string();
            if !s.is_empty() && !scopes.contains(&s) {
                scopes.push(s);
            }
        }
        if scopes.len() > 64 {
            scopes.truncate(64);
        }
        if scopes.is_empty() {
            return error_response(
                &ApiError::code(ErrorCode::BadRequest, "scopes must not be empty"),
                &rid,
            );
        }
        let prev: Vec<String> = serde_json::from_str(&row.scopes).unwrap_or_default();
        let same = prev.len() == scopes.len() && scopes.iter().all(|s| prev.contains(s));
        if !same {
            let row_id = row.id.clone();
            let scopes_json = json!(scopes).to_string();
            let _ = state
                .db
                .write(move |tx| {
                    tx.execute(
                        "update auth_users set scopes = ?1 where id = ?2",
                        rusqlite::params![scopes_json, row_id],
                    )?;
                    Ok(())
                })
                .await;
            changes.push("scopes");
            colanas_core::live_auth::invalidate_live_auth(Some(&row.id));
        }
    }
    if !changes.is_empty() {
        let actor_name = if raw_username.is_empty() {
            row.username.clone()
        } else {
            raw_username
        };
        write_event(
            &state,
            "user_update",
            &row.id,
            &actor_name,
            user_agent_of(&req),
            &changes.join(","),
        )
        .await;
    }
    match load_user(&state, &row.id).await {
        Ok(Some(r)) => json_ok(to_user_item(&r)),
        Ok(None) => error_response(&ApiError::not_found("user not found"), &rid),
        Err(e) => error_response(&e, &rid),
    }
}

fn js_string_like(v: &Value) -> String {
    js_to_string(Some(v))
}

async fn user_delete(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = js_to_string(body.get("id"));
    let target = if id.is_empty() {
        None
    } else {
        match load_user(&state, &id).await {
            Ok(r) => r,
            Err(e) => return error_response(&e, &rid),
        }
    };
    let Some(target) = target else {
        return error_response(&ApiError::not_found("user not found"), &rid);
    };
    let self_id = req
        .extensions()
        .get::<AuthUser>()
        .map(|u| u.0.sub.clone())
        .unwrap_or_default();
    if target.id == self_id {
        return error_response(
            &ApiError::code(ErrorCode::BadRequest, "cannot delete yourself"),
            &rid,
        );
    }
    let scopes: Vec<String> = serde_json::from_str(&target.scopes).unwrap_or_default();
    if scopes.iter().any(|s| s == "*") {
        let admins = state
            .db
            .read(|conn| {
                let mut stmt =
                    conn.prepare("select count(*) from auth_users where scopes like '%\"*\"%'")?;
                let n: i64 = stmt.query_row([], |r| r.get(0))?;
                Ok(n)
            })
            .await
            .unwrap_or(0);
        if admins <= 1 {
            return error_response(
                &ApiError::code(
                    ErrorCode::BadRequest,
                    "last administrator cannot be deleted",
                ),
                &rid,
            );
        }
    }
    let target_id = target.id.clone();
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "delete from auth_users where id = ?1",
                rusqlite::params![target_id],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    let key = format!(
        "{}{}",
        colanas_core::access_policy::POLICY_KEY_PREFIX,
        target.id
    );
    let _ = state
        .config
        .set(&key, json!({"apps": null, "paths": []}))
        .await;
    write_event(
        &state,
        "user_delete",
        &self_id,
        &target.username,
        user_agent_of(&req),
        "",
    )
    .await;
    json_ok(json!({"ok": true}))
}

fn query_limit(q: &Map<String, Value>) -> i64 {
    let raw = match q.get("limit") {
        Some(Value::String(s)) => s.trim().to_string(),
        _ => String::new(),
    };
    let n: f64 = if raw.is_empty() {
        0.0
    } else {
        raw.parse().unwrap_or(f64::NAN)
    };
    let base = if !n.is_finite() || n == 0.0 { 50.0 } else { n };
    let clamped = base.clamp(1.0, 200.0);
    clamped.trunc() as i64
}

async fn auth_events_list(
    state: &Arc<KernelState>,
    rid: &str,
    query: Option<&str>,
    types: &str,
) -> Response {
    let q = colanas_http::query::parse_query(query);
    let limit = query_limit(&q);
    let uid = match q.get("uid") {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let sql = format!(
        "select id, type, uid, username, ip, user_agent, detail, created_at from auth_events where type in ({types}) {} order by created_at desc limit ?1",
        if uid.is_empty() { "" } else { "and uid = ?2" }
    );
    let res = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(&sql)?;
            let mut v = Vec::new();
            if uid.is_empty() {
                let rows = stmt.query_map(rusqlite::params![limit], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, i64>(7)?,
                    ))
                })?;
                for row in rows {
                    v.push(row?);
                }
            } else {
                let rows = stmt.query_map(rusqlite::params![limit, uid], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, i64>(7)?,
                    ))
                })?;
                for row in rows {
                    v.push(row?);
                }
            }
            Ok(v)
        })
        .await;
    match res {
        Ok(rows) => {
            let items: Vec<Value> = rows
                .into_iter()
                .map(|(id, ty, uid, username, ip, ua, detail, created)| {
                    json!({
                        "id": id,
                        "type": ty,
                        "uid": uid,
                        "username": username,
                        "ip": ip,
                        "userAgent": ua,
                        "detail": detail,
                        "createdAt": created,
                    })
                })
                .collect();
            let total = items.len();
            json_ok(json!({"items": items, "total": total}))
        }
        Err(e) => error_response(&ApiError::internal(e.to_string()), rid),
    }
}

async fn user_login_records(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let query = req.uri().query().map(str::to_string);
    auth_events_list(&state, &rid, query.as_deref(), "'login', 'login_failed'").await
}

async fn user_audit_logs(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let query = req.uri().query().map(str::to_string);
    auth_events_list(
        &state,
        &rid,
        query.as_deref(),
        "'user_create', 'user_update', 'user_delete', '2fa_enable', '2fa_disable', 'policy_update'",
    )
    .await
}
fn register_admin_metas(state: &KernelState) {
    let m = |method: &str, path: &str, meta: RouteMeta| state.register_meta(method, path, meta);
    m(
        "POST",
        "/api/v1/accounts/users/create",
        RouteMeta::new("user:write")
            .schema("account.create")
            .error_schemas(ERROR_SCHEMAS_400),
    );
    m("GET", "/api/v1/accounts/users", RouteMeta::new("user:read"));
    m(
        "GET",
        "/api/v1/accounts/users/policy",
        RouteMeta::new("user:read").schema("account.policy_get"),
    );
    m(
        "POST",
        "/api/v1/accounts/users/policy",
        RouteMeta::new("user:write").error_schemas(&[400, 404]),
    );
    m(
        "POST",
        "/api/v1/accounts/users/disable",
        RouteMeta::new("user:write").schema("account.disable"),
    );
    m(
        "POST",
        "/api/v1/accounts/users/update",
        RouteMeta::new("user:write").schema("account.update"),
    );
    m(
        "POST",
        "/api/v1/accounts/users/delete",
        RouteMeta::new("user:write").schema("account.id"),
    );
    m(
        "GET",
        "/api/v1/accounts/users/login-records",
        RouteMeta::new("user:read").schema("account.events"),
    );
    m(
        "GET",
        "/api/v1/accounts/users/audit-logs",
        RouteMeta::new("user:read").schema("account.events"),
    );
}

// ---------------------------------------------------------------------------
// S3：API 长期访问令牌（accounts/tokens 3 路由；解析/认证在 colanas-core::live_auth 已就绪）
// ---------------------------------------------------------------------------

fn current_user(req: &Request) -> (String, bool) {
    match req.extensions().get::<AuthUser>() {
        Some(u) => (u.0.sub.clone(), u.0.scopes.iter().any(|s| s == "*")),
        None => (String::new(), false),
    }
}

fn token_item_from_row(
    id: String,
    name: String,
    scopes_json: String,
    created_at: i64,
    expires_at: Option<i64>,
    last_used_at: Option<i64>,
    revoked_at: Option<i64>,
) -> Value {
    let scopes: Vec<String> = serde_json::from_str(&scopes_json).unwrap_or_default();
    json!({
        "id": id,
        "name": name,
        "scopes": scopes,
        "createdAt": created_at,
        "expiresAt": expires_at,
        "lastUsedAt": last_used_at,
        "revoked": revoked_at.is_some(),
    })
}

async fn tokens_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = colanas_http::query::parse_query(req.uri().query());
    let (self_id, admin) = current_user(&req);
    let q_uid = match q.get("uid") {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let uid = if admin && !q_uid.is_empty() {
        q_uid
    } else {
        self_id
    };
    let res = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select id, name, scopes_json, created_at, expires_at, last_used_at, revoked_at from auth_api_tokens where uid = ?1 order by created_at desc limit 200",
            )?;
            let rows = stmt.query_map(rusqlite::params![uid], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                    r.get::<_, Option<i64>>(5)?,
                    r.get::<_, Option<i64>>(6)?,
                ))
            })?;
            let mut v = Vec::new();
            for row in rows {
                v.push(row?);
            }
            Ok(v)
        })
        .await;
    match res {
        Ok(rows) => {
            let items: Vec<Value> = rows
                .into_iter()
                .map(|(id, name, sc, ca, ea, la, ra)| {
                    token_item_from_row(id, name, sc, ca, ea, la, ra)
                })
                .collect();
            json_ok(json!({"items": items}))
        }
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

async fn tokens_create(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let (self_id, admin) = current_user(&req);
    let b_uid = js_to_string(body.get("uid"));
    let uid = if admin && !b_uid.is_empty() {
        b_uid
    } else {
        self_id.clone()
    };
    if uid != self_id {
        match load_user(&state, &uid).await {
            Ok(None) => {
                return error_response(
                    &ApiError::code(ErrorCode::BadRequest, "user not found"),
                    &rid,
                );
            }
            Err(e) => return error_response(&e, &rid),
            Ok(Some(_)) => {}
        }
    }
    let name: String = js_to_string(body.get("name"))
        .trim()
        .chars()
        .take(64)
        .collect();
    if name.is_empty() {
        return error_response(
            &ApiError::code(ErrorCode::BadRequest, "name required"),
            &rid,
        );
    }
    let mut scopes: Vec<String> = Vec::new();
    if let Some(arr) = body.get("scopes").and_then(Value::as_array) {
        for x in arr {
            let s = js_to_string(Some(x)).trim().to_string();
            if !s.is_empty() && !scopes.contains(&s) {
                scopes.push(s);
            }
        }
    }
    if scopes.len() > 64 {
        scopes.truncate(64);
    }
    if scopes.is_empty() {
        return error_response(
            &ApiError::code(ErrorCode::BadRequest, "scopes required"),
            &rid,
        );
    }
    let days_raw = body.get("expiresInDays").map(view_num_op).unwrap_or(0.0);
    let mut days = if days_raw.is_finite() { days_raw } else { 0.0 };
    if days.is_nan() || days == 0.0 {
        days = 0.0;
    }
    days = days.clamp(0.0, 3650.0);
    let ts = now_secs();
    let expires_at: Option<i64> = if days > 0.0 {
        Some(ts + (days as i64) * 86400)
    } else {
        None
    };
    let raw = format!("cnt_{}", rand_b64url(24));
    let id = rand_b64url(8);
    let hash = colanas_core::live_auth::hash_api_token(&raw);
    let scopes_json = json!(scopes).to_string();
    let (id_c, uid_c, name_c) = (id.clone(), uid.clone(), name.clone());
    let ins = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into auth_api_tokens (id, uid, name, token_hash, scopes_json, expires_at, last_used_at, revoked_at, created_at) values (?1, ?2, ?3, ?4, ?5, ?6, null, null, ?7)",
                rusqlite::params![id_c, uid_c, name_c, hash, scopes_json, expires_at, ts],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = ins {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    write_event(&state, "token_create", &uid, "", user_agent_of(&req), &name).await;
    json_ok(json!({
        "token": raw,
        "item": {
            "id": id,
            "name": name,
            "scopes": scopes,
            "createdAt": ts,
            "expiresAt": expires_at,
            "lastUsedAt": null,
            "revoked": false,
        },
    }))
}

fn view_num_op(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) if !s.is_empty() => s.parse::<f64>().unwrap_or(f64::NAN),
        Value::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        _ => f64::NAN,
    }
}

async fn tokens_revoke(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let (self_id, admin) = current_user(&req);
    let b_uid = js_to_string(body.get("uid"));
    let uid = if admin && !b_uid.is_empty() {
        b_uid
    } else {
        self_id
    };
    let id = js_to_string(body.get("id"));
    let id_c = id.clone();
    let uid_c = uid.clone();
    let now = now_secs();
    let res = state
        .db
        .write(move |tx| {
            let affected = tx.execute(
                "update auth_api_tokens set revoked_at = ?1 where id = ?2 and uid = ?3 and revoked_at is null",
                rusqlite::params![now, id_c, uid_c],
            )?;
            Ok(affected)
        })
        .await;
    match res {
        Ok(0) => error_response(&ApiError::not_found("token not found"), &rid),
        Ok(_) => {
            write_event(&state, "token_revoke", &uid, "", user_agent_of(&req), &id).await;
            json_ok(json!({"ok": true}))
        }
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

fn register_token_metas(state: &KernelState) {
    let m = |method: &str, path: &str, meta: RouteMeta| state.register_meta(method, path, meta);
    m(
        "GET",
        "/api/v1/accounts/tokens",
        RouteMeta::new("user:read").schema("account.tokens_list"),
    );
    m(
        "POST",
        "/api/v1/accounts/tokens",
        RouteMeta::new("user:write")
            .schema("account.tokens_create")
            .error_schemas(ERROR_SCHEMAS_400),
    );
    m(
        "POST",
        "/api/v1/accounts/tokens/revoke",
        RouteMeta::new("user:write").schema("account.tokens_revoke"),
    );
}

// ---------------------------------------------------------------------------
// S4：2FA（TOTP setup / enable / disable）
// ---------------------------------------------------------------------------

fn b32encode(buf: &[u8]) -> String {
    const B32: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut bits = 0u32;
    let mut value = 0u32;
    let mut out = String::new();
    for &byte in buf {
        value = (value << 8) | byte as u32;
        bits += 8;
        while bits >= 5 {
            out.push(B32[((value >> (bits - 5)) & 31) as usize] as char);
            bits -= 5;
        }
    }
    if bits > 0 {
        out.push(B32[((value << (5 - bits)) & 31) as usize] as char);
    }
    out
}

fn seal_totp(secret: &str) -> String {
    colanas_core::secret::seal_secret(secret, TOTP_SALT)
}

async fn totp_setup(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = js_to_string(body.get("id"));
    let user = match load_user(&state, &id).await {
        Ok(Some(u)) => u,
        Ok(None) => return error_response(&ApiError::not_found("user not found"), &rid),
        Err(e) => return error_response(&e, &rid),
    };
    let secret = b32encode(&rand_bytes(20));
    let sealed = seal_totp(&secret);
    let id_c = user.id.clone();
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "update auth_users set totp_secret = ?1, totp_enabled = 0 where id = ?2",
                rusqlite::params![sealed, id_c],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    let uri = format!(
        "otpauth://totp/ColaNasOs:{}?secret={}&issuer=ColaNasOs&digits=6&period=30",
        encode_uri_component(&user.username),
        secret
    );
    json_ok(json!({"secret": secret, "uri": uri}))
}

async fn totp_enable(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = js_to_string(body.get("id"));
    let user = match load_user(&state, &id).await {
        Ok(Some(u)) => u,
        Ok(None) => return error_response(&ApiError::not_found("user not found"), &rid),
        Err(e) => return error_response(&e, &rid),
    };
    let secret_raw: Option<String> = state
        .db
        .read({
            let uid = user.id.clone();
            move |conn| {
                let mut stmt =
                    conn.prepare("select totp_secret from auth_users where id = ?1 limit 1")?;
                let mut rows = stmt.query(rusqlite::params![uid])?;
                match rows.next()? {
                    Some(r) => Ok(r.get::<_, Option<String>>(0)?),
                    None => Ok(None),
                }
            }
        })
        .await
        .unwrap_or(None);
    let Some(stored) = secret_raw.filter(|s| !s.is_empty()) else {
        return error_response(
            &ApiError::code(ErrorCode::BadRequest, "call setup first"),
            &rid,
        );
    };
    let code = match body.get("code") {
        Some(v) if js_truthy(Some(v)) => js_to_string(Some(v)),
        _ => String::new(),
    };
    let opened = open_totp(Some(&stored));
    let ok = !code.is_empty()
        && opened
            .as_ref()
            .map(|s| verify_totp(s, &code, now_secs(), 1))
            .unwrap_or(false);
    if !ok {
        return error_response(&ApiError::code(ErrorCode::BadRequest, "invalid code"), &rid);
    }
    let sealed = if is_sealed(&stored) {
        stored.to_string()
    } else {
        seal_totp(opened.as_deref().unwrap_or(""))
    };
    let id_c = user.id.clone();
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "update auth_users set totp_enabled = 1, totp_secret = ?1 where id = ?2",
                rusqlite::params![sealed, id_c],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    write_event(
        &state,
        "2fa_enable",
        &user.id,
        &user.username,
        user_agent_of(&req),
        "",
    )
    .await;
    json_ok(json!({"ok": true}))
}

async fn totp_disable(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = js_to_string(body.get("id"));
    let id_c = id.clone();
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "update auth_users set totp_enabled = 0, totp_secret = null where id = ?1",
                rusqlite::params![id_c],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    write_event(&state, "2fa_disable", &id, "", user_agent_of(&req), "").await;
    json_ok(json!({"ok": true}))
}

fn register_totp_metas(state: &KernelState) {
    let m = |method: &str, path: &str, meta: RouteMeta| state.register_meta(method, path, meta);
    m(
        "POST",
        "/api/v1/accounts/users/2fa/setup",
        RouteMeta::new("user:write").schema("account.id"),
    );
    m(
        "POST",
        "/api/v1/accounts/users/2fa/enable",
        RouteMeta::new("user:write")
            .schema("account.totp_enable")
            .error_schemas(ERROR_SCHEMAS_400),
    );
    m(
        "POST",
        "/api/v1/accounts/users/2fa/disable",
        RouteMeta::new("user:write").schema("account.id"),
    );
}

// ---------------------------------------------------------------------------
// S5：IP 黑名单（/security/ip/add、list、remove + 中间件拦截）
// ---------------------------------------------------------------------------

fn is_ipv4_literal(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 3 && p.bytes().all(|b| b.is_ascii_digit()))
}

fn is_ip_or_cidr(s: &str) -> bool {
    if let Some((base, bits)) = s.split_once('/') {
        is_ipv4_literal(base)
            && !bits.is_empty()
            && bits.len() <= 2
            && bits.bytes().all(|b| b.is_ascii_digit())
    } else {
        is_ipv4_literal(s)
    }
}

async fn ip_add(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let rule = match body.get("rule") {
        Some(v) if js_truthy(Some(v)) => js_to_string(Some(v)).trim().to_string(),
        _ => String::new(),
    };
    if !is_ip_or_cidr(&rule) {
        return error_response(
            &ApiError::code(ErrorCode::BadRequest, "invalid ip or cidr"),
            &rid,
        );
    }
    let now = now_secs();
    let rule_c = rule.clone();
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into ip_rules (rule, created_at) values (?1, ?2) on conflict(rule) do nothing",
                rusqlite::params![rule_c, now],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    state.refresh_ip_rules().await;
    json_ok(json!({"ok": true}))
}

async fn ip_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let res = state
        .db
        .read(|conn| {
            let mut stmt =
                conn.prepare("select rule, created_at from ip_rules order by created_at desc")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await;
    match res {
        Ok(rows) => {
            let items: Vec<Value> = rows
                .into_iter()
                .map(|(rule, created_at)| json!({"rule": rule, "createdAt": created_at}))
                .collect();
            json_ok(json!({"items": items}))
        }
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

async fn ip_remove(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let rule = match body.get("rule") {
        Some(v) if js_truthy(Some(v)) => js_to_string(Some(v)),
        _ => String::new(),
    };
    let res = state
        .db
        .write(move |tx| {
            tx.execute(
                "delete from ip_rules where rule = ?1",
                rusqlite::params![rule],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = res {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    state.refresh_ip_rules().await;
    json_ok(json!({"ok": true}))
}

fn register_ip_metas(state: &KernelState) {
    let m = |method: &str, path: &str, meta: RouteMeta| state.register_meta(method, path, meta);
    m(
        "POST",
        "/api/v1/security/ip/add",
        RouteMeta::new("user:write")
            .schema("security.ip_rule")
            .error_schemas(ERROR_SCHEMAS_400),
    );
    m(
        "GET",
        "/api/v1/security/ip/list",
        RouteMeta::new("user:read"),
    );
    m(
        "POST",
        "/api/v1/security/ip/remove",
        RouteMeta::new("user:write").schema("security.ip_rule"),
    );
}

pub fn router(state: &Arc<KernelState>) -> Router<Arc<KernelState>> {
    register_metas(state);
    register_admin_metas(state);
    register_token_metas(state);
    register_totp_metas(state);
    register_ip_metas(state);
    Router::new()
        .route("/api/v1/auth/login", post(auth_login))
        .route("/api/v1/auth/device/code", post(device_code))
        .route("/api/v1/auth/device/status", get(device_status))
        .route("/api/v1/auth/device/approve", post(device_approve))
        .route("/api/v1/auth/device/cancel", post(device_cancel))
        .route("/device", get(device_page))
        .route("/api/v1/auth/me", get(auth_me))
        .route(
            "/api/v1/auth/bootstrap",
            get(bootstrap_get).post(bootstrap_post),
        )
        .route("/api/v1/accounts/users/create", post(user_create))
        .route("/api/v1/accounts/users", get(user_list))
        .route(
            "/api/v1/accounts/users/policy",
            get(user_policy_get).post(user_policy_set),
        )
        .route("/api/v1/accounts/users/disable", post(user_disable))
        .route("/api/v1/accounts/users/update", post(user_update))
        .route("/api/v1/accounts/users/delete", post(user_delete))
        .route(
            "/api/v1/accounts/users/login-records",
            get(user_login_records),
        )
        .route("/api/v1/accounts/users/audit-logs", get(user_audit_logs))
        .route(
            "/api/v1/accounts/tokens",
            get(tokens_list).post(tokens_create),
        )
        .route("/api/v1/accounts/tokens/revoke", post(tokens_revoke))
        .route("/api/v1/accounts/users/2fa/setup", post(totp_setup))
        .route("/api/v1/accounts/users/2fa/enable", post(totp_enable))
        .route("/api/v1/accounts/users/2fa/disable", post(totp_disable))
        .route("/api/v1/security/ip/add", post(ip_add))
        .route("/api/v1/security/ip/list", get(ip_list))
        .route("/api/v1/security/ip/remove", post(ip_remove))
}

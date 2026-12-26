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

pub fn router(state: &Arc<KernelState>) -> Router<Arc<KernelState>> {
    register_metas(state);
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
}

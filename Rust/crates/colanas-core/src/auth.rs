//! JWT HS256（手写，字节级对齐 `kernel/auth.ts`）与 JWT secret 解析。
//!
//! - b64url 无填充（`=` 去掉、`+`→`-`、`/`→`_`）
//! - header `{alg:'HS256',typ:'JWT'}`；payload `{sub,scopes,iat,exp}`
//! - `verify_token`：签名按 TS 的方式比较 base64url 字符串（等长 + 常量时间）；`exp < now` 过期
//! - `resolve_secret`：`COLANAS_JWT_SECRET`(≥16) > `<dataDir>/jwt.secret`(trim 后 ≥32) > 新生成 32B hex 写回（0600）

use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

/// 所有会话令牌都会带上的基础能力（`kernel/auth.ts:SESSION_BASE_SCOPES`）
pub const SESSION_BASE_SCOPES: [&str; 2] = ["events:read", "tasks:read"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TokenPayload {
    pub sub: String,
    pub scopes: Vec<String>,
    pub iat: i64,
    pub exp: i64,
    /// 仅访问令牌（`cnt_`）解析时可能带：签发它的账号是否全权
    #[serde(
        rename = "ownerAdmin",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub owner_admin: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
struct SignPayload<'a> {
    sub: &'a str,
    scopes: &'a [String],
    iat: i64,
    exp: i64,
}

#[derive(Debug, Serialize)]
struct JwtHeader<'a> {
    alg: &'a str,
    typ: &'a str,
}

pub fn now_secs() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn b64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// `fromB64url`：容忍带 `=` 填充与标准 base64 字符（`+` `/`）
fn from_b64url(s: &str) -> Option<Vec<u8>> {
    let mut normalized = s.replace('-', "+").replace('_', "/");
    let rem = normalized.len() % 4;
    if rem != 0 {
        normalized.push_str(&"=".repeat(4 - rem));
    }
    base64::engine::general_purpose::STANDARD
        .decode(normalized)
        .ok()
}

/// 签发 HS256 JWT：`ttl_sec` 缺省 3600。
pub fn sign_token(sub: &str, scopes: &[String], secret: &str, ttl_sec: Option<i64>) -> String {
    let ttl = ttl_sec.unwrap_or(3600);
    let now = now_secs();
    let header_json = serde_json::to_string(&JwtHeader {
        alg: "HS256",
        typ: "JWT",
    })
    .unwrap_or_default();
    let payload_json = serde_json::to_string(&SignPayload {
        sub,
        scopes,
        iat: now,
        exp: now + ttl,
    })
    .unwrap_or_default();
    let header = b64url(header_json.as_bytes());
    let body = b64url(payload_json.as_bytes());
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).expect("hmac key");
    mac.update(header.as_bytes());
    mac.update(b".");
    mac.update(body.as_bytes());
    let sig = b64url(&mac.finalize().into_bytes());
    format!("{header}.{body}.{sig}")
}

/// 校验 HS256 JWT（`verifyToken`）：失败返回 None。
pub fn verify_token(token: &str, secret: &str) -> Option<TokenPayload> {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let (header, body, sig) = (parts[0], parts[1], parts[2]);

    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).ok()?;
    mac.update(header.as_bytes());
    mac.update(b".");
    mac.update(body.as_bytes());
    let expected = b64url(&mac.finalize().into_bytes());
    if !constant_time_eq(sig.as_bytes(), expected.as_bytes()) {
        return None;
    }

    let decoded = from_b64url(body)?;
    let text = String::from_utf8(decoded).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let obj = value.as_object()?;
    let exp = obj.get("exp")?.as_f64()?;
    // TS: `if (payload.exp < Math.floor(Date.now() / 1000)) return null`（等于当前秒仍有效）
    if exp < now_secs() as f64 {
        return None;
    }
    let scopes_val = obj.get("scopes")?.as_array()?;
    let scopes: Vec<String> = scopes_val
        .iter()
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => crate::json_util::js_string(Some(other)),
        })
        .collect();
    let sub = match obj.get("sub") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => crate::json_util::js_string(Some(other)),
    };
    let iat = obj.get("iat").and_then(|v| v.as_f64()).unwrap_or(0.0) as i64;
    Some(TokenPayload {
        sub,
        scopes,
        iat,
        exp: exp as i64,
        owner_admin: None,
    })
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// `hasScope(payload, scope)`：`*` 全通配、精确匹配、或 `<group>:*` 组通配
pub fn has_scope(payload: &TokenPayload, scope: &str) -> bool {
    if payload.scopes.iter().any(|s| s == "*") {
        return true;
    }
    if payload.scopes.iter().any(|s| s == scope) {
        return true;
    }
    let group = scope.split(':').next().unwrap_or("");
    let wildcard = format!("{group}:*");
    payload.scopes.iter().any(|s| s == &wildcard)
}

/// 取 JWT 签名密钥（`resolveSecret`）：env(≥16) > `<dataDir>/jwt.secret`(trim 后 ≥32) > 新生成并落盘。
pub fn resolve_secret(data_dir: Option<&Path>) -> String {
    if let Ok(env) = std::env::var("COLANAS_JWT_SECRET")
        && env.chars().count() >= 16
    {
        return env;
    }
    if let Some(dir) = data_dir {
        let file = dir.join("jwt.secret");
        if let Ok(cached) = std::fs::read_to_string(&file) {
            let trimmed = cached.trim();
            if trimmed.chars().count() >= 32 {
                return trimmed.to_string();
            }
        }
        let generated = random_hex_32();
        // 落盘失败（只读目录等）：本次仍用内存里的密钥，下一次启动会再变一次
        if let Some(parent) = file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = write_secret_file(&file, &generated);
        return generated;
    }
    random_hex_32()
}

fn random_hex_32() -> String {
    let mut buf = [0u8; 32];
    if getrandom::fill(&mut buf).is_err() {
        let id = uuid::Uuid::new_v4();
        buf[..16].copy_from_slice(id.as_bytes());
        let id2 = uuid::Uuid::new_v4();
        buf[16..].copy_from_slice(id2.as_bytes());
    }
    hex::encode(buf)
}

fn write_secret_file(path: &PathBuf, content: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    f.write_all(content.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_and_verify_roundtrip_matches_ts_format() {
        let secret = "test-secret-0123456789abcdef";
        let token = sign_token("u1", &["files:read".to_string()], secret, Some(3600));
        let parts: Vec<&str> = token.split('.').collect();
        assert_eq!(parts.len(), 3);
        // header 是 {"alg":"HS256","typ":"JWT"} 的 b64url
        assert_eq!(parts[0], b64url(br#"{"alg":"HS256","typ":"JWT"}"#));
        let payload: Value = serde_json::from_slice(&from_b64url(parts[1]).unwrap()).unwrap();
        assert_eq!(payload["sub"], "u1");
        assert_eq!(payload["scopes"], serde_json::json!(["files:read"]));
        assert!(payload["iat"].is_i64());
        assert_eq!(
            payload["exp"].as_i64().unwrap() - payload["iat"].as_i64().unwrap(),
            3600
        );

        let verified = verify_token(&token, secret).expect("verify");
        assert_eq!(verified.sub, "u1");
        assert_eq!(verified.scopes, vec!["files:read".to_string()]);
        assert!(verify_token(&token, "another-secret-0123456789").is_none());
        assert!(verify_token(&format!("{token}x"), secret).is_none());
        assert!(verify_token("a.b", secret).is_none());
    }

    #[test]
    fn expired_token_is_rejected() {
        let secret = "s3cret-0123456789abcdef";
        let token = sign_token("u", &[], secret, Some(-10));
        assert!(verify_token(&token, secret).is_none());
    }

    #[test]
    fn scope_matching() {
        let p = TokenPayload {
            sub: "u".into(),
            scopes: vec!["files:*".into(), "tasks:read".into()],
            iat: 0,
            exp: 0,
            owner_admin: None,
        };
        assert!(has_scope(&p, "files:read"));
        assert!(has_scope(&p, "files:write"));
        assert!(has_scope(&p, "tasks:read"));
        assert!(!has_scope(&p, "tasks:write"));
        let admin = TokenPayload {
            sub: "a".into(),
            scopes: vec!["*".into()],
            iat: 0,
            exp: 0,
            owner_admin: None,
        };
        assert!(has_scope(&admin, "anything:go"));
    }
}

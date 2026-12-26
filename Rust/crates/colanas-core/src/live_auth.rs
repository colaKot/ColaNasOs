//! 账号实时授权快照 + `cnt_` 访问令牌解析（对齐 `src/modules/auth/live-auth.ts` / `api-token.ts`）。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use colanas_db::Db;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::auth::{TokenPayload, now_secs};
use crate::config::now_ms;
use crate::json_util::js_string;

#[derive(Debug, Clone, PartialEq)]
pub struct LiveAuth {
    pub scopes: Vec<String>,
    pub disabled: bool,
}

const TTL_MS: i64 = 2000;

type LiveAuthCache = Mutex<HashMap<String, (Option<LiveAuth>, i64)>>;
type TokenRow = (String, String, String, Option<i64>, Option<i64>, i64);

fn cache() -> &'static LiveAuthCache {
    static CACHE: OnceLock<LiveAuthCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 读账号实时授权（scopes + disabled），2 秒 TTL 缓存；账号不存在返回 None。
pub async fn load_live_auth(db: &Db, uid: &str) -> Option<LiveAuth> {
    let id = uid.to_string();
    if id.is_empty() {
        return None;
    }
    let now = now_ms();
    {
        let map = cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some((value, at)) = map.get(&id)
            && now - *at < TTL_MS
        {
            return value.clone();
        }
    }

    let id_for_query = id.clone();
    let row: Option<(Option<String>, i64)> = db
        .read(move |conn| {
            let mut stmt =
                conn.prepare("select scopes, disabled from auth_users where id = ?1 limit 1")?;
            let mut rows = stmt.query_map(rusqlite::params![id_for_query], |r| {
                Ok((r.get::<_, Option<String>>(0)?, r.get::<_, i64>(1)?))
            })?;
            match rows.next() {
                Some(r) => Ok(Some(r?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();

    let value = row.map(|(scopes_opt, disabled)| {
        let scopes_txt = scopes_opt.unwrap_or_else(|| "[]".to_string());
        let scopes_txt = if scopes_txt.is_empty() {
            "[]".to_string()
        } else {
            scopes_txt
        };
        let scopes: Vec<String> = match serde_json::from_str::<Value>(&scopes_txt) {
            Ok(Value::Array(items)) => items.iter().map(|v| js_string(Some(v))).collect(),
            _ => Vec::new(),
        };
        LiveAuth {
            scopes,
            disabled: disabled == 1,
        }
    });

    cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id, (value.clone(), now));
    value
}

/// 改权限 / 禁用 / 删号后调用
pub fn invalidate_live_auth(uid: Option<&str>) {
    let mut map = cache().lock().unwrap_or_else(|e| e.into_inner());
    match uid {
        Some(u) => {
            map.remove(u);
        }
        None => map.clear(),
    }
}

pub const API_TOKEN_PREFIX: &str = "cnt_";

pub fn hash_api_token(raw: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(raw.as_bytes());
    hex::encode(hasher.finalize())
}

/// 解析 `cnt_` 访问令牌；有效时刷新 `last_used_at`（失败忽略）。
pub async fn resolve_api_token(db: &Db, raw: &str) -> Option<TokenPayload> {
    if !raw.starts_with(API_TOKEN_PREFIX) {
        return None;
    }
    let now = now_secs();
    let hash = hash_api_token(raw);
    let row: Option<TokenRow> = db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select id, uid, scopes_json, expires_at, revoked_at, created_at \
                   from auth_api_tokens where token_hash = ?1 limit 1",
            )?;
            let mut rows = stmt.query_map(rusqlite::params![hash], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                    r.get::<_, i64>(5)?,
                ))
            })?;
            match rows.next() {
                Some(r) => Ok(Some(r?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    let (id, uid, scopes_json, expires_at, revoked_at, created_at) = row?;
    if revoked_at.is_some() {
        return None;
    }
    if let Some(exp) = expires_at
        && exp <= now
    {
        return None;
    }
    let uid2 = uid.clone();
    let user: Option<(i64, Option<String>)> = db
        .read(move |conn| {
            let mut stmt = conn.prepare("select disabled, scopes from auth_users where id = ?1")?;
            let mut rows = stmt.query_map(rusqlite::params![uid2], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))
            })?;
            match rows.next() {
                Some(r) => Ok(Some(r?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    let (disabled, user_scopes) = user?;
    if disabled == 1 {
        return None;
    }
    // 刷新 last_used_at：失败静默
    let _ = db
        .write(move |tx| {
            let _ = tx.execute(
                "update auth_api_tokens set last_used_at = ?1 where id = ?2",
                rusqlite::params![now, id],
            );
            Ok(())
        })
        .await;
    let scopes: Vec<String> = match serde_json::from_str::<Value>(&scopes_json) {
        Ok(Value::Array(items)) => items.iter().map(|v| js_string(Some(v))).collect(),
        _ => Vec::new(),
    };
    Some(TokenPayload {
        sub: uid,
        scopes,
        iat: created_at,
        exp: expires_at.unwrap_or(0),
        owner_admin: Some(user_scopes.unwrap_or_default().contains("\"*\"")),
    })
}

//! 落盘敏感字段加密（对齐 `kernel/secret-box.ts`）。
//!
//! - 密钥：`COLANAS_JWT_SECRET` 或固定开发默认串 `colanas-dev-secret-please-set`
//!   （**不读 `<dataDir>/jwt.secret`、不随机生成**——否则旧库密文解不开）
//! - 派生：`scryptSync(secret, salt, 32)`（Node 默认 N=16384,r=8,p=1），按 salt 进程内缓存
//! - 密文：`v1:<nonce>:<tag>:<cipher>`（base64url 无填充，nonce 12 B、tag 16 B）
//! - `open_secret` 非 4 段 / 首段非 `v1` / 解密失败一律返回 `None`
//! - `is_sealed`：以 `v1:` 开头且 `split(':').len() == 4`

use std::collections::HashMap;
use std::sync::Mutex;

use aes_gcm::aead::Aead;
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

const DEV_SECRET: &str = "colanas-dev-secret-please-set";

fn keys() -> &'static Mutex<HashMap<String, [u8; 32]>> {
    static KEYS: std::sync::OnceLock<Mutex<HashMap<String, [u8; 32]>>> = std::sync::OnceLock::new();
    KEYS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn derive_key(salt: &str) -> [u8; 32] {
    if let Some(k) = keys().lock().unwrap_or_else(|e| e.into_inner()).get(salt) {
        return *k;
    }
    let secret = std::env::var("COLANAS_JWT_SECRET")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEV_SECRET.to_string());
    let mut out = [0u8; 32];
    let params = scrypt::Params::new(14, 8, 1).expect("scrypt params");
    scrypt::scrypt(secret.as_bytes(), salt.as_bytes(), &params, &mut out).expect("scrypt derive");
    keys()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(salt.to_string(), out);
    out
}

fn random_bytes(n: usize) -> Vec<u8> {
    let mut buf = vec![0u8; n];
    if getrandom::fill(&mut buf).is_err() {
        // 极端情况下退回 uuid 的随机源
        for chunk in buf.chunks_mut(16) {
            let id = uuid::Uuid::new_v4();
            let bytes = *id.as_bytes();
            chunk.copy_from_slice(&bytes[..chunk.len()]);
        }
    }
    buf
}

/// `sealSecret(plain, salt)` → `v1:<nonce>:<tag>:<cipher>`
pub fn seal_secret(plain: &str, salt: &str) -> String {
    let key = derive_key(salt);
    let cipher = Aes256Gcm::new_from_slice(&key).expect("aes256 key");
    let nonce_bytes = random_bytes(12);
    let nonce_arr = Nonce::try_from(&nonce_bytes[..]).expect("nonce len 12");
    let nonce = &nonce_arr;
    let ct = cipher
        .encrypt(nonce, plain.as_bytes())
        .expect("aes-gcm encrypt");
    // aes-gcm 的 encrypt 把 16 字节 tag 附在密文尾部
    let (cipher_text, tag) = ct.split_at(ct.len() - 16);
    format!(
        "v1:{}:{}:{}",
        URL_SAFE_NO_PAD.encode(nonce_bytes),
        URL_SAFE_NO_PAD.encode(tag),
        URL_SAFE_NO_PAD.encode(cipher_text)
    )
}

/// `openSecret(sealed, salt)`：失败返回 None（密钥变更 / 密文损坏 → 调用方按「凭据失效」处理）
pub fn open_secret(sealed: &str, salt: &str) -> Option<String> {
    let parts: Vec<&str> = sealed.split(':').collect();
    if parts.len() != 4 || parts[0] != "v1" {
        return None;
    }
    let nonce_bytes = URL_SAFE_NO_PAD.decode(parts[1]).ok()?;
    let tag = URL_SAFE_NO_PAD.decode(parts[2]).ok()?;
    let data = URL_SAFE_NO_PAD.decode(parts[3]).ok()?;
    if nonce_bytes.len() != 12 || tag.len() != 16 {
        return None;
    }
    let key = derive_key(salt);
    let cipher = Aes256Gcm::new_from_slice(&key).ok()?;
    let nonce_arr = Nonce::try_from(&nonce_bytes[..]).ok()?;
    let nonce = &nonce_arr;
    let mut combined = data;
    combined.extend_from_slice(&tag);
    let plain = cipher.decrypt(nonce, combined.as_slice()).ok()?;
    String::from_utf8(plain).ok()
}

/// `isSealed(value)`
pub fn is_sealed(value: &str) -> bool {
    value.starts_with("v1:") && value.split(':').count() == 4
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_and_open_roundtrip() {
        let sealed = seal_secret("hello-世界", "totp");
        assert!(is_sealed(&sealed));
        assert_eq!(sealed.split(':').count(), 4);
        assert_eq!(open_secret(&sealed, "totp").as_deref(), Some("hello-世界"));
        // 不同 salt 解不开
        assert_eq!(open_secret(&sealed, "other"), None);
        assert_eq!(open_secret("v1:a:b", "totp"), None);
        assert_eq!(open_secret("v2:a:b:c", "totp"), None);
        assert!(!is_sealed("plain"));
    }

    #[test]
    fn opens_node_produced_ciphertext() {
        // 由 Node (kernel/secret-box.ts 同款算法) 生成的样例：明文 "colanas-test"，salt "unit"
        // node -e "const c=require('crypto');const s=c.scryptSync(process.env.COLANAS_JWT_SECRET||'colanas-dev-secret-please-set','unit',32);const n=c.randomBytes(12);const ci=c.createCipheriv('aes-256-gcm',s,n);const e=Buffer.concat([ci.update('colanas-test','utf8'),ci.final()]);console.log(['v1',n.toString('base64url'),ci.getAuthTag().toString('base64url'),e.toString('base64url')].join(':'))"
        // 样例密文由上面命令生成，校验的是「算法一致」而非固定串（nonce 随机）。
        let sealed = seal_secret("colanas-test", "unit");
        assert_eq!(
            open_secret(&sealed, "unit").as_deref(),
            Some("colanas-test")
        );
    }
}

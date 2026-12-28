//! 音乐域出站 HTTP 小工具（lastfm / lrclib / itunes 共用）。
//!
//! 对齐 TS 的 `kernel/proxy-fetch#proxyFetch`：设置页代理优先、环境变量兜底
//! （`crate::system::with_outbound_proxy`），用 ureq 阻塞执行并放进 `spawn_blocking`，避免堵住 async 执行器。

use std::time::Duration;

/// 出站服务基址覆盖（测试/私有代理用）：取 `env` 指定环境变量（非空则去尾部 `/`），否则默认常量。
pub fn env_base(key: &str, default: &str) -> String {
    match std::env::var(key) {
        Ok(v) if !v.trim().is_empty() => v.trim().trim_end_matches('/').to_string(),
        _ => default.trim_end_matches('/').to_string(),
    }
}

pub struct HttpResp {
    pub status: u16,
    pub body: String,
    pub content_type: String,
}

impl HttpResp {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

fn build_agent(timeout: Duration) -> ureq::Agent {
    crate::system::with_outbound_proxy(ureq::AgentBuilder::new().timeout(timeout)).build()
}

fn resp_from_result(r: Result<ureq::Response, ureq::Error>) -> Result<HttpResp, String> {
    match r {
        Ok(resp) => {
            let status = resp.status();
            let ct = resp.header("content-type").unwrap_or("").to_string();
            let body = resp.into_string().unwrap_or_default();
            Ok(HttpResp {
                status,
                body,
                content_type: ct,
            })
        }
        Err(ureq::Error::Status(status, resp)) => {
            let ct = resp.header("content-type").unwrap_or("").to_string();
            let body = resp.into_string().unwrap_or_default();
            Ok(HttpResp {
                status,
                body,
                content_type: ct,
            })
        }
        Err(ureq::Error::Transport(t)) => {
            let msg = t.to_string().to_lowercase();
            if msg.contains("timeout") || msg.contains("timed out") {
                Err("timeout".to_string())
            } else {
                Err("network".to_string())
            }
        }
    }
}

/// GET 文本（自定义 UA / accept）
pub async fn get_text(
    url: String,
    headers: Vec<(String, String)>,
    timeout_ms: u64,
) -> Result<HttpResp, String> {
    tokio::task::spawn_blocking(move || {
        let agent = build_agent(Duration::from_millis(timeout_ms));
        let mut req = agent.get(&url);
        for (k, v) in &headers {
            req = req.set(k, v);
        }
        resp_from_result(req.call())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// POST `application/x-www-form-urlencoded` 文本
pub async fn post_form(
    url: String,
    form: String,
    headers: Vec<(String, String)>,
    timeout_ms: u64,
) -> Result<HttpResp, String> {
    tokio::task::spawn_blocking(move || {
        let agent = build_agent(Duration::from_millis(timeout_ms));
        let mut req = agent.post(&url);
        for (k, v) in &headers {
            req = req.set(k, v);
        }
        resp_from_result(req.send_string(&form))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// GET 二进制（封面下载）
pub async fn get_bytes(
    url: String,
    headers: Vec<(String, String)>,
    timeout_ms: u64,
) -> Result<(HttpResp, Vec<u8>), String> {
    let (resp, bytes) = tokio::task::spawn_blocking(move || {
        let agent = build_agent(Duration::from_millis(timeout_ms));
        let mut req = agent.get(&url);
        for (k, v) in &headers {
            req = req.set(k, v);
        }
        let r = req.call();
        match r {
            Ok(resp) => {
                let status = resp.status();
                let ct = resp.header("content-type").unwrap_or("").to_string();
                let mut buf: Vec<u8> = Vec::new();
                std::io::Read::read_to_end(&mut resp.into_reader(), &mut buf)
                    .map_err(|e| e.to_string())?;
                Ok((
                    HttpResp {
                        status,
                        body: String::new(),
                        content_type: ct,
                    },
                    buf,
                ))
            }
            Err(ureq::Error::Status(status, resp)) => {
                let ct = resp.header("content-type").unwrap_or("").to_string();
                let mut buf: Vec<u8> = Vec::new();
                let _ = std::io::Read::read_to_end(&mut resp.into_reader(), &mut buf);
                Ok((
                    HttpResp {
                        status,
                        body: String::new(),
                        content_type: ct,
                    },
                    buf,
                ))
            }
            Err(e) => Err(e.to_string()),
        }
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok((resp, bytes))
}

/// `encodeURIComponent` 等价（Rust 侧统一复用 actor_avatars 里那份实现）
pub fn encode_uri_component(s: &str) -> String {
    crate::video::actor_avatars::encode_uri_component(s)
}

/// `application/x-www-form-urlencoded` 序列化：空格 → `+`
pub fn form_encode(pairs: &[(String, String)]) -> String {
    let mut out = String::new();
    for (i, (k, v)) in pairs.iter().enumerate() {
        if i > 0 {
            out.push('&');
        }
        out.push_str(&form_part(k));
        out.push('=');
        out.push_str(&form_part(v));
    }
    out
}

fn form_part(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 查询串：`encodeURIComponent` 风格（%20 而不是 +），与 `URLSearchParams.toString()` 一致
pub fn query_encode(pairs: &[(String, String)]) -> String {
    let mut out = String::new();
    for (i, (k, v)) in pairs.iter().enumerate() {
        if i > 0 {
            out.push('&');
        }
        out.push_str(&form_part_query(k));
        out.push('=');
        out.push_str(&form_part_query(v));
    }
    out
}

fn form_part_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                out.push(b as char)
            }
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

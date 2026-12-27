//! CLI HTTP 客户端（ureq，纯 Rust）：连接检测 + 只读内容命令。

use std::time::Duration;

use serde_json::Value;

#[derive(Debug, Clone)]
pub struct CliError {
    pub code: String,
    pub message: String,
}

impl CliError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        CliError {
            code: code.to_string(),
            message: message.into(),
        }
    }
    pub fn usage(message: impl Into<String>) -> Self {
        CliError::new("USAGE", message)
    }
    pub fn exit_code(&self) -> i32 {
        match self.code.as_str() {
            "NOT_CONNECTED" | "NOT_CONFIGURED" => 3,
            "USAGE" => 2,
            _ => 1,
        }
    }
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

pub type CliResult<T> = Result<T, CliError>;

fn agent(timeout_ms: u64) -> ureq::Agent {
    let d = Duration::from_millis(timeout_ms.max(1));
    ureq::AgentBuilder::new()
        .timeout_connect(d)
        .timeout_read(d)
        .timeout_write(d)
        .build()
}

fn origin_of(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let host = rest.split('/').next().unwrap_or(rest);
    let scheme = url.split_once("://").map(|(s, _)| s).unwrap_or("http");
    format!("{scheme}://{host}")
}

fn parse_maybe_json(text: &str) -> Option<Value> {
    if text.trim().is_empty() {
        None
    } else {
        serde_json::from_str::<Value>(text).ok()
    }
}

pub struct GetResp {
    pub status: u16,
    #[allow(dead_code)]
    pub json: Option<Value>,
    #[allow(dead_code)]
    pub text: String,
}

pub fn http_get_json(url: &str, timeout_ms: u64) -> CliResult<GetResp> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(CliError::usage(format!("URL 不合法：{url}")));
    }
    let resp = match agent(timeout_ms).get(url).call() {
        Ok(r) => r,
        Err(ureq::Error::Status(_, resp)) => resp,
        Err(e) => {
            return Err(CliError::new(
                "NOT_CONNECTED",
                format!("无法连接 {}：{e}", origin_of(url)),
            ));
        }
    };
    let status = resp.status();
    let text = resp.into_string().unwrap_or_default();
    let json = parse_maybe_json(&text);
    Ok(GetResp { status, json, text })
}

fn value_message(v: &Value) -> Option<String> {
    if let Some(s) = v.get("message").and_then(Value::as_str)
        && !s.is_empty()
    {
        return Some(s.to_string());
    }
    if let Some(s) = v.get("error").and_then(Value::as_str)
        && !s.is_empty()
    {
        return Some(s.to_string());
    }
    v.get("message")
        .map(|m| m.to_string())
        .or_else(|| v.get("error").map(|e| e.to_string()))
}

pub fn request_json(
    base_url: &str,
    token: &str,
    method: &str,
    path_query: &str,
    body: Option<&Value>,
    timeout_ms: u64,
) -> CliResult<Value> {
    let url = format!("{}{}", base_url.trim_end_matches('/'), path_query);
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(CliError::usage(format!("URL 不合法：{url}")));
    }
    let pathname = path_query.split('?').next().unwrap_or(path_query);
    let ag = agent(timeout_ms);
    let mut req = ag.request(method, &url);
    if !token.is_empty() {
        req = req.set("Authorization", &format!("Bearer {token}"));
    }
    let payload = body.map(|b| b.to_string());
    let result = match payload {
        Some(ref text) => req
            .set("Content-Type", "application/json")
            .send_string(text),
        None => req.call(),
    };
    let resp = match result {
        Ok(r) => r,
        Err(ureq::Error::Status(code, resp)) => {
            let text = resp.into_string().unwrap_or_default();
            let json = parse_maybe_json(&text);
            let message = json
                .as_ref()
                .and_then(value_message)
                .or_else(|| {
                    if text.is_empty() {
                        None
                    } else {
                        Some(text.chars().take(300).collect::<String>())
                    }
                })
                .unwrap_or_else(|| format!("HTTP {code}"));
            let err_code = if code == 401 || code == 403 {
                "AUTH_FAILED"
            } else {
                "HTTP_ERROR"
            };
            return Err(CliError::new(
                err_code,
                format!("HTTP {code} {pathname}: {message}"),
            ));
        }
        Err(e) => {
            return Err(CliError::new(
                "NOT_CONNECTED",
                format!("无法连接内核 {base_url}：{e}"),
            ));
        }
    };
    let text = resp.into_string().unwrap_or_default();
    if text.trim().is_empty() {
        return Ok(Value::String(String::new()));
    }
    match serde_json::from_str::<Value>(&text) {
        Ok(v) => Ok(v),
        Err(_) => Ok(Value::String(text)),
    }
}

fn encode_component(s: &str) -> String {
    let mut out = String::new();
    for &b in s.as_bytes() {
        let c = b as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '*') {
            out.push(c);
        } else if b == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// 按 Node `URLSearchParams` 语义拼接查询串：跳过 None 与空字符串。
pub fn qs(pairs: &[(&str, Option<String>)]) -> String {
    let mut parts = Vec::new();
    for (k, v) in pairs {
        let Some(val) = v else { continue };
        if val.is_empty() {
            continue;
        }
        parts.push(format!("{}={}", encode_component(k), encode_component(val)));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("?{}", parts.join("&"))
    }
}

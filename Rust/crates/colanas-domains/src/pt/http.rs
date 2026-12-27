#![allow(
    clippy::while_let_on_iterator,
    clippy::type_complexity,
    clippy::collapsible_if,
    clippy::explicit_into_iter_loop,
    clippy::needless_borrow,
    clippy::explicit_auto_deref
)]
//! PT 出站 HTTP 小工具（ureq 阻塞，放 spawn_blocking；不读系统代理——对齐 TS 的全局 fetch）。

use std::collections::HashMap;
use std::time::Duration;

pub struct PtHttpResp {
    pub status: u16,
    pub body: Vec<u8>,
    pub headers: HashMap<String, String>,
}

impl PtHttpResp {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(|s| s.as_str())
    }
}

fn collect_headers(resp: &ureq::Response) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for name in resp.headers_names() {
        if let Some(v) = resp.header(&name) {
            out.insert(name.to_ascii_lowercase(), v.to_string());
        }
    }
    out
}

fn read_resp(resp: ureq::Response) -> Result<PtHttpResp, String> {
    let status = resp.status();
    let headers = collect_headers(&resp);
    let mut body: Vec<u8> = Vec::new();
    std::io::Read::read_to_end(&mut resp.into_reader(), &mut body)
        .map_err(|e| format!("read body: {e}"))?;
    Ok(PtHttpResp {
        status,
        body,
        headers,
    })
}

fn request_sync(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    timeout_ms: u64,
) -> Result<PtHttpResp, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_millis(timeout_ms.max(100)))
        .build();
    let mut req = agent.request(method, url);
    for (k, v) in headers {
        req = req.set(k, v);
    }
    let res = match body {
        Some(b) => req.send_bytes(b),
        None => req.call(),
    };
    match res {
        Ok(resp) => read_resp(resp),
        Err(ureq::Error::Status(_, resp)) => read_resp(resp),
        Err(e) => Err(e.to_string()),
    }
}

pub async fn request(
    method: &str,
    url: &str,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
    timeout_ms: u64,
) -> Result<PtHttpResp, String> {
    let method = method.to_string();
    let url = url.to_string();
    tokio::task::spawn_blocking(move || {
        request_sync(&method, &url, &headers, body.as_deref(), timeout_ms)
    })
    .await
    .map_err(|e| e.to_string())?
}

pub async fn get_bytes(
    url: &str,
    headers: Vec<(String, String)>,
    timeout_ms: u64,
) -> Result<PtHttpResp, String> {
    request("GET", url, headers, None, timeout_ms).await
}

pub async fn post_bytes(
    url: &str,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    timeout_ms: u64,
) -> Result<PtHttpResp, String> {
    request("POST", url, headers, Some(body), timeout_ms).await
}

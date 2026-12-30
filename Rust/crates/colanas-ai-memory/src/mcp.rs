//! 内核 → ai-memory sidecar 的 MCP 小客户端：JSON-RPC over `POST /mcp`（loopback + root bearer）。

use std::time::Duration;

use serde_json::{Value, json};

/// 调一个 MCP 工具，返回 `result.content[0].text` 解析后的 JSON。
pub fn call_tool(port: u16, token: &str, name: &str, args: Value) -> Result<Value, String> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": name, "arguments": args}
    });
    let raw = post_json(port, "/mcp", token, &body.to_string())?;
    let v: Value = serde_json::from_str(&raw).map_err(|e| format!("sidecar 响应不是 JSON：{e}"))?;
    extract_tool_result(&v)
}

fn post_json(port: u16, path: &str, token: &str, body: &str) -> Result<String, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(30))
        .build();
    let url = format!("http://127.0.0.1:{port}{path}");
    let res = agent
        .post(&url)
        .set("content-type", "application/json")
        .set("accept", "application/json, text/event-stream")
        .set("authorization", &format!("Bearer {token}"))
        .send_string(body);
    match res {
        Ok(r) => r
            .into_string()
            .map_err(|e| format!("读取 sidecar 响应失败：{e}")),
        Err(ureq::Error::Status(code, r)) => {
            let text = r.into_string().unwrap_or_default();
            Err(format!(
                "sidecar HTTP {code}：{}",
                text.chars().take(200).collect::<String>()
            ))
        }
        Err(e) => Err(format!("连接 sidecar 失败：{e}")),
    }
}

/// 解析 MCP `tools/call` 结果（`isError` / JSON-RPC `error` 都转 Err）。
pub fn extract_tool_result(v: &Value) -> Result<Value, String> {
    if let Some(err) = v.get("error") {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("JSON-RPC error");
        return Err(msg.to_string());
    }
    let Some(result) = v.get("result") else {
        return Err("sidecar 响应缺少 result".to_string());
    };
    let text = result
        .pointer("/content/0/text")
        .and_then(Value::as_str)
        .unwrap_or("");
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        let msg: String = text.chars().take(300).collect();
        return Err(if msg.is_empty() {
            "MCP 工具返回错误".to_string()
        } else {
            msg
        });
    }
    if text.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(text).or_else(|_| Ok(json!({"text": text})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_text_payload() {
        let v = json!({"result":{"content":[{"type":"text","text":"{\"hits\":[1,2]}"}],"isError":false}});
        let out = extract_tool_result(&v).unwrap();
        assert_eq!(out["hits"][1], json!(2));
    }

    #[test]
    fn surfaces_tool_error_and_rpc_error() {
        let e = json!({"result":{"content":[{"type":"text","text":"boom"}],"isError":true}});
        assert!(extract_tool_result(&e).unwrap_err().contains("boom"));
        let r = json!({"error":{"code":-32602,"message":"invalid params"}});
        assert!(
            extract_tool_result(&r)
                .unwrap_err()
                .contains("invalid params")
        );
    }
}

//! MCP 工具读写分级：读白名单命中 → 只需 `ai-memory:read`；其余（含写工具与未知新工具）→ 需要 `ai-memory:write`。

use serde_json::Value;

/// ai-memory 3.8.4 `tools/list` 中的只读工具（不含任何写入/删除/合并/发送动作）。
pub const READ_TOOLS: &[&str] = &[
    "memory_briefing",
    "memory_explore",
    "memory_handoff_list",
    "memory_message_list",
    "memory_query",
    "memory_read_page",
    "memory_read_session_observations",
    "memory_recent",
    "memory_resolve_write_target",
    "memory_status",
];

pub fn is_read_tool(name: &str) -> bool {
    READ_TOOLS.contains(&name)
}

fn single_needs_write(item: &Value) -> bool {
    let method = item.get("method").and_then(Value::as_str).unwrap_or("");
    if method != "tools/call" {
        return false;
    }
    !matches!(
        item.get("params")
            .and_then(|p| p.get("name"))
            .and_then(Value::as_str),
        Some(name) if is_read_tool(name)
    )
}

/// JSON-RPC 请求体（单条或批量）里是否包含需要写权限的 `tools/call`。
pub fn body_needs_write(body: &Value) -> bool {
    match body {
        Value::Array(items) => items.iter().any(single_needs_write),
        other => single_needs_write(other),
    }
}

/// 提取本次 JSON-RPC 里调用的工具名（审计/日志用，不含参数）。
pub fn called_tool(body: &Value) -> Option<String> {
    let one = |v: &Value| -> Option<String> {
        if v.get("method").and_then(Value::as_str) != Some("tools/call") {
            return None;
        }
        v.get("params")
            .and_then(|p| p.get("name"))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    match body {
        Value::Array(items) => items.iter().find_map(one),
        other => one(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn read_tools_do_not_require_write() {
        let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_query","arguments":{}}});
        assert!(!body_needs_write(&body));
        assert_eq!(called_tool(&body).as_deref(), Some("memory_query"));
    }

    #[test]
    fn write_and_unknown_tools_require_write() {
        for name in [
            "memory_write_page",
            "memory_handoff_begin",
            "brand_new_tool",
        ] {
            let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":{}}});
            assert!(body_needs_write(&body), "{name} should require write");
        }
        // initialize / tools/list 不算写
        assert!(!body_needs_write(
            &json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}})
        ));
    }

    #[test]
    fn batch_with_any_write_requires_write() {
        let body = json!([
            {"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_query","arguments":{}}},
            {"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"memory_write_page","arguments":{}}}
        ]);
        assert!(body_needs_write(&body));
    }
}

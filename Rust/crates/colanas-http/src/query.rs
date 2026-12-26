//! 查询串解析（对齐 Fastify 5 默认的 `fast-querystring`，见计划书 §5.8 第 55 条）：
//!
//! - 重复键 → 数组（`?a=1&a=2` ⇒ `{a:['1','2']}`）
//! - `a[b]=1` 不展开嵌套、字面键 `'a[b]'`
//! - 无值键 `c` ⇒ `''`
//! - `+` 解成空格、百分号解码（`d=%E4%B8%AD+x` ⇒ `'中 x'`）

use percent_encoding::percent_decode_str;
use serde_json::{Map, Value};

fn decode_component(s: &str) -> String {
    let replaced = s.replace('+', " ");
    percent_decode_str(&replaced)
        .decode_utf8_lossy()
        .to_string()
}

/// 解析 query 字符串为与 Fastify/fast-querystring 同形的 JSON 对象（值均为字符串或字符串数组）。
pub fn parse_query(raw: Option<&str>) -> Map<String, Value> {
    let mut out: Map<String, Value> = Map::new();
    let Some(raw) = raw else {
        return out;
    };
    if raw.is_empty() {
        return out;
    }
    for part in raw.split('&') {
        if part.is_empty() {
            continue;
        }
        let (k, v) = match part.split_once('=') {
            Some((k, v)) => (k, v),
            None => (part, ""),
        };
        let key = decode_component(k);
        let val = decode_component(v);
        match out.get_mut(&key) {
            Some(Value::String(existing)) => {
                let first = existing.clone();
                out.insert(
                    key,
                    Value::Array(vec![Value::String(first), Value::String(val)]),
                );
            }
            Some(Value::Array(arr)) => {
                arr.push(Value::String(val));
            }
            _ => {
                out.insert(key, Value::String(val));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fast_querystring_semantics() {
        assert_eq!(
            Value::Object(parse_query(Some("a=1&a=2"))),
            json!({"a": ["1", "2"]})
        );
        assert_eq!(
            Value::Object(parse_query(Some("a[b]=1"))),
            json!({"a[b]": "1"})
        );
        assert_eq!(Value::Object(parse_query(Some("c"))), json!({"c": ""}));
        assert_eq!(
            Value::Object(parse_query(Some("d=%E4%B8%AD+x"))),
            json!({"d": "中 x"})
        );
        assert_eq!(Value::Object(parse_query(Some(""))), json!({}));
        assert_eq!(Value::Object(parse_query(None)), json!({}));
        // 重复键 3 次仍是数组
        assert_eq!(
            Value::Object(parse_query(Some("k=1&k=2&k=3"))),
            json!({"k": ["1", "2", "3"]})
        );
    }
}

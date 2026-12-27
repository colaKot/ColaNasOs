//! blog 域小工具（JS 语义辅助）。

use base64::Engine;
use colanas_core::json_util::js_string;
use serde_json::Value;

pub fn js_str(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => js_string(Some(other)),
    }
}

pub fn js_trim(v: Option<&Value>) -> String {
    js_str(v).trim().to_string()
}

pub fn body_str(body: &Value, key: &str) -> Option<String> {
    body.get(key)
        .filter(|v| !v.is_null())
        .map(|v| js_str(Some(v)))
}

pub fn new_id(len: usize) -> String {
    let uuid = uuid::Uuid::new_v4();
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(uuid.as_bytes());
    b64.chars().take(len).collect()
}

pub fn now() -> i64 {
    crate::pt::core::now()
}

pub fn log_msg(msg: &str) {
    tracing::info!("{msg}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_trim_and_id_length() {
        assert_eq!(js_trim(Some(&Value::String("  hi  ".into()))), "hi");
        assert_eq!(js_trim(None), "");
        assert_eq!(js_str(Some(&Value::Number(12.into()))), "12");
        assert_eq!(new_id(12).chars().count(), 12);
    }
}

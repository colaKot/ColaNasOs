//! JS 语义辅助：`String(v ?? '')` / `Number(v)` 的近似，以及「整数值的 f64 不输出 `.0`」。

use serde::{Deserialize, Deserializer, Serializer};
use serde_json::Value;

/// JS `String(v ?? '')`
pub fn js_string(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|x| match x {
                Value::Null => String::new(),
                other => js_string(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_string(),
    }
}

/// JS `Number(v)` 的近似：undefined→NaN、null→0、bool→0/1、字符串按 trim 后解析（空串→0）
pub fn js_number(v: Option<&Value>) -> f64 {
    match v {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                0.0
            } else {
                t.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        _ => f64::NAN,
    }
}

/// serde 辅助：JS `JSON.stringify(number)` 对整数不补 `.0`
pub mod js_f64 {
    use super::*;

    pub fn serialize<S: Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
        if v.is_finite() && v.fract() == 0.0 && v.abs() < 9_007_199_254_740_992.0 {
            s.serialize_i64(*v as i64)
        } else if v.is_finite() {
            s.serialize_f64(*v)
        } else {
            s.serialize_none()
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
        let opt = Option::<f64>::deserialize(d)?;
        Ok(opt.unwrap_or(0.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn js_coercions() {
        assert_eq!(js_string(None), "");
        assert_eq!(js_string(Some(&Value::Null)), "");
        assert_eq!(js_string(Some(&json!(true))), "true");
        assert_eq!(js_string(Some(&json!(12))), "12");
        assert_eq!(js_string(Some(&json!("  x "))), "  x ");
        assert!(js_number(None).is_nan());
        assert_eq!(js_number(Some(&Value::Null)), 0.0);
        assert_eq!(js_number(Some(&json!("5"))), 5.0);
        assert_eq!(js_number(Some(&json!(""))), 0.0);
        assert!(js_number(Some(&json!("abc"))).is_nan());
    }

    #[test]
    fn f64_serializes_integer_like_js() {
        #[derive(serde::Serialize)]
        struct Row {
            #[serde(serialize_with = "js_f64::serialize")]
            progress: f64,
        }
        assert_eq!(
            serde_json::to_string(&Row { progress: 0.0 }).unwrap(),
            r#"{"progress":0}"#
        );
        assert_eq!(
            serde_json::to_string(&Row { progress: 50.0 }).unwrap(),
            r#"{"progress":50}"#
        );
        assert_eq!(
            serde_json::to_string(&Row { progress: 33.5 }).unwrap(),
            r#"{"progress":33.5}"#
        );
    }
}

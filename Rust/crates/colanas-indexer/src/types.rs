//! 公共类型：索引条目 / 批次 / 桥统计 / 错误（JSON 字段名对齐 TS 桥与事件协议）。

use std::fmt;

use serde::{Deserialize, Serialize, Serializer};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexEntry {
    pub path: String,
    pub size: i64,
    pub mtime: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexBatch {
    pub seq: u64,
    pub entries: Vec<IndexEntry>,
    pub done: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeStats {
    pub batches: u64,
    pub rows: i64,
    pub last_seq: u64,
    #[serde(serialize_with = "ser_js_f64")]
    pub max_tx_ms: f64,
}

/// JS `JSON.stringify(number)`：整数值不补 `.0`。
pub(crate) fn ser_js_f64<S: Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
    if v.is_finite() && v.fract() == 0.0 && v.abs() < 9_007_199_254_740_992.0 {
        s.serialize_i64(*v as i64)
    } else if v.is_finite() {
        s.serialize_f64(*v)
    } else {
        s.serialize_none()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexerError {
    pub code: String,
    pub message: String,
}

impl IndexerError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        IndexerError {
            code: code.to_string(),
            message: message.into(),
        }
    }

    pub fn param(message: impl Into<String>) -> Self {
        Self::new("E_PARAM", message)
    }

    pub fn scan(message: impl Into<String>) -> Self {
        Self::new("E_SCAN", message)
    }

    pub fn db(message: impl Into<String>) -> Self {
        Self::new("E_DB", message)
    }
}

impl fmt::Display for IndexerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for IndexerError {}

impl From<colanas_db::DbError> for IndexerError {
    fn from(e: colanas_db::DbError) -> Self {
        IndexerError::db(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_json_shape() {
        let s = BridgeStats {
            batches: 2,
            rows: 35,
            last_seq: 2,
            max_tx_ms: 0.0,
        };
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["batches"], 2);
        assert_eq!(v["rows"], 35);
        assert_eq!(v["lastSeq"], 2);
        assert_eq!(v["maxTxMs"], 0);
        let back: BridgeStats = serde_json::from_value(v).unwrap();
        assert_eq!(back, s);
        let batch: IndexBatch = serde_json::from_value(serde_json::json!({
            "seq": 1, "entries": [{"path": "a.txt", "size": 11, "mtime": 1700000000000i64}], "done": false
        }))
        .unwrap();
        assert_eq!(batch.entries[0].path, "a.txt");
    }
}

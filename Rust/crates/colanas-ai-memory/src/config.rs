//! 内核配置里的 `aiMemory` 段（`state.config` 键 `aiMemory`）。

use colanas_http::state::KernelState;
use serde_json::{Value, json};

use crate::daemon::DEFAULT_PORT;

pub const KEY: &str = "aiMemory";

#[derive(Debug, Clone)]
pub struct AiMemoryConfig {
    pub enabled: bool,
    pub auto_start: bool,
    pub port: u16,
    /// `off` | `openai-compat`
    pub llm_provider: String,
    pub llm_base_url: String,
    pub llm_model: String,
    pub llm_api_key: String,
    /// `none` | `all-MiniLM-L6-v2` | `multilingual-e5-small`（`none` = 不下载本地模型，仅 FTS/实体/图检索）
    pub embedding_model: String,
}

impl Default for AiMemoryConfig {
    fn default() -> Self {
        AiMemoryConfig {
            enabled: true,
            auto_start: true,
            port: DEFAULT_PORT,
            llm_provider: "off".to_string(),
            llm_base_url: String::new(),
            llm_model: String::new(),
            llm_api_key: String::new(),
            embedding_model: "none".to_string(),
        }
    }
}

fn str_of(v: Option<&Value>) -> String {
    v.and_then(Value::as_str).unwrap_or("").trim().to_string()
}

pub fn from_value(v: Option<&Value>) -> AiMemoryConfig {
    let mut cfg = AiMemoryConfig::default();
    let Some(Value::Object(map)) = v else {
        return cfg;
    };
    if let Some(b) = map.get("enabled").and_then(Value::as_bool) {
        cfg.enabled = b;
    }
    if let Some(b) = map.get("autoStart").and_then(Value::as_bool) {
        cfg.auto_start = b;
    }
    if let Some(p) = map.get("port").and_then(Value::as_u64)
        && (1024..=65535).contains(&p)
    {
        cfg.port = p as u16;
    }
    cfg.llm_provider = match str_of(map.get("llmProvider")).as_str() {
        "openai-compat" => "openai-compat".to_string(),
        _ => "off".to_string(),
    };
    cfg.llm_base_url = str_of(map.get("llmBaseUrl"));
    cfg.llm_model = str_of(map.get("llmModel"));
    cfg.llm_api_key = str_of(map.get("llmApiKey"));
    let emb = str_of(map.get("embeddingModel"));
    cfg.embedding_model = if emb.is_empty() {
        "none".to_string()
    } else {
        emb
    };
    cfg
}

pub fn load(state: &KernelState) -> AiMemoryConfig {
    from_value(state.config.get(KEY).as_ref())
}

/// 落库形态（含明文 apiKey，仅存内核 config 表；不出现在任何 HTTP 响应）。
pub fn to_stored(cfg: &AiMemoryConfig) -> Value {
    json!({
        "enabled": cfg.enabled,
        "autoStart": cfg.auto_start,
        "port": cfg.port,
        "llmProvider": cfg.llm_provider,
        "llmBaseUrl": cfg.llm_base_url,
        "llmModel": cfg.llm_model,
        "llmApiKey": cfg.llm_api_key,
        "embeddingModel": cfg.embedding_model,
    })
}

/// 对外脱敏配置（apiKey 只回 `apiKeyConfigured`）。
pub fn public_json(cfg: &AiMemoryConfig) -> Value {
    json!({
        "enabled": cfg.enabled,
        "autoStart": cfg.auto_start,
        "port": cfg.port,
        "llmProvider": cfg.llm_provider,
        "llmBaseUrl": cfg.llm_base_url,
        "llmModel": cfg.llm_model,
        "apiKeyConfigured": !cfg.llm_api_key.is_empty(),
        "embeddingModel": cfg.embedding_model,
    })
}

/// 把 `PUT /config` 的请求体合入当前配置（长度上限 512；空 apiKey 表示不修改）。
pub fn merge_patch(cur: &AiMemoryConfig, body: &Value) -> Result<AiMemoryConfig, String> {
    let mut next = cur.clone();
    let Some(obj) = body.as_object() else {
        return Err("请求体必须是 JSON 对象".to_string());
    };
    if let Some(v) = obj.get("enabled").and_then(Value::as_bool) {
        next.enabled = v;
    }
    if let Some(v) = obj.get("autoStart").and_then(Value::as_bool) {
        next.auto_start = v;
    }
    if let Some(v) = obj.get("port").and_then(Value::as_u64) {
        if !(1024..=65535).contains(&v) {
            return Err("端口需在 1024–65535 之间".to_string());
        }
        next.port = v as u16;
    }
    if let Some(p) = obj.get("llmProvider").and_then(Value::as_str) {
        let p = p.trim();
        if p != "off" && p != "openai-compat" {
            return Err("不支持的 LLM provider".to_string());
        }
        next.llm_provider = p.to_string();
    }
    for (key, slot) in [
        ("llmBaseUrl", &mut next.llm_base_url),
        ("llmModel", &mut next.llm_model),
    ] {
        if let Some(s) = obj.get(key).and_then(Value::as_str) {
            let s = s.trim();
            if s.chars().count() > 512 {
                return Err(format!("{key} 过长"));
            }
            *slot = s.to_string();
        }
    }
    if let Some(s) = obj.get("llmApiKey").and_then(Value::as_str) {
        let s = s.trim();
        if s.chars().count() > 512 {
            return Err("llmApiKey 过长".to_string());
        }
        if !s.is_empty() {
            next.llm_api_key = s.to_string();
        }
    }
    if obj.get("clearApiKey").and_then(Value::as_bool) == Some(true) {
        next.llm_api_key.clear();
    }
    if let Some(s) = obj.get("embeddingModel").and_then(Value::as_str) {
        let s = s.trim();
        if !matches!(s, "none" | "all-MiniLM-L6-v2" | "multilingual-e5-small") {
            return Err("不支持的 Embedding 模型".to_string());
        }
        next.embedding_model = s.to_string();
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_zero_llm_and_no_embedding_download() {
        let c = from_value(None);
        assert!(c.enabled && c.auto_start);
        assert_eq!(c.port, DEFAULT_PORT);
        assert_eq!(c.llm_provider, "off");
        assert_eq!(c.embedding_model, "none");
    }

    #[test]
    fn public_json_hides_api_key() {
        let c = AiMemoryConfig {
            llm_api_key: "secret".into(),
            ..AiMemoryConfig::default()
        };
        let j = public_json(&c);
        assert_eq!(j["apiKeyConfigured"], json!(true));
        assert!(j.get("llmApiKey").is_none());
    }

    #[test]
    fn patch_keeps_api_key_when_blank() {
        let cur = AiMemoryConfig {
            llm_api_key: "k1".into(),
            ..AiMemoryConfig::default()
        };
        let next = merge_patch(&cur, &json!({"port": 49400, "llmApiKey": ""})).unwrap();
        assert_eq!(next.port, 49400);
        assert_eq!(next.llm_api_key, "k1");
        let cleared = merge_patch(&cur, &json!({"clearApiKey": true})).unwrap();
        assert!(cleared.llm_api_key.is_empty());
        assert!(merge_patch(&cur, &json!({"port": 80})).is_err());
        assert!(merge_patch(&cur, &json!({"embeddingModel": "evil"})).is_err());
    }
}

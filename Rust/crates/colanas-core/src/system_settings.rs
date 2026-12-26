//! 全局服务器配置（对齐 `kernel/system-settings.ts`）。
//!
//! 存在 `config` 表单键 `system.settings`；`normalizeSystemSettings` 逐字段钳制/回填缺省，
//! `migrateDeprecatedLlmModel` 把已下线的 DeepSeek 模型名（`deepseek-chat` / `deepseek-reasoner`）
//! 迁移到 `deepseek-flash`（只认 DeepSeek 官方端点）。

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::config::ConfigStore;
use crate::json_util::{js_number, js_string};

pub const SYSTEM_SETTINGS_KEY: &str = "system.settings";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LlmSettings {
    pub enabled: bool,
    pub provider: String,
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    pub web_search: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SystemSettings {
    pub http_port: i64,
    pub https_port: i64,
    pub https_enabled: bool,
    pub api_concurrency: i64,
    pub hostname: String,
    pub welcome: String,
    pub proxy: String,
    pub jav_fallback: bool,
    pub llm: LlmSettings,
}

fn default_port() -> i64 {
    let n = js_number(std::env::var("PORT").ok().map(Value::String).as_ref());
    if n.is_finite() && n > 0.0 {
        n as i64
    } else {
        7788
    }
}

fn default_concurrency() -> i64 {
    let n = js_number(
        std::env::var("COLANAS_TASK_CONCURRENCY")
            .ok()
            .map(Value::String)
            .as_ref(),
    );
    let n = if n.is_finite() && n != 0.0 { n } else { 1.0 };
    (n.trunc() as i64).clamp(1, 8)
}

pub fn default_llm(provider: &str) -> LlmSettings {
    let p = provider.trim().to_lowercase();
    let base = |provider: &str, base_url: &str, model: &str, web_search: bool| LlmSettings {
        enabled: true,
        provider: provider.to_string(),
        base_url: base_url.to_string(),
        model: model.to_string(),
        api_key: String::new(),
        web_search,
    };
    if p == "bailian" || p == "dashscope" {
        return base(
            "bailian",
            "https://llm-l47j92cn6251pgfv.cn-beijing.maas.aliyuncs.com/compatible-mode/v1",
            "deepseek-v4.1-flash-1017",
            true,
        );
    }
    if p == "openai" {
        return base("openai", "https://api.openai.com/v1", "gpt-4o-mini", false);
    }
    base(
        "deepseek",
        "https://api.deepseek.com",
        "deepseek-flash",
        false,
    )
}

pub fn default_system_settings() -> SystemSettings {
    SystemSettings {
        http_port: default_port(),
        https_port: 8443,
        https_enabled: false,
        api_concurrency: default_concurrency(),
        hostname: String::new(),
        welcome: String::new(),
        proxy: String::new(),
        jav_fallback: true,
        llm: default_llm("deepseek"),
    }
}

/// JS `Math.trunc(n)` 截断取整 + 钳制（`intIn`）
fn int_in(value: Option<&Value>, fallback: i64, min: i64, max: i64) -> i64 {
    let n = js_number(value);
    if !n.is_finite() {
        return fallback;
    }
    (n.trunc() as i64).clamp(min, max)
}

fn text(value: Option<&Value>, max: usize) -> String {
    js_string(value).trim().chars().take(max).collect()
}

fn is_deepseek_official(provider: &str, base_url: &str) -> bool {
    if provider.trim().to_lowercase() == "deepseek" {
        return true;
    }
    let lower = base_url.trim().to_lowercase();
    let after_scheme = lower.split_once("://").map(|(_, r)| r).unwrap_or(&lower);
    let host = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.split(':').next().unwrap_or("");
    host == "api.deepseek.com" || host.ends_with(".deepseek.com")
}

/// 已保存配置里的废弃模型名换成当前可用的；其余原样返回（`migrateLlmModel`）。
pub fn migrate_llm_model(model: &str, provider: &str, base_url: &str) -> String {
    let m = model.trim();
    let lower = m.to_lowercase();
    if (lower == "deepseek-chat" || lower == "deepseek-reasoner")
        && is_deepseek_official(provider, base_url)
    {
        default_system_settings().llm.model
    } else {
        m.to_string()
    }
}

fn normalize_llm(raw: Option<&Value>, fallback: &LlmSettings) -> LlmSettings {
    let empty = Map::new();
    let src = raw.and_then(|v| v.as_object()).unwrap_or(&empty);
    let provider = {
        let t = text(src.get("provider"), 40);
        if t.is_empty() {
            fallback.provider.clone()
        } else {
            t
        }
    };
    let base_url = {
        let t = text(src.get("baseUrl"), 300);
        if t.is_empty() {
            fallback.base_url.clone()
        } else {
            t
        }
    };
    let enabled = match src.get("enabled") {
        None => fallback.enabled,
        Some(v) => !(matches!(v, Value::Bool(false))),
    };
    let model_raw = {
        let t = text(src.get("model"), 120);
        if t.is_empty() {
            fallback.model.clone()
        } else {
            t
        }
    };
    let model = migrate_llm_model(&model_raw, &provider, &base_url);
    let api_key = {
        let raw_key = match src.get("apiKey") {
            Some(v) if !v.is_null() => js_string(Some(v)),
            _ => fallback.api_key.clone(),
        };
        raw_key.trim().chars().take(400).collect()
    };
    let web_search = match src.get("webSearch") {
        None => fallback.web_search,
        Some(Value::Bool(true)) => true,
        Some(_) => false,
    };
    LlmSettings {
        enabled,
        provider,
        base_url,
        model,
        api_key,
        web_search,
    }
}

/// 对齐 `normalizeSystemSettings(input)`：逐字段钳制并回填缺省。
pub fn normalize_system_settings(input: &Value) -> SystemSettings {
    let d = default_system_settings();
    let empty = Map::new();
    let raw = input.as_object().unwrap_or(&empty);

    let proxy_text = text(raw.get("proxy"), 200);
    let proxy = if is_http_url(&proxy_text) {
        proxy_text
    } else {
        String::new()
    };

    SystemSettings {
        http_port: int_in(raw.get("httpPort"), d.http_port, 1, 65535),
        https_port: int_in(raw.get("httpsPort"), 8443, 1, 65535),
        https_enabled: matches!(raw.get("httpsEnabled"), Some(Value::Bool(true))),
        api_concurrency: int_in(raw.get("apiConcurrency"), d.api_concurrency, 1, 8),
        hostname: text(raw.get("hostname"), 10),
        welcome: text(raw.get("welcome"), 100),
        proxy,
        jav_fallback: !matches!(raw.get("javFallback"), Some(Value::Bool(false))),
        llm: normalize_llm(raw.get("llm"), &d.llm),
    }
}

fn is_http_url(s: &str) -> bool {
    let lower = s.to_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// 读系统设置：`{...DEFAULT_SYSTEM_SETTINGS, ...stored}` 再 normalize（`readSystemSettings`）。
pub fn read_system_settings(config: &ConfigStore) -> SystemSettings {
    let stored = config.get(SYSTEM_SETTINGS_KEY);
    let mut merged = serde_json::to_value(default_system_settings()).unwrap_or(Value::Null);
    if let (Some(Value::Object(m)), Some(Value::Object(s))) = (Some(&mut merged), stored.as_ref()) {
        for (k, v) in s {
            m.insert(k.clone(), v.clone());
        }
    }
    normalize_system_settings(&merged)
}

#[derive(Debug)]
pub enum SettingsWriteError {
    Proxy,
    Db(colanas_db::DbError),
}

impl From<colanas_db::DbError> for SettingsWriteError {
    fn from(e: colanas_db::DbError) -> Self {
        SettingsWriteError::Db(e)
    }
}

impl SettingsWriteError {
    /// 面向 HTTP 的 message（对齐 `kernel/system-settings.ts` 抛错文案）
    pub fn message(&self) -> String {
        match self {
            SettingsWriteError::Proxy => "proxy must be an http(s) URL".to_string(),
            SettingsWriteError::Db(e) => e.to_string(),
        }
    }
}

/// 写入系统设置（浅合并 + llm 字段级合并；`proxy` 非空但不是 http(s) URL → 错误 `E_PROXY`）。
pub async fn write_system_settings(
    config: &ConfigStore,
    patch: &Value,
) -> Result<SystemSettings, SettingsWriteError> {
    let cur = read_system_settings(config);
    let cur_val = serde_json::to_value(&cur).unwrap_or(Value::Null);
    let mut merged: Map<String, Value> = cur_val.as_object().cloned().unwrap_or_default();
    if let Some(patch_obj) = patch.as_object() {
        for (k, v) in patch_obj {
            if k == "llm" {
                if let (Some(cur_llm), Some(patch_llm)) =
                    (merged.get("llm").cloned(), v.as_object())
                {
                    let mut llm_map = cur_llm.as_object().cloned().unwrap_or_default();
                    for (lk, lv) in patch_llm {
                        llm_map.insert(lk.clone(), lv.clone());
                    }
                    merged.insert("llm".into(), Value::Object(llm_map));
                }
            } else {
                merged.insert(k.clone(), v.clone());
            }
        }
    }
    let next = normalize_system_settings(&Value::Object(merged));
    if let Some(p) = patch.get("proxy") {
        let raw = js_string(Some(p)).trim().to_string();
        if !raw.is_empty() && next.proxy != raw {
            return Err(SettingsWriteError::Proxy);
        }
    }
    config
        .set(
            SYSTEM_SETTINGS_KEY,
            serde_json::to_value(&next).unwrap_or(Value::Null),
        )
        .await?;
    Ok(next)
}

/// 启动时把已落库的废弃模型名改掉（只改 llm.model）；返回是否改过（`migrateDeprecatedLlmModel`）。
pub async fn migrate_deprecated_llm_model(
    config: &ConfigStore,
) -> Result<bool, colanas_db::DbError> {
    let stored = match config.get(SYSTEM_SETTINGS_KEY) {
        Some(Value::Object(m)) => Value::Object(m),
        _ => return Ok(false),
    };
    let llm = stored.get("llm").and_then(|v| v.as_object());
    let Some(llm) = llm else { return Ok(false) };
    let old = js_string(llm.get("model")).trim().to_string();
    if old.is_empty() {
        return Ok(false);
    }
    let defaults = default_system_settings();
    let provider = {
        let t = js_string(llm.get("provider")).trim().to_string();
        if t.is_empty() {
            defaults.llm.provider
        } else {
            t
        }
    };
    let base_url = {
        let t = js_string(llm.get("baseUrl")).trim().to_string();
        if t.is_empty() {
            defaults.llm.base_url
        } else {
            t
        }
    };
    let next = migrate_llm_model(&old, &provider, &base_url);
    if next == old {
        return Ok(false);
    }
    let mut llm_next = llm.clone();
    llm_next.insert("model".into(), Value::String(next));
    let mut stored_next = stored.as_object().cloned().unwrap_or_default();
    stored_next.insert("llm".into(), Value::Object(llm_next));
    config
        .set(SYSTEM_SETTINGS_KEY, Value::Object(stored_next))
        .await?;
    Ok(true)
}

/// `/health` 等只读公开字段
pub fn health_fields(settings: &SystemSettings) -> Value {
    json!({
        "hostname": settings.hostname,
        "welcome": settings.welcome,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_clamps_match_ts() {
        let s = normalize_system_settings(&json!({}));
        assert_eq!(s.https_port, 8443);
        assert!(!s.https_enabled);
        assert_eq!(s.http_port, 7788);
        assert_eq!(s.api_concurrency, 1);
        assert!(s.jav_fallback);
        assert_eq!(s.llm.provider, "deepseek");
        assert_eq!(s.llm.base_url, "https://api.deepseek.com");
        assert_eq!(s.llm.model, "deepseek-flash");
        assert!(s.llm.enabled);
        assert!(!s.llm.web_search);

        let s = normalize_system_settings(&json!({
            "httpPort": 99999, "apiConcurrency": 99, "hostname": "123456789012345", "welcome": " hi ",
            "proxy": "ftp://x", "javFallback": false, "httpsEnabled": true,
            "llm": {"model": "deepseek-chat", "provider": "deepseek"}
        }));
        assert_eq!(s.http_port, 65535);
        assert_eq!(s.api_concurrency, 8);
        assert_eq!(s.hostname, "1234567890");
        assert_eq!(s.welcome, "hi");
        assert_eq!(s.proxy, "");
        assert!(!s.jav_fallback);
        assert!(s.https_enabled);
        assert_eq!(s.llm.model, "deepseek-flash");
    }

    #[test]
    fn deprecated_model_only_migrates_on_deepseek_official() {
        assert_eq!(
            migrate_llm_model("deepseek-chat", "deepseek", "https://api.deepseek.com"),
            "deepseek-flash"
        );
        assert_eq!(
            migrate_llm_model(
                "deepseek-chat",
                "custom",
                "https://llm-l47j92cn6251pgfv.cn-beijing.maas.aliyuncs.com/compatible-mode/v1"
            ),
            "deepseek-chat"
        );
        assert_eq!(
            migrate_llm_model("deepseek-reasoner", "x", "https://foo.deepseek.com/v1"),
            "deepseek-flash"
        );
    }
}

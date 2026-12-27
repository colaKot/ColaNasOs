//! AI 新闻设置（对齐 `src/modules/blog/settings.ts`）。

use std::sync::Arc;

use colanas_core::json_util::{js_number, js_string};
use colanas_core::system_settings::{
    SystemSettings, migrate_llm_model, read_system_settings, write_system_settings,
};
use colanas_http::state::KernelState;
use rusqlite::params;
use serde_json::{Map, Value, json};

pub const COUNT_KEYS: [&str; 8] = [
    "domesticGeneral",
    "worldGeneral",
    "domesticTech",
    "worldTech",
    "domesticAi",
    "worldAi",
    "domesticFinance",
    "worldFinance",
];

pub const DEFAULT_VOICE: &str = "default";
pub const SECONDS_PER_ITEM: i64 = 90;

#[derive(Debug, Clone)]
pub struct BlogCounts {
    pub domestic_general: i64,
    pub world_general: i64,
    pub domestic_tech: i64,
    pub world_tech: i64,
    pub domestic_ai: i64,
    pub world_ai: i64,
    pub domestic_finance: i64,
    pub world_finance: i64,
}

impl Default for BlogCounts {
    fn default() -> Self {
        BlogCounts {
            domestic_general: 2,
            world_general: 2,
            domestic_tech: 1,
            world_tech: 1,
            domestic_ai: 1,
            world_ai: 1,
            domestic_finance: 1,
            world_finance: 1,
        }
    }
}

impl BlogCounts {
    pub fn get(&self, key: &str) -> i64 {
        match key {
            "domesticGeneral" => self.domestic_general,
            "worldGeneral" => self.world_general,
            "domesticTech" => self.domestic_tech,
            "worldTech" => self.world_tech,
            "domesticAi" => self.domestic_ai,
            "worldAi" => self.world_ai,
            "domesticFinance" => self.domestic_finance,
            "worldFinance" => self.world_finance,
            _ => 0,
        }
    }
    pub fn set(&mut self, key: &str, v: i64) {
        match key {
            "domesticGeneral" => self.domestic_general = v,
            "worldGeneral" => self.world_general = v,
            "domesticTech" => self.domestic_tech = v,
            "worldTech" => self.world_tech = v,
            "domesticAi" => self.domestic_ai = v,
            "worldAi" => self.world_ai = v,
            "domesticFinance" => self.domestic_finance = v,
            "worldFinance" => self.world_finance = v,
            _ => {}
        }
    }
    pub fn to_json(&self) -> Value {
        json!({
            "domesticGeneral": self.domestic_general,
            "worldGeneral": self.world_general,
            "domesticTech": self.domestic_tech,
            "worldTech": self.world_tech,
            "domesticAi": self.domestic_ai,
            "worldAi": self.world_ai,
            "domesticFinance": self.domestic_finance,
            "worldFinance": self.world_finance,
        })
    }
    pub fn total(&self) -> i64 {
        COUNT_KEYS.iter().map(|k| self.get(k)).sum()
    }
}

#[derive(Debug, Clone)]
pub struct BlogSettings {
    pub voice: String,
    pub speed: f64,
    pub counts: BlogCounts,
    pub plan_hour: i64,
    pub plan_minute: i64,
    pub plan_enabled: bool,
    pub api_provider: String,
    pub api_key: String,
    pub api_base: String,
    pub api_model: String,
    pub llm_enabled: bool,
    pub web_search: bool,
    pub last_plan_date: Option<String>,
}

impl Default for BlogSettings {
    fn default() -> Self {
        BlogSettings {
            voice: DEFAULT_VOICE.to_string(),
            speed: 1.0,
            counts: BlogCounts::default(),
            plan_hour: 4,
            plan_minute: 0,
            plan_enabled: true,
            api_provider: "deepseek".to_string(),
            api_key: String::new(),
            api_base: "https://api.deepseek.com".to_string(),
            api_model: "deepseek-flash".to_string(),
            llm_enabled: true,
            web_search: false,
            last_plan_date: None,
        }
    }
}

fn is_legacy_voice(s: &str) -> bool {
    // /^zf_\d+$/i
    let l = s.to_lowercase();
    let Some(rest) = l.strip_prefix("zf_") else {
        return false;
    };
    !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit())
}

pub fn clean_voice(raw: Option<&Value>) -> String {
    let s = js_string(raw).trim().to_string();
    if is_legacy_voice(&s) {
        return DEFAULT_VOICE.to_string();
    }
    if (1..=40).contains(&s.chars().count())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        s
    } else {
        DEFAULT_VOICE.to_string()
    }
}

fn int_in(value: Option<&Value>, fallback: i64, min: i64, max: i64) -> i64 {
    let n = js_number(value);
    if !n.is_finite() {
        return fallback;
    }
    (n.trunc() as i64).clamp(min, max)
}

pub fn normalize_counts(raw: Option<&Value>) -> BlogCounts {
    let empty = Map::new();
    let src = raw.and_then(|v| v.as_object()).unwrap_or(&empty);
    let d = BlogCounts::default();
    let mut out = d.clone();
    for key in COUNT_KEYS {
        let fallback = d.get(key);
        let v = int_in(src.get(key), fallback, 0, 10);
        out.set(key, v);
    }
    out
}

fn object_from(raw: Option<&Value>) -> Option<&Map<String, Value>> {
    raw.and_then(|v| v.as_object())
}

pub fn normalize_settings(raw: &Map<String, Value>) -> BlogSettings {
    let d = BlogSettings::default();
    let src = Value::Object(raw.clone());
    let speed = js_number(raw.get("speed"));
    let speed = if raw.get("speed").is_none() || raw.get("speed") == Some(&Value::Null) {
        1.0
    } else if speed.is_finite() {
        speed.clamp(0.5, 2.0)
    } else {
        1.0
    };
    let api_provider = {
        let s = if raw.get("apiProvider") == Some(&Value::Null) || raw.get("apiProvider").is_none()
        {
            "deepseek".to_string()
        } else {
            js_string(raw.get("apiProvider")).trim().to_string()
        };
        let s: String = s.chars().take(40).collect();
        if s.is_empty() {
            "deepseek".to_string()
        } else {
            s
        }
    };
    let api_key: String = {
        let s = js_string(raw.get("apiKey")).trim().to_string();
        s.chars().take(400).collect()
    };
    let api_base = {
        let s: String = js_string(raw.get("apiBase"))
            .trim()
            .chars()
            .take(300)
            .collect();
        if s.is_empty() { d.api_base.clone() } else { s }
    };
    let api_model = {
        let s: String = js_string(raw.get("apiModel"))
            .trim()
            .chars()
            .take(120)
            .collect();
        if s.is_empty() { d.api_model.clone() } else { s }
    };
    let llm_enabled = raw.get("llmEnabled") != Some(&Value::Bool(false));
    let web_search = raw.get("webSearch") == Some(&Value::Bool(true));
    let last_plan_date = match raw.get("lastPlanDate") {
        Some(Value::String(s)) if !s.is_empty() => Some(s.chars().take(10).collect()),
        Some(Value::Number(n)) => Some(n.to_string().chars().take(10).collect()),
        Some(Value::Bool(true)) => Some("true".to_string()),
        _ => None,
    };
    let counts_val = src.get("counts");
    BlogSettings {
        voice: clean_voice(src.get("voice")),
        speed,
        counts: normalize_counts(counts_val),
        plan_hour: int_in(raw.get("planHour"), 4, 0, 23),
        plan_minute: int_in(raw.get("planMinute"), 0, 0, 59),
        plan_enabled: raw.get("planEnabled") != Some(&Value::Bool(false)),
        api_provider,
        api_key,
        api_base,
        api_model,
        llm_enabled,
        web_search,
        last_plan_date,
    }
}

pub fn llm_api_key(llm: &colanas_core::system_settings::LlmSettings) -> String {
    if !llm.api_key.is_empty() {
        return llm.api_key.clone();
    }
    if llm.provider == "bailian" {
        return std::env::var("DASHSCOPE_API_KEY")
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
    }
    String::new()
}

struct SettingRow {
    voice: String,
    speed: f64,
    counts_json: String,
    plan_hour: i64,
    plan_minute: i64,
    plan_enabled: i64,
    api_provider: String,
    api_key: String,
    api_base: String,
    api_model: String,
    last_plan_date: Option<String>,
}

async fn read_row(state: &Arc<KernelState>) -> Option<SettingRow> {
    state
        .db
        .read(|conn| {
            let mut stmt = conn.prepare(
                "select voice, speed, counts_json, plan_hour, plan_minute, plan_enabled,
                        api_provider, api_key, api_base, api_model, last_plan_date
                   from blog_settings where id = 1",
            )?;
            let mut rs = stmt.query_map([], |r| {
                Ok(SettingRow {
                    voice: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    speed: r.get::<_, Option<f64>>(1)?.unwrap_or(1.0),
                    counts_json: r
                        .get::<_, Option<String>>(2)?
                        .unwrap_or_else(|| "{}".into()),
                    plan_hour: r.get::<_, Option<i64>>(3)?.unwrap_or(4),
                    plan_minute: r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                    plan_enabled: r.get::<_, Option<i64>>(5)?.unwrap_or(1),
                    api_provider: r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                    api_key: r.get::<_, Option<String>>(7)?.unwrap_or_default(),
                    api_base: r.get::<_, Option<String>>(8)?.unwrap_or_default(),
                    api_model: r.get::<_, Option<String>>(9)?.unwrap_or_default(),
                    last_plan_date: r.get(10)?,
                })
            })?;
            match rs.next() {
                Some(r) => Ok(Some(r?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten()
}

fn llm_json(system: &SystemSettings) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("voice".into(), json!(DEFAULT_VOICE));
    m.insert("speed".into(), json!(1));
    m.insert("counts".into(), BlogCounts::default().to_json());
    m.insert("planHour".into(), json!(4));
    m.insert("planMinute".into(), json!(0));
    m.insert("planEnabled".into(), json!(true));
    m.insert("apiProvider".into(), json!(system.llm.provider));
    m.insert("apiKey".into(), json!(llm_api_key(&system.llm)));
    m.insert("apiBase".into(), json!(system.llm.base_url));
    m.insert("apiModel".into(), json!(system.llm.model));
    m.insert("llmEnabled".into(), json!(system.llm.enabled));
    m.insert("webSearch".into(), json!(system.llm.web_search));
    m.insert("lastPlanDate".into(), Value::Null);
    m
}

pub async fn read_settings(state: &Arc<KernelState>) -> BlogSettings {
    let system = read_system_settings(&state.config);
    let llm = &system.llm;
    let Some(row) = read_row(state).await else {
        let mut raw = llm_json(&system);
        raw.insert("voice".into(), json!(DEFAULT_VOICE));
        raw.insert("speed".into(), json!(1));
        raw.insert("counts".into(), BlogCounts::default().to_json());
        raw.insert("planHour".into(), json!(4));
        raw.insert("planMinute".into(), json!(0));
        raw.insert("planEnabled".into(), json!(true));
        raw.insert("lastPlanDate".into(), Value::Null);
        return normalize_settings(&raw);
    };
    let counts: Value = serde_json::from_str(&row.counts_json).unwrap_or_else(|_| json!({}));
    let mut raw = Map::new();
    raw.insert("voice".into(), json!(row.voice));
    raw.insert("speed".into(), json!(row.speed));
    raw.insert("counts".into(), counts);
    raw.insert("planHour".into(), json!(row.plan_hour));
    raw.insert("planMinute".into(), json!(row.plan_minute));
    raw.insert("planEnabled".into(), json!(row.plan_enabled == 1));
    raw.insert(
        "apiProvider".into(),
        json!(if !llm.provider.is_empty() {
            llm.provider.clone()
        } else {
            row.api_provider.clone()
        }),
    );
    let key = llm_api_key(llm);
    raw.insert(
        "apiKey".into(),
        json!(if !key.is_empty() {
            key
        } else {
            row.api_key.clone()
        }),
    );
    raw.insert(
        "apiBase".into(),
        json!(if !llm.base_url.is_empty() {
            llm.base_url.clone()
        } else {
            row.api_base.clone()
        }),
    );
    raw.insert(
        "apiModel".into(),
        json!(if !llm.model.is_empty() {
            llm.model.clone()
        } else {
            row.api_model.clone()
        }),
    );
    raw.insert("llmEnabled".into(), json!(llm.enabled));
    raw.insert("webSearch".into(), json!(llm.web_search));
    raw.insert(
        "lastPlanDate".into(),
        row.last_plan_date.map(Value::String).unwrap_or(Value::Null),
    );
    normalize_settings(&raw)
}

pub async fn ensure_settings_row(state: &Arc<KernelState>) {
    let _ = state
        .db
        .write(|tx| {
            tx.execute(
                "insert into blog_settings
                  (id, voice, speed, tts_engine, counts_json, plan_hour, plan_minute, plan_enabled,
                   api_provider, api_key, api_base, api_model, last_plan_date, updated_at)
                 values (1, ?1, ?2, 'local', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, null, ?11)
                 on conflict (id) do nothing",
                params![
                    DEFAULT_VOICE,
                    1.0f64,
                    BlogCounts::default().to_json().to_string(),
                    4i64,
                    0i64,
                    1i64,
                    "deepseek",
                    "",
                    "https://api.deepseek.com",
                    "deepseek-flash",
                    crate::pt::core::now(),
                ],
            )?;
            Ok(())
        })
        .await;
}

pub async fn migrate_legacy_llm_key(state: &Arc<KernelState>) {
    let row: Option<(String, String, String, String)> = state
        .db
        .read(|conn| {
            let mut stmt = conn.prepare(
                "select api_key, api_base, api_model, api_provider from blog_settings where id = 1",
            )?;
            let mut rs = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                ))
            })?;
            match rs.next() {
                Some(r) => Ok(Some(r?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    let Some((api_key, api_base, api_model, api_provider)) = row else {
        return;
    };
    if api_key.is_empty() {
        return;
    }
    let cur = read_system_settings(&state.config).llm;
    if !cur.api_key.is_empty() {
        return;
    }
    let mut llm = Map::new();
    llm.insert("enabled".into(), json!(cur.enabled));
    llm.insert(
        "provider".into(),
        json!(if !api_provider.is_empty() {
            api_provider
        } else {
            cur.provider.clone()
        }),
    );
    llm.insert(
        "baseUrl".into(),
        json!(if !api_base.is_empty() {
            api_base
        } else {
            cur.base_url.clone()
        }),
    );
    llm.insert(
        "model".into(),
        json!(if !api_model.is_empty() {
            api_model
        } else {
            cur.model.clone()
        }),
    );
    llm.insert("apiKey".into(), json!(api_key));
    llm.insert("webSearch".into(), json!(cur.web_search));
    let _ = write_system_settings(&state.config, &json!({ "llm": Value::Object(llm) })).await;
}

pub async fn migrate_deprecated_blog_model(state: &Arc<KernelState>) {
    let row: Option<(String, String, String)> = state
        .db
        .read(|conn| {
            let mut stmt = conn.prepare(
                "select api_model, api_provider, api_base from blog_settings where id = 1",
            )?;
            let mut rs = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                ))
            })?;
            match rs.next() {
                Some(r) => Ok(Some(r?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    let Some((model, provider, base)) = row else {
        return;
    };
    let next = migrate_llm_model(&model, &provider, &base);
    if next == model {
        return;
    }
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "update blog_settings set api_model = ?1 where id = 1",
                params![next],
            )?;
            Ok(())
        })
        .await;
}

pub async fn migrate_legacy_voice(state: &Arc<KernelState>) {
    let _ = state
        .db
        .write(|tx| {
            let changed = tx.execute(
                "update blog_settings set voice = ?1 where id = 1 and voice glob 'zf_[0-9]*'",
                params![DEFAULT_VOICE],
            )?;
            if changed > 0 {
                tracing::info!("[blog] 已把旧音色 id 迁移到 {DEFAULT_VOICE}");
            }
            Ok(())
        })
        .await;
}

pub async fn write_settings(state: &Arc<KernelState>, next: &BlogSettings) {
    let llm_patch = json!({
        "llm": {
            "enabled": next.llm_enabled,
            "provider": next.api_provider,
            "baseUrl": next.api_base,
            "model": next.api_model,
            "apiKey": next.api_key,
            "webSearch": next.web_search,
        }
    });
    let _ = write_system_settings(&state.config, &llm_patch).await;
    let now = crate::pt::core::now();
    let counts = next.counts.to_json().to_string();
    let enabled = if next.plan_enabled { 1i64 } else { 0 };
    let voice = next.voice.clone();
    let speed = next.speed;
    let plan_hour = next.plan_hour;
    let plan_minute = next.plan_minute;
    let api_provider = next.api_provider.clone();
    let api_key = next.api_key.clone();
    let api_base = next.api_base.clone();
    let api_model = next.api_model.clone();
    let last_plan = next.last_plan_date.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into blog_settings
                  (id, voice, speed, tts_engine, counts_json, plan_hour, plan_minute, plan_enabled,
                   api_provider, api_key, api_base, api_model, last_plan_date, updated_at)
                 values (1, ?1, ?2, 'local', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 on conflict (id) do update set
                   voice = excluded.voice, speed = excluded.speed, counts_json = excluded.counts_json,
                   plan_hour = excluded.plan_hour, plan_minute = excluded.plan_minute,
                   plan_enabled = excluded.plan_enabled, api_provider = excluded.api_provider,
                   api_key = excluded.api_key, api_base = excluded.api_base,
                   api_model = excluded.api_model, last_plan_date = excluded.last_plan_date,
                   updated_at = excluded.updated_at",
                params![
                    voice,
                    speed,
                    counts,
                    plan_hour,
                    plan_minute,
                    enabled,
                    api_provider,
                    api_key,
                    api_base,
                    api_model,
                    last_plan,
                    now,
                ],
            )?;
            Ok(())
        })
        .await;
}

pub fn settings_to_raw(s: &BlogSettings) -> Map<String, Value> {
    let v = json!({
        "voice": s.voice,
        "speed": s.speed,
        "counts": s.counts.to_json(),
        "planHour": s.plan_hour,
        "planMinute": s.plan_minute,
        "planEnabled": s.plan_enabled,
        "apiProvider": s.api_provider,
        "apiKey": s.api_key,
        "apiBase": s.api_base,
        "apiModel": s.api_model,
        "llmEnabled": s.llm_enabled,
        "webSearch": s.web_search,
        "lastPlanDate": s.last_plan_date,
    });
    v.as_object().cloned().unwrap_or_default()
}

pub fn settings_json(s: &BlogSettings, tts_available: bool, tts_reason: Option<String>) -> Value {
    json!({
        "voice": s.voice,
        "speed": s.speed,
        "counts": s.counts.to_json(),
        "planHour": s.plan_hour,
        "planMinute": s.plan_minute,
        "planEnabled": s.plan_enabled,
        "apiProvider": s.api_provider,
        "apiKey": s.api_key,
        "apiBase": s.api_base,
        "apiModel": s.api_model,
        "llmEnabled": s.llm_enabled,
        "webSearch": s.web_search,
        "lastPlanDate": s.last_plan_date,
        "secondsPerItem": SECONDS_PER_ITEM,
        "ttsAvailable": tts_available,
        "ttsReason": tts_reason,
        "llmReady": !s.api_key.is_empty(),
    })
}

//! 相册 AI 助手 / 模型 API / 热搜推荐 4 路由（对齐 `ai/assistant.ts`）。
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::response::Response;
use colanas_core::json_util::js_string;
use colanas_core::system_settings::{read_system_settings, write_system_settings};
use colanas_http::body_json;
use colanas_http::response::json_ok;
use colanas_http::state::KernelState;
use serde_json::{Value, json};

use super::home::local_date;
use super::retrieval::{hot_suggestions, owned_cluster_views};
use super::state::not_trashed;
use super::util::{js_num, q};

fn str_field(body: &Value, key: &str) -> Option<String> {
    match body.get(key) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Null) | None => None,
        Some(v) => Some(js_string(Some(v))),
    }
}

fn effective_key(llm: &colanas_core::system_settings::LlmSettings) -> String {
    if !llm.api_key.is_empty() {
        return llm.api_key.clone();
    }
    if llm.provider == "bailian" {
        return std::env::var("DASHSCOPE_API_KEY")
            .unwrap_or_default()
            .trim()
            .to_string();
    }
    String::new()
}

fn model_api_view(state: &KernelState) -> Value {
    let llm = read_system_settings(&state.config).llm;
    let key = effective_key(&llm);
    let tail: String = {
        let chars: Vec<char> = key.chars().collect();
        let start = chars.len().saturating_sub(4);
        chars[start..].iter().collect()
    };
    json!({
        "enabled": llm.enabled,
        "provider": llm.provider,
        "baseUrl": llm.base_url,
        "model": llm.model,
        "webSearch": llm.web_search,
        "hasKey": !key.is_empty(),
        "keyTail": tail,
    })
}

pub async fn model_api_get(State(state): State<Arc<KernelState>>) -> Response {
    json_ok(model_api_view(&state))
}

pub async fn model_api_set(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let mut patch = serde_json::Map::new();
    if let Some(v) = str_field(&body, "baseUrl") {
        patch.insert(
            "baseUrl".into(),
            json!(v.trim().chars().take(300).collect::<String>()),
        );
    }
    if let Some(v) = str_field(&body, "model") {
        patch.insert(
            "model".into(),
            json!(v.trim().chars().take(120).collect::<String>()),
        );
    }
    if let Some(Value::Bool(b)) = body.get("enabled") {
        patch.insert("enabled".into(), json!(b));
    }
    if let Some(v) = str_field(&body, "apiKey") {
        let t = v.trim();
        if !t.is_empty() {
            patch.insert(
                "apiKey".into(),
                json!(t.chars().take(400).collect::<String>()),
            );
        }
    }
    let _ = write_system_settings(&state.config, &json!({"llm": patch})).await;
    json_ok(model_api_view(&state))
}

fn chat_url(base: &str) -> String {
    let b = base.trim_end_matches('/');
    let lower = b.to_lowercase();
    if lower.ends_with("/chat/completions") {
        b.to_string()
    } else {
        format!("{b}/chat/completions")
    }
}

fn chars_prefix(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn build_agent(timeout: Duration) -> ureq::Agent {
    let mut b = ureq::AgentBuilder::new().timeout(timeout);
    let p = crate::system::active_proxy();
    if !p.is_empty() {
        if let Ok(proxy) = ureq::Proxy::new(&p) {
            b = b.proxy(proxy);
        }
    }
    b.build()
}

fn test_model_api(base_url: &str, model: &str, api_key: &str) -> (bool, i64, Vec<String>, String) {
    let started = Instant::now();
    let mut models: Vec<String> = Vec::new();
    let mut ok = false;
    let mut message = String::new();
    if api_key.is_empty() {
        message = "未配置 API Key".to_string();
    } else {
        let agent = build_agent(Duration::from_secs(10));
        let base = base_url.trim_end_matches('/');
        let res = agent
            .get(&format!("{base}/models"))
            .set("content-type", "application/json")
            .set("authorization", &format!("Bearer {api_key}"))
            .call();
        match res {
            Ok(resp) => {
                if let Ok(text) = resp.into_string() {
                    if let Ok(data) = serde_json::from_str::<Value>(&text) {
                        if let Some(arr) = data.get("data").and_then(|v| v.as_array()) {
                            for m in arr {
                                if let Some(id) = m.get("id").and_then(|v| v.as_str()) {
                                    if models.len() < 50 {
                                        models.push(id.to_string());
                                    }
                                }
                            }
                        }
                    }
                }
                ok = true;
            }
            Err(ureq::Error::Status(status, resp)) => {
                let _ = resp;
                let chat_body = json!({
                    "model": model,
                    "messages": [{"role": "user", "content": "ping"}],
                    "max_tokens": 1,
                });
                match agent
                    .post(&chat_url(base))
                    .set("content-type", "application/json")
                    .set("authorization", &format!("Bearer {api_key}"))
                    .send_string(&chat_body.to_string())
                {
                    Ok(_) => ok = true,
                    Err(ureq::Error::Status(st, _)) => {
                        ok = false;
                        message = format!("HTTP {st}");
                    }
                    Err(e) => {
                        ok = false;
                        message = chars_prefix(&e.to_string(), 200);
                    }
                }
                let _ = status;
            }
            Err(e) => {
                message = chars_prefix(&e.to_string(), 200);
            }
        }
    }
    let latency = started.elapsed().as_millis() as i64;
    (ok, latency, models, message)
}

pub async fn model_api_test(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let cur = read_system_settings(&state.config).llm;
    let base_raw = str_field(&body, "baseUrl").unwrap_or_else(|| cur.base_url.clone());
    let base_trim = base_raw.trim().to_string();
    let base_url = if base_trim.is_empty() {
        cur.base_url.clone()
    } else {
        base_trim
    };
    let model_raw = str_field(&body, "model").unwrap_or_else(|| cur.model.clone());
    let model_trim = model_raw.trim().to_string();
    let model = if model_trim.is_empty() {
        cur.model.clone()
    } else {
        model_trim
    };
    let key_raw = str_field(&body, "apiKey").unwrap_or_default();
    let key_trim = key_raw.trim().to_string();
    let api_key = if key_trim.is_empty() {
        effective_key(&cur)
    } else {
        key_trim
    };
    let model_exists = {
        let model_ref = model.clone();
        let model_c = model;
        let (ok, latency_ms, models, message) =
            tokio::task::spawn_blocking(move || test_model_api(&base_url, &model_c, &api_key))
                .await
                .unwrap_or((false, 0, Vec::new(), "连接失败".to_string()));
        let exists = models.iter().any(|m| m == &model_ref);
        (ok, latency_ms, models, message, exists)
    };
    let (ok, latency_ms, models, message, model_exists) = model_exists;
    let msg = if ok {
        String::new()
    } else if message.is_empty() {
        "连接失败".to_string()
    } else {
        message
    };
    json_ok(json!({
        "ok": ok,
        "latencyMs": latency_ms,
        "models": models,
        "modelExists": model_exists,
        "message": msg,
    }))
}

struct StatItem {
    label: String,
    n: i64,
}

struct AskContext {
    total: i64,
    active_days: i64,
    first_at: Option<i64>,
    last_at: Option<i64>,
    with_gps: i64,
    years: Vec<StatItem>,
    top_scenes: Vec<StatItem>,
    top_activities: Vec<StatItem>,
    top_people: Vec<StatItem>,
    places: Vec<StatItem>,
}

impl AskContext {
    fn to_json(&self) -> Value {
        let s = |v: &[StatItem]| -> Vec<Value> {
            v.iter()
                .map(|x| json!({"label": x.label, "n": x.n}))
                .collect()
        };
        json!({
            "total": self.total,
            "activeDays": self.active_days,
            "firstAt": self.first_at,
            "lastAt": self.last_at,
            "withGps": self.with_gps,
            "years": s(&self.years),
            "topScenes": s(&self.top_scenes),
            "topActivities": s(&self.top_activities),
            "topPeople": s(&self.top_people),
            "places": s(&self.places),
        })
    }
}

async fn top_labels(state: &KernelState, uid: &str, table: &str) -> Vec<StatItem> {
    let uid_c = uid.to_string();
    let table_c = table.to_string();
    state
        .db
        .read(move |conn| {
            let sql = format!(
                "select s.label as label, count(*) as n
                   from {table_c} s
                   join photo_items i on i.id = s.photo_id
                    and {} and i.library_id in (select id from photo_library_scope where owner_id = {})
                  group by s.label order by n desc limit 8",
                not_trashed("i", &uid_c),
                q(&uid_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                ))
            })?;
            let mut out = Vec::new();
            for r in mapped {
                let (label, n) = r?;
                out.push(StatItem { label, n });
            }
            Ok(out)
        })
        .await
        .unwrap_or_default()
}

async fn ask_context(state: &KernelState, uid: &str) -> AskContext {
    let uid_c = uid.to_string();
    let base = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select count(*) as total,
                        count(distinct date(taken_at, 'unixepoch')) as active_days,
                        min(taken_at) as first_at, max(taken_at) as last_at,
                        sum(case when geohash is not null and geohash <> '' then 1 else 0 end) as gps
                   from photo_items i where {} and i.library_id in (select id from photo_library_scope where owner_id = {})",
                not_trashed("i", &uid_c),
                q(&uid_c)
            );
            let row = conn.query_row(&sql, [], |r| {
                Ok((
                    r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                ))
            })?;
            let mut years = Vec::new();
            {
                let sql = format!(
                    "select strftime('%Y', taken_at, 'unixepoch') as label, count(*) as n
                       from photo_items i where {} and i.library_id in (select id from photo_library_scope where owner_id = {})
                         and taken_at > 0
                      group by label order by n desc limit 10",
                    not_trashed("i", &uid_c),
                    q(&uid_c)
                );
                let mut st = conn.prepare(&sql)?;
                let mapped = st.query_map([], |r| {
                    Ok(StatItem {
                        label: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        n: r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                    })
                })?;
                for r in mapped {
                    years.push(r?);
                }
            }
            let mut places = Vec::new();
            {
                let mut st = conn.prepare(&format!(
                    "select place as label, count(*) as n from photo_memories
                      where owner_id = {} and place is not null and place <> ''
                      group by place order by n desc limit 8",
                    q(&uid_c)
                ))?;
                let mapped = st.query_map([], |r| {
                    Ok(StatItem {
                        label: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        n: r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                    })
                })?;
                for r in mapped {
                    places.push(r?);
                }
            }
            Ok((row, years, places))
        })
        .await
        .unwrap_or(((0, 0, None, None, 0), Vec::new(), Vec::new()));
    let (base, years, places) = base;
    let views: HashMap<String, super::retrieval::ClusterView> =
        owned_cluster_views(state, uid).await;
    let names: Vec<(String, String)> = {
        let uid_c = uid.to_string();
        let _ = uid_c;
        state
            .db
            .read(|conn| {
                let mut st = conn.prepare(
                    "select id, name as label from photo_face_clusters
                      where name is not null and name <> ''",
                )?;
                let mapped = st.query_map([], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    ))
                })?;
                let mut out = Vec::new();
                for r in mapped {
                    out.push(r?);
                }
                Ok(out)
            })
            .await
            .unwrap_or_default()
    };
    let mut people: Vec<StatItem> = names
        .into_iter()
        .map(|(id, label)| StatItem {
            label,
            n: views.get(&id).map(|v| v.size).unwrap_or(0),
        })
        .filter(|x| x.n > 0)
        .collect();
    people.sort_by(|a, b| b.n.cmp(&a.n));
    people.truncate(8);
    AskContext {
        total: base.0,
        active_days: base.1,
        first_at: base.2,
        last_at: base.3,
        with_gps: base.4,
        years,
        top_scenes: top_labels(state, uid, "photo_scenes").await,
        top_activities: top_labels(state, uid, "photo_activities").await,
        top_people: people,
        places,
    }
}

fn day_str(sec: Option<i64>) -> String {
    match sec {
        Some(s) if s != 0 => {
            let (y, m, d) = local_date(s);
            format!("{y}-{m:02}-{d:02}")
        }
        _ => String::new(),
    }
}

fn top_line(items: &[StatItem]) -> String {
    if items.is_empty() {
        "暂无数据".to_string()
    } else {
        items
            .iter()
            .map(|x| format!("{}（{}）", x.label, x.n))
            .collect::<Vec<_>>()
            .join("、")
    }
}

fn rule_answer(question: &str, c: &AskContext) -> String {
    let q: String = question.chars().filter(|ch| !ch.is_whitespace()).collect();
    let span = if c.first_at.is_some() && c.last_at.is_some() {
        format!("{} 到 {}", day_str(c.first_at), day_str(c.last_at))
    } else {
        "暂无时间信息".to_string()
    };
    let any = |pat: &[&str]| pat.iter().any(|p| q.contains(p));
    if any(&["多少", "总共", "几张", "数量", "拍了", "一共"]) {
        return format!(
            "你的相册一共索引了 {} 张照片，拍摄跨度 {}，覆盖 {} 个不同的拍摄日；其中 {} 张带 GPS 坐标。",
            c.total, span, c.active_days, c.with_gps
        );
    }
    if any(&["最常拍", "拍得最多", "什么内容", "什么题材", "场景", "活动"]) {
        let s: Vec<StatItem> = c
            .top_scenes
            .iter()
            .take(3)
            .map(|x| StatItem {
                label: x.label.clone(),
                n: x.n,
            })
            .collect();
        let a: Vec<StatItem> = c
            .top_activities
            .iter()
            .take(3)
            .map(|x| StatItem {
                label: x.label.clone(),
                n: x.n,
            })
            .collect();
        return format!(
            "按识别结果看：最常见的场景是 {}；最常见的活动是 {}。",
            top_line(&s),
            top_line(&a)
        );
    }
    if any(&["去过", "地方", "地点", "城市", "哪里"]) {
        return if !c.places.is_empty() {
            format!(
                "已确认记忆里出现的地点：{}。另有 {} 张照片带 GPS 坐标，可以在足迹地图里看。",
                top_line(&c.places),
                c.with_gps
            )
        } else {
            format!(
                "库统计里还没有确认过的地点。有 {} 张照片带 GPS 坐标，可以去足迹地图看看。",
                c.with_gps
            )
        };
    }
    if any(&["哪一年", "哪年", "年份", "年度"]) {
        return if !c.years.is_empty() {
            let y: Vec<StatItem> = c
                .years
                .iter()
                .take(5)
                .map(|x| StatItem {
                    label: x.label.clone(),
                    n: x.n,
                })
                .collect();
            format!(
                "拍得最多的是 {} 年，共 {} 张。按年份顺序：{}。",
                c.years[0].label,
                c.years[0].n,
                top_line(&y)
            )
        } else {
            "库统计里还没有可用的年份数据。".to_string()
        };
    }
    format!(
        "本地统计只能回答「拍了多少 / 最常拍什么 / 去过哪些地方 / 哪一年最多」这四类。当前库里共 {} 张照片、{} 个拍摄日。想自由提问，请先在「AI 设置 → 模型 API」里配置模型。",
        c.total, c.active_days
    )
}

fn ask_llm(
    llm: &colanas_core::system_settings::LlmSettings,
    question: &str,
    ctx_json: &Value,
) -> Result<String, String> {
    let agent = build_agent(Duration::from_secs(30));
    let system_prompt = format!(
        "你是相册助手。只能依据下面给出的「库统计」回答，不得编造数字，不得编造照片内容。统计里没有的就说没有。回答用中文，简短，不要罗列 JSON。\n\n库统计：\n{}",
        ctx_json
    );
    let payload = json!({
        "model": llm.model,
        "messages": [
            {"role": "system", "content": system_prompt},
            {"role": "user", "content": question},
        ],
        "temperature": 0.3,
        "max_tokens": 600,
    });
    let res = agent
        .post(&chat_url(&llm.base_url))
        .set("content-type", "application/json")
        .set("authorization", &format!("Bearer {}", effective_key(llm)))
        .send_string(&payload.to_string());
    let resp = match res {
        Ok(r) => r,
        Err(ureq::Error::Status(status, resp)) => {
            let body = resp.into_string().unwrap_or_default();
            return Err(format!("HTTP {status} {}", chars_prefix(&body, 160)));
        }
        Err(e) => return Err(e.to_string()),
    };
    let text = resp.into_string().map_err(|e| e.to_string())?;
    let data: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let content = data
        .get("choices")
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .and_then(|m| m.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Err("模型返回空内容".to_string());
    }
    Ok(trimmed.to_string())
}

pub async fn ask(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let question = str_field(&body, "question")
        .unwrap_or_default()
        .trim()
        .chars()
        .take(400)
        .collect::<String>();
    let uid = crate::video::uid_of(&req);
    let ctx = ask_context(&state, &uid).await;
    let llm = read_system_settings(&state.config).llm;
    if !question.is_empty() && llm.enabled && !effective_key(&llm).is_empty() {
        let q_c = question.clone();
        let llm_c = llm.clone();
        let ctx_json = ctx.to_json();
        let answer = tokio::task::spawn_blocking(move || ask_llm(&llm_c, &q_c, &ctx_json))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        return match answer {
            Ok(ans) => json_ok(json!({"mode": "llm", "answer": ans, "reason": ""})),
            Err(err) => json_ok(json!({
                "mode": "rule",
                "answer": rule_answer(&question, &ctx),
                "reason": chars_prefix(&err, 200),
            })),
        };
    }
    let answer = if !question.is_empty() {
        rule_answer(&question, &ctx)
    } else {
        String::new()
    };
    json_ok(json!({"mode": "rule", "answer": answer, "reason": "no_model"}))
}

pub async fn search_hot(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let limit = js_num(body.get("limit")).unwrap_or(6.0) as i64;
    let uid = crate::video::uid_of(&req);
    let items = hot_suggestions(&state, &uid, limit).await;
    json_ok(json!({"items": items}))
}

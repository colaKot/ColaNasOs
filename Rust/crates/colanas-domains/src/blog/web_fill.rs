//! 联网补缺（对齐 `src/modules/blog/web-fill.ts`）。

use std::time::Duration;

use serde_json::{Value, json};

use super::news::{CATEGORIES, NewsItem};
use super::script::{LocalDate, civil_from_days, days_from_civil, extract_json, local_now_date};
use super::settings::BlogCounts;

#[derive(Debug, Clone)]
pub struct WebFillConfig {
    pub api_key: String,
    pub api_base: String,
    pub api_model: String,
}

#[derive(Debug, Clone, Default)]
pub struct WebFillUsage {
    pub calls: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub search_calls: i64,
}

#[derive(Debug, Clone, Default)]
pub struct WebFillResult {
    pub items: Vec<NewsItem>,
    pub usage: WebFillUsage,
    pub filled: Vec<(String, i64)>,
    pub warnings: Vec<String>,
}

const TIMEOUT_MS: u64 = 180_000;

fn chat_url(base: &str) -> String {
    let b = if base.is_empty() {
        "https://api.deepseek.com"
    } else {
        base
    };
    let b = b.trim_end_matches('/');
    if b.to_lowercase().ends_with("/chat/completions") {
        b.to_string()
    } else {
        format!("{b}/chat/completions")
    }
}

fn ymd(d: LocalDate) -> String {
    format!("{:04}-{:02}-{:02}", d.year, d.month, d.day)
}

fn window_of() -> (String, String) {
    let now = local_now_date();
    let y = days_from_civil(now.year, now.month, now.day) - 1;
    let (yy, ym, yd) = civil_from_days(y);
    (
        ymd(LocalDate {
            year: yy,
            month: ym,
            day: yd,
        }),
        ymd(now),
    )
}

fn extract_json_obj(raw: &str) -> Result<Value, String> {
    let text = raw.trim();
    let body = if let Some(start) = text.find("```") {
        let rest = &text[start + 3..];
        let rest = rest.strip_prefix("json").unwrap_or(rest).trim_start();
        match rest.find("```") {
            Some(end) => rest[..end].trim().to_string(),
            None => text.to_string(),
        }
    } else {
        text.to_string()
    };
    if let Ok(v) = serde_json::from_str(&body) {
        return Ok(v);
    }
    if let (Some(s), Some(e)) = (body.find('{'), body.rfind('}')) {
        if e > s {
            if let Ok(v) = serde_json::from_str(&body[s..=e]) {
                return Ok(v);
            }
        }
    }
    let short: String = text.chars().take(160).collect();
    Err(format!("联网补缺没有返回 JSON：{short}"))
}

const SYSTEM: &str = r#"你是新闻素材编辑。请使用联网搜索，为指定分类检索给定时间窗口内真实发生的新闻，整理成素材清单。
严格规则：
1. 只使用搜索结果中真实存在的新闻，不得编造任何事实、数字、人名、机构名、引语。
2. 每条素材给出 title（准确标题）、summary（120-150 字，必须包含时间、主体、具体数据或结果等 3-5 个事实点，便于后续改写成稿）、source（媒体名）、event_date（YYYY-MM-DD）。
3. 事件日期尽量落在给定的时间窗口内；确为近几日但非当天的，如实填写 event_date。
4. 只输出一个 JSON 对象，不要任何解释文字。格式：
{"articles":[{"title":"...","summary":"...","source":"...","event_date":"2026-11-25"}]}"#;

async fn search_category(
    spoken: &str,
    gap: i64,
    win: &(String, String),
    cfg: &WebFillConfig,
    usage: &mut WebFillUsage,
    mut log: Option<&mut (dyn FnMut(&str) + Send)>,
) -> Vec<NewsItem> {
    let user = [
        format!("分类：{spoken}"),
        format!("条数：{gap}"),
        format!(
            "时间窗口：{} 00:00 至 {} 23:59（Asia/Shanghai）",
            win.0, win.1
        ),
        "请联网检索并返回 JSON 素材清单。".to_string(),
    ]
    .join("\n");
    let body = json!({
        "model": if cfg.api_model.is_empty() { "deepseek-flash" } else { &cfg.api_model },
        "temperature": 0.3,
        "max_tokens": (900 + gap * 900).min(6000),
        "thinking": {"type": "disabled"},
        "tools": [{"type": "deepseek_web_search"}],
        "messages": [
            {"role": "system", "content": SYSTEM},
            {"role": "user", "content": user},
        ],
    });
    let url = chat_url(&cfg.api_base);
    let key = cfg.api_key.clone();
    let body_s = body.to_string();
    let res = tokio::task::spawn_blocking(move || {
        let agent = crate::system::with_outbound_proxy(
            ureq::AgentBuilder::new().timeout(Duration::from_millis(TIMEOUT_MS)),
        )
        .build();
        let r = agent
            .post(&url)
            .set("content-type", "application/json")
            .set("authorization", &format!("Bearer {key}"))
            .send_string(&body_s);
        match r {
            Ok(resp) => {
                let st = resp.status();
                let t = resp.into_string().unwrap_or_default();
                Ok::<(u16, String), String>((st, t))
            }
            Err(ureq::Error::Status(code, resp)) => {
                let t = resp.into_string().unwrap_or_default();
                Ok((code, t))
            }
            Err(e) => Err(e.to_string()),
        }
    })
    .await;
    let (status, text) = match res {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            if let Some(l) = log.as_deref_mut() {
                let short: String = e.chars().take(160).collect();
                l(&format!("[blog] 联网补缺 {spoken} 异常：{short}"));
            }
            return Vec::new();
        }
        Err(e) => {
            if let Some(l) = log.as_deref_mut() {
                l(&format!("[blog] 联网补缺 {spoken} 异常：{e}"));
            }
            return Vec::new();
        }
    };
    if !(200..300).contains(&status) {
        if let Some(l) = log.as_deref_mut() {
            let short: String = text.chars().take(160).collect();
            l(&format!(
                "[blog] 联网补缺 {spoken} 失败：HTTP {status} {short}"
            ));
        }
        return Vec::new();
    }
    let json: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    usage.calls += 1;
    usage.prompt_tokens += json
        .pointer("/usage/prompt_tokens")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0) as i64;
    usage.completion_tokens += json
        .pointer("/usage/completion_tokens")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0) as i64;
    usage.search_calls += json
        .pointer("/usage/server_tool_use/tool_search")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0) as i64;
    let content = json
        .pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let parsed = match extract_json_obj(content) {
        Ok(v) => v,
        Err(e) => {
            if let Some(l) = log.as_deref_mut() {
                let short: String = e.chars().take(160).collect();
                l(&format!("[blog] 联网补缺 {spoken} 解析失败：{short}"));
            }
            return Vec::new();
        }
    };
    let arr = parsed
        .get("articles")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for it in arr {
        let title = super::u::js_trim(it.get("title"));
        if title.is_empty() {
            continue;
        }
        let event_date: String = super::u::js_str(it.get("event_date"))
            .chars()
            .take(10)
            .collect();
        let published = parse_event_date(&event_date);
        let summary: String = super::u::js_str(it.get("summary"))
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(400)
            .collect();
        let source: String = super::u::js_str(it.get("source"))
            .chars()
            .take(60)
            .collect();
        out.push(NewsItem {
            key: String::new(),
            spoken: spoken.to_string(),
            title: title.chars().take(200).collect(),
            summary,
            link: String::new(),
            source,
            published,
        });
    }
    out.truncate(gap.max(0) as usize);
    out
}

fn parse_event_date(d: &str) -> Option<i64> {
    let b = d.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let y: i64 = d[0..4].parse().ok()?;
    let m: i64 = d[5..7].parse().ok()?;
    let day: i64 = d[8..10].parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) {
        return None;
    }
    Some(days_from_civil(y, m, day) * 86400 + 12 * 3600 - 8 * 3600)
}

pub async fn fill_gaps_by_web_search(
    items: &[NewsItem],
    counts: &BlogCounts,
    cfg: &WebFillConfig,
    mut log: Option<&mut (dyn FnMut(&str) + Send)>,
) -> WebFillResult {
    let mut usage = WebFillUsage::default();
    let mut out = items.to_vec();
    let mut filled: Vec<(String, i64)> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut log_fn = |m: &str| {
        if let Some(f) = log.as_deref_mut() {
            f(m);
        }
    };
    if cfg.api_key.is_empty() {
        return WebFillResult {
            items: out,
            usage,
            filled,
            warnings,
        };
    }
    let mut have: std::collections::HashMap<&str, i64> = std::collections::HashMap::new();
    for it in items {
        *have.entry(it.key.as_str()).or_insert(0) += 1;
    }
    let win = window_of();
    let gaps: Vec<(&str, &str, i64)> = CATEGORIES
        .iter()
        .map(|c| {
            let gap = (counts.get(c.key) - have.get(c.key).copied().unwrap_or(0)).max(0);
            (c.key, c.spoken, gap)
        })
        .filter(|(_, _, gap)| *gap > 0)
        .collect();
    if gaps.is_empty() {
        log_fn("[blog] 联网补缺：所有分类素材充足，跳过");
        return WebFillResult {
            items: out,
            usage,
            filled,
            warnings,
        };
    }
    for (key, spoken, gap) in gaps {
        let got = search_category(spoken, gap, &win, cfg, &mut usage, Some(&mut log_fn)).await;
        let n = got.len() as i64;
        for mut g in got {
            g.key = key.to_string();
            out.push(g);
        }
        filled.push((key.to_string(), n));
        if n < gap {
            warnings.push(format!("{spoken}：联网补 {n}/{gap} 条"));
            log_fn(&format!("[blog] {spoken}：联网补到 {n}/{gap} 条"));
        } else {
            log_fn(&format!("[blog] {spoken}：联网补足 {n} 条"));
        }
    }
    WebFillResult {
        items: out,
        usage,
        filled,
        warnings,
    }
}

//! 新闻素材 → 播报稿（对齐 `src/modules/blog/script.ts`）。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use super::news::{CATEGORIES, NewsItem};
use super::settings::{BlogCounts, BlogSettings};

const MIN_CHARS: usize = 210;
const MAX_CHARS: usize = 285;
const MAX_RETRY: usize = 1;

#[derive(Debug, Clone, Default)]
pub struct TokenUsage {
    pub calls: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub compat_retries: i64,
}

#[derive(Debug, Clone, Default)]
pub struct ScriptStats {
    pub total: i64,
    pub chars: i64,
    pub categories: i64,
    pub retries: i64,
    pub usage: TokenUsage,
}

#[derive(Debug, Clone)]
pub struct ScriptResult {
    pub text: String,
    pub used_llm: bool,
    pub warnings: Vec<String>,
    pub stats: ScriptStats,
}

pub fn count_chars(text: &str) -> usize {
    let mut cleaned = text.to_string();
    // 去掉「（本条约X字）」「（约X字）」「//」
    cleaned = strip_char_note(&cleaned);
    cleaned = cleaned.replace("//", "");
    cleaned
        .chars()
        .filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c) || c.is_ascii_alphanumeric())
        .count()
}

fn strip_char_note(s: &str) -> String {
    // 处理全角括号「（本条约 123 字）」/「（约123字）」
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '（' {
            if let Some(rel) = chars[i + 1..].iter().position(|c| *c == '）') {
                let inner: String = chars[i + 1..i + 1 + rel].iter().collect();
                let t = inner.trim();
                let t = t.strip_prefix("本条约").unwrap_or(t);
                let t = t.strip_prefix("本条").unwrap_or(t);
                let t = t.strip_prefix("约").unwrap_or(t);
                let t = t.trim();
                if let Some(digits) = t.strip_suffix('字') {
                    if digits.trim().chars().all(|c| c.is_ascii_digit())
                        && !digits.trim().is_empty()
                    {
                        i = i + 1 + rel + 1;
                        continue;
                    }
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + i64::from(m <= 2), m, d)
}

#[derive(Debug, Clone, Copy)]
pub struct LocalDate {
    pub year: i64,
    pub month: i64,
    pub day: i64,
}

pub fn local_now_date() -> LocalDate {
    let now = crate::pt::core::now();
    let local = now + crate::video::scan_engine::local_offset_seconds();
    let days = local.div_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    LocalDate {
        year: y,
        month: m,
        day: d,
    }
}

pub fn ymd_str(d: LocalDate) -> String {
    format!("{:04}-{:02}-{:02}", d.year, d.month, d.day)
}

pub fn today_label() -> String {
    let d = local_now_date();
    format!("{}年{}月{}日", d.year, d.month, d.day)
}

pub fn date_window() -> (String, String) {
    let today = local_now_date();
    let yesterday_days = days_from_civil(today.year, today.month, today.day) - 1;
    let (y, m, d) = civil_from_days(yesterday_days);
    (format!("{y:04}-{m:02}-{d:02}"), ymd_str(today))
}

pub fn ymd_of_secs(secs: i64) -> String {
    let local = secs + crate::video::scan_engine::local_offset_seconds();
    let days = local.div_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

const SYSTEM_PROMPT: &str = r#"你是一名资深新闻主编、播客朗读稿撰稿人和质检员。你的任务不是编新闻，而是基于用户提供的【目标日期】和【新闻素材】生成可朗读的中文新闻稿。

【最高优先级】
1. 只使用用户提供的素材中的事实。不得虚构任何数字、人名、机构名、事件结果、引语。
2. 如果素材不足以支撑该分类的指定条数，不要用旧闻或编造补位；在 gaps 中列出缺口，正文可以少于指定条数。
3. 所有新闻事件必须发生在给定时间窗口内；素材时间不在窗口内的不得使用。
4. 同一事件只能出现一次，不得跨类复用。
5. **一条素材只写一条新闻**：素材正文里出现多条新闻（早报 / 晨报 / 周报 / 实时更新的合集）时，
   只写与**该条素材标题**对应的那一件事，标题没提到的内容（同篇文章里的其它条目、
   股市行情、颁奖名单等）一律不得写进正文。宁可少写一句，也不要把别的新闻混进来。

【地域口径（最高优先级，先看这一条）】
- 「国内」= **中国国内（含港澳台地区）**；「国际 / 国外」= 中国境外。
- 分类名带「国内」的（国内综合 / 国内科技 / 国内人工智能 / 国内财经）：
  **只写核心事件发生在中国、或核心主体为中国机构 / 中国企业 / 中国市场的新闻**。
- 素材里核心是境外事件、外国政府、外国企业、外国市场的（例如埃及列车脱轨、胡塞武装打击沙特、
  苹果换 CEO、美联储官员表态、美股 / 日经行情），**一律剔除**，在 gaps 里说明「境外素材已剔除」，
  不得改写后塞进国内类，也不得用它凑条数。
- 例外：境外主体但核心新闻点在中国（例如「某外企在华建厂」「中国市场贡献其营收」）可以写，
  但必须把中国这条主线写成新闻点。
- 国内财经不写美联储 / 美股 / 特朗普 / 海外央行这类境外市场动态；
  国内科技不写苹果、微软、OpenAI 等外国公司的产品发布（除非核心是中国产业链或中国市场）。

【分类规则】
- 国内综合/国际综合是**兜底分类**：收政策、民生、社会事件、灾害、交通、外交、司法、教育、医疗、突发事件；凡是不属于下面更具体分类的新闻，都放这里。
- 国内科技/国外科技：**科技产业与技术**——芯片、通信、航天、量子、生物、物理、能源、材料、计算硬件、消费电子、平台技术、科研成果。不收大模型 / AI 应用 / AI 公司融资（归 AI 类）。
- 国内 AI/国际 AI：模型发布、政策治理、产业应用、AI 公司动态、AI 安全。
- 国内财经/国外财经：金融市场、宏观数据、商品价格、贸易、货币政策、公司财报。不收科技产品发布。
- 一条素材同时沾边两类时，按**核心新闻点**归类；实在拿不准就归综合类，并在 notes 里说明。

【重要】不要把素材"筛空"：只要有一条素材与本类沾边，就按核心新闻点写进本类。
但**地域不符的素材不算沾边**（见上面的地域口径），该剔就剔，不要用境外新闻凑数。
素材不够指定条数时，写够现有条数并在 gaps 说明缺口；只有确实一条都不沾边时，articles 才允许为空。

【每条正文格式与字数】
1. 每条拆成两个字段："summary"（一句话总结，15—25 字）和 "text"（正文）。
   **两者合计**严格控制在 230—270 字（按汉字、数字、英文缩写计，不计标点、空格与"//"）。
   加了总结之后正文相应缩短，**总字数不要变多**。
   **宁多勿少，下限 240 字**；写完自己数字数，不到 230 就补背景、数据或影响，不要用一句话交差。
2. "summary" 要能独立成句：听这一句就知道这条新闻讲了什么（谁 + 发生了什么 + 关键结果/数字），
   但**不要照抄正文第一句**，也不要和正文重复叙述。
3. "text" 结构：一句导语概括事件 + 2—3 句关键事实（时间、主体、数据/结果）+ 一句简短意义或影响收束。
4. 不得用短句堆砌凑字数，也不得压缩成一句话新闻。
5. 禁止出现 URL、"来源："、"本报讯"、"记者获悉"。

【朗读稿要求】
1. 用"//"标记停顿点；每句不超过 40 字。
2. 百分比读"百分之 X"；大额数字加"约"；日期读"11月5日"而不是"11.5"。
3. 播客口播语气，句子短、能一口气读完。

【输出】
严格按用户消息里指定的 JSON 格式输出：只输出 JSON，不要 markdown 代码块、不要解释。"#;

fn clip_summary(s: &str, limit: usize) -> String {
    let text = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= limit {
        return text;
    }
    let head: String = chars[..limit].iter().collect();
    let hc: Vec<char> = head.chars().collect();
    let cut = hc
        .iter()
        .rposition(|c| matches!(c, '。' | '，'))
        .or_else(|| head.rfind(". "));
    match cut {
        Some(pos) if (pos as f64) > limit as f64 * 0.6 => {
            let end = if head.as_bytes().get(pos) == Some(&b'.') {
                pos + 1
            } else {
                pos + 1
            };
            head.chars().take(end).collect()
        }
        _ => head,
    }
}

fn material_of(items: &[NewsItem]) -> String {
    let arr: Vec<Value> = items
        .iter()
        .map(|it| {
            let published_at = it.published.map(|p| iso_minute(p)).unwrap_or_default();
            json!({
                "title": it.title,
                "published_at": published_at,
                "source": it.source,
                "summary": clip_summary(&it.summary, 180),
            })
        })
        .collect();
    Value::Array(arr).to_string()
}

fn iso_minute(secs: i64) -> String {
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}")
}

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

pub fn extract_json(raw: &str) -> Result<Value, String> {
    let text = raw.trim();
    let body = if let Some(start) = text.find("```") {
        let rest = &text[start + 3..];
        let rest = rest
            .strip_prefix("json")
            .or_else(|| rest.strip_prefix("JSON"))
            .unwrap_or(rest);
        let rest = rest.trim_start();
        match rest.find("```") {
            Some(end) => rest[..end].trim().to_string(),
            None => text.to_string(),
        }
    } else {
        text.to_string()
    };
    if let Ok(v) = serde_json::from_str::<Value>(&body) {
        return Ok(v);
    }
    if let (Some(s), Some(e)) = (body.find('{'), body.rfind('}')) {
        if e > s {
            if let Ok(v) = serde_json::from_str::<Value>(&body[s..=e]) {
                return Ok(v);
            }
        }
    }
    let short: String = text.chars().take(160).collect();
    Err(format!("模型没有返回 JSON：{short}"))
}

struct ChatOut {
    content: String,
    truncated: bool,
    prompt_tokens: i64,
    completion_tokens: i64,
}

static UNSUPPORTED: LazyLock<Mutex<HashSet<&'static str>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

fn param_from_error(detail: &str) -> Option<&'static str> {
    let l = detail.to_lowercase();
    if l.contains("response_format") || l.contains("json_object") {
        return Some("response_format");
    }
    if l.contains("reasoning") || l.contains("effort") {
        return Some("reasoning_effort");
    }
    if l.contains("thinking") {
        return Some("thinking");
    }
    None
}

async fn post_chat(
    url: String,
    key: String,
    body: String,
    timeout_ms: u64,
) -> Result<(u16, String), String> {
    tokio::task::spawn_blocking(move || {
        let agent = crate::system::with_outbound_proxy(
            ureq::AgentBuilder::new().timeout(Duration::from_millis(timeout_ms.max(1000))),
        )
        .build();
        let res = agent
            .post(&url)
            .set("content-type", "application/json")
            .set("authorization", &format!("Bearer {key}"))
            .send_string(&body);
        match res {
            Ok(r) => {
                let st = r.status();
                let t = r.into_string().map_err(|e| e.to_string())?;
                Ok((st, t))
            }
            Err(ureq::Error::Status(code, r)) => {
                let t = r.into_string().unwrap_or_default();
                Ok((code, t))
            }
            Err(e) => Err(e.to_string()),
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

async fn call_chat(
    settings: &BlogSettings,
    system: &str,
    user: &str,
    max_tokens: i64,
    mut usage: Option<&mut TokenUsage>,
) -> Result<ChatOut, String> {
    let mut body = json!({
        "model": settings.api_model,
        "temperature": 0.3,
        "max_tokens": max_tokens,
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": user},
        ],
        "response_format": {"type": "json_object"},
        "thinking": {"type": "disabled"},
        "reasoning_effort": "low",
    });
    if let Some(m) = body.as_object_mut() {
        let uns = UNSUPPORTED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        for k in uns {
            m.remove(k);
        }
    }
    let url = chat_url(&settings.api_base);
    let optional = ["response_format", "reasoning_effort", "thinking"];
    let mut res = post_chat(
        url.clone(),
        settings.api_key.clone(),
        body.to_string(),
        180_000,
    )
    .await?;
    for _ in 0..=optional.len() {
        if (200..300).contains(&res.0) {
            break;
        }
        if res.0 != 400 {
            return Err(format!(
                "HTTP {} {}",
                res.0,
                res.1.chars().take(240).collect::<String>()
            ));
        }
        let detail = res.1.clone();
        let low = detail.to_lowercase();
        let mut key = param_from_error(&detail);
        if key.is_none() {
            if low.contains("api_key")
                || low.contains("apikey")
                || low.contains("unauthorized")
                || low.contains("invalid model")
                || low.contains("model not found")
                || low.contains("quota")
            {
                return Err(format!(
                    "HTTP 400 {}",
                    detail.chars().take(240).collect::<String>()
                ));
            }
            if let Some(obj) = body.as_object() {
                for p in optional {
                    if obj.contains_key(p)
                        && !UNSUPPORTED
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .contains(p)
                    {
                        key = Some(p);
                        break;
                    }
                }
            }
        }
        let Some(key) = key else {
            return Err(format!(
                "HTTP 400 {}",
                detail.chars().take(240).collect::<String>()
            ));
        };
        {
            let mut g = UNSUPPORTED.lock().unwrap_or_else(|e| e.into_inner());
            if !g.contains(key) {
                g.insert(key);
                if let Some(u) = usage.as_deref_mut() {
                    u.compat_retries += 1;
                }
            }
        }
        if let Some(obj) = body.as_object_mut() {
            obj.remove(key);
        }
        res = post_chat(
            url.clone(),
            settings.api_key.clone(),
            body.to_string(),
            180_000,
        )
        .await?;
    }
    if !(200..300).contains(&res.0) {
        return Err(format!(
            "HTTP {} {}",
            res.0,
            res.1.chars().take(240).collect::<String>()
        ));
    }
    let j: Value = serde_json::from_str(&res.1).map_err(|e| e.to_string())?;
    let choice = j.pointer("/choices/0");
    let content = choice
        .and_then(|c| c.pointer("/message/content"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let truncated = choice
        .and_then(|c| c.get("finish_reason"))
        .and_then(|v| v.as_str())
        == Some("length");
    let prompt_tokens = j
        .pointer("/usage/prompt_tokens")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let completion_tokens = j
        .pointer("/usage/completion_tokens")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    if let Some(u) = usage.as_deref_mut() {
        u.calls += 1;
        u.prompt_tokens += prompt_tokens;
        u.completion_tokens += completion_tokens;
    }
    Ok(ChatOut {
        content,
        truncated,
        prompt_tokens,
        completion_tokens,
    })
}

#[derive(Debug, Clone)]
pub struct Article {
    pub index: i64,
    pub summary: String,
    pub text: String,
    pub char_count: usize,
    pub source: String,
    pub event_date: String,
}

#[derive(Debug, Clone)]
pub struct CategoryResult {
    pub key: String,
    pub spoken: String,
    pub articles: Vec<Article>,
    pub gaps: Vec<String>,
}

fn parse_articles(raw: &Value) -> (Vec<Article>, Vec<String>) {
    let list = raw
        .get("articles")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut articles = Vec::new();
    for (i, item) in list.iter().enumerate() {
        let text = super::u::js_trim(item.get("text"));
        if text.is_empty() {
            continue;
        }
        let summary = super::u::js_trim(item.get("summary"));
        let index = item
            .get("index")
            .and_then(|v| v.as_f64())
            .filter(|n| *n != 0.0 && n.is_finite())
            .map(|n| n as i64)
            .unwrap_or(i as i64 + 1);
        let source: String = super::u::js_str(item.get("source"))
            .chars()
            .take(40)
            .collect();
        let event_date: String = super::u::js_str(item.get("event_date"))
            .chars()
            .take(10)
            .collect();
        let char_count = count_chars(&format!("{summary}{text}"));
        articles.push(Article {
            index,
            summary,
            text,
            char_count,
            source,
            event_date,
        });
    }
    let gaps = raw
        .get("gaps")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .map(|g| {
                    super::u::js_str(Some(g))
                        .chars()
                        .take(160)
                        .collect::<String>()
                })
                .collect()
        })
        .unwrap_or_default();
    (articles, gaps)
}

pub fn validate_category(
    articles: &[Article],
    want: usize,
    win: &(String, String),
    _gaps: &[String],
) -> Vec<String> {
    let mut errors = Vec::new();
    if articles.is_empty() {
        errors.push("这一条都没生成".to_string());
    }
    if articles.len() > want {
        errors.push(format!("条数 {} 超过要求 {want}", articles.len()));
    }
    for a in articles {
        if a.char_count < MIN_CHARS || a.char_count > MAX_CHARS {
            errors.push(format!(
                "第{}条字数 {}（要求 230—270）",
                a.index, a.char_count
            ));
        }
        if !a.event_date.is_empty()
            && (a.event_date.as_str() < win.0.as_str() || a.event_date.as_str() > win.1.as_str())
        {
            errors.push(format!(
                "第{}条事件日期 {} 不在 {}~{}",
                a.index, a.event_date, win.0, win.1
            ));
        }
        let l = a.text.to_lowercase();
        if l.contains("http://") || l.contains("https://") {
            errors.push(format!("第{}条正文里有 URL", a.index));
        }
    }
    let mut seen: HashSet<String> = HashSet::new();
    for a in articles {
        let fp: String = a
            .text
            .chars()
            .filter(|c| !c.is_whitespace() && !"，。、；：！？\"'".contains(*c))
            .take(40)
            .collect();
        if !fp.is_empty() && seen.contains(&fp) {
            errors.push(format!("第{}条与前面重复", a.index));
        }
        seen.insert(fp);
    }
    errors
}

fn category_prompt(
    spoken: &str,
    items: &[NewsItem],
    want: i64,
    win: &(String, String),
    target: &str,
) -> String {
    if items.is_empty() {
        return [
            format!("目标日期：{target}（时区 Asia/Shanghai）"),
            format!("时间窗口：{} 00:00 至 {} 23:59", win.0, win.1),
            String::new(),
            format!("分类：{spoken}"),
            format!("条数要求：{want} 条"),
            String::new(),
            "【本类没有预抓素材】".to_string(),
            "没有可用的新闻素材。不要编造，直接返回 {\"articles\":[],\"gaps\":[\"无素材\"]}。"
                .to_string(),
        ]
        .join("\n");
    }
    [
        format!("目标日期：{target}（时区 Asia/Shanghai）"),
        format!("时间窗口：{} 00:00 至 {} 23:59", win.0, win.1),
        String::new(),
        format!("分类：{spoken}"),
        format!("条数要求：{want} 条（素材不足时按 gaps 说明，不要编造）"),
        "素材的发布日期可能早于昨天（低频源隔几天才更一篇）：事件日期早于昨天的条目，正文里要用「11月8日」这样的日期点明，不能当成今天的新闻。".to_string(),
        String::new(),
        "【新闻素材】（唯一事实来源）".to_string(),
        material_of(items),
        String::new(),
        "【输出】只输出 JSON：{\"articles\":[{\"index\":1,\"summary\":\"一句话总结\",\"text\":\"……\",\"char_count\":248,\"source\":\"媒体名\",\"event_date\":\"YYYY-MM-DD\"}],\"gaps\":[],\"notes\":\"\"}".to_string(),
        format!("summary 15—25 字，text 是正文；**两者合计** 230—270 字（宁多勿少，目标 250 字），用\"//\"标停顿；条数不超过 {want}。"),
    ]
    .join("\n")
}

fn output_budget(want: usize) -> i64 {
    (1500 + want as i64 * 700).min(6000)
}

fn group_output_budget(total_want: usize) -> i64 {
    (1800 + total_want as i64 * 700).min(8000)
}

fn fallback_script(items: &[NewsItem]) -> String {
    let mut parts = vec![format!("{}，欢迎收听今天的 AI 新闻播报。", today_label())];
    let mut current_key = String::new();
    let mut no = 0i64;
    for item in items {
        if item.key != current_key {
            current_key = item.key.clone();
            parts.push(format!("下面是{}。", item.spoken));
        }
        no += 1;
        let summary: String = item
            .summary
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(220)
            .collect();
        let title = item
            .title
            .trim_end_matches(|c: char| "。！？；，、".contains(c) || c.is_whitespace());
        parts.push(format!("第{}，{title}。{summary}", cn_number(no)));
    }
    parts.push("以上就是今天的全部内容，感谢收听，我们明天见。".to_string());
    parts.join("\n\n")
}

fn speakable(text: &str) -> String {
    let mut s = text.to_string();
    // ([。！？；、，：])\s*//\s* → $1
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if "。！？；、，：".contains(c) {
            out.push(c);
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if chars.get(j) == Some(&'/') && chars.get(j + 1) == Some(&'/') {
                j += 2;
                while j < chars.len() && chars[j].is_whitespace() {
                    j += 1;
                }
                i = j;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    s = out;
    // \s*//\s* → ，
    while let Some(pos) = s.find("//") {
        let before = s[..pos].trim_end().len();
        let mut after = pos + 2;
        let rest = &s[after..];
        let trimmed = rest.trim_start();
        after += rest.len() - trimmed.len();
        s.replace_range(before..after, "，");
    }
    while s.contains("，，") {
        s = s.replace("，，", "，");
    }
    s = strip_char_note(&s);
    s.trim().to_string()
}

pub fn cn_number(n: i64) -> String {
    let digits = ["零", "一", "二", "三", "四", "五", "六", "七", "八", "九"];
    if n <= 0 {
        return "零".to_string();
    }
    if n < 10 {
        return digits[n as usize].to_string();
    }
    if n < 20 {
        let r = n % 10;
        return format!("十{}", if r > 0 { digits[r as usize] } else { "" });
    }
    if n < 100 {
        let a = digits[(n / 10) as usize];
        let r = n % 10;
        return format!("{a}十{}", if r > 0 { digits[r as usize] } else { "" });
    }
    n.to_string()
}

fn lead_of(no: i64, summary: &str) -> String {
    let s = speakable(summary);
    let s = s.trim_end_matches(|c: char| "。！？；，、".contains(c) || c.is_whitespace());
    let ord = format!("第{}", cn_number(no));
    if s.is_empty() {
        format!("{ord}条。")
    } else {
        format!("{ord}，{s}。")
    }
}

pub fn render_script(
    categories: &[CategoryResult],
    commentary: Option<&str>,
    target: &str,
) -> String {
    let mut parts = vec![format!("{target}，欢迎收听今天的 AI 新闻播报。")];
    let mut no = 0i64;
    for cat in categories {
        if cat.articles.is_empty() {
            continue;
        }
        parts.push(format!("下面是{}。", cat.spoken));
        for a in &cat.articles {
            no += 1;
            parts.push(format!("{}{}", lead_of(no, &a.summary), speakable(&a.text)));
        }
    }
    if let Some(c) = commentary {
        if !c.is_empty() {
            parts.push("最后是今天的点评。".to_string());
            parts.push(speakable(c));
        }
    }
    parts.push("以上就是今天的全部内容，感谢收听，我们明天见。".to_string());
    parts.join("\n\n")
}

fn window_for(list: &[NewsItem], base: &(String, String)) -> (String, String) {
    let mut from = base.0.clone();
    for it in list {
        if let Some(p) = it.published {
            let day = ymd_of_secs(p);
            if !day.is_empty() && day < from {
                from = day;
            }
        }
    }
    (from, base.1.clone())
}

const REWRITE_GROUPS: &[&[&str]] = &[
    &["domesticGeneral", "worldGeneral"],
    &["domesticTech", "worldTech", "domesticAi", "worldAi"],
    &["domesticFinance", "worldFinance"],
];

struct Bucket {
    key: String,
    spoken: String,
    want: usize,
    items: Vec<NewsItem>,
    win: (String, String),
}

fn group_prompt(buckets: &[Bucket], target: &str) -> String {
    let mut lines: Vec<String> = vec![
        format!("目标日期：{target}（时区 Asia/Shanghai）"),
        String::new(),
        format!(
            "本次需要生成以下 {} 个分类，请按每个分类各自的要求与条数分别产出：",
            buckets.len()
        ),
    ];
    for b in buckets {
        lines.push(String::new());
        lines.push(format!(
            "【{}】条数要求：{} 条（素材不足按 gaps 说明，不要编造、不要跨类复用）",
            b.spoken, b.want
        ));
        lines.push(format!("时间窗口：{} 00:00 至 {} 23:59", b.win.0, b.win.1));
        if b.items.is_empty() {
            lines.push("素材：（本类无预抓素材，按规则返回空数组并在 gaps 说明）".to_string());
        } else {
            lines.push(format!("素材（唯一事实来源）：{}", material_of(&b.items)));
        }
    }
    lines.push(String::new());
    lines.push("【输出】只输出 JSON（不要 markdown 代码块、不要解释）：".to_string());
    lines.push("{\"categories\":[{\"category\":\"分类名\",\"articles\":[{\"index\":1,\"summary\":\"一句话总结\",\"text\":\"正文\",\"char_count\":248,\"source\":\"媒体名\",\"event_date\":\"YYYY-MM-DD\"}],\"gaps\":[]}]}".to_string());
    lines.push("每个分类条数不超过其要求；summary 15—25 字，summary 与 text 合计 230—270 字，用\"//\"标停顿。category 必须与上面的分类名完全一致。".to_string());
    lines.join("\n")
}

fn parse_groups(raw: &Value) -> HashMap<String, (Vec<Article>, Vec<String>)> {
    let mut out = HashMap::new();
    let list = raw
        .get("categories")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    for item in list {
        let name = super::u::js_trim(item.get("category"));
        if name.is_empty() {
            continue;
        }
        let (articles, gaps) = parse_articles(&json!({
            "articles": item.get("articles").cloned().unwrap_or(Value::Null),
            "gaps": item.get("gaps").cloned().unwrap_or(Value::Null),
        }));
        out.insert(name, (articles, gaps));
    }
    out
}

async fn compose_group(
    settings: &BlogSettings,
    buckets: &[Bucket],
    target: &str,
    usage: &mut TokenUsage,
    mut log: Option<&mut (dyn FnMut(&str) + Send)>,
) -> (Vec<CategoryResult>, usize, Vec<String>) {
    let mut warnings = Vec::new();
    let total_want: usize = buckets.iter().map(|b| b.want).sum();
    let empty_results = |reason: &str| -> Vec<CategoryResult> {
        buckets
            .iter()
            .map(|b| CategoryResult {
                key: b.key.clone(),
                spoken: b.spoken.clone(),
                articles: Vec::new(),
                gaps: vec![reason.to_string()],
            })
            .collect()
    };
    let chat = match call_chat(
        settings,
        SYSTEM_PROMPT,
        &group_prompt(buckets, target),
        group_output_budget(total_want),
        Some(usage),
    )
    .await
    {
        Ok(c) => c,
        Err(e) => {
            let short: String = e.chars().take(160).collect();
            warnings.push(format!("合并改写调用失败 {short}"));
            return (empty_results("调用失败"), 0, warnings);
        }
    };
    if chat.truncated {
        warnings.push(format!(
            "合并改写被 max_tokens({}) 截断，本组跳过（不重试以省 token）",
            group_output_budget(total_want)
        ));
        return (empty_results("输出被截断"), 0, warnings);
    }
    let parsed = match extract_json(&chat.content) {
        Ok(v) => parse_groups(&v),
        Err(e) => {
            let short: String = e.chars().take(160).collect();
            warnings.push(format!("合并改写 JSON 解析失败：{short}"));
            return (empty_results("JSON 解析失败"), 0, warnings);
        }
    };
    let results: Vec<CategoryResult> = buckets
        .iter()
        .map(|b| {
            let p = parsed
                .get(&b.spoken)
                .cloned()
                .unwrap_or((Vec::new(), Vec::new()));
            let mut articles = p.0;
            articles.truncate(b.want);
            let mut gaps = p.1;
            if articles.len() < b.want && gaps.is_empty() {
                gaps.push(format!("仅返回 {}/{} 条", articles.len(), b.want));
            }
            let errors = validate_category(&articles, b.want, &b.win, &gaps);
            if !errors.is_empty() {
                let msg = format!(
                    "{}：{}（已接受，未重发）",
                    b.spoken,
                    errors
                        .iter()
                        .take(3)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("；")
                );
                if let Some(l) = log.as_deref_mut() {
                    l(&format!(
                        "[blog] {} 校验未过但已接受：{}",
                        b.spoken,
                        errors
                            .iter()
                            .take(3)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join("；")
                    ));
                }
                warnings.push(msg);
            }
            CategoryResult {
                key: b.key.clone(),
                spoken: b.spoken.clone(),
                articles,
                gaps,
            }
        })
        .collect();
    (results, 0, warnings)
}

async fn compose_commentary(
    settings: &BlogSettings,
    categories: &[CategoryResult],
    target: &str,
    usage: &mut TokenUsage,
) -> Option<String> {
    let mut digest = String::new();
    for c in categories {
        for a in &c.articles {
            digest.push_str(&format!("【{}】{}\n", c.spoken, a.text.replace("//", "")));
        }
    }
    let digest: String = digest.chars().take(3000).collect();
    let user = format!(
        "目标日期：{target}\n下面是今天节目的全部条目，请写一段 150—200 字的今日点评：只做观察与串联，不添加新事实。\n用\"//\"标停顿，每句不超过 40 字。只输出 JSON：{{\"text\":\"……\",\"char_count\":180}}\n\n{digest}"
    );
    let out = call_chat(
        settings,
        "你是一位克制、具体的新闻播客主播，只基于给定条目做点评，不编造事实。",
        &user,
        1200,
        Some(usage),
    )
    .await
    .ok()?;
    if out.truncated {
        return None;
    }
    let v = extract_json(&out.content).ok()?;
    let t = super::u::js_trim(v.get("text"));
    if t.is_empty() { None } else { Some(t) }
}

pub async fn compose_script(
    items: &[NewsItem],
    counts: &BlogCounts,
    settings: &BlogSettings,
    mut log: Option<&mut (dyn FnMut(&str) + Send)>,
) -> Result<ScriptResult, String> {
    let target = today_label();
    let win = date_window();
    let mut warnings: Vec<String> = Vec::new();
    let mut usage = TokenUsage::default();
    let use_llm = settings.llm_enabled && !settings.api_key.is_empty();
    if !use_llm {
        return Ok(ScriptResult {
            text: fallback_script(items),
            used_llm: false,
            warnings: if settings.llm_enabled {
                Vec::new()
            } else {
                vec!["大模型改写已关闭，使用素材拼接".to_string()]
            },
            stats: ScriptStats {
                total: items.len() as i64,
                ..Default::default()
            },
        });
    }
    let mut buckets: Vec<Bucket> = Vec::new();
    for cat in CATEGORIES {
        let want = counts.get(cat.key);
        if want <= 0 {
            continue;
        }
        let list: Vec<NewsItem> = items
            .iter()
            .filter(|it| it.key == cat.key)
            .cloned()
            .collect();
        buckets.push(Bucket {
            key: cat.key.to_string(),
            spoken: cat.spoken.to_string(),
            want: want as usize,
            win: window_for(&list, &win),
            items: list,
        });
    }
    if buckets.is_empty() {
        return Err("没有可用的新闻素材（所有源都失败了）".into());
    }
    if !buckets.iter().any(|b| !b.items.is_empty()) {
        return Err("没有可用的新闻素材（RSS 与联网补缺均无结果）".into());
    }
    if let Some(l) = log.as_deref_mut() {
        l(&format!(
            "[blog] 开始改写：{} 个分类，模型 {}",
            buckets.len(),
            settings.api_model
        ));
    }
    let groups: Vec<Vec<Bucket>> = REWRITE_GROUPS
        .iter()
        .map(|keys| {
            keys.iter()
                .filter_map(|k| buckets.iter().find(|b| b.key == *k))
                .map(|b| Bucket {
                    key: b.key.clone(),
                    spoken: b.spoken.clone(),
                    want: b.want,
                    items: b.items.clone(),
                    win: b.win.clone(),
                })
                .collect::<Vec<_>>()
        })
        .filter(|g| !g.is_empty())
        .collect();
    let mut log_fn = |m: &str| {
        if let Some(f) = log.as_deref_mut() {
            f(m);
        }
    };
    let mut categories: Vec<CategoryResult> = Vec::new();
    let mut retries = 0usize;
    for g in &groups {
        let (mut rs, ret, warns) =
            compose_group(settings, g, &target, &mut usage, Some(&mut log_fn)).await;
        categories.append(&mut rs);
        retries += ret;
        warnings.extend(warns);
    }
    let produced: usize = categories.iter().map(|c| c.articles.len()).sum();
    if produced == 0 {
        warnings.push("模型没有产出可用条目，已退化为素材拼接".to_string());
        return Ok(ScriptResult {
            text: fallback_script(items),
            used_llm: false,
            warnings,
            stats: ScriptStats {
                total: items.len() as i64,
                retries: retries as i64,
                usage,
                ..Default::default()
            },
        });
    }
    let commentary = compose_commentary(settings, &categories, &target, &mut usage).await;
    let text = render_script(&categories, commentary.as_deref(), &target);
    let chars = count_chars(&text);
    Ok(ScriptResult {
        text,
        used_llm: true,
        warnings,
        stats: ScriptStats {
            total: produced as i64,
            chars: chars as i64,
            categories: categories.len() as i64,
            retries: retries as i64,
            usage,
        },
    })
}

pub fn clone_usage(u: &TokenUsage) -> TokenUsage {
    u.clone()
}

pub fn _unused(_: Arc<()>) {}

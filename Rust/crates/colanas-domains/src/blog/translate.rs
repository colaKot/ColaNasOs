//! 英文素材本地翻译（对齐 `src/modules/blog/translate.ts`）。

use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

use colanas_http::state::KernelState;
use colanas_llm::paths::resolve_llm_paths;
use colanas_llm::server::{ChatMessage, ChatOptions, LocalLlm, LocalLlmOptions};
use rusqlite::params;
use serde_json::Value;
use sha1::{Digest, Sha1};

use super::news::NewsItem;
use super::script::extract_json;
use super::settings::llm_api_key;

#[derive(Debug, Clone, Default)]
pub struct TranslateStats {
    pub candidates: usize,
    pub translated: usize,
    pub cached: usize,
    pub failed: usize,
    pub ms: u128,
}

static ENGINE: LazyLock<Mutex<Option<Arc<LocalLlm>>>> = LazyLock::new(|| Mutex::new(None));
static UNUSABLE: LazyLock<Mutex<Option<String>>> = LazyLock::new(|| Mutex::new(None));

pub async fn reset_local_llm() {
    let cur = ENGINE.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Ok(mut u) = UNUSABLE.lock() {
        *u = None;
    }
    if let Some(e) = cur {
        e.stop().await;
    }
}

pub fn is_english(text: &str) -> bool {
    let cjk = text
        .chars()
        .filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c))
        .count();
    if cjk >= 4 {
        return false;
    }
    // 连续 3 个以上 ASCII 字母算一个词
    let mut words = 0usize;
    let mut run = 0usize;
    for c in text.chars() {
        if c.is_ascii_alphabetic() {
            run += 1;
        } else {
            if run >= 3 {
                words += 1;
            }
            run = 0;
        }
    }
    if run >= 3 {
        words += 1;
    }
    words >= 2
}

fn hash_of(item: &NewsItem) -> String {
    let src = if item.link.is_empty() {
        &item.title
    } else {
        &item.link
    };
    let mut h = Sha1::new();
    h.update(src.as_bytes());
    hex::encode(h.finalize())[..20].to_string()
}

const SYSTEM: &str =
    "你是新闻翻译，把英文新闻译成简体中文。不增删事实，不解释不评论。只输出 JSON。";

fn user_prompt(item: &NewsItem, strict: bool) -> String {
    let mut lines = vec![
        "把下面这条英文新闻译成中文。".to_string(),
        "标题要**完整逐句译出**，不得概括、不得省略后半句、不得丢掉人名地名与数字。".to_string(),
        "摘要保留全部事实，可裁到 100 字以内；没有摘要就留空。".to_string(),
        format!("TITLE: {}", item.title),
        if !item.summary.is_empty() && item.summary != item.title {
            format!("SUMMARY: {}", item.summary)
        } else {
            "SUMMARY: (无)".to_string()
        },
        String::new(),
    ];
    if strict {
        lines.push(
            "上一次译文里还留着英文，这次**必须全部译成中文**，专有名词音译或保留通行译名。"
                .to_string(),
        );
    }
    lines.push("只输出这个 JSON（不要代码块、不要解释）：{\"title\":\"完整标题译文\",\"summary\":\"摘要译文\"}".to_string());
    lines.join("\n")
}

pub fn local_llm_available(state: &Arc<KernelState>) -> bool {
    let paths = resolve_llm_paths(Some(&state.data_dir.to_string_lossy()));
    paths.bin.is_some()
        && paths.model.is_some()
        && std::env::var("COLANAS_LLM_DISABLED").unwrap_or_default() != "1"
}

fn llm_of(state: &Arc<KernelState>) -> Result<Arc<LocalLlm>, String> {
    let mut g = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(e) = g.as_ref() {
        return Ok(e.clone());
    }
    let data_dir = state.data_dir.to_string_lossy().to_string();
    let paths = resolve_llm_paths(Some(&data_dir));
    let mut miss = Vec::new();
    if paths.bin.is_none() {
        miss.push("llama-server");
    }
    if paths.model.is_none() {
        miss.push("GGUF 模型");
    }
    if !miss.is_empty() {
        return Err(format!(
            "缺少本地翻译模型（{}），执行 npm run mt:model 下载",
            miss.join(" / ")
        ));
    }
    let (Some(bin), Some(model)) = (paths.bin, paths.model) else {
        unreachable!();
    };
    let engine = Arc::new(LocalLlm::new(LocalLlmOptions {
        bin_path: bin,
        model_path: model,
        ngl: None,
        ctx_size: None,
        threads: None,
        idle_ms: None,
        log: Some(Arc::new(|level, msg| {
            tracing::info!(target: "blog_translate", level, "[mt] {msg}");
        })),
    }));
    *g = Some(engine.clone());
    Ok(engine)
}

pub async fn translate_news(
    state: &Arc<KernelState>,
    items: &mut Vec<NewsItem>,
    mut log: Option<&mut (dyn FnMut(&str) + Send)>,
    warm: bool,
) -> TranslateStats {
    let t0 = Instant::now();
    let mut stats = TranslateStats::default();
    let targets: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, it)| is_english(&it.title) || is_english(&it.summary))
        .map(|(i, _)| i)
        .collect();
    stats.candidates = targets.len();
    if targets.is_empty() {
        stats.ms = t0.elapsed().as_millis();
        return stats;
    }
    if !local_llm_available(state) {
        let mut u = UNUSABLE.lock().unwrap_or_else(|e| e.into_inner());
        if u.is_none() {
            *u = Some(
                "未找到 llama-server 或 GGUF 模型，英文素材保持原文（npm run mt:model）"
                    .to_string(),
            );
            if let Some(l) = log.as_deref_mut() {
                l("[blog] 未找到 llama-server 或 GGUF 模型，英文素材保持原文（npm run mt:model）");
            }
        }
        stats.ms = t0.elapsed().as_millis();
        return stats;
    }
    let hashes: Vec<String> = targets.iter().map(|&i| hash_of(&items[i])).collect();
    let mut cache: std::collections::HashMap<String, (String, String)> =
        std::collections::HashMap::new();
    for chunk in hashes.chunks(200) {
        let chunk_v: Vec<String> = chunk.to_vec();
        let rows: Vec<(String, String, String)> = state
            .db
            .read(move |conn| {
                let ph = vec!["?"; chunk_v.len()].join(",");
                let sql = format!(
                    "select hash, title, summary from blog_translations where hash in ({ph})"
                );
                let mut stmt = conn.prepare(&sql)?;
                let mut rs = stmt.query_map(rusqlite::params_from_iter(chunk_v.iter()), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    ))
                })?;
                let mut out = Vec::new();
                while let Some(r) = rs.next() {
                    out.push(r?);
                }
                Ok(out)
            })
            .await
            .unwrap_or_default();
        for (h, t, s) in rows {
            cache.insert(h, (t, s));
        }
    }
    for (idx, &i) in targets.iter().enumerate() {
        if let Some((t, s)) = cache.get(&hashes[idx]) {
            items[i].title = t.clone();
            items[i].summary = s.clone();
            stats.cached += 1;
        }
    }
    let todo: Vec<usize> = targets
        .iter()
        .enumerate()
        .filter(|(idx, i)| {
            let i = **i;
            !cache.contains_key(&hash_of(&items[i])) && !cache.contains_key(&hashes[*idx])
        })
        .map(|(_, &i)| i)
        .collect();
    if todo.is_empty() {
        stats.ms = t0.elapsed().as_millis();
        return stats;
    }
    if !warm {
        let cur = ENGINE.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let stopped = match cur {
            None => true,
            Some(e) => e.is_stopped().await,
        };
        if stopped {
            stats.ms = t0.elapsed().as_millis();
            return stats;
        }
    }
    let llm = match llm_of(state) {
        Ok(l) => l,
        Err(e) => {
            stats.failed += todo.len();
            let mut u = UNUSABLE.lock().unwrap_or_else(|e| e.into_inner());
            if u.is_none() {
                let short: String = e.chars().take(160).collect();
                *u = Some(format!("本地翻译模型不可用：{short}"));
                if let Some(l) = log.as_deref_mut() {
                    l(&format!(
                        "[blog] 本地翻译模型不可用：{short}（英文素材保持原文）"
                    ));
                }
            }
            stats.ms = t0.elapsed().as_millis();
            return stats;
        }
    };
    if let Err(e) = llm.warmup().await {
        stats.failed += todo.len();
        let mut u = UNUSABLE.lock().unwrap_or_else(|e| e.into_inner());
        if u.is_none() {
            let short: String = e.chars().take(160).collect();
            *u = Some(format!("本地翻译模型不可用：{short}"));
            if let Some(l) = log.as_deref_mut() {
                l(&format!(
                    "[blog] 本地翻译模型不可用：{short}（英文素材保持原文）"
                ));
            }
        }
        stats.ms = t0.elapsed().as_millis();
        return stats;
    }
    let model = resolve_llm_paths(Some(&state.data_dir.to_string_lossy()))
        .model
        .map(|p| {
            std::path::Path::new(&p)
                .file_name()
                .map(|x| x.to_string_lossy().to_string())
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let mut results: Vec<Option<(String, String, String, String)>> = Vec::new();
    for &i in &todo {
        let item = items[i].clone();
        let mut hit: Option<(String, String, String)> = None;
        for attempt in 0..2 {
            let msgs = vec![
                ChatMessage::new("system", SYSTEM),
                ChatMessage::new("user", &user_prompt(&item, attempt > 0)),
            ];
            let opts = ChatOptions {
                temperature: Some(0.0),
                max_tokens: Some(400),
                json_object: true,
                timeout_ms: Some(90_000),
            };
            let Ok(res) = llm.chat(msgs, opts).await else {
                continue;
            };
            let Ok(v) = extract_json(&res.content) else {
                continue;
            };
            let title = super::u::js_trim(v.get("title"));
            if title.is_empty() {
                continue;
            }
            let summary = super::u::js_trim(v.get("summary"));
            if is_english(&title) {
                if attempt == 0 {
                    continue;
                }
                break;
            }
            let summary = if !summary.is_empty() && summary != title {
                summary
            } else {
                String::new()
            };
            hit = Some((hash_of(&item), title, summary));
            break;
        }
        results.push(hit.map(|(h, t, s)| (h, t, s, model.clone())));
    }
    let now = super::u::now();
    for (idx, hit) in results.into_iter().enumerate() {
        let Some((hash, title, summary, model)) = hit else {
            stats.failed += 1;
            continue;
        };
        let item_idx = todo[idx];
        items[item_idx].title = title.clone();
        items[item_idx].summary = summary.clone();
        stats.translated += 1;
        let _ = state
            .db
            .write(move |tx| {
                tx.execute(
                    "insert or replace into blog_translations (hash, title, summary, model, created_at)
                     values (?1, ?2, ?3, ?4, ?5)",
                    params![hash, title, summary, model, now],
                )?;
                Ok(())
            })
            .await;
    }
    stats.ms = t0.elapsed().as_millis();
    if let Some(l) = log.as_deref_mut() {
        l(&format!(
            "[blog] 英转中：{} 条新译 / {} 条命中缓存 / {} 条失败，{:.1}s",
            stats.translated,
            stats.cached,
            stats.failed,
            stats.ms as f64 / 1000.0
        ));
    }
    let _ = llm_api_key(&colanas_core::system_settings::read_system_settings(&state.config).llm);
    stats
}

#[cfg(test)]
mod tests {
    use super::is_english;

    #[test]
    fn english_detection_basics() {
        assert!(!is_english("国内科技新闻速递"));
        assert!(is_english("OpenAI releases new model today"));
        assert!(is_english("中文 mixed with one Englishword"));
    }
}

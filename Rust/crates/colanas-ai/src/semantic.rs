//! 语义搜索「查询解析」：中文 → 场景标签（对照 `sidecars/photo-ai/semantic.js`）。
//!
//! 口径：
//! ① 词表 512 条短语（`clip/query_lexicon.json`）配 512 维预计算嵌入（`clip/query_embeds.bin`），
//!    最长短语优先最大匹配，未覆盖的字符进 `unmatched`；
//! ② 权威绑定优先：短语声明 `binding` 且该标签在场景标签空间（`text_embeds.json::labels`）里 → 直接命中；
//!    声明了绑定但目标不在标签空间 → 宁可不给（`via=binding_unavailable`）；
//! ③ 没声明 binding 的氛围词才用嵌入找最近邻，只保留与最近邻差距 ≤0.03 的候选（最多 4 个）；
//! ④ 多个短语命中同一标签按 `1 + 0.35×(hits-1)` 加权。

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::AiError;
use crate::config;

const FALLBACK_SIM_GAP: f64 = 0.03;
const FALLBACK_MAX_TAGS: usize = 4;
const MULTI_HIT_BONUS: f64 = 0.35;

const LEADING_NOISE: &[&str] = &[
    "帮我",
    "请",
    "麻烦",
    "我要",
    "我想",
    "想找",
    "找一下",
    "找找",
    "查找",
    "搜索",
    "搜一下",
    "搜索一下",
    "搜",
    "看看",
    "来点",
    "给我",
    "找",
];
const TRAILING_NOISE: &[&str] = &[
    "的照片",
    "的图片",
    "的相片",
    "照片",
    "图片",
    "相片",
    "图片集",
    "的图",
];

fn is_sep(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            ',' | '，'
                | '、'
                | '。'
                | '.'
                | '!'
                | '！'
                | '?'
                | '？'
                | '/'
                | '|'
                | '+'
                | '&'
                | ';'
                | '；'
                | ':'
                | '：'
                | '-'
                | '_'
                | '（'
                | '）'
                | '('
                | ')'
                | '['
                | ']'
                | '【'
                | '】'
                | '"'
                | '\''
                | '“'
                | '”'
                | '‘'
                | '’'
        )
}

#[derive(Debug, Clone)]
struct Entry {
    key: String,
    binding: String,
}

struct Lexicon {
    entries: Vec<Entry>,
    embeds: Vec<f32>,
    dim: usize,
    /// (key, entry_index)，按 key 的 UTF-16 长度降序（稳定排序）
    by_len: Vec<(String, usize)>,
    labels: Vec<String>,
    label_embeds: Vec<f32>,
}

fn read_f32_le(bytes: &[u8]) -> Vec<f32> {
    {
        let mut out = Vec::with_capacity(bytes.len() / 4);
        let mut i = 0;
        while i + 3 < bytes.len() {
            out.push(f32::from_le_bytes([
                bytes[i],
                bytes[i + 1],
                bytes[i + 2],
                bytes[i + 3],
            ]));
            i += 4;
        }
        out
    }
}

fn clip_dir() -> std::path::PathBuf {
    config::model_root().join("clip")
}

/// `semantic.available()`：四件套资产是否齐全。
pub fn available() -> bool {
    let d = clip_dir();
    [
        "query_lexicon.json",
        "query_embeds.bin",
        "text_embeds.json",
        "text_embeds.bin",
    ]
    .iter()
    .all(|f| d.join(f).is_file())
}

fn lexicon() -> Result<&'static Lexicon, AiError> {
    static LEX: OnceLock<Result<Lexicon, String>> = OnceLock::new();
    let res = LEX.get_or_init(|| {
        if !available() {
            return Err("semantic lexicon not available".to_string());
        }
        let d = clip_dir();
        let qmeta: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(d.join("query_lexicon.json"))
                .map_err(|e| format!("query_lexicon.json: {e}"))?,
        )
        .map_err(|e| format!("query_lexicon.json: {e}"))?;
        let dim = qmeta
            .get("dim")
            .and_then(|v| v.as_f64())
            .filter(|d| *d > 0.0)
            .unwrap_or(512.0) as usize;
        // JS: entries = meta.entries.map(trim key/prompt/binding).filter(e => e.key && e.prompt)
        let entries: Vec<Entry> = qmeta
            .get("entries")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|e| {
                        let key = e
                            .get("key")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        let prompt = e
                            .get("prompt")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        let binding = e
                            .get("binding")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        if key.is_empty() || prompt.is_empty() {
                            None
                        } else {
                            Some(Entry { key, binding })
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let qbin = std::fs::read(d.join("query_embeds.bin"))
            .map_err(|e| format!("query_embeds.bin: {e}"))?;
        let embeds = read_f32_le(&qbin);
        if embeds.len() != entries.len() * dim {
            return Err("query embeds size mismatch".to_string());
        }
        let tmeta: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(d.join("text_embeds.json"))
                .map_err(|e| format!("text_embeds.json: {e}"))?,
        )
        .map_err(|e| format!("text_embeds.json: {e}"))?;
        let tbin = std::fs::read(d.join("text_embeds.bin"))
            .map_err(|e| format!("text_embeds.bin: {e}"))?;
        let labels: Vec<String> = tmeta
            .get("labels")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|s| s.as_str().unwrap_or("").to_string())
                    .collect()
            })
            .unwrap_or_default();
        let label_embeds = read_f32_le(&tbin);
        let tag_dim = tmeta
            .get("dim")
            .and_then(|v| v.as_f64())
            .filter(|d| *d > 0.0)
            .unwrap_or(dim as f64) as usize;
        if label_embeds.len() != labels.len() * tag_dim {
            return Err("tag embeds size mismatch".to_string());
        }
        let mut by_len: Vec<(String, usize)> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| !e.key.is_empty())
            .map(|(i, e)| (e.key.clone(), i))
            .collect();
        by_len.sort_by_key(|x| std::cmp::Reverse(utf16_len(&x.0)));
        Ok(Lexicon {
            entries,
            embeds,
            dim,
            by_len,
            labels,
            label_embeds,
        })
    });
    match res {
        Ok(l) => Ok(l),
        Err(e) => Err(AiError::Model(e.clone())),
    }
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn normalize(text: &str) -> String {
    let s = text.trim();
    if s.is_empty() {
        return String::new();
    }
    // 全角 → 半角、全角空格 → 空格、转小写
    let mapped: String = s
        .chars()
        .map(|ch| {
            let c = ch as u32;
            if (0xFF01..=0xFF5E).contains(&c) {
                char::from_u32(c - 0xFEE0).unwrap_or(ch)
            } else if ch == '\u{3000}' {
                ' '
            } else {
                ch
            }
        })
        .collect();
    let mut out = mapped.to_lowercase();
    loop {
        let mut stripped = false;
        for p in LEADING_NOISE {
            if let Some(rest) = out.strip_prefix(p) {
                out = rest.to_string();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    loop {
        let mut stripped = false;
        for suf in TRAILING_NOISE {
            if let Some(rest) = out.strip_suffix(suf) {
                out = rest.to_string();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    out.trim().to_string()
}

/// 最大匹配：从当前位置取能匹配上的最长短语。
fn segment(q: &str, lex: &Lexicon) -> (Vec<(String, usize)>, Vec<String>) {
    let chars: Vec<char> = q.chars().collect();
    let mut components: Vec<(String, usize)> = Vec::new();
    let mut unmatched: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut gap = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if is_sep(ch) {
            i += 1;
            continue;
        }
        let mut hit: Option<(String, usize, usize)> = None;
        for (key, idx) in &lex.by_len {
            let key_chars: Vec<char> = key.chars().collect();
            if key_chars.len() > chars.len() - i {
                continue;
            }
            if chars[i..i + key_chars.len()] == key_chars[..] {
                hit = Some((key.clone(), *idx, key_chars.len()));
                break;
            }
        }
        if let Some((key, idx, klen)) = hit {
            if seen.insert(key.clone()) {
                components.push((key, idx));
            }
            if !gap.is_empty() {
                unmatched.push(std::mem::take(&mut gap));
            }
            i += klen;
        } else {
            gap.push(ch);
            i += 1;
        }
    }
    if !gap.is_empty() {
        unmatched.push(gap);
    }
    (components, unmatched)
}

fn weight_of(key: &str) -> f64 {
    let len = utf16_len(key) as f64;
    1.0 + (len - 1.0).max(0.0).mul_add(0.2, 0.0).min(0.6)
}

#[derive(Debug, Clone)]
pub struct SemanticComponent {
    pub key: String,
    pub binding: String,
    pub tag: String,
    pub via: String,
}

#[derive(Debug, Clone)]
pub struct SemanticTag {
    pub label: String,
    pub score: f64,
    pub hits: i64,
    pub from: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct SemanticResult {
    pub ok: bool,
    pub normalized: String,
    pub components: Vec<SemanticComponent>,
    pub unmatched: Vec<String>,
    pub tags: Vec<SemanticTag>,
    pub reason: Option<String>,
}

struct Acc {
    label: String,
    score: f64,
    hits: i64,
    weight: f64,
    from: Vec<String>,
}

fn empty_result(normalized: &str, unmatched: Vec<String>, reason: &str) -> SemanticResult {
    SemanticResult {
        ok: false,
        normalized: normalized.to_string(),
        components: Vec::new(),
        unmatched,
        tags: Vec::new(),
        reason: Some(reason.to_string()),
    }
}

/// `semantic.analyze(text, { topTags })`。
pub fn analyze(text: &str, top_tags: Option<usize>) -> Result<SemanticResult, AiError> {
    let lex = lexicon()?;
    let normalized = normalize(text);
    if normalized.is_empty() {
        return Ok(empty_result(&normalized, Vec::new(), "empty"));
    }
    if lex.labels.is_empty() || lex.label_embeds.is_empty() {
        return Ok(empty_result(&normalized, Vec::new(), "tag_table_missing"));
    }

    let mut label_index: HashMap<&str, usize> = HashMap::new();
    for (i, l) in lex.labels.iter().enumerate() {
        if !l.is_empty() {
            label_index.insert(l.as_str(), i);
        }
    }

    let (components, unmatched) = segment(&normalized, lex);
    if components.is_empty() {
        return Ok(empty_result(&normalized, unmatched, "no_component"));
    }

    let mut acc: Vec<Acc> = Vec::new();
    let mut acc_idx: HashMap<String, usize> = HashMap::new();
    let add = |label: &str,
               value: f64,
               from_key: &str,
               weight: f64,
               acc: &mut Vec<Acc>,
               acc_idx: &mut HashMap<String, usize>| {
        if label.is_empty() {
            return;
        }
        let i = match acc_idx.get(label) {
            Some(i) => *i,
            None => {
                acc.push(Acc {
                    label: label.to_string(),
                    score: 0.0,
                    hits: 0,
                    weight: 0.0,
                    from: Vec::new(),
                });
                let i = acc.len() - 1;
                acc_idx.insert(label.to_string(), i);
                i
            }
        };
        let rec = &mut acc[i];
        rec.score += value * weight;
        rec.weight += weight;
        rec.hits += 1;
        if !rec.from.iter().any(|k| k == from_key) {
            rec.from.push(from_key.to_string());
        }
    };

    let mut resolved: Vec<SemanticComponent> = Vec::new();
    for (_, idx) in &components {
        let entry = &lex.entries[*idx];
        let weight = weight_of(&entry.key);
        let bindings: Vec<&str> = entry
            .binding
            .split('|')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        let hit_binding = bindings
            .iter()
            .copied()
            .find(|b| label_index.contains_key(b));
        if let Some(hit) = hit_binding {
            add(hit, 1.0, &entry.key, weight, &mut acc, &mut acc_idx);
            resolved.push(SemanticComponent {
                key: entry.key.clone(),
                binding: entry.binding.clone(),
                tag: hit.to_string(),
                via: "binding".to_string(),
            });
            continue;
        }
        if !bindings.is_empty() {
            resolved.push(SemanticComponent {
                key: entry.key.clone(),
                binding: entry.binding.clone(),
                tag: String::new(),
                via: "binding_unavailable".to_string(),
            });
            continue;
        }
        let qv = &lex.embeds[*idx * lex.dim..(*idx + 1) * lex.dim];
        let mut scored: Vec<(&str, f64)> = Vec::new();
        for (t, label) in lex.labels.iter().enumerate() {
            if label.is_empty() {
                continue;
            }
            let base = t * lex.dim;
            let mut s = 0.0_f64;
            for d in 0..lex.dim {
                if base + d < lex.label_embeds.len() {
                    s += qv[d] as f64 * lex.label_embeds[base + d] as f64;
                }
            }
            scored.push((label.as_str(), s));
        }
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let best = scored.first().map(|x| x.1).unwrap_or(0.0);
        let mut picked = 0usize;
        for (label, sim) in &scored {
            if picked >= FALLBACK_MAX_TAGS {
                break;
            }
            if best - *sim > FALLBACK_SIM_GAP {
                break;
            }
            add(label, *sim, &entry.key, weight, &mut acc, &mut acc_idx);
            picked += 1;
        }
        resolved.push(SemanticComponent {
            key: entry.key.clone(),
            binding: entry.binding.clone(),
            tag: if picked > 0 {
                scored[0].0.to_string()
            } else {
                String::new()
            },
            via: "embedding".to_string(),
        });
    }

    let limit = top_tags.filter(|n| *n > 0).unwrap_or(8).max(1);
    let mut tags: Vec<SemanticTag> = acc
        .iter()
        .map(|rec| SemanticTag {
            label: rec.label.clone(),
            score: (if rec.weight > 0.0 {
                rec.score / rec.weight
            } else {
                0.0
            }) * (1.0 + MULTI_HIT_BONUS * (rec.hits - 1).max(0) as f64),
            hits: rec.hits,
            from: rec.from.clone(),
        })
        .collect();
    tags.sort_by(|a, b| {
        b.hits.cmp(&a.hits).then_with(|| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
    });
    tags.truncate(limit);

    Ok(SemanticResult {
        ok: !tags.is_empty(),
        normalized,
        components: resolved,
        unmatched,
        tags,
        reason: None,
    })
}

//! 照片级向量检索（CLIP 图文同空间，对齐 `photo/ai/photo-vector.ts`）。
use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use colanas_http::state::KernelState;
use serde_json::Value;

use super::config::env_num;
use super::faces::from_buffer;
use super::sidecar::model_root;
use crate::photo::state::not_trashed;
use crate::photo::util::q;

struct VectorAssets {
    dim: usize,
    entries: Vec<(String, String, String)>,
    entry_embeds: Vec<f32>,
    labels: Vec<String>,
    label_embeds: Option<Vec<f32>>,
    label_index: HashMap<String, usize>,
    entry_index: HashMap<String, usize>,
}

fn assets_slot() -> &'static OnceLock<VectorAssets> {
    static ASSETS: OnceLock<VectorAssets> = OnceLock::new();
    &ASSETS
}

fn load_failed() -> &'static AtomicBool {
    static FAILED: AtomicBool = AtomicBool::new(false);
    &FAILED
}

fn read_f32(path: &std::path::Path) -> std::io::Result<Vec<f32>> {
    let bytes = std::fs::read(path)?;
    Ok(from_buffer(&bytes))
}

fn ensure_assets() -> Option<&'static VectorAssets> {
    if let Some(a) = assets_slot().get() {
        return Some(a);
    }
    if load_failed().load(Ordering::SeqCst) {
        return None;
    }
    match load_assets_inner() {
        Ok(a) => {
            let _ = assets_slot().set(a);
            assets_slot().get()
        }
        Err(_) => {
            load_failed().store(true, Ordering::SeqCst);
            None
        }
    }
}

fn load_assets_inner() -> Result<VectorAssets, String> {
    let dir = std::path::Path::new(&model_root()).join("clip");
    let meta_path = dir.join("query_lexicon.json");
    let bin_path = dir.join("query_embeds.bin");
    if !meta_path.is_file() || !bin_path.is_file() {
        return Err("lexicon missing".into());
    }
    let meta_txt = std::fs::read_to_string(&meta_path).map_err(|e| e.to_string())?;
    let meta: Value = serde_json::from_str(&meta_txt).map_err(|e| e.to_string())?;
    let dim = meta
        .get("dim")
        .and_then(|v| v.as_f64())
        .filter(|x| *x > 0.0 && x.is_finite())
        .map(|x| x as usize)
        .unwrap_or(512);
    let mut entries: Vec<(String, String, String)> = Vec::new();
    if let Some(arr) = meta.get("entries").and_then(|v| v.as_array()) {
        for e in arr {
            let get = |k: &str| {
                e.get(k)
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        Value::Null => String::new(),
                        other => other.to_string(),
                    })
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            };
            let key = get("key");
            let prompt = get("prompt");
            let binding = get("binding");
            if !key.is_empty() && !prompt.is_empty() {
                entries.push((key, prompt, binding));
            }
        }
    }
    let entry_embeds = read_f32(&bin_path).map_err(|e| e.to_string())?;
    if entries.is_empty() || entry_embeds.len() != entries.len() * dim {
        return Err("query embeds size mismatch".into());
    }
    let mut labels: Vec<String> = Vec::new();
    let mut label_embeds: Option<Vec<f32>> = None;
    let tag_meta_path = dir.join("text_embeds.json");
    let tag_bin_path = dir.join("text_embeds.bin");
    if tag_meta_path.is_file() && tag_bin_path.is_file() {
        if let Ok(tag_txt) = std::fs::read_to_string(&tag_meta_path) {
            if let Ok(tag_meta) = serde_json::from_str::<Value>(&tag_txt) {
                let tag_dim = tag_meta
                    .get("dim")
                    .and_then(|v| v.as_f64())
                    .filter(|x| *x > 0.0 && x.is_finite())
                    .map(|x| x as usize)
                    .unwrap_or(dim);
                if let Ok(arr) = read_f32(&tag_bin_path) {
                    labels = tag_meta
                        .get("labels")
                        .and_then(|v| v.as_array())
                        .map(|a| {
                            a.iter()
                                .map(|x| match x {
                                    Value::String(s) => s.clone(),
                                    Value::Null => String::new(),
                                    other => other.to_string(),
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    if !labels.is_empty() && arr.len() == labels.len() * tag_dim && tag_dim == dim {
                        label_embeds = Some(arr);
                    }
                }
            }
        }
    }
    let mut label_index = HashMap::new();
    for (i, l) in labels.iter().enumerate() {
        if !l.is_empty() {
            label_index.insert(l.clone(), i);
        }
    }
    let mut entry_index = HashMap::new();
    for (i, e) in entries.iter().enumerate() {
        entry_index.insert(e.0.clone(), i);
    }
    Ok(VectorAssets {
        dim,
        entries,
        entry_embeds,
        labels,
        label_embeds,
        label_index,
        entry_index,
    })
}

pub fn vector_available() -> bool {
    ensure_assets().is_some()
}

pub fn query_vector(keys: &[String], labels: &[String]) -> Option<Vec<f32>> {
    let a = ensure_assets()?;
    let mut out = vec![0f32; a.dim];
    let mut total = 0f64;
    for key in keys {
        let Some(&i) = a.entry_index.get(key) else {
            continue;
        };
        let jlen = key.encode_utf16().count();
        let w = 1.0 + ((jlen as f64 - 1.0).max(0.0) * 0.2).min(0.6);
        let base = i * a.dim;
        for d in 0..a.dim {
            out[d] += a.entry_embeds[base + d] * w as f32;
        }
        total += w;
    }
    if total == 0.0 {
        if let Some(le) = &a.label_embeds {
            for label in labels {
                let Some(&i) = a.label_index.get(label) else {
                    continue;
                };
                let base = i * a.dim;
                for d in 0..a.dim {
                    out[d] += le[base + d];
                }
                total += 1.0;
            }
        }
    }
    if total == 0.0 {
        return None;
    }
    let norm = out
        .iter()
        .map(|x| *x as f64 * *x as f64)
        .sum::<f64>()
        .sqrt();
    let norm = if norm > 0.0 { norm } else { 1.0 };
    for x in out.iter_mut() {
        *x = (*x as f64 / norm) as f32;
    }
    Some(out)
}

fn cosine(a: &[f32], b: &[f32]) -> f64 {
    let mut dot = 0f64;
    let mut na = 0f64;
    let mut nb = 0f64;
    let n = a.len().min(b.len());
    for i in 0..n {
        dot += a[i] as f64 * b[i] as f64;
        na += a[i] as f64 * a[i] as f64;
        nb += b[i] as f64 * b[i] as f64;
    }
    let den = na.sqrt() * nb.sqrt();
    if den == 0.0 { 1.0 } else { dot / den }
}

#[derive(Clone)]
pub struct VectorHit {
    pub id: String,
    pub score: f64,
}

pub struct VectorResult {
    pub hits: Vec<VectorHit>,
    pub truncated: bool,
    pub degraded: bool,
}

pub async fn score_photo_vector(
    state: &KernelState,
    keys: &[String],
    labels: &[String],
    uid: &str,
    limit_in: f64,
    min_score_in: Option<f64>,
) -> VectorResult {
    let Some(qv) = query_vector(keys, labels) else {
        return VectorResult {
            hits: Vec::new(),
            truncated: false,
            degraded: true,
        };
    };
    let limit = if limit_in == 0.0 || !limit_in.is_finite() {
        300.0
    } else {
        limit_in
    }
    .clamp(1.0, 500.0) as usize;
    let min_score = min_score_in.unwrap_or(0.18);
    let scan_limit = {
        let env = env_num("COLANAS_VECTOR_SCAN_LIMIT", 5000.0);
        let raw = if env == 0.0 { 5000.0 } else { env };
        raw.clamp(100.0, 50_000.0) as usize
    };
    let dim = qv.len();
    let uid_c = uid.to_string();
    let rows: Vec<(String, Vec<u8>)> = state
        .db
        .read(move |conn| {
            let sql = format!(
                "select e.photo_id, e.vec from photo_embeddings e
                   join photo_items i on i.id = e.photo_id
                  where e.dim = {dim} and {}
                    and i.library_id in (select id from photo_library_scope where owner_id = {})
                  limit {scan_limit}",
                not_trashed("i", &uid_c),
                q(&uid_c)
            );
            let mut st = conn.prepare(&sql)?;
            let mapped = st.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
            })?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let truncated = rows.len() >= scan_limit;
    let mut hits: Vec<VectorHit> = rows
        .into_iter()
        .map(|(id, bytes)| VectorHit {
            id,
            score: cosine(&qv, &from_buffer(&bytes)),
        })
        .filter(|h| h.score >= min_score)
        .collect();
    hits.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    hits.truncate(limit);
    for h in hits.iter_mut() {
        h.score = format!("{:.3}", h.score).parse::<f64>().unwrap_or(h.score);
    }
    VectorResult {
        hits,
        truncated,
        degraded: false,
    }
}

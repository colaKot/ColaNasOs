//! 生成一期节目（对齐 `src/modules/blog/generate.ts`）。

use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

use colanas_core::json_util::js_number;
use colanas_core::system_settings::read_system_settings;
use colanas_http::state::KernelState;
use colanas_llm::paths::resolve_tts_paths;
use colanas_llm::tts::{ProgressFn, SynthParams, TtsEngine, TtsEngineOptions};
use colanas_llm::voices::{TtsVoice, default_voice_id, list_voices, resolve_voice};
use rusqlite::params;
use serde_json::{Value, json};

use super::news::{NewsItem, RecentNewsItem, drop_repeated_events, fetch_news};
use super::script::{compose_script, local_now_date, today_label};
use super::settings::{
    BlogCounts, BlogSettings, DEFAULT_VOICE, SECONDS_PER_ITEM, clean_voice, llm_api_key,
    normalize_counts, read_settings, settings_json, write_settings,
};
use super::translate::translate_news;
use super::u::{new_id, now};
use super::web_fill::{WebFillConfig, fill_gaps_by_web_search};

static TTS_ENGINE: LazyLock<Mutex<Option<Arc<TtsEngine>>>> = LazyLock::new(|| Mutex::new(None));
static CURRENT: LazyLock<Mutex<Option<String>>> = LazyLock::new(|| Mutex::new(None));

pub fn tts_dir(state: &KernelState) -> PathBuf {
    state.data_dir.join("blog")
}

pub fn user_voices_dir(state: &KernelState) -> String {
    state
        .data_dir
        .join("tts")
        .join("voices")
        .to_string_lossy()
        .to_string()
}

pub fn episode_audio_path(state: &KernelState, id: &str) -> String {
    tts_dir(state)
        .join(format!("{id}.mp3"))
        .to_string_lossy()
        .to_string()
}

fn tmp_wav_path(state: &KernelState, id: &str) -> String {
    tts_dir(state)
        .join("tmp")
        .join(format!("{id}.wav"))
        .to_string_lossy()
        .to_string()
}

pub fn is_generating() -> bool {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

pub fn current_episode_id() -> Option<String> {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn voices_of(state: &KernelState) -> Vec<TtsVoice> {
    let p = resolve_tts_paths();
    list_voices(p.voices_dir.as_deref(), Some(&user_voices_dir(state)))
}

pub fn voice_file_of(state: &KernelState, id: &str) -> Option<(TtsVoice, String)> {
    let p = resolve_tts_paths();
    let want = if id.is_empty() { DEFAULT_VOICE } else { id };
    let user = user_voices_dir(state);
    if let Some(hit) = resolve_voice(p.voices_dir.as_deref(), Some(&user), want) {
        return Some(hit);
    }
    resolve_voice(p.voices_dir.as_deref(), Some(&user), &default_voice_id())
}

pub fn get_tts(state: &KernelState) -> Arc<TtsEngine> {
    let mut g = TTS_ENGINE.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        let p = resolve_tts_paths();
        let data = state.data_dir.to_string_lossy().to_string();
        let engine = Arc::new(TtsEngine::new(TtsEngineOptions {
            bin_path: p.bin.unwrap_or_default(),
            model_path: p.model.unwrap_or_default(),
            mmproj_path: p.mmproj.unwrap_or_default(),
            ffmpeg: p.ffmpeg.unwrap_or_else(|| "ffmpeg".to_string()),
            work_dir: PathBuf::from(&data)
                .join("tts")
                .join("tmp")
                .to_string_lossy()
                .to_string(),
            cache_dir: PathBuf::from(&data)
                .join("tts")
                .to_string_lossy()
                .to_string(),
            ngl: None,
            threads: None,
            chunk_chars: None,
            lang: None,
            log: None,
        }));
        *g = Some(engine);
    }
    let e = g.as_ref().unwrap().clone();
    drop(g);
    e.refresh_paths();
    e
}

pub fn tts_status(state: &KernelState) -> (bool, Option<String>) {
    get_tts(state).status()
}

async fn set_status(state: &Arc<KernelState>, id: &str, patch: Value) -> Result<(), String> {
    let Some(obj) = patch.as_object() else {
        return Ok(());
    };
    if obj.is_empty() {
        return Ok(());
    }
    let allowed = [
        "status",
        "error",
        "finished_at",
        "progress",
        "done_parts",
        "parts",
        "duration_sec",
        "size_bytes",
        "script",
        "item_count",
        "sections_json",
        "headlines_json",
        "news_json",
    ];
    let mut sets: Vec<String> = Vec::new();
    let mut vals: Vec<rusqlite::types::Value> = Vec::new();
    for (k, v) in obj {
        if !allowed.contains(&k.as_str()) {
            continue;
        }
        sets.push(format!("{k} = ?"));
        vals.push(match v {
            Value::Null => rusqlite::types::Value::Null,
            Value::Bool(b) => rusqlite::types::Value::Integer(if *b { 1 } else { 0 }),
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    rusqlite::types::Value::Integer(i)
                } else {
                    rusqlite::types::Value::Real(n.as_f64().unwrap_or(0.0))
                }
            }
            Value::String(s) => rusqlite::types::Value::Text(s.clone()),
            other => rusqlite::types::Value::Text(other.to_string()),
        });
    }
    if sets.is_empty() {
        return Ok(());
    }
    let id_c = id.to_string();
    vals.push(rusqlite::types::Value::Text(id_c));
    let sql = format!("update blog_episodes set {} where id = ?", sets.join(", "));
    state
        .db
        .write(move |tx| {
            tx.execute(&sql, rusqlite::params_from_iter(vals.iter()))?;
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())
}

struct EpisodeRow {
    id: String,
    title: String,
    voice: String,
    speed: f64,
    duration_sec: f64,
    size_bytes: i64,
    item_count: i64,
    parts: i64,
    done_parts: i64,
    status: String,
    error: Option<String>,
    script: String,
    sections_json: String,
    headlines_json: String,
    created_at: i64,
    finished_at: Option<i64>,
    news_json: String,
}

fn parse_str_array(raw: &str) -> Vec<String> {
    let v: Value = serde_json::from_str(raw).unwrap_or(Value::Array(Vec::new()));
    match v {
        Value::Array(arr) => arr
            .into_iter()
            .map(|x| match x {
                Value::String(s) => s,
                other => other.to_string(),
            })
            .collect(),
        _ => Vec::new(),
    }
}

pub fn to_episode(v: &Value) -> Value {
    let s = |k: &str| -> String { v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string() };
    let n = |k: &str| -> f64 { js_number(v.get(k)) };
    json!({
        "id": s("id"),
        "title": s("title"),
        "sourcePath": Value::Null,
        "coverUrl": Value::Null,
        "voice": s("voice"),
        "speed": if n("speed") == 0.0 { 1.0 } else { n("speed") },
        "durationSec": n("duration_sec"),
        "sizeBytes": n("size_bytes") as i64,
        "itemCount": n("item_count") as i64,
        "status": if s("status").is_empty() { "pending".into() } else { s("status") },
        "error": match v.get("error") { Some(Value::String(e)) if !e.is_empty() => json!(e), _ => Value::Null },
        "parts": n("parts") as i64,
        "doneParts": n("done_parts") as i64,
        "sections": parse_str_array(&s("sections_json")),
        "headlines": parse_str_array(&s("headlines_json")),
        "createdAt": n("created_at") as i64,
        "finishedAt": match v.get("finished_at") {
            Some(Value::Null) | None => Value::Null,
            Some(x) => json!(js_number(Some(x)) as i64),
        },
    })
}

fn row_to_json(r: &EpisodeRow) -> Value {
    json!({
        "id": r.id,
        "title": r.title,
        "voice": r.voice,
        "speed": r.speed,
        "duration_sec": r.duration_sec,
        "size_bytes": r.size_bytes,
        "item_count": r.item_count,
        "parts": r.parts,
        "done_parts": r.done_parts,
        "status": r.status,
        "error": r.error,
        "script": r.script,
        "sections_json": r.sections_json,
        "headlines_json": r.headlines_json,
        "created_at": r.created_at,
        "finished_at": r.finished_at,
        "news_json": r.news_json,
    })
}

pub async fn recent_news(state: &Arc<KernelState>, days: i64) -> Vec<RecentNewsItem> {
    let since = now() - days * 86400;
    let rows: Vec<String> = state
        .db
        .read(move |conn| {
            let mut stmt =
                conn.prepare("select news_json from blog_episodes where created_at >= ?1")?;
            let mut rs = stmt.query_map(params![since], |r| {
                Ok(r.get::<_, Option<String>>(0)?.unwrap_or_default())
            })?;
            let mut out = Vec::new();
            while let Some(r) = rs.next() {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let mut out = Vec::new();
    for raw in rows {
        let v: Value = serde_json::from_str(&raw).unwrap_or(Value::Array(Vec::new()));
        let arr = match v {
            Value::Array(a) => a,
            _ => continue,
        };
        for it in arr {
            let Some(obj) = it.as_object() else { continue };
            let title = super::u::js_trim(obj.get("title"));
            if title.is_empty() {
                continue;
            }
            let link = super::u::js_str(obj.get("link"));
            out.push(RecentNewsItem { title, link });
        }
    }
    out
}

pub struct Cfg {
    pub api_key: String,
    pub api_base: String,
    pub api_model: String,
    pub api_provider: String,
    pub llm_enabled: bool,
    pub web_search: bool,
}

async fn read_cfg(state: &Arc<KernelState>) -> Cfg {
    let llm = read_system_settings(&state.config).llm;
    if !llm.api_key.is_empty() {
        return Cfg {
            api_key: llm_api_key(&llm),
            api_base: llm.base_url,
            api_model: llm.model,
            api_provider: llm.provider,
            llm_enabled: llm.enabled,
            web_search: llm.web_search,
        };
    }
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
    let (api_key, api_base, api_model, api_provider) = row.unwrap_or_default();
    Cfg {
        api_key,
        api_base: if api_base.is_empty() {
            if llm.base_url.is_empty() {
                "https://api.deepseek.com".into()
            } else {
                llm.base_url.clone()
            }
        } else {
            api_base
        },
        api_model: if api_model.is_empty() {
            if llm.model.is_empty() {
                "deepseek-flash".into()
            } else {
                llm.model.clone()
            }
        } else {
            api_model
        },
        api_provider: if api_provider.is_empty() {
            llm.provider
        } else {
            api_provider
        },
        llm_enabled: llm.enabled,
        web_search: llm.web_search,
    }
}

fn new_episode_id() -> String {
    new_id(12)
}

pub async fn start_generation(
    state: &Arc<KernelState>,
    counts: BlogCounts,
    voice: String,
    speed: f64,
    trigger: &str,
) -> Result<Value, String> {
    if is_generating() {
        return Err("E_BUSY:已有一期正在生成，请等它结束".into());
    }
    let id = new_episode_id();
    let ts = now();
    let title = format!("{} AI 新闻", today_label());
    let id_c = id.clone();
    let voice_c = voice.clone();
    state
        .db
        .write(move |tx| {
            tx.execute(
                "insert into blog_episodes
                  (id, title, voice, speed, duration_sec, size_bytes, item_count, parts, done_parts,
                   status, error, script, sections_json, headlines_json, created_at, finished_at)
                 values (?1, ?2, ?3, ?4, 0, 0, 0, 0, 0, 'pending', null, '', '[]', '[]', ?5, null)",
                params![id_c, title, voice_c, speed, ts],
            )?;
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())?;
    let busy = {
        let mut cur = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
        if cur.is_some() {
            true
        } else {
            *cur = Some(id.clone());
            false
        }
    };
    if busy {
        let id_c = id.clone();
        let _ = state
            .db
            .write(move |tx| {
                tx.execute("delete from blog_episodes where id = ?1", params![id_c])?;
                Ok(())
            })
            .await;
        return Err("E_BUSY:已有一期正在生成，请等它结束".into());
    }
    let st = state.clone();
    let id_task = id.clone();
    let v = voice.clone();
    let trigger_s = trigger.to_string();
    tokio::spawn(async move {
        run_generation(st, id_task.clone(), counts, v, speed, trigger_s).await;
        let mut cur = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
        if cur.as_deref() == Some(id_task.as_str()) {
            *cur = None;
        }
    });
    Ok(json!({ "id": id, "status": "pending" }))
}

async fn run_generation(
    state: Arc<KernelState>,
    id: String,
    counts: BlogCounts,
    voice: String,
    speed: f64,
    _trigger: String,
) {
    let res: Result<(), String> = async {
        let _ = set_status(&state, &id, json!({"status": "running"})).await;
        let cfg = read_cfg(&state).await;
        let use_llm = !cfg.api_key.is_empty() && cfg.llm_enabled;
        let recent = recent_news(&state, 7).await;
        let mut log = |m: &str| tracing::info!("{m}");
        let (mut items, failed) = fetch_news(
            &state,
            &counts,
            Some(&mut log),
            if use_llm { 3 } else { 1 },
            &recent,
        )
        .await;
        let rss_count = items.len();
        if !items.is_empty() {
            let _ = translate_news(&state, &mut items, Some(&mut log), true).await;
            drop_repeated_events(&mut items, &recent, Some(&mut log));
        }
        let mut fill_usage: Option<(i64, i64, i64, i64)> = None;
        if use_llm && cfg.web_search && !cfg.api_key.is_empty() {
            let fill = fill_gaps_by_web_search(
                &items,
                &counts,
                &WebFillConfig {
                    api_key: cfg.api_key.clone(),
                    api_base: cfg.api_base.clone(),
                    api_model: cfg.api_model.clone(),
                },
                Some(&mut log),
            )
            .await;
            if fill.items.len() != items.len() {
                let mut next = fill.items.clone();
                drop_repeated_events(&mut next, &recent, Some(&mut log));
                items = next;
            }
            if fill.usage.calls > 0 {
                fill_usage = Some((
                    fill.usage.calls,
                    fill.usage.prompt_tokens,
                    fill.usage.completion_tokens,
                    fill.usage.search_calls,
                ));
            }
            let _ = fill.warnings;
        }
        if items.is_empty() {
            let why = if failed.is_empty() {
                "检查网络 / 代理 / 模型配置".to_string()
            } else {
                failed.iter().take(3).cloned().collect::<Vec<_>>().join("；")
            };
            return Err(format!(
                "一条新闻都没抓到（RSS、去重后与联网补缺均无结果）：{why}"
            ));
        }
        let mut settings = BlogSettings::default();
        settings.voice = voice.clone();
        settings.speed = speed;
        settings.counts = counts.clone();
        settings.api_base = cfg.api_base.clone();
        settings.api_model = cfg.api_model.clone();
        settings.api_provider = cfg.api_provider.clone();
        settings.api_key = cfg.api_key.clone();
        settings.llm_enabled = cfg.llm_enabled;
        settings.web_search = cfg.web_search;
        let script = compose_script(&items, &counts, &settings, Some(&mut log)).await?;
        let u = &script.stats.usage;
        let (fc, fp, fcomp, fsearch) = fill_usage.unwrap_or((0, 0, 0, 0));
        let total_calls = u.calls + fc;
        let total_prompt = u.prompt_tokens + fp;
        let total_completion = u.completion_tokens + fcomp;
        if total_calls > 0 {
            let id_c = id.clone();
            let model = settings.api_model.clone();
            let retries = u.compat_retries;
            let ts = now();
            let _ = state
                .db
                .write(move |tx| {
                    tx.execute(
                        "insert or replace into blog_llm_usage
                          (episode_id, model, calls, prompt_tokens, completion_tokens, total_tokens,
                           search_calls, compat_retries, created_at)
                         values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                        params![
                            id_c,
                            model,
                            total_calls,
                            total_prompt,
                            total_completion,
                            total_prompt + total_completion,
                            fsearch,
                            retries,
                            ts
                        ],
                    )?;
                    Ok(())
                })
                .await;
        }
        let mut sections: Vec<String> = Vec::new();
        for it in &items {
            if !sections.contains(&it.spoken) {
                sections.push(it.spoken.clone());
            }
        }
        let headlines: Vec<String> = items.iter().take(12).map(|it| it.title.clone()).collect();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut news: Vec<Value> = Vec::new();
        for it in &items {
            let link = it.link.trim().to_string();
            let title = it.title.trim().to_string();
            let key = if !link.is_empty() { link } else { title };
            if key.is_empty() || seen.contains(&key) {
                continue;
            }
            seen.insert(key);
            news.push(json!({
                "category": it.spoken,
                "title": it.title.chars().take(200).collect::<String>(),
                "link": it.link.chars().take(500).collect::<String>(),
                "source": it.source.chars().take(60).collect::<String>(),
            }));
            if news.len() >= 200 {
                break;
            }
        }
        let item_count = if script.used_llm {
            script.stats.total
        } else {
            items.len() as i64
        };
        let _ = set_status(
            &state,
            &id,
            json!({
                "script": script.text,
                "item_count": item_count,
                "sections_json": Value::Array(sections.into_iter().map(Value::String).collect()).to_string(),
                "headlines_json": Value::Array(headlines.into_iter().map(Value::String).collect()).to_string(),
                "news_json": Value::Array(news).to_string(),
            }),
        )
        .await;
        synthesize_episode(&state, &id, &script.text, &voice, speed).await
    }
    .await;
    if let Err(e) = res {
        let message: String = e.chars().take(500).collect();
        tracing::error!("[blog] 生成失败：{message}");
        let _ = set_status(
            &state,
            &id,
            json!({"status": "failed", "error": message, "finished_at": now()}),
        )
        .await;
    }
}

pub async fn synthesize_episode(
    state: &Arc<KernelState>,
    id: &str,
    text: &str,
    voice: &str,
    speed: f64,
) -> Result<(), String> {
    let mp3 = episode_audio_path(state, id);
    let wav = tmp_wav_path(state, id);
    if let Some(p) = PathBuf::from(&wav).parent() {
        tokio::fs::create_dir_all(p)
            .await
            .map_err(|e| e.to_string())?;
    }
    if let Some(p) = PathBuf::from(&mp3).parent() {
        tokio::fs::create_dir_all(p)
            .await
            .map_err(|e| e.to_string())?;
    }
    let tts = get_tts(state);
    let (available, reason) = tts.status();
    if !available {
        return Err(format!(
            "语音合成不可用：{}",
            reason.unwrap_or_else(|| "缺少模型".into())
        ));
    }
    let state_c = state.clone();
    let voice_c = voice.to_string();
    let Some((picked, file)) =
        tokio::task::spawn_blocking(move || voice_file_of(&state_c, &voice_c))
            .await
            .unwrap_or(None)
    else {
        return Err("没有可用的参考音色（vendor/voices 下至少要有一个 wav）".into());
    };
    if picked.id != voice {
        tracing::warn!("[blog] 音色 {voice} 不存在，退回 {}", picked.id);
    }
    let state_cb = state.clone();
    let id_cb = id.to_string();
    let on_progress: ProgressFn = Arc::new(move |done, total| {
        let st = state_cb.clone();
        let id_c = id_cb.clone();
        tokio::spawn(async move {
            let _ = set_status(
                &st,
                &id_c,
                json!({"done_parts": done as i64, "parts": total as i64}),
            )
            .await;
        });
    });
    let result = tts
        .synth(SynthParams {
            text: text.to_string(),
            voice_path: file,
            speed,
            wav: wav.clone(),
            mp3: Some(mp3.clone()),
            mp3_bitrate: Some("q2".into()),
            on_progress: Some(on_progress),
        })
        .await?;
    let final_bytes = if result.mp3.is_some() {
        result.mp3_bytes
    } else {
        result.wav_bytes
    };
    let chars_per_sec = if result.duration_sec > 0.0 {
        (result.han as f64 / result.duration_sec) * speed
    } else {
        0.0
    };
    if chars_per_sec > 6.0 {
        tracing::warn!(
            "[blog] 第 {id} 期语速异常：{:.1} 汉字/秒（正常约 4.5），可能有分块被 TTS 截断",
            chars_per_sec
        );
    }
    let _ = set_status(
        state,
        id,
        json!({
            "status": "done",
            "duration_sec": result.duration_sec,
            "size_bytes": final_bytes,
            "parts": result.parts as i64,
            "done_parts": result.parts as i64,
            "finished_at": now(),
        }),
    )
    .await;
    if result.mp3.is_some() {
        let _ = tokio::fs::remove_file(&wav).await;
    }
    tracing::info!(
        "[blog] 第 {id} 期完成：{:.1}s / {final_bytes} bytes",
        result.duration_sec
    );
    Ok(())
}

pub async fn resynthesize(state: &Arc<KernelState>, id: &str) -> Result<Value, String> {
    if is_generating() {
        return Err("E_BUSY:已有一期正在生成，请等它结束".into());
    }
    let id_c = id.to_string();
    let row: Option<(String, f64, String)> = state
        .db
        .read(move |conn| {
            let mut stmt =
                conn.prepare("select script, speed, voice from blog_episodes where id = ?1")?;
            let mut rs = stmt.query_map(params![id_c], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<f64>>(1)?.unwrap_or(1.0),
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
    let Some((script, speed, raw_voice)) = row else {
        return Err("E_NOT_FOUND:找不到这一期节目".into());
    };
    if script.trim().is_empty() {
        return Err("E_NO_SCRIPT:这一期还没有稿件，无法重合成（请重新生成一期）".into());
    }
    let voice = clean_voice(Some(&Value::String(raw_voice)));
    let speed = if speed == 0.0 { 1.0 } else { speed };
    {
        let mut cur = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
        if cur.is_some() {
            return Err("E_BUSY:已有一期正在生成，请等它结束".into());
        }
        *cur = Some(id.to_string());
    }
    let _ = set_status(
        state,
        id,
        json!({
            "status": "running",
            "error": Value::Null,
            "finished_at": Value::Null,
            "done_parts": 0,
            "size_bytes": 0,
            "duration_sec": 0,
        }),
    )
    .await;
    let st = state.clone();
    let id_task = id.to_string();
    tokio::spawn(async move {
        if let Err(e) = synthesize_episode(&st, &id_task, &script, &voice, speed).await {
            let message: String = e.chars().take(500).collect();
            tracing::error!("[blog] 重合成失败：{message}");
            let _ = set_status(
                &st,
                &id_task,
                json!({"status": "failed", "error": message, "finished_at": now()}),
            )
            .await;
        }
        let mut cur = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
        if cur.as_deref() == Some(id_task.as_str()) {
            *cur = None;
        }
    });
    Ok(json!({ "id": id, "status": "pending"}))
}

pub async fn stop_tts() {
    let cur = TTS_ENGINE.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(e) = cur {
        e.stop().await;
    }
}

pub async fn audio_file_of(state: &Arc<KernelState>, id: &str) -> Option<String> {
    let st = state.clone();
    let id_c = id.to_string();
    tokio::task::spawn_blocking(move || {
        let mp3 = episode_audio_path(&st, &id_c);
        if std::path::Path::new(&mp3).exists() {
            return Some(mp3);
        }
        let wav = tts_dir(&st).join(format!("{id_c}.wav"));
        if wav.exists() {
            return Some(wav.to_string_lossy().to_string());
        }
        let tmp = tts_dir(&st).join("tmp").join(format!("{id_c}.wav"));
        if tmp.exists() {
            return Some(tmp.to_string_lossy().to_string());
        }
        None
    })
    .await
    .unwrap_or(None)
}

pub async fn load_episode_json(state: &Arc<KernelState>, id: &str) -> Option<Value> {
    let id_c = id.to_string();
    let row: Option<EpisodeRow> = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select id, title, voice, speed, duration_sec, size_bytes, item_count, parts, done_parts,
                        status, error, script, sections_json, headlines_json, created_at, finished_at, news_json
                   from blog_episodes where id = ?1",
            )?;
            let mut rs = stmt.query_map(params![id_c], |r| {
                Ok(EpisodeRow {
                    id: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    title: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    voice: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    speed: r.get::<_, Option<f64>>(3)?.unwrap_or(1.0),
                    duration_sec: r.get::<_, Option<f64>>(4)?.unwrap_or(0.0),
                    size_bytes: r.get::<_, Option<i64>>(5)?.unwrap_or(0),
                    item_count: r.get::<_, Option<i64>>(6)?.unwrap_or(0),
                    parts: r.get::<_, Option<i64>>(7)?.unwrap_or(0),
                    done_parts: r.get::<_, Option<i64>>(8)?.unwrap_or(0),
                    status: r.get::<_, Option<String>>(9)?.unwrap_or_else(|| "pending".into()),
                    error: r.get(10)?,
                    script: r.get::<_, Option<String>>(11)?.unwrap_or_default(),
                    sections_json: r.get::<_, Option<String>>(12)?.unwrap_or_else(|| "[]".into()),
                    headlines_json: r.get::<_, Option<String>>(13)?.unwrap_or_else(|| "[]".into()),
                    created_at: r.get::<_, Option<i64>>(14)?.unwrap_or(0),
                    finished_at: r.get(15)?,
                    news_json: r.get::<_, Option<String>>(16)?.unwrap_or_else(|| "[]".into()),
                })
            })?;
            match rs.next() {
                Some(r) => Ok(Some(r?)),
                None => Ok(None),
            }
        })
        .await
        .ok()
        .flatten();
    row.map(|r| row_to_json(&r))
}

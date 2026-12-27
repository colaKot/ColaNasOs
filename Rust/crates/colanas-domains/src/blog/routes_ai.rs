//! AI 新闻 / TTS / 节目路由（对齐 `src/modules/blog/index.ts` 的 23 条）。

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::response::Response;
use base64::Engine;
use colanas_core::auth::sign_token;
use colanas_core::error::ApiError;
use colanas_core::json_util::js_number;
use colanas_http::body_json;
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use colanas_llm::download::{mt_cancel, mt_start, mt_status, tts_cancel, tts_start, tts_status};
use colanas_llm::tts::SynthParams;
use colanas_llm::voices::{MAX_VOICE_BYTES, remove_user_voice, save_user_voice, voice_json};
use rusqlite::params;
use serde_json::{Map, Value, json};

use super::generate::{
    audio_file_of, current_episode_id, get_tts, load_episode_json, resynthesize, start_generation,
    to_episode, tts_dir, tts_status as engine_status, user_voices_dir, voice_file_of, voices_of,
};
use super::local::{MEDIA_TOKEN_TTL, stream_abs_file};
use super::news::{fetch_news, news_item_to_json};
use super::settings::{
    DEFAULT_VOICE, clean_voice, normalize_counts, normalize_settings, read_settings, settings_json,
    settings_to_raw, write_settings,
};
use super::translate::translate_news;
use super::u::log_msg;
use super::u::{js_str, js_trim, new_id, now};

const PREVIEW_TEXT: &str = "今天天气很不错，我们一起出去野餐。";

fn q_str(q: &Map<String, Value>, key: &str) -> String {
    js_trim(q.get(key))
}

async fn settings_response(state: &Arc<KernelState>) -> Value {
    let s = read_settings(state).await;
    let (available, reason) = engine_status(state);
    settings_json(&s, available, reason)
}

pub async fn tts_model_status(State(_state): State<Arc<KernelState>>) -> Response {
    json_ok(tts_status())
}
pub async fn tts_model_download(State(_state): State<Arc<KernelState>>) -> Response {
    json_ok(tts_start())
}
pub async fn tts_model_cancel(State(_state): State<Arc<KernelState>>) -> Response {
    json_ok(tts_cancel())
}
pub async fn mt_model_status(State(_state): State<Arc<KernelState>>) -> Response {
    json_ok(mt_status())
}
pub async fn mt_model_download(State(_state): State<Arc<KernelState>>) -> Response {
    json_ok(mt_start())
}
pub async fn mt_model_cancel(State(_state): State<Arc<KernelState>>) -> Response {
    json_ok(mt_cancel())
}

pub async fn settings_get(State(state): State<Arc<KernelState>>) -> Response {
    json_ok(settings_response(&state).await)
}

pub async fn settings_post(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let cur = read_settings(&state).await;
    let mut raw = settings_to_raw(&cur);
    let mut merged_counts = cur.counts.to_json();
    if let Some(obj) = body.as_object() {
        for (k, v) in obj {
            if k == "counts" {
                if let (Some(c), Some(ac)) = (merged_counts.as_object_mut(), v.as_object()) {
                    for (ck, cv) in ac {
                        c.insert(ck.clone(), cv.clone());
                    }
                }
            } else {
                raw.insert(k.clone(), v.clone());
            }
        }
    }
    raw.insert("counts".into(), merged_counts);
    let next = normalize_settings(&raw);
    if next.voice != cur.voice || next.speed != cur.speed {
        log_msg(&format!(
            "[blog] 设置已更新：{} @ {}x",
            next.voice, next.speed
        ));
    }
    write_settings(&state, &next).await;
    json_ok(settings_response(&state).await)
}

pub async fn voices_list(State(state): State<Arc<KernelState>>) -> Response {
    let items: Vec<Value> = voices_of(&state)
        .into_iter()
        .map(|v| {
            json!({
                "id": v.id,
                "gender": v.gender,
                "builtin": v.builtin,
                "label": v.label,
            })
        })
        .collect();
    json_ok(json!({ "items": items, "defaultVoice": DEFAULT_VOICE }))
}

pub async fn voice_upload(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let raw = js_str(body.get("data"));
    if raw.is_empty() {
        return error_response(&ApiError::bad_request("data 不能为空"), &rid);
    }
    let payload = match raw.find(',') {
        Some(idx) if raw.starts_with("data:") => &raw[idx + 1..],
        _ => raw.as_str(),
    };
    let clean: String = payload.chars().filter(|c| !c.is_whitespace()).collect();
    let buf = base64::engine::general_purpose::STANDARD
        .decode(&clean)
        .or_else(|_| {
            base64::engine::general_purpose::STANDARD_NO_PAD.decode(clean.trim_end_matches('='))
        })
        .unwrap_or_default();
    if buf.is_empty() {
        return error_response(&ApiError::bad_request("base64 解不出来"), &rid);
    }
    if buf.len() > MAX_VOICE_BYTES {
        return error_response(
            &ApiError::bad_request(format!(
                "参考音太大（上限 {}MB）",
                MAX_VOICE_BYTES / 1024 / 1024
            )),
            &rid,
        );
    }
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let dir = state.data_dir.join("tts");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    let tmp = dir.join(format!("upload-{ms}.wav"));
    if let Err(e) = std::fs::write(&tmp, &buf) {
        return error_response(&ApiError::internal(e.to_string()), &rid);
    }
    let paths = colanas_llm::paths::resolve_tts_paths();
    let ffmpeg = paths.ffmpeg.unwrap_or_else(|| "ffmpeg".to_string());
    let user_dir = user_voices_dir(&state);
    let name_body = js_str(body.get("name"));
    let name = if !name_body.is_empty() {
        name_body
    } else {
        format!("voice_{ms}")
    };
    let res = save_user_voice(&ffmpeg, &user_dir, &name, &tmp.to_string_lossy());
    let _ = std::fs::remove_file(&tmp);
    match res {
        Ok(voice) => json_ok(json!({ "ok": true, "voice": voice_json(&voice) })),
        Err(e) => error_response(&ApiError::bad_request(e), &rid),
    }
}

pub async fn voice_remove(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let body = body_json(&req);
    let id = js_str(body.get("id"));
    remove_user_voice(&user_voices_dir(&state), &id);
    json_ok(json!({ "ok": true }))
}

pub async fn warmup(State(state): State<Arc<KernelState>>) -> Response {
    let (available, reason) = engine_status(&state);
    if !available {
        return json_ok(json!({
            "ready": false,
            "available": false,
            "reason": reason,
        }));
    }
    let picked = voice_file_of(&state, DEFAULT_VOICE);
    let ready = match picked {
        Some((_, file)) => get_tts(&state).warmup(Some(&file)).await,
        None => false,
    };
    json_ok(json!({ "ready": ready, "available": true, "reason": Value::Null }))
}

pub async fn preview(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let settings = read_settings(&state).await;
    let wanted = match body.get("voice") {
        Some(v) if !v.is_null() => clean_voice(Some(v)),
        _ => clean_voice(Some(&Value::String(settings.voice.clone()))),
    };
    let Some((picked, file)) = voice_file_of(&state, &wanted) else {
        return error_response(
            &ApiError::code(
                colanas_core::error::ErrorCode::Unavailable,
                "没有可用的参考音色（vendor/voices 下至少要有一个 wav）",
            ),
            &rid,
        );
    };
    let voice = picked.id.clone();
    let dir = tts_dir(&state).join("preview");
    let mp3 = dir.join(format!("{voice}.mp3"));
    let wav = dir.join(format!("{voice}.wav"));
    let mut cached = mp3.exists();
    if !cached {
        let (available, reason) = engine_status(&state);
        if !available {
            return error_response(
                &ApiError::code(
                    colanas_core::error::ErrorCode::Unavailable,
                    format!(
                        "语音合成不可用：{}",
                        reason.unwrap_or_else(|| "缺少模型".into())
                    ),
                ),
                &rid,
            );
        }
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return error_response(
                &ApiError::code(
                    colanas_core::error::ErrorCode::Unavailable,
                    format!("试听合成失败：{e}"),
                ),
                &rid,
            );
        }
        let res = get_tts(&state)
            .synth(SynthParams {
                text: PREVIEW_TEXT.to_string(),
                voice_path: file,
                speed: 1.0,
                wav: wav.to_string_lossy().to_string(),
                mp3: Some(mp3.to_string_lossy().to_string()),
                mp3_bitrate: Some("q2".into()),
                on_progress: None,
            })
            .await;
        match res {
            Ok(r) => {
                cached = r.mp3.is_some();
                if r.mp3.is_some() {
                    let _ = std::fs::remove_file(&wav);
                }
            }
            Err(e) => {
                let short: String = e.chars().take(300).collect();
                return error_response(
                    &ApiError::code(
                        colanas_core::error::ErrorCode::Unavailable,
                        format!("试听合成失败：{short}"),
                    ),
                    &rid,
                );
            }
        }
    }
    let token = sign_token(
        "blog-preview",
        &["blog:read".to_string()],
        &state.secret,
        Some(MEDIA_TOKEN_TTL),
    );
    let enc = crate::music::net::encode_uri_component;
    let url = format!(
        "/api/v1/blog/preview/audio?voice={}&token={}",
        enc(&voice),
        enc(&token)
    );
    json_ok(json!({
        "url": url,
        "expiresInSec": MEDIA_TOKEN_TTL,
        "cached": cached,
    }))
}

pub async fn preview_audio(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let voice = clean_voice(q.get("voice"));
    if !voices_of(&state).iter().any(|v| v.id == voice) {
        return error_response(&ApiError::not_found("unknown voice"), &rid);
    }
    let dir = tts_dir(&state).join("preview");
    let candidates = [
        dir.join(format!("{voice}.mp3")),
        dir.join(format!("{voice}.wav")),
    ];
    let Some(file) = candidates.iter().find(|p| p.exists()) else {
        return error_response(&ApiError::not_found("preview not generated"), &rid);
    };
    stream_abs_file(req.headers(), &file.to_string_lossy(), 0, Some(true), &rid).await
}

pub async fn generate(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let s = read_settings(&state).await;
    let (available, reason) = engine_status(&state);
    if !available {
        return error_response(
            &ApiError::code(
                colanas_core::error::ErrorCode::Unavailable,
                format!(
                    "语音合成不可用：{}",
                    reason.unwrap_or_else(|| "缺少模型".into())
                ),
            ),
            &rid,
        );
    }
    let counts = match body.get("counts") {
        Some(v) if !v.is_null() => normalize_counts(Some(v)),
        _ => s.counts.clone(),
    };
    let voice = match body.get("voice") {
        Some(v) if !v.is_null() => clean_voice(Some(v)),
        _ => s.voice.clone(),
    };
    let speed_raw = match body.get("speed") {
        Some(v) if !v.is_null() => js_number(Some(v)),
        _ => s.speed,
    };
    let speed = if speed_raw.is_finite() {
        speed_raw.clamp(0.5, 2.0)
    } else {
        s.speed
    };
    match start_generation(&state, counts, voice, speed, "manual").await {
        Ok(v) => json_ok(v),
        Err(e) => {
            if let Some(msg) = e.strip_prefix("E_BUSY:") {
                return error_response(
                    &ApiError::code(colanas_core::error::ErrorCode::Conflict, msg),
                    &rid,
                );
            }
            error_response(&ApiError::internal(e), &rid)
        }
    }
}

pub async fn resynth(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = js_str(body.get("id")).trim().to_string();
    if id.is_empty() {
        return error_response(&ApiError::bad_request("缺少 episode id"), &rid);
    }
    let (available, reason) = engine_status(&state);
    if !available {
        return error_response(
            &ApiError::code(
                colanas_core::error::ErrorCode::Unavailable,
                format!(
                    "语音合成不可用：{}",
                    reason.unwrap_or_else(|| "缺少模型".into())
                ),
            ),
            &rid,
        );
    }
    match resynthesize(&state, &id).await {
        Ok(v) => json_ok(v),
        Err(e) => {
            if let Some(msg) = e.strip_prefix("E_BUSY:") {
                return error_response(
                    &ApiError::code(colanas_core::error::ErrorCode::Conflict, msg),
                    &rid,
                );
            }
            if let Some(msg) = e.strip_prefix("E_NOT_FOUND:") {
                return error_response(&ApiError::not_found(msg), &rid);
            }
            if let Some(msg) = e.strip_prefix("E_NO_SCRIPT:") {
                return error_response(&ApiError::bad_request(msg), &rid);
            }
            error_response(&ApiError::internal(e), &rid)
        }
    }
}

pub async fn status(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let id = q_str(&q, "id");
    let Some(row) = (if id.is_empty() {
        None
    } else {
        load_episode_json(&state, &id).await
    }) else {
        return error_response(&ApiError::not_found("episode not found"), &rid);
    };
    let n = |k: &str| js_number(row.get(k)) as i64;
    let err = match row.get("error") {
        Some(Value::String(s)) if !s.is_empty() => json!(s),
        _ => Value::Null,
    };
    json_ok(json!({
        "id": js_str(row.get("id")),
        "status": js_str(row.get("status")),
        "parts": n("parts"),
        "doneParts": n("done_parts"),
        "error": err,
        "message": "",
    }))
}

pub async fn episodes(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let q = parse_query(req.uri().query());
    let num_or = |v: Option<&Value>, fallback: f64| -> f64 {
        let n = js_number(v);
        if !n.is_finite() || n == 0.0 {
            fallback
        } else {
            n
        }
    };
    let limit = num_or(q.get("limit"), 60.0).clamp(1.0, 200.0) as i64;
    let offset = num_or(q.get("offset"), 0.0).trunc().clamp(0.0, 1_000_000.0) as i64;
    let (total, rows): (i64, Vec<Value>) = state
        .db
        .read(move |conn| {
            let n: i64 = conn.query_row("select count(*) from blog_episodes", [], |r| r.get(0))?;
            let mut stmt = conn.prepare(
                "select id, title, voice, speed, duration_sec, size_bytes, item_count, parts, done_parts,
                        status, error, script, sections_json, headlines_json, created_at, finished_at, news_json
                   from blog_episodes
                  order by created_at desc, id desc
                  limit ?1 offset ?2",
            )?;
            let mut rs = stmt.query_map(params![limit, offset], |r| {
                let id: String = r.get::<_, Option<String>>(0)?.unwrap_or_default();
                let title: String = r.get::<_, Option<String>>(1)?.unwrap_or_default();
                let voice: String = r.get::<_, Option<String>>(2)?.unwrap_or_default();
                let speed: f64 = r.get::<_, Option<f64>>(3)?.unwrap_or(1.0);
                let duration: f64 = r.get::<_, Option<f64>>(4)?.unwrap_or(0.0);
                let size: i64 = r.get::<_, Option<i64>>(5)?.unwrap_or(0);
                let item_count: i64 = r.get::<_, Option<i64>>(6)?.unwrap_or(0);
                let parts: i64 = r.get::<_, Option<i64>>(7)?.unwrap_or(0);
                let done_parts: i64 = r.get::<_, Option<i64>>(8)?.unwrap_or(0);
                let status: String = r.get::<_, Option<String>>(9)?.unwrap_or_default();
                let error: Option<String> = r.get(10)?;
                let _script: String = r.get::<_, Option<String>>(11)?.unwrap_or_default();
                let sections_json: String = r.get::<_, Option<String>>(12)?.unwrap_or_default();
                let headlines_json: String = r.get::<_, Option<String>>(13)?.unwrap_or_default();
                let created_at: i64 = r.get::<_, Option<i64>>(14)?.unwrap_or(0);
                let finished_at: Option<i64> = r.get(15)?;
                Ok(json!({
                    "id": id, "title": title, "voice": voice, "speed": speed,
                    "duration_sec": duration, "size_bytes": size, "item_count": item_count,
                    "parts": parts, "done_parts": done_parts, "status": status,
                    "error": error, "sections_json": sections_json,
                    "headlines_json": headlines_json, "created_at": created_at,
                    "finished_at": finished_at,
                }))
            })?;
            let mut out = Vec::new();
            while let Some(r) = rs.next() {
                out.push(r?);
            }
            Ok((n, out))
        })
        .await
        .unwrap_or((0, Vec::new()));
    let items: Vec<Value> = rows.iter().map(to_episode).collect();
    json_ok(json!({ "items": items, "total": total, "limit": limit, "offset": offset }))
}

fn parse_json_array(raw: &str) -> Vec<Value> {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(a)) => a,
        _ => Vec::new(),
    }
}

pub async fn script(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let id = q_str(&q, "id");
    let Some(row) = load_episode_json(&state, &id).await else {
        return error_response(&ApiError::not_found("episode missing"), &rid);
    };
    let mut items: Vec<Value> = parse_json_array(
        row.get("news_json")
            .and_then(|v| v.as_str())
            .unwrap_or("[]"),
    )
    .into_iter()
    .take(60)
    .map(|x| {
        json!({
            "category": js_str(x.get("category")),
            "title": js_str(x.get("title")),
            "link": js_str(x.get("link")),
            "source": js_str(x.get("source")),
        })
    })
    .collect();
    if items.is_empty() {
        for h in parse_json_array(
            row.get("headlines_json")
                .and_then(|v| v.as_str())
                .unwrap_or("[]"),
        )
        .into_iter()
        .take(12)
        {
            items.push(json!({
                "category": "",
                "title": js_str(Some(&h)),
                "link": "",
                "source": "",
            }));
        }
    }
    json_ok(json!({
        "id": js_str(row.get("id")),
        "title": js_str(row.get("title")),
        "script": js_str(row.get("script")),
        "items": items,
    }))
}

pub async fn audio_url(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let id = q_str(&q, "id");
    let file = if id.is_empty() {
        None
    } else {
        audio_file_of(&state, &id)
    };
    if file.is_none() {
        return error_response(&ApiError::not_found("audio missing"), &rid);
    }
    let token = sign_token(
        "blog-audio",
        &["blog:read".to_string()],
        &state.secret,
        Some(MEDIA_TOKEN_TTL),
    );
    let enc = crate::music::net::encode_uri_component;
    let url = format!("/api/v1/blog/audio?id={}&token={}", enc(&id), enc(&token));
    json_ok(json!({ "url": url, "expiresInSec": MEDIA_TOKEN_TTL }))
}

pub async fn audio(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let id = q_str(&q, "id");
    let file = if id.is_empty() {
        None
    } else {
        audio_file_of(&state, &id)
    };
    let Some(file) = file else {
        return error_response(&ApiError::not_found("audio missing"), &rid);
    };
    stream_abs_file(req.headers(), &file, 0, Some(true), &rid).await
}

pub async fn remove(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let id = js_str(body.get("id"));
    if id.is_empty() {
        return json_ok(json!({ "ok": true }));
    }
    if current_episode_id().as_deref() == Some(id.as_str()) {
        return error_response(
            &ApiError::code(
                colanas_core::error::ErrorCode::Conflict,
                "这一期正在生成，等它结束再删",
            ),
            &rid,
        );
    }
    let id_c = id.clone();
    let _ = state
        .db
        .write(move |tx| {
            tx.execute("delete from blog_episodes where id = ?1", params![id_c])?;
            Ok(())
        })
        .await;
    let dir = tts_dir(&state);
    for name in [
        format!("{id}.mp3"),
        format!("{id}.wav"),
        format!("tmp/{id}.wav"),
    ] {
        let _ = std::fs::remove_file(dir.join(name));
    }
    json_ok(json!({ "ok": true }))
}

pub async fn news(State(state): State<Arc<KernelState>>) -> Response {
    let s = read_settings(&state).await;
    let (mut items, mut failed) = fetch_news(&state, &s.counts, None, 1, &[]).await;
    let tr = translate_news(&state, &mut items, None, false).await;
    if tr.failed > 0 {
        failed.push(format!("英转中失败 {} 条（保留原文）", tr.failed));
    }
    let out: Vec<Value> = items.iter().map(news_item_to_json).collect();
    json_ok(json!({ "items": out, "failed": failed }))
}

#[allow(dead_code)]
fn _keep_new_id() -> String {
    new_id(6)
}

#[allow(dead_code)]
fn _keep_now() -> i64 {
    now()
}

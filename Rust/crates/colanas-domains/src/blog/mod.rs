//! 博客域：AI 新闻播报（TTS/LLM 设置、翻译、联网补缺）+ 本地音频目录 / 合集。
#![allow(dead_code, unused_imports, unused_variables, clippy::all)]

pub mod generate;
pub mod local;
pub mod news;
pub mod routes_ai;
pub mod script;
pub mod settings;
pub mod translate;
pub mod u;
pub mod web_fill;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::routing::{get, post};
use colanas_http::meta::RouteMeta;
use colanas_http::state::KernelState;
use serde_json::json;

const E400: &[u16] = &[400];
const E404: &[u16] = &[404];
const E409: &[u16] = &[409];
const E503: &[u16] = &[503];
const E400_404_409_503: &[u16] = &[400, 404, 409, 503];

pub async fn on_shutdown() {
    translate::reset_local_llm().await;
    generate::stop_tts().await;
}

fn register_metas(state: &KernelState) {
    let m = |method: &str, path: &str, meta: RouteMeta| state.register_meta(method, path, meta);
    // ---- AI 新闻 ----
    m(
        "GET",
        "/api/v1/blog/tts/model",
        RouteMeta::new("blog:read").schema("blog.tts_model"),
    );
    m(
        "POST",
        "/api/v1/blog/tts/model/download",
        RouteMeta::new("blog:write").schema("blog.tts_model"),
    );
    m(
        "POST",
        "/api/v1/blog/tts/model/cancel",
        RouteMeta::new("blog:write").schema("blog.tts_model"),
    );
    m(
        "GET",
        "/api/v1/blog/mt/model",
        RouteMeta::new("blog:read").schema("blog.mt_model"),
    );
    m(
        "POST",
        "/api/v1/blog/mt/model/download",
        RouteMeta::new("blog:write").schema("blog.mt_model"),
    );
    m(
        "POST",
        "/api/v1/blog/mt/model/cancel",
        RouteMeta::new("blog:write").schema("blog.mt_model"),
    );
    m(
        "GET",
        "/api/v1/blog/settings",
        RouteMeta::new("blog:read").schema("blog.settings_get"),
    );
    m(
        "POST",
        "/api/v1/blog/settings",
        RouteMeta::new("blog:write")
            .schema("blog.settings_post")
            .error_schemas(E400),
    );
    m(
        "GET",
        "/api/v1/blog/voices",
        RouteMeta::new("blog:read").schema("blog.voices"),
    );
    m(
        "POST",
        "/api/v1/blog/voices/upload",
        RouteMeta::new("blog:write")
            .schema("blog.voice_upload")
            .error_schemas(E400),
    );
    m(
        "POST",
        "/api/v1/blog/voices/remove",
        RouteMeta::new("blog:write").schema("blog.voice_remove"),
    );
    m(
        "POST",
        "/api/v1/blog/warmup",
        RouteMeta::new("blog:read").schema("blog.warmup"),
    );
    m(
        "POST",
        "/api/v1/blog/preview",
        RouteMeta::new("blog:write")
            .schema("blog.preview")
            .error_schemas(E503),
    );
    m(
        "GET",
        "/api/v1/blog/preview/audio",
        RouteMeta::new("blog:read")
            .schema("blog.preview_audio")
            .error_schemas(E404),
    );
    m(
        "POST",
        "/api/v1/blog/generate",
        RouteMeta::new("blog:write")
            .schema("blog.generate")
            .error_schemas(&[409, 503]),
    );
    m(
        "POST",
        "/api/v1/blog/resynth",
        RouteMeta::new("blog:write")
            .schema("blog.resynth")
            .error_schemas(&[400, 404, 409, 503]),
    );
    m(
        "GET",
        "/api/v1/blog/status",
        RouteMeta::new("blog:read")
            .schema("blog.status")
            .error_schemas(E404),
    );
    m(
        "GET",
        "/api/v1/blog/episodes",
        RouteMeta::new("blog:read").schema("blog.episodes"),
    );
    m(
        "GET",
        "/api/v1/blog/script",
        RouteMeta::new("blog:read")
            .schema("blog.script")
            .error_schemas(E404),
    );
    m(
        "GET",
        "/api/v1/blog/audio-url",
        RouteMeta::new("blog:read")
            .schema("blog.audio_url")
            .error_schemas(E404),
    );
    m(
        "GET",
        "/api/v1/blog/audio",
        RouteMeta::new("blog:read")
            .schema("blog.audio")
            .error_schemas(E404),
    );
    m(
        "POST",
        "/api/v1/blog/remove",
        RouteMeta::new("blog:write").schema("blog.remove"),
    );
    m(
        "GET",
        "/api/v1/blog/news",
        RouteMeta::new("blog:read").schema("blog.news"),
    );
    // ---- 本地目录 / 合集 ----
    m(
        "GET",
        "/api/v1/blog/local/sources",
        RouteMeta::new("blog:read").schema("blog.local_sources"),
    );
    m(
        "POST",
        "/api/v1/blog/local/sources",
        RouteMeta::new("blog:write")
            .schema("blog.local_source_add")
            .error_schemas(E400),
    );
    m(
        "POST",
        "/api/v1/blog/local/sources/remove",
        RouteMeta::new("blog:write").schema("blog.local_ok"),
    );
    m(
        "GET",
        "/api/v1/blog/local/browse",
        RouteMeta::new("blog:read")
            .schema("blog.local_browse")
            .error_schemas(&[400, 404]),
    );
    m(
        "POST",
        "/api/v1/blog/local/progress",
        RouteMeta::new("blog:read")
            .schema("blog.local_progress")
            .error_schemas(E400),
    );
    m(
        "GET",
        "/api/v1/blog/local/audio-url",
        RouteMeta::new("blog:read")
            .schema("blog.local_audio_url")
            .error_schemas(E404),
    );
    m(
        "GET",
        "/api/v1/blog/local/audio",
        RouteMeta::new("blog:read")
            .schema("blog.local_audio")
            .error_schemas(E404),
    );
    m(
        "GET",
        "/api/v1/blog/local/cover",
        RouteMeta::new("blog:read")
            .schema("blog.local_cover")
            .error_schemas(E404),
    );
    m(
        "POST",
        "/api/v1/blog/local/delete",
        RouteMeta::new("blog:write").schema("blog.local_delete"),
    );
    m(
        "GET",
        "/api/v1/blog/collections",
        RouteMeta::new("blog:read").schema("blog.collections"),
    );
    m(
        "POST",
        "/api/v1/blog/collections",
        RouteMeta::new("blog:write")
            .schema("blog.collection_create")
            .error_schemas(E400),
    );
    m(
        "POST",
        "/api/v1/blog/collections/update",
        RouteMeta::new("blog:write")
            .schema("blog.collection_update")
            .error_schemas(E404),
    );
    m(
        "POST",
        "/api/v1/blog/collections/remove",
        RouteMeta::new("blog:write").schema("blog.local_ok"),
    );
    m(
        "GET",
        "/api/v1/blog/collections/items",
        RouteMeta::new("blog:read")
            .schema("blog.collection_items")
            .error_schemas(E404),
    );
    m(
        "POST",
        "/api/v1/blog/collections/add",
        RouteMeta::new("blog:write")
            .schema("blog.collection_add")
            .error_schemas(E404),
    );
    m(
        "POST",
        "/api/v1/blog/collections/remove-item",
        RouteMeta::new("blog:write").schema("blog.collection_remove_item"),
    );
    m(
        "POST",
        "/api/v1/blog/collections/reorder",
        RouteMeta::new("blog:write").schema("blog.collection_reorder"),
    );
}

async fn tick_once(state: &Arc<KernelState>) {
    let s = settings::read_settings(state).await;
    if !s.plan_enabled || generate::is_generating() {
        return;
    }
    let today = script::ymd_str(script::local_now_date());
    if s.last_plan_date.as_deref() == Some(today.as_str()) {
        return;
    }
    let local = u::now() + crate::video::scan_engine::local_offset_seconds();
    let minutes = (local.rem_euclid(86400)) / 60;
    let plan_minutes = s.plan_hour * 60 + s.plan_minute;
    if minutes < plan_minutes || minutes > plan_minutes + 360 {
        return;
    }
    let mut next = s.clone();
    next.last_plan_date = Some(today);
    settings::write_settings(state, &next).await;
    if let Err(e) = generate::start_generation(
        state,
        s.counts.clone(),
        s.voice.clone(),
        s.speed,
        "schedule",
    )
    .await
    {
        tracing::warn!("[blog] 定时生成失败：{e}");
    }
}

pub fn router(state: &Arc<KernelState>) -> Router<Arc<KernelState>> {
    register_metas(state);
    let data_dir = state.data_dir.to_string_lossy().to_string();
    colanas_llm::download::configure_tts(&data_dir);
    colanas_llm::download::configure_mt(&data_dir);
    let st = state.clone();
    tokio::spawn(async move {
        settings::ensure_settings_row(&st).await;
        settings::migrate_legacy_llm_key(&st).await;
        settings::migrate_deprecated_blog_model(&st).await;
        settings::migrate_legacy_voice(&st).await;
        let ts = u::now();
        let _ = st
            .db
            .write(move |tx| {
                tx.execute(
                    "update blog_episodes set status = 'failed', error = '服务重启，生成中断', finished_at = ?1
                      where status in ('pending', 'running')",
                    rusqlite::params![ts],
                )?;
                Ok(())
            })
            .await;
    });
    if state.background.enabled {
        let st = state.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(20)).await;
            let mut ticker = tokio::time::interval(Duration::from_secs(60));
            loop {
                ticker.tick().await;
                tick_once(&st).await;
            }
        });
    }
    Router::new()
        .route("/api/v1/blog/tts/model", get(routes_ai::tts_model_status))
        .route(
            "/api/v1/blog/tts/model/download",
            post(routes_ai::tts_model_download),
        )
        .route(
            "/api/v1/blog/tts/model/cancel",
            post(routes_ai::tts_model_cancel),
        )
        .route("/api/v1/blog/mt/model", get(routes_ai::mt_model_status))
        .route(
            "/api/v1/blog/mt/model/download",
            post(routes_ai::mt_model_download),
        )
        .route(
            "/api/v1/blog/mt/model/cancel",
            post(routes_ai::mt_model_cancel),
        )
        .route(
            "/api/v1/blog/settings",
            get(routes_ai::settings_get).post(routes_ai::settings_post),
        )
        .route("/api/v1/blog/voices", get(routes_ai::voices_list))
        .route("/api/v1/blog/voices/upload", post(routes_ai::voice_upload))
        .route("/api/v1/blog/voices/remove", post(routes_ai::voice_remove))
        .route("/api/v1/blog/warmup", post(routes_ai::warmup))
        .route("/api/v1/blog/preview", post(routes_ai::preview))
        .route("/api/v1/blog/preview/audio", get(routes_ai::preview_audio))
        .route("/api/v1/blog/generate", post(routes_ai::generate))
        .route("/api/v1/blog/resynth", post(routes_ai::resynth))
        .route("/api/v1/blog/status", get(routes_ai::status))
        .route("/api/v1/blog/episodes", get(routes_ai::episodes))
        .route("/api/v1/blog/script", get(routes_ai::script))
        .route("/api/v1/blog/audio-url", get(routes_ai::audio_url))
        .route("/api/v1/blog/audio", get(routes_ai::audio))
        .route("/api/v1/blog/remove", post(routes_ai::remove))
        .route("/api/v1/blog/news", get(routes_ai::news))
        .route(
            "/api/v1/blog/local/sources",
            get(local::sources_list).post(local::source_add),
        )
        .route(
            "/api/v1/blog/local/sources/remove",
            post(local::source_remove),
        )
        .route("/api/v1/blog/local/browse", get(local::browse))
        .route("/api/v1/blog/local/progress", post(local::local_progress))
        .route("/api/v1/blog/local/audio-url", get(local::local_audio_url))
        .route("/api/v1/blog/local/audio", get(local::local_audio))
        .route("/api/v1/blog/local/cover", get(local::local_cover))
        .route("/api/v1/blog/local/delete", post(local::local_delete))
        .route(
            "/api/v1/blog/collections",
            get(local::collections_list).post(local::collection_create),
        )
        .route(
            "/api/v1/blog/collections/update",
            post(local::collection_update),
        )
        .route(
            "/api/v1/blog/collections/remove",
            post(local::collection_remove),
        )
        .route(
            "/api/v1/blog/collections/items",
            get(local::collection_items),
        )
        .route("/api/v1/blog/collections/add", post(local::collection_add))
        .route(
            "/api/v1/blog/collections/remove-item",
            post(local::collection_remove_item),
        )
        .route(
            "/api/v1/blog/collections/reorder",
            post(local::collection_reorder),
        )
}

#[allow(dead_code)]
fn _unused() -> serde_json::Value {
    json!({})
}

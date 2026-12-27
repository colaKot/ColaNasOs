//! video 域（迁移自 `src/modules/video/**`）。
//!
//! 体量很大（TS ≈800KB、83 条路由 + 12 种任务），P3-T3 按子片推进：
//! - **P3-T3a（本片，10 条路由）**：合集（6）+ 智能合集（2）+ 筛选面板（1）+ 全局搜索（1）；
//!   以及 `util`（MediaRow / toItem / 片名兜底）、`sources`（来源 / 离线 SMB / 可见性 SQL）、
//!   `series_sql`、`jp_filter`、`actor_avatars`、`cards` 等公共底座。
//! - 其余 73 条路由与 12 种 `video.*` 任务在 P3-T3b+ 继续拆分迁移。

pub mod actor_avatar_route;
pub mod actor_avatars;
pub mod actor_gfriends_task;
pub mod actor_misc;
pub mod actor_profile;
pub mod actor_thumbs_task;
pub mod actor_tmdb_task;
pub mod actors;
pub mod art;
pub mod auto_scrape;
pub mod avatar_cache_task;
pub mod browse;
pub mod cards;
pub mod collections;
pub mod daily_scheduler;
pub mod delete_ops;
pub mod duplicates;
pub mod facets;
pub mod favorites;
pub mod ffmpeg_media;
pub mod home;
pub mod image_folders;
pub mod image_scope;
pub mod jp;
pub mod jp_actor_ops;
pub mod jp_actor_routes;
pub mod jp_filter;
pub mod jp_rank;
pub mod jp_rank_routes;
pub mod jp_scrape;
pub mod jp_sources_route;
pub mod library;
pub mod library_crud;
pub mod library_ops;
pub mod library_watch;
pub mod list;
pub mod list_cache;
pub mod misc_tasks;
pub mod naming;
pub mod nfo_ingest;
pub mod pending_video_tasks;
pub(crate) mod pinyin;
pub mod playback;
pub mod progress;
pub mod scan_engine;
pub mod scan_routes;
pub mod scrape_engine;
pub mod scrape_ops;
pub mod scrape_routes;
pub mod scrape_settings;
pub mod scrape_stats;
pub mod search;
pub mod series;
pub mod series_sql;
pub mod series_title;
pub mod settings;
mod sidecars;
pub mod smart_albums;
mod smb_heartbeat;
pub mod source_probe;
pub mod sources;
pub mod stale_cleanup;
pub mod subtitle_engine;
pub mod subtitle_library_task;
pub mod subtitle_normal;
pub mod subtitle_sources_test;
pub mod subtitles;
pub mod tmdb_routes;
pub mod trickplay;
pub mod trickplay_relocate_task;
pub mod trickplay_task;
pub mod util;

use std::sync::Arc;

use axum::Router;
use axum::extract::Request;
use colanas_core::auth::TokenPayload;
use colanas_core::json_util::{js_number, js_string};
use colanas_http::meta::RouteMeta;
use colanas_http::state::{AuthUser, KernelState};
use serde_json::{Map, Value};

const ERROR_SCHEMAS_400: &[u16] = &[400];
const ERROR_SCHEMAS_403: &[u16] = &[403];
const ERROR_SCHEMAS_404: &[u16] = &[404];
const ERROR_SCHEMAS_400_404: &[u16] = &[400, 404];
const ERROR_SCHEMAS_400_409: &[u16] = &[400, 409];
const ERROR_SCHEMAS_400_404_409: &[u16] = &[400, 404, 409];
const ERROR_SCHEMAS_404_413: &[u16] = &[404, 413];
const ERROR_SCHEMAS_BROWSE: &[u16] = &[400, 404, 503];

fn register_metas(state: &KernelState) {
    let m = |method: &str, path: &str, meta: RouteMeta| state.register_meta(method, path, meta);
    // collections
    m(
        "GET",
        "/api/v1/video/collections",
        RouteMeta::new("video:read"),
    );
    m(
        "POST",
        "/api/v1/video/collections/upsert",
        RouteMeta::new("video:write")
            .schema("video.collection_upsert")
            .error_schemas(ERROR_SCHEMAS_400),
    );
    m(
        "POST",
        "/api/v1/video/collections/delete",
        RouteMeta::new("video:write")
            .schema("video.collection_id_body")
            .error_schemas(ERROR_SCHEMAS_404),
    );
    m(
        "POST",
        "/api/v1/video/collections/merge",
        RouteMeta::new("video:write")
            .schema("video.collection_merge")
            .error_schemas(ERROR_SCHEMAS_400_404),
    );
    m(
        "GET",
        "/api/v1/video/collections/items",
        RouteMeta::new("video:read")
            .schema("video.collection_id_query")
            .error_schemas(ERROR_SCHEMAS_404),
    );
    m(
        "POST",
        "/api/v1/video/collections/items",
        RouteMeta::new("video:write")
            .schema("video.collection_items")
            .error_schemas(ERROR_SCHEMAS_404),
    );
    // smart albums
    m(
        "GET",
        "/api/v1/video/smart-albums",
        RouteMeta::new("video:read"),
    );
    m(
        "GET",
        "/api/v1/video/smart-albums/items",
        RouteMeta::new("video:read")
            .schema("video.smart_album_items")
            .error_schemas(ERROR_SCHEMAS_400),
    );
    // facets / search
    m(
        "GET",
        "/api/v1/video/facets",
        RouteMeta::new("video:read").schema("video.facets"),
    );
    m(
        "GET",
        "/api/v1/video/search",
        RouteMeta::new("video:read").schema("video.search"),
    );
    // progress / stats / watch
    m(
        "GET",
        "/api/v1/video/progress",
        RouteMeta::new("video:read")
            .schema("video.progress_query")
            .error_schemas(ERROR_SCHEMAS_404),
    );
    m(
        "POST",
        "/api/v1/video/progress/save",
        RouteMeta::new("video:write")
            .schema("video.progress_body")
            .error_schemas(ERROR_SCHEMAS_400_404),
    );
    m(
        "GET",
        "/api/v1/video/progress/list",
        RouteMeta::new("video:read").schema("video.progress_list_query"),
    );
    m(
        "POST",
        "/api/v1/video/progress/clear",
        RouteMeta::new("video:write").schema("video.progress_clear_body"),
    );
    m(
        "GET",
        "/api/v1/video/stats",
        RouteMeta::new("video:read").schema("video.stats_query"),
    );
    m(
        "POST",
        "/api/v1/video/watch",
        RouteMeta::new("video:write").schema("video.watch_body"),
    );
    // favorites / series favorites
    m(
        "POST",
        "/api/v1/video/favorites/set",
        RouteMeta::new("video:write").schema("video.favorite_body"),
    );
    m(
        "GET",
        "/api/v1/video/favorites",
        RouteMeta::new("video:read").schema("video.list_query"),
    );
    m(
        "POST",
        "/api/v1/video/series/favorites/set",
        RouteMeta::new("video:write")
            .schema("video.series_favorite_body")
            .error_schemas(ERROR_SCHEMAS_400_404),
    );
    m(
        "GET",
        "/api/v1/video/series/favorites",
        RouteMeta::new("video:read"),
    );
    // item / series items / series list
    m(
        "GET",
        "/api/v1/video/item",
        RouteMeta::new("video:read")
            .schema("video.id_query")
            .error_schemas(ERROR_SCHEMAS_404),
    );
    m(
        "GET",
        "/api/v1/video/series/items",
        RouteMeta::new("video:read")
            .schema("video.series_items_query")
            .error_schemas(ERROR_SCHEMAS_400_404),
    );
    m(
        "GET",
        "/api/v1/video/series",
        RouteMeta::new("video:read")
            .schema("video.series_list_query")
            .error_schemas(ERROR_SCHEMAS_400),
    );
    // list / list count
    m(
        "GET",
        "/api/v1/video/list",
        RouteMeta::new("video:read")
            .schema("video.list_query")
            .error_schemas(ERROR_SCHEMAS_400),
    );
    m(
        "GET",
        "/api/v1/video/list/count",
        RouteMeta::new("video:read").schema("video.list_count_query"),
    );
    // home / series display
    m(
        "GET",
        "/api/v1/video/home",
        RouteMeta::new("video:read").schema("video.home_query"),
    );
    m(
        "GET",
        "/api/v1/video/series/display",
        RouteMeta::new("video:read"),
    );
    // settings / libraries
    m(
        "GET",
        "/api/v1/video/settings",
        RouteMeta::new("video:read"),
    );
    m(
        "PUT",
        "/api/v1/video/settings",
        RouteMeta::new("video:write").schema("video.settings_body"),
    );
    m(
        "GET",
        "/api/v1/video/libraries",
        RouteMeta::new("video:read"),
    );
    m(
        "POST",
        "/api/v1/video/libraries/flags",
        RouteMeta::new("video:write")
            .schema("video.library_flags_body")
            .error_schemas(ERROR_SCHEMAS_404),
    );
    // browse / image folders
    m(
        "GET",
        "/api/v1/video/browse",
        RouteMeta::new("video:read")
            .schema("video.browse_query")
            .error_schemas(ERROR_SCHEMAS_BROWSE),
    );
    m(
        "GET",
        "/api/v1/video/image/folders",
        RouteMeta::new("video:read")
            .schema("video.image_folder_query")
            .error_schemas(ERROR_SCHEMAS_403),
    );
    m(
        "POST",
        "/api/v1/video/image/folders/delete",
        RouteMeta::new("video:write")
            .schema("video.image_folder_delete_body")
            .error_schemas(ERROR_SCHEMAS_404),
    );
    // library ops / scrape progress
    m(
        "POST",
        "/api/v1/video/libraries/remove",
        RouteMeta::new("video:write")
            .schema("video.library_remove_body")
            .error_schemas(ERROR_SCHEMAS_404),
    );
    m(
        "POST",
        "/api/v1/video/scan/enqueue",
        RouteMeta::new("video:write").schema("video.scan_enqueue_body"),
    );
    m(
        "GET",
        "/api/v1/video/scrape/progress",
        RouteMeta::new("video:read").schema("video.scrape_progress_query"),
    );
    m(
        "POST",
        "/api/v1/video/scrape/progress/refresh",
        RouteMeta::new("video:write"),
    );
    // delete ops
    m(
        "POST",
        "/api/v1/video/items/delete",
        RouteMeta::new("video:write").schema("video.delete_items_body"),
    );
    m(
        "POST",
        "/api/v1/video/items/delete-task",
        RouteMeta::new("video:write").schema("video.delete_items_body"),
    );
    m(
        "POST",
        "/api/v1/video/browse/delete",
        RouteMeta::new("video:write")
            .schema("video.browse_delete_body")
            .error_schemas(ERROR_SCHEMAS_BROWSE),
    );
    // actors / tmdb settings
    m(
        "GET",
        "/api/v1/video/actors",
        RouteMeta::new("video:read").schema("video.actors_query"),
    );
    m(
        "GET",
        "/api/v1/video/tmdb/settings",
        RouteMeta::new("video:read"),
    );
    m(
        "POST",
        "/api/v1/video/tmdb/settings",
        RouteMeta::new("video:write").schema("video.tmdb_settings_body"),
    );
    m(
        "POST",
        "/api/v1/video/scrape/start",
        RouteMeta::new("video:write").schema("video.scrape_body"),
    );
    m(
        "POST",
        "/api/v1/video/scrape/batch",
        RouteMeta::new("video:write").schema("video.scrape_batch_body"),
    );
    m(
        "POST",
        "/api/v1/video/jp_sources/test",
        RouteMeta::new("video:read").schema("video.jp_sources_test_body"),
    );
    m(
        "POST",
        "/api/v1/video/scan",
        RouteMeta::new("video:write").schema("video.scan_body"),
    );
    m(
        "POST",
        "/api/v1/video/tmdb/search",
        RouteMeta::new("video:read").schema("video.tmdb_search_body"),
    );
    m(
        "POST",
        "/api/v1/video/tmdb/test",
        RouteMeta::new("video:read").schema("video.tmdb_test_body"),
    );
    // jp actor ops / rank clear
    m(
        "POST",
        "/api/v1/video/jp_actor/favorite",
        RouteMeta::new("video:write").schema("video.actor_favorite_body"),
    );
    m(
        "POST",
        "/api/v1/video/jp_actor/block",
        RouteMeta::new("video:write").schema("video.actor_block_body"),
    );
    m(
        "POST",
        "/api/v1/video/jp_actor/cover",
        RouteMeta::new("video:write").schema("video.actor_cover_body"),
    );
    m(
        "GET",
        "/api/v1/video/jp_actor/favorites",
        RouteMeta::new("video:read"),
    );
    m(
        "POST",
        "/api/v1/video/jp_rank/clear",
        RouteMeta::new("video:write"),
    );
    // jp actor list / works / auto subtitle
    m(
        "GET",
        "/api/v1/video/jp_actor/list",
        RouteMeta::new("video:read").schema("video.actor_list_query"),
    );
    m(
        "GET",
        "/api/v1/video/jp_actor/works",
        RouteMeta::new("video:read").schema("video.actor_works_query"),
    );
    m(
        "POST",
        "/api/v1/video/library/auto_subtitle",
        RouteMeta::new("video:write")
            .schema("video.auto_subtitle_body")
            .error_schemas(ERROR_SCHEMAS_404),
    );
    m(
        "GET",
        "/api/v1/video/duplicates",
        RouteMeta::new("video:read").schema("video.duplicates_query"),
    );
    // library create/update
    m(
        "POST",
        "/api/v1/video/libraries",
        RouteMeta::new("video:write")
            .schema("video.library_create_body")
            .error_schemas(ERROR_SCHEMAS_400_409),
    );
    m(
        "POST",
        "/api/v1/video/libraries/update",
        RouteMeta::new("video:write")
            .schema("video.library_update_body")
            .error_schemas(ERROR_SCHEMAS_400_404_409),
    );
    // actor rebuild / batch avatars
    m(
        "POST",
        "/api/v1/video/jp_actor/rebuild",
        RouteMeta::new("video:write").schema("video.actor_rebuild_body"),
    );
    m(
        "POST",
        "/api/v1/video/actor/avatars",
        RouteMeta::new("video:read").schema("video.actor_avatars_body"),
    );
    m(
        "GET",
        "/api/v1/video/stream-url",
        RouteMeta::new("video:read")
            .schema("video.id_query")
            .error_schemas(ERROR_SCHEMAS_404),
    );
    m(
        "GET",
        "/api/v1/video/poster",
        RouteMeta::new("video:read").schema("video.id_query"),
    );
    m(
        "GET",
        "/api/v1/video/audio-tracks",
        RouteMeta::new("video:read")
            .schema("video.id_query")
            .error_schemas(ERROR_SCHEMAS_404),
    );
    m(
        "GET",
        "/api/v1/video/art",
        RouteMeta::new("video:read").schema("video.art_query"),
    );
    m(
        "POST",
        "/api/v1/video/jp_actor/profile",
        RouteMeta::new("video:read").schema("video.actor_name_body"),
    );
    m(
        "POST",
        "/api/v1/video/subtitle/test-sources",
        RouteMeta::new("video:write").schema("video.subtitle_test_sources_body"),
    );
    m(
        "POST",
        "/api/v1/video/subtitle/fetch",
        RouteMeta::new("video:write")
            .schema("video.id_body")
            .error_schemas(ERROR_SCHEMAS_404),
    );
    m(
        "POST",
        "/api/v1/video/sources/probe",
        RouteMeta::new("video:write")
            .schema("video.source_probe_body")
            .error_schemas(ERROR_SCHEMAS_400_404),
    );
    m(
        "GET",
        "/api/v1/video/trickplay/index",
        RouteMeta::new("video:read").schema("video.trickplay_query"),
    );
    m(
        "GET",
        "/api/v1/video/trickplay/sprite",
        RouteMeta::new("video:read").schema("video.trickplay_sprite_query"),
    );
    m(
        "POST",
        "/api/v1/video/trickplay/relocate",
        RouteMeta::new("video:write").schema("video.trickplay_relocate_body"),
    );
    m(
        "GET",
        "/api/v1/video/subtitles",
        RouteMeta::new("video:read")
            .schema("video.id_query")
            .error_schemas(ERROR_SCHEMAS_404),
    );
    m(
        "GET",
        "/api/v1/video/subtitle",
        RouteMeta::new("video:read")
            .schema("video.subtitle_query")
            .error_schemas(ERROR_SCHEMAS_404_413),
    );
    m(
        "GET",
        "/api/v1/video/stream",
        RouteMeta::new("video:read").schema("video.id_query"),
    );
    m(
        "POST",
        "/api/v1/video/subtitle/fetch-library",
        RouteMeta::new("video:write").schema("video.subtitle_fetch_library_body"),
    );
    m(
        "GET",
        "/api/v1/video/actor/avatar",
        RouteMeta::new("video:read").schema("video.actor_avatar_query"),
    );
    m(
        "POST",
        "/api/v1/video/scrape/cleanup",
        RouteMeta::new("video:write").schema("video.scrape_cleanup_body"),
    );
    m(
        "POST",
        "/api/v1/video/scrape/match",
        RouteMeta::new("video:write").schema("video.match_nfo_body"),
    );
    m(
        "POST",
        "/api/v1/video/jp_rank/movie",
        RouteMeta::new("video:read").schema("video.jp_rank_body"),
    );
    m(
        "POST",
        "/api/v1/video/jp_rank/actor",
        RouteMeta::new("video:read").schema("video.jp_rank_body"),
    );
}

/// 启动时把库与来源的绝对根登记到 files 额外可读白名单（对齐 TS registerSourceRoots + absLibs 启动登记）。
fn register_db_extra_roots(state: &Arc<KernelState>) {
    let st = state.clone();
    tokio::spawn(async move {
        let roots: Vec<String> = st
            .db
            .read(|conn| {
                let mut out = Vec::new();
                for sql in [
                    "select distinct root_path from video_libraries",
                    "select distinct root_path from video_library_sources",
                ] {
                    let mut stmt = conn.prepare(sql)?;
                    let mut rs = stmt.query([])?;
                    while let Some(r) = rs.next()? {
                        if let Ok(Some(s)) = r.get::<_, Option<String>>(0)
                            && !s.is_empty()
                        {
                            out.push(s);
                        }
                    }
                }
                Ok(out)
            })
            .await
            .unwrap_or_default();
        for root in roots {
            if crate::files::fs_root::is_absolute_input(Some(&root)) {
                crate::files::fs_root::register_extra_root(&crate::files::fs_root::absolute_input(
                    &root,
                ));
            }
        }
    });
}

/// video 域路由（全量注册：库/条目/搜索/演员/剧集/播放/图集/字幕/合集/重复项/智能相册/刮削/设置）
pub fn router(state: &Arc<KernelState>) -> Router<Arc<KernelState>> {
    register_metas(state);
    register_db_extra_roots(state);
    settings::schedule_startup_migration(state);
    list::bind_cache(state);
    pinyin::start_video_backfill(state);
    scrape_stats::register_tasks(state);
    auto_scrape::register_tasks(state);
    misc_tasks::register_tasks(state);
    subtitle_library_task::register_tasks(state);
    subtitle_library_task::enqueue_startup(state);
    daily_scheduler::start(state);
    smb_heartbeat::schedule_startup_heartbeat(state);
    avatar_cache_task::register_tasks(state);
    actor_thumbs_task::register_tasks(state);
    trickplay_relocate_task::register_tasks(state);
    actor_tmdb_task::register_tasks(state);
    actor_gfriends_task::register_tasks(state);
    actor_thumbs_task::schedule_startup_chain(state);
    pending_video_tasks::register_tasks(state);
    trickplay_task::register_tasks(state);
    trickplay_task::schedule_startup_import(state);
    // P4-T4：影视库目录监控接线（每来源一条订阅；本机 notify / SMB 轮询 / 6h 周期校验）
    let lib_watch = library_watch::bind(state);
    state
        .lib_watch
        .register("video", Arc::new(lib_watch.clone()));
    lib_watch.kick_refresh();
    Router::new()
        .merge(collections::routes())
        .merge(smart_albums::routes())
        .merge(facets::routes())
        .merge(search::routes())
        .merge(progress::routes())
        .merge(favorites::routes())
        .merge(series::routes())
        .merge(list::routes())
        .merge(home::routes())
        .merge(settings::routes())
        .merge(library::routes())
        .merge(browse::routes())
        .merge(image_folders::routes())
        .merge(library_ops::routes())
        .merge(delete_ops::routes())
        .merge(actors::routes())
        .merge(scrape_settings::routes())
        .merge(jp_actor_ops::routes())
        .merge(jp_actor_routes::routes())
        .merge(duplicates::routes())
        .merge(actor_misc::routes())
        .merge(source_probe::routes())
        .merge(playback::routes())
        .merge(trickplay::routes())
        .merge(subtitles::routes())
        .merge(actor_avatar_route::routes())
        .merge(scrape_ops::routes())
        .merge(tmdb_routes::routes())
        .merge(scrape_routes::routes())
        .merge(jp_sources_route::routes())
        .merge(scan_routes::routes())
        .merge(art::routes())
        .merge(actor_profile::routes())
        .merge(subtitle_sources_test::routes())
        .merge(jp_rank_routes::routes())
        .merge(library_crud::routes())
}

pub(crate) fn payload_of(req: &Request) -> TokenPayload {
    req.extensions()
        .get::<AuthUser>()
        .map(|u| u.0.clone())
        .unwrap_or_else(|| TokenPayload {
            sub: String::new(),
            scopes: Vec::new(),
            iat: 0,
            exp: 0,
            owner_admin: None,
        })
}

pub(crate) fn uid_of(req: &Request) -> String {
    payload_of(req).sub
}

/// JS `String(body[key] ?? '')`
pub(crate) fn field_str(body: &Value, key: &str) -> String {
    js_string(body.get(key))
}

/// querystring 里的字符串值（校验已挡住重复键数组；这里容错取空串）
pub(crate) fn query_str(query: &Map<String, Value>, key: &str) -> String {
    match query.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(other) => js_string(Some(other)),
        None => String::new(),
    }
}

/// `helpers.ts#limitOf`：`Math.max(1, Math.min(Number(raw ?? def) || def, max))`
pub(crate) fn limit_of(raw: Option<&Value>, def: f64, max: f64) -> i64 {
    let n = match raw {
        Some(v) => js_number(Some(v)),
        None => def,
    };
    let n = if n.is_finite() && n != 0.0 { n } else { def };
    n.min(max).max(1.0).trunc() as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn limit_of_matches_helpers_ts() {
        assert_eq!(limit_of(None, 60.0, 200.0), 60);
        assert_eq!(limit_of(Some(&json!("")), 60.0, 200.0), 60);
        assert_eq!(limit_of(Some(&json!("0")), 60.0, 200.0), 60);
        assert_eq!(limit_of(Some(&json!("abc")), 60.0, 200.0), 60);
        assert_eq!(limit_of(Some(&json!("-5")), 60.0, 200.0), 1);
        assert_eq!(limit_of(Some(&json!("999")), 60.0, 200.0), 200);
        assert_eq!(limit_of(Some(&json!("12.9")), 60.0, 200.0), 12);
        assert_eq!(limit_of(Some(&json!("50")), 100.0, 500.0), 50);
    }
}

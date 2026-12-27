//! photo 域核心（P4-T1）：库 / 时间轴 / 搜索 / 相册 / 智能规则 / 清理 / 回收站 / pHash / 扫描。
#![allow(clippy::all, dead_code, unused_imports, unused_variables)]

pub mod ai;
pub mod album_rules;
pub mod captions;
pub mod content_md5;
pub mod deleted_fp;
pub mod exif;
pub mod geo;
pub mod label_backup;
pub mod routes_albums;
pub mod routes_backup;
pub mod routes_cleanup;
pub mod routes_geo;
pub mod routes_library;
pub mod routes_live;
pub mod routes_map_tile;
pub mod routes_misc;
pub mod routes_timeline;
pub mod routes_upload;
pub mod scan;
pub mod state;
pub mod tile_servers;
pub mod util;

use std::sync::Arc;

use axum::Router;
use axum::routing::{get, post};
use colanas_core::queue::{FnHandler, TaskContext};
use colanas_http::meta::{BodyMode, RouteMeta};
use colanas_http::state::KernelState;
use serde_json::Value;

const E400: &[u16] = &[400];
const E404: &[u16] = &[404];
const E400_404: &[u16] = &[400, 404];
const E400_409: &[u16] = &[400, 409];
const E400_404_409: &[u16] = &[400, 404, 409];

fn register_metas(state: &KernelState) {
    let m = |method: &str, path: &str, meta: RouteMeta| state.register_meta(method, path, meta);
    m(
        "POST",
        "/api/v1/photo/libraries",
        RouteMeta::new("photo:write")
            .schema("photo.library_create")
            .error_schemas(E400_409),
    );
    m(
        "POST",
        "/api/v1/photo/libraries/update",
        RouteMeta::new("photo:write")
            .schema("photo.library_update")
            .error_schemas(E400_404),
    );
    m(
        "GET",
        "/api/v1/photo/libraries",
        RouteMeta::new("photo:read").schema("photo.library_list"),
    );
    m(
        "POST",
        "/api/v1/photo/libraries/remove",
        RouteMeta::new("photo:write")
            .schema("photo.library_remove")
            .error_schemas(E404),
    );
    m(
        "POST",
        "/api/v1/photo/scan",
        RouteMeta::new("photo:write")
            .schema("photo.scan")
            .error_schemas(E404),
    );
    m(
        "POST",
        "/api/v1/photo/scan/task",
        RouteMeta::new("photo:write")
            .schema("photo.scan")
            .error_schemas(E404),
    );
    m(
        "GET",
        "/api/v1/photo/fs/roots",
        RouteMeta::new("photo:write").schema("photo.fs_roots"),
    );
    m(
        "GET",
        "/api/v1/photo/fs/list",
        RouteMeta::new("photo:write")
            .schema("photo.fs_list")
            .error_schemas(E400),
    );
    m(
        "GET",
        "/api/v1/photo/timeline",
        RouteMeta::new("photo:read")
            .schema("photo.timeline")
            .error_schemas(E400),
    );
    m(
        "POST",
        "/api/v1/photo/favorite",
        RouteMeta::new("photo:write").schema("photo.favorite"),
    );
    m(
        "GET",
        "/api/v1/photo/item",
        RouteMeta::new("photo:read")
            .schema("photo.item")
            .error_schemas(E404),
    );
    m(
        "GET",
        "/api/v1/photo/exif",
        RouteMeta::new("photo:read")
            .schema("photo.exif")
            .error_schemas(E404),
    );
    m(
        "GET",
        "/api/v1/photo/search",
        RouteMeta::new("photo:read")
            .schema("photo.search")
            .error_schemas(E400),
    );
    m(
        "GET",
        "/api/v1/photo/search/hybrid",
        RouteMeta::new("photo:read")
            .schema("photo.hybrid")
            .error_schemas(E400),
    );
    m(
        "GET",
        "/api/v1/photo/stats",
        RouteMeta::new("photo:read").schema("photo.stats"),
    );
    m(
        "GET",
        "/api/v1/photo/calendar",
        RouteMeta::new("photo:read").schema("photo.calendar"),
    );
    m(
        "GET",
        "/api/v1/photo/year-covers",
        RouteMeta::new("photo:read").schema("photo.year_covers"),
    );
    m(
        "GET",
        "/api/v1/photo/folders",
        RouteMeta::new("photo:read").schema("photo.folders"),
    );
    m(
        "GET",
        "/api/v1/photo/folders/roots",
        RouteMeta::new("photo:read").schema("photo.folder_roots"),
    );
    m(
        "GET",
        "/api/v1/photo/ai/models",
        RouteMeta::new("photo:read").schema("photo.models"),
    );
    const E503: &[u16] = &[503];
    m(
        "POST",
        "/api/v1/photo/ai/analyze",
        RouteMeta::new("photo:write")
            .schema("photo.ai_analyze")
            .error_schemas(E503),
    );
    m(
        "POST",
        "/api/v1/photo/ai/scan",
        RouteMeta::new("photo:write")
            .schema("photo.ai_scan")
            .error_schemas(E503),
    );
    m(
        "POST",
        "/api/v1/photo/ai/ocr",
        RouteMeta::new("photo:write")
            .schema("photo.ai_batch")
            .error_schemas(E503),
    );
    m(
        "POST",
        "/api/v1/photo/ai/activities",
        RouteMeta::new("photo:write")
            .schema("photo.ai_batch")
            .error_schemas(E503),
    );
    m(
        "GET",
        "/api/v1/photo/activities",
        RouteMeta::new("photo:read").schema("photo.activity_query"),
    );
    m(
        "GET",
        "/api/v1/photo/activities/summary",
        RouteMeta::new("photo:read").schema("photo.activities_summary"),
    );
    m(
        "GET",
        "/api/v1/photo/scenes/summary",
        RouteMeta::new("photo:read").schema("photo.scenes_summary"),
    );
    m(
        "GET",
        "/api/v1/photo/scene-tags/summary",
        RouteMeta::new("photo:read").schema("photo.scene_tags_summary"),
    );
    m(
        "GET",
        "/api/v1/photo/scene-tags",
        RouteMeta::new("photo:read").schema("photo.scene_tag_query"),
    );
    m(
        "GET",
        "/api/v1/photo/scene-tags/photo",
        RouteMeta::new("photo:read").schema("photo.scene_tags_photo"),
    );
    m(
        "GET",
        "/api/v1/photo/scenes",
        RouteMeta::new("photo:read").schema("photo.scene_query"),
    );
    m(
        "GET",
        "/api/v1/photo/similar",
        RouteMeta::new("photo:read")
            .schema("photo.similar_query")
            .error_schemas(E404),
    );
    m(
        "GET",
        "/api/v1/photo/semantic/parse",
        RouteMeta::new("photo:read").schema("photo.semantic"),
    );
    m(
        "GET",
        "/api/v1/photo/semantic/search",
        RouteMeta::new("photo:read").schema("photo.semantic"),
    );
    const E400_403: &[u16] = &[400, 403];
    const E403: &[u16] = &[403];
    m(
        "GET",
        "/api/v1/photo/scan-policy",
        RouteMeta::new("photo:read").schema("photo.scan_policy"),
    );
    m(
        "POST",
        "/api/v1/photo/scan-policy",
        RouteMeta::new("photo:write").schema("photo.scan_policy_set"),
    );
    m(
        "GET",
        "/api/v1/photo/thumbs/cache",
        RouteMeta::new("photo:read").schema("photo.thumbs_cache"),
    );
    m(
        "POST",
        "/api/v1/photo/thumbs/cache",
        RouteMeta::new("photo:write")
            .schema("photo.thumbs_cache_set")
            .error_schemas(E400_403),
    );
    m(
        "POST",
        "/api/v1/photo/thumbs/cache/clear",
        RouteMeta::new("photo:write")
            .schema("photo.thumbs_cache_clear")
            .error_schemas(E403),
    );
    m(
        "GET",
        "/api/v1/photo/ai/config",
        RouteMeta::new("photo:read").schema("photo.ai_config"),
    );
    m(
        "POST",
        "/api/v1/photo/ai/config",
        RouteMeta::new("photo:write").schema("photo.ai_config_set"),
    );
    m(
        "POST",
        "/api/v1/photo/ai/queue/pause",
        RouteMeta::new("photo:write").schema("photo.ai_queue_pause"),
    );
    m(
        "POST",
        "/api/v1/photo/ai/reset",
        RouteMeta::new("photo:write").schema("photo.ai_reset"),
    );
    m(
        "POST",
        "/api/v1/photo/faces/tuning",
        RouteMeta::new("photo:write").schema("photo.face_tuning"),
    );
    m(
        "POST",
        "/api/v1/photo/faces/rescan-missing",
        RouteMeta::new("photo:write")
            .schema("photo.face_rescan")
            .error_schemas(E503),
    );
    m(
        "POST",
        "/api/v1/photo/faces/merge-similar",
        RouteMeta::new("photo:write").schema("photo.face_merge_similar"),
    );
    m(
        "POST",
        "/api/v1/photo/faces/reset",
        RouteMeta::new("photo:write").schema("photo.face_reset"),
    );
    m(
        "POST",
        "/api/v1/photo/faces/purge",
        RouteMeta::new("photo:write").schema("photo.face_purge"),
    );
    m(
        "POST",
        "/api/v1/photo/backup/check",
        RouteMeta::new("photo:read").schema("photo.backup_check"),
    );
    m(
        "POST",
        "/api/v1/photo/backup/check_content",
        RouteMeta::new("photo:read").schema("photo.backup_check_content"),
    );
    m(
        "POST",
        "/api/v1/photo/backup/commit",
        RouteMeta::new("photo:write").schema("photo.backup_commit"),
    );
    m(
        "GET",
        "/api/v1/photo/backup/status",
        RouteMeta::new("photo:read").schema("photo.backup_status"),
    );
    // P4-T4c: 外部描述 / 标签备份
    m(
        "POST",
        "/api/v1/photo/captions/export",
        RouteMeta::new("photo:write"),
    );
    m(
        "POST",
        "/api/v1/photo/captions/import",
        RouteMeta::new("photo:write"),
    );
    m(
        "GET",
        "/api/v1/photo/captions/inbox",
        RouteMeta::new("photo:read"),
    );
    m("GET", "/api/v1/photo/ai-info", RouteMeta::new("photo:read"));
    m(
        "GET",
        "/api/v1/photo/labels/backups",
        RouteMeta::new("photo:read"),
    );
    m(
        "POST",
        "/api/v1/photo/labels/restore",
        RouteMeta::new("photo:write"),
    );
    m(
        "POST",
        "/api/v1/photo/labels/unlock",
        RouteMeta::new("photo:write"),
    );
    // P4-T4d: 上传 / 动态照片流
    m(
        "POST",
        "/api/v1/photo/upload",
        RouteMeta::new("photo:write")
            .body(BodyMode::ColanasUpload)
            .error_schemas(&[400, 404, 413]),
    );
    m(
        "GET",
        "/api/v1/photo/live",
        RouteMeta::new("photo:read").schema("photo.item"),
    );
    // P4-T4e: GPS 补全 / 视觉候选 / 底图瓦片
    m(
        "GET",
        "/api/v1/photo/geo/missing",
        RouteMeta::new("photo:read").schema("photo.geo_missing"),
    );
    m(
        "POST",
        "/api/v1/photo/geo/set",
        RouteMeta::new("photo:write")
            .schema("photo.geo_set")
            .error_schemas(E400),
    );
    m(
        "GET",
        "/api/v1/photo/geo/references",
        RouteMeta::new("photo:read").schema("photo.geo_missing"),
    );
    m(
        "GET",
        "/api/v1/photo/geo/vision/status",
        RouteMeta::new("photo:read"),
    );
    m(
        "GET",
        "/api/v1/photo/geo/vision/candidates",
        RouteMeta::new("photo:read").schema("photo.geo_missing"),
    );
    m(
        "POST",
        "/api/v1/photo/geo/vision/scan",
        RouteMeta::new("photo:write"),
    );
    m(
        "POST",
        "/api/v1/photo/geo/vision/apply",
        RouteMeta::new("photo:write")
            .schema("photo.geo_vision_apply")
            .error_schemas(E404),
    );
    m(
        "POST",
        "/api/v1/photo/geo/vision/reject",
        RouteMeta::new("photo:write").schema("photo.geo_vision_reject"),
    );
    m(
        "GET",
        "/api/v1/photo/map/tile",
        RouteMeta::new("photo:read")
            .schema("photo.map_tile")
            .error_schemas(&[400, 404, 502]),
    );
    m(
        "POST",
        "/api/v1/photo/albums",
        RouteMeta::new("photo:write")
            .schema("photo.album_create")
            .error_schemas(E400),
    );
    m(
        "GET",
        "/api/v1/photo/albums",
        RouteMeta::new("photo:read").schema("photo.album_list"),
    );
    m(
        "POST",
        "/api/v1/photo/albums/update",
        RouteMeta::new("photo:write")
            .schema("photo.album_update")
            .error_schemas(E400_404),
    );
    m(
        "POST",
        "/api/v1/photo/albums/reapply",
        RouteMeta::new("photo:write")
            .schema("photo.album_reapply")
            .error_schemas(E404),
    );
    m(
        "GET",
        "/api/v1/photo/albums/items",
        RouteMeta::new("photo:read")
            .schema("photo.album_items")
            .error_schemas(E400_404),
    );
    m(
        "POST",
        "/api/v1/photo/albums/add",
        RouteMeta::new("photo:write")
            .schema("photo.album_add")
            .error_schemas(E404),
    );
    m(
        "POST",
        "/api/v1/photo/albums/remove",
        RouteMeta::new("photo:write")
            .schema("photo.album_remove")
            .error_schemas(E404),
    );
    m(
        "POST",
        "/api/v1/photo/albums/delete",
        RouteMeta::new("photo:write")
            .schema("photo.album_delete")
            .error_schemas(E404),
    );
    m(
        "GET",
        "/api/v1/photo/smart-rules",
        RouteMeta::new("photo:read").schema("photo.smart_list"),
    );
    m(
        "POST",
        "/api/v1/photo/smart-rules",
        RouteMeta::new("photo:write")
            .schema("photo.smart_create")
            .error_schemas(E400),
    );
    m(
        "POST",
        "/api/v1/photo/smart-rules/update",
        RouteMeta::new("photo:write")
            .schema("photo.smart_update")
            .error_schemas(E400_404),
    );
    m(
        "POST",
        "/api/v1/photo/smart-rules/delete",
        RouteMeta::new("photo:write")
            .schema("photo.smart_delete")
            .error_schemas(E404),
    );
    m(
        "GET",
        "/api/v1/photo/smart-rules/items",
        RouteMeta::new("photo:read")
            .schema("photo.smart_items")
            .error_schemas(E404),
    );
    m(
        "POST",
        "/api/v1/photo/filter",
        RouteMeta::new("photo:read")
            .schema("photo.filter")
            .error_schemas(E400),
    );
    m(
        "POST",
        "/api/v1/photo/delete",
        RouteMeta::new("photo:write")
            .schema("photo.delete")
            .error_schemas(E400),
    );
    m(
        "POST",
        "/api/v1/photo/cleanup/preview",
        RouteMeta::new("photo:read").schema("photo.cleanup_preview"),
    );
    m(
        "POST",
        "/api/v1/photo/cleanup/apply",
        RouteMeta::new("photo:write")
            .schema("photo.cleanup_apply")
            .error_schemas(E400),
    );
    m(
        "POST",
        "/api/v1/photo/cleanup/undo",
        RouteMeta::new("photo:write")
            .schema("photo.cleanup_undo")
            .error_schemas(E404),
    );
    m(
        "GET",
        "/api/v1/photo/cleanup/batches",
        RouteMeta::new("photo:read").schema("photo.cleanup_batches"),
    );
    m(
        "POST",
        "/api/v1/photo/cleanup/md5",
        RouteMeta::new("photo:write").schema("photo.cleanup_md5"),
    );
    m(
        "GET",
        "/api/v1/photo/cleanup/phash/status",
        RouteMeta::new("photo:read").schema("photo.phash_status"),
    );
    m(
        "POST",
        "/api/v1/photo/cleanup/phash/scan",
        RouteMeta::new("photo:write").schema("photo.phash_scan"),
    );
    m(
        "GET",
        "/api/v1/photo/trash",
        RouteMeta::new("photo:read").schema("photo.trash"),
    );
    m(
        "GET",
        "/api/v1/photo/trash/batches",
        RouteMeta::new("photo:read").schema("photo.trash_batches"),
    );
    m(
        "POST",
        "/api/v1/photo/trash/restore",
        RouteMeta::new("photo:write").schema("photo.trash_restore"),
    );
    m(
        "POST",
        "/api/v1/photo/trash/empty",
        RouteMeta::new("photo:write").schema("photo.trash_empty"),
    );
}

fn register_task(state: &Arc<KernelState>) {
    let st = state.clone();
    let _ = state.queue.register(
        "photo.scan",
        Arc::new(FnHandler(move |payload: Value, _ctx: TaskContext| {
            let st = st.clone();
            async move {
                let uid = payload
                    .get("uid")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let body = match payload.as_object() {
                    Some(m) => m.clone(),
                    None => serde_json::Map::new(),
                };
                match routes_library::run_photo_scan(&st, &body, &uid).await {
                    Ok(v) => {
                        let added = v.get("added").and_then(|x| x.as_i64()).unwrap_or(0);
                        let updated = v.get("updated").and_then(|x| x.as_i64()).unwrap_or(0);
                        Ok(serde_json::json!(added + updated))
                    }
                    Err(e) => Err(format!("{e:?}")),
                }
            }
        })),
        false,
    );
}

async fn init_extra_roots(state: Arc<KernelState>) {
    let rows = state
        .db
        .read(|conn| {
            let mut st = conn.prepare("select distinct root_path from photo_libraries")?;
            let mapped = st.query_map([], |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    for root_path in rows {
        if crate::files::fs_root::is_absolute_input(Some(&root_path)) {
            crate::files::fs_root::register_extra_root(&root_path);
        }
    }
}

pub fn router(state: &Arc<KernelState>) -> Router<Arc<KernelState>> {
    register_metas(state);
    register_task(state);
    ai::vision::register_task(state);
    let st = state.clone();
    tokio::spawn(async move {
        init_extra_roots(st).await;
    });
    Router::new()
        // library / scan / fs
        .route(
            "/api/v1/photo/libraries",
            post(routes_library::create).get(routes_library::list),
        )
        .route(
            "/api/v1/photo/libraries/update",
            post(routes_library::update),
        )
        .route(
            "/api/v1/photo/libraries/remove",
            post(routes_library::remove),
        )
        .route("/api/v1/photo/scan", post(routes_library::scan))
        .route("/api/v1/photo/scan/task", post(routes_library::scan_task))
        .route("/api/v1/photo/fs/roots", get(routes_library::fs_roots))
        .route("/api/v1/photo/fs/list", get(routes_library::fs_list))
        // timeline / search / stats / folders
        .route("/api/v1/photo/timeline", get(routes_timeline::timeline))
        .route("/api/v1/photo/favorite", post(routes_timeline::favorite))
        .route("/api/v1/photo/item", get(routes_timeline::item))
        .route("/api/v1/photo/exif", get(routes_timeline::exif))
        .route("/api/v1/photo/search", get(routes_timeline::search))
        .route(
            "/api/v1/photo/search/hybrid",
            get(routes_timeline::search_hybrid),
        )
        .route("/api/v1/photo/stats", get(routes_timeline::stats))
        .route("/api/v1/photo/calendar", get(routes_timeline::calendar))
        .route(
            "/api/v1/photo/year-covers",
            get(routes_timeline::year_covers),
        )
        .route("/api/v1/photo/folders", get(routes_timeline::folders))
        .route(
            "/api/v1/photo/folders/roots",
            get(routes_timeline::folder_roots),
        )
        .route("/api/v1/photo/ai/models", get(routes_timeline::ai_models))
        // photo AI（P4-T2）
        .route("/api/v1/photo/ai/analyze", post(ai::vision::ai_analyze))
        .route("/api/v1/photo/ai/scan", post(ai::vision::ai_scan))
        .route("/api/v1/photo/ai/ocr", post(ai::vision::ai_ocr))
        .route(
            "/api/v1/photo/ai/activities",
            post(ai::vision::ai_activities),
        )
        .route("/api/v1/photo/activities", get(ai::vision::activities_list))
        .route(
            "/api/v1/photo/activities/summary",
            get(ai::vision::activities_summary),
        )
        .route(
            "/api/v1/photo/scenes/summary",
            get(ai::vision::scenes_summary),
        )
        .route(
            "/api/v1/photo/scene-tags/summary",
            get(ai::vision::scene_tags_summary),
        )
        .route("/api/v1/photo/scene-tags", get(ai::vision::scene_tags_list))
        .route(
            "/api/v1/photo/scene-tags/photo",
            get(ai::vision::scene_tags_photo),
        )
        .route("/api/v1/photo/scenes", get(ai::vision::scenes_list))
        .route("/api/v1/photo/similar", get(ai::vision::similar))
        .route(
            "/api/v1/photo/semantic/parse",
            get(ai::semantic::semantic_parse),
        )
        .route(
            "/api/v1/photo/semantic/search",
            get(ai::semantic::semantic_search),
        )
        // P4-T4a: AI 设置/运维 + 扫描策略 + 缩略图缓存
        .route(
            "/api/v1/photo/scan-policy",
            get(routes_misc::scan_policy_get).post(routes_misc::scan_policy_set),
        )
        .route(
            "/api/v1/photo/thumbs/cache",
            get(routes_misc::thumbs_cache_get).post(routes_misc::thumbs_cache_set),
        )
        .route(
            "/api/v1/photo/thumbs/cache/clear",
            post(routes_misc::thumbs_cache_clear),
        )
        .route(
            "/api/v1/photo/ai/config",
            get(ai::settings::ai_config_get).post(ai::settings::ai_config_set),
        )
        .route(
            "/api/v1/photo/ai/queue/pause",
            post(ai::settings::ai_queue_pause),
        )
        .route("/api/v1/photo/ai/reset", post(ai::settings::ai_reset))
        .route(
            "/api/v1/photo/faces/tuning",
            post(ai::settings::face_tuning),
        )
        .route(
            "/api/v1/photo/faces/rescan-missing",
            post(ai::settings::face_rescan_missing),
        )
        .route(
            "/api/v1/photo/faces/merge-similar",
            post(ai::settings::face_merge_similar),
        )
        .route("/api/v1/photo/faces/reset", post(ai::settings::face_reset))
        .route("/api/v1/photo/faces/purge", post(ai::settings::face_purge))
        // P4-T4b: 手机相册备份 / 内容去重
        .route(
            "/api/v1/photo/backup/check",
            post(routes_backup::backup_check),
        )
        .route(
            "/api/v1/photo/backup/check_content",
            post(routes_backup::backup_check_content),
        )
        .route(
            "/api/v1/photo/backup/commit",
            post(routes_backup::backup_commit),
        )
        .route(
            "/api/v1/photo/backup/status",
            get(routes_backup::backup_status),
        )
        // P4-T4c: 外部描述 / 标签备份（hidden 路由）
        .route(
            "/api/v1/photo/captions/export",
            post(captions::captions_export),
        )
        .route(
            "/api/v1/photo/captions/import",
            post(captions::captions_import),
        )
        .route(
            "/api/v1/photo/captions/inbox",
            get(captions::captions_inbox),
        )
        .route("/api/v1/photo/ai-info", get(captions::ai_info))
        .route(
            "/api/v1/photo/labels/backups",
            get(captions::labels_backups),
        )
        .route(
            "/api/v1/photo/labels/restore",
            post(captions::labels_restore),
        )
        .route("/api/v1/photo/labels/unlock", post(captions::labels_unlock))
        // P4-T4d: 上传 / 动态照片流
        .route("/api/v1/photo/upload", post(routes_upload::photo_upload))
        .route("/api/v1/photo/live", get(routes_live::photo_live))
        // P4-T4e: GPS 补全 / 视觉候选 / 底图瓦片
        .route("/api/v1/photo/geo/missing", get(routes_geo::geo_missing))
        .route("/api/v1/photo/geo/set", post(routes_geo::geo_set))
        .route(
            "/api/v1/photo/geo/references",
            get(routes_geo::geo_references),
        )
        .route(
            "/api/v1/photo/geo/vision/status",
            get(routes_geo::geo_vision_status),
        )
        .route(
            "/api/v1/photo/geo/vision/candidates",
            get(routes_geo::geo_vision_candidates),
        )
        .route(
            "/api/v1/photo/geo/vision/scan",
            post(routes_geo::geo_vision_scan),
        )
        .route(
            "/api/v1/photo/geo/vision/apply",
            post(routes_geo::geo_vision_apply),
        )
        .route(
            "/api/v1/photo/geo/vision/reject",
            post(routes_geo::geo_vision_reject),
        )
        .route("/api/v1/photo/map/tile", get(routes_map_tile::map_tile))
        // albums
        .route(
            "/api/v1/photo/albums",
            post(routes_albums::albums_create).get(routes_albums::albums_list),
        )
        .route(
            "/api/v1/photo/albums/update",
            post(routes_albums::albums_update),
        )
        .route(
            "/api/v1/photo/albums/reapply",
            post(routes_albums::albums_reapply),
        )
        .route(
            "/api/v1/photo/albums/items",
            get(routes_albums::albums_items),
        )
        .route("/api/v1/photo/albums/add", post(routes_albums::albums_add))
        .route(
            "/api/v1/photo/albums/remove",
            post(routes_albums::albums_remove),
        )
        .route(
            "/api/v1/photo/albums/delete",
            post(routes_albums::albums_delete),
        )
        // smart rules / filter
        .route(
            "/api/v1/photo/smart-rules",
            get(routes_albums::smart_list).post(routes_albums::smart_create),
        )
        .route(
            "/api/v1/photo/smart-rules/update",
            post(routes_albums::smart_update),
        )
        .route(
            "/api/v1/photo/smart-rules/delete",
            post(routes_albums::smart_delete),
        )
        .route(
            "/api/v1/photo/smart-rules/items",
            get(routes_albums::smart_items),
        )
        .route("/api/v1/photo/filter", post(routes_albums::filter))
        // delete / cleanup / trash / phash
        .route("/api/v1/photo/delete", post(routes_cleanup::photo_delete))
        .route(
            "/api/v1/photo/cleanup/preview",
            post(routes_cleanup::cleanup_preview),
        )
        .route(
            "/api/v1/photo/cleanup/apply",
            post(routes_cleanup::cleanup_apply),
        )
        .route(
            "/api/v1/photo/cleanup/undo",
            post(routes_cleanup::cleanup_undo),
        )
        .route(
            "/api/v1/photo/cleanup/batches",
            get(routes_cleanup::cleanup_batches),
        )
        .route(
            "/api/v1/photo/cleanup/md5",
            post(routes_cleanup::cleanup_md5),
        )
        .route(
            "/api/v1/photo/cleanup/phash/status",
            get(routes_cleanup::phash_status),
        )
        .route(
            "/api/v1/photo/cleanup/phash/scan",
            post(routes_cleanup::phash_scan),
        )
        .route("/api/v1/photo/trash", get(routes_cleanup::trash_list))
        .route(
            "/api/v1/photo/trash/batches",
            get(routes_cleanup::trash_batches),
        )
        .route(
            "/api/v1/photo/trash/restore",
            post(routes_cleanup::trash_restore),
        )
        .route(
            "/api/v1/photo/trash/empty",
            post(routes_cleanup::trash_empty),
        )
}

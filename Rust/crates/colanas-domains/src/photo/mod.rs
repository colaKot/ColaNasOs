//! photo 域核心（P4-T1）：库 / 时间轴 / 搜索 / 相册 / 智能规则 / 清理 / 回收站 / pHash / 扫描。
#![allow(clippy::all, dead_code, unused_imports, unused_variables)]

pub mod ai;
pub mod album_rules;
pub mod assistant;
pub mod background;
pub mod captions;
pub mod content_md5;
pub mod deleted_fp;
pub mod exif;
pub mod geo;
pub mod growth;
pub mod home;
pub mod journey;
pub mod label_backup;
pub mod library_watch;
pub mod memories;
pub mod retrieval;
pub mod routes_albums;
pub mod routes_backup;
pub mod routes_cleanup;
pub mod routes_faces;
pub mod routes_geo;
pub mod routes_library;
pub mod routes_live;
pub mod routes_map;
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
use axum::routing::{get, post, put};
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
        "GET",
        "/api/v1/photo/map/bounds",
        RouteMeta::new("photo:read")
            .schema("photo.map_bounds")
            .error_schemas(E400),
    );
    m(
        "GET",
        "/api/v1/photo/map/journey",
        RouteMeta::new("photo:read")
            .schema("photo.map_journey")
            .error_schemas(E400),
    );
    m(
        "GET",
        "/api/v1/photo/map/cells",
        RouteMeta::new("photo:read")
            .schema("photo.map_cells")
            .error_schemas(E400),
    );
    m(
        "GET",
        "/api/v1/photo/map/place",
        RouteMeta::new("photo:read").schema("photo.map_place"),
    );
    m(
        "GET",
        "/api/v1/photo/map/tile-servers",
        RouteMeta::new("photo:read"),
    );
    m(
        "POST",
        "/api/v1/photo/map/tile-servers/current",
        RouteMeta::new("photo:write")
            .schema("photo.map_tile_server")
            .error_schemas(E400),
    );
    // P4-T4j: 成长轨迹
    m(
        "GET",
        "/api/v1/photo/growth/persons",
        RouteMeta::new("photo:read").schema("photo.growth_person_query"),
    );
    m(
        "GET",
        "/api/v1/photo/growth/items",
        RouteMeta::new("photo:read")
            .schema("photo.growth_items_query")
            .error_schemas(E400),
    );
    m(
        "GET",
        "/api/v1/photo/growth/stage/photos",
        RouteMeta::new("photo:read")
            .schema("photo.growth_stage_photos_query")
            .error_schemas(E400),
    );
    m(
        "GET",
        "/api/v1/photo/growth/stage/photos/batch",
        RouteMeta::new("photo:read")
            .schema("photo.growth_batch_query")
            .error_schemas(E400),
    );
    m(
        "GET",
        "/api/v1/photo/growth/stage/candidates",
        RouteMeta::new("photo:read")
            .schema("photo.growth_candidates_query")
            .error_schemas(E400),
    );
    m(
        "POST",
        "/api/v1/photo/growth/stage/repin",
        RouteMeta::new("photo:write")
            .schema("photo.growth_repin_body")
            .error_schemas(E400),
    );
    m(
        "POST",
        "/api/v1/photo/growth/rebuild",
        RouteMeta::new("photo:write")
            .schema("photo.growth_rebuild_body")
            .error_schemas(E400),
    );
    // P4-T4i: 相册助手 / 模型 API / 热搜推荐
    m(
        "GET",
        "/api/v1/photo/ai/model-api",
        RouteMeta::new("photo:read"),
    );
    m(
        "POST",
        "/api/v1/photo/ai/model-api",
        RouteMeta::new("system:write").schema("photo.model_api_body"),
    );
    m(
        "POST",
        "/api/v1/photo/ai/model-api/test",
        RouteMeta::new("photo:read").schema("photo.model_api_test_body"),
    );
    m(
        "POST",
        "/api/v1/photo/ai/ask",
        RouteMeta::new("photo:read").schema("photo.ask_body"),
    );
    m(
        "POST",
        "/api/v1/photo/search/hot",
        RouteMeta::new("photo:read").schema("photo.search_hot_body"),
    ); // P4-T4h: 相册首页看板 / 那年今日 / 时光对照
    m(
        "GET",
        "/api/v1/photo/home/summary",
        RouteMeta::new("photo:read"),
    );
    m(
        "GET",
        "/api/v1/photo/on-this-day",
        RouteMeta::new("photo:read").schema("photo.on_this_day_query"),
    );
    m(
        "GET",
        "/api/v1/photo/time-contrast",
        RouteMeta::new("photo:read").schema("photo.on_this_day_query"),
    ); // P4-T4g: 检索联想 / 人物关系 / 回收站操作 / 操作日志 / 人脸重扫预览 / 单张重识别
    m(
        "POST",
        "/api/v1/photo/search/suggest",
        RouteMeta::new("photo:read").schema("photo.search_suggest"),
    );
    m(
        "GET",
        "/api/v1/photo/faces/relations",
        RouteMeta::new("photo:read").schema("photo.faces_relations"),
    );
    m(
        "POST",
        "/api/v1/photo/trash/preview",
        RouteMeta::new("photo:read").schema("photo.trash_ids"),
    );
    m(
        "POST",
        "/api/v1/photo/trash/apply",
        RouteMeta::new("photo:write")
            .schema("photo.trash_ids")
            .error_schemas(E400),
    );
    m(
        "POST",
        "/api/v1/photo/operation/undo",
        RouteMeta::new("photo:write")
            .schema("photo.operation_undo")
            .error_schemas(&[404, 409]),
    );
    m(
        "GET",
        "/api/v1/photo/operation/recent",
        RouteMeta::new("photo:read").schema("photo.operation_recent"),
    );
    m(
        "POST",
        "/api/v1/photo/faces/rescan/preview",
        RouteMeta::new("photo:read"),
    );
    m(
        "POST",
        "/api/v1/photo/ai/rerun",
        RouteMeta::new("photo:write")
            .schema("photo.ai_rerun")
            .error_schemas(&[400, 404]),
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
    // P4-T4k: 人脸簇管理 15 路由
    m(
        "GET",
        "/api/v1/photo/faces/clusters",
        RouteMeta::new("photo:read").schema("photo.face_clusters"),
    );
    m(
        "GET",
        "/api/v1/photo/faces",
        RouteMeta::new("photo:read").schema("photo.faces"),
    );
    m(
        "GET",
        "/api/v1/photo/face/image",
        RouteMeta::new("photo:read").schema("photo.face_image"),
    );
    m(
        "POST",
        "/api/v1/photo/faces/backfill",
        RouteMeta::new("photo:write").schema("photo.face_backfill"),
    );
    m(
        "POST",
        "/api/v1/photo/faces/dissolve",
        RouteMeta::new("photo:write")
            .schema("photo.face_dissolve")
            .error_schemas(E404),
    );
    m(
        "POST",
        "/api/v1/photo/faces/hide",
        RouteMeta::new("photo:write").schema("photo.face_hide"),
    );
    m(
        "POST",
        "/api/v1/photo/faces/sweep",
        RouteMeta::new("photo:write").schema("photo.face_sweep"),
    );
    m(
        "POST",
        "/api/v1/photo/faces/name",
        RouteMeta::new("photo:write")
            .schema("photo.face_name")
            .error_schemas(E404),
    );
    m(
        "POST",
        "/api/v1/photo/faces/merge",
        RouteMeta::new("photo:write")
            .schema("photo.face_merge")
            .error_schemas(E400),
    );
    m(
        "POST",
        "/api/v1/photo/faces/move",
        RouteMeta::new("photo:write")
            .schema("photo.face_move")
            .error_schemas(E400),
    );
    m(
        "POST",
        "/api/v1/photo/faces/batch-move",
        RouteMeta::new("photo:write")
            .schema("photo.face_batch_move")
            .error_schemas(E400),
    );
    m(
        "POST",
        "/api/v1/photo/faces/batch-remove",
        RouteMeta::new("photo:write")
            .schema("photo.face_batch_remove")
            .error_schemas(E400),
    );
    m(
        "POST",
        "/api/v1/photo/faces/cover",
        RouteMeta::new("photo:write")
            .schema("photo.face_cover")
            .error_schemas(E400),
    );
    m(
        "POST",
        "/api/v1/photo/faces/merge-candidates",
        RouteMeta::new("photo:write").schema("photo.face_merge_candidates"),
    );
    m(
        "POST",
        "/api/v1/photo/faces/merge-undo",
        RouteMeta::new("photo:write").schema("photo.face_merge_undo"),
    );
    // P4-T4m: 记忆 10 路由
    m(
        "GET",
        "/api/v1/photo/memories/day-frames",
        RouteMeta::new("photo:read").schema("photo.day_frames_query"),
    );
    m(
        "GET",
        "/api/v1/photo/memories/chapters",
        RouteMeta::new("photo:read").schema("photo.chapter_query"),
    );
    m(
        "GET",
        "/api/v1/photo/memories/tickets",
        RouteMeta::new("photo:read")
            .schema("photo.tickets_query")
            .error_schemas(&[503]),
    );
    m(
        "GET",
        "/api/v1/photo/memories/year-report",
        RouteMeta::new("photo:read").schema("photo.year_report_query"),
    );
    m(
        "GET",
        "/api/v1/photo/memories",
        RouteMeta::new("photo:read").schema("photo.memories_query"),
    );
    m(
        "POST",
        "/api/v1/photo/memories/save",
        RouteMeta::new("photo:write").schema("photo.memory_save_body"),
    );
    m(
        "POST",
        "/api/v1/photo/memories/ignore",
        RouteMeta::new("photo:write").schema("photo.memory_target_body"),
    );
    m(
        "POST",
        "/api/v1/photo/memories/restore",
        RouteMeta::new("photo:write").schema("photo.memory_target_body"),
    );
    m(
        "POST",
        "/api/v1/photo/memories/remove",
        RouteMeta::new("photo:write").schema("photo.memory_target_body"),
    );
    m(
        "POST",
        "/api/v1/photo/memories/save-many",
        RouteMeta::new("photo:write"),
    );
    // P4-T4l: 旅程回放 14 路由
    m(
        "GET",
        "/api/v1/photo/journey/trips",
        RouteMeta::new("photo:read")
            .schema("photo.journey_trips_query")
            .error_schemas(E400),
    );
    m(
        "GET",
        "/api/v1/photo/journey/trips/{id}",
        RouteMeta::new("photo:read").error_schemas(E400_404),
    );
    m(
        "GET",
        "/api/v1/photo/journey/trips/{id}/frames",
        RouteMeta::new("photo:read")
            .schema("photo.journey_frames_query")
            .error_schemas(E400_404),
    );
    m(
        "POST",
        "/api/v1/photo/journey/trips/{id}/rename",
        RouteMeta::new("photo:write")
            .schema("photo.journey_rename_body")
            .error_schemas(E400_404),
    );
    m(
        "POST",
        "/api/v1/photo/journey/trips/{id}/hide",
        RouteMeta::new("photo:write")
            .schema("photo.journey_hide_body")
            .error_schemas(E400_404),
    );
    m(
        "POST",
        "/api/v1/photo/journey/trips/merge",
        RouteMeta::new("photo:write")
            .schema("photo.journey_merge_body")
            .error_schemas(E400_404),
    );
    m(
        "POST",
        "/api/v1/photo/journey/trips/{id}/split",
        RouteMeta::new("photo:write")
            .schema("photo.journey_split_body")
            .error_schemas(E400_404),
    );
    m(
        "POST",
        "/api/v1/photo/journey/trips/{id}/stops/{stopId}/rename",
        RouteMeta::new("photo:write")
            .schema("photo.journey_stop_rename_body")
            .error_schemas(E400_404),
    );
    m(
        "GET",
        "/api/v1/photo/journey/state",
        RouteMeta::new("photo:read").error_schemas(E400),
    );
    m(
        "POST",
        "/api/v1/photo/journey/trips/{id}/dissolve",
        RouteMeta::new("photo:write").error_schemas(E400_404),
    );
    m(
        "GET",
        "/api/v1/photo/journey/regions",
        RouteMeta::new("photo:read"),
    );
    m(
        "GET",
        "/api/v1/photo/journey/home",
        RouteMeta::new("photo:read"),
    );
    m(
        "PUT",
        "/api/v1/photo/journey/home",
        RouteMeta::new("photo:write")
            .schema("photo.journey_home_body")
            .error_schemas(E400),
    );
    m(
        "POST",
        "/api/v1/photo/journey/rebuild",
        RouteMeta::new("photo:write").error_schemas(E400),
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
    // P4-T4：媒体库目录监控接线（本地 notify / 远程轮询 / 6h 周期校验）；先注册再后台 refresh
    let lib_watch = library_watch::bind(state);
    state
        .lib_watch
        .register("photo", Arc::new(lib_watch.clone()));
    lib_watch.kick_refresh();
    // P4-T4：相册 320px 缩略图后台预热（对齐 TS journey 注册时 kickJourneyThumbPrewarm）
    crate::files::thumb_prewarm::kick(state);
    // P4-T4g：内核启动后台任务（AI 自动续跑 / 内容指纹回填 / 回收站过期清理）
    if state.background.enabled {
        background::spawn_startup(state);
    }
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
        .route("/api/v1/photo/map/bounds", get(routes_map::map_bounds))
        .route("/api/v1/photo/map/journey", get(routes_map::map_journey))
        .route("/api/v1/photo/map/cells", get(routes_map::map_cells))
        .route("/api/v1/photo/map/place", get(routes_map::map_place))
        .route(
            "/api/v1/photo/map/tile-servers",
            get(routes_map::map_tile_servers),
        )
        .route(
            "/api/v1/photo/map/tile-servers/current",
            post(routes_map::map_tile_server_set),
        )
        // P4-T4j: 成长轨迹
        .route("/api/v1/photo/growth/persons", get(growth::persons))
        .route("/api/v1/photo/growth/items", get(growth::items))
        .route(
            "/api/v1/photo/growth/stage/photos",
            get(growth::stage_photos),
        )
        .route(
            "/api/v1/photo/growth/stage/photos/batch",
            get(growth::stage_photos_batch),
        )
        .route(
            "/api/v1/photo/growth/stage/candidates",
            get(growth::stage_candidates),
        )
        .route(
            "/api/v1/photo/growth/stage/repin",
            post(growth::stage_repin),
        )
        .route("/api/v1/photo/growth/rebuild", post(growth::rebuild))
        // P4-T4i: 相册助手 / 模型 API / 热搜推荐
        .route(
            "/api/v1/photo/ai/model-api",
            get(assistant::model_api_get).post(assistant::model_api_set),
        )
        .route(
            "/api/v1/photo/ai/model-api/test",
            post(assistant::model_api_test),
        )
        .route("/api/v1/photo/ai/ask", post(assistant::ask))
        .route("/api/v1/photo/search/hot", post(assistant::search_hot)) // P4-T4h: 相册首页看板 / 那年今日 / 时光对照
        .route("/api/v1/photo/home/summary", get(home::home_summary))
        .route("/api/v1/photo/on-this-day", get(home::on_this_day))
        .route("/api/v1/photo/time-contrast", get(home::time_contrast))
        // P4-T4g: 检索联想 / 人物关系 / 回收站操作 / 操作日志 / 人脸重扫预览 / 单张重识别
        .route(
            "/api/v1/photo/search/suggest",
            post(retrieval::search_suggest),
        )
        .route(
            "/api/v1/photo/faces/relations",
            get(retrieval::faces_relations),
        )
        .route(
            "/api/v1/photo/trash/preview",
            post(retrieval::trash_preview),
        )
        .route("/api/v1/photo/trash/apply", post(retrieval::trash_apply))
        .route(
            "/api/v1/photo/operation/undo",
            post(retrieval::operation_undo),
        )
        .route(
            "/api/v1/photo/operation/recent",
            get(retrieval::operation_recent),
        )
        .route(
            "/api/v1/photo/faces/rescan/preview",
            post(retrieval::faces_rescan_preview),
        )
        .route("/api/v1/photo/ai/rerun", post(retrieval::ai_rerun))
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
        // P4-T4k: 人脸簇管理 15 路由
        .route(
            "/api/v1/photo/faces/clusters",
            get(routes_faces::face_clusters),
        )
        .route("/api/v1/photo/faces", get(routes_faces::faces_list))
        .route("/api/v1/photo/face/image", get(routes_faces::face_image))
        .route(
            "/api/v1/photo/faces/backfill",
            post(routes_faces::face_backfill),
        )
        .route(
            "/api/v1/photo/faces/dissolve",
            post(routes_faces::face_dissolve),
        )
        .route("/api/v1/photo/faces/hide", post(routes_faces::face_hide))
        .route("/api/v1/photo/faces/sweep", post(routes_faces::face_sweep))
        .route("/api/v1/photo/faces/name", post(routes_faces::face_name))
        .route("/api/v1/photo/faces/merge", post(routes_faces::face_merge))
        .route("/api/v1/photo/faces/move", post(routes_faces::face_move))
        .route(
            "/api/v1/photo/faces/batch-move",
            post(routes_faces::face_batch_move),
        )
        .route(
            "/api/v1/photo/faces/batch-remove",
            post(routes_faces::face_batch_remove),
        )
        .route("/api/v1/photo/faces/cover", post(routes_faces::face_cover))
        .route(
            "/api/v1/photo/faces/merge-candidates",
            post(routes_faces::face_merge_candidates),
        )
        .route(
            "/api/v1/photo/faces/merge-undo",
            post(routes_faces::face_merge_undo),
        )
        // P4-T4m: 记忆 10 路由
        .route(
            "/api/v1/photo/memories/day-frames",
            get(memories::day_frames),
        )
        .route("/api/v1/photo/memories/chapters", get(memories::chapters))
        .route("/api/v1/photo/memories/tickets", get(memories::tickets))
        .route(
            "/api/v1/photo/memories/year-report",
            get(memories::year_report),
        )
        .route("/api/v1/photo/memories", get(memories::memories_list))
        .route("/api/v1/photo/memories/save", post(memories::memory_save))
        .route(
            "/api/v1/photo/memories/ignore",
            post(memories::memory_ignore),
        )
        .route(
            "/api/v1/photo/memories/restore",
            post(memories::memory_restore),
        )
        .route(
            "/api/v1/photo/memories/remove",
            post(memories::memory_remove),
        )
        .route(
            "/api/v1/photo/memories/save-many",
            post(memories::memory_save_many),
        )
        // P4-T4l: 旅程回放 14 路由
        .route("/api/v1/photo/journey/trips", get(journey::journey_trips))
        .route(
            "/api/v1/photo/journey/trips/{id}",
            get(journey::journey_trip),
        )
        .route(
            "/api/v1/photo/journey/trips/{id}/frames",
            get(journey::journey_frames),
        )
        .route(
            "/api/v1/photo/journey/trips/{id}/rename",
            post(journey::journey_rename),
        )
        .route(
            "/api/v1/photo/journey/trips/{id}/hide",
            post(journey::journey_hide),
        )
        .route(
            "/api/v1/photo/journey/trips/merge",
            post(journey::journey_merge),
        )
        .route(
            "/api/v1/photo/journey/trips/{id}/split",
            post(journey::journey_split),
        )
        .route(
            "/api/v1/photo/journey/trips/{id}/stops/{stopId}/rename",
            post(journey::journey_stop_rename),
        )
        .route("/api/v1/photo/journey/state", get(journey::journey_state))
        .route(
            "/api/v1/photo/journey/trips/{id}/dissolve",
            post(journey::journey_dissolve),
        )
        .route(
            "/api/v1/photo/journey/regions",
            get(journey::journey_regions),
        )
        .route(
            "/api/v1/photo/journey/home",
            get(journey::journey_home_get).put(journey::journey_home_put),
        )
        .route(
            "/api/v1/photo/journey/rebuild",
            post(journey::journey_rebuild),
        )
}

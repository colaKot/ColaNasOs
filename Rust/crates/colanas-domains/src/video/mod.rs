//! video 域（迁移自 `src/modules/video/**`）。
//!
//! 体量很大（TS ≈800KB、83 条路由 + 12 种任务），P3-T3 按子片推进：
//! - **P3-T3a（本片，10 条路由）**：合集（6）+ 智能合集（2）+ 筛选面板（1）+ 全局搜索（1）；
//!   以及 `util`（MediaRow / toItem / 片名兜底）、`sources`（来源 / 离线 SMB / 可见性 SQL）、
//!   `series_sql`、`jp_filter`、`actor_avatars`、`cards` 等公共底座。
//! - 其余 73 条路由与 12 种 `video.*` 任务在 P3-T3b+ 继续拆分迁移。

pub mod actor_avatars;
pub mod cards;
pub mod collections;
pub mod facets;
pub mod jp_filter;
pub mod search;
pub mod series_sql;
pub mod smart_albums;
pub mod sources;
pub mod util;

use std::sync::Arc;

use axum::Router;
use axum::extract::Request;
use colanas_core::auth::TokenPayload;
use colanas_core::json_util::js_string;
use colanas_http::meta::RouteMeta;
use colanas_http::state::{AuthUser, KernelState};
use serde_json::{Map, Value};

const ERROR_SCHEMAS_400: &[u16] = &[400];
const ERROR_SCHEMAS_404: &[u16] = &[404];
const ERROR_SCHEMAS_400_404: &[u16] = &[400, 404];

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
}

/// video 域路由（未迁移的分片暂不注册，继续落到 404，与占位状态一致）
pub fn router(state: &Arc<KernelState>) -> Router<Arc<KernelState>> {
    register_metas(state);
    Router::new()
        .merge(collections::routes())
        .merge(smart_albums::routes())
        .merge(facets::routes())
        .merge(search::routes())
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

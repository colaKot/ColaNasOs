//! PT 域（P3-T5）：站点、搜索、订阅、择种规则、Transmission 下载台账、限速与内置 Web UI 代理。

pub mod core;
pub mod daemon;
pub mod http;
pub mod mteam;
pub mod routes_downloads;
pub mod routes_jobs;
pub mod routes_sites;
pub mod search;
pub mod selection;
pub mod shared;
pub mod transmission;
pub mod webui;

use std::sync::Arc;

use axum::Router;
use axum::routing::{get, post};
use colanas_http::meta::RouteMeta;
use colanas_http::state::KernelState;

const E400: &[u16] = &[400];
const E404: &[u16] = &[404];
const E400_404: &[u16] = &[400, 404];

pub async fn on_shutdown() {
    routes_jobs::on_shutdown().await;
}

fn register_metas(state: &KernelState) {
    let m = |method: &str, path: &str, meta: RouteMeta| state.register_meta(method, path, meta);
    // 站点
    m("GET", "/api/v1/pt/sites", RouteMeta::new("pt:read"));
    m(
        "POST",
        "/api/v1/pt/sites/{id}/test",
        RouteMeta::new("pt:read"),
    );
    m(
        "POST",
        "/api/v1/pt/sites/upsert",
        RouteMeta::new("pt:write")
            .schema("pt.site_upsert")
            .error_schemas(E400_404),
    );
    m(
        "POST",
        "/api/v1/pt/sites/delete",
        RouteMeta::new("pt:write").schema("pt.site_delete"),
    );
    // 搜索 / 订阅 / 规则
    m(
        "POST",
        "/api/v1/pt/search",
        RouteMeta::new("pt:read").schema("pt.search"),
    );
    m("GET", "/api/v1/pt/subscriptions", RouteMeta::new("pt:read"));
    m(
        "POST",
        "/api/v1/pt/subscriptions/upsert",
        RouteMeta::new("pt:write").schema("pt.subscription_upsert"),
    );
    m(
        "POST",
        "/api/v1/pt/rules/list",
        RouteMeta::new("pt:read").schema("pt.rules_list"),
    );
    m(
        "POST",
        "/api/v1/pt/rules/add",
        RouteMeta::new("pt:write").schema("pt.rule_add"),
    );
    m(
        "POST",
        "/api/v1/pt/rules/update",
        RouteMeta::new("pt:write")
            .schema("pt.rule_update")
            .error_schemas(E404),
    );
    m(
        "POST",
        "/api/v1/pt/rules/delete",
        RouteMeta::new("pt:write").schema("pt.rule_delete"),
    );
    m(
        "POST",
        "/api/v1/pt/subscriptions/delete",
        RouteMeta::new("pt:write").schema("pt.subscription_delete"),
    );
    m(
        "POST",
        "/api/v1/pt/subscriptions/run",
        RouteMeta::new("pt:write")
            .schema("pt.subscription_run")
            .error_schemas(E404),
    );
    // 台账 / Transmission
    m("GET", "/api/v1/pt/downloads", RouteMeta::new("pt:read"));
    m("GET", "/api/v1/pt/torrents", RouteMeta::new("pt:read"));
    m(
        "GET",
        "/api/v1/pt/torrents/peers",
        RouteMeta::new("pt:read"),
    );
    m("GET", "/api/v1/pt/torrents/net", RouteMeta::new("pt:read"));
    m("GET", "/api/v1/pt/connection", RouteMeta::new("pt:read"));
    m("POST", "/api/v1/pt/connection", RouteMeta::new("pt:write"));
    m(
        "POST",
        "/api/v1/pt/downloads/action",
        RouteMeta::new("pt:write")
            .schema("pt.download_action")
            .error_schemas(E400_404),
    );
    m(
        "POST",
        "/api/v1/pt/torrents/action",
        RouteMeta::new("pt:write")
            .schema("pt.torrent_action")
            .error_schemas(E400),
    );
    // 限速 / 设置
    m("GET", "/api/v1/pt/limit-rules", RouteMeta::new("pt:read"));
    m(
        "POST",
        "/api/v1/pt/limit-rules",
        RouteMeta::new("pt:write").schema("pt.limit_rules_set"),
    );
    m(
        "POST",
        "/api/v1/pt/speed-limit",
        RouteMeta::new("pt:write")
            .schema("pt.speed_limit")
            .error_schemas(E400),
    );
    m(
        "GET",
        "/api/v1/pt/download/settings",
        RouteMeta::new("pt:read"),
    );
    m(
        "POST",
        "/api/v1/pt/download/settings",
        RouteMeta::new("pt:write")
            .schema("pt.download_settings_set")
            .error_schemas(E400),
    );
    m(
        "POST",
        "/api/v1/pt/settings",
        RouteMeta::new("pt:write").schema("pt.settings_set"),
    );
    m(
        "POST",
        "/api/v1/pt/transmission/test",
        RouteMeta::new("pt:read"),
    );
    // 预览 / 提交 / 收藏
    m(
        "POST",
        "/api/v1/pt/downloads/preview",
        RouteMeta::new("pt:read")
            .schema("pt.download_preview")
            .error_schemas(E400_404),
    );
    m(
        "POST",
        "/api/v1/pt/downloads/submit",
        RouteMeta::new("pt:write")
            .schema("pt.download_submit")
            .error_schemas(E404),
    );
    m(
        "POST",
        "/api/v1/pt/downloads/sync-status",
        RouteMeta::new("pt:write"),
    );
    m(
        "GET",
        "/api/v1/pt/favorites",
        RouteMeta::new("pt:read").schema("pt.favorites_query"),
    );
    m(
        "POST",
        "/api/v1/pt/favorites/scan",
        RouteMeta::new("pt:write"),
    );
}

pub fn router(state: &Arc<KernelState>) -> Router<Arc<KernelState>> {
    register_metas(state);
    routes_jobs::init(state);
    Router::new()
        .route("/api/v1/pt/sites", get(routes_sites::site_list))
        .route("/api/v1/pt/sites/{id}/test", post(routes_sites::site_test))
        .route("/api/v1/pt/sites/upsert", post(routes_sites::site_upsert))
        .route("/api/v1/pt/sites/delete", post(routes_sites::site_delete))
        .route("/api/v1/pt/search", post(routes_sites::search_handler))
        .route(
            "/api/v1/pt/subscriptions",
            get(routes_sites::subscription_list),
        )
        .route(
            "/api/v1/pt/subscriptions/upsert",
            post(routes_sites::subscription_upsert),
        )
        .route(
            "/api/v1/pt/subscriptions/delete",
            post(routes_sites::subscription_delete),
        )
        .route(
            "/api/v1/pt/subscriptions/run",
            post(routes_sites::subscription_run),
        )
        .route("/api/v1/pt/rules/list", post(routes_sites::rules_list))
        .route("/api/v1/pt/rules/add", post(routes_sites::rule_add))
        .route("/api/v1/pt/rules/update", post(routes_sites::rule_update))
        .route("/api/v1/pt/rules/delete", post(routes_sites::rule_delete))
        .route(
            "/api/v1/pt/downloads",
            get(routes_downloads::downloads_list),
        )
        .route(
            "/api/v1/pt/downloads/action",
            post(routes_downloads::downloads_action),
        )
        .route(
            "/api/v1/pt/downloads/preview",
            post(routes_jobs::downloads_preview),
        )
        .route(
            "/api/v1/pt/downloads/submit",
            post(routes_jobs::downloads_submit),
        )
        .route(
            "/api/v1/pt/downloads/sync-status",
            post(routes_jobs::downloads_sync_status),
        )
        .route("/api/v1/pt/torrents", get(routes_downloads::torrents_list))
        .route(
            "/api/v1/pt/torrents/peers",
            get(routes_downloads::torrents_peers),
        )
        .route(
            "/api/v1/pt/torrents/net",
            get(routes_downloads::torrents_net),
        )
        .route(
            "/api/v1/pt/torrents/action",
            post(routes_downloads::torrents_action),
        )
        .route(
            "/api/v1/pt/connection",
            get(routes_downloads::connection_get).post(routes_downloads::connection_set),
        )
        .route(
            "/api/v1/pt/limit-rules",
            get(routes_downloads::limit_rules_get).post(routes_downloads::limit_rules_set),
        )
        .route(
            "/api/v1/pt/speed-limit",
            post(routes_downloads::speed_limit),
        )
        .route(
            "/api/v1/pt/download/settings",
            get(routes_downloads::download_settings_get)
                .post(routes_downloads::download_settings_set),
        )
        .route(
            "/api/v1/pt/settings",
            post(routes_downloads::pt_settings_set),
        )
        .route(
            "/api/v1/pt/transmission/test",
            post(routes_downloads::transmission_test),
        )
        .route("/api/v1/pt/favorites", get(routes_jobs::favorites_list))
        .route(
            "/api/v1/pt/favorites/scan",
            post(routes_jobs::favorites_scan),
        )
        .merge(webui::routes())
}

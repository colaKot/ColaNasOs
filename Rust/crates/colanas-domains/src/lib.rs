// ApiError 作为 HTTP 边界错误统一类型（与 colanas-http 同约定）：不装箱，便于 ? 直白传播。
#![allow(clippy::result_large_err)]

//! colanas-domains：16 个域模块 + 拓扑挂载（与 `src/modules/<域>` 一一对应，路由由 `routers()` 注册）。
//!
//! 实测 `dependsOn` 只有两条：`video → ['photo']`、`offline-download → ['files','video']`，
//! 其余 14 域为空（见计划书 §7 依赖顺序说明）。

use std::sync::Arc;

use axum::Router;
use colanas_core::module::DomainCtx;
use colanas_core::module::DomainModule;
use colanas_core::module::{MountOutcome, mount};
use colanas_http::state::KernelState;

pub use colanas_core::module::ModuleFuture;

pub mod accounts;
pub mod ai_access;
pub mod blog;
pub mod collate;
pub mod discover;
pub mod discover_remote;
pub mod files;
pub mod integrations;
pub mod library_watch;
pub mod monitor;
pub mod music;
pub mod offline_download;
pub mod photo;
pub mod pt;
pub mod pty;
pub mod rss;
pub mod sync;
pub mod sync_plan;
pub mod sync_versions;
pub mod system;
pub mod transfer;
pub mod update;
pub mod video;
pub mod video_player;

/// 全部 16 个域的 Rust 路由（与 TS 内核 OpenAPI 路由 1:1，见 contracts/openapi.json）。
pub fn routers(state: &Arc<KernelState>) -> Vec<Router<Arc<KernelState>>> {
    vec![
        files::router(state),
        transfer::router(state),
        system::router(state),
        integrations::router(state),
        ai_access::router(state),
        accounts::router(state),
        sync::router(state),
        rss::router(state),
        discover::router(state),
        video::router(state),
        video_player::router(state),
        music::router(state),
        pt::router(state),
        photo::router(state),
        blog::router(state),
        offline_download::router(state),
    ]
}

pub struct PlaceholderModule {
    id: &'static str,
    deps: &'static [&'static str],
}

impl DomainModule for PlaceholderModule {
    fn id(&self) -> &'static str {
        self.id
    }

    fn depends_on(&self) -> &'static [&'static str] {
        self.deps
    }
}

/// 16 个域模块的拓扑元数据（id 与 `src/modules/<域>/index.ts` 逐字一致；
/// 名称保留 `PlaceholderModule` 仅为兼容既有引用，实际路由已由 `routers()` 全量注册）。
pub fn modules() -> Vec<Arc<dyn DomainModule>> {
    vec![
        Arc::new(PlaceholderModule {
            id: "accounts",
            deps: &[],
        }),
        Arc::new(PlaceholderModule {
            id: "files",
            deps: &[],
        }),
        Arc::new(PlaceholderModule {
            id: "photo",
            deps: &[],
        }),
        Arc::new(PlaceholderModule {
            id: "video",
            deps: &["photo"],
        }),
        Arc::new(PlaceholderModule {
            id: "videoPlayer",
            deps: &[],
        }),
        Arc::new(PlaceholderModule {
            id: "music",
            deps: &[],
        }),
        Arc::new(PlaceholderModule {
            id: "pt",
            deps: &[],
        }),
        Arc::new(PlaceholderModule {
            id: "blog",
            deps: &[],
        }),
        Arc::new(PlaceholderModule {
            id: "offline-download",
            deps: &["files", "video"],
        }),
        Arc::new(PlaceholderModule {
            id: "sync",
            deps: &[],
        }),
        Arc::new(PlaceholderModule {
            id: "rss",
            deps: &[],
        }),
        Arc::new(PlaceholderModule {
            id: "discover",
            deps: &[],
        }),
        Arc::new(PlaceholderModule {
            id: "system",
            deps: &[],
        }),
        Arc::new(PlaceholderModule {
            id: "transfer",
            deps: &[],
        }),
        Arc::new(PlaceholderModule {
            id: "integrations",
            deps: &[],
        }),
        Arc::new(PlaceholderModule {
            id: "ai-access",
            deps: &[],
        }),
    ]
}

/// 挂载全部 16 个域模块（拓扑排序 → 逐个 register → 失败降级）。
pub async fn mount_all(ctx: &DomainCtx) -> Result<MountOutcome, String> {
    mount(&modules(), ctx).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sixteen_domains_with_two_dependency_edges() {
        let mods = modules();
        assert_eq!(mods.len(), 16);
        let ids: Vec<&str> = mods.iter().map(|m| m.id()).collect();
        assert!(ids.contains(&"offline-download"));
        assert!(ids.contains(&"videoPlayer"));
        assert!(ids.contains(&"ai-access"));

        let mut edges = 0;
        for m in &mods {
            edges += m.depends_on().len();
            for d in m.depends_on() {
                assert!(ids.contains(d), "unknown dependency {d}");
            }
        }
        assert_eq!(edges, 3, "video→photo + offline-download→files,video");
    }
}

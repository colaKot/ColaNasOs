//! AI 记忆：把 `ai-memory`（独立二进制，MIT）当作 sidecar 托管（与内置 Transmission 同构），
//! 并对外提供带鉴权的 `/api/v1/ai-memory/*` 内核接口（状态 / 配置 / 启停 / 只读浏览 / MCP 代理）。
//!
//! 不修改 ai-memory 源码；root bearer token 只在内核内存里用于内核 → sidecar，不出现在任何响应。

pub mod api;
pub mod config;
pub mod daemon;
pub mod mcp;
pub mod tools;

use std::sync::Arc;

use axum::Router;
use colanas_http::state::KernelState;

/// AI 记忆域路由（由 `colanas-server` 并入 `build_router` 的 domains 列表，从而套上统一中间件）。
pub fn router(state: &Arc<KernelState>) -> Router<Arc<KernelState>> {
    api::router(state)
}

/// 内核就绪后后台拉起 sidecar（`enabled && autoStart`），不阻塞 `/ready`。
///
/// 只在外壳托管的正式启动（`COLANAS_SHELL_EXE` 非空）里自动拉起：
/// 测试（kernel-diff 等）与手动 `serve` 不会自动起进程，避免污染测试数据目录 /
/// 抢 49374 端口；界面上的「启动」按钮走 `POST /api/v1/ai-memory/start` 按需拉起。
pub fn spawn_autostart(state: Arc<KernelState>) {
    if std::env::var("COLANAS_AI_MEMORY_DISABLE").ok().as_deref() == Some("1") {
        return;
    }
    let shell_hosted = std::env::var("COLANAS_SHELL_EXE")
        .ok()
        .filter(|s| !s.is_empty())
        .is_some();
    if !shell_hosted {
        return;
    }
    let cfg = config::load(&state);
    if !cfg.enabled || !cfg.auto_start {
        return;
    }
    tokio::spawn(async move {
        let _ = tokio::task::spawn_blocking(move || {
            let _ = daemon::ensure_started(&state);
        })
        .await;
    });
}

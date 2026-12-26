//! 路由元数据与鉴权常量（逐条照抄 `kernel/index.ts`，不得自行推导）。

use colanas_core::access_policy::PathAction;

/// 无需认证的路径（13 条，含已下线模块遗留的 share/info、share/download，照抄）
pub const PUBLIC_PATHS: &[&str] = &[
    "/health",
    "/ready",
    "/openapi.json",
    "/api/v1/auth/dev-token",
    "/api/v1/auth/login",
    "/api/v1/auth/device/code",
    "/api/v1/auth/device/status",
    "/api/v1/auth/device/cancel",
    "/device",
    "/api/v1/auth/bootstrap",
    "/api/v1/share/info",
    "/api/v1/share/download",
    "/api/v1/music/compat/lastfm/link/callback",
];

/// 允许 `?token=` 认证的路径（13 条，外部播放器 / `<img>` / WebSocket 带不了请求头）
pub const QUERY_TOKEN_PATHS: &[&str] = &[
    "/api/v1/video/stream",
    "/api/v1/music/stream",
    "/api/v1/music/compat/stream",
    "/api/v1/book/file",
    "/api/v1/mount/download",
    "/api/v1/blog/audio",
    "/api/v1/blog/preview/audio",
    "/api/v1/blog/local/audio",
    "/api/v1/blog/local/cover",
    "/api/v1/video/trickplay/index",
    "/api/v1/video/trickplay/sprite",
    "/api/v1/photo/map/tile",
    "/api/v1/system/terminal/ws",
];

/// 更新包下载放行前缀（带内容 sha256、只读）
pub const UPDATE_ASSET_PREFIXES: &[&str] = &[
    "/api/v1/system/update/asset/",
    "/api/v1/system/update/local-apk/",
    "/api/v1/system/update/local/",
];

pub const HLS_PREFIX: &str = "/api/v1/player/hls/";

/// 单条路由的鉴权/授权元数据（对应 Fastify 路由的 `config.scope` / `config.pathAction` 等）
#[derive(Debug, Clone, Copy, Default)]
pub struct RouteMeta {
    pub scope: Option<&'static str>,
    pub path_action: Option<PathAction>,
    pub path_target_action: Option<PathAction>,
}

const fn meta(scope: &'static str) -> RouteMeta {
    RouteMeta {
        scope: Some(scope),
        path_action: None,
        path_target_action: None,
    }
}

/// 已注册路由的元数据（key = axum 的 `MatchedPath` 形态，路径参数写作 `{id}`）。
/// P1 只含内核路由；域路由随 P2 各域陆续登记。
pub fn route_meta(matched_path: &str) -> Option<RouteMeta> {
    match matched_path {
        "/api/v1/tasks" => Some(meta("tasks:read")),
        "/api/v1/tasks/{id}" => Some(meta("tasks:read")),
        "/api/v1/tasks/cancel" | "/api/v1/tasks/pause" | "/api/v1/tasks/resume" => {
            Some(meta("tasks:write"))
        }
        "/api/v1/events/recent" => Some(meta("events:read")),
        _ => None,
    }
}

pub fn is_public_path(path: &str) -> bool {
    PUBLIC_PATHS.contains(&path)
}

pub fn is_update_asset_path(path: &str) -> bool {
    UPDATE_ASSET_PREFIXES.iter().any(|p| path.starts_with(p))
}

pub fn is_transmission_path(path: &str) -> bool {
    path == "/transmission" || path.starts_with("/transmission/")
}

pub fn allows_query_token(path: &str) -> bool {
    QUERY_TOKEN_PATHS.contains(&path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_tables_match_plan() {
        assert_eq!(PUBLIC_PATHS.len(), 13);
        assert_eq!(QUERY_TOKEN_PATHS.len(), 13);
        assert_eq!(UPDATE_ASSET_PREFIXES.len(), 3);
    }
}

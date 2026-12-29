//! 路由元数据与鉴权常量（逐条照抄 `kernel/index.ts` / 各域模块路由声明，不得自行推导）。
//!
//! P2 起：内核路由（tasks/events）的元数据在这里静态登记；域路由自带 `RouteMeta` 并通过
//! `KernelState::register_meta(method, matched_path, meta)` 登记（key = `"GET /api/v1/..."`，
//! 路径参数写作 `{id}`，与 axum `MatchedPath` 一致）。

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
    "/api/v1/system/update/local-pc/",
    "/api/v1/system/update/local/",
];

pub const HLS_PREFIX: &str = "/api/v1/player/hls/";

/// 请求体解析方式（Fastify content-type parser 的按路由差异）：
/// - `Default`：application/json / text/plain，默认 1 MiB（`body.rs::parse_body`）
/// - `ChunkOctet`：额外注册的 `application/octet-stream` → 原始 Buffer，上限 64 MiB；
///   其它 content-type 仍按 Default（1 MiB）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BodyMode {
    #[default]
    Default,
    ChunkOctet,
    /// JSON / text 上限 64 MiB（sync 的 plan / report / deleteRemote）
    JsonLarge,
    /// 相册上传原始流：pplication/x-colanas-upload 原始字节；超过 64 MiB 仍交给路由判 413
    ColanasUpload,
}

/// 单条路由的鉴权/授权/校验元数据（对应 Fastify 路由的 `config.scope` / `config.pathAction` /
/// `config.pathTargetAction` / `schema` / `response` 声明）
#[derive(Debug, Clone, Copy, Default)]
pub struct RouteMeta {
    pub scope: Option<&'static str>,
    pub path_action: Option<PathAction>,
    pub path_target_action: Option<PathAction>,
    /// 校验 schema 的 id（`crate::schema` 里的表键；None = 无 schema 校验 / validatorCompiler 跳过）
    pub schema: Option<&'static str>,
    pub body: BodyMode,
    /// 声明了 `response` schema 的状态码集合：fast-json-stringify 按 ErrorResponse schema 序列化时
    /// 会丢掉 schema 之外的字段（`statusCode`）——由中间件统一裁剪
    pub error_schemas: &'static [u16],
}

impl RouteMeta {
    pub const fn new(scope: &'static str) -> Self {
        RouteMeta {
            scope: Some(scope),
            path_action: None,
            path_target_action: None,
            schema: None,
            body: BodyMode::Default,
            error_schemas: &[],
        }
    }

    pub const fn null() -> Self {
        RouteMeta {
            scope: None,
            path_action: None,
            path_target_action: None,
            schema: None,
            body: BodyMode::Default,
            error_schemas: &[],
        }
    }

    pub const fn path_action(mut self, a: PathAction) -> Self {
        self.path_action = Some(a);
        self
    }

    pub const fn path_target_action(mut self, a: PathAction) -> Self {
        self.path_target_action = Some(a);
        self
    }

    pub const fn schema(mut self, id: &'static str) -> Self {
        self.schema = Some(id);
        self
    }

    pub const fn body(mut self, b: BodyMode) -> Self {
        self.body = b;
        self
    }

    pub const fn error_schemas(mut self, codes: &'static [u16]) -> Self {
        self.error_schemas = codes;
        self
    }
}

/// 内核路由的元数据（key = axum 的 `MatchedPath` 形态，路径参数写作 `{id}`）。
/// 域路由（files 等）由各域自行登记，见 `colanas_domains`。
pub fn kernel_route_meta(matched_path: &str) -> Option<RouteMeta> {
    match matched_path {
        "/api/v1/tasks" => Some(RouteMeta::new("tasks:read")),
        "/api/v1/tasks/{id}" => Some(RouteMeta::new("tasks:read")),
        "/api/v1/tasks/cancel" | "/api/v1/tasks/pause" | "/api/v1/tasks/resume" => {
            Some(RouteMeta::new("tasks:write"))
        }
        "/api/v1/events/recent" => Some(RouteMeta::new("events:read")),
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
        assert_eq!(UPDATE_ASSET_PREFIXES.len(), 4);
    }
}

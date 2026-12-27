//! 统一错误码与 HTTP 错误信封（对齐 `contracts/errors.json` / `kernel/errors.ts` / `kernel/index.ts`）。

use serde_json::{Map, Value, json};

/// 错误响应里属于「结构化上下文」的字段，统一收进 `details`（`kernel/index.ts` DETAIL_KEYS）
pub const DETAIL_KEYS: [&str; 7] = [
    "need", "rule", "path", "required", "scopes", "reason", "limit",
];

/// 16 个错误码（`contracts/errors.json` 一一对应）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    BadRequest,
    Unauthorized,
    Forbidden,
    AppForbidden,
    PathForbidden,
    NotFound,
    Conflict,
    Gone,
    Corrupted,
    Unsupported,
    Empty,
    TooLarge,
    Unavailable,
    MediaUnavailable,
    AiUnavailable,
    Internal,
}

impl ErrorCode {
    pub const ALL: [ErrorCode; 16] = [
        ErrorCode::BadRequest,
        ErrorCode::Unauthorized,
        ErrorCode::Forbidden,
        ErrorCode::AppForbidden,
        ErrorCode::PathForbidden,
        ErrorCode::NotFound,
        ErrorCode::Conflict,
        ErrorCode::Gone,
        ErrorCode::Corrupted,
        ErrorCode::Unsupported,
        ErrorCode::Empty,
        ErrorCode::TooLarge,
        ErrorCode::Unavailable,
        ErrorCode::MediaUnavailable,
        ErrorCode::AiUnavailable,
        ErrorCode::Internal,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::BadRequest => "badRequest",
            ErrorCode::Unauthorized => "unauthorized",
            ErrorCode::Forbidden => "forbidden",
            ErrorCode::AppForbidden => "appForbidden",
            ErrorCode::PathForbidden => "pathForbidden",
            ErrorCode::NotFound => "notFound",
            ErrorCode::Conflict => "conflict",
            ErrorCode::Gone => "gone",
            ErrorCode::Corrupted => "corrupted",
            ErrorCode::Unsupported => "unsupported",
            ErrorCode::Empty => "empty",
            ErrorCode::TooLarge => "tooLarge",
            ErrorCode::Unavailable => "unavailable",
            ErrorCode::MediaUnavailable => "mediaUnavailable",
            ErrorCode::AiUnavailable => "aiUnavailable",
            ErrorCode::Internal => "internal",
        }
    }

    pub fn status(self) -> u16 {
        match self {
            ErrorCode::BadRequest
            | ErrorCode::Corrupted
            | ErrorCode::Unsupported
            | ErrorCode::Empty => 400,
            ErrorCode::Unauthorized => 401,
            ErrorCode::Forbidden | ErrorCode::AppForbidden | ErrorCode::PathForbidden => 403,
            ErrorCode::NotFound => 404,
            ErrorCode::Conflict => 409,
            ErrorCode::Gone => 410,
            ErrorCode::TooLarge => 413,
            ErrorCode::Unavailable | ErrorCode::MediaUnavailable | ErrorCode::AiUnavailable => 503,
            ErrorCode::Internal => 500,
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            ErrorCode::BadRequest => "请求参数不合法",
            ErrorCode::Unauthorized => "未登录或令牌失效",
            ErrorCode::Forbidden => "缺少所需权限",
            ErrorCode::AppForbidden => "该子账号无权访问此应用",
            ErrorCode::PathForbidden => "路径超出允许范围",
            ErrorCode::NotFound => "资源不存在",
            ErrorCode::Conflict => "资源冲突（重复创建）",
            ErrorCode::Gone => "资源已失效（过期 / 已撤销）",
            ErrorCode::Corrupted => "数据校验失败（清单与文件不一致）",
            ErrorCode::Unsupported => "当前格式或能力不受支持",
            ErrorCode::Empty => "内容为空",
            ErrorCode::TooLarge => "内容超过大小上限",
            ErrorCode::Unavailable => "依赖服务不可用",
            ErrorCode::MediaUnavailable => "缺少 ffmpeg 或媒体 sidecar",
            ErrorCode::AiUnavailable => "缺少模型或 AI sidecar",
            ErrorCode::Internal => "服务端内部错误",
        }
    }

    pub fn from_code(s: &str) -> Option<ErrorCode> {
        ErrorCode::ALL.into_iter().find(|c| c.as_str() == s)
    }
}

/// HTTP 边界统一错误。
///
/// - `include_status_code = false`：对应 `reply.code(n).send({error, message})`（preHandler 401/403、
///   handler 里手写信封）——onSend 只补 `code` / `traceId` / `details`，**没有 `statusCode`**
/// - `include_status_code = true`：对应 `setErrorHandler` / `setNotFoundHandler` 产出的信封
///   （`{statusCode, error, [, code], message}` 再经 onSend 补 `traceId`）
#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: u16,
    /// 信封里的 `error`（同时也是默认的 `code`）
    pub error: String,
    pub message: String,
    pub extra: Map<String, Value>,
    pub include_status_code: bool,
    /// `false`：信封里不带 `message`（TS 的 `reply.send({error, required, scopes})` 形态）
    pub include_message: bool,
}

impl ApiError {
    /// `reply.code(...).send({ error, message })` 风格（onSend 补 code/traceId/details，无 statusCode）
    pub fn code(code: ErrorCode, message: impl Into<String>) -> Self {
        ApiError {
            status: code.status(),
            error: code.as_str().to_string(),
            message: message.into(),
            extra: Map::new(),
            include_status_code: false,
            include_message: true,
        }
    }

    /// `throw httpError(...)` 经 errorHandler 的风格（含 statusCode）
    pub fn thrown(code: ErrorCode, message: impl Into<String>) -> Self {
        ApiError {
            include_status_code: true,
            ..ApiError::code(code, message)
        }
    }

    /// `throw httpError(status, message)`（`fs-root.ts` / `ops.ts` / `upload.ts` / `download.ts`…）：
    /// err.name === 'Error'、无 err.code → errorHandler 产出 `{statusCode, error:'Error', message, code:'Error', traceId}`。
    /// 注意：若路由声明了对应状态码的 ErrorResponse 响应 schema（fast-json-stringify），`statusCode` 会被序列化器丢掉——
    /// 由 HTTP 中间件按 RouteMeta.error_schemas 统一裁剪。
    pub fn http(status: u16, message: impl Into<String>) -> Self {
        ApiError {
            status,
            error: "Error".to_string(),
            message: message.into(),
            extra: Map::new(),
            include_status_code: true,
            include_message: true,
        }
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        ApiError::code(ErrorCode::BadRequest, message)
    }
    pub fn unauthorized(message: impl Into<String>) -> Self {
        ApiError::code(ErrorCode::Unauthorized, message)
    }
    pub fn forbidden(message: impl Into<String>) -> Self {
        ApiError::code(ErrorCode::Forbidden, message)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        ApiError::code(ErrorCode::NotFound, message)
    }
    pub fn internal(message: impl Into<String>) -> Self {
        ApiError::thrown(ErrorCode::Internal, message)
    }

    /// Fastify 自身错误（`FST_ERR_VALIDATION` / `FST_ERR_CTP_*` 等）：error 与 code 同值、含 statusCode
    pub fn fst(code: &str, status: u16, message: impl Into<String>) -> Self {
        ApiError {
            status,
            error: code.to_string(),
            message: message.into(),
            extra: Map::new(),
            include_status_code: true,
            include_message: true,
        }
    }

    /// 未匹配的 `/api/**`（已通过鉴权）→ `setNotFoundHandler`：`Route GET:/api/v1/x not found`
    pub fn route_not_found(method: &str, path: &str) -> Self {
        ApiError {
            status: 404,
            error: "Not Found".to_string(),
            message: format!("Route {method}:{path} not found"),
            extra: Map::new(),
            include_status_code: true,
            include_message: true,
        }
    }

    /// 非 `/api` 未匹配且非 GET/HEAD：`setNotFoundHandler` → `{error:'notFound', message:'not found'}`（无 statusCode）
    pub fn fallback_not_found() -> Self {
        ApiError {
            status: 404,
            error: "notFound".to_string(),
            message: "not found".to_string(),
            extra: Map::new(),
            include_status_code: false,
            include_message: true,
        }
    }

    /// 信封里不带 `message`（`forbidden {required, scopes}` / `appForbidden {appKey, apps}` 等）
    pub fn without_message(mut self) -> Self {
        self.include_message = false;
        self
    }

    pub fn with_extra(mut self, key: &str, value: Value) -> Self {
        self.extra.insert(key.to_string(), value);
        self
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.status = status;
        self
    }

    /// onSend 补丁后的最终响应体（`{statusCode?, error, ...extra, code, traceId, details?}`）
    pub fn to_body(&self, trace_id: &str) -> Value {
        let mut map = Map::new();
        if self.include_status_code {
            map.insert("statusCode".into(), json!(self.status));
        }
        let error_field = if self.status >= 500 && self.include_status_code {
            "Internal Server Error".to_string()
        } else {
            self.error.clone()
        };
        map.insert("error".into(), Value::String(error_field.clone()));
        if self.include_message {
            map.insert("message".into(), Value::String(self.message.clone()));
        }
        for (k, v) in &self.extra {
            map.insert(k.clone(), v.clone());
        }
        // 业务可显式携带自定义 code（对齐 TS 里 `{ error, message, code: 'trip-not-found' }` 的写法）
        let code_field = match self.extra.get("code") {
            Some(Value::String(s)) => s.clone(),
            _ => error_field.clone(),
        };
        map.insert("code".into(), Value::String(code_field));
        map.insert("traceId".into(), Value::String(trace_id.to_string()));
        let mut details = Map::new();
        for key in DETAIL_KEYS {
            if let Some(v) = self.extra.get(key) {
                details.insert(key.to_string(), v.clone());
            }
        }
        if !details.is_empty() {
            map.insert("details".into(), Value::Object(details));
        }
        Value::Object(map)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_code_table_matches_contract() {
        let raw = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../contracts/errors.json"
        ));
        let v: Value = serde_json::from_str(raw).expect("errors.json");
        let obj = v
            .get("codes")
            .and_then(|c| c.as_object())
            .expect("codes object");
        assert_eq!(ErrorCode::ALL.len(), 16);
        assert_eq!(obj.len(), 16);
        for code in ErrorCode::ALL {
            let entry = obj
                .get(code.as_str())
                .unwrap_or_else(|| panic!("missing error code {}", code.as_str()));
            assert_eq!(
                entry["status"],
                json!(code.status()),
                "status of {}",
                code.as_str()
            );
            assert_eq!(
                entry["message"],
                json!(code.message()),
                "message of {}",
                code.as_str()
            );
        }
    }

    #[test]
    fn envelope_shapes_match_oracle() {
        let e = ApiError::unauthorized("missing bearer token");
        let body = e.to_body("req-1");
        assert_eq!(
            serde_json::to_string(&body).unwrap(),
            r#"{"error":"unauthorized","message":"missing bearer token","code":"unauthorized","traceId":"req-1"}"#
        );

        let e = ApiError::forbidden("缺少所需权限")
            .without_message()
            .with_extra("required", json!("events:read"))
            .with_extra("scopes", json!(["tasks:read"]));
        let body = e.to_body("req-b");
        assert_eq!(
            serde_json::to_string(&body).unwrap(),
            r#"{"error":"forbidden","required":"events:read","scopes":["tasks:read"],"code":"forbidden","traceId":"req-b","details":{"required":"events:read","scopes":["tasks:read"]}}"#
        );

        let e = ApiError::fst(
            "FST_ERR_CTP_INVALID_JSON_BODY",
            400,
            "Body is not valid JSON but content-type is set to 'application/json'",
        );
        let body = e.to_body("req-5");
        assert_eq!(body["statusCode"], 400);
        assert_eq!(body["error"], "FST_ERR_CTP_INVALID_JSON_BODY");
        assert_eq!(body["code"], "FST_ERR_CTP_INVALID_JSON_BODY");
        assert_eq!(body["traceId"], "req-5");

        let e = ApiError::route_not_found("GET", "/api/v1/nope");
        let body = e.to_body("req-e");
        assert_eq!(body["message"], "Route GET:/api/v1/nope not found");
        assert_eq!(body["error"], "Not Found");
        assert_eq!(body["statusCode"], 404);
        assert_eq!(body["code"], "Not Found");

        let e = ApiError::fallback_not_found();
        let body = e.to_body("req-4");
        assert!(body.get("statusCode").is_none());
        assert_eq!(body["error"], "notFound");
        assert_eq!(body["code"], "notFound");
    }
}

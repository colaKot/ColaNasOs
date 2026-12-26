//! 响应构造辅助：JSON 响应头统一 `application/json; charset=utf-8`（无 `x-powered-by`、无 ETag）。

use axum::body::Body;
use axum::http::{StatusCode, header};
use axum::response::Response;
use colanas_core::error::ApiError;
use serde_json::Value;

pub fn json_response(status: StatusCode, value: &Value) -> Response {
    let body = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    let mut res = Response::new(Body::from(body));
    *res.status_mut() = status;
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json; charset=utf-8"),
    );
    res
}

pub fn json_ok(value: Value) -> Response {
    json_response(StatusCode::OK, &value)
}

/// 统一错误信封：`ApiError::to_body(traceId)` 已包含 `statusCode? / error / extras / code / traceId / details?`
pub fn error_response(err: &ApiError, request_id: &str) -> Response {
    let body = err.to_body(request_id);
    json_response(
        StatusCode::from_u16(err.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        &body,
    )
}

pub fn text_response(status: u16, content_type: &'static str, body: impl Into<Body>) -> Response {
    let mut res = Response::new(body.into());
    if let Ok(s) = StatusCode::from_u16(status) {
        *res.status_mut() = s;
    }
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static(content_type),
    );
    res
}

pub fn empty_response(status: u16) -> Response {
    let mut res = Response::new(Body::empty());
    if let Ok(s) = StatusCode::from_u16(status) {
        *res.status_mut() = s;
    }
    res
}

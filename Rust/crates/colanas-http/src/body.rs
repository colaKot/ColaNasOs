//! 请求体解析（对齐 Fastify 默认行为，见计划书 §5.8 第 52/53/55 条）：
//!
//! - content-type 白名单：`application/json`、`text/plain`；其余（含表单、`+json` 后缀）→ 415
//!   `FST_ERR_CTP_INVALID_MEDIA_TYPE`
//! - 坏 JSON → 400 `FST_ERR_CTP_INVALID_JSON_BODY`；空 JSON body → 400 `FST_ERR_CTP_EMPTY_JSON_BODY`
//! - 超过 `bodyLimit`（默认 1 MiB，5 处路由覆写 64 MiB）→ 413 `FST_ERR_CTP_BODY_TOO_LARGE`
//! - `__proto__` / `constructor.prototype` 键 → 400 `FST_ERR_CTP_INVALID_JSON_BODY`（secure-json-parse 行为）
//! - 无 Content-Type 且无 body → `Ok(None)`；无 Content-Type 但有 body → 415

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, header};
use colanas_core::error::ApiError;
use futures_util::StreamExt;
use serde_json::Value;

use crate::meta::BodyMode;
use crate::state::BodyValue;

/// Fastify 默认 bodyLimit（1 MiB）
pub const DEFAULT_BODY_LIMIT: usize = 1024 * 1024;
/// 5 处路由覆写的 bodyLimit（64 MiB）
pub const CHUNK_BODY_LIMIT: usize = 64 * 1024 * 1024;

const INVALID_JSON_MSG: &str =
    "Body is not valid JSON but content-type is set to 'application/json'";

fn invalid_json() -> ApiError {
    ApiError::fst("FST_ERR_CTP_INVALID_JSON_BODY", 400, INVALID_JSON_MSG)
}

/// 流式读取请求体并限制大小（超限 → 413）。
pub async fn collect_limited(body: Body, limit: usize) -> Result<Vec<u8>, ApiError> {
    let mut stream = body.into_data_stream();
    let mut out: Vec<u8> = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| ApiError::bad_request("request body read error"))?;
        if out.len() + chunk.len() > limit {
            return Err(ApiError::fst(
                "FST_ERR_CTP_BODY_TOO_LARGE",
                413,
                "Request body is too large",
            ));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn media_type(headers: &HeaderMap) -> Option<String> {
    let ct = headers.get(header::CONTENT_TYPE)?.to_str().ok()?;
    let mt = ct.split(';').next()?.trim().to_lowercase();
    if mt.is_empty() { None } else { Some(mt) }
}

fn rejects_proto(value: &Value) -> bool {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                if k == "__proto__" {
                    return true;
                }
                if k == "constructor"
                    && let Value::Object(inner) = v
                    && inner.contains_key("prototype")
                {
                    return true;
                }
                if rejects_proto(v) {
                    return true;
                }
            }
            false
        }
        Value::Array(arr) => arr.iter().any(rejects_proto),
        _ => false,
    }
}

/// 解析 JSON body（空 → EMPTY；坏 JSON / 原型投毒 → INVALID_JSON_BODY）
pub fn parse_json_bytes(bytes: &[u8]) -> Result<Value, ApiError> {
    if bytes.is_empty() {
        return Err(ApiError::fst(
            "FST_ERR_CTP_EMPTY_JSON_BODY",
            400,
            "Body cannot be empty when content-type is set to 'application/json'",
        ));
    }
    let value: Value = serde_json::from_slice(bytes).map_err(|_| invalid_json())?;
    if rejects_proto(&value) {
        return Err(invalid_json());
    }
    Ok(value)
}

/// 读取并解析请求体；`Ok(None)` 表示请求没有 body。
pub async fn read_body(
    headers: &HeaderMap,
    body: Body,
    limit: usize,
) -> Result<Option<Value>, ApiError> {
    if let Some(cl) = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        && cl > limit as u64
    {
        return Err(ApiError::fst(
            "FST_ERR_CTP_BODY_TOO_LARGE",
            413,
            "Request body is too large",
        ));
    }
    let mt = media_type(headers);
    let bytes = collect_limited(body, limit).await?;
    match mt.as_deref() {
        None => {
            if bytes.is_empty() {
                Ok(None)
            } else {
                Err(ApiError::fst(
                    "FST_ERR_CTP_INVALID_MEDIA_TYPE",
                    415,
                    "Unsupported Media Type",
                ))
            }
        }
        Some("application/json") => Ok(Some(parse_json_bytes(&bytes)?)),
        Some("text/plain") => Ok(Some(Value::String(
            String::from_utf8_lossy(&bytes).to_string(),
        ))),
        Some(_) => Err(ApiError::fst(
            "FST_ERR_CTP_INVALID_MEDIA_TYPE",
            415,
            "Unsupported Media Type",
        )),
    }
}

/// 按路由的 body 模式解析请求体（中间件在鉴权之前调用，对齐 Fastify 生命周期）：
/// - `BodyMode::ChunkOctet` 且 content-type 为 `application/octet-stream` → 原始字节（上限 64 MiB）
/// - 其余走默认白名单（JSON / text/plain，上限 1 MiB）
pub async fn parse_body(
    headers: &HeaderMap,
    body: Body,
    mode: BodyMode,
) -> Result<BodyValue, ApiError> {
    if mode == BodyMode::ColanasUpload
        && media_type(headers).as_deref() == Some("application/x-colanas-upload")
    {
        // Fastify 该路由自定义 content-type parser 直接把流交给 handler；
        // 这里最多保留 64 MiB + 1 字节，超过由 handler 返回路由级 413（tooLarge）。
        let mut stream = body.into_data_stream();
        let mut out: Vec<u8> = Vec::new();
        let cap = CHUNK_BODY_LIMIT + 1;
        while out.len() < cap {
            let Some(chunk) = stream.next().await else {
                break;
            };
            let chunk = chunk.map_err(|_| ApiError::bad_request("request body read error"))?;
            let take = (cap - out.len()).min(chunk.len());
            out.extend_from_slice(&chunk[..take]);
        }
        return Ok(BodyValue::Raw(Bytes::from(out)));
    }
    if mode == BodyMode::ChunkOctet
        && media_type(headers).as_deref() == Some("application/octet-stream")
    {
        if let Some(cl) = headers
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            && cl > CHUNK_BODY_LIMIT as u64
        {
            return Err(ApiError::fst(
                "FST_ERR_CTP_BODY_TOO_LARGE",
                413,
                "Request body is too large",
            ));
        }
        let bytes = collect_limited(body, CHUNK_BODY_LIMIT).await?;
        return Ok(BodyValue::Raw(Bytes::from(bytes)));
    }
    let limit = if mode == BodyMode::JsonLarge {
        CHUNK_BODY_LIMIT
    } else {
        DEFAULT_BODY_LIMIT
    };
    Ok(match read_body(headers, body, limit).await? {
        Some(v) => BodyValue::Json(v),
        None => BodyValue::None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[tokio::test]
    async fn chunk_mode_parses_octet_stream_only() {
        let mut h = HeaderMap::new();
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        );
        let v = parse_body(&h, Body::from("abc"), BodyMode::ChunkOctet)
            .await
            .unwrap();
        match v {
            BodyValue::Raw(b) => assert_eq!(&b[..], b"abc"),
            other => panic!("expected raw, got {other:?}"),
        }
        // 同一路由收 JSON 仍走默认 JSON 解析
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        let v = parse_body(&h, Body::from(r#"{"a":1}"#), BodyMode::ChunkOctet)
            .await
            .unwrap();
        match v {
            BodyValue::Json(j) => assert_eq!(j["a"], 1),
            other => panic!("expected json, got {other:?}"),
        }
        // 默认模式收 octet-stream → 415
        let mut h2 = HeaderMap::new();
        h2.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        );
        let err = parse_body(&h2, Body::from("abc"), BodyMode::Default)
            .await
            .unwrap_err();
        assert_eq!(err.error, "FST_ERR_CTP_INVALID_MEDIA_TYPE");
    }

    #[test]
    fn json_parse_errors_match_fastify() {
        let e = parse_json_bytes(b"").unwrap_err();
        assert_eq!(e.error, "FST_ERR_CTP_EMPTY_JSON_BODY");
        assert_eq!(e.status, 400);
        let e = parse_json_bytes(b"{bad").unwrap_err();
        assert_eq!(e.error, "FST_ERR_CTP_INVALID_JSON_BODY");
        assert_eq!(e.message, INVALID_JSON_MSG);
        let e = parse_json_bytes(br#"{"__proto__":{"polluted":true}}"#).unwrap_err();
        assert_eq!(e.error, "FST_ERR_CTP_INVALID_JSON_BODY");
        let e = parse_json_bytes(br#"{"constructor":{"prototype":{"x":1}}}"#).unwrap_err();
        assert_eq!(e.error, "FST_ERR_CTP_INVALID_JSON_BODY");
        // 合法的 constructor 键（非 prototype）不拒
        assert!(parse_json_bytes(br#"{"constructor":"ok"}"#).is_ok());
    }

    #[tokio::test]
    async fn content_type_whitelist() {
        let mut h = HeaderMap::new();
        // 无 content-type、无 body → None
        assert!(
            read_body(&h, Body::empty(), DEFAULT_BODY_LIMIT)
                .await
                .unwrap()
                .is_none()
        );
        // 无 content-type、有 body → 415
        let err = read_body(&h, Body::from("x"), DEFAULT_BODY_LIMIT)
            .await
            .unwrap_err();
        assert_eq!(err.error, "FST_ERR_CTP_INVALID_MEDIA_TYPE");
        assert_eq!(err.status, 415);

        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        let err = read_body(&h, Body::from("a=1"), DEFAULT_BODY_LIMIT)
            .await
            .unwrap_err();
        assert_eq!(err.error, "FST_ERR_CTP_INVALID_MEDIA_TYPE");

        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        );
        let err = read_body(&h, Body::from("{}"), DEFAULT_BODY_LIMIT)
            .await
            .unwrap_err();
        assert_eq!(err.error, "FST_ERR_CTP_INVALID_MEDIA_TYPE");

        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json; charset=utf-8"),
        );
        let v = read_body(&h, Body::from(r#"{"a":1}"#), DEFAULT_BODY_LIMIT)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(v["a"], 1);

        h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
        let v = read_body(&h, Body::from("hello"), DEFAULT_BODY_LIMIT)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(v, Value::String("hello".into()));
    }

    #[tokio::test]
    async fn body_limit_returns_413() {
        let mut h = HeaderMap::new();
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        let big = format!("{{\"a\":\"{}\"}}", "x".repeat(2048));
        let err = read_body(&h, Body::from(big), 1024).await.unwrap_err();
        assert_eq!(err.error, "FST_ERR_CTP_BODY_TOO_LARGE");
        assert_eq!(err.status, 413);
    }
}

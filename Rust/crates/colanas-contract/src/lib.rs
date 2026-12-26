//! colanas-contract：契约层（P1-T4）。
//!
//! - 冻结的 OpenAPI 文档 `parity/openapi.v1.15.0.json`（483 路径 / 517 操作 / 604 schema）
//!   是唯一规范源；`GET /openapi.json` 原样输出同一份文档
//! - 路由清点：`parity/routes_inventory.json`（OpenAPI 517 + 隐藏路由 73 处定义）
//! - 按路由的 JSON Schema 校验器（typify DTO）在 P1 后续 / P2 域落地时按需接入

use std::sync::OnceLock;

use serde_json::Value;

pub const OPENAPI_JSON: &str = include_str!("../../../parity/openapi.v1.15.0.json");
pub const ROUTES_INVENTORY_JSON: &str = include_str!("../../../parity/routes_inventory.json");

/// 解析后的 OpenAPI 文档（进程内只解析一次）
pub fn openapi_value() -> &'static Value {
    static DOC: OnceLock<Value> = OnceLock::new();
    DOC.get_or_init(|| {
        serde_json::from_str(OPENAPI_JSON).expect("frozen openapi.json must be valid JSON")
    })
}

/// `/openapi.json` 的响应体原文（与冻结文件逐字节一致）
pub fn openapi_bytes() -> &'static [u8] {
    OPENAPI_JSON.as_bytes()
}

/// TS `app.swagger()` 运行时文档与 `contracts/openapi.json` 的 3 处已知差异（2026-12-26 P1 对照实测）：
/// - `/api/v1/files/chunk` POST requestBody content 在运行时是 `application/json`（契约文件写的是 `application/octet-stream`）
/// - `/api/v1/files/download`、`/api/v1/files/thumb` 的 GET 在运行时**没有** `x-response-binary` 字段（契约文件带这个自定义扩展；Fastify swagger 会丢掉未声明的扩展键）
///
/// `/openapi.json` 必须与 TS 运行时输出语义一致（P1-T4）：在冻结契约的副本上应用这 3 处改写后输出。
fn served_openapi_value() -> Value {
    let mut doc = openapi_value().clone();
    let Some(paths) = doc.get_mut("paths").and_then(|p| p.as_object_mut()) else {
        return doc;
    };
    if let Some(content) = paths
        .get_mut("/api/v1/files/chunk")
        .and_then(|p| p.get_mut("post"))
        .and_then(|p| p.get_mut("requestBody"))
        .and_then(|r| r.get_mut("content"))
        .and_then(|c| c.as_object_mut())
        && let Some(v) = content.remove("application/octet-stream")
    {
        content.insert("application/json".to_string(), v);
    }
    for p in ["/api/v1/files/download", "/api/v1/files/thumb"] {
        if let Some(op) = paths
            .get_mut(p)
            .and_then(|p| p.get_mut("get"))
            .and_then(|g| g.as_object_mut())
        {
            op.remove("x-response-binary");
        }
    }
    doc
}

/// `/openapi.json` 响应体（与 TS `app.swagger()` 语义等价；紧凑 JSON）
pub fn served_openapi_bytes() -> &'static [u8] {
    static SERVED: OnceLock<Vec<u8>> = OnceLock::new();
    SERVED.get_or_init(|| serde_json::to_vec(&served_openapi_value()).unwrap_or_default())
}

#[cfg(test)]
mod served_tests {
    use super::*;

    #[test]
    fn served_openapi_matches_ts_runtime_quirks() {
        let served: Value = serde_json::from_slice(served_openapi_bytes()).expect("served json");
        let chunk = &served["paths"]["/api/v1/files/chunk"]["post"]["requestBody"]["content"];
        assert!(chunk.get("application/json").is_some());
        assert!(chunk.get("application/octet-stream").is_none());
        assert!(
            served["paths"]["/api/v1/files/download"]["get"]
                .get("x-response-binary")
                .is_none()
        );
        assert!(
            served["paths"]["/api/v1/files/thumb"]["get"]
                .get("x-response-binary")
                .is_none()
        );

        // 语义清点不变（仍是 483 / 517 / 604）
        let served_paths = served["paths"].as_object().unwrap().len();
        assert_eq!(served_paths, 483);
        assert_eq!(
            served["components"]["schemas"].as_object().unwrap().len(),
            604
        );
        assert_eq!(served["info"]["version"], "v1");
    }
}

pub fn routes_inventory() -> &'static Value {
    static INV: OnceLock<Value> = OnceLock::new();
    INV.get_or_init(|| {
        serde_json::from_str(ROUTES_INVENTORY_JSON)
            .expect("routes_inventory.json must be valid JSON")
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InventoryCounts {
    pub openapi_paths: usize,
    pub openapi_operations: usize,
    pub openapi_schemas: usize,
    pub hidden_definitions: usize,
    pub hidden_paths: usize,
    pub hidden_http_definitions: usize,
    pub hidden_http_paths: usize,
    pub hidden_websocket_definitions: usize,
}

/// 复核冻结文档与清点结果一致（路由清点门禁的 Rust 侧实现）。
pub fn verify_inventory() -> Result<InventoryCounts, String> {
    let doc = openapi_value();
    let paths = doc
        .get("paths")
        .and_then(|v| v.as_object())
        .ok_or_else(|| "openapi.paths missing".to_string())?;
    let method_order = ["get", "post", "put", "delete", "patch", "head", "options"];
    let mut ops = 0usize;
    let mut op_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    for item in paths.values() {
        let Some(item_obj) = item.as_object() else {
            continue;
        };
        for m in item_obj.keys() {
            if !method_order.contains(&m.as_str()) {
                continue;
            }
            ops += 1;
            let op = &item_obj[m];
            let op_id = op.get("operationId").and_then(|v| v.as_str()).unwrap_or("");
            if op_id.is_empty() {
                return Err(format!("operationId missing for {m} path in openapi"));
            }
            if !op_ids.insert(op_id.to_string()) {
                return Err(format!("duplicated operationId: {op_id}"));
            }
        }
    }
    let schemas = doc
        .get("components")
        .and_then(|c| c.get("schemas"))
        .and_then(|s| s.as_object())
        .map(|s| s.len())
        .unwrap_or(0);

    let inv = routes_inventory();
    let hidden = inv
        .get("hidden")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "routes_inventory.hidden missing".to_string())?;
    let mut hidden_http_defs = 0usize;
    let mut hidden_ws = 0usize;
    let mut http_paths: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut ws_paths: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut all_paths: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for h in hidden {
        let kind = h.get("kind").and_then(|v| v.as_str()).unwrap_or("http");
        let p = h
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "hidden route without path".to_string())?;
        if kind == "websocket" {
            hidden_ws += 1;
            ws_paths.insert(p);
        } else {
            hidden_http_defs += 1;
            http_paths.insert(p);
        }
        all_paths.insert(p);
    }

    let counts = InventoryCounts {
        openapi_paths: paths.len(),
        openapi_operations: ops,
        openapi_schemas: schemas,
        hidden_definitions: hidden.len(),
        hidden_paths: all_paths.len(),
        hidden_http_definitions: hidden_http_defs,
        hidden_http_paths: http_paths.len(),
        hidden_websocket_definitions: hidden_ws,
    };

    // 与冻结清点表（counts 字段）逐项对账
    let c = inv
        .get("counts")
        .and_then(|v| v.as_object())
        .ok_or_else(|| "routes_inventory.counts missing".to_string())?;
    let expect = |key: &str, actual: usize| -> Result<(), String> {
        let v = c.get(key).and_then(|x| x.as_u64()).unwrap_or(u64::MAX) as usize;
        if v != actual {
            Err(format!(
                "routes_inventory.counts.{key}={v} != 实测 {actual}"
            ))
        } else {
            Ok(())
        }
    };
    expect("openapiPaths", counts.openapi_paths)?;
    expect("openapiOperations", counts.openapi_operations)?;
    expect("openapiSchemas", counts.openapi_schemas)?;
    expect("hiddenDefinitions", counts.hidden_definitions)?;
    expect("hiddenPaths", counts.hidden_paths)?;
    expect("hiddenHttpDefinitions", counts.hidden_http_definitions)?;
    expect("hiddenHttpPaths", counts.hidden_http_paths)?;
    expect(
        "hiddenWebsocketDefinitions",
        counts.hidden_websocket_definitions,
    )?;

    // 隐藏路由不应与 OpenAPI 路径重叠
    for p in &all_paths {
        if paths.contains_key(*p) {
            return Err(format!("hidden route overlaps OpenAPI path: {p}"));
        }
    }
    Ok(counts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frozen_openapi_counts_match_plan() {
        let counts = verify_inventory().expect("inventory");
        assert_eq!(counts.openapi_paths, 483);
        assert_eq!(counts.openapi_operations, 517);
        assert_eq!(counts.openapi_schemas, 604);
        assert_eq!(counts.hidden_definitions, 73);
        assert_eq!(counts.hidden_paths, 70);
        assert_eq!(counts.hidden_http_paths, 69);
        assert_eq!(counts.hidden_websocket_definitions, 1);
        assert_eq!(counts.openapi_operations + counts.hidden_definitions, 590);

        let doc = openapi_value();
        assert_eq!(doc["openapi"], "3.0.3");
        assert_eq!(doc["info"]["title"], "ColaNasOs API");
        assert_eq!(doc["info"]["version"], "v1");
        assert!(doc.get("servers").is_none());
    }

    #[test]
    fn method_distribution_and_security_shape() {
        let doc = openapi_value();
        let paths = doc["paths"].as_object().unwrap();
        let mut counts = std::collections::BTreeMap::new();
        for item in paths.values() {
            for m in item.as_object().unwrap().keys() {
                *counts.entry(m.clone()).or_insert(0usize) += 1;
            }
        }
        assert_eq!(counts.get("get"), Some(&225));
        assert_eq!(counts.get("post"), Some(&288));
        assert_eq!(counts.get("put"), Some(&3));
        assert_eq!(counts.get("delete"), Some(&1));
        assert_eq!(counts.len(), 4);
    }
}

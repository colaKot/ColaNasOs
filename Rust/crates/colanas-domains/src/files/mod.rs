//! files 域（迁移自 `src/modules/files/index.ts`）：18 条路由 + 后台钩子。
//!
//! 路由契约 / 鉴权 scope / pathAction / 校验 schema 全部对齐 TS 声明（见 `register_metas`）。

pub mod download;
pub mod fs_root;
pub mod oplog;
pub mod ops;
pub mod thumb;
pub mod thumb_prewarm;
pub mod upload;
pub mod visibility;
pub(crate) mod walk;

use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::{get, post};
use colanas_core::access_policy::PathAction;
use colanas_core::error::ApiError;
use colanas_core::json_util::{js_number, js_string};
use colanas_core::queue::{FnHandler, TaskContext};
use colanas_core::transfer_store::{AdvanceOpts, BeginInput, TransferStore};
use colanas_http::meta::{BodyMode, RouteMeta};
use colanas_http::query::parse_query;
use colanas_http::response::{error_response, json_ok, json_response};
use colanas_http::state::{AuthUser, KernelState};
use colanas_http::{body_json, body_raw, client_ip, request_id_of};
use percent_encoding::percent_decode_str;
use serde_json::{Map, Value, json};

use fs_root::{
    absolute_input, files_root, http_error, is_absolute_input, list_browsable_roots,
    relative_between, resolve_abs, resolve_in_root, to_posix,
};
use visibility::{Visibility, dir_visible, visibility_of};

const ERROR_SCHEMAS_400: &[u16] = &[400];
const ERROR_SCHEMAS_MKDIR: &[u16] = &[400, 409];
const ERROR_SCHEMAS_RENAME: &[u16] = &[400, 404, 409];

fn register_metas(state: &KernelState) {
    let m = |method: &str, path: &str, meta: RouteMeta| state.register_meta(method, path, meta);
    m(
        "GET",
        "/api/v1/files/list",
        RouteMeta::new("files:read")
            .path_action(PathAction::View)
            .schema("files.list"),
    );
    m("GET", "/api/v1/files/roots", RouteMeta::new("files:read"));
    m(
        "POST",
        "/api/v1/files/check",
        RouteMeta::new("files:write")
            .path_action(PathAction::Upload)
            .schema("files.check"),
    );
    m(
        "POST",
        "/api/v1/files/chunk",
        RouteMeta::new("files:write")
            .path_action(PathAction::Upload)
            .body(BodyMode::ChunkOctet),
    );
    m(
        "POST",
        "/api/v1/files/merge",
        RouteMeta::new("files:write")
            .path_action(PathAction::Upload)
            .schema("files.merge"),
    );
    m(
        "GET",
        "/api/v1/files/download",
        RouteMeta::new("files:read")
            .path_action(PathAction::Download)
            .schema("files.download"),
    );
    m(
        "GET",
        "/api/v1/files/thumb",
        RouteMeta::new("files:read")
            .path_action(PathAction::View)
            .schema("files.thumb"),
    );
    m("POST", "/api/v1/files/index", RouteMeta::new("files:write"));
    m(
        "GET",
        "/api/v1/files/index/status",
        RouteMeta::new("files:read"),
    );
    m(
        "GET",
        "/api/v1/files/search",
        RouteMeta::new("files:read")
            .path_action(PathAction::View)
            .schema("files.search")
            .error_schemas(ERROR_SCHEMAS_400),
    );
    m(
        "POST",
        "/api/v1/files/mkdir",
        RouteMeta::new("files:write")
            .path_action(PathAction::Update)
            .schema("files.mkdir")
            .error_schemas(ERROR_SCHEMAS_MKDIR),
    );
    m(
        "POST",
        "/api/v1/files/rename",
        RouteMeta::new("files:write")
            .path_action(PathAction::Update)
            .schema("files.rename")
            .error_schemas(ERROR_SCHEMAS_RENAME),
    );
    m(
        "POST",
        "/api/v1/files/move",
        RouteMeta::new("files:write")
            .path_action(PathAction::Update)
            .path_target_action(PathAction::Upload)
            .schema("files.move")
            .error_schemas(ERROR_SCHEMAS_400),
    );
    m(
        "POST",
        "/api/v1/files/delete",
        RouteMeta::new("files:write")
            .path_action(PathAction::Delete)
            .schema("files.delete")
            .error_schemas(ERROR_SCHEMAS_400),
    );
    m("GET", "/api/v1/files/trash", RouteMeta::new("files:read"));
    m(
        "POST",
        "/api/v1/files/trash/restore",
        RouteMeta::new("files:write")
            .path_action(PathAction::Update)
            .schema("files.trash_restore")
            .error_schemas(ERROR_SCHEMAS_400),
    );
    m(
        "POST",
        "/api/v1/files/trash/empty",
        RouteMeta::new("files:write")
            .path_action(PathAction::Delete)
            .schema("files.trash_empty"),
    );
    m(
        "GET",
        "/api/v1/files/op-logs",
        RouteMeta::new("files:read").schema("files.oplogs"),
    );
}

/// files 域路由（axum `Router<Arc<KernelState>>`，由 server 合并进主 router）
pub fn router(state: &Arc<KernelState>) -> Router<Arc<KernelState>> {
    register_metas(state);
    // P3-T2：files.index 任务处理器（替代 indexer sidecar + IndexerBridge）。
    // 多次 router() 幂等：已注册时 register 返回 Err，忽略即可。
    let indexer = state.indexer.clone();
    let _ = state.queue.register(
        "files.index",
        Arc::new(FnHandler(move |payload: Value, _ctx: TaskContext| {
            let indexer = indexer.clone();
            async move {
                let raw = match payload.get("root") {
                    None | Some(Value::Null) | Some(Value::Bool(false)) => String::new(),
                    Some(Value::Number(n)) if n.as_f64() == Some(0.0) => String::new(),
                    Some(v) => js_string(Some(v)),
                };
                let root = if raw.is_empty() { files_root() } else { raw };
                let r = indexer.scan(&root).await.map_err(|e| e.message)?;
                Ok(serde_json::to_value(r).unwrap_or(Value::Null))
            }
        })),
        false,
    );
    Router::new()
        .route("/api/v1/files/list", get(files_list))
        .route("/api/v1/files/roots", get(files_roots))
        .route("/api/v1/files/check", post(files_check))
        .route("/api/v1/files/chunk", post(files_chunk))
        .route("/api/v1/files/merge", post(files_merge))
        .route("/api/v1/files/download", get(files_download))
        .route("/api/v1/files/thumb", get(files_thumb))
        .route("/api/v1/files/index", post(files_index))
        .route("/api/v1/files/index/status", get(files_index_status))
        .route("/api/v1/files/search", get(files_search))
        .route("/api/v1/files/mkdir", post(files_mkdir))
        .route("/api/v1/files/rename", post(files_rename))
        .route("/api/v1/files/move", post(files_move))
        .route("/api/v1/files/delete", post(files_delete))
        .route("/api/v1/files/trash", get(files_trash))
        .route("/api/v1/files/trash/restore", post(files_trash_restore))
        .route("/api/v1/files/trash/empty", post(files_trash_empty))
        .route("/api/v1/files/op-logs", get(files_op_logs))
}

// ---------------------------------------------------------------------------
// 公共取数辅助
// ---------------------------------------------------------------------------

fn q_str(q: &Map<String, Value>, key: &str) -> Option<String> {
    match q.get(key) {
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    }
}

fn b_str(body: &Value, key: &str) -> Option<String> {
    let v = body.as_object()?.get(key)?;
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Null => None,
        other => Some(js_string(Some(other))),
    }
}

fn b_str_list(body: &Value, key: &str) -> Vec<String> {
    body.as_object()
        .and_then(|o| o.get(key))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

fn b_num(body: &Value, key: &str) -> Option<f64> {
    let v = body.as_object()?.get(key)?;
    let n = js_number(Some(v));
    if n.is_finite() { Some(n) } else { None }
}

fn req_uid(req: &Request) -> String {
    req.extensions()
        .get::<AuthUser>()
        .map(|a| a.0.sub.clone())
        .unwrap_or_default()
}

fn header_pick(headers: &HeaderMap, name: &str) -> String {
    let raw = headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let decoded = percent_decode_str(raw)
        .decode_utf8()
        .map(|c| c.to_string())
        .unwrap_or_else(|_| raw.to_string());
    decoded.chars().take(64).collect()
}

fn transfer_origin(headers: &HeaderMap) -> (String, String) {
    (
        header_pick(headers, "x-colanas-client"),
        header_pick(headers, "x-colanas-device"),
    )
}

fn transfer_scope(headers: &HeaderMap) -> String {
    let v = headers
        .get("x-colanas-transfer-scope")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if v == "background" {
        "background".to_string()
    } else {
        "user".to_string()
    }
}

fn err_msg(e: &ApiError) -> String {
    e.message.clone()
}

// ---------------------------------------------------------------------------
// handlers
// ---------------------------------------------------------------------------

async fn files_list(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let payload = req.extensions().get::<AuthUser>().map(|a| a.0.clone());
    match files_list_impl(&state, &q, payload.as_ref()).await {
        Ok(v) => json_ok(v),
        Err(e) => error_response(&e, &rid),
    }
}

/// TS `Math.max(1, Math.min(Number(q.limit || 200) || 200, 200))`
/// 统一走 js_number 以支持 0x10/1e2/Infinity 等 JS Number 字符串语义；NaN 与 0 回落 200。
fn list_limit(q: &Map<String, Value>) -> usize {
    let raw = q.get("limit").map(|v| js_number(Some(v))).unwrap_or(200.0);
    let n = if raw.is_nan() || raw == 0.0 {
        200.0
    } else {
        raw
    };
    n.clamp(1.0, 200.0) as usize
}

async fn files_list_impl(
    state: &KernelState,
    q: &Map<String, Value>,
    payload: Option<&colanas_core::auth::TokenPayload>,
) -> Result<Value, ApiError> {
    let root = files_root();
    let q_path = q_str(q, "path");
    let absolute = is_absolute_input(q_path.as_deref());
    let target_pb = if absolute {
        resolve_abs(&absolute_input(q_path.as_deref().unwrap_or("")))
    } else {
        std::path::PathBuf::from(resolve_in_root(&root, q_path.as_deref())?)
    };
    let target = target_pb.to_string_lossy().to_string();

    let rd = match tokio::fs::read_dir(&target_pb).await {
        Ok(rd) => rd,
        Err(e) => return Err(map_dir_error(e)),
    };
    let mut entries: Vec<(String, bool)> = Vec::new();
    let mut rd = rd;
    while let Some(ent) = rd
        .next_entry()
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
    {
        let name = ent.file_name().to_string_lossy().to_string();
        let is_dir = ent.file_type().await.map(|t| t.is_dir()).unwrap_or(false);
        entries.push((name, is_dir));
    }

    let limit = list_limit(q);

    let vis = payload.map(|p| visibility_of(&state.config, p));
    let restricted = vis.as_ref().map(|v| !v.unrestricted).unwrap_or(false);
    let mut allowed: Vec<(String, bool)> = if restricted {
        let v = vis.as_ref().unwrap();
        entries
            .into_iter()
            .filter(|(name, _)| dir_visible(v, &target_pb.join(name).to_string_lossy()))
            .collect()
    } else {
        entries
    };
    allowed.sort_by(|a, b| {
        if a.1 != b.1 {
            return if a.1 {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            };
        }
        crate::video::subtitles::locale_compare(&a.0, &b.0)
    });
    let mut items: Vec<Value> = allowed
        .into_iter()
        .take(limit)
        .map(|(name, dir)| json!({"name": name, "dir": dir}))
        .collect();

    let at_root = !absolute
        && fs_root::lexical_clean(&target_pb)
            == fs_root::lexical_clean(std::path::Path::new(&root));
    if at_root {
        let known: Vec<String> = items
            .iter()
            .filter_map(|i| {
                i.get("name")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_lowercase())
            })
            .collect();
        let roots: Vec<Value> = list_browsable_roots()
            .into_iter()
            .filter(|r| {
                if restricted {
                    let v = vis.as_ref().unwrap();
                    r.kind == "drive" && dir_visible(v, &r.path)
                } else {
                    r.kind != "home"
                }
            })
            .filter(|r| !known.contains(&r.label.to_lowercase()))
            .map(|r| json!({"name": r.label, "dir": true}))
            .collect();
        let mut merged: Vec<Value> = if restricted {
            let mut v = roots;
            v.append(&mut items);
            v
        } else {
            roots
        };
        merged.truncate(limit);
        items = merged;
    }

    let out_path = if absolute {
        let p = to_posix(&target);
        if p.is_empty() { "/".to_string() } else { p }
    } else {
        let rel = to_posix(
            &relative_between(
                &fs_root::lexical_clean(std::path::Path::new(&root)),
                &fs_root::lexical_clean(&target_pb),
            )
            .to_string_lossy(),
        );
        if rel.is_empty() { "/".to_string() } else { rel }
    };

    Ok(json!({
        "path": out_path,
        "items": items,
        "nextCursor": Value::Null,
    }))
}

fn map_dir_error(e: std::io::Error) -> ApiError {
    if e.kind() == std::io::ErrorKind::NotFound {
        return http_error(404, "path not found");
    }
    let raw = e.raw_os_error().unwrap_or(0);
    if raw == 267 || raw == 20 {
        return http_error(400, "not a directory");
    }
    if e.kind() == std::io::ErrorKind::PermissionDenied {
        return http_error(403, "permission denied");
    }
    ApiError::internal(e.to_string())
}

async fn files_roots(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let payload = req.extensions().get::<AuthUser>().map(|a| a.0.clone());
    let vis = match payload.as_ref() {
        Some(p) => visibility_of(&state.config, p),
        None => Visibility::unrestricted(),
    };
    let roots: Vec<Value> = list_browsable_roots()
        .into_iter()
        .filter(|r| dir_visible(&vis, &r.path))
        .map(|r| json!({"path": r.path, "label": r.label, "kind": r.kind}))
        .collect();
    json_ok(json!({
        "home": to_posix(&files_root()),
        "roots": roots,
    }))
}

async fn files_check(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let uid = req_uid(&req);
    let headers = req.headers().clone();
    match files_check_impl(&state, &body, &uid, &headers).await {
        Ok(v) => json_ok(v),
        Err(e) => error_response(&e, &rid),
    }
}

async fn files_check_impl(
    state: &KernelState,
    body: &Value,
    uid: &str,
    headers: &HeaderMap,
) -> Result<Value, ApiError> {
    let data_dir = state.data_dir.to_string_lossy().to_string();
    let mut res = upload::check(&data_dir, body).await?;
    let store = TransferStore::new(state.db.clone());
    let owner = if uid.is_empty() {
        "anonymous".to_string()
    } else {
        uid.to_string()
    };
    let (origin, device) = transfer_origin(headers);
    let scope = transfer_scope(headers);
    let size = b_num(body, "size").unwrap_or(0.0) as i64;
    let chunk_size = res
        .get("chunkSize")
        .and_then(|v| v.as_i64())
        .filter(|n| *n > 0)
        .unwrap_or(4 * 1024 * 1024);
    let path = res
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let total_chunks = if size > 0 {
        (size + chunk_size - 1) / chunk_size
    } else {
        0
    };
    let session = store
        .begin(BeginInput {
            owner: owner.clone(),
            direction: "upload".to_string(),
            path,
            size: Some(size),
            total_chunks: Some(total_chunks),
            origin: Some(origin),
            device: Some(device),
            scope: Some(scope),
            ..Default::default()
        })
        .await
        .map_err(ApiError::internal)?;
    let exists = res.get("exists").and_then(|v| v.as_bool()).unwrap_or(false);
    if exists {
        store
            .finish(
                &session.id,
                Some(if size > 0 { size } else { session.size }),
            )
            .await;
    } else {
        let uploaded: Vec<i64> = res
            .get("uploaded")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_i64()).collect())
            .unwrap_or_default();
        for index in uploaded {
            let bytes = if size > 0 {
                chunk_size.min((size - index * chunk_size).max(0))
            } else {
                0
            };
            store
                .advance(
                    &session.id,
                    AdvanceOpts {
                        chunk_index: Some(index),
                        bytes: Some(bytes),
                        total_chunks: None,
                    },
                )
                .await;
        }
    }
    if let Some(obj) = res.as_object_mut() {
        obj.insert("sessionId".into(), json!(session.id));
    }
    Ok(res)
}

async fn files_chunk(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let raw = body_raw(&req);
    let uid = req_uid(&req);
    let data_dir = state.data_dir.to_string_lossy().to_string();
    let res = match upload::chunk(&data_dir, &q, raw.as_ref()).await {
        Ok(v) => v,
        Err(e) => return error_response(&e, &rid),
    };
    // 会话进度：带了 sid 用它；没带就按 owner + 路径找活跃会话
    let chunk_bytes = raw.as_ref().map(|b| b.len()).unwrap_or(0);
    if chunk_bytes > 0 {
        let store = TransferStore::new(state.db.clone());
        let owner = if uid.is_empty() {
            "anonymous".to_string()
        } else {
            uid.clone()
        };
        let sid = q_str(&q, "sid").unwrap_or_default();
        let session = if !sid.is_empty() {
            store.get(&sid).await.ok().flatten()
        } else {
            let rel = fs_root::resolve_write_target(q_str(&q, "path").as_deref())
                .map(|(_, r)| r)
                .unwrap_or_default();
            store
                .find_active(&owner, "upload", &rel)
                .await
                .ok()
                .flatten()
        };
        if let Some(s) = session {
            let index = q
                .get("index")
                .map(|v| js_number(Some(v)))
                .unwrap_or(f64::NAN);
            let total_chunks = match q.get("total") {
                Some(v) => js_number(Some(v)) as i64,
                None => 0,
            };
            store
                .advance(
                    &s.id,
                    AdvanceOpts {
                        chunk_index: Some(if index.is_finite() { index as i64 } else { 0 }),
                        bytes: Some(chunk_bytes as i64),
                        total_chunks: Some(total_chunks),
                    },
                )
                .await;
        }
    }
    json_ok(res)
}

async fn files_merge(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let uid = req_uid(&req);
    let ip = client_ip(&req);
    let owner = if uid.is_empty() {
        "anonymous".to_string()
    } else {
        uid.clone()
    };
    let actor = oplog::resolve_actor(&state.db, &uid, &ip).await;
    let store = TransferStore::new(state.db.clone());
    let data_dir = state.data_dir.to_string_lossy().to_string();
    let body_path = b_str(&body, "path").unwrap_or_default();
    match upload::merge(&state, &data_dir, &body, &owner).await {
        Ok(res) => {
            let res_path = res
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let lookup = if res_path.is_empty() {
                body_path.clone()
            } else {
                res_path.clone()
            };
            if let Ok(Some(session)) = store.find_active(&owner, "upload", &lookup).await {
                let size = res.get("size").and_then(|v| v.as_i64()).unwrap_or(0);
                store.finish(&session.id, Some(size)).await;
            }
            let size = res
                .get("size")
                .and_then(|v| v.as_i64())
                .or_else(|| b_num(&body, "size").map(|f| f as i64))
                .unwrap_or(0);
            let skipped = res
                .get("skipped")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            oplog::write_op_logs(
                &state.db,
                &actor,
                &[oplog::OpEntry::ok(
                    "upload",
                    lookup.clone(),
                    format!("size={size}{}", if skipped { " skipped" } else { "" }),
                )],
            )
            .await;
            json_ok(res)
        }
        Err(e) => {
            if let Ok(Some(session)) = store.find_active(&owner, "upload", &body_path).await {
                store.fail(&session.id, &err_msg(&e)).await;
            }
            oplog::write_op_logs(
                &state.db,
                &actor,
                &[oplog::OpEntry::failed(
                    "upload",
                    body_path.clone(),
                    err_msg(&e),
                )],
            )
            .await;
            error_response(&e, &rid)
        }
    }
}

async fn files_download(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let uid = req_uid(&req);
    let ip = client_ip(&req);
    let actor = oplog::resolve_actor(&state.db, &uid, &ip).await;
    let headers = req.headers().clone();
    let query_path = q_str(&q, "path").unwrap_or_default();
    let inline = q_str(&q, "inline").as_deref() == Some("1");
    let range_header = headers
        .get(axum::http::header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let if_range = headers
        .get(axum::http::header::IF_RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let if_none_match = headers
        .get(axum::http::header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    let mid_range = range_header
        .as_deref()
        .map(|r| !r.is_empty() && !r.trim().starts_with("bytes=0-"))
        .unwrap_or(false);
    let track = !inline && !mid_range;
    let owner = if uid.is_empty() {
        "anonymous".to_string()
    } else {
        uid.clone()
    };
    let (origin, device) = transfer_origin(&headers);

    let tracker = if track {
        // 预先解析绝对路径（失败时不建会话；真正错误由 download_response 给出并记 failed 日志）
        let abs_opt = if is_absolute_input(Some(&query_path)) {
            Some(to_posix(
                &resolve_abs(&absolute_input(&query_path)).to_string_lossy(),
            ))
        } else {
            resolve_in_root(&files_root(), Some(&query_path))
                .ok()
                .map(|p| to_posix(&p))
        };
        abs_opt.map(|abs_posix| download::TrackerCtx {
            store: TransferStore::new(state.db.clone()),
            owner: owner.clone(),
            origin: origin.clone(),
            device: device.clone(),
            abs_posix,
        })
    } else {
        None
    };

    let dreq = download::DownloadReq {
        path: Some(query_path.clone()),
        inline,
        range: range_header,
        if_range,
        if_none_match,
    };
    match download::download_response(&dreq, tracker).await {
        Ok(resp) => {
            oplog::write_op_logs(
                &state.db,
                &actor,
                &[oplog::OpEntry::ok("download", query_path.clone(), "")],
            )
            .await;
            resp
        }
        Err(e) => {
            oplog::write_op_logs(
                &state.db,
                &actor,
                &[oplog::OpEntry::failed(
                    "download",
                    query_path.clone(),
                    err_msg(&e),
                )],
            )
            .await;
            error_response(&e, &rid)
        }
    }
}

async fn files_thumb(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let if_none_match = req
        .headers()
        .get(axum::http::header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    match thumb::thumb_response(&state, &q, if_none_match.as_deref(), &rid).await {
        Ok(resp) => resp,
        Err(e) => error_response(&e, &rid),
    }
}

async fn files_index(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    // 入队语义与 TS 一致（enqueueIfIdle('files.index', {root}, {maxAttempts:1})）；
    // 处理器在 files::router 中注册（P3-T2 colanas-indexer 扫描流水线）。
    let payload = json!({"root": files_root()});
    match state
        .queue
        .enqueue_if_idle("files.index", &payload, None, Some(1))
        .await
    {
        Ok((id, reused)) => json_ok(json!({"taskId": id, "reused": reused})),
        Err(e) => error_response(&ApiError::internal(e.to_string()), &rid),
    }
}

async fn files_index_status(State(state): State<Arc<KernelState>>, _req: Request) -> Response {
    let root = files_root();
    let root_c = root.clone();
    let db = state.db.clone();
    let row = db
        .read(move |conn| {
            use rusqlite::OptionalExtension;
            Ok(conn
                .query_row(
                    "select last_seq, entries, updated_at from index_progress where root = ?1",
                    rusqlite::params![root_c],
                    |r| {
                        Ok((
                            r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                            r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                            r.get::<_, Option<i64>>(2)?,
                        ))
                    },
                )
                .optional()?)
        })
        .await
        .unwrap_or(None);
    let (last_seq, entries, updated_at) = match row {
        Some((s, e, u)) => (s, e, u),
        None => (0, 0, None),
    };
    let stats = state.indexer.stats();
    let max_tx = (stats.max_tx_ms * 100.0).round() / 100.0;
    let max_tx_value = if max_tx.is_finite() && max_tx.fract() == 0.0 {
        json!(max_tx as i64)
    } else if max_tx.is_finite() {
        json!(max_tx)
    } else {
        json!(0)
    };
    json_ok(json!({
        "root": root,
        "indexed": entries,
        "lastSeq": last_seq,
        "updatedAt": updated_at,
        "running": state.indexer.running(),
        "batches": stats.batches,
        "maxTxMs": max_tx_value,
    }))
}

async fn files_search(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let keyword = q_str(&q, "q").unwrap_or_default().trim().to_string();
    if keyword.is_empty() {
        let body = json!({
            "error": "badRequest",
            "message": "q required",
            "code": "badRequest",
            "traceId": rid,
        });
        return json_response(axum::http::StatusCode::BAD_REQUEST, &body);
    }
    let limit_f: f64 = match q.get("limit") {
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                50.0
            } else {
                t.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        Some(other) => js_number(Some(other)),
        None => 50.0,
    };
    let n = if limit_f.is_finite() && limit_f != 0.0 {
        limit_f
    } else {
        50.0
    };
    let limit = n.clamp(1.0, 200.0) as i64;

    let utf16_len = keyword.encode_utf16().count();
    let fts: Option<String> = if utf16_len >= 3 {
        Some(format!("\"{}\"", keyword.replace('"', "\"\"")))
    } else {
        None
    };
    let escaped = keyword
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    let db = state.db.clone();
    let rows = db
        .read(move |conn| {
            let mut out: Vec<(String, i64, i64)> = Vec::new();
            match fts {
                Some(term) => {
                    let mut stmt = conn.prepare(
                        "select path, size, mtime from files_meta where rowid in (select rowid from files_meta_fts where files_meta_fts match ?1) order by path limit ?2",
                    )?;
                    let mapped = stmt.query_map(rusqlite::params![term, limit], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                            r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                        ))
                    })?;
                    for row in mapped {
                        out.push(row?);
                    }
                }
                None => {
                    let mut stmt = conn.prepare(
                        "select path, size, mtime from files_meta where path like ?1 escape '\\' order by path limit ?2",
                    )?;
                    let pattern = format!("%{escaped}%");
                    let mapped = stmt.query_map(rusqlite::params![pattern, limit], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                            r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                        ))
                    })?;
                    for row in mapped {
                        out.push(row?);
                    }
                }
            }
            Ok(out)
        })
        .await;
    let rows = match rows {
        Ok(r) => r,
        Err(e) => return error_response(&ApiError::internal(e.to_string()), &rid),
    };
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(path, size, mtime)| json!({"path": path, "size": size, "mtime": mtime}))
        .collect();
    json_ok(json!({"items": items}))
}

async fn files_mkdir(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let uid = req_uid(&req);
    let ip = client_ip(&req);
    let actor = oplog::resolve_actor(&state.db, &uid, &ip).await;
    let data_dir = state.data_dir.to_string_lossy().to_string();
    let body_path = b_str(&body, "path").unwrap_or_default();
    match ops::mkdir(&body, Some(&data_dir)).await {
        Ok(res) => {
            let p = res
                .get("path")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or(body_path.clone());
            oplog::write_op_logs(&state.db, &actor, &[oplog::OpEntry::ok("mkdir", p, "")]).await;
            json_ok(res)
        }
        Err(e) => {
            oplog::write_op_logs(
                &state.db,
                &actor,
                &[oplog::OpEntry::failed(
                    "mkdir",
                    body_path.clone(),
                    err_msg(&e),
                )],
            )
            .await;
            error_response(&e, &rid)
        }
    }
}

async fn files_rename(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let uid = req_uid(&req);
    let ip = client_ip(&req);
    let actor = oplog::resolve_actor(&state.db, &uid, &ip).await;
    let data_dir = state.data_dir.to_string_lossy().to_string();
    let body_path = b_str(&body, "path").unwrap_or_default();
    match ops::rename(&body, &state.db, Some(&data_dir)).await {
        Ok(res) => {
            let p = res
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let from = res
                .get("from")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or(body_path.clone());
            oplog::write_op_logs(
                &state.db,
                &actor,
                &[oplog::OpEntry::ok("rename", p, format!("from {from}"))],
            )
            .await;
            json_ok(res)
        }
        Err(e) => {
            oplog::write_op_logs(
                &state.db,
                &actor,
                &[oplog::OpEntry::failed(
                    "rename",
                    body_path.clone(),
                    err_msg(&e),
                )],
            )
            .await;
            error_response(&e, &rid)
        }
    }
}

async fn files_move(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let uid = req_uid(&req);
    let ip = client_ip(&req);
    let actor = oplog::resolve_actor(&state.db, &uid, &ip).await;
    let action = if body
        .as_object()
        .and_then(|o| o.get("copy"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        "copy"
    } else {
        "move"
    };
    let to = b_str(&body, "to").unwrap_or_default();
    match ops::move_paths(&body, &state.db).await {
        Ok(res) => {
            let mut entries: Vec<oplog::OpEntry> = Vec::new();
            for p in &res.done {
                entries.push(oplog::OpEntry::ok(action, p.clone(), format!("to {to}")));
            }
            for f in &res.failed {
                entries.push(oplog::OpEntry::failed(
                    action,
                    f.path.clone(),
                    f.error.clone(),
                ));
            }
            oplog::write_op_logs(&state.db, &actor, &entries).await;
            json_ok(res.to_json())
        }
        Err(e) => {
            let joined: String = b_str_list(&body, "paths")
                .join(", ")
                .chars()
                .take(1000)
                .collect();
            oplog::write_op_logs(
                &state.db,
                &actor,
                &[oplog::OpEntry::failed(action, joined, err_msg(&e))],
            )
            .await;
            error_response(&e, &rid)
        }
    }
}

async fn files_delete(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let uid = req_uid(&req);
    let ip = client_ip(&req);
    let actor = oplog::resolve_actor(&state.db, &uid, &ip).await;
    let permanent = body
        .as_object()
        .and_then(|o| o.get("permanent"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let action = if permanent { "delete" } else { "trash" };
    match ops::delete(&body, &state.db).await {
        Ok(res) => {
            let mut entries: Vec<oplog::OpEntry> = Vec::new();
            let detail_ok = match &res.trashed_to {
                Some(t) => format!("batch {t}"),
                None => "permanent".to_string(),
            };
            for p in &res.done {
                entries.push(oplog::OpEntry::ok(action, p.clone(), detail_ok.clone()));
            }
            for f in &res.failed {
                entries.push(oplog::OpEntry::failed(
                    action,
                    f.path.clone(),
                    f.error.clone(),
                ));
            }
            oplog::write_op_logs(&state.db, &actor, &entries).await;
            json_ok(res.to_json())
        }
        Err(e) => {
            let joined: String = b_str_list(&body, "paths")
                .join(", ")
                .chars()
                .take(1000)
                .collect();
            oplog::write_op_logs(
                &state.db,
                &actor,
                &[oplog::OpEntry::failed(action, joined, err_msg(&e))],
            )
            .await;
            error_response(&e, &rid)
        }
    }
}

async fn files_trash(State(_state): State<Arc<KernelState>>, _req: Request) -> Response {
    json_ok(ops::trash_list().await)
}

async fn files_trash_restore(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let uid = req_uid(&req);
    let ip = client_ip(&req);
    let actor = oplog::resolve_actor(&state.db, &uid, &ip).await;
    let batch = b_str(&body, "batch").unwrap_or_default();
    match ops::trash_restore(&body).await {
        Ok(res) => {
            let mut entries: Vec<oplog::OpEntry> = Vec::new();
            for p in &res.done {
                entries.push(oplog::OpEntry::ok(
                    "restore",
                    p.clone(),
                    format!("batch {batch}"),
                ));
            }
            for f in &res.failed {
                entries.push(oplog::OpEntry::failed(
                    "restore",
                    f.path.clone(),
                    f.error.clone(),
                ));
            }
            oplog::write_op_logs(&state.db, &actor, &entries).await;
            json_ok(res.to_json())
        }
        Err(e) => {
            oplog::write_op_logs(
                &state.db,
                &actor,
                &[oplog::OpEntry::failed(
                    "restore",
                    batch.clone(),
                    err_msg(&e),
                )],
            )
            .await;
            error_response(&e, &rid)
        }
    }
}

async fn files_trash_empty(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let body = body_json(&req);
    let uid = req_uid(&req);
    let ip = client_ip(&req);
    let actor = oplog::resolve_actor(&state.db, &uid, &ip).await;
    let batch = b_str(&body, "batch").unwrap_or_default();
    let log_path = if batch.is_empty() {
        "*".to_string()
    } else {
        batch.clone()
    };
    match ops::trash_empty(&body).await {
        Ok(res) => {
            let removed = res.get("removed").and_then(|v| v.as_i64()).unwrap_or(0);
            oplog::write_op_logs(
                &state.db,
                &actor,
                &[oplog::OpEntry::ok(
                    "empty",
                    log_path,
                    format!("removed {removed}"),
                )],
            )
            .await;
            json_ok(res)
        }
        Err(e) => {
            oplog::write_op_logs(
                &state.db,
                &actor,
                &[oplog::OpEntry::failed("empty", log_path, err_msg(&e))],
            )
            .await;
            error_response(&e, &rid)
        }
    }
}

async fn files_op_logs(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let q = parse_query(req.uri().query());
    let v = oplog::op_log_list(&state.db, &q).await;
    json_ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_limit(v: &str) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("limit".into(), Value::String(v.to_string()));
        m
    }

    #[test]
    fn list_limit_matches_js_number_coercion() {
        assert_eq!(list_limit(&Map::new()), 200);
        assert_eq!(list_limit(&with_limit("0x10")), 16);
        assert_eq!(list_limit(&with_limit("0b1010")), 10);
        assert_eq!(list_limit(&with_limit("0")), 200);
        assert_eq!(list_limit(&with_limit("")), 200);
        assert_eq!(list_limit(&with_limit("abc")), 200);
        assert_eq!(list_limit(&with_limit("-5")), 1);
        assert_eq!(list_limit(&with_limit("Infinity")), 200);
        assert_eq!(list_limit(&with_limit("-Infinity")), 1);
        assert_eq!(list_limit(&with_limit("50.9")), 50);
        assert_eq!(list_limit(&with_limit("999")), 200);
    }
}

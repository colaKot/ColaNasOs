//! 文件操作日志（对齐 `src/modules/files/oplog.ts`）：写入口 `write_op_logs`，查询 `op_log_list`。

use std::sync::Arc;

use colanas_core::json_util::js_string;
use colanas_core::transfer_store::random_id_b64url;
use colanas_db::Db;
use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value, json};

#[derive(Debug, Clone, Default)]
pub struct OpActor {
    pub uid: String,
    pub username: String,
    pub ip: String,
}

#[derive(Debug, Clone)]
pub struct OpEntry {
    pub action: &'static str,
    pub status: &'static str,
    pub path: String,
    pub detail: String,
}

impl OpEntry {
    pub fn ok(action: &'static str, path: impl Into<String>, detail: impl Into<String>) -> Self {
        OpEntry {
            action,
            status: "ok",
            path: path.into(),
            detail: detail.into(),
        }
    }
    pub fn failed(
        action: &'static str,
        path: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        OpEntry {
            action,
            status: "failed",
            path: path.into(),
            detail: detail.into(),
        }
    }
}

const MAX_ENTRIES: usize = 500;

fn now_sec() -> i64 {
    colanas_core::transfer_store::now_sec()
}

/// 解析操作者：uid 来自 token；username 查账号表（dev-token 用户可能不在表里 → 空）
pub async fn resolve_actor(db: &Arc<Db>, uid: &str, ip: &str) -> OpActor {
    let mut username = String::new();
    if !uid.is_empty() {
        let u = uid.to_string();
        let db2 = db.clone();
        let got = db2
            .read(move |conn| {
                Ok(conn
                    .query_row(
                        "select username from auth_users where id = ?1",
                        params![u],
                        |r| r.get::<_, Option<String>>(0),
                    )
                    .optional()?
                    .flatten()
                    .unwrap_or_default())
            })
            .await;
        if let Ok(name) = got {
            username = name;
        }
    }
    OpActor {
        uid: uid.to_string(),
        username,
        ip: ip.to_string(),
    }
}

fn clip(s: &str) -> String {
    s.chars().take(1000).collect()
}

/// 批量写日志；失败静默（审计不能反过来弄挂业务）
pub async fn write_op_logs(db: &Arc<Db>, actor: &OpActor, entries: &[OpEntry]) {
    type Row = (
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        i64,
    );
    let rows: Vec<Row> = entries
        .iter()
        .filter(|e| !e.action.is_empty())
        .take(MAX_ENTRIES)
        .map(|e| {
            let status = if e.status == "failed" { "failed" } else { "ok" };
            (
                random_id_b64url(8),
                actor.uid.clone(),
                actor.username.clone(),
                e.action.to_string(),
                status.to_string(),
                clip(&e.path),
                clip(&e.detail),
                actor.ip.clone(),
                now_sec(),
            )
        })
        .collect();
    if rows.is_empty() {
        return;
    }
    let db2 = db.clone();
    let _ = db2
        .write(move |tx| {
            for (id, uid, username, action, status, path, detail, ip, at) in &rows {
                tx.execute(
                    "insert into file_op_logs (id, uid, username, action, status, path, detail, ip, created_at) \
                     values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![id, uid, username, action, status, path, detail, ip, at],
                )?;
            }
            Ok(())
        })
        .await;
}

fn clamp_int(value: Option<&Value>, min: i64, max: i64, fallback: i64) -> i64 {
    let Some(v) = value else { return fallback };
    let n = match v {
        Value::String(s) => s.trim().parse::<f64>().ok(),
        other => {
            let f = colanas_core::json_util::js_number(Some(other));
            if f.is_finite() { Some(f) } else { None }
        }
    };
    match n {
        Some(f) if f.is_finite() => f.trunc().clamp(min as f64, max as f64) as i64,
        _ => fallback,
    }
}

fn q_str(q: &Map<String, Value>, key: &str) -> String {
    match q.get(key) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Null) | None => String::new(),
        Some(other) => js_string(Some(other)).trim().to_string(),
    }
}

/// GET /files/op-logs —— 过滤（uid/action/status/q）+ 时间倒序 + 分页
pub async fn op_log_list(db: &Arc<Db>, q: &Map<String, Value>) -> Value {
    let limit = clamp_int(q.get("limit"), 1, 200, 50);
    let offset = clamp_int(q.get("offset"), 0, 1_000_000, 0);
    let uid = q_str(q, "uid");
    let action = q_str(q, "action");
    let status = q_str(q, "status");
    let keyword = q_str(q, "q").to_lowercase();

    let db2 = db.clone();
    let res = db2
        .read(move |conn| {
            let mut conds: Vec<&str> = Vec::new();
            if !uid.is_empty() {
                conds.push("uid = ?");
            }
            if !action.is_empty() {
                conds.push("action = ?");
            }
            if !status.is_empty() {
                conds.push("status = ?");
            }
            if !keyword.is_empty() {
                conds.push(
                    "(instr(lower(path), ?) > 0 or instr(lower(detail), ?) > 0 or instr(lower(username), ?) > 0)",
                );
            }
            let where_sql = if conds.is_empty() {
                String::new()
            } else {
                format!("where {}", conds.join(" and "))
            };
            let mut binds: Vec<String> = Vec::new();
            if !uid.is_empty() {
                binds.push(uid.clone());
            }
            if !action.is_empty() {
                binds.push(action.clone());
            }
            if !status.is_empty() {
                binds.push(status.clone());
            }
            if !keyword.is_empty() {
                binds.push(keyword.clone());
                binds.push(keyword.clone());
                binds.push(keyword.clone());
            }
            let sql = format!(
                "select id, uid, username, action, status, path, detail, ip, created_at \
                 from file_op_logs {where_sql} order by created_at desc, id desc limit ? offset ?"
            );
            let mut stmt = conn.prepare(&sql)?;
            let mut all: Vec<rusqlite::types::Value> = binds.iter().map(|s| rusqlite::types::Value::Text(s.clone())).collect();
            all.push(rusqlite::types::Value::Integer(limit));
            all.push(rusqlite::types::Value::Integer(offset));
            let params_refs: Vec<&dyn rusqlite::ToSql> = all.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
            let rows = stmt
                .query_map(params_refs.as_slice(), |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(7)?.unwrap_or_default(),
                        r.get::<_, Option<i64>>(8)?.unwrap_or(0),
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;

            let count_sql = format!("select count(*) from file_op_logs {where_sql}");
            let mut cstmt = conn.prepare(&count_sql)?;
            let cbinds: Vec<&dyn rusqlite::ToSql> = binds
                .iter()
                .map(|s| s as &dyn rusqlite::ToSql)
                .collect();
            let total: i64 = cstmt.query_row(cbinds.as_slice(), |r| r.get(0))?;
            Ok((rows, total))
        })
        .await;

    let (rows, total) = res.unwrap_or((Vec::new(), 0));
    let items: Vec<Value> = rows
        .into_iter()
        .map(
            |(id, uid, username, action, status, path, detail, ip, created_at)| {
                json!({
                    "id": id,
                    "uid": uid,
                    "username": username,
                    "action": action,
                    "status": status,
                    "path": path,
                    "detail": detail,
                    "ip": ip,
                    "createdAt": created_at,
                })
            },
        )
        .collect();
    json!({
        "items": items,
        "total": total,
        "limit": limit,
        "offset": offset,
    })
}

//! 传输会话存储（逐语义对齐 `kernel/transfer-store.ts`）。
//!
//! 一行一个「传动作」：同 owner + 方向 + 路径且处于活跃态 → 复用同一行（断点续传跨设备成立）。
//! 进度 / 失败 / 收口写入失败不抛错（观测设施不阻断真实传输）；`begin` / `get` / `find_active` 透传 DB 错误。
//! P2a 先落地 files 域用到的部分（begin/advance/finish/fail/get/find_active/set_state）；
//! list/stats/prune 等随 transfer 域（P2a-T2）补全。

use std::sync::Arc;

use base64::Engine as _;
use colanas_db::{Db, DbError};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TransferSession {
    pub id: String,
    pub owner: String,
    pub direction: String,
    pub path: String,
    pub name: String,
    pub size: i64,
    pub transferred: i64,
    pub total_chunks: i64,
    pub done_chunks: Vec<i64>,
    pub state: String,
    pub origin: String,
    pub device: String,
    pub scope: String,
    pub error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub finished_at: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct BeginInput {
    pub id: Option<String>,
    pub owner: String,
    pub direction: String,
    pub path: String,
    pub size: Option<i64>,
    pub total_chunks: Option<i64>,
    pub origin: Option<String>,
    pub device: Option<String>,
    pub scope: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct AdvanceOpts {
    pub chunk_index: Option<i64>,
    pub bytes: Option<i64>,
    pub total_chunks: Option<i64>,
}

pub fn now_sec() -> i64 {
    (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0))
        / 1000
}

/// 取路径末段做展示名（`baseNameOf`）：兼容 `/` 与 `\`
pub fn base_name_of(p: &str) -> String {
    let trimmed = p.trim_end_matches(['/', '\\']);
    match trimmed.rfind(['/', '\\']) {
        Some(cut) => trimmed[cut + 1..].to_string(),
        None => trimmed.to_string(),
    }
}

fn parse_chunks(raw: &str) -> Vec<i64> {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(arr)) => arr
            .into_iter()
            .filter_map(|x| {
                x.as_i64()
                    .or_else(|| x.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64))
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn row_to_session(row: &rusqlite::Row<'_>) -> rusqlite::Result<TransferSession> {
    let done_raw: String = row.get("done_chunks")?;
    let direction: String = row.get("direction")?;
    let scope: String = row.get("scope")?;
    Ok(TransferSession {
        id: row.get("id")?,
        owner: row.get("owner")?,
        direction: if direction == "download" {
            "download".into()
        } else {
            "upload".into()
        },
        path: row.get("path")?,
        name: row.get("name")?,
        size: row.get("size")?,
        transferred: row.get("transferred")?,
        total_chunks: row.get("total_chunks")?,
        done_chunks: parse_chunks(&done_raw),
        state: row.get("state")?,
        origin: row.get("origin")?,
        device: row.get("device")?,
        scope: if scope == "background" {
            "background".into()
        } else {
            "user".into()
        },
        error: row.get("error")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
        finished_at: row.get("finished_at")?,
    })
}

const SELECT_COLS: &str = "id, owner, direction, path, name, size, transferred, total_chunks, done_chunks, state, origin, device, scope, error, created_at, updated_at, finished_at";

fn select_by_id(conn: &Connection, id: &str) -> rusqlite::Result<Option<TransferSession>> {
    let sql = format!("select {SELECT_COLS} from transfer_sessions where id = ?1");
    conn.query_row(&sql, params![id], row_to_session).optional()
}

fn select_active(
    conn: &Connection,
    owner: &str,
    direction: &str,
    path: &str,
) -> rusqlite::Result<Option<TransferSession>> {
    let sql = format!(
        "select {SELECT_COLS} from transfer_sessions \
         where owner = ?1 and direction = ?2 and path = ?3 \
           and state in ('pending', 'active', 'paused') limit 1"
    );
    conn.query_row(&sql, params![owner, direction, path], row_to_session)
        .optional()
}

fn random_suffix() -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut buf = [0u8; 8];
    let _ = getrandom::fill(&mut buf);
    let mut out = String::with_capacity(10);
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for b in buf {
        acc = (acc << 8) | b as u32;
        bits += 8;
        while bits >= 5 && out.len() < 10 {
            bits -= 5;
            out.push(ALPHABET[((acc >> bits) & 31) as usize] as char);
        }
    }
    out
}

pub fn random_id_b64url(len_bytes: usize) -> String {
    let mut buf = vec![0u8; len_bytes];
    let _ = getrandom::fill(&mut buf);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf)
}

#[derive(Clone)]
pub struct TransferStore {
    db: Arc<Db>,
}

fn dbe(e: DbError) -> String {
    e.to_string()
}

impl TransferStore {
    pub fn new(db: Arc<Db>) -> Self {
        TransferStore { db }
    }

    /// 开启（或复用）一个会话：同 owner + 方向 + 路径且活跃 → 复用并重置为 active（保留已传字节）。
    pub async fn begin(&self, input: BeginInput) -> Result<TransferSession, String> {
        let at = now_sec();
        let path = input.path.clone();
        let scope = if input.scope.as_deref() == Some("background") {
            "background"
        } else {
            "user"
        };
        let owner = input.owner.clone();
        let direction = input.direction.clone();
        let db = self.db.clone();
        let path_q = path.clone();
        let existing = db
            .read(move |conn| Ok(select_active(conn, &owner, &direction, &path_q)?))
            .await
            .map_err(dbe)?;
        if let Some(row) = existing {
            let size = match input.size {
                Some(s) if s != 0 => s,
                _ => row.size,
            };
            let total_chunks = match input.total_chunks {
                Some(t) if t != 0 => t,
                _ => row.total_chunks,
            };
            let resized = size > 0 && row.size > 0 && size != row.size;
            let new_size = if size != 0 { size } else { row.size };
            let new_total = if total_chunks != 0 {
                total_chunks
            } else {
                row.total_chunks
            };
            let transferred = if resized { 0 } else { row.transferred };
            let done_chunks = if resized {
                "[]".to_string()
            } else {
                serde_json::to_string(&row.done_chunks).unwrap_or_else(|_| "[]".into())
            };
            let origin = match input.origin.as_deref() {
                Some(o) if !o.is_empty() => o.to_string(),
                _ => row.origin.clone(),
            };
            let device = match input.device.as_deref() {
                Some(d) if !d.is_empty() => d.to_string(),
                _ => row.device.clone(),
            };
            let id = row.id.clone();
            let scope_s = scope.to_string();
            let db2 = self.db.clone();
            db2.write(move |tx| {
                tx.execute(
                    "update transfer_sessions set state = 'active', size = ?1, total_chunks = ?2, \
                     transferred = ?3, done_chunks = ?4, origin = ?5, device = ?6, scope = ?7, \
                     error = null, updated_at = ?8, finished_at = null where id = ?9",
                    params![
                        new_size,
                        new_total,
                        transferred,
                        done_chunks,
                        origin,
                        device,
                        scope_s,
                        at,
                        id
                    ],
                )?;
                Ok(())
            })
            .await
            .map_err(dbe)?;
            let row_id = row.id.clone();
            let db3 = self.db.clone();
            if let Some(fresh) = db3
                .read(move |conn| Ok(select_by_id(conn, &row_id)?))
                .await
                .map_err(dbe)?
            {
                return Ok(fresh);
            }
            return Ok(row);
        }

        let id = match &input.id {
            Some(v) if !v.is_empty() => v.clone(),
            _ => format!("tf_{at}_{}", random_suffix()),
        };
        let size = input.size.unwrap_or(0).max(0);
        let total_chunks = input.total_chunks.unwrap_or(0).max(0);
        let name = base_name_of(&path);
        let origin = input.origin.clone().unwrap_or_default();
        let device = input.device.clone().unwrap_or_default();
        let scope_s = scope.to_string();
        let id_c = id.clone();
        let owner_c = input.owner.clone();
        let dir_c = input.direction.clone();
        let path_c = path.clone();
        let name_c = name.clone();
        let db2 = self.db.clone();
        db2.write(move |tx| {
            tx.execute(
                "insert into transfer_sessions (id, owner, direction, path, name, size, transferred, \
                 total_chunks, done_chunks, state, origin, device, scope, error, created_at, updated_at, finished_at) \
                 values (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, '[]', 'active', ?8, ?9, ?10, null, ?11, ?11, null)",
                params![id_c, owner_c, dir_c, path_c, name_c, size, total_chunks, origin, device, scope_s, at],
            )?;
            Ok(())
        })
        .await
        .map_err(dbe)?;
        Ok(TransferSession {
            id,
            owner: input.owner.clone(),
            direction: input.direction.clone(),
            path,
            name,
            size,
            transferred: 0,
            total_chunks,
            done_chunks: Vec::new(),
            state: "active".to_string(),
            origin: input.origin.unwrap_or_default(),
            device: input.device.unwrap_or_default(),
            scope: scope.to_string(),
            error: None,
            created_at: at,
            updated_at: at,
            finished_at: None,
        })
    }

    /// 推进进度：不带 chunk_index 时只累加字节；带 chunk_index 时按分片去重并封顶到 size。
    pub async fn advance(&self, id: &str, opts: AdvanceOpts) {
        let at = now_sec();
        let id = id.to_string();
        let bytes = opts.bytes.unwrap_or(0);
        let db = self.db.clone();
        let res = if opts.chunk_index.is_none() {
            db.write(move |tx| {
                tx.execute(
                    "update transfer_sessions set transferred = transferred + ?1, updated_at = ?2 where id = ?3",
                    params![bytes, at, id],
                )?;
                Ok(())
            })
            .await
        } else {
            let chunk_index = opts.chunk_index.unwrap_or(0);
            let total_opt = opts.total_chunks.unwrap_or(0);
            db.write(move |tx| {
                let Some(row) = select_by_id(tx, &id)? else {
                    return Ok(());
                };
                let mut done = row.done_chunks.clone();
                let already = done.contains(&chunk_index);
                if !already {
                    done.push(chunk_index);
                }
                done.sort_unstable();
                let transferred = if already {
                    row.transferred
                } else {
                    let cap = if row.size > 0 { row.size } else { 9_007_199_254_740_991 };
                    cap.min(row.transferred + bytes)
                };
                let total_chunks = if total_opt != 0 { total_opt } else { row.total_chunks };
                tx.execute(
                    "update transfer_sessions set transferred = ?1, done_chunks = ?2, total_chunks = ?3, updated_at = ?4 where id = ?5",
                    params![
                        transferred,
                        serde_json::to_string(&done).unwrap_or_else(|_| "[]".into()),
                        total_chunks,
                        at,
                        id
                    ],
                )?;
                Ok(())
            })
            .await
        };
        // 统计失败不影响真实传输
        let _ = res;
    }

    pub async fn finish(&self, id: &str, size: Option<i64>) {
        let at = now_sec();
        let id = id.to_string();
        let size = size.unwrap_or(0);
        let db = self.db.clone();
        let _ = db
            .write(move |tx| {
                tx.execute(
                    "update transfer_sessions set state = 'done', \
                     transferred = case when ?1 > 0 then ?1 else transferred end, \
                     size = case when ?1 > 0 then ?1 else size end, \
                     updated_at = ?2, finished_at = ?2, error = null where id = ?3",
                    params![size, at, id],
                )?;
                Ok(())
            })
            .await;
    }

    pub async fn fail(&self, id: &str, error: &str) {
        let at = now_sec();
        let id = id.to_string();
        let error = error.to_string();
        let db = self.db.clone();
        let _ = db
            .write(move |tx| {
                tx.execute(
                    "update transfer_sessions set state = 'failed', error = ?1, updated_at = ?2, finished_at = ?2 where id = ?3",
                    params![error, at, id],
                )?;
                Ok(())
            })
            .await;
    }

    pub async fn set_state(&self, id: &str, state: &str) -> Result<bool, String> {
        let at = now_sec();
        let finished = if matches!(state, "done" | "failed" | "canceled") {
            Some(at)
        } else {
            None
        };
        let id = id.to_string();
        let state = state.to_string();
        let db = self.db.clone();
        db.write(move |tx| {
            let n = tx.execute(
                "update transfer_sessions set state = ?1, updated_at = ?2, finished_at = ?3 where id = ?4",
                params![state, at, finished, id],
            )?;
            Ok(n > 0)
        })
        .await
        .map_err(dbe)
    }

    pub async fn get(&self, id: &str) -> Result<Option<TransferSession>, String> {
        let id = id.to_string();
        let db = self.db.clone();
        db.read(move |conn| Ok(select_by_id(conn, &id)?))
            .await
            .map_err(dbe)
    }

    pub async fn find_active(
        &self,
        owner: &str,
        direction: &str,
        path: &str,
    ) -> Result<Option<TransferSession>, String> {
        let owner = owner.to_string();
        let direction = direction.to_string();
        let path = path.to_string();
        let db = self.db.clone();
        db.read(move |conn| Ok(select_active(conn, &owner, &direction, &path)?))
            .await
            .map_err(dbe)
    }

    /// 批量补用户名（`fillOwnerNames`）：返回带 `ownerName` 字段的 JSON 对象数组
    pub async fn fill_owner_names(&self, items: Vec<TransferSession>) -> Vec<Value> {
        let mut owners: Vec<String> = Vec::new();
        for s in &items {
            if !s.owner.is_empty() && !owners.contains(&s.owner) {
                owners.push(s.owner.clone());
            }
        }
        let mut names: std::collections::HashMap<String, String> = std::collections::HashMap::new();
        if !owners.is_empty() {
            let db = self.db.clone();
            let rows = db
                .read(move |conn| {
                    let mut stmt = conn.prepare("select id, username from auth_users")?;
                    let mapped = stmt.query_map([], |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                            r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        ))
                    })?;
                    let mut out: Vec<(String, String)> = Vec::new();
                    for row in mapped {
                        out.push(row?);
                    }
                    Ok(out)
                })
                .await;
            if let Ok(rows) = rows {
                for (id, username) in rows {
                    names.insert(id, username);
                }
            }
        }
        items
            .into_iter()
            .map(|s| {
                let mut v = serde_json::to_value(&s).unwrap_or(Value::Null);
                if let Some(m) = v.as_object_mut() {
                    m.insert(
                        "ownerName".into(),
                        Value::String(names.get(&s.owner).cloned().unwrap_or_default()),
                    );
                }
                v
            })
            .collect()
    }

    /// 列出会话（默认只列 user 桶、90 天窗口由 prune 负责；支持 state/direction/owner/q 过滤）
    pub async fn list(&self, opts: ListOpts) -> Result<(Vec<TransferSession>, i64), String> {
        let ListOpts {
            state,
            direction,
            owner,
            q,
            include_background,
            limit,
            offset,
        } = opts;
        let limit_raw = limit.filter(|v| v.is_finite()).unwrap_or(0.0);
        let limit = if limit_raw == 0.0 { 50.0 } else { limit_raw }.clamp(1.0, 200.0) as i64;
        let offset_raw = offset.filter(|v| v.is_finite()).unwrap_or(0.0);
        let offset = offset_raw.max(0.0) as i64;

        let db = self.db.clone();
        db.read(move |conn| {
            let mut conds: Vec<&str> = Vec::new();
            if !include_background {
                conds.push("scope <> 'background'");
            }
            if let Some(st) = &state
                && st != "all"
            {
                conds.push("state = ?");
            }
            if direction.is_some() {
                conds.push("direction = ?");
            }
            if owner.is_some() {
                conds.push("owner = ?");
            }
            if q.is_some() {
                conds.push("(path like ? or name like ?)");
            }
            let filter_sql = if conds.is_empty() {
                String::new()
            } else {
                format!("where {}", conds.join(" and "))
            };
            let mut binds: Vec<String> = Vec::new();
            if let Some(st) = &state
                && st != "all"
            {
                binds.push(st.clone());
            }
            if let Some(d) = &direction {
                binds.push(d.clone());
            }
            if let Some(o) = &owner {
                binds.push(o.clone());
            }
            if let Some(kw) = &q {
                let pat = format!("%{kw}%");
                binds.push(pat.clone());
                binds.push(pat);
            }
            let sql = format!(
                "select {SELECT_COLS} from transfer_sessions {filter_sql} order by updated_at desc limit ? offset ?"
            );
            let mut stmt = conn.prepare(&sql)?;
            let mut all: Vec<rusqlite::types::Value> = binds
                .iter()
                .map(|s| rusqlite::types::Value::Text(s.clone()))
                .collect();
            all.push(rusqlite::types::Value::Integer(limit));
            all.push(rusqlite::types::Value::Integer(offset));
            let refs: Vec<&dyn rusqlite::ToSql> =
                all.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
            let items = stmt
                .query_map(refs.as_slice(), row_to_session)?
                .collect::<Result<Vec<_>, _>>()?;

            let count_sql = format!("select count(*) from transfer_sessions {filter_sql}");
            let mut cstmt = conn.prepare(&count_sql)?;
            let cbinds: Vec<&dyn rusqlite::ToSql> = binds
                .iter()
                .map(|s| s as &dyn rusqlite::ToSql)
                .collect();
            let total: i64 = cstmt.query_row(cbinds.as_slice(), |r| r.get(0))?;
            Ok((items, total))
        })
        .await
        .map_err(dbe)
    }

    /// 面板顶部小结：进行中 / 完成 / 失败 / 暂停 数量 + 活跃字节 + 最近 30s 平均吞吐
    pub async fn stats(&self, include_background: bool) -> Result<TransferStats, String> {
        let at = now_sec();
        let db = self.db.clone();
        db.read(move |conn| {
            let scope_where = if include_background {
                "1 = 1"
            } else {
                "scope <> 'background'"
            };
            let group_sql = format!(
                "select state, count(*) as c, coalesce(sum(transferred), 0) as bytes \
                 from transfer_sessions where {scope_where} group by state"
            );
            let mut active = 0i64;
            let mut done = 0i64;
            let mut failed = 0i64;
            let mut paused = 0i64;
            let mut active_bytes = 0i64;
            let mut stmt = conn.prepare(&group_sql)?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let st: String = row.get(0)?;
                let c: i64 = row.get(1)?;
                let bytes: i64 = row.get(2)?;
                match st.as_str() {
                    "active" | "pending" => {
                        active += c;
                        active_bytes += bytes;
                    }
                    "done" => done += c,
                    "failed" => failed += c,
                    "paused" => paused += c,
                    _ => {}
                }
            }
            let recent_sql = format!(
                "select coalesce(sum(transferred), 0) from transfer_sessions \
                 where state in ('active','pending') and updated_at >= ?1 and {scope_where}"
            );
            let recent: i64 = conn.query_row(&recent_sql, params![at - 30], |r| r.get(0))?;
            Ok(TransferStats {
                active,
                done,
                failed,
                paused,
                active_bytes,
                speed_bps: ((recent as f64) / 30.0).round() as i64,
            })
        })
        .await
        .map_err(dbe)
    }

    /// 清理已结束（done / failed / canceled）的会话记录，不碰磁盘文件。
    /// `days <= 0` = 立刻清空全部已结束记录；`days > 0` = 只删更老的。
    pub async fn prune(&self, days: f64) -> Result<usize, String> {
        let now = now_sec();
        let cutoff = if days > 0.0 {
            let d = days.max(1.0);
            now - (d * 86400.0) as i64
        } else {
            now + 1
        };
        let db = self.db.clone();
        let deleted = db
            .write(move |tx| {
                let n = tx.execute(
                    "delete from transfer_sessions where state in ('done', 'failed', 'canceled') and updated_at < ?1",
                    params![cutoff],
                )?;
                Ok(n)
            })
            .await
            .map_err(dbe)?;
        // 与 TS 保持可观测一致：`kernel/transfer-store.ts` 取的是 `res.numDeletedRows`，而 Kysely SQLite
        // 的 DELETE 结果是 `numAffectedRows` → `affected` 恒为 0（删除本身照常生效）。详见计划书 §13.67。
        tracing::debug!(deleted, "transfer store prune");
        Ok(0)
    }

    /// 失败记录去洪：user 桶最多保留最近 `keep` 条失败记录（默认 300，钳制 20..5000）
    pub async fn prune_failed_excess(&self, keep: Option<i64>) -> Result<usize, String> {
        let n = keep.filter(|k| *k != 0).unwrap_or(300).clamp(20, 5000);
        let db = self.db.clone();
        let deleted = db
            .write(move |tx| {
                let n = tx.execute(
                    "delete from transfer_sessions where state = 'failed' and scope <> 'background' \
                     and id not in (select id from transfer_sessions where state = 'failed' and scope <> 'background' \
                     order by updated_at desc limit ?1)",
                    params![n],
                )?;
                Ok(n)
            })
            .await
            .map_err(dbe)?;
        // 同上：TS 取 `res.numDeletedRows` → 恒 0（删除照常生效）
        tracing::debug!(deleted, "transfer failed-excess pruned");
        Ok(0)
    }
}

#[derive(Debug, Clone, Default)]
pub struct ListOpts {
    pub state: Option<String>,
    pub direction: Option<String>,
    pub owner: Option<String>,
    pub q: Option<String>,
    pub include_background: bool,
    pub limit: Option<f64>,
    pub offset: Option<f64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TransferStats {
    pub active: i64,
    pub done: i64,
    pub failed: i64,
    pub paused: i64,
    pub active_bytes: i64,
    pub speed_bps: i64,
}

pub fn create_transfer_store(db: Arc<Db>) -> TransferStore {
    TransferStore::new(db)
}

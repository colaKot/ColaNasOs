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
}

pub fn create_transfer_store(db: Arc<Db>) -> TransferStore {
    TransferStore::new(db)
}

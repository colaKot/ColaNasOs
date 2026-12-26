//! SQLite 句柄：单写者 actor + 读连接池。
//!
//! 与 `kernel/db.ts` 的 pragma 完全一致：
//! `journal_mode=WAL`、`synchronous=NORMAL`、`busy_timeout=5000`、`foreign_keys=ON`、
//! `temp_store=MEMORY`、`cache_size=-64000`、`mmap_size=268435456`（失败忽略）。
//! 读连接额外 `query_only=ON`（计划书 §5.3）。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, OpenFlags, Transaction};
use tokio::sync::oneshot;

use crate::error::DbError;

/// 写者 actor 的任务：在写连接（独占）上执行一段闭包。
type WriteJob = Box<dyn FnOnce(&mut Connection) + Send + 'static>;

struct DbInner {
    writer: std::sync::mpsc::Sender<WriteJob>,
    readers: Mutex<Vec<Connection>>,
    path: PathBuf,
}

#[derive(Clone)]
pub struct Db {
    inner: Arc<DbInner>,
}

/// `quick_check` 结果：`ok` 为真当且仅当只有一条 `ok` 记录（对齐 `kernel/db.ts:checkIntegrity`）。
#[derive(Debug, Clone, serde::Serialize)]
pub struct IntegrityResult {
    pub ok: bool,
    pub messages: Vec<String>,
}

impl Db {
    /// 打开数据库：建写连接 + N 个读连接 + 写者线程。
    pub fn open(path: impl AsRef<Path>) -> Result<Db, DbError> {
        let path = path.as_ref().to_path_buf();
        let write_conn = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        apply_write_pragmas(&write_conn)?;

        let reader_count = std::thread::available_parallelism()
            .map(|v| v.get())
            .unwrap_or(4)
            .clamp(1, 8);
        let mut readers = Vec::with_capacity(reader_count);
        for _ in 0..reader_count {
            let conn = Connection::open_with_flags(
                &path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            apply_read_pragmas(&conn)?;
            readers.push(conn);
        }

        let (tx, rx) = std::sync::mpsc::channel::<WriteJob>();
        let mut conn = write_conn;
        std::thread::Builder::new()
            .name("colanas-db-writer".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    job(&mut conn);
                }
                // 发送端全部释放（Db 被 drop）：连接随线程退出关闭
            })
            .map_err(|e| DbError::Join(e.to_string()))?;

        Ok(Db {
            inner: Arc::new(DbInner {
                writer: tx,
                readers: Mutex::new(readers),
                path,
            }),
        })
    }

    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    /// 读请求：从读池取一条连接在阻塞线程池里执行，用完放回。
    pub async fn read<T, F>(&self, f: F) -> Result<T, DbError>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T, DbError> + Send + 'static,
    {
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || {
            let conn = {
                let mut pool = inner.readers.lock().unwrap_or_else(|e| e.into_inner());
                pool.pop()
            };
            let Some(conn) = conn else {
                return Err(DbError::Closed);
            };
            let result = f(&conn);
            {
                let mut pool = inner.readers.lock().unwrap_or_else(|e| e.into_inner());
                pool.push(conn);
            }
            result
        })
        .await
        .map_err(|e| DbError::Join(e.to_string()))?
    }

    /// 写请求：交给单写者 actor，在事务里执行闭包；闭包返回 `Err` 则回滚。
    pub async fn write<T, F>(&self, f: F) -> Result<T, DbError>
    where
        T: Send + 'static,
        F: FnOnce(&Transaction<'_>) -> Result<T, DbError> + Send + 'static,
    {
        let (tx, rx) = oneshot::channel::<Result<T, DbError>>();
        let job: WriteJob = Box::new(move |conn: &mut Connection| {
            let outcome = (|| -> Result<T, DbError> {
                let tran = conn.transaction()?;
                let value = f(&tran)?;
                tran.commit()?;
                Ok(value)
            })();
            let _ = tx.send(outcome);
        });
        self.inner.writer.send(job).map_err(|_| DbError::Closed)?;
        rx.await.map_err(|_| DbError::Closed)?
    }

    /// 启动完整性检查：`PRAGMA quick_check` 必须只有一条 `ok`。
    /// VACUUM 碎片整理（不走事务：SQLite 禁止在事务里 VACUUM）。
    /// 顺序对齐 TS `settings.ts /system/db/compact`：checkpoint(truncate) → vacuum → checkpoint(truncate)。
    pub async fn compact(&self) -> Result<(), DbError> {
        let (tx, rx) = oneshot::channel::<Result<(), DbError>>();
        let job: WriteJob = Box::new(move |conn: &mut Connection| {
            let outcome = (|| -> Result<(), DbError> {
                conn.execute_batch(
                    "pragma wal_checkpoint(truncate); vacuum; pragma wal_checkpoint(truncate);",
                )?;
                Ok(())
            })();
            let _ = tx.send(outcome);
        });
        self.inner.writer.send(job).map_err(|_| DbError::Closed)?;
        rx.await.map_err(|_| DbError::Closed)?
    }

    /// 在线备份到单文件（`VACUUM INTO ?1`，SQLite 官方在线备份；update 切指针前做尽力快照）
    pub async fn vacuum_into(&self, dest: &str) -> Result<(), DbError> {
        let dest = dest.to_string();
        let (tx, rx) = oneshot::channel::<Result<(), DbError>>();
        let job: WriteJob = Box::new(move |conn: &mut Connection| {
            let outcome = (|| -> Result<(), DbError> {
                conn.execute("VACUUM INTO ?1", rusqlite::params![&dest])?;
                Ok(())
            })();
            let _ = tx.send(outcome);
        });
        self.inner.writer.send(job).map_err(|_| DbError::Closed)?;
        rx.await.map_err(|_| DbError::Closed)?
    }

    pub async fn quick_check(&self) -> Result<IntegrityResult, DbError> {
        let messages = self
            .read(|conn| {
                let mut stmt = conn.prepare("PRAGMA quick_check")?;
                let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
                let mut out = Vec::new();
                for r in rows {
                    out.push(r?);
                }
                Ok(out)
            })
            .await?;
        let ok = messages.len() == 1 && messages[0] == "ok";
        Ok(IntegrityResult { ok, messages })
    }

    /// `ANALYZE` 刷新 `sqlite_stat1`（仅本次启动确实执行过迁移时调用；失败不阻断启动）。
    pub async fn analyze(&self) -> Result<(), DbError> {
        self.write(|tx| {
            let _ = tx.execute_batch("ANALYZE");
            Ok(())
        })
        .await
    }
}

fn apply_write_pragmas(conn: &Connection) -> Result<(), DbError> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;\
         PRAGMA synchronous = NORMAL;\
         PRAGMA busy_timeout = 5000;\
         PRAGMA foreign_keys = ON;\
         PRAGMA temp_store = MEMORY;\
         PRAGMA cache_size = -64000;",
    )?;
    // 只读映射 256 MB：受限环境可能失败，失败退回默认（不影响正确性）
    let _ = conn.execute_batch("PRAGMA mmap_size = 268435456;");
    Ok(())
}

fn apply_read_pragmas(conn: &Connection) -> Result<(), DbError> {
    conn.execute_batch(
        "PRAGMA busy_timeout = 5000;\
         PRAGMA temp_store = MEMORY;\
         PRAGMA cache_size = -64000;\
         PRAGMA query_only = ON;",
    )?;
    Ok(())
}

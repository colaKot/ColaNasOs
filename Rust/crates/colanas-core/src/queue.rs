//! 持久化任务队列（对齐 `kernel/queue.ts`）。
//!
//! - 状态机：pending → running → done / failed / canceled（另有 paused）
//! - 失败退避 `15s × 2^(attempt-1)`（上限 5 min，`COLANAS_TASK_RETRY_BASE_MS` 可覆盖），直到 `max_attempts`
//! - `exclusive` 同类型同一时刻只允许一个 running
//! - `recover()` 启动时把 running 回滚为 pending
//! - 历史保留默认 30 天（`COLANAS_TASK_RETENTION_DAYS`，下限 1 天）

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use colanas_db::{Db, DbError};
use serde::Serialize;
use serde_json::{Map, Value};
use tokio::sync::Notify;

use crate::config::now_ms;
use crate::json_util::js_f64;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait TaskHandler: Send + Sync {
    fn run<'a>(&'a self, payload: Value, ctx: TaskContext) -> BoxFuture<'a, Result<Value, String>>;
}

/// 闭包式 handler 适配器
pub struct FnHandler<F>(pub F);

impl<F, Fut> TaskHandler for FnHandler<F>
where
    F: Fn(Value, TaskContext) -> Fut + Send + Sync,
    Fut: Future<Output = Result<Value, String>> + Send + 'static,
{
    fn run<'a>(&'a self, payload: Value, ctx: TaskContext) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move { (self.0)(payload, ctx).await })
    }
}

const TASK_COLS: &str = "id, type, payload, state, priority, attempts, max_attempts, progress, done_count, total_count, error, next_run_at, created_at, started_at, finished_at";

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TaskRow {
    pub id: String,
    #[serde(rename = "type")]
    pub task_type: String,
    pub payload: String,
    pub state: String,
    pub priority: i64,
    pub attempts: i64,
    pub max_attempts: i64,
    #[serde(serialize_with = "js_f64::serialize")]
    pub progress: f64,
    pub done_count: i64,
    pub total_count: i64,
    pub error: Option<String>,
    pub next_run_at: Option<i64>,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
}

fn task_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskRow> {
    Ok(TaskRow {
        id: row.get(0)?,
        task_type: row.get(1)?,
        payload: row.get(2)?,
        state: row.get(3)?,
        priority: row.get(4)?,
        attempts: row.get(5)?,
        max_attempts: row.get(6)?,
        progress: row.get(7)?,
        done_count: row.get(8)?,
        total_count: row.get(9)?,
        error: row.get(10)?,
        next_run_at: row.get(11)?,
        created_at: row.get(12)?,
        started_at: row.get(13)?,
        finished_at: row.get(14)?,
    })
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct TaskStats {
    pub pending: i64,
    pub running: i64,
    pub paused: i64,
    pub done: i64,
    pub failed: i64,
    pub canceled: i64,
}

#[derive(Clone)]
pub struct TaskContext {
    pub id: String,
    pub task_type: String,
    pub attempt: i64,
    queue: TaskQueue,
}

impl TaskContext {
    /// 上报进度（`done` / `total` 可选「条目口径」）
    pub async fn progress(&self, pct: f64, done: Option<i64>, total: Option<i64>) {
        let _ = self.queue.progress(&self.id, pct, done, total).await;
    }

    pub fn log(&self, level: &str, message: &str, meta: Option<Value>) {
        match level {
            "info" => tracing::info!(task = %self.id, meta = ?meta, "{message}"),
            _ => tracing::warn!(task = %self.id, meta = ?meta, "{message}"),
        }
    }

    pub async fn is_canceled(&self) -> bool {
        match self.queue.get(&self.id).await {
            Ok(Some(row)) => row.state == "canceled",
            _ => true,
        }
    }
}

struct Inner {
    db: Arc<Db>,
    handlers: RwLock<HashMap<String, Arc<dyn TaskHandler>>>,
    exclusive: RwLock<HashSet<String>>,
    running: AtomicUsize,
    started: AtomicBool,
    closed: AtomicBool,
    concurrency: AtomicUsize,
    poll_ms: AtomicUsize,
    worker: Mutex<Option<tokio::task::JoinHandle<()>>>,
    notify: Notify,
}

#[derive(Clone)]
pub struct TaskQueue {
    inner: Arc<Inner>,
}

fn retry_base_ms() -> i64 {
    match std::env::var("COLANAS_TASK_RETRY_BASE_MS")
        .ok()
        .and_then(|s| s.trim().parse::<f64>().ok())
    {
        Some(v) if v.is_finite() && v > 0.0 => v as i64,
        _ => 15_000,
    }
}

fn retention_days() -> i64 {
    match std::env::var("COLANAS_TASK_RETENTION_DAYS")
        .ok()
        .and_then(|s| s.trim().parse::<f64>().ok())
    {
        Some(v) if v.is_finite() && v != 0.0 => (v as i64).max(1),
        _ => 30,
    }
}

const RETRY_MAX_MS: i64 = 5 * 60_000;

impl TaskQueue {
    pub async fn create(db: Arc<Db>) -> Result<TaskQueue, DbError> {
        db.write(|tx| {
            tx.execute_batch(
                "create table if not exists tasks (\
                   id text primary key,\
                   type text not null,\
                   payload text not null,\
                   state text not null,\
                   priority integer not null default 1,\
                   attempts integer not null default 0,\
                   max_attempts integer not null default 3,\
                   progress real not null default 0,\
                   done_count integer not null default 0,\
                   total_count integer not null default 0,\
                   error text,\
                   next_run_at integer,\
                   created_at integer not null,\
                   started_at integer,\
                   finished_at integer\
                 );\
                 create index if not exists idx_tasks_state on tasks (state, priority, created_at);",
            )?;
            // 老库补列（已存在时忽略错误）
            let _ = tx.execute_batch("alter table tasks add column next_run_at integer");
            let _ = tx.execute_batch("alter table tasks add column done_count integer not null default 0");
            let _ = tx.execute_batch("alter table tasks add column total_count integer not null default 0");
            Ok(())
        })
        .await?;
        Ok(TaskQueue {
            inner: Arc::new(Inner {
                db,
                handlers: RwLock::new(HashMap::new()),
                exclusive: RwLock::new(HashSet::new()),
                running: AtomicUsize::new(0),
                started: AtomicBool::new(false),
                closed: AtomicBool::new(false),
                concurrency: AtomicUsize::new(1),
                poll_ms: AtomicUsize::new(500),
                worker: Mutex::new(None),
                notify: Notify::new(),
            }),
        })
    }

    // ------------------------------------------------------------ 生产者

    pub async fn enqueue(
        &self,
        ty: &str,
        payload: &Value,
        priority: Option<i64>,
        max_attempts: Option<i64>,
    ) -> Result<String, DbError> {
        let id = uuid::Uuid::new_v4().to_string();
        let ty = ty.to_string();
        let payload_text = serde_json::to_string(payload).unwrap_or_else(|_| "null".to_string());
        let id_for_db = id.clone();
        let now = now_ms();
        self.inner
            .db
            .write(move |tx| {
                tx.execute(
                    "insert into tasks (id, type, payload, state, priority, max_attempts, created_at) \
                     values (?1, ?2, ?3, 'pending', ?4, ?5, ?6)",
                    rusqlite::params![id_for_db, ty, payload_text, priority.unwrap_or(1), max_attempts.unwrap_or(3), now],
                )?;
                Ok(())
            })
            .await?;
        self.inner.notify.notify_one();
        Ok(id)
    }

    /// 去重入队：同类型 + 同 payload 已有 pending / running 时直接复用。
    pub async fn enqueue_if_idle(
        &self,
        ty: &str,
        payload: &Value,
        priority: Option<i64>,
        max_attempts: Option<i64>,
    ) -> Result<(String, bool), DbError> {
        let body = serde_json::to_string(payload).unwrap_or_else(|_| "null".to_string());
        let ty_owned = ty.to_string();
        let body_for_db = body.clone();
        let existing: Option<String> = self
            .inner
            .db
            .read(move |conn| {
                let mut stmt = conn.prepare(
                    "select id from tasks where type = ?1 and payload = ?2 and state in ('pending', 'running') limit 1",
                )?;
                let mut rows = stmt.query_map(rusqlite::params![ty_owned, body_for_db], |r| r.get::<_, String>(0))?;
                match rows.next() {
                    Some(r) => Ok(Some(r?)),
                    None => Ok(None),
                }
            })
            .await?;
        if let Some(id) = existing {
            return Ok((id, true));
        }
        let id = self.enqueue(ty, payload, priority, max_attempts).await?;
        Ok((id, false))
    }

    // ------------------------------------------------------------ 消费者

    pub fn register(
        &self,
        ty: &str,
        handler: Arc<dyn TaskHandler>,
        exclusive: bool,
    ) -> Result<(), String> {
        {
            let mut handlers = self
                .inner
                .handlers
                .write()
                .unwrap_or_else(|e| e.into_inner());
            if handlers.contains_key(ty) {
                return Err(format!("task handler already registered: {ty}"));
            }
            handlers.insert(ty.to_string(), handler);
        }
        if exclusive {
            self.inner
                .exclusive
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert(ty.to_string());
        }
        Ok(())
    }

    pub fn registered(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .inner
            .handlers
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        out.sort();
        out
    }

    pub fn start(&self, concurrency: usize, poll_ms: usize) {
        if self.inner.started.swap(true, Ordering::SeqCst) {
            return;
        }
        self.inner.closed.store(false, Ordering::SeqCst);
        self.inner
            .concurrency
            .store(concurrency.clamp(1, 8), Ordering::SeqCst);
        self.inner.poll_ms.store(poll_ms.max(50), Ordering::SeqCst);
        let q = self.clone();
        let handle = tokio::spawn(async move { q.worker_loop().await });
        *self.inner.worker.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
    }

    async fn worker_loop(&self) {
        crate::watchdog::note_worker_start("task-worker");
        loop {
            if !self.inner.started.load(Ordering::SeqCst) {
                break;
            }
            let concurrency = self.inner.concurrency.load(Ordering::SeqCst);
            let running = self.inner.running.load(Ordering::SeqCst);
            if running < concurrency {
                let slots = concurrency - running;
                match self.claim(slots).await {
                    Ok(claimed) => {
                        for task in claimed {
                            self.inner.running.fetch_add(1, Ordering::SeqCst);
                            let q = self.clone();
                            tokio::spawn(async move {
                                // 用嵌套 tokio::spawn 接住 handler 的 panic（release 已改 unwind）：
                                // 单个坏任务只按失败重试/记错，不把整个内核进程带走。
                                let task_id = task.id.clone();
                                let task_type = task.task_type.clone();
                                let q_task = q.clone();
                                let joined =
                                    tokio::spawn(async move { q_task.execute(task).await }).await;
                                if let Err(e) = joined {
                                    if e.is_panic() {
                                        let msg = format!("task panicked: {e}");
                                        tracing::error!(id = %task_id, ty = %task_type, error = %msg, "task panicked");
                                        let _ = q.fail(&task_id, &msg, true).await;
                                    } else {
                                        tracing::warn!(id = %task_id, ty = %task_type, error = %e, "task join failed");
                                    }
                                }
                                q.inner.running.fetch_sub(1, Ordering::SeqCst);
                                q.inner.notify.notify_one();
                            });
                        }
                    }
                    Err(e) => tracing::warn!("task claim failed: {e}"),
                }
            }
            let poll = Duration::from_millis(self.inner.poll_ms.load(Ordering::SeqCst) as u64);
            tokio::select! {
                _ = self.inner.notify.notified() => {},
                _ = tokio::time::sleep(poll) => {},
            }
        }
    }

    async fn execute(&self, task: TaskRow) {
        let handler = self
            .inner
            .handlers
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&task.task_type)
            .cloned();
        let Some(handler) = handler else {
            let _ = self
                .fail(
                    &task.id,
                    &format!("no handler registered for task type: {}", task.task_type),
                    false,
                )
                .await;
            return;
        };
        let _wd_guard = crate::watchdog::op_guard(
            format!("task:{}", task.id),
            format!("task:{}", task.task_type),
        );
        let ctx = TaskContext {
            id: task.id.clone(),
            task_type: task.task_type.clone(),
            attempt: task.attempts,
            queue: self.clone(),
        };
        let payload: Value = if task.payload.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&task.payload).unwrap_or(Value::Null)
        };
        match handler.run(payload, ctx).await {
            Ok(result) => {
                let _ = self.complete(&task.id).await;
                tracing::info!(id = %task.id, ty = %task.task_type, attempt = task.attempts, result = ?result, "task done");
            }
            Err(message) => {
                let msg: String = message.chars().take(500).collect();
                let _ = self.fail(&task.id, &msg, true).await;
                tracing::warn!(id = %task.id, ty = %task.task_type, attempt = task.attempts, error = %msg, "task failed");
            }
        }
    }

    /// 停止领取新任务，并等待正在执行的最多 10 s
    pub async fn stop(&self) {
        self.inner.started.store(false, Ordering::SeqCst);
        self.inner.closed.store(true, Ordering::SeqCst);
        self.inner.notify.notify_one();
        if let Some(handle) = self
            .inner
            .worker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            handle.abort();
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while self.inner.running.load(Ordering::SeqCst) > 0 && std::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// 清理终态且超过保留天数的历史行；返回删除行数。
    pub async fn prune(&self, keep_days: Option<i64>) -> Result<usize, DbError> {
        if self.inner.closed.load(Ordering::SeqCst) {
            return Ok(0);
        }
        let keep = keep_days.unwrap_or_else(retention_days);
        let cutoff = now_ms() - keep * 86_400_000;
        self.inner
            .db
            .write(move |tx| {
                let removed = tx.execute(
                    "delete from tasks \
                      where state in ('done', 'canceled', 'failed') \
                        and next_run_at is null \
                        and coalesce(finished_at, created_at) < ?1",
                    rusqlite::params![cutoff],
                )?;
                Ok(removed)
            })
            .await
    }

    // ------------------------------------------------------------ 状态迁移

    pub async fn claim(&self, limit: usize) -> Result<Vec<TaskRow>, DbError> {
        let types: Vec<String> = self
            .inner
            .handlers
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        if types.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let excl: Vec<String> = self
            .inner
            .exclusive
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect();
        let now = now_ms();
        self.inner
            .db
            .write(move |tx| {
                let mut busy: HashSet<String> = HashSet::new();
                if !excl.is_empty() {
                    let ph = (1..=excl.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ");
                    let sql = format!("select distinct type from tasks where state = 'running' and type in ({ph})");
                    let mut stmt = tx.prepare(&sql)?;
                    let params: Vec<&dyn rusqlite::ToSql> = excl.iter().map(|s| s as &dyn rusqlite::ToSql).collect();
                    let rows = stmt.query_map(params.as_slice(), |r| r.get::<_, String>(0))?;
                    for r in rows {
                        busy.insert(r?);
                    }
                }
                let type_ph = (0..types.len()).map(|i| format!("?{}", i + 2)).collect::<Vec<_>>().join(", ");
                let limit_idx = types.len() + 2;
                let sql = format!(
                    "select {TASK_COLS} from tasks \
                      where state = 'pending' and (next_run_at is null or next_run_at <= ?1) \
                        and type in ({type_ph}) \
                      order by priority asc, created_at asc limit ?{limit_idx}"
                );
                let limit_i64 = limit as i64;
                let mut params: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(types.len() + 2);
                params.push(&now);
                for t in &types {
                    params.push(t);
                }
                params.push(&limit_i64);
                let rows: Vec<TaskRow> = {
                    let mut stmt = tx.prepare(&sql)?;
                    let it = stmt.query_map(params.as_slice(), task_from_row)?;
                    let mut v = Vec::new();
                    for r in it {
                        v.push(r?);
                    }
                    v
                };
                let mut claimed = Vec::new();
                let mut stmt_up = tx.prepare(
                    "update tasks set state='running', attempts=attempts+1, started_at=?1 where id=?2 and state='pending'",
                )?;
                for r in rows {
                    if excl.contains(&r.task_type) {
                        if busy.contains(&r.task_type) {
                            continue;
                        }
                        busy.insert(r.task_type.clone());
                    }
                    let changes = stmt_up.execute(rusqlite::params![now, r.id])?;
                    if changes == 1 {
                        let mut c = r;
                        c.state = "running".to_string();
                        c.attempts += 1;
                        c.started_at = Some(now);
                        claimed.push(c);
                    }
                }
                Ok(claimed)
            })
            .await
    }

    pub async fn progress(
        &self,
        id: &str,
        pct: f64,
        done: Option<i64>,
        total: Option<i64>,
    ) -> Result<(), DbError> {
        let v = pct.clamp(0.0, 100.0);
        let id = id.to_string();
        let d = done.map(|x| x.max(0));
        let t = total.map(|x| x.max(0));
        self.inner
            .db
            .write(move |tx| {
                if d.is_none() && t.is_none() {
                    tx.execute(
                        "update tasks set progress = ?1 where id = ?2",
                        rusqlite::params![v, id],
                    )?;
                } else {
                    tx.execute(
                        "update tasks set progress = ?1, \
                           done_count = coalesce(?2, done_count), \
                           total_count = coalesce(?3, total_count) \
                         where id = ?4",
                        rusqlite::params![v, d, t, id],
                    )?;
                }
                Ok(())
            })
            .await
    }

    pub async fn complete(&self, id: &str) -> Result<(), DbError> {
        let id = id.to_string();
        let now = now_ms();
        self.inner
            .db
            .write(move |tx| {
                tx.execute(
                    "update tasks set state='done', progress=100, finished_at=?1, error=null, \
                       done_count = case when total_count > 0 then total_count else done_count end \
                     where id=?2 and state='running'",
                    rusqlite::params![now, id],
                )?;
                Ok(())
            })
            .await
    }

    pub async fn fail(&self, id: &str, error: &str, retry: bool) -> Result<(), DbError> {
        let Some(task) = self.get(id).await? else {
            return Ok(());
        };
        let id = id.to_string();
        let error = error.to_string();
        let now = now_ms();
        if retry && task.attempts < task.max_attempts {
            let exp = (task.attempts - 1).max(0) as u32;
            let backoff = retry_base_ms()
                .saturating_mul(1i64 << exp.min(20))
                .min(RETRY_MAX_MS);
            let next_run = now + backoff;
            self.inner
                .db
                .write(move |tx| {
                    tx.execute(
                        "update tasks set state='pending', error=?1, next_run_at=?2, started_at=null \
                          where id=?3 and state='running'",
                        rusqlite::params![error, next_run, id],
                    )?;
                    Ok(())
                })
                .await
        } else {
            self.inner
                .db
                .write(move |tx| {
                    tx.execute(
                        "update tasks set state='failed', error=?1, finished_at=?2 where id=?3 and state='running'",
                        rusqlite::params![error, now, id],
                    )?;
                    Ok(())
                })
                .await
        }
    }

    pub async fn cancel(&self, id: &str) -> Result<(), DbError> {
        let id = id.to_string();
        let now = now_ms();
        self.inner
            .db
            .write(move |tx| {
                tx.execute(
                    "update tasks set state='canceled', finished_at=?1 \
                      where id=?2 and state in ('pending','running','paused')",
                    rusqlite::params![now, id],
                )?;
                Ok(())
            })
            .await
    }

    pub async fn pause(&self, id: Option<&str>, ty: Option<&str>) -> Result<usize, DbError> {
        let id = id.map(str::to_string);
        let ty = ty.map(str::to_string);
        self.inner
            .db
            .write(move |tx| {
                let n = if let Some(id) = id {
                    tx.execute(
                        "update tasks set state='paused' where id=?1 and state='pending'",
                        rusqlite::params![id],
                    )?
                } else if let Some(ty) = ty {
                    tx.execute(
                        "update tasks set state='paused' where type=?1 and state='pending'",
                        rusqlite::params![ty],
                    )?
                } else {
                    tx.execute("update tasks set state='paused' where state='pending'", [])?
                };
                Ok(n)
            })
            .await
    }

    pub async fn resume(&self, id: Option<&str>, ty: Option<&str>) -> Result<usize, DbError> {
        let id = id.map(str::to_string);
        let ty = ty.map(str::to_string);
        let n = self
            .inner
            .db
            .write(move |tx| {
                let n = if let Some(id) = id {
                    tx.execute(
                        "update tasks set state='pending' where id=?1 and state='paused'",
                        rusqlite::params![id],
                    )?
                } else if let Some(ty) = ty {
                    tx.execute(
                        "update tasks set state='pending' where type=?1 and state='paused'",
                        rusqlite::params![ty],
                    )?
                } else {
                    tx.execute("update tasks set state='pending' where state='paused'", [])?
                };
                Ok(n)
            })
            .await?;
        if n > 0 {
            self.inner.notify.notify_one();
        }
        Ok(n)
    }

    pub async fn get(&self, id: &str) -> Result<Option<TaskRow>, DbError> {
        let id = id.to_string();
        self.inner
            .db
            .read(move |conn| {
                let sql = format!("select {TASK_COLS} from tasks where id = ?1");
                let mut stmt = conn.prepare(&sql)?;
                let mut rows = stmt.query_map(rusqlite::params![id], task_from_row)?;
                match rows.next() {
                    Some(r) => Ok(Some(r?)),
                    None => Ok(None),
                }
            })
            .await
    }

    pub async fn list(&self, state: Option<&str>, limit: i64) -> Result<Vec<TaskRow>, DbError> {
        let state = state.map(str::to_string);
        self.inner
            .db
            .read(move |conn| {
                let mut out = Vec::new();
                if let Some(state) = state {
                    let sql = format!("select {TASK_COLS} from tasks where state = ?1 order by created_at desc limit ?2");
                    let mut stmt = conn.prepare(&sql)?;
                    let rows = stmt.query_map(rusqlite::params![state, limit], task_from_row)?;
                    for r in rows {
                        out.push(r?);
                    }
                } else {
                    let sql = format!(
                        "select {TASK_COLS} from tasks \
                          order by (case state when 'running' then 0 when 'pending' then 1 when 'paused' then 2 else 3 end), \
                                   created_at desc limit ?1"
                    );
                    let mut stmt = conn.prepare(&sql)?;
                    let rows = stmt.query_map(rusqlite::params![limit], task_from_row)?;
                    for r in rows {
                        out.push(r?);
                    }
                }
                Ok(out)
            })
            .await
    }

    pub async fn stats(&self) -> Result<TaskStats, DbError> {
        self.inner
            .db
            .read(|conn| {
                let mut stmt = conn.prepare("select state, count(*) from tasks group by state")?;
                let rows =
                    stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
                let mut stats = TaskStats::default();
                for r in rows {
                    let (state, n) = r?;
                    match state.as_str() {
                        "pending" => stats.pending = n,
                        "running" => stats.running = n,
                        "paused" => stats.paused = n,
                        "done" => stats.done = n,
                        "failed" => stats.failed = n,
                        "canceled" => stats.canceled = n,
                        _ => {}
                    }
                }
                Ok(stats)
            })
            .await
    }

    /// 进程重启：running 回滚为 pending，返回受影响条数
    pub async fn recover(&self) -> Result<usize, DbError> {
        self.inner
            .db
            .write(|tx| {
                let n = tx.execute(
                    "update tasks set state='pending', started_at=null where state='running'",
                    [],
                )?;
                Ok(n)
            })
            .await
    }

    /// 给 `k.tasks.enqueue` 形态的调用方用（payload 为空值时传 Value::Null）
    pub fn stats_json(&self, stats: &TaskStats) -> Value {
        let mut m = Map::new();
        if let Ok(Value::Object(obj)) = serde_json::to_value(stats) {
            m = obj;
        }
        Value::Object(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;

    fn temp_db(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        p.push(format!(
            "colanas-queue-test-{tag}-{}-{nonce}.sqlite",
            std::process::id()
        ));
        p
    }

    async fn make_queue(tag: &str) -> (TaskQueue, Arc<Db>, PathBuf) {
        let path = temp_db(tag);
        let db = Arc::new(Db::open(&path).expect("open"));
        colanas_db::migrator::run_baseline(&db)
            .await
            .expect("baseline");
        let q = TaskQueue::create(db.clone()).await.expect("queue");
        (q, db, path)
    }

    fn cleanup(path: &PathBuf) {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn enqueue_claim_complete_and_recover() {
        let (q, _db, path) = make_queue("basic").await;

        // 没注册 handler 时 claim 不领任何任务
        let id = q
            .enqueue("noop", &json!({"a": 1}), None, None)
            .await
            .unwrap();
        assert!(q.claim(10).await.unwrap().is_empty());

        // 注册 handler 后 claim
        q.register(
            "noop",
            Arc::new(FnHandler(|_payload, _ctx| async move {
                Ok(json!({"ok": true}))
            })),
            false,
        )
        .unwrap();
        assert_eq!(q.registered(), vec!["noop".to_string()]);
        // 重复注册报错
        let dup = q.register(
            "noop",
            Arc::new(FnHandler(|_p: Value, _c: TaskContext| async move {
                Ok(Value::Null)
            })),
            false,
        );
        assert!(dup.is_err());

        let claimed = q.claim(10).await.unwrap();
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].id, id);
        assert_eq!(claimed[0].state, "running");
        assert_eq!(claimed[0].attempts, 1);
        assert!(claimed[0].started_at.is_some());

        // 模拟进程崩溃后重启：recover 把 running 回滚为 pending
        let recovered = q.recover().await.unwrap();
        assert_eq!(recovered, 1);
        let row = q.get(&id).await.unwrap().unwrap();
        assert_eq!(row.state, "pending");
        assert_eq!(row.attempts, 1);
        assert!(row.started_at.is_none());

        // 行 JSON 形态：progress 整数值不输出 .0
        let v = serde_json::to_value(&row).unwrap();
        assert_eq!(v["type"], "noop");
        assert_eq!(v["max_attempts"], 3);
        assert_eq!(v["progress"], 0);
        assert!(v["error"].is_null());
        assert!(v["next_run_at"].is_null());
        assert!(v["finished_at"].is_null());

        let stats = q.stats().await.unwrap();
        assert_eq!(stats.pending, 1);
        assert_eq!(
            serde_json::to_string(&stats).unwrap(),
            r#"{"pending":1,"running":0,"paused":0,"done":0,"failed":0,"canceled":0}"#
        );
        cleanup(&path);
    }

    #[tokio::test]
    async fn exclusive_pause_resume_cancel_and_backoff() {
        let (q, _db, path) = make_queue("exclusive").await;
        q.register(
            "ex",
            Arc::new(FnHandler(|_p, _c| async move { Ok(Value::Null) })),
            true,
        )
        .unwrap();
        q.register(
            "other",
            Arc::new(FnHandler(|_p, _c| async move { Ok(Value::Null) })),
            false,
        )
        .unwrap();

        let a = q.enqueue("ex", &json!(1), None, None).await.unwrap();
        let b = q.enqueue("ex", &json!(2), None, None).await.unwrap();
        let claimed = q.claim(10).await.unwrap();
        assert_eq!(
            claimed.len(),
            1,
            "exclusive type only claims one running instance"
        );

        // 暂停 / 恢复
        let paused = q.pause(None, Some("ex")).await.unwrap();
        assert_eq!(paused, 1);
        let row = q.get(&b).await.unwrap().unwrap();
        assert_eq!(row.state, "paused");
        let resumed = q.resume(Some(&b), None).await.unwrap();
        assert_eq!(resumed, 1);

        // 取消
        q.cancel(&a).await.unwrap();
        assert_eq!(q.get(&a).await.unwrap().unwrap().state, "canceled");

        // 失败退避：attempts 1 < max_attempts 3 → pending + next_run_at 未来 15s 起
        q.fail(&a, "boom", true).await.unwrap(); // a 已 canceled，running 条件不满足 → 不变
        assert_eq!(q.get(&a).await.unwrap().unwrap().state, "canceled");

        let c = q.enqueue("other", &json!(3), Some(5), None).await.unwrap();
        // 清掉 ex/ pending 不干扰：直接 claim other 任务的第一次
        // 先取消 b 避免打扰
        q.cancel(&b).await.unwrap();
        let claimed = q.claim(10).await.unwrap();
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].id, c);
        q.fail(&c, "first failure", true).await.unwrap();
        let row_c = q.get(&c).await.unwrap().unwrap();
        assert_eq!(row_c.state, "pending");
        let wait = row_c.next_run_at.unwrap() - now_ms();
        assert!(
            wait > 10_000 && wait <= 15_000,
            "backoff should be ~15s, got {wait}"
        );

        // 退避期内不会被 claim（next_run_at 未到）
        assert!(q.claim(10).await.unwrap().is_empty());

        // 重试到 max_attempts → failed
        let c2 = q.enqueue("other", &json!(4), None, Some(1)).await.unwrap();
        let cl = q.claim(10).await.unwrap();
        assert!(cl.iter().any(|t| t.id == c2));
        q.fail(&c2, "fatal", true).await.unwrap();
        let row_c2 = q.get(&c2).await.unwrap().unwrap();
        assert_eq!(row_c2.state, "failed");
        assert!(row_c2.finished_at.is_some());
        assert_eq!(row_c2.error.as_deref(), Some("fatal"));

        // list 排序：running/pending 在前
        let list = q.list(None, 50).await.unwrap();
        assert!(!list.is_empty());
        cleanup(&path);
    }

    #[tokio::test]
    async fn worker_runs_registered_handler_and_reports_progress() {
        let (q, _db, path) = make_queue("worker").await;
        q.register(
            "work",
            Arc::new(FnHandler(|_p, ctx: TaskContext| async move {
                ctx.progress(50.0, Some(1), Some(2)).await;
                assert!(!ctx.is_canceled().await);
                Ok(json!({"done": true}))
            })),
            false,
        )
        .unwrap();
        q.start(1, 50);
        let id = q.enqueue("work", &json!({}), None, None).await.unwrap();
        let mut state = String::new();
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(30)).await;
            let row = q.get(&id).await.unwrap().unwrap();
            state = row.state.clone();
            if state == "done" {
                assert_eq!(row.progress, 100.0);
                assert_eq!(row.done_count, 2);
                assert_eq!(row.total_count, 2);
                assert!(row.finished_at.is_some());
                break;
            }
        }
        assert_eq!(state, "done", "task should be completed by worker");
        q.stop().await;
        cleanup(&path);
    }
}

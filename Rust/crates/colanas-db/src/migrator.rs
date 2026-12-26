//! 迁移器（P1-T3）：v143 基线快照 + `_migrations`。
//!
//! 语义对齐 `kernel/migrator.ts`：
//! - 新库（`_migrations` 不存在或为空）：在单个事务里执行基线快照 SQL 并写入 141 条 `_migrations`
//! - 老库：只读 `_migrations`；基线里的迁移缺任何一条 → 报错（不静默放过）
//! - 历史遗留的额外 id（实库里的 `155_rss_waternas_compat`、`170_scope_domain_merge`）忽略
//! - `plan()` 只算不执行，给 `migrate status/verify/up --dry-run` 用
//! - 后续追加迁移（编号接 `206` 之后，下一条 `207_...`）由 P2 起按域加入

use std::collections::HashSet;

use rusqlite::params;

use crate::db::Db;
use crate::error::DbError;
use crate::schema::{baseline_migration_ids, baseline_sql_body};

#[derive(Debug, Clone, serde::Serialize)]
pub struct MigrationPlan {
    pub pending: Vec<String>,
    pub applied: Vec<String>,
    pub unregistered: Vec<String>,
    pub missing: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct BaselineOutcome {
    /// 是否本次在空库上执行了基线快照
    pub fresh: bool,
    /// 本次实际应用的迁移 id（新库 = 全部 141 条；老库 = 空）
    pub applied: Vec<String>,
    /// 老库已有的 `_migrations` 行数
    pub already: usize,
}

fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 读取 `_migrations` 里已应用的 id（按应用顺序 rowid）；表不存在返回空。
pub async fn applied_ids(db: &Db) -> Result<Vec<String>, DbError> {
    db.read(|conn| {
        let exists: bool = conn.query_row(
            "select exists(select 1 from sqlite_master where type='table' and name='_migrations')",
            [],
            |r| r.get::<_, i64>(0),
        )? != 0;
        if !exists {
            return Ok(Vec::new());
        }
        let mut stmt = conn.prepare("select id from _migrations order by rowid")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    })
    .await
}

/// 执行基线：空库一次建成（schema_v143.sql + 141 条 `_migrations`）；老库只校验不缺基线行。
pub async fn run_baseline(db: &Db) -> Result<BaselineOutcome, DbError> {
    let ids = baseline_migration_ids();
    db.write(move |tx| {
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS _migrations (id text primary key, applied_at integer not null)",
        )?;
        let applied: HashSet<String> = {
            let mut stmt = tx.prepare("select id from _migrations")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            let mut set = HashSet::new();
            for r in rows {
                set.insert(r?);
            }
            set
        };

        if applied.is_empty() {
            tx.execute_batch(&baseline_sql_body())?;
            let now = now_ms();
            {
                let mut stmt = tx.prepare("insert into _migrations (id, applied_at) values (?1, ?2)")?;
                for (i, id) in ids.iter().enumerate() {
                    stmt.execute(params![id, now + i as i64])?;
                }
            }
            return Ok(BaselineOutcome {
                fresh: true,
                applied: ids.iter().map(|s| (*s).to_string()).collect(),
                already: 0,
            });
        }

        let missing: Vec<&str> = ids
            .iter()
            .copied()
            .filter(|id| !applied.contains(*id))
            .collect();
        if !missing.is_empty() {
            return Err(DbError::Migration(format!(
                "existing database is missing baseline migrations: {}",
                missing.join(", ")
            )));
        }
        Ok(BaselineOutcome {
            fresh: false,
            applied: Vec::new(),
            already: applied.len(),
        })
    })
    .await
}

/// 只算不执行：已应用 / 待执行 / 未登记 / 缺失。
pub async fn plan(db: &Db) -> Result<MigrationPlan, DbError> {
    let ids = baseline_migration_ids();
    let applied: Vec<String> = {
        db.read(|conn| {
            let exists: bool = conn.query_row(
                "select exists(select 1 from sqlite_master where type='table' and name='_migrations')",
                [],
                |r| r.get::<_, i64>(0),
            )? != 0;
            if !exists {
                return Ok(Vec::new());
            }
            let mut stmt = conn.prepare("select id from _migrations order by id")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
        .await?
    };
    let done: HashSet<&str> = applied.iter().map(String::as_str).collect();
    let pending: Vec<String> = ids
        .iter()
        .filter(|id| !done.contains(*id))
        .map(|s| (*s).to_string())
        .collect();
    let known: HashSet<&str> = ids.iter().copied().collect();
    let unregistered: Vec<String> = applied
        .iter()
        .filter(|id| !known.contains(id.as_str()))
        .cloned()
        .collect();
    Ok(MigrationPlan {
        pending,
        applied,
        unregistered,
        missing: Vec::new(),
    })
}

/// 校验基线清单本身（`migrate verify`：不需要数据库）。
pub fn verify_manifest() -> Result<(), DbError> {
    let ids = baseline_migration_ids();
    if ids.is_empty() {
        return Err(DbError::Migration(
            "baseline migration list is empty".into(),
        ));
    }
    let mut seen = HashSet::new();
    for id in ids {
        if !seen.insert(*id) {
            return Err(DbError::Migration(format!(
                "duplicated migration in order: {id}"
            )));
        }
    }
    Ok(())
}

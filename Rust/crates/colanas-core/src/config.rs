//! 键值配置（内存缓存 + SQLite 持久化），对齐 `kernel/config.ts`。
//!
//! `config` 表 `(key text primary key, value text not null, updated_at integer not null)`；
//! 启动整表读入内存（逐条 `JSON.parse`，坏条目跳过不影响启动）；
//! `set` 先写缓存再 `INSERT … ON CONFLICT(key) DO UPDATE SET value, updated_at`。

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use colanas_db::{Db, DbError};
use serde_json::{Map, Value};

#[derive(Clone)]
pub struct ConfigStore {
    cache: Arc<RwLock<HashMap<String, Value>>>,
    db: Arc<Db>,
}

impl ConfigStore {
    /// 建表（if not exists）+ 载入全部键到内存。
    pub async fn load(db: Arc<Db>) -> Result<Self, DbError> {
        db.write(|tx| {
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS config (\
                   key text primary key,\
                   value text not null,\
                   updated_at integer not null\
                 )",
            )?;
            Ok(())
        })
        .await?;
        let rows: Vec<(String, String)> = db
            .read(|conn| {
                let mut stmt = conn.prepare("select key, value from config")?;
                let rows =
                    stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
                let mut out = Vec::new();
                for r in rows {
                    out.push(r?);
                }
                Ok(out)
            })
            .await?;
        let mut cache = HashMap::new();
        for (k, v) in rows {
            // 损坏的单条配置不影响启动
            if let Ok(parsed) = serde_json::from_str::<Value>(&v) {
                cache.insert(k, parsed);
            }
        }
        Ok(ConfigStore {
            cache: Arc::new(RwLock::new(cache)),
            db,
        })
    }

    pub fn get(&self, key: &str) -> Option<Value> {
        self.cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .cloned()
    }

    /// 先写缓存再落库（`JSON.stringify(value ?? null)`，`updated_at = Date.now()`）。
    pub async fn set(&self, key: &str, value: Value) -> Result<(), DbError> {
        let stored = if value.is_null() { Value::Null } else { value };
        self.cache
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.to_string(), stored.clone());
        let text = serde_json::to_string(&stored).unwrap_or_else(|_| "null".to_string());
        let key_owned = key.to_string();
        self.db
            .write(move |tx| {
                let now = now_ms();
                tx.execute(
                    "insert into config (key, value, updated_at) values (?1, ?2, ?3) \
                     on conflict(key) do update set value = ?2, updated_at = ?3",
                    rusqlite::params![key_owned, text, now],
                )?;
                Ok(())
            })
            .await
    }

    pub fn all(&self) -> Map<String, Value> {
        self.cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }
}

pub fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

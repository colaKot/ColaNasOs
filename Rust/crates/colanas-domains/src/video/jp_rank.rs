//! 日榜角标（迁移自 `src/modules/video/jp-rank.ts#rankMarksOf` 与
//! `items.ts#withRank` 的只读快照口径）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use colanas_core::json_util::{js_number, js_string};
use colanas_http::state::KernelState;
use serde_json::{Map, Value, json};

const RANK_TTL: Duration = Duration::from_secs(60);

type RankCache = Mutex<HashMap<String, (Instant, HashMap<String, i64>)>>;

fn rank_cache() -> &'static RankCache {
    static CACHE: OnceLock<RankCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 清空榜单角标内存缓存（`jp_rank/clear` 与 `clearRankSnapshots` 对齐）。
pub(crate) fn clear_rank_cache() {
    let mut guard = rank_cache().lock().unwrap_or_else(|e| e.into_inner());
    guard.clear();
}

fn items_of(payload: &Value) -> &[Value] {
    if let Some(arr) = payload.as_array() {
        return arr.as_slice();
    }
    payload
        .get("items")
        .and_then(|v| v.as_array())
        .map(|v| v.as_slice())
        .unwrap_or(&[])
}

/// `jp-rank.ts#rankMarksOf`：取最新一份 `movie:{period}:*` 快照，code(大写)→rank。
async fn rank_marks_of(state: &Arc<KernelState>, period: &str) -> HashMap<String, i64> {
    {
        let guard = rank_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, map)) = guard.get(period)
            && at.elapsed() < RANK_TTL
        {
            return map.clone();
        }
    }
    let prefix = format!("movie:{period}:");
    let db = state.db.clone();
    let payload = db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select key, payload from media_catalog
                  where catalog_type = 'jp_rank'
                  order by snapshot_at desc, key asc
                  limit 500",
            )?;
            let mut rows = stmt.query([])?;
            let mut found: Option<String> = None;
            while let Some(r) = rows.next()? {
                let key: Option<String> = r.get(0).ok();
                if key.as_deref().unwrap_or("").starts_with(&prefix) {
                    found = r.get(1).ok();
                    break;
                }
            }
            Ok(found)
        })
        .await
        .unwrap_or(None);
    let Some(payload) = payload else {
        return HashMap::new();
    };
    let mut map: HashMap<String, i64> = HashMap::new();
    if let Ok(parsed) = serde_json::from_str::<Value>(&payload) {
        for it in items_of(&parsed) {
            let Some(obj) = it.as_object() else {
                continue;
            };
            let code = match obj.get("code") {
                None | Some(Value::Null) => String::new(),
                Some(v) => js_string(Some(v)).trim().to_uppercase(),
            };
            let rank = obj.get("rank").map(|v| js_number(Some(v))).unwrap_or(0.0);
            if !code.is_empty() && rank > 0.0 {
                map.insert(code, rank as i64);
            }
        }
    }
    let mut guard = rank_cache().lock().unwrap_or_else(|e| e.into_inner());
    guard.insert(period.to_string(), (Instant::now(), map.clone()));
    map
}

/// `items.ts#withRank`：仅当页内存在 `code` 时才读三个周期的榜单快照
pub async fn with_rank(state: &Arc<KernelState>, mut items: Vec<Value>) -> Vec<Value> {
    if !items.iter().any(|i| {
        i.get("code")
            .and_then(|v| v.as_str())
            .map(|s| !s.is_empty())
            .unwrap_or(false)
    }) {
        return items;
    }
    let (daily, weekly, monthly) = tokio::join!(
        rank_marks_of(state, "daily"),
        rank_marks_of(state, "weekly"),
        rank_marks_of(state, "monthly")
    );
    if daily.is_empty() && weekly.is_empty() && monthly.is_empty() {
        return items;
    }
    for item in &mut items {
        let code = item
            .get("code")
            .and_then(|v| v.as_str())
            .map(|s| s.to_uppercase())
            .unwrap_or_default();
        if let Some(obj) = item.as_object_mut() {
            if code.is_empty() {
                obj.insert("rankDaily".into(), Value::Null);
                obj.insert("rankWeekly".into(), Value::Null);
                obj.insert("rankMonthly".into(), Value::Null);
            } else {
                let put =
                    |obj: &mut Map<String, Value>, key: &str, map: &HashMap<String, i64>| match map
                        .get(&code)
                    {
                        Some(v) => {
                            obj.insert(key.into(), json!(v));
                        }
                        None => {
                            obj.insert(key.into(), Value::Null);
                        }
                    };
                put(obj, "rankDaily", &daily);
                put(obj, "rankWeekly", &weekly);
                put(obj, "rankMonthly", &monthly);
            }
        }
    }
    items
}

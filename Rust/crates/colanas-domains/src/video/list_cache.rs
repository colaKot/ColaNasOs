//! 图片 / 混合库列表的 20s 结果缓存（迁移自 `src/modules/video/list-cache.ts`）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use colanas_core::json_util::js_string;
use colanas_http::state::KernelState;
use serde_json::{Map, Value};

const CACHE_TTL: Duration = Duration::from_secs(20);
const MAX_ENTRIES: usize = 256;

type Entry = (Instant, Value);
type Cache = Mutex<HashMap<String, Entry>>;

fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn video_list_cache_get(key: &str) -> Option<Value> {
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    match guard.get(key) {
        Some((at, value)) => {
            if at.elapsed() >= CACHE_TTL {
                guard.remove(key);
                None
            } else {
                Some(value.clone())
            }
        }
        None => None,
    }
}

pub fn video_list_cache_set(key: String, value: Value) {
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    guard.insert(key, (Instant::now(), value));
    if guard.len() > MAX_ENTRIES {
        let oldest = guard
            .iter()
            .min_by_key(|(_, (at, _))| *at)
            .map(|(k, _)| k.clone());
        if let Some(k) = oldest {
            guard.remove(&k);
        }
    }
}

pub fn video_list_cache_clear() {
    cache().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

pub fn bind_video_list_cache_invalidation(state: &Arc<KernelState>) {
    static BOUND: OnceLock<AtomicBool> = OnceLock::new();
    let bound = BOUND.get_or_init(|| AtomicBool::new(false));
    if bound.swap(true, Ordering::SeqCst) {
        return;
    }
    for topic in ["scan.done", "video.smb.online"] {
        state
            .events
            .on(topic, Arc::new(|_: &Value| video_list_cache_clear()));
    }
}

/// `videoListCacheKey`：接口 + 用户 + 排序后的全部查询参数
pub fn video_list_cache_key(prefix: &str, query: &Map<String, Value>, owner: &str) -> String {
    let mut keys: Vec<&String> = query.keys().collect();
    keys.sort();
    let parts: Vec<String> = keys
        .iter()
        .map(|name| format!("{name}={}", js_string(query.get(*name))))
        .collect();
    format!("{prefix}\0{owner}\0{}", parts.join("\u{1}"))
}

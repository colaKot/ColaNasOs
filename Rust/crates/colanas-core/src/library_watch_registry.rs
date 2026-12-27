//! 域级 libWatch 注册表：让 HTTP 路由（只拿得到 `KernelState`）能触发对应域的
//! `libWatch.refresh()`（库 CRUD / 扫描策略变更后重新对齐监控订阅与周期定时器）。
//!
//! 各域在 `router()` 里构造自己的 `LibraryWatch<T>` 并 `register(domain, handle)`；
//! 路由里调用 `state.lib_watch.kick("photo")`（等价 TS `void h.libWatch.refresh()`）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// 一个域的 libWatch 句柄（与具体库行类型无关）
pub trait LibraryWatchDomain: Send + Sync {
    /// 后台异步执行一次 refresh（fire-and-forget）
    fn refresh_in_background(&self);
    /// 内核关闭 / 模块卸载时释放全部订阅与定时器
    fn stop(&self);
}

#[derive(Default)]
pub struct LibraryWatchRegistry {
    map: Mutex<HashMap<String, Arc<dyn LibraryWatchDomain>>>,
}

impl LibraryWatchRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self, domain: &str, handle: Arc<dyn LibraryWatchDomain>) {
        self.map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(domain.to_string(), handle);
    }

    /// 触发某域 refresh；域未注册返回 false
    pub fn kick(&self, domain: &str) -> bool {
        let handle = self
            .map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(domain)
            .cloned();
        match handle {
            Some(h) => {
                h.refresh_in_background();
                true
            }
            None => false,
        }
    }

    pub fn stop_all(&self) {
        let handles: Vec<Arc<dyn LibraryWatchDomain>> = self
            .map
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        for h in handles {
            h.stop();
        }
    }
}

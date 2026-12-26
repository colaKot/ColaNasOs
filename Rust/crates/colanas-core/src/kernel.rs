//! 内核共享句柄：各域模块拿到的纯核心能力集合（不含 HTTP 类型）。

use std::path::PathBuf;
use std::sync::Arc;

use crate::cache_stats::CacheStats;
use crate::config::ConfigStore;
use crate::events::EventBus;
use crate::i18n::I18nRegistry;
use crate::queue::TaskQueue;

#[derive(Clone)]
pub struct KernelHandle {
    pub data_dir: Arc<PathBuf>,
    pub config: Arc<ConfigStore>,
    pub i18n: Arc<I18nRegistry>,
    pub events: Arc<EventBus>,
    pub tasks: TaskQueue,
    pub cache: Arc<CacheStats>,
    /// JWT secret（`resolve_secret` 的结果）
    pub jwt_secret: Arc<String>,
}

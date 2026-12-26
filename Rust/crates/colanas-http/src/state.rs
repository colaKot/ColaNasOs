//! HTTP 层共享状态：内核句柄 + 请求序号 + 就绪状态。

use std::path::PathBuf;
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};

use colanas_core::cache_stats::CacheStats;
use colanas_core::config::ConfigStore;
use colanas_core::events::EventBus;
use colanas_core::i18n::I18nRegistry;
use colanas_core::queue::TaskQueue;
use colanas_db::Db;
use serde::Serialize;
use serde_json::Value;

/// `/ready.background`：正式版恒为 `{enabled:true, reason:'normal', skipped:[]}`；
/// 开发重叠实例命中 peer 时为 `{enabled:false, reason:'peer-instance', peer, skipped:[...]}`。
#[derive(Debug, Clone, Serialize)]
pub struct BackgroundMode {
    pub enabled: bool,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer: Option<Value>,
    pub skipped: Vec<String>,
}

impl BackgroundMode {
    pub fn normal() -> Self {
        BackgroundMode {
            enabled: true,
            reason: "normal".to_string(),
            peer: None,
            skipped: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ReadyState {
    pub db: bool,
    pub modules: bool,
    pub degraded: Vec<String>,
    pub skipped: Vec<String>,
}

impl Default for ReadyState {
    fn default() -> Self {
        ReadyState {
            db: true,
            modules: false,
            degraded: Vec::new(),
            skipped: Vec::new(),
        }
    }
}

pub struct KernelState {
    pub db: std::sync::Arc<Db>,
    pub config: std::sync::Arc<ConfigStore>,
    pub i18n: std::sync::Arc<I18nRegistry>,
    pub events: std::sync::Arc<EventBus>,
    pub queue: TaskQueue,
    pub cache: std::sync::Arc<CacheStats>,
    pub secret: String,
    pub data_dir: PathBuf,
    pub dev_token_enabled: bool,
    pub integrity_ok: bool,
    pub tasks_recovered: usize,
    pub background: BackgroundMode,
    pub ready: RwLock<ReadyState>,
    pub web_dir: Option<PathBuf>,
    request_seq: AtomicU64,
}

impl KernelState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        db: std::sync::Arc<Db>,
        config: std::sync::Arc<ConfigStore>,
        i18n: std::sync::Arc<I18nRegistry>,
        events: std::sync::Arc<EventBus>,
        queue: TaskQueue,
        cache: std::sync::Arc<CacheStats>,
        secret: String,
        data_dir: PathBuf,
        dev_token_enabled: bool,
        integrity_ok: bool,
        tasks_recovered: usize,
    ) -> Self {
        KernelState {
            db,
            config,
            i18n,
            events,
            queue,
            cache,
            secret,
            web_dir: crate::static_web::resolve_web_dir(),
            data_dir,
            dev_token_enabled,
            integrity_ok,
            tasks_recovered,
            background: BackgroundMode::normal(),
            ready: RwLock::new(ReadyState::default()),
            request_seq: AtomicU64::new(0),
        }
    }

    /// Fastify 请求 id：`req-1`、`req-2`…（自增序号，`traceId = String(req.id)`）
    pub fn next_request_id(&self) -> String {
        let n = self.request_seq.fetch_add(1, Ordering::SeqCst) + 1;
        format!("req-{n}")
    }
}

#[derive(Debug, Clone)]
pub struct RequestId(pub String);

#[derive(Debug, Clone)]
pub struct AuthUser(pub colanas_core::auth::TokenPayload);

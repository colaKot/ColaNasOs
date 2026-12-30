//! HTTP 层共享状态：内核句柄 + 请求序号 + 就绪状态。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::body::Bytes;
use colanas_core::cache_stats::CacheStats;
use colanas_core::config::ConfigStore;
use colanas_core::events::EventBus;
use colanas_core::i18n::I18nRegistry;
use colanas_core::library_watch_registry::LibraryWatchRegistry;
use colanas_core::poll::PollService;
use colanas_core::queue::TaskQueue;
use colanas_core::watch::WatchService;
use colanas_db::Db;
use colanas_indexer::IndexerService;
use serde_json::Value;

pub use colanas_core::dev_instance::BackgroundMode;

use crate::meta::RouteMeta;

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

/// 启动完整性检查（`PRAGMA quick_check`）的结果闸门。
///
/// 实库 3 GB 上 quick_check 实测 30–73s：内核改为**先监听、后台跑检查**，`/health` 与业务接口
/// 立即可用；`/ready` 会等检查出结果再返回 `integrity` / `ok`（检查通过前不谎报 true）。
/// 通道值：0 = 检查中，1 = 通过，2 = 失败。
#[derive(Clone)]
pub struct IntegrityGate {
    rx: tokio::sync::watch::Receiver<u8>,
}

impl IntegrityGate {
    pub fn new(rx: tokio::sync::watch::Receiver<u8>) -> Self {
        Self { rx }
    }

    /// 同步构造「已通过」的闸门（测试/工具用）。
    pub fn passed() -> Self {
        let (_tx, rx) = tokio::sync::watch::channel(1);
        Self { rx }
    }

    pub fn is_ok(&self) -> bool {
        *self.rx.borrow() == 1
    }

    /// 等检查出结果；通过返回 true，失败或发送端丢失返回 false。
    pub async fn wait(&self) -> bool {
        let mut rx = self.rx.clone();
        if *rx.borrow() != 0 {
            return *rx.borrow() == 1;
        }
        rx.wait_for(|v| *v != 0)
            .await
            .map(|v| *v == 1)
            .unwrap_or(false)
    }
}

pub struct KernelState {
    pub db: std::sync::Arc<Db>,
    pub config: std::sync::Arc<ConfigStore>,
    pub i18n: std::sync::Arc<I18nRegistry>,
    pub events: std::sync::Arc<EventBus>,
    pub queue: TaskQueue,
    pub indexer: std::sync::Arc<IndexerService>,
    pub cache: std::sync::Arc<CacheStats>,
    pub secret: String,
    pub data_dir: PathBuf,
    pub dev_token_enabled: bool,
    pub integrity: IntegrityGate,
    pub tasks_recovered: usize,
    pub background: BackgroundMode,
    pub watch: std::sync::Arc<WatchService>,
    pub poll: std::sync::Arc<PollService>,
    /// 域级 libWatch 注册表（photo/music/video 监控订阅刷新入口）
    pub lib_watch: std::sync::Arc<LibraryWatchRegistry>,
    pub ready: RwLock<ReadyState>,
    pub web_dir: Option<PathBuf>,
    /// 路由元数据表（key = `"<METHOD> <axum MatchedPath>"`）：内核路由 + 各域登记的路由
    route_meta: RwLock<HashMap<String, RouteMeta>>,
    /// IP 黑名单缓存（ip_rules 表；首请求懒加载，add/remove 后刷新）
    ip_rules: RwLock<Option<Vec<String>>>,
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
        indexer: std::sync::Arc<IndexerService>,
        cache: std::sync::Arc<CacheStats>,
        secret: String,
        data_dir: PathBuf,
        dev_token_enabled: bool,
        integrity: IntegrityGate,
        tasks_recovered: usize,
    ) -> Self {
        KernelState {
            db,
            config,
            i18n,
            events,
            queue,
            indexer,
            cache,
            secret,
            web_dir: crate::static_web::resolve_web_dir(),
            data_dir,
            dev_token_enabled,
            integrity,
            tasks_recovered,
            background: BackgroundMode::normal(),
            watch: std::sync::Arc::new({
                let mut opts = colanas_core::watch::WatchOptions::default();
                if let Ok(v) = std::env::var("COLANAS_WATCH_DEBOUNCE_MS")
                    && let Ok(ms) = v.trim().parse::<u64>()
                    && ms > 0
                {
                    opts.debounce_ms = ms;
                }
                WatchService::with_options(opts)
            }),
            poll: std::sync::Arc::new(PollService::new()),
            lib_watch: std::sync::Arc::new(LibraryWatchRegistry::new()),
            ready: RwLock::new(ReadyState::default()),
            route_meta: RwLock::new(HashMap::new()),
            ip_rules: RwLock::new(None),
            request_seq: AtomicU64::new(0),
        }
    }

    /// 登记一条路由的元数据（`method` 为大写 HTTP 方法，`matched` 为 axum `MatchedPath` 形态）。
    /// 同一 `METHOD + path` 重复登记直接覆盖（用于幂等装配）。
    pub fn register_meta(&self, method: &str, matched: &str, meta: RouteMeta) {
        let mut map = self.route_meta.write().unwrap_or_else(|e| e.into_inner());
        map.insert(format!("{method} {matched}"), meta);
    }

    /// 查询路由元数据；`HEAD` 自动回退到 `GET`（Fastify 自动 HEAD 路由共用同一份 options）。
    pub fn route_meta(&self, method: &str, matched: &str) -> Option<RouteMeta> {
        let map = self.route_meta.read().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = map.get(&format!("{method} {matched}")) {
            return Some(*m);
        }
        if method == "HEAD"
            && let Some(m) = map.get(&format!("GET {matched}"))
        {
            return Some(*m);
        }
        None
    }

    /// 登记内核路由（tasks / events）的元数据（`build_router` 时调用一次）
    /// 刷新并返回 IP 黑名单规则（add / remove 写库后调用）
    pub async fn refresh_ip_rules(&self) -> Vec<String> {
        let loaded = self
            .db
            .read(|conn| {
                let mut stmt = conn.prepare("select rule from ip_rules")?;
                let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
                let mut out = Vec::new();
                for r in rows {
                    out.push(r?);
                }
                Ok(out)
            })
            .await
            .unwrap_or_default();
        *self.ip_rules.write().unwrap_or_else(|e| e.into_inner()) = Some(loaded.clone());
        loaded
    }

    /// 取当前 IP 黑名单快照；首次访问从库加载，之后走内存缓存
    pub async fn ip_rules_snapshot(&self) -> Vec<String> {
        if let Some(v) = self
            .ip_rules
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return v;
        }
        self.refresh_ip_rules().await
    }
    pub fn register_kernel_metas(&self) {
        for (method, path) in [
            ("GET", "/api/v1/tasks"),
            ("GET", "/api/v1/tasks/{id}"),
            ("POST", "/api/v1/tasks/cancel"),
            ("POST", "/api/v1/tasks/pause"),
            ("POST", "/api/v1/tasks/resume"),
            ("GET", "/api/v1/events/recent"),
        ] {
            if let Some(meta) = crate::meta::kernel_route_meta(path) {
                self.register_meta(method, path, meta);
            }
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

/// 已解析的请求体（Fastify 生命周期「parse → validate → preHandler → handler」的 parse 产物）。
/// handler 从请求扩展里取，不再二次读取请求流。
#[derive(Debug, Clone)]
pub enum BodyValue {
    /// 没有 body（无 content-type 且空体、或方法不带 body）
    None,
    /// application/json / text/plain 解析结果
    Json(Value),
    /// application/octet-stream 原始字节（仅声明了 BodyMode::ChunkOctet 的路由）
    Raw(Bytes),
}

/// 请求扩展载体
#[derive(Debug, Clone)]
pub struct ParsedBody(pub BodyValue);

/// 客户端地址（操作日志 ip 用）：取自 TCP peer（`ConnectInfo`），注入式测试回退 `127.0.0.1`
#[derive(Debug, Clone)]
pub struct ClientIp(pub String);

#[cfg(test)]
mod integrity_gate_tests {
    use super::IntegrityGate;
    use std::time::Duration;

    #[tokio::test]
    async fn wait_blocks_until_check_finishes_then_reports_result() {
        let (tx, rx) = tokio::sync::watch::channel(0u8);
        let gate = IntegrityGate::new(rx);
        assert!(!gate.is_ok());
        let waiter = tokio::spawn({
            let gate = gate.clone();
            async move { gate.wait().await }
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!waiter.is_finished(), "checked 状态不应提前返回");
        tx.send(1).unwrap();
        assert!(waiter.await.unwrap());
        assert!(gate.is_ok());
    }

    #[tokio::test]
    async fn wait_reports_false_on_failed_or_dropped_check() {
        let (tx, rx) = tokio::sync::watch::channel(0u8);
        let gate = IntegrityGate::new(rx);
        tx.send(2).unwrap();
        assert!(!gate.wait().await);
        assert!(!gate.is_ok());

        let (tx2, rx2) = tokio::sync::watch::channel(0u8);
        let gate2 = IntegrityGate::new(rx2);
        drop(tx2);
        assert!(!gate2.wait().await, "发送端消失按失败处理，不能谎报通过");
        assert!(IntegrityGate::passed().wait().await);
    }
}

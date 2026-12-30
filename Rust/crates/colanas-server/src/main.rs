//! ColaNasOs 服务端（Rust 重构版）入口 `colanas-server`。
//!
//! 默认数据目录 `%APPDATA%\colanas_os_server`、默认端口 7788
//! （2.0.3 起已去过渡期 `_Rust` 命名；历史过渡期的 7789 默认值会在启动时一次性迁移回 7788）。
//!
//! 子命令：
//!   colanas-server [serve]                     启动内核（默认）
//!   colanas-server migrate verify              校验迁移清单（不需要数据库）
//!   colanas-server migrate status              列出已应用 / 待应用
//!   colanas-server migrate up [--dry-run]      执行待应用迁移
//!   colanas-server --version | --help

mod logging;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use colanas_core::cache_stats::CacheStats;
use colanas_core::config::{ConfigStore, now_ms};
use colanas_core::events::EventBus;
use colanas_core::i18n::{I18nRegistry, resolve_contract_file};
use colanas_core::module::DomainCtx;
use colanas_core::queue::TaskQueue;
use colanas_core::system_settings::{migrate_deprecated_llm_model, read_system_settings};
use colanas_db::Db;
use colanas_db::migrator::{self, run_baseline};
use colanas_http::build_router;
use colanas_http::state::{KernelState, ReadyState};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const DEFAULT_PORT: u16 = 7788;
/// 旧版 Rust 过渡期内核写进 config.json 的默认端口；读到 version<2 且 port=7789 时迁移回 7788。
const LEGACY_DEFAULT_PORT: u64 = 7789;
const CONFIG_VERSION: u64 = 2;

fn print_help() {
    println!(
        "colanas-server {VERSION}\n\
         用法:\n\
         \x20 colanas-server [serve] [--port=N] [--data-dir=PATH]\n\
         \x20 colanas-server migrate <verify|status|up [--dry-run]> [--data-dir=PATH] [--db=FILE]\n\
         环境变量: PORT / COLANAS_DATA_DIR / COLANAS_JWT_SECRET / COLANAS_CONTRACTS_DIR / LOG_LEVEL / COLANAS_LOG_FILE"
    );
}

fn arg_value(args: &[String], name: &str) -> Option<String> {
    let prefix = format!("--{name}=");
    args.iter()
        .find_map(|a| a.strip_prefix(&prefix).map(|s| s.to_string()))
}

fn default_data_dir() -> PathBuf {
    if let Ok(d) = std::env::var("COLANAS_DATA_DIR")
        && !d.trim().is_empty()
    {
        return PathBuf::from(d);
    }
    if let Ok(appdata) = std::env::var("APPDATA")
        && !appdata.trim().is_empty()
    {
        return PathBuf::from(appdata).join("colanas_os_server");
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".colanas_os_server")
}

/// `initDataDir(dataDir)` 等价：幂等建 `logs/`、`tmp/`、`backup/`；无 `config.json` 时写默认；
/// 旧过渡期（version 1）写的默认 7789 会一次性迁移回 7788；删遗留 `kernel.pid`。
fn init_data_dir(data_dir: &Path) -> std::io::Result<()> {
    for sub in ["logs", "tmp", "backup"] {
        std::fs::create_dir_all(data_dir.join(sub))?;
    }
    let cfg = data_dir.join("config.json");
    if !cfg.exists() {
        let v = serde_json::json!({
            "version": CONFIG_VERSION,
            "port": DEFAULT_PORT,
            "updatedAt": now_ms(),
        });
        std::fs::write(&cfg, serde_json::to_string_pretty(&v).unwrap_or_default())?;
    } else if let Ok(raw) = std::fs::read_to_string(&cfg)
        && let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&raw)
        && let Some(obj) = v.as_object_mut()
    {
        let ver = obj.get("version").and_then(|x| x.as_u64()).unwrap_or(1);
        let port = obj.get("port").and_then(|x| x.as_u64());
        if ver < CONFIG_VERSION && port == Some(LEGACY_DEFAULT_PORT) {
            obj.insert("version".to_string(), serde_json::json!(CONFIG_VERSION));
            obj.insert("port".to_string(), serde_json::json!(DEFAULT_PORT));
            obj.insert("updatedAt".to_string(), serde_json::json!(now_ms()));
            let _ = std::fs::write(&cfg, serde_json::to_string_pretty(&v).unwrap_or_default());
        }
    }
    let pid = data_dir.join("kernel.pid");
    if pid.exists() {
        let _ = std::fs::remove_file(pid);
    }
    Ok(())
}

#[derive(Clone)]
struct ShutdownControl {
    token: String,
    notify: Arc<tokio::sync::Notify>,
}

fn shutdown_token_matches(given: &str, expected: &str) -> bool {
    let (a, b) = (given.as_bytes(), expected.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// 仅当 `COLANAS_SHUTDOWN_TOKEN` 设置时挂载的本地优雅关停端点（供 Electron 过渡外壳调用）。
async fn shutdown_route(
    axum::extract::State(ctl): axum::extract::State<ShutdownControl>,
    headers: axum::http::HeaderMap,
) -> (axum::http::StatusCode, &'static str) {
    let ok = headers
        .get("x-colanas-shutdown-token")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| shutdown_token_matches(t, &ctl.token));
    if !ok {
        return (axum::http::StatusCode::FORBIDDEN, "forbidden");
    }
    ctl.notify.notify_one();
    (axum::http::StatusCode::OK, "shutdown requested")
}

#[cfg(windows)]
fn parent_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject};
    // windows-sys 未导出 SYNCHRONIZE，值为 0x00100000（WinNT.h）
    const SYNCHRONIZE: u32 = 0x0010_0000;
    unsafe {
        let handle = OpenProcess(SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return false;
        }
        let waited = WaitForSingleObject(handle, 0);
        CloseHandle(handle);
        waited == WAIT_TIMEOUT
    }
}

#[cfg(not(windows))]
fn parent_alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

/// 过渡外壳（Electron kernel-host）被强杀时自动退出，避免孤儿 Rust 进程占住端口。
async fn wait_parent_exit() {
    let Ok(raw) = std::env::var("COLANAS_PARENT_PID") else {
        std::future::pending::<()>().await;
        return;
    };
    let Ok(ppid) = raw.trim().parse::<u32>() else {
        std::future::pending::<()>().await;
        return;
    };
    if ppid == 0 {
        std::future::pending::<()>().await;
        return;
    }
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(2));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        if !parent_alive(ppid) {
            tracing::warn!(
                parent_pid = ppid,
                "parent process exited; shutting down orphan rust kernel"
            );
            break;
        }
    }
}

fn print_migration_plan(p: &migrator::MigrationPlan) {
    println!("applied: {}", p.applied.len());
    println!("pending: {}", p.pending.len());
    if !p.pending.is_empty() {
        for id in &p.pending {
            println!("  pending {id}");
        }
    }
    println!("unregistered: {}", p.unregistered.len());
    for id in &p.unregistered {
        println!("  unregistered {id}");
    }
    println!("missing: {}", p.missing.len());
}

async fn cmd_migrate(args: &[String]) -> Result<(), String> {
    let sub = args.first().map(String::as_str).unwrap_or("");
    match sub {
        "verify" => {
            migrator::verify_manifest().map_err(|e| e.to_string())?;
            let ids = colanas_db::schema::baseline_migration_ids();
            println!(
                "migration manifest OK: {} baseline migrations (unique, ordered)",
                ids.len()
            );
            Ok(())
        }
        "status" | "up" => {
            let db_path = if let Some(db) = arg_value(args, "db") {
                PathBuf::from(db)
            } else {
                let data_dir = arg_value(args, "data-dir")
                    .map(PathBuf::from)
                    .unwrap_or_else(default_data_dir);
                std::fs::create_dir_all(&data_dir).map_err(|e| format!("create data dir: {e}"))?;
                data_dir.join("colanas.sqlite")
            };
            let db =
                Db::open(&db_path).map_err(|e| format!("open db {}: {e}", db_path.display()))?;
            if sub == "status" {
                let plan = migrator::plan(&db).await.map_err(|e| e.to_string())?;
                print_migration_plan(&plan);
                return Ok(());
            }
            let dry_run = args.iter().any(|a| a == "--dry-run");
            if dry_run {
                let plan = migrator::plan(&db).await.map_err(|e| e.to_string())?;
                println!("dry-run: {} pending migration(s)", plan.pending.len());
                print_migration_plan(&plan);
                return Ok(());
            }
            let outcome = run_baseline(&db).await.map_err(|e| e.to_string())?;
            if outcome.fresh {
                println!(
                    "applied baseline: {} migrations (new database)",
                    outcome.applied.len()
                );
            } else {
                println!(
                    "database already at baseline: {} applied migrations, nothing to do",
                    outcome.already
                );
            }
            let integrity = db.quick_check().await.map_err(|e| e.to_string())?;
            if !integrity.ok {
                return Err(format!("quick_check failed: {:?}", integrity.messages));
            }
            println!("quick_check: ok");
            Ok(())
        }
        other => Err(format!(
            "unknown migrate subcommand: {other} (expected verify|status|up)"
        )),
    }
}

fn resolve_bind_port(args: &[String], data_dir: &Path) -> u16 {
    if let Some(p) = arg_value(args, "port").and_then(|s| s.parse::<u16>().ok()) {
        return p;
    }
    if let Ok(p) = std::env::var("PORT")
        && let Ok(n) = p.trim().parse::<u16>()
    {
        return n;
    }
    // config.json 里的 port（initDataDir 写默认 7788，旧版 7789 已迁移）
    if let Ok(raw) = std::fs::read_to_string(data_dir.join("config.json"))
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw)
        && let Some(n) = v.get("port").and_then(|p| p.as_u64())
        && (1..=65535).contains(&n)
    {
        return n as u16;
    }
    DEFAULT_PORT
}

async fn cmd_serve(args: &[String]) -> Result<(), String> {
    let t0 = std::time::Instant::now();
    let el = |t0: std::time::Instant| t0.elapsed().as_millis() as u64;
    let data_dir = arg_value(args, "data-dir")
        .map(PathBuf::from)
        .unwrap_or_else(default_data_dir);
    init_data_dir(&data_dir).map_err(|e| format!("init data dir {}: {e}", data_dir.display()))?;
    let _ = std::fs::write(data_dir.join("kernel.pid"), std::process::id().to_string());
    let _log_guard = logging::init_logging(&data_dir);
    // panic 统一进 kernel.log（设置→日志可见），同时默认 hook 仍打印到 kernel-console.log
    let default_panic_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!(panic = %info, "kernel panic");
        default_panic_hook(info);
    }));
    // photo-ai GPU 崩溃安全模式：上次 GPU 推理期间进程异常退出 → 以后固定 CPU，避免反复崩溃。
    let gpu_inflight = data_dir.join("logs").join("photo-ai-gpu.inflight");
    let gpu_safe = data_dir.join("logs").join("photo-ai-gpu.safe");
    if gpu_inflight.exists() {
        let _ = std::fs::rename(&gpu_inflight, &gpu_safe);
        colanas_ai::config::enable_cpu_safe_mode();
        tracing::warn!(
            "上次 GPU 推理期间进程异常退出，已自动切回 CPU 模式（删除 logs/photo-ai-gpu.safe 可重新尝试 GPU）"
        );
    } else if gpu_safe.exists() {
        colanas_ai::config::enable_cpu_safe_mode();
        tracing::info!("photo-ai GPU 安全模式已开启：强制 CPU 推理");
    }
    colanas_core::watchdog::start(&data_dir);
    colanas_core::watchdog::mark("db");
    tokio::spawn(colanas_core::watchdog::loop_sampler());

    // 开发版重叠实例守卫（kernel/dev-instance.ts）：与后续启动阶段并行探活正式内核（默认 7788，800ms）
    let probe_data_dir = data_dir.clone();
    let probe_port = resolve_bind_port(args, &data_dir);
    let bg_probe = if colanas_core::dev_instance::dev_instance_enabled() {
        Some(tokio::spawn(async move {
            colanas_core::dev_instance::resolve_background_mode(
                Some(probe_port),
                &probe_data_dir,
                None,
            )
            .await
        }))
    } else {
        None
    };

    let db_file = data_dir.join("colanas.sqlite");
    // 测试提速：COLANAS_KERNEL_TEMPLATE 指向「已跑完迁移」的空库目录时直接复制
    if !db_file.exists()
        && let Ok(tpl_dir) = std::env::var("COLANAS_KERNEL_TEMPLATE")
    {
        let tpl = Path::new(&tpl_dir).join("colanas.sqlite");
        if tpl.is_file() {
            let _ = std::fs::create_dir_all(&data_dir);
            std::fs::copy(&tpl, &db_file).map_err(|e| format!("copy kernel template: {e}"))?;
        }
    }

    colanas_core::watchdog::mark("migrate");
    let db =
        Arc::new(Db::open(&db_file).map_err(|e| format!("open db {}: {e}", db_file.display()))?);
    tracing::info!(ms = el(t0), "stage: db opened");

    // 启动完整性检查（PRAGMA quick_check）改为「先监听、后台跑」：实库 3 GB 上 quick_check
    // 实测 30–73s，原先串在监听之前是冷启动 ~80s 的唯一大头。现在 /health 与业务接口
    // 立即可用；/ready 通过 IntegrityGate 等检查结果；失败则记录错误并优雅退出（main 返回
    // Err → exit code 1，由外壳/哨兵重启或回滚），保持「完整性检查失败拒绝服务」的原语义。
    let (integrity_tx, integrity_rx) = tokio::sync::watch::channel(0u8);
    let integrity_gate = colanas_http::state::IntegrityGate::new(integrity_rx.clone());
    let integrity_fail = Arc::new(tokio::sync::Notify::new());
    let integrity_fail_msg = Arc::new(std::sync::Mutex::new(String::new()));

    let baseline = run_baseline(&db).await.map_err(|e| e.to_string())?;
    tracing::info!(
        ms = el(t0),
        fresh = baseline.fresh,
        "stage: baseline migrations checked"
    );
    if baseline.fresh {
        tracing::info!(
            applied = baseline.applied.len(),
            "database baseline created (schema_v143)"
        );
    }

    let config = Arc::new(
        ConfigStore::load(db.clone())
            .await
            .map_err(|e| format!("config: {e}"))?,
    );
    if migrate_deprecated_llm_model(&config)
        .await
        .map_err(|e| e.to_string())?
    {
        tracing::info!("[settings] 已把下线的 DeepSeek 模型名迁移到当前默认模型");
    }
    let settings = read_system_settings(&config);

    // i18n：只读 contracts/locales.json（4 级查找顺序对齐 kernel/contracts.ts）
    let locales_path = resolve_contract_file("locales.json").ok_or_else(|| {
        "契约文件 locales.json 不存在（已查找 COLANAS_CONTRACTS_DIR / <cwd>/contracts / exe 上级 contracts）；\
         请确认 resources/contracts 随包分发或用 COLANAS_CONTRACTS_DIR 指定目录"
            .to_string()
    })?;
    let locales_raw =
        std::fs::read_to_string(&locales_path).map_err(|e| format!("read locales.json: {e}"))?;
    let locales_json: serde_json::Value =
        serde_json::from_str(&locales_raw).map_err(|e| format!("parse locales.json: {e}"))?;
    let i18n = Arc::new(I18nRegistry::from_json(&locales_json)?);
    i18n.register("kernel", &["health.ok", "ready.ok"]);

    let queue = TaskQueue::create(db.clone())
        .await
        .map_err(|e| format!("task queue: {e}"))?;
    // 重叠模式下跳过任务队列恢复与 worker（与 TS dev-instance 清单一致）
    let background = match bg_probe {
        Some(h) => h
            .await
            .unwrap_or_else(|e| {
                tracing::warn!(error = %e, "dev peer probe join failed; assuming normal background mode");
                colanas_core::dev_instance::BackgroundMode::normal()
            }),
        None => colanas_core::dev_instance::BackgroundMode::normal(),
    };
    let tasks_recovered = if background.enabled {
        queue
            .recover()
            .await
            .map_err(|e| format!("queue recover: {e}"))?
    } else {
        tracing::info!(
            peer = ?background.peer,
            "[dev] 重叠模式：后台任务（queue.recover / queue.start / 监控 / 周期扫描）已跳过"
        );
        0
    };
    tracing::info!(ms = el(t0), "stage: config + i18n + queue ready");
    if tasks_recovered > 0 {
        tracing::warn!(
            recovered = tasks_recovered,
            "recovered running tasks back to pending"
        );
    }
    // P3-T2：索引器不再走 Node sidecar（首次 scan 才创建桥/启动，单轮 10 分钟硬超时）
    let indexer = Arc::new(colanas_indexer::IndexerService::new(db.clone()));

    let secret = colanas_core::auth::resolve_secret(Some(&data_dir));
    let dev_token_enabled = std::env::var("COLANAS_DEV_TOKEN")
        .map(|v| v == "1")
        .unwrap_or(false)
        && std::env::var("NODE_ENV")
            .map(|v| v != "production")
            .unwrap_or(true);

    let events = Arc::new(EventBus::new());
    let cache = Arc::new(CacheStats::new());
    let handle = colanas_core::KernelHandle {
        data_dir: Arc::new(data_dir.clone()),
        config: config.clone(),
        i18n: i18n.clone(),
        events: events.clone(),
        tasks: queue.clone(),
        cache: cache.clone(),
        jwt_secret: Arc::new(secret.clone()),
    };

    colanas_core::watchdog::mark("modules");
    // 16 个域模块按依赖拓扑挂载（路由由 routers 注册，这里校验拓扑元数据并记录结果）
    let domain_ctx = DomainCtx::new(handle);
    let mounted = colanas_domains::mount_all(&domain_ctx).await?;
    tracing::info!(mounted = ?mounted.mounted, "modules mounted");

    // 仅本次启动确实执行过迁移才 ANALYZE
    if !baseline.applied.is_empty() {
        let _ = db.analyze().await;
        tracing::info!("sqlite statistics refreshed (ANALYZE)");
    }

    let mut state = KernelState::new(
        db.clone(),
        config.clone(),
        i18n.clone(),
        events.clone(),
        queue.clone(),
        indexer.clone(),
        cache.clone(),
        secret,
        data_dir.clone(),
        dev_token_enabled,
        integrity_gate,
        tasks_recovered,
    );
    state.background = background;
    let state = Arc::new(state);
    {
        let mut ready = state.ready.write().unwrap_or_else(|e| e.into_inner());
        *ready = ReadyState {
            db: true,
            modules: mounted.degraded.is_empty(),
            degraded: mounted.degraded.clone(),
            skipped: mounted.skipped.clone(),
        };
    }
    // 完整性检查后台任务：与路由装配/监听并行，不阻塞启动。
    {
        let db_check = db.clone();
        let fail_notify = integrity_fail.clone();
        let fail_msg = integrity_fail_msg.clone();
        tokio::spawn(async move {
            let started = std::time::Instant::now();
            let outcome = db_check.quick_check().await;
            let ms = started.elapsed().as_millis() as u64;
            match outcome {
                Ok(res) if res.ok => {
                    tracing::info!(ms, "stage: quick_check (background) ok");
                    let _ = integrity_tx.send(1);
                }
                Ok(res) => {
                    let msg = res.messages.join("; ");
                    tracing::error!(ms, messages = %msg, "database integrity check failed");
                    if let Ok(mut g) = fail_msg.lock() {
                        *g = msg;
                    }
                    let _ = integrity_tx.send(2);
                    fail_notify.notify_one();
                }
                Err(e) => {
                    tracing::error!(ms, error = %e, "database integrity check failed");
                    if let Ok(mut g) = fail_msg.lock() {
                        *g = e.to_string();
                    }
                    let _ = integrity_tx.send(2);
                    fail_notify.notify_one();
                }
            }
        });
    }
    tracing::info!(
        data_dir = %data_dir.display(),
        http_port = settings.http_port,
        "kernel ready"
    );

    let mut domain_routers = colanas_domains::routers(&state);
    // AI 记忆（ai-memory sidecar）：并进 domains 列表，才能套上统一鉴权/scope 中间件
    domain_routers.push(colanas_ai_memory::router(&state));
    let shutdown_notify = Arc::new(tokio::sync::Notify::new());
    let mut router = build_router(state.clone(), domain_routers);
    if let Some(token) = std::env::var("COLANAS_SHUTDOWN_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        let ctl = ShutdownControl {
            token,
            notify: shutdown_notify.clone(),
        };
        let shutdown_router = axum::Router::new()
            .route("/__colanas/shutdown", axum::routing::post(shutdown_route))
            .with_state(ctl);
        router = router.merge(shutdown_router);
    }
    colanas_core::watchdog::mark("listen");
    let port = resolve_bind_port(args, &data_dir);
    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| format!("bind {addr}: {e}"))?;
    let local_port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
    tracing::info!(ms = el(t0), port = local_port, "kernel listening");
    // stdout 一行机器可读，供脚本/测试拿端口（PORT=0 时）；管道已关闭时也不 panic（W-010）
    {
        use std::io::Write as _;
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "LISTENING {local_port}");
        let _ = out.flush();
    }
    colanas_core::watchdog::mark("ready");
    // AI 记忆 sidecar：仅正式外壳启动（COLANAS_SHELL_EXE）且 enabled+autoStart 时后台拉起；
    // 测试（kernel-diff 等）与手动 `serve` 不自动启动，由界面「启动」按需触发。
    colanas_ai_memory::spawn_autostart(state.clone());

    // 任务 worker（模块注册后再启动）；并发 = min(COLANAS_TASK_CONCURRENCY || apiConcurrency || 1, 8)
    let task_concurrency = std::env::var("COLANAS_TASK_CONCURRENCY")
        .ok()
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v != 0.0)
        .map(|v| v as i64)
        .unwrap_or(settings.api_concurrency)
        .clamp(1, 8) as usize;
    let poll_ms = std::env::var("COLANAS_TASK_POLL_MS")
        .ok()
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v != 0.0)
        .map(|v| v as usize)
        .unwrap_or(500)
        .max(50);
    if state.background.enabled {
        queue.start(task_concurrency, poll_ms);
    }

    let shutdown_state = state.clone();
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                tracing::info!("shutdown signal received (ctrl-c)");
            }
            _ = shutdown_notify.notified() => {
                tracing::info!("shutdown signal received (shutdown api / parent exit)");
            }
            _ = wait_parent_exit() => {}
            _ = integrity_fail.notified() => {
                tracing::error!("shutdown requested: database integrity check failed");
            }
        }
        colanas_core::watchdog::stop();
        shutdown_state.lib_watch.stop_all();
        shutdown_state.watch.stop_all();
        shutdown_state.poll.stop_all();
        shutdown_state.queue.stop().await;
        shutdown_state.indexer.stop().await;
        colanas_domains::pt::on_shutdown().await;
        colanas_domains::blog::on_shutdown().await;
        colanas_domains::photo::ai::on_shutdown().await;
    })
    .await
    .map_err(|e| format!("serve: {e}"))?;
    queue.stop().await;
    if *integrity_rx.borrow() == 2 {
        let msg = integrity_fail_msg
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        return Err(format!("database integrity check failed: {msg}"));
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("colanas-server {VERSION}");
        return;
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        return;
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let result: Result<(), String> = rt.block_on(async {
        if args.first().map(String::as_str) == Some("migrate") {
            cmd_migrate(&args[1..]).await
        } else {
            let rest: Vec<String> = args
                .iter()
                .filter(|a| a.as_str() != "serve")
                .cloned()
                .collect();
            cmd_serve(&rest).await
        }
    });
    if let Err(e) = result {
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), "[colanas-server] FATAL: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_data_dir_migrates_legacy_default_port_once() {
        let dir =
            std::env::temp_dir().join(format!("colanas-server-init-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("config.json");
        std::fs::write(&cfg, r#"{"version":1,"port":7789,"autostart":true}"#).unwrap();
        init_data_dir(&dir).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(v["port"], 7788);
        assert_eq!(v["version"], 2);
        assert_eq!(v["autostart"], true);
        // 迁移后用户主动设置回 7789（version 2）不再被覆盖
        std::fs::write(&cfg, r#"{"version":2,"port":7789}"#).unwrap();
        init_data_dir(&dir).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(v["port"], 7789);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

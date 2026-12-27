//! 开发版重叠实例守卫（`kernel/dev-instance.ts` 的 Rust 移植）。
//!
//! 只对**显式标记为开发实例**的进程启用（`COLANAS_DEV_INSTANCE=1` 且 `NODE_ENV!=production`）：
//! 启动时短超时（默认 800ms）并发探活候选端口（`COLANAS_PEER_PORT` 优先，其次正式版默认 7788，
//! 跳过自身端口）的 `/health`，命中另一个内核 pid 后调用方跳过所有自动后台任务，
//! 并写入 `dev-overlap.marker` 供 dev 退出时停 daemon 判断用。正式版行为完全不变。

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// 命中的另一个实例
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerInstance {
    pub port: u16,
    pub pid: i64,
}

/// `/ready.background`：正式版恒为 `{enabled:true, reason:'normal', skipped:[]}`；
/// 开发重叠实例命中 peer 时为 `{enabled:false, reason:'peer-instance', peer, skipped:[...]}`。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackgroundMode {
    pub enabled: bool,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer: Option<PeerInstance>,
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

    /// 命中另一个实例时的重叠模式
    pub fn peer(peer: PeerInstance) -> Self {
        BackgroundMode {
            enabled: false,
            reason: "peer-instance".to_string(),
            peer: Some(peer),
            skipped: skipped_background_tasks(),
        }
    }
}

/// 重叠模式下跳过的自动后台任务（逐项，与模块侧门控保持一致）
pub const SKIPPED_BACKGROUND_TASKS: &[&str] = &[
    "任务队列恢复与 worker（queue.recover / queue.start）",
    "自动入队（enqueue / enqueueIfIdle）",
    "文件监控 fs.watch 与远程目录轮询订阅",
    "媒体库周期全量校验与每库间隔扫描",
    "影视 SMB 在线探测（启动 + 每 20s）",
    "影视每日字幕补全 / 刮削统计定时器",
    "音乐启动扫描",
    "相册 AI 识别自动续跑 / content_md5 回填 / 回收站清理",
    "博客 AI 新闻定时生成与启动补跑",
    "RSS 规则 15 分钟扫描",
    "PT 订阅 / 收藏 / 进度同步定时器",
    "播放器 HLS 会话领取与分片清理",
    "发现页榜单快照启动清理",
];

pub fn skipped_background_tasks() -> Vec<String> {
    SKIPPED_BACKGROUND_TASKS
        .iter()
        .map(|s| s.to_string())
        .collect()
}

/// 重叠标记文件：dev 退出时的 stop-daemon 据此避免停掉正式版的 transmission
pub const DEV_OVERLAP_MARKER: &str = "dev-overlap.marker";

fn marked_with(dev_instance: Option<&str>, node_env: Option<&str>) -> bool {
    dev_instance == Some("1") && node_env != Some("production")
}

fn enabled_with(
    dev_instance: Option<&str>,
    node_env: Option<&str>,
    peer_check: Option<&str>,
) -> bool {
    marked_with(dev_instance, node_env) && peer_check != Some("0")
}

/// 是否是显式标记的开发实例（不含探活开关）
pub fn dev_instance_marked() -> bool {
    let dev = std::env::var("COLANAS_DEV_INSTANCE").ok();
    let env = std::env::var("NODE_ENV").ok();
    marked_with(dev.as_deref(), env.as_deref())
}

/// 是否启用本守卫（开发实例 + 未被显式关闭）
pub fn dev_instance_enabled() -> bool {
    let dev = std::env::var("COLANAS_DEV_INSTANCE").ok();
    let env = std::env::var("NODE_ENV").ok();
    let check = std::env::var("COLANAS_DEV_PEER_CHECK").ok();
    enabled_with(dev.as_deref(), env.as_deref(), check.as_deref())
}

/// 候选探活端口纯函数：`peer_env` 为 `COLANAS_PEER_PORT` 原值（Number 语义：非整数/≤0 跳过）
pub fn peer_ports_with(own_port: Option<u16>, peer_env: Option<&str>) -> Vec<u16> {
    let mut out: Vec<u16> = Vec::new();
    let env_num: Option<f64> = peer_env
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<f64>().ok());
    let candidates = [env_num, Some(7788.0)];
    for raw in candidates.into_iter().flatten() {
        if !raw.is_finite() || raw.fract() != 0.0 || raw <= 0.0 {
            continue;
        }
        let p = raw as u16;
        if let Some(own) = own_port
            && p == own
        {
            continue;
        }
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// 候选探活端口：`COLANAS_PEER_PORT` 优先，其次正式版默认 7788；跳过自身端口
pub fn peer_ports(own_port: Option<u16>) -> Vec<u16> {
    let env_raw = std::env::var("COLANAS_PEER_PORT").ok();
    peer_ports_with(own_port, env_raw.as_deref())
}

/// 解析 `/health` 响应体 JSON → `Some(PeerInstance)` 条件：`ok===true` 且 `pid` 为正整数且不是自己
fn parse_health_body(port: u16, body: &[u8]) -> Option<PeerInstance> {
    let v: Value = serde_json::from_slice(body).ok()?;
    if v.get("ok") != Some(&Value::Bool(true)) {
        return None;
    }
    let pid = v.get("pid")?.as_f64()?;
    if !pid.is_finite() || pid.fract() != 0.0 || pid <= 0.0 {
        return None;
    }
    let pid = pid as i64;
    if pid == std::process::id() as i64 {
        return None;
    }
    Some(PeerInstance { port, pid })
}

/// 单端口探活（阻塞）：`GET http://127.0.0.1:<port>/health`，800ms 超时语义由调用方传入。
fn probe_one_blocking(port: u16, timeout_ms: u64) -> Option<PeerInstance> {
    let timeout = Duration::from_millis(timeout_ms);
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    let mut stream = TcpStream::connect_timeout(&addr, timeout).ok()?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let req = format!(
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).ok()?;
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > 256 * 1024 {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let text = String::from_utf8_lossy(&buf);
    let (head, body) = text.split_once("\r\n\r\n")?;
    let status_line = head.lines().next().unwrap_or("");
    let mut parts = status_line.split_whitespace();
    let _proto = parts.next()?;
    let status: u16 = parts.next()?.parse().ok()?;
    if !(200..300).contains(&status) {
        return None;
    }
    let mut body_bytes = body.as_bytes().to_vec();
    // 处理 chunked 之外的常见情况：单块明确 Content-Length；读到的 body 已含完整内容
    if let Some(cl) = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .or_else(|| head.lines().find_map(|l| l.strip_prefix("Content-Length:")))
        .and_then(|n| n.trim().parse::<usize>().ok())
        && body_bytes.len() >= cl
    {
        body_bytes.truncate(cl);
    }
    parse_health_body(port, &body_bytes)
}

/// 并发探活所有候选端口，取第一个命中（端口顺序返回）。
pub async fn probe_peer_instance_with_ports(
    ports: Vec<u16>,
    timeout_ms: u64,
) -> Option<PeerInstance> {
    if ports.is_empty() {
        return None;
    }
    let mut handles = Vec::new();
    for p in ports {
        handles.push(tokio::task::spawn_blocking(move || {
            probe_one_blocking(p, timeout_ms)
        }));
    }
    let mut results = Vec::new();
    for h in handles {
        results.push(h.await.ok().flatten());
    }
    results.into_iter().flatten().next()
}

/// 探活另一个 ColaNasOs 内核。默认 800ms 超时，调用方应与启动流程并行执行。
pub async fn probe_peer_instance(
    own_port: Option<u16>,
    timeout_ms: Option<u64>,
) -> Option<PeerInstance> {
    let ports = peer_ports(own_port);
    probe_peer_instance_with_ports(ports, timeout_ms.unwrap_or(800)).await
}

/// 写/清重叠标记文件的纯文件操作（不做环境判断）
pub fn write_marker_file(data_dir: &Path, peer: Option<&PeerInstance>, at_ms: i64) {
    let file = data_dir.join(DEV_OVERLAP_MARKER);
    let res = match peer {
        Some(peer) => std::fs::write(
            &file,
            serde_json::to_string(&json!({ "at": at_ms, "peer": peer })).unwrap_or_default(),
        ),
        None => match std::fs::remove_file(&file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        },
    };
    if let Err(e) = res {
        tracing::debug!(file = %file.display(), error = %e, "dev-overlap marker write failed (ignored)");
    }
}

/// 写入 / 清理重叠标记；只对开发实例生效，失败忽略。
pub fn write_overlap_marker(data_dir: &Path, peer: Option<&PeerInstance>) {
    if !dev_instance_marked() {
        return;
    }
    write_marker_file(data_dir, peer, crate::config::now_ms());
}

/// 启动流程一步到位：判定守卫 → 并发探活 → 写/清标记 → 返回 `BackgroundMode`。
///
/// 正式版（未标记开发实例）恒返回 `normal()` 且不写任何文件；
/// 开发实例即使关闭了探活（`COLANAS_DEV_PEER_CHECK=0`）也会清理旧标记（与 TS 一致）。
pub async fn resolve_background_mode(
    own_port: Option<u16>,
    data_dir: &Path,
    timeout_ms: Option<u64>,
) -> BackgroundMode {
    if !dev_instance_enabled() {
        write_overlap_marker(data_dir, None);
        return BackgroundMode::normal();
    }
    let peer = probe_peer_instance(own_port, timeout_ms).await;
    write_overlap_marker(data_dir, peer.as_ref());
    match peer {
        Some(p) => BackgroundMode::peer(p),
        None => BackgroundMode::normal(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn skipped_list_matches_ts_count() {
        assert_eq!(SKIPPED_BACKGROUND_TASKS.len(), 13);
        assert_eq!(
            SKIPPED_BACKGROUND_TASKS[0],
            "任务队列恢复与 worker（queue.recover / queue.start）"
        );
        assert_eq!(SKIPPED_BACKGROUND_TASKS[12], "发现页榜单快照启动清理");
    }

    #[test]
    fn env_gates() {
        assert!(marked_with(Some("1"), None));
        assert!(marked_with(Some("1"), Some("development")));
        assert!(!marked_with(Some("1"), Some("production")));
        assert!(!marked_with(Some("0"), None));
        assert!(!marked_with(None, None));
        assert!(enabled_with(Some("1"), None, None));
        assert!(enabled_with(Some("1"), None, Some("1")));
        assert!(!enabled_with(Some("1"), None, Some("0")));
        assert!(!enabled_with(Some("0"), None, None));
    }

    #[test]
    fn peer_ports_rules() {
        assert_eq!(peer_ports_with(None, None), vec![7788]);
        assert_eq!(peer_ports_with(Some(7788), None), Vec::<u16>::new());
        assert_eq!(peer_ports_with(Some(7789), None), vec![7788]);
        assert_eq!(peer_ports_with(None, Some("7790")), vec![7790, 7788]);
        assert_eq!(peer_ports_with(None, Some("7788")), vec![7788]);
        assert_eq!(peer_ports_with(Some(7790), Some("7790")), vec![7788]);
        assert_eq!(peer_ports_with(None, Some("abc")), vec![7788]);
        assert_eq!(peer_ports_with(None, Some("0")), vec![7788]);
        assert_eq!(peer_ports_with(None, Some("-5")), vec![7788]);
        assert_eq!(peer_ports_with(None, Some("7788.5")), vec![7788]);
    }

    #[test]
    fn parse_health_rules() {
        assert_eq!(
            parse_health_body(7788, br#"{"ok":true,"pid":1234}"#),
            Some(PeerInstance {
                port: 7788,
                pid: 1234
            })
        );
        assert_eq!(parse_health_body(7788, br#"{"ok":false,"pid":1234}"#), None);
        assert_eq!(
            parse_health_body(7788, br#"{"ok":true,"pid":"1234"}"#),
            None
        );
        assert_eq!(parse_health_body(7788, br#"{"ok":true,"pid":0}"#), None);
        assert_eq!(
            parse_health_body(7788, br#"{"ok":true,"pid":1234.5}"#),
            None
        );
        assert_eq!(parse_health_body(7788, b"not json"), None);
        let own = std::process::id() as i64;
        let body = format!(r#"{{"ok":true,"pid":{own}}}"#);
        assert_eq!(parse_health_body(7788, body.as_bytes()), None);
    }

    fn spawn_health_server(body: String) -> u16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = s.write_all(resp.as_bytes());
            }
        });
        port
    }

    #[tokio::test]
    async fn probe_hits_and_misses() {
        let port = spawn_health_server(r#"{"ok":true,"pid":999999}"#.to_string());
        let hit = probe_peer_instance_with_ports(vec![port], 800).await;
        assert_eq!(hit, Some(PeerInstance { port, pid: 999999 }));

        // 自己 pid → 不算重叠
        let own = std::process::id();
        let self_port = spawn_health_server(format!(r#"{{"ok":true,"pid":{own}}}"#));
        assert_eq!(
            probe_peer_instance_with_ports(vec![self_port], 800).await,
            None
        );

        // 未监听端口快速失败
        let closed_listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let closed_port = closed_listener.local_addr().unwrap().port();
        drop(closed_listener);
        let t0 = std::time::Instant::now();
        let miss = probe_peer_instance_with_ports(vec![closed_port], 800).await;
        assert_eq!(miss, None);
        assert!(t0.elapsed().as_millis() < 1500);
    }

    #[test]
    fn marker_file_write_and_remove() {
        let dir = std::env::temp_dir().join(format!(
            "colanas-devmarker-{}-{}",
            std::process::id(),
            crate::config::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let peer = PeerInstance {
            port: 7788,
            pid: 42,
        };
        write_marker_file(&dir, Some(&peer), 1700000000000);
        let raw = std::fs::read_to_string(dir.join(DEV_OVERLAP_MARKER)).unwrap();
        let v: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(v["at"], 1700000000000i64);
        assert_eq!(v["peer"]["port"], 7788);
        assert_eq!(v["peer"]["pid"], 42);
        write_marker_file(&dir, None, 0);
        assert!(!dir.join(DEV_OVERLAP_MARKER).exists());
        // 不存在时删除也不报错
        write_marker_file(&dir, None, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

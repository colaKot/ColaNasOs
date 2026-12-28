//! 交互式终端 WebSocket（对照 TS `src/modules/system/pty.ts` + `kernel/index.ts` 的 WS 挂载）。
//!
//! 协议（JSON 文本帧）：
//!   客户端 → 服务端：`{type:'input',data}` / `{type:'resize',cols,rows}` / `{type:'close'}`
//!   服务端 → 客户端：`{type:'ready',id,shell}` / `{type:'data',data}` / `{type:'exit',code,reason?}` / `{type:'error',message}`
//!
//! 规则对齐 TS：单用户最多 2 个会话（超出 → error 帧 + close 1013）、30 分钟空闲回收（每 60 s 检查）、
//! 输出 512 KB/s 限流（每秒恢复预算，超出丢弃）、PTY 环境变量白名单（不把 COLANAS_* 密钥带进子进程）。

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Request, State};
use axum::response::{IntoResponse, Response};
use colanas_core::json_util::js_number;
use colanas_http::query::parse_query;
use colanas_http::state::{AuthUser, KernelState};
use futures_util::{SinkExt, StreamExt};
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

const MAX_SESSIONS_PER_OWNER: usize = 2;
const IDLE_MS: Duration = Duration::from_secs(30 * 60);
const MAX_OUTPUT_PER_SEC: u64 = 512 * 1024;

const KEEP_ENV: &[&str] = &[
    "PATH",
    "Path",
    "PATHEXT",
    "ComSpec",
    "SystemRoot",
    "WINDIR",
    "USERPROFILE",
    "HOME",
    "TEMP",
    "TMP",
    "LANG",
    "LC_ALL",
    "SHELL",
    "TERM",
];

static BY_OWNER: OnceLock<Mutex<HashMap<String, HashSet<String>>>> = OnceLock::new();

fn by_owner() -> &'static Mutex<HashMap<String, HashSet<String>>> {
    BY_OWNER.get_or_init(|| Mutex::new(HashMap::new()))
}

enum ServerMsg {
    Text(String),
    Close(u16, String),
}

fn send_text(tx: &UnboundedSender<ServerMsg>, v: Value) {
    let _ = tx.send(ServerMsg::Text(v.to_string()));
}

fn send_close(tx: &UnboundedSender<ServerMsg>, code: u16, reason: &str) {
    let _ = tx.send(ServerMsg::Close(code, reason.to_string()));
}

fn clamp_js(v: f64, min: f64, max: f64) -> u16 {
    if !v.is_finite() {
        return min as u16;
    }
    v.trunc().clamp(min, max) as u16
}

fn default_shell() -> (String, Vec<String>) {
    if cfg!(windows) {
        let file = std::env::var("ComSpec")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "cmd.exe".to_string());
        (file, Vec::new())
    } else {
        let file = std::env::var("SHELL")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "/bin/sh".to_string());
        (file, vec!["-l".to_string()])
    }
}

struct Session {
    id: String,
    owner: String,
    disposed: AtomicBool,
    child: Mutex<Box<dyn portable_pty::Child + Send + Sync>>,
    master: Mutex<Box<dyn MasterPty + Send>>,
}

/// 释放会话：kill 子进程 + 从 owner 活跃集合移除（幂等）
fn cleanup(session: &Arc<Session>, reason: &str) {
    if session.disposed.swap(true, Ordering::SeqCst) {
        return;
    }
    if let Ok(mut child) = session.child.lock() {
        let _ = child.kill();
    }
    if let Ok(mut map) = by_owner().lock()
        && let Some(set) = map.get_mut(&session.owner)
    {
        set.remove(&session.id);
        if set.is_empty() {
            map.remove(&session.owner);
        }
    }
    tracing::info!(id = %session.id, reason = %reason, "terminal session closed");
}

fn handle_client_text(
    text: &str,
    session: &Arc<Session>,
    writer: &Mutex<Box<dyn Write + Send>>,
    tx: &UnboundedSender<ServerMsg>,
) {
    let Ok(msg) = serde_json::from_str::<Value>(text) else {
        send_text(tx, json!({"type": "error", "message": "invalid json"}));
        return;
    };
    if msg.is_null() {
        return;
    }
    let Some(obj) = msg.as_object() else {
        return;
    };
    let ty = obj.get("type").and_then(Value::as_str).unwrap_or("");
    match ty {
        "input" => {
            if let Some(data) = obj.get("data").and_then(Value::as_str)
                && let Ok(mut w) = writer.lock()
            {
                let _ = w.write_all(data.as_bytes());
                let _ = w.flush();
            }
        }
        "resize" => {
            let cols = clamp_js(
                obj.get("cols")
                    .map(|v| js_number(Some(v)))
                    .unwrap_or(f64::NAN),
                20.0,
                400.0,
            );
            let rows = clamp_js(
                obj.get("rows")
                    .map(|v| js_number(Some(v)))
                    .unwrap_or(f64::NAN),
                5.0,
                200.0,
            );
            if let Ok(master) = session.master.lock() {
                let _ = master.resize(PtySize {
                    rows,
                    cols,
                    pixel_width: 0,
                    pixel_height: 0,
                });
            }
        }
        "close" => {
            send_text(
                tx,
                json!({"type": "exit", "code": null, "reason": "closed"}),
            );
            cleanup(session, "client");
            send_close(tx, 1000, "closed");
        }
        _ => {}
    }
}

async fn reject_too_many(mut socket: WebSocket) {
    let _ = socket
        .send(Message::Text(
            json!({"type": "error", "message": "too many terminal sessions"})
                .to_string()
                .into(),
        ))
        .await;
    let _ = socket
        .send(Message::Close(Some(CloseFrame {
            code: 1013,
            reason: "too many sessions".into(),
        })))
        .await;
}

async fn reject_spawn_failed(mut socket: WebSocket, message: &str) {
    let _ = socket
        .send(Message::Text(
            json!({"type": "error", "message": format!("spawn failed: {message}")})
                .to_string()
                .into(),
        ))
        .await;
    let _ = socket
        .send(Message::Close(Some(CloseFrame {
            code: 1011,
            reason: "spawn failed".into(),
        })))
        .await;
}

async fn run_session(socket: WebSocket, owner: String, cols: u16, rows: u16) {
    // 单用户并发上限
    let active_count = by_owner()
        .lock()
        .ok()
        .and_then(|m| m.get(&owner).map(|s| s.len()))
        .unwrap_or(0);
    if active_count >= MAX_SESSIONS_PER_OWNER {
        reject_too_many(socket).await;
        return;
    }

    let (shell_file, shell_args) = default_shell();
    let size = PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    };
    let pair = match native_pty_system().openpty(size) {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(err = %e, "terminal spawn failed");
            reject_spawn_failed(socket, &e.to_string()).await;
            return;
        }
    };
    let mut cmd = CommandBuilder::new(&shell_file);
    cmd.args(&shell_args);
    let cwd = std::env::var("USERPROFILE")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("HOME").ok().filter(|s| !s.is_empty()))
        .or_else(|| {
            std::env::current_dir()
                .ok()
                .map(|p| p.to_string_lossy().to_string())
        });
    if let Some(cwd) = cwd {
        cmd.cwd(cwd);
    }
    cmd.env_clear();
    cmd.env("TERM", "xterm-256color");
    for key in KEEP_ENV {
        if let Ok(v) = std::env::var(key)
            && !v.is_empty()
        {
            cmd.env(key, v);
        }
    }
    let child = match pair.slave.spawn_command(cmd) {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(err = %e, "terminal spawn failed");
            reject_spawn_failed(socket, &e.to_string()).await;
            return;
        }
    };
    drop(pair.slave);
    let master = pair.master;
    let reader = match master.try_clone_reader() {
        Ok(r) => r,
        Err(e) => {
            reject_spawn_failed(socket, &e.to_string()).await;
            return;
        }
    };
    let writer = match master.take_writer() {
        Ok(w) => w,
        Err(e) => {
            reject_spawn_failed(socket, &e.to_string()).await;
            return;
        }
    };

    let id = uuid::Uuid::new_v4().to_string();
    if let Ok(mut map) = by_owner().lock() {
        map.entry(owner.clone()).or_default().insert(id.clone());
    }
    tracing::info!(id = %id, owner = %owner, shell = %shell_file, "terminal session opened");

    let session = Arc::new(Session {
        id: id.clone(),
        owner,
        disposed: AtomicBool::new(false),
        child: Mutex::new(child),
        master: Mutex::new(master),
    });
    let writer = Arc::new(Mutex::new(writer));
    let last_at = Arc::new(Mutex::new(Instant::now()));
    let budget = Arc::new(Mutex::new(MAX_OUTPUT_PER_SEC as i64));

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<ServerMsg>();

    // PTY 输出 → 限流 → data 帧
    {
        let tx = tx.clone();
        let budget = budget.clone();
        let writer_rep = writer.clone();
        let mut reader = reader;
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let s = String::from_utf8_lossy(&buf[..n]).to_string();
                        // Windows ConPTY 启动时会输出 CSI 6n（询问光标位置）并等终端回应；
                        // node-pty 会自动回，这里同样回一个合法 CPR，否则 cmd banner/输入都不会出现。
                        if s.contains("\x1b[6n")
                            && let Ok(mut w) = writer_rep.lock()
                        {
                            let _ = w.write_all(b"\x1b[1;1R");
                            let _ = w.flush();
                        }
                        let len = s.encode_utf16().count() as i64;
                        let mut b = match budget.lock() {
                            Ok(g) => g,
                            Err(_) => break,
                        };
                        if *b <= 0 {
                            continue;
                        }
                        *b -= len;
                        drop(b);
                        if tx
                            .send(ServerMsg::Text(
                                json!({"type": "data", "data": s}).to_string(),
                            ))
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
        });
    }

    // 子进程退出轮询（try_wait 短锁，避免 cleanup 拿锁被杀阻塞）
    {
        let tx = tx.clone();
        let session = session.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(100));
                let status = match session.child.lock() {
                    Ok(mut c) => c.try_wait(),
                    Err(_) => break,
                };
                match status {
                    Ok(Some(st)) => {
                        let code = st.exit_code() as i64;
                        send_text(&tx, json!({"type": "exit", "code": code}));
                        cleanup(&session, "exit");
                        send_close(&tx, 1000, "exit");
                        break;
                    }
                    Ok(None) => {
                        if session.disposed.load(Ordering::SeqCst) {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
    }

    // 输出预算每秒恢复
    {
        let budget = budget.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            loop {
                tick.tick().await;
                if let Ok(mut b) = budget.lock() {
                    *b = MAX_OUTPUT_PER_SEC as i64;
                }
            }
        });
    }

    // 空闲回收（每 60 s 检查）
    {
        let tx = tx.clone();
        let session = session.clone();
        let last_at = last_at.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(60));
            tick.tick().await; // 首 tick 立即返回，跳过
            loop {
                tick.tick().await;
                let idle = last_at
                    .lock()
                    .map(|t| t.elapsed() >= IDLE_MS)
                    .unwrap_or(false);
                if !idle {
                    continue;
                }
                send_text(&tx, json!({"type": "exit", "code": null, "reason": "idle"}));
                cleanup(&session, "idle");
                send_close(&tx, 1000, "idle");
                break;
            }
        });
    }

    // 首帧 ready
    send_text(&tx, json!({"type": "ready", "id": id, "shell": shell_file}));

    let (mut sink, mut stream) = socket.split();
    loop {
        tokio::select! {
            incoming = stream.next() => {
                match incoming {
                    Some(Ok(Message::Text(t))) => {
                        if let Ok(mut lt) = last_at.lock() { *lt = Instant::now(); }
                        handle_client_text(t.as_str(), &session, &writer, &tx);
                    }
                    Some(Ok(Message::Binary(_))) | Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_))) => {}
                    Some(Ok(Message::Close(_))) | None => {
                        cleanup(&session, "socket");
                        break;
                    }
                    Some(Err(_)) => {
                        cleanup(&session, "error");
                        break;
                    }
                }
            }
            ev = rx.recv() => {
                match ev {
                    Some(ServerMsg::Text(s)) => {
                        if sink.send(Message::Text(s.into())).await.is_err() {
                            cleanup(&session, "error");
                            break;
                        }
                    }
                    Some(ServerMsg::Close(code, reason)) => {
                        let _ = sink.send(Message::Close(Some(CloseFrame { code, reason: reason.into() }))).await;
                        break;
                    }
                    None => break,
                }
            }
        }
    }
    cleanup(&session, "socket");
}

/// `GET /api/v1/system/terminal/ws`（WebSocket upgrade；鉴权走全局中间件 + query token，scope system:write）
pub async fn terminal_ws(
    State(_state): State<Arc<KernelState>>,
    ws: WebSocketUpgrade,
    req: Request,
) -> Response {
    let q = parse_query(req.uri().query());
    let q_str = |key: &str| -> Option<String> {
        match q.get(key) {
            Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
            _ => None,
        }
    };
    let cols_num = q_str("cols")
        .map(|s| js_number(Some(&Value::String(s))))
        .unwrap_or(80.0);
    let rows_num = q_str("rows")
        .map(|s| js_number(Some(&Value::String(s))))
        .unwrap_or(24.0);
    let cols = clamp_js(cols_num, 20.0, 400.0);
    let rows = clamp_js(rows_num, 5.0, 200.0);
    let owner = req
        .extensions()
        .get::<AuthUser>()
        .map(|u| u.0.sub.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "anonymous".to_string());
    ws.on_upgrade(move |socket| run_session(socket, owner, cols, rows))
        .into_response()
}

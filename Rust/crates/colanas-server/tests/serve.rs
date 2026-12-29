//! 启动真实 `colanas-server_Rust` 子进程的内核集成测试（P1 验收）：
//! 起服（PORT=0 读 stdout `LISTENING <port>`）→ /health /ready /openapi.json / 401 / dev-token / tasks / migrate CLI。

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_colanas-server_Rust")
}

fn contracts_dir() -> PathBuf {
    // crates/colanas-server → ../../../contracts
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .join("contracts")
}

fn temp_dir(tag: &str) -> PathBuf {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "colanas-serve-test-{tag}-{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

struct Server {
    child: Child,
    port: u16,
    dir: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn start_server(tag: &str) -> Server {
    let dir = temp_dir(tag);
    let mut child = Command::new(bin())
        .arg("serve")
        .env("COLANAS_DATA_DIR", &dir)
        .env("PORT", "0")
        .env("COLANAS_LOG_FILE", "0")
        .env("LOG_LEVEL", "warn")
        .env("COLANAS_DEV_TOKEN", "1")
        .env("COLANAS_CONTRACTS_DIR", contracts_dir())
        .env("COLANAS_JWT_SECRET", "test-secret-0123456789abcdef")
        .env_remove("COLANAS_KERNEL_TEMPLATE")
        .env_remove("COLANAS_WEB_DIR")
        .env_remove("COLANAS_DEV_INSTANCE")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn colanas-server_Rust");
    let stdout = child.stdout.take().expect("stdout");
    let (tx, rx) = mpsc::channel::<u16>();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if let Some(rest) = line.strip_prefix("LISTENING ")
                && let Ok(p) = rest.trim().parse::<u16>()
            {
                let _ = tx.send(p);
                break;
            }
        }
    });
    let port = rx
        .recv_timeout(Duration::from_secs(30))
        .unwrap_or_else(|_| {
            panic!(
                "server did not print LISTENING within 30s (dir={})",
                dir.display()
            )
        });
    // 等 serve 真正开始 accept
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "server not accepting connections"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    Server { child, port, dir }
}

struct Resp {
    status: u16,
    headers: HashMap<String, String>,
    body: String,
}

fn request(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> Resp {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    let mut req =
        format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(b) = body {
        req.push_str(&format!("Content-Length: {}\r\n", b.len()));
    }
    req.push_str("\r\n");
    if let Some(b) = body {
        req.push_str(b);
    }
    stream.write_all(req.as_bytes()).expect("write request");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    let text = String::from_utf8_lossy(&raw).to_string();
    let (head, body_part) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    let mut hmap = HashMap::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            hmap.insert(k.trim().to_lowercase(), v.trim().to_string());
        }
    }
    Resp {
        status,
        headers: hmap,
        body: body_part.to_string(),
    }
}

fn json(s: &str) -> serde_json::Value {
    serde_json::from_str(s).unwrap_or_else(|e| panic!("invalid json ({e}): {s}"))
}

fn strip_trace(mut v: serde_json::Value) -> serde_json::Value {
    if let Some(obj) = v.as_object_mut() {
        obj.remove("traceId");
    }
    v
}

#[test]
fn kernel_routes_and_auth_flow() {
    let srv = start_server("kernel");
    let port = srv.port;

    // /health
    let r = request(port, "GET", "/health", &[], None);
    assert_eq!(r.status, 200);
    assert_eq!(
        r.headers.get("content-type").map(String::as_str),
        Some("application/json; charset=utf-8")
    );
    let h = json(&r.body);
    assert_eq!(h["ok"], true);
    assert!(h["pid"].is_i64());
    assert_eq!(h["hostname"], "");
    assert_eq!(h["welcome"], "");

    // /ready
    let r = request(port, "GET", "/ready", &[], None);
    assert_eq!(r.status, 200);
    let ready = json(&r.body);
    assert_eq!(ready["ok"], true);
    assert_eq!(ready["db"], true);
    assert_eq!(ready["integrity"], true);
    assert_eq!(ready["modules"], true);
    assert_eq!(ready["degraded"], serde_json::json!([]));
    assert_eq!(ready["skipped"], serde_json::json!([]));
    assert_eq!(ready["tasksRecovered"], 0);
    assert_eq!(ready["locales"], 2);
    assert_eq!(
        ready["watch"],
        serde_json::json!({"roots":0,"subscribers":0,"events":0,"batches":0,"storms":0})
    );
    assert_eq!(
        ready["poll"],
        serde_json::json!({"roots":0,"subscribers":0,"polls":0,"events":0,"batches":0,"failures":0})
    );
    assert_eq!(
        ready["background"],
        serde_json::json!({"enabled":true,"reason":"normal","skipped":[]})
    );

    // HEAD /health 无 body
    let r = request(port, "HEAD", "/health", &[], None);
    assert_eq!(r.status, 200);
    assert!(r.body.is_empty());

    // /openapi.json
    let r = request(port, "GET", "/openapi.json", &[], None);
    assert_eq!(r.status, 200);
    let doc = json(&r.body);
    assert_eq!(doc["openapi"], "3.0.3");
    assert_eq!(doc["paths"].as_object().unwrap().len(), 483);
    // 运行时 swagger 与契约文件的已知差异：chunk 的 requestBody 用 application/json、binary 路由无 x-response-binary
    assert!(
        doc["paths"]["/api/v1/files/chunk"]["post"]["requestBody"]["content"]["application/json"]
            .is_object()
    );
    assert!(
        doc["paths"]["/api/v1/files/download"]["get"]
            .get("x-response-binary")
            .is_none()
    );

    // 无 token → 401（preHandler 手写信封：无 statusCode，onSend 补 code/traceId）
    let r = request(port, "GET", "/api/v1/tasks", &[], None);
    assert_eq!(r.status, 401);
    let v = strip_trace(json(&r.body));
    assert_eq!(
        serde_json::to_string(&v).unwrap(),
        r#"{"error":"unauthorized","message":"missing bearer token","code":"unauthorized"}"#
    );

    // dev-token
    let r = request(
        port,
        "POST",
        "/api/v1/auth/dev-token",
        &[("content-type", "application/json")],
        Some(r#"{"sub":"u1","scopes":["tasks:read"]}"#),
    );
    assert_eq!(r.status, 200);
    let dt = json(&r.body);
    let token = dt["token"].as_str().expect("token").to_string();
    assert_eq!(dt["scopes"], serde_json::json!(["tasks:read"]));
    assert_eq!(dt["expiresIn"], 3600);

    // 有 tasks:read → 200
    let auth = format!("Bearer {token}");
    let r = request(
        port,
        "GET",
        "/api/v1/tasks?limit=2",
        &[("authorization", &auth)],
        None,
    );
    assert_eq!(r.status, 200);
    let body = json(&r.body);
    assert!(body["items"].is_array());
    assert_eq!(
        body["stats"],
        serde_json::json!({"pending":0,"running":0,"paused":0,"done":0,"failed":0,"canceled":0})
    );

    // 缺 events:read → 403（error/required/scopes/code/traceId/details，无 message）
    let r = request(
        port,
        "GET",
        "/api/v1/events/recent",
        &[("authorization", &auth)],
        None,
    );
    assert_eq!(r.status, 403);
    let v = strip_trace(json(&r.body));
    assert_eq!(
        serde_json::to_string(&v).unwrap(),
        r#"{"error":"forbidden","required":"events:read","scopes":["tasks:read"],"code":"forbidden","details":{"required":"events:read","scopes":["tasks:read"]}}"#
    );

    // 未匹配的 /api/**（带有效 token）→ 404 Route GET:/api/v1/nope not found
    let r = request(
        port,
        "GET",
        "/api/v1/nope",
        &[("authorization", &auth)],
        None,
    );
    assert_eq!(r.status, 404);
    let v = strip_trace(json(&r.body));
    assert_eq!(v["message"], "Route GET:/api/v1/nope not found");
    assert_eq!(v["error"], "Not Found");
    assert_eq!(v["statusCode"], 404);
    assert_eq!(v["code"], "Not Found");

    // 任务：cancel 缺 id → 400；未知 id → 404；pause 空体 → 200 {ok, affected:0}
    let dt_w = json(
        &request(
            port,
            "POST",
            "/api/v1/auth/dev-token",
            &[("content-type", "application/json")],
            Some(r#"{"sub":"w1","scopes":["tasks:write"]}"#),
        )
        .body,
    );
    let auth_w = format!("Bearer {}", dt_w["token"].as_str().expect("write token"));

    // 只有 tasks:read 调 cancel → 403 {error, required, scopes}（无 message）
    let r = request(
        port,
        "POST",
        "/api/v1/tasks/cancel",
        &[
            ("authorization", &auth),
            ("content-type", "application/json"),
        ],
        Some("{}"),
    );
    assert_eq!(r.status, 403);
    let v = strip_trace(json(&r.body));
    assert_eq!(v["error"], "forbidden");
    assert_eq!(v["required"], "tasks:write");
    assert_eq!(v["scopes"], serde_json::json!(["tasks:read"]));
    assert!(v.get("message").is_none());

    let r = request(
        port,
        "POST",
        "/api/v1/tasks/cancel",
        &[
            ("authorization", &auth_w),
            ("content-type", "application/json"),
        ],
        Some("{}"),
    );
    assert_eq!(r.status, 400);
    assert_eq!(json(&r.body)["code"], "badRequest");
    let r = request(
        port,
        "POST",
        "/api/v1/tasks/cancel",
        &[
            ("authorization", &auth_w),
            ("content-type", "application/json"),
        ],
        Some(r#"{"id":"nope"}"#),
    );
    assert_eq!(r.status, 404);
    assert_eq!(strip_trace(json(&r.body))["message"], "task not found");
    let r = request(
        port,
        "POST",
        "/api/v1/tasks/pause",
        &[
            ("authorization", &auth_w),
            ("content-type", "application/json"),
        ],
        Some("{}"),
    );
    assert_eq!(r.status, 200);
    assert_eq!(
        json(&r.body),
        serde_json::json!({"ok": true, "affected": 0})
    );

    // 坏 JSON → 400 FST_ERR_CTP_INVALID_JSON_BODY
    let r = request(
        port,
        "POST",
        "/api/v1/auth/dev-token",
        &[("content-type", "application/json")],
        Some("{bad"),
    );
    assert_eq!(r.status, 400);
    let v = strip_trace(json(&r.body));
    assert_eq!(v["error"], "FST_ERR_CTP_INVALID_JSON_BODY");
    assert_eq!(v["code"], "FST_ERR_CTP_INVALID_JSON_BODY");
    assert_eq!(v["statusCode"], 400);

    // 数据目录初始化：logs/tmp/backup + config.json port=7788
    assert!(srv.dir.join("logs").is_dir());
    assert!(srv.dir.join("tmp").is_dir());
    assert!(srv.dir.join("backup").is_dir());
    let cfg = json(&std::fs::read_to_string(srv.dir.join("config.json")).expect("config.json"));
    assert_eq!(cfg["port"], 7788);
    // 环境变量给了 COLANAS_JWT_SECRET(≥16) 时 resolveSecret 直接用 env、不落盘 jwt.secret
    assert!(!srv.dir.join("jwt.secret").exists());
    assert!(srv.dir.join("colanas.sqlite").is_file());
    let _ = port;
}

#[test]
fn migrate_cli_verify_status_up() {
    let dir = temp_dir("migrate");
    let run = |args: &[&str]| {
        Command::new(bin())
            .args(args)
            .env("COLANAS_DATA_DIR", &dir)
            .env("COLANAS_LOG_FILE", "0")
            .env("LOG_LEVEL", "warn")
            .output()
            .expect("run cli")
    };

    // verify 不需要数据库
    let out = run(&["migrate", "verify"]);
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("141 baseline migrations"),
        "stdout={stdout}"
    );

    // status（新库）：141 pending
    std::fs::create_dir_all(&dir).unwrap();
    let out = run(&["migrate", "status", "--data-dir", dir.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("pending: 141"), "stdout={stdout}");

    // up --dry-run 不执行
    let out = run(&[
        "migrate",
        "up",
        "--dry-run",
        "--data-dir",
        dir.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("dry-run: 141 pending"));

    // up 执行
    let out = run(&["migrate", "up", "--data-dir", dir.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("applied baseline: 141 migrations"),
        "stdout={stdout}"
    );
    assert!(stdout.contains("quick_check: ok"));

    // 再 up 幂等
    let out = run(&["migrate", "up", "--data-dir", dir.to_str().unwrap()]);
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("already at baseline: 141"),
        "stdout={stdout}"
    );

    // status：applied 141 pending 0
    let out = run(&["migrate", "status", "--data-dir", dir.to_str().unwrap()]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("applied: 141") && stdout.contains("pending: 0"),
        "stdout={stdout}"
    );

    let _ = Path::new(&dir);
    let _ = std::fs::remove_dir_all(&dir);
}

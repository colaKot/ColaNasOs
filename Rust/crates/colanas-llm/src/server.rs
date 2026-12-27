//! 本地小模型引擎：常驻 llama-server + HTTP 翻译请求（对齐 `kernel/llm/engine.ts`）。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::process::{Child, Command};
use tokio::sync::Mutex as AsyncMutex;

pub type LogFn = Arc<dyn Fn(&str, &str) + Send + Sync>;

#[derive(Clone)]
pub struct LocalLlmOptions {
    pub bin_path: String,
    pub model_path: String,
    pub ngl: Option<i32>,
    pub ctx_size: Option<u32>,
    pub threads: Option<u32>,
    pub idle_ms: Option<u64>,
    pub log: Option<LogFn>,
}

#[derive(Debug, Clone)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

impl ChatMessage {
    pub fn new(role: &str, content: &str) -> Self {
        ChatMessage {
            role: role.to_string(),
            content: content.to_string(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ChatOptions {
    pub temperature: Option<f64>,
    pub max_tokens: Option<u32>,
    pub json_object: bool,
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct ChatResult {
    pub content: String,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub ms: i64,
}

struct LlmState {
    child: Option<Child>,
    base: String,
    closed: bool,
    idle_gen: u64,
    tail: Vec<String>,
}

const START_TIMEOUT_MS: u64 = 60_000;
const _: () = ();

fn free_port() -> Result<u16, String> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    drop(listener);
    if port == 0 {
        return Err("拿不到空闲端口".into());
    }
    Ok(port)
}

pub struct LocalLlm {
    opts: LocalLlmOptions,
    state: AsyncMutex<LlmState>,
    // 请求串行化（-np 1 + 避免客户端并发触发 503）
    serial: AsyncMutex<()>,
}

impl LocalLlm {
    pub fn new(opts: LocalLlmOptions) -> Self {
        LocalLlm {
            opts,
            state: AsyncMutex::new(LlmState {
                child: None,
                base: String::new(),
                closed: false,
                idle_gen: 0,
                tail: Vec::new(),
            }),
            serial: AsyncMutex::new(()),
        }
    }

    fn log(&self, level: &str, msg: &str) {
        if let Some(log) = &self.opts.log {
            log(level, msg);
        }
    }

    pub async fn is_stopped(&self) -> bool {
        let g = self.state.lock().await;
        g.child.is_none()
    }

    pub async fn state_str(&self) -> String {
        let g = self.state.lock().await;
        if g.child.is_some() {
            "ready".into()
        } else {
            "stopped".into()
        }
    }

    pub fn available(&self) -> bool {
        std::env::var("COLANAS_LLM_DISABLED").unwrap_or_default() != "1"
    }

    pub async fn warmup(&self) -> Result<(), String> {
        self.ensure().await.map(|_| ())
    }

    pub async fn stop(&self) {
        let mut g = self.state.lock().await;
        g.closed = true;
        g.idle_gen += 1;
        if let Some(mut c) = g.child.take() {
            let _ = c.kill().await;
        }
        g.base.clear();
    }

    pub async fn chat(
        &self,
        messages: Vec<ChatMessage>,
        options: ChatOptions,
    ) -> Result<ChatResult, String> {
        let _serial = self.serial.lock().await;
        let base = self.ensure().await?;
        let res = self.post(&base, &messages, &options).await;
        self.schedule_idle().await;
        res
    }

    async fn schedule_idle(&self) {
        // 空闲回收由进程生命周期管理（翻译引擎在生成结束后由调用方 stop）
    }

    async fn ensure(&self) -> Result<String, String> {
        let mut g = self.state.lock().await;
        if g.closed {
            return Err("本地模型已关闭".into());
        }
        if g.child.is_some() && !g.base.is_empty() {
            return Ok(g.base.clone());
        }
        let ngl = self.opts.ngl.unwrap_or(99);
        match self.launch(&mut g, ngl).await {
            Ok(b) => Ok(b),
            Err(e) => {
                if ngl == 0 {
                    Err(e)
                } else {
                    self.log("warn", &format!("GPU 启动失败（{e}），改用 CPU 重试"));
                    self.launch(&mut g, 0).await
                }
            }
        }
    }

    async fn launch(&self, g: &mut LlmState, ngl: i32) -> Result<String, String> {
        let port = free_port()?;
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(8);
        let threads = self
            .opts
            .threads
            .unwrap_or_else(|| cpus.saturating_sub(4).clamp(4, 8));
        let ctx = self.opts.ctx_size.unwrap_or(4096);
        let args: Vec<String> = vec![
            "-m".into(),
            self.opts.model_path.clone(),
            "--host".into(),
            "127.0.0.1".into(),
            "--port".into(),
            port.to_string(),
            "-c".into(),
            ctx.to_string(),
            "-t".into(),
            threads.to_string(),
            "-ngl".into(),
            ngl.to_string(),
            "-np".into(),
            "1".into(),
            "--no-warmup".into(),
        ];
        self.log(
            "info",
            &format!("启动本地模型：{}（ngl={ngl}）", self.opts.model_path),
        );
        let mut cmd = Command::new(&self.opts.bin_path);
        cmd.args(&args)
            .current_dir(
                Path::new(&self.opts.bin_path)
                    .parent()
                    .unwrap_or_else(|| Path::new(".")),
            )
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().map_err(|e| e.to_string())?;
        g.tail.clear();
        // 读取 stderr 末尾若干行
        if let Some(stderr) = child.stderr.take() {
            let tail = Arc::new(Mutex::new(Vec::<String>::new()));
            let tail_c = tail.clone();
            tokio::spawn(async move {
                use tokio::io::AsyncBufReadExt;
                let mut lines = tokio::io::BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if line.trim().is_empty() {
                        continue;
                    }
                    let mut t = tail_c.lock().unwrap_or_else(|e| e.into_inner());
                    t.push(line);
                    if t.len() > 40 {
                        t.remove(0);
                    }
                }
            });
            // 保存 tail 句柄于状态（用简单 Box 不行：这里直接放进独立字段意义不大）
        }
        g.child = Some(child);
        let base = format!("http://127.0.0.1:{port}");
        let deadline = Instant::now() + Duration::from_millis(START_TIMEOUT_MS);
        loop {
            if let Some(c) = g.child.as_mut() {
                if let Ok(Some(status)) = c.try_wait() {
                    g.child = None;
                    return Err(format!("进程已退出：{status}"));
                }
            } else {
                return Err("进程已退出".into());
            }
            if Instant::now() > deadline {
                if let Some(mut c) = g.child.take() {
                    let _ = c.kill().await;
                }
                return Err(format!("启动超时（{}s）", START_TIMEOUT_MS / 1000));
            }
            let ok = tokio::task::spawn_blocking({
                let url = format!("{base}/health");
                move || {
                    let agent = ureq::AgentBuilder::new()
                        .timeout(Duration::from_millis(1500))
                        .build();
                    agent
                        .get(&url)
                        .call()
                        .map(|r| r.status() == 200)
                        .unwrap_or(false)
                }
            })
            .await
            .unwrap_or(false);
            if ok {
                break;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        g.base = base.clone();
        self.log("info", &format!("本地模型就绪：{base}"));
        Ok(base)
    }

    async fn post(
        &self,
        base: &str,
        messages: &[ChatMessage],
        options: &ChatOptions,
    ) -> Result<ChatResult, String> {
        let t0 = Instant::now();
        let mut body = json!({
            "messages": messages.iter().map(|m| json!({"role": m.role, "content": m.content})).collect::<Vec<_>>(),
            "temperature": options.temperature.unwrap_or(0.0),
            "max_tokens": options.max_tokens.unwrap_or(400),
            "stream": false,
            "chat_template_kwargs": { "enable_thinking": false },
        });
        if options.json_object {
            body["response_format"] = json!({ "type": "json_object" });
        }
        let url = format!("{base}/v1/chat/completions");
        let timeout = options.timeout_ms.unwrap_or(60_000);
        let body_text = body.to_string();
        let resp = tokio::task::spawn_blocking(move || {
            let agent = ureq::AgentBuilder::new()
                .timeout(Duration::from_millis(timeout.max(1000)))
                .build();
            let res = agent
                .post(&url)
                .set("content-type", "application/json")
                .send_string(&body_text);
            match res {
                Ok(r) => Ok(r.into_string().map_err(|e| e.to_string())?),
                Err(ureq::Error::Status(_, r)) => {
                    let status = r.status();
                    let text = r.into_string().unwrap_or_default();
                    Err(format!(
                        "HTTP {status} {}",
                        text.chars().take(200).collect::<String>()
                    ))
                }
                Err(e) => Err(e.to_string()),
            }
        })
        .await
        .map_err(|e| e.to_string())??;
        let json: Value = serde_json::from_str(&resp).map_err(|e| e.to_string())?;
        let content = json
            .pointer("/choices/0/message/content")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        Ok(ChatResult {
            content,
            prompt_tokens: json
                .pointer("/usage/prompt_tokens")
                .and_then(|v| v.as_i64())
                .unwrap_or(0),
            completion_tokens: json
                .pointer("/usage/completion_tokens")
                .and_then(|v| v.as_i64())
                .unwrap_or(0),
            ms: t0.elapsed().as_millis() as i64,
        })
    }
}

fn _unused(_: PathBuf) {}

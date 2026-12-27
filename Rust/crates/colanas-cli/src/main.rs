//! colanas CLI（纯 Rust）：内容 / 相册查询 + 连接与 AI 接入安装命令。
//!
//! 对齐 `tool/cli/colanas_cli.js` 的 content 12 条与 utility 6 条命令；
//! 不依赖 Node / Electron。dev/test 两组源码仓库开发工具仍留在 `tool/cli/groups/`。

use serde_json::{Map, Value, json};

use colanas_cli::http::{CliError, CliResult, http_get_json, qs, request_json};
use colanas_cli::{install, state};

const CLI_VERSION: &str = install::CLI_VERSION;

#[derive(Clone, Copy)]
enum ArgType {
    Str,
    Int,
    Bool,
    Array,
}

struct ArgSpec {
    name: &'static str,
    ty: ArgType,
    required: bool,
}

struct CmdSpec {
    name: &'static str,
    group: &'static str,
    legacy: Option<&'static str>,
    description: &'static str,
    args: Vec<ArgSpec>,
    positional: Vec<&'static str>,
}

fn a(name: &'static str, ty: ArgType) -> ArgSpec {
    ArgSpec {
        name,
        ty,
        required: false,
    }
}

fn req(name: &'static str, ty: ArgType) -> ArgSpec {
    ArgSpec {
        name,
        ty,
        required: true,
    }
}

fn c(
    name: &'static str,
    group: &'static str,
    legacy: Option<&'static str>,
    description: &'static str,
    args: Vec<ArgSpec>,
    positional: Vec<&'static str>,
) -> CmdSpec {
    CmdSpec {
        name,
        group,
        legacy,
        description,
        args,
        positional,
    }
}

fn specs() -> Vec<CmdSpec> {
    use ArgType::*;
    vec![
        c(
            "files list",
            "content",
            Some("files_list"),
            "列出 files 根内某个目录（相对路径），返回名称与是否为目录",
            vec![a("path", Str), a("limit", Int)],
            vec!["path"],
        ),
        c(
            "photo timeline",
            "content",
            Some("photo_timeline"),
            "相册时间轴（按拍摄时间倒序）",
            vec![a("libraryId", Str), a("limit", Int)],
            vec![],
        ),
        c(
            "photo recent",
            "content",
            Some("photo_recent"),
            "最近拍摄的照片",
            vec![a("limit", Int)],
            vec![],
        ),
        c(
            "photo search",
            "content",
            Some("photo_search"),
            "按关键词 / 时间范围搜索照片",
            vec![
                a("q", Str),
                a("from", Int),
                a("to", Int),
                a("libraryId", Str),
                a("limit", Int),
            ],
            vec![],
        ),
        c(
            "photo similar",
            "content",
            Some("photo_similar"),
            "以图搜图：给一张照片找相似照片",
            vec![req("photoId", Str), a("limit", Int)],
            vec!["photoId"],
        ),
        c(
            "photo scenes",
            "content",
            Some("photo_scenes"),
            "场景标签分布，或某个场景下的照片",
            vec![a("label", Str), a("limit", Int)],
            vec![],
        ),
        c(
            "photo faces",
            "content",
            Some("photo_faces"),
            "人物相册列表（人脸簇）",
            vec![a("limit", Int)],
            vec![],
        ),
        c(
            "photo stats",
            "content",
            Some("photo_stats"),
            "照片总量 / 年份分布 / 活跃天数",
            vec![],
            vec![],
        ),
        c(
            "video list",
            "content",
            Some("video_list"),
            "影视列表（可关键词搜索；series=none 只看影片）",
            vec![a("q", Str), a("series", Str), a("limit", Int)],
            vec![],
        ),
        c(
            "music list",
            "content",
            Some("music_list"),
            "音乐曲目列表（可关键词 / 艺术家 / 专辑过滤）",
            vec![
                a("q", Str),
                a("artist", Str),
                a("album", Str),
                a("limit", Int),
            ],
            vec![],
        ),
        c(
            "system monitor",
            "content",
            Some("system_monitor"),
            "整机监控：CPU 采样、内存、磁盘、负载、运行时长",
            vec![],
            vec![],
        ),
        c(
            "libraries",
            "content",
            Some("media_libraries"),
            "各媒体库概况（相册 / 影视 / 音乐）",
            vec![],
            vec![],
        ),
        c(
            "version",
            "utility",
            None,
            "打印 colanas CLI 版本与运行环境",
            vec![],
            vec![],
        ),
        c(
            "schema",
            "utility",
            None,
            "列出全部 CLI 命令、参数与说明（供 AI 自查）",
            vec![],
            vec![],
        ),
        c(
            "connect",
            "utility",
            None,
            "保存内核地址与只读令牌（--url / --token）",
            vec![a("url", Str), a("token", Str)],
            vec![],
        ),
        c(
            "status",
            "utility",
            None,
            "查看 CLI 连接状态、内核可达性与测试实例",
            vec![],
            vec![],
        ),
        c(
            "doctor",
            "utility",
            None,
            "环境自检：仓库、配置、内核连接、令牌、AI 技能安装状态",
            vec![],
            vec![],
        ),
        c(
            "install-skill",
            "utility",
            None,
            "把 colanas 技能装进检测到的 AI 工具，并生成 colanas.cmd 加入用户 PATH",
            vec![a("status", Bool), a("all", Bool), a("tools", Array)],
            vec![],
        ),
    ]
}

#[derive(Debug, Default)]
struct Parsed {
    args: Map<String, Value>,
    overrides_base: Option<String>,
    overrides_token: Option<String>,
}

fn camel(name: &str) -> String {
    let mut out = String::new();
    let mut chars = name.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '-'
            && let Some(next) = chars.peek().copied()
            && next.is_ascii_alphanumeric()
        {
            out.push(next.to_ascii_uppercase());
            chars.next();
        } else {
            out.push(ch);
        }
    }
    out
}

fn kebab(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if ch.is_ascii_uppercase() {
            out.push('-');
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

fn parse_argv(tokens: &[String], cmd: &CmdSpec) -> CliResult<Parsed> {
    let mut parsed = Parsed::default();
    let mut positional = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let tok = &tokens[i];
        if !tok.starts_with("--") || tok == "--" {
            positional.push(tok.clone());
            i += 1;
            continue;
        }
        let mut raw = tok[2..].to_string();
        let mut has_val = false;
        let mut val = String::new();
        if let Some(eq) = raw.find('=') {
            val = raw[eq + 1..].to_string();
            raw.truncate(eq);
            has_val = true;
        }
        let key = camel(&raw);
        let spec = cmd.args.iter().find(|s| s.name == key);
        let Some(spec) = spec else {
            if key == "baseUrl" || key == "token" {
                if !has_val {
                    if i + 1 >= tokens.len() {
                        return Err(CliError::usage(format!("--{raw} 缺少取值")));
                    }
                    i += 1;
                    val = tokens[i].clone();
                }
                if key == "baseUrl" {
                    parsed.overrides_base = Some(val);
                } else {
                    parsed.overrides_token = Some(val);
                }
                i += 1;
                continue;
            }
            let avail: Vec<String> = cmd
                .args
                .iter()
                .map(|s| format!("--{}", kebab(s.name)))
                .collect();
            return Err(CliError::usage(format!(
                "未知参数 --{raw}（可用：{}）",
                if avail.is_empty() {
                    "无".to_string()
                } else {
                    avail.join(" ")
                }
            )));
        };
        match spec.ty {
            ArgType::Bool => {
                let b = if has_val {
                    val == "true" || val == "1"
                } else if i + 1 < tokens.len()
                    && (tokens[i + 1] == "true" || tokens[i + 1] == "false")
                {
                    i += 1;
                    tokens[i] == "true"
                } else {
                    true
                };
                parsed.args.insert(key, Value::Bool(b));
            }
            ArgType::Str | ArgType::Int | ArgType::Array => {
                if !has_val {
                    if i + 1 >= tokens.len() {
                        return Err(CliError::usage(format!("--{raw} 缺少取值")));
                    }
                    i += 1;
                    val = tokens[i].clone();
                }
                match spec.ty {
                    ArgType::Str => {
                        parsed.args.insert(key, Value::String(val));
                    }
                    ArgType::Int => {
                        let n: f64 = val.trim().parse().map_err(|_| {
                            CliError::usage(format!("--{raw} 需要数字，收到 {val}"))
                        })?;
                        if !n.is_finite() {
                            return Err(CliError::usage(format!("--{raw} 需要数字，收到 {val}")));
                        }
                        parsed.args.insert(key, json!(n.round() as i64));
                    }
                    ArgType::Array => {
                        let arr: Vec<Value> = val
                            .split(',')
                            .map(|s| s.trim())
                            .filter(|s| !s.is_empty())
                            .map(|s| Value::String(s.to_string()))
                            .collect();
                        let mut merged = match parsed.args.get(&key) {
                            Some(Value::Array(existing)) => existing.clone(),
                            _ => Vec::new(),
                        };
                        merged.extend(arr);
                        parsed.args.insert(key, Value::Array(merged));
                    }
                    ArgType::Bool => {}
                }
            }
        }
        i += 1;
    }
    for (idx, tok) in positional.iter().enumerate() {
        let Some(key) = cmd.positional.get(idx) else {
            return Err(CliError::usage(format!(
                "多余的参数：{}",
                positional[idx..].join(" ")
            )));
        };
        parsed
            .args
            .insert((*key).to_string(), Value::String(tok.clone()));
    }
    for spec in &cmd.args {
        if spec.required {
            let missing = match parsed.args.get(spec.name) {
                None | Some(Value::Null) => true,
                Some(Value::String(s)) => s.is_empty(),
                _ => false,
            };
            if missing {
                return Err(CliError::usage(format!("缺少必填参数 {}", spec.name)));
            }
        }
    }
    Ok(parsed)
}

fn arg_str(args: &Map<String, Value>, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(String::from)
}

fn arg_int(args: &Map<String, Value>, key: &str) -> Option<i64> {
    args.get(key).and_then(Value::as_i64)
}

fn arg_bool(args: &Map<String, Value>, key: &str) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn opt_s(args: &Map<String, Value>, key: &str) -> Option<String> {
    arg_str(args, key).filter(|s| !s.is_empty())
}

fn opt_i(args: &Map<String, Value>, key: &str) -> Option<String> {
    arg_int(args, key).map(|n| n.to_string())
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|x| x != 0.0).unwrap_or(false),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

fn clean_items(res: &Value) -> Value {
    let items: Vec<Value> = if let Some(arr) = res.as_array() {
        arr.clone()
    } else {
        res.get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let mut out = Map::new();
    out.insert("count".into(), json!(items.len()));
    out.insert("items".into(), Value::Array(items));
    if let Some(v) = res.get("nextCursor")
        && truthy(v)
    {
        out.insert("nextCursor".into(), v.clone());
    }
    if let Some(v) = res.get("total")
        && !v.is_null()
    {
        out.insert("total".into(), v.clone());
    }
    if let Some(v) = res.get("tags")
        && !v.is_null()
    {
        out.insert("tags".into(), v.clone());
    }
    Value::Object(out)
}

fn require_conn(parsed: &Parsed) -> CliResult<state::Connection> {
    let conn = state::resolve_connection(
        parsed.overrides_base.as_deref(),
        parsed.overrides_token.as_deref(),
    );
    if conn.token.is_empty() {
        return Err(CliError::new(
            "NOT_CONFIGURED",
            "尚未配置只读令牌：运行 colanas connect --url <url> --token <cnt_...>，或在设置 → AI 接入里一键接入",
        ));
    }
    Ok(conn)
}

fn api(
    conn: &state::Connection,
    method: &str,
    path: &str,
    params: &[(&str, Option<String>)],
    body: Option<&Value>,
) -> CliResult<Value> {
    request_json(
        &conn.base_url,
        &conn.token,
        method,
        &format!("{path}{}", qs(params)),
        body,
        15_000,
    )
}

fn run_content(name: &str, args: &Map<String, Value>, parsed: &Parsed) -> CliResult<Value> {
    let conn = require_conn(parsed)?;
    match name {
        "files list" => {
            let path = opt_s(args, "path").unwrap_or_else(|| "/".to_string());
            let limit = arg_int(args, "limit").unwrap_or(50).to_string();
            api(
                &conn,
                "GET",
                "/api/v1/files/list",
                &[("path", Some(path)), ("limit", Some(limit))],
                None,
            )
        }
        "photo timeline" => {
            let limit = arg_int(args, "limit").unwrap_or(20).to_string();
            let res = api(
                &conn,
                "GET",
                "/api/v1/photo/timeline",
                &[
                    ("libraryId", opt_s(args, "libraryId")),
                    ("limit", Some(limit)),
                ],
                None,
            )?;
            Ok(clean_items(&res))
        }
        "photo recent" => {
            let limit = arg_int(args, "limit").unwrap_or(30).to_string();
            let res = api(
                &conn,
                "GET",
                "/api/v1/photo/timeline",
                &[("limit", Some(limit))],
                None,
            )?;
            Ok(clean_items(&res))
        }
        "photo search" => {
            let limit = arg_int(args, "limit").unwrap_or(30).to_string();
            let res = api(
                &conn,
                "GET",
                "/api/v1/photo/search",
                &[
                    ("q", opt_s(args, "q")),
                    ("from", opt_i(args, "from")),
                    ("to", opt_i(args, "to")),
                    ("libraryId", opt_s(args, "libraryId")),
                    ("limit", Some(limit)),
                ],
                None,
            )?;
            Ok(clean_items(&res))
        }
        "photo similar" => {
            let limit = arg_int(args, "limit").unwrap_or(12).to_string();
            let photo_id = arg_str(args, "photoId").unwrap_or_default();
            let res = api(
                &conn,
                "GET",
                "/api/v1/photo/similar",
                &[("id", Some(photo_id)), ("limit", Some(limit))],
                None,
            )?;
            Ok(clean_items(&res))
        }
        "photo scenes" => {
            let label = arg_str(args, "label").unwrap_or_default();
            if label.is_empty() {
                let res = api(&conn, "GET", "/api/v1/photo/scenes/summary", &[], None)?;
                let items = res
                    .get("items")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                Ok(json!({"items": items}))
            } else {
                let limit = arg_int(args, "limit").unwrap_or(30).to_string();
                let res = api(
                    &conn,
                    "GET",
                    "/api/v1/photo/scenes",
                    &[("label", Some(label)), ("limit", Some(limit))],
                    None,
                )?;
                Ok(clean_items(&res))
            }
        }
        "photo faces" => {
            let limit = arg_int(args, "limit").unwrap_or(20).to_string();
            let res = api(
                &conn,
                "GET",
                "/api/v1/photo/faces/clusters",
                &[("limit", Some(limit))],
                None,
            )?;
            Ok(clean_items(&res))
        }
        "photo stats" => api(&conn, "GET", "/api/v1/photo/stats", &[], None),
        "video list" => {
            let limit = arg_int(args, "limit").unwrap_or(20).to_string();
            api(
                &conn,
                "GET",
                "/api/v1/video/list",
                &[
                    ("q", opt_s(args, "q")),
                    ("series", opt_s(args, "series")),
                    ("limit", Some(limit)),
                ],
                None,
            )
        }
        "music list" => {
            let limit = arg_int(args, "limit").unwrap_or(20).to_string();
            api(
                &conn,
                "GET",
                "/api/v1/music/list",
                &[
                    ("q", opt_s(args, "q")),
                    ("artist", opt_s(args, "artist")),
                    ("album", opt_s(args, "album")),
                    ("limit", Some(limit)),
                ],
                None,
            )
        }
        "system monitor" => api(&conn, "GET", "/api/v1/system/monitor", &[], None),
        "libraries" => {
            let photo = api(&conn, "GET", "/api/v1/photo/libraries", &[], None)?;
            let video = api(&conn, "GET", "/api/v1/video/libraries", &[], None)?;
            let music = api(&conn, "GET", "/api/v1/music/libraries", &[], None)?;
            let items = |v: &Value| -> Vec<Value> {
                v.get("items")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
            };
            Ok(json!({
                "photo": items(&photo),
                "video": items(&video),
                "music": items(&music),
            }))
        }
        other => Err(CliError::usage(format!("未知内容命令：{other}"))),
    }
}

fn repo_root() -> String {
    let cwd = std::env::current_dir().unwrap_or_default();
    let mut cur = Some(cwd.clone());
    for _ in 0..8 {
        let Some(dir) = cur else { break };
        if dir.join("package.json").exists() || dir.join("tool").join("cli").exists() {
            return dir.to_string_lossy().to_string();
        }
        cur = dir.parent().map(|p| p.to_path_buf());
    }
    cwd.to_string_lossy().to_string()
}

fn platform_name() -> &'static str {
    if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

fn help_payload() -> Value {
    let mut groups: Map<String, Value> = Map::new();
    for spec in specs() {
        let entry = groups
            .entry(spec.group.to_string())
            .or_insert_with(|| json!([]));
        if let Some(arr) = entry.as_array_mut() {
            arr.push(json!(spec.name));
        }
    }
    json!({
        "ok": true,
        "name": "colanas",
        "cliVersion": CLI_VERSION,
        "usage": "colanas <命令> [参数...]；完整参数看 colanas schema",
        "groups": groups,
        "examples": [
            "colanas connect --url http://127.0.0.1:7789 --token cnt_xxx",
            "colanas status",
            "colanas photo search \"生日\" --limit 20",
            "colanas schema"
        ],
    })
}

fn schema_payload() -> Value {
    let commands: Vec<Value> = specs()
        .into_iter()
        .map(|s| {
            let params: Vec<&str> = s.args.iter().map(|a| a.name).collect();
            let required: Vec<&str> = s
                .args
                .iter()
                .filter(|a| a.required)
                .map(|a| a.name)
                .collect();
            let mut obj = Map::new();
            obj.insert("name".into(), json!(s.name));
            obj.insert("group".into(), json!(s.group));
            if let Some(l) = s.legacy {
                obj.insert("legacy".into(), json!(l));
            }
            obj.insert("description".into(), json!(s.description));
            obj.insert("args".into(), json!(s.positional));
            obj.insert("parameters".into(), json!(params));
            obj.insert("required".into(), json!(required));
            Value::Object(obj)
        })
        .collect();
    json!({
        "ok": true,
        "name": "colanas",
        "cliVersion": CLI_VERSION,
        "repoRoot": repo_root(),
        "count": commands.len(),
        "commands": commands,
    })
}

fn run_connect(args: &Map<String, Value>) -> CliResult<Value> {
    let cur = state::resolve_connection(None, None);
    let base_url = arg_str(args, "url")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if cur.base_url.is_empty() {
                "http://127.0.0.1:7788".to_string()
            } else {
                cur.base_url.clone()
            }
        });
    let base_url = base_url.trim_end_matches('/').to_string();
    let token = arg_str(args, "token")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| cur.token.clone());
    if token.is_empty() {
        return Err(CliError::usage(
            "缺少 --token（在设置 → AI 接入里生成只读令牌）",
        ));
    }
    let health = http_get_json(&format!("{base_url}/health"), 5000)?;
    if !(200..300).contains(&health.status) {
        return Err(CliError::new(
            "NOT_CONNECTED",
            format!("内核健康检查失败：HTTP {}", health.status),
        ));
    }
    let saved = state::write_config(&base_url, &token).map_err(|e| CliError::new("ERROR", e))?;
    let health_val = health
        .json
        .clone()
        .unwrap_or_else(|| Value::String(health.text.clone()));
    Ok(json!({
        "baseUrl": saved.base_url,
        "tokenSaved": true,
        "configPath": state::config_path().to_string_lossy(),
        "health": health_val,
        "hint": "已保存。AI 工具可以直接运行 colanas 命令。",
    }))
}

fn run_status(parsed: &Parsed) -> Value {
    let conn = state::resolve_connection(
        parsed.overrides_base.as_deref(),
        parsed.overrides_token.as_deref(),
    );
    let mut out = Map::new();
    out.insert("connected".into(), json!(false));
    out.insert("baseUrl".into(), json!(conn.base_url));
    out.insert("baseUrlSource".into(), json!(conn.base_url_source));
    out.insert("tokenConfigured".into(), json!(!conn.token.is_empty()));
    out.insert("tokenSource".into(), json!(conn.token_source));
    out.insert(
        "configPath".into(),
        json!(state::config_path().to_string_lossy()),
    );
    out.insert("cliVersion".into(), json!(CLI_VERSION));
    out.insert("repoRoot".into(), json!(repo_root()));
    out.insert("projectVersion".into(), json!(env!("CARGO_PKG_VERSION")));
    match http_get_json(&format!("{}/health", conn.base_url), 5000) {
        Ok(h) if (200..300).contains(&h.status) => {
            out.insert("connected".into(), json!(true));
            out.insert(
                "health".into(),
                h.json.unwrap_or_else(|| Value::String(h.text)),
            );
        }
        Ok(h) => {
            out.insert("healthStatus".into(), json!(h.status));
        }
        Err(e) => {
            out.insert("error".into(), json!(e.message));
        }
    }
    let removed = state::clean_stale_instances();
    out.insert("staleTestInstancesRemoved".into(), json!(removed.len()));
    let instances: Vec<Value> = state::read_instances()
        .values()
        .map(|x| {
            json!({
                "pid": x.get("pid").cloned().unwrap_or(Value::Null),
                "port": x.get("port").cloned().unwrap_or(Value::Null),
                "baseUrl": x.get("baseUrl").cloned().unwrap_or(Value::Null),
                "dataDir": x.get("dataDir").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    out.insert("testInstances".into(), Value::Array(instances));
    Value::Object(out)
}

fn run_doctor(parsed: &Parsed) -> Value {
    let conn = state::resolve_connection(
        parsed.overrides_base.as_deref(),
        parsed.overrides_token.as_deref(),
    );
    let mut checks: Vec<Value> = Vec::new();
    let mut add = |name: &str, ok: bool, detail: String| {
        checks.push(json!({"name": name, "ok": ok, "detail": detail}));
    };
    add("rust-cli", true, format!("colanas {} (Rust)", CLI_VERSION));
    add(
        "config",
        !conn.token.is_empty(),
        if !conn.token.is_empty() {
            format!("token from {}", conn.token_source)
        } else {
            format!("未配置令牌：{}", state::config_path().to_string_lossy())
        },
    );
    match http_get_json(&format!("{}/health", conn.base_url), 5000) {
        Ok(h) => add(
            "kernel",
            h.status == 200,
            format!("{} → HTTP {}", conn.base_url, h.status),
        ),
        Err(e) => add("kernel", false, e.message),
    }
    if !conn.token.is_empty() {
        match request_json(
            &conn.base_url,
            &conn.token,
            "GET",
            "/api/v1/files/list?path=/&limit=1",
            None,
            5000,
        ) {
            Ok(_) => add("token", true, "只读调用成功".to_string()),
            Err(e) => add("token", false, e.message),
        }
    } else {
        add("token", false, "未配置令牌".to_string());
    }
    match install::status() {
        Ok(st) => {
            let tools = st
                .get("tools")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let any_installed = tools
                .iter()
                .any(|t| t.get("state").and_then(Value::as_str) == Some("installed"));
            let detail = tools
                .iter()
                .map(|t| {
                    format!(
                        "{}:{}",
                        t.get("name").and_then(Value::as_str).unwrap_or(""),
                        t.get("state").and_then(Value::as_str).unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            add(
                "ai-skills",
                any_installed,
                if detail.is_empty() {
                    "未检测到 AI 工具".to_string()
                } else {
                    detail
                },
            );
            let launcher = st.get("launcher").cloned().unwrap_or(Value::Null);
            add(
                "launcher",
                launcher
                    .get("exists")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    && launcher
                        .get("inPath")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                format!(
                    "{} (inPath={})",
                    launcher.get("path").and_then(Value::as_str).unwrap_or(""),
                    launcher
                        .get("inPath")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                ),
            );
        }
        Err(e) => add("ai-skills", false, e),
    }
    let failed: Vec<Value> = checks
        .iter()
        .filter(|c| !c.get("ok").and_then(Value::as_bool).unwrap_or(false))
        .cloned()
        .collect();
    let issues: Vec<String> = failed
        .iter()
        .map(|c| {
            format!(
                "{}: {}",
                c.get("name").and_then(Value::as_str).unwrap_or(""),
                c.get("detail").and_then(Value::as_str).unwrap_or("")
            )
        })
        .collect();
    json!({
        "ok": failed.is_empty(),
        "checks": checks,
        "issues": issues,
    })
}

fn run_install_skill(args: &Map<String, Value>) -> CliResult<Value> {
    if arg_bool(args, "status") {
        return install::status().map_err(|e| CliError::new("ERROR", e));
    }
    let tools: Option<Vec<String>> = args.get("tools").and_then(Value::as_array).map(|arr| {
        arr.iter()
            .filter_map(Value::as_str)
            .map(String::from)
            .collect()
    });
    install::install(tools).map_err(|e| CliError::new("ERROR", e))
}

fn print_json(v: &Value, pretty: bool) {
    let text = if pretty {
        serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string())
    } else {
        v.to_string()
    };
    println!("{text}");
}

fn main() {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let mut pretty = false;
    let tokens: Vec<String> = raw
        .into_iter()
        .filter(|t| {
            if t == "--pretty" {
                pretty = true;
                false
            } else {
                true
            }
        })
        .collect();

    let result = (|| -> CliResult<Value> {
        if tokens.is_empty() || tokens[0] == "--help" || tokens[0] == "-h" || tokens[0] == "help" {
            return Ok(help_payload());
        }
        let list = specs();
        let mut cmd_idx = list.iter().position(|c| c.name == tokens[0]);
        let mut rest_start = 1;
        if cmd_idx.is_none() && tokens.len() >= 2 {
            let two = format!("{} {}", tokens[0], tokens[1]);
            cmd_idx = list.iter().position(|c| c.name == two);
            if cmd_idx.is_some() {
                rest_start = 2;
            }
        }
        let Some(idx) = cmd_idx else {
            let needle = tokens[0].as_str();
            let guess: Vec<&str> = list
                .iter()
                .map(|c| c.name)
                .filter(|n| n.starts_with(needle) || n.contains(needle))
                .take(8)
                .collect();
            let suffix = if guess.is_empty() {
                String::new()
            } else {
                format!("（可能想用：{}）", guess.join(" / "))
            };
            return Err(CliError::usage(format!(
                "未知命令：{}{suffix}；运行 colanas schema 查看全部命令",
                tokens[..tokens.len().min(2)].join(" ")
            )));
        };
        let cmd = &list[idx];
        let parsed = parse_argv(&tokens[rest_start..], cmd)?;
        if !matches!(cmd.name, "install-skill" | "schema" | "version") {
            let _ = install::refresh_stale_quiet();
        }
        let result = match cmd.name {
            "version" => json!({
                "name": "colanas",
                "cliVersion": CLI_VERSION,
                "version": env!("CARGO_PKG_VERSION"),
                "repoRoot": repo_root(),
                "runtime": "rust",
                "platform": platform_name(),
            }),
            "schema" => schema_payload(),
            "connect" => run_connect(&parsed.args)?,
            "status" => run_status(&parsed),
            "doctor" => run_doctor(&parsed),
            "install-skill" => run_install_skill(&parsed.args)?,
            _ => run_content(cmd.name, &parsed.args, &parsed)?,
        };
        Ok(match result {
            Value::Object(m) => {
                if !m.contains_key("ok") {
                    let mut out = Map::new();
                    out.insert("ok".into(), json!(true));
                    for (k, v) in m {
                        out.insert(k, v);
                    }
                    Value::Object(out)
                } else {
                    Value::Object(m)
                }
            }
            other => json!({"ok": true, "result": other}),
        })
    })();

    match result {
        Ok(payload) => {
            let ok = payload.get("ok").and_then(Value::as_bool).unwrap_or(true);
            print_json(&payload, pretty);
            std::process::exit(if ok { 0 } else { 1 });
        }
        Err(e) => {
            print_json(
                &json!({"ok": false, "code": e.code, "message": e.message}),
                pretty,
            );
            std::process::exit(e.exit_code());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_matches_manifest_subset() {
        let manifest: Value =
            serde_json::from_str(include_str!("../../../../contracts/cli-commands.json")).unwrap();
        let expected: Vec<&Value> = manifest["commands"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| matches!(c["group"].as_str(), Some("content" | "utility")))
            .collect();
        let actual = schema_payload();
        let got = actual["commands"].as_array().unwrap();
        assert_eq!(got.len(), expected.len());
        for (a, e) in got.iter().zip(expected.iter()) {
            assert_eq!(a["name"], e["name"]);
            assert_eq!(a["group"], e["group"]);
            assert_eq!(a["description"], e["description"]);
            assert_eq!(a["args"], e["args"]);
            assert_eq!(a["parameters"], e["parameters"]);
            assert_eq!(a["required"], e["required"]);
        }
    }

    #[test]
    fn parse_kebab_flags_and_positionals() {
        let list = specs();
        let cmd = list.iter().find(|c| c.name == "photo search").unwrap();
        let p = parse_argv(
            &[
                "--q=日落".to_string(),
                "--library-id=lib1".to_string(),
                "--limit".to_string(),
                "12".to_string(),
            ],
            cmd,
        )
        .unwrap();
        assert_eq!(p.args.get("q").and_then(Value::as_str), Some("日落"));
        assert_eq!(
            p.args.get("libraryId").and_then(Value::as_str),
            Some("lib1")
        );
        assert_eq!(p.args.get("limit").and_then(Value::as_i64), Some(12));
        let cmd = list.iter().find(|c| c.name == "photo similar").unwrap();
        let p = parse_argv(&["p1".to_string()], cmd).unwrap();
        assert_eq!(p.args.get("photoId").and_then(Value::as_str), Some("p1"));
        let err = parse_argv(&[], cmd).unwrap_err();
        assert_eq!(err.code, "USAGE");
    }
}

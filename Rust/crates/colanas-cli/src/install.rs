//! AI 接入管理（对齐 `tool/cli/ai_install.js`）：检测 AI 工具、写入 SKILL.md、生成 Rust CLI launcher、更新用户 PATH。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Map, Value, json};

use crate::state;

pub const CLI_VERSION: &str = "1.0.0";

fn exe_name() -> &'static str {
    if cfg!(windows) {
        "colanas.exe"
    } else {
        "colanas"
    }
}

fn exists(p: &Path) -> bool {
    !p.as_os_str().is_empty() && p.exists()
}

fn cli_dir_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(res) = std::env::var("COLANAS_RESOURCES_DIR")
        && !res.trim().is_empty()
    {
        out.push(Path::new(res.trim()).join("cli"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        out.push(cwd.join("tool").join("cli"));
        let mut cur = Some(cwd);
        for _ in 0..6 {
            let Some(dir) = cur else { break };
            out.push(dir.join("resources").join("cli"));
            cur = dir.parent().map(Path::to_path_buf);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = exe.parent().map(Path::to_path_buf);
        for _ in 0..6 {
            let Some(dir) = cur else { break };
            out.push(dir.join("resources").join("cli"));
            out.push(dir.join("tool").join("cli"));
            cur = dir.parent().map(Path::to_path_buf);
        }
    }
    // 开发态：cargo 测试/服务端从 target/debug 启动，SKILL.md 仍在仓库 tool/cli。
    out.push(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("tool")
            .join("cli"),
    );
    out
}

pub fn resolve_cli_dir() -> Result<PathBuf, String> {
    for d in cli_dir_candidates() {
        if d.join("SKILL.md").exists() {
            return Ok(d);
        }
    }
    Err("找不到 colanas CLI 资源（resources/cli/SKILL.md，安装包可能不完整）".to_string())
}

pub fn cli_script_path() -> Result<PathBuf, String> {
    Ok(resolve_cli_dir()?.join(exe_name()))
}

fn skill_template() -> Result<String, String> {
    let dir = resolve_cli_dir()?;
    let path = dir.join("SKILL.md");
    let text = fs::read_to_string(&path).map_err(|e| format!("读取 SKILL.md 失败：{e}"))?;
    Ok(text.replace("{{VERSION}}", CLI_VERSION))
}

fn version_of_skill(file: &Path) -> Option<String> {
    let text = fs::read_to_string(file).ok()?;
    let marker = "colanas-cli-version:";
    for line in text.lines() {
        if let Some(pos) = line.find(marker) {
            let rest = line[pos + marker.len()..].trim_start();
            let end = rest
                .find(|c: char| c.is_whitespace() || c == '>')
                .unwrap_or(rest.len());
            if end > 0 {
                return Some(rest[..end].to_string());
            }
        }
    }
    None
}

struct ToolCandidate {
    id: &'static str,
    name: &'static str,
    bases: Vec<PathBuf>,
    skills_dirs: Vec<PathBuf>,
}

fn tool_candidates() -> Vec<ToolCandidate> {
    let home = state::home_dir();
    let app_data = state::app_data();
    vec![
        ToolCandidate {
            id: "doubao",
            name: "豆包工作",
            bases: vec![home.join("DoubaoWork")],
            skills_dirs: vec![home.join("DoubaoWork").join("skills")],
        },
        ToolCandidate {
            id: "trae-cn",
            name: "Trae CN",
            bases: vec![home.join(".trae-cn"), app_data.join("Trae CN")],
            skills_dirs: vec![home.join(".trae-cn").join("skills")],
        },
        ToolCandidate {
            id: "trae",
            name: "Trae",
            bases: vec![home.join(".trae"), home.join(".trae-aicc")],
            skills_dirs: vec![
                home.join(".trae").join("skills"),
                home.join(".trae-aicc").join("skills"),
            ],
        },
        ToolCandidate {
            id: "codex",
            name: "Codex",
            bases: vec![home.join(".codex")],
            skills_dirs: vec![home.join(".codex").join("skills")],
        },
        ToolCandidate {
            id: "claude",
            name: "Claude Code",
            bases: vec![home.join(".claude")],
            skills_dirs: vec![home.join(".claude").join("skills")],
        },
        ToolCandidate {
            id: "cursor",
            name: "Cursor",
            bases: vec![home.join(".cursor")],
            skills_dirs: vec![home.join(".cursor").join("skills")],
        },
        ToolCandidate {
            id: "workbuddy",
            name: "WorkBuddy",
            bases: vec![home.join(".workbuddy")],
            skills_dirs: vec![home.join(".workbuddy").join("skills")],
        },
    ]
}

fn detect_tool(c: &ToolCandidate) -> Value {
    let detected = c.bases.iter().any(|b| exists(b));
    let skill_dir = c
        .skills_dirs
        .iter()
        .find(|d| exists(d))
        .cloned()
        .or_else(|| {
            if detected {
                c.skills_dirs.first().cloned()
            } else {
                None
            }
        })
        .unwrap_or_default();
    let skill_path = if skill_dir.as_os_str().is_empty() {
        PathBuf::new()
    } else {
        skill_dir.join("colanas").join("SKILL.md")
    };
    let state_str = if !detected {
        "tool_missing"
    } else if !exists(&skill_path) {
        "missing"
    } else if version_of_skill(&skill_path).as_deref() == Some(CLI_VERSION) {
        "installed"
    } else {
        "outdated"
    };
    let found_version = if state_str == "installed" || state_str == "outdated" {
        version_of_skill(&skill_path)
            .map(Value::String)
            .unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    json!({
        "id": c.id,
        "name": c.name,
        "detected": detected,
        "skillsDir": skill_dir.to_string_lossy(),
        "skillPath": skill_path.to_string_lossy(),
        "state": state_str,
        "foundVersion": found_version,
    })
}

fn detect_tools() -> Vec<Value> {
    tool_candidates().iter().map(detect_tool).collect()
}

fn summary_of(tools: &[Value]) -> Value {
    let pick = |want: &str| -> Vec<String> {
        tools
            .iter()
            .filter(|t| t.get("state").and_then(Value::as_str) == Some(want))
            .filter_map(|t| t.get("id").and_then(Value::as_str).map(String::from))
            .collect()
    };
    json!({
        "installed": pick("installed"),
        "outdated": pick("outdated"),
        "missing": pick("missing"),
        "toolMissing": pick("tool_missing"),
    })
}

fn ps_command(script: &str) -> Option<String> {
    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn read_user_path() -> (String, &'static str) {
    if !cfg!(windows) {
        return (std::env::var("PATH").unwrap_or_default(), "env");
    }
    if let Some(v) = ps_command("[Environment]::GetEnvironmentVariable('Path','User')") {
        return (v, "registry");
    }
    (std::env::var("PATH").unwrap_or_default(), "env")
}

fn write_user_path(value: &str) -> bool {
    if !cfg!(windows) {
        return false;
    }
    let esc = value.replace('\'', "''");
    let script = format!("[Environment]::SetEnvironmentVariable('Path','{esc}','User')");
    ps_command(&script).is_some()
}

fn norm_path(s: &str) -> String {
    s.trim_end_matches(['\\', '/']).to_lowercase()
}

fn path_has(dir: &Path) -> bool {
    let (value, _) = read_user_path();
    let proc_path = std::env::var("PATH").unwrap_or_default();
    let want = norm_path(&dir.to_string_lossy());
    format!("{value};{proc_path}")
        .split(';')
        .map(norm_path)
        .filter(|s| !s.is_empty())
        .any(|s| s == want)
}

fn launcher_status() -> Value {
    let lp = state::launcher_path();
    let bin = state::bin_dir();
    json!({
        "path": lp.to_string_lossy(),
        "exists": exists(&lp),
        "inPath": path_has(&bin),
        "binDir": bin.to_string_lossy(),
    })
}

pub fn status() -> Result<Value, String> {
    state::clean_stale_instances();
    let tools = detect_tools();
    let summary = summary_of(&tools);
    Ok(json!({
        "ok": true,
        "cliVersion": CLI_VERSION,
        "tools": tools,
        "summary": summary,
        "launcher": launcher_status(),
        "manifestPath": state::skill_manifest_path().to_string_lossy(),
    }))
}

fn write_launcher() -> Result<PathBuf, String> {
    let lp = state::launcher_path();
    if let Some(parent) = lp.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建 launcher 目录失败：{e}"))?;
    }
    let exe = std::env::current_exe()
        .ok()
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case(exe_name()))
                .unwrap_or(false)
        })
        .or_else(|| cli_script_path().ok())
        .ok_or_else(|| "找不到 colanas.exe".to_string())?;
    if cfg!(windows) {
        let text = format!(
            "@echo off\r\nsetlocal\r\n\"{}\" %*\r\nexit /b %ERRORLEVEL%\r\n",
            exe.to_string_lossy()
        );
        fs::write(&lp, text).map_err(|e| format!("写 launcher 失败：{e}"))?;
    } else {
        let text = format!("#!/bin/sh\nexec \"{}\" \"$@\"\n", exe.to_string_lossy());
        fs::write(&lp, text).map_err(|e| format!("写 launcher 失败：{e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&lp, fs::Permissions::from_mode(0o755));
        }
    }
    Ok(lp)
}

fn ensure_path() -> Value {
    if std::env::var("COLANAS_CLI_NO_PATH").as_deref() == Ok("1") {
        return json!({"unchanged": true, "pathUpdated": false, "skipped": true});
    }
    let dir = state::bin_dir();
    if path_has(&dir) {
        return json!({"unchanged": true, "pathUpdated": false});
    }
    let (value, source) = read_user_path();
    let mut parts: Vec<String> = value
        .split(';')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let want = norm_path(&dir.to_string_lossy());
    if !parts.iter().any(|s| norm_path(s) == want) {
        parts.push(dir.to_string_lossy().to_string());
    }
    let ok = write_user_path(&parts.join(";"));
    json!({"unchanged": false, "pathUpdated": ok, "source": source})
}

pub fn install(tools_filter: Option<Vec<String>>) -> Result<Value, String> {
    let template = skill_template()?;
    let only: Option<std::collections::HashSet<String>> =
        tools_filter.map(|v| v.into_iter().collect());
    let tools = detect_tools();
    let mut installed: Vec<Value> = Vec::new();
    let mut skipped: Vec<Value> = Vec::new();
    for tool in &tools {
        let id = tool.get("id").and_then(Value::as_str).unwrap_or("");
        if let Some(set) = &only
            && !set.contains(id)
        {
            continue;
        }
        let detected = tool
            .get("detected")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !detected {
            skipped.push(json!({"id": id, "reason": "tool_missing"}));
            continue;
        }
        let skill_path = PathBuf::from(tool.get("skillPath").and_then(Value::as_str).unwrap_or(""));
        if skill_path.as_os_str().is_empty() {
            continue;
        }
        if let Some(parent) = skill_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建技能目录失败：{e}"))?;
        }
        fs::write(&skill_path, &template).map_err(|e| format!("写入技能失败：{e}"))?;
        installed.push(json!({
            "id": id,
            "name": tool.get("name").cloned().unwrap_or(Value::Null),
            "skillPath": skill_path.to_string_lossy(),
        }));
    }
    let lp = write_launcher()?;
    let p = ensure_path();
    let after = detect_tools();
    let manifest_installed: Vec<Value> = after
        .iter()
        .filter(|t| {
            t.get("detected").and_then(Value::as_bool).unwrap_or(false)
                && !t
                    .get("skillPath")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .is_empty()
                && Path::new(t.get("skillPath").and_then(Value::as_str).unwrap_or("")).exists()
        })
        .map(|t| {
            json!({
                "id": t.get("id").cloned().unwrap_or(Value::Null),
                "skillPath": t.get("skillPath").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    let manifest = json!({
        "cliVersion": CLI_VERSION,
        "updatedAt": state::iso_now(),
        "launcher": lp.to_string_lossy(),
        "installed": manifest_installed,
    });
    state::write_skill_manifest(&manifest)?;
    let st = status()?;
    let installed_ids: Vec<&str> = installed
        .iter()
        .filter_map(|v| v.get("id").and_then(Value::as_str))
        .collect();
    Ok(json!({
        "ok": true,
        "installed": installed_ids,
        "skipped": skipped,
        "launcher": st.get("launcher").cloned().unwrap_or(Value::Null),
        "launcherWritten": lp.to_string_lossy(),
        "pathUpdated": p.get("pathUpdated").and_then(Value::as_bool).unwrap_or(false),
        "pathUnchanged": p.get("unchanged").and_then(Value::as_bool).unwrap_or(false),
        "cliVersion": CLI_VERSION,
        "tools": st.get("tools").cloned().unwrap_or(Value::Null),
        "summary": st.get("summary").cloned().unwrap_or(Value::Null),
        "manifestPath": st.get("manifestPath").cloned().unwrap_or(Value::Null),
        "hint": "重新打开或新开 AI 工具会话后，直接说「用 colanas 看下 ColaNasOs」即可；旧 MCP 连接器可以删除。",
    }))
}

/// 版本升级后自动刷新过期技能（只处理安装清单里登记过的路径）。
pub fn refresh_stale_quiet() -> bool {
    let Some(manifest) = state::read_skill_manifest() else {
        return false;
    };
    if manifest.get("cliVersion").and_then(Value::as_str) == Some(CLI_VERSION) {
        return false;
    }
    let Ok(template) = skill_template() else {
        return false;
    };
    let mut changed = 0;
    if let Some(items) = manifest.get("installed").and_then(Value::as_array) {
        for item in items {
            let Some(path) = item.get("skillPath").and_then(Value::as_str) else {
                continue;
            };
            let p = Path::new(path);
            if !exists(p) || version_of_skill(p).as_deref() != Some(CLI_VERSION) {
                if let Some(parent) = p.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                if fs::write(p, &template).is_ok() {
                    changed += 1;
                }
            }
        }
    }
    if let Some(obj) = manifest.as_object() {
        let mut next: Map<String, Value> = obj.clone();
        next.insert("cliVersion".into(), json!(CLI_VERSION));
        next.insert("updatedAt".into(), json!(state::iso_now()));
        let _ = state::write_skill_manifest(&Value::Object(next));
    }
    changed > 0
}

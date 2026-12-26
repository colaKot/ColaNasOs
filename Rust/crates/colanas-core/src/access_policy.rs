//! 子账号「应用级 + 路径级」双层授权（逐行对齐 `kernel/access-policy.ts`）。
//!
//! - 应用级：`apps` 未配置（None）= 不限制；配置了数组 = 只允许数组内 appKey
//! - 路径级：`effective_path_rules` —— 没配目录 = 一个目录都不授权；全权账号（`*` / ownerAdmin）未配置过才不限制
//! - 未登记前缀一律放行
//! - 存储：`config` 表键 `accessPolicy.<uid>`

use serde_json::Value;

use crate::auth::TokenPayload;
use crate::config::ConfigStore;
use crate::json_util::js_string;

pub const POLICY_KEY_PREFIX: &str = "accessPolicy.";

/// appKey → API 前缀（**照抄 TS 表**，与 `contracts/apps.json` 的 id 不是同一套命名）
pub const APP_API_PREFIXES: &[(&str, &[&str])] = &[
    ("files", &["/api/v1/files"]),
    ("photo", &["/api/v1/photo"]),
    ("video", &["/api/v1/video", "/api/v1/player"]),
    ("discover", &["/api/v1/discover"]),
    ("music", &["/api/v1/music"]),
    ("book", &["/api/v1/book"]),
    ("notes", &["/api/v1/notes"]),
    ("netdisk", &["/api/v1/mount"]),
    ("sync", &["/api/v1/sync"]),
    ("share", &["/api/v1/share"]),
    ("backup", &["/api/v1/safety"]),
    ("ai", &["/api/v1/photo/ai"]),
    ("monitor", &["/api/v1/system"]),
    (
        "settings",
        &["/api/v1/accounts", "/api/v1/security", "/api/v1/tasks"],
    ),
];

pub const PUBLIC_API_PREFIXES: &[&str] = &[
    "/health",
    "/ready",
    "/openapi.json",
    "/api/v1/auth",
    "/api/v1/share/info",
    "/api/v1/share/download",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PathAction {
    View,
    Download,
    Update,
    Delete,
    Upload,
}

impl PathAction {
    pub const ALL: [PathAction; 5] = [
        PathAction::View,
        PathAction::Download,
        PathAction::Update,
        PathAction::Delete,
        PathAction::Upload,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            PathAction::View => "view",
            PathAction::Download => "download",
            PathAction::Update => "update",
            PathAction::Delete => "delete",
            PathAction::Upload => "upload",
        }
    }

    pub fn parse(s: &str) -> Option<PathAction> {
        PathAction::ALL.into_iter().find(|a| a.as_str() == s)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PathRule {
    /// 归一后的相对路径（`/` 表示全部）
    pub path: String,
    pub actions: Vec<PathAction>,
}

impl PathRule {
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "path": self.path,
            "actions": self.actions.iter().map(|a| a.as_str()).collect::<Vec<_>>(),
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AccessPolicy {
    pub apps: Option<Vec<String>>,
    pub paths: Vec<PathRule>,
}

/// 旧数据的 ro/rw → 动作集合（ro 只读浏览+下载，rw 全放行）
fn legacy_actions(access: Option<&str>) -> Vec<PathAction> {
    if access == Some("rw") {
        PathAction::ALL.to_vec()
    } else {
        vec![PathAction::View, PathAction::Download]
    }
}

/// 一条规则实际生效的动作（顺序固定）
pub fn actions_of_rule(actions: Option<&Vec<PathAction>>, access: Option<&str>) -> Vec<PathAction> {
    if let Some(list) = actions {
        let picked: Vec<PathAction> = PathAction::ALL
            .into_iter()
            .filter(|a| list.contains(a))
            .collect();
        if !picked.is_empty() {
            return picked;
        }
    }
    legacy_actions(access)
}

fn normalize_path(value: &str) -> Result<String, String> {
    let raw = value.trim().replace('\\', "/");
    let unc = raw.starts_with("//");
    let parts: Vec<&str> = raw
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    if parts.contains(&"..") {
        return Err("path escapes root".to_string());
    }
    if parts.is_empty() {
        return Ok("/".to_string());
    }
    if unc {
        Ok(format!("//{}", parts.join("/")))
    } else {
        Ok(format!("/{}", parts.join("/")))
    }
}

/// 规则归一 + 校验；非法路径返回 Err（不做静默降级）
pub fn normalize_path_rule(
    path: &str,
    actions: Option<&Vec<PathAction>>,
    access: Option<&str>,
) -> Result<PathRule, String> {
    Ok(PathRule {
        path: normalize_path(path)?,
        actions: actions_of_rule(actions, access),
    })
}

/// 规则路径 / 请求路径统一折算成可比较的绝对路径（小写、正斜杠、无尾斜杠）。
pub fn access_path_of(input: &str, root: &str) -> String {
    let raw = input.trim().replace('\\', "/");
    let base = root
        .trim()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_lowercase();
    if raw.is_empty() {
        return base;
    }
    if raw.starts_with("//") {
        let parts: Vec<&str> = raw
            .split('/')
            .filter(|p| !p.is_empty() && *p != ".")
            .collect();
        return if parts.is_empty() {
            "//".to_string()
        } else {
            format!("//{}", parts.join("/")).to_lowercase()
        };
    }
    let bare = raw.trim_start_matches('/').trim_end_matches('/');
    let bytes = bare.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return bare.to_lowercase();
    }
    if bare.is_empty() {
        return base;
    }
    format!("{base}/{bare}")
        .trim_end_matches('/')
        .to_lowercase()
}

/// `readPolicy(config, uid)`
pub fn read_policy(config: &ConfigStore, uid: &str) -> Result<AccessPolicy, String> {
    let key = format!("{POLICY_KEY_PREFIX}{uid}");
    let Some(raw) = config.get(&key) else {
        return Ok(AccessPolicy::default());
    };
    let obj = raw.as_object();
    let apps: Option<Vec<String>> = obj
        .and_then(|o| o.get("apps"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty());
    let mut paths = Vec::new();
    if let Some(arr) = obj.and_then(|o| o.get("paths")).and_then(|v| v.as_array()) {
        for p in arr {
            let Some(p_obj) = p.as_object() else { continue };
            let Some(path_str) = p_obj.get("path").and_then(|v| v.as_str()) else {
                continue;
            };
            let actions: Option<Vec<PathAction>> =
                p_obj.get("actions").and_then(|v| v.as_array()).map(|arr| {
                    arr.iter()
                        .filter_map(|a| a.as_str().and_then(PathAction::parse))
                        .collect()
                });
            let access = p_obj.get("access").and_then(|v| v.as_str());
            paths.push(normalize_path_rule(path_str, actions.as_ref(), access)?);
        }
    }
    Ok(AccessPolicy { apps, paths })
}

/// 实际生效的路径规则：`None` = 不限制；`Some(vec![])` = 一个目录都不给。
pub fn effective_path_rules(policy: &AccessPolicy, full_access: bool) -> Option<Vec<PathRule>> {
    if !policy.paths.is_empty() {
        return Some(policy.paths.clone());
    }
    if full_access { None } else { Some(Vec::new()) }
}

/// 请求主体是否全权（scopes 含 `*`，或访问令牌的签发账号全权 ownerAdmin）
pub fn is_full_access(payload: &TokenPayload) -> bool {
    payload.scopes.iter().any(|s| s == "*") || payload.owner_admin == Some(true)
}

fn matches_prefix(url_path: &str, prefix: &str) -> bool {
    if url_path == prefix {
        return true;
    }
    if prefix.ends_with('/') {
        url_path.starts_with(prefix)
    } else {
        url_path.starts_with(&format!("{prefix}/"))
    }
}

/// 请求路径命中的 appKey 集合（多前缀重叠返回全部，命中任一即通过）
pub fn app_keys_for_path(url_path: &str) -> Vec<&'static str> {
    if PUBLIC_API_PREFIXES
        .iter()
        .any(|p| matches_prefix(url_path, p))
    {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for (app_key, prefixes) in APP_API_PREFIXES {
        if prefixes.iter().any(|p| matches_prefix(url_path, p)) {
            hits.push(*app_key);
        }
    }
    hits
}

#[derive(Debug, Clone)]
pub struct AppAccessDecision {
    pub ok: bool,
    pub app_key: Option<String>,
}

pub fn check_app_access(allowed_apps: Option<&Vec<String>>, url_path: &str) -> AppAccessDecision {
    let Some(allowed) = allowed_apps else {
        return AppAccessDecision {
            ok: true,
            app_key: None,
        };
    };
    if allowed.is_empty() {
        return AppAccessDecision {
            ok: true,
            app_key: None,
        };
    }
    let hits = app_keys_for_path(url_path);
    if hits.is_empty() {
        return AppAccessDecision {
            ok: true,
            app_key: None,
        };
    }
    let hit = hits
        .iter()
        .find(|k| allowed.iter().any(|a| a == *k))
        .map(|k| k.to_string())
        .unwrap_or_else(|| hits[0].to_string());
    AppAccessDecision {
        ok: hits.iter().any(|k| allowed.iter().any(|a| a == k)),
        app_key: Some(hit),
    }
}

#[derive(Debug, Clone)]
pub struct PathAccessDecision {
    pub ok: bool,
    pub rule: Option<String>,
}

/// 路径 ACL 判定（`rules` 三态：None 不限制 / Some([]) 全拒 / Some(non-empty) 最深前缀匹配）
pub fn check_path_access(
    rules: Option<&Vec<PathRule>>,
    need: &str,
    request_path: &str,
    root: &str,
) -> PathAccessDecision {
    let Some(rules) = rules else {
        return PathAccessDecision {
            ok: true,
            rule: None,
        };
    };
    if rules.is_empty() {
        return PathAccessDecision {
            ok: false,
            rule: None,
        };
    }
    let action = match need {
        "read" => PathAction::View,
        "write" => PathAction::Update,
        other => PathAction::parse(other).unwrap_or(PathAction::View),
    };
    let raw_path = request_path.trim();
    if raw_path.split(['\\', '/']).any(|seg| seg == "..") {
        return PathAccessDecision {
            ok: false,
            rule: None,
        };
    }
    let root_anchor = raw_path.is_empty() || raw_path == "/" || raw_path == "." || raw_path == "./";
    if action == PathAction::View && root_anchor {
        return PathAccessDecision {
            ok: true,
            rule: None,
        };
    }
    let target = access_path_of(raw_path, root);

    let mut deepest: Option<&PathRule> = None;
    let mut deepest_len: i64 = -1;
    let mut ancestor: Option<&PathRule> = None;
    for rule in rules {
        let rule_path = if rule.path == "/" {
            "/".to_string()
        } else {
            access_path_of(&rule.path, root)
        };
        let covers = rule_path == "/"
            || target == rule_path
            || (!rule_path.is_empty() && target.starts_with(&format!("{rule_path}/")));
        if covers {
            let len = if rule_path == "/" {
                0
            } else {
                rule_path.chars().count() as i64
            };
            if len > deepest_len {
                deepest = Some(rule);
                deepest_len = len;
            }
            continue;
        }
        if action == PathAction::View
            && rule.actions.contains(&PathAction::View)
            && rule_path != "/"
            && rule_path.starts_with(&format!("{target}/"))
        {
            ancestor = Some(rule);
        }
    }
    if let Some(d) = deepest {
        return PathAccessDecision {
            ok: d.actions.contains(&action),
            rule: Some(d.path.clone()),
        };
    }
    if let Some(a) = ancestor {
        return PathAccessDecision {
            ok: true,
            rule: Some(a.path.clone()),
        };
    }
    PathAccessDecision {
        ok: false,
        rule: None,
    }
}

/// 收集请求里所有需要过 ACL 的路径；`target` 单独返回（移动/复制目标目录用）。
pub fn request_paths_of(
    query: Option<&Value>,
    body: Option<&Value>,
) -> (Vec<String>, Option<String>) {
    let mut out: Vec<String> = Vec::new();
    if let Some(p) = query.and_then(|q| q.get("path")).and_then(|v| v.as_str())
        && !p.trim().is_empty()
    {
        out.push(p.to_string());
    }
    if let Some(b) = body {
        if let Some(p) = b.get("path").and_then(|v| v.as_str())
            && !p.trim().is_empty()
        {
            out.push(p.to_string());
        }
        if let Some(arr) = b.get("paths").and_then(|v| v.as_array()) {
            for p in arr {
                if let Some(s) = p.as_str()
                    && !s.trim().is_empty()
                {
                    out.push(s.to_string());
                }
            }
        }
    }
    let target = body
        .and_then(|b| {
            b.get("to")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    b.get("target")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.trim().is_empty())
                })
        })
        .map(|s| s.to_string());
    let mut dedup: Vec<String> = Vec::new();
    for p in out {
        if !dedup.contains(&p) {
            dedup.push(p);
        }
    }
    (dedup, target)
}

/// `filesRoot()`：`COLANAS_FILES_ROOT`（trim 非空）否则用户目录
pub fn files_root() -> String {
    if let Ok(env) = std::env::var("COLANAS_FILES_ROOT")
        && !env.trim().is_empty()
    {
        return std::path::absolute(env.trim())
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or(env);
    }
    std::env::var("USERPROFILE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("HOME").ok().filter(|s| !s.trim().is_empty()))
        .unwrap_or_else(|| js_string(Some(&Value::Null)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_prefix_table_matches_plan() {
        assert_eq!(APP_API_PREFIXES.len(), 14);
        assert_eq!(PUBLIC_API_PREFIXES.len(), 6);
        // 命中重叠前缀返回全部
        let hits = app_keys_for_path("/api/v1/photo/ai/scan");
        assert_eq!(hits, vec!["photo", "ai"]);
        // 公开前缀不拦截
        assert!(app_keys_for_path("/api/v1/auth/login").is_empty());
        // 未登记前缀放行
        let d = check_app_access(Some(&vec!["files".to_string()]), "/api/v1/something");
        assert!(d.ok);
    }

    #[test]
    fn path_access_default_deny_and_deepest_rule() {
        let rule_media = PathRule {
            path: "/media".into(),
            actions: vec![PathAction::View, PathAction::Download],
        };
        let rule_media_sub = PathRule {
            path: "/media/sub".into(),
            actions: vec![PathAction::View],
        };
        let rules = Some(vec![rule_media.clone(), rule_media_sub]);

        // 全权 + 无规则 → 不限制
        assert!(check_path_access(None, "delete", "/any", "C:/root").ok);
        // 普通账号 + 无规则 → 全拒（空规则先于 rootAnchor 判断，与 TS 一致）
        assert!(!check_path_access(Some(&vec![]), "view", "/x", "C:/root").ok);
        assert!(!check_path_access(Some(&vec![]), "view", "/", "C:/root").ok);
        // 有规则时虚拟根只读浏览放行
        let rule_media = PathRule {
            path: "/media".into(),
            actions: vec![PathAction::View, PathAction::Download],
        };
        assert!(check_path_access(Some(&vec![rule_media.clone()]), "view", "/", "C:/root").ok);
        // 最深规则覆盖
        let d = check_path_access(rules.as_ref(), "download", "/media/sub/a.jpg", "C:/root");
        assert!(!d.ok);
        assert_eq!(d.rule.as_deref(), Some("/media/sub"));
        let d = check_path_access(rules.as_ref(), "download", "/media/a.jpg", "C:/root");
        assert!(d.ok);
        // 祖先目录只读浏览放行
        let d = check_path_access(rules.as_ref(), "view", "/media", "C:/root");
        assert!(d.ok);
        // 绝对路径盘符折算
        let d = check_path_access(rules.as_ref(), "view", "C:/root/media/a.jpg", "C:/root");
        assert!(d.ok);
        // 越界写法直接拒绝
        assert!(!check_path_access(rules.as_ref(), "view", "/media/../secret", "C:/root").ok);
    }

    #[test]
    fn request_paths_collects_query_body_target() {
        let q = serde_json::json!({"path": "/a"});
        let b = serde_json::json!({"path": "/b", "paths": ["/c", "/a", ""], "to": "/dest"});
        let (paths, target) = request_paths_of(Some(&q), Some(&b));
        assert_eq!(paths, vec!["/a", "/b", "/c"]);
        assert_eq!(target.as_deref(), Some("/dest"));
    }
}

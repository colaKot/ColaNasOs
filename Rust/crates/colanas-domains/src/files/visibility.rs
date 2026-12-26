//! 「这个账号能看到哪些目录」的统一判定（逐语义对齐 `src/modules/files/visibility.ts`）。

use colanas_core::access_policy::{
    POLICY_KEY_PREFIX, PathRule, access_path_of, is_full_access, read_policy,
};
use colanas_core::auth::TokenPayload;
use colanas_core::config::ConfigStore;

use super::fs_root::files_root;

#[derive(Debug, Clone)]
pub struct Visibility {
    pub unrestricted: bool,
    pub rules: Vec<PathRule>,
    /// 归一后的绝对路径前缀（小写、无尾斜杠）
    pub prefixes: Vec<String>,
}

impl Visibility {
    pub fn unrestricted() -> Self {
        Visibility {
            unrestricted: true,
            rules: Vec::new(),
            prefixes: Vec::new(),
        }
    }
}

fn posix(input: &str) -> String {
    input.trim().replace('\\', "/")
}

/// 规则路径 / 库源路径 / 条目路径统一成绝对形式
pub fn absolute_path_of(input: &str) -> String {
    access_path_of(input, &files_root())
}

/// `visibilityOf(config, user)`
pub fn visibility_of(config: &ConfigStore, payload: &TokenPayload) -> Visibility {
    if is_full_access(payload) {
        return Visibility {
            unrestricted: true,
            rules: Vec::new(),
            prefixes: Vec::new(),
        };
    }
    let uid = payload.sub.clone();
    let policy = read_policy(config, &uid).unwrap_or_default();
    let rules = policy.paths;
    if rules.iter().any(|r| r.path == "/") {
        return Visibility {
            unrestricted: true,
            rules,
            prefixes: Vec::new(),
        };
    }
    if rules.is_empty() {
        // 区分「从没配过规则」（scope-only / 旧数据 → 不限制）与「显式保存空规则」（全拒）
        let explicit = config.get(&format!("{POLICY_KEY_PREFIX}{uid}"));
        if explicit.is_none() {
            return Visibility {
                unrestricted: true,
                rules: Vec::new(),
                prefixes: Vec::new(),
            };
        }
        return Visibility {
            unrestricted: false,
            rules: Vec::new(),
            prefixes: Vec::new(),
        };
    }
    let prefixes = rules.iter().map(|r| absolute_path_of(&r.path)).collect();
    Visibility {
        unrestricted: false,
        rules,
        prefixes,
    }
}

/// 一条数据（库源 / 条目 / 文件）是否落在授权目录内
pub fn path_visible(v: &Visibility, candidate: &str) -> bool {
    if v.unrestricted {
        return true;
    }
    if v.rules.is_empty() {
        return false;
    }
    if v.rules.iter().any(|r| r.path == "/") {
        return true;
    }
    let abs = absolute_path_of(candidate);
    v.prefixes
        .iter()
        .any(|p| abs == *p || abs.starts_with(&format!("{p}/")))
}

/// 目录选择器用：授权目录本身、子目录，以及通往它的祖先目录
pub fn dir_visible(v: &Visibility, candidate: &str) -> bool {
    if v.unrestricted {
        return true;
    }
    if v.rules.is_empty() {
        return false;
    }
    if v.rules.iter().any(|r| r.path == "/") {
        return true;
    }
    let abs = absolute_path_of(candidate);
    v.prefixes.iter().any(|p| {
        abs == *p || abs.starts_with(&format!("{p}/")) || p.starts_with(&format!("{abs}/"))
    })
}

/// SQL LIKE 前缀（原样 + 去前导斜杠 + 绝对形态 + 相对 filesRoot 形态），供其它域列表过滤用
pub fn like_prefixes(v: &Visibility) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let root = posix(&files_root()).trim_end_matches('/').to_lowercase();
    let mut push = |s: String| {
        if !out.contains(&s) {
            out.push(s);
        }
    };
    for r in &v.rules {
        let raw = posix(&r.path);
        if !raw.is_empty() && raw != "/" {
            push(raw.clone());
        }
        let bare = raw.trim_start_matches('/').to_string();
        if !bare.is_empty() {
            push(bare);
        }
        let abs = absolute_path_of(&r.path)
            .trim_start_matches('/')
            .to_string();
        if !abs.is_empty() {
            push(abs.clone());
        }
        if abs.to_lowercase().starts_with(&format!("{root}/")) {
            push(abs[root.len() + 1..].to_string());
        }
    }
    out
}

/// 当前 payload 的可见性（`user` 来自 JWT/访问令牌）
pub fn visibility_for(config: &ConfigStore, payload: &TokenPayload) -> Visibility {
    visibility_of(config, payload)
}

//! 媒体库目录遍历与 `.colanasignore` 规则（对齐 TS `files/walk.ts` + `files/ignore.ts`）。
//!
//! - 跳过系统垃圾目录 / 文件（`@eaDir`、`#recycle`、`Thumbs.db` 等），与文件监控同一份规则；
//! - 读取库根 `.colanasignore`（兼容 `.libignore`），最后一条命中优先、`!` 反选；
//! - 不跟随符号链接，深度上限 32；返回相对遍历根的 POSIX 路径与元数据。

use std::path::{Path, PathBuf};

const IGNORED_DIR_NAMES: &[&str] = &[
    "@eadir",
    "#recycle",
    ".trash",
    "$recycle.bin",
    "system volume information",
    ".git",
    "node_modules",
    "sample",
    ".colanas_ai",
];
const IGNORED_FILE_NAMES: &[&str] = &[".ds_store", "thumbs.db", "desktop.ini", "ehthumbs.db"];
pub(crate) const MAX_WALK_DEPTH: usize = 32;

pub(crate) fn is_ignored_dir_name(name: &str) -> bool {
    IGNORED_DIR_NAMES.contains(&name.to_ascii_lowercase().as_str())
}

pub(crate) fn is_ignored_file_name(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    IGNORED_FILE_NAMES.contains(&l.as_str())
        || l.starts_with("~$")
        || l.ends_with(".part")
        || l.ends_with(".tmp")
        || l.ends_with(".crdownload")
}

#[derive(Clone, Debug)]
enum IgnoreTok {
    Lit(char),
    AnyChar,
    Star,
    AnyAll,
    AnyDirs,
}

#[derive(Clone, Debug)]
pub(crate) struct IgnorePattern {
    tokens: Vec<IgnoreTok>,
    anchored: bool,
    dir_only: bool,
    negate: bool,
}

fn lower_chars(s: &str) -> Vec<char> {
    s.chars().flat_map(|c| c.to_lowercase()).collect()
}

fn compile_ignore_line(raw: &str) -> Option<IgnorePattern> {
    let mut p = raw.trim();
    if p.is_empty() || p.starts_with('#') {
        return None;
    }
    let mut negate = false;
    if let Some(rest) = p.strip_prefix('!') {
        negate = true;
        p = rest.trim();
        if p.is_empty() {
            return None;
        }
    }
    p = p.trim_end();
    let mut anchored = false;
    if let Some(rest) = p.strip_prefix('/') {
        anchored = true;
        p = rest;
    }
    let mut dir_only = false;
    if p.ends_with('/') {
        dir_only = true;
        p = p.trim_end_matches('/');
    }
    if p.is_empty() {
        return None;
    }
    anchored = anchored || p.contains('/');
    let chars = lower_chars(p);
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '*' {
            if chars.get(i + 1) == Some(&'*') {
                if chars.get(i + 2) == Some(&'/') {
                    tokens.push(IgnoreTok::AnyDirs);
                    i += 3;
                } else {
                    tokens.push(IgnoreTok::AnyAll);
                    i += 2;
                }
            } else {
                tokens.push(IgnoreTok::Star);
                i += 1;
            }
        } else if c == '?' {
            tokens.push(IgnoreTok::AnyChar);
            i += 1;
        } else {
            tokens.push(IgnoreTok::Lit(c));
            i += 1;
        }
    }
    Some(IgnorePattern {
        tokens,
        anchored,
        dir_only,
        negate,
    })
}

pub(crate) fn parse_ignore_text(text: &str) -> Vec<IgnorePattern> {
    let mut out = Vec::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some(p) = compile_ignore_line(line) {
            out.push(p);
        }
    }
    out
}

pub(crate) fn load_ignore_patterns(root: &Path) -> Vec<IgnorePattern> {
    for name in [".colanasignore", ".libignore"] {
        let p = root.join(name);
        let Ok(md) = std::fs::metadata(&p) else {
            continue;
        };
        if !md.is_file() {
            continue;
        }
        let Ok(bytes) = std::fs::read(&p) else {
            return Vec::new();
        };
        let text = String::from_utf8_lossy(&bytes);
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        return parse_ignore_text(text);
    }
    Vec::new()
}

fn glob_match(tokens: &[IgnoreTok], text: &[char]) -> bool {
    fn go(
        tokens: &[IgnoreTok],
        text: &[char],
        ti: usize,
        si: usize,
        memo: &mut Vec<Vec<u8>>,
    ) -> bool {
        let cached = memo[ti][si];
        if cached != 0 {
            return cached == 2;
        }
        let res = if ti == tokens.len() {
            si == text.len()
        } else {
            match &tokens[ti] {
                IgnoreTok::Lit(c) => {
                    si < text.len() && text[si] == *c && go(tokens, text, ti + 1, si + 1, memo)
                }
                IgnoreTok::AnyChar => {
                    si < text.len() && text[si] != '/' && go(tokens, text, ti + 1, si + 1, memo)
                }
                IgnoreTok::Star => {
                    let mut k = si;
                    loop {
                        if go(tokens, text, ti + 1, k, memo) {
                            break true;
                        }
                        if k >= text.len() || text[k] == '/' {
                            break false;
                        }
                        k += 1;
                    }
                }
                IgnoreTok::AnyAll => {
                    let mut k = si;
                    loop {
                        if go(tokens, text, ti + 1, k, memo) {
                            break true;
                        }
                        if k >= text.len() {
                            break false;
                        }
                        k += 1;
                    }
                }
                IgnoreTok::AnyDirs => {
                    if go(tokens, text, ti + 1, si, memo) {
                        true
                    } else {
                        let mut k = si + 1;
                        let mut ok = false;
                        while k <= text.len() {
                            if text[k - 1] == '/' && go(tokens, text, ti + 1, k, memo) {
                                ok = true;
                                break;
                            }
                            k += 1;
                        }
                        ok
                    }
                }
            }
        };
        memo[ti][si] = if res { 2 } else { 1 };
        res
    }
    let mut memo = vec![vec![0u8; text.len() + 1]; tokens.len() + 1];
    go(tokens, text, 0, 0, &mut memo)
}

fn ignore_matches_self(r: &IgnorePattern, text: &[char]) -> bool {
    if r.anchored {
        return glob_match(&r.tokens, text);
    }
    if glob_match(&r.tokens, text) {
        return true;
    }
    for i in 1..text.len() {
        if text[i - 1] == '/' && glob_match(&r.tokens, &text[i..]) {
            return true;
        }
    }
    false
}

fn ignore_matches_desc(r: &IgnorePattern, text: &[char]) -> bool {
    for i in 1..text.len() {
        if text[i] == '/' && ignore_matches_self(r, &text[..i]) {
            return true;
        }
    }
    false
}

pub(crate) fn ignored_by(patterns: &[IgnorePattern], rel: &str, is_dir: bool) -> bool {
    if patterns.is_empty() {
        return false;
    }
    let norm = rel.replace('\\', "/");
    let norm = norm.trim_start_matches('/');
    let text = lower_chars(norm);
    for r in patterns.iter().rev() {
        if ignore_matches_desc(r, &text) {
            return !r.negate;
        }
        if ignore_matches_self(r, &text) && (!r.dir_only || is_dir) {
            return !r.negate;
        }
    }
    false
}

#[derive(Debug, Clone)]
pub(crate) struct WalkEntry {
    /// 相对遍历根（`walk_root`）的 POSIX 路径
    pub rel: String,
    pub abs: PathBuf,
    pub size: u64,
    pub mtime: i64,
}

fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

struct WalkCtx<'a> {
    root_rel: &'a str,
    patterns: &'a [IgnorePattern],
    limit: Option<usize>,
    accept: &'a dyn Fn(&str) -> bool,
}

fn walk_into(dir: &Path, rel_dir: &str, depth: usize, ctx: &WalkCtx<'_>, out: &mut Vec<WalkEntry>) {
    if ctx.limit.is_some_and(|l| out.len() >= l) {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        if ctx.limit.is_some_and(|l| out.len() >= l) {
            break;
        }
        let Ok(ft) = e.file_type() else {
            continue;
        };
        // 不跟随符号链接（Node Dirent 对 symlink 的 isDirectory/isFile 均为 false）
        if !ft.is_dir() && !ft.is_file() {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_string();
        let rel = if rel_dir.is_empty() {
            name.clone()
        } else {
            format!("{rel_dir}/{name}")
        };
        let ignore_rel = if ctx.root_rel.is_empty() {
            rel.clone()
        } else {
            format!("{}/{rel}", ctx.root_rel)
        };
        if ft.is_dir() {
            if is_ignored_dir_name(&name) || ignored_by(ctx.patterns, &ignore_rel, true) {
                continue;
            }
            if depth < MAX_WALK_DEPTH {
                walk_into(&e.path(), &rel, depth + 1, ctx, out);
            }
        } else if ft.is_file() {
            if is_ignored_file_name(&name)
                || !(ctx.accept)(&name)
                || ignored_by(ctx.patterns, &ignore_rel, false)
            {
                continue;
            }
            let Ok(md) = std::fs::metadata(e.path()) else {
                continue;
            };
            out.push(WalkEntry {
                rel,
                abs: e.path(),
                size: md.len(),
                mtime: mtime_ms(&md),
            });
        }
    }
}

/// 按名字排序 DFS 遍历媒体库目录。
///
/// `walk_root` 是实际遍历起点（整库或增量子目录）；`root_rel` 是 `walk_root` 相对媒体库根的
/// POSIX 前缀，用于让 `.colanasignore` 的锚定/相对路径规则在子目录增量扫描时仍按库根匹配。
pub(crate) fn walk_sorted_files(
    walk_root: &Path,
    root_rel: &str,
    patterns: &[IgnorePattern],
    limit: Option<usize>,
    accept: impl Fn(&str) -> bool,
) -> Vec<WalkEntry> {
    let mut out = Vec::new();
    let ctx = WalkCtx {
        root_rel: root_rel.trim_matches('/'),
        patterns,
        limit,
        accept: &accept,
    };
    walk_into(walk_root, "", 0, &ctx, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let p = std::env::temp_dir().join(format!(
            "colanas-files-walk-{tag}-{}-{n}",
            std::process::id()
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn ignore_rules_and_system_dirs() {
        let dir = temp_dir("ignore");
        fs::create_dir_all(dir.join("keep")).unwrap();
        fs::create_dir_all(dir.join("skip")).unwrap();
        fs::create_dir_all(dir.join("sample")).unwrap();
        fs::create_dir_all(dir.join("node_modules")).unwrap();
        fs::write(dir.join("keep/a.jpg"), b"a").unwrap();
        fs::write(dir.join("skip/b.jpg"), b"b").unwrap();
        fs::write(dir.join("sample/c.jpg"), b"c").unwrap();
        fs::write(dir.join("node_modules/d.jpg"), b"d").unwrap();
        fs::write(dir.join("Thumbs.db"), b"x").unwrap();
        fs::write(
            dir.join(".colanasignore"),
            "# comment\r\nskip/\r\n*.tmp\r\n",
        )
        .unwrap();
        let pats = load_ignore_patterns(&dir);
        let got = walk_sorted_files(&dir, "", &pats, Some(100), |n| {
            n.ends_with(".jpg") || n.ends_with(".db")
        });
        let rels: Vec<&str> = got.iter().map(|e| e.rel.as_str()).collect();
        assert_eq!(rels, vec!["keep/a.jpg"]);

        // 子目录增量扫描：root_rel 让 `skip/` 这类库根锚定规则仍生效
        let pats_root = load_ignore_patterns(&dir);
        let sub = walk_sorted_files(&dir.join("skip"), "skip", &pats_root, Some(100), |n| {
            n.ends_with(".jpg")
        });
        assert!(sub.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn root_rel_anchoring_and_limit() {
        let dir = temp_dir("anchor");
        fs::create_dir_all(dir.join("sub/keep")).unwrap();
        fs::create_dir_all(dir.join("sub/skip")).unwrap();
        fs::write(dir.join("sub/keep/a.mp3"), b"a").unwrap();
        fs::write(dir.join("sub/skip/b.mp3"), b"b").unwrap();
        fs::write(dir.join("sub/c.mp3"), b"c").unwrap();
        let pats = parse_ignore_text("/sub/keep/\nsub/skip/\n");
        let got = walk_sorted_files(&dir.join("sub"), "sub", &pats, Some(10), |n| {
            n.ends_with(".mp3")
        });
        let rels: Vec<&str> = got.iter().map(|e| e.rel.as_str()).collect();
        assert_eq!(rels, vec!["c.mp3"]);
        let one = walk_sorted_files(&dir.join("sub"), "sub", &pats, Some(0), |n| {
            n.ends_with(".mp3")
        });
        assert!(one.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}

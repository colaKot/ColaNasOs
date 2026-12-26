//! 文件根路径解析（逐语义对齐 `src/modules/files/fs-root.ts`）。
//!
//! 所有路径运算都是**词法级**的（不解析符号链接），对应 Node 的 `path.resolve` / `path.relative`。

use std::path::{Component, Path, PathBuf};
use std::sync::{LazyLock, RwLock};

use colanas_core::error::ApiError;

static EXTRA_ROOTS: LazyLock<RwLock<Vec<String>>> = LazyLock::new(|| RwLock::new(Vec::new()));

/// 登记额外可读根（相册来源目录 / 影视库绝对来源根）；与 TS registerExtraRoot 一致按 resolve 后绝对路径去重。
pub fn register_extra_root(dir: &str) {
    let t = dir.trim();
    if t.is_empty() {
        return;
    }
    let abs = resolve_abs(&absolute_input(t))
        .to_string_lossy()
        .to_string();
    if abs.is_empty() {
        return;
    }
    let key = abs.to_lowercase();
    let mut g = EXTRA_ROOTS.write().unwrap_or_else(|e| e.into_inner());
    if !g.iter().any(|x| x.to_lowercase() == key) {
        g.push(abs);
    }
}

pub fn clear_extra_roots() {
    EXTRA_ROOTS
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

pub fn extra_root_list() -> Vec<String> {
    EXTRA_ROOTS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// 允许访问的根（`COLANAS_FILES_ROOT` 非空，否则用户目录）——与 ACL 判定共用同一来源
pub fn files_root() -> String {
    colanas_core::access_policy::files_root()
}

pub fn http_error(status: u16, message: &str) -> ApiError {
    ApiError::http(status, message)
}

/// 词法归一化绝对路径（等价 `path.resolve` 的 `..` / `.` 清理）
pub fn lexical_clean(input: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in input.components() {
        match c {
            Component::Prefix(_) | Component::RootDir => out.push(c.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(s) => out.push(s),
        }
    }
    out
}

/// 是否 Windows 绝对路径 / UNC（照抄 `isAbsoluteInput`：`\\host\x`、`//host/x`、`D:/x`、`/D:/x`、`D:`）
pub fn is_absolute_input(input: Option<&str>) -> bool {
    let Some(input) = input else { return false };
    let t = input.trim();
    if t.is_empty() {
        return false;
    }
    if t.starts_with("\\\\") && !t[2..].starts_with('\\') {
        return true;
    }
    if t.starts_with("//") && !t[2..].starts_with('/') {
        return true;
    }
    let v = t.trim_start_matches(['/', '\\']);
    let b = v.as_bytes();
    b.len() >= 2
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b.len() == 2 || b[2] == b'/' || b[2] == b'\\')
}

/// 把请求里的绝对路径还原成系统路径（照抄 `absoluteInput`）；相对路径原样返回
pub fn absolute_input(input: &str) -> String {
    let t = input.trim();
    if t.starts_with("\\\\") && !t[2..].starts_with('\\') {
        return t.to_string();
    }
    if t.starts_with("//") && !t[2..].starts_with('/') {
        return t.replace('/', "\\");
    }
    let v = t.trim_start_matches(['/', '\\']);
    let b = v.as_bytes();
    if b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return format!("{v}\\");
    }
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'/' || b[2] == b'\\')
    {
        return v.to_string();
    }
    input.to_string()
}

/// 等价 Node `path.resolve(input)`（绝对路径清理；相对路径拼 cwd）
pub fn resolve_abs(input: &str) -> PathBuf {
    let p = Path::new(input);
    if p.is_absolute() || input.starts_with("\\\\") || input.starts_with("//") {
        return lexical_clean(p);
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    lexical_clean(&cwd.join(p))
}

/// 等价 Node `path.relative(base, target)`（Windows 下大小写不敏感；不同盘符返回绝对路径）
pub fn relative_between(base: &Path, target: &Path) -> PathBuf {
    let b: Vec<Component> = base.components().collect();
    let t: Vec<Component> = target.components().collect();
    let eq = |x: &Component, y: &Component| -> bool {
        if cfg!(windows) {
            x.as_os_str().to_string_lossy().to_lowercase()
                == y.as_os_str().to_string_lossy().to_lowercase()
        } else {
            x == y
        }
    };
    if cfg!(windows)
        && let (Some(Component::Prefix(p1)), Some(Component::Prefix(p2))) = (b.first(), t.first())
        && p1.as_os_str().to_string_lossy().to_lowercase()
            != p2.as_os_str().to_string_lossy().to_lowercase()
    {
        return target.to_path_buf();
    }
    let mut i = 0;
    while i < b.len() && i < t.len() && eq(&b[i], &t[i]) {
        i += 1;
    }
    let mut out = PathBuf::new();
    for _ in i..b.len() {
        out.push("..");
    }
    for c in &t[i..] {
        out.push(c.as_os_str());
    }
    out
}

fn is_escape(back: &Path) -> bool {
    let s = back.to_string_lossy();
    s.starts_with("..") || back.is_absolute()
}

/// 把请求路径解析到 root 内，越界返回 403（`resolveInRoot`）
pub fn resolve_in_root(root: &str, input: Option<&str>) -> Result<String, ApiError> {
    let raw_owned = match input {
        Some(s) if !s.is_empty() => s.trim().to_string(),
        _ => ".".to_string(),
    };
    let raw = if raw_owned.is_empty() {
        ".".to_string()
    } else {
        raw_owned
    };
    if is_absolute_input(Some(&raw)) {
        return Err(http_error(403, "path outside allowed root"));
    }
    let rel = raw.trim_start_matches(['/', '\\']);
    let root_path = lexical_clean(Path::new(root));
    let target = lexical_clean(&root_path.join(rel));
    let back = relative_between(&root_path, &target);
    if is_escape(&back) {
        return Err(http_error(403, "path outside allowed root"));
    }
    Ok(target.to_string_lossy().to_string())
}

/// 解析并返回 POSIX 风格相对路径（`relativeInRoot`）
pub fn relative_in_root(root: &str, input: Option<&str>) -> Result<(String, String), ApiError> {
    let abs = resolve_in_root(root, input)?;
    let rel = relative_between(&lexical_clean(Path::new(root)), Path::new(&abs));
    let rel_posix = to_posix(&rel.to_string_lossy());
    if rel_posix.is_empty() || rel_posix == "." {
        return Err(http_error(400, "path must point to a file"));
    }
    Ok((abs, rel_posix))
}

/// 上传目标解析（`resolveWriteTarget`）：绝对路径直通，相对路径按 files 根
pub fn resolve_write_target(input: Option<&str>) -> Result<(String, String), ApiError> {
    let raw = input.unwrap_or("").trim();
    if is_absolute_input(Some(raw)) {
        let abs = resolve_abs(&absolute_input(raw));
        let abs_s = abs.to_string_lossy().to_string();
        let rel = to_posix(&abs_s);
        return Ok((abs_s, rel));
    }
    relative_in_root(&files_root(), Some(raw))
}

/// 写路径解析（`resolveWritePath`）：绝对路径直通，相对路径按 files 根
pub fn resolve_write_path(root: &str, input: Option<&str>) -> Result<String, ApiError> {
    let raw = input.unwrap_or("").trim();
    if raw.is_empty() {
        return Err(http_error(400, "path required"));
    }
    if is_absolute_input(Some(raw)) {
        return Ok(resolve_abs(&absolute_input(raw))
            .to_string_lossy()
            .to_string());
    }
    resolve_in_root(root, Some(raw))
}

/// 媒体路径解析（`resolveAnyPath`）：先按 filesRoot，失败后尝试已登记的额外可读根；越界仍抛 403。
pub fn resolve_any_path(root: &str, input: Option<&str>) -> Result<String, ApiError> {
    match resolve_in_root(root, input) {
        Ok(v) => Ok(v),
        Err(err) => {
            let Some(raw) = input.filter(|s| !s.is_empty()) else {
                return Err(err);
            };
            let abs = resolve_abs(&absolute_input(raw))
                .to_string_lossy()
                .to_string();
            for base in extra_root_list() {
                let back = relative_between(Path::new(&base), Path::new(&abs));
                if !is_escape(&back) {
                    return Ok(abs);
                }
            }
            Err(err)
        }
    }
}

const INTERNAL_SUBDIRS: [&str; 2] = ["tmp", "sync-versions"];

/// 数据目录内部目录（临时上传区 / 同步版本库）禁止写（`assertNotInternal`）
pub fn assert_not_internal(data_dir: Option<&str>, target: &str) -> Result<(), ApiError> {
    let base = data_dir.unwrap_or("").trim();
    if base.is_empty() {
        return Ok(());
    }
    let base_abs = lexical_clean(Path::new(base));
    let abs = lexical_clean(Path::new(target));
    for name in INTERNAL_SUBDIRS {
        let guard = base_abs.join(name);
        let rel = relative_between(&guard, &abs);
        if !is_escape(&rel) {
            return Err(http_error(400, "refuse to operate on the data directory"));
        }
    }
    Ok(())
}

/// Windows 反斜杠路径 → POSIX 风格（`toPosix`）
pub fn to_posix(abs: &str) -> String {
    abs.replace('\\', "/")
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct BrowsableRoot {
    pub path: String,
    pub label: String,
    pub kind: &'static str,
}

/// 本机盘符探测（C~Z，`existsSync('X:\\')`；非 Windows 返回 `/`）
pub fn list_drives() -> Vec<BrowsableRoot> {
    if !cfg!(windows) {
        return vec![BrowsableRoot {
            path: "/".into(),
            label: "/".into(),
            kind: "drive",
        }];
    }
    let mut out = Vec::new();
    for code in b'C'..=b'Z' {
        let letter = code as char;
        let probe = format!("{letter}:\\");
        if std::fs::metadata(&probe).is_ok() {
            out.push(BrowsableRoot {
                path: format!("{letter}:/"),
                label: format!("{letter}:"),
                kind: "drive",
            });
        }
    }
    out
}

/// 可浏览的根：盘符 + 文件根 +（将来）已登记来源根
pub fn list_browsable_roots() -> Vec<BrowsableRoot> {
    let mut out = list_drives();
    let mut seen: Vec<String> = out.iter().map(|r| r.path.to_lowercase()).collect();
    let push =
        |out: &mut Vec<BrowsableRoot>, seen: &mut Vec<String>, abs: &str, kind: &'static str| {
            let posix = to_posix(abs);
            let key = posix.to_lowercase();
            if seen.iter().any(|x| x == &key) {
                return;
            }
            seen.push(key);
            let label = posix.trim_end_matches('/').to_string();
            out.push(BrowsableRoot {
                path: posix,
                label,
                kind,
            });
        };
    let home = files_root();
    push(&mut out, &mut seen, &home, "home");
    for dir in extra_root_list() {
        push(&mut out, &mut seen, &dir, "share");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_input_rules() {
        assert!(is_absolute_input(Some("D:/Photos")));
        assert!(is_absolute_input(Some("/D:/Photos")));
        assert!(is_absolute_input(Some("D:")));
        assert!(is_absolute_input(Some("\\\\host\\share\\x")));
        assert!(is_absolute_input(Some("//host/share")));
        assert!(!is_absolute_input(Some("sub/dir")));
        assert!(!is_absolute_input(Some("../x")));
        assert_eq!(absolute_input("//host/share/x"), "\\\\host\\share\\x");
        assert_eq!(absolute_input("/D:"), "D:\\");
        assert_eq!(absolute_input("D:/a"), "D:/a");
    }

    #[test]
    fn root_escape_rejected() {
        let e = resolve_in_root("C:/root", Some("../etc")).unwrap_err();
        assert_eq!(e.status, 403);
        assert_eq!(e.message, "path outside allowed root");
        let e = resolve_in_root("C:/root", Some("D:/x")).unwrap_err();
        assert_eq!(e.status, 403);
        let p = resolve_in_root("C:/root", Some("a/b")).unwrap();
        assert_eq!(p, "C:\\root\\a\\b");
        let (abs, rel) = relative_in_root("C:/root", Some("sub/x.txt")).unwrap();
        assert_eq!(abs, "C:\\root\\sub\\x.txt");
        assert_eq!(rel, "sub/x.txt");
        let e = relative_in_root("C:/root", Some("")).unwrap_err();
        assert_eq!(e.message, "path must point to a file");
    }

    #[test]
    fn extra_root_allowlist_cases() {
        clear_extra_roots();
        register_extra_root("D:/VideoLib");
        let abs = resolve_any_path("C:/files", Some("D:/VideoLib/sub/a.mkv")).unwrap();
        assert_eq!(
            abs,
            resolve_abs(&absolute_input("D:/VideoLib/sub/a.mkv"))
                .to_string_lossy()
                .to_string()
        );
        assert!(resolve_any_path("C:/files", Some("D:/Other/a.mkv")).is_err());
        let roots = list_browsable_roots();
        assert!(
            roots
                .iter()
                .any(|r| r.kind == "share" && r.path.to_lowercase().starts_with("d:/"))
        );
        clear_extra_roots();
        assert!(resolve_any_path("C:/files", Some("D:/VideoLib/sub/a.mkv")).is_err());
        assert!(!list_browsable_roots().iter().any(|r| r.kind == "share"));
    }
}

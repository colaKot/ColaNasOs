//! 视频条目的侧车文件（字幕 / NFO / 海报 / 剧照 / 缩略图）
//! （迁移自 `src/modules/video/sidecars.ts` 中删除流程需要的部分）。

use std::collections::HashSet;
use std::path::Path;

use crate::files::fs_root::{files_root, is_absolute_input, resolve_any_path};

const SIDE_EXT: [&str; 12] = [
    ".nfo", ".srt", ".ass", ".ssa", ".vtt", ".jpg", ".jpeg", ".png", ".webp", ".gif", ".bmp",
    ".avif",
];

#[derive(Clone, Debug, Default)]
pub struct ArtRefRow {
    pub id: String,
    pub library_id: String,
    pub rel_path: String,
    pub nfo_poster: Option<String>,
    pub nfo_fanart: Option<String>,
    pub nfo_thumb: Option<String>,
}

pub fn js_basename(input: &str) -> String {
    let s = input.replace('\\', "/");
    let b = s.as_bytes();
    // Node path.win32.basename 把开头盘符 `C:` 当作根前缀：`C:`/`C:/` 返回空串，`C:foo` 返回 foo
    let s2 = if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        &s[2..]
    } else {
        &s[..]
    };
    let t = s2.trim_end_matches('/');
    t.rsplit('/').next().unwrap_or("").to_string()
}

/// Node `path.extname`：最后一个点不在首字符时，从该点起（含点）作为扩展名。
/// 特例：基名为 `..` 时 Node 返回空串（首字符点 + 末尾点构成其 preDotState 特判）。
pub fn js_extname(name: &str) -> String {
    let base = js_basename(name);
    if base == ".." {
        return String::new();
    }
    match base.rfind('.') {
        Some(i) if i > 0 => base[i..].to_string(),
        _ => String::new(),
    }
}

pub fn js_stem(name: &str) -> String {
    let base = js_basename(name);
    let ext = js_extname(&base);
    if ext.is_empty() {
        base
    } else {
        base[..base.len() - ext.len()].to_string()
    }
}

/// Windows 路径大小写不敏感；保护集合统一用小写斜杠绝对路径比较。
/// 对齐 TS `path.resolve(p).replace('\\','/').toLowerCase()`：相对路径基于当前目录
/// 绝对化，并做 `.` / `..` / 重复斜杠的词法归一（不解析符号链接）。
pub fn norm_abs(p: &str) -> String {
    use std::path::{Component, PathBuf};
    let raw = Path::new(p);
    let abs: PathBuf = std::path::absolute(raw).unwrap_or_else(|_| raw.to_path_buf());
    let mut prefix = String::new();
    let mut parts: Vec<String> = Vec::new();
    for comp in abs.components() {
        match comp {
            Component::Prefix(pf) => {
                prefix = pf
                    .as_os_str()
                    .to_string_lossy()
                    .replace('\\', "/")
                    .to_lowercase();
            }
            Component::RootDir => {
                if !prefix.ends_with('/') {
                    prefix.push('/');
                }
            }
            Component::CurDir => {}
            Component::ParentDir => {
                // 绝对路径 rooted：.. 弹出一层普通目录，到根则忽略（同 path.resolve）
                let _ = parts.pop();
            }
            Component::Normal(seg) => parts.push(seg.to_string_lossy().to_lowercase()),
        }
    }
    let body = parts.join("/");
    if prefix.is_empty() {
        body
    } else if prefix == "/" {
        format!("/{body}")
    } else if body.is_empty() {
        prefix
    } else {
        format!("{prefix}{body}")
    }
}

/// NFO 里登记的图片可能是相对 filesRoot / 绝对路径 / 远端 URL。
pub fn resolve_art_ref(ref_: Option<&str>) -> Option<String> {
    let raw = ref_.unwrap_or("").trim();
    if raw.is_empty()
        || raw.to_lowercase().starts_with("http://")
        || raw.to_lowercase().starts_with("https://")
    {
        return None;
    }
    if is_absolute_input(Some(raw)) {
        return if Path::new(raw).exists() {
            Some(raw.to_string())
        } else {
            None
        };
    }
    resolve_any_path(&files_root(), Some(raw)).ok()
}

pub(crate) fn find_nfo_file(abs: &str) -> Option<String> {
    let p = Path::new(abs);
    let dir = p.parent()?;
    let stem = js_stem(abs);
    for name in [
        format!("{stem}.nfo"),
        "movie.nfo".to_string(),
        "tvshow.nfo".to_string(),
    ] {
        let cand = dir.join(&name);
        if cand.exists() {
            return Some(cand.to_string_lossy().to_string());
        }
    }
    None
}

/// 同目录下与视频同名的侧车（不递归）+ NFO 显式登记的图片 + 找到的 NFO 文件。
pub fn sidecars_of(row: &ArtRefRow) -> Vec<String> {
    let Ok(abs) = resolve_any_path(&files_root(), Some(&row.rel_path)) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |p: String| {
        if seen.insert(p.clone()) {
            out.push(p);
        }
    };
    let p = Path::new(&abs);
    if let Some(dir) = p.parent() {
        let stem = js_stem(&abs);
        if let Ok(rd) = std::fs::read_dir(dir) {
            for ent in rd.flatten() {
                let name = ent.file_name().to_string_lossy().to_string();
                let ext = js_extname(&name).to_lowercase();
                if !SIDE_EXT.contains(&ext.as_str()) {
                    continue;
                }
                let base = js_stem(&name);
                if base == stem
                    || base.starts_with(&format!("{stem}."))
                    || base.starts_with(&format!("{stem}-"))
                {
                    push(dir.join(&name).to_string_lossy().to_string());
                }
            }
        }
    }
    for r in [&row.nfo_poster, &row.nfo_fanart, &row.nfo_thumb] {
        if let Some(x) = resolve_art_ref(r.as_deref()) {
            push(x);
        }
    }
    if let Some(nfo) = find_nfo_file(&abs) {
        push(nfo);
    }
    if let Some(i) = out.iter().position(|x| *x == abs) {
        out.remove(i);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_path_helpers() {
        assert_eq!(js_basename("dir/a.b.mkv"), "a.b.mkv");
        assert_eq!(js_basename("C:"), "");
        assert_eq!(js_basename("C:/"), "");
        assert_eq!(js_basename("C:\\"), "");
        assert_eq!(js_basename("C:foo"), "foo");
        assert_eq!(js_basename("C:dir\\foo.txt"), "foo.txt");
        assert_eq!(js_extname("C:foo.txt"), ".txt");
        assert_eq!(js_extname("a.b.mkv"), ".mkv");
        assert_eq!(js_extname(".hidden"), "");
        assert_eq!(js_extname(".."), "");
        assert_eq!(js_extname("..."), ".");
        assert_eq!(js_stem(".."), "..");
        assert_eq!(js_stem("a.b.mkv"), "a.b");
        assert_eq!(norm_abs("C:\\Foo\\Bar"), "c:/foo/bar");
        if cfg!(windows) {
            assert_eq!(norm_abs("C:\\Foo\\Bar\\..\\Baz\\."), "c:/foo/baz");
            assert_eq!(norm_abs("C:/foo//bar/"), "c:/foo/bar");
            assert_eq!(norm_abs("C:\\"), "c:/");
            assert_eq!(norm_abs("\\\\Server\\Share\\A\\..\\B"), "//server/share/b");
            let cwd = std::path::absolute(".")
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
                .to_lowercase();
            assert_eq!(
                norm_abs("foo\\bar"),
                format!("{}/foo/bar", cwd.trim_end_matches('/'))
            );
        }
    }
}

//! 图片库 / 混合库文件夹范围与排序表达式（迁移自 `src/modules/video/image-scope.ts`）。

use rusqlite::types::Value;

use crate::video::sources::{LibraryRow, SourceRow, sql_i64, sql_text};

pub const LIB_TYPES: [&str; 6] = ["movie", "jp_movie", "tv", "short_tv", "image", "mixed"];

pub fn normalize_lib_type(input: Option<&str>) -> String {
    let text = input.unwrap_or("").trim().to_lowercase();
    if LIB_TYPES.contains(&text.as_str()) {
        text
    } else {
        "movie".to_string()
    }
}

/// `media-type.ts#libTypeOf`：jp_movie=1 优先于 lib_type
pub fn lib_type_of(lib: &LibraryRow) -> String {
    if lib.jp_movie == Some(1) {
        return "jp_movie".to_string();
    }
    normalize_lib_type(lib.lib_type.as_deref())
}

/// 按 `jp_movie` 优先 + `lib_type` 白名单归一计算库类型
pub fn lib_type_of_fields(jp_movie: Option<i64>, lib_type: Option<&str>) -> String {
    if jp_movie == Some(1) {
        "jp_movie".to_string()
    } else {
        normalize_lib_type(lib_type)
    }
}

fn fold_slashes(input: &str) -> String {
    input.replace('\\', "/")
}

/// `normalizeRelPath`：反斜杠转正斜杠、剥首尾斜杠、禁止 `.` / `..` 段、保留 UNC 前导 `//`
pub fn normalize_rel_path(input: Option<&str>) -> Result<String, &'static str> {
    let raw = fold_slashes(input.unwrap_or(""));
    let unc = raw.starts_with("//");
    let rel = raw.trim_matches('/');
    if rel.is_empty() {
        return Ok(String::new());
    }
    for seg in rel.split('/') {
        if seg == ".." || seg == "." {
            return Err("invalid folder path");
        }
    }
    Ok(if unc {
        format!("//{rel}")
    } else {
        rel.to_string()
    })
}

pub fn roots_of(sources: &[SourceRow]) -> Vec<String> {
    sources
        .iter()
        .map(|s| {
            s.root_path
                .replace('\\', "/")
                .trim_end_matches('/')
                .to_string()
        })
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn root_of(folder_path: &str, roots: &[String]) -> Option<String> {
    let p = fold_slashes(folder_path);
    if p.is_empty() {
        return None;
    }
    for root in roots {
        if p == *root || p.starts_with(&format!("{root}/")) {
            return Some(root.clone());
        }
    }
    None
}

/// 校验 folderPath 必须落在某个来源根内；`Err(())` 表示 403 folder outside library
pub fn require_root(folder_path: &str, roots: &[String]) -> Result<Option<String>, &'static str> {
    if folder_path.is_empty() {
        return Ok(None);
    }
    match root_of(folder_path, roots) {
        Some(r) => Ok(Some(r)),
        None => Err("folder outside library"),
    }
}

fn dir_expr(alias: &str) -> String {
    format!("{alias}.dir_path")
}

fn dir_slash_expr(alias: &str) -> String {
    format!("replace({alias}.dir_path, '\\', '/')")
}

/// 面包屑：来源根 → 当前目录逐级路径
pub fn folder_segments(folder_path: &str, root: Option<&str>) -> Vec<(String, String)> {
    let full = fold_slashes(folder_path);
    let Some(root) = root else {
        return Vec::new();
    };
    if full.is_empty() || root.is_empty() {
        return Vec::new();
    }
    let rel = full
        .strip_prefix(root)
        .unwrap_or("")
        .trim_start_matches('/');
    if rel.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut acc = root.to_string();
    for seg in rel.split('/').filter(|s| !s.is_empty()) {
        acc = format!("{acc}/{seg}");
        out.push((seg.to_string(), acc.clone()));
    }
    out
}

/// 上一级目录；根目录或越界返回 None
pub fn parent_folder_of(folder_path: &str, root: Option<&str>) -> Option<String> {
    let full = fold_slashes(folder_path);
    let root = root?;
    if full.is_empty() || root.is_empty() || full == root {
        return None;
    }
    let trimmed = full.trim_end_matches('/');
    let idx = trimmed.rfind('/')?;
    let parent = &trimmed[..idx];
    if !parent.is_empty() && parent.len() >= root.len() {
        Some(parent.to_string())
    } else {
        None
    }
}

/// `scopeCond`
pub fn scope_cond(
    alias: &str,
    folder_path: &str,
    folder_mode: &str,
    roots: &[String],
) -> (String, Vec<Value>) {
    if folder_mode != "exact" && folder_mode != "subtree" {
        return ("1 = 1".to_string(), Vec::new());
    }
    let p = folder_path;
    if !p.is_empty() {
        let prefix = format!("{p}/");
        let dir = if p.starts_with("//") {
            dir_slash_expr(alias)
        } else {
            dir_expr(alias)
        };
        if folder_mode == "exact" {
            return (format!("{dir} = ?"), vec![sql_text(&prefix)]);
        }
        return (
            format!("substr({dir}, 1, ?) = ?"),
            vec![
                sql_i64(prefix.encode_utf16().count() as i64),
                sql_text(&prefix),
            ],
        );
    }
    if folder_mode == "subtree" {
        return ("1 = 1".to_string(), Vec::new());
    }
    let mut parts: Vec<String> = Vec::new();
    let mut params: Vec<Value> = Vec::new();
    for r in roots {
        let dir = if r.starts_with("//") {
            dir_slash_expr(alias)
        } else {
            dir_expr(alias)
        };
        parts.push(format!("{dir} = ?"));
        params.push(sql_text(&format!("{r}/")));
    }
    if parts.is_empty() {
        ("1 = 0".to_string(), Vec::new())
    } else {
        (format!("({})", parts.join(" or ")), params)
    }
}

/// `hideSameNameImageCond`：混合库里与影片同名的图片不再单独出现
pub fn hide_same_name_image_cond(alias: &str) -> String {
    format!(
        "not exists (
           select 1 from video_items v
            where v.library_id = {alias}.library_id
              and v.dir_path = {alias}.dir_path
              and lower(replace(replace(v.title, ' ', ''), '_', ''))
                = lower(replace(replace({alias}.title, ' ', ''), '_', ''))
         )"
    )
}

/// `letterCond`
pub fn letter_cond(alias: &str, letter: &str) -> (String, Vec<Value>) {
    let l = letter.trim().to_uppercase();
    if l.is_empty() {
        return ("1 = 1".to_string(), Vec::new());
    }
    let first = format!(
        "case when upper(substr({alias}.title, 1, 1)) between 'A' and 'Z' \
         then upper(substr({alias}.title, 1, 1)) else '#' end"
    );
    (format!("{first} = ?"), vec![sql_text(&l)])
}

pub fn natural_name_expr(alias: &str) -> String {
    format!("coalesce({alias}.natural_name, lower({alias}.title))")
}

/// `imageSortExpr`
pub fn image_sort_expr(alias: &str, by: &str) -> String {
    match by {
        "createTime" => format!("{alias}.created_at"),
        "takenTime" => format!("coalesce({alias}.taken_at, 0)"),
        "viewTime" => format!("coalesce({alias}.view_at, 0)"),
        _ => natural_name_expr(alias),
    }
}

/// `videoMediaSortExpr`：返回 (表达式, 参数)
pub fn video_media_sort_expr(alias: &str, by: &str, owner: &str) -> (String, Vec<Value>) {
    match by {
        "createTime" | "takenTime" => (format!("{alias}.created_at"), Vec::new()),
        "viewTime" => (
            format!(
                "coalesce((select max(p.updated_at) from video_progress p
                           where p.item_id = {alias}.id and p.owner_id = ?), 0)"
            ),
            vec![sql_text(owner)],
        ),
        _ => (
            format!("lower(coalesce(nullif({alias}.nfo_name, ''), {alias}.title))"),
            Vec::new(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_rel_path_unc_and_dots() {
        assert_eq!(normalize_rel_path(None), Ok(String::new()));
        assert_eq!(
            normalize_rel_path(Some("/movies/a/")),
            Ok("movies/a".into())
        );
        assert_eq!(
            normalize_rel_path(Some("\\\\nas\\share\\a\\")),
            Ok("//nas/share/a".into())
        );
        assert!(normalize_rel_path(Some("movies/../a")).is_err());
        assert!(normalize_rel_path(Some("movies/./a")).is_err());
    }

    #[test]
    fn folder_segments_and_parent() {
        let segs = folder_segments("mix/sub/deep", Some("mix"));
        assert_eq!(
            segs,
            vec![
                ("sub".to_string(), "mix/sub".to_string()),
                ("deep".to_string(), "mix/sub/deep".to_string())
            ]
        );
        assert_eq!(
            parent_folder_of("mix/sub", Some("mix")).as_deref(),
            Some("mix")
        );
        assert_eq!(parent_folder_of("mix", Some("mix")), None);
        assert_eq!(folder_segments("mix", Some("mix")), Vec::new());
    }
}

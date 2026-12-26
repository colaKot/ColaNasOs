//! 日本电影库筛选口径（迁移自 `src/modules/video/jp-filter.ts` 的 P3-T3a 子集）。

/// `ltxCond`：独立单词 `ltx`（分隔符统一成空格后 like `'% ltx %'`）
pub fn ltx_cond_sql(column: &str) -> String {
    let normed = format!(
        "(' ' || replace(replace(replace(replace(replace(lower({column}), '.', ' '), '_', ' '), '-', ' '), '/', ' '), char(92), ' ') || ' ')"
    );
    format!("{normed} like '% ltx %'")
}

pub fn jp_tag_cond(tag: &str, column: &str) -> Option<String> {
    let t = tag.trim().to_lowercase();
    match t.as_str() {
        "uncensored" => Some("uncensored = 1".to_string()),
        "ltx" => Some(ltx_cond_sql(column)),
        "cracked" => Some(format!("(uncensored = 1 or {})", ltx_cond_sql(column))),
        _ => None,
    }
}

pub fn resolution_cond(key: &str) -> Option<String> {
    match key.trim().to_lowercase().as_str() {
        "4k" | "2160" => Some("is_4k = 1".to_string()),
        "1080" => Some("(is_4k = 0 and coalesce(height, 0) >= 1080)".to_string()),
        _ => None,
    }
}

pub fn is_single_work_genre(name: &str) -> bool {
    name.contains("体作品") || name.contains("體作品")
}

pub const GENRE_FACET_LIMIT: usize = 30;

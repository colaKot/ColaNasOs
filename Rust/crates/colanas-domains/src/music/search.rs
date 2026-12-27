//! 音乐搜索模式（迁移自 `src/modules/music/search.ts`；单字简繁 / 异体等价表
//! 原样取自 `search-equiv.ts` 的 `EQUIV_RAW`，落在同目录 `search_equiv.txt`）。
//!
//! 查询拆单字 → 每字换成 GLOB 字符类（简繁等价 + 大小写）→ `*[...][...]*` 连续式，
//! 再加一条 `*[...]*[...]*` 跳字式；每个词另有一条原串 LIKE 兜底；多词再补整串 LIKE。

use std::collections::BTreeMap;
use std::sync::LazyLock;

use rusqlite::types::Value as SqlValue;

const EQUIV_RAW: &str = include_str!("search_equiv.txt");

struct EquivTables {
    group_of: std::collections::HashMap<char, &'static str>,
    fold_of: std::collections::HashMap<char, char>,
}

static EQUIV: LazyLock<EquivTables> = LazyLock::new(|| {
    let mut group_of: std::collections::HashMap<char, &'static str> =
        std::collections::HashMap::new();
    let mut fold_of: std::collections::HashMap<char, char> = std::collections::HashMap::new();
    for group in EQUIV_RAW.split_whitespace() {
        let Some(head) = group.chars().next() else {
            continue;
        };
        for ch in group.chars() {
            group_of.entry(ch).or_insert(group);
            fold_of.entry(ch).or_insert(head);
        }
    }
    EquivTables { group_of, fold_of }
});

/// `search-equiv.ts#foldHan`：繁体 / 异体字折到组内首字（简体规范字）
pub fn fold_han(s: &str) -> String {
    let t = &*EQUIV;
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match t.fold_of.get(&ch) {
            Some(&h) => out.push(h),
            None => out.push(ch),
        }
    }
    out
}

fn is_cjk(c: char) -> bool {
    ('\u{3400}'..='\u{9fff}').contains(&c) || ('\u{f900}'..='\u{faff}').contains(&c)
}

/// 每个查询字 → 一个 GLOB 字符类；空格 / 标点等非文字返回 None
fn glob_class(c: char) -> Option<String> {
    let t = &*EQUIV;
    if let Some(g) = t.group_of.get(&c) {
        return Some(format!("[{g}]"));
    }
    if is_cjk(c) {
        return Some(format!("[{c}]"));
    }
    if c.is_ascii_alphanumeric() {
        let lo = c.to_ascii_lowercase();
        let hi = c.to_ascii_uppercase();
        return Some(if lo == hi {
            format!("[{lo}]")
        } else {
            format!("[{lo}{hi}]")
        });
    }
    None
}

#[derive(Debug, Clone)]
pub struct Pat {
    /// 0 = like（escape '\'），1 = glob
    pub op: u8,
    pub pattern: String,
    pub fuzzy: bool,
    /// 空格分词序号：同 term 内 OR，不同 term 间 AND；-1 = 整串精确兜底
    pub term: i32,
}

const MAX_FUZZY_CHARS: usize = 12;

fn like_of(s: &str) -> String {
    let mut out = String::from("%");
    for c in s.chars() {
        if c == '\\' || c == '%' || c == '_' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

/// `search.ts#musicSearchPatterns`
pub fn music_search_patterns(q: &str) -> Vec<Pat> {
    let s = q.trim();
    if s.is_empty() {
        return Vec::new();
    }
    let terms: Vec<&str> = s.split_whitespace().collect();
    let mut out: Vec<Pat> = Vec::new();
    for (i, term) in terms.iter().enumerate() {
        out.push(Pat {
            op: 0,
            pattern: like_of(term),
            fuzzy: false,
            term: i as i32,
        });
        let mut classes: Vec<String> = Vec::new();
        let mut cjk = 0usize;
        for c in term.chars() {
            let Some(cl) = glob_class(c) else {
                continue;
            };
            classes.push(cl);
            if is_cjk(c) {
                cjk += 1;
            }
        }
        if cjk == 0 || classes.is_empty() {
            continue;
        }
        out.push(Pat {
            op: 1,
            pattern: format!("*{}*", classes.join("")),
            fuzzy: false,
            term: i as i32,
        });
        if cjk >= 2 && classes.len() >= 2 && classes.len() <= MAX_FUZZY_CHARS {
            out.push(Pat {
                op: 1,
                pattern: format!("*{}*", classes.join("*")),
                fuzzy: true,
                term: i as i32,
            });
        }
    }
    if terms.len() > 1 {
        out.push(Pat {
            op: 0,
            pattern: like_of(s),
            fuzzy: false,
            term: -1,
        });
    }
    out
}

fn clause(col: &str, p: &Pat) -> String {
    if p.op == 1 {
        format!("{col} glob ?")
    } else {
        format!("{col} like ? escape '\\'")
    }
}

fn any_pattern(columns: &[&str], pats: &[&Pat]) -> (String, Vec<SqlValue>) {
    let mut s = String::from("1 = 0");
    let mut params: Vec<SqlValue> = Vec::new();
    for p in pats {
        s.push_str(" or (1 = 0");
        for col in columns {
            s.push_str(" or ");
            s.push_str(&clause(col, p));
            params.push(SqlValue::Text(p.pattern.clone()));
        }
        s.push(')');
    }
    (s, params)
}

fn groups_of(pats: &[Pat]) -> BTreeMap<i32, Vec<&Pat>> {
    let mut groups: BTreeMap<i32, Vec<&Pat>> = BTreeMap::new();
    for p in pats {
        if p.term < 0 {
            continue;
        }
        groups.entry(p.term).or_default().push(p);
    }
    groups
}

/// `search.ts#musicSearchWhere`：返回 (SQL 片段, 参数)；无查询返回 None
pub fn music_search_where(columns: &[&str], q: &str) -> Option<(String, Vec<SqlValue>)> {
    let pats = music_search_patterns(q);
    if pats.is_empty() {
        return None;
    }
    let mut ands = String::from("1 = 1");
    let mut params: Vec<SqlValue> = Vec::new();
    for (_, list) in groups_of(&pats) {
        let (frag, ps) = any_pattern(columns, &list);
        ands.push_str(&format!(" and ({frag})"));
        params.extend(ps);
    }
    let whole: Vec<&Pat> = pats.iter().filter(|p| p.term == -1).collect();
    if !whole.is_empty() {
        let (frag, ps) = any_pattern(columns, &whole);
        params.extend(ps);
        return Some((format!("(({ands}) or ({frag}))"), params));
    }
    Some((format!("({ands})"), params))
}

/// `search.ts#musicSearchRank`：连续 / 精确命中 0，纯跳字 1；无搜索返回 None
pub fn music_search_rank(columns: &[&str], q: &str) -> Option<(String, Vec<SqlValue>)> {
    let pats = music_search_patterns(q);
    let strong: Vec<&Pat> = pats.iter().filter(|p| !p.fuzzy && p.term >= 0).collect();
    if strong.is_empty() {
        return None;
    }
    let owned: Vec<Pat> = strong.into_iter().cloned().collect();
    let mut ands = String::from("1 = 1");
    let mut params: Vec<SqlValue> = Vec::new();
    for (_, list) in groups_of(&owned) {
        let (frag, ps) = any_pattern(columns, &list);
        ands.push_str(&format!(" and ({frag})"));
        params.extend(ps);
    }
    Some((format!("case when ({ands}) then 0 else 1 end"), params))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fold_han_maps_traditional_to_simplified() {
        assert_eq!(fold_han("鮮花"), "鲜花");
        assert_eq!(fold_han("台枱檯臺颱"), "台台台台台");
        assert_eq!(fold_han("abc"), "abc");
        assert_eq!(fold_han(""), "");
    }

    #[test]
    fn patterns_single_cjk_word_has_like_glob_and_fuzzy() {
        let pats = music_search_patterns("台妹");
        assert_eq!(pats.len(), 3);
        assert_eq!(pats[0].op, 0);
        assert_eq!(pats[0].pattern, "%台妹%");
        assert_eq!(pats[1].pattern, "*[台枱檯臺颱][妹]*");
        assert!(pats[2].fuzzy);
        assert_eq!(pats[2].pattern, "*[台枱檯臺颱]*[妹]*");
    }

    #[test]
    fn patterns_ascii_only_word_keeps_like_only() {
        let pats = music_search_patterns("abc");
        assert_eq!(pats.len(), 1);
        assert_eq!(pats[0].pattern, "%abc%");
    }

    #[test]
    fn patterns_multi_word_adds_whole_string_like() {
        let pats = music_search_patterns("鲜花 回春丹");
        assert!(
            pats.iter()
                .any(|p| p.term == -1 && p.pattern == "%鲜花 回春丹%")
        );
    }

    #[test]
    fn where_and_rank_build_sql_with_params() {
        let (sql, params) = music_search_where(&["t.title", "t.artist"], "鲜花").unwrap();
        assert!(sql.starts_with("(1 = 1 and ("));
        assert!(sql.contains("t.title glob ?"));
        assert!(sql.contains("escape '\\'"));
        // 每个 pattern × 2 列
        assert_eq!(params.len(), music_search_patterns("鲜花").len() * 2);
        let (rank, _) = music_search_rank(&["t.title"], "鲜花").unwrap();
        assert!(rank.starts_with("case when (") && rank.ends_with("then 0 else 1 end"));
        assert!(music_search_rank(&["t.title"], "   ").is_none());
        assert!(music_search_where(&["t.title"], "").is_none());
    }
}

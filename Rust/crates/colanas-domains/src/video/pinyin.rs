//! 搜索拼音键（迁移自 `src/modules/pinyin.ts#pinyinKey` 的写入侧算法）：
//! 原文 + 全拼 + 首字母，小写空格分隔；字符拼音表由 pinyin-pro 离线导出（pinyin_table.txt），
//! 按单字默认读音近似（多音字按词上下文的分词结果可能与 TS 不同，记录为已知偏差）。

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

static TABLE: OnceLock<HashMap<char, &'static str>> = OnceLock::new();

fn table() -> &'static HashMap<char, &'static str> {
    TABLE.get_or_init(|| {
        include_str!("pinyin_table.txt")
            .lines()
            .filter_map(|line| {
                let (ch, py) = line.split_once('\t')?;
                let c = ch.chars().next()?;
                Some((c, py))
            })
            .collect()
    })
}

fn is_cjk(ch: char) -> bool {
    matches!(ch as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF)
}

fn romanize(text: &str, first_only: bool) -> String {
    let map = table();
    let mut out = String::new();
    for ch in text.chars() {
        if is_cjk(ch)
            && let Some(py) = map.get(&ch)
        {
            if first_only {
                if let Some(c) = py.chars().next() {
                    out.push(c);
                }
            } else {
                out.push_str(py);
            }
            continue;
        }
        if ch.is_alphanumeric() {
            for c in ch.to_lowercase() {
                out.push(c);
            }
        }
    }
    out
}

/// 原文 + 全拼 + 首字母，小写、空格分隔（与 `pinyin.ts#pinyinKey` 输出结构一致）。
pub(crate) fn pinyin_key(parts: &[Option<&str>]) -> String {
    let mut seen: HashSet<String> = HashSet::new();
    let mut words: Vec<String> = Vec::new();
    for raw in parts {
        let Some(raw) = raw else {
            continue;
        };
        let text = raw.trim();
        if text.is_empty() {
            continue;
        }
        let mut pieces: Vec<&str> = vec![text];
        pieces.extend(text.split_whitespace());
        for piece in pieces {
            let value = piece.trim().to_lowercase();
            if !value.is_empty() && seen.insert(value.clone()) {
                words.push(value);
            }
        }
        if !text.chars().any(is_cjk) {
            continue;
        }
        for value in [romanize(text, false), romanize(text, true)] {
            if !value.is_empty() && seen.insert(value.clone()) {
                words.push(value);
            }
        }
    }
    words.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinyin_key_cases() {
        let k = pinyin_key(&[Some("我爱台妹"), None, Some("   ")]);
        assert!(k.starts_with("我爱台妹 "));
        assert!(k.contains("woaitaimei"));
        assert!(k.contains("watm"));
        // 与 TS 一致：原文、原文按空白拆分的词依次去重后空格连接，因此「Avatar 2」会得到重复的尾部。
        assert_eq!(pinyin_key(&[Some("Avatar 2")]), "avatar 2 avatar 2");
        assert_eq!(pinyin_key(&[None, Some("")]), "");
        let mixed = pinyin_key(&[Some("测试 2024")]);
        assert!(mixed.contains("测试 2024"));
        assert!(mixed.contains("ceshi2024"));
        assert!(mixed.contains("cs2024"));
        assert_eq!(pinyin_key(&[Some("Hello"), Some("HELLO")]), "hello");
    }
}

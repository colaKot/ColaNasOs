//! ICU 排序（替代旧的手写 `localeCompare` 近似）：
//! - `en_cmp`：对应 JS `a.localeCompare(b)`（默认 locale `en-US`、sensitivity=variant）；
//! - `en_numeric_cmp`：对应 `a.localeCompare(b, undefined, { numeric: true })`；
//! - `zh_cmp`：对应 `a.localeCompare(b, 'zh')`（中文拼音排序）。
//!
//! 使用 ICU4X `icu_collator` 编译期内置数据；collator 首次使用时创建并常驻。
//! 注：ICU4X 的 numeric 排序对前导零（`a02` vs `a2`）会给出非相等权重，而 Node ICU 把两者视为
//! 相等（稳定排序保留原顺序）；因此 numeric 比较前先把每个连续数字段的前导零归一化，再交给
//! ICU4X en-US numeric collator（这样大小写层级与数字主层级的先后也与 Node 一致）。

use std::borrow::Cow;
use std::cmp::Ordering;
use std::sync::OnceLock;

use icu_collator::options::CollatorOptions;
use icu_collator::preferences::CollationNumericOrdering;
use icu_collator::{Collator, CollatorBorrowed, CollatorPreferences};
use icu_locale_core::Locale;

fn build(locale: &str, numeric: bool) -> Option<CollatorBorrowed<'static>> {
    let loc = Locale::try_from_str(locale).ok()?;
    let mut prefs: CollatorPreferences = (&loc).into();
    if numeric {
        prefs.numeric_ordering = Some(CollationNumericOrdering::True);
    }
    Collator::try_new(prefs, CollatorOptions::default()).ok()
}

static EN: OnceLock<Option<CollatorBorrowed<'static>>> = OnceLock::new();
static ZH: OnceLock<Option<CollatorBorrowed<'static>>> = OnceLock::new();
static EN_NUMERIC: OnceLock<Option<CollatorBorrowed<'static>>> = OnceLock::new();

fn cached<'a>(
    cell: &'a OnceLock<Option<CollatorBorrowed<'static>>>,
    locale: &str,
    numeric: bool,
) -> Option<&'a CollatorBorrowed<'static>> {
    cell.get_or_init(|| build(locale, numeric)).as_ref()
}

/// JS `localeCompare` 默认行为（Node 默认 locale `en-US`，不启用 numeric）。
pub fn en_cmp(a: &str, b: &str) -> Ordering {
    match cached(&EN, "en-US", false) {
        Some(c) => c.compare(a, b),
        None => a.cmp(b),
    }
}

/// 去掉每个连续 ASCII 数字段的前导零（全 0 保留单个 `0`）；无前导零时零分配返回原串。
fn normalize_numeric_zeros(s: &str) -> Cow<'_, str> {
    let bytes = s.as_bytes();
    let mut needs = false;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i - start > 1 && bytes[start] == b'0' {
                needs = true;
            }
        } else {
            i += 1;
        }
    }
    if !needs {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    let mut last = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            out.push_str(&s[last..start]);
            let mut k = start;
            while k + 1 < i && bytes[k] == b'0' {
                k += 1;
            }
            out.push_str(&s[k..i]);
            last = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&s[last..]);
    Cow::Owned(out)
}

/// JS `localeCompare(undefined, { numeric: true })`（前导零视为相等，稳定排序保留原序）。
pub fn en_numeric_cmp(a: &str, b: &str) -> Ordering {
    match cached(&EN_NUMERIC, "en-US", true) {
        Some(c) => c.compare(&normalize_numeric_zeros(a), &normalize_numeric_zeros(b)),
        None => a.cmp(b),
    }
}

/// JS `localeCompare(b, 'zh')`（ICU 中文排序，默认拼音）。
pub fn zh_cmp(a: &str, b: &str) -> Ordering {
    match cached(&ZH, "zh", false) {
        Some(c) => c.compare(a, b),
        None => a.cmp(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(cmp: fn(&str, &str) -> Ordering, items: &[&str]) -> Vec<String> {
        let mut v: Vec<String> = items.iter().map(|s| s.to_string()).collect();
        // 与 JS Array.sort 一样用稳定排序，不额外加码点 tie-break（numeric 下 2 与 02 视为相等）
        v.sort_by(|a, b| cmp(a, b));
        v
    }

    #[test]
    fn en_matches_icu_en_us_order() {
        // 期望顺序取自本机 Node 22：Intl.Collator('en-US') 对同一组样本的排序
        let got = sorted(
            en_cmp,
            &[
                "b", "A", "a", "B", "1", "10", "2", " ", "!", "中", "国", "重", "庆", "银行",
                "音乐", "！", "。", "Z",
            ],
        );
        let want = [
            " ", "!", "！", "。", "1", "10", "2", "a", "A", "b", "B", "Z", "中", "国", "庆", "重",
            "银行", "音乐",
        ];
        assert_eq!(got, want);
    }

    #[test]
    fn zh_matches_icu_zh_pinyin_order() {
        // 期望顺序取自本机 Node 22：Intl.Collator('zh') 对同一组样本的排序
        let got = sorted(
            zh_cmp,
            &[
                "b", "A", "a", "B", "1", "10", "2", " ", "!", "中", "国", "重", "庆", "银行",
                "音乐", "！", "。", "Z",
            ],
        );
        let want = [
            " ", "!", "！", "。", "1", "10", "2", "国", "庆", "音乐", "银行", "中", "重", "a", "A",
            "b", "B", "Z",
        ];
        assert_eq!(got, want);
    }

    #[test]
    fn en_numeric_matches_node_icu_numeric_order() {
        // 期望顺序取自本机 Node 22：Intl.Collator('en-US', { numeric: true })
        assert_eq!(
            sorted(en_numeric_cmp, &["a2", "a10", "a1", "a02", "A2"]),
            ["a1", "a2", "a02", "A2", "a10"]
        );
        assert_eq!(
            sorted(en_numeric_cmp, &["a2", "a02", "a002", "a0002", "A2", "A02"]),
            ["a2", "a02", "a002", "a0002", "A2", "A02"]
        );
        assert_eq!(
            sorted(
                en_numeric_cmp,
                &["第1集", "第01集", "第001集", "第2集", "第10集"]
            ),
            ["第1集", "第01集", "第001集", "第2集", "第10集"]
        );
        assert_eq!(
            sorted(en_numeric_cmp, &["中文2", "中文02", "中文1", "中2", "中10"]),
            ["中2", "中10", "中文1", "中文2", "中文02"]
        );
        assert_eq!(
            sorted(en_numeric_cmp, &["a 2", "a-2", "a2"]),
            ["a 2", "a-2", "a2"]
        );
        assert_eq!(en_numeric_cmp("a2", "a02"), Ordering::Equal);
        assert_eq!(en_numeric_cmp("A2", "a2"), Ordering::Greater);
        assert_eq!(en_numeric_cmp("A2", "a10"), Ordering::Less);
        assert_eq!(normalize_numeric_zeros("00/001/a000b0"), "0/1/a0b0");
    }
}

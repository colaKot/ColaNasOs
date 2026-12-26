//! 剧集识别（迁移自 `src/modules/video/series.ts#parseEpisode`，零依赖纯字符串规则）。

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EpisodeInfo {
    pub series: Option<String>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
}

fn cn_number(raw: &str) -> Option<i32> {
    if !raw.is_empty() && raw.chars().all(|c| c.is_ascii_digit()) {
        return raw.parse::<i32>().ok();
    }
    let digit = |c: char| match c {
        '一' => Some(1),
        '二' => Some(2),
        '三' => Some(3),
        '四' => Some(4),
        '五' => Some(5),
        '六' => Some(6),
        '七' => Some(7),
        '八' => Some(8),
        '九' => Some(9),
        '十' => Some(10),
        _ => None,
    };
    let chars: Vec<char> = raw.chars().collect();
    if chars.len() == 1 {
        return digit(chars[0]);
    }
    if let Some(rest) = raw.strip_prefix('十') {
        if rest.is_empty() {
            return Some(10);
        }
        let r = rest.chars().next().and_then(digit)?;
        if rest.chars().count() == 1 {
            return Some(10 + r);
        }
        return None;
    }
    if let Some(head) = raw.strip_suffix('十') {
        if head.chars().count() == 1 {
            return digit(head.chars().next()?).map(|v| v * 10);
        }
        return None;
    }
    let mut it = raw.split('十');
    let head = it.next()?;
    let tail = it.next()?;
    if it.next().is_some() || head.chars().count() != 1 || tail.chars().count() != 1 {
        return None;
    }
    let h = digit(head.chars().next()?)?;
    let t = digit(tail.chars().next()?)?;
    Some(h * 10 + t)
}

pub(crate) fn season_from_dir(dir: &str) -> Option<i32> {
    let d = dir.trim();
    let lower = d.to_ascii_lowercase();
    for prefix in ["season", "s"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let rest = rest.trim_start_matches([' ', '.', '_', '-']);
            if !rest.is_empty()
                && rest.len() <= 2
                && rest.chars().all(|c| c.is_ascii_digit())
                && (prefix == "season" || d.len() == 1 + rest.len())
                && let Ok(n) = rest.parse::<i32>()
                && n > 0
            {
                return Some(n);
            }
        }
    }
    if let Some(inner) = d.strip_prefix('第').and_then(|s| s.strip_suffix('季')) {
        let inner = inner.trim();
        if !inner.is_empty() && inner.chars().count() <= 3 {
            let n = cn_number(inner)?;
            if n > 0 {
                return Some(n);
            }
        }
    }
    None
}

/// 在字符串中查找 `s(\d{1,2})[\s._-]*e(\d{1,3})`（忽略大小写，无边界要求）。
fn find_sxxeyy(s: &[char]) -> Option<(i32, i32)> {
    let n = s.len();
    let mut i = 0;
    while i < n {
        if s[i].eq_ignore_ascii_case(&'s') {
            let mut j = i + 1;
            let ds = j;
            while j < n && j - ds < 2 && s[j].is_ascii_digit() {
                j += 1;
            }
            if j > ds {
                let season_s: String = s[ds..j].iter().collect();
                while j < n && (s[j].is_whitespace() || matches!(s[j], '.' | '_' | '-')) {
                    j += 1;
                }
                if j < n && s[j].eq_ignore_ascii_case(&'e') {
                    let de = j + 1;
                    j = de;
                    while j < n && j - de < 3 && s[j].is_ascii_digit() {
                        j += 1;
                    }
                    if j > de {
                        let ep_s: String = s[de..j].iter().collect();
                        if let (Ok(se), Ok(ep)) = (season_s.parse::<i32>(), ep_s.parse::<i32>()) {
                            return Some((se, ep));
                        }
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn find_nxnn(s: &[char]) -> Option<(i32, i32)> {
    let n = s.len();
    let mut i = 0;
    while i < n {
        if s[i].is_ascii_digit() && (i == 0 || !s[i - 1].is_ascii_digit()) {
            let ds = i;
            let mut j = i;
            while j < n && j - ds < 2 && s[j].is_ascii_digit() {
                j += 1;
            }
            if j < n && (s[j].eq_ignore_ascii_case(&'x')) {
                let left_ok = j == ds + 1 || j == ds + 2;
                let de = j + 1;
                let mut k = de;
                while k < n && k - de < 3 && s[k].is_ascii_digit() {
                    k += 1;
                }
                let right_ok = k == n || !s[k].is_ascii_digit();
                if left_ok && k > de && right_ok {
                    let season_s: String = s[ds..j].iter().collect();
                    let ep_s: String = s[de..k].iter().collect();
                    if let (Ok(se), Ok(ep)) = (season_s.parse::<i32>(), ep_s.parse::<i32>()) {
                        return Some((se, ep));
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn find_ep_n(s: &[char]) -> Option<i32> {
    let n = s.len();
    let mut i = 0;
    while i < n {
        let boundary = i == 0 || (!s[i - 1].is_ascii_digit() && !s[i - 1].is_ascii_alphabetic());
        if boundary && s[i].eq_ignore_ascii_case(&'e') {
            let mut j = i + 1;
            if j < n && s[j].eq_ignore_ascii_case(&'p') {
                j += 1;
            }
            while j < n && (s[j].is_whitespace() || matches!(s[j], '.' | '_' | '-')) {
                j += 1;
            }
            let ds = j;
            while j < n && j - ds < 3 && s[j].is_ascii_digit() {
                j += 1;
            }
            let after_ok = j < n && !s[j].is_ascii_digit();
            // TS 的 `(?:[^\d]|$)` 要求后面有非数字或结尾。
            if j > ds && (j == n || after_ok) {
                let ep_s: String = s[ds..j].iter().collect();
                if let Ok(ep) = ep_s.parse::<i32>() {
                    return Some(ep);
                }
            }
        }
        i += 1;
    }
    None
}

fn find_cn_ep(s: &[char]) -> Option<i32> {
    let n = s.len();
    let mut i = 0;
    while i < n {
        if s[i] == '第' {
            let mut j = i + 1;
            while j < n && s[j].is_whitespace() {
                j += 1;
            }
            let ds = j;
            while j < n && j - ds < 3 && s[j].is_ascii_digit() {
                j += 1;
            }
            while j < n && s[j].is_whitespace() {
                j += 1;
            }
            if j > ds && j < n && matches!(s[j], '集' | '话' | '話') {
                let ep_s: String = s[ds..j].iter().collect();
                if let Ok(ep) = ep_s.trim().parse::<i32>() {
                    return Some(ep);
                }
            }
        }
        i += 1;
    }
    None
}

fn episode_from_name(name: &str) -> Option<(Option<i32>, Option<i32>)> {
    let base = match name.rfind('.') {
        Some(idx) if idx + 1 < name.len() => &name[..idx],
        _ => name,
    };
    let chars: Vec<char> = base.chars().collect();
    if let Some((se, ep)) = find_sxxeyy(&chars) {
        return Some((Some(se), Some(ep)));
    }
    if let Some((se, ep)) = find_nxnn(&chars) {
        return Some((Some(se), Some(ep)));
    }
    if let Some(ep) = find_ep_n(&chars) {
        return Some((None, Some(ep)));
    }
    if let Some(ep) = find_cn_ep(&chars) {
        return Some((None, Some(ep)));
    }
    None
}

pub(crate) fn parse_episode(rel_path: &str) -> EpisodeInfo {
    let parts: Vec<&str> = rel_path.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() < 2 {
        return EpisodeInfo {
            series: None,
            season: None,
            episode: None,
        };
    }
    let file_name = parts[parts.len() - 1];
    let dirs = &parts[..parts.len() - 1];
    let parsed = episode_from_name(file_name);
    let mut season: Option<i32> = None;
    if dirs.len() >= 2 {
        for i in (1..dirs.len()).rev() {
            if let Some(s) = season_from_dir(dirs[i]) {
                season = Some(s);
                break;
            }
        }
    }
    if season.is_none() {
        season = parsed.as_ref().and_then(|p| p.0);
    }
    let episode = parsed.as_ref().and_then(|p| p.1);
    if season.is_none() && episode.is_none() {
        return EpisodeInfo {
            series: None,
            season: None,
            episode: None,
        };
    }
    EpisodeInfo {
        series: Some(dirs[0].to_string()),
        season,
        episode,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn episode_parse_cases() {
        let e = parse_episode("Show/Season 2/Show.S02E03.mkv");
        assert_eq!(e.series.as_deref(), Some("Show"));
        assert_eq!((e.season, e.episode), (Some(2), Some(3)));
        let e = parse_episode("Show/第3集.mkv");
        assert_eq!((e.season, e.episode), (None, Some(3)));
        let e = parse_episode("Show/第三季/EP09.mkv");
        assert_eq!((e.season, e.episode), (Some(3), Some(9)));
        let e = parse_episode("Movie.mkv");
        assert_eq!((e.series, e.season, e.episode), (None, None, None));
        let e = parse_episode("Movie/1x05.mkv");
        assert_eq!((e.season, e.episode), (Some(1), Some(5)));
        let e = parse_episode("Show/Season 1/Show.S01E02E03.mkv");
        assert_eq!((e.season, e.episode), (Some(1), Some(2)));
        let e = parse_episode("Show/SERIESE02.mkv");
        assert_eq!((e.series, e.season, e.episode), (None, None, None));
        assert_eq!(season_from_dir("S03"), Some(3));
        assert_eq!(season_from_dir("Season_2"), Some(2));
        assert_eq!(season_from_dir("第十二季"), Some(12));
        let hidden = parse_episode("Show/.E02");
        assert_eq!(
            (hidden.series, hidden.season, hidden.episode),
            (None, None, None)
        );
        let hidden_ext = parse_episode("Show/.E02.mkv");
        assert_eq!((hidden_ext.season, hidden_ext.episode), (None, Some(2)));
        let trailing_dot = parse_episode("Show/E02.");
        assert_eq!((trailing_dot.season, trailing_dot.episode), (None, Some(2)));
    }
}

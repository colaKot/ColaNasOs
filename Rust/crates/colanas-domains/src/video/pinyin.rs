//! 搜索拼音键（迁移自 `src/modules/pinyin.ts#pinyinKey` 的写入侧算法）：
//! 原文 + 全拼 + 首字母，小写空格分隔；字符拼音表由 pinyin-pro 离线导出（pinyin_table.txt），
//! 按单字默认读音近似（多音字按词上下文的分词结果可能与 TS 不同，记录为已知偏差）。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use colanas_http::state::KernelState;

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

type PendingPinyinRow = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

fn select_backfill_batch(
    conn: &rusqlite::Connection,
    after: &str,
) -> rusqlite::Result<Vec<PendingPinyinRow>> {
    let mut stmt = conn.prepare(
        "select id, nfo_name, nfo_original_name, title, series, code from video_items \
         where (search_pinyin is null \
           or (trim(coalesce(nfo_name, '')) <> '' and instr(search_pinyin, lower(trim(nfo_name))) = 0) \
           or (trim(coalesce(nfo_original_name, '')) <> '' and instr(search_pinyin, lower(trim(nfo_original_name))) = 0)) \
           and id > ?1 order by id limit 200",
    )?;
    let mut rs = stmt.query([after])?;
    let mut out = Vec::new();
    while let Some(r) = rs.next()? {
        out.push((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
        ));
    }
    Ok(out)
}

/// 启动后后台回填 video_items.search_pinyin（对齐 TS `index.ts` 的 `backfillTablePinyin`）。
/// 按 id 游标每批 200 条，避免一次性把所有老数据加载进内存；不阻塞启动。
pub(crate) fn start_video_backfill(state: &Arc<KernelState>) {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let st = state.clone();
    handle.spawn(async move {
        backfill_video_pinyin(&st).await;
    });
}

async fn backfill_video_pinyin(state: &Arc<KernelState>) {
    let mut after = String::new();
    let mut done = 0usize;
    for _ in 0..2000 {
        let a = after.clone();
        let rows = match state
            .db
            .read(move |conn| select_backfill_batch(conn, &a).map_err(colanas_db::DbError::from))
            .await
        {
            Ok(v) => v,
            Err(e) => {
                if done > 0 {
                    tracing::warn!("[video] 拼音回填中断（已补 {done} 条）：{e}");
                }
                return;
            }
        };
        if rows.is_empty() {
            break;
        }
        let mut last = String::new();
        let updates: Vec<(String, String)> = rows
            .iter()
            .map(|(id, n, o, t, s, c)| {
                last = id.clone();
                (
                    id.clone(),
                    pinyin_key(&[
                        n.as_deref(),
                        o.as_deref(),
                        t.as_deref(),
                        s.as_deref(),
                        c.as_deref(),
                    ]),
                )
            })
            .collect();
        let nrows = rows.len();
        if let Err(e) = state
            .db
            .write(move |tx| {
                for (id, key) in &updates {
                    tx.execute(
                        "update video_items set search_pinyin = ?1 where id = ?2",
                        rusqlite::params![key, id],
                    )?;
                }
                Ok(())
            })
            .await
        {
            if done > 0 {
                tracing::warn!("[video] 拼音回填中断（已补 {done} 条）：{e}");
            }
            return;
        }
        done += nrows;
        after = last;
        if nrows < 200 {
            break;
        }
    }
    if done > 0 {
        tracing::info!("[video] 拼音搜索键回填完成：{done} 条");
    }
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

    #[test]
    fn backfill_batch_selection_cases() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "create table video_items (id text primary key, nfo_name text, nfo_original_name text, title text, series text, code text, search_pinyin text); \
             insert into video_items (id, nfo_name, nfo_original_name, title, search_pinyin) values \
               ('a', '奥德赛', null, 'Odyssey', null), \
               ('b', '奥德赛', null, 'Odyssey', 'odyssey'), \
               ('c', '奥德赛', null, 'Odyssey', 'odyssey 奥德赛 aodesai ads'), \
               ('d', null, null, 'Long Title', 'long title');",
        )
        .unwrap();
        let rows = select_backfill_batch(&conn, "").unwrap();
        let ids: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
        assert_eq!(ids, vec!["a", "b"]);
        for (id, n, o, t, s, c) in &rows {
            let key = pinyin_key(&[
                n.as_deref(),
                o.as_deref(),
                t.as_deref(),
                s.as_deref(),
                c.as_deref(),
            ]);
            conn.execute(
                "update video_items set search_pinyin = ?1 where id = ?2",
                rusqlite::params![key, id],
            )
            .unwrap();
        }
        assert!(select_backfill_batch(&conn, "").unwrap().is_empty());
        assert!(select_backfill_batch(&conn, "z").unwrap().is_empty());
    }
}

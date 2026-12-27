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

/// 近似 `Intl.Collator('zh')`（ICU zh）的排序键：数字 < 汉字（按拼音）< 拉丁字母 < 其它符号。
/// 汉字拼音取单字默认读音（无声调，同音字再按原串码点兜底），空间/标点在辅级之后比较。
pub(crate) fn zh_collate_key(raw: &str) -> String {
    let map = table();
    let mut out = String::with_capacity(raw.len() * 3);
    for c in raw.chars() {
        for c in c.to_lowercase() {
            if c.is_ascii_digit() {
                out.push('\u{1}');
                out.push(c);
            } else if is_cjk(c) {
                out.push('\u{2}');
                match map.get(&c) {
                    Some(py) => out.push_str(py),
                    None => out.push(c),
                }
            } else if c.is_alphanumeric() {
                out.push('\u{3}');
                out.push(c);
            } else {
                out.push('\u{4}');
                out.push(c);
            }
        }
    }
    out
}

const PHRASES: &[(&str, &str, &str)] = &[
    ("重庆", "chongqing", "cq"),
    ("银行", "yinhang", "yh"),
    ("音乐", "yinyue", "yy"),
    ("成长", "chengzhang", "cz"),
    ("长度", "changdu", "cd"),
    ("重要", "zhongyao", "zy"),
    ("重新", "chongxin", "cx"),
    ("角色扮演", "juesebanyan", "jsby"),
    ("角色", "juese", "js"),
    ("演员", "yanyuan", "yy"),
    ("导演", "daoyan", "dy"),
    ("还是", "haishi", "hs"),
    ("归还", "guihuan", "gh"),
    ("了解", "liaojie", "lj"),
    ("为了", "weile", "wl"),
    ("觉得", "juede", "jd"),
    ("睡觉", "shuijiao", "sj"),
    ("地方", "difang", "df"),
    ("头发", "toufa", "tf"),
    ("发现", "faxian", "fx"),
    ("便宜", "pianyi", "py"),
    ("方便", "fangbian", "fb"),
    ("可爱", "keai", "ka"),
    ("高兴", "gaoxing", "gx"),
    ("快乐", "kuaile", "kl"),
    ("系统", "xitong", "xt"),
    ("关系", "guanxi", "gx"),
    ("于是", "yushi", "ys"),
    ("行动", "xingdong", "xd"),
    ("行李", "xingli", "xl"),
    ("行为", "xingwei", "xw"),
    ("重量", "zhongliang", "zl"),
    ("重复", "chongfu", "cf"),
    ("中奖", "zhongjiang", "zj"),
    ("中国", "zhongguo", "zg"),
    ("中间", "zhongjian", "zj"),
    ("时间", "shijian", "sj"),
    ("间隔", "jiange", "jg"),
    ("空间", "kongjian", "kj"),
    ("空调", "kongtiao", "kt"),
    ("调查", "diaocha", "dc"),
    ("调整", "tiaozheng", "tz"),
    ("传说", "chuanshuo", "cs"),
    ("传记", "zhuanji", "zj"),
    ("弹琴", "tanqin", "tq"),
    ("子弹", "zidan", "zd"),
    ("血液", "xueye", "xy"),
    ("血型", "xuexing", "xx"),
    ("薄饼", "baobing", "bb"),
    ("单薄", "danbo", "db"),
    ("薄荷", "bohe", "bh"),
    ("角落", "jiaoluo", "jl"),
    ("数字", "shuzi", "sz"),
    ("数数", "shuoshuo", "ss"),
    ("数学", "shuxue", "sx"),
    ("多少", "duoshao", "ds"),
    ("少年", "shaonian", "sn"),
    ("少女", "shaonü", "sn"),
    ("年纪", "nianji", "nj"),
    ("纪念", "jinian", "jn"),
    ("感觉", "ganjue", "gj"),
    ("省份", "shengfen", "sf"),
    ("节省", "jiesheng", "js"),
    ("发觉", "fajue", "fj"),
    ("乐器", "yueqi", "yq"),
    ("行人", "xingren", "xr"),
    ("电流", "dianliu", "dl"),
    ("流行", "liuxing", "lx"),
    ("差别", "chabie", "cb"),
    ("出差", "chuchai", "cc"),
    ("参加", "canjia", "cj"),
    ("人参", "renshen", "rs"),
    ("成分", "chengfen", "cf"),
    ("分外", "fenwai", "fw"),
    ("处理", "chuli", "cl"),
    ("所处", "suochu", "sc"),
    ("种子", "zhongzi", "zz"),
    ("种植", "zhongzhi", "zz"),
    ("供应", "gongying", "gy"),
    ("提供", "tigong", "tg"),
    ("答应", "daying", "dy"),
    ("反应", "fanying", "fy"),
    ("应该", "yinggai", "yg"),
    ("回应", "huiying", "hy"),
    ("新鲜", "xinxian", "xx"),
    ("朝鲜", "chaoxian", "cx"),
    ("曲线", "quxian", "qx"),
    ("歌曲", "gequ", "gq"),
    ("弯曲", "wanqu", "wq"),
    ("乐曲", "yuequ", "yq"),
    ("调节", "tiaojie", "tj"),
    ("调动", "diaodong", "dd"),
    ("都市", "dushi", "ds"),
    ("首都", "shoudu", "sd"),
    ("都是", "doushi", "ds"),
    ("相机", "xiangji", "xj"),
    ("相片", "xiangpian", "xp"),
    ("相互", "xianghu", "xh"),
    ("相识", "xiangshi", "xs"),
    ("模特", "mote", "mt"),
    ("模样", "muyang", "my"),
    ("模糊", "mohu", "mh"),
    ("模仿", "mofang", "mf"),
    ("尽管", "jinguan", "jg"),
    ("尽力", "jinli", "jl"),
    ("尽量", "jinliang", "jl"),
    ("暖和", "nuanhuo", "nh"),
    ("和平", "heping", "hp"),
    ("和气", "heqi", "hq"),
    ("甚至", "shenzhi", "sz"),
    ("即使", "jishi", "js"),
    ("即刻", "jike", "jk"),
    ("立即", "liji", "lj"),
    ("坚强", "jianqiang", "jq"),
    ("勉强", "mianqiang", "mq"),
    ("倔强", "juejiang", "jj"),
    ("降落", "jiangluo", "jl"),
    ("投降", "touxiang", "tx"),
    ("降低", "jiangdi", "jd"),
    ("假期", "jiaqi", "jq"),
    ("假如", "jiaru", "jr"),
    ("假日", "jiari", "jr"),
    ("放假", "fangjia", "fj"),
    ("空闲", "kongxian", "kx"),
    ("有空", "youkong", "yk"),
    ("空气", "kongqi", "kq"),
    ("天空", "tiankong", "tk"),
    ("空白", "kongbai", "kb"),
    ("朗读", "langdu", "ld"),
    ("朗诵", "langsong", "ls"),
    ("背包", "beibao", "bb"),
    ("背诵", "beisong", "bs"),
    ("背负", "beifu", "bf"),
    ("测量", "celiang", "cl"),
    ("数量", "shuliang", "sl"),
    ("角度", "jiaodu", "jd"),
    ("主角", "zhujue", "zj"),
    ("看管", "kanguan", "kg"),
    ("看见", "kanjian", "kj"),
    ("看守", "kanshou", "ks"),
    ("参考", "cankao", "ck"),
    ("参观", "canguan", "cg"),
    ("海参", "haishen", "hs"),
    ("积累", "jilei", "jl"),
    ("劳累", "laolei", "ll"),
    ("累积", "leiji", "lj"),
    ("便利", "bianli", "bl"),
    ("好处", "haochu", "hc"),
    ("爱好", "aihao", "ah"),
    ("好奇", "haoqi", "hq"),
    ("好吃", "haochi", "hc"),
    ("减少", "jianshao", "js"),
    ("少爷", "shaoye", "sy"),
    ("报告", "baogao", "bg"),
    ("告诉", "gaosu", "gs"),
    ("说服", "shuofu", "sf"),
    ("思想", "sixiang", "sx"),
    ("意思", "yisi", "ys"),
    ("思考", "sikao", "sk"),
    ("相好", "xianghao", "xh"),
    ("好听", "haoting", "ht"),
    ("好学", "haoxue", "hx"),
    ("到处", "daochu", "dc"),
    ("处分", "chufen", "cf"),
    ("处在", "chuzai", "cz"),
    ("传遍", "chuanbian", "cb"),
    ("自传", "zizhuan", "zz"),
    ("正确", "zhengque", "zq"),
    ("的确", "dique", "dq"),
    ("目的", "mudi", "md"),
    ("的话", "dehua", "dh"),
    ("得到", "dedao", "dd"),
    ("得意", "deyi", "dy"),
    ("露骨", "lugu", "lg"),
    ("暴露", "baolu", "bl"),
    ("露面", "loumian", "lm"),
    ("露水", "lushui", "ls"),
    ("落后", "luohou", "lh"),
    ("落下", "luoxia", "lx"),
    ("丢三落四", "diusanlasi", "dsls"),
    ("落叶", "luoye", "ly"),
    ("落枕", "laozhen", "lz"),
    ("称呼", "chenghu", "ch"),
    ("相称", "xiangchen", "xc"),
    ("对称", "duichen", "dc"),
    ("称心", "chenxin", "cx"),
    ("称职", "chenzhi", "cz"),
    ("挣扎", "zhengzha", "zz"),
    ("挣脱", "zhengtuo", "zt"),
    ("挣钱", "zhengqian", "zq"),
    ("炸弹", "zhadan", "zd"),
    ("爆炸", "baozha", "bz"),
    ("炸鸡", "zhaji", "zj"),
    ("油炸", "youzha", "yz"),
];

fn match_phrase(chars: &[char], pos: usize) -> Option<(&'static str, &'static str, usize)> {
    let mut best: Option<(&'static str, &'static str, usize)> = None;
    for (word, full, first) in PHRASES {
        let wc: Vec<char> = word.chars().collect();
        if pos + wc.len() <= chars.len()
            && chars[pos..pos + wc.len()] == wc[..]
            && best.is_none_or(|b| b.2 < wc.len())
        {
            best = Some((full, first, wc.len()));
        }
    }
    best
}

fn romanize(text: &str, first_only: bool) -> String {
    let map = table();
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        if let Some((full, first, len)) = match_phrase(&chars, i) {
            out.push_str(if first_only { first } else { full });
            i += len;
            continue;
        }
        let ch = chars[i];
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
            i += 1;
            continue;
        }
        if ch.is_alphanumeric() {
            for c in ch.to_lowercase() {
                out.push(c);
            }
        }
        i += 1;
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
        let poly = pinyin_key(&[Some("重庆银行")]);
        assert!(poly.contains("chongqingyinhang"));
        assert!(poly.contains("cqyh"));
        assert!(!poly.contains("zhongqing"));
        let poly2 = pinyin_key(&[Some("角色扮演")]);
        assert!(poly2.contains("juesebanyan"));
        assert!(poly2.contains("jsby"));
        let poly3 = pinyin_key(&[Some("省份出差")]);
        assert!(poly3.contains("shengfen"));
        assert!(poly3.contains("chuchai"));
        let poly4 = pinyin_key(&[Some("主角")]);
        assert!(poly4.contains("zhujue"));
        assert!(poly4.contains("zj"));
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

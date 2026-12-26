//! 查重页演员候选：`GET /api/v1/video/actors`
//! （迁移自 `src/modules/video/routes/duplicates.ts` 的演员候选部分与
//! `jp-actor.ts::actorKey`、`jp-links.ts::parseActorNames`）。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::get;
use colanas_core::json_util::{js_number, js_string};
use colanas_http::query::parse_query;
use colanas_http::request_id_of;
use colanas_http::response::{error_response, json_ok};
use colanas_http::state::KernelState;
use serde_json::{Value, json};

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 演员名归一化（对齐 TS `actorKey`）：NFKC（常用全角 ASCII 区）+ 去空白/间隔点 +
/// 平假名转片假名 + 旧字体/异体字映射 + 小写。
pub fn actor_key(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        let c = if ('\u{FF01}'..='\u{FF5E}').contains(&ch) {
            char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch)
        } else if ch == '\u{3000}' {
            ' '
        } else {
            ch
        };
        if c.is_whitespace() || matches!(c, '\u{3000}' | '·' | '・' | '.' | '．') {
            continue;
        }
        let c = if ('\u{3041}'..='\u{3096}').contains(&c) {
            char::from_u32(c as u32 + 0x60).unwrap_or(c)
        } else {
            c
        };
        let c = match c {
            '亜' => '亚',
            '澤' => '泽',
            '邊' => '边',
            '濱' => '滨',
            '髙' => '高',
            '䑓' => '台',
            '竜' => '龙',
            '國' => '国',
            _ => c,
        };
        for lc in c.to_lowercase() {
            out.push(lc);
        }
    }
    out
}

/// 对齐 TS `parseActorNames`：JSON 数组字符串优先，否则按 `, ， | ｜ / 、` 分隔。
pub fn parse_actor_names(raw: Option<&str>) -> Vec<String> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    let text = raw.trim();
    if text.is_empty() {
        return Vec::new();
    }
    if text.starts_with('[')
        && let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(text)
    {
        return arr
            .iter()
            .map(|v| match v {
                Value::Null => String::new(),
                _ => js_string(Some(v)),
            })
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
    }
    text.split([',', '，', '|', '｜', '/', '、'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

#[derive(Clone)]
struct ActorEntry {
    name: String,
    key: String,
    count: i64,
}

type ActorCache = Option<(i64, Vec<ActorEntry>)>;
static ACTOR_CACHE: OnceLock<Mutex<ActorCache>> = OnceLock::new();

fn internal(rid: &str, err: impl std::fmt::Display) -> Response {
    error_response(
        &colanas_core::error::ApiError::internal(err.to_string()),
        rid,
    )
}

fn clamp_limit(q: &serde_json::Map<String, Value>) -> i64 {
    let n = match q.get("limit") {
        Some(v) => js_number(Some(v)),
        None => 0.0,
    };
    if !n.is_finite() || n == 0.0 {
        60
    } else {
        (n.trunc() as i64).clamp(1, 200)
    }
}

async fn actors_get(State(state): State<Arc<KernelState>>, req: Request) -> Response {
    let rid = request_id_of(&req);
    let q = parse_query(req.uri().query());
    let limit = clamp_limit(&q) as usize;
    let cache = ACTOR_CACHE.get_or_init(|| Mutex::new(None));
    let now = now_ms();
    let cached = {
        let g = cache.lock().unwrap_or_else(|e| e.into_inner());
        g.as_ref().and_then(|(at, items)| {
            if now - *at < 5 * 60_000 {
                Some(items.clone())
            } else {
                None
            }
        })
    };
    let all = match cached {
        Some(v) => v,
        None => {
            let rows = state
                .db
                .read(|conn| {
                    let mut stmt = conn.prepare(
                        "select nfo_actors from video_items where nfo_actors is not null and nfo_actors <> ''",
                    )?;
                    let mut out = Vec::new();
                    let mut rows = stmt.query([])?;
                    while let Some(r) = rows.next()? {
                        out.push(r.get::<_, Option<String>>(0)?.unwrap_or_default());
                    }
                    Ok(out)
                })
                .await;
            let rows = match rows {
                Ok(v) => v,
                Err(e) => return internal(&rid, e),
            };
            let mut items: Vec<ActorEntry> = Vec::new();
            let mut index: HashMap<String, usize> = HashMap::new();
            for text in rows {
                let mut seen: HashSet<String> = HashSet::new();
                for raw in parse_actor_names(Some(&text)) {
                    let key = actor_key(&raw);
                    if key.is_empty() || !seen.insert(key.clone()) {
                        continue;
                    }
                    if let Some(&i) = index.get(&key) {
                        items[i].count += 1;
                    } else {
                        index.insert(key.clone(), items.len());
                        items.push(ActorEntry {
                            name: raw,
                            key,
                            count: 1,
                        });
                    }
                }
            }
            items.sort_by(|a, b| {
                b.count
                    .cmp(&a.count)
                    .then_with(|| super::subtitles::locale_compare(&a.name, &b.name))
            });
            let mut g = cache.lock().unwrap_or_else(|e| e.into_inner());
            *g = Some((now, items.clone()));
            items
        }
    };
    let qraw = q.get("q").map(|v| js_string(Some(v))).unwrap_or_default();
    let qtrim = qraw.trim().to_string();
    let needle = actor_key(&qtrim);
    let lower = qtrim.to_lowercase();
    let hit: Vec<&ActorEntry> = if needle.is_empty() {
        all.iter().collect()
    } else {
        all.iter()
            .filter(|a| a.key.contains(&needle) || a.name.to_lowercase().contains(&lower))
            .collect()
    };
    let total = all.len();
    let slice: Vec<Value> = hit
        .into_iter()
        .take(limit)
        .map(|a| json!({ "name": a.name, "key": a.key, "count": a.count }))
        .collect();
    json_ok(json!({ "items": slice, "total": total }))
}

pub fn routes() -> axum::Router<Arc<KernelState>> {
    axum::Router::new().route("/api/v1/video/actors", get(actors_get))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actor_key_and_names() {
        assert_eq!(actor_key(" 三上 悠亜 "), "三上悠亚");
        assert_eq!(actor_key("あい"), "アイ");
        assert_eq!(actor_key("髙橋・Aya"), "高橋aya");
        assert_eq!(actor_key("Ａｙａ"), "aya");
        assert_eq!(
            parse_actor_names(Some("[\"a\",\" \",\"b\"]")),
            vec!["a", "b"]
        );
        assert_eq!(
            parse_actor_names(Some("a, b｜c/d、e")),
            vec!["a", "b", "c", "d", "e"]
        );
        assert_eq!(parse_actor_names(Some("[bad")), vec!["[bad"]);
    }
}

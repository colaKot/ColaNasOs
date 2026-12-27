//! GFriends 头像库补源任务：`video.actor.gfriendsThumbs`（迁移自
//! `actor-avatars-gfriends.ts`：Filetree.json 拉取/20h 缓存/HEAD 比长度、按 actorKey 精确
//! 匹配与候选挑选、写回 thumb_path 并清旧头像落盘记录、updated>0 时排头像缓存任务）。

#![allow(clippy::collapsible_if)]

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use colanas_core::queue::{FnHandler, TaskContext};
use colanas_http::state::KernelState;
use serde_json::{Value, json};

use crate::video::actor_avatars::encode_uri_component;
use crate::video::actors::actor_key;

const BASE: &str = "https://raw.githubusercontent.com/gfriends/gfriends/master/";
const TREE_URL: &str = "https://raw.githubusercontent.com/gfriends/gfriends/master/Filetree.json";
const TREE_TTL_MS: i64 = 20 * 3600 * 1000;
const HEAD_TIMEOUT_MS: u64 = 15_000;
const TREE_TIMEOUT_MS: u64 = 180_000;
const UA: &str = "Mozilla/5.0 (compatible; ColaNasOs/1.0)";

#[derive(Clone, Debug, PartialEq)]
struct Hit {
    group: String,
    file: String,
    t: String,
}

#[derive(Default)]
struct GfriendsStats {
    scanned: usize,
    matched: i64,
    updated: i64,
    unchanged: i64,
    offline: bool,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn now_secs() -> i64 {
    now_ms() / 1000
}

fn strip_ai_fix(file: &str) -> String {
    let low = file.to_ascii_lowercase();
    if low.starts_with("ai-fix-") {
        file[7..].to_string()
    } else {
        file.to_string()
    }
}

fn drop_ext(file: &str) -> String {
    let low = file.to_ascii_lowercase();
    for ext in [".jpeg", ".jpg", ".png", ".webp", ".gif", ".avif"] {
        if low.ends_with(ext) {
            return file[..file.len() - ext.len()].to_string();
        }
    }
    file.to_string()
}

fn read_meta(path: &Path) -> Option<(i64, i64, i64)> {
    let text = fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let size = v.get("size").and_then(|x| x.as_f64())?;
    if !size.is_finite() {
        return None;
    }
    let at = v.get("at").and_then(|x| x.as_i64()).unwrap_or(0);
    let total = v.get("total").and_then(|x| x.as_i64()).unwrap_or(0);
    Some((size as i64, at, total))
}

fn head_size(url: &str) -> Option<i64> {
    let agent = crate::system::with_outbound_proxy(
        ureq::AgentBuilder::new().timeout(Duration::from_millis(HEAD_TIMEOUT_MS)),
    )
    .build();
    let res = agent
        .request("HEAD", url)
        .set("user-agent", UA)
        .set("accept-encoding", "identity")
        .call()
        .ok()?;
    if res.status() < 200 || res.status() >= 300 {
        return None;
    }
    let len: i64 = res
        .header("content-length")
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    if len > 0 { Some(len) } else { None }
}

fn load_tree(state: &KernelState, force: bool) -> Option<(String, i64, bool)> {
    let dir = state.data_dir.join("actor-avatars").join("gfriends");
    let tree_file = dir.join("Filetree.json");
    let meta_file = dir.join("filetree.meta.json");
    let meta = read_meta(&meta_file);
    let has_cache = tree_file.exists() && meta.map(|m| m.0).unwrap_or(0) > 0;
    if has_cache && !force && now_ms() - meta.map(|m| m.1).unwrap_or(0) < TREE_TTL_MS {
        if let Ok(json) = fs::read_to_string(&tree_file) {
            return Some((json, meta.map(|m| m.2).unwrap_or(0), true));
        }
    }
    if has_cache && !force {
        let old_size = meta.map(|m| m.0).unwrap_or(0);
        if let Some(size) = head_size(TREE_URL)
            && size == old_size
        {
            let _ = fs::write(
                &meta_file,
                json!({"size": size, "at": now_ms(), "total": meta.map(|m| m.2).unwrap_or(0)})
                    .to_string(),
            );
            if let Ok(json) = fs::read_to_string(&tree_file)
                && !json.is_empty()
            {
                return Some((json, meta.map(|m| m.2).unwrap_or(0), true));
            }
        }
    }
    let agent = crate::system::with_outbound_proxy(
        ureq::AgentBuilder::new().timeout(Duration::from_millis(TREE_TIMEOUT_MS)),
    )
    .build();
    let fetched = (|| -> Result<(String, i64), String> {
        let res = agent
            .get(TREE_URL)
            .set("user-agent", UA)
            .set("accept-encoding", "identity")
            .call()
            .map_err(|e| e.to_string())?;
        if res.status() < 200 || res.status() >= 300 {
            return Err(format!("http {}", res.status()));
        }
        let json = res.into_string().map_err(|e| e.to_string())?;
        if json.trim().is_empty() {
            return Err("empty".into());
        }
        let parsed: Value = serde_json::from_str(&json).map_err(|e| e.to_string())?;
        let total = parsed
            .get("Information")
            .and_then(|i| i.get("TotalNum"))
            .and_then(|n| n.as_i64())
            .unwrap_or(0);
        Ok((json, total))
    })();
    match fetched {
        Ok((json, total)) => {
            let _ = fs::create_dir_all(&dir);
            let tmp = dir.join(format!("Filetree.json.{}.part", std::process::id()));
            let bytes = json.len() as i64;
            let _ = fs::write(&tmp, &json);
            let _ = fs::rename(&tmp, &tree_file);
            let _ = fs::write(
                &meta_file,
                json!({"size": bytes, "at": now_ms(), "total": total}).to_string(),
            );
            tracing::info!(bytes, total, "gfriends filetree downloaded");
            Some((json, total, false))
        }
        Err(e) => {
            tracing::warn!(err = %e, "gfriends filetree download failed");
            if !has_cache {
                return None;
            }
            fs::read_to_string(&tree_file)
                .ok()
                .filter(|s| !s.is_empty())
                .map(|json| (json, meta.map(|m| m.2).unwrap_or(0), true))
        }
    }
}

fn collect_hits(json: &str, want: &HashSet<String>) -> HashMap<String, Vec<Hit>> {
    let mut out: HashMap<String, Vec<Hit>> = HashMap::new();
    if want.is_empty() {
        return out;
    }
    let mut keys: HashSet<String> = HashSet::new();
    for name in want {
        let key = actor_key(name);
        if !key.is_empty() {
            keys.insert(key);
        }
    }
    if keys.is_empty() {
        return out;
    }
    let Ok(tree) = serde_json::from_str::<Value>(json) else {
        return out;
    };
    let Some(content) = tree.get("Content").and_then(|c| c.as_object()) else {
        return out;
    };
    for (group, items) in content {
        let Some(items) = items.as_object() else {
            continue;
        };
        for (display, value) in items {
            let key = actor_key(&drop_ext(display));
            if key.is_empty() || !keys.contains(&key) {
                continue;
            }
            let raw = match value {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            };
            let (file, query) = match raw.split_once('?') {
                Some((f, q)) => (f.to_string(), q.to_string()),
                None => (raw, String::new()),
            };
            if file.is_empty() {
                continue;
            }
            let t = query
                .split('&')
                .find_map(|seg| seg.strip_prefix("t="))
                .filter(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_digit()))
                .unwrap_or("")
                .to_string();
            out.entry(key).or_default().push(Hit {
                group: group.clone(),
                file,
                t,
            });
        }
    }
    out
}

fn t_num(t: &str) -> u64 {
    t.parse().unwrap_or(0)
}

fn pick_hit(hits: &[Hit], name: &str) -> Option<Hit> {
    if hits.is_empty() {
        return None;
    }
    let want = actor_key(name);
    let mut order: Vec<String> = Vec::new();
    let mut by_base: HashMap<String, Vec<Hit>> = HashMap::new();
    for hit in hits {
        let base = drop_ext(&strip_ai_fix(&hit.file));
        if base.is_empty() {
            continue;
        }
        if !by_base.contains_key(&base) {
            order.push(base.clone());
        }
        by_base.entry(base).or_default().push(hit.clone());
    }
    if order.is_empty() {
        return None;
    }
    let mut pool: Option<Vec<Hit>> = None;
    for base in &order {
        if actor_key(base) == want && !want.is_empty() {
            pool = by_base.get(base).cloned();
            break;
        }
    }
    if pool.is_none() {
        if order.len() > 1 {
            return None;
        }
        pool = by_base.get(&order[0]).cloned();
    }
    let pool = pool?;
    if pool.is_empty() {
        return None;
    }
    let plain: Vec<Hit> = pool
        .iter()
        .filter(|h| !h.file.to_ascii_lowercase().starts_with("ai-fix-"))
        .cloned()
        .collect();
    let from = if !plain.is_empty() { plain } else { pool };
    let mut best = from[0].clone();
    for h in from.iter().skip(1) {
        if t_num(&h.t) > t_num(&best.t) {
            best = h.clone();
        }
    }
    Some(best)
}

fn gfriends_url_of(hit: &Hit) -> String {
    let mut url = format!(
        "{}Content/{}/{}",
        BASE,
        encode_uri_component(&hit.group),
        encode_uri_component(&hit.file)
    );
    if !hit.t.is_empty() {
        url.push_str(&format!("?t={}", hit.t));
    }
    url
}

async fn fill_from_gfriends(
    state: &Arc<KernelState>,
    force: bool,
    ctx: &TaskContext,
) -> GfriendsStats {
    let rows = state
        .db
        .read(move |conn| {
            let mut stmt = conn.prepare(
                "select id, name, thumb_path from jp_actors \
                  where coalesce(thumb_path, '') = '' or thumb_path like ?1",
            )?;
            let mut rs = stmt.query([format!("{BASE}%")])?;
            let mut out: Vec<(String, String, Option<String>)> = Vec::new();
            while let Some(r) = rs.next()? {
                out.push((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(2)?,
                ));
            }
            Ok(out)
        })
        .await
        .unwrap_or_default();
    let mut stats = GfriendsStats {
        scanned: rows.len(),
        ..Default::default()
    };
    if rows.is_empty() {
        return stats;
    }
    let mut want: HashSet<String> = HashSet::new();
    for (_, name, _) in &rows {
        let key = actor_key(name);
        if !key.is_empty() {
            want.insert(key);
        }
    }
    let st = state.clone();
    let tree = tokio::task::spawn_blocking(move || load_tree(&st, force))
        .await
        .unwrap_or(None);
    let Some((tree_json, total, from_cache)) = tree else {
        stats.offline = true;
        return stats;
    };
    let hits = collect_hits(&tree_json, &want);
    let mut done = 0i64;
    let total_rows = rows.len() as i64;
    for (id, name, thumb_path) in &rows {
        let key = actor_key(name);
        let candidates = hits.get(&key).cloned().unwrap_or_default();
        if let Some(hit) = pick_hit(&candidates, name) {
            stats.matched += 1;
            let url = gfriends_url_of(&hit);
            let old = thumb_path.as_deref().unwrap_or("").trim().to_string();
            if old == url {
                stats.unchanged += 1;
            } else {
                let id2 = id.clone();
                let old_empty = old.is_empty();
                let updated = now_secs();
                let _ = state
                    .db
                    .write(move |tx| {
                        if old_empty {
                            tx.execute(
                                "update jp_actors set thumb_path = ?1, updated_at = ?2 where id = ?3",
                                rusqlite::params![&url, updated, &id2],
                            )?;
                        } else {
                            tx.execute(
                                "update jp_actors set thumb_path = ?1, avatar_file = null, \
                                 avatar_src = null, avatar_at = null, avatar_err = null, \
                                 updated_at = ?2 where id = ?3",
                                rusqlite::params![&url, updated, &id2],
                            )?;
                        }
                        Ok(())
                    })
                    .await;
                stats.updated += 1;
            }
        }
        done += 1;
        if done % 20 == 0 || done == total_rows {
            let pct = ((done as f64 / total_rows as f64) * 100.0).round();
            ctx.progress(pct, Some(done), Some(total_rows)).await;
        }
    }
    ctx.log(
        "info",
        "video.actor.gfriendsThumbs",
        Some(json!({
            "scanned": stats.scanned,
            "matched": stats.matched,
            "updated": stats.updated,
            "unchanged": stats.unchanged,
            "total": total,
            "cache": from_cache,
        })),
    );
    stats
}

pub(crate) fn register_tasks(state: &Arc<KernelState>) {
    let st = state.clone();
    let st_task = st.clone();
    let _ = st.queue.register(
        "video.actor.gfriendsThumbs",
        Arc::new(FnHandler(move |payload: Value, ctx: TaskContext| {
            let st = st_task.clone();
            async move {
                let force = matches!(payload.get("force"), Some(Value::Bool(true)));
                let r = fill_from_gfriends(&st, force, &ctx).await;
                if r.updated > 0 {
                    let _ = st
                        .queue
                        .enqueue_if_idle("video.actor.avatarCache", &json!({}), None, Some(1))
                        .await;
                }
                Ok(json!(r.updated))
            }
        })),
        false,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gfriends_helpers() {
        assert_eq!(strip_ai_fix("AI-Fix-abc.jpg"), "abc.jpg");
        assert_eq!(strip_ai_fix("ai-fix-abc.jpg"), "abc.jpg");
        assert_eq!(strip_ai_fix("abc.jpg"), "abc.jpg");
        assert_eq!(drop_ext("abc.JPG"), "abc");
        assert_eq!(drop_ext("abc.mp4"), "abc.mp4");
        let json = r#"{"Content":{"G1":{"Ami.jpg":"Ami.jpg?t=100","B.jpg":"AI-Fix-B.jpg?t=5&x=1"},
            "G2":{"Ami.jpg":"Ami2.jpg?t=200"}}}"#;
        let mut want = HashSet::new();
        want.insert("ami".to_string());
        want.insert("b".to_string());
        let hits = collect_hits(json, &want);
        assert_eq!(hits.get("ami").map(|v| v.len()), Some(2));
        let picked = pick_hit(hits.get("ami").unwrap(), "Ami").unwrap();
        // 精确同名 base=Ami 优先于另一个人的 Ami2
        assert_eq!(picked.group, "G1");
        assert_eq!(picked.file, "Ami.jpg");
        assert_eq!(picked.t, "100");
        assert_eq!(hits["ami"].len(), 2);
        let h = Hit {
            group: "G1".into(),
            file: "Ami.jpg".into(),
            t: "100".into(),
        };
        assert_eq!(
            gfriends_url_of(&h),
            "https://raw.githubusercontent.com/gfriends/gfriends/master/Content/G1/Ami.jpg?t=100"
        );
        let pool = vec![
            Hit {
                group: "G".into(),
                file: "AI-Fix-Ami.jpg".into(),
                t: "999".into(),
            },
            Hit {
                group: "G".into(),
                file: "Ami.jpg".into(),
                t: "100".into(),
            },
            Hit {
                group: "G".into(),
                file: "Ami.jpg".into(),
                t: "200".into(),
            },
        ];
        assert_eq!(pick_hit(&pool, "Ami").unwrap().t, "200");
        let multi = vec![
            Hit {
                group: "G".into(),
                file: "X1.jpg".into(),
                t: "1".into(),
            },
            Hit {
                group: "G".into(),
                file: "X2.jpg".into(),
                t: "1".into(),
            },
        ];
        assert!(pick_hit(&multi, "Ami").is_none());
        assert!(pick_hit(&[], "Ami").is_none());
    }
}

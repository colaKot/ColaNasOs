//! 演员头像回填任务：`video.actor.thumbs`（迁移自 `jp-links.ts#backfillActorThumbs`
//! 与 `nfo.ts#parseActorThumbs/findNfoFile/tagText/cleanText`）。
//!
//! 纯本地读盘：对仍无头像且 `nfo_source='nfo'` 的影片，定位同名/目录 NFO，解析
//! `<actor><name>…</name><thumb|photo>…</thumb|photo></actor>` 中 http(s) 头像地址，
//! 回填 jp_actors.thumb_path（仅空值）。不联网。

#![allow(clippy::collapsible_if)]

use std::collections::HashSet;
use std::fs;
use std::sync::Arc;

use colanas_core::json_util::js_string;
use colanas_core::queue::{FnHandler, TaskContext};
use colanas_http::state::KernelState;
use serde_json::{Value, json};

use crate::files::fs_root::{files_root, resolve_any_path};
use crate::video::actors::actor_key;
use crate::video::sidecars::find_nfo_file;

fn decode_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '&' {
            let mut j = i + 1;
            while j < chars.len() && j - i <= 12 && chars[j] != ';' {
                j += 1;
            }
            if j < chars.len() && chars[j] == ';' {
                let ent: String = chars[i + 1..j].iter().collect();
                let decoded = match ent.as_str() {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some(' '),
                    _ => {
                        if let Some(hex) = ent.strip_prefix("#x").or_else(|| ent.strip_prefix("#X"))
                        {
                            u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                        } else if let Some(dec) = ent.strip_prefix('#') {
                            dec.parse::<u32>().ok().and_then(char::from_u32)
                        } else {
                            None
                        }
                    }
                };
                if let Some(c) = decoded {
                    out.push(c);
                    i = j + 1;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn clean_text(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(inner) = trimmed.strip_prefix("<![CDATA[")
        && let Some(inner) = inner.strip_suffix("]]>")
    {
        return inner.trim().to_string();
    }
    let bytes = raw.as_bytes();
    let mut no_tags = String::with_capacity(raw.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            if let Some(rel) = raw[i..].find('>') {
                no_tags.push(' ');
                i += rel + 1;
                continue;
            }
        }
        let ch = raw[i..].chars().next().unwrap_or(' ');
        no_tags.push(ch);
        i += ch.len_utf8();
    }
    let decoded = decode_entities(&no_tags);
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn find_tag_text(xml: &str, tag: &str) -> Option<String> {
    let low = xml.to_ascii_lowercase();
    let needle = format!("<{tag}");
    let mut pos = 0usize;
    while let Some(rel) = low[pos..].find(&needle) {
        let p = pos + rel;
        let after = p + needle.len();
        let boundary_ok = low[after..]
            .chars()
            .next()
            .is_some_and(|c| c == '>' || c.is_whitespace());
        if boundary_ok && let Some(gt_rel) = low[after..].find('>') {
            let start = after + gt_rel + 1;
            let close = format!("</{tag}>");
            if let Some(end_rel) = low[start..].find(&close) {
                let text = clean_text(&xml[start..start + end_rel]);
                return if text.is_empty() { None } else { Some(text) };
            }
        }
        pos = after;
    }
    None
}

pub(crate) fn parse_actor_thumbs(xml: &str) -> Vec<(String, String)> {
    let low = xml.to_ascii_lowercase();
    let mut out: Vec<(String, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut pos = 0usize;
    while let Some(rel) = low[pos..].find("<actor") {
        let p = pos + rel;
        let after = p + 6;
        let boundary_ok = low[after..]
            .chars()
            .next()
            .is_some_and(|c| c == '>' || c.is_whitespace());
        if !boundary_ok {
            pos = after;
            continue;
        }
        let Some(gt_rel) = low[after..].find('>') else {
            break;
        };
        let start = after + gt_rel + 1;
        let Some(end_rel) = low[start..].find("</actor>") else {
            break;
        };
        let inner = &xml[start..start + end_rel];
        pos = start + end_rel + 8;
        let Some(name) = find_tag_text(inner, "name") else {
            continue;
        };
        let thumb = find_tag_text(inner, "thumb").or_else(|| find_tag_text(inner, "photo"));
        let Some(thumb) = thumb else {
            continue;
        };
        let tl = thumb.to_ascii_lowercase();
        if !tl.starts_with("http://") && !tl.starts_with("https://") {
            continue;
        }
        if seen.insert(name.clone()) {
            out.push((name, thumb));
        }
    }
    out
}

/// 启动 8s 后串行入队演员头像任务链（对齐 TS index.ts：background 开启时
/// gfriendsThumbs → tmdbThumbs → avatarCache；关闭时记录跳过日志）。
pub(crate) fn schedule_startup_chain(state: &Arc<KernelState>) {
    if !state.background.enabled {
        tracing::info!("[dev] 重叠模式：跳过影视演员头像启动任务");
        return;
    }
    if std::env::var("COLANAS_DISABLE_STARTUP_TASK_CHAIN")
        .ok()
        .as_deref()
        == Some("1")
    {
        tracing::info!("[test] COLANAS_DISABLE_STARTUP_TASK_CHAIN=1：跳过影视演员头像启动任务");
        return;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let st = state.clone();
    handle.spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(8)).await;
        let _ = st
            .queue
            .enqueue_if_idle("video.actor.gfriendsThumbs", &json!({}), None, Some(1))
            .await;
        let _ = st
            .queue
            .enqueue_if_idle("video.actor.tmdbThumbs", &json!({}), None, Some(1))
            .await;
        let _ = st
            .queue
            .enqueue_if_idle("video.actor.avatarCache", &json!({}), None, Some(1))
            .await;
    });
}

pub(crate) fn register_tasks(state: &Arc<KernelState>) {
    let st = state.clone();
    let st_task = st.clone();
    let _ = st.queue.register(
        "video.actor.thumbs",
        Arc::new(FnHandler(move |payload: Value, ctx: TaskContext| {
            let st = st_task.clone();
            async move {
                let library_id = payload
                    .get("libraryId")
                    .map(|v| js_string(Some(v)))
                    .unwrap_or_default();
                let rows = st
                    .db
                    .read(move |conn| {
                        let mut sql = String::from(
                            "select distinct i.id as item_id, i.rel_path \
                               from video_items i \
                               join jp_actor_items ai on ai.item_id = i.id \
                               join jp_actors a on a.id = ai.actor_id \
                              where coalesce(a.thumb_path, '') = '' \
                                and coalesce(i.nfo_source, '') = 'nfo'",
                        );
                        if !library_id.is_empty() {
                            sql.push_str(" and i.library_id = ?1");
                        }
                        sql.push_str(" limit 5000");
                        let mut stmt = conn.prepare(&sql)?;
                        let mut out: Vec<(String, String)> = Vec::new();
                        if library_id.is_empty() {
                            let mut rs = stmt.query([])?;
                            while let Some(r) = rs.next()? {
                                out.push((
                                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                                ));
                            }
                        } else {
                            let mut rs = stmt.query([&library_id])?;
                            while let Some(r) = rs.next()? {
                                out.push((
                                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                                ));
                            }
                        }
                        Ok(out)
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                let total = rows.len();
                if total == 0 {
                    ctx.log(
                        "info",
                        "video.actor.thumbs",
                        Some(json!({"scanned": 0, "updated": 0})),
                    );
                    return Ok(json!(0));
                }
                let root = files_root();
                let mut updated = 0i64;
                let mut done = 0i64;
                for (_, rel_path) in &rows {
                    done += 1;
                    let abs = match resolve_any_path(&root, Some(rel_path)) {
                        Ok(a) => a,
                        Err(_) => continue,
                    };
                    let Some(nfo) = find_nfo_file(&abs) else {
                        continue;
                    };
                    let Ok(bytes) = fs::read(&nfo) else {
                        continue;
                    };
                    let xml = String::from_utf8_lossy(&bytes).to_string();
                    let thumbs = parse_actor_thumbs(&xml);
                    let mut pairs: Vec<(String, String)> = Vec::new();
                    for (name, url) in thumbs {
                        let key = actor_key(&name);
                        if !key.is_empty() {
                            pairs.push((key, url));
                        }
                    }
                    if pairs.is_empty() {
                        continue;
                    }
                    let changed = st
                        .db
                        .write(move |tx| {
                            let mut n = 0i64;
                            for (key, url) in pairs {
                                n += tx.execute(
                                    "update jp_actors set thumb_path = ?1 where id = ?2 and coalesce(thumb_path, '') = ''",
                                    rusqlite::params![&url, &key],
                                )? as i64;
                            }
                            Ok(n)
                        })
                        .await
                        .unwrap_or(0);
                    updated += changed;
                    if done % 20 == 0 {
                        let pct = ((done as f64 / total as f64) * 100.0).round();
                        ctx.progress(pct, Some(done), Some(total as i64)).await;
                    }
                }
                let pct = if total > 0 {
                    ((done as f64 / total as f64) * 100.0).round()
                } else {
                    100.0
                };
                ctx.progress(pct, Some(done), Some(total as i64)).await;
                ctx.log(
                    "info",
                    "video.actor.thumbs",
                    Some(json!({"scanned": total, "updated": updated})),
                );
                Ok(json!(updated))
            }
        })),
        false,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_actor_thumbs_cases() {
        let xml = r#"<movie><actor><name>Alpha &amp; Co</name><thumb>https://x/a.jpg</thumb></actor>
            <actor><name>Beta</name><photo><![CDATA[http://x/b.png]]></photo></actor>
            <actor><name>Gamma</name><thumb>/local.jpg</thumb></actor>
            <actor><name>Alpha &amp; Co</name><thumb>https://x/other.jpg</thumb></actor>
            <actor><name>Delta</name></actor></movie>"#;
        let got = parse_actor_thumbs(xml);
        assert_eq!(
            got,
            vec![
                ("Alpha & Co".to_string(), "https://x/a.jpg".to_string()),
                ("Beta".to_string(), "http://x/b.png".to_string())
            ]
        );
        assert!(parse_actor_thumbs("<movie></movie>").is_empty());
        assert_eq!(clean_text("  <b>Hi</b> &amp;   there "), "Hi & there");
        assert_eq!(clean_text("<![CDATA[ raw <x> ]]>"), "raw <x>");
        assert_eq!(
            find_tag_text("<NAME class='a'>X&#65;</NAME>", "name"),
            Some("XA".into())
        );
    }
}

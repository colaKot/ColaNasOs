//! 其余确定性/可复用 video 任务处理器：`video.items.delete`、`video.actor.profile`。

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use colanas_core::json_util::js_number;
use colanas_core::queue::{FnHandler, TaskContext};
use colanas_http::state::KernelState;
use serde_json::{Value, json};

use crate::video::actor_profile::fetch_actor_profile_opts;
use crate::video::delete_ops::delete_video_items;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn now_secs() -> i64 {
    now_ms() / 1000
}

fn delete_payload_ids(payload: &Value) -> Vec<String> {
    payload
        .get("ids")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn task_error_message(done: usize, ids_len: usize, failed: &[Value]) -> Option<String> {
    if failed.is_empty() {
        return None;
    }
    let parts: Vec<String> = failed
        .iter()
        .take(3)
        .map(|f| {
            let path = f.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let base = path.rsplit('/').next().unwrap_or(path);
            let err = f.get("error").and_then(|v| v.as_str()).unwrap_or("");
            format!("{base} - {err}")
        })
        .collect();
    Some(format!(
        "{} 个文件没删掉（成功 {done}/{ids_len}）：{}",
        failed.len(),
        parts.join("；")
    ))
}

fn actor_profile_limit(payload: &Value) -> i64 {
    let n = js_number(payload.get("limit"));
    if !n.is_finite() || n == 0.0 {
        600
    } else {
        n.trunc().clamp(1.0, 20000.0) as i64
    }
}

pub(crate) fn register_tasks(state: &Arc<KernelState>) {
    let st = state.clone();
    let st_task = st.clone();
    let _ = st.queue.register(
        "video.items.delete",
        Arc::new(FnHandler(move |payload: Value, ctx: TaskContext| {
            let st = st_task.clone();
            async move {
                let ids = delete_payload_ids(&payload);
                if ids.is_empty() {
                    return Ok(json!(0));
                }
                let permanent = matches!(payload.get("permanent"), Some(Value::Bool(true)));
                let res = delete_video_items(&st, &ids, permanent).await?;
                let done = res
                    .get("done")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                let failed = res
                    .get("failed")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                ctx.progress(100.0, Some(done.len() as i64), Some(ids.len() as i64))
                    .await;
                if let Some(msg) = task_error_message(done.len(), ids.len(), &failed) {
                    ctx.log(
                        "warn",
                        "video.items.delete: partial failure",
                        Some(json!({
                            "requested": ids.len(),
                            "done": done.len(),
                            "failed": failed.len(),
                        })),
                    );
                    return Err(msg);
                }
                Ok(json!(done.len()))
            }
        })),
        false,
    );

    let st = state.clone();
    let st_task = st.clone();
    let _ = st.queue.register(
        "video.actor.profile",
        Arc::new(FnHandler(move |payload: Value, ctx: TaskContext| {
            let st = st_task.clone();
            async move {
                let limit = actor_profile_limit(&payload);
                let rows = st
                    .db
                    .read(move |conn| {
                        let mut stmt = conn.prepare(
                            "select a.id, a.name from jp_actors a \
                             left join jp_actor_items ai on ai.actor_id = a.id \
                             where coalesce(a.profile, '') = '' \
                             group by a.id, a.name \
                             order by count(ai.item_id) desc limit ?1",
                        )?;
                        let mut rs = stmt.query([limit])?;
                        let mut out: Vec<(String, String)> = Vec::new();
                        while let Some(r) = rs.next()? {
                            out.push((
                                r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                                r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                            ));
                        }
                        Ok(out)
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                let total = rows.len();
                if total == 0 {
                    return Ok(json!(0));
                }
                let data_dir = st.data_dir.to_string_lossy().to_string();
                let mut queue: VecDeque<(String, String)> = rows.into_iter().collect();
                let mut done = 0i64;
                let mut filled = 0i64;
                while let Some((id, name)) = queue.pop_front() {
                    let prof = fetch_actor_profile_opts(&data_dir, &name, false, 6000).await;
                    let body = match &prof {
                        Some(p) => p.clone(),
                        None => json!({
                            "key": id,
                            "name": name,
                            "avatarUrl": Value::Null,
                            "birthday": Value::Null,
                            "heightCm": Value::Null,
                            "bust": Value::Null,
                            "waist": Value::Null,
                            "hips": Value::Null,
                            "birthplace": Value::Null,
                            "source": [],
                            "fetchedAt": now_ms(),
                        }),
                    };
                    if let Some(p) = &prof {
                        let _ = p;
                        filled += 1;
                    }
                    let body_text = serde_json::to_string(&body).unwrap_or_else(|_| "{}".to_string());
                    let updated = now_secs();
                    let upd = st
                        .db
                        .write({
                            let id = id.clone();
                            let body_text = body_text.clone();
                            move |tx| {
                                tx.execute(
                                    "update jp_actors set profile = ?1, updated_at = ?2 where id = ?3",
                                    rusqlite::params![&body_text, updated, &id],
                                )?;
                                Ok(())
                            }
                        })
                        .await;
                    if upd.is_err() {
                        // 单个失败不阻塞整批
                    }
                    done += 1;
                    if done % 5 == 0 {
                        let pct = ((done as f64 / total as f64) * 100.0).round();
                        ctx.progress(pct, Some(done), Some(total as i64)).await;
                    }
                }
                ctx.log(
                    "info",
                    "video.actor.profile",
                    Some(json!({"total": total, "filled": filled})),
                );
                Ok(json!(filled))
            }
        })),
        false,
    );
}

/// 便于单测：仅用于暴露纯函数给测试模块。
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_and_limit_helpers() {
        let ids = delete_payload_ids(&json!({"ids": ["a", " ", 1, "b"]}));
        assert_eq!(ids, vec!["a", "b"]);
        let failed = vec![json!({"path": "dir/one.mkv", "error": "busy"})];
        assert_eq!(
            task_error_message(2, 3, &failed).as_deref(),
            Some("1 个文件没删掉（成功 2/3）：one.mkv - busy")
        );
        assert!(task_error_message(3, 3, &[]).is_none());
        assert_eq!(actor_profile_limit(&json!({})), 600);
        assert_eq!(actor_profile_limit(&json!({"limit": 0})), 600);
        assert_eq!(actor_profile_limit(&json!({"limit": 50000})), 20000);
        assert_eq!(actor_profile_limit(&json!({"limit": -3})), 1);
        assert_eq!(actor_profile_limit(&json!({"limit": 12})), 12);
    }
}

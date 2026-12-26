//! 演员头像本地化任务：`video.actor.avatarCache`（迁移自 `actor-avatars.ts#cacheActorAvatars`）。
//!
//! 取 `jp_actors` 中有 NFO 头像或 profile 含 avatarUrl 的演员（按 avatar_at 升序、updated_at 降序），
//! 跳过已落盘与失败冷却期内（30 分钟）的条目，逐条调用 `ensure_actor_avatar` 下载落盘并上报进度。

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use colanas_core::json_util::js_number;
use colanas_core::queue::{FnHandler, TaskContext};
use colanas_http::state::KernelState;
use serde_json::{Value, json};

use crate::video::actor_avatar_route::{
    AvatarRow, FETCH_TIMEOUT_MS, RETRY_AFTER_MS, ensure_actor_avatar, local_avatar_path,
    source_url_of,
};

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn avatar_cache_limit(payload: &Value) -> i64 {
    let n = js_number(payload.get("limit"));
    if !n.is_finite() || n == 0.0 {
        5000
    } else {
        n.trunc().clamp(1.0, 200000.0) as i64
    }
}

fn needs_download(row: &AvatarRow, has_local: bool, now_ms: i64) -> bool {
    if has_local {
        return false;
    }
    let err_at = row.avatar_err.unwrap_or(0).max(0) * 1000;
    if err_at > 0 && now_ms - err_at < RETRY_AFTER_MS {
        return false;
    }
    source_url_of(row).is_some()
}

pub(crate) fn register_tasks(state: &Arc<KernelState>) {
    let st = state.clone();
    let st_task = st.clone();
    let _ = st.queue.register(
        "video.actor.avatarCache",
        Arc::new(FnHandler(move |payload: Value, ctx: TaskContext| {
            let st = st_task.clone();
            async move {
                let limit = avatar_cache_limit(&payload);
                let rows = st
                    .db
                    .read(move |conn| {
                        let mut stmt = conn.prepare(
                            "select id, thumb_path, avatar_file, avatar_err, profile from jp_actors \
                              where coalesce(thumb_path, '') <> '' or coalesce(profile, '') like '%avatarUrl%' \
                              order by coalesce(avatar_at, 0) asc, updated_at desc limit ?1",
                        )?;
                        let mut rs = stmt.query([limit])?;
                        let mut out: Vec<(String, AvatarRow)> = Vec::new();
                        while let Some(r) = rs.next()? {
                            out.push((
                                r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                                AvatarRow {
                                    thumb_path: r.get(1)?,
                                    avatar_file: r.get(2)?,
                                    avatar_err: r.get(3)?,
                                    profile: r.get(4)?,
                                },
                            ));
                        }
                        Ok(out)
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                let now = now_ms();
                let mut cached = 0i64;
                let mut todo: Vec<String> = Vec::new();
                for (id, row) in &rows {
                    let has_local = local_avatar_path(&st.data_dir, row).is_some();
                    if has_local {
                        cached += 1;
                        continue;
                    }
                    if needs_download(row, false, now) {
                        todo.push(id.clone());
                    }
                }
                let total = todo.len();
                ctx.progress(0.0, Some(0), Some(total as i64)).await;
                let mut done = 0i64;
                let mut saved = 0i64;
                let mut failed = 0i64;
                // 顺序下载（TS 默认并发 4；ensure_actor_avatar 自带落盘与状态回写）。
                for id in &todo {
                    let got = ensure_actor_avatar(&st, id, false, FETCH_TIMEOUT_MS).await;
                    if got.is_some() {
                        saved += 1;
                    } else {
                        failed += 1;
                    }
                    done += 1;
                    if done % 5 == 0 || done == total as i64 {
                        let pct = if total > 0 {
                            ((done as f64 / total as f64) * 100.0).round()
                        } else {
                            100.0
                        };
                        ctx.progress(pct, Some(done), Some(total as i64)).await;
                    }
                }
                ctx.log(
                    "info",
                    "video.actor.avatarCache",
                    Some(json!({
                        "total": total,
                        "saved": saved,
                        "failed": failed,
                        "cached": cached,
                    })),
                );
                Ok(json!(saved))
            }
        })),
        false,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_and_need_download() {
        assert_eq!(avatar_cache_limit(&json!({})), 5000);
        assert_eq!(avatar_cache_limit(&json!({"limit": 0})), 5000);
        assert_eq!(avatar_cache_limit(&json!({"limit": 999999})), 200000);
        assert_eq!(avatar_cache_limit(&json!({"limit": 12})), 12);
        let row = AvatarRow {
            thumb_path: Some("https://x/a.jpg".into()),
            avatar_file: None,
            avatar_err: None,
            profile: None,
        };
        let now = 100_000_000i64;
        assert!(needs_download(&row, false, now));
        assert!(!needs_download(&row, true, now));
        let mut err_row = row.clone();
        err_row.avatar_err = Some((now / 1000) - 60);
        assert!(!needs_download(&err_row, false, now));
        err_row.avatar_err = Some((now / 1000) - 3600);
        assert!(needs_download(&err_row, false, now));
        let empty = AvatarRow::default();
        assert!(!needs_download(&empty, false, now));
    }
}

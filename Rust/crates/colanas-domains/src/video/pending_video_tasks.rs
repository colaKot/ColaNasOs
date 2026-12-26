//! `video.scan` 任务处理器：调用 `scan_engine::scan_library_basic` 做本地视频基础扫描，
//! 并接入扫描后任务联动（库开关决定 auto_scrape / trickplay / subtitle.fetch 入队）。

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use colanas_core::json_util::js_string;
use colanas_core::queue::{FnHandler, TaskContext};
use colanas_http::state::KernelState;
use serde_json::{Value, json};

use crate::video::auto_scrape::select_candidates;
use crate::video::scan_engine::scan_library_basic;
use crate::video::settings::trickplay_enabled;
use crate::video::sources::load_library;

fn library_id_of(payload: &Value) -> String {
    payload
        .get("libraryId")
        .map(|v| js_string(Some(v)))
        .unwrap_or_default()
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub(crate) fn register_tasks(state: &Arc<KernelState>) {
    let st = state.clone();
    let st_task = st.clone();
    let _ = st.queue.register(
        "video.scan",
        Arc::new(FnHandler(move |payload: Value, ctx: TaskContext| {
            let st = st_task.clone();
            async move {
                let library_id = library_id_of(&payload);
                if library_id.is_empty() {
                    return Ok(json!(0));
                }
                let lib = st
                    .db
                    .read({
                        let library_id = library_id.clone();
                        move |conn| load_library(conn, &library_id).map_err(colanas_db::DbError::from)
                    })
                    .await
                    .ok()
                    .flatten();
                let Some(lib) = lib else {
                    return Ok(json!(0));
                };
                let flags: (Option<i64>, Option<i64>) = st
                    .db
                    .read({
                        let library_id = library_id.clone();
                        move |conn| {
                            let mut stmt = conn.prepare(
                                "select auto_scrape, auto_subtitle from video_libraries where id = ?1",
                            )?;
                            let mut rows = stmt.query([&library_id])?;
                            match rows.next()? {
                                Some(r) => Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, Option<i64>>(1)?)),
                                None => Ok((None, None)),
                            }
                        }
                    })
                    .await
                    .unwrap_or((None, None));
                ctx.progress(5.0, None, None).await;
                let r = scan_library_basic(&st, &lib, 200000, true).await;
                ctx.log(
                    "info",
                    "video.scan done",
                    Some(json!({
                        "libraryId": library_id,
                        "videos": r.videos,
                        "images": r.images,
                        "added": r.added,
                        "updated": r.updated,
                        "skipped": r.skipped,
                        "probed": r.probed,
                        "nfoFilled": r.nfo_filled,
                        "missing": r.missing,
                        "pruned": r.pruned,
                        "errors": r.errors.len(),
                    })),
                );
                if ctx.is_canceled().await {
                    return Ok(json!(r.added + r.updated));
                }
                let auto_scrape = flags.0.unwrap_or(0) == 1;
                let auto_subtitle = flags.1.unwrap_or(0) == 1;
                if auto_scrape {
                    let pending = if r.added > 0 {
                        true
                    } else {
                        let cutoff = now_secs() - 7 * 86_400;
                        let id2 = library_id.clone();
                        st.db
                            .read(move |conn| {
                                select_candidates(conn, &id2, 1, cutoff)
                                    .map(|v| !v.is_empty())
                                    .map_err(colanas_db::DbError::from)
                            })
                            .await
                            .unwrap_or(false)
                    };
                    if pending {
                        let _ = st
                            .queue
                            .enqueue_if_idle(
                                "video.scrape.auto",
                                &json!({"libraryId": library_id}),
                                None,
                                Some(1),
                            )
                            .await;
                    }
                }
                if trickplay_enabled(&st) {
                    let _ = st
                        .queue
                        .enqueue_if_idle(
                            "video.trickplay",
                            &json!({"libraryId": library_id}),
                            None,
                            Some(2),
                        )
                        .await;
                }
                if auto_subtitle && r.added > 0 {
                    let _ = st
                        .queue
                        .enqueue_if_idle(
                            "video.subtitle.fetch",
                            &json!({"libraryId": library_id}),
                            None,
                            Some(2),
                        )
                        .await;
                }
                ctx.progress(100.0, None, None).await;
                Ok(json!(r.added + r.updated))
            }
        })),
        false,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_id_payload() {
        assert_eq!(library_id_of(&json!({"libraryId": "lib1"})), "lib1");
        assert_eq!(library_id_of(&json!({"libraryId": 0})), "0");
        assert_eq!(library_id_of(&json!({})), "");
        assert_eq!(library_id_of(&Value::Null), "");
    }
}

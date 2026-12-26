//! `video.scan` 任务处理器（门禁占位）。
//!
//! 真实 `scanVideoLibrary` 引擎尚未迁移：libraryId 为空或库不存在直接返回 0；
//! 库存在时写 warn 日志 `scan_engine_unmigrated` 并返回 0，避免队列把未迁移任务报成未知任务。

use std::sync::Arc;

use colanas_core::json_util::js_string;
use colanas_core::queue::{FnHandler, TaskContext};
use colanas_http::state::KernelState;
use serde_json::{Value, json};

fn library_id_of(payload: &Value) -> String {
    payload
        .get("libraryId")
        .map(|v| js_string(Some(v)))
        .unwrap_or_default()
}

pub(crate) fn register_tasks(state: &Arc<KernelState>) {
    let st = state.clone();
    let st_task = st.clone();
    let _ = st.queue.register(
        "video.scan",
        Arc::new(FnHandler(move |payload: Value, _ctx: TaskContext| {
            let st = st_task.clone();
            async move {
                let library_id = library_id_of(&payload);
                if library_id.is_empty() {
                    return Ok(json!(0));
                }
                let exists = st
                    .db
                    .read({
                        let library_id = library_id.clone();
                        move |conn| {
                            let mut stmt =
                                conn.prepare("select 1 from video_libraries where id = ?1")?;
                            let mut rows = stmt.query([&library_id])?;
                            Ok(rows.next()?.is_some())
                        }
                    })
                    .await
                    .unwrap_or(false);
                if !exists {
                    return Ok(json!(0));
                }
                tracing::warn!(
                    library = %library_id,
                    "video.scan task: scan_engine_unmigrated"
                );
                Ok(json!(0))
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

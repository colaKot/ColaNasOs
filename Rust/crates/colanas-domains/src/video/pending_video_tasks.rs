//! 剩余两种 video 任务处理器：`video.scan`、`video.trickplay`（仅门禁与占位注册）。
//!
//! 真实引擎尚未迁移：
//! - `video.scan` 依赖 `scan.ts#scanVideoLibrary`（目录遍历、ffprobe、NFO/海报、入库/清理、任务联动）；
//! - `video.trickplay` 依赖 `trickplay.ts#runTrickplayForLibrary/importExternalTrickplay`（抽帧雪碧图与导入）。
//!
//! 本片先按 TS 的 payload / 开关前置条件做确定性门禁：不满足直接返回 0；满足时记录
//! warn 日志并返回 0（无入库/无生成结果），避免队列把未迁移任务当作未知任务报错。

use std::sync::Arc;

use colanas_core::json_util::js_string;
use colanas_core::queue::{FnHandler, TaskContext};
use colanas_http::state::KernelState;
use serde_json::{Value, json};

use crate::video::settings::trickplay_enabled;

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

    let st = state.clone();
    let st_task = st.clone();
    let _ = st.queue.register(
        "video.trickplay",
        Arc::new(FnHandler(move |payload: Value, _ctx: TaskContext| {
            let st = st_task.clone();
            async move {
                if !trickplay_enabled(&st) {
                    return Ok(json!(0));
                }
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
                    "video.trickplay task: trickplay_engine_unmigrated"
                );
                Ok(json!(0))
            }
        })),
        true,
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

//! `video.scan` 任务处理器：调用 `scan_engine::scan_library_basic` 做本地视频基础扫描，
//! 返回 added + updated；扫描后联动（auto_scrape / trickplay / subtitle 入队）与进度上报待补。

use std::sync::Arc;

use colanas_core::json_util::js_string;
use colanas_core::queue::{FnHandler, TaskContext};
use colanas_http::state::KernelState;
use serde_json::{Value, json};

use crate::video::scan_engine::scan_library_basic;
use crate::video::sources::load_library;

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
                let lib = st
                    .db
                    .read({
                        let library_id = library_id.clone();
                        move |conn| {
                            load_library(conn, &library_id).map_err(colanas_db::DbError::from)
                        }
                    })
                    .await
                    .ok()
                    .flatten();
                let Some(lib) = lib else {
                    return Ok(json!(0));
                };
                let r = scan_library_basic(&st, &lib, 200000, true).await;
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

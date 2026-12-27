//! 自动刮削任务：`video.scrape.auto`（迁移自 `video/index.ts` 对应处理器）。
//!
//! 一次最多补 batch 条、不递归续跑：候选为库内 `coalesce(match_nfo,1)<>0` 且
//! (`nfo_updated_at is null` 或 `nfo_source='none'` 且超过 7 天重试窗口) 的条目，
//! 按 created_at desc, id desc 取前 batch 条。逐条调用 `scrape_engine::scrape_item`
//! （番号源/TMDB 真实联网编排）；notfound 回写 nfo_updated_at 使其退出候选集。

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use colanas_core::json_util::js_number;
use colanas_core::queue::{FnHandler, TaskContext};
use colanas_http::state::KernelState;
use rusqlite::params_from_iter;
use rusqlite::types::Value as SqlValue;
use serde_json::{Value, json};

use crate::video::scrape_engine::{ScrapeOptions, scrape_item};

const SCRAPE_RETRY_DAYS: i64 = 7;

pub(crate) fn auto_scrape_gate(auto_scrape: Option<i64>, scrape_enabled: Option<i64>) -> bool {
    auto_scrape.unwrap_or(0) == 1 && scrape_enabled.unwrap_or(0) != 0
}

pub(crate) fn select_candidates(
    conn: &rusqlite::Connection,
    library_id: &str,
    batch: i64,
    cutoff: i64,
) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "select id from video_items \
          where library_id = ?1 \
            and coalesce(match_nfo, 1) <> 0 \
            and (nfo_updated_at is null \
                 or (coalesce(nfo_source, 'none') = 'none' and nfo_updated_at < ?2)) \
          order by created_at desc, id desc limit ?3",
    )?;
    let params = [
        SqlValue::Text(library_id.to_string()),
        SqlValue::Integer(cutoff),
        SqlValue::Integer(batch),
    ];
    let rows = stmt.query_map(params_from_iter(params.iter()), |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

pub(crate) fn has_pending_scrape(
    conn: &rusqlite::Connection,
    library_id: &str,
    cutoff: i64,
) -> rusqlite::Result<bool> {
    let mut stmt = conn.prepare(
        "select 1 from video_items \
          where library_id = ?1 \
            and media_type = 'video' \
            and coalesce(match_nfo, 1) <> 0 \
            and (nfo_updated_at is null \
                 or (coalesce(nfo_source, 'none') = 'none' and nfo_updated_at < ?2)) \
          limit 1",
    )?;
    let mut rows = stmt.query(rusqlite::params![library_id, cutoff])?;
    Ok(rows.next()?.is_some())
}

pub(crate) fn register_tasks(state: &Arc<KernelState>) {
    let st = state.clone();
    let st_task = st.clone();
    let _ = st.queue.register(
        "video.scrape.auto",
        Arc::new(FnHandler(move |payload: Value, ctx: TaskContext| {
            let st = st_task.clone();
            async move {
                let library_id = payload
                    .get("libraryId")
                    .map(|v| colanas_core::json_util::js_string(Some(v)))
                    .unwrap_or_default();
                if library_id.is_empty() {
                    return Ok(json!(0));
                }
                let batch_n = js_number(payload.get("batch"));
                let batch = if !batch_n.is_finite() || batch_n == 0.0 {
                    30
                } else {
                    batch_n.trunc().clamp(1.0, 200.0) as i64
                };
                let now_sec = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                let cutoff = now_sec - SCRAPE_RETRY_DAYS * 86_400;
                let lib = st
                    .db
                    .read({
                        let library_id = library_id.clone();
                        move |conn| {
                            let mut stmt = conn.prepare(
                                "select auto_scrape, scrape_enabled from video_libraries where id = ?1",
                            )?;
                            let mut rows = stmt.query([&library_id])?;
                            match rows.next()? {
                                Some(r) => Ok(Some((
                                    r.get::<_, Option<i64>>(0)?,
                                    r.get::<_, Option<i64>>(1)?,
                                ))),
                                None => Ok(None),
                            }
                        }
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                let Some((auto_scrape, scrape_enabled)) = lib else {
                    return Ok(json!(0));
                };
                if !auto_scrape_gate(auto_scrape, scrape_enabled) {
                    return Ok(json!(0));
                }
                let candidates = st
                    .db
                    .read({
                        let library_id = library_id.clone();
                        move |conn| {
                            select_candidates(conn, &library_id, batch, cutoff)
                                .map_err(colanas_db::DbError::from)
                        }
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                let mut done = 0i64;
                let total = candidates.len();
                for (i, id) in candidates.iter().enumerate() {
                    let pct = if total > 0 {
                        ((i as f64 / total as f64) * 100.0).round()
                    } else {
                        0.0
                    };
                    ctx.progress(pct, Some(i as i64), Some(total as i64)).await;
                    match scrape_item(&st, id, &ScrapeOptions::default()).await {
                        Ok(out) => {
                            if out.status == "scraped" {
                                done += 1;
                            } else if out.status == "notfound" {
                                let _ = st
                                    .db
                                    .write({
                                        let id = id.clone();
                                        move |tx| {
                                            tx.execute(
                                                "update video_items set nfo_updated_at = ?1 where id = ?2",
                                                rusqlite::params![now_sec, &id],
                                            )?;
                                            Ok(())
                                        }
                                    })
                                    .await;
                            }
                        }
                        Err(e) => {
                            ctx.log(
                                "warn",
                                "video.scrape.auto: item failed",
                                Some(json!({"err": e, "itemId": id})),
                            );
                        }
                    }
                }
                Ok(json!(done))
            }
        })),
        false,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem_db() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "create table video_libraries (id text primary key, auto_scrape integer, scrape_enabled integer);
             create table video_items (id text primary key, library_id text, match_nfo integer, nfo_updated_at integer, nfo_source text, created_at integer, media_type text default 'video');
             insert into video_libraries values ('lib1',1,1),('lib2',0,1),('lib3',1,0);
             insert into video_items (id,library_id,match_nfo,nfo_updated_at,nfo_source,created_at) values
               ('a','lib1',1,null,'none',100),
               ('b','lib1',1,50,'none',200),
               ('c','lib1',1,99,'none',300),
               ('d','lib1',1,50,'nfo',400),
               ('e','lib1',0,null,'none',500),
               ('f','lib1',null,60,'none',200),
               ('g','lib1',1,null,'nfo',100);
             insert into video_items values ('h','lib2',1,null,'none',1,'image');",
        )
        .unwrap();
        conn
    }

    #[test]
    fn gate_and_candidate_sql() {
        assert!(auto_scrape_gate(Some(1), Some(1)));
        assert!(!auto_scrape_gate(Some(1), None));
        assert!(!auto_scrape_gate(Some(1), Some(0)));
        assert!(!auto_scrape_gate(Some(0), Some(1)));
        assert!(!auto_scrape_gate(None, Some(1)));
        let conn = mem_db();
        // cutoff=80：b(50 none) 与 f(60 none) 超窗可入候选；c(99) 未超窗；d 非 none；e 已排除
        let ids = select_candidates(&conn, "lib1", 30, 80).unwrap();
        // 排序 created_at desc, id desc：f(200) > b(200)（同 created 时 f 在前）? 仅 f/b 同 created=200，id desc -> f 先
        assert_eq!(ids, vec!["f", "b", "g", "a"]);
        let limited = select_candidates(&conn, "lib1", 2, 80).unwrap();
        assert_eq!(limited, vec!["f", "b"]);
        assert!(select_candidates(&conn, "nope", 30, 80).unwrap().is_empty());
        assert!(has_pending_scrape(&conn, "lib1", 80).unwrap());
        assert!(!has_pending_scrape(&conn, "lib2", 80).unwrap());
        assert!(!has_pending_scrape(&conn, "nope", 80).unwrap());
    }
}

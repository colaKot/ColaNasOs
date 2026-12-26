//! 刮削进度统计：`video/scrape.progress` 任务处理器（迁移自 `scrape-stats.ts`）。
//!
//! 只读本地库：按 `library_id` 汇总视频条目总数、已刮（nfo_source ∈ nfo/tmdb）、
//! 中字标记（chinese_sub）、外挂字幕（has_subtitle）与无中字无字幕数量，
//! 写 `video_scrape_stats`（按 day 覆盖当天一行）。

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use colanas_core::queue::{FnHandler, TaskContext};
use colanas_db::DbError;
use colanas_http::state::KernelState;
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LibStat {
    pub id: String,
    pub name: String,
    pub total: i64,
    pub scraped: i64,
    pub unscraped: i64,
    pub no_c_no_sub: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ScrapeStats {
    pub day: String,
    pub total: i64,
    pub scraped: i64,
    pub unscraped: i64,
    pub with_c: i64,
    pub with_sub: i64,
    pub no_c_no_sub: i64,
    pub by_library: Vec<LibStat>,
    pub created_at: i64,
}

#[cfg(windows)]
fn local_day(now_ms: i64) -> String {
    #[repr(C)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLocalTime(lp_system_time: *mut SystemTime);
    }
    let _ = now_ms;
    let mut st = SystemTime {
        year: 1970,
        month: 1,
        day_of_week: 0,
        day: 1,
        hour: 0,
        minute: 0,
        second: 0,
        milliseconds: 0,
    };
    unsafe { GetLocalTime(&mut st) };
    format!("{:04}-{:02}-{:02}", st.year, st.month, st.day)
}

#[cfg(not(windows))]
fn local_day(now_ms: i64) -> String {
    let d = now_ms.div_euclid(86_400_000);
    let (y, m, day) = civil_from_days(d);
    format!("{y:04}-{m:02}-{day:02}")
}

#[cfg(not(windows))]
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub(crate) fn compute_scrape_stats(
    conn: &rusqlite::Connection,
    now_ms: i64,
) -> rusqlite::Result<ScrapeStats> {
    let mut names = std::collections::HashMap::new();
    {
        let mut stmt = conn.prepare("select id, name from video_libraries")?;
        let mut rs = stmt.query([])?;
        while let Some(r) = rs.next()? {
            let id: String = r.get(0)?;
            let name: String = r
                .get::<_, Option<String>>(1)
                .unwrap_or_default()
                .unwrap_or_default();
            names.insert(id, name);
        }
    }
    let mut stmt = conn
        .prepare(
            "select library_id, \
                count(*) as total, \
                sum(case when coalesce(nfo_source, '') in ('nfo', 'tmdb') then 1 else 0 end) as scraped, \
                sum(case when coalesce(chinese_sub, 0) = 1 then 1 else 0 end) as with_c, \
                sum(case when coalesce(has_subtitle, 0) = 1 then 1 else 0 end) as with_sub, \
                sum(case when coalesce(chinese_sub, 0) = 0 and coalesce(has_subtitle, 0) = 0 then 1 else 0 end) as no_c_no_sub \
             from video_items where media_type = 'video' group by library_id",
        )
        ?;
    let mut rows = stmt.query([])?;
    let mut by_library: Vec<LibStat> = Vec::new();
    let mut with_c = 0i64;
    let mut with_sub = 0i64;
    while let Some(r) = rows.next()? {
        let raw_id: Option<String> = r.get(0)?;
        let id = raw_id.unwrap_or_default();
        let total: i64 = r.get::<_, Option<i64>>(1)?.unwrap_or(0);
        let scraped: i64 = r.get::<_, Option<i64>>(2)?.unwrap_or(0);
        let wc: i64 = r.get::<_, Option<i64>>(3)?.unwrap_or(0);
        let ws: i64 = r.get::<_, Option<i64>>(4)?.unwrap_or(0);
        let nns: i64 = r.get::<_, Option<i64>>(5)?.unwrap_or(0);
        with_c += wc;
        with_sub += ws;
        let name = names.get(&id).cloned().unwrap_or_else(|| id.clone());
        by_library.push(LibStat {
            id,
            name,
            total,
            scraped,
            unscraped: (total - scraped).max(0),
            no_c_no_sub: nns,
        });
    }
    by_library.sort_by_key(|a| std::cmp::Reverse(a.unscraped));
    let total = by_library.iter().map(|r| r.total).sum();
    let scraped = by_library.iter().map(|r| r.scraped).sum();
    let unscraped = by_library.iter().map(|r| r.unscraped).sum();
    let no_c_no_sub = by_library.iter().map(|r| r.no_c_no_sub).sum();
    Ok(ScrapeStats {
        day: local_day(now_ms),
        total,
        scraped,
        unscraped,
        with_c,
        with_sub,
        no_c_no_sub,
        by_library,
        created_at: now_ms,
    })
}

pub(crate) fn save_scrape_stats(
    conn: &rusqlite::Connection,
    s: &ScrapeStats,
) -> rusqlite::Result<()> {
    let detail = Value::Array(
        s.by_library
            .iter()
            .map(|l| {
                json!({
                    "id": l.id,
                    "name": l.name,
                    "total": l.total,
                    "scraped": l.scraped,
                    "unscraped": l.unscraped,
                    "noCNoSub": l.no_c_no_sub,
                })
            })
            .collect(),
    );
    conn.execute(
        "insert into video_scrape_stats \
          (day, total, scraped, unscraped, with_c, with_sub, no_c_no_sub, detail, created_at) \
         values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
         on conflict(day) do update set \
          total = excluded.total, scraped = excluded.scraped, unscraped = excluded.unscraped, \
          with_c = excluded.with_c, with_sub = excluded.with_sub, \
          no_c_no_sub = excluded.no_c_no_sub, detail = excluded.detail, \
          created_at = excluded.created_at",
        rusqlite::params![
            s.day,
            s.total,
            s.scraped,
            s.unscraped,
            s.with_c,
            s.with_sub,
            s.no_c_no_sub,
            detail.to_string(),
            s.created_at
        ],
    )?;
    Ok(())
}

/// 注册 `video.scrape.progress` 任务处理器（幂等）。
pub(crate) fn register_tasks(state: &Arc<KernelState>) {
    let st = state.clone();
    let st_task = st.clone();
    let _ = st.queue.register(
        "video.scrape.progress",
        Arc::new(FnHandler(move |_payload: Value, ctx: TaskContext| {
            let st = st_task.clone();
            async move {
                let now_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                let stats = st
                    .db
                    .read(move |conn| compute_scrape_stats(conn, now_ms).map_err(DbError::from))
                    .await
                    .map_err(|e| e.to_string())?;
                let saved = stats.clone();
                st.db
                    .write(move |tx| save_scrape_stats(tx, &saved).map_err(DbError::from))
                    .await
                    .map_err(|e| e.to_string())?;
                let pct = if stats.total > 0 {
                    ((stats.scraped as f64 / stats.total as f64) * 100.0).round()
                } else {
                    100.0
                };
                ctx.progress(pct, Some(stats.scraped), Some(stats.total))
                    .await;
                ctx.log(
                    "info",
                    "video.scrape.progress",
                    Some(json!({
                        "scraped": stats.scraped,
                        "unscraped": stats.unscraped,
                        "noCNoSub": stats.no_c_no_sub,
                    })),
                );
                Ok(json!(1))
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
            "create table video_libraries (id text primary key, name text);
             create table video_items (library_id text, media_type text, nfo_source text, chinese_sub integer, has_subtitle integer);
             create table video_scrape_stats (day text primary key, total integer, scraped integer, unscraped integer, with_c integer, with_sub integer, no_c_no_sub integer, detail text, created_at integer);",
        )
        .unwrap();
        conn
    }

    #[test]
    fn compute_and_save_stats() {
        let conn = mem_db();
        conn.execute_batch(
            "insert into video_libraries values ('lib1','库一'),('lib2','库二');
             insert into video_items values
               ('lib1','video','nfo',0,0),
               ('lib1','video','tmdb',1,0),
               ('lib1','video','none',0,1),
               ('lib1','image','nfo',0,0),
               ('lib2','video',null,1,1),
               ('lib2','video','none',0,0),
               ('lib3','video','nfo',0,0);",
        )
        .unwrap();
        let s = compute_scrape_stats(&conn, 1_700_000_000_000).unwrap();
        assert_eq!(s.total, 6);
        assert_eq!(s.scraped, 3);
        assert_eq!(s.unscraped, 3);
        assert_eq!(s.with_c, 2);
        assert_eq!(s.with_sub, 2);
        assert_eq!(s.no_c_no_sub, 3);
        assert_eq!(s.by_library[0].id, "lib2");
        assert_eq!(s.by_library[0].name, "库二");
        let lib1 = s.by_library.iter().find(|l| l.id == "lib1").unwrap();
        assert_eq!(
            (lib1.total, lib1.scraped, lib1.unscraped, lib1.no_c_no_sub),
            (3, 2, 1, 1)
        );
        assert_eq!(s.day.len(), 10);
        save_scrape_stats(&conn, &s).unwrap();
        let (total, scraped, detail): (i64, i64, String) = conn
            .query_row(
                "select total, scraped, detail from video_scrape_stats where day = ?1",
                [&s.day],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!((total, scraped), (6, 3));
        assert!(detail.contains("\"id\":\"lib1\""));
        // 同日覆盖不新增行
        let mut s2 = s.clone();
        s2.total = 99;
        save_scrape_stats(&conn, &s2).unwrap();
        let n: i64 = conn
            .query_row("select count(*) from video_scrape_stats", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
        let total2: i64 = conn
            .query_row("select total from video_scrape_stats", [], |r| r.get(0))
            .unwrap();
        assert_eq!(total2, 99);
    }
}

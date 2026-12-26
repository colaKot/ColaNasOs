//! 视频域每日定时器（迁移自 `routes/settings.ts` 的 setInterval(3600_000)）：
//! 在配置的整点（local hour == dailyHour）按 lastRunDay 去重，入队刮削进度、GFriends 头像、
//! trickplay 补漏与自动补字幕；background 关闭时跳过并记录日志。

use std::sync::Arc;
use std::time::Duration;

use colanas_core::json_util::js_string;
use colanas_http::state::KernelState;
use serde_json::json;

use crate::video::scan_engine::local_offset_seconds;
use crate::video::settings::{daily_schedule_of, trickplay_enabled};
use crate::video::subtitle_library_task::select_auto_subtitle_ids;
use crate::video::util::now_secs;

#[cfg(test)]
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + i64::from(m <= 2), m, d)
}

/// 给定 UTC 秒与本地时区偏移，返回（UTC 日期 YYYY-MM-DD，本地小时 0..23）。
/// day 按 TS `now.toISOString().slice(0, 10)` 取 UTC 日期，hour 按本地小时。
fn day_hour_of(now: i64, offset_secs: i64) -> (String, i64) {
    let utc_days = now.div_euclid(86_400);
    let local = now + offset_secs;
    let hour = (local.rem_euclid(86_400)) / 3600;
    let (y, m, d) = civil_from_days(utc_days);
    (format!("{y:04}-{m:02}-{d:02}"), hour)
}

fn config_string(state: &KernelState, key: &str) -> String {
    state
        .config
        .get(key)
        .map(|v| js_string(Some(&v)))
        .unwrap_or_default()
}

async fn run_tick(state: &Arc<KernelState>, now: i64) -> Result<(), String> {
    let (daily_enable, daily_hour) = daily_schedule_of(state);
    let (day, hour) = day_hour_of(now, local_offset_seconds());
    if daily_hour == Some(hour) {
        let stats_key = "video.stats.lastRunDay";
        if config_string(state, stats_key) != day {
            state
                .config
                .set(stats_key, json!(day))
                .await
                .map_err(|e| e.to_string())?;
            let _ = state
                .queue
                .enqueue_if_idle("video.scrape.progress", &json!({}), None, Some(1))
                .await;
        }
        let gf_key = "video.actor.gfriends.lastRunDay";
        if config_string(state, gf_key) != day {
            state
                .config
                .set(gf_key, json!(day))
                .await
                .map_err(|e| e.to_string())?;
            let _ = state
                .queue
                .enqueue_if_idle("video.actor.gfriendsThumbs", &json!({}), None, Some(1))
                .await;
        }
        let trick_key = "video.trickplay.lastRunDay";
        if trickplay_enabled(state) && config_string(state, trick_key) != day {
            state
                .config
                .set(trick_key, json!(day))
                .await
                .map_err(|e| e.to_string())?;
            let libs: Vec<String> = state
                .db
                .read(|conn| {
                    let mut stmt = conn.prepare("select id from video_libraries")?;
                    let mut rs = stmt.query([])?;
                    let mut out = Vec::new();
                    while let Some(r) = rs.next()? {
                        out.push(r.get::<_, String>(0)?);
                    }
                    Ok(out)
                })
                .await
                .unwrap_or_default();
            for id in &libs {
                let _ = state
                    .queue
                    .enqueue_if_idle("video.trickplay", &json!({"libraryId": id}), None, Some(1))
                    .await;
            }
        }
    }
    if !daily_enable || daily_hour != Some(hour) {
        return Ok(());
    }
    let sub_key = "video.subtitle.lastRunDay";
    if config_string(state, sub_key) == day {
        return Ok(());
    }
    state
        .config
        .set(sub_key, json!(day))
        .await
        .map_err(|e| e.to_string())?;
    let ids: Vec<String> = state
        .db
        .read(|conn| select_auto_subtitle_ids(conn).map_err(colanas_db::DbError::from))
        .await
        .unwrap_or_default();
    for id in &ids {
        let _ = state
            .queue
            .enqueue_if_idle(
                "video.subtitle.fetch",
                &json!({"libraryId": id}),
                None,
                Some(2),
            )
            .await;
    }
    tracing::info!(libs = ids.len(), day = %day, "video.subtitle daily fetch enqueued");
    Ok(())
}

/// 启动视频每日定时器（每小时检查一次，首次检查在 1 小时后，对齐 TS setInterval）。
pub(crate) fn start(state: &Arc<KernelState>) {
    if !state.background.enabled {
        tracing::info!("[dev] 重叠模式：跳过影视每日字幕补全与刮削统计定时器");
        return;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let st = state.clone();
    handle.spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(3600)).await;
            if let Err(err) = run_tick(&st, now_secs()).await {
                tracing::warn!(err = %err, "video.subtitle daily scheduler failed");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn day_hour_cases() {
        assert_eq!(day_hour_of(0, 0), ("1970-01-01".to_string(), 0));
        assert_eq!(day_hour_of(0, 8 * 3600), ("1970-01-01".to_string(), 8));
        let (day, hour) = day_hour_of(days_from_civil(2026, 12, 28) * 86_400 + 4 * 3600, 0);
        assert_eq!((day.as_str(), hour), ("2026-12-28", 4));
        // UTC 20:00 + 8h = 本地次日 04:00；TS day 仍取 UTC 日期。
        let (day2, hour2) =
            day_hour_of(days_from_civil(2026, 12, 28) * 86_400 + 20 * 3600, 8 * 3600);
        assert_eq!((day2.as_str(), hour2), ("2026-12-28", 4));
    }
}

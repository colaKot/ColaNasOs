//! 按库自动补字幕任务：`video.subtitle.fetch`（迁移自 `jp-routes.ts#fetchSubtitlesForLibrary`）。
//!
//! 分派规则：日本库先按番号走 avsubtitles，失败/无番号再退回普通多源；其它库直接普通多源。
//! 候选为 `sub_fetch_state=0` 或状态 3/4/5 且满足按尝试次数退避冷却（默认 7 天，FAILED 首次 1 天，
//! 封顶 30 天；retryDays=0 不冷却），排除离线 SMB 前缀。单条失败不影响后续，命中每日上限立即收工。

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use colanas_core::json_util::{js_number, js_string};
use colanas_core::queue::{FnHandler, TaskContext};
use colanas_http::state::KernelState;
use rusqlite::params_from_iter;
use rusqlite::types::Value as SqlValue;
use serde_json::{Map, Value, json};

use crate::files::fs_root::{files_root, resolve_any_path};
use crate::video::sidecars::js_basename;
use crate::video::sources::{offline_cond, offline_smb_prefixes};
use crate::video::subtitle_engine::{find_subtitle_beside, jp_code_from_rel_path};
use crate::video::subtitle_normal::{
    NormalMeta, NormalOptions, NormalResult, fetch_normal_subtitle,
};
use crate::video::subtitle_sources_test::{
    SUB_FAILED, SUB_NO_CHINESE, SUB_NO_CODE, SUB_NOT_FOUND, SUB_OK, fetch_subtitle,
    login_subtitle_site, mark_sub_state, write_subtitle_beside,
};

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub(crate) fn retry_days_of(v: Option<&Value>) -> i64 {
    match v {
        None => 7,
        Some(val) => {
            let n = js_number(Some(val));
            if n.is_finite() {
                n.trunc().clamp(0.0, 365.0) as i64
            } else {
                7
            }
        }
    }
}

pub(crate) fn batch_limit(auth_cookie: &str, is_jp: bool) -> i64 {
    if !auth_cookie.is_empty() {
        if is_jp { 300 } else { 60 }
    } else if is_jp {
        30
    } else {
        12
    }
}

pub(crate) fn candidate_cond(
    library_id: &str,
    offline: &[String],
    retry_days: i64,
    now_sec: i64,
) -> (String, Vec<SqlValue>) {
    let mut cond = String::from("library_id = ? and media_type = 'video'");
    let mut params: Vec<SqlValue> = vec![SqlValue::Text(library_id.to_string())];
    if !offline.is_empty() {
        let (frag, ps) = offline_cond(offline, "rel_path");
        cond.push_str(" and ");
        cond.push_str(&frag);
        for p in ps {
            params.push(p);
        }
    }
    if retry_days > 0 {
        cond.push_str(&format!(
            " and (sub_fetch_state = 0 or (sub_fetch_state in (3, 4, 5) and coalesce(sub_fetch_at, 0) <= ? - (\
             case when sub_fetch_state = 5 and coalesce(sub_fetch_tries, 0) <= 1 then 1 \
             else min(30, {retry_days} * max(coalesce(sub_fetch_tries, 0), 1)) end) * 86400))"
        ));
        params.push(SqlValue::Integer(now_sec));
    } else {
        cond.push_str(" and (sub_fetch_state = 0 or sub_fetch_state in (3, 4, 5))");
    }
    (cond, params)
}

fn normal_opts_of(saved: &Map<String, Value>) -> NormalOptions {
    let env_or = |key: &str, env_name: &str| -> String {
        let v = js_string(saved.get(key));
        if !v.is_empty() {
            v.trim().to_string()
        } else {
            std::env::var(env_name)
                .unwrap_or_default()
                .trim()
                .to_string()
        }
    };
    NormalOptions {
        assrt_token: env_or("assrtToken", "COLANAS_ASSRT_TOKEN"),
        open_subtitles_key: env_or("openSubtitlesKey", "COLANAS_OPENSUBTITLES_KEY"),
        xunlei: !matches!(saved.get("xunlei"), Some(Value::Bool(false))),
    }
}

struct SubItem {
    id: String,
    rel_path: String,
    code: String,
    nfo_name: Option<String>,
    nfo_year: Option<i64>,
    nfo_imdb_id: Option<String>,
}

#[derive(Default)]
struct Stats {
    exists: i64,
    ok: i64,
    notfound: i64,
    nochinese: i64,
    nocode: i64,
    failed: i64,
}

pub(crate) fn select_auto_subtitle_ids(
    conn: &rusqlite::Connection,
) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare("select id from video_libraries where auto_subtitle = 1")?;
    let mut rs = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(r) = rs.next()? {
        out.push(r.get::<_, String>(0)?);
    }
    Ok(out)
}

/// 启动时把 auto_subtitle=1 的库逐个入队 video.subtitle.fetch（对齐 TS index.ts 启动逻辑）。
pub(crate) fn enqueue_startup(state: &Arc<KernelState>) {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let st = state.clone();
    handle.spawn(async move {
        let ids: Vec<String> = match st
            .db
            .read(|conn| select_auto_subtitle_ids(conn).map_err(colanas_db::DbError::from))
            .await
        {
            Ok(v) => v,
            Err(err) => {
                tracing::warn!(err = %err, "video.subtitle startup enqueue failed");
                return;
            }
        };
        for id in &ids {
            if let Err(err) = st
                .queue
                .enqueue_if_idle(
                    "video.subtitle.fetch",
                    &json!({"libraryId": id}),
                    None,
                    Some(2),
                )
                .await
            {
                tracing::warn!(err = %err, "video.subtitle startup enqueue failed");
            }
        }
        if !ids.is_empty() {
            tracing::info!(libs = ids.len(), "video.subtitle.fetch enqueued on startup");
        }
    });
}

pub(crate) fn register_tasks(state: &Arc<KernelState>) {
    let st = state.clone();
    let st_task = st.clone();
    let _ = st.queue.register(
        "video.subtitle.fetch",
        Arc::new(FnHandler(move |payload: Value, ctx: TaskContext| {
            let st = st_task.clone();
            async move {
                let library_id = payload
                    .get("libraryId")
                    .map(|v| js_string(Some(v)))
                    .unwrap_or_default();
                if library_id.is_empty() {
                    return Ok(json!(0));
                }
                let force = matches!(payload.get("force"), Some(Value::Bool(true)));
                let lib = st
                    .db
                    .read({
                        let library_id = library_id.clone();
                        move |conn| {
                            let mut stmt = conn.prepare(
                                "select auto_subtitle, lib_type, jp_movie from video_libraries where id = ?1",
                            )?;
                            let mut rows = stmt.query([&library_id])?;
                            match rows.next()? {
                                Some(r) => Ok(Some((
                                    r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                                    r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                                ))),
                                None => Ok(None),
                            }
                        }
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                let Some((auto_subtitle, lib_type, jp_movie)) = lib else {
                    return Ok(json!(0));
                };
                if auto_subtitle == 0 {
                    return Ok(json!(0));
                }
                let is_jp = lib_type.trim().eq_ignore_ascii_case("jp_movie") || jp_movie == 1;
                let retry_days = retry_days_of(st.config.get("video.subtitleRetryDays").as_ref());
                let saved = match st.config.get("video.subtitle") {
                    Some(Value::Object(m)) => m,
                    _ => Map::new(),
                };
                let jav_user = js_string(saved.get("javUser")).trim().to_string();
                let jav_pass = js_string(saved.get("javPass")).trim().to_string();
                let normal_opts = normal_opts_of(&saved);
                let mut auth_cookie = String::new();
                if is_jp && !jav_user.is_empty() && !jav_pass.is_empty() {
                    let login = login_subtitle_site(&jav_user, &jav_pass);
                    if login.ok {
                        auth_cookie = login.cookie;
                        ctx.log("info", "avsubtitles 登录成功，本轮解除每日 5 条限制", None);
                    } else {
                        ctx.log(
                            "warn",
                            "avsubtitles 登录失败，本轮按未登录处理（每天限 5 条）",
                            Some(json!({"reason": login.reason})),
                        );
                    }
                }
                let batch_limit = batch_limit(&auth_cookie, is_jp);
                let continuous = !auth_cookie.is_empty() && force;
                let started_at = Instant::now();
                let max_run = std::time::Duration::from_secs(2 * 60 * 60);
                let offline = st
                    .db
                    .read(|conn| offline_smb_prefixes(conn).map_err(colanas_db::DbError::from))
                    .await
                    .map_err(|e| e.to_string())?;
                let now_sec = now_secs();
                let (cond, cond_params) =
                    candidate_cond(&library_id, &offline, retry_days, now_sec);
                let total = st
                    .db
                    .read({
                        let cond = cond.clone();
                        let params = cond_params.clone();
                        move |conn| {
                            let sql = format!("select count(*) as n from video_items where {cond}");
                            let mut stmt = conn.prepare(&sql)?;
                            let n: i64 = stmt
                                .query_row(params_from_iter(params.iter()), |r| r.get(0))?;
                            Ok(n)
                        }
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                let round_total = total.max(0);
                let mut done = 0i64;
                let mut processed = 0i64;
                let mut stop_round = false;
                let mut stats = Stats::default();
                let mut attempted: HashSet<String> = HashSet::new();
                loop {
                    let items = st
                        .db
                        .read({
                            let cond = cond.clone();
                            let mut params = cond_params.clone();
                            params.push(SqlValue::Integer(batch_limit));
                            move |conn| {
                                let order = if force {
                                    "coalesce(sub_fetch_at, 0) asc, created_at asc"
                                } else {
                                    "created_at asc"
                                };
                                let sql = format!(
                                    "select id, rel_path, code, nfo_name, nfo_year, nfo_imdb_id from video_items where {cond} order by {order} limit ?"
                                );
                                let mut stmt = conn.prepare(&sql)?;
                                let mut rs = stmt.query(params_from_iter(params.iter()))?;
                                let mut out: Vec<SubItem> = Vec::new();
                                while let Some(r) = rs.next()? {
                                    out.push(SubItem {
                                        id: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                                        rel_path: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                                        code: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                                        nfo_name: r.get::<_, Option<String>>(3)?,
                                        nfo_year: r.get::<_, Option<i64>>(4)?,
                                        nfo_imdb_id: r.get::<_, Option<String>>(5)?,
                                    });
                                }
                                Ok(out)
                            }
                        })
                        .await
                        .map_err(|e| e.to_string())?;
                    if items.is_empty() {
                        break;
                    }
                    if continuous && items.iter().all(|it| attempted.contains(&it.id)) {
                        ctx.log(
                            "info",
                            "avsubtitles 候选已全部尝试过，收工",
                            Some(json!({"processed": processed, "done": done})),
                        );
                        break;
                    }
                    for item in &items {
                        let pct = if round_total > 0 {
                            ((processed as f64 / round_total as f64) * 100.0)
                                .floor()
                                .min(99.0)
                        } else {
                            0.0
                        };
                        ctx.progress(pct, Some(processed), Some(round_total)).await;
                        processed += 1;
                        attempted.insert(item.id.clone());
                        let abs = match resolve_any_path(
                            &files_root(),
                            Some(&item.rel_path),
                        ) {
                            Ok(a) => a,
                            Err(_) => continue,
                        };
                        if find_subtitle_beside(&abs).is_some() {
                            mark_sub_state(&st, item.id.clone(), SUB_OK).await;
                            stats.exists += 1;
                            continue;
                        }
                        if is_jp {
                            let code = if !item.code.trim().is_empty() {
                                item.code.trim().to_string()
                            } else {
                                jp_code_from_rel_path(&item.rel_path).unwrap_or_default()
                            };
                            if !code.is_empty() {
                                let mut text_out: Option<String> = None;
                                let result = fetch_subtitle(&code, &auth_cookie, None, &mut text_out);
                                if result.limit_reached {
                                    ctx.log("warn", "avsubtitles daily limit reached, stop this round", None);
                                    stop_round = true;
                                    break;
                                }
                                if result.state == SUB_OK
                                    && let Some(text) = text_out
                                {
                                    match write_subtitle_beside(&abs, &text, ".srt") {
                                        Ok(_) => {
                                            mark_sub_state(&st, item.id.clone(), SUB_OK).await;
                                            done += 1;
                                            stats.ok += 1;
                                            continue;
                                        }
                                        Err(err) => {
                                            ctx.log(
                                                "warn",
                                                "字幕写盘失败",
                                                Some(json!({"id": item.id, "err": err})),
                                            );
                                            mark_sub_state(&st, item.id.clone(), SUB_FAILED).await;
                                            stats.failed += 1;
                                            continue;
                                        }
                                    }
                                }
                            }
                        }
                        let normal_meta = NormalMeta {
                            filename: js_basename(&abs),
                            nfo_name: item.nfo_name.clone(),
                            year: item.nfo_year,
                            imdb_id: item.nfo_imdb_id.clone(),
                        };
                        let abs_for = abs.clone();
                        let opts_for = NormalOptions {
                            assrt_token: normal_opts.assrt_token.clone(),
                            open_subtitles_key: normal_opts.open_subtitles_key.clone(),
                            xunlei: normal_opts.xunlei,
                        };
                        let normal = tokio::task::spawn_blocking(move || {
                            fetch_normal_subtitle(&abs_for, &normal_meta, &opts_for)
                        })
                        .await
                        .unwrap_or(NormalResult {
                            state: SUB_FAILED,
                            reason: "internal".into(),
                            provider: None,
                        });
                        mark_sub_state(&st, item.id.clone(), normal.state).await;
                        if normal.state == SUB_OK {
                            done += 1;
                            stats.ok += 1;
                        } else if normal.state == SUB_NOT_FOUND {
                            stats.notfound += 1;
                        } else if normal.state == SUB_NO_CHINESE {
                            stats.nochinese += 1;
                        } else if normal.state == SUB_NO_CODE {
                            stats.nocode += 1;
                        } else {
                            stats.failed += 1;
                        }
                    }
                    if stop_round {
                        break;
                    }
                    if !continuous {
                        break;
                    }
                    if started_at.elapsed() > max_run {
                        ctx.log(
                            "warn",
                            "avsubtitles 连续抓取达到 2 小时安全阀，停止",
                            Some(json!({"processed": processed, "done": done})),
                        );
                        break;
                    }
                    if ctx.is_canceled().await {
                        ctx.log(
                            "info",
                            "avsubtitles 连续抓取被取消",
                            Some(json!({"processed": processed, "done": done})),
                        );
                        break;
                    }
                }
                ctx.log(
                    "info",
                    "video.subtitle.fetch 本轮结束",
                    Some(json!({
                        "library": library_id,
                        "jp": is_jp,
                        "processed": processed,
                        "downloaded": done,
                        "exists": stats.exists,
                        "ok": stats.ok,
                        "notfound": stats.notfound,
                        "nochinese": stats.nochinese,
                        "nocode": stats.nocode,
                        "failed": stats.failed,
                    })),
                );
                if processed > 0 && stats.ok == 0 && stats.exists == 0 {
                    ctx.log(
                        "warn",
                        if stats.failed > 0 {
                            "本轮一条也没下到：多数是请求失败（网络 / 站点异常），不是站点没字幕；已按失败态短冷却，明天会重试"
                        } else {
                            "本轮一条也没下到：站点确实没有这些条目（含无中文），已按「无字幕」冷却"
                        },
                        Some(json!({
                            "library": library_id,
                            "notfound": stats.notfound,
                            "nochinese": stats.nochinese,
                            "nocode": stats.nocode,
                            "failed": stats.failed,
                        })),
                    );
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

    #[test]
    fn limit_retry_and_cond() {
        assert_eq!(batch_limit("", true), 30);
        assert_eq!(batch_limit("", false), 12);
        assert_eq!(batch_limit("c", true), 300);
        assert_eq!(batch_limit("c", false), 60);
        assert_eq!(retry_days_of(None), 7);
        assert_eq!(retry_days_of(Some(&json!(0))), 0);
        assert_eq!(retry_days_of(Some(&json!(500))), 365);
        assert_eq!(retry_days_of(Some(&json!(-5))), 0);
        let (cond, params) = candidate_cond("l", &[], 7, 1000);
        assert!(cond.contains("sub_fetch_state = 0"));
        assert!(cond.contains("min(30, 7 * max"));
        assert_eq!(params.len(), 2); // library_id + now_sec
        let (cond0, params0) = candidate_cond("l", &[], 0, 1000);
        assert!(!cond0.contains("sub_fetch_at"));
        assert_eq!(params0.len(), 1); // library_id
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "create table video_items (id text primary key, library_id text, media_type text, rel_path text, sub_fetch_state integer, sub_fetch_at integer, sub_fetch_tries integer);
             insert into video_items values
               ('p','l','video','a.mkv',0,null,null),
               ('nf_old','l','video','b.mkv',3,1000,1),
               ('nf_new','l','video','c.mkv',3,692000,1),
               ('fail1_old','l','video','d.mkv',5,1000,1),
               ('fail1_new','l','video','e.mkv',5,692000,1),
               ('fail2_old','l','video','f.mkv',5,1000,2),
               ('nochinese_old','l','video','g.mkv',4,1000,1),
               ('smb_off','l','video','//192.168.2.188/unity/x.mkv',0,null,null),
               ('smb_win','l','video','\\\\192.168.2.188\\other\\y.mkv',0,null,null);",
        )
        .unwrap();
        // retryDays=7, now=1000+8*86400：state3/4 冷却7天；state5 tries<=1 冷却1天，tries=2 冷却14天
        let now = 1000 + 8 * 86400;
        let (cond, params) = candidate_cond("l", &[], 7, now);
        let sql = format!("select id from video_items where {cond}");
        let mut stmt = conn.prepare(&sql).unwrap();
        let mut ids: Vec<String> = stmt
            .query_map(params_from_iter(params.iter()), |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        ids.sort();
        assert_eq!(
            ids,
            vec![
                "fail1_old",
                "nf_old",
                "nochinese_old",
                "p",
                "smb_off",
                "smb_win"
            ]
        );

        // 2 个离线 SMB 前缀 + retryDays 场景（线上实库同款）：占位符 6 个 / 参数也必须 6 个，且离线路径被排除
        let offline = vec![
            "//192.168.2.188/unity/".to_string(),
            "//192.168.2.188/other/".to_string(),
        ];
        let (cond_off, params_off) = candidate_cond("l", &offline, 7, now);
        assert_eq!(params_off.len(), 6);
        let sql_off = format!("select id from video_items where {cond_off}");
        let mut stmt_off = conn.prepare(&sql_off).unwrap();
        let mut ids_off: Vec<String> = stmt_off
            .query_map(params_from_iter(params_off.iter()), |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        ids_off.sort();
        assert_eq!(ids_off, vec!["fail1_old", "nf_old", "nochinese_old", "p"]);
    }

    #[test]
    fn auto_subtitle_startup_selection_cases() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "create table video_libraries (id text primary key, auto_subtitle integer); \
             insert into video_libraries values ('a', 1), ('b', 0), ('c', null), ('d', 1);",
        )
        .unwrap();
        let ids = select_auto_subtitle_ids(&conn).unwrap();
        assert_eq!(ids, vec!["a", "d"]);
    }
}

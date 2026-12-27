//! 音乐域（P3-T4b 整模块迁移）：36 条 OpenAPI 路由 + 43 条 hidden compat 路由 +
//! `music.scan` 任务 + 启动重建绝对根 / 启动扫描 / 拼音回填。
//! 对应 TS `src/modules/music/*`。

pub mod audio_stream;
pub mod compat;
pub mod compat_extra;
pub mod ffmpeg;
pub mod lastfm;
pub mod library_watch;
pub mod lyrics;
pub mod md5;
pub mod net;
pub mod playlists;
pub mod routes;
pub mod scan;
pub mod scrape;
pub mod search;
pub mod transcode;
pub mod util;

use std::sync::Arc;

use axum::Router;
use colanas_http::state::KernelState;

type PinyinRow = (String, Option<String>, Option<String>, Option<String>);

/// 启动时把库里绝对路径的来源根登记到 files 额外可读白名单（对齐 TS register 内
/// `select root_path from music_libraries` → `registerExtraRoot(absoluteInput(...))`）。
fn register_db_extra_roots(state: &Arc<KernelState>) {
    let st = state.clone();
    tokio::spawn(async move {
        let libs: Vec<String> = st
            .db
            .read(|conn| {
                let mut stmt = conn.prepare("select root_path from music_libraries")?;
                let mut rs = stmt.query([])?;
                let mut out = Vec::new();
                while let Some(r) = rs.next()? {
                    if let Some(s) = crate::video::util::opt_str(r, "root_path")?
                        && !s.is_empty()
                    {
                        out.push(s);
                    }
                }
                Ok(out)
            })
            .await
            .unwrap_or_default();
        for root in libs {
            if crate::files::fs_root::is_absolute_input(Some(&root)) {
                crate::files::fs_root::register_extra_root(&crate::files::fs_root::absolute_input(
                    &root,
                ));
            }
        }
    });
}

/// 老数据 `search_pinyin` 为空的，后台分批回填（对齐 TS `backfillTablePinyin(k, 'music',
/// 'music_tracks', ['title', 'artist', 'album'])` 的语义：原文 + 全拼 + 首字母）。
fn start_pinyin_backfill(state: &Arc<KernelState>) {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let st = state.clone();
    handle.spawn(async move {
        let mut after = String::new();
        loop {
            let a = after.clone();
            let rows: Vec<PinyinRow> = st
                .db
                .read(move |conn| {
                    let mut stmt = conn.prepare(
                        "select id, title, artist, album from music_tracks \
                          where (search_pinyin is null or trim(search_pinyin) = '') and id > ?1 \
                          order by id limit 200",
                    )?;
                    let mut rs = stmt.query([a.as_str()])?;
                    let mut out = Vec::new();
                    while let Some(r) = rs.next()? {
                        out.push((
                            r.get::<_, String>(0)?,
                            r.get::<_, Option<String>>(1)?,
                            r.get::<_, Option<String>>(2)?,
                            r.get::<_, Option<String>>(3)?,
                        ));
                    }
                    Ok(out)
                })
                .await
                .unwrap_or_default();
            if rows.is_empty() {
                break;
            }
            let mut updates: Vec<(String, String)> = Vec::with_capacity(rows.len());
            for (id, title, artist, album) in &rows {
                let key = crate::video::pinyin::pinyin_key(&[
                    title.as_deref(),
                    artist.as_deref(),
                    album.as_deref(),
                ]);
                updates.push((id.clone(), key));
            }
            if let Some(last) = rows.last() {
                after = last.0.clone();
            }
            let res = st
                .db
                .write(move |tx| {
                    for (id, key) in &updates {
                        tx.execute(
                            "update music_tracks set search_pinyin = ?1 where id = ?2",
                            rusqlite::params![key, id],
                        )?;
                    }
                    Ok(())
                })
                .await;
            if res.is_err() || rows.len() < 200 {
                break;
            }
        }
    });
}

pub fn router(state: &Arc<KernelState>) -> Router<Arc<KernelState>> {
    register_db_extra_roots(state);
    scan::register_tasks(state);
    // P4-T4：音乐库目录监控接线（本地 notify / 每库间隔扫描 / 6h 周期校验）
    let lib_watch = library_watch::bind(state);
    state
        .lib_watch
        .register("music", Arc::new(lib_watch.clone()));
    lib_watch.kick_refresh();
    scan::enqueue_startup_scan(state);
    start_pinyin_backfill(state);
    Router::new()
        .merge(routes::routes(state))
        .merge(playlists::routes(state))
        .merge(compat::routes(state))
        .merge(compat_extra::routes(state))
}

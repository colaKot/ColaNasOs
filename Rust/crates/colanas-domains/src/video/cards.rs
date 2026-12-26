//! 剧级聚合卡片（合集 / 智能合集共用；对齐 `collections.ts#collectionItemCards` 与
//! `smart-albums.ts` 的 seriesInfo 组装口径）。

use std::collections::HashMap;

use rusqlite::types::Value;
use rusqlite::{Connection, params_from_iter};
use serde_json::{Value as Json, json};

use crate::video::util::{MediaRow, opt_i64, opt_str, to_item};

#[derive(Debug, Clone, Default)]
pub struct SeriesGroupRow {
    pub library_id: String,
    pub name: String,
    pub seasons: i64,
    pub episodes: i64,
    pub watched_episodes: i64,
    pub cover_id: Option<String>,
    pub poster_id: Option<String>,
    pub at: i64,
}

impl SeriesGroupRow {
    pub fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(SeriesGroupRow {
            library_id: opt_str(row, "library_id")?.unwrap_or_default(),
            name: opt_str(row, "name")?.unwrap_or_default(),
            seasons: opt_i64(row, "seasons")?.unwrap_or(0),
            episodes: opt_i64(row, "episodes")?.unwrap_or(0),
            watched_episodes: opt_i64(row, "watched_episodes")?.unwrap_or(0),
            cover_id: opt_str(row, "cover_id")?,
            poster_id: opt_str(row, "poster_id")?,
            at: opt_i64(row, "at")?.unwrap_or(0),
        })
    }
}

/// `select v.*, exists(select 1 from video_watch ...) as watched from video_items v where v.id in (...)`
pub fn cover_rows_by_ids(
    conn: &Connection,
    uid: &str,
    cover_ids: &[String],
) -> rusqlite::Result<HashMap<String, MediaRow>> {
    let mut out = HashMap::new();
    if cover_ids.is_empty() {
        return Ok(out);
    }
    let placeholders = vec!["?"; cover_ids.len()].join(", ");
    let sql = format!(
        "select v.*, exists(select 1 from video_watch w
                             where w.item_id = v.id and w.owner_id = ?) as watched
           from video_items v
          where v.id in ({placeholders})"
    );
    let mut params: Vec<Value> = vec![Value::Text(uid.to_string())];
    params.extend(cover_ids.iter().map(|s| Value::Text(s.clone())));
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params_from_iter(params))?;
    while let Some(r) = rows.next()? {
        let row = MediaRow::from_row(r)?;
        out.insert(row.id.clone(), row);
    }
    Ok(out)
}

/// 把剧聚合行 + 封面集行组装成前端卡片（`toItem(row)` 后覆盖 title/season/episode/seriesInfo）
pub fn series_card(g: &SeriesGroupRow, row: &MediaRow) -> Json {
    let mut item = to_item(row);
    if let Json::Object(map) = &mut item {
        map.insert("title".into(), json!(g.name));
        map.insert("season".into(), Json::Null);
        map.insert("episode".into(), Json::Null);
        map.insert(
            "seriesInfo".into(),
            json!({
                "name": g.name,
                "seasons": if g.seasons != 0 { g.seasons } else { 1 },
                "episodes": g.episodes,
                "watchedEpisodes": g.watched_episodes,
                "coverId": g.cover_id,
                "posterId": g.poster_id,
            }),
        );
    }
    item
}

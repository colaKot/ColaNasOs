//! 剧级聚合 SQL 片段（迁移自 `src/modules/video/series-sql.ts`）。

pub fn series_cover_id_sql(alias: &str) -> String {
    format!(
        "coalesce(\
           min(case when nullif({alias}.nfo_poster, '') is not null then {alias}.id end),\
           min(case when nullif({alias}.nfo_thumb, '') is not null then {alias}.id end),\
           min({alias}.id)\
         )"
    )
}

pub fn series_poster_id_sql(alias: &str) -> String {
    format!("min(case when nullif({alias}.nfo_poster, '') is not null then {alias}.id end)")
}

/// 当前用户已看集数（`sum(case when w.item_id is not null then 1 else 0 end)`）
pub fn watched_episodes_sql(watch_alias: &str) -> String {
    format!("sum(case when {watch_alias}.item_id is not null then 1 else 0 end)")
}

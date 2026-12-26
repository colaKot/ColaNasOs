//! 冻结的 v1.15.0 基线快照（由 `tool/parity/freeze.js` 生成，勿手改）。

/// 干净 v1.15.0 库的 schema：115 表（含 4 张 FTS5 虚拟表）、121 索引、1 视图、12 触发器。
pub const BASELINE_SCHEMA_SQL: &str = include_str!("../../../parity/schema_v143.sql");

/// 干净库 `_migrations` 的 id 列表（按应用顺序，一行一个，141 行 = `MIGRATION_ORDER`）。
pub const BASELINE_MIGRATIONS_TXT: &str = include_str!("../../../parity/migrations_v143.txt");

/// 基线迁移 id 切片（惰性解析一次）。
pub fn baseline_migration_ids() -> &'static [&'static str] {
    use std::sync::OnceLock;
    static IDS: OnceLock<Vec<&'static str>> = OnceLock::new();
    IDS.get_or_init(|| {
        BASELINE_MIGRATIONS_TXT
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect()
    })
}

/// 基线 schema 正文：去掉 `PRAGMA foreign_keys=OFF;` / `BEGIN;` / `COMMIT;` 与内嵌的
/// `CREATE TABLE _migrations (...)`（由迁移器自己 `CREATE TABLE IF NOT EXISTS` 管理）。
pub fn baseline_sql_body() -> String {
    let sql = BASELINE_SCHEMA_SQL;
    let mut body = sql;
    if let Some(i) = body.find("PRAGMA foreign_keys=OFF;") {
        body = &body[i + "PRAGMA foreign_keys=OFF;".len()..];
    }
    let body = body.trim_start();
    let body = body.strip_prefix("BEGIN;").unwrap_or(body).trim_start();

    let mut out = String::new();
    if let Some(i) = body.find("CREATE TABLE _migrations") {
        out.push_str(&body[..i]);
        let rest = &body[i..];
        if let Some(j) = rest.find(");") {
            out.push_str(&rest[j + 2..]);
        }
    } else {
        out.push_str(body);
    }
    let trimmed = out.trim_end();
    let trimmed = trimmed
        .strip_suffix("COMMIT;")
        .unwrap_or(trimmed)
        .trim_end();
    trimmed.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baseline_ids_are_141_unique() {
        let ids = baseline_migration_ids();
        assert_eq!(ids.len(), 141);
        let mut set = std::collections::HashSet::new();
        for id in ids {
            assert!(set.insert(*id), "duplicate migration id {id}");
        }
        assert_eq!(ids[0], "001_config");
        assert_eq!(*ids.last().unwrap(), "206_photo_face_covering_indexes");
    }

    #[test]
    fn baseline_body_strips_tx_and_migrations_table() {
        let body = baseline_sql_body();
        assert!(!body.contains("BEGIN;"));
        assert!(!body.contains("COMMIT;"));
        assert!(!body.contains("PRAGMA foreign_keys"));
        assert!(!body.contains("CREATE TABLE _migrations"));
        assert!(body.contains("CREATE TABLE config"));
        assert!(body.contains("CREATE VIRTUAL TABLE"));
    }
}

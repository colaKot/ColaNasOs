use std::path::PathBuf;

use colanas_db::Db;
use colanas_db::migrator::{applied_ids, plan, run_baseline, verify_manifest};
use colanas_db::schema::baseline_migration_ids;

fn temp_db_path(tag: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    p.push(format!(
        "colanas-db-test-{tag}-{}-{nonce}.sqlite",
        std::process::id()
    ));
    p
}

#[tokio::test]
async fn fresh_database_runs_baseline_and_is_idempotent() {
    let path = temp_db_path("baseline");
    let db = Db::open(&path).expect("open db");

    let outcome = run_baseline(&db).await.expect("baseline");
    assert!(outcome.fresh);
    assert_eq!(outcome.applied.len(), baseline_migration_ids().len());

    // 对象清点：131 张表（115 显式表含 4 张 FTS5 虚拟表 + 16 张由虚拟表自动建出的影子表）+ 视图 1 + 触发器 12
    let (tables, virtuals, views, triggers): (i64, i64, i64, i64) = db
        .read(|conn| {
            let tables = conn.query_row(
                "select count(*) from sqlite_master where type='table' and name not like 'sqlite_%'",
                [],
                |r| r.get(0),
            )?;
            let virtuals = conn.query_row(
                "select count(*) from sqlite_master where type='table' and sql like 'CREATE VIRTUAL%'",
                [],
                |r| r.get(0),
            )?;
            let views = conn.query_row("select count(*) from sqlite_master where type='view'", [], |r| r.get(0))?;
            let triggers = conn.query_row("select count(*) from sqlite_master where type='trigger'", [], |r| r.get(0))?;
            Ok((tables, virtuals, views, triggers))
        })
        .await
        .expect("count");
    assert_eq!(
        tables, 131,
        "131 business tables = 115 explicit (incl. 4 FTS5 virtual) + 16 FTS shadow tables"
    );
    assert_eq!(virtuals, 4);
    assert_eq!(views, 1);
    assert_eq!(triggers, 12);

    let applied = applied_ids(&db).await.expect("applied");
    assert_eq!(applied.len(), 141);
    assert_eq!(applied[0], "001_config");
    assert_eq!(applied[140], "206_photo_face_covering_indexes");

    // 幂等：第二次不再执行
    let again = run_baseline(&db).await.expect("second baseline");
    assert!(!again.fresh);
    assert!(again.applied.is_empty());
    assert_eq!(again.already, 141);

    let p = plan(&db).await.expect("plan");
    assert!(p.pending.is_empty());
    assert!(p.unregistered.is_empty());

    let integrity = db.quick_check().await.expect("quick_check");
    assert!(
        integrity.ok,
        "quick_check messages: {:?}",
        integrity.messages
    );

    verify_manifest().expect("manifest ok");
    drop(db);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
}

#[tokio::test]
async fn read_pool_is_read_only_and_write_rolls_back_on_error() {
    let path = temp_db_path("rw");
    let db = Db::open(&path).expect("open db");
    run_baseline(&db).await.expect("baseline");

    // 读连接 query_only：写会被 SQLite 拒绝
    let write_attempt = db
        .read(|conn| {
            conn.execute(
                "insert into config (key, value, updated_at) values ('k', '1', 1)",
                [],
            )
            .map_err(Into::into)
        })
        .await;
    assert!(write_attempt.is_err(), "read pool must be query_only");

    // 写事务失败回滚
    let failed: Result<(), _> = db
        .write(|tx| {
            tx.execute(
                "insert into config (key, value, updated_at) values ('a', '1', 1)",
                [],
            )?;
            Err(colanas_db::DbError::Migration("boom".into()))
        })
        .await;
    assert!(failed.is_err());
    let count: i64 = db
        .read(|conn| {
            Ok(
                conn.query_row("select count(*) from config where key='a'", [], |r| {
                    r.get(0)
                })?,
            )
        })
        .await
        .expect("count");
    assert_eq!(count, 0, "failed write must roll back");

    drop(db);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
    let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
}

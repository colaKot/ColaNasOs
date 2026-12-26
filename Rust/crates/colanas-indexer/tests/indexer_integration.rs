//! colanas-indexer 集成测试：真实文件树 + 真实 SQLite（baseline schema），覆盖
//! 并行 walk / 批切分 / sinceSeq 续传 / 批事务 / 幂等 / IndexerService 串行与超时。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use colanas_db::Db;
use colanas_indexer::{
    BridgeStats, IndexBatch, IndexEntry, IndexerBridge, IndexerService, ScanParams,
    collect_batches, walk_entries,
};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TmpDir(PathBuf);

impl TmpDir {
    fn new(tag: &str) -> Self {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = SEQ.fetch_add(1, Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!(
            "colanas-indexer-it-{tag}-{}-{n}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&p).unwrap();
        TmpDir(p)
    }
    fn path(&self) -> &Path {
        &self.0
    }
    fn s(&self, name: &str) -> String {
        self.0.join(name).to_string_lossy().to_string()
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        for _ in 0..20 {
            if fs::remove_dir_all(&self.0).is_ok() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

fn make_tree(base: &Path, count: usize, subdirs: usize, prefix: &str) {
    for i in 0..count {
        let dir = base.join(format!("d{}", i % subdirs));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("{prefix}f{i:05}.txt")), "x".repeat(i % 97)).unwrap();
    }
}

async fn make_db(path: &Path) -> Arc<Db> {
    let db = Arc::new(Db::open(path).unwrap());
    colanas_db::migrator::run_baseline(&db).await.unwrap();
    db
}

async fn meta_count(db: &Arc<Db>) -> i64 {
    db.read(|conn| {
        let n: i64 = conn.query_row("select count(*) from files_meta", [], |r| r.get(0))?;
        Ok(n)
    })
    .await
    .unwrap()
}

async fn progress_row(db: &Arc<Db>, root: &str) -> Option<(i64, i64, i64)> {
    let root = root.to_string();
    db.read(move |conn| {
        use rusqlite::OptionalExtension;
        conn.query_row(
            "select last_seq, entries, updated_at from index_progress where root = ?1",
            rusqlite::params![root],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(Into::into)
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn walk_parallel_large_tree_deterministic() {
    let dir = TmpDir::new("walk");
    let root = dir.path().join("files");
    fs::create_dir_all(&root).unwrap();
    make_tree(&root, 400, 4, "");
    let a = walk_entries(&root.to_string_lossy());
    let b = walk_entries(&root.to_string_lossy());
    assert_eq!(a.len(), 400);
    assert_eq!(a, b);
    let paths: Vec<&str> = a.iter().map(|e| e.path.as_str()).collect();
    assert!(paths.windows(2).all(|w| w[0] < w[1]), "order not sorted");
    let mut sorted = paths.clone();
    sorted.sort();
    assert_eq!(paths, sorted);
    assert_eq!(a[0].path, "d0/f00000.txt");
    assert_eq!(a[0].size, 0);
    assert_eq!(a[1].path, "d0/f00004.txt");
    assert_eq!(a[1].size, 4);
    let _ = a[1].mtime;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bridge_apply_checkpoint_idempotent_and_upsert() {
    let dir = TmpDir::new("bridge");
    let db_path = dir.path().join("idx.sqlite");
    let db = make_db(&db_path).await;
    let root = dir.path().join("files");
    make_tree(&root, 35, 2, "");
    let root_s = root.to_string_lossy().to_string();
    let fixed_now: i64 = 1_800_000_000_000;
    let bridge = IndexerBridge::with_now(db.clone(), Arc::new(move || fixed_now));

    // 未 loadCheckpoint 前 apply 报错
    let err = bridge
        .apply(&IndexBatch {
            seq: 1,
            entries: vec![],
            done: false,
        })
        .await
        .unwrap_err();
    assert_eq!(err.message, "loadCheckpoint() 必须先调用");

    assert_eq!(bridge.load_checkpoint(&root_s).await.unwrap(), 0);
    assert!(bridge.ready());
    let entries = walk_entries(&root_s);
    let params = ScanParams {
        root: root_s.clone(),
        batch_size: Some(500.0),
        flush_ms: Some(5000.0),
        since_seq: None,
    };
    let (batches, sum) = collect_batches(entries, &params);
    assert_eq!(sum.total, 35);
    assert_eq!(sum.batches, 2);
    assert_eq!(batches.len(), 2);
    assert_eq!(batches[0].seq, 1);
    assert_eq!(batches[0].entries.len(), 35);
    assert!(!batches[0].done);
    assert_eq!(batches[1].seq, 2);
    assert!(batches[1].entries.is_empty());
    assert!(batches[1].done);

    bridge.apply(&batches[0]).await.unwrap();
    assert_eq!(meta_count(&db).await, 35);
    let st = bridge.stats();
    assert_eq!(st.batches, 1);
    assert_eq!(st.rows, 35);
    assert_eq!(st.last_seq, 1);
    assert!(st.max_tx_ms >= 0.0);
    assert_eq!(progress_row(&db, &root_s).await, Some((1, 35, fixed_now)));
    let updated_at: i64 = db
        .read(|conn| {
            Ok(conn.query_row(
                "select updated_at from files_meta where path = 'd0/f00000.txt'",
                [],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(updated_at, fixed_now);

    // 重复批次（seq <= lastSeq）幂等丢弃
    bridge.apply(&batches[0]).await.unwrap();
    let st = bridge.stats();
    assert_eq!(st.batches, 1);
    assert_eq!(st.rows, 35);
    assert_eq!(st.last_seq, 1);

    bridge.apply(&batches[1]).await.unwrap();
    let st = bridge.stats();
    assert_eq!(st.batches, 2);
    assert_eq!(st.rows, 35);
    assert_eq!(st.last_seq, 2);
    assert_eq!(progress_row(&db, &root_s).await, Some((2, 35, fixed_now)));

    // 更大的 seq 更新已有路径（upsert 生效）
    bridge
        .apply(&IndexBatch {
            seq: 3,
            entries: vec![IndexEntry {
                path: "d0/f00000.txt".into(),
                size: 12345,
                mtime: 42,
            }],
            done: false,
        })
        .await
        .unwrap();
    let row: (i64, i64) = db
        .read(|conn| {
            Ok(conn.query_row(
                "select size, mtime from files_meta where path = 'd0/f00000.txt'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(row, (12345, 42));
    assert_eq!(meta_count(&db).await, 35);
    let st = bridge.stats();
    assert_eq!(st.rows, 36); // 与 TS 一致：rows 按 applied 累加（upsert 更新也计一行）
    assert_eq!(st.last_seq, 3);
    assert_eq!(progress_row(&db, &root_s).await, Some((3, 36, fixed_now)));

    // 新 bridge 读取断点：batches/maxTxMs 归零，rows/lastSeq 从 index_progress 恢复
    let bridge2 = IndexerBridge::new(db.clone());
    assert_eq!(bridge2.stats(), BridgeStats::default());
    assert_eq!(bridge2.load_checkpoint(&root_s).await.unwrap(), 3);
    let st2 = bridge2.stats();
    assert_eq!(st2.batches, 0);
    assert_eq!(st2.rows, 36);
    assert_eq!(st2.last_seq, 3);
    assert_eq!(st2.max_tx_ms, 0.0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn crash_resume_since_seq_no_duplicates() {
    let dir = TmpDir::new("resume");
    let db_path = dir.path().join("idx.sqlite");
    let db = make_db(&db_path).await;
    let root = dir.path().join("small");
    fs::create_dir_all(&root).unwrap();
    make_tree(&root, 300, 4, "s");
    let root_s = root.to_string_lossy().to_string();

    let entries = walk_entries(&root_s);
    assert_eq!(entries.len(), 300);
    let params = ScanParams {
        root: root_s.clone(),
        batch_size: Some(100.0),
        flush_ms: Some(5000.0),
        since_seq: None,
    };
    let (all, sum) = collect_batches(entries.clone(), &params);
    assert_eq!(sum.total, 300);
    assert_eq!(sum.batches, 4); // 100 + 100 + 100 + done 空批
    assert_eq!(all.len(), 4);

    // 模拟崩溃：只应用第 1 批
    let bridge = IndexerBridge::new(db.clone());
    bridge.load_checkpoint(&root_s).await.unwrap();
    bridge.apply(&all[0]).await.unwrap();
    assert_eq!(meta_count(&db).await, 100);
    let checkpoint = bridge.load_checkpoint(&root_s).await.unwrap();
    assert_eq!(checkpoint, 1);

    // 按 checkpoint 续传：sinceSeq=1 压制 seq1，只拿到 2/3/4
    let resume_params = ScanParams {
        since_seq: Some(checkpoint as f64),
        ..params
    };
    let (resume, sum2) = collect_batches(entries, &resume_params);
    assert_eq!(sum2.total, 300);
    assert_eq!(sum2.batches, 4);
    assert_eq!(
        resume.iter().map(|b| b.seq).collect::<Vec<_>>(),
        vec![2, 3, 4]
    );
    let bridge2 = IndexerBridge::new(db.clone());
    assert_eq!(bridge2.load_checkpoint(&root_s).await.unwrap(), 1);
    for b in &resume {
        bridge2.apply(b).await.unwrap();
    }
    assert_eq!(meta_count(&db).await, 300);
    let st = bridge2.stats();
    assert_eq!(st.rows, 300);
    assert_eq!(st.last_seq, 4);
    assert_eq!(st.batches, 3);
    assert_eq!(progress_row(&db, &root_s).await.unwrap().1, 300);
    assert_eq!(progress_row(&db, &root_s).await.unwrap().0, 4);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn service_scan_rescan_serial_and_stop() {
    let dir = TmpDir::new("service");
    let db_path = dir.path().join("idx.sqlite");
    let db = make_db(&db_path).await;
    let root = dir.path().join("files");
    fs::create_dir_all(&root).unwrap();
    make_tree(&root, 35, 2, "");
    let root_s = root.to_string_lossy().to_string();
    let service = Arc::new(IndexerService::new(db.clone()));

    assert!(!service.running());
    assert_eq!(service.stats(), BridgeStats::default());

    let r1 = service.scan(&root_s).await.unwrap();
    assert_eq!(r1.root, root_s);
    assert_eq!(r1.entries, 35);
    assert_eq!(r1.batches, 2);
    assert!(r1.max_tx_ms >= 0.0);
    assert!(r1.ms >= 0);
    assert!(service.running());
    let st = service.stats();
    assert_eq!(st.rows, 35);
    assert_eq!(st.batches, 2);
    assert_eq!(st.last_seq, 2);
    assert!(st.max_tx_ms >= 0.0);
    assert_eq!(meta_count(&db).await, 35);
    assert_eq!(progress_row(&db, &root_s).await.unwrap().0, 2);
    assert_eq!(progress_row(&db, &root_s).await.unwrap().1, 35);
    let v = serde_json::to_value(&r1).unwrap();
    assert_eq!(v["root"], root_s);
    assert_eq!(v["entries"], 35);
    assert_eq!(v["batches"], 2);
    assert!(v["maxTxMs"].is_number());
    assert!(v["ms"].is_number());

    // 重扫幂等：断点抑制全部批次，统计/行数不变
    let r2 = service.scan(&root_s).await.unwrap();
    assert_eq!(r2.entries, 35);
    assert_eq!(r2.batches, 2);
    assert_eq!(meta_count(&db).await, 35);
    let st = service.stats();
    assert_eq!(st.rows, 35);
    assert_eq!(st.batches, 2);
    assert_eq!(st.last_seq, 2);
    assert_eq!(
        progress_row(&db, &root_s).await.unwrap(),
        (2, 35, progress_row(&db, &root_s).await.unwrap().2)
    );

    // 并发 scan 串行排队：都成功，不重复涨 batches
    let (a, b) = tokio::join!(service.scan(&root_s), service.scan(&root_s));
    assert!(a.is_ok() && b.is_ok());
    assert_eq!(meta_count(&db).await, 35);
    assert_eq!(service.stats().batches, 2);

    // 不存在的 root：空树也会走一次空 final 批次并落 index_progress
    let missing = dir.s("missing-root");
    let rm = service.scan(&missing).await.unwrap();
    assert_eq!(rm.entries, 0);
    assert_eq!(rm.batches, 3); // 该 bridge 累计统计：35 文件 2 批 + 1 空批
    assert_eq!(progress_row(&db, &missing).await.unwrap().0, 1);
    assert_eq!(progress_row(&db, &missing).await.unwrap().1, 0);

    // stop 后 running=false、stats 归零；再 scan 重新起桥，从 checkpoint 恢复 rows
    service.stop().await;
    assert!(!service.running());
    assert_eq!(service.stats(), BridgeStats::default());
    let r3 = service.scan(&root_s).await.unwrap();
    assert_eq!(r3.entries, 35);
    assert_eq!(r3.batches, 0); // 新桥未 apply 任何批次（全部被 sinceSeq 抑制）
    assert!(service.running());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn service_empty_root_and_timeout() {
    let dir = TmpDir::new("errors");
    let db_path = dir.path().join("idx.sqlite");
    let db = make_db(&db_path).await;

    // 空 root：E_PARAM root required（loadCheckpoint 先执行，running 变 true）
    let service = IndexerService::new(db.clone());
    let e = service.scan("").await.unwrap_err();
    assert_eq!(e.code, "E_PARAM");
    assert_eq!(e.message, "root required");
    assert!(service.running());

    // 单轮硬超时
    let timeout_service = IndexerService::with_timeout_ms(db.clone(), 0);
    let root = dir.path().join("files");
    fs::create_dir_all(&root).unwrap();
    make_tree(&root, 5, 1, "");
    let e = timeout_service
        .scan(&root.to_string_lossy())
        .await
        .unwrap_err();
    assert_eq!(e.code, "E_TIMEOUT");
    assert_eq!(e.message, "indexer scan timeout after 0ms");
}

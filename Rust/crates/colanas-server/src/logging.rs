//! 日志初始化（P1 简化版）：
//! - `COLANAS_LOG_FILE=0` 只写 stdout；否则写 `<dataDir>/logs/kernel.log`（启动时 10 MB × 3 轮转）+ stdout
//! - `LOG_LEVEL` 过滤（缺省 info）
//! - TODO(P1-T7/P2): pino 兼容行形状（数值 `level` / `time` / `msg`，`?token=` 脱敏），
//!   供 `/api/v1/system/logs` 的 `parseLogLine` 解析；当前为 tracing JSON 默认形状

use std::path::Path;

use tracing_subscriber::EnvFilter;

/// 启动期按大小轮转：`kernel.log` → `.1` → `.2` …，只保留 `keep` 份（对齐 kernel/index.ts:rotateLog）
pub fn rotate_log(file: &Path, max_bytes: u64, keep: usize) {
    let Ok(meta) = std::fs::metadata(file) else {
        return;
    };
    if meta.len() < max_bytes {
        return;
    }
    for i in (1..keep).rev() {
        let from = file_with_suffix(file, &format!(".{i}"));
        if from.exists() {
            let to = file_with_suffix(file, &format!(".{}", i + 1));
            let _ = std::fs::rename(&from, &to);
        }
    }
    let _ = std::fs::rename(file, file_with_suffix(file, ".1"));
}

fn file_with_suffix(file: &Path, suffix: &str) -> std::path::PathBuf {
    let mut s = file.as_os_str().to_os_string();
    s.push(suffix);
    std::path::PathBuf::from(s)
}

/// 初始化日志。返回 guard 需在进程存活期间持有（文件写入 flush）。
pub fn init_logging(data_dir: &Path) -> Option<tracing_appender::non_blocking::WorkerGuard> {
    let level = std::env::var("LOG_LEVEL").unwrap_or_else(|_| "info".to_string());
    let filter = EnvFilter::try_new(&level).unwrap_or_else(|_| EnvFilter::new("info"));
    let log_to_file = std::env::var("COLANAS_LOG_FILE")
        .map(|v| v != "0")
        .unwrap_or(true);

    if log_to_file {
        let log_dir = data_dir.join("logs");
        let _ = std::fs::create_dir_all(&log_dir);
        let file = log_dir.join("kernel.log");
        rotate_log(&file, 10 * 1024 * 1024, 3);
        let appender = tracing_appender::rolling::never(&log_dir, "kernel.log");
        {
            let (nb, guard) = tracing_appender::non_blocking(appender);
            let _ = tracing_subscriber::fmt()
                .json()
                .with_env_filter(filter)
                .with_writer(nb)
                .try_init();
            return Some(guard);
        }
    }
    let _ = tracing_subscriber::fmt()
        .json()
        .with_env_filter(filter)
        .with_writer(std::io::stdout)
        .try_init();
    None
}

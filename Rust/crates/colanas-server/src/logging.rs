//! 日志初始化：
//! - `COLANAS_LOG_FILE=0` 只写 stdout；否则写 `<dataDir>/logs/kernel.log`（启动时 10 MB × 3 轮转）
//!   并同时写 stdout（对齐 TS `pino.multistream`）
//! - `LOG_LEVEL` 过滤（缺省 info）
//! - pino 兼容行形状：数值 `level`（10/20/30/40/50/60）、毫秒 `time`、`msg` + 顶层字段，
//!   供 `/api/v1/system/logs` 的 `parseLogLine` 解析；字符串字段中的 `?token=` 脱敏

use std::fmt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::format::{FormatFields, Writer};
use tracing_subscriber::fmt::writer::MakeWriterExt;
use tracing_subscriber::fmt::{FmtContext, FormatEvent};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;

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

/// 将 URL / 文本里的 `?token=...` / `&token=...` 值替换成 `***`。
/// 对齐 `kernel/index.ts` 的 `redactUrl`：`([?&]token=)[^&]*`（大小写不敏感）。
pub fn redact_token_query(input: &str) -> String {
    let bytes = input.as_bytes();
    let needle = b"token=";
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut copied = 0usize;
    while i + needle.len() <= bytes.len() {
        let window = &bytes[i..i + needle.len()];
        if window.eq_ignore_ascii_case(needle)
            && i > 0
            && (bytes[i - 1] == b'?' || bytes[i - 1] == b'&')
        {
            // 保留 token= 之前的部分（包含 ?/&）
            let value_start = i + needle.len();
            let mut value_end = value_start;
            while value_end < bytes.len() {
                let c = bytes[value_end];
                if c == b'&' || c.is_ascii_whitespace() || c == b'"' || c == b'\'' {
                    break;
                }
                value_end += 1;
            }
            out.push_str(&input[copied..value_start]);
            out.push_str("***");
            copied = value_end;
            i = value_end;
        } else {
            i += 1;
        }
    }
    if copied < input.len() {
        out.push_str(&input[copied..]);
    }
    out
}

fn redact_value(v: Value) -> Value {
    match v {
        Value::String(s) => Value::String(redact_token_query(&s)),
        Value::Array(items) => Value::Array(items.into_iter().map(redact_value).collect()),
        Value::Object(obj) => {
            Value::Object(obj.into_iter().map(|(k, v)| (k, redact_value(v))).collect())
        }
        other => other,
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn level_num(level: &Level) -> i64 {
    match *level {
        Level::TRACE => 10,
        Level::DEBUG => 20,
        Level::INFO => 30,
        Level::WARN => 40,
        Level::ERROR => 50,
    }
}

#[derive(Default)]
struct PinoVisitor {
    message: Option<String>,
    fields: Map<String, Value>,
}

impl PinoVisitor {
    fn put_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        let name = field.name();
        if name == "message" {
            self.message = Some(format!("{value:?}"));
            return;
        }
        if name.starts_with("log.") {
            return;
        }
        let key = name.strip_prefix("r#").unwrap_or(name);
        self.fields
            .insert(key.to_string(), Value::String(format!("{value:?}")));
    }
}

impl Visit for PinoVisitor {
    fn record_f64(&mut self, field: &Field, value: f64) {
        if field.name() == "message" {
            self.message = Some(value.to_string());
        } else {
            self.fields.insert(field.name().to_string(), json!(value));
        }
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        if field.name() == "message" {
            self.message = Some(value.to_string());
        } else {
            self.fields.insert(field.name().to_string(), json!(value));
        }
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        if field.name() == "message" {
            self.message = Some(value.to_string());
        } else {
            self.fields.insert(field.name().to_string(), json!(value));
        }
    }

    fn record_i128(&mut self, field: &Field, value: i128) {
        if field.name() == "message" {
            self.message = Some(value.to_string());
        } else {
            self.fields
                .insert(field.name().to_string(), json!(value.to_string()));
        }
    }

    fn record_u128(&mut self, field: &Field, value: u128) {
        if field.name() == "message" {
            self.message = Some(value.to_string());
        } else {
            self.fields
                .insert(field.name().to_string(), json!(value.to_string()));
        }
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        if field.name() == "message" {
            self.message = Some(value.to_string());
        } else {
            self.fields.insert(field.name().to_string(), json!(value));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = Some(value.to_string());
        } else if !field.name().starts_with("log.") {
            let key = field.name().strip_prefix("r#").unwrap_or(field.name());
            self.fields
                .insert(key.to_string(), Value::String(value.to_string()));
        }
    }

    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        if field.name() == "message" {
            self.message = Some(format!("{value}"));
        } else {
            self.fields
                .insert(field.name().to_string(), Value::String(format!("{value}")));
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.put_debug(field, value);
    }
}

struct PinoFormat;

impl<S, N> FormatEvent<S, N> for PinoFormat
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        _ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let mut visitor = PinoVisitor::default();
        event.record(&mut visitor);
        let mut obj = Map::new();
        obj.insert(
            "level".to_string(),
            json!(level_num(event.metadata().level())),
        );
        obj.insert("time".to_string(), json!(now_ms()));
        obj.insert(
            "msg".to_string(),
            Value::String(redact_token_query(visitor.message.as_deref().unwrap_or(""))),
        );
        for (k, v) in visitor.fields {
            obj.insert(k, redact_value(v));
        }
        let rendered = serde_json::to_string(&Value::Object(obj)).map_err(|_| fmt::Error)?;
        writeln!(writer, "{rendered}")
    }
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
        let (nb, guard) = tracing_appender::non_blocking(appender);
        let writer = std::io::stdout.and(nb);
        // 用 fmt::layer()（而不是 fmt() 构建器）：自定义 PinoFormat 时只有 Layer 提供
        // log_internal_errors(false)。stdout 管道被宿主关闭时 tracing-subscriber 默认会
        // eprintln! 报 "Unable to write an event..."；若 stderr 也被关闭，eprintln! 直接
        // panic（std::io::stdio，W-010）。关掉后写失败静默，文件写入不受影响。
        let layer = tracing_subscriber::fmt::layer()
            .event_format(PinoFormat)
            .with_writer(writer)
            .log_internal_errors(false);
        let _ = tracing_subscriber::registry()
            .with(filter)
            .with(layer)
            .try_init();
        return Some(guard);
    }
    let layer = tracing_subscriber::fmt::layer()
        .event_format(PinoFormat)
        .with_writer(std::io::stdout)
        .log_internal_errors(false);
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(layer)
        .try_init();
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_token_query_masks_values_only() {
        assert_eq!(
            redact_token_query("/api/v1/stream?token=abc123&x=1"),
            "/api/v1/stream?token=***&x=1"
        );
        assert_eq!(
            redact_token_query("http://h/a?foo=1&TOKEN=secret&bar=2"),
            "http://h/a?foo=1&TOKEN=***&bar=2"
        );
        assert_eq!(redact_token_query("no token here"), "no token here");
        assert_eq!(
            redact_token_query("\"url\":\"/a?token=xyz\""),
            "\"url\":\"/a?token=***\""
        );
    }

    #[test]
    fn pino_format_emits_numeric_level_time_msg() {
        use std::sync::{Arc, Mutex};
        use tracing_subscriber::fmt::MakeWriter;

        #[derive(Clone, Default)]
        struct Buf(Arc<Mutex<Vec<u8>>>);
        struct BufWriter(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for BufWriter {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl<'a> MakeWriter<'a> for Buf {
            type Writer = BufWriter;
            fn make_writer(&'a self) -> Self::Writer {
                BufWriter(self.0.clone())
            }
        }

        let buf = Buf::default();
        let sub = tracing_subscriber::fmt()
            .event_format(PinoFormat)
            .with_writer(buf.clone())
            .finish();
        tracing::subscriber::with_default(sub, || {
            tracing::warn!(url = "/api/x?token=secret", n = 2, "request rejected");
        });
        let text = String::from_utf8(buf.0.lock().unwrap_or_else(|e| e.into_inner()).clone())
            .expect("utf8 log buffer");
        let line = text.lines().next().expect("one log line");
        let rec: Value = serde_json::from_str(line).expect("json log");
        assert_eq!(rec["level"], 40);
        assert_eq!(rec["msg"], "request rejected");
        assert!(rec["time"].as_i64().unwrap() > 0);
        assert_eq!(rec["url"], "/api/x?token=***");
        assert_eq!(rec["n"], 2);
    }
}

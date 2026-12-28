//! 进程内事件总线（对齐 `kernel/bus.ts`）：单调序号 + 256 条环形历史。

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use serde_json::Value;

pub const HISTORY_LIMIT: usize = 256;

pub type EventHandler = Arc<dyn Fn(&Value) + Send + Sync>;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct BusEvent {
    pub seq: u64,
    pub topic: String,
    pub at: i64,
    pub data: Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct EventsPage {
    pub items: Vec<BusEvent>,
    #[serde(rename = "nextSeq")]
    pub next_seq: u64,
}

struct Inner {
    handlers: HashMap<String, Vec<(u64, EventHandler)>>,
    next_handler_id: u64,
    seq: u64,
    history: VecDeque<BusEvent>,
}

pub struct EventBus {
    inner: Mutex<Inner>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus {
    pub fn new() -> Self {
        EventBus {
            inner: Mutex::new(Inner {
                handlers: HashMap::new(),
                next_handler_id: 1,
                seq: 0,
                history: VecDeque::with_capacity(HISTORY_LIMIT),
            }),
        }
    }

    /// 订阅 topic；返回订阅 id（配合 `off` 取消）。
    pub fn on(&self, topic: &str, handler: EventHandler) -> u64 {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let id = inner.next_handler_id;
        inner.next_handler_id += 1;
        inner
            .handlers
            .entry(topic.to_string())
            .or_default()
            .push((id, handler));
        id
    }

    pub fn off(&self, topic: &str, id: u64) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(list) = inner.handlers.get_mut(topic) {
            list.retain(|(hid, _)| *hid != id);
        }
    }

    /// 发事件：序号 +1、写入环形历史、逐个投递（单个 handler 抛错被隔离）。返回成功投递数。
    pub fn emit(&self, topic: &str, payload: Option<Value>) -> usize {
        let (handlers, delivered) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.seq += 1;
            let seq = inner.seq;
            inner.history.push_back(BusEvent {
                seq,
                topic: topic.to_string(),
                at: crate::config::now_ms(),
                data: payload.clone().unwrap_or(Value::Null),
            });
            while inner.history.len() > HISTORY_LIMIT {
                inner.history.pop_front();
            }
            let handlers: Vec<EventHandler> = inner
                .handlers
                .get(topic)
                .map(|list| list.iter().map(|(_, h)| h.clone()).collect())
                .unwrap_or_default();
            (
                handlers,
                inner.handlers.get(topic).map(|l| l.len()).unwrap_or(0),
            )
        };
        let _ = delivered;
        let mut count = 0usize;
        for h in handlers {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                h(payload.as_ref().unwrap_or(&Value::Null))
            }));
            if result.is_ok() {
                count += 1;
            }
        }
        count
    }

    /// 按序号增量读取（`since` 为上次拿到的 `nextSeq`）；limit 上限 256。
    pub fn events_since(&self, since: u64, limit: usize) -> EventsPage {
        let capped = limit.clamp(1, HISTORY_LIMIT);
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let items: Vec<BusEvent> = inner
            .history
            .iter()
            .filter(|e| e.seq > since)
            .take(capped)
            .cloned()
            .collect();
        let next_seq = items.last().map(|e| e.seq).unwrap_or(since);
        EventsPage { items, next_seq }
    }

    pub fn topics(&self) -> Vec<String> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.handlers.keys().cloned().collect()
    }

    /// 当前最大序号
    pub fn cursor(&self) -> u64 {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).seq
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ring_history_and_incremental_reads() {
        let bus = EventBus::new();
        for i in 0..300 {
            bus.emit("scan", Some(json!({ "n": i })));
        }
        assert_eq!(bus.cursor(), 300);
        let page = bus.events_since(0, 100);
        assert_eq!(page.items.len(), 100);
        assert_eq!(page.items[0].seq, 45); // 300 - 256 + 1
        assert_eq!(page.next_seq, 144);

        let tail = bus.events_since(295, 100);
        assert_eq!(tail.items.len(), 5);
        assert_eq!(tail.next_seq, 300);
        let empty = bus.events_since(300, 100);
        assert_eq!(empty.next_seq, 300);
        assert!(empty.items.is_empty());
    }

    #[test]
    fn emit_delivers_and_isolates_panics() {
        let bus = EventBus::new();
        let seen = Arc::new(Mutex::new(0));
        let s2 = seen.clone();
        bus.on(
            "t",
            Arc::new(move |v| {
                if v.get("boom").is_some() {
                    panic!("handler boom");
                }
                *s2.lock().unwrap_or_else(|e| e.into_inner()) += 1;
            }),
        );
        bus.on("t", Arc::new(|_| {}));
        assert_eq!(bus.emit("t", Some(json!({"ok": true}))), 2);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            bus.emit("t", Some(json!({"boom": true})))
        }));
        assert!(r.is_ok(), "emit itself must not unwind");
        assert_eq!(*seen.lock().unwrap_or_else(|e| e.into_inner()), 1);
        assert_eq!(bus.emit("other", None), 0);
    }
}

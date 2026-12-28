//! 外壳心跳监督（移植 `kernel/watchdog-supervisor.ts`）。
//!
//! - 内核每 3s 通过 stdout `HEARTBEAT {json}` 心跳一次；
//! - 硬阈值 5 分钟无心跳 ⇒ 杀进程树重启；
//! - `WATCHDOG_AUTO_RESTART=hang`（默认）：只在心跳彻底断时重启（CPU 高但还活着不杀，避免误杀大扫描）；
//!   `always`：心跳断 或 CPU 连续 ≥95%（3 分钟）都重启；`off`：只记账不重启；
//! - 退避：30 分钟内最多重启 3 次，超了 GIVE UP 并留日志。

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Hang,
    Always,
    Off,
}

impl Mode {
    pub fn parse(raw: &str) -> Mode {
        match raw.trim() {
            "always" => Mode::Always,
            "off" => Mode::Off,
            _ => Mode::Hang,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    None,
    Restart,
    Giveup,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct Metrics {
    pub cpu_pct: f64,
    pub rss_mb: f64,
    pub loop_delay_ms: f64,
    pub stage: String,
}

impl Default for Metrics {
    fn default() -> Self {
        Self {
            cpu_pct: 0.0,
            rss_mb: 0.0,
            loop_delay_ms: 0.0,
            stage: String::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct CheckResult {
    pub action: Action,
    pub reason: &'static str,
    pub silent_ms: u64,
    pub restarts_in_window: usize,
}

pub struct Supervisor {
    pub mode: Mode,
    soft_ms: u64,
    hard_ms: u64,
    max_restarts: usize,
    window_ms: u64,
    cpu_pct: f64,
    cpu_hold_ms: u64,
    last_beat_at: Option<u64>,
    metrics: Metrics,
    cpu_breach_since: Option<u64>,
    restart_times: Vec<u64>,
    gave_up: bool,
}

impl Supervisor {
    pub fn from_env() -> Self {
        let mode = Mode::parse(&std::env::var("WATCHDOG_AUTO_RESTART").unwrap_or_default());
        Self::new(mode)
    }

    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
            soft_ms: 90_000,
            hard_ms: 5 * 60 * 1000,
            max_restarts: 3,
            window_ms: 30 * 60 * 1000,
            cpu_pct: 95.0,
            cpu_hold_ms: 3 * 60 * 1000,
            last_beat_at: None,
            metrics: Metrics::default(),
            cpu_breach_since: None,
            restart_times: Vec::new(),
            gave_up: false,
        }
    }

    pub fn beat(&mut self, now: u64, metrics: Metrics) {
        self.last_beat_at = Some(now);
        if metrics.cpu_pct >= self.cpu_pct {
            self.cpu_breach_since.get_or_insert(now);
        } else {
            self.cpu_breach_since = None;
        }
        self.metrics = metrics;
    }

    /// 内核重新拉起时清掉上一进程的心跳基线（从新进程收到第一条心跳起重新计时）。
    pub fn reset_after_spawn(&mut self) {
        self.last_beat_at = None;
        self.cpu_breach_since = None;
    }

    #[allow(dead_code)]
    pub fn last_metrics(&self) -> &Metrics {
        &self.metrics
    }

    #[allow(dead_code)]
    pub fn is_gave_up(&self) -> bool {
        self.gave_up
    }

    fn prune(&mut self, now: u64) -> usize {
        self.restart_times
            .retain(|t| now.saturating_sub(*t) <= self.window_ms);
        self.restart_times.len()
    }

    #[allow(dead_code)]
    pub fn restart_count(&mut self, now: u64) -> usize {
        self.prune(now)
    }

    pub fn check(&mut self, now: u64) -> CheckResult {
        let silent_ms = self
            .last_beat_at
            .map(|t| now.saturating_sub(t))
            .unwrap_or(0);
        let restarts_in_window = self.prune(now);
        if self.mode == Mode::Off || self.gave_up {
            return CheckResult {
                action: Action::None,
                reason: if self.gave_up { "gaveUp" } else { "off" },
                silent_ms,
                restarts_in_window,
            };
        }
        if self.last_beat_at.is_none() {
            return CheckResult {
                action: Action::None,
                reason: "starting",
                silent_ms: 0,
                restarts_in_window,
            };
        }
        let cpu_pct = self.metrics.cpu_pct;
        if cpu_pct >= self.cpu_pct {
            self.cpu_breach_since.get_or_insert(now);
        } else {
            self.cpu_breach_since = None;
        }
        let cpu_hang = self.mode == Mode::Always
            && silent_ms < self.hard_ms
            && self
                .cpu_breach_since
                .is_some_and(|since| now.saturating_sub(since) >= self.cpu_hold_ms);
        if silent_ms < self.hard_ms && !cpu_hang {
            return CheckResult {
                action: Action::None,
                reason: if silent_ms >= self.soft_ms {
                    "slow"
                } else {
                    "ok"
                },
                silent_ms,
                restarts_in_window,
            };
        }
        if restarts_in_window >= self.max_restarts {
            self.gave_up = true;
            return CheckResult {
                action: Action::Giveup,
                reason: "tooManyRestarts",
                silent_ms,
                restarts_in_window,
            };
        }
        self.restart_times.push(now);
        self.last_beat_at = None;
        self.cpu_breach_since = None;
        CheckResult {
            action: Action::Restart,
            reason: if cpu_hang { "cpuHang" } else { "noHeartbeat" },
            silent_ms,
            restarts_in_window: self.prune(now),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sup(mode: Mode) -> Supervisor {
        Supervisor::new(mode)
    }

    #[test]
    fn no_heartbeat_before_first_beat_does_nothing() {
        let mut s = sup(Mode::Hang);
        let r = s.check(1_000_000);
        assert_eq!(r.action, Action::None);
        assert_eq!(r.reason, "starting");
    }

    #[test]
    fn hang_mode_restarts_after_hard_timeout() {
        let mut s = sup(Mode::Hang);
        s.beat(1_000, Metrics::default());
        assert_eq!(s.check(1_000 + 299_000).action, Action::None);
        let r = s.check(1_000 + 300_000);
        assert_eq!(r.action, Action::Restart);
        assert_eq!(r.reason, "noHeartbeat");
        assert_eq!(r.silent_ms, 300_000);
        // 重启后 last_beat 清空，进入 starting 不重复触发
        assert_eq!(s.check(1_000 + 300_000 + 400_000).action, Action::None);
    }

    #[test]
    fn heartbeats_keep_it_alive_and_budget_gives_up() {
        let mut s = sup(Mode::Hang);
        for i in 0..10 {
            let now = 10_000 + i * 60_000;
            s.beat(now, Metrics::default());
            assert_eq!(s.check(now + 10_000).action, Action::None);
        }
        // 连续 4 次超时：前 3 次重启，第 4 次 give up
        for _ in 0..3 {
            s.beat(1_000_000, Metrics::default());
            let r = s.check(1_000_000 + 300_001);
            assert_eq!(r.action, Action::Restart);
        }
        s.beat(2_000_000, Metrics::default());
        let r = s.check(2_000_000 + 300_001);
        assert_eq!(r.action, Action::Giveup);
        assert_eq!(r.reason, "tooManyRestarts");
        assert!(s.is_gave_up());
    }

    #[test]
    fn always_mode_restarts_on_sustained_cpu() {
        let mut s = sup(Mode::Always);
        let hot = Metrics {
            cpu_pct: 99.0,
            ..Default::default()
        };
        s.beat(0, hot.clone());
        // 心跳持续，但 CPU 持续 3 分钟后触发 cpuHang
        s.beat(60_000, hot.clone());
        s.beat(120_000, hot.clone());
        s.beat(180_000, hot.clone());
        let r = s.check(180_000);
        assert_eq!(r.action, Action::Restart);
        assert_eq!(r.reason, "cpuHang");
        // hang 模式不因 CPU 被杀
        let mut h = sup(Mode::Hang);
        h.beat(0, hot.clone());
        h.beat(180_000, hot);
        assert_eq!(h.check(180_000).action, Action::None);
    }

    #[test]
    fn off_mode_never_restarts() {
        let mut s = sup(Mode::Off);
        s.beat(0, Metrics::default());
        let r = s.check(10_000_000);
        assert_eq!(r.action, Action::None);
        assert_eq!(r.reason, "off");
    }
}

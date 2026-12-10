use crate::config::Config;
use std::time::Duration;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Initializing,
    Online,
    Offline,
    Repairing,
    RetryWait,
    Degraded,
    Paused,
}
#[derive(Clone, Debug)]
pub struct Monitor {
    pub phase: Phase,
    pub online: bool,
    pub failures: u32,
    pub successes: u64,
    pub failed_writes: u64,
    pub last_repair: Option<u64>,
    pub last_connection: Option<u64>,
    pub last_error: Option<String>,
    pub current: Option<u8>,
}
impl Monitor {
    pub fn new() -> Self {
        Self {
            phase: Phase::Initializing,
            online: false,
            failures: 0,
            successes: 0,
            failed_writes: 0,
            last_repair: None,
            last_connection: None,
            last_error: None,
            current: None,
        }
    }
    pub fn success(&mut self, mode: u8, applied: bool, now: u64) {
        if !self.online {
            self.last_connection = Some(now);
        }
        self.online = true;
        self.phase = Phase::Online;
        self.failures = 0;
        self.current = Some(mode);
        self.last_error = None;
        if applied {
            self.successes += 1;
            self.last_repair = Some(now);
        }
    }
    // Normal Easy-Switch absence is not a failed repair. Retain the configured
    // offline polling interval even after hours on another host.
    pub fn expected_offline(&mut self, message: String) {
        self.online = false;
        self.current = None;
        self.last_error = Some(message);
        self.failures = 0;
        self.phase = Phase::Offline;
    }
    pub fn failure(&mut self, message: String, attempted: bool, c: &Config) {
        self.online = false;
        self.current = None;
        self.last_error = Some(message);
        self.failures = self.failures.saturating_add(1);
        if attempted {
            self.failed_writes += 1;
        }
        self.phase = if self.failures >= c.reconnect_retry_count {
            Phase::Degraded
        } else if attempted {
            Phase::RetryWait
        } else {
            Phase::Offline
        };
    }
    pub fn delay(&self, c: &Config) -> Duration {
        let ms = match self.phase {
            Phase::Online => c.poll_ms,
            Phase::RetryWait => c.reconnect_retry_interval_ms,
            Phase::Degraded => c
                .offline_poll_ms
                .saturating_mul(
                    1u64 << self.failures.saturating_sub(c.reconnect_retry_count).min(4),
                )
                .min(60000),
            _ => c.offline_poll_ms,
        };
        Duration::from_millis(ms)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failures_back_off_and_reconnect_resets() {
        let c = Config::new(0xc52b, 1, None, 0);
        let mut m = Monitor::new();
        m.failure("offline".into(), false, &c);
        assert_eq!(m.phase, Phase::Offline);
        m.failure("write failed".into(), true, &c);
        assert_eq!(m.phase, Phase::RetryWait);
        m.failure("write failed".into(), true, &c);
        assert_eq!(m.phase, Phase::Degraded);
        assert_eq!(m.failed_writes, 2);
        for _ in 0..100 {
            m.failure("offline".into(), false, &c);
        }
        assert!(m.delay(&c).as_millis() <= 60000);
        m.success(0, true, 42);
        assert_eq!(m.phase, Phase::Online);
        assert_eq!(m.successes, 1);
        assert_eq!(m.last_connection, Some(42));
        assert_eq!(m.failures, 0);
    }
    #[test]
    fn expected_offline_does_not_delay_easy_switch_return() {
        let c = Config::new(0xc52b, 1, None, 0);
        let mut m = Monitor::new();
        for _ in 0..1000 {
            m.expected_offline("HID++ error 0x09".into());
        }
        assert_eq!(m.phase, Phase::Offline);
        assert_eq!(m.delay(&c), Duration::from_millis(c.offline_poll_ms));
        assert_eq!(m.failed_writes, 0);
        m.success(0, true, 1000);
        assert_eq!(m.successes, 1);
    }
    #[test]
    fn read_only_observations_not_repairs() {
        let mut m = Monitor::new();
        m.success(2, false, 1);
        m.success(2, false, 2);
        assert_eq!(m.successes, 0);
        assert_eq!(m.last_connection, Some(1));
    }
}

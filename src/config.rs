use crate::protocol::{desired_mode, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub receiver_pid: u16,
    pub slot: u8,
    pub receiver_serial: Option<String>,
    pub baseline_mode: u8,
    pub resolution: String,
    pub poll_ms: u64,
    pub timeout_ms: u64,
    pub settle_ms: u64,
    pub force_on_reconnect: bool,
    pub dry_run: bool,
}

impl Config {
    pub fn new(pid: u16, slot: u8, serial: Option<String>, baseline_mode: u8) -> Self {
        Self {
            receiver_pid: pid, slot, receiver_serial: serial, baseline_mode,
            resolution: "captured".into(), poll_ms: 1000, timeout_ms: 350,
            settle_ms: 250, force_on_reconnect: true, dry_run: false,
        }
    }

    pub fn validate(&self) -> Result<u8> {
        if !(1..=6).contains(&self.slot) { return Err("Receiver slot must be 1..6".into()); }
        if !(250..=60000).contains(&self.poll_ms) { return Err("poll_ms must be 250..60000".into()); }
        if !(50..=5000).contains(&self.timeout_ms) { return Err("timeout_ms must be 50..5000".into()); }
        if self.settle_ms > 5000 { return Err("settle_ms must be <=5000".into()); }
        desired_mode(self.baseline_mode, &self.resolution)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn config_roundtrip_and_validation() {
        let mut c = Config::new(0xc548, 1, None, 2);
        let raw = toml::to_string_pretty(&c).unwrap();
        let restored: Config = toml::from_str(&raw).unwrap();
        assert_eq!(restored.validate().unwrap(), 2);
        c.slot = 0;
        assert!(c.validate().is_err());
        c.slot = 1;
        c.poll_ms = 1;
        assert!(c.validate().is_err());
    }
}

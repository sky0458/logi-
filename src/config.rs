use crate::protocol::{desired_mode, Result};
use serde::{Deserialize, Serialize};
use std::{fs, io::Write, path::Path};

fn detection_mode() -> String {
    "hybrid".into()
}
fn hybrid_online() -> u64 {
    5000
}
fn event_budget() -> u64 {
    1500
}
fn event_timeout() -> u64 {
    150
}
fn fast_delays() -> Vec<u64> {
    vec![25, 50, 100, 200]
}
fn yes() -> bool {
    true
}
fn retries() -> u32 {
    3
}
fn retry_ms() -> u64 {
    500
}
fn offline_ms() -> u64 {
    1500
}
fn log_level() -> String {
    "INFO".into()
}
fn log_mb() -> u64 {
    5
}
fn log_files() -> u32 {
    3
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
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
    #[serde(default)]
    pub hid_version: Option<String>,
    #[serde(default = "retries")]
    pub reconnect_retry_count: u32,
    #[serde(default = "retry_ms")]
    pub reconnect_retry_interval_ms: u64,
    #[serde(default = "offline_ms")]
    pub offline_poll_ms: u64,
    #[serde(default = "yes")]
    pub auto_repair_enabled: bool,
    #[serde(default = "yes")]
    pub start_minimized: bool,
    #[serde(default)]
    pub auto_start: bool,
    #[serde(default = "yes")]
    pub log_enabled: bool,
    #[serde(default = "log_level")]
    pub log_level: String,
    #[serde(default = "log_mb")]
    pub log_max_size_mb: u64,
    #[serde(default = "log_files")]
    pub log_max_files: u32,
    #[serde(default)]
    pub notify_failure: bool,
    #[serde(default)]
    pub notify_success: bool,
    #[serde(default = "detection_mode")]
    pub detection_mode: String,
    #[serde(default = "yes")]
    pub usb_event_enabled: bool,
    #[serde(default = "yes")]
    pub hidpp_event_enabled: bool,
    #[serde(default = "event_budget")]
    pub fast_retry_budget_ms: u64,
    #[serde(default = "event_timeout")]
    pub event_probe_timeout_ms: u64,
    #[serde(default = "fast_delays")]
    pub fast_retry_delays_ms: Vec<u64>,
    #[serde(default = "hybrid_online")]
    pub hybrid_online_poll_ms: u64,
}
impl Config {
    pub fn new(pid: u16, slot: u8, serial: Option<String>, baseline_mode: u8) -> Self {
        Self {
            receiver_pid: pid,
            slot,
            receiver_serial: serial,
            baseline_mode,
            resolution: "captured".into(),
            poll_ms: 1000,
            timeout_ms: 350,
            settle_ms: 250,
            force_on_reconnect: true,
            dry_run: false,
            hid_version: None,
            reconnect_retry_count: retries(),
            reconnect_retry_interval_ms: retry_ms(),
            offline_poll_ms: offline_ms(),
            auto_repair_enabled: true,
            start_minimized: true,
            auto_start: false,
            log_enabled: true,
            log_level: log_level(),
            log_max_size_mb: log_mb(),
            log_max_files: log_files(),
            notify_failure: false,
            notify_success: false,
            detection_mode: detection_mode(),
            usb_event_enabled: true,
            hidpp_event_enabled: true,
            fast_retry_budget_ms: event_budget(),
            event_probe_timeout_ms: event_timeout(),
            fast_retry_delays_ms: fast_delays(),
            hybrid_online_poll_ms: hybrid_online(),
        }
    }
    pub fn validate(&self) -> Result<u8> {
        if self.receiver_pid == 0 {
            return Err("Receiver PID is required".into());
        }
        if !(1..=6).contains(&self.slot) {
            return Err("Receiver slot must be 1..6".into());
        }
        if !(250..=60000).contains(&self.poll_ms) {
            return Err("poll_ms must be 250..60000".into());
        }
        if !(50..=5000).contains(&self.timeout_ms) {
            return Err("timeout_ms must be 50..5000".into());
        }
        if self.settle_ms > 5000 {
            return Err("settle_ms must be <=5000".into());
        }
        if !(1..=10).contains(&self.reconnect_retry_count) {
            return Err("retry count must be 1..10".into());
        }
        if !(100..=60000).contains(&self.reconnect_retry_interval_ms) {
            return Err("retry interval must be 100..60000".into());
        }
        if !(250..=60000).contains(&self.offline_poll_ms) {
            return Err("offline interval must be 250..60000".into());
        }
        if !(1..=100).contains(&self.log_max_size_mb) || !(1..=20).contains(&self.log_max_files) {
            return Err("log size 1..100 MB, file count 1..20".into());
        }
        if !matches!(
            self.log_level.as_str(),
            "ERROR" | "WARN" | "INFO" | "DEBUG" | "TRACE" | "OFF"
        ) {
            return Err("Invalid log level".into());
        }
        if !matches!(self.detection_mode.as_str(), "hybrid" | "polling") {
            return Err("Detection mode must be hybrid or polling".into());
        }
        if !(250..=60000).contains(&self.hybrid_online_poll_ms)
            || !(100..=10000).contains(&self.fast_retry_budget_ms)
            || !(50..=1000).contains(&self.event_probe_timeout_ms)
            || self.fast_retry_delays_ms.len() > 8
            || self
                .fast_retry_delays_ms
                .iter()
                .any(|d| !(5..=2000).contains(d))
        {
            return Err("Invalid event retry settings".into());
        }
        desired_mode(self.baseline_mode, &self.resolution)
    }
    pub fn same_binding(&self, other: &Self) -> bool {
        self.receiver_pid == other.receiver_pid
            && self.slot == other.slot
            && self.receiver_serial == other.receiver_serial
            && self.baseline_mode == other.baseline_mode
            && self.hid_version == other.hid_version
    }
    pub fn defaults_preserving_binding(&self) -> Self {
        let mut c = Self::new(
            self.receiver_pid,
            self.slot,
            self.receiver_serial.clone(),
            self.baseline_mode,
        );
        c.hid_version = self.hid_version.clone();
        c.auto_start = self.auto_start;
        c
    }
}
fn backup(path: &Path) -> std::path::PathBuf {
    path.with_extension("toml.v01.bak")
}
pub fn load(path: &Path) -> Result<Config> {
    let raw = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let c: Config = toml::from_str(&raw).map_err(|e| e.to_string())?;
    c.validate()?;
    let parsed: toml::Value = toml::from_str(&raw).map_err(|e| e.to_string())?;
    if parsed.get("reconnect_retry_count").is_none() {
        let target = backup(path);
        if !target.exists() {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)
                .map_err(|e| e.to_string())?;
            file.write_all(raw.as_bytes())
                .and_then(|_| file.sync_all())
                .map_err(|e| e.to_string())?;
        }
        save(path, &c)?;
    }
    Ok(c)
}
pub fn save(path: &Path, c: &Config) -> Result<()> {
    c.validate()?;
    let raw = toml::to_string_pretty(c).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("toml.tmp");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| format!("{}: {e}", tmp.display()))?;
    let result = file.write_all(raw.as_bytes()).and_then(|_| file.sync_all());
    drop(file);
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip_and_validation() {
        let mut c = Config::new(0xc52b, 1, None, 0);
        let raw = toml::to_string_pretty(&c).unwrap();
        assert_eq!(toml::from_str::<Config>(&raw).unwrap(), c);
        c.slot = 0;
        assert!(c.validate().is_err());
        c.slot = 1;
        c.reconnect_retry_count = 0;
        assert!(c.validate().is_err());
    }
    #[test]
    fn migration_preserves_normal_mode_and_dry_run() {
        let dir = std::env::temp_dir().join(format!("logi-test-migrate-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        let raw = "receiver_pid=50475\nslot=1\nbaseline_mode=2\nresolution='captured'\npoll_ms=1000\ntimeout_ms=350\nsettle_ms=250\nforce_on_reconnect=true\ndry_run=true\n";
        fs::write(&path, raw).unwrap();
        let c = load(&path).unwrap();
        assert_eq!(c.baseline_mode, 2);
        assert!(c.dry_run);
        assert_eq!(c.reconnect_retry_count, 3);
        assert_eq!(fs::read_to_string(backup(&path)).unwrap(), raw);
        assert_eq!(load(&path).unwrap(), c);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn invalid_save_preserves_file() {
        let dir = std::env::temp_dir().join(format!("logi-test-save-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        let mut c = Config::new(0xc52b, 1, None, 0);
        save(&path, &c).unwrap();
        let before = fs::read(&path).unwrap();
        c.poll_ms = 0;
        assert!(save(&path, &c).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::write(path.with_extension("toml.tmp"), "other").unwrap();
        c.poll_ms = 500;
        assert!(save(&path, &c).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn reset_preserves_binding() {
        let mut c = Config::new(0xc52b, 3, Some("receiver".into()), 2);
        c.poll_ms = 4000;
        let reset = c.defaults_preserving_binding();
        assert!(c.same_binding(&reset));
        assert_eq!(reset.poll_ms, 1000);
    }
}

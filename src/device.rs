use crate::config::Config;
use crate::protocol::{self, Client, Result, Transport};
use crate::{hid_dispatcher::Dispatcher, scheduler::Signal};
use hidapi::{DeviceInfo, HidApi, HidDevice};
use std::{ffi::CString, sync::Arc, thread, time::Duration};

struct Hid {
    short: Option<HidDevice>,
    long: Option<HidDevice>,
    short_path: Option<CString>,
    long_path: Option<CString>,
    dispatcher: Option<Dispatcher>,
}
impl Hid {
    fn prefer_short(&self) -> bool {
        self.short.is_some()
    }
}
impl Transport for Hid {
    fn write(&self, data: &[u8]) -> Result<()> {
        let device = match data.first() {
            Some(0x10) => self.short.as_ref(),
            Some(0x11) => self.long.as_ref(),
            _ => None,
        }
        .ok_or("Missing HID++ report endpoint")?;
        if let Some(dispatcher) = &self.dispatcher {
            dispatcher.expect(data)?;
        }
        let n = device.write(data).map_err(|e| format!("HID write: {e}"))?;
        // Some Windows backends report the padded HID report length.
        if n < data.len() {
            return Err(format!("Short HID write: {n}"));
        }
        Ok(())
    }
    fn read(&self, data: &mut [u8], timeout_ms: i32) -> Result<usize> {
        if let Some(dispatcher) = &self.dispatcher {
            return dispatcher.read(data, timeout_ms);
        }
        let start = std::time::Instant::now();
        let timeout = Duration::from_millis(timeout_ms.max(0) as u64);
        loop {
            let mut errors = Vec::new();
            let mut opened = 0;
            for device in [&self.long, &self.short].into_iter().flatten() {
                opened += 1;
                match device.read_timeout(data, 0) {
                    Ok(n) if n > 0 => return Ok(n),
                    Ok(_) => {}
                    Err(e) => errors.push(e.to_string()),
                }
            }
            if opened == 0 || errors.len() == opened {
                return Err(format!("HID read failed: {}", errors.join("; ")));
            }
            if start.elapsed() >= timeout {
                return Ok(0);
            }
            thread::sleep(Duration::from_millis(2));
        }
    }
}

pub fn endpoints(api: &HidApi) -> impl Iterator<Item = &DeviceInfo> {
    api.device_list().filter(|d| {
        d.vendor_id() == 0x046d && d.usage_page() == 0xff00 && matches!(d.usage(), 1 | 2)
    })
}
fn serial(d: &DeviceInfo) -> Option<&str> {
    d.serial_number().filter(|s| !s.is_empty())
}

fn open(api: &HidApi, config: &Config) -> Result<(Hid, Option<String>)> {
    let candidates: Vec<_> = endpoints(api)
        .filter(|d| {
            d.product_id() == config.receiver_pid
                && config
                    .receiver_serial
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .is_none_or(|s| serial(d) == Some(s))
        })
        .collect();
    let shorts: Vec<_> = candidates
        .iter()
        .copied()
        .filter(|d| d.usage() == 1)
        .collect();
    let longs: Vec<_> = candidates
        .iter()
        .copied()
        .filter(|d| d.usage() == 2)
        .collect();
    if candidates.is_empty() || shorts.len() > 1 || longs.len() > 1 {
        return Err(format!(
            "Expected unique HID++ receiver interfaces; short={}, long={}",
            shorts.len(),
            longs.len()
        ));
    }
    if let (Some(s), Some(l)) = (shorts.first(), longs.first()) {
        if let (Some(a), Some(b)) = (serial(s), serial(l)) {
            if a != b {
                return Err("Short and long receiver serials differ".into());
            }
        }
    }
    let connect = |d: &&DeviceInfo| {
        d.open_device(api)
            .map_err(|e| format!("Open usage {:04x}: {e}", d.usage()))
    };
    let short = shorts.first().map(connect).transpose()?;
    let long = longs.first().map(connect).transpose()?;
    let identity = candidates.iter().find_map(|d| serial(d)).map(str::to_owned);
    let short_path = shorts.first().map(|d| d.path().to_owned());
    let long_path = longs.first().map(|d| d.path().to_owned());
    Ok((
        Hid {
            short,
            long,
            short_path,
            long_path,
            dispatcher: None,
        },
        identity,
    ))
}

// Use short requests on receivers that expose the short collection; a
// read-only feature probe can fall back to long reports before any writes.
fn wheel_client<'a>(
    device: &'a Hid,
    slot: u8,
    timeout: Duration,
    seed: u8,
    deadline: Option<std::time::Instant>,
    guard: Option<&'a dyn Fn() -> bool>,
) -> Result<(Client<'a, Hid>, u8)> {
    let mut c = Client::new(device, slot, timeout, seed);
    c.set_deadline(deadline);
    c.set_guard(guard);
    c.prefer_short(device.prefer_short());
    match c.wheel_index() {
        Ok(index) => Ok((c, index)),
        Err(e) if e == "Connection generation changed" => Err(e),
        Err(short_error) if device.short.is_some() && device.long.is_some() => {
            c.prefer_short(false);
            match c.wheel_index() {
                Ok(index) => Ok((c, index)),
                Err(e) if e == "Connection generation changed" => Err(e),
                Err(long_error) => Err(format!("short: {short_error}; long: {long_error}")),
            }
        }
        Err(e) => Err(e),
    }
}

// HID++ 1.0 receiver register 0x00. Only the wireless notification bit is
// modified; all other bytes are read and retained. Never restore a stale
// snapshot on exit (other software may have changed the shared register).
fn receiver_exchange(
    device: &Hid,
    command: u8,
    flags: [u8; 3],
    timeout_ms: u64,
) -> Result<[u8; 3]> {
    let tx = [0x10, 0xff, command, 0, flags[0], flags[1], flags[2]];
    device.write(&tx)?;
    let start = std::time::Instant::now();
    let timeout = Duration::from_millis(timeout_ms);
    loop {
        let left = timeout.saturating_sub(start.elapsed());
        if left.is_zero() {
            return Err("Receiver notification register timeout".into());
        }
        let mut rx = [0u8; 64];
        let n = device.read(&mut rx, left.as_millis().max(1) as i32)?;
        if n >= 7 && rx[0] == 0x10 && rx[1] == 0xff && rx[2] == command && rx[3] == 0 {
            return Ok([rx[4], rx[5], rx[6]]);
        }
        if n >= 6 && rx[1] == 0xff && rx[2] == 0x8f && rx[3] == command && rx[4] == 0 {
            return Err(format!(
                "Receiver notification register error 0x{:02x}",
                rx[5]
            ));
        }
    }
}
fn receiver_flags(device: &Hid, timeout_ms: u64) -> Result<[u8; 3]> {
    receiver_exchange(device, 0x81, [0; 3], timeout_ms)
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub pid: u16,
    pub slot: u8,
    pub serial: Option<String>,
    pub version: Option<(u8, u8)>,
    pub mode: u8,
}
impl Candidate {
    pub fn label(&self) -> String {
        let kind = match self.pid {
            0xc52b | 0xc532 => "Unifying",
            0xc548 => "Bolt",
            _ => "Logitech HID++",
        };
        format!(
            "{kind} {:04X} / slot {} / HID++ {} / mode {}",
            self.pid,
            self.slot,
            self.version
                .map(|(a, b)| format!("{a}.{b}"))
                .unwrap_or_else(|| "?".into()),
            self.mode
        )
    }
    pub fn config(&self) -> Config {
        let mut c = Config::new(self.pid, self.slot, self.serial.clone(), self.mode);
        c.hid_version = self.version.map(|(a, b)| format!("{a}.{b}"));
        c
    }
}

pub struct Session {
    api: Option<HidApi>,
    device: Option<Hid>,
    seed: u8,
    wireless_attempted: bool,
}
impl Session {
    pub fn new() -> Self {
        Self {
            api: None,
            device: None,
            seed: 0,
            wireless_attempted: false,
        }
    }
    pub fn reset(&mut self) {
        self.device = None;
        self.wireless_attempted = false;
    }
    pub fn wireless_active(&self) -> bool {
        self.device
            .as_ref()
            .and_then(|d| d.dispatcher.as_ref())
            .is_some_and(Dispatcher::healthy)
    }
    pub fn ensure_wireless(
        &mut self,
        config: &Config,
        signal: Arc<Signal>,
        dry_run: bool,
    ) -> Option<Result<()>> {
        if self.wireless_attempted || !matches!(config.receiver_pid, 0xc52b | 0xc532) {
            return None;
        }
        let device = self.device.as_mut()?;
        self.wireless_attempted = true;
        if device.short.is_none() {
            return Some(Err("Unifying short collection unavailable".into()));
        }
        let result = (|| {
            let api = self.api.as_ref().ok_or("HID API unavailable")?;
            let readers = [&device.short_path, &device.long_path]
                .into_iter()
                .flatten()
                .map(|path| api.open_path(path).map_err(|e| e.to_string()))
                .collect::<Result<Vec<_>>>()?;
            // Prove that the separate input handles actually receive receiver replies
            // before changing a shared receiver flag or using this transport.
            device.dispatcher = Some(Dispatcher::start(
                readers,
                signal,
                config.receiver_pid,
                config.slot,
            )?);
            let mut flags = receiver_flags(device, 150)?;
            if flags[1] & 1 == 0 {
                if dry_run || !config.auto_repair_enabled {
                    return Err("Wireless notification bit disabled; read-only mode".into());
                }
                flags[1] |= 1;
                receiver_exchange(device, 0x80, flags, 150)?;
                if receiver_flags(device, 150)?[1] & 1 == 0 {
                    return Err("Wireless notification bit did not read back".into());
                }
            }
            Ok(())
        })();
        if result.is_err() {
            // Old synchronous input handles may have received duplicate replies.
            // Reopen them instead of reusing a stale input queue.
            self.device = None;
        }
        Some(result)
    }
    fn api(&mut self) -> Result<&mut HidApi> {
        if self.api.is_none() {
            self.api = Some(HidApi::new().map_err(|e| e.to_string())?);
        }
        self.api
            .as_mut()
            .ok_or_else(|| "HID API unavailable".into())
    }
    pub fn scan(&mut self, verbose: bool) -> Result<Vec<Candidate>> {
        self.reset();
        let api = self.api()?;
        api.refresh_devices().map_err(|e| e.to_string())?;
        if verbose {
            for d in api.device_list().filter(|d| d.vendor_id() == 0x046d) {
                println!(
                    "HID PID={:04x} usage={:04x}:{:04x} interface={} product={:?}",
                    d.product_id(),
                    d.usage_page(),
                    d.usage(),
                    d.interface_number(),
                    d.product_string()
                );
            }
        }
        let mut pids: Vec<u16> = endpoints(api).map(|d| d.product_id()).collect();
        pids.sort_unstable();
        pids.dedup();
        let mut found = Vec::new();
        for pid in pids {
            let config = Config::new(pid, 1, None, 0);
            let (device, serial) = match open(api, &config) {
                Ok(pair) => pair,
                Err(e) => {
                    if verbose {
                        println!("PID={pid:04x}: {e}");
                    }
                    continue;
                }
            };
            for slot in 1..=6 {
                let result =
                    wheel_client(&device, slot, Duration::from_millis(650), slot, None, None)
                        .and_then(|(mut c, index)| {
                            let mode = c.get_mode(index)?;
                            let version = c.ping().ok();
                            Ok((mode, version))
                        });
                match result {
                    Ok((mode, version)) => {
                        let candidate = Candidate {
                            pid,
                            slot,
                            serial: serial.clone(),
                            version,
                            mode,
                        };
                        if verbose {
                            println!("SUPPORTED {}", candidate.label());
                        }
                        found.push(candidate);
                    }
                    Err(e) => {
                        if verbose {
                            println!("PID={pid:04x} slot={slot}: {e}");
                        }
                    }
                }
            }
        }
        Ok(found)
    }
    pub fn capture(&mut self, config: &Config) -> Result<Candidate> {
        self.reset();
        let api = self.api()?;
        api.refresh_devices().map_err(|e| e.to_string())?;
        let (device, serial) = open(api, config)?;
        let (mut c, index) = wheel_client(
            &device,
            config.slot,
            Duration::from_millis(config.timeout_ms),
            0,
            None,
            None,
        )?;
        let mode = c.get_mode(index)?;
        protocol::validate_mode(mode)?;
        Ok(Candidate {
            pid: config.receiver_pid,
            slot: config.slot,
            serial,
            mode,
            version: c.ping().ok(),
        })
    }
    pub fn probe(
        &mut self,
        config: &Config,
        reconnect: bool,
        manual: bool,
        dry_run: bool,
    ) -> std::result::Result<Observation, ProbeError> {
        self.probe_guarded(config, reconnect, manual, dry_run, None, &|| true)
    }
    pub fn probe_guarded(
        &mut self,
        config: &Config,
        reconnect: bool,
        manual: bool,
        dry_run: bool,
        deadline: Option<std::time::Instant>,
        valid: &dyn Fn() -> bool,
    ) -> std::result::Result<Observation, ProbeError> {
        let result = self.probe_inner(config, reconnect, manual, dry_run, deadline, valid);
        if let Err(e) = &result {
            if e.message == "Connection generation changed" {
                return result;
            }
            let expected_offline = !e.attempted
                && (e.message.contains("0x09") || e.message.contains("HID++ response timeout"));
            let mut listener_live = self.wireless_active();
            if listener_live
                && !e.attempted
                && e.message.contains("HID++ response timeout")
                && deadline.is_none()
            {
                // Verify receiver-side communication before treating a lost mouse
                // response as a normal wireless disconnect. Failure falls back to
                // the original synchronous transport on the next attempt.
                listener_live = self
                    .device
                    .as_ref()
                    .is_some_and(|device| receiver_flags(device, 100).is_ok());
            }
            let can_subscribe = deadline.is_none()
                && !self.wireless_attempted
                && config.detection_mode == "hybrid"
                && config.hidpp_event_enabled
                && matches!(config.receiver_pid, 0xc52b | 0xc532)
                && self.device.is_some();
            if !expected_offline || !(listener_live || can_subscribe) {
                let attempted = self.wireless_attempted;
                self.reset();
                self.wireless_attempted = attempted;
            }
        }
        result
    }
    fn probe_inner(
        &mut self,
        config: &Config,
        reconnect: bool,
        manual: bool,
        dry_run: bool,
        deadline: Option<std::time::Instant>,
        valid: &dyn Fn() -> bool,
    ) -> std::result::Result<Observation, ProbeError> {
        if self
            .device
            .as_ref()
            .and_then(|d| d.dispatcher.as_ref())
            .is_some_and(|d| !d.healthy())
        {
            self.reset();
            self.wireless_attempted = true; // reopen in the verified synchronous mode
        }
        if !valid() {
            return Err(ProbeError::offline("Connection generation changed".into()));
        }
        if self.device.is_none() {
            let api = self.api().map_err(ProbeError::offline)?;
            api.refresh_devices()
                .map_err(|e| ProbeError::offline(e.to_string()))?;
            let (device, _) = open(api, config).map_err(ProbeError::offline)?;
            self.device = Some(device);
        }
        if !valid() {
            return Err(ProbeError::offline("Connection generation changed".into()));
        }
        let device = self
            .device
            .as_ref()
            .ok_or_else(|| ProbeError::offline("No HID device".into()))?;
        self.seed = self.seed.wrapping_add(5);
        let (mut c, mut index) = wheel_client(
            device,
            config.slot,
            Duration::from_millis(config.timeout_ms),
            self.seed,
            deadline,
            Some(valid),
        )
        .map_err(ProbeError::offline)?;
        if reconnect && config.settle_ms > 0 {
            let until = std::time::Instant::now() + Duration::from_millis(config.settle_ms);
            loop {
                if !valid() {
                    return Err(ProbeError::offline("Connection generation changed".into()));
                }
                let remaining = until.saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                thread::sleep(remaining.min(Duration::from_millis(20)));
            }
            index = c.wheel_index().map_err(ProbeError::offline)?;
        }
        let current = c.get_mode(index).map_err(ProbeError::offline)?;
        if !valid() {
            return Err(ProbeError::offline("Connection generation changed".into()));
        }
        let desired = config.validate().map_err(ProbeError::offline)?;
        let write = manual
            || protocol::should_write(current, desired, reconnect, config.force_on_reconnect);
        let applied = write && !dry_run;
        if applied {
            c.set_mode_guarded(index, desired, valid)
                .map_err(|message| ProbeError {
                    message,
                    attempted: true,
                })?;
        }
        Ok(Observation {
            current: if applied { desired } else { current },
            previous: current,
            desired,
            applied,
            would_write: write && dry_run,
        })
    }
}

pub struct Observation {
    pub current: u8,
    pub previous: u8,
    pub desired: u8,
    pub applied: bool,
    pub would_write: bool,
}

#[derive(Debug)]
pub struct ProbeError {
    pub message: String,
    pub attempted: bool,
}
impl ProbeError {
    fn offline(message: String) -> Self {
        Self {
            message,
            attempted: false,
        }
    }
}

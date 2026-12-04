use crate::config::Config;
use crate::protocol::{self, Client, Result, Transport};
use hidapi::{HidApi, HidDevice, DeviceInfo};
use std::{
    env, fs, io::{self, Write}, path::{Path, PathBuf},
    thread, time::{Duration, SystemTime, UNIX_EPOCH},
};

struct Hid {
    short: Option<HidDevice>,
    long: Option<HidDevice>,
}
impl Hid {
    fn prefer_short(&self) -> bool { self.short.is_some() }
}
impl Transport for Hid {
    fn write(&self, data: &[u8]) -> Result<()> {
        let device = match data.first() {
            Some(0x10) => self.short.as_ref(),
            Some(0x11) => self.long.as_ref(),
            _ => None,
        }.ok_or("Missing HID++ report endpoint")?;
        let n = device.write(data).map_err(|e| format!("HID write: {e}"))?;
        // Some Windows backends report the padded HID report length.
        if n < data.len() { return Err(format!("Short HID write: {n}")); }
        Ok(())
    }
    fn read(&self, data: &mut [u8], timeout_ms: i32) -> Result<usize> {
        let start = std::time::Instant::now();
        let timeout = Duration::from_millis(timeout_ms.max(0) as u64);
        loop {
            let mut errors = Vec::new();
            let mut opened = 0;
            for device in [&self.long, &self.short].into_iter().flatten() {
                opened += 1;
                match device.read_timeout(data, 0) {
                    Ok(n) if n > 0 => return Ok(n),
                    Ok(_) => {},
                    Err(e) => errors.push(e.to_string()),
                }
            }
            if opened == 0 || errors.len() == opened {
                return Err(format!("HID read failed: {}", errors.join("; ")));
            }
            if start.elapsed() >= timeout { return Ok(0); }
            thread::sleep(Duration::from_millis(2));
        }
    }
}

fn endpoints(api: &HidApi) -> impl Iterator<Item = &DeviceInfo> {
    api.device_list().filter(|d| d.vendor_id() == 0x046d &&
        d.usage_page() == 0xff00 && matches!(d.usage(), 1 | 2))
}
fn serial(d: &DeviceInfo) -> Option<&str> {
    d.serial_number().filter(|s| !s.is_empty())
}

fn open(api: &HidApi, config: &Config) -> Result<(Hid, Option<String>)> {
    let candidates: Vec<_> = endpoints(api).filter(|d| {
        d.product_id() == config.receiver_pid &&
        config.receiver_serial.as_deref().filter(|s| !s.is_empty()).map_or(true, |s| serial(d) == Some(s))
    }).collect();
    let shorts: Vec<_> = candidates.iter().copied().filter(|d| d.usage() == 1).collect();
    let longs: Vec<_> = candidates.iter().copied().filter(|d| d.usage() == 2).collect();
    if candidates.is_empty() || shorts.len() > 1 || longs.len() > 1 {
        return Err(format!("Expected unique HID++ receiver interfaces; short={}, long={}", shorts.len(), longs.len()));
    }
    if let (Some(s), Some(l)) = (shorts.first(), longs.first()) {
        if let (Some(a), Some(b)) = (serial(s), serial(l)) {
            if a != b { return Err("Short and long receiver serials differ".into()); }
        }
    }
    let connect = |d: &&DeviceInfo| d.open_device(api).map_err(|e| format!("Open usage {:04x}: {e}", d.usage()));
    let short = shorts.first().map(connect).transpose()?;
    let long = longs.first().map(connect).transpose()?;
    let identity = candidates.iter().find_map(|d| serial(d)).map(str::to_owned);
    Ok((Hid { short, long }, identity))
}

// Use short requests on receivers that expose the short collection; a
// read-only feature probe can fall back to long reports before any writes.
fn wheel_client<'a>(device: &'a Hid, slot: u8, timeout: Duration, seed: u8) -> Result<(Client<'a, Hid>, u8)> {
    let mut c = Client::new(device, slot, timeout, seed);
    c.prefer_short(device.prefer_short());
    match c.wheel_index() {
        Ok(index) => Ok((c, index)),
        Err(short_error) if device.short.is_some() && device.long.is_some() => {
            c.prefer_short(false);
            match c.wheel_index() {
                Ok(index) => Ok((c, index)),
                Err(long_error) => Err(format!("short: {short_error}; long: {long_error}")),
            }
        }
        Err(e) => Err(e),
    }
}

fn timestamp() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn log(message: &str) {
    println!("[{}] {}", timestamp(), message);
}

fn default_config() -> Result<PathBuf> {
    let exe = env::current_exe().map_err(|e| e.to_string())?;
    Ok(exe.parent().ok_or("Cannot resolve executable directory")?.join("logi-plus.toml"))
}

fn read_config(path: &Path) -> Result<Config> {
    let raw = fs::read_to_string(path).map_err(|e| format!("{}: {e}; run capture first", path.display()))?;
    let config: Config = toml::from_str(&raw).map_err(|e| e.to_string())?;
    config.validate()?;
    Ok(config)
}

fn list() -> Result<()> {
    let api = HidApi::new().map_err(|e| e.to_string())?;
    println!("Logi+ {} — read-only HID diagnostics", env!("CARGO_PKG_VERSION"));
    for d in api.device_list().filter(|d| d.vendor_id() == 0x046d) {
        println!("HID PID={:04x} usage={:04x}:{:04x} interface={} serial={:?} product={:?}",
            d.product_id(), d.usage_page(), d.usage(), d.interface_number(), serial(d), d.product_string());
    }
    let mut pids: Vec<u16> = endpoints(&api).map(|d| d.product_id()).collect();
    pids.sort_unstable();
    pids.dedup();
    if pids.is_empty() { println!("No HID++ short/long interfaces found."); }
    for pid in pids {
        let config = Config::new(pid, 1, None, 0);
        let device = match open(&api, &config) {
            Ok((d, _)) => d,
            Err(e) => { println!("PID={pid:04x} Cannot open: {e}"); continue; }
        };
        println!("PID={pid:04x} short={} long={}", device.short.is_some(), device.long.is_some());
        for slot in 1..=6 {
            for short in [true, false] {
                if (short && device.short.is_none()) || (!short && device.long.is_none()) { continue; }
                let mut c = Client::new(&device, slot, Duration::from_millis(650), slot + if short { 0 } else { 7 });
                c.prefer_short(short);
                let label = if short { "short" } else { "long" };
                match c.ping() {
                    Ok((major, minor)) => println!("  slot={slot} {label} HID++ {major}.{minor}"),
                    Err(e) => println!("  slot={slot} {label} ping: {e}"),
                }
                match c.feature_index(0x2121) {
                    Ok(Some(index)) => match c.get_mode(index) {
                        Ok(mode) => { println!("  SUPPORTED PID={pid:04x} slot={slot} feature=2121 index={index} wheel_mode={mode}"); break; }
                        Err(e) => println!("  slot={slot} {label} mode read: {e}"),
                    },
                    Ok(None) => {
                        println!("  slot={slot} {label} feature 2121 absent");
                        for feature in [0x2120, 0x2130, 0x2100] {
                            println!("    feature {feature:04x}: {:?}", c.feature_index(feature));
                        }
                    }
                    Err(e) => println!("  slot={slot} {label} feature query: {e}"),
                }
            }
        }
    }
    Ok(())
}

fn capture(pid: u16, slot: u8, path: &Path) -> Result<()> {
    let mut c = Config::new(pid, slot, None, 0);
    c.validate()?;
    let api = HidApi::new().map_err(|e| e.to_string())?;
    let (device, serial) = open(&api, &c)?;
    c.receiver_serial = serial;
    let (mut client, index) = wheel_client(&device, slot, Duration::from_millis(c.timeout_ms), 0)?;
    c.baseline_mode = client.get_mode(index)?;
    c.validate()?;
    let raw = toml::to_string_pretty(&c).map_err(|e| e.to_string())?;
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(path)
        .map_err(|e| format!("{}: {e}; rename existing config before recapture", path.display()))?;
    file.write_all(raw.as_bytes()).map_err(|e| e.to_string())?;
    log(&format!("Captured native wheel mode {} to {}", c.baseline_mode, path.display()));
    Ok(())
}

fn probe(config: &Config, reconnect: bool, seed: u8, dry_run: bool) -> Result<(u8, bool)> {
    let api = HidApi::new().map_err(|e| e.to_string())?;
    let (device, _) = open(&api, config)?;
    let (mut client, mut index) = wheel_client(&device, config.slot, Duration::from_millis(config.timeout_ms), seed)?;
    if reconnect && config.settle_ms > 0 {
        thread::sleep(Duration::from_millis(config.settle_ms));
        index = client.wheel_index()?;
    }
    let current = client.get_mode(index)?;
    let desired = config.validate()?;
    let write = protocol::should_write(current, desired, reconnect, config.force_on_reconnect);
    if write && !dry_run {
        client.set_mode(index, desired)?;
    }
    Ok((current, write))
}

fn watch(c: &Config, once: bool, dry_run: bool) -> Result<()> {
    let desired = c.validate()?;
    let dry_run = dry_run || c.dry_run;
    let mut online = false;
    let mut seed = 0u8;
    let mut previous_error: Option<String> = None;
    let mut last_dry_mode = None;
    log(&format!("Monitoring PID {:04x} slot {}, desired mode {desired}, dry_run={dry_run}", c.receiver_pid, c.slot));
    loop {
        seed = seed.wrapping_add(5);
        match probe(c, !online, seed, dry_run) {
            Ok((current, write)) => {
                if !online { log(&format!("Device reachable; observed mode {current}")); }
                if write && (!dry_run || last_dry_mode != Some(current) || !online) {
                    log(&format!("{}: mode {current} -> {desired}", if dry_run { "Would restore" } else { "Restored and verified" }));
                }
                online = true;
                previous_error = None;
                last_dry_mode = Some(current);
                if once { return Ok(()); }
            }
            Err(e) => {
                if online || previous_error.as_ref() != Some(&e) { log(&format!("Unavailable / repair failed: {e}")); }
                online = false;
                last_dry_mode = None;
                if once { return Err(e); }
                previous_error = Some(e);
            }
        }
        thread::sleep(Duration::from_millis(c.poll_ms));
    }
}

fn usage() {
    println!("Logi+ v0.1.1\n  list\n  capture <hex receiver PID> <slot 1..6> [config-path]\n  watch [config-path]\n  dry-run [config-path]\n  fix [config-path]\n  help\nNo arguments = watch. Config defaults beside EXE.");
}

pub fn run() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("watch");
    match cmd {
        "help" | "--help" | "-h" => { usage(); Ok(()) }
        "list" if args.len() == 1 => list(),
        "capture" if (3..=4).contains(&args.len()) => {
            let pid = u16::from_str_radix(args[1].trim_start_matches("0x"), 16).map_err(|_| "Invalid hex PID")?;
            let slot = args[2].parse::<u8>().map_err(|_| "Invalid slot")?;
            let path = args.get(3).map(PathBuf::from).map_or_else(default_config, Ok)?;
            capture(pid, slot, &path)
        }
        "watch" | "fix" | "dry-run" if args.len() <= 2 => {
            let path = args.get(1).map(PathBuf::from).map_or_else(default_config, Ok)?;
            let c = read_config(&path)?;
            watch(&c, cmd == "fix", cmd == "dry-run")
        }
        _ => { usage(); Err("Invalid arguments".into()) }
    }
}

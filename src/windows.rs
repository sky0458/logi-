use crate::config::Config;
use crate::protocol::{self, Client, Result, Transport};
use hidapi::{HidApi, HidDevice, DeviceInfo};
use std::{
    env, fs, io::{self, Write}, path::{Path, PathBuf},
    thread, time::{Duration, SystemTime, UNIX_EPOCH},
};

struct Hid(HidDevice);
impl Transport for Hid {
    fn write(&self, data: &[u8]) -> Result<()> {
        let n = self.0.write(data).map_err(|e| e.to_string())?;
        if n != data.len() { return Err(format!("Short HID write: {n}")); }
        Ok(())
    }
    fn read(&self, data: &mut [u8], timeout_ms: i32) -> Result<usize> {
        self.0.read_timeout(data, timeout_ms).map_err(|e| e.to_string())
    }
}

fn endpoints(api: &HidApi) -> impl Iterator<Item = &DeviceInfo> {
    api.device_list().filter(|d| d.vendor_id() == 0x046d &&
        d.usage_page() == 0xff00 && d.usage() == 2)
}

fn open(api: &HidApi, config: &Config) -> Result<(Hid, Option<String>)> {
    let candidates: Vec<_> = endpoints(api).filter(|d| {
        d.product_id() == config.receiver_pid &&
        config.receiver_serial.as_deref().map_or(true, |s| d.serial_number() == Some(s))
    }).collect();
    if candidates.len() != 1 {
        return Err(format!("Expected one matching HID++ endpoint, found {}", candidates.len()));
    }
    let d = candidates[0];
    Ok((Hid(d.open_device(api).map_err(|e| e.to_string())?), d.serial_number().map(str::to_owned)))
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
    for d in endpoints(&api) {
        println!("PID={:04x} serial={:?} product={:?}", d.product_id(), d.serial_number(), d.product_string());
        let device = match d.open_device(&api) {
            Ok(device) => Hid(device),
            Err(e) => { println!("  Cannot open: {e}"); continue; }
        };
        for slot in 1..=6 {
            let mut client = Client::new(&device, slot, Duration::from_millis(250), slot);
            if let Ok(index) = client.wheel_index() {
                match client.get_mode(index) {
                    Ok(mode) => println!("  slot={slot} feature_index={index} wheel_mode={mode}"),
                    Err(e) => println!("  slot={slot} read error: {e}"),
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
    let mut client = Client::new(&device, slot, Duration::from_millis(c.timeout_ms), 0);
    let index = client.wheel_index()?;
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
    let mut client = Client::new(&device, config.slot, Duration::from_millis(config.timeout_ms), seed);
    let mut index = client.wheel_index()?;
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
    println!("Logi+ v0.1.0\n  list\n  capture <hex receiver PID> <slot 1..6> [config-path]\n  watch [config-path]\n  dry-run [config-path]\n  fix [config-path]\n  help\nNo arguments = watch. Config defaults beside EXE.");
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

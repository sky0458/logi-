use crate::{
    config::{self, Config},
    desktop,
    device::Session,
    platform::Instance,
    protocol::Result,
    worker::{Event, Worker},
};
use std::{
    env,
    io::Write,
    path::{Path, PathBuf},
};
pub fn default_config() -> Result<PathBuf> {
    let exe = env::current_exe().map_err(|e| e.to_string())?;
    Ok(exe
        .parent()
        .ok_or("Cannot resolve executable directory")?
        .join("logi-plus.toml"))
}
fn usage() {
    println!("Logi+ {}\n  gui (default, opens control panel)\n  --background (login startup)\n  list\n  capture <hex PID> <slot> [config-path]\n  watch [config-path]\n  dry-run [config-path]\n  fix [config-path]\n  status\n  --version\n  help",env!("CARGO_PKG_VERSION"));
}
fn path_arg(args: &[String], i: usize) -> Result<PathBuf> {
    args.get(i)
        .map(PathBuf::from)
        .map_or_else(default_config, Ok)
}
fn capture(pid: u16, slot: u8, path: &Path) -> Result<()> {
    if path.exists() {
        return Err(
            "Configuration already exists; rename it or use GUI confirmed recapture".into(),
        );
    }
    let c = Config::new(pid, slot, None, 0);
    c.validate()?;
    let candidate = Session::new().capture(&c)?;
    config::save(path, &candidate.config())?;
    println!(
        "Captured native wheel mode {} to {}",
        candidate.mode,
        path.display()
    );
    Ok(())
}
pub fn run(args: &[String]) -> Result<()> {
    let cmd = args.first().map(String::as_str).unwrap_or("gui");
    match cmd {
        "help" | "--help" | "-h" => {
            usage();
            return Ok(());
        }
        "--version" => {
            println!("Logi+ {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        "status" => {
            let active = Instance::acquire()?.is_none();
            println!(
                "Logi+ {} / worker active: {active}",
                env!("CARGO_PKG_VERSION")
            );
            println!("Configuration: {}", default_config()?.display());
            return Ok(());
        }
        _ => {}
    }
    let Some(_instance) = Instance::acquire()? else {
        if cmd == "gui" {
            return Instance::show_existing();
        }
        if cmd == "--background" && args.len() == 1 {
            return Ok(());
        }
        return Err(
            "Another Logi+ instance owns HID access. Use its control panel or exit it first."
                .into(),
        );
    };
    match cmd {
        "gui" if args.len() <= 1 => desktop::run(default_config()?, false, false),
        "--background" if args.len() == 1 => desktop::run(default_config()?, false, true),
        "--gui-smoke" if args.len() == 1 => desktop::run(default_config()?, true, false),
        "list" if args.len() == 1 => {
            let devices = Session::new().scan(true)?;
            println!("{} supported device(s)", devices.len());
            Ok(())
        }
        "capture" if (3..=4).contains(&args.len()) => {
            let pid = u16::from_str_radix(args[1].trim_start_matches("0x"), 16)
                .map_err(|_| "Invalid PID")?;
            let slot = args[2].parse::<u8>().map_err(|_| "Invalid slot")?;
            capture(pid, slot, &path_arg(args, 3)?)
        }
        "fix" if args.len() <= 2 => {
            let c = config::load(&path_arg(args, 1)?)?;
            let o = Session::new()
                .probe(&c, true, true, c.dry_run)
                .map_err(|e| e.message)?;
            println!(
                "{}: mode {} -> {}",
                if o.applied {
                    "Restored and verified"
                } else {
                    "Dry run / no write"
                },
                o.previous,
                o.desired
            );
            Ok(())
        }
        "watch" | "dry-run" if args.len() <= 2 => {
            let path = path_arg(args, 1)?;
            config::load(&path)?;
            let mut w = Worker::start(path, true, cmd == "dry-run")?;
            while let Ok(event) = w.rx.recv() {
                match event {
                    Event::Message(s) => eprintln!("{s}"),
                    Event::Stopped => break,
                    _ => {}
                }
                let _ = std::io::stdout().flush();
            }
            w.stop();
            Ok(())
        }
        _ => {
            usage();
            Err("Invalid arguments".into())
        }
    }
}

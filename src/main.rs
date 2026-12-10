#![cfg_attr(windows, windows_subsystem = "windows")]
mod config;
#[cfg(windows)]
mod desktop;
#[cfg(windows)]
mod device;
#[cfg(windows)]
mod device_notification;
#[cfg(windows)]
mod hid_dispatcher;
mod logging;
#[cfg(windows)]
mod metrics;
mod monitor;
#[cfg(windows)]
mod platform;
mod protocol;
#[cfg(windows)]
mod scheduler;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
mod worker;

fn main() {
    #[cfg(windows)]
    {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let gui = args.is_empty()
            || args
                .first()
                .is_some_and(|s| s == "gui" || s == "--background");
        if !gui {
            platform::attach_console();
        }
        if let Err(e) = windows::run(&args) {
            if gui {
                platform::error_dialog(&e);
            } else {
                eprintln!("Logi+: {e}");
            }
            std::process::exit(1);
        }
    }
    #[cfg(not(windows))]
    {
        eprintln!("Logi+ requires Windows.");
        std::process::exit(1);
    }
}

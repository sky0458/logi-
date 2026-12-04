#![cfg_attr(windows, windows_subsystem = "windows")]
mod config;
mod protocol;
#[cfg(windows)]
mod device;
#[cfg(windows)]
mod desktop;
#[cfg(windows)]
mod platform;
#[cfg(windows)]
mod worker;
#[cfg(windows)]
mod windows;
mod monitor;
mod logging;

fn main() {
    #[cfg(windows)]
    {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let gui = args.is_empty() || args.first().is_some_and(|s|s=="gui"||s=="--gui-smoke");
        if !gui {platform::attach_console();}
        if let Err(e) = windows::run(&args) {
            if gui {platform::error_dialog(&e);}else{eprintln!("Logi+: {e}");}
            std::process::exit(1);
        }
    }
    #[cfg(not(windows))]
    {
        eprintln!("Logi+ requires Windows.");
        std::process::exit(1);
    }
}

mod config;
mod protocol;

#[cfg(windows)]
mod windows;

fn main() {
    #[cfg(windows)]
    if let Err(e) = windows::run() {
        eprintln!("Logi+: {e}");
        std::process::exit(1);
    }

    #[cfg(not(windows))]
    {
        eprintln!("Logi+ requires Windows. Protocol unit tests are platform-independent.");
        std::process::exit(1);
    }
}

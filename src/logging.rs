use crate::config::Config;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn rank(level: &str) -> u8 {
    match level {
        "TRACE" => 0,
        "DEBUG" => 1,
        "INFO" => 2,
        "WARN" => 3,
        "ERROR" => 4,
        _ => 5,
    }
}
pub struct Logger {
    dir: PathBuf,
    console: bool,
}
impl Logger {
    pub fn new(dir: PathBuf, console: bool) -> Self {
        Self { dir, console }
    }
    pub fn write(&self, c: Option<&Config>, level: &str, message: &str) -> std::io::Result<()> {
        let line = format!("[{}] {level} {message}", now());
        if self.console {
            println!("{line}");
        }
        let Some(c) = c else {
            return Ok(());
        };
        if !c.log_enabled || rank(level) < rank(&c.log_level) {
            return Ok(());
        }
        append(
            &self.dir,
            &line,
            c.log_max_size_mb * 1024 * 1024,
            c.log_max_files,
        )
    }
}
fn append(dir: &Path, line: &str, max: u64, files: u32) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let path = dir.join("logi-plus.log");
    if fs::metadata(&path).map(|m| m.len()).unwrap_or(0) + line.len() as u64 + 2 > max {
        for n in (1..=files).rev() {
            let p = dir.join(format!("logi-plus.{n}.log"));
            if n >= files {
                if p.exists() {
                    fs::remove_file(p)?;
                }
            } else if p.exists() {
                fs::rename(p, dir.join(format!("logi-plus.{}.log", n + 1)))?;
            }
        }
        if path.exists() {
            if files > 1 {
                fs::rename(&path, dir.join("logi-plus.1.log"))?;
            } else {
                fs::remove_file(&path)?;
            }
        }
        let last = dir.join(format!("logi-plus.{}.log", files));
        if last.exists() {
            fs::remove_file(last)?;
        }
    }
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(f, "{line}")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_rotation() {
        let dir = std::env::temp_dir().join(format!("logi-rotation-{}", std::process::id()));
        for _ in 0..20 {
            append(&dir, "0123456789", 32, 3).unwrap();
        }
        let all: Vec<_> = fs::read_dir(&dir).unwrap().collect();
        assert!(all.len() <= 3);
        for f in all {
            assert!(f.unwrap().metadata().unwrap().len() <= 32);
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

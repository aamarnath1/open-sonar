//! Event log in %LOCALAPPDATA%\open-sonar\open-sonar.log: one line per event (start, config,
//! port, threads, routing on/off, panics, exit). Rolls to open-sonar.1.log at 1 MB.
//! Each line is written straight to the file (no buffer): the process can be killed at shutdown.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

const MAX_BYTES: u64 = 1 << 20;
static LOCK: Mutex<()> = Mutex::new(());

/// `log!("...", args)`: one line in the log file.
macro_rules! log {
    ($($t:tt)*) => { $crate::log::line(&format!($($t)*)) };
}

pub fn path() -> PathBuf {
    crate::config::dir("LOCALAPPDATA").join("open-sonar.log")
}

pub fn line(msg: &str) {
    let _g = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let p = path();
    let _ = std::fs::create_dir_all(p.parent().unwrap());
    write_to(&p, &format!("{} {msg}", now()), MAX_BYTES);
}

fn write_to(p: &Path, line: &str, max: u64) {
    if std::fs::metadata(p).is_ok_and(|m| m.len() >= max) {
        let _ = std::fs::rename(p, p.with_extension("1.log"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let _ = writeln!(f, "{line}");
    }
}

pub fn now() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds)
}

/// Seconds since Windows started.
pub fn uptime_secs() -> u64 {
    unsafe { windows::Win32::System::SystemInformation::GetTickCount64() / 1000 }
}

/// Log panics (message, location, thread) instead of losing them: the exe has no console.
pub fn panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let t = std::thread::current();
        line(&format!("panic in thread '{}': {info}", t.name().unwrap_or("unnamed")));
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_and_rolls() {
        let dir = std::env::temp_dir().join(format!("open-sonar-log-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("open-sonar.log");
        write_to(&p, "one", 8);
        write_to(&p, "two", 8);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "one\ntwo\n");
        write_to(&p, "three", 8);
        assert_eq!(std::fs::read_to_string(dir.join("open-sonar.1.log")).unwrap(), "one\ntwo\n");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "three\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

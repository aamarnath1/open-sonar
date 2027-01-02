//! Crash recovery without a service or scheduled task: the running mixer starts a small copy of
//! itself (`open-sonar watchdog <pid>`) that waits for it to exit. A clean exit (Quit, shutdown:
//! exit code 0) ends the watchdog. Anything else restarts open-sonar after 1 s, unless it is the
//! third unexpected exit within a minute: then apps are moved off the silent EQ device and CABLE
//! Output (`open-sonar restore-pins` does the same by hand) and it stops trying.
//! Set OPEN_SONAR_NO_WATCHDOG=1 to run without it (tests, debugging).

use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject};

const MAX_CRASHES: usize = 3;
const WINDOW_SECS: u64 = 60;

/// Start the watchdog for this process (from the running mixer).
pub fn start() {
    if std::env::var_os("OPEN_SONAR_NO_WATCHDOG").is_some() {
        log!("watchdog off (OPEN_SONAR_NO_WATCHDOG)");
        return;
    }
    let exe = std::env::current_exe().unwrap_or_default();
    match std::process::Command::new(exe).args(["watchdog", &std::process::id().to_string()]).spawn() {
        Ok(c) => log!("watchdog started (pid {})", c.id()),
        Err(e) => log!("watchdog failed to start: {e}"),
    }
}

/// `open-sonar watchdog <pid>`.
pub fn run(pid: u32) {
    let code = unsafe {
        let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return };
        let waited = WaitForSingleObject(h, INFINITE) == WAIT_OBJECT_0;
        let mut code = 0u32;
        let _ = GetExitCodeProcess(h, &mut code);
        let _ = CloseHandle(h);
        if !waited {
            return;
        }
        code
    };
    if code == 0 {
        return;
    }
    crate::remap::release_after_crash();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let recent = record_crash(now);
    if recent >= MAX_CRASHES {
        log!("watchdog: open-sonar (pid {pid}) exited with code {code:#x}, {recent} times in {WINDOW_SECS} s: not restarting; moving apps off the EQ device");
        restore_pins();
        return;
    }
    log!("watchdog: open-sonar (pid {pid}) exited with code {code:#x}: restarting");
    std::thread::sleep(Duration::from_secs(1));
    if let Err(e) = std::process::Command::new(std::env::current_exe().unwrap_or_default()).spawn() {
        log!("watchdog: restart failed: {e}; moving apps off the EQ device");
        restore_pins();
    }
}

/// Remember an unexpected exit; returns how many happened in the last minute (this one included).
fn record_crash(now: u64) -> usize {
    let path = crate::config::dir("LOCALAPPDATA").join("crashes.txt");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let (list, count) = recent_crashes(&text, now);
    let _ = std::fs::write(&path, list);
    count
}

/// Keep the crash times (one per line) of the last minute plus `now`; returns the text and count.
fn recent_crashes(text: &str, now: u64) -> (String, usize) {
    let mut times: Vec<u64> = text.lines().filter_map(|l| l.trim().parse().ok()).filter(|t| now.saturating_sub(*t) < WINDOW_SECS).collect();
    times.push(now);
    (times.iter().map(|t| format!("{t}\n")).collect(), times.len())
}

/// Move apps off the silent EQ device and CABLE Output (`open-sonar restore-pins`).
pub fn restore_pins() {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
    }
    let (Ok(e), Ok(policy)) = (crate::audio::enumerator(), crate::policy::Policy::new()) else {
        log!("restore pins: Core Audio or the per-app routing API unavailable");
        return;
    };
    let cfg = crate::config::Config::load().unwrap_or_default();
    crate::engine::unpin(&e, &policy, &cfg);
    log!("restore pins: done");
}

#[cfg(test)]
mod tests {
    #[test]
    fn crashes_counted_within_a_minute() {
        let (text, n) = super::recent_crashes("", 1000);
        assert_eq!((text.as_str(), n), ("1000\n", 1));
        let (text, n) = super::recent_crashes("900\n950\n1000\n", 1010);
        assert_eq!((text.as_str(), n), ("1000\n1010\n", 2), "900 and 950 are over a minute old");
        assert_eq!(super::recent_crashes("990\n1000\n", 1010).1, 3);
    }
}

//! "Check everything": read-only health checks of the running open-sonar
//! (GET /api/v1/doctor, `open-sonar doctor`, the page's button). Nothing is changed.

use crate::engine::{SINK_NAME, SONAR_PREFIX, State};
use serde_json::{Value, json};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

fn line(out: &mut Vec<Value>, status: &str, check: &str, detail: String) {
    out.push(json!({ "status": status, "check": check, "detail": detail }));
}

/// pass / warn / fail / info lines.
pub fn run(state: &State) -> Value {
    let mut out = Vec::new();
    let st = crate::lock(state).clone_for_doctor();
    let (cfg, snap, headset) = (&st.0, &st.1, &st.2);
    let name = |id: &Option<String>| {
        id.as_ref().map_or("Windows default".to_string(), |id| snap.outputs.iter().chain(&snap.inputs).find(|d| &d.id == id).map_or(format!("missing device {id}"), |d| d.name.clone()))
    };

    if cfg.enabled {
        line(&mut out, "pass", "Routing", "on".into());
    } else {
        line(&mut out, "warn", "Routing", "off (read-only): open-sonar changes nothing in Windows".into());
    }

    for ch in crate::config::ALL_CHANNELS {
        let c = &cfg.channels[ch];
        let list = if ch == "mic" { &snap.inputs } else { &snap.outputs };
        let (active, missing) = crate::engine::active_device(c, |d| list.iter().any(|o| o.id == d));
        let label = crate::config::label(ch);
        if missing {
            line(&mut out, "warn", label, format!("device missing, playing on {}", name(&active)));
        } else if name(&c.device).starts_with(SONAR_PREFIX) {
            line(&mut out, "fail", label, format!("on {} (goes away with GG)", name(&c.device)));
        } else {
            line(&mut out, "pass", label, name(&c.device));
        }
    }

    // Every output, with what can explain odd sound: format, plug, and a second spatial effect.
    for d in snap.outputs.iter().filter(|d| !d.internal) {
        let Some(a) = &d.about else { continue };
        let on = |want: &dyn Fn(&crate::config::Channel) -> bool| {
            crate::config::OUTPUT_CHANNELS.iter().any(|ch| want(&cfg.channels[*ch]) && crate::engine::active_device(&cfg.channels[*ch], |x| snap.outputs.iter().any(|o| o.id == x)).0.as_ref().or(snap.default_output.as_ref()) == Some(&d.id))
        };
        let mut notes = Vec::new();
        if a.spatial {
            notes.push("Windows' spatial sound (Dolby, DTS or Sonic) is on");
        }
        let twice = a.spatial && on(&|c| c.spatial);
        if twice {
            notes.push("open-sonar's too: turn one of them off");
        }
        let call = a.bus == "bluetooth" && a.rate <= 16_000;
        if call {
            notes.push("in call quality, because its mic is in use");
        }
        let plug = if a.bus.is_empty() { String::new() } else { format!("{} ", a.bus) };
        line(&mut out, if twice || call { "warn" } else { "info" }, "Output", format!("{}: {plug}{}, {} Hz, {} bit, {} channels{}", d.name, a.kind, a.rate, a.bits, a.channels, notes.iter().map(|n| format!("; {n}")).collect::<String>()));
    }

    if cfg.manage_defaults {
        let game = cfg.channels["game"].device.clone();
        let chat = cfg.channels["chat"].device.clone();
        let ok = |want: &Option<String>, now: &Option<String>| want.is_none() || want == now;
        let good = ok(&game, &snap.default_output) && ok(&chat, &snap.default_comms);
        line(
            &mut out,
            if good { "pass" } else { "warn" },
            "Windows defaults",
            format!("output {}, calls {}, input {}", name(&snap.default_output), name(&snap.default_comms), name(&snap.default_input)),
        );
    } else {
        line(&mut out, "info", "Windows defaults", format!("not managed; output {}, input {}", name(&snap.default_output), name(&snap.default_input)));
    }

    let failed = crate::lock(&crate::hotkeys::FAILED).clone();
    match (cfg.hotkeys_enabled, failed.is_empty()) {
        (false, _) => line(&mut out, "info", "Hotkeys", "off".into()),
        (true, true) => line(&mut out, "pass", "Hotkeys", format!("{} registered", cfg.hotkeys.len())),
        (true, false) => line(&mut out, "warn", "Hotkeys", format!("taken by another program: {}", failed.join(", "))),
    }

    match headset {
        None => line(&mut out, "warn", "Headset", "no Arctis Nova 7 dongle found".into()),
        Some(h) if !h.connected => line(&mut out, "warn", "Headset", "dongle found, headset off".into()),
        Some(h) => line(
            &mut out,
            if h.battery <= 15 && !h.charging { "warn" } else { "pass" },
            "Headset",
            format!("on, battery {}%{}, settings {}", h.battery, if h.charging { " (charging)" } else { "" }, if h.settings.writable { "writable" } else { "read-only (GG running)" }),
        ),
    }

    let mic = &snap.mic_status;
    line(&mut out, if mic.starts_with("running") || mic.starts_with("idle") { "pass" } else { "warn" }, "Processed mic", mic.clone());
    line(&mut out, if snap.mic_fx_available { "pass" } else { "warn" }, "VB-Cable", if snap.mic_fx_available { "installed".into() } else { "not found (needed for mic processing)".into() });

    if cfg.eq {
        if !snap.eq_available {
            line(&mut out, "fail", "EQ", format!("on, but {SINK_NAME} is missing (Steam not installed?) or this Windows cannot capture an app"));
        } else {
            let off_sink: Vec<String> = snap
                .apps
                .iter()
                .filter(|a| !a.device.is_empty() && a.channel.as_deref().is_some_and(|ch| ch != "mic") && !a.device.contains(SINK_NAME) && !snap.eq_apps.contains(&a.exe))
                .map(|a| format!("{} on {}", a.exe, a.device))
                .collect();
            line(&mut out, "info", "EQ", format!("on; through the EQ now: {}", if snap.eq_apps.is_empty() { "none".into() } else { snap.eq_apps.join(", ") }));
            if !off_sink.is_empty() {
                line(&mut out, "info", "EQ (not through it)", format!("{} (channel on Windows default / Sonar / no profile, or the app has not restarted its sound)", off_sink.join("; ")));
            }
        }
    } else {
        line(&mut out, "info", "EQ", "off".into());
    }

    let log_ok = std::fs::OpenOptions::new().append(true).create(true).open(crate::log::path()).is_ok();
    line(&mut out, if log_ok { "pass" } else { "fail" }, "Log file", crate::log::path().display().to_string());

    let exe = std::env::current_exe().unwrap_or_default();
    line(&mut out, if crate::tray::autostart() { "pass" } else { "warn" }, "Start with Windows", if crate::tray::autostart() { format!("starts {}", exe.display()) } else { format!("does not start this exe ({})", exe.display()) });

    let exe_name = exe.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let copies = crate::audio::process_pids(&exe_name).len();
    if std::env::var_os("OPEN_SONAR_NO_WATCHDOG").is_some() {
        line(&mut out, "info", "Watchdog", "turned off (OPEN_SONAR_NO_WATCHDOG)".into());
    } else {
        line(&mut out, if copies >= 2 { "pass" } else { "warn" }, "Watchdog", if copies >= 2 { "running".into() } else { "not running (open-sonar is not restarted if it crashes)".into() });
    }
    line(&mut out, if crate::headset::gg_running() { "warn" } else { "pass" }, "SteelSeries GG", if crate::headset::gg_running() { "running".into() } else { "not running".into() });

    let (cpu, ram) = usage();
    line(&mut out, if cpu < 5.0 { "pass" } else { "warn" }, "CPU / RAM", format!("{cpu:.2}% of one core (last 1.5 s), {ram:.1} MB"));
    json!({ "checks": out, "version": env!("CARGO_PKG_VERSION") })
}

/// CPU of this process over 1.5 s (% of one core) and its working set in MB.
fn usage() -> (f64, f64) {
    let busy = || unsafe {
        let (mut a, mut b, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        let _ = GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u);
        let t = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 1e7;
        t(k) + t(u)
    };
    let before = busy();
    std::thread::sleep(std::time::Duration::from_millis(1500));
    let cpu = (busy() - before) / 1.5 * 100.0;
    let mut m = PROCESS_MEMORY_COUNTERS { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
    let ram = unsafe { if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut m, m.cb).as_bool() { m.WorkingSetSize as f64 / 1048576.0 } else { 0.0 } };
    (cpu, ram)
}

/// `open-sonar doctor`: ask the running open-sonar and print the lines.
pub fn cli() {
    let url = std::fs::read_to_string(crate::config::dir("LOCALAPPDATA").join("server.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["url"].as_str().map(str::to_string));
    let Some(url) = url else { return println!("FAIL  open-sonar has not run on this account (no server.json)") };
    let addr = url.trim_start_matches("http://").to_string();
    let reply = (|| -> std::io::Result<String> {
        use std::io::{Read, Write};
        let mut s = std::net::TcpStream::connect(&addr)?;
        s.set_read_timeout(Some(std::time::Duration::from_secs(10)))?;
        write!(s, "GET /api/v1/doctor HTTP/1.0\r\nHost: {addr}\r\nUser-Agent: open-sonar doctor\r\n\r\n")?;
        let mut text = String::new();
        s.read_to_string(&mut text)?;
        Ok(text)
    })();
    let Ok(text) = reply else { return println!("FAIL  open-sonar is not running (nothing answers at {url})") };
    let body = text.split_once("\r\n\r\n").map_or("", |(_, b)| b);
    let Ok(v) = serde_json::from_str::<Value>(body) else { return println!("FAIL  unexpected reply from {url}") };
    println!("open-sonar {} at {url}", v["version"].as_str().unwrap_or("?"));
    for c in v["checks"].as_array().into_iter().flatten() {
        println!("{:<5} {:<20} {}", c["status"].as_str().unwrap_or("").to_uppercase(), c["check"].as_str().unwrap_or(""), c["detail"].as_str().unwrap_or(""));
    }
}

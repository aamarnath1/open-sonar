//! open-sonar: a lightweight per-app audio mixer for Windows.
//!
//!   open-sonar                            run the mixer (HTTP API + page on 127.0.0.1:47800)
//!
//! Debug commands:
//!   open-sonar devices
//!   open-sonar sessions
//!   open-sonar get <exe>                  current per-app output (or Default)
//!   open-sonar route <exe> <name|id|default>
//!                                         pin every running <exe> to the first output whose
//!                                         name contains <name> (or exact id), or reset to Default
//!   open-sonar headset                    Nova 7 battery and ChatMix dial (read-only)
//!   open-sonar gear                       SteelSeries devices that are plugged in (read-only)
//!   open-sonar test [name]                hands-on tests that send to the keyboard or headset (bench.rs)

#![windows_subsystem = "windows"]

#[macro_use]
mod log;
mod audio;
mod bench;
mod config;
mod doctor;
mod dsp;
mod duck;
mod engine;
mod gear;
mod headset;
mod headset_eq;
mod hid;
mod hotkeys;
mod icon;
mod keys;
mod master;
mod cue;
mod loopback;
mod pipe;
mod policy;
mod profiles;
mod remap;
mod screen;
mod screen_info;
mod server;
mod shortcuts;
mod sonar_db;
mod tray;
mod walk;
mod watchdog;

use std::collections::HashMap;
use windows::Win32::Media::Audio::{IMMDeviceEnumerator, eCapture, eRender};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows_core::Result;

fn main() {
    if std::env::args().len() == 1 {
        return serve();
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["watchdog", pid] => return watchdog::run(pid.parse().unwrap_or(0)),
        ["restore-pins"] => return watchdog::restore_pins(),
        ["quit"] => return quit_or_exit(false),
        ["check"] => return check(),
        ["quit", "reset"] => return quit_or_exit(true),
        _ => {}
    }
    console();
    if let Some(("test", rest)) = args.split_first().map(|(a, rest)| (a.as_str(), rest)) {
        std::process::exit(bench::run(rest));
    }
    if matches!(args.as_slice(), [a] if a == "doctor") {
        return doctor::cli();
    }
    if matches!(args.as_slice(), [a] if a == "--version" || a == "version") {
        return println!("open-sonar {}", env!("CARGO_PKG_VERSION"));
    }
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

/// Exit code 0 when open-sonar answers within 20 s (the installer asks after starting it).
fn check() {
    use std::io::{Read, Write};
    let port = config::Config::load().unwrap_or_default().port;
    for _ in 0..40 {
        if let Ok(mut c) = std::net::TcpStream::connect(("127.0.0.1", port)) {
            let _ = c.set_read_timeout(Some(std::time::Duration::from_secs(2)));
            let _ = write!(c, "GET /api/v1/setups HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
            let mut b = [0; 12];
            if c.read_exact(&mut b).is_ok() && b.ends_with(b"200") {
                return;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    std::process::exit(1);
}

fn quit_or_exit(reset: bool) {
    if !quit(reset) {
        log!("quit: open-sonar is still running after 10 s");
        std::process::exit(1);
    }
}

/// Quit the open-sonar that is running and wait until its exe can be replaced (used by the installer).
/// With `reset` every app first goes back to the device it had before open-sonar. False: it still runs.
fn quit(reset: bool) -> bool {
    use std::io::{Read, Write};
    use std::time::Duration;
    let port = config::Config::load().unwrap_or_default().port;
    let post = |path: &str| {
        let Ok(mut c) = std::net::TcpStream::connect(("127.0.0.1", port)) else { return false };
        let _ = c.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = write!(c, "POST /api/v1/{path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        c.read(&mut [0; 64]).is_ok_and(|n| n > 0)
    };
    if reset && post("reset-routing") {
        std::thread::sleep(Duration::from_secs(2));
    }
    post("quit");
    for _ in 0..100 {
        if audio::process_pids("open-sonar.exe").iter().all(|pid| *pid == std::process::id()) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

fn serve() {
    log::panic_hook();
    let exe = std::env::current_exe().unwrap_or_default();
    let args: Vec<String> = std::env::args().skip(1).collect();
    log!("start v{} exe {} pid {} args {args:?}, {} s since boot", env!("CARGO_PKG_VERSION"), exe.display(), std::process::id(), log::uptime_secs());
    let first_run = config::Config::first_run();
    let mut cfg = match config::Config::load() {
        Some(c) => {
            log!("config loaded: enabled {} eq {} channels {} rules {} pending restore {}", c.enabled, c.eq, c.channels.len(), c.rules.len(), c.original_pins.len());
            c
        }
        None => {
            log!("{}", if first_run { "no config yet (first run): defaults" } else { "config not loaded: defaults" });
            config::Config::default()
        }
    };
    let profiles = profiles::load().unwrap_or_else(|| import_profiles(&mut cfg, Vec::new()));
    let url = format!("http://127.0.0.1:{}", cfg.port);
    let Some(server) = server::bind(cfg.port) else {
        // Already running (or the port is taken): just show the mixer.
        log!("port {} not free: opening the mixer page and exiting", cfg.port);
        tray::open_mixer(&url);
        return;
    };
    log!("listening on {url}");
    watchdog::start();
    let state = std::sync::Arc::new(std::sync::Mutex::new(engine::Shared { config: cfg, snapshot: Default::default(), headset: None, profiles }));
    let (tx, rx) = std::sync::mpsc::channel();
    let (st, tx2) = (state.clone(), tx.clone());
    spawn("engine", move || engine::run(st, first_run, rx, tx2));
    if first_run {
        tray::open_mixer(&url); // the port is open already; the page waits for the server
    }
    let (st, tx2) = (state.clone(), tx.clone());
    spawn("headset", move || headset::run(st, tx2));
    let st = state.clone();
    spawn("gear", move || gear::run(st));
    let st = state.clone();
    spawn("gear keys", move || gear::run_keys(st));
    let st = state.clone();
    spawn("keys", move || keys::run(st));
    remap::init(state.clone(), tx.clone());
    let st = state.clone();
    spawn("saver", move || config::run_saver(st));
    spawn("screen info", screen_info::run);
    let st = state.clone();
    spawn("screen", move || screen::run(st));
    let (st, tx2, u) = (state.clone(), tx.clone(), url.clone());
    spawn("server", move || server::run(server, st, tx2, &u));
    let st = state.clone();
    spawn("duck", move || duck::run(st));
    let st = state.clone();
    tray::run(state, tx, url);
    remap::stop();
    screen::stop();
    config::flush(&st);
    log!("exit");
}

/// Lock a mutex even if another thread panicked while holding it: the data is still usable, and
/// one panic must not take every later lock (and the tray) down with it.
pub fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A named thread (the name shows up in logged panics).
fn spawn(name: &str, f: impl FnOnce() + Send + 'static) {
    log!("{name} thread start");
    if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(f) {
        log!("{name} thread failed to start: {e}");
    }
}

/// Replace Sonar-sourced profiles with a fresh read of Sonar's database (user profiles are kept).
/// Channels with no profile chosen yet take the one Sonar has selected.
pub fn import_profiles(cfg: &mut config::Config, mut list: Vec<profiles::Profile>) -> Vec<profiles::Profile> {
    if let Some((sonar, selected)) = sonar_db::import() {
        list.retain(|p| p.source == "user");
        list.extend(sonar);
        for (ch, id) in selected {
            cfg.profile.entry(ch).or_insert(id);
        }
        cfg.save();
    }
    profiles::add_built_in(&mut list);
    profiles::save(&list);
    list
}

fn run() -> Result<()> {
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let e = audio::enumerator()?;
    let outputs = audio::devices(&e, eRender)?;
    let names: HashMap<&str, &str> = outputs.iter().map(|d| (d.id.as_str(), d.name.as_str())).collect();
    let name_of = |id: &str| names.get(id).copied().unwrap_or("?").to_string();
    let pinned = |id: Option<String>| id.map_or("Default".into(), |id| format!("{} ({id})", name_of(&id)));

    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["devices"] => {
            println!("outputs:");
            for d in &outputs {
                println!("  {:<70} {}", d.name, d.id);
            }
            println!("inputs:");
            for d in audio::devices(&e, eCapture)? {
                println!("  {:<70} {}", d.name, d.id);
            }
            for (flow, label) in [(eRender, "default output"), (eCapture, "default input")] {
                if let Ok(d) = unsafe { e.GetDefaultAudioEndpoint(flow, windows::Win32::Media::Audio::eConsole) } {
                    println!("{label}: {}", unsafe { d.GetId()?.to_string().unwrap_or_default() });
                }
            }
        }
        ["sessions"] => {
            let policy = policy::Policy::new()?;
            for s in audio::sessions(&e, eRender)? {
                println!(
                    "{:>6} {} {:<24} vol {:>3}%{} on {:<45} pinned: {}",
                    s.pid,
                    if s.active { "playing" } else { "idle   " },
                    s.exe,
                    (s.volume * 100.0).round(),
                    if s.muted { " (muted)" } else { "" },
                    name_of(&s.device_id),
                    pinned(policy.get(s.pid, eRender)?)
                );
            }
        }
        ["get", exe] => {
            let policy = policy::Policy::new()?;
            for pid in pids(&e, exe)? {
                match policy.get(pid, eRender) {
                    Ok(id) => println!("{pid}: {}", pinned(id)),
                    Err(err) => println!("{pid}: error {err}"),
                }
            }
        }
        ["route", exe, target] => {
            let device = if target.eq_ignore_ascii_case("default") {
                None
            } else {
                let t = target.to_lowercase();
                match outputs.iter().find(|d| d.id == *target || d.name.to_lowercase().contains(&t)) {
                    Some(d) => Some(d.id.clone()),
                    None => {
                        eprintln!("no output matches '{target}'");
                        std::process::exit(2);
                    }
                }
            };
            let policy = policy::Policy::new()?;
            let pids = pids(&e, exe)?;
            if pids.is_empty() {
                println!("{exe} is not running");
            }
            for pid in pids {
                match policy.set(pid, eRender, device.as_deref()) {
                    Ok(()) => println!("{pid}: -> {}", pinned(device.clone())),
                    Err(err) => println!("{pid}: skipped ({err})"),
                }
            }
        }
        ["loopback", pid, secs] => {
            let pid: u32 = pid.parse().unwrap_or(0);
            println!("peak {:.4}", loopback::peak(pid, secs.parse().unwrap_or(3.0))?);
        }
        ["record", secs] => {
            // Record from Windows' default mic the way a normal app does (so per-app mic choices
            // apply) and report the peak level.
            let dev = unsafe { e.GetDefaultAudioEndpoint(eCapture, windows::Win32::Media::Audio::eConsole)? };
            let client: windows::Win32::Media::Audio::IAudioClient = unsafe { dev.Activate(windows::Win32::System::Com::CLSCTX_ALL, None)? };
            let fmt = windows::Win32::Media::Audio::WAVEFORMATEX { wFormatTag: 3, nChannels: 2, nSamplesPerSec: 48_000, nAvgBytesPerSec: 384_000, nBlockAlign: 8, wBitsPerSample: 32, cbSize: 0 };
            unsafe {
                client.Initialize(windows::Win32::Media::Audio::AUDCLNT_SHAREMODE_SHARED, windows::Win32::Media::Audio::AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, 200_000, 0, &fmt, None)?;
                let cap: windows::Win32::Media::Audio::IAudioCaptureClient = client.GetService()?;
                client.Start()?;
                let mut peak = 0f32;
                let end = std::time::Instant::now() + std::time::Duration::from_secs(secs.parse().unwrap_or(5));
                while std::time::Instant::now() < end {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    while cap.GetNextPacketSize()? > 0 {
                        let mut data = std::ptr::null_mut();
                        let (mut n, mut flags) = (0u32, 0u32);
                        cap.GetBuffer(&mut data, &mut n, &mut flags, None, None)?;
                        if flags & 2 == 0 {
                            peak = std::slice::from_raw_parts(data as *const f32, n as usize * 2).iter().fold(peak, |p, x| p.max(x.abs()));
                        }
                        cap.ReleaseBuffer(n)?;
                    }
                }
                println!("mic peak {peak:.4}");
            }
        }
        ["format"] => {
            // Shared-mode mix format (channels, rate) of every output.
            for d in &outputs {
                let Some(dev) = audio::device(&e, &d.id) else { continue };
                let client: windows::Win32::Media::Audio::IAudioClient = unsafe { dev.Activate(windows::Win32::System::Com::CLSCTX_ALL, None)? };
                let f = unsafe { *client.GetMixFormat()? };
                let (ch, hz) = (f.nChannels, f.nSamplesPerSec);
                println!("{:<60} {ch} ch {hz} Hz", d.name);
            }
        }
        ["latency", app, out] => {
            let (a, b) = loopback::latency(app.parse().unwrap_or(0), out.parse().unwrap_or(0))?;
            println!("app quiet after {a:.0} ms, open-sonar output after {b:.0} ms: pipe adds {:.0} ms", b - a);
        }
        ["mute", pid, on] => {
            let pid: u32 = pid.parse().unwrap_or(0);
            for s in audio::sessions(&e, eRender)?.into_iter().filter(|s| s.pid == pid) {
                unsafe { s.control.SetMute(*on == "on", std::ptr::null())? };
                println!("{pid} muted={on}");
            }
        }
        ["watch", secs] => match headset::Headset::open() {
            None => println!("no Arctis Nova 7 dongle found"),
            Some(h) => h.watch(secs.parse().unwrap_or(30)),
        },
        ["two-outputs", a, b, rest @ ..] => {
            // Both devices play the same very quiet hum from one pipe, like a channel on two outputs. Counts gaps.
            let find = |t: &str| outputs.iter().find(|d| d.name.to_lowercase().contains(&t.to_lowercase())).map(|d| (d.id.clone(), d.name.clone()));
            let (Some(a), Some(b)) = (find(a), find(b)) else {
                eprintln!("no such output; see: open-sonar-cli devices");
                std::process::exit(2);
            };
            let minutes: f32 = rest.first().and_then(|m| m.parse().ok()).unwrap_or(120.0);
            let mut frame = 0u64;
            let hum = pipe::Source::Made(Box::new(move |out| {
                out.extend((0..480).flat_map(|i| [1e-4 * ((frame + i) as f64 * 0.02).sin() as f32; 2]));
                frame = (frame + 480) % 31_415_926;
                true
            }));
            let on = |d: &(String, String)| pipe::Out { device: d.0.clone(), gain: 1.0, delay: 0 };
            let pipe = pipe::Pipe::start_with(hum, None, profiles::flat(), String::new(), pipe::Options { outs: Some(vec![on(&a), on(&b)]), ..Default::default() });
            println!("{} and {} for {minutes} minutes. You will not hear it. Unplug one halfway, if you like, and plug it in again.", a.1, b.1);
            let (start, mut total) = (std::time::Instant::now(), 0);
            let every = (minutes * 6.0).clamp(5.0, 60.0);
            while start.elapsed().as_secs_f32() < minutes * 60.0 && pipe.alive() {
                std::thread::sleep(std::time::Duration::from_secs_f32(every));
                let stats = pipe.take_stats();
                let line = [&a, &b].map(|d| match stats.get(&d.0) {
                    Some(s) if s.high > 0 => {
                        total += s.gaps;
                        format!("{} gaps, {}-{} ms in hand{}", s.gaps, s.low.min(s.high) / 48, s.high / 48, if s.opened > 0 { ", opened" } else { "" })
                    }
                    _ => "not playing".into(),
                });
                println!("{:>5.1} min | {} | {}", start.elapsed().as_secs_f32() / 60.0, line[0], line[1]);
            }
            println!("{total} gaps in {:.1} minutes", start.elapsed().as_secs_f32() / 60.0);
        }
        ["gear"] => gear::print(),
        ["headset"] => match headset::Headset::open() {
            None => println!("no Arctis Nova 7 dongle found"),
            Some(h) => {
                println!("raw: {:02x?}", h.request(0xb0).unwrap_or_default());
                println!("settings: {:02x?}", h.request(0x20));
                println!("{:?}", h.status());
            }
        },
        _ => println!("usage: open-sonar devices | sessions | get <exe> | route <exe> <name|id|default> | headset | gear"),
    }
    Ok(())
}

/// GUI-subsystem exe: for the CLI commands, write to the console we were started from. If output
/// is already redirected (a pipe, a file, or open-sonar-cli.exe), keep that. Otherwise attach to
/// the parent's console (or open one) and point stdout/stderr at it: AttachConsole alone does not
/// give a GUI process usable standard handles, so println would print nothing.
fn console() {
    use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
    use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AllocConsole, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle};
    unsafe {
        if GetStdHandle(STD_OUTPUT_HANDLE).is_ok_and(|h| !h.is_invalid() && !h.0.is_null()) {
            return;
        }
        if AttachConsole(ATTACH_PARENT_PROCESS).is_err() {
            let _ = AllocConsole();
        }
        if let Ok(out) = CreateFileW(
            windows_core::w!("CONOUT$"),
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            Default::default(),
            None,
        ) {
            let _ = SetStdHandle(STD_OUTPUT_HANDLE, out);
            let _ = SetStdHandle(STD_ERROR_HANDLE, out);
        }
    }
}

/// Pids of `exe` that have an output audio session; if none do, every running process of `exe`
/// (Windows stores the choice per executable, so any of its pids works).
fn pids(e: &IMMDeviceEnumerator, exe: &str) -> Result<Vec<u32>> {
    let mut v: Vec<u32> = audio::sessions(e, eRender)?
        .into_iter()
        .filter(|s| s.exe.eq_ignore_ascii_case(exe))
        .map(|s| s.pid)
        .collect();
    if v.is_empty() {
        v = audio::process_pids(exe);
    }
    v.sort();
    v.dedup();
    Ok(v)
}

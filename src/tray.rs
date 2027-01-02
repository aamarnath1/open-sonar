//! Tray icon: left-click opens the mixer page; right-click menu has My gear, routing on/off,
//! start with Windows, reset routing and quit.

use crate::engine::{Cmd, State};
use std::sync::OnceLock;
use std::sync::mpsc::Sender;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, REG_SZ};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, ShellExecuteW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{HSTRING, PCWSTR, w};

const WM_TRAY: u32 = WM_APP + 1;
/// Posted when the hotkey settings change: register them again.
const WM_HOTKEYS_CHANGED: u32 = WM_APP + 2;
const ID_OPEN: usize = 1;
const ID_ROUTING: usize = 2;
const ID_AUTOSTART: usize = 3;
const ID_RESET: usize = 4;
const ID_QUIT: usize = 5;
const ID_MIC_MUTE: usize = 6;
const ID_GEAR: usize = 7;
/// Device quick switch: ID_DEVICE + channel index * 100 + device index (0 = Windows default).
const ID_DEVICE: usize = 1000;
/// Channels with a device submenu in the tray.
const QUICK: [&str; 2] = ["game", "media"];
/// Output ids listed in the last menu, in menu order (index 0 = Windows default).
static MENU_DEVICES: std::sync::Mutex<Vec<Option<String>>> = std::sync::Mutex::new(Vec::new());
const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
/// Task Manager's Startup apps on/off switch for each Run value.
const APPROVED_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run");

struct Ctx {
    state: State,
    tx: Sender<Cmd>,
    url: String,
}
static CTX: OnceLock<Ctx> = OnceLock::new();
/// This process's tray window (for a quit requested over the API).
static WINDOW: OnceLock<isize> = OnceLock::new();

/// Hotkey settings changed (API): re-register them on the tray thread.
pub fn reload_hotkeys() {
    if let Some(&h) = WINDOW.get() {
        unsafe {
            let _ = PostMessageW(HWND(h as _), WM_HOTKEYS_CHANGED, WPARAM(0), LPARAM(0));
        }
    }
}

/// Show a tray notification (balloon / toast), unless notifications are turned off.
pub fn notify(title: &str, text: &str) {
    let Some(&h) = WINDOW.get() else { return };
    if CTX.get().is_some_and(|c| !crate::lock(&c.state).config.notifications) {
        return;
    }
    log!("notify: {title}: {text}");
    let mut nid = NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: HWND(h as _), uID: 1, uFlags: NIF_INFO, dwInfoFlags: NIIF_INFO, ..Default::default() };
    for (i, c) in text.encode_utf16().take(nid.szInfo.len() - 1).enumerate() {
        nid.szInfo[i] = c;
    }
    for (i, c) in title.encode_utf16().take(nid.szInfoTitle.len() - 1).enumerate() {
        nid.szInfoTitle[i] = c;
    }
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

/// `notify`, at most once per `secs` for each `key` (so a flapping device cannot spam).
pub fn notify_limited(key: &str, secs: u64, title: &str, text: &str) {
    static LAST: std::sync::Mutex<Vec<(String, std::time::Instant)>> = std::sync::Mutex::new(Vec::new());
    {
        let mut last = crate::lock(&LAST);
        if last.iter().any(|(k, t)| k == key && t.elapsed().as_secs() < secs) {
            return;
        }
        last.retain(|(k, _)| k != key);
        last.push((key.to_string(), std::time::Instant::now()));
    }
    notify(title, text);
}

/// Quit like the tray's Quit item: apps leave the EQ device, then the process exits with code 0
/// (so the watchdog does not restart it). Used by POST /api/v1/quit (install/update scripts).
pub fn request_quit() -> bool {
    let Some(&h) = WINDOW.get() else { return false };
    unsafe { PostMessageW(HWND(h as _), WM_COMMAND, WPARAM(ID_QUIT), LPARAM(0)).is_ok() }
}

pub fn open_mixer(url: &str) {
    unsafe {
        ShellExecuteW(None, w!("open"), &HSTRING::from(url), None, None, SW_SHOWNORMAL);
    }
}

pub fn run(state: State, tx: Sender<Cmd>, url: String) {
    let _ = CTX.set(Ctx { state, tx, url });
    log!("start with Windows: {}", if autostart() { "on" } else { "off" });
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let class = w!("open-sonar-tray");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst.into(), lpszClassName: class, ..Default::default() });
        // A hidden top-level window (never shown), not a message-only one: only top-level windows
        // are told when Windows shuts down or restarts (WM_ENDSESSION).
        let hwnd = match CreateWindowExW(Default::default(), class, w!("open-sonar"), WINDOW_STYLE(0), 0, 0, 0, 0, None, None, hinst, None) {
            Ok(h) => h,
            Err(e) => {
                log!("tray: CreateWindowExW failed: {e}");
                return;
            }
        };
        let _ = WINDOW.set(hwnd.0 as isize);
        add_icon(hwnd);
        if let Some(ctx) = CTX.get() {
            crate::hotkeys::register(hwnd, &ctx.state);
        }
        // Refresh the tooltip (headset battery) now and then.
        SetTimer(hwnd, 1, 30_000, None);
        // Explorer restarts (crash, update) remove tray icons; re-add when it tells us.
        let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == taskbar_created {
                add_icon(hwnd);
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd));
    }
}

/// "open-sonar", plus the headset battery when a Nova 7 is connected.
fn tooltip() -> String {
    let h = CTX.get().and_then(|c| crate::lock(&c.state).headset.clone());
    match h {
        Some(h) if !h.connected => "open-sonar\nArctis Nova 7: off".into(),
        Some(h) => format!(
            "open-sonar\nNova 7: {}%{}\nChatMix game {} / chat {}{}",
            h.battery,
            if h.charging { " (charging)" } else { "" },
            h.game,
            h.chat,
            if h.mic_muted { "\nMic muted on headset" } else { "" }
        ),
        None => "open-sonar".into(),
    }
}

fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: crate::icon::own(),
        ..Default::default()
    };
    for (i, c) in tooltip().encode_utf16().take(nid.szTip.len() - 1).enumerate() {
        nid.szTip[i] = c;
    }
    nid
}

unsafe fn add_icon(hwnd: HWND) {
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &icon_data(hwnd));
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // A panic cannot unwind out of an extern "system" fn (the process would abort): stop it here.
    // The panic hook has already logged it.
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe { handle(hwnd, msg, wp, lp) })).unwrap_or(LRESULT(0))
}

unsafe fn handle(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let ctx = CTX.get().unwrap();
        match msg {
            WM_TRAY => match lp.0 as u32 {
                WM_LBUTTONUP => open_mixer(&ctx.url),
                WM_RBUTTONUP | WM_CONTEXTMENU => menu(hwnd, ctx),
                _ => {}
            },
            // Windows is shutting down / restarting: put apps back on their real devices first,
            // so nothing is left on the silent EQ device if open-sonar does not start again.
            WM_QUERYENDSESSION => return LRESULT(1),
            WM_ENDSESSION if wp.0 != 0 => {
                log!("WM_ENDSESSION: Windows is shutting down or restarting");
                crate::remap::stop();
                crate::screen::stop();
                let (done, wait) = std::sync::mpsc::channel();
                if ctx.tx.send(Cmd::Quit(done)).is_ok() {
                    let _ = wait.recv_timeout(std::time::Duration::from_secs(3));
                }
            }
            WM_HOTKEY => crate::hotkeys::run(wp.0, &ctx.state, &ctx.tx),
            WM_HOTKEYS_CHANGED => crate::hotkeys::register(hwnd, &ctx.state),
            WM_TIMER => {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &icon_data(hwnd));
            }
            WM_COMMAND => match wp.0 & 0xffff {
                ID_OPEN => open_mixer(&ctx.url),
                ID_GEAR => open_mixer(&format!("{}/#gear", ctx.url.trim_end_matches('/'))),
                ID_MIC_MUTE => {
                    let mut st = crate::lock(&ctx.state);
                    let mic = st.config.channels.get_mut("mic").unwrap();
                    mic.muted = !mic.muted;
                    log!("mic {} (tray)", if mic.muted { "muted" } else { "unmuted" });
                    st.config.save();
                    drop(st);
                    let _ = ctx.tx.send(Cmd::Wake);
                }
                id if id >= ID_DEVICE && id < ID_DEVICE + QUICK.len() * 100 => {
                    let (ci, di) = ((id - ID_DEVICE) / 100, (id - ID_DEVICE) % 100);
                    let Some(dev) = crate::lock(&MENU_DEVICES).get(di).cloned() else { return LRESULT(0) };
                    let mut st = crate::lock(&ctx.state);
                    if let Some(c) = st.config.channels.get_mut(QUICK[ci]) {
                        c.device = dev.clone();
                        log!("{} output -> {} (tray)", QUICK[ci], dev.as_deref().unwrap_or("Windows default"));
                        st.config.save();
                    }
                    drop(st);
                    let _ = ctx.tx.send(Cmd::Wake);
                }
                ID_ROUTING => {
                    let mut st = crate::lock(&ctx.state);
                    let on = !st.config.enabled;
                    st.config.set_enabled(on, "tray");
                    st.config.save();
                    drop(st);
                    let _ = ctx.tx.send(Cmd::Wake);
                }
                ID_AUTOSTART => {
                    let on = !autostart();
                    log!("start with Windows -> {on} (tray)");
                    set_autostart(on)
                }
                ID_RESET => {
                    log!("reset routing requested (tray)");
                    let _ = ctx.tx.send(Cmd::Reset);
                }
                ID_QUIT => {
                    log!("quit (tray)");
                    // Let the engine move apps off the silent EQ device first (max 3 s).
                    let (done, wait) = std::sync::mpsc::channel();
                    if ctx.tx.send(Cmd::Quit(done)).is_ok() {
                        let _ = wait.recv_timeout(std::time::Duration::from_secs(3));
                    }
                    PostQuitMessage(0)
                }
                _ => {}
            },
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        LRESULT(0)
    }
}

unsafe fn menu(hwnd: HWND, ctx: &Ctx) {
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        let check = |on: bool| if on { MF_CHECKED } else { MF_UNCHECKED };
        let (enabled, mic_muted, devices, outputs) = {
            let st = crate::lock(&ctx.state);
            let devs: Vec<Option<String>> = QUICK.iter().map(|ch| st.config.channels.get(*ch).and_then(|c| c.device.clone())).collect();
            let outs: Vec<(String, String)> = st
                .snapshot
                .outputs
                .iter()
                .filter(|d| !d.internal || devs.iter().flatten().any(|id| *id == d.id))
                .map(|d| (d.id.clone(), d.name.clone()))
                .collect();
            (st.config.enabled, st.config.channels["mic"].muted, devs, outs)
        };
        *crate::lock(&MENU_DEVICES) = std::iter::once(None).chain(outputs.iter().map(|(id, _)| Some(id.clone()))).collect();
        let _ = AppendMenuW(m, MF_STRING | MF_DEFAULT, ID_OPEN, w!("Open mixer"));
        let _ = AppendMenuW(m, MF_STRING, ID_GEAR, w!("My gear"));
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        for (ci, ch) in QUICK.iter().enumerate() {
            let Ok(sub) = CreatePopupMenu() else { continue };
            let _ = AppendMenuW(sub, MF_STRING | check(devices[ci].is_none()), ID_DEVICE + ci * 100, w!("Windows default"));
            for (di, (id, name)) in outputs.iter().enumerate() {
                let label = HSTRING::from(name.as_str());
                let _ = AppendMenuW(sub, MF_STRING | check(devices[ci].as_deref() == Some(id)), ID_DEVICE + ci * 100 + di + 1, &label);
            }
            let title = HSTRING::from(format!("{} output", crate::config::label(ch)));
            let _ = AppendMenuW(m, MF_POPUP, sub.0 as usize, &title);
        }
        let _ = AppendMenuW(m, MF_STRING | if enabled { check(mic_muted) } else { MF_GRAYED }, ID_MIC_MUTE, w!("Mute mic"));
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(m, MF_STRING | check(enabled), ID_ROUTING, w!("Routing on (off = read-only)"));
        let _ = AppendMenuW(m, MF_STRING | check(autostart()), ID_AUTOSTART, w!("Start with Windows"));
        let _ = AppendMenuW(m, MF_STRING, ID_RESET, w!("Reset routing (put apps back)"));
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(m, MF_STRING, ID_QUIT, w!("Quit"));
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(m, TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, None);
        let _ = DestroyMenu(m);
    }
}

/// On when the Run value exists and Task Manager has not turned it off (Explorer skips Run values
/// whose StartupApproved entry says disabled).
pub fn autostart() -> bool {
    // On only if the Run value starts this exe (an installed copy and a dev build are different).
    let mut buf = [0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let got = unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, w!("open-sonar"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut size)).is_ok() };
    let value = String::from_utf16_lossy(&buf[..(size as usize / 2).saturating_sub(1)]);
    let exe = std::env::current_exe().unwrap_or_default();
    let run = got && runs_exe(&value, &exe.to_string_lossy());
    let mut data = [0u8; 64];
    let mut len = data.len() as u32;
    let approved = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, APPROVED_KEY, w!("open-sonar"), RRF_RT_REG_BINARY, None, Some(data.as_mut_ptr() as _), Some(&mut len)).is_ok()
    };
    run && !(approved && disabled_in_task_manager(&data[..len as usize]))
}

/// The Run value's command starts `exe` (quotes and case ignored).
fn runs_exe(value: &str, exe: &str) -> bool {
    let v = value.trim();
    let path = match v.strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or(""),
        None => v.split(" -").next().unwrap_or(v).trim(),
    };
    path.eq_ignore_ascii_case(exe)
}

/// StartupApproved data: first byte even (02) = enabled, odd (03) = disabled. No value = enabled.
fn disabled_in_task_manager(data: &[u8]) -> bool {
    data.first().is_some_and(|b| b & 1 == 1)
}

pub fn set_autostart(on: bool) {
    unsafe {
        if on {
            let exe = std::env::current_exe().unwrap_or_default();
            let cmd: Vec<u16> = format!("\"{}\"", exe.display()).encode_utf16().chain([0]).collect();
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("open-sonar"), REG_SZ.0, Some(cmd.as_ptr() as _), (cmd.len() * 2) as u32);
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("open-sonar"));
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tooltip_survives_a_poisoned_lock() {
        let state = crate::engine::tests::state();
        crate::engine::tests::poison(&state);
        let (tx, _rx) = std::sync::mpsc::channel();
        let _ = super::CTX.set(super::Ctx { state, tx, url: String::new() });
        assert_eq!(super::tooltip(), "open-sonar");
    }

    #[test]
    fn run_value_must_start_this_exe() {
        let exe = r"C:\Users\me\AppData\Local\Programs\open-sonar\open-sonar.exe";
        assert!(super::runs_exe(r#""C:\Users\me\AppData\Local\Programs\open-sonar\open-sonar.exe""#, exe));
        assert!(super::runs_exe(r"c:\users\me\appdata\local\programs\open-sonar\OPEN-SONAR.EXE", exe));
        assert!(!super::runs_exe(r#""D:\src\open-sonar\target\release\open-sonar.exe""#, exe));
        assert!(!super::runs_exe("", exe));
    }

    #[test]
    fn startup_approved_bytes() {
        use super::disabled_in_task_manager as off;
        assert!(!off(&[2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
        assert!(off(&[3, 0, 0, 0, 0x8c, 0x1e, 0, 0, 0, 0, 0, 0]));
        assert!(!off(&[]));
    }
}

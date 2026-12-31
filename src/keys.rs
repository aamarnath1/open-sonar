//! What the keyboard is doing now, for the pet on its screen and the shortcut lights: how many keys
//! were pressed, and which of Ctrl, Alt, Shift and Win are down. Nothing about which other keys, and
//! nothing is kept or sent. Windows tells us through Raw Input, only while one of the two is on.

use crate::engine::State;
use std::collections::BTreeSet;
use std::sync::Mutex;
use std::time::Instant;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows::Win32::UI::Input::KeyboardAndMouse::{MAPVK_VK_TO_VSC, MapVirtualKeyW};
use windows::Win32::UI::Input::{GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT, RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEKEYBOARD, RegisterRawInputDevices};
use windows::Win32::UI::Shell::{QUNS_BUSY, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::w;

pub const CTRL: u8 = 1;
pub const SHIFT: u8 = 2;
pub const ALT: u8 = 4;
pub const WIN: u8 = 8;

/// Keys pressed since open-sonar started (held keys count once).
static PRESSED: AtomicU32 = AtomicU32::new(0);
/// Keys to light while a shortcut key is held (HID usages); None = the profile's own colors.
static SHOWN: Mutex<Option<BTreeSet<u8>>> = Mutex::new(None);

/// When the lights were asked to change, until the keyboard has them.
static CHANGED: Mutex<Option<Instant>> = Mutex::new(None);
/// How long the last change took to reach the keyboard, in ms.
static TOOK: AtomicU32 = AtomicU32::new(0);

pub fn lights_sent() {
    if let Some(t) = crate::lock(&CHANGED).take() {
        TOOK.store(t.elapsed().as_millis() as u32, Relaxed);
    }
}

pub fn lights_took() -> u32 {
    TOOK.load(Relaxed)
}

pub fn pressed() -> u32 {
    PRESSED.load(Relaxed)
}

pub fn shown() -> Option<BTreeSet<u8>> {
    crate::lock(&SHOWN).clone()
}

struct Watch {
    state: State,
    on: bool,
    /// Which virtual keys are down, so that a held key counts once.
    down: [bool; 256],
}

static WATCH: Mutex<Option<Watch>> = Mutex::new(None);

const TICK: usize = 1;
const HELD: usize = 2;
/// A shortcut key has to be held this long before the lights change, so typing does not flicker.
const HOLD_MS: u32 = 180;

pub fn run(state: State) {
    *crate::lock(&WATCH) = Some(Watch { state, on: false, down: [false; 256] });
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let class = w!("open-sonar-keys");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst.into(), lpszClassName: class, ..Default::default() });
        let Ok(hwnd) = CreateWindowExW(Default::default(), class, w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, HWND_MESSAGE, None, hinst, None) else {
            return log!("keys: no window");
        };
        SetTimer(hwnd, TICK, 1000, None);
        // Another app comes to the front: its keyboard profile right away.
        SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(in_front), 0, 0, WINEVENT_OUTOFCONTEXT);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            DispatchMessageW(&msg);
        }
    }
}

extern "system" fn in_front(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    crate::gear::look();
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match (msg, wp.0) {
        (WM_TIMER, TICK) => listen(hwnd),
        (WM_TIMER, HELD) => {
            unsafe {
                let _ = KillTimer(hwnd, HELD);
            }
            held();
        }
        (WM_INPUT, _) => {
            if let Some((key, up)) = read(lp) {
                pressed_key(hwnd, key, up);
            }
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// Ask Windows for key presses only while something shows them.
fn listen(hwnd: HWND) {
    let mut watch = crate::lock(&WATCH);
    let Some(w) = watch.as_mut() else { return };
    let want = {
        let st = crate::lock(&w.state);
        let c = &st.config;
        let there: Vec<String> = crate::lock(&crate::gear::GEAR).iter().filter(|g| g.link.is_some()).map(|g| g.name.clone()).collect();
        let front = crate::gear::front();
        there.iter().any(|name| c.shortcut_lights || c.gear.get(name).is_some_and(|g| g.in_use(&front).screen.mode == crate::config::ScreenMode::Pet))
    };
    if want == w.on {
        return;
    }
    let device = RAWINPUTDEVICE { usUsagePage: 1, usUsage: 6, dwFlags: if want { RIDEV_INPUTSINK } else { RIDEV_REMOVE }, hwndTarget: if want { hwnd } else { HWND::default() } };
    let ok = unsafe { RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32) }.is_ok();
    log!("keys: {}{}", if want { "listening for the pet or the shortcut lights" } else { "not listening" }, if ok { "" } else { " (failed)" });
    w.on = want;
    w.down = [false; 256];
    drop(watch);
    if !want {
        show(None);
    }
}

/// The virtual key of a keyboard event, and whether it was let go.
fn read(lp: LPARAM) -> Option<(u8, bool)> {
    let mut raw = RAWINPUT::default();
    let mut size = size_of::<RAWINPUT>() as u32;
    let n = unsafe { GetRawInputData(HRAWINPUT(lp.0 as _), RID_INPUT, Some(&mut raw as *mut _ as _), &mut size, size_of::<RAWINPUTHEADER>() as u32) };
    if n == u32::MAX || n == 0 || raw.header.dwType != RIM_TYPEKEYBOARD.0 {
        return None;
    }
    let k = unsafe { raw.data.keyboard };
    u8::try_from(k.VKey).ok().filter(|k| *k != 255).map(|key| (key, k.Flags & 1 != 0))
}

fn modifier(key: u8) -> u8 {
    match key {
        0x11 => CTRL,
        0x10 => SHIFT,
        0x12 => ALT,
        0x5b | 0x5c => WIN,
        _ => 0,
    }
}

fn mods(down: &[bool; 256]) -> u8 {
    [0x11, 0x10, 0x12, 0x5b, 0x5c].iter().filter(|k| down[**k as usize]).fold(0, |m, k| m | modifier(*k))
}

fn pressed_key(hwnd: HWND, key: u8, up: bool) {
    let lights = {
        let mut watch = crate::lock(&WATCH);
        let Some(w) = watch.as_mut() else { return };
        if w.down[key as usize] != up {
            return; // held: Windows repeats it
        }
        w.down[key as usize] = !up;
        if !up {
            PRESSED.fetch_add(1, Relaxed);
            crate::screen::wake();
        }
        crate::lock(&w.state).config.shortcut_lights
    };
    if lights && modifier(key) != 0 {
        show(None);
        unsafe {
            SetTimer(hwnd, HELD, HOLD_MS, None);
        }
    }
}

/// A shortcut key was held long enough: light what it does in the app in front.
fn held() {
    let m = crate::lock(&WATCH).as_ref().map_or(0, |w| mods(&w.down));
    // Shift alone is typing, Ctrl + Alt is AltGr on many keyboards.
    if m == 0 || m == SHIFT || m == CTRL | ALT || full_screen() {
        return;
    }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)) };
    let app = crate::audio::exe_name(pid).unwrap_or_default().to_lowercase();
    let keys: BTreeSet<u8> = crate::shortcuts::keys(&app, m).into_iter().filter_map(|k| usage(k, |vk| unsafe { MapVirtualKeyW(vk, MAPVK_VK_TO_VSC) })).chain(modifier_usages(m)).collect();
    show(Some(keys));
}

/// A game or video fills the screen: Ctrl is crouching there, not a shortcut.
fn full_screen() -> bool {
    unsafe { SHQueryUserNotificationState() }.is_ok_and(|s| s == QUNS_BUSY || s == QUNS_RUNNING_D3D_FULL_SCREEN)
}

fn show(keys: Option<BTreeSet<u8>>) {
    let mut shown = crate::lock(&SHOWN);
    if *shown != keys {
        *shown = keys;
        *crate::lock(&CHANGED) = Some(Instant::now());
        drop(shown);
        crate::gear::wake();
    }
}

fn modifier_usages(m: u8) -> impl Iterator<Item = u8> {
    [(CTRL, 0xe0, 0xe4), (SHIFT, 0xe1, 0xe5), (ALT, 0xe2, 0xe6), (WIN, 0xe3, 0xe7)].into_iter().filter(move |x| m & x.0 != 0).flat_map(|x| [x.1, x.2])
}

/// The place on the keyboard (HID usage) of a key name. A letter's place depends on the layout, so it is
/// looked up through its scan code.
fn usage(name: &str, scan: impl Fn(u32) -> u32) -> Option<u8> {
    let fixed = match name {
        "Enter" => 0x28,
        "Esc" => 0x29,
        "Back" => 0x2a,
        "Tab" => 0x2b,
        "Space" => 0x2c,
        "Ins" => 0x49,
        "Home" => 0x4a,
        "PgUp" => 0x4b,
        "Del" => 0x4c,
        "End" => 0x4d,
        "PgDn" => 0x4e,
        "Right" => 0x4f,
        "Left" => 0x50,
        "Down" => 0x51,
        "Up" => 0x52,
        _ => 0,
    };
    if fixed != 0 {
        return Some(fixed);
    }
    if let Some(n) = name.strip_prefix('F').and_then(|n| n.parse::<u8>().ok()) {
        return (1..=12).contains(&n).then_some(0x39 + n);
    }
    let vk = match name.as_bytes() {
        [c @ (b'A'..=b'Z' | b'0'..=b'9')] => *c as u32,
        b"+" => 0xbb,
        b"-" => 0xbd,
        b"," => 0xbc,
        b"." => 0xbe,
        b"/" => 0xbf,
        b"`" => 0xc0,
        _ => return None,
    };
    // Scan codes of the four rows of characters, in order, with the usages at the same places.
    Some(match scan(vk) as u8 {
        s @ 0x02..=0x0a => s + 0x1c, // 1-9
        0x0b => 0x27,
        0x0c => 0x2d,
        0x0d => 0x2e,
        s @ 0x10..=0x1b => [0x14, 0x1a, 0x08, 0x15, 0x17, 0x1c, 0x18, 0x0c, 0x12, 0x13, 0x2f, 0x30][s as usize - 0x10],
        s @ 0x1e..=0x29 => [0x04, 0x16, 0x07, 0x09, 0x0a, 0x0b, 0x0d, 0x0e, 0x0f, 0x33, 0x34, 0x35][s as usize - 0x1e],
        s @ 0x2b..=0x35 => [0x31, 0x1d, 0x1b, 0x06, 0x19, 0x05, 0x11, 0x10, 0x36, 0x37, 0x38][s as usize - 0x2b],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Scan codes of a US keyboard.
    fn us(vk: u32) -> u32 {
        let rows = [(0x02, "1234567890"), (0x10, "QWERTYUIOP"), (0x1e, "ASDFGHJKL"), (0x2c, "ZXCVBNM")];
        rows.iter().find_map(|(at, r)| r.bytes().position(|c| c as u32 == vk).map(|i| at + i as u32)).unwrap_or(match vk { 0xbb => 0x0d, 0xbd => 0x0c, 0xbc => 0x33, 0xbe => 0x34, 0xbf => 0x35, 0xc0 => 0x29, _ => 0 })
    }

    #[test]
    fn key_names_have_a_place_on_the_keyboard() {
        let of = |n: &str| usage(n, us);
        assert_eq!((of("A"), of("C"), of("M"), of("Z"), of("1"), of("0")), (Some(4), Some(6), Some(0x10), Some(0x1d), Some(0x1e), Some(0x27)));
        assert_eq!((of("+"), of("-"), of(","), of("/"), of("`"), of("F5"), of("Tab")), (Some(0x2e), Some(0x2d), Some(0x36), Some(0x38), Some(0x35), Some(0x3e), Some(0x2b)));
        assert_eq!((of("F13"), of("nope")), (None, None));
        // On a German keyboard Z is where a US one has Y.
        assert_eq!(usage("Z", |_| 0x15), Some(0x1c));
        for (apps, _, list) in crate::shortcuts::LIST {
            for k in list.split(' ') {
                assert!(of(k).is_some(), "{apps:?}: {k}");
            }
        }
    }

    #[test]
    fn held_keys_make_a_combination() {
        let mut d = [false; 256];
        assert_eq!(mods(&d), 0);
        (d[0x11], d[0x10], d[0x41]) = (true, true, true);
        assert_eq!(mods(&d), CTRL | SHIFT);
        assert_eq!(modifier_usages(CTRL).collect::<Vec<_>>(), [0xe0, 0xe4]);
    }
}

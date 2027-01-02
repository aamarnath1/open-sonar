//! Keys that act as another key or do something (`GearProfile::remap`), and key combinations that do
//! something (`Config::key_actions`, registered in hotkeys.rs).
//!
//! A low-level keyboard hook on a thread of its own looks up each key by its place on the keyboard (scan
//! code), so it does not matter which letter the layout puts there. The hook only answers "pass" or
//! "swallow"; another thread sends. What went down for a press is what goes up after it, whatever changed
//! in between. Without remaps there is no hook. Which keys are held is kept in memory, nothing else.
//!
//! Measured (docs/PLAN.md, M1): while a window of ours is in front, Windows does not call the hook, because
//! this process also uses Raw Input (keys.rs). That is only the case while the tray menu is open.

use crate::engine::{Cmd, State};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering::SeqCst};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED, HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Security::{GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenIntegrityLevel};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, GetCurrentThread, GetCurrentThreadId, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{HSTRING, w};

/// What a key or a combination does.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Do {
    /// USB key codes, held together in this order: one key, or Ctrl, Shift, Alt and Win and then a key. None = nothing.
    Keys(Vec<u8>),
    /// One of `MEDIA`.
    Media(String),
    /// Full path of an app, file or folder.
    Open(String),
    /// Name of a keyboard profile.
    Profile(String),
    /// An open-sonar action (`hotkeys::known`).
    Action(String),
}

/// Media keys and their scan codes.
const MEDIA: [(&str, u16); 7] = [("playPause", 0x122), ("next", 0x119), ("previous", 0x110), ("stop", 0x124), ("volumeUp", 0x130), ("volumeDown", 0x12e), ("mute", 0x120)];

/// Scan code of a USB key code; 0x100 marks the extended ones.
fn scan(usage: u8) -> Option<u16> {
    const MAIN: [u16; 0x54] = [
        0x1e, 0x30, 0x2e, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, 0x31, 0x18, 0x19, 0x10, 0x13, 0x1f, 0x14, 0x16, 0x2f, 0x11, 0x2d, 0x15, 0x2c, // A-Z
        0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, // 1-9, 0
        0x1c, 0x01, 0x0e, 0x0f, 0x39, 0x0c, 0x0d, 0x1a, 0x1b, 0x2b, 0x2b, 0x27, 0x28, 0x29, 0x33, 0x34, 0x35, 0x3a, // Enter .. Caps Lock
        0x3b, 0x3c, 0x3d, 0x3e, 0x3f, 0x40, 0x41, 0x42, 0x43, 0x44, 0x57, 0x58, // F1-F12
        0x137, 0x46, 0x45, 0x152, 0x147, 0x149, 0x153, 0x14f, 0x151, 0x14d, 0x14b, 0x150, 0x148, 0x145, // PrtSc .. arrows, Num Lock
        0x135, 0x37, 0x4a, 0x4e, // numpad / * - +
    ];
    Some(match usage {
        0x04..=0x57 => MAIN[usage as usize - 4],
        0x58..=0x65 => [0x11c, 0x4f, 0x50, 0x51, 0x4b, 0x4c, 0x4d, 0x47, 0x48, 0x49, 0x52, 0x53, 0x56, 0x15d][usage as usize - 0x58],
        0x68..=0x72 => usage as u16 - 0x68 + 0x64, // F13-F23
        0x73 => 0x76,
        0x87..=0x8b => [0x73, 0x70, 0x7d, 0x79, 0x7b][usage as usize - 0x87], // JP
        0xe0..=0xe7 => [0x1d, 0x2a, 0x38, 0x15b, 0x11d, 0x36, 0x138, 0x15c][usage as usize - 0xe0],
        _ => return None,
    })
}

const ALT_GR: u8 = 0xe6;

/// Whether this key can be remapped, or why not.
pub fn check_key(key: u8) -> Result<(), String> {
    match key {
        ALT_GR => Err("the right Alt key cannot be remapped: on many keyboards it is AltGr, which Windows handles in its own way".into()),
        0xf0 => Err("the SteelSeries key cannot be remapped: Windows does not see it".into()),
        _ => scan(key).map(|_| ()).ok_or_else(|| "this key cannot be remapped".into()),
    }
}

impl Do {
    pub fn check(&self) -> Result<(), String> {
        match self {
            Do::Keys(keys) => {
                let Some((last, held)) = keys.split_last() else { return Ok(()) };
                if keys.contains(&ALT_GR) {
                    return Err("the right Alt key (AltGr) cannot be sent".into());
                }
                let modifier = |k: &u8| (0xe0..=0xe7).contains(k);
                if keys.iter().any(|k| scan(*k).is_none()) || keys.len() > 5 || !held.iter().all(modifier) || held.contains(last) {
                    return Err("keys must be one key, or Ctrl, Shift, Alt and Win and then a key".into());
                }
                let has = |m: u8| held.iter().any(|k| k & 3 == m);
                if *last == 0x0f && has(3) && held.len() == 1 || *last == 0x4c && has(0) && has(2) {
                    return Err("Windows keeps Win+L and Ctrl+Alt+Del to itself: no program can send them".into());
                }
                Ok(())
            }
            Do::Media(m) => MEDIA.iter().any(|(n, _)| n == m).then_some(()).ok_or_else(|| format!("media must be one of {:?}", MEDIA.map(|m| m.0))),
            Do::Open(path) => {
                let p = std::path::Path::new(path);
                if !p.is_absolute() || path.len() > 1000 || path.chars().any(char::is_control) {
                    return Err(r"open needs the full path of an app or file, like C:\Games\game.exe".into());
                }
                p.exists().then_some(()).ok_or_else(|| format!("there is no {path}"))
            }
            Do::Profile(name) => (!name.trim().is_empty()).then_some(()).ok_or_else(|| "profile needs a name".into()),
            Do::Action(a) => crate::hotkeys::known(a).then_some(()).ok_or_else(|| format!("unknown action {a}")),
        }
    }

    /// Scan codes, if it is keys.
    fn scans(&self) -> Option<Vec<u16>> {
        match self {
            Do::Keys(keys) => Some(keys.iter().filter_map(|k| scan(*k)).collect()),
            Do::Media(m) => Some(MEDIA.iter().filter(|(n, _)| n == m).map(|(_, s)| *s).collect()),
            _ => None,
        }
    }
}

/// What the hook works with.
#[derive(Default, PartialEq)]
struct Table {
    keys: BTreeMap<u16, Arc<Do>>,
    /// (modifiers, virtual key) of the hotkeys in use: with those held, a remapped key stays itself.
    hotkeys: Vec<(u32, u32)>,
    /// The user paused the remaps: let go of held keys now, not when they come up.
    paused: bool,
}

enum Held {
    /// Went down as itself, so it goes up as itself.
    Passed,
    Ours(Arc<Do>),
}

#[derive(Debug, PartialEq)]
enum Job {
    Down(Arc<Do>),
    Repeat(Arc<Do>),
    Up(Arc<Do>),
    /// Let go of everything that was sent down.
    AllUp,
}

#[derive(Default)]
struct Keys {
    table: Arc<Table>,
    held: BTreeMap<u16, Held>,
}

impl Keys {
    /// A key went down (or repeats) or up. None = let it through; Some = swallow it and do this instead.
    fn key(&mut self, code: u16, up: bool, hotkey: impl FnOnce(&[(u32, u32)]) -> bool) -> Option<Job> {
        if up {
            return match self.held.remove(&code)? {
                Held::Passed => None,
                Held::Ours(d) => Some(Job::Up(d)),
            };
        }
        match self.held.get(&code) {
            Some(Held::Passed) => return None,
            Some(Held::Ours(d)) => return Some(Job::Repeat(d.clone())),
            None => {}
        }
        match self.table.keys.get(&code).filter(|_| !hotkey(&self.table.hotkeys)) {
            Some(d) => {
                let d = d.clone();
                self.held.insert(code, Held::Ours(d.clone()));
                Some(Job::Down(d))
            }
            None => {
                self.held.insert(code, Held::Passed);
                None
            }
        }
    }

    fn holds(&self) -> bool {
        self.held.values().any(|h| matches!(h, Held::Ours(_)))
    }
}

/// Keys sent down and not yet up, in order; twice if two keys hold the same one.
static DOWN: Mutex<Vec<u16>> = Mutex::new(Vec::new());

/// Do a job with `send` (scan code, up); `act` does what is not keys. A key that could not be let go
/// (a password screen or an administrator's window is in front) stays in `down` for the next try.
fn work(job: Job, down: &mut Vec<u16>, send: impl Fn(u16, bool) -> bool, act: impl Fn(Arc<Do>)) {
    match job {
        Job::Down(d) => match d.scans() {
            Some(keys) => keys.into_iter().for_each(|k| {
                send(k, false);
                down.push(k);
            }),
            None => act(d),
        },
        Job::Repeat(d) => match d.scans() {
            Some(keys) => drop(keys.last().map(|k| send(*k, false))),
            None if matches!(&*d, Do::Action(a) if crate::hotkeys::repeats(a)) => act(d),
            None => {}
        },
        Job::Up(d) => {
            for k in d.scans().unwrap_or_default().into_iter().rev() {
                let Some(i) = down.iter().rposition(|x| *x == k) else { continue };
                if down.iter().filter(|x| **x == k).count() > 1 || send(k, true) {
                    down.remove(i);
                }
            }
        }
        Job::AllUp => {
            down.sort_unstable();
            down.dedup();
            down.retain(|k| !send(*k, true));
        }
    }
}

/// Marks what open-sonar sends, so that its own hook lets it through.
const TAG: usize = 0x6f73_6b79;

/// True if Windows took it.
fn send(code: u16, up: bool) -> bool {
    let mut flags = if code & 0x100 != 0 { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
    // Pause and Num Lock share a scan code; they are sent by name.
    let vk = match code {
        0x45 => VK_PAUSE,
        0x145 => VK_NUMLOCK,
        _ => {
            flags |= KEYEVENTF_SCANCODE;
            VIRTUAL_KEY(0)
        }
    };
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    let ki = KEYBDINPUT { wVk: vk, wScan: code & 0xff, dwFlags: flags, time: 0, dwExtraInfo: TAG };
    unsafe { SendInput(&[INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } }], size_of::<INPUT>() as i32) == 1 }
}

fn is_down(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(vk.0 as i32) < 0 }
}

/// Ctrl, Alt, Shift and Win that are down now, as `RegisterHotKey` counts them.
fn modifiers() -> u32 {
    [(VK_CONTROL, MOD_CONTROL), (VK_MENU, MOD_ALT), (VK_SHIFT, MOD_SHIFT), (VK_LWIN, MOD_WIN), (VK_RWIN, MOD_WIN)].into_iter().filter(|(k, _)| is_down(*k)).fold(0, |m, (_, f)| m | f.0)
}

struct Ctx {
    state: State,
    tx: Sender<Cmd>,
}
static CTX: OnceLock<Ctx> = OnceLock::new();
/// The jobs for the sending thread; the other end tells when a job is done, if someone waits for it.
static WORK: OnceLock<Sender<(Job, Option<Sender<()>>)>> = OnceLock::new();
/// The table the hook thread should take next.
static NEXT: Mutex<Option<Arc<Table>>> = Mutex::new(None);
/// The hook thread, once there was a remap.
static THREAD: AtomicU32 = AtomicU32::new(0);
/// The hook that is in, or 0.
static HOOK: AtomicIsize = AtomicIsize::new(0);
/// The app in front that Windows protects from remaps, last seen while there were any.
static BLOCKED_BY: Mutex<Option<String>> = Mutex::new(None);

pub fn init(state: State, tx: Sender<Cmd>) {
    let _ = CTX.set(Ctx { state, tx });
}

/// For the page: an app that runs as administrator was in front, so remaps did nothing there.
pub fn blocked_by() -> Option<String> {
    crate::lock(&BLOCKED_BY).clone()
}

/// Settings, the profile in use or the keyboards that are there may have changed.
pub fn update(state: &State) {
    static LAST: Mutex<Option<Arc<Table>>> = Mutex::new(None);
    let there: Vec<String> = crate::lock(&crate::gear::GEAR).iter().map(|g| g.name.clone()).collect();
    let mut last = crate::lock(&LAST);
    let table = table(&crate::lock(state).config, &there, &crate::gear::front());
    if last.as_ref().map_or(table.keys.is_empty(), |l| **l == table) {
        return;
    }
    let table = Arc::new(table);
    *last = Some(table.clone());
    log!("remap: {} keys{}", table.keys.len(), if table.paused { " (paused)" } else { "" });
    // Tests share the keyboard with whoever sits at it: no hook from them.
    if !cfg!(test) {
        set_table(table);
    }
}

fn table(c: &crate::config::Config, there: &[String], front: &str) -> Table {
    let mut keys = BTreeMap::new();
    if c.remaps_on {
        // Windows does not tell the hook which keyboard a key is on: with two, the first one's remap counts.
        for p in there.iter().filter_map(|name| c.gear.get(name)).map(|g| g.in_use(front)) {
            for (code, d) in p.remap.iter().filter(|(k, _)| check_key(**k).is_ok()).filter_map(|(k, d)| Some((scan(*k)?, d))) {
                keys.entry(code).or_insert_with(|| Arc::new(d.clone()));
            }
        }
    }
    let hotkeys = if keys.is_empty() || !c.hotkeys_enabled { Vec::new() } else { c.hotkeys.values().chain(c.key_actions.keys()).filter_map(|k| crate::hotkeys::parse(k)).collect() };
    Table { keys, hotkeys, paused: !c.remaps_on }
}

const WM_TABLE: u32 = WM_APP + 1;
const WM_STOP: u32 = WM_APP + 2;

fn set_table(table: Arc<Table>) {
    *crate::lock(&NEXT) = Some(table);
    if THREAD.load(SeqCst) == 0 {
        let (tx, rx) = channel::<(Job, Option<Sender<()>>)>();
        let _ = WORK.set(tx);
        crate::spawn("remap send", move || {
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
            }
            for (job, done) in rx {
                // Windows drops what we send to an administrator's window without saying so: such a key is let go later.
                let send = |k, up| !(up && ABOVE.load(SeqCst)) && send(k, up);
                work(job, &mut crate::lock(&DOWN), send, |d| run(&d));
                if let Some(done) = done {
                    let _ = done.send(());
                }
            }
        });
        let (ready, wait) = channel();
        crate::spawn("remap", move || hook_thread(ready));
        let _ = wait.recv_timeout(Duration::from_secs(2));
    }
    post(WM_TABLE);
}

fn post(msg: u32) {
    let id = THREAD.load(SeqCst);
    if id != 0 {
        unsafe {
            let _ = PostThreadMessageW(id, msg, WPARAM(0), LPARAM(0));
        }
    }
}

fn give(job: Job, done: Option<Sender<()>>) {
    if let Some(w) = WORK.get() {
        let _ = w.send((job, done));
    }
}

/// Give every key back and remove the hook (before exiting).
pub fn stop() {
    if THREAD.load(SeqCst) == 0 {
        return;
    }
    post(WM_STOP);
    let end = Instant::now() + Duration::from_millis(500);
    while HOOK.load(SeqCst) != 0 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(2));
    }
    let (done, wait) = channel();
    give(Job::AllUp, Some(done));
    let _ = wait.recv_timeout(Duration::from_millis(500));
}

/// open-sonar was killed while it held keys down: let go of every key a remap could have sent (watchdog).
pub fn release_after_crash() {
    let Some(c) = crate::config::Config::load() else { return };
    for code in c.gear.values().flat_map(|g| &g.profiles).flat_map(|p| p.remap.values()).filter_map(Do::scans).flatten() {
        let vk = vk_of(code);
        if vk != 0 && is_down(VIRTUAL_KEY(vk as u16)) {
            send(code, true);
        }
    }
}

thread_local! {
    static KEYS: RefCell<Keys> = RefCell::default();
}

/// Windows removes a hook without a word when it once answered late, and after some sleeps. So it is
/// put in again this often, which takes microseconds.
const RENEW_MS: u32 = 5000;

fn hook_thread(ready: Sender<()>) {
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE); // makes the message queue
        THREAD.store(GetCurrentThreadId(), SeqCst);
        let _ = ready.send(());
        let module = GetModuleHandleW(None).unwrap_or_default();
        let mut hook: Option<HHOOK> = None;
        let mut events: Vec<HWINEVENTHOOK> = Vec::new();
        let mut timer = 0;
        let (mut stopped, mut ticked) = (false, 0);
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if !msg.hwnd.is_invalid() || !matches!(msg.message, WM_TABLE | WM_STOP | WM_TIMER) {
                DispatchMessageW(&msg);
                continue;
            }
            stopped |= msg.message == WM_STOP;
            if let Some(t) = crate::lock(&NEXT).take() {
                let paused = t.paused;
                KEYS.with_borrow_mut(|k| k.table = t);
                if paused {
                    let_go();
                }
            }
            if msg.message == WM_TIMER {
                // The PC slept: a key may have come up meanwhile.
                let slept = GetTickCount64() - std::mem::replace(&mut ticked, GetTickCount64()) > 3 * RENEW_MS as u64;
                // Nothing is held: only what could not be let go at the time is still down.
                if slept || !KEYS.with_borrow(Keys::holds) {
                    give(Job::AllUp, None);
                }
                if slept {
                    KEYS.with_borrow_mut(|k| k.held.clear());
                }
            }
            // Without remaps the hook stays until the keys held through it are let go.
            let want = !stopped && KEYS.with_borrow(|k| !k.table.keys.is_empty() || k.holds());
            let old = hook.take();
            if want {
                if old.is_none() {
                    hold_back();
                }
                match SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), module, 0) {
                    Ok(h) => hook = Some(h),
                    Err(e) => log!("remap: no keyboard hook: {e}"),
                }
            }
            if let Some(h) = old {
                let _ = UnhookWindowsHookEx(h);
            }
            HOOK.store(hook.map_or(0, |h| h.0 as isize), SeqCst);
            if want && events.is_empty() {
                for e in [EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_DESKTOPSWITCH] {
                    events.push(SetWinEventHook(e, e, None, Some(on_event), 0, 0, WINEVENT_OUTOFCONTEXT));
                }
                timer = SetTimer(None, 0, RENEW_MS, None);
                ticked = GetTickCount64();
                look_in_front();
            }
            if !want && !events.is_empty() {
                for e in events.drain(..) {
                    let _ = windows::Win32::UI::Accessibility::UnhookWinEvent(e);
                }
                let _ = KillTimer(None, timer);
                let_go();
                *crate::lock(&BLOCKED_BY) = None;
            }
        }
    }
}

/// Keys that are down before the hook comes in went down as themselves.
fn hold_back() {
    KEYS.with_borrow_mut(|k| {
        k.held.clear();
        let table = k.table.clone();
        for code in table.keys.keys() {
            let vk = vk_of(*code);
            if vk != 0 && is_down(VIRTUAL_KEY(vk as u16)) {
                k.held.insert(*code, Held::Passed);
            }
        }
    });
}

/// The Windows name of a scan code's key now, or 0.
fn vk_of(code: u16) -> i32 {
    unsafe { MapVirtualKeyW(if code & 0x100 != 0 { 0xe000 | code as u32 & 0xff } else { code as u32 }, MAPVK_VSC_TO_VK_EX) as i32 }
}

/// Forget what is held and let go of what was sent: from here on key releases may have been missed. A key that went
/// down as itself and still is goes up as itself, also if it gets a remap meanwhile.
fn let_go() {
    KEYS.with_borrow_mut(|k| k.held.retain(|code, h| matches!(h, Held::Passed) && is_down(VIRTUAL_KEY(vk_of(*code) as u16))));
    give(Job::AllUp, None);
}

extern "system" fn on_key(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    #[cfg(test)]
    let timed = tests::Timed(Instant::now());
    if code == HC_ACTION as i32 {
        let k = unsafe { &*(lp.0 as *const KBDLLHOOKSTRUCT) };
        // Above 0xff: key presses Windows makes up itself, such as the Ctrl of AltGr.
        // And text that a program types (an emoji keyboard, a password manager) has a character there.
        if k.dwExtraInfo != TAG && (1..=0xff).contains(&k.scanCode) && k.vkCode != VK_PACKET.0 as u32 {
            let place = match k.scanCode as u16 | if k.flags.0 & LLKHF_EXTENDED.0 != 0 { 0x100 } else { 0 } {
                0x136 => 0x36, // the hook gets the right Shift as an extended key
                p => p,
            };
            let up = k.flags.0 & LLKHF_UP.0 != 0;
            let hotkey = |list: &[(u32, u32)]| {
                list.iter().any(|h| h.1 == k.vkCode) && list.contains(&(modifiers(), k.vkCode))
            };
            let (job, last) = KEYS.with_borrow_mut(|keys| {
                let job = keys.key(place, up, hotkey);
                let last = up && job.is_some() && keys.table.keys.is_empty() && !keys.holds();
                (job, last)
            });
            if let Some(job) = job {
                give(job, None);
                if last {
                    post(WM_TABLE); // the hook can go now
                }
                return LRESULT(1);
            }
        }
    }
    #[cfg(test)]
    drop(timed); // the rest is other programs' hooks
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

extern "system" fn on_event(_: HWINEVENTHOOK, event: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    if event == EVENT_SYSTEM_DESKTOPSWITCH {
        let_go(); // to or from a password screen, where the hook hears nothing
    } else {
        look_in_front();
    }
}

/// An administrator's window is in front.
static ABOVE: AtomicBool = AtomicBool::new(false);

/// The hook hears nothing while an administrator's window or one of ours is in front: let go before and after.
fn look_in_front() {
    static DEAF: AtomicBool = AtomicBool::new(false);
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)) };
    let above = pid != 0 && above_us(pid);
    ABOVE.store(above, SeqCst);
    if above {
        *crate::lock(&BLOCKED_BY) = Some(crate::audio::exe_name(pid).unwrap_or_else(|| "the app in front".into()));
    }
    let deaf = above || pid == unsafe { GetCurrentProcessId() };
    if DEAF.swap(deaf, SeqCst) || deaf {
        let_go();
    }
}

/// How far Windows trusts a process: 0x2000 = a normal one, 0x3000 = run as administrator. None = it does not
/// let us ask, which is so for those above us.
fn trust(process: HANDLE) -> Option<u32> {
    unsafe {
        let mut token = Default::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
        let mut buf = [0u64; 16];
        let mut size = 0;
        let got = GetTokenInformation(token, TokenIntegrityLevel, Some(buf.as_mut_ptr() as _), size_of_val(&buf) as u32, &mut size);
        let _ = CloseHandle(token);
        got.ok()?;
        let sid = (*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL)).Label.Sid;
        Some(*GetSidSubAuthority(sid, *GetSidSubAuthorityCount(sid) as u32 - 1))
    }
}

/// Windows keeps our hook and our keys away from this process.
fn above_us(pid: u32) -> bool {
    unsafe {
        let process = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(p) => p,
            Err(e) => return e.code() == E_ACCESSDENIED, // otherwise it has just ended
        };
        let theirs = trust(process);
        let _ = CloseHandle(process);
        theirs.is_none_or(|t| trust(GetCurrentProcess()).is_some_and(|own| t > own))
    }
}

/// Do it once, on a thread of its own: opening an app can take a while.
pub fn run(d: &Do) {
    let Some(ctx) = CTX.get() else { return };
    let d = d.clone();
    let _ = std::thread::Builder::new().name("key action".into()).spawn(move || act(&d, &ctx.state, &ctx.tx));
}

fn act(d: &Do, state: &State, tx: &Sender<Cmd>) {
    match d {
        Do::Keys(_) | Do::Media(_) => tap(&d.scans().unwrap_or_default()),
        Do::Open(path) => {
            if let Err(why) = open(path) {
                crate::tray::notify_limited("key open", 5, "Could not open it", &why);
            }
        }
        Do::Profile(name) => {
            if !crate::gear::choose(state, name) {
                log!("key action: no profile {name}");
                crate::tray::notify_limited("key profile", 5, "Profile not found", &format!("No keyboard here has a profile named {name}."));
            }
        }
        Do::Action(a) => crate::hotkeys::act(a, state, tx),
    }
}

/// Press and let go, for a combination of keys that is still held: its Ctrl or Alt would mix with these, so wait
/// until they are up.
fn tap(keys: &[u16]) {
    let end = Instant::now() + Duration::from_secs(2);
    while modifiers() != 0 {
        if Instant::now() > end {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    *crate::lock(&TAPPED) = Some(Instant::now());
    let down = keys.iter().map(|k| (*k, false));
    for (k, up) in down.chain(keys.iter().rev().map(|k| (*k, true))) {
        send(k, up);
    }
}

/// When `tap` last sent something.
static TAPPED: Mutex<Option<Instant>> = Mutex::new(None);

/// Windows also reports hotkeys that we pressed ourselves. Two combinations that send each other would go on forever.
pub fn just_tapped() -> bool {
    crate::lock(&TAPPED).is_some_and(|t| t.elapsed() < Duration::from_millis(150))
}

fn open(path: &str) -> Result<(), String> {
    if !std::path::Path::new(path).exists() {
        log!("key action: open: it is gone");
        return Err(format!("{path} is not there any more."));
    }
    let code = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dir = std::path::Path::new(path).parent().map(|d| HSTRING::from(d.as_os_str())).unwrap_or_default();
        ShellExecuteW(None, w!("open"), &HSTRING::from(path), None, &dir, SW_SHOWNORMAL).0 as usize
    };
    log!("key action: open: {code}");
    // Up to 32 is an error; 5 = the user said no to Windows' question.
    if code <= 32 && code != 5 { Err(format!("{path} did not start.")) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(k: &[u8]) -> Arc<Do> {
        Arc::new(Do::Keys(k.to_vec()))
    }

    fn table_of(list: &[(u8, Arc<Do>)]) -> Arc<Table> {
        Arc::new(Table { keys: list.iter().map(|(k, d)| (scan(*k).unwrap(), d.clone())).collect(), ..Default::default() })
    }

    /// A small random number generator, the same numbers each time.
    fn random(seed: &mut u32) -> usize {
        *seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        (*seed >> 16) as usize
    }

    #[test]
    fn every_key_has_its_own_place() {
        let mut seen = BTreeMap::new();
        for usage in 0..=255u8 {
            if let Some(s) = scan(usage)
                && let Some(other) = seen.insert(s, usage)
            {
                assert_eq!((other, usage), (0x31, 0x32), "the ISO and the US key next to Enter are one");
            }
        }
        // A, Z, 1, Enter, Right Ctrl, Left, numpad 4, F12, F13, F24.
        for (usage, s) in [(0x04, 0x1e), (0x1d, 0x2c), (0x1e, 0x02), (0x28, 0x1c), (0xe4, 0x11d), (0x50, 0x14b), (0x5c, 0x4b), (0x45, 0x58), (0x68, 0x64), (0x73, 0x76)] {
            assert_eq!(scan(usage), Some(s), "{usage:02x}");
        }
        assert_eq!((scan(0), scan(0x66), scan(0xf0), scan(0xfb)), (None, None, None, None));
    }

    /// What Windows itself says about these places: the same key whatever the layout.
    #[test]
    fn places_agree_with_windows() {
        for (usage, vk) in [(0x29, 0x1b), (0x2c, 0x20), (0x3a, 0x70), (0x49, 0x2d), (0x4c, 0x2e), (0x4f, 0x27), (0x52, 0x26), (0x68, 0x7c), (0x73, 0x87), (0xe0, 0xa2), (0xe5, 0xa1), (0xe7, 0x5c), (0x65, 0x5d)] {
            let s = scan(usage).unwrap() as u32;
            assert_eq!(unsafe { MapVirtualKeyW(if s & 0x100 != 0 { 0xe000 | s & 0xff } else { s }, MAPVK_VSC_TO_VK_EX) }, vk, "{usage:02x}");
        }
        for (name, s) in MEDIA {
            assert!((0xad..=0xb3).contains(&unsafe { MapVirtualKeyW(0xe000 | s as u32 & 0xff, MAPVK_VSC_TO_VK_EX) }), "{name}");
        }
    }

    #[test]
    fn what_windows_keeps_is_refused() {
        let why = |k: &[u8]| Do::Keys(k.to_vec()).check();
        for ok in [&[][..], &[0x05], &[0xe0], &[0xe0, 0x06], &[0xe3, 0xe1, 0x16], &[0xe0, 0xe1, 0x29], &[0xe0, 0x4c]] {
            assert_eq!(why(ok), Ok(()), "{ok:02x?}");
        }
        for bad in [&[0xe3, 0x0f][..], &[0xe7, 0x0f], &[0xe0, 0xe2, 0x4c], &[0xe4, 0xe2, 0x4c], &[0xe6], &[0xe6, 0x14], &[0x04, 0x05], &[0xe0, 0xe0], &[0xf0], &[0]] {
            assert!(why(bad).is_err(), "{bad:02x?}");
        }
        assert!(check_key(0x04).is_ok());
        for k in [0xe6, 0xf0, 0xfb, 0] {
            assert!(check_key(k).is_err(), "{k:02x}");
        }
        assert!(Do::Media("next".into()).check().is_ok() && Do::Media("x".into()).check().is_err());
        assert!(Do::Action("micMute".into()).check().is_ok() && Do::Action("format".into()).check().is_err());
        assert!(Do::Open("calc.exe".into()).check().is_err(), "a full path");
        assert!(Do::Open(std::env::current_exe().unwrap().to_string_lossy().into()).check().is_ok());
        assert!(Do::Open(r"C:\gone\gone.exe".into()).check().unwrap_err().contains("there is no"));
        assert!(open(r"C:\gone\gone.exe").unwrap_err().contains("not there any more"));
    }

    #[test]
    fn the_hook_takes_keys_and_not_typed_text() {
        KEYS.with_borrow_mut(|k| *k = Keys { table: table_of(&[(0x07, keys(&[0x05])), (0xe5, keys(&[0x05]))]), ..Default::default() });
        let swallowed = |vk: u32, scan: u32, flags: u32| {
            let k = KBDLLHOOKSTRUCT { vkCode: vk, scanCode: scan, flags: KBDLLHOOKSTRUCT_FLAGS(flags), time: 0, dwExtraInfo: 0 };
            on_key(HC_ACTION as i32, WPARAM(0), LPARAM(&k as *const _ as isize)) == LRESULT(1)
        };
        let (up, extended) = (LLKHF_UP.0, LLKHF_EXTENDED.0);
        assert!(swallowed(0x44, 0x20, 0) && swallowed(0x44, 0x20, up), "D has a remap");
        assert!(!swallowed(VK_PACKET.0 as u32, 0x20, 0) && !swallowed(VK_PACKET.0 as u32, 0x20, up), "a space that a program types is not D");
        assert!(swallowed(0xa1, 0x36, extended) && swallowed(0xa1, 0x36, extended | up), "the right Shift, as the hook gets it");
        KEYS.take();
    }

    #[test]
    fn one_press_is_one_press_of_the_other_key() {
        let mut k = Keys { table: table_of(&[(0x04, keys(&[0x05])), (0x06, keys(&[]))]), ..Default::default() };
        let (a, b) = (0x1e, 0x30);
        let sent = Mutex::new(Vec::new());
        let mut down = Vec::new();
        let mut press = |code, up| {
            let job = k.key(code, up, |_| false);
            let ours = job.is_some();
            if let Some(j) = job {
                work(j, &mut down, |c, up| { crate::lock(&sent).push((c, up)); true }, |_| panic!("only keys"));
            }
            ours
        };
        assert!(press(a, false) && press(a, true), "A is swallowed");
        assert_eq!(std::mem::take(&mut *crate::lock(&sent)), [(b, false), (b, true)]);
        assert!(press(a, false) && press(a, false) && press(a, true));
        assert_eq!(std::mem::take(&mut *crate::lock(&sent)), [(b, false), (b, false), (b, true)], "a held key repeats");
        assert!(press(0x2e, false) && press(0x2e, true) && crate::lock(&sent).is_empty(), "mapped to nothing");
        assert!(!press(b, false) && !press(b, true), "B stays B");
    }

    #[test]
    fn a_combination_goes_up_in_reverse_and_a_shared_key_stays() {
        let (mut down, sent) = (Vec::new(), Mutex::new(Vec::new()));
        let mut go = |j, ok: bool| {
            work(j, &mut down, |c, up| { crate::lock(&sent).push((c, up)); ok }, |_| {});
            (down.clone(), std::mem::take(&mut *crate::lock(&sent)))
        };
        let (copy, ctrl) = (keys(&[0xe0, 0x06]), keys(&[0xe0]));
        assert_eq!(go(Job::Down(copy.clone()), true).1, [(0x1d, false), (0x2e, false)]);
        assert_eq!(go(Job::Repeat(copy.clone()), true).1, [(0x2e, false)], "only the last key repeats");
        go(Job::Down(ctrl.clone()), true);
        assert_eq!(go(Job::Up(copy), true).1, [(0x2e, true)], "another key still holds Ctrl");
        assert_eq!(go(Job::Up(ctrl), false).0, [0x1d], "Windows did not take it: try again later");
        assert_eq!(go(Job::AllUp, true), (vec![], vec![(0x1d, true)]));
    }

    #[test]
    fn hotkeys_keep_working_on_remapped_keys() {
        let mut k = Keys { table: table_of(&[(0x10, keys(&[0x05]))]), ..Default::default() };
        assert_eq!(k.key(0x32, false, |_| true), None, "M with Ctrl+Alt held");
        assert_eq!(k.key(0x32, true, |_| false), None, "and its release");
        assert!(k.key(0x32, false, |_| false).is_some());
    }

    /// 1,000 presses of three keys while the profile changes at any moment, held keys included.
    #[test]
    fn no_key_is_stuck_after_profile_switches() {
        let tables = [table_of(&[(0x04, keys(&[0x05])), (0x05, keys(&[0x04]))]), table_of(&[(0x04, keys(&[0xe0, 0x06])), (0x07, keys(&[0x05]))]), table_of(&[]), table_of(&[(0x04, keys(&[]))])];
        let (mut k, mut down, mut seed) = (Keys::default(), Vec::new(), 7);
        // What a game sees: how often each key is down.
        let seen: Mutex<BTreeMap<u16, i32>> = Mutex::default();
        let see = |c: u16, up: bool| {
            let mut s = crate::lock(&seen);
            let n = s.entry(c).or_insert(0);
            *n = !up as i32;
            true
        };
        let mut pressed = [false; 3];
        let mut presses = 0;
        while presses < 1000 || pressed.contains(&true) {
            if random(&mut seed) % 3 == 0 {
                k.table = tables[random(&mut seed) % 4].clone();
            }
            let i = random(&mut seed) % 3;
            if !pressed[i] && presses >= 1000 {
                continue;
            }
            let (code, up) = ([0x1e, 0x30, 0x20][i], pressed[i]);
            pressed[i] = !up;
            presses += !up as i32;
            match k.key(code, up, |_| false) {
                Some(j) => work(j, &mut down, see, |_| {}),
                None => drop(see(code, up)),
            }
        }
        assert!(down.is_empty() && !k.holds());
        assert!(crate::lock(&seen).values().all(|n| *n == 0), "{seen:?}");
    }

    #[test]
    fn the_table_follows_the_profile_in_use() {
        use crate::config::{Config, GearConfig, GearProfile};
        let p = |name: &str, apps: &[&str], to: u8| GearProfile { name: name.into(), apps: apps.iter().map(|a| a.to_string()).collect(), remap: [(0x04, Do::Keys(vec![to])), (0xe6, Do::Keys(vec![to]))].into(), ..Default::default() };
        let mut c = Config::default();
        c.gear.insert("K".into(), GearConfig { active: "Work".into(), profiles: vec![p("Work", &[], 5), p("FPS", &["game.exe"], 6)] });
        let there = ["K".to_string()];
        let of = |c: &Config, there: &[String], front: &str| table(c, there, front).keys.into_iter().map(|(k, d)| (k, d.scans().unwrap())).collect::<Vec<_>>();
        assert_eq!(of(&c, &there, ""), [(0x1e, vec![0x30])], "and not AltGr, should it be in the file");
        assert_eq!(of(&c, &there, "game.exe"), [(0x1e, vec![0x2e])]);
        assert_eq!(of(&c, &[], ""), [], "the keyboard is not there");
        assert_eq!(table(&c, &there, "").hotkeys.len(), 6);
        c.remaps_on = false;
        assert!(table(&c, &there, "") == Table { paused: true, ..Default::default() });
    }

    #[test]
    fn saved_as_the_api_shows_it() {
        for (d, text) in [(Do::Keys(vec![224, 6]), r#"{"keys":[224,6]}"#), (Do::Media("next".into()), r#"{"media":"next"}"#), (Do::Action("micMute".into()), r#"{"action":"micMute"}"#)] {
            assert_eq!(serde_json::to_string(&d).unwrap(), text);
            assert_eq!(serde_json::from_str::<Do>(text).unwrap(), d);
        }
    }

    #[test]
    fn knows_who_is_above_us() {
        let of = |exe: &str| crate::audio::process_pids(exe).into_iter().map(above_us).collect::<Vec<_>>();
        assert!(!above_us(std::process::id()));
        assert!(of("explorer.exe").iter().all(|a| !a));
        assert!(of("winlogon.exe").iter().all(|a| *a));
        assert!(!above_us(0xffff_fff0), "no such process");
    }

    #[test]
    fn settings_from_0_9_still_load() {
        let old = r#"{"gear": {"K": {"active": "FPS", "profiles": [{"name": "FPS", "apps": ["game.exe"]}]}}, "hotkeys": {"micMute": "Ctrl+Alt+M"}}"#;
        let c: crate::config::Config = serde_json::from_str(old).unwrap();
        assert!(c.gear["K"].profiles[0].remap.is_empty() && c.key_actions.is_empty() && c.remaps_on);
        assert!(table(&c, &["K".into()], "").keys.is_empty(), "no remap, no hook");
    }

    // ---- On the real keyboard input, by hand: cargo test live_ -- --ignored --nocapture --test-threads 1
    // Only F13-F24, sent by the test, into a window of its own in another process. It waits until nobody has
    // touched the PC for 30 s and stops when someone does.

    const TEST: usize = 0x7465_7374;

    /// How long the hook took, each time.
    static TOOK: Mutex<Vec<Duration>> = Mutex::new(Vec::new());
    pub struct Timed(pub Instant);
    impl Drop for Timed {
        fn drop(&mut self) {
            crate::lock(&TOOK).push(self.0.elapsed());
        }
    }

    fn press(usage: u8, up: bool) {
        let flags = KEYEVENTF_SCANCODE | if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) };
        let ki = KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: scan(usage).unwrap(), dwFlags: flags, time: 0, dwExtraInfo: TEST };
        unsafe { SendInput(&[INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } }], size_of::<INPUT>() as i32) };
    }

    fn wait(ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }

    /// The "game": a window in another process that prints every key Raw Input gives it.
    #[test]
    #[ignore]
    fn child_game() {
        if std::env::var_os("REMAP_CHILD").is_none() {
            return;
        }
        use windows::Win32::UI::Input::*;
        extern "system" fn wnd(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            if m == WM_INPUT {
                let mut raw = RAWINPUT::default();
                let mut size = size_of::<RAWINPUT>() as u32;
                unsafe { GetRawInputData(HRAWINPUT(l.0 as _), RID_INPUT, Some(&mut raw as *mut _ as _), &mut size, size_of::<RAWINPUTHEADER>() as u32) };
                let k = unsafe { raw.data.keyboard };
                if !raw.header.hDevice.is_invalid() { println!("RAW someone") } else { println!("RAW {} {}", k.VKey, k.Flags & 1) }
            }
            unsafe { DefWindowProcW(h, m, w, l) }
        }
        unsafe {
            let hi = GetModuleHandleW(None).unwrap();
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wnd), hInstance: hi.into(), lpszClassName: w!("remap-test"), ..Default::default() });
            let h = CreateWindowExW(WS_EX_TOPMOST, w!("remap-test"), w!("open-sonar key test"), WS_POPUP | WS_CAPTION | WS_VISIBLE, 40, 40, 320, 60, None, None, hi, None).unwrap();
            RegisterRawInputDevices(&[RAWINPUTDEVICE { usUsagePage: 1, usUsage: 6, dwFlags: RIDEV_INPUTSINK, hwndTarget: h }], size_of::<RAWINPUTDEVICE>() as u32).unwrap();
            // F22 as a hotkey lets this process come to the front.
            RegisterHotKey(h, 1, HOT_KEY_MODIFIERS(0), 0x85).unwrap();
            println!("\nRAW ready");
            SetTimer(h, 1, 90_000, None);
            let mut m = MSG::default();
            while GetMessageW(&mut m, None, 0, 0).as_bool() && !(m.message == WM_TIMER && m.hwnd == h) {
                if m.message == WM_HOTKEY {
                    let _ = SetForegroundWindow(h);
                    println!("RAW front {}", (GetForegroundWindow() == h) as u8);
                }
                DispatchMessageW(&m);
            }
        }
    }

    /// Holds F14 down for a pressed F13, until it is killed.
    #[test]
    #[ignore]
    fn child_holder() {
        if std::env::var_os("REMAP_CHILD").is_none() {
            return;
        }
        set_table(table_of(&[(0x68, keys(&[0x69]))]));
        wait(200);
        println!("\nRAW ready");
        wait(20_000);
    }

    struct Child(std::process::Child, std::sync::mpsc::Receiver<String>);
    impl Child {
        fn start(test: &str) -> Self {
            use std::io::BufRead;
            let mut c = std::process::Command::new(std::env::current_exe().unwrap())
                .args([&format!("remap::tests::{test}"), "--exact", "--ignored", "--nocapture"])
                .env("REMAP_CHILD", "1")
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let (tx, rx) = channel();
            let out = std::io::BufReader::new(c.stdout.take().unwrap());
            std::thread::spawn(move || out.lines().map_while(Result::ok).filter_map(|l| l.strip_prefix("RAW ").map(String::from)).for_each(|l| drop(tx.send(l))));
            let me = Child(c, rx);
            assert_eq!(me.1.recv_timeout(Duration::from_secs(10)).as_deref(), Ok("ready"));
            me
        }

        /// What came since the last time: (virtual key, up).
        fn seen(&self) -> Vec<(u16, bool)> {
            wait(150);
            self.1.try_iter().map(|l| {
                assert_ne!(l, "someone", "someone is typing: stopped");
                let (k, up) = l.split_once(' ').unwrap();
                (k.parse().unwrap(), up == "1")
            }).collect()
        }
    }
    impl Drop for Child {
        fn drop(&mut self) {
            let _ = self.0.kill();
            stop();
        }
    }

    #[test]
    #[ignore]
    fn live_remap() {
        crate::config::tests::sandbox();
        let idle = || unsafe {
            let mut i = LASTINPUTINFO { cbSize: 8, dwTime: 0 };
            let _ = GetLastInputInfo(&mut i);
            windows::Win32::System::SystemInformation::GetTickCount().wrapping_sub(i.dwTime)
        };
        let end = Instant::now() + Duration::from_secs(600);
        while idle() < 30_000 {
            assert!(Instant::now() < end, "the PC is in use: not run");
            wait(500);
        }
        let was = unsafe { GetForegroundWindow() };
        let game = Child::start("child_game");
        press(0x71, false);
        press(0x71, true);
        assert_eq!(game.1.recv_timeout(Duration::from_secs(2)).as_deref(), Ok("front 1"));
        wait(100);
        game.1.try_iter().for_each(drop);
        let (f13, f14, f15) = (0x7c, 0x7d, 0x7e);

        // A key that is down before the hook comes in goes up as itself.
        press(0x68, false);
        set_table(table_of(&[(0x68, keys(&[0x69]))]));
        wait(200);
        press(0x68, true);
        assert_eq!(game.seen(), [(f13, false), (f13, true)]);

        press(0x68, false);
        press(0x68, true);
        assert_eq!(game.seen(), [(f14, false), (f14, true)], "one press, and no F13");

        // Sending thread and hook against the real thing, with the profile changing under held keys.
        let tables = [table_of(&[(0x68, keys(&[0x69]))]), table_of(&[(0x68, keys(&[0x6a])), (0x6b, keys(&[0x69]))]), table_of(&[]), table_of(&[(0x6b, keys(&[0x6c]))])];
        let mut seed = 3;
        crate::lock(&TOOK).clear();
        for i in 0..1000 {
            let k = [0x68, 0x6b][random(&mut seed) % 2];
            press(k, false);
            if i % 3 == 0 { set_table(tables[random(&mut seed) % 4].clone()); }
            wait(2);
            press(k, true);
            wait(1);
        }
        let seen = game.seen();
        let (mut downs, mut state) = (0, BTreeMap::new());
        for (k, up) in &seen {
            downs += !up as usize;
            state.insert(*k, !up);
        }
        println!("1000 presses with profile switches: the game saw {downs} down, {} up, left down: {:?}", seen.len() - downs, state.iter().filter(|s| *s.1).collect::<Vec<_>>());
        let mut took = std::mem::take(&mut *crate::lock(&TOOK));
        took.sort_unstable();
        println!("the hook answered {} times: half within {:?}, 99 of 100 within {:?}, slowest {:?}", took.len(), took[took.len() / 2], took[took.len() * 99 / 100], took[took.len() - 1]);
        assert!(took[took.len() * 99 / 100] < Duration::from_millis(1));
        assert!(downs == 1000 && seen.len() == 2000 && state.values().all(|d| !d));

        // Another profile while a key is held: the release belongs to the press.
        set_table(tables[0].clone());
        wait(50);
        press(0x68, false);
        wait(20);
        set_table(tables[2].clone());
        wait(100);
        press(0x68, true);
        assert_eq!(game.seen(), [(f14, false), (f14, true)]);
        wait(50);
        assert_eq!(HOOK.load(SeqCst), 0, "no remaps and nothing held: no hook");

        // Pause while a key is held.
        set_table(tables[0].clone());
        wait(50);
        press(0x68, false);
        wait(20);
        let t = Instant::now();
        set_table(Arc::new(Table { paused: true, ..Default::default() }));
        while is_down(VIRTUAL_KEY(f14)) && t.elapsed().as_secs() < 2 { wait(1) }
        println!("paused: the key was let go after {:?}", t.elapsed());
        press(0x68, true);
        assert_eq!(game.seen(), [(f14, false), (f14, true), (f13, true)]);

        // The hook is gone, as after some sleeps: it comes back by itself.
        set_table(tables[1].clone());
        wait(100);
        let _ = unsafe { UnhookWindowsHookEx(HHOOK(HOOK.load(SeqCst) as _)) };
        press(0x68, false);
        press(0x68, true);
        assert_eq!(game.seen(), [(f13, false), (f13, true)], "without the hook");
        let t = Instant::now();
        loop {
            wait(250);
            press(0x68, false);
            press(0x68, true);
            if game.seen() == [(f15, false), (f15, true)] { break }
            assert!(t.elapsed().as_secs() < 8);
        }
        println!("a lost hook was back after {:?}", t.elapsed());

        // Quit with a key held.
        press(0x68, false);
        wait(20);
        let t = Instant::now();
        stop();
        println!("quit: {:?}, still down: {}", t.elapsed(), is_down(VIRTUAL_KEY(f15)));
        press(0x68, true);
        assert_eq!(game.seen(), [(f15, false), (f15, true), (f13, true)]);

        // Killed with a key held: what the watchdog does.
        let mut holder = Child::start("child_holder");
        press(0x68, false);
        wait(50);
        let held = is_down(VIRTUAL_KEY(f14));
        holder.0.kill().unwrap();
        holder.0.wait().unwrap();
        let mut c = crate::config::Config::default();
        c.gear.insert("K".into(), Default::default());
        c.gear.get_mut("K").unwrap().active_mut().remap.insert(0x68, Do::Keys(vec![0x69]));
        let file = crate::config::dir("APPDATA").join("config.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, serde_json::to_string(&c).unwrap()).unwrap();
        let (stuck, t) = (is_down(VIRTUAL_KEY(f14)), Instant::now());
        release_after_crash();
        println!("killed: held {held}, left down {stuck}, after the watchdog's turn {} ({:?})", is_down(VIRTUAL_KEY(f14)), t.elapsed());
        press(0x68, true);
        assert!(held && stuck && !is_down(VIRTUAL_KEY(f14)));
        assert_eq!(game.seen(), [(f14, false), (f14, true), (f13, true)]);
        let _ = unsafe { SetForegroundWindow(was) };
    }
}

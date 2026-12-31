//! The keyboard's small screen (128 x 40, black and white): a picture or GIF, or live information.
//! Set per keyboard profile. The screen is given back when it is switched off or open-sonar quits.

use crate::config::{SCREEN_BYTES, Screen, ScreenFont, ScreenItem, ScreenMode};
use crate::gear::Gear;
use crate::screen_info::{self, Info};
use crate::engine::{Shared, State};
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{COLORREF, SIZE};
use windows::Win32::Graphics::Gdi::*;
use windows_core::w;

const W: usize = 128;
const H: usize = 40;
/// Row by row from the top, 16 bytes per row, bit 7 = the left pixel.
type Frame = Vec<u8>;

/// A screen open-sonar is drawing on.
struct Panel {
    link: crate::gear::ScreenLink,
    shown: Frame,
}

/// Keyboard name -> its screen, while open-sonar draws on it.
static PANELS: Mutex<Option<HashMap<String, Panel>>> = Mutex::new(None);
static STOPPED: AtomicBool = AtomicBool::new(false);

/// A key was pressed: the pet moves now, not at the next look.
static KEY: (Mutex<bool>, std::sync::Condvar) = (Mutex::new(false), std::sync::Condvar::new());

pub fn wake() {
    *crate::lock(&KEY.0) = true;
    KEY.1.notify_one();
}

/// What the keyboard shows now, as hex; None while the screen is the keyboard's own.
pub fn now(name: &str) -> Option<String> {
    crate::lock(&PANELS).as_ref()?.get(name).map(|p| p.shown.iter().map(|b| format!("{b:02x}")).collect())
}

/// Before exiting: give every screen back.
pub fn stop() {
    STOPPED.store(true, SeqCst);
    for (name, p) in crate::lock(&PANELS).take().unwrap_or_default() {
        if p.link.give_back().is_err() {
            log!("screen: {name}: could not give the screen back");
        }
    }
}

pub fn run(state: State) {
    loop {
        let st = state.clone();
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| watch(&st))).is_err() {
            log!("screen: panicked, starting over");
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

fn watch(state: &State) {
    let start = Instant::now();
    let (mut last, mut gg, mut gg_checked) = (Instant::now(), true, None::<Instant>);
    let (mut popup, mut names) = (Popup::default(), Names::default());
    let mut failed: HashMap<String, Instant> = HashMap::new();
    let mut wave = vec![0u8; WAVE];
    let mut typing = Typing::default();
    // The text beside the pet as last drawn: the same one for up to a minute.
    let mut beside: Option<(Vec<Part>, ScreenFont, Frame)> = None;
    let (mut audio, mut heard) = (None, Instant::now());
    loop {
        if gg_checked.is_none_or(|t| t.elapsed().as_secs() >= 1) {
            (gg, gg_checked) = (crate::headset::gg_running(), Some(Instant::now()));
        }
        let slept = last.elapsed().as_secs() >= 20; // the keyboard may have restarted
        last = Instant::now();
        let gear = crate::lock(&crate::gear::GEAR).clone();
        let front = crate::gear::front();
        let mut pause = 250;
        {
            let mut lock = crate::lock(&PANELS);
            if STOPPED.load(SeqCst) {
                return;
            }
            let panels = lock.get_or_insert_with(HashMap::new);
            if gg || slept {
                panels.clear(); // GG draws on it itself
            }
            panels.retain(|name, p| gear.iter().any(|g| &g.name == name && crate::gear::screen_id(g) == Some(p.link.pid)));
            // Settings and texts first, so the state is not locked while a keyboard is written to.
            let wanted: Vec<_> = {
                let st = crate::lock(state);
                popup.look(&st);
                let info = screen_info::get();
                typing.look(crate::keys::pressed(), Instant::now());
                gear.iter()
                    .filter(|g| !gg && crate::gear::screen_id(g).is_some())
                    .map(|g| {
                        let c = st.config.gear.get(&g.name);
                        let p = c.map(|c| c.in_use(&front));
                        // Of an animation only the picture that is due now: the others can be a lot of text.
                        let due = p.filter(|p| p.screen.mode == ScreenMode::Picture).and_then(|p| {
                            let f = &p.screen.frames;
                            if f.len() > 1 {
                                pause = pause.min(p.screen.delay_ms as u64);
                            }
                            f.get(start.elapsed().as_millis() as usize / p.screen.delay_ms.max(1) as usize % f.len().max(1)).and_then(|f| crate::config::parse_frame(f))
                        });
                        let s = p.map(|p| p.screen.without_frames()).unwrap_or_default();
                        let due = match st.config.pets.iter().find(|x| s.mode == ScreenMode::Pet && x.name == s.pet) {
                            Some(pet) => {
                                pause = pause.min(250);
                                typing.picture(pet, start.elapsed().as_millis() as usize).and_then(|f| crate::config::parse_frame(f))
                            }
                            None => due,
                        };
                        if let Some(name) = names.look(&g.name, p.map_or("", |p| &p.name)).filter(|_| st.config.show_profile_name) {
                            return (g, s, name_parts(name, c.and_then(|c| c.profiles.iter().position(|p| p.name == name).filter(|&i| i < 5 && c.profiles.len() > 1))), due, true);
                        }
                        let parts = if s.mode == ScreenMode::Pet && s.pet_info {
                            let text = if typing.now() { typing.wpm().to_string() } else { clock() };
                            let mut parts = vec![Part::Side { text, y: if typing.now() { 2 } else { 6 }, h: if typing.now() { 24 } else { 28 } }];
                            if typing.now() {
                                parts.push(Part::Side { text: "wpm".into(), y: 25, h: 13 });
                            }
                            parts
                        } else if s.mode == ScreenMode::Live { live(&s, &st, g, p.map_or("", |p| &p.name), &popup, &info, start.elapsed().as_secs()) } else { Vec::new() };
                        (g, s, parts, due, false)
                    })
                    .collect()
            };
            for (g, s, mut parts, due, flash) in wanted {
                if let Some(Part::Wave(bars)) = parts.first_mut() {
                    if heard.elapsed().as_millis() as u64 >= WAVE_MS - 20 {
                        heard = Instant::now();
                        wave.remove(0);
                        wave.push(loudness(&mut audio));
                    }
                    bars.clone_from(&wave);
                    pause = pause.min(WAVE_MS);
                }
                let frame = match s.mode {
                    _ if flash => Some(draw(&parts, s.font, 0).0),
                    ScreenMode::Off => None,
                    _ if s.idle_mins > 0 && idle_secs() >= s.idle_mins as u32 * 60 => Some(vec![0; SCREEN_BYTES]),
                    ScreenMode::Picture => due,
                    ScreenMode::Pet => due.map(|mut f| {
                        if s.pet_info {
                            if beside.as_ref().is_none_or(|b| b.0 != parts || b.1 != s.font) {
                                let frame = draw(&parts, s.font, 0).0;
                                beside = Some((std::mem::take(&mut parts), s.font, frame));
                            }
                            let text = &beside.as_ref().expect("just drawn").2;
                            // The figure is in the middle: a quarter of the screen to the left, and the text beside it.
                            for (row, text) in f.chunks_mut(W / 8).zip(text.chunks(W / 8)) {
                                row.copy_within(W / 32.., 0);
                                row[W / 8 - W / 32..].fill(0);
                                row.iter_mut().zip(text).for_each(|(a, b)| *a |= b);
                            }
                        }
                        nudge(&mut f, start.elapsed().as_secs() / 60);
                        f
                    }),
                    ScreenMode::Live => {
                        let (mut frame, moving) = draw(&parts, s.font, start.elapsed().as_millis() as usize / SCROLL_MS * 4);
                        if moving {
                            pause = pause.min(SCROLL_MS as u64);
                        }
                        nudge(&mut frame, start.elapsed().as_secs() / 60);
                        if s.invert {
                            frame.iter_mut().for_each(|b| *b = !*b);
                        }
                        Some(frame)
                    }
                };
                let Some(frame) = frame else {
                    if let Some(p) = panels.remove(&g.name) {
                        let _ = p.link.give_back();
                    }
                    continue;
                };
                // The keyboard may draw its own notice when its profile changes: the name is sent again over it.
                if (!flash && panels.get(&g.name).is_some_and(|p| p.shown == frame)) || failed.get(&g.name).is_some_and(|t| t.elapsed().as_secs() < 5) {
                    continue;
                }
                let link = panels.remove(&g.name).map(|p| p.link).or_else(|| crate::gear::open_screen(g));
                match link.filter(|l| l.show(&frame).is_ok()) {
                    Some(link) => {
                        failed.remove(&g.name);
                        panels.insert(g.name.clone(), Panel { link, shown: frame });
                    }
                    None => {
                        if failed.insert(g.name.clone(), Instant::now()).is_none() {
                            log!("screen: {}: could not show the picture, trying again", g.name);
                        }
                    }
                }
            }
        }
        let (key, wait) = (crate::lock(&KEY.0), Duration::from_millis(pause));
        *KEY.1.wait_timeout_while(key, wait, |k| !*k).unwrap_or_else(std::sync::PoisonError::into_inner).0 = false;
        // At most about 30 pictures a second, however fast someone types.
        if let Some(rest) = Duration::from_millis(30).checked_sub(last.elapsed()) {
            std::thread::sleep(rest);
        }
    }
}

/// How much is being typed: numbers of keys only.
#[derive(Default)]
struct Typing {
    count: u32,
    last: Option<Instant>,
    /// When keys were pressed in the last ten seconds, and how many.
    recent: std::collections::VecDeque<(Instant, u32)>,
}

impl Typing {
    fn look(&mut self, count: u32, now: Instant) {
        if self.last.is_some_and(|l| now.duration_since(l).as_secs() >= 4) {
            self.recent.clear(); // a pause: the speed is that of what comes next
        }
        if count != self.count {
            self.recent.push_back((now, count.wrapping_sub(self.count)));
            (self.count, self.last) = (count, Some(now));
        }
        while self.recent.front().is_some_and(|r| now.duration_since(r.0).as_secs() >= 10) {
            self.recent.pop_front();
        }
    }

    fn now(&self) -> bool {
        self.last.is_some_and(|l| l.elapsed().as_millis() < 1500)
    }

    /// Words (five keys) per minute.
    fn wpm(&self) -> u32 {
        let (Some(first), Some(last)) = (self.recent.front(), self.recent.back()) else { return 0 };
        let keys: u32 = self.recent.iter().map(|r| r.1).sum();
        (keys as f32 / 5.0 * 60.0 / last.0.duration_since(first.0).as_secs_f32().max(2.0)) as u32
    }

    fn picture<'a>(&self, pet: &'a crate::config::Pet, ms: usize) -> Option<&'a String> {
        let asleep = self.last.is_none_or(|l| l.elapsed().as_secs() >= 60);
        let (list, i) = match (self.now(), asleep) {
            (true, _) if !pet.typing.is_empty() => (&pet.typing, self.count as usize),
            (_, true) if !pet.sleep.is_empty() => (&pet.sleep, ms / 800),
            _ => (&pet.idle, ms / 400),
        };
        list.get(i % list.len().max(1))
    }
}

/// The last volume change, shown for two seconds.
#[derive(Default)]
struct Popup {
    before: Vec<(String, u8, bool)>,
    change: Option<(usize, Instant)>,
}

impl Popup {
    fn look(&mut self, st: &Shared) {
        let c = &st.config;
        let percent = |v: f32| (v * 100.0).round() as u8;
        let mut now = vec![("Master".to_string(), percent(c.master.volume), c.master.muted)];
        now.extend(c.channels.iter().map(|(id, x)| (crate::config::label(id).to_string(), percent(x.volume), x.muted)));
        if self.before.len() == now.len()
            && let Some(i) = (0..now.len()).find(|&i| now[i] != self.before[i])
        {
            self.change = Some((i, Instant::now()));
        }
        self.before = now;
    }

    fn text(&self) -> Option<(String, u8)> {
        let (i, _) = self.change.filter(|(_, t)| t.elapsed().as_secs() < 2)?;
        let (name, percent, muted) = self.before.get(i)?;
        Some(if *muted { (format!("{name} muted"), 0) } else { (format!("{name} {percent}%"), *percent) })
    }
}

/// Each keyboard's profile, to show the name of a new one for two seconds.
#[derive(Default)]
struct Names(HashMap<String, (String, Option<Instant>)>);

impl Names {
    /// The profile's name while it is new. The one a keyboard starts with is not.
    fn look<'a>(&mut self, keyboard: &str, profile: &'a str) -> Option<&'a str> {
        let seen = self.0.entry(keyboard.to_string()).or_insert_with(|| (profile.to_string(), None));
        if seen.0 != profile {
            *seen = (profile.to_string(), Some(Instant::now()));
        }
        seen.1.is_some_and(|t| t.elapsed().as_millis() < 2000).then_some(profile)
    }
}

/// A profile's name, large, under a small title; `slot` = its number on the keyboard (0 = C1).
fn name_parts(name: &str, slot: Option<usize>) -> Vec<Part> {
    let title = slot.map_or("Profile".to_string(), |i| format!("Profile C{}", i + 1));
    vec![Part::Line { text: title, y: 0, h: 12, scroll: false }, Part::Line { text: name.to_string(), y: 12, h: 28, scroll: false }]
}

/// Step time of text that is too long and moves.
const SCROLL_MS: usize = 150;

#[derive(Debug, PartialEq)]
enum Part {
    /// Centered text in rows `y..y + h`, as large as fits; `scroll`: at full size, moving if too long.
    Line { text: String, y: usize, h: usize, scroll: bool },
    /// Like Line, but in the right half.
    Side { text: String, y: usize, h: usize },
    /// A bar with a label before it and the number behind it.
    Meter { label: &'static str, y: usize, percent: u8 },
    /// An outlined bar.
    Bar { y: usize, h: usize, percent: u8 },
    /// How loud it was, the newest on the right.
    Wave(Vec<u8>),
}

/// Bars in the wave, 4 pixels each.
const WAVE: usize = W / 4;
/// Time per bar.
const WAVE_MS: u64 = 100;

/// `lines` one under the other, filling the first `height` rows.
fn stack(lines: Vec<String>, height: usize) -> Vec<Part> {
    let h = height / lines.len().max(1);
    lines.into_iter().enumerate().map(|(i, text)| Part::Line { text, y: i * h, h, scroll: false }).collect()
}

/// What the screen shows `secs` after the start: a volume change, else one of the pages.
fn live(s: &Screen, st: &Shared, g: &Gear, profile: &str, popup: &Popup, info: &Info, secs: u64) -> Vec<Part> {
    if s.volume
        && let Some((text, percent)) = popup.text()
    {
        let mut p = stack(vec![text], 28);
        p.push(Part::Bar { y: 30, h: 8, percent });
        return p;
    }
    if s.items.contains(&ScreenItem::Media) {
        screen_info::need_media();
    }
    if s.items.contains(&ScreenItem::Pc) {
        screen_info::need_pc();
    }
    let mut pages = pages(s, st, g, profile, info);
    let i = (secs / s.page_secs.max(1) as u64) as usize % pages.len();
    pages.swap_remove(i)
}

/// All pages; what is unknown now (headset off, nothing playing) is left out. At least one.
fn pages(s: &Screen, st: &Shared, g: &Gear, profile: &str, info: &Info) -> Vec<Vec<Part>> {
    let mut pages = Vec::new();
    let mut small: Vec<String> = Vec::new();
    let battery = |what: &str, percent: u8, charging: bool| format!("{what} {percent}%{}", if charging { " +" } else { "" });
    for item in &s.items {
        let line = match item {
            ScreenItem::Clock => Some(clock()),
            ScreenItem::Date => Some(date()),
            ScreenItem::Headset => st.headset.as_ref().filter(|h| h.connected).map(|h| battery("Headset", h.battery, h.charging)),
            ScreenItem::Keyboard => g.battery.map(|b| battery("Keyboard", b, g.charging)),
            ScreenItem::Profile => Some(profile.to_string()),
            ScreenItem::Mic => {
                let muted = st.config.channels["mic"].muted || st.headset.as_ref().is_some_and(|h| h.connected && h.mic_muted);
                Some(if muted { "Mic muted" } else { "Mic on" }.to_string())
            }
            ScreenItem::Text => Some(s.text.clone()).filter(|t| !t.trim().is_empty()),
            ScreenItem::Media | ScreenItem::Pc | ScreenItem::ChatMix | ScreenItem::Wave => {
                let page = match item {
                    ScreenItem::Media => info.media.as_ref().map(media_page),
                    ScreenItem::Pc => info.pc.as_ref().map(pc_page),
                    ScreenItem::ChatMix => st.headset.as_ref().filter(|h| h.connected).map(|h| meters(vec![("Game", h.game), ("Chat", h.chat)])),
                    _ => Some(vec![Part::Wave(Vec::new())]),
                };
                if let Some(page) = page {
                    if !small.is_empty() {
                        pages.push(stack(std::mem::take(&mut small), H)); // keep the order
                    }
                    pages.push(page);
                }
                None
            }
        };
        small.extend(line);
        if small.len() >= s.per_page as usize {
            pages.push(stack(std::mem::take(&mut small), H));
        }
    }
    if !small.is_empty() || pages.is_empty() {
        pages.push(stack(if small.is_empty() { vec![clock()] } else { small }, H));
    }
    pages
}

fn media_page(m: &screen_info::Media) -> Vec<Part> {
    let mut p = vec![Part::Line { text: m.title.clone(), y: 0, h: 18, scroll: true }, Part::Line { text: m.artist.clone(), y: 18, h: 13, scroll: false }];
    p.extend(m.percent().map(|percent| Part::Bar { y: 33, h: 6, percent }));
    p
}

fn pc_page(pc: &screen_info::Pc) -> Vec<Part> {
    let rows = [("CPU", Some(pc.cpu)), ("GPU", pc.gpu), ("RAM", Some(pc.ram))];
    meters(rows.into_iter().filter_map(|(label, v)| Some((label, v?))).collect())
}

fn meters(rows: Vec<(&'static str, u8)>) -> Vec<Part> {
    let h = H / rows.len();
    rows.into_iter().enumerate().map(|(i, (label, percent))| Part::Meter { label, y: i * h + (h - 13) / 2, percent }).collect()
}

/// The loudest sound playing now, 0-100, on the same scale as the page's meters.
fn loudness(audio: &mut Option<windows::Win32::Media::Audio::IMMDeviceEnumerator>) -> u8 {
    if audio.is_none() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        *audio = crate::audio::enumerator().ok();
    }
    let peaks = audio.as_ref().and_then(|e| crate::audio::session_peaks(e).ok()).unwrap_or_default();
    (peaks.iter().fold(0f32, |a, p| a.max(p.2)).sqrt() * 100.0).min(100.0) as u8
}

/// Move the picture by a pixel every minute, so that the same pixels are not always lit.
fn nudge(f: &mut Frame, minute: u64) {
    if minute % 2 == 1 {
        for row in f.chunks_mut(W / 8) {
            for i in (0..row.len()).rev() {
                row[i] = row[i] >> 1 | if i > 0 { row[i - 1] << 7 } else { 0 };
            }
        }
    }
    if minute % 4 >= 2 {
        f.rotate_right(W / 8);
        f[..W / 8].fill(0);
    }
}

/// Seconds since the last key press or mouse move.
fn idle_secs() -> u32 {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut i = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe { if GetLastInputInfo(&mut i).as_bool() { windows::Win32::System::SystemInformation::GetTickCount().wrapping_sub(i.dwTime) / 1000 } else { 0 } }
}

/// Like "Wed 30 Dec", in the language of Windows.
fn date() -> String {
    use windows::Win32::Globalization::{ENUM_DATE_FORMATS_FLAGS, GetDateFormatEx};
    let mut buf = [0u16; 32];
    let n = unsafe { GetDateFormatEx(None, ENUM_DATE_FORMATS_FLAGS(0), None, w!("ddd d MMM"), Some(&mut buf), None) };
    String::from_utf16_lossy(&buf[..(n as usize).saturating_sub(1)])
}

/// The time as Windows shows it, without seconds.
fn clock() -> String {
    use windows::Win32::Globalization::{GetTimeFormatEx, TIME_NOSECONDS};
    let mut buf = [0u16; 32];
    let n = unsafe { GetTimeFormatEx(None, TIME_NOSECONDS, None, None, Some(&mut buf)) };
    String::from_utf16_lossy(&buf[..(n as usize).saturating_sub(1)])
}

/// Draw the parts. `scrolled`: pixels that long titles have moved. True = something is moving.
fn draw(parts: &[Part], font: ScreenFont, scrolled: usize) -> (Frame, bool) {
    let mut out = vec![0u8; SCREEN_BYTES];
    let mut moving = false;
    let face = match font {
        ScreenFont::Clean => w!("Segoe UI"),
        ScreenFont::Tech => w!("Bahnschrift"),
        ScreenFont::Mono => w!("Consolas"),
    };
    unsafe {
        let dc = CreateCompatibleDC(None);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: W as i32, biHeight: -(H as i32), biPlanes: 1, biBitCount: 32, ..Default::default() },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        if let Ok(bitmap) = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            let old = SelectObject(dc, bitmap);
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0xffffff));
            // Text of at most `px` in `rows` from `y`; `at` gives x from its width, None = too wide.
            let text = |text: &str, px: i32, y: usize, rows: usize, at: &mut dyn FnMut(i32) -> Option<Vec<i32>>| {
                let text: Vec<u16> = text.encode_utf16().collect();
                for px in (8..=px.max(8)).rev() {
                    let font = CreateFontW(-px, 0, 0, 0, FW_SEMIBOLD.0 as i32, 0, 0, 0, DEFAULT_CHARSET.0 as u32, 0, 0, NONANTIALIASED_QUALITY.0 as u32, 0, face);
                    let old = SelectObject(dc, font);
                    let mut size = SIZE::default();
                    let _ = GetTextExtentPoint32W(dc, &text, &mut size);
                    let places = at(size.cx).or((px == 8).then(|| vec![0]));
                    for x in places.iter().flatten() {
                        let _ = TextOutW(dc, *x, y as i32 + (rows as i32 - size.cy) / 2, &text);
                    }
                    SelectObject(dc, old);
                    let _ = DeleteObject(font);
                    if places.is_some() {
                        break;
                    }
                }
            };
            let centered = |w: i32| (w <= W as i32).then(|| vec![(W as i32 - w) / 2]);
            for p in parts {
                match p {
                    Part::Line { text: t, y, h, scroll } => {
                        let px = *h as i32 * 4 / 5;
                        text(t, px, *y, *h, &mut |w| {
                            centered(w).or_else(|| {
                                scroll.then(|| {
                                    moving = true;
                                    let round = w + 30; // a gap, then the text again
                                    let x = -(scrolled as i32 % round);
                                    vec![x, x + round]
                                })
                            })
                        });
                    }
                    Part::Side { text: t, y, h } => text(t, *h as i32 * 4 / 5, *y, *h, &mut |w| (w <= 62).then(|| vec![65 + (62 - w) / 2])),
                    Part::Meter { label, y, percent } => {
                        text(label, 11, *y, 13, &mut |_| Some(vec![2]));
                        text(&format!("{percent}%"), 11, *y, 13, &mut |w| Some(vec![W as i32 - 2 - w]));
                    }
                    Part::Bar { .. } | Part::Wave(_) => {}
                }
            }
            let _ = GdiFlush();
            let pixels = std::slice::from_raw_parts(bits as *const u32, W * H);
            for (i, _) in pixels.iter().enumerate().filter(|(_, p)| **p & 0xff > 127) {
                out[i / 8] |= 0x80 >> (i % 8);
            }
            SelectObject(dc, old);
            let _ = DeleteObject(bitmap);
        }
        let _ = DeleteDC(dc);
    }
    for p in parts {
        if let Part::Wave(bars) = p {
            for (i, v) in bars.iter().enumerate().take(WAVE) {
                let half = *v as usize * (H / 2 - 1) / 100;
                for y in H / 2 - 1 - half..=H / 2 + half {
                    out[(y * W + i * 4) / 8] |= if i % 2 == 0 { 0xe0 } else { 0x0e }; // 3 pixels wide, 1 between
                }
            }
        }
        let (x0, w, y0, h, percent) = match *p {
            Part::Bar { y, h, percent } => (4, 120, y, h, percent),
            Part::Meter { y, percent, .. } => (34, 58, y + 3, 7, percent),
            Part::Line { .. } | Part::Side { .. } | Part::Wave(_) => continue,
        };
        for y in y0..y0 + h {
            for x in x0..x0 + w {
                if y == y0 || y == y0 + h - 1 || x == x0 || x == x0 + w - 1 || x < x0 + w * percent.min(100) as usize / 100 {
                    out[y * W / 8 + x / 8] |= 0x80 >> (x % 8);
                }
            }
        }
    }
    (out, moving)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lit(f: &[u8], rows: std::ops::Range<usize>) -> u32 {
        f[rows.start * W / 8..rows.end * W / 8].iter().map(|b| b.count_ones()).sum()
    }

    fn show(parts: &[Part]) -> Frame {
        draw(parts, ScreenFont::Clean, 0).0
    }

    fn lines(l: &[&str]) -> Vec<Part> {
        stack(l.iter().map(|s| s.to_string()).collect(), H)
    }

    #[test]
    fn text_fills_its_rows_and_long_text_stays_inside() {
        assert_eq!(lit(&show(&[]), 0..H), 0);
        assert!(lit(&show(&lines(&["10:42"])), 0..H) > 200);
        let two = show(&lines(&["10:42", "Headset 88%"]));
        assert!(lit(&two, 0..20) > 60 && lit(&two, 20..40) > 60);
        assert!(lit(&show(&lines(&["A profile with quite a long name here"])), 0..H) > 100);
        for font in [ScreenFont::Tech, ScreenFont::Mono] {
            assert!(lit(&draw(&lines(&["10:42"]), font, 0).0, 0..H) > 200);
        }
    }

    #[test]
    fn only_long_titles_move() {
        let title = |t: &str, at| draw(&[Part::Line { text: t.into(), y: 0, h: 18, scroll: true }], ScreenFont::Clean, at);
        assert!(!title("Short", 0).1);
        assert_eq!(title("Short", 0), title("Short", 40));
        let long = "A song title that is much too long for this little screen";
        assert!(title(long, 0).1 && title(long, 0) != title(long, 40));
    }

    #[test]
    fn bar_shows_the_volume() {
        let bar = |percent| lit(&show(&[Part::Bar { y: 30, h: 8, percent }]), 31..37);
        assert_eq!((bar(0), bar(100)), (12, 720));
        assert!(bar(50) > 350 && bar(50) < 370);
    }

    #[test]
    fn a_pet_types_along_and_falls_asleep() {
        let list = |c: &str| vec![format!("{c}0"), format!("{c}1")];
        let pet = crate::config::Pet { name: "Rex".into(), idle: list("i"), typing: list("t"), sleep: list("s") };
        let mut t = Typing::default();
        assert_eq!(t.picture(&pet, 0).unwrap(), "s0", "nobody typed yet");
        let now = Instant::now();
        for i in 0..=50 {
            t.look(i, now + Duration::from_millis(i as u64 * 100)); // ten keys a second
        }
        assert_eq!((t.wpm() / 10, t.picture(&pet, 0).unwrap().as_str()), (12, "t0"));
        t.look(51, now + Duration::from_millis(5100));
        assert_eq!(t.picture(&pet, 0).unwrap(), "t1", "the next picture with every key");
        t.last = now.checked_sub(Duration::from_secs(5));
        assert_eq!(t.picture(&pet, 400).unwrap(), "i1");
        t.look(52, now + Duration::from_secs(20));
        assert_eq!(t.recent.len(), 1, "a new start after a pause");
        assert!(lit(&show(&[Part::Side { text: "120".into(), y: 2, h: 24 }]), 2..26) > 60);
        assert!(show(&[Part::Side { text: "10:42 AM".into(), y: 6, h: 28 }]).chunks(16).all(|r| r[..8].iter().all(|b| *b == 0)), "only in the right half");
    }

    #[test]
    fn a_new_profile_shows_its_name_for_a_moment() {
        let mut n = Names::default();
        assert_eq!(n.look("K", "Default"), None, "nothing at the start");
        assert_eq!(n.look("K", "FPS"), Some("FPS"));
        assert_eq!(n.look("K", "FPS"), Some("FPS"), "stays for two seconds");
        assert_eq!(n.look("Other", "Default"), None, "each keyboard on its own");
        n.0.get_mut("K").unwrap().1 = Instant::now().checked_sub(Duration::from_secs(3));
        assert_eq!(n.look("K", "FPS"), None);
        let f = show(&name_parts("Sweaty ranked nights", Some(1)));
        assert!(lit(&f, 0..12) > 40 && lit(&f, 12..40) > 80);
    }

    #[test]
    fn the_wave_is_as_high_as_the_sound() {
        let mut bars = vec![0; WAVE];
        assert_eq!(lit(&show(&[Part::Wave(bars.clone())]), 0..H), 2 * 3 * WAVE as u32, "silence is a thin line");
        bars[WAVE - 1] = 100;
        let f = show(&[Part::Wave(bars)]);
        assert_eq!((f[15], f[(H - 1) * W / 8 + 15], lit(&f, 0..1)), (0x0e, 0x0e, 3));
    }

    #[test]
    fn the_picture_moves_by_a_pixel() {
        let mut f = vec![0u8; SCREEN_BYTES];
        f[0] = 0x01; // x 7, y 0
        let at = |minute| {
            let mut f = f.clone();
            nudge(&mut f, minute);
            let i = f.iter().position(|b| *b != 0).unwrap() * 8 + f.iter().find(|b| **b != 0).unwrap().leading_zeros() as usize;
            (i % W, i / W)
        };
        assert_eq!([at(0), at(1), at(2), at(3), at(4)], [(7, 0), (8, 0), (7, 1), (8, 1), (7, 0)]);
    }

    #[test]
    fn pages_keep_the_order_and_skip_what_is_unknown() {
        use ScreenItem::*;
        let st = Shared { config: Default::default(), snapshot: Default::default(), headset: None, profiles: Vec::new() };
        let g = Gear {
            name: "K".into(), kind: crate::gear::Kind::Keyboard, ids: vec![], link: None, battery: Some(90), charging: true, light_keys: vec![],
            actuation_keys: vec![], rapid_known: false, stored_actuation: Default::default(), supported: true, tested: true, error: None,
        };
        let media = screen_info::Media { title: "Song".into(), artist: "Band".into(), position: 30.0, length: 60.0 };
        let info = Info { media: Some(media), pc: Some(screen_info::Pc { cpu: 5, gpu: None, ram: 50 }) };
        let of = |items: &[ScreenItem], per_page, info: &Info| -> Vec<Vec<String>> {
            let s = Screen { items: items.to_vec(), per_page, text: "Hi".into(), ..Default::default() };
            let name = |p: &Part| match p { Part::Line { text, .. } | Part::Side { text, .. } => text.clone(), Part::Meter { label, .. } => label.to_string(), Part::Bar { percent, .. } => format!("={percent}"), Part::Wave(_) => "wave".into() };
            pages(&s, &st, &g, "FPS", info).iter().map(|p| p.iter().map(name).collect()).collect()
        };
        assert_eq!(of(&[Profile, Media, Headset, Keyboard, Text, Pc], 2, &info), [vec!["FPS"], vec!["Song", "Band", "=50"], vec!["Keyboard 90% +", "Hi"], vec!["CPU", "RAM"]]);
        assert_eq!(of(&[Profile, Media, Text], 2, &Info::default()), [["FPS", "Hi"]], "nothing playing: no gap in the page");
        assert_eq!(of(&[Mic, Wave, ChatMix, Text], 2, &Info::default()), [["Mic on"], ["wave"], ["Hi"]], "no headset: no ChatMix");
        assert_eq!(of(&[Media, Headset], 1, &Info::default()), [[clock()]], "nothing to show: the clock");
    }

    #[test]
    fn the_clock_has_no_seconds() {
        assert!((3..=4).contains(&clock().chars().filter(|c| c.is_ascii_digit()).count()));
        assert!(date().chars().any(|c| c.is_ascii_digit()));
    }
}

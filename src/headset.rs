//! SteelSeries Arctis Nova 7 over HID: battery, connection, the ChatMix dial and settings.
//! Asks for the status (0xB0) and settings (0x20, 0xA0) as GG also does. Settings the headset does
//! not report are read from GG's database. Settings are written only while GG is not running.
//! Protocol facts from HeadsetControl's notes (vendor page 0xFFC0, USB interface 3).

use crate::engine::{Cmd, State};
use crate::headset_eq::{Curve, Stored};
use crate::hid::{self, Hid};
use serde::Serialize;
use std::sync::mpsc::Sender;
use std::collections::HashMap;
use std::time::{Duration, Instant};
/// Nova 7 family product ids. `true` = battery reported as 0-100, `false` = 0-4 steps.
pub const PRODUCTS: [(u16, bool); 12] = [
    (0x2202, false),
    (0x22a1, true),
    (0x227e, true),
    (0x2206, false),
    (0x2258, true),
    (0x229e, true),
    (0x22ad, true),
    (0x223a, false),
    (0x22a9, true),
    (0x227a, false),
    (0x22a4, false),
    (0x22a5, true),
];

/// In the Windows name of the headset's output and mic.
pub const NAME: &str = "Arctis Nova 7";

/// Saves the headset's current settings in its flash memory.
pub const SAVE: u8 = 0x09;

/// How long the headset has to be on before it is told to save. Sent the moment it came on, the save got lost:
/// the headset can drop its link again about 3 s after starting.
const SETTLED: Duration = Duration::from_secs(10);

/// Take a save out of `writes` and keep it in `save` until the headset was on for long enough. True = save now.
fn save_now(save: &mut bool, writes: &mut Vec<Vec<u8>>, on_for: Option<Duration>) -> bool {
    *save |= writes.iter().any(|w| w[0] == SAVE);
    writes.retain(|w| w[0] != SAVE);
    on_for.is_some_and(|t| t >= SETTLED) && std::mem::take(save)
}

/// Has the Bluetooth settings (0xB2, 0xB3). All but 0x22A4, which GG lists as the headset's own USB
/// side: that takes no settings.
fn has_bluetooth(pid: u16) -> bool {
    pid != 0x22a4
}

/// Keep `state.headset` current; wake the engine when the ChatMix dial moves.
/// Reopens the dongle after it is unplugged, and starts over after a panic (logged by the hook).
pub fn run(state: State, tx: Sender<Cmd>) {
    loop {
        let (st, tx) = (state.clone(), tx.clone());
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| watch(st, tx))).is_err() {
            log!("headset: panicked, starting over");
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

/// Settings writes waiting for the HID thread (the one owner of the handle): payloads after the
/// report id, command byte first.
static WRITES: std::sync::Mutex<Vec<Vec<u8>>> = std::sync::Mutex::new(Vec::new());

/// Queue headset writes; the HID thread sends them on its next poll (within 0.4 s).
pub fn queue_writes(payloads: Vec<Vec<u8>>) {
    crate::lock(&WRITES).extend(payloads);
}

/// GG (or its engine) is running: it owns the headset settings, so open-sonar only reads them.
pub fn gg_running() -> bool {
    const GG: [&str; 4] = ["SteelSeriesGG.exe", "SteelSeriesEngine.exe", "SteelSeriesGGClient.exe", "SteelSeriesSonar.exe"];
    // Asked all the time from several threads: looked up once a second, and only for new processes.
    static SEEN: std::sync::Mutex<Option<(Instant, HashMap<u32, bool>)>> = std::sync::Mutex::new(None);
    let mut seen = crate::lock(&SEEN);
    if seen.as_ref().is_none_or(|s| s.0.elapsed().as_secs() >= 1) {
        let old = seen.take().map(|s| s.1).unwrap_or_default();
        let is_gg = |pid| old.get(&pid).copied().or_else(|| crate::audio::exe_name(pid).map(|exe| GG.iter().any(|g| g.eq_ignore_ascii_case(&exe))));
        let now = crate::audio::all_pids().into_iter().filter_map(|pid| Some((pid, is_gg(pid)?))).collect();
        *seen = Some((Instant::now(), now));
    }
    seen.as_ref().is_some_and(|s| s.1.values().any(|gg| *gg))
}

/// An EQ for a Gen 2 headset to store, waiting for the HID thread, and who wants to know how it went.
type EqJob = (u8, Curve, Sender<Result<(), String>>);
static EQ: std::sync::Mutex<Option<EqJob>> = std::sync::Mutex::new(None);

/// Store an EQ in a Gen 2 headset and wait until it was read back. Takes about 2 s.
pub fn store_eq(slot: u8, curve: Curve) -> Result<(), String> {
    let (tx, done) = std::sync::mpsc::channel();
    *crate::lock(&EQ) = Some((slot, curve, tx));
    done.recv_timeout(Duration::from_secs(10)).unwrap_or_else(|_| {
        crate::lock(&EQ).take(); // not some time later
        Err("the headset did not answer".into())
    })
}

fn watch(state: State, tx: Sender<Cmd>) {
    loop {
        if let Some(h) = Headset::open() {
            let mut settings = Settings::default();
            let mut writable = false;
            let mut polls = 0u32;
            let mut on_since: Option<Instant> = None;
            let mut save = false; // asked for, and not sent yet
            let mut eq = crate::headset_eq::gen2(h.pid).then(Vec::new); // what a Gen 2 has stored; empty = not read yet
            let mut eq_read = false;
            let mut heard: HashMap<u8, Vec<u8>> = HashMap::new();
            let mut battery_warned = false;
            let mut unread = false; // something was set and not read back yet
            while let Ok(mut s) = h.status() {
                // Writes from the API, plus the stored settings again whenever the headset comes on
                // (it may have lost them, or GG may have set others).
                let mut writes = std::mem::take(&mut *crate::lock(&WRITES));
                let came_on = s.connected && on_since.is_none();
                on_since = on_since.or(Some(Instant::now())).filter(|_| s.connected);
                eq_read &= s.connected;
                let mut stored_eq = None;
                let job = crate::lock(&EQ).take();
                if let Some((slot, curve, tx)) = job {
                    let done = if gg_running() {
                        Err("SteelSeries GG is running: it owns the headset settings. Quit GG first.".into())
                    } else if !s.connected {
                        Err("the headset is off: turn it on first".into())
                    } else {
                        crate::headset_eq::store(&h, slot, &curve, &crate::headset_eq::backup_file())
                    };
                    log!("headset: EQ {} {}: {done:?}", crate::headset_eq::SLOTS[slot as usize], curve.show());
                    eq_read = false;
                    stored_eq = Some((tx, done));
                }
                if eq.is_some() && !eq_read && (stored_eq.is_some() || on_since.is_some_and(|t| t.elapsed() >= SETTLED)) && !gg_running() {
                    eq_read = true; // once, also when it fails
                    match crate::headset_eq::stored(&h) {
                        Ok(now) => eq = Some(now),
                        Err(e) => log!("headset: reading its EQ: {e}"),
                    }
                }
                let save_now = save_now(&mut save, &mut writes, on_since.map(|t| t.elapsed()));
                if came_on || save_now {
                    if gg_running() {
                        writes.clear();
                        save = false;
                    } else {
                        let stored = crate::lock(&state).config.headset.payloads();
                        writes.splice(0..0, stored);
                        writes.extend(save_now.then(|| vec![SAVE]));
                    }
                }
                unread |= !writes.is_empty();
                writes.retain(|w| has_bluetooth(h.pid) || !matches!(w[0], 0xb2 | 0xb3));
                // To a Gen 2 the same command means something else: the first gain would be a memory's number.
                writes.retain(|w| !crate::headset_eq::gen2(h.pid) || w[0] != 0x33);
                if s.connected && !writes.is_empty() {
                    let failed = writes.iter().filter(|w| h.write(w).is_err()).count();
                    log!("headset: wrote {writes:02x?}{}", if failed > 0 { format!(", {failed} failed") } else { String::new() });
                    polls = 147; // read them back in about 1 s (the headset applies them with a short delay)
                }
                // Settings change rarely: read them on connect and about once a minute.
                if polls % 150 == 0 || (s.connected && settings.mic_volume.is_none()) {
                    settings = h.settings();
                    unread &= !s.connected;
                }
                if polls % 8 == 0 {
                    writable = !gg_running(); // every 3 s: the page follows GG coming and going
                }
                settings.writable = writable;
                polls += 1;
                s.settings = settings.clone();
                s.settings.eq_slots = eq.clone();
                let mut st = crate::lock(&state);
                // What the headset does not report comes from what open-sonar set, else GG's database.
                let stored = &st.config.headset;
                if unread || !crate::lock(&WRITES).is_empty() {
                    s.settings.overlay(stored);
                }
                s.settings.auto_off_minutes = stored.auto_off_minutes.or(s.settings.auto_off_minutes);
                s.settings.mic_led_brightness = stored.mic_led_brightness.or(s.settings.mic_led_brightness);
                s.settings.bluetooth_on_start = stored.bluetooth_on_start.or(s.settings.bluetooth_on_start);
                s.settings.bluetooth_call_sound = stored.bluetooth_call_sound.or(s.settings.bluetooth_call_sound);
                if let Some(slots) = &s.settings.eq_slots {
                    s.settings.eq_preset = slots.first().map(|e| e.name.clone());
                } else if stored.eq_name.is_some() {
                    s.settings.eq_preset = stored.eq_name.clone();
                }
                let moved = st.headset.as_ref().is_none_or(|o| (o.connected, o.game, o.chat, o.mic_muted) != (s.connected, s.game, s.chat, s.mic_muted));
                let news = news(st.headset.as_ref(), &s, &mut battery_warned);
                st.headset = Some(s);
                drop(st);
                if let Some((tx, done)) = stored_eq {
                    let _ = tx.send(done);
                }
                for (key, text) in news {
                    crate::tray::notify_limited(key, 30, "Arctis Nova 7", &text);
                }
                if moved {
                    let _ = tx.send(Cmd::Wake);
                }
                // The headset also speaks up itself, when the dial or the mute button moves: ask again then.
                let asked = Instant::now();
                while asked.elapsed().as_millis() < 400 && crate::lock(&WRITES).is_empty() && crate::lock(&EQ).is_none() {
                    match h.news(100) {
                        Some(r) if heard.get(&r[0]) != Some(&r) => {
                            heard.insert(r[0], r);
                            break;
                        }
                        _ => {}
                    }
                }
            }
        }
        if crate::lock(&state).headset.take().is_some() {
            let _ = tx.send(Cmd::Wake);
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

/// Notifications for a status change: turned off / on, battery at 15% or lower (once, again only
/// after it charged above 20%). Nothing on the first reading.
fn news(old: Option<&Status>, new: &Status, warned: &mut bool) -> Vec<(&'static str, String)> {
    let mut v = Vec::new();
    if let Some(o) = old {
        if o.connected && !new.connected {
            v.push(("headset off", "Turned off".to_string()));
        } else if !o.connected && new.connected {
            v.push(("headset on", format!("Turned on ({}% battery)", new.battery)));
        }
    }
    if new.charging || new.battery > 20 {
        *warned = false;
    } else if new.connected && new.battery <= 15 && !*warned {
        *warned = true;
        v.push(("battery", format!("Battery low: {}%", new.battery)));
    }
    v
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Status {
    /// Headset switched on and linked to the dongle. When off, the other fields are the last known values.
    pub connected: bool,
    pub battery: u8,
    pub charging: bool,
    /// ChatMix dial: game and chat level, 0-100 each (both 100 = dial centred).
    pub game: u8,
    pub chat: u8,
    /// Mic muted with the headset's own button.
    #[serde(rename = "micMuted")]
    pub mic_muted: bool,
    pub settings: Settings,
}

/// Headset settings GG manages. None = not known (headset off, or GG has no record).
#[derive(Serialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    /// 0-7, from the headset.
    pub mic_volume: Option<u8>,
    /// 0 off, 1 low, 2 medium, 3 high, from the headset.
    pub sidetone: Option<u8>,
    /// From the headset.
    pub volume_limiter: Option<bool>,
    /// 0 = never. From GG's database.
    pub auto_off_minutes: Option<u32>,
    /// 0 off - 3 max. From GG's database.
    pub mic_led_brightness: Option<u8>,
    /// This model has the two Bluetooth settings below.
    pub has_bluetooth: bool,
    /// Bluetooth turns on with the headset. As set here, else from GG's database.
    pub bluetooth_on_start: Option<bool>,
    /// Game sound during a Bluetooth call: 0 unchanged, 1 lowered by 12 dB, 2 muted. As above.
    pub bluetooth_call_sound: Option<u8>,
    /// open-sonar can write this model's onboard EQ.
    pub onboard_eq: bool,
    /// Gen 2: what it has stored for 2.4 GHz and Bluetooth, read from the headset (empty = not read yet). None = the older kind.
    pub eq_slots: Option<Vec<Stored>>,
    /// Onboard EQ preset name. Gen 2: from the headset (2.4 GHz). Else what open-sonar set, or GG's database.
    pub eq_preset: Option<String>,
    /// false while GG is running: open-sonar only reads these.
    pub writable: bool,
}

impl Settings {
    /// Show what was just set, until it is read back from the headset.
    pub fn overlay(&mut self, set: &crate::config::HeadsetConfig) {
        self.mic_volume = set.mic_volume.or(self.mic_volume);
        self.sidetone = set.sidetone.or(self.sidetone);
        self.volume_limiter = set.volume_limiter.or(self.volume_limiter);
        self.auto_off_minutes = set.auto_off_minutes.or(self.auto_off_minutes);
        self.mic_led_brightness = set.mic_led_brightness.or(self.mic_led_brightness);
        self.bluetooth_on_start = set.bluetooth_on_start.or(self.bluetooth_on_start);
        self.bluetooth_call_sound = set.bluetooth_call_sound.or(self.bluetooth_call_sound);
    }
}

pub struct Headset {
    hid: Hid,
    percent: bool,
    pub pid: u16,
}

impl std::ops::Deref for Headset {
    type Target = Hid;
    fn deref(&self) -> &Hid {
        &self.hid
    }
}

impl Headset {
    /// Find the dongle's control interface. None when no Nova 7 dongle is plugged in.
    pub fn open() -> Option<Headset> {
        hid::interfaces().into_iter().filter(|i| i.path.to_lowercase().contains("&mi_03")).find_map(|i| {
            let &(pid, percent) = PRODUCTS.iter().find(|(pid, _)| *pid == i.pid)?;
            Some(Headset { hid: Hid::open(&i.path)?, percent, pid })
        })
    }

    /// Ask for the status report. Err = the dongle went away (reopen later).
    pub fn status(&self) -> Result<Status, ()> {
        let r = self.request(0xb0)?;
        // r[0] = 0xB0, r[2] battery, r[3] state (0 off, 1/2 charging, 3 on), r[4] game, r[5] chat.
        // Checked on a 0x22A1 dongle: off = state 0, on = state 3.
        let battery = if self.percent { r[2].min(100) } else { (r[2].min(4) as u16 * 25) as u8 };
        let state = r[3];
        Ok(Status {
            connected: state != 0,
            battery,
            charging: state == 1 || state == 2,
            game: r[4].min(100),
            chat: r[5].min(100),
            // r[9] = 1 while the headset's mic-mute button has the mic muted (found by watching).
            mic_muted: r.get(9) == Some(&1),
            settings: Settings::default(),
        })
    }

    /// Settings: mic volume, sidetone and limiter from the headset (reply to 0x20:
    /// r[1] mic volume, r[2] sidetone, r[3] limiter; checked against GG's stored values on a
    /// 0x22A1 dongle), the rest from GG's database.
    pub fn settings(&self) -> Settings {
        let mut s = Settings { has_bluetooth: has_bluetooth(self.pid), onboard_eq: true, ..Default::default() };
        if let Ok(r) = self.request(0x20) {
            s.mic_volume = Some(r[1].min(7));
            s.sidetone = Some(r[2].min(3));
            s.volume_limiter = Some(r[3] != 0);
        }
        // The reply to 0xA0 is said to hold the two Bluetooth settings. On a 0x22A1 it kept saying
        // on and 0 while other values were set and heard to work, so it is not used.
        if let Some(gg) = crate::sonar_db::gg_device_settings(self.pid) {
            s.auto_off_minutes = gg["inactivity_timer"]["minutes"].as_u64().map(|m| m as u32);
            s.mic_led_brightness = gg["muted_mic_brightness"]["level"].as_u64().map(|l| l as u8);
            s.bluetooth_on_start = gg["bluetooth_startup"]["enabled"].as_u64().map(|v| v != 0);
            s.bluetooth_call_sound = gg["bt_call_default"]["mode"].as_u64().map(|v| v as u8);
            s.eq_preset = gg["parametric_eq"]["name"].as_str().map(str::to_string);
        }
        s
    }

    /// Debug: for `secs` seconds, print every report the headset sends that differs from the last
    /// one of its kind (asks for 0xB0, 0x20 and on Gen 2 0xA0 twice a second). Used to find the mic-mute button.
    pub fn watch(&self, secs: u64) {
        let mut last: std::collections::HashMap<u8, Vec<u8>> = Default::default();
        let start = std::time::Instant::now();
        let mut asked = std::time::Instant::now() - Duration::from_secs(1);
        while start.elapsed().as_secs() < secs {
            if asked.elapsed().as_millis() >= 500 {
                for cmd in [0xb0, 0x20] {
                    let mut out = vec![0u8; self.out_len];
                    out[1] = cmd;
                    let _ = self.io(true, &mut out);
                }
                asked = std::time::Instant::now();
            }
            let mut buf = vec![0u8; self.in_len];
            let Ok(n) = self.io(false, &mut buf) else { continue };
            let r = buf[1..n].iter().rposition(|&b| b != 0).map_or(&buf[1..2], |end| &buf[1..=end + 1]).to_vec();
            if last.get(&r[0]) != Some(&r) {
                println!("{:6.1}s {:02x?}", start.elapsed().as_secs_f32(), r);
                last.insert(r[0], r);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(connected: bool, battery: u8, charging: bool) -> Status {
        Status { connected, battery, charging, game: 100, chat: 100, mic_muted: false, settings: Settings::default() }
    }

    #[test]
    fn bluetooth_settings_per_model() {
        assert!(has_bluetooth(0x22a1) && has_bluetooth(0x2202));
        assert!(!has_bluetooth(0x22a4));
    }

    #[test]
    fn saves_once_the_headset_has_settled() {
        let (mut save, mut writes) = (false, vec![vec![0xb2, 0], vec![SAVE]]);
        assert!(!save_now(&mut save, &mut writes, None), "off");
        assert_eq!((save, &writes), (true, &vec![vec![0xb2, 0]]), "kept for later, the value is not held back");
        assert!(!save_now(&mut save, &mut vec![], Some(Duration::from_secs(3))), "just came on");
        assert!(!save_now(&mut save, &mut vec![], None), "and dropped its link");
        assert!(save_now(&mut save, &mut vec![], Some(SETTLED)));
        assert!(!save_now(&mut save, &mut vec![], Some(SETTLED)), "once: it wears the flash memory");
        assert!(save_now(&mut save, &mut vec![vec![SAVE]], Some(SETTLED)), "at once when it has been on");
    }

    #[test]
    fn notifications_on_changes_only() {
        let mut warned = false;
        assert!(news(None, &st(true, 80, false), &mut warned).is_empty(), "first reading");
        assert_eq!(news(Some(&st(true, 80, false)), &st(false, 80, false), &mut warned)[0].0, "headset off");
        assert_eq!(news(Some(&st(false, 80, false)), &st(true, 80, false), &mut warned)[0].0, "headset on");
        assert_eq!(news(Some(&st(true, 16, false)), &st(true, 15, false), &mut warned)[0].1, "Battery low: 15%");
        assert!(news(Some(&st(true, 15, false)), &st(true, 14, false), &mut warned).is_empty(), "only once");
        assert!(news(Some(&st(true, 14, false)), &st(true, 14, true), &mut warned).is_empty(), "charging re-arms");
        assert_eq!(news(Some(&st(true, 14, true)), &st(true, 13, false), &mut warned).len(), 1);
    }
}

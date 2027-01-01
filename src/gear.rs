//! SteelSeries gear: which devices are plugged in, and key colors and actuation for Apex keyboards.
//!
//! Devices are recognised by SteelSeries' vendor id and the name they give themselves, so new
//! models show up without a table. Controls need a `Board` row, because each keyboard family has
//! its own commands. The headset's own controls are in headset.rs.
//! Protocol facts and actuation tables: docs/GEAR.md (from steelseriesgg-rs and OpenGG, MIT).

use crate::config::{GearProfile, Light};
use std::sync::atomic::Ordering::SeqCst;
use crate::engine::State;
use crate::hid::{self, Hid};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// How a keyboard takes its commands.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Family {
    /// Apex 5 / 7 / Pro (full size): 0x3A colors.
    First,
    /// Wired TKL and Mini from 2022 on: 0x40 colors, 0x38 0x61 actuation.
    Wired,
    /// Wireless boards on their cable: 0x21 colors, 0x2F actuation.
    Cable,
    /// The same boards through the 2.4 GHz receiver: every command gets bit 0x40.
    Radio,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Size {
    Full,
    Tkl,
    Mini,
}

struct Board {
    pid: u16,
    family: Family,
    size: Size,
    /// Length of its feature report, report id included. Checked before anything is sent.
    feature: usize,
    /// Actuation table; None = no live actuation known.
    points: Option<&'static str>,
}

const fn board(pid: u16, family: Family, size: Size, feature: usize, points: Option<&'static str>) -> Board {
    Board { pid, family, size, feature, points }
}

const BOARDS: &[Board] = &[
    board(0x1610, Family::First, Size::Full, 643, None),
    board(0x1612, Family::First, Size::Full, 643, None),
    board(0x1614, Family::First, Size::Tkl, 643, None),
    board(0x1618, Family::First, Size::Tkl, 643, None),
    board(0x161c, Family::First, Size::Full, 643, None),
    board(0x1640, Family::First, Size::Full, 643, None),
    board(0x1650, Family::First, Size::Full, 643, None),
    board(0x1652, Family::First, Size::Full, 643, None),
    board(0x161e, Family::Wired, Size::Mini, 513, None),
    board(0x1620, Family::Wired, Size::Mini, 513, None),
    board(0x1648, Family::Wired, Size::Mini, 513, None),
    board(0x1634, Family::Wired, Size::Tkl, 513, None),
    board(0x1628, Family::Wired, Size::Tkl, 645, Some(TKL_2022)),
    board(0x1642, Family::Wired, Size::Tkl, 645, Some(TKL_2024)),
    board(0x1660, Family::Wired, Size::Tkl, 645, None),
    board(0x1662, Family::Wired, Size::Tkl, 645, None),
    board(0x1626, Family::Cable, Size::Mini, 642, Some(MINI_WIRELESS)),
    board(0x1624, Family::Radio, Size::Mini, 642, Some(MINI_WIRELESS)),
    board(0x1632, Family::Cable, Size::Tkl, 642, Some(TKL_2022)),
    board(0x1630, Family::Radio, Size::Tkl, 642, Some(TKL_2022)),
    board(0x1646, Family::Cable, Size::Tkl, 642, Some(TKL_WIRELESS_2024)),
    board(0x1644, Family::Radio, Size::Tkl, 642, Some(TKL_WIRELESS_2024)),
];

/// Models whose controls someone has seen (or felt) work; see docs/GEAR.md before adding one.
const TESTED: [u16; 3] = [0x22a1, 0x1646, 0x1644];

// Actuation tables, "mm:reset:press" per step in the keyboard's raw units.
const TKL_2022: &str = "0.1:5:5 0.2:4:5 0.3:5:6 0.4:6:8 0.5:8:10 0.6:10:12 0.7:12:14 0.8:14:16 0.9:16:18 1:18:21 \
1.1:21:24 1.2:24:27 1.3:27:30 1.4:29:33 1.5:33:36 1.6:36:39 1.7:40:43 1.8:42:47 1.9:47:52 2:52:57 2.1:57:62 2.2:62:68 \
2.3:68:74 2.4:74:81 2.5:81:88 2.6:87:95 2.7:95:104 2.8:104:114 2.9:114:124 3:123:134 3.1:134:147 3.2:147:161 3.3:161:175 \
3.4:174:189 3.5:189:197 3.6:197:206 3.7:206:215 3.8:215:224 3.9:217:224 4:219:224";
const TKL_2024: &str = "0.1:4:4 0.2:3:4 0.3:4:5 0.4:5:7 0.5:7:8 0.6:8:10 0.7:10:11 0.8:11:13 0.9:13:15 1:15:17 \
1.1:17:19 1.2:19:22 1.3:22:24 1.4:24:27 1.5:27:30 1.6:30:34 1.7:34:37 1.8:37:40 1.9:40:44 2:44:49 2.1:49:54 2.2:54:59 \
2.3:59:65 2.4:65:72 2.5:72:79 2.6:79:86 2.7:86:94 2.8:94:103 2.9:103:113 3:113:124 3.1:124:136 3.2:136:148 3.3:148:164 \
3.4:164:180 3.5:180:189 3.6:189:199 3.7:199:209 3.8:209:219 3.9:211:219 4:213:219";
const MINI_WIRELESS: &str = "0.1:6:6 0.2:5:6 0.3:6:7 0.4:7:9 0.5:9:11 0.6:11:13 0.7:13:15 0.8:15:18 0.9:18:20 1:20:23 \
1.1:23:25 1.2:25:28 1.3:28:31 1.4:31:35 1.5:34:38 1.6:38:42 1.7:42:46 1.8:46:50 1.9:50:54 2:54:59 2.1:59:64 2.2:64:70 \
2.3:70:76 2.4:76:82 2.5:82:89 2.6:89:96 2.7:96:104 2.8:104:113 2.9:113:123 3:123:133 3.1:133:145 3.2:145:157 3.3:157:171 \
3.4:171:184 3.5:184:192 3.6:192:200 3.7:200:208 3.8:208:217 3.9:210:217 4:212:217";
const TKL_WIRELESS_2024: &str = "0.1:4:4 0.2:3:4 0.3:4:5 0.4:5:7 0.5:7:8 0.6:8:10 0.7:10:12 0.8:12:14 0.9:14:16 1:16:18 \
1.2:20:22 1.3:22:25 1.4:25:28 1.5:28:31 1.6:31:34 1.7:34:38 1.8:38:41 1.9:41:45 2:45:49 2.1:49:54 2.2:54:59 2.3:59:65 \
2.4:65:71 2.5:71:78 2.6:78:85 2.7:85:93 2.8:93:102 2.9:102:112 3:112:122 3.1:122:134 3.2:134:147 3.3:147:162 3.4:162:177 \
3.5:177:186 3.6:186:196 3.7:196:206 3.8:206:216 3.9:208:216 4:210:216";

/// (tenths of a mm, press, reset) per step.
fn steps(points: &str) -> Vec<(u8, u8, u8)> {
    points
        .split_whitespace()
        .filter_map(|s| {
            let mut p = s.split(':');
            let mm: f32 = p.next()?.parse().ok()?;
            let reset = p.next()?.parse().ok()?;
            Some(((mm * 10.0).round() as u8, p.next()?.parse().ok()?, reset))
        })
        .collect()
}

/// Raw (press, reset) of the step nearest `tenths`.
fn raw(points: &str, tenths: u8) -> (u8, u8) {
    steps(points).into_iter().min_by_key(|s| s.0.abs_diff(tenths)).map_or((0, 0), |s| (s.1, s.2))
}

/// The distance whose raw press value is nearest `press` (the way back from a stored value).
fn tenths(points: &str, press: u8, reset: u8) -> u8 {
    steps(points).into_iter().min_by_key(|s| (s.1.abs_diff(press), s.2.abs_diff(reset))).map_or(18, |s| s.0)
}

/// Keys with a light, as USB key codes (0xF0 = SteelSeries key, 0xFB = play/pause over the numpad).
fn light_keys(b: &Board) -> Vec<u8> {
    const MINI: [u8; 61] = [
        0x29, 0x1e, 0x1f, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2d, 0x2e, 0x2a, 0x2b, 0x14, 0x1a, 0x08, 0x15, 0x17, 0x1c, 0x18, 0x0c, 0x12, 0x13,
        0x2f, 0x30, 0x31, 0x39, 0x04, 0x16, 0x07, 0x09, 0x0a, 0x0b, 0x0d, 0x0e, 0x0f, 0x33, 0x34, 0x28, 0xe1, 0x1d, 0x1b, 0x06, 0x19, 0x05, 0x11, 0x10, 0x36,
        0x37, 0x38, 0xe5, 0xe0, 0xe3, 0xe2, 0x2c, 0xe6, 0xe7, 0xf0, 0xe4,
    ];
    let mut keys = MINI.to_vec();
    if b.size != Size::Mini {
        keys.push(0x35); // `
        keys.extend(0x3a..=0x45); // F1-F12
        keys.extend(0x49..=0x52); // Insert .. arrows
    }
    if b.size == Size::Full {
        keys.extend(0x46..=0x48); // PrtSc, ScrLk, Pause
        keys.extend(0x53..=0x63); // numpad
    }
    // Boards from 2024 on, and the first family, light the play/pause key too.
    if b.family == Family::First || matches!(b.pid, 0x1642 | 0x1644 | 0x1646 | 0x1660 | 0x1662) {
        keys.push(0xfb);
    }
    if b.family == Family::First || matches!(b.pid, 0x1642 | 0x1660 | 0x1662) {
        keys.extend([0x32, 0x64]); // the two extra keys of ISO layouts; ignored by boards without them
    }
    keys
}

/// Keys with an adjustable switch. All 68 must be in every frame (some exist on ISO/JP boards only).
fn analog_keys(b: &Board) -> Vec<u8> {
    let mut keys: Vec<u8> = (0x04..=0x28).chain(0x2a..=0x39).chain([0x64]).chain(0x87..=0x8b).chain(0xe0..=0xe7).chain([0xf0]).collect();
    if b.size == Size::Mini {
        keys.retain(|&k| k != 0x35);
        keys.push(0x29);
        keys.sort_unstable();
    }
    keys
}

/// The color frame: command, key count, then key code + red, green, blue per key.
fn light_frame(b: &Board, light: &Light) -> Vec<u8> {
    let keys = light_keys(b);
    let op = match b.family {
        Family::First => 0x3a,
        Family::Wired => 0x40,
        Family::Cable => 0x21,
        Family::Radio => 0x61,
    };
    let mut f = vec![op, keys.len() as u8];
    for k in keys {
        f.push(k);
        f.extend(light.rgb(k).map(|c| (c as u32 * light.brightness.min(100) as u32 / 100) as u8));
    }
    f
}

/// Only `keys` lit, in white; the others keep a trace of their color.
fn shortcut_colors(l: &mut Light, all: &[u8], keys: &std::collections::BTreeSet<u8>) {
    for k in all {
        let c = if keys.contains(k) { [255; 3] } else { l.rgb(*k).map(|c| c / 14) };
        l.keys.insert(*k, format!("{:02x}{:02x}{:02x}", c[0], c[1], c[2]));
    }
}

/// Give the lighting back to the keyboard's own stored profile.
fn light_off_command(b: &Board) -> u8 {
    match b.family {
        Family::First => 0x3b,
        Family::Wired => 0x41,
        Family::Cable => 0x22,
        Family::Radio => 0x62,
    }
}

/// The actuation frame: command, key count and layer, then key code + press + reset per key.
fn actuation_frame(b: &Board, set: &BTreeMap<u8, u8>) -> Option<Vec<u8>> {
    let points = b.points?;
    let mut f = match b.family {
        Family::First => return None,
        Family::Wired => vec![0x38, 0x61],
        Family::Cable => vec![0x2f],
        Family::Radio => vec![0x6f],
    };
    let keys = analog_keys(b);
    // Layer 0 = the first actuation point. The two groups order it differently, and a keyboard
    // answers "accepted" to the wrong order too, then ignores it.
    f.extend(if b.family == Family::Wired { [keys.len() as u8, 0] } else { [0, keys.len() as u8] });
    for k in keys {
        let (press, reset) = raw(points, set.get(&k).copied().unwrap_or(18));
        f.extend([k, press, reset]);
    }
    Some(f)
}

/// Published for the 2024 wireless model only, from its firmware. Its neighbours in that list (colors, actuation
/// and its table, battery) are the ones proven here; these were not tried by anyone yet.
fn has_rapid(b: &Board) -> bool {
    matches!(b.pid, 0x1644 | 0x1646)
}

/// Rapid trigger: how far each key has to come up (tenths of a mm), then which keys have it on.
fn rapid_frames(b: &Board, set: &BTreeMap<u8, u8>) -> [Vec<u8>; 2] {
    let keys = analog_keys(b);
    let frame = |op: u8, value: &dyn Fn(&u8) -> u8| {
        let mut f = vec![command(b, op), keys.len() as u8];
        keys.iter().for_each(|k| f.extend([*k, value(k)]));
        f
    };
    [frame(0x37, &|k| set.get(k).copied().unwrap_or(2)), frame(0x36, &|k| set.contains_key(k) as u8)]
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Keyboard,
    Headset,
    Mouse,
    Other,
}

fn kind(name: &str) -> Kind {
    let n = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| n.contains(w));
    if has(&["apex"]) {
        Kind::Keyboard
    } else if has(&["arctis", "siberia", "gamebuds", "headset"]) {
        Kind::Headset
    } else if has(&["rival", "aerox", "prime", "sensei", "kinzu", "mouse"]) {
        Kind::Mouse
    } else {
        Kind::Other
    }
}

/// One device, however many USB ids it has (a wireless keyboard has one for its cable and one for its receiver).
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Gear {
    pub name: String,
    pub kind: Kind,
    /// USB product ids, e.g. "1646".
    pub ids: Vec<String>,
    /// "cable" or "receiver": the link commands go through. None = off, asleep, or nothing to control.
    pub link: Option<&'static str>,
    pub battery: Option<u8>,
    pub charging: bool,
    /// Keys whose color can be set (USB key codes); empty = no color control.
    pub light_keys: Vec<u8>,
    /// Keys whose actuation can be set; empty = none.
    pub actuation_keys: Vec<u8>,
    /// Rapid trigger commands are known for it (see `rapid_frames`).
    pub rapid_known: bool,
    /// Actuation in tenths of a mm that GG last stored for this keyboard: the starting point here.
    pub stored_actuation: BTreeMap<u8, u8>,
    /// open-sonar has controls for it (here, or in the Headset panel).
    pub supported: bool,
    /// Someone confirmed those controls on this model.
    pub tested: bool,
    /// Why the last change did not reach it.
    pub error: Option<String>,
}

/// What is plugged in, as of the last look.
pub static GEAR: Mutex<Vec<Gear>> = Mutex::new(Vec::new());
static CHANGED: Mutex<bool> = Mutex::new(false);
static WAKE: Condvar = Condvar::new();

/// Settings changed: send them now rather than at the next look.
/// Another app may be in front now.
static LOOK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn look() {
    LOOK.store(true, std::sync::atomic::Ordering::SeqCst);
    let _changed = crate::lock(&CHANGED); // not between the check and the wait below
    WAKE.notify_one();
}

pub fn wake() {
    *crate::lock(&CHANGED) = true;
    WAKE.notify_one();
}

fn rows(ids: &[u16]) -> Vec<&'static Board> {
    let mut v: Vec<&Board> = BOARDS.iter().filter(|b| ids.contains(&b.pid)).collect();
    v.sort_by_key(|b| b.family == Family::Radio); // the cable first
    v
}

/// Group interfaces into devices. `names`: product id -> the name the device gives itself.
fn recognise(ids: &[u16], names: &HashMap<u16, String>) -> Vec<Gear> {
    let mut by_name: BTreeMap<String, Vec<u16>> = BTreeMap::new();
    for id in ids {
        let name = names.get(id).map_or_else(|| format!("SteelSeries device {id:04x}"), |n| n.trim_start_matches("SteelSeries ").to_string());
        let list = by_name.entry(name).or_default();
        if !list.contains(id) {
            list.push(*id);
        }
    }
    by_name
        .into_iter()
        .map(|(name, ids)| {
            let board = rows(&ids).first().copied();
            let headset = crate::headset::PRODUCTS.iter().any(|(pid, _)| ids.contains(pid));
            Gear {
                kind: if board.is_some() { Kind::Keyboard } else if headset { Kind::Headset } else { kind(&name) },
                link: None,
                battery: None,
                charging: false,
                light_keys: board.map(light_keys).unwrap_or_default(),
                actuation_keys: board.filter(|b| b.points.is_some()).map(analog_keys).unwrap_or_default(),
                rapid_known: board.is_some_and(has_rapid),
                stored_actuation: BTreeMap::new(),
                supported: board.is_some() || headset,
                tested: ids.iter().any(|i| TESTED.contains(i)),
                error: None,
                ids: ids.iter().map(|i| format!("{i:04x}")).collect(),
                name,
            }
        })
        .collect()
}

/// Open the control interface of `b`: right usage page (see `Hid::open`) and report length.
fn open(b: &Board, all: &[hid::Interface]) -> Option<Hid> {
    all.iter().filter(|i| i.pid == b.pid).find_map(|i| Hid::open(&i.path).filter(|h| h.feature_len == b.feature))
}

/// How a keyboard's screen takes a picture.
struct ScreenCommands {
    /// Goes before the 640 bytes of a picture (a feature report).
    show: &'static [u8],
    /// Gives the screen back to the keyboard.
    back: &'static [u8],
    /// `back` is a feature report too, not an output report.
    back_feature: bool,
    /// Bytes are columns of 8 pixels, top pixel in bit 0; otherwise rows, left pixel in bit 7.
    columns: bool,
}

/// None = no screen. Only the 0x1644 was seen to work; see docs/GEAR.md for where the rest is from.
fn screen_commands(b: &Board) -> Option<ScreenCommands> {
    let columns = matches!(b.pid, 0x1640 | 0x1650 | 0x1652 | 0x1642 | 0x1660 | 0x1662 | 0x1644 | 0x1646);
    let (show, back, back_feature): (&[u8], &[u8], bool) = match b.family {
        _ if b.size == Size::Mini || b.pid == 0x1634 => return None,
        Family::First => (&[0x61], &[0x69], false),
        Family::Wired => (&[0x1f, 0x81], &[0x1f, 0x82], false),
        Family::Cable => (&[0x0a], &[0x0b], true),
        Family::Radio => (&[0x4a], &[0x4b], true),
    };
    Some(ScreenCommands { show, back, back_feature, columns })
}

/// Turn a picture in rows into columns of 8 pixels.
fn columns(rows: &[u8]) -> Vec<u8> {
    let mut out = vec![0; rows.len()];
    for i in (0..rows.len() * 8).filter(|i| rows[i / 8] & (0x80 >> (i % 8)) != 0) {
        let (x, y) = (i % 128, i / 128);
        out[x + 128 * (y / 8)] |= 1 << (y % 8);
    }
    out
}

/// The board of a keyboard with a screen, through the link it is on now.
fn screen_board(g: &Gear) -> Option<&'static Board> {
    let radio = g.link? == "receiver";
    BOARDS.iter().find(|b| (b.family == Family::Radio) == radio && screen_commands(b).is_some() && g.ids.contains(&format!("{:04x}", b.pid)))
}

/// The id its screen is reached through; None = no screen, or not connected.
pub fn screen_id(g: &Gear) -> Option<u16> {
    screen_board(g).map(|b| b.pid)
}

pub fn has_screen(g: &Gear) -> bool {
    BOARDS.iter().any(|b| screen_commands(b).is_some() && g.ids.contains(&format!("{:04x}", b.pid)))
}

/// An open keyboard screen.
pub struct ScreenLink {
    pub pid: u16,
    board: &'static Board,
    hid: Hid,
    commands: ScreenCommands,
}

pub fn open_screen(g: &Gear) -> Option<ScreenLink> {
    let b = screen_board(g)?;
    Some(ScreenLink { pid: b.pid, board: b, hid: open(b, &hid::interfaces())?, commands: screen_commands(b)? })
}

impl ScreenLink {
    /// Show a picture given in rows. The keyboard keeps showing it, but does not store it.
    pub fn show(&self, rows: &[u8]) -> Result<(), ()> {
        let mut f = self.commands.show.to_vec();
        if self.commands.columns { f.extend(columns(rows)) } else { f.extend(rows) }
        self.send(&f, true)
    }

    pub fn give_back(&self) -> Result<(), ()> {
        self.send(self.commands.back, self.commands.back_feature)
    }

    fn send(&self, frame: &[u8], feature: bool) -> Result<(), ()> {
        if wireless(self.board) {
            return send(self.board, &self.hid, frame, feature).map_err(|_| ());
        }
        let _one = crate::lock(&TALK);
        if feature { self.hid.feature(frame) } else { self.hid.write(frame) } // may not answer: do not wait
    }
}

/// (percent, charging) of a wireless keyboard. None = no answer: off, asleep or on its other link.
fn battery(b: &Board, h: &Hid) -> Option<(u8, bool)> {
    let _one = crate::lock(&TALK);
    let r = (0..2).find_map(|_| h.request(command(b, 0x92)).ok())?;
    decode_battery(*r.get(1)?)
}

/// Bit 7 = charging, the rest counts 5% steps from 1. 0x95 on the cable = charging, 100%.
fn decode_battery(v: u8) -> Option<(u8, bool)> {
    let steps = (v & 0x7f).checked_sub(1)?;
    (steps <= 20).then(|| (steps * 5, v & 0x80 != 0))
}

/// GG files a wireless keyboard under its cable id, which is one pair up from the receiver's.
fn gg_id(b: &Board) -> u16 {
    if b.family == Family::Radio { b.pid + 2 } else { b.pid }
}

/// The actuation GG has stored for this keyboard, in tenths of a mm.
fn gg_actuation(b: &Board) -> BTreeMap<u8, u8> {
    crate::sonar_db::gg_device_settings(gg_id(b)).map(|s| parse_actuation(b, &s)).unwrap_or_default()
}

/// GG's configurations for the keyboard with these ids, as profiles: names and actuation. GG keeps
/// the colors elsewhere, so they stay unset. None = GG has nothing for it.
pub fn gg_profiles(ids: &[String]) -> Option<Vec<GearProfile>> {
    let ids: Vec<u16> = ids.iter().filter_map(|i| u16::from_str_radix(i, 16).ok()).collect();
    let b = *rows(&ids).first()?;
    let list = crate::sonar_db::gg_configurations(gg_id(b)).filter(|l| !l.is_empty())?;
    Some(list.into_iter().map(|(name, s)| gg_profile(b, name, &s)).collect())
}

fn gg_profile(b: &Board, name: String, settings: &serde_json::Value) -> GearProfile {
    GearProfile { name, actuation: Some(parse_actuation(b, settings)).filter(|a| !a.is_empty()), ..Default::default() }
}

/// The actuation in GG's settings for a keyboard, in tenths of a mm.
fn parse_actuation(b: &Board, s: &serde_json::Value) -> BTreeMap<u8, u8> {
    let Some(points) = b.points else { return BTreeMap::new() };
    let known = analog_keys(b);
    let keys = s["hall_thresholds"]["keys"].as_array().cloned().unwrap_or_default();
    keys.iter()
        .filter_map(|k| {
            let n = |f: &str| k[f].as_u64().and_then(|v| u8::try_from(v).ok());
            let hid = n("hid").filter(|h| known.contains(h))?;
            Some((hid, tenths(points, n("h")?, n("l")?)))
        })
        .collect()
}

/// What was last sent to a keyboard, and through which id.
#[derive(Clone, Default, PartialEq)]
struct Sent {
    /// 0 = the keyboard may have lost it since (unplugged, asleep, GG painted over it).
    pid: u16,
    light: Option<Light>,
    actuation: Option<BTreeMap<u8, u8>>,
    rapid: Option<BTreeMap<u8, u8>>,
}

/// One exchange with a keyboard at a time. Two at once, such as colors while the screen moves, and
/// the keyboard drops one of them.
static TALK: Mutex<()> = Mutex::new(());

/// The wireless models: they answer every command, and have a brightness level and profiles of their own.
fn wireless(b: &Board) -> bool {
    matches!(b.family, Family::Cable | Family::Radio)
}

/// A wireless model's command for the link it is on.
fn command(b: &Board, op: u8) -> u8 {
    if b.family == Family::Radio { op | 0x40 } else { op }
}

/// Send a frame (as a feature or an output report) and read the keyboard's answer: command, 0 = accepted.
fn send(b: &Board, h: &Hid, frame: &[u8], feature: bool) -> Result<(), String> {
    send_tries(b, h, frame, feature).map(|_| ())
}

/// The same, and how many tries it took.
fn send_tries(b: &Board, h: &Hid, frame: &[u8], feature: bool) -> Result<u32, String> {
    let _one = crate::lock(&TALK);
    let mut error = String::new();
    for n in 1..=3 {
        h.flush();
        if feature { h.feature(frame) } else { h.write(frame) }.map_err(|()| "the keyboard refused the report".to_string())?;
        error = match h.reply(frame[0]) {
            Ok(r) if r.get(1).is_some_and(|&e| e != 0) => format!("the keyboard answered error {:02x}", r[1]),
            Err(()) if wireless(b) => "the keyboard did not answer".into(),
            _ => return Ok(n), // the other models may not answer
        };
    }
    Err(error)
}

/// Whether to send (colors, actuation). A setting `want` leaves unset is sent too, as the keyboard's
/// own, when something else set it: the last profile, or, if it is not known what the keyboard has
/// now, any of its profiles. A keyboard open-sonar never set is left alone.
fn changes(want: &Sent, sent: Option<&Sent>, profiles: &[GearProfile]) -> (bool, bool) {
    match sent {
        Some(s) if s.pid == want.pid => (want.light != s.light, want.actuation != s.actuation),
        _ => (
            want.light.is_some() || sent.is_some_and(|s| s.light.is_some()) || profiles.iter().any(|p| p.light.is_some()),
            want.actuation.is_some() || sent.is_some_and(|s| s.actuation.is_some()) || profiles.iter().any(|p| p.actuation.is_some()),
        ),
    }
}

/// The same for rapid trigger. A keyboard it was never set on gets none of its commands.
fn rapid_changes(want: &Sent, sent: Option<&Sent>, profiles: &[GearProfile]) -> bool {
    match sent {
        Some(s) if s.pid == want.pid => want.rapid != s.rapid,
        _ => want.rapid.is_some() || sent.is_some_and(|s| s.rapid.is_some()) || profiles.iter().any(|p| p.rapid.is_some()),
    }
}

/// Send the parts of `want` that `changed` names. `own` = the keyboard's own actuation.
fn apply(b: &Board, h: &Hid, want: &Sent, changed: (bool, bool), own: &BTreeMap<u8, u8>) -> Result<(), String> {
    if changed.0 {
        match &want.light {
            Some(l) => send(b, h, &light_frame(b, l), true)?,
            None => h.write(&[light_off_command(b)]).map_err(|()| "could not reset the lighting".to_string())?,
        }
    }
    if changed.1
        && let Some(f) = actuation_frame(b, want.actuation.as_ref().unwrap_or(own))
    {
        send(b, h, &f, true)?;
    }
    Ok(())
}

/// What a wireless keyboard has set itself to, by its name. It tells when someone uses its shortcuts.
#[derive(Clone, Copy, Default)]
struct Own {
    /// Brightness, 0-10. None = not known.
    level: Option<u8>,
    /// Its own profile, 0-4 for C1-C5. None = not known.
    slot: Option<u8>,
    /// It loaded a profile of its own, with other actuation: send everything again.
    reloaded: bool,
}
static OWN: Mutex<BTreeMap<String, Own>> = Mutex::new(BTreeMap::new());

/// Whether the keyboard has one brightness level, with keys for it, instead of one per profile.
pub fn has_level(g: &Gear) -> bool {
    BOARDS.iter().any(|b| wireless(b) && g.ids.contains(&format!("{:04x}", b.pid)))
}

/// Percent to the keyboard's 0-10. Only 0 is off.
fn level(percent: u8) -> u8 {
    if percent == 0 { 0 } else { ((percent.min(100) + 5) / 10).max(1) }
}

/// Follow the keyboard's own shortcuts: SteelSeries key + F9 (next profile), F11 and F12 (brightness).
pub fn run_keys(state: State) {
    // Interface -> its reader; None = not one for events.
    let mut readers: HashMap<String, Option<std::thread::JoinHandle<()>>> = HashMap::new();
    loop {
        let all = hid::interfaces();
        readers.retain(|path, r| all.iter().any(|i| &i.path == path) && r.as_ref().is_none_or(|r| !r.is_finished()));
        for i in all.into_iter().filter(|i| BOARDS.iter().any(|b| b.pid == i.pid && wireless(b))) {
            if !readers.contains_key(&i.path) {
                let st = state.clone();
                let reader = Hid::open_events(&i.path).map(|h| std::thread::spawn(move || read_keys(&st, i.pid, &h)));
                readers.insert(i.path, reader);
            }
        }
        std::thread::sleep(Duration::from_secs(3));
    }
}

/// Until the interface is gone.
fn read_keys(state: &State, pid: u16, h: &Hid) {
    let id = format!("{pid:04x}");
    loop {
        let (mut buf, start) = (vec![0u8; h.in_len], Instant::now());
        match h.io(false, &mut buf) {
            Ok(n) if n > 2 => {
                let name = crate::lock(&GEAR).iter().find(|g| g.ids.contains(&id)).map(|g| g.name.clone());
                if let Some(name) = name.filter(|_| !crate::headset::gg_running()) {
                    pressed(state, &name, buf[1], buf[2]);
                }
            }
            Ok(_) => {}
            Err(()) if start.elapsed().as_millis() < 400 => return, // not just nothing to read
            Err(()) => {}
        }
    }
}

/// The keyboard says it changed something itself: 13 = its profile (0-4), 20 = its brightness (0-10).
fn pressed(state: &State, name: &str, what: u8, value: u8) {
    {
        let mut st = crate::lock(state);
        let Some(c) = st.config.gear.get_mut(name) else { return };
        let mut own = crate::lock(&OWN);
        let own = own.entry(name.to_string()).or_default();
        match (what, value) {
            (0x13, 0..=4) => {
                (own.slot, own.reloaded) = (Some(value), true);
                if c.profiles.len() > 1 {
                    c.choose_slot(value);
                    // The key counts more than a linked app, until another app comes to the front.
                    let front = std::mem::take(&mut *crate::lock(&FRONT));
                    if !front.is_empty() {
                        *crate::lock(&HELD) = front;
                    }
                }
            }
            (0x20, 0..=10) => {
                own.level = Some(value);
                c.set_brightness(value * 10);
            }
            _ => return,
        }
        st.config.save();
    }
    wake();
}

/// A key of the user's asks for this profile (see remap.rs): choose it on every keyboard here that has it.
pub fn choose(state: &State, profile: &str) -> bool {
    let there: Vec<String> = crate::lock(&GEAR).iter().map(|g| g.name.clone()).collect();
    let mut found = false;
    {
        let mut st = crate::lock(state);
        for (_, c) in st.config.gear.iter_mut().filter(|(name, _)| there.contains(name)) {
            if let Some(i) = c.find(profile) {
                c.active = c.profiles[i].name.clone();
                found = true;
            }
        }
        if found {
            st.config.save();
        }
    }
    if found {
        // As with the keyboard's own key: it counts more than a linked app, until another app comes to the front.
        let front = std::mem::take(&mut *crate::lock(&FRONT));
        if !front.is_empty() {
            *crate::lock(&HELD) = front;
        }
        wake();
    }
    found
}

/// The app in front, as a lower-case exe name; "" while no profile is linked to an app.
static FRONT: Mutex<String> = Mutex::new(String::new());
/// The app that was in front when a profile was chosen on the keyboard: its link waits until it leaves.
static HELD: Mutex<String> = Mutex::new(String::new());

pub fn front() -> String {
    crate::lock(&FRONT).clone()
}

/// Look which app is in front. True if that puts a keyboard on another profile.
fn look_in_front(state: &State) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let links = crate::lock(state).config.gear.values().any(|c| c.profiles.iter().any(|p| !p.apps.is_empty()));
    let now = if links {
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)) };
        if pid == 0 {
            return false; // between two windows: nothing is in front for a moment
        }
        crate::audio::exe_name(pid).unwrap_or_default().to_lowercase()
    } else {
        String::new()
    };
    let now = {
        let mut held = crate::lock(&HELD);
        if *held == now {
            String::new()
        } else {
            held.clear();
            now
        }
    };
    let before = std::mem::replace(&mut *crate::lock(&FRONT), now.clone());
    crate::lock(state).config.gear.values().any(|c| c.in_use(&before).name != c.in_use(&now).name)
}

/// Look for gear every 5 s, and keep keyboards on their stored settings while GG is not running.
pub fn run(state: State) {
    loop {
        let st = state.clone();
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| watch(&st))).is_err() {
            log!("gear: panicked, starting over");
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

fn watch(state: &State) {
    let mut names: HashMap<u16, String> = HashMap::new();
    let mut sent: HashMap<String, Sent> = HashMap::new();
    // name -> (link id, percent, charging, when)
    let mut links: HashMap<String, (u16, Option<(u8, bool)>, Instant)> = HashMap::new();
    let mut stored: HashMap<String, BTreeMap<u8, u8>> = HashMap::new();
    let mut used: HashMap<String, String> = HashMap::new();
    let mut last_ids: Vec<u16> = Vec::new();
    let (mut last_pass, mut had_gg) = (Instant::now(), false);
    loop {
        if last_pass.elapsed().as_secs() >= 20 {
            sent.values_mut().for_each(|s| s.pid = 0); // the PC slept: the keyboard may have restarted
        }
        last_pass = Instant::now();
        let all = hid::interfaces();
        for i in &all {
            if !names.contains_key(&i.pid)
                && let Some(n) = hid::product_name(&i.path)
            {
                names.insert(i.pid, n);
            }
        }
        let mut ids: Vec<u16> = all.iter().map(|i| i.pid).collect();
        ids.sort_unstable();
        ids.dedup();
        let mut list = recognise(&ids, &names);
        if ids != last_ids {
            log!("gear: {}", list.iter().map(|g| format!("{} ({})", g.name, g.ids.join(", "))).collect::<Vec<_>>().join("; "));
            links.clear(); // a cable went in or out: find the live link again
            sent.values_mut().for_each(|s| s.pid = 0); // and what came back may have lost its settings
            last_ids = ids.clone();
        }
        let gg = crate::headset::gg_running();
        if had_gg && !gg {
            stored.clear(); // GG may have stored other actuation meanwhile
        }
        had_gg = gg;
        for g in &mut list {
            let mine: Vec<u16> = ids.iter().copied().filter(|i| g.ids.contains(&format!("{i:04x}"))).collect();
            let boards = rows(&mine);
            let Some(first) = boards.first() else { continue };
            if !g.actuation_keys.is_empty() {
                if stored.get(&g.name).is_none_or(BTreeMap::is_empty) {
                    stored.insert(g.name.clone(), gg_actuation(first));
                }
                g.stored_actuation = stored[&g.name].clone();
            }
            if links.get(&g.name).is_none_or(|l| l.0 == 0 || l.2.elapsed().as_secs() >= 4) {
                let live = boards.iter().find_map(|b| {
                    let h = open(b, &all)?;
                    match b.family {
                        Family::First | Family::Wired => Some((b.pid, None)),
                        Family::Cable | Family::Radio => battery(b, &h).map(|v| (b.pid, Some(v))),
                    }
                });
                match live {
                    Some((pid, bat)) => drop(links.insert(g.name.clone(), (pid, bat, Instant::now()))),
                    None => drop(links.insert(g.name.clone(), (0, None, Instant::now()))),
                }
            }
            let (pid, bat, _) = links[&g.name];
            let Some(b) = boards.iter().find(|b| b.pid == pid) else {
                sent.entry(g.name.clone()).and_modify(|s| s.pid = 0); // send everything again when it is back
                continue;
            };
            g.link = Some(if b.family == Family::Radio { "receiver" } else { "cable" });
            g.battery = bat.map(|v| v.0);
            g.charging = bat.is_some_and(|v| v.1);
            if gg {
                sent.entry(g.name.clone()).and_modify(|s| s.pid = 0); // GG paints over it; send again once GG is gone
                continue;
            }
            let (c, mut own) = {
                let st = crate::lock(state);
                let own = crate::lock(&OWN).get_mut(&g.name).map(|o| Own { reloaded: std::mem::take(&mut o.reloaded), ..*o }).unwrap_or_default();
                (st.config.gear.get(&g.name).cloned().unwrap_or_default(), own)
            };
            let front = front();
            let p = c.in_use(&front);
            if used.insert(g.name.clone(), p.name.clone()).is_some_and(|u| u != p.name) {
                log!("gear: {}: profile {}{}", g.name, p.name, if c.linked(&front).is_some() { format!(" for {front}") } else { String::new() });
            }
            let mut want = Sent { pid, light: p.light.clone(), actuation: p.actuation.clone(), rapid: p.rapid.clone() };
            if let (Some(l), Some(keys)) = (&mut want.light, crate::keys::shown()) {
                shortcut_colors(l, &light_keys(b), &keys);
            }
            // A wireless keyboard dims the colors itself, so they are sent bright.
            let bright = want.light.as_mut().filter(|_| wireless(b)).map(|l| level(std::mem::replace(&mut l.brightness, 100)));
            if wireless(b) && c.slot().is_some() && c.slot() != own.slot {
                let slot = c.slot().unwrap_or(0);
                match open(b, &all).ok_or_else(|| "could not open the keyboard".to_string()).and_then(|h| send(b, &h, &[command(b, 0x13), slot], false)) {
                    Ok(()) => {
                        crate::lock(&OWN).entry(g.name.clone()).or_default().slot = Some(slot);
                        own.reloaded = true;
                    }
                    Err(e) => log!("gear: {}: C{}: {e}", g.name, slot + 1),
                }
            }
            if own.reloaded {
                sent.entry(g.name.clone()).and_modify(|s| s.pid = 0);
            }
            let bright = bright.filter(|&l| own.level != Some(l) || sent.get(&g.name).is_none_or(|s| s.pid != pid));
            let changed = changes(&want, sent.get(&g.name), &c.profiles);
            let rapid = has_rapid(b) && rapid_changes(&want, sent.get(&g.name), &c.profiles);
            if changed.0 || changed.1 || rapid || bright.is_some() {
                if changed.1 && want.actuation.is_none() {
                    g.stored_actuation = gg_actuation(first); // GG may have stored something else since
                    stored.insert(g.name.clone(), g.stored_actuation.clone());
                }
                let done = open(b, &all).ok_or_else(|| "could not open the keyboard".to_string()).and_then(|h| {
                    apply(b, &h, &want, changed, &g.stored_actuation)?;
                    if rapid {
                        for f in rapid_frames(b, &want.rapid.clone().unwrap_or_default()) {
                            send(b, &h, &f, true).map_err(|e| format!("rapid trigger: {e}"))?;
                        }
                    }
                    if let Some(l) = bright {
                        // The 1 says that the level is to be set; the other lighting settings stay.
                        send(b, &h, &[command(b, 0x20), l, 1], false)?;
                        crate::lock(&OWN).entry(g.name.clone()).or_default().level = Some(l);
                    }
                    Ok(())
                });
                if let Err(e) = &done {
                    log!("gear: {}: {e}", g.name);
                }
                g.error = done.err();
                if g.error.is_some() {
                    links.remove(&g.name); // look again whether it is there, and through which id
                } else {
                    crate::keys::lights_sent();
                    sent.insert(g.name.clone(), want);
                }
            }
        }
        // Until the next look: 5 s, or sooner when settings change, a linked app comes or goes, or
        // something did not reach a keyboard.
        let until = Instant::now() + Duration::from_secs(if list.iter().any(|g| g.error.is_some()) { 1 } else { 5 });
        *crate::lock(&GEAR) = list;
        crate::config::touch();
        let mut again = 0;
        while Instant::now() < until {
            let mut changed = crate::lock(&CHANGED);
            if !*changed && !LOOK.load(SeqCst) {
                let wait = if again > 0 { Duration::from_millis(30) } else { Duration::from_secs(1) };
                changed = WAKE.wait_timeout(changed, wait).unwrap_or_else(std::sync::PoisonError::into_inner).0;
            }
            let woken = std::mem::take(&mut *changed);
            drop(changed);
            // Windows tells it a little before the new window can be asked for.
            again = if LOOK.swap(false, SeqCst) { 5 } else { again.max(1) - 1 };
            let other = look_in_front(state);
            crate::remap::update(state);
            if other || woken {
                break;
            }
        }
    }
}

/// The keyboard of the hands-on tests (bench.rs), through the link it answers on. Only the one model that
/// rapid trigger is published for, and only commands this file already has.
pub struct TestKeyboard {
    pub name: String,
    board: &'static Board,
    hid: Hid,
}

impl TestKeyboard {
    pub fn open() -> Option<TestKeyboard> {
        let all = hid::interfaces();
        let ids: Vec<u16> = all.iter().map(|i| i.pid).collect();
        rows(&ids).into_iter().filter(|b| has_rapid(b)).find_map(|board| {
            let hid = open(board, &all)?;
            battery(board, &hid)?;
            let name = all.iter().filter(|i| i.pid == board.pid).find_map(|i| hid::product_name(&i.path))?;
            Some(TestKeyboard { name: name.trim_start_matches("SteelSeries ").to_string(), board, hid })
        })
    }

    pub fn radio(&self) -> bool {
        self.board.family == Family::Radio
    }

    pub fn battery(&self) -> Option<(u8, bool)> {
        battery(self.board, &self.hid)
    }

    /// A rainbow over the keys, `step` further along. Every step is equally bright.
    pub fn rainbow(&self, step: usize) -> Result<u32, String> {
        send_tries(self.board, &self.hid, &light_frame(self.board, &rainbow(&light_keys(self.board), step)), true)
    }

    /// Rapid trigger for these keys (tenths of a mm), off for all others.
    pub fn rapid(&self, set: &BTreeMap<u8, u8>) -> Result<(), String> {
        rapid_frames(self.board, set).iter().try_for_each(|f| send(self.board, &self.hid, f, true))
    }

    /// Actuation points (tenths of a mm), 1.8 mm for all others.
    pub fn actuation(&self, set: &BTreeMap<u8, u8>) -> Result<(), String> {
        let frame = actuation_frame(self.board, set).ok_or("no actuation table for this keyboard")?;
        send(self.board, &self.hid, &frame, true)
    }

    /// The colors of a profile again, as `watch` sends them: bright, because the keyboard dims them itself.
    pub fn colors(&self, light: Option<&Light>) -> Result<(), String> {
        let light = light.map(|l| Light { brightness: 100, ..l.clone() });
        apply(self.board, &self.hid, &Sent { light, ..Default::default() }, (true, false), &BTreeMap::new())
    }

    /// Its screen, over a connection of its own.
    pub fn screen(&self) -> Option<ScreenLink> {
        Some(ScreenLink { pid: self.board.pid, board: self.board, hid: open(self.board, &hid::interfaces())?, commands: screen_commands(self.board)? })
    }
}

fn rainbow(keys: &[u8], step: usize) -> Light {
    let color = |i: usize| {
        // Two neighbours of red, green and blue share 255 between them.
        let at = (i * 9 + step * 6) % 765;
        let mut c = [0u8; 3];
        (c[at / 255], c[(at / 255 + 1) % 3]) = (255 - (at % 255) as u8, (at % 255) as u8);
        format!("{:02x}{:02x}{:02x}", c[0], c[1], c[2])
    };
    Light { brightness: 100, keys: keys.iter().enumerate().map(|(i, k)| (*k, color(i))).collect() }
}

/// For `open-sonar gear`: print what is plugged in (reads only).
pub fn print() {
    let all = hid::interfaces();
    let names: HashMap<u16, String> = all.iter().filter_map(|i| Some((i.pid, hid::product_name(&i.path)?))).collect();
    let ids: Vec<u16> = all.iter().map(|i| i.pid).collect();
    for g in recognise(&ids, &names) {
        println!("{} [{:?}] ids {} color keys {} actuation keys {} supported {}", g.name, g.kind, g.ids.join(", "), g.light_keys.len(), g.actuation_keys.len(), g.supported);
    }
    for b in BOARDS.iter().filter(|b| ids.contains(&b.pid)) {
        let bat = open(b, &all).map(|h| battery(b, &h));
        println!("  {:04x} {:?}: control interface {}, battery {:?}", b.pid, b.family, if bat.is_some() { "found" } else { "missing" }, bat.flatten());
    }
    for i in &all {
        println!("  {:04x} {}", i.pid, hid::describe(&i.path).unwrap_or_else(|| "could not be opened".into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn by_pid(pid: u16) -> &'static Board {
        BOARDS.iter().find(|b| b.pid == pid).unwrap()
    }

    #[test]
    fn shortcut_lights_leave_only_the_useful_keys() {
        let mut l = Light { brightness: 80, keys: BTreeMap::from([(4, "ff8000".into()), (6, "00ff00".into())]) };
        shortcut_colors(&mut l, &[4, 6, 7], &[6].into());
        assert_eq!((l.keys[&4].as_str(), l.keys[&6].as_str(), l.keys[&7].as_str(), l.brightness), ("120900", "ffffff", "121212", 80));
    }

    #[test]
    fn every_board_fits_its_report() {
        for b in BOARDS {
            let keys = light_keys(b);
            let mut unique = keys.clone();
            unique.sort_unstable();
            unique.dedup();
            assert_eq!(unique.len(), keys.len(), "{:04x} lists a key twice", b.pid);
            assert!(light_frame(b, &Light::default()).len() < b.feature, "{:04x} colors", b.pid);
            if let Some(f) = actuation_frame(b, &BTreeMap::new()) {
                assert!(f.len() < b.feature, "{:04x} actuation", b.pid);
                assert_eq!(analog_keys(b).len(), 68, "{:04x}", b.pid);
            }
            assert_eq!(BOARDS.iter().filter(|o| o.pid == b.pid).count(), 1);
        }
    }

    #[test]
    fn frames_match_what_the_keyboard_uses() {
        // GG sends 85 keys to the 0x1646 (seen in its answers: 21 00 55).
        let mut light = Light::default();
        light.keys.insert(0x04, "ff8000".into());
        light.brightness = 50;
        let f = light_frame(by_pid(0x1646), &light);
        assert_eq!(f[..2], [0x21, 0x55]);
        let a = f[2..].chunks(4).find(|k| k[0] == 0x04).unwrap();
        assert_eq!(a, [0x04, 0x7f, 0x40, 0x00]);
        assert_eq!(light_frame(by_pid(0x1644), &light)[0], 0x61);
        assert_eq!(light_frame(by_pid(0x1628), &light)[..2], [0x40, 0x54]);
        // GG's stored 1.8 mm on the 0x1646 is press 41, reset 38.
        let f = actuation_frame(by_pid(0x1646), &BTreeMap::from([(0x05, 30)])).unwrap();
        assert_eq!(f[..9], [0x2f, 0x00, 0x44, 0x04, 41, 38, 0x05, 122, 112]);
        assert_eq!(actuation_frame(by_pid(0x1628), &BTreeMap::new()).unwrap()[..4], [0x38, 0x61, 0x44, 0x00]);
        assert_eq!(actuation_frame(by_pid(0x1610), &BTreeMap::new()), None);
    }

    #[test]
    fn actuation_tables_are_whole() {
        for (points, n) in [(TKL_2022, 40), (TKL_2024, 40), (MINI_WIRELESS, 40), (TKL_WIRELESS_2024, 39)] {
            let s = steps(points);
            assert_eq!(s.len(), n);
            assert!(s.windows(2).all(|w| w[0].0 < w[1].0 && w[0].1 <= w[1].1), "rising");
            assert!(s.iter().all(|s| s.2 <= s.1), "a key resets no later than it presses");
        }
        assert_eq!(tenths(TKL_WIRELESS_2024, 41, 38), 18);
        assert_eq!(raw(TKL_WIRELESS_2024, 11), raw(TKL_WIRELESS_2024, 10), "no 1.1 mm step: the nearest");
    }

    #[test]
    fn switching_leaves_nothing_behind() {
        let set = Sent { pid: 1, light: Some(Light::default()), actuation: Some(BTreeMap::from([(4, 2)])), rapid: None };
        let unset = Sent { pid: 1, ..Default::default() };
        let profiles = [
            GearProfile { light: set.light.clone(), actuation: set.actuation.clone(), ..Default::default() },
            GearProfile::default(),
        ];
        assert_eq!(changes(&unset, Some(&set), &profiles), (true, true), "the keyboard's own settings come back");
        assert_eq!(changes(&set, Some(&unset), &profiles), (true, true));
        assert_eq!(changes(&set, Some(&set), &profiles), (false, false));
        let half = Sent { actuation: None, ..set.clone() };
        assert_eq!(changes(&half, Some(&set), &profiles), (false, true), "only what differs");
        // After a restart, a sleep or GG it is not known what the keyboard has.
        assert_eq!(changes(&unset, None, &profiles), (true, true));
        assert_eq!(changes(&unset, Some(&Sent { pid: 0, ..set.clone() }), &profiles[1..]), (true, true), "sent earlier by a profile that is gone");
        assert_eq!(changes(&set, Some(&Sent { pid: 0, ..set.clone() }), &profiles), (true, true));
        assert_eq!(changes(&unset, None, &profiles[1..]), (false, false), "never set here: left alone");
    }

    #[test]
    fn brightness_levels() {
        assert_eq!([0, 1, 14, 15, 95, 100].map(level), [0, 1, 1, 2, 10, 10], "only 0 is off");
    }

    #[test]
    fn the_keyboards_own_shortcuts_change_the_settings() {
        let s = crate::engine::tests::state();
        let lit = |n: &str| GearProfile { name: n.into(), light: Some(Light::default()), ..Default::default() };
        let c = crate::config::GearConfig { active: "A".into(), profiles: vec![lit("A"), lit("B"), GearProfile { name: "C".into(), ..Default::default() }] };
        crate::lock(&s).config.gear.insert("Keys Board".into(), c);
        let after = |what, value| {
            pressed(&s, "Keys Board", what, value);
            let c = crate::lock(&s).config.gear["Keys Board"].clone();
            (c.active, c.profiles.iter().map(|p| p.light.as_ref().map(|l| l.brightness)).collect::<Vec<_>>())
        };
        let bright = vec![Some(100), Some(100), None];
        assert_eq!(after(0x13, 1), ("B".into(), bright.clone()));
        assert_eq!(after(0x13, 2), ("C".into(), bright.clone()));
        assert_eq!(after(0x13, 3), ("A".into(), bright.clone()), "after the last one, the first");
        assert_eq!(after(0x20, 3), ("A".into(), vec![Some(30), Some(30), None]), "one level for all; unset colors stay unset");
        assert_eq!(after(0x20, 11), after(0x55, 1), "anything else changes nothing");
        assert_eq!(after(0x13, 9).0, "A");
        let own = crate::lock(&OWN)["Keys Board"];
        assert_eq!((own.level, own.slot, own.reloaded), (Some(3), Some(3), true));
        pressed(&s, "Unknown Board", 0x13, 1);
    }

    #[test]
    fn gg_configurations_become_profiles() {
        let b = by_pid(0x1646);
        let s = serde_json::json!({ "hall_thresholds": { "keys": [
            { "hid": 4, "h": 122, "l": 112 }, { "hid": 5, "h": 41, "l": 38 }, { "hid": 0x3a, "h": 41, "l": 38 }, { "hid": 6 }, { "hid": 999, "h": 1, "l": 1 },
        ] } });
        let p = gg_profile(b, "fps".into(), &s);
        assert_eq!((p.name.as_str(), &p.light, p.apps.len()), ("fps", &None, 0));
        assert_eq!(p.actuation, Some(BTreeMap::from([(4, 30), (5, 18)])), "F1 has no adjustable switch; broken entries are skipped");
        assert_eq!(gg_profile(b, "x".into(), &serde_json::json!({})).actuation, None);
        assert_eq!(gg_profile(by_pid(0x1610), "x".into(), &s).actuation, None, "no actuation known for this board");
        assert_eq!((gg_id(by_pid(0x1644)), gg_id(b)), (0x1646, 0x1646));
    }

    #[test]
    fn one_device_per_name() {
        let names = HashMap::from([(0x1644, "Apex Pro TKL Wireless Gen 3".to_string()), (0x1646, "Apex Pro TKL Wireless Gen 3".into()), (0x22a1, "Arctis Nova 7".into()), (0x1870, "SteelSeries Rival 3 Gen 2".into())]);
        let g = recognise(&[0x1644, 0x1644, 0x1646, 0x22a1, 0x1870, 0x9999], &names);
        let short: Vec<_> = g.iter().map(|g| (g.name.as_str(), g.kind, g.ids.len(), g.supported)).collect();
        assert_eq!(short, [
            ("Apex Pro TKL Wireless Gen 3", Kind::Keyboard, 2, true),
            ("Arctis Nova 7", Kind::Headset, 1, true),
            ("Rival 3 Gen 2", Kind::Mouse, 1, false),
            ("SteelSeries device 9999", Kind::Other, 1, false),
        ]);
    }

    /// Needs a keyboard: `cargo test hardware -- --ignored --nocapture`. Turns every key orange and
    /// resends the actuation GG has stored (skipped if there is none), and checks the answers.
    #[test]
    #[ignore]
    fn hardware_accepts_frames() {
        let all = hid::interfaces();
        let (b, h) = BOARDS.iter().filter_map(|b| Some((b, open(b, &all)?))).find(|(b, h)| !matches!(b.family, Family::Cable | Family::Radio) || battery(b, h).is_some()).expect("no supported keyboard");
        let mut light = Light::default();
        light.keys.extend(light_keys(b).into_iter().map(|k| (k, "ff8a3d".to_string())));
        for (what, frame) in [("colors", Some(light_frame(b, &light))), ("actuation", actuation_frame(b, &gg_actuation(b)).filter(|_| !gg_actuation(b).is_empty()))] {
            let Some(frame) = frame else { continue };
            assert_eq!(h.feature(&frame), Ok(()), "{what}");
            let r = h.reply(frame[0]);
            println!("{:04x} {what}: {:02x?} -> {:02x?}", b.pid, &frame[..9], r.as_ref().map(|r| &r[..4]));
            assert_eq!(r.unwrap()[1], 0, "{what}");
        }
    }

    #[test]
    fn battery_levels() {
        assert_eq!(decode_battery(0x95), Some((100, true)));
        assert_eq!(decode_battery(0x0b), Some((50, false)));
        assert_eq!(decode_battery(0), None);
        assert_eq!(decode_battery(0x7f), None);
    }

    #[test]
    fn colors_of_every_key_and_brightness() {
        let b = by_pid(0x1646);
        let rgb = |light: &Light, key: u8| light_frame(b, light)[2..].chunks(4).find(|k| k[0] == key).unwrap()[1..].to_vec();
        let mut light = Light { brightness: 100, keys: BTreeMap::from([(0x04, "102030".into()), (0x05, "junk".into())]) };
        assert_eq!(rgb(&light, 0x04), [0x10, 0x20, 0x30]);
        assert_eq!((rgb(&light, 0x05), rgb(&light, 0x06)), (vec![255; 3], vec![255; 3]), "unreadable or not set: white");
        light.brightness = 0;
        assert!(light_frame(b, &light)[2..].chunks(4).all(|k| k[1..] == [0; 3]));
        light.brightness = 255; // a hand-edited config
        assert_eq!(rgb(&light, 0x04), [0x10, 0x20, 0x30], "never above full");
    }

    #[test]
    fn receiver_commands_are_the_cable_ones_with_bit_40() {
        for (cable, radio) in [(0x1626, 0x1624), (0x1632, 0x1630), (0x1646, 0x1644)] {
            let (cable, radio) = (by_pid(cable), by_pid(radio));
            assert_eq!((cable.family, radio.family), (Family::Cable, Family::Radio));
            assert_eq!(light_off_command(radio), light_off_command(cable) | 0x40);
            let set = BTreeMap::from([(0x04, 5)]);
            for (mut c, r) in [
                (light_frame(cable, &Light::default()), light_frame(radio, &Light::default())),
                (actuation_frame(cable, &set).unwrap(), actuation_frame(radio, &set).unwrap()),
            ] {
                c[0] |= 0x40;
                assert_eq!(c, r, "{:04x}", radio.pid);
            }
        }
        assert_eq!([0x1610, 0x1628, 0x1646].map(|p| light_off_command(by_pid(p))), [0x3b, 0x41, 0x22]);
    }

    #[test]
    fn stored_actuation_survives_the_round_trip() {
        for b in BOARDS {
            let Some(points) = b.points else { continue };
            for (mm, _, _) in steps(points) {
                let (press, reset) = raw(points, mm);
                assert_eq!(raw(points, tenths(points, press, reset)), (press, reset), "{:04x} at {mm}", b.pid);
            }
            // Keys that are not set get 1.8 mm, never 0 (a key that fires by itself).
            let f = actuation_frame(b, &BTreeMap::new()).unwrap();
            let keys = &f[f.len() - 68 * 3..];
            let (press, reset) = raw(points, 18);
            assert!(press > 0 && keys.chunks(3).all(|k| k[1..] == [press, reset]), "{:04x}", b.pid);
        }
    }

    #[test]
    fn controls_only_where_they_are_known() {
        let of = |ids: &[u16], name: &str| recognise(ids, &ids.iter().map(|i| (*i, name.to_string())).collect()).remove(0);
        let g = of(&[0x1646, 0x1644], "Apex Pro TKL Wireless Gen 3");
        assert_eq!((g.light_keys.len(), g.actuation_keys.len(), g.tested), (85, 68, true));
        let g = of(&[0x1634], "Apex 9 TKL");
        assert!(!g.light_keys.is_empty() && g.actuation_keys.is_empty() && g.supported && !g.tested, "colors only");
        let g = of(&[0x9999], "SteelSeries Apex Future");
        assert_eq!((g.name.as_str(), g.kind), ("Apex Future", Kind::Keyboard));
        assert!(g.light_keys.is_empty() && g.actuation_keys.is_empty() && !g.supported, "a new board is listed, not written to");
        assert_eq!(kind("Arctis Prime"), Kind::Headset, "not the Prime mouse");
        assert_eq!(kind("Prime Mini"), Kind::Mouse);
        // Cable first when both are there, whatever order Windows lists them in.
        assert_eq!(rows(&[0x1644, 0x1646]).iter().map(|b| b.pid).collect::<Vec<_>>(), [0x1646, 0x1644]);
    }

    #[test]
    fn pictures_fit_every_screen() {
        for b in BOARDS {
            if let Some(c) = screen_commands(b) {
                assert!(c.show.len() + 640 < b.feature, "{:04x}", b.pid);
            }
        }
        assert!([0x1626, 0x1648, 0x1634].iter().all(|&p| screen_commands(by_pid(p)).is_none()), "no screen");
        assert_eq!(screen_commands(by_pid(0x1644)).unwrap().show, [0x4a]);
        let mut rows = vec![0u8; 640];
        rows[0] = 0x80; // top left
        rows[639] = 0x01; // bottom right
        rows[16 * 9] = 0x40; // x 1, y 9
        let c = columns(&rows);
        assert_eq!((c[0], c[639], c[129]), (1, 0x80, 2));
        assert_eq!(c.iter().map(|b| b.count_ones()).sum::<u32>(), 3);
    }

    #[test]
    fn a_screen_follows_the_link() {
        let mut g = recognise(&[0x1644, 0x1646], &HashMap::from([(0x1644, "Apex".into()), (0x1646, "Apex".into())])).remove(0);
        assert!(has_screen(&g));
        assert_eq!(screen_id(&g), None, "off or asleep");
        g.link = Some("receiver");
        assert_eq!(screen_id(&g), Some(0x1644));
        g.link = Some("cable");
        assert_eq!(screen_id(&g), Some(0x1646));
    }

    #[test]
    fn a_moving_rainbow_is_as_bright_as_a_still_one() {
        let keys = light_keys(by_pid(0x1644));
        let (a, b) = (rainbow(&keys, 0), rainbow(&keys, 1));
        assert!(a.keys.len() == keys.len() && a.keys.iter().zip(&b.keys).all(|(x, y)| x != y), "every key changes");
        for step in [0, 1, 77, 100_000] {
            let l = rainbow(&keys, step);
            assert!(keys.iter().all(|k| l.rgb(*k).iter().map(|c| *c as u32).sum::<u32>() == 255), "step {step}");
        }
    }

    #[test]
    fn rapid_trigger_is_only_sent_once_it_was_set() {
        let b = BOARDS.iter().find(|b| b.pid == 0x1644).unwrap();
        let [far, on] = rapid_frames(b, &[(4, 1), (26, 40)].into());
        let n = analog_keys(b).len();
        assert_eq!((far[0], far[1] as usize, far.len()), (0x77, n, 2 + 2 * n));
        assert_eq!((on[0], on[1] as usize, on.len()), (0x76, n, 2 + 2 * n));
        let value = |f: &[u8], k: u8| f[2..].chunks(2).find(|c| c[0] == k).unwrap()[1];
        assert_eq!([value(&far, 4), value(&far, 26), value(&far, 5)], [1, 40, 2]);
        assert_eq!([value(&on, 4), value(&on, 26), value(&on, 5)], [1, 1, 0]);
        assert_eq!(BOARDS.iter().filter(|b| has_rapid(b)).count(), 2, "not on models nobody published it for");

        let plain = [GearProfile::default()];
        let with = [GearProfile { rapid: Some([(4, 1)].into()), ..Default::default() }];
        let want = |rapid: Option<BTreeMap<u8, u8>>| Sent { pid: 1, rapid, ..Default::default() };
        assert!(!rapid_changes(&want(None), None, &plain), "never set: no command");
        assert!(!rapid_changes(&want(None), Some(&want(None)), &plain));
        assert!(rapid_changes(&want(None), Some(&want(with[0].rapid.clone())), &plain), "turned off");
        assert!(rapid_changes(&want(None), None, &with), "another profile may have set it before");
    }
}

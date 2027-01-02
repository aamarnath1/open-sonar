//! The EQ stored in a Gen 2 Arctis Nova 7: three separate ones, for 2.4 GHz, Bluetooth and the mic.
//! Reading, writing (`store`, for the app), and the steps that prove it on a real headset (run by hand, see bench.rs).
//! The format and where it is from: docs/GEAR.md, "Headset EQ".

use crate::headset::Headset;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

/// Models both sources list with this format. Nothing here is sent to any other.
const GEN2: [u16; 6] = [0x22a1, 0x227e, 0x229e, 0x22a5, 0x22a9, 0x22ad];

pub fn gen2(pid: u16) -> bool {
    GEN2.contains(&pid)
}

pub const SLOTS: [&str; 3] = ["2.4 GHz", "Bluetooth", "mic"];

const READ_BANDS: u8 = 0x32;
const READ_NAME: u8 = 0xa6;
const WRITE_BANDS: u8 = 0x33;
const WRITE_NAME: u8 = 0xa7;
const COMMIT: u8 = 0x27;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    pub hz: u16,
    /// 1 peak, 4 low shelf, 5 high shelf; 0-6 exist.
    pub kind: u8,
    /// Tenths of a dB.
    pub gain: i8,
    /// Thousandths.
    pub q: u16,
}

impl Band {
    fn check(&self) -> Result<(), String> {
        let ok = (20..=20_000).contains(&self.hz) && self.kind <= 6 && (-120..=120).contains(&self.gain) && (200..=10_000).contains(&self.q);
        ok.then_some(()).ok_or_else(|| format!("{self:?} makes no sense"))
    }
}

/// What one slot holds.
#[derive(Clone, Debug, PartialEq)]
pub struct Curve {
    /// 0 = one of the headset's own presets, 1 = custom.
    pub custom: u8,
    pub name: Vec<u8>,
    pub bands: [Band; 10],
}

impl Curve {
    /// From the replies to `A6 slot` and `32 slot`. Err if they are not what the format says.
    fn parse(slot: u8, name: &[u8], bands: &[u8]) -> Result<Curve, String> {
        if name.len() < 4 || name[..2] != [READ_NAME, slot] || name[2] > 1 {
            return Err(format!("the name reply makes no sense: {}", hex(name)));
        }
        if bands.len() < 62 || bands[..2] != [READ_BANDS, slot] {
            return Err(format!("the bands reply makes no sense: {}", hex(bands)));
        }
        let text: Vec<u8> = name[3..].iter().copied().take_while(|&b| b != 0).collect();
        let band = |i: usize| {
            let b = &bands[2 + i * 6..];
            Band { hz: u16::from_le_bytes([b[0], b[1]]), kind: b[2], gain: b[3] as i8, q: u16::from_le_bytes([b[4], b[5]]) }
        };
        let c = Curve { custom: name[2], name: text, bands: std::array::from_fn(band) };
        c.bands.iter().try_for_each(Band::check)?;
        Ok(c)
    }

    /// The three commands that store it: name, bands, done.
    fn frames(&self, slot: u8) -> Result<[Vec<u8>; 3], String> {
        self.bands.iter().try_for_each(Band::check)?;
        if slot as usize >= SLOTS.len() || self.custom > 1 || self.name.len() > 60 {
            return Err("not a curve this headset can store".into());
        }
        let mut name = vec![WRITE_NAME, slot, self.custom];
        name.extend(&self.name);
        let mut bands = vec![WRITE_BANDS, slot];
        for b in &self.bands {
            let ([f0, f1], [q0, q1]) = (b.hz.to_le_bytes(), b.q.to_le_bytes());
            bands.extend([f0, f1, b.kind, b.gain as u8, q0, q1]);
        }
        Ok([name, bands, vec![COMMIT]])
    }

    /// From a preset's bands (the headset has ten, and no band can be off). Err if it cannot play one of them.
    pub fn from_bands(name: &str, from: &[dsp::Band]) -> Result<Curve, String> {
        let mut c = Curve::flat();
        c.custom = 1;
        c.name = name.chars().filter(|c| c.is_ascii() && !c.is_ascii_control()).take(30).collect::<String>().trim().into();
        if c.name.is_empty() {
            c.name = b"open-sonar".to_vec();
        }
        for (to, b) in c.bands.iter_mut().zip(from) {
            let kind = match b.filter {
                dsp::Filter::Peaking => 1,
                dsp::Filter::LowShelf => 4,
                dsp::Filter::HighShelf => 5,
                _ if !b.enabled => 1,
                _ => return Err("this preset has a low-pass or high-pass band, which the headset cannot store".into()),
            };
            let gain = if b.enabled { b.gain.clamp(-12.0, 12.0) } else { 0.0 };
            *to = Band { hz: b.frequency.clamp(20.0, 20_000.0).round() as u16, kind, gain: (gain * 10.0).round() as i8, q: (b.q.clamp(0.2, 10.0) * 1000.0).round() as u16 };
        }
        c.make_room();
        Ok(c)
    }

    /// The most it boosts any tone, in dB.
    fn peak(&self) -> f32 {
        const RATE: f32 = 48_000.0;
        let filter = |kind| match kind {
            4 => dsp::Filter::LowShelf,
            5 => dsp::Filter::HighShelf,
            _ => dsp::Filter::Peaking,
        };
        let bands = self.bands.map(|b| dsp::Biquad::new(&dsp::Band { enabled: true, filter: filter(b.kind), frequency: b.hz as f32, gain: b.gain as f32 / 10.0, q: b.q as f32 / 1000.0 }, RATE, 1));
        // 20 Hz to 20 kHz in steps of a tenth of an octave.
        (0..=100).map(|i| 20.0 * 2f32.powf(i as f32 / 10.0)).map(|hz| bands.iter().map(|b| b.gain_at(hz, RATE)).sum()).fold(0.0, f32::max)
    }

    /// Music is often as loud as it can be, and the headset has no overall level to lower: a boost would distort.
    /// So a band that does nothing becomes a shelf from 20 Hz up that takes the boost off everything.
    fn make_room(&mut self) {
        let Some(free) = self.bands.iter().position(|b| b.gain == 0) else { return };
        for _ in 0..4 {
            let over = (self.peak() * 10.0).ceil() as i8; // the shelf does less in the lowest bass, so look again
            if over <= 0 {
                break;
            }
            self.bands[free] = Band { hz: 20, kind: 5, gain: self.bands[free].gain.saturating_sub(over).max(-120), q: 707 };
        }
    }

    /// As a new headset has it.
    pub fn flat() -> Curve {
        let bands = [32, 64, 125, 250, 500, 1000, 2000, 4000, 8000, 16_000].map(|hz| Band { hz, kind: 1, gain: 0, q: 1414 });
        Curve { custom: 0, name: b"Flat".to_vec(), bands }
    }

    /// Much bass, little else: easy to recognise, and not louder for the ears than flat.
    pub fn strong_bass() -> Curve {
        let band = |(hz, gain)| Band { hz, kind: 1, gain, q: 1410 };
        let bands = [(31, 60), (62, 60), (125, 60), (250, 0), (500, -100), (1000, -100), (2000, -100), (4000, -100), (8000, -100), (16_000, -100)].map(band);
        Curve { custom: 1, name: b"open-sonar".to_vec(), bands }
    }

    pub fn show(&self) -> String {
        let bands: Vec<String> = self.bands.iter().map(|b| format!("{} Hz {:+.1}", b.hz, b.gain as f32 / 10.0)).collect();
        format!("\"{}\"{}: {}", String::from_utf8_lossy(&self.name), if self.custom == 1 { " (custom)" } else { "" }, bands.join(", "))
    }
}

/// The way to a headset; a made-up one in the tests.
pub trait Link {
    fn pid(&self) -> u16;
    fn send(&self, frame: &[u8]) -> Result<(), String>;
    /// The reply to a question about one slot.
    fn ask(&self, command: u8, slot: u8) -> Result<Vec<u8>, String>;
    /// Until the headset has taken in what was sent.
    fn settle(&self) {}
}

impl Link for Headset {
    fn pid(&self) -> u16 {
        self.pid
    }

    fn send(&self, frame: &[u8]) -> Result<(), String> {
        if frame.len() >= self.out_len {
            return Err("the headset takes shorter commands than expected".into()); // `write` would cut it
        }
        self.write(frame).map_err(|()| "the headset did not take a command".to_string())?;
        std::thread::sleep(Duration::from_millis(50)); // SteelSeries' own pause is said to be 30 ms
        Ok(())
    }

    fn ask(&self, command: u8, slot: u8) -> Result<Vec<u8>, String> {
        self.flush();
        self.send(&[command, slot])?;
        self.reply(command).map_err(|()| format!("no answer to {command:02x} for {}", SLOTS[slot as usize]))
    }

    fn settle(&self) {
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// The two replies for one slot, as they came.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Raw {
    name: String,
    bands: String,
}

impl Raw {
    fn curve(&self, slot: u8) -> Result<Curve, String> {
        Curve::parse(slot, &unhex(&self.name)?, &unhex(&self.bands)?)
    }
}

pub fn backup_file() -> std::path::PathBuf {
    crate::config::dir("APPDATA").join("headset-eq-backup.json")
}

/// What the headset held before open-sonar wrote anything, and which steps have been proven since.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Backup {
    pid: String,
    slots: Vec<Raw>,
    /// Its own values were written back and read the same.
    #[serde(default)]
    pub written_back: bool,
    /// The strong curve was heard over 2.4 GHz.
    #[serde(default)]
    pub heard: bool,
}

impl Backup {
    pub fn load(path: &Path) -> Result<Backup, String> {
        let text = std::fs::read_to_string(path).map_err(|_| "there is no backup yet: run headset-backup first".to_string())?;
        let b: Backup = serde_json::from_str(&text).map_err(|e| format!("the backup cannot be read: {e}"))?;
        b.curves()?;
        Ok(b)
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let _ = std::fs::create_dir_all(path.parent().unwrap_or(path));
        std::fs::write(path, serde_json::to_string_pretty(self).unwrap_or_default()).map_err(|e| format!("could not save the backup: {e}"))
    }

    pub fn curves(&self) -> Result<Vec<Curve>, String> {
        if self.slots.len() != SLOTS.len() {
            return Err("the backup is not whole".into());
        }
        self.slots.iter().zip(0..).map(|(r, slot)| r.curve(slot)).collect()
    }
}

/// Read all three slots. Err, with the raw replies, if one is missing or makes no sense.
fn read(h: &impl Link) -> Result<Vec<Raw>, String> {
    if !GEN2.contains(&h.pid()) {
        return Err(format!("{:04x} is not a headset this is known for: nothing was sent", h.pid()));
    }
    (0..SLOTS.len() as u8)
        .map(|slot| {
            let raw = Raw { name: hex(&h.ask(READ_NAME, slot)?), bands: hex(&h.ask(READ_BANDS, slot)?) };
            raw.curve(slot).map_err(|e| format!("{}: {e}", SLOTS[slot as usize]))?;
            Ok(raw)
        })
        .collect()
}

/// Step 1: only read, twice.
pub fn read_twice(h: &impl Link) -> Result<Backup, String> {
    let (slots, again) = (read(h)?, read(h)?);
    if slots != again {
        return Err(format!("two readings differ:\n{slots:?}\n{again:?}"));
    }
    Ok(Backup { pid: format!("{:04x}", h.pid()), slots, written_back: false, heard: false })
}

/// Write one slot, then read all three: that one has to be `curve`, the others as in `rest`.
fn write(h: &impl Link, slot: u8, curve: &Curve, rest: &[Curve]) -> Result<(), String> {
    if !GEN2.contains(&h.pid()) {
        return Err(format!("{:04x} is not a headset this is known for: nothing was sent", h.pid()));
    }
    for f in curve.frames(slot)? {
        h.send(&f)?;
    }
    h.settle();
    let now = read(h)?;
    for (i, raw) in now.iter().enumerate() {
        let (now, want) = (raw.curve(i as u8)?, if i == slot as usize { curve } else { &rest[i] });
        if now != *want {
            return Err(format!("after writing {}, {} holds {} and not {}", SLOTS[slot as usize], SLOTS[i], now.show(), want.show()));
        }
    }
    Ok(())
}

/// What the page shows about one slot.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Stored {
    pub name: String,
    pub flat: bool,
}

/// What the headset holds for 2.4 GHz and Bluetooth.
pub fn stored(h: &impl Link) -> Result<Vec<Stored>, String> {
    let all = read(h)?;
    let show = |(slot, raw): (u8, &Raw)| raw.curve(slot).map(|c| Stored { name: String::from_utf8_lossy(&c.name).into(), flat: c.bands.iter().all(|b| b.gain == 0) });
    (0..).zip(&all[..2]).map(show).collect()
}

/// Write one slot for good. Keeps a backup of what the headset had before the first time, checks that only this slot
/// changed, and puts everything back if not.
pub fn store(h: &impl Link, slot: u8, curve: &Curve, backup: &Path) -> Result<(), String> {
    if !backup.exists() {
        read_twice(h)?.save(backup)?;
    }
    let before: Vec<Curve> = read(h)?.iter().zip(0..).map(|(r, slot)| r.curve(slot)).collect::<Result<_, _>>()?;
    if let Err(e) = write(h, slot, curve, &before) {
        let back = (0..).zip(&before).try_for_each(|(slot, c)| write(h, slot, c, &before));
        return Err(if back.is_ok() { format!("{e}. The old EQ is back") } else { format!("{e}. The old EQ could NOT be put back: run open-sonar-cli test headset-restore") });
    }
    h.send(&[crate::headset::SAVE]) // so that it is still there after turning the headset off
}

fn same_headset(h: &impl Link, b: &Backup) -> Result<(), String> {
    (b.pid == format!("{:04x}", h.pid())).then_some(()).ok_or_else(|| "the backup is from another headset".into())
}

/// The headset still holds what the backup says. Anything else is not overwritten.
fn untouched(h: &impl Link, b: &Backup) -> Result<Vec<Curve>, String> {
    same_headset(h, b)?;
    if read_twice(h)?.slots != b.slots {
        return Err("the headset no longer holds what is in the backup. Put it back with headset-restore, or, if you changed it yourself, rename the backup and make a new one".into());
    }
    b.curves()
}

/// Step 2: write each slot's own values back and compare.
pub fn write_back(h: &impl Link, b: &Backup) -> Result<(), String> {
    let own = untouched(h, b)?;
    (0..).zip(&own).try_for_each(|(slot, c)| write(h, slot, c, &own))
}

/// Step 3 (2.4 GHz) and 4 (Bluetooth): a strong curve, `listen`, and the old one back.
/// `listen` says whether to put it back now.
pub fn strong_curve(h: &impl Link, b: &Backup, slot: u8, listen: impl FnOnce() -> bool) -> Result<(), String> {
    if !b.written_back {
        return Err("first run headset-write-back".into());
    }
    if slot > 1 || slot == 1 && !b.heard {
        return Err("first run headset-bass 2.4ghz, and hear it".into());
    }
    let own = untouched(h, b)?;
    let done = write(h, slot, &Curve::strong_bass(), &own);
    if done.is_ok() && !listen() {
        return Ok(());
    }
    let back = restore(h, b);
    done.and(back)
}

/// Put all three back as the backup has them, whatever is there now.
pub fn restore(h: &impl Link, b: &Backup) -> Result<(), String> {
    same_headset(h, b)?;
    if !GEN2.contains(&h.pid()) {
        return Err("not a headset this is known for: nothing was sent".into());
    }
    let own = b.curves()?;
    for (slot, c) in (0..).zip(&own) {
        for f in c.frames(slot)? {
            h.send(&f)?;
        }
        h.settle();
    }
    if read(h)? != b.slots {
        return Err("the headset does not hold the backup after writing it. Run headset-restore again; GG can also set its EQ".into());
    }
    Ok(())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Result<Vec<u8>, String> {
    let digits: Option<Vec<u8>> = s.chars().map(|c| c.to_digit(16).map(|d| d as u8)).collect();
    digits.filter(|d| d.len() % 2 == 0).map(|d| d.chunks(2).map(|p| p[0] << 4 | p[1]).collect()).ok_or_else(|| "the backup is damaged".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// What a factory-fresh Gen 2 headset answers, as published in Arctis-Sound-Manager issue 146.
    fn factory(slot: u8) -> (Vec<u8>, Vec<u8>) {
        let mut name = vec![0xa6, slot, 0];
        name.extend(b"Flat");
        name.resize(64, 0);
        let mut bands = vec![0x32, slot];
        for hz in [[0x20, 0], [0x40, 0], [0x7d, 0], [0xfa, 0], [0xf4, 1], [0xe8, 3], [0xd0, 7], [0xa0, 0x0f], [0x40, 0x1f], [0x80, 0x3e]] {
            bands.extend([hz[0], hz[1], 1, 0, 0x86, 5]);
        }
        bands.resize(64, 0);
        (name, bands)
    }

    /// A headset that stores what it is sent, and can be made to misbehave.
    struct Fake {
        pid: u16,
        slots: RefCell<Vec<(Vec<u8>, Vec<u8>)>>,
        waiting: RefCell<Vec<Vec<u8>>>,
        sent: RefCell<Vec<Vec<u8>>>,
        asked: Cell<u32>,
        ignores_writes: bool,
        one_memory: bool,
        restless: bool,
    }

    fn fake() -> Fake {
        Fake { pid: 0x22a1, slots: RefCell::new((0..3).map(factory).collect()), waiting: Default::default(), sent: Default::default(), asked: Cell::new(0), ignores_writes: false, one_memory: false, restless: false }
    }

    impl Link for Fake {
        fn pid(&self) -> u16 {
            self.pid
        }
        fn send(&self, f: &[u8]) -> Result<(), String> {
            self.sent.borrow_mut().push(f.to_vec());
            if f == [0x09] {
                return Ok(());
            }
            self.waiting.borrow_mut().push(f.to_vec());
            if f == [0x27] {
                let w = std::mem::take(&mut *self.waiting.borrow_mut());
                let [name, bands, _] = w.as_slice() else { panic!("commit without name and bands: {w:02x?}") };
                assert_eq!((name[0], bands[0], name[1]), (0xa7, 0x33, bands[1]));
                for slot in 0..3u8 {
                    if !self.ignores_writes && (self.one_memory || slot == name[1]) {
                        let pad = |cmd: u8, f: &[u8]| {
                            let mut r = vec![cmd, slot];
                            r.extend(&f[2..]);
                            r.resize(64, 0);
                            r
                        };
                        self.slots.borrow_mut()[slot as usize] = (pad(0xa6, name), pad(0x32, bands));
                    }
                }
            }
            Ok(())
        }
        fn ask(&self, command: u8, slot: u8) -> Result<Vec<u8>, String> {
            self.asked.set(self.asked.get() + 1);
            let (name, mut bands) = self.slots.borrow()[slot as usize].clone();
            if self.restless {
                bands[5] = self.asked.get() as u8;
            }
            Ok(if command == 0xa6 { name } else { bands })
        }
    }

    #[test]
    fn replies_of_a_real_headset() {
        let (name, bands) = factory(0);
        let c = Curve::parse(0, &name, &bands).unwrap();
        assert_eq!((c.custom, c.name.as_slice()), (0, b"Flat".as_slice()));
        assert_eq!(c.bands.map(|b| b.hz), [32, 64, 125, 250, 500, 1000, 2000, 4000, 8000, 16000]);
        assert!(c.bands.iter().all(|b| (b.kind, b.gain, b.q) == (1, 0, 1414)));
        // Read back there after a custom curve was set: +10 dB is 64, -10 is 9c, -9.5 is a1.
        let mut set = bands.clone();
        (set[5], set[11], set[17]) = (0x64, 0x9c, 0xa1);
        assert_eq!(Curve::parse(0, &name, &set).unwrap().bands[..3].iter().map(|b| b.gain).collect::<Vec<_>>(), [100, -100, -95]);
    }

    #[test]
    fn replies_that_make_no_sense_are_refused() {
        let (name, bands) = factory(1);
        assert!(Curve::parse(1, &name, &bands).is_ok());
        assert!(Curve::parse(0, &name, &bands).is_err(), "the answer about another slot");
        assert!(Curve::parse(1, &name, &bands[..61]).is_err() && Curve::parse(1, &[], &[]).is_err(), "cut off");
        // One byte off, the mistake made elsewhere: it still looks like ten bands.
        let mut shifted = bands.clone();
        shifted.remove(1);
        assert!(Curve::parse(1, &name, &shifted).is_err());
        for (at, v) in [(2, 0), (4, 7), (5, 0x7f), (5, 0x80), (7, 0x7f)] {
            let mut b = bands.clone();
            b[at] = v;
            assert!(Curve::parse(1, &name, &b).is_err(), "byte {at} = {v:02x}");
        }
        let mut n = name.clone();
        n[2] = 2;
        assert!(Curve::parse(1, &n, &bands).is_err());
    }

    #[test]
    fn frames_as_described() {
        let mut c = Curve::strong_bass();
        c.bands[9] = Band { hz: 16_000, kind: 5, gain: -5, q: 707 };
        let [name, bands, done] = c.frames(1).unwrap();
        assert_eq!(name, [&[0xa7, 1, 1], b"open-sonar".as_slice()].concat());
        assert_eq!((bands.len(), &bands[..8]), (62, [0x33, 1, 31, 0, 1, 60, 0x82, 5].as_slice()));
        assert_eq!(bands[56..], [0x80, 0x3e, 5, 0xfb, 0xc3, 2]);
        assert_eq!(done, [0x27]);
        // What is written reads back as the same curve.
        let (mut n, mut b) = (name.clone(), bands.clone());
        (n[0], b[0]) = (0xa6, 0x32);
        n.resize(64, 0);
        b.resize(64, 0);
        assert_eq!(Curve::parse(1, &n, &b).unwrap(), c);
        assert!(c.frames(3).is_err(), "there are three slots");
        c.bands[0].gain = 127;
        assert!(c.frames(1).is_err(), "never more than 12 dB");
        assert!(Curve { name: vec![b'x'; 61], ..Curve::strong_bass() }.frames(0).is_err());
    }

    #[test]
    fn the_steps_in_order() {
        let h = fake();
        let before = h.slots.borrow().clone();
        let mut b = read_twice(&h).unwrap();
        assert!(h.sent.borrow().is_empty(), "reading writes nothing");
        assert!(strong_curve(&h, &b, 0, || true).is_err(), "not before its own values were written back");
        write_back(&h, &b).unwrap();
        b.written_back = true;
        assert!(strong_curve(&h, &b, 1, || true).is_err(), "Bluetooth only after 2.4 GHz was heard");
        strong_curve(&h, &b, 0, || {
            assert_eq!(h.slots.borrow()[0].1[5], 60, "it is there while you listen");
            assert_eq!(h.slots.borrow()[1..], before[1..], "and only there");
            true
        })
        .unwrap();
        assert_eq!(*h.slots.borrow(), before, "back as it was");
        b.heard = true;
        strong_curve(&h, &b, 1, || false).unwrap();
        assert_ne!(h.slots.borrow()[1], before[1], "left there to listen with the PC off");
        assert!(strong_curve(&h, &b, 0, || true).is_err() && write_back(&h, &b).is_err(), "not on top of something else");
        restore(&h, &b).unwrap();
        assert_eq!(*h.slots.borrow(), before);
        assert!(h.sent.borrow().iter().all(|f| matches!(f[0], 0xa7 | 0x33 | 0x27)), "no other command, no saving to flash");
    }

    #[test]
    fn it_stops_when_something_is_wrong() {
        let other = Fake { pid: 0x2202, ..fake() };
        let b = read_twice(&fake()).unwrap();
        assert!(read_twice(&other).is_err() && other.asked.get() == 0, "an older headset is not even asked");
        assert!(restore(&other, &b).is_err() && restore(&other, &Backup { pid: "2202".into(), ..b.clone() }).is_err());
        assert!(other.sent.borrow().is_empty());
        assert!(read_twice(&Fake { restless: true, ..fake() }).is_err(), "two readings differ");

        let proven = Backup { written_back: true, ..b.clone() };
        let deaf = Fake { ignores_writes: true, ..fake() };
        assert!(write_back(&deaf, &b).is_ok(), "writing what is there cannot tell");
        assert!(strong_curve(&deaf, &proven, 0, || panic!("nothing to hear")).is_err(), "but this does");
        let mixed = Fake { one_memory: true, ..fake() };
        let before = mixed.slots.borrow().clone();
        assert!(strong_curve(&mixed, &proven, 0, || panic!("not asked to listen")).unwrap_err().contains("Bluetooth holds"));
        assert_eq!(*mixed.slots.borrow(), before, "put back all the same");
    }

    #[test]
    fn a_preset_becomes_a_curve() {
        let band = |enabled, filter, frequency, gain, q| dsp::Band { enabled, filter, frequency, gain, q };
        let c = Curve::from_bands("Bäss \u{1f3ae}\n+", &[
            band(true, dsp::Filter::LowShelf, 80.0, 24.0, 0.7071),
            band(false, dsp::Filter::LowPass, 5.0, 6.0, 50.0),
            band(true, dsp::Filter::HighShelf, 9000.4, -3.25, 0.1),
        ])
        .unwrap();
        assert_eq!((c.name.as_slice(), c.custom), (b"Bss +".as_slice(), 1), "only letters the headset surely has");
        assert_eq!(c.bands[0], Band { hz: 80, kind: 4, gain: 120, q: 707 });
        assert_eq!((c.bands[1].hz, c.bands[1].kind, c.bands[1].gain < -100), (20, 5, true), "off is no gain, so it makes room");
        assert_eq!((c.bands[2].hz, c.bands[2].kind, c.bands[2].q), (9000, 5, 200));
        assert_eq!(c.bands[3..], Curve::flat().bands[3..]);
        assert!(c.frames(0).is_ok());
        assert_eq!(Curve::from_bands("\u{1f3ae}", &[]).unwrap().name, b"open-sonar");
        assert!(Curve::from_bands("x", &[band(true, dsp::Filter::LowPass, 100.0, 0.0, 1.0)]).is_err());
        let (name, bands) = factory(0);
        assert_eq!(Curve::parse(0, &name, &bands).unwrap(), Curve::flat());
    }

    #[test]
    fn a_boost_makes_room_for_itself() {
        let band = |(frequency, gain)| dsp::Band { enabled: true, filter: dsp::Filter::Peaking, frequency, gain, q: 0.7071 };
        let none = (10_000.0, 0.0);
        for bands in [vec![(45.0, 2.5), (150.0, 2.8), none], vec![(31.0, 0.0), (60.0, 6.0), (150.0, 3.0), (350.0, -2.5), (11_000.0, 3.0)]] {
            let from: Vec<_> = bands.iter().copied().map(band).collect();
            let c = Curve::from_bands("x", &from).unwrap();
            assert!(c.peak() < 0.2, "{} still boosts {:.1}", c.show(), c.peak());
            let kept = |hz: f32, gain: f32| c.bands.iter().any(|b| b.hz == hz as u16 && b.gain == (gain * 10.0) as i8);
            assert!(bands.iter().filter(|b| b.1 != 0.0).all(|b| kept(b.0, b.1)), "the preset itself stays");
        }
        let cut = Curve::from_bands("x", &[band((300.0, -4.0))]).unwrap();
        assert!(cut.bands.iter().all(|b| b.kind == 1), "nothing to make room for");
        assert_eq!(Curve::from_bands("x", &[none; 10].map(band)).unwrap().bands.map(|b| b.gain), [0; 10]);
        let full = Curve::from_bands("x", &[(1000.0, 1.0); 10].map(band)).unwrap();
        assert!(full.bands.iter().all(|b| b.gain == 10), "no band is free");
    }

    #[test]
    fn storing_keeps_a_backup_and_cleans_up() {
        let p = std::env::temp_dir().join(format!("open-sonar-store-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&p);
        let (h, c) = (fake(), Curve::strong_bass());
        let before = h.slots.borrow().clone();
        store(&h, 1, &c, &p).unwrap();
        assert_eq!(h.sent.borrow().last().unwrap(), &[0x09], "saved, once");
        assert_eq!(stored(&h).unwrap(), [Stored { name: "Flat".into(), flat: true }, Stored { name: "open-sonar".into(), flat: false }]);
        assert_eq!((&h.slots.borrow()[0], &h.slots.borrow()[2]), (&before[0], &before[2]));
        store(&h, 0, &c, &p).unwrap();
        restore(&h, &Backup::load(&p).unwrap()).unwrap();
        assert_eq!(*h.slots.borrow(), before, "the backup is from before the first write");

        let mixed = Fake { one_memory: true, ..fake() };
        assert!(store(&mixed, 0, &c, &p).is_err());
        assert!(mixed.sent.borrow().iter().all(|f| f != &[0x09]), "not saved");
        let old = Fake { pid: 0x2202, ..fake() };
        assert!(store(&old, 0, &c, &p).is_err() && old.sent.borrow().is_empty());
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn a_backup_survives_the_file() {
        let p = std::env::temp_dir().join(format!("open-sonar-eq-{}.json", std::process::id()));
        let b = Backup { written_back: true, ..read_twice(&fake()).unwrap() };
        b.save(&p).unwrap();
        assert_eq!(Backup::load(&p).unwrap(), b);
        let text = std::fs::read_to_string(&p).unwrap();
        for broken in [text.replace("a600", "a6é0"), text.replace("32002000", "32000000"), "{}".into()] {
            std::fs::write(&p, broken).unwrap();
            assert!(Backup::load(&p).is_err(), "a damaged backup is never written to a headset");
        }
        let _ = std::fs::remove_file(&p);
        assert!(Backup::load(&p).unwrap_err().contains("no backup"));
    }
}

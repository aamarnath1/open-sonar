//! Settings saved in %APPDATA%\open-sonar\config.json.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::{Condvar, Mutex};

/// Output channels, in display order. "mic" is the capture channel.
pub const OUTPUT_CHANNELS: [&str; 4] = ["game", "chat", "media", "aux"];
pub const ALL_CHANNELS: [&str; 5] = ["game", "chat", "media", "aux", "mic"];

pub fn label(ch: &str) -> &'static str {
    match ch {
        "game" => "Game",
        "chat" => "Chat",
        "media" => "Media",
        "aux" => "Aux",
        "mic" => "Mic",
        _ => "Master",
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Channel {
    pub volume: f32,
    pub muted: bool,
    /// MMDevice id; None = whatever Windows' default device is.
    pub device: Option<String>,
    /// Where the channel plays while `device` is missing (TV off, dongle unplugged).
    /// None = Windows' default device.
    #[serde(default)]
    pub fallback: Option<String>,
    /// Louder than 100%, in dB (0-12). A limiter keeps it from clipping.
    #[serde(default)]
    pub boost: f32,
    /// Spatial audio for headphones, and how wide: 0-100.
    #[serde(default)]
    pub spatial: bool,
    #[serde(default = "default_width")]
    pub width: u8,
    /// Spatial audio: from close to the ears (0) to far away in a big room (100).
    #[serde(default)]
    pub distance: u8,
    /// -100 (only left) to 100 (only right). The other side gets quieter, neither gets louder.
    #[serde(default)]
    pub balance: i8,
    /// The same in both ears. Spatial audio is off meanwhile.
    #[serde(default)]
    pub mono: bool,
    /// Another device that plays the same at the same time (not for the mic).
    #[serde(default)]
    pub second: Option<String>,
    /// Only used with a second device: what `device` and `second` have for themselves.
    #[serde(default)]
    pub outs: [OutConfig; 2],
}

impl Channel {
    /// Spatial audio as it is heard: mono leaves nothing of it.
    pub fn in_space(&self) -> bool {
        self.spatial && !self.mono
    }

    /// Whether anything but the profile changes the sound, so it has to go through open-sonar.
    pub fn has_effects(&self) -> bool {
        self.in_space() || self.boost > 0.0 || self.mono || self.balance != 0
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct OutConfig {
    pub volume: f32,
    pub muted: bool,
    /// Milliseconds, 0-500.
    pub delay: u16,
}

impl Default for OutConfig {
    fn default() -> Self {
        Self { volume: 1.0, muted: false, delay: 0 }
    }
}

fn default_width() -> u8 {
    50
}

impl Default for Channel {
    fn default() -> Self {
        Self { volume: 1.0, muted: false, device: None, fallback: None, boost: 0.0, spatial: false, width: default_width(), distance: 0, balance: 0, mono: false, second: None, outs: Default::default() }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    /// false = read-only: open-sonar shows everything but changes nothing in Windows.
    pub enabled: bool,
    pub port: u16,
    pub master: Channel,
    /// What Master does to channels that are not on Windows' default output (see master.rs).
    pub master_rest: f32,
    pub channels: BTreeMap<String, Channel>,
    /// lower-case exe name -> channel id ("game", "chat", "media", "aux").
    pub rules: BTreeMap<String, String>,
    /// lower-case exe names whose rule came from `default_channel`, not from the user: the page does
    /// not list them once they are closed. None = a config from before this was kept.
    pub auto_rules: Option<BTreeSet<String>>,
    /// "exe|out" / "exe|in" -> device the app was pinned to before open-sonar changed it
    /// (None = Windows default). Used by "Reset routing" to put everything back.
    pub original_pins: BTreeMap<String, Option<String>>,
    /// Channel that apps without a rule join the first time they play (None = leave them alone).
    pub default_channel: Option<String>,
    /// lower-case exe name -> volume inside its channel (missing = 100%).
    pub app_volume: BTreeMap<String, f32>,
    /// lower-case exe name -> sound profile of its own, one of its channel's (else it sounds like the channel).
    pub app_profile: BTreeMap<String, String>,
    /// lower-case exe names the user took out of every channel: `default_channel` skips them.
    pub unrouted: BTreeSet<String>,
    /// lower-case exe names whose Windows volume open-sonar set: put back to 100% when it lets go.
    pub volume_set: BTreeSet<String>,
    /// Chat apps with an output device of their own (lower-case exe): kept off the silent device, so voices do not
    /// come twice (engine::Apart). Forgotten when the app is put in a channel again or presets are turned on.
    pub plays_apart: BTreeSet<String>,
    /// lower-case exe name -> full path last seen, for the app's icon and name on the page.
    pub app_paths: BTreeMap<String, String>,
    /// channel id -> selected sound profile id (see profiles.rs).
    pub profile: BTreeMap<String, String>,
    /// Saved device sets ("Desk", "TV"): name -> channel id -> device (None = Windows default).
    pub setups: BTreeMap<String, BTreeMap<String, Option<String>>>,
    /// Run each channel's sound profile EQ (apps play through "Steam Streaming Speakers" and
    /// open-sonar re-plays them with the EQ). Only for channels that go straight to a real device.
    pub eq: bool,
    /// Pressing the headset's mic-mute button mutes/unmutes the Mic channel too.
    pub mirror_headset_mute: bool,
    /// Show a keyboard profile's name on the keyboard's screen for a moment when it changes.
    pub show_profile_name: bool,
    /// Headset settings open-sonar has set (re-sent when the headset comes on).
    pub headset: HeadsetConfig,
    /// Keyboard name -> its profiles of colors and actuation, as set through open-sonar (see gear.rs).
    pub gear: BTreeMap<String, GearConfig>,
    /// Color themes the user made, for any keyboard.
    pub themes: Vec<Theme>,
    /// Pets for keyboard screens, for any keyboard.
    pub pets: Vec<Pet>,
    /// While Ctrl, Alt or Win is held, only the keys that do something with it are lit.
    pub shortcut_lights: bool,
    /// Icon and name the user gave a device, by its Windows name without the number of its USB port.
    pub device_looks: BTreeMap<String, DeviceLook>,
    /// Keep Windows' default devices on the channels' devices (like Sonar did): output = Game,
    /// communications output = Chat, input = Mic (CABLE Output while mic processing is on).
    pub manage_defaults: bool,
    /// channel -> device id ("default" = Windows default) -> profile id: the profile to use while
    /// the channel plays on that device (e.g. Media on the TV); else `profile`.
    pub device_profiles: BTreeMap<String, BTreeMap<String, String>>,
    /// Global hotkeys on/off, and action -> key combination (see hotkeys.rs).
    pub hotkeys_enabled: bool,
    pub hotkeys: BTreeMap<String, String>,
    /// Key combination -> what it does: more hotkeys, made by the user.
    pub key_actions: BTreeMap<String, crate::remap::Do>,
    /// false = every remapped key is itself again, until turned on.
    pub remaps_on: bool,
    /// Ctrl+Alt+O cycles Game + Media through the outputs whose names contain these, in order.
    pub cycle_outputs: Vec<String>,
    /// Tray notifications (battery low, headset on/off, device missing/back, hotkey changes).
    pub notifications: bool,
    /// Turn Media (and optionally Game) down while someone talks in Chat.
    pub duck: DuckConfig,
    /// Night mode: quiet sounds up and loud ones down, in every output channel.
    pub night: NightConfig,
    /// Mic monitor: hear the processed mic on the Chat channel's device.
    pub monitor: MonitorConfig,
    /// Virtual 7.1 for the Game channel (needs Steam Streaming Speakers set to 7.1 in Windows).
    pub surround: bool,
    /// "Try it" checklist results the user ticked on the page: feature id -> result.
    pub trials: BTreeMap<String, Trial>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Trial {
    /// "works", "problem" or "" (not tried).
    pub result: String,
    pub note: String,
    /// Local time it was last set.
    pub at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct NightConfig {
    pub enabled: bool,
    /// 0-100.
    pub strength: u8,
}

impl Default for NightConfig {
    fn default() -> Self {
        Self { enabled: false, strength: 100 }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct MonitorConfig {
    pub enabled: bool,
    /// 0..1.
    pub level: f32,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self { enabled: false, level: 0.5 }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct DuckConfig {
    pub enabled: bool,
    /// How far down, in dB.
    pub amount_db: f32,
    /// Chat peak (0..1) that counts as voice.
    pub threshold: f32,
    /// Duck Game too.
    pub game: bool,
}

impl Default for DuckConfig {
    fn default() -> Self {
        Self { enabled: false, amount_db: 12.0, threshold: 0.03, game: false }
    }
}

/// A color theme the user made. The page works out the color of each key.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Theme {
    pub name: String,
    /// How the colors lie on the keys: "right", "down", "diagonal", "mix", "caps", or "keys" for a color per key.
    pub how: String,
    /// "rrggbb"; 2-6 of them, exactly 3 for "caps", none for "keys".
    pub colors: Vec<String>,
    pub keys: BTreeMap<u8, String>,
}

impl Theme {
    pub fn check(&self) -> Result<(), String> {
        let n = self.colors.len();
        let fits = match self.how.as_str() {
            "right" | "down" | "diagonal" | "mix" => (2..=6).contains(&n),
            "caps" => n == 3,
            "keys" => n == 0 && !self.keys.is_empty(),
            _ => return Err("how must be right, down, diagonal, mix, caps or keys".into()),
        };
        if !fits {
            return Err("a theme has 2-6 colors, 3 for caps, or a color per key".into());
        }
        if self.colors.iter().chain(self.keys.values()).any(|c| parse_rgb(c).is_none()) {
            return Err("colors must be rrggbb".into());
        }
        check_name(&self.name)
    }
}


/// An animated figure for the keyboard's screen. Pictures as in `Screen::frames`, the figure in the middle.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Pet {
    pub name: String,
    pub idle: Vec<String>,
    /// One picture per key press, in turn. Empty = `idle`.
    pub typing: Vec<String>,
    /// After a minute without keys. Empty = `idle`.
    pub sleep: Vec<String>,
}

/// Add a pet, or replace the one with its name.
pub fn put_pet(pets: &mut Vec<Pet>, new: Pet) -> Result<(), String> {
    if new.name.trim().is_empty() || new.name.chars().count() > 30 || new.name.chars().any(char::is_control) {
        return Err("a name needs 1-30 characters".into());
    }
    let lists = [&new.idle, &new.typing, &new.sleep];
    if new.idle.is_empty() || lists.iter().any(|l| l.len() > 12 || l.iter().any(|f| parse_frame(f).is_none())) {
        return Err(format!("a pet needs 1-12 idle pictures, and at most 12 typing and sleep pictures, each {SCREEN_BYTES} bytes as hex"));
    }
    match pets.iter().position(|p| p.name == new.name) {
        Some(i) => pets[i] = new,
        None if pets.len() >= 20 => return Err("20 pets are the most".into()),
        None => pets.push(new),
    }
    Ok(())
}

pub const DEVICE_ICONS: [&str; 11] = ["headphones", "headset", "earbuds", "speaker", "soundbar", "monitor", "tv", "laptop", "mic", "webcam", "cable"];

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct DeviceLook {
    /// One of DEVICE_ICONS; None = guessed from the name.
    pub icon: Option<String>,
    pub name: Option<String>,
}

/// Add a theme, or put it in the place of the one named `old`.
pub fn put_theme(themes: &mut Vec<Theme>, old: Option<&str>, new: Theme) -> Result<(), String> {
    new.check()?;
    let at = |name: &str| themes.iter().position(|t| t.name.to_lowercase() == name.to_lowercase());
    let place = match old {
        Some(o) => Some(at(o).ok_or("no such theme")?),
        None => None,
    };
    if at(&new.name).is_some_and(|i| Some(i) != place) {
        return Err(format!("there is already a theme named {}", new.name));
    }
    match place {
        Some(i) => themes[i] = new,
        None if themes.len() >= 50 => return Err("50 themes are the most".into()),
        None => themes.push(new),
    }
    Ok(())
}

fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.trim() != name || name.chars().count() > 40 || name.chars().any(char::is_control) {
        return Err("name must be 1-40 characters".into());
    }
    Ok(())
}

/// One named set of keyboard settings. None = not set here: the keyboard keeps its own.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct GearProfile {
    pub name: String,
    pub light: Option<Light>,
    /// Key code -> tenths of a mm.
    pub actuation: Option<BTreeMap<u8, u8>>,
    /// Rapid trigger: key code -> how far it has to come up to let go, in tenths of a mm. Keys not in it: off.
    pub rapid: Option<BTreeMap<u8, u8>>,
    /// Key code -> what the key does instead (see remap.rs).
    pub remap: BTreeMap<u8, crate::remap::Do>,
    /// lower-case exe names: the profile is used while one of these apps is in front.
    pub apps: Vec<String>,
    pub screen: Screen,
}

/// Bytes of one picture on a keyboard's screen: 128 x 40, one bit per pixel.
pub const SCREEN_BYTES: usize = 640;
/// So that a GIF fits in one request and the settings file stays small.
const MAX_FRAMES: usize = 40;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ScreenMode {
    /// The keyboard's own screen.
    #[default]
    Off,
    Picture,
    Live,
    /// The pet called `Screen::pet`.
    Pet,
}

/// What the keyboard's screen shows (see screen.rs).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Screen {
    pub mode: ScreenMode,
    /// Pictures as hex, row by row, the left pixel first; more than one = an animation.
    pub frames: Vec<String>,
    /// Time per picture.
    pub delay_ms: u16,
    /// Live information, in the order it is shown.
    pub items: Vec<ScreenItem>,
    /// For `ScreenItem::Text`.
    pub text: String,
    /// Small items (all but Media, Pc, ChatMix and Wave) shown together: 1-3.
    pub per_page: u8,
    /// How long each page stays when there is more than one: 2-60.
    pub page_secs: u8,
    /// Show a volume change for a moment.
    pub volume: bool,
    pub font: ScreenFont,
    /// Black on white.
    pub invert: bool,
    /// Name of a pet in `Config::pets`.
    pub pet: String,
    /// Beside the pet: typing speed while typing, else the clock.
    pub pet_info: bool,
    /// Dark after this many minutes without keyboard or mouse; 0 = never.
    pub idle_mins: u8,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ScreenItem {
    Clock,
    Date,
    /// What is playing, a page of its own.
    Media,
    /// CPU, GPU and memory, a page of its own.
    Pc,
    Headset,
    Keyboard,
    Profile,
    /// "Mic on" or "Mic muted".
    Mic,
    /// The headset's dial between game and chat, a page of its own.
    ChatMix,
    /// How loud the PC is now, as moving bars; a page of its own.
    Wave,
    Text,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ScreenFont {
    #[default]
    Clean,
    Tech,
    Mono,
}

impl Default for Screen {
    fn default() -> Self {
        Self {
            mode: ScreenMode::Off,
            frames: Vec::new(),
            delay_ms: 100,
            items: vec![ScreenItem::Clock, ScreenItem::Headset],
            text: String::new(),
            per_page: 2,
            page_secs: 5,
            volume: true,
            font: ScreenFont::Clean,
            invert: false,
            pet: String::new(),
            pet_info: true,
            idle_mins: 10,
        }
    }
}

impl Screen {
    /// A copy of everything but the pictures.
    pub fn without_frames(&self) -> Screen {
        Screen { frames: Vec::new(), items: self.items.clone(), text: self.text.clone(), pet: self.pet.clone(), ..*self }
    }

    /// These settings with the fields in `change` replaced.
    pub fn with(&self, change: &serde_json::Value) -> Result<Screen, String> {
        let mut all = serde_json::to_value(self).map_err(|e| e.to_string())?;
        for (k, v) in change.as_object().ok_or("expected an object")? {
            *all.get_mut(k).ok_or_else(|| format!("unknown field {k}"))? = v.clone();
        }
        let s: Screen = serde_json::from_value(all).map_err(|e| e.to_string())?;
        if s.frames.len() > MAX_FRAMES || s.frames.iter().any(|f| parse_frame(f).is_none()) {
            return Err(format!("frames must be at most {MAX_FRAMES} pictures of {SCREEN_BYTES} bytes as hex"));
        }
        if !(100..=10000).contains(&s.delay_ms) {
            return Err("delayMs must be 100-10000".into());
        }
        if !(1..=3).contains(&s.per_page) || !(2..=60).contains(&s.page_secs) || s.idle_mins > 120 {
            return Err("perPage must be 1-3, pageSecs 2-60, idleMins 0-120".into());
        }
        if s.items.iter().enumerate().any(|(i, x)| s.items[..i].contains(x)) {
            return Err("an item is listed twice".into());
        }
        if s.text.chars().count() > 40 || s.text.chars().any(char::is_control) {
            return Err("text must be at most 40 characters".into());
        }
        if s.mode == ScreenMode::Picture && s.frames.is_empty() {
            return Err("there is no picture yet".into());
        }
        Ok(s)
    }
}

/// The bytes of a picture stored as hex.
pub fn parse_frame(hex: &str) -> Option<Vec<u8>> {
    if hex.len() != SCREEN_BYTES * 2 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..SCREEN_BYTES).map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()).collect()
}

/// A keyboard's profiles: always at least one, and `active` always names one of them.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(from = "GearFile")]
pub struct GearConfig {
    /// The profile the user chose. A linked app never changes this.
    pub active: String,
    pub profiles: Vec<GearProfile>,
}

/// What config.json may hold: profiles, or (before there were profiles) one set of settings.
#[derive(Deserialize, Default)]
#[serde(default)]
struct GearFile {
    active: String,
    profiles: Vec<GearProfile>,
    light: Option<Light>,
    actuation: Option<BTreeMap<u8, u8>>,
}

impl From<GearFile> for GearConfig {
    fn from(f: GearFile) -> Self {
        let mut c = Self { active: f.active, profiles: f.profiles };
        if c.profiles.is_empty() {
            c.profiles.push(GearProfile { name: "Default".into(), light: f.light, actuation: f.actuation, ..Default::default() });
        }
        if c.find(&c.active).is_none() {
            c.active = c.profiles[0].name.clone();
        }
        c
    }
}

impl Default for GearConfig {
    fn default() -> Self {
        GearFile::default().into()
    }
}

impl GearConfig {
    /// Names are compared without case.
    pub fn find(&self, name: &str) -> Option<usize> {
        self.profiles.iter().position(|p| p.name.to_lowercase() == name.to_lowercase())
    }

    pub fn active_mut(&mut self) -> &mut GearProfile {
        let i = self.find(&self.active).unwrap_or(0);
        &mut self.profiles[i]
    }

    /// The profile linked to the app in front (a lower-case exe name), if any.
    pub fn linked(&self, front: &str) -> Option<&GearProfile> {
        self.profiles.iter().find(|p| p.apps.iter().any(|a| a == front))
    }

    /// The profile the keyboard should be on: the linked one, else the one the user chose.
    pub fn in_use(&self, front: &str) -> &GearProfile {
        self.linked(front).unwrap_or_else(|| &self.profiles[self.find(&self.active).unwrap_or(0)])
    }

    /// The keyboard's own profile (0-4 for C1-C5) that goes with the chosen one: the first five, in order.
    pub fn slot(&self) -> Option<u8> {
        self.find(&self.active).filter(|&i| i < 5 && self.profiles.len() > 1).map(|i| i as u8)
    }

    /// The keyboard went to its own profile `slot`: choose the one that goes with it. After the last
    /// one it starts again at the first.
    pub fn choose_slot(&mut self, slot: u8) {
        let i = Some(slot as usize).filter(|&i| i < self.profiles.len().min(5)).unwrap_or(0);
        self.active = self.profiles[i].name.clone();
    }

    /// One brightness for all profiles: a keyboard with brightness keys has a single level.
    pub fn set_brightness(&mut self, percent: u8) {
        self.profiles.iter_mut().filter_map(|p| p.light.as_mut()).for_each(|l| l.brightness = percent);
    }

    /// Whether the keyboard gets other settings when `self` becomes `new`, with this app in front.
    pub fn looks_other(&self, new: &GearConfig, front: &str) -> bool {
        let (a, b) = (self.in_use(front), new.in_use(front));
        (&a.light, &a.actuation, &a.rapid, &a.screen) != (&b.light, &b.actuation, &b.rapid, &b.screen)
    }

    /// `name` trimmed, if it can be the name of a profile. `except`: the profile being renamed.
    fn free_name(&self, name: &str, except: Option<usize>) -> Result<String, String> {
        let name = name.trim();
        check_name(name)?;
        match self.find(name) {
            Some(i) if Some(i) != except => Err(format!("there is already a profile named {name}")),
            _ => Ok(name.into()),
        }
    }

    /// Add a profile: settings of `from` (not its apps), or nothing set.
    pub fn create(&mut self, name: &str, from: Option<usize>) -> Result<(), String> {
        let name = self.free_name(name, None)?;
        let base = from.map(|i| self.profiles[i].clone()).unwrap_or_default();
        self.profiles.push(GearProfile { name, apps: Vec::new(), ..base });
        Ok(())
    }

    pub fn rename(&mut self, i: usize, name: &str) -> Result<(), String> {
        let name = self.free_name(name, Some(i))?;
        if self.find(&self.active) == Some(i) {
            self.active = name.clone();
        }
        self.profiles[i].name = name;
        Ok(())
    }

    /// Remove a profile. If it was the active one, the first of the rest takes over.
    pub fn delete(&mut self, i: usize) -> Result<(), String> {
        if self.profiles.len() == 1 {
            return Err("this is the only profile".into());
        }
        let active = self.find(&self.active) == Some(i);
        self.profiles.remove(i);
        if active {
            self.active = self.profiles[0].name.clone();
        }
        Ok(())
    }

    /// Link apps (exe names) to a profile. An app belongs to one profile: it leaves any other.
    pub fn link(&mut self, i: usize, apps: &[String]) -> Result<(), String> {
        let mut list: Vec<String> = Vec::new();
        for a in apps.iter().map(|a| a.trim().to_lowercase()) {
            if a.len() < 5 || !a.ends_with(".exe") || a.contains(['\\', '/']) {
                return Err("apps must be exe names, like game.exe".into());
            }
            if !list.contains(&a) {
                list.push(a);
            }
        }
        for p in &mut self.profiles {
            p.apps.retain(|a| !list.contains(a));
        }
        self.profiles[i].apps = list;
        Ok(())
    }

    /// Add profiles whose names are not taken yet; returns how many.
    pub fn import(&mut self, list: Vec<GearProfile>) -> usize {
        let before = self.profiles.len();
        for p in list {
            let name: String = p.name.trim().chars().take(40).collect();
            if let Ok(name) = self.free_name(&name, None) {
                self.profiles.push(GearProfile { name, ..p });
            }
        }
        self.profiles.len() - before
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Light {
    /// 0-100.
    pub brightness: u8,
    /// Key code -> "rrggbb"; keys that are not listed are white.
    pub keys: BTreeMap<u8, String>,
}

impl Default for Light {
    fn default() -> Self {
        Self { brightness: 100, keys: BTreeMap::new() }
    }
}

impl Light {
    pub fn rgb(&self, key: u8) -> [u8; 3] {
        self.keys.get(&key).and_then(|c| parse_rgb(c)).unwrap_or([255; 3])
    }
}

/// "rrggbb" -> red, green, blue.
pub fn parse_rgb(s: &str) -> Option<[u8; 3]> {
    let v = u32::from_str_radix(s, 16).ok().filter(|_| s.len() == 6 && !s.starts_with('+'))?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

/// Arctis Nova 7 settings, as set through open-sonar. None = never set here.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct HeadsetConfig {
    /// 0 off - 3 high.
    pub sidetone: Option<u8>,
    /// 0-7.
    pub mic_volume: Option<u8>,
    /// 0 = never, up to 90.
    pub auto_off_minutes: Option<u32>,
    /// 0 off - 3 max.
    pub mic_led_brightness: Option<u8>,
    pub volume_limiter: Option<bool>,
    /// Bluetooth turns on with the headset.
    pub bluetooth_on_start: Option<bool>,
    /// Game sound during a Bluetooth call: 0 unchanged, 1 lowered by 12 dB, 2 muted.
    pub bluetooth_call_sound: Option<u8>,
    /// Onboard EQ: 10 band gains in dB (-10..10, 0.5 steps), and the name shown for it.
    pub eq_bands: Option<Vec<f32>>,
    pub eq_name: Option<String>,
}

/// Onboard EQ command: `33` + 10 bands, each 0x14 + gain x 2 (0x00 = -10 dB, 0x28 = +10 dB).
/// Byte layout from HeadsetControl's notes; untested, and not what a Gen 2 headset uses (headset_eq.rs).
pub fn eq_command(bands: &[f32]) -> Vec<u8> {
    std::iter::once(0x33).chain((0..10).map(|i| (20.0 + bands.get(i).copied().unwrap_or(0.0).clamp(-10.0, 10.0) * 2.0).round() as u8)).collect()
}

impl HeadsetConfig {
    pub fn validate(&self) -> Result<(), String> {
        let check = |v: Option<u32>, max: u32, name: &str| match v {
            Some(v) if v > max => Err(format!("{name} must be 0-{max}")),
            _ => Ok(()),
        };
        check(self.sidetone.map(u32::from), 3, "sidetone")?;
        check(self.mic_volume.map(u32::from), 7, "micVolume")?;
        check(self.auto_off_minutes, 90, "autoOffMinutes")?;
        check(self.mic_led_brightness.map(u32::from), 3, "micLedBrightness")?;
        check(self.bluetooth_call_sound.map(u32::from), 2, "bluetoothCallSound")
    }

    /// HID commands (command byte, value) for the values that are set. Bytes from
    /// HeadsetControl's notes.
    pub fn commands(&self) -> Vec<(u8, u8)> {
        [
            self.sidetone.map(|v| (0x39, v)),
            self.mic_volume.map(|v| (0x37, v)),
            self.auto_off_minutes.map(|v| (0xa3, v as u8)),
            self.mic_led_brightness.map(|v| (0xae, v)),
            self.volume_limiter.map(|v| (0x3a, v as u8)),
            self.bluetooth_on_start.map(|v| (0xb2, v as u8)),
            self.bluetooth_call_sound.map(|v| (0xb3, v)),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// The writes for a change just made. Bluetooth on at start is used before open-sonar can
    /// send it again, so it is also saved in the headset (`09`, which saves all its settings).
    /// Only here, not in `payloads`: saving wears the headset's flash memory.
    pub fn change_payloads(&self) -> Vec<Vec<u8>> {
        let mut v: Vec<Vec<u8>> = self.commands().into_iter().map(|(c, x)| vec![c, x]).collect();
        if self.bluetooth_on_start.is_some() {
            v.push(vec![crate::headset::SAVE]);
        }
        v
    }

    /// Take every value `other` sets.
    pub fn merge(&mut self, other: &HeadsetConfig) {
        self.sidetone = other.sidetone.or(self.sidetone);
        self.mic_volume = other.mic_volume.or(self.mic_volume);
        self.auto_off_minutes = other.auto_off_minutes.or(self.auto_off_minutes);
        self.mic_led_brightness = other.mic_led_brightness.or(self.mic_led_brightness);
        self.volume_limiter = other.volume_limiter.or(self.volume_limiter);
        self.bluetooth_on_start = other.bluetooth_on_start.or(self.bluetooth_on_start);
        self.bluetooth_call_sound = other.bluetooth_call_sound.or(self.bluetooth_call_sound);
        if other.eq_bands.is_some() {
            self.eq_bands = other.eq_bands.clone();
            self.eq_name = other.eq_name.clone();
        }
    }

    /// Every stored write as raw HID payloads (command byte first), for re-sending on connect.
    pub fn payloads(&self) -> Vec<Vec<u8>> {
        let mut v: Vec<Vec<u8>> = self.commands().into_iter().map(|(c, x)| vec![c, x]).collect();
        if let Some(b) = &self.eq_bands {
            v.push(eq_command(b));
        }
        v
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            port: 47800,
            master: Channel::default(),
            master_rest: 1.0,
            channels: ALL_CHANNELS.iter().map(|c| (c.to_string(), Channel::default())).collect(),
            rules: BTreeMap::new(),
            auto_rules: None,
            original_pins: BTreeMap::new(),
            default_channel: None,
            app_volume: BTreeMap::new(),
            app_profile: BTreeMap::new(),
            app_paths: BTreeMap::new(),
            profile: BTreeMap::new(),
            setups: BTreeMap::new(),
            eq: false,
            show_profile_name: true,
            mirror_headset_mute: false,
            headset: HeadsetConfig::default(),
            gear: BTreeMap::new(),
            themes: Vec::new(),
            pets: Vec::new(),
            shortcut_lights: false,
            device_looks: BTreeMap::new(),
            manage_defaults: false,
            unrouted: BTreeSet::new(),
            volume_set: BTreeSet::new(),
            plays_apart: BTreeSet::new(),
            device_profiles: BTreeMap::new(),
            hotkeys_enabled: true,
            hotkeys: crate::hotkeys::defaults(),
            key_actions: BTreeMap::new(),
            remaps_on: true,
            cycle_outputs: vec!["Arctis Nova 7".into(), "SAMSUNG".into()],
            notifications: true,
            duck: DuckConfig::default(),
            night: NightConfig::default(),
            monitor: MonitorConfig::default(),
            surround: false,
            trials: BTreeMap::new(),
        }
    }
}

pub fn dir(env: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(env).unwrap_or_default()).join("open-sonar")
}

fn path() -> PathBuf {
    dir("APPDATA").join("config.json")
}

static SAVER: AtomicBool = AtomicBool::new(false);
static DIRTY: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());
/// Counts up with everything the page shows, so that its live updates need not compare all the time.
static TOUCHED: AtomicU64 = AtomicU64::new(0);

pub fn touch() {
    TOUCHED.fetch_add(1, SeqCst);
}

pub fn touched() -> u64 {
    TOUCHED.load(SeqCst)
}

/// Write the settings about half a second after they changed.
pub fn run_saver(state: crate::engine::State) {
    SAVER.store(true, SeqCst);
    let (dirty, wake) = &DIRTY;
    loop {
        drop(wake.wait_while(crate::lock(dirty), |d| !*d).unwrap_or_else(std::sync::PoisonError::into_inner));
        std::thread::sleep(std::time::Duration::from_millis(500));
        flush(&state);
    }
}

/// Write the settings now if they changed since the last time (before exiting).
pub fn flush(state: &crate::engine::State) {
    static WRITING: Mutex<()> = Mutex::new(());
    let _one = crate::lock(&WRITING);
    if std::mem::take(&mut *crate::lock(&DIRTY.0)) {
        let c = crate::lock(state).config.clone();
        c.save_to(&path());
    }
}

impl Config {
    /// True when no config has been saved yet (the first start imports Sonar's setup).
    pub fn first_run() -> bool {
        !path().exists()
    }

    /// The saved config, or None if there is none. A file that cannot be read (e.g. edited by
    /// hand) is moved aside to config.broken.json rather than silently replaced.
    /// The user placed this app or set its volume (lower-case exe name).
    pub fn remembers(&self, exe: &str) -> bool {
        self.app_volume.contains_key(exe) || (self.rules.contains_key(exe) && !self.auto_rules.as_ref().is_some_and(|a| a.contains(exe)))
    }

    pub fn load() -> Option<Self> {
        Self::load_from(&path())
    }

    fn load_from(path: &std::path::Path) -> Option<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(e) => {
                log!("config: cannot read {}: {e}", path.display());
                return None;
            }
        };
        // Editors (and PowerShell) may add a byte-order mark; JSON parsers reject it.
        let mut c: Config = match serde_json::from_str(text.trim_start_matches('\u{feff}')) {
            Ok(c) => c,
            Err(e) => {
                log!("config: unreadable ({e}), moved to config.broken.json");
                let _ = std::fs::rename(path, path.with_file_name("config.broken.json"));
                return None;
            }
        };
        for ch in ALL_CHANNELS {
            c.channels.entry(ch.to_string()).or_default();
        }
        if c.auto_rules.is_none() {
            // Older config: a rule for the default channel was most likely made by it.
            c.auto_rules = Some(c.rules.iter().filter(|(_, ch)| Some(*ch) == c.default_channel.as_ref()).map(|(exe, _)| exe.clone()).collect());
        }
        Some(c)
    }

    /// Keep the change. While open-sonar runs, `run_saver` writes the file a moment later: dragging a
    /// slider changes the settings many times a second.
    pub fn save(&self) {
        touch();
        let (dirty, wake) = &DIRTY;
        if SAVER.load(SeqCst) {
            *crate::lock(dirty) = true;
            wake.notify_one();
        } else {
            self.save_to(&path());
        }
    }

    /// A copy for the audio engine: without the pictures for keyboards, which can be large.
    pub fn for_audio(&mut self) -> Config {
        let heavy = (std::mem::take(&mut self.gear), std::mem::take(&mut self.pets), std::mem::take(&mut self.themes));
        let copy = self.clone();
        (self.gear, self.pets, self.themes) = heavy;
        copy
    }

    fn save_to(&self, p: &std::path::Path) {
        let _ = std::fs::create_dir_all(p.parent().unwrap());
        let tmp = p.with_extension("json.tmp");
        if let Err(e) = std::fs::write(&tmp, serde_json::to_string_pretty(self).unwrap()) {
            log!("config: save failed writing {}: {e}", tmp.display());
            return;
        }
        // Another program (antivirus, backup, an editor) can hold config.json open for a moment.
        for attempt in 1..=5 {
            match std::fs::rename(&tmp, p) {
                Ok(()) => return,
                Err(e) if attempt == 5 => log!("config: save failed renaming to {} after {attempt} tries: {e}", p.display()),
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(50)),
            }
        }
    }

    /// Turn routing on/off, logging who did it.
    pub fn set_enabled(&mut self, on: bool, source: &str) {
        log!("routing {} -> {on} ({source})", self.enabled);
        self.enabled = on;
    }

    /// Turn the EQ on/off, logging who did it.
    pub fn set_eq(&mut self, on: bool, source: &str) {
        log!("eq {} -> {on} ({source})", self.eq);
        self.eq = on;
    }

    /// Use device `new` everywhere `old` was chosen.
    pub fn replace_device(&mut self, old: &str, new: &str) {
        let slots = self.channels.values_mut().flat_map(|c| [&mut c.device, &mut c.fallback, &mut c.second]);
        let slots = slots.chain(self.setups.values_mut().flat_map(|s| s.values_mut())).chain(self.original_pins.values_mut());
        for d in slots.filter(|d| d.as_deref() == Some(old)) {
            *d = Some(new.to_string());
        }
        for m in self.device_profiles.values_mut() {
            if let Some(p) = m.remove(old) {
                m.insert(new.to_string(), p);
            }
        }
    }

    /// The profile a channel uses while it plays on `device` (its active device; None = Windows
    /// default): the one remembered for that device, else the channel's own.
    pub fn effective_profile(&self, ch: &str, device: Option<&String>) -> Option<&String> {
        let key = device.map_or("default", |d| d.as_str());
        self.device_profiles.get(ch).and_then(|m| m.get(key)).or_else(|| self.profile.get(ch))
    }

    /// Take what Windows reported for the mic, except where the user changed it since `before`
    /// (the mic's saved values when the pass started). Returns whether anything changed.
    pub fn adopt_mic(&mut self, before: &Channel, seen: &Channel) -> bool {
        let Some(c) = self.channels.get_mut("mic") else { return false };
        let old = (c.volume, c.muted);
        if c.volume == before.volume {
            c.volume = seen.volume;
        }
        if c.muted == before.muted {
            c.muted = seen.muted;
        }
        (c.volume, c.muted) != old
    }

    pub fn channel_mut(&mut self, id: &str) -> Option<&mut Channel> {
        if id == "master" { Some(&mut self.master) } else { self.channels.get_mut(id) }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Point %APPDATA% and %LOCALAPPDATA% at a temp folder, so tests that save or log never touch
    /// the real config or log. Call it first in any such test.
    pub fn sandbox() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            // What earlier runs left: an hour old, so not of one that is still going.
            for old in std::fs::read_dir(std::env::temp_dir()).into_iter().flatten().flatten().filter(|f| f.file_name().to_string_lossy().starts_with("open-sonar-test-")) {
                if old.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e.as_secs() > 3600)) {
                    let _ = std::fs::remove_dir_all(old.path());
                }
            }
            let d = std::env::temp_dir().join(format!("open-sonar-test-{}", std::process::id()));
            // SAFETY: set once, before the tests that read them use them.
            unsafe {
                std::env::set_var("APPDATA", d.join("roaming"));
                std::env::set_var("LOCALAPPDATA", d.join("local"));
            }
        });
    }

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("open-sonar-config-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn save_load_round_trip() {
        let d = temp_dir("round-trip");
        let p = d.join("config.json");
        let mut c = Config::default();
        c.enabled = true;
        c.eq = true;
        c.original_pins.insert("discord.exe|in".into(), None);
        c.original_pins.insert("spotify.exe|out".into(), Some("{0.0.0.00000000}.{media}".into()));
        c.save_to(&p);
        assert!(!p.with_extension("json.tmp").exists());
        let back = Config::load_from(&p).unwrap();
        assert!(back.enabled && back.eq);
        assert_eq!(back.original_pins, c.original_pins);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn old_gear_settings_become_the_default_profile() {
        let d = temp_dir("gear");
        let p = d.join("config.json");
        let old = r#"{"enabled": true, "gear": {
            "Apex": {"light": {"brightness": 60, "keys": {"4": "ff0000"}}, "actuation": {"4": 30, "240": 18}},
            "Half": {"light": null, "actuation": {"5": 4}},
            "Bare": {}}}"#;
        std::fs::write(&p, old).unwrap();
        let c = Config::load_from(&p).unwrap();
        assert!(c.enabled && p.exists(), "the file was accepted");
        for g in c.gear.values() {
            assert_eq!((g.active.as_str(), g.profiles.len(), g.profiles[0].name.as_str()), ("Default", 1, "Default"));
        }
        let apex = &c.gear["Apex"].profiles[0];
        assert_eq!(apex.light, Some(Light { brightness: 60, keys: BTreeMap::from([(4, "ff0000".into())]) }));
        assert_eq!(apex.actuation, Some(BTreeMap::from([(4, 30), (240, 18)])));
        assert_eq!((&c.gear["Half"].profiles[0].light, &c.gear["Half"].profiles[0].actuation), (&None, &Some(BTreeMap::from([(5, 4)]))));
        assert_eq!(c.gear["Bare"], GearConfig::default());
        // Saved in the new form, it loads back the same.
        c.save_to(&p);
        assert_eq!(Config::load_from(&p).unwrap().gear, c.gear);
        // An active name that is not there falls back to the first profile.
        std::fs::write(&p, r#"{"gear": {"Apex": {"active": "Gone", "profiles": [{"name": "A"}, {"name": "B"}]}}}"#).unwrap();
        assert_eq!(Config::load_from(&p).unwrap().gear["Apex"].active, "A");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// "Default" (nothing set, active) and "FPS" (red, linked to game.exe).
    fn two_profiles() -> GearConfig {
        let mut g = GearConfig::default();
        g.create("FPS", None).unwrap();
        g.profiles[1].light = Some(Light { brightness: 100, keys: BTreeMap::from([(4, "ff0000".into())]) });
        g.link(1, &["Game.exe".into()]).unwrap();
        g
    }

    #[test]
    fn linked_app_wins_and_the_choice_stays() {
        let mut g = two_profiles();
        assert_eq!(g.in_use("explorer.exe").name, "Default");
        assert_eq!(g.in_use("game.exe").name, "FPS");
        assert_eq!(g.active, "Default");
        assert_eq!(g.in_use("").name, "Default", "back to the user's choice");
        // Changes go to the profile the user chose, also while another one is in use.
        g.active_mut().actuation = Some(BTreeMap::from([(4, 10)]));
        assert_eq!((g.profiles[0].actuation.is_some(), g.profiles[1].actuation.is_some()), (true, false));
        // An app moves to the profile it was linked to last.
        g.link(0, &["GAME.EXE".into(), "game.exe".into(), "b.exe".into()]).unwrap();
        assert_eq!((g.profiles[0].apps.as_slice(), g.profiles[1].apps.len()), (["game.exe".to_string(), "b.exe".into()].as_slice(), 0));
        for wrong in ["game", ".exe", "", r"C:\a.exe"] {
            assert!(g.link(0, &[wrong.into()]).is_err(), "{wrong}");
        }
        assert_eq!(g.profiles[0].apps.len(), 2, "a refused list changes nothing");
    }

    /// What someone with several games does: a profile each, all different, still there after a restart.
    #[test]
    fn many_profiles_keep_their_own_settings() {
        let d = temp_dir("profiles");
        let p = d.join("config.json");
        Config::default().save_to(&p);
        let mut c = Config::default();
        let mut g = GearConfig::default();
        let names = ["Shooter", "Moba", "Typing", "Movies", "Work"];
        for (i, n) in names.iter().enumerate() {
            g.create(n, g.find(&g.active)).unwrap(); // a copy of the one before, then changed
            g.active = n.to_string();
            let p = g.active_mut();
            p.light = Some(Light { brightness: 10 * i as u8, keys: BTreeMap::from([(4, format!("ff000{i}"))]) });
            p.actuation = Some(BTreeMap::from([(4, i as u8 + 1)]));
            p.screen.text = n.to_string();
            g.link(i + 1, &[format!("{n}.exe"), format!("{n}2.exe")]).unwrap();
        }
        c.gear.insert("Apex".into(), g.clone());
        c.save_to(&p);
        let mut back = Config::load_from(&p).unwrap().gear.remove("Apex").unwrap();
        assert_eq!(back, g);
        for (i, n) in names.iter().enumerate() {
            for exe in [format!("{}.exe", n.to_lowercase()), format!("{}2.exe", n.to_lowercase())] {
                let p = back.in_use(&exe);
                assert_eq!((p.name.as_str(), &p.light.as_ref().unwrap().keys[&4], p.actuation.as_ref().unwrap()[&4], p.screen.text.as_str()), (*n, &format!("ff000{i}"), i as u8 + 1, *n));
            }
        }
        assert_eq!(back.in_use("other.exe").name, "Work", "no linked app: the one that was picked");
        back.delete(1).unwrap();
        assert_eq!(back.in_use("shooter.exe").name, "Work", "its links go with it");
        assert_eq!(back.in_use("moba.exe").name, "Moba", "the others stay");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn themes_are_checked_and_replaced_by_name() {
        let t = |name: &str, how: &str, colors: &[&str]| Theme { name: name.into(), how: how.into(), colors: colors.iter().map(|c| c.to_string()).collect(), ..Default::default() };
        let mut l = Vec::new();
        put_theme(&mut l, None, t("A", "right", &["ff0000", "00ff00"])).unwrap();
        put_theme(&mut l, None, Theme { keys: BTreeMap::from([(4, "ffffff".into())]), ..t("B", "keys", &[]) }).unwrap();
        put_theme(&mut l, Some("a"), t("C", "caps", &["ff0000", "00ff00", "0000ff"])).unwrap();
        assert_eq!(l.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["C", "B"], "keeps its place");
        let before = l.clone();
        for (old, wrong) in [
            (None, t("b", "right", &["ff0000", "00ff00"])),
            (Some("B"), t("C", "right", &["ff0000", "00ff00"])),
            (Some("Gone"), t("D", "right", &["ff0000", "00ff00"])),
            (None, t("D", "right", &["ff0000"])),
            (None, t("D", "caps", &["ff0000", "00ff00"])),
            (None, t("D", "keys", &[])),
            (None, t("D", "up", &["ff0000", "00ff00"])),
            (None, t("D", "mix", &["red", "00ff00"])),
            (None, t("", "mix", &["ff0000", "00ff00"])),
        ] {
            assert!(put_theme(&mut l, old, wrong.clone()).is_err(), "{wrong:?}");
        }
        assert_eq!(l, before);
    }

    #[test]
    fn only_a_visible_change_touches_the_keyboard() {
        let old = two_profiles();
        let after = |f: &dyn Fn(&mut GearConfig)| {
            let mut g = old.clone();
            f(&mut g);
            g
        };
        let activate = after(&|g| g.active = "FPS".into());
        assert!(old.looks_other(&activate, "explorer.exe"));
        assert!(!old.looks_other(&activate, "game.exe"), "the linked profile is on either way");
        assert!(!old.looks_other(&after(&|g| g.rename(0, "Desk").unwrap()), "explorer.exe"));
        let delete = after(&|g| g.delete(1).unwrap());
        assert!(!old.looks_other(&delete, "explorer.exe"));
        assert!(old.looks_other(&delete, "game.exe"), "it was in use through its app");
        assert!(old.looks_other(&after(&|g| g.link(1, &["b.exe".into()]).unwrap()), "b.exe"));
    }

    #[test]
    fn the_first_five_profiles_have_a_place_on_the_keyboard() {
        let mut c = GearConfig::default();
        assert_eq!(c.slot(), None, "nothing to switch between");
        for n in 2..=6 {
            c.create(&n.to_string(), None).unwrap();
        }
        assert_eq!(c.slot(), Some(0));
        c.choose_slot(4);
        assert_eq!((c.active.as_str(), c.slot()), ("5", Some(4)));
        c.active = "6".into();
        assert_eq!(c.slot(), None);
    }

    #[test]
    fn profiles_are_added_renamed_and_deleted() {
        let mut g = two_profiles();
        g.create(" Copy ", Some(1)).unwrap();
        assert_eq!((g.profiles[2].name.as_str(), &g.profiles[2].light, g.profiles[2].apps.len()), ("Copy", &g.profiles[1].light, 0));
        for wrong in ["", "  ", "fps", "a\nb", &"x".repeat(41)] {
            assert!(g.create(wrong, None).is_err(), "{wrong}");
        }
        g.active = "FPS".into();
        g.rename(1, "fps").unwrap();
        assert_eq!(g.active, "fps", "the active profile stays active under its new name");
        assert!(g.rename(1, "default").is_err());
        // Deleting the active, linked profile: the first one takes over and the link is gone.
        g.delete(1).unwrap();
        assert_eq!((g.active.as_str(), g.in_use("game.exe").name.as_str()), ("Default", "Default"));
        // Deleting another one keeps the choice.
        g.active = "Copy".into();
        g.delete(0).unwrap();
        assert_eq!(g.active, "Copy");
        assert!(g.delete(0).is_err(), "never the last one");
        assert_eq!(g.import(vec![GearProfile { name: "copy".into(), ..Default::default() }, GearProfile { name: "New".into(), ..Default::default() }, GearProfile::default()]), 1);
        assert_eq!(g.profiles.len(), 2);
    }

    #[test]
    fn headset_commands_and_ranges() {
        let all = HeadsetConfig { sidetone: Some(1), mic_volume: Some(7), auto_off_minutes: Some(30), mic_led_brightness: Some(2), volume_limiter: Some(true), ..Default::default() };
        assert_eq!(all.commands(), [(0x39, 1), (0x37, 7), (0xa3, 30), (0xae, 2), (0x3a, 1)]);
        assert!(all.validate().is_ok());
        assert_eq!(HeadsetConfig { volume_limiter: Some(false), ..Default::default() }.commands(), [(0x3a, 0)]);
        assert!(HeadsetConfig { sidetone: Some(4), ..Default::default() }.validate().is_err());
        assert!(HeadsetConfig { mic_volume: Some(8), ..Default::default() }.validate().is_err());
        assert!(HeadsetConfig { auto_off_minutes: Some(91), ..Default::default() }.validate().is_err());
        let mut c = all.clone();
        c.merge(&HeadsetConfig { mic_volume: Some(5), ..Default::default() });
        assert_eq!((c.mic_volume, c.sidetone), (Some(5), Some(1)));
        let parsed: HeadsetConfig = serde_json::from_str(r#"{"micVolume": 6, "volumeLimiter": false}"#).unwrap();
        assert_eq!(parsed.commands(), [(0x37, 6), (0x3a, 0)]);
    }

    #[test]
    fn headset_bluetooth_commands() {
        let on: HeadsetConfig = serde_json::from_str(r#"{"bluetoothOnStart": true}"#).unwrap();
        assert_eq!(on.change_payloads(), [vec![0xb2, 1], vec![0x09]], "saved in the headset once, when changed");
        assert_eq!(on.payloads(), [vec![0xb2, 1]], "not saved again on every connect");
        let off = HeadsetConfig { bluetooth_on_start: Some(false), ..Default::default() };
        assert_eq!(off.change_payloads(), [vec![0xb2, 0], vec![0x09]]);
        for v in 0..=2 {
            let call: HeadsetConfig = serde_json::from_str(&format!(r#"{{"bluetoothCallSound": {v}}}"#)).unwrap();
            assert!(call.validate().is_ok());
            assert_eq!(call.change_payloads(), [vec![0xb3, v]]);
        }
        assert!(HeadsetConfig { bluetooth_call_sound: Some(3), ..Default::default() }.validate().is_err());
        assert_eq!(HeadsetConfig { sidetone: Some(1), ..Default::default() }.change_payloads(), [vec![0x39, 1]], "other settings are not saved");
        let mut c = on.clone();
        c.merge(&HeadsetConfig { bluetooth_call_sound: Some(2), ..Default::default() });
        assert_eq!((c.bluetooth_on_start, c.bluetooth_call_sound), (Some(true), Some(2)));
    }

    #[test]
    fn profile_follows_the_device() {
        let mut c = Config::default();
        assert_eq!(c.effective_profile("media", None), None);
        c.profile.insert("media".into(), "flat".into());
        c.device_profiles.entry("media".into()).or_default().insert("tv".into(), "tv-profile".into());
        c.device_profiles.entry("media".into()).or_default().insert("default".into(), "speakers".into());
        let (tv, hp) = ("tv".to_string(), "hp".to_string());
        assert_eq!(c.effective_profile("media", Some(&tv)).map(String::as_str), Some("tv-profile"));
        assert_eq!(c.effective_profile("media", Some(&hp)).map(String::as_str), Some("flat"));
        assert_eq!(c.effective_profile("media", None).map(String::as_str), Some("speakers"));
        assert_eq!(c.effective_profile("game", Some(&tv)), None);
    }

    #[test]
    fn onboard_eq_bytes() {
        let flat = eq_command(&[0.0; 10]);
        assert_eq!(flat, [0x33, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20]);
        let e = eq_command(&[-10.0, 10.0, 2.5, -0.5, 99.0, -99.0, 0.24]);
        assert_eq!(&e[1..8], &[0, 40, 25, 19, 40, 0, 20]);
        assert_eq!(&e[8..], &[20, 20, 20], "missing bands are flat");
    }

    #[test]
    fn broken_file_is_moved_aside() {
        sandbox();
        let d = temp_dir("broken");
        let p = d.join("config.json");
        std::fs::write(&p, "{ not json").unwrap();
        assert!(Config::load_from(&p).is_none());
        assert!(!p.exists());
        assert_eq!(std::fs::read_to_string(d.join("config.broken.json")).unwrap(), "{ not json");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn missing_fields_and_channels_get_defaults() {
        let d = temp_dir("defaults");
        let p = d.join("config.json");
        std::fs::write(&p, r#"{"channels": {"game": {"volume": 0.5, "muted": true, "device": null}}}"#).unwrap();
        let c = Config::load_from(&p).unwrap();
        assert!(!c.enabled && !c.eq);
        assert_eq!(c.port, 47800);
        assert_eq!(c.channels.keys().map(String::as_str).collect::<Vec<_>>(), ["aux", "chat", "game", "media", "mic"]);
        assert_eq!(c.channels["game"].volume, 0.5);
        assert_eq!(c.channels["chat"], Channel::default());
        assert!(Config::load_from(&d.join("missing.json")).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn loads_with_byte_order_mark() {
        let d = temp_dir("bom");
        let p = d.join("config.json");
        std::fs::write(&p, "\u{feff}{\"enabled\": true}").unwrap();
        let c = Config::load_from(&p).unwrap();
        assert!(c.enabled);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn pets_are_checked_and_replaced_by_name() {
        let f = "00".repeat(SCREEN_BYTES);
        let pet = |name: &str, n: usize| Pet { name: name.into(), idle: vec![f.clone(); n], ..Default::default() };
        let mut v = Vec::new();
        for bad in [pet("", 1), pet("Rex", 0), pet("Rex", 13), Pet { typing: vec!["00".into()], ..pet("Rex", 1) }] {
            assert!(put_pet(&mut v, bad).is_err());
        }
        put_pet(&mut v, pet("Rex", 1)).unwrap();
        put_pet(&mut v, pet("Rex", 2)).unwrap();
        assert_eq!((v.len(), v[0].idle.len()), (1, 2));
    }

    #[test]
    fn older_config_tells_placed_apps_from_automatic_ones() {
        let d = temp_dir("auto-rules");
        let p = d.join("config.json");
        std::fs::write(&p, r#"{"default_channel": "game", "rules": {"setup.tmp": "game", "bf6.exe": "game", "spotify.exe": "media"}, "app_volume": {"bf6.exe": 0.5}}"#).unwrap();
        let mut c = Config::load_from(&p).unwrap();
        assert!(!c.remembers("setup.tmp") && c.remembers("bf6.exe") && c.remembers("spotify.exe") && !c.remembers("unknown.exe"));
        // Once kept, a new default channel does not change who placed what.
        c.default_channel = Some("media".into());
        c.save_to(&p);
        let c = Config::load_from(&p).unwrap();
        assert!(!c.remembers("setup.tmp") && c.remembers("spotify.exe"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn colors_parse_only_as_six_hex_digits() {
        assert_eq!(parse_rgb("ff8000"), Some([255, 128, 0]));
        assert_eq!(parse_rgb("000001"), Some([0, 0, 1]));
        for bad in ["", "fff", "#ff8000", "ff80000", "gg8000", "-f8000"] {
            assert_eq!(parse_rgb(bad), None, "{bad}");
        }
    }

    #[test]
    fn saving_again_replaces_the_file_with_every_setting() {
        let d = temp_dir("settings");
        let p = d.join("config.json");
        Config::default().save_to(&p);
        let mut c = Config::default();
        c.auto_rules = Some(BTreeSet::from(["setup.tmp".into()]));
        c.channels.get_mut("media").unwrap().fallback = Some("hp".into());
        c.setups.insert("TV".into(), BTreeMap::from([("media".into(), Some("tv".into())), ("mic".into(), None)]));
        c.gear.insert("Apex".into(), GearConfig {
            active: "FPS".into(),
            profiles: vec![GearProfile {
                name: "FPS".into(),
                light: Some(Light { brightness: 40, keys: BTreeMap::from([(4, "ff8000".into())]) }),
                actuation: Some(BTreeMap::from([(5, 18)])),
                rapid: None,
                remap: BTreeMap::from([(4, crate::remap::Do::Keys(vec![0xe0, 6])), (5, crate::remap::Do::Open(r"C:\a.exe".into()))]),
                apps: vec!["game.exe".into()],
                screen: Screen { mode: ScreenMode::Picture, frames: vec!["00".repeat(SCREEN_BYTES)], ..Default::default() },
            }],
        });
        c.themes = vec![Theme { name: "Mine".into(), how: "right".into(), colors: vec!["ff0000".into(), "0000ff".into()], ..Default::default() }];
        c.headset = HeadsetConfig { sidetone: Some(0), eq_bands: Some(vec![1.5; 10]), eq_name: Some("Mine".into()), ..Default::default() };
        c.device_profiles.insert("media".into(), BTreeMap::from([("default".into(), "flat".into())]));
        c.hotkeys.remove("micMute");
        c.key_actions.insert("Ctrl+Alt+P".into(), crate::remap::Do::Action("gamePreset".into()));
        c.remaps_on = false;
        c.duck.threshold = 0.2;
        c.save_to(&p);
        let back = Config::load_from(&p).unwrap();
        assert_eq!(serde_json::to_value(&back).unwrap(), serde_json::to_value(&c).unwrap());
        assert!(!back.hotkeys.contains_key("micMute"), "a removed hotkey does not come back");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn headset_eq_is_kept_and_sent_again() {
        let mut c = HeadsetConfig { sidetone: Some(2), eq_bands: Some(vec![1.0; 10]), eq_name: Some("Mine".into()), ..Default::default() };
        c.merge(&HeadsetConfig { sidetone: Some(0), ..Default::default() });
        assert_eq!((c.sidetone, c.eq_name.as_deref()), (Some(0), Some("Mine")), "off is a value; the EQ stays");
        assert_eq!(c.payloads(), [vec![0x39, 0], vec![0x33, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22]]);
        assert!(HeadsetConfig::default().payloads().is_empty(), "never set here: never written");
        let top = HeadsetConfig { sidetone: Some(3), mic_volume: Some(7), auto_off_minutes: Some(90), mic_led_brightness: Some(3), ..Default::default() };
        assert!(top.validate().is_ok());
        assert!(HeadsetConfig { mic_led_brightness: Some(4), ..Default::default() }.validate().is_err());
    }

    #[test]
    fn a_mute_during_a_pass_is_kept() {
        let mic = |volume, muted| Channel { volume, muted, ..Default::default() };
        let mut c = Config::default();
        *c.channels.get_mut("mic").unwrap() = mic(1.0, true); // muted while the pass ran
        assert!(c.adopt_mic(&mic(1.0, false), &mic(0.4, false)));
        assert_eq!((c.channels["mic"].volume, c.channels["mic"].muted), (0.4, true));
        assert!(!c.adopt_mic(&mic(1.0, false), &mic(0.4, false)), "and stays");
        assert!(c.adopt_mic(&mic(0.4, true), &mic(0.4, false)), "Windows' own value is taken when the user did nothing");
        assert_eq!(parse_rgb("+12345"), None);
    }

    #[test]
    fn a_device_is_replaced_everywhere() {
        let mut c = Config::default();
        c.channels.insert("game".into(), Channel { device: Some("old".into()), fallback: Some("tv".into()), ..Default::default() });
        c.channels.insert("media".into(), Channel { device: Some("tv".into()), fallback: Some("old".into()), ..Default::default() });
        c.setups.insert("Desk".into(), BTreeMap::from([("game".into(), Some("old".into())), ("chat".into(), None)]));
        c.original_pins.insert("a.exe|out".into(), Some("old".into()));
        c.device_profiles.insert("game".into(), BTreeMap::from([("old".into(), "flat".into()), ("tv".into(), "loud".into())]));
        c.replace_device("old", "new");
        assert_eq!((c.channels["game"].device.as_deref(), c.channels["game"].fallback.as_deref()), (Some("new"), Some("tv")));
        assert_eq!((c.channels["media"].device.as_deref(), c.channels["media"].fallback.as_deref()), (Some("tv"), Some("new")));
        assert_eq!((&c.setups["Desk"]["game"], &c.setups["Desk"]["chat"]), (&Some("new".into()), &None));
        assert_eq!(c.original_pins["a.exe|out"], Some("new".into()));
        assert_eq!(c.device_profiles["game"], BTreeMap::from([("new".into(), "flat".into()), ("tv".into(), "loud".into())]));
    }

    #[test]
    fn screen_changes_are_checked() {
        let s = Screen::default();
        let pic = "0f".repeat(SCREEN_BYTES);
        let set = |v: serde_json::Value| s.with(&v);
        let p = set(serde_json::json!({ "mode": "picture", "frames": [pic], "delayMs": 200 })).unwrap();
        assert_eq!((p.mode, p.frames.len(), p.delay_ms, p.volume), (ScreenMode::Picture, 1, 200, true));
        assert_eq!(p.with(&serde_json::json!({ "mode": "live", "items": ["media"] })).unwrap().frames, p.frames, "the picture is kept");
        assert_eq!(parse_frame(&pic).unwrap(), vec![0x0f; SCREEN_BYTES]);
        for bad in [
            serde_json::json!([]),
            serde_json::json!({ "mode": "picture" }),
            serde_json::json!({ "mode": "disco" }),
            serde_json::json!({ "volume": 1 }),
            serde_json::json!({ "items": ["clock", "clock"] }),
            serde_json::json!({ "items": ["weather"] }),
            serde_json::json!({ "perPage": 4 }),
            serde_json::json!({ "text": "x".repeat(41) }),
            serde_json::json!({ "size": 3 }),
            serde_json::json!({ "delayMs": 10 }),
            serde_json::json!({ "frames": ["0f"] }),
            serde_json::json!({ "frames": ["é".repeat(SCREEN_BYTES)] }),
            serde_json::json!({ "frames": vec![pic.clone(); MAX_FRAMES + 1] }),
        ] {
            assert!(set(bad.clone()).is_err(), "{}", bad.to_string().chars().take(60).collect::<String>());
        }
    }
}

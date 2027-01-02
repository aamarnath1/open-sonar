//! Applies the config to Windows every couple of seconds (and right after any change):
//! pins each app in a channel to the channel's device and sets its volume/mute.

use crate::audio::{self, Session};
use crate::config::{ALL_CHANNELS, Channel, Config, OUTPUT_CHANNELS, OutConfig};
use crate::headset;
use crate::policy::Policy;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Media::Audio::{
    DEVICE_STATE, EDataFlow, ERole, IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl, eCapture, eCommunications, eConsole,
    eMultimedia, eRender,
};
use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

pub enum Cmd {
    Wake,
    /// Put every app back on the device it used before open-sonar touched it, then go read-only.
    Reset,
    /// open-sonar is quitting: move apps off the silent EQ device, then reply.
    Quit(Sender<()>),
}

/// Names of SteelSeries Sonar's virtual devices start with this.
pub const SONAR_PREFIX: &str = "SteelSeries Sonar";
/// The silent device apps play into when their channel runs through the EQ.
pub const SINK_NAME: &str = "Steam Streaming Speakers";
/// VB-Cable: we play the processed mic into "CABLE Input"; apps record it from "CABLE Output".
pub const CABLE_IN: &str = "CABLE Input (VB-Audio";
pub const CABLE_OUT: &str = "CABLE Output (VB-Audio";

#[derive(Serialize, Clone)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    /// Plumbing (Sonar's virtual devices, the EQ's silent device, VB-Cable), not something you
    /// listen to or talk into: device pickers leave these out.
    pub internal: bool,
    /// Outputs only: its format, what it is, and whether Windows adds its own spatial sound.
    pub about: Option<audio::About>,
}

impl DeviceInfo {
    pub fn new(id: String, name: String) -> Self {
        let internal = name.starts_with(SONAR_PREFIX) || name.contains("Steam Streaming") || (name.starts_with("CABLE") && name.contains("VB-Audio"));
        Self { id, name, internal, about: None }
    }
}

#[derive(Serialize, Clone)]
pub struct AppInfo {
    pub exe: String,
    /// Display name ("Microsoft Edge").
    pub name: String,
    pub channel: Option<String>,
    /// Device the app has its sound open on (empty = not running).
    pub device: String,
    /// A stream is running right now.
    pub playing: bool,
    pub volume: f32,
    pub muted: bool,
    /// Volume inside its channel, set by the user (1.0 = follow the channel).
    pub app_volume: f32,
    /// The user placed it or set its volume (filled in by the API).
    pub remembered: bool,
}

#[derive(Serialize, Clone, Default)]
pub struct Snapshot {
    pub outputs: Vec<DeviceInfo>,
    pub inputs: Vec<DeviceInfo>,
    pub apps: Vec<AppInfo>,
    pub error: Option<String>,
    /// Apps currently going through the EQ (exe names).
    pub eq_apps: Vec<String>,
    /// The silent device is present.
    pub eq_available: bool,
    /// The mic is going through the mic profile right now.
    pub mic_fx: bool,
    /// VB-Cable is installed.
    pub mic_fx_available: bool,
    /// Windows' default output and input device ids.
    pub default_output: Option<String>,
    pub default_input: Option<String>,
    /// Windows' default communications output (what calls use).
    pub default_comms: Option<String>,
    /// Why the processed mic is or is not running ("running", "idle: …", "off: …").
    pub mic_status: String,
    /// Channels of the silent device's format, when surround is on (8 = set to 7.1).
    pub sink_channels: Option<u16>,
    /// The walking test sound goes all the way around (7.1), not only from left to right.
    #[serde(skip)]
    pub walk_around: bool,
    /// Pipes running virtual 7.1 right now.
    pub surround_apps: usize,
}

pub struct Shared {
    pub config: Config,
    pub snapshot: Snapshot,
    /// Nova 7 status; None when no dongle is plugged in.
    pub headset: Option<headset::Status>,
    pub profiles: Vec<crate::profiles::Profile>,
}

pub type State = Arc<Mutex<Shared>>;

impl Shared {
    /// Copies of what the doctor reads, so it does not hold the lock while it checks.
    pub fn clone_for_doctor(&self) -> (Config, Snapshot, Option<headset::Status>) {
        (self.config.clone(), self.snapshot.clone(), self.headset.clone())
    }
}

struct Engine {
    state: State,
    tx: Sender<Cmd>,
    /// Master's link to the default output's Windows volume (routing on, a real device).
    master: Option<crate::master::Link>,
    e: IMMDeviceEnumerator,
    audio: audio::Cache,
    policy: Option<Policy>,
    /// (pid, flow) -> device we last made sure it is pinned to.
    pins: HashMap<(u32, i32), Option<String>>,
    /// Mic endpoint values last applied, None until adopted from Windows.
    mic: Option<Channel>,
    /// pid -> running EQ pipe.
    pipes: HashMap<u32, crate::pipe::Pipe>,
    /// The processed-mic pipe (real mic -> mic profile -> CABLE Input), while something listens.
    mic_pipe: Option<crate::pipe::Pipe>,
    /// The walking test sound, and the channel it walks on.
    walk: Option<(String, crate::pipe::Pipe)>,
    /// exe -> whether Windows' app volume reaches its sound (see `Reach`).
    reach: HashMap<String, Reach>,
    /// exe -> an app that plays on two devices at once (see `Apart`).
    apart: HashMap<String, Apart>,
    /// pid -> parent, read again only when an app with sound is not in it yet.
    parents: HashMap<u32, u32>,
    /// exe path -> display name (read once per exe).
    labels: HashMap<String, String>,
    /// Channels whose device was missing on the last pass (to log changes once).
    missing: HashSet<String>,
    /// Headset mic-mute button as last seen (None = headset off or not seen yet).
    headset_mute: Option<bool>,
    /// Sets Windows' default devices (manage_defaults).
    defaults: Option<crate::policy::Defaults>,
    /// An app is heard, and it is not known yet whether Windows' volume reaches it.
    listening_closely: bool,
    /// No pass has run yet (devices already missing at start are not announced).
    first_pass: bool,
    /// Mic monitor level, shared with the running mic pipe (f32 bits).
    monitor_level: Arc<std::sync::atomic::AtomicU32>,
}

/// Does Windows' app volume do anything to an app? Games that use spatial audio (ISpatialAudioClient) play past it:
/// their session has a volume, but its meter stays at zero while the game can be heard. Those get their
/// volume in our pipe instead.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Reach {
    /// Heard this many times since then, with the meter at zero each time.
    Unsure(u32, Instant),
    Yes,
    No,
}

impl Reach {
    /// `meter`: level of the app's sessions, `heard`: of what we capture from it, at the same moment.
    fn next(self, meter: f32, heard: f32, now: Instant) -> Reach {
        match self {
            _ if meter > 1e-5 => Reach::Yes,
            Reach::Unsure(n, since) if heard > 1e-3 => {
                if n >= 8 && now.duration_since(since).as_millis() >= 1500 { Reach::No } else { Reach::Unsure(n + 1, if n == 0 { now } else { since }) }
            }
            other => other,
        }
    }
}

/// An app that plays on the silent device and on a real one at the same time: Discord with a headset chosen in its
/// own settings keeps voices there while a stream's sound follows Windows. Capture takes all an app plays, so
/// a pipe would play the voices a second time. Such an app goes straight to its device, without the EQ.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Apart {
    since: Instant,
    /// Last time it played anything.
    last: Instant,
    sure: bool,
}

impl Apart {
    /// Longer than an app needs to move from one device to the other.
    const SURE: Duration = Duration::from_millis(600);
    /// Quiet for so long: it may play in another way now.
    const FORGET: Duration = Duration::from_secs(600);

    /// `both`: plays on both kinds of device now, `any`: plays anything.
    fn next(old: Option<Apart>, both: bool, any: bool, now: Instant) -> Option<Apart> {
        match old {
            Some(a) if a.sure => (any || now.duration_since(a.last) < Self::FORGET).then(|| Apart { last: if any { now } else { a.last }, ..a }),
            _ if !both => None,
            Some(a) => Some(Apart { last: now, sure: now.duration_since(a.since) >= Self::SURE, ..a }),
            None => Some(Apart { since: now, last: now, sure: false }),
        }
    }
}

/// Windows tells us when audio devices come, go or change: re-apply right away.
#[windows_core::implement(IMMNotificationClient)]
struct DeviceEvents(Sender<Cmd>);

impl IMMNotificationClient_Impl for DeviceEvents_Impl {
    fn OnDeviceStateChanged(&self, _: &windows_core::PCWSTR, _: DEVICE_STATE) -> windows_core::Result<()> {
        audio::devices_changed();
        let _ = self.0.send(Cmd::Wake);
        Ok(())
    }
    fn OnDeviceAdded(&self, _: &windows_core::PCWSTR) -> windows_core::Result<()> {
        audio::devices_changed();
        let _ = self.0.send(Cmd::Wake);
        Ok(())
    }
    fn OnDeviceRemoved(&self, _: &windows_core::PCWSTR) -> windows_core::Result<()> {
        audio::devices_changed();
        let _ = self.0.send(Cmd::Wake);
        Ok(())
    }
    fn OnDefaultDeviceChanged(&self, _: EDataFlow, _: ERole, _: &windows_core::PCWSTR) -> windows_core::Result<()> {
        audio::devices_changed();
        let _ = self.0.send(Cmd::Wake);
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &windows_core::PCWSTR, _: &PROPERTYKEY) -> windows_core::Result<()> {
        Ok(())
    }
}

pub fn run(state: State, first_run: bool, rx: Receiver<Cmd>, tx: Sender<Cmd>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    // The audio service may not be ready yet at logon: wait for it instead of giving up.
    let mut wait = 1;
    let e = loop {
        match audio::enumerator() {
            Ok(e) => break e,
            Err(err) => log!("engine: Core Audio unavailable ({err}), retrying in {wait} s"),
        }
        match rx.recv_timeout(Duration::from_secs(wait)) {
            Ok(Cmd::Quit(done)) => {
                let _ = done.send(());
                return;
            }
            Err(RecvTimeoutError::Disconnected) => return,
            _ => {}
        }
        wait = (wait * 2).min(30);
    };
    let events: IMMNotificationClient = DeviceEvents(tx.clone()).into();
    let _ = unsafe { e.RegisterEndpointNotificationCallback(&events) };
    let mut eng = Engine::new(state, e, tx);
    eng.policy = Policy::new().ok();
    match crate::policy::Defaults::new() {
        Ok(d) => eng.defaults = Some(d),
        Err(e) => log!("engine: PolicyConfig (Windows default devices) unavailable: {e}"),
    }
    if first_run {
        eng.import_from_sonar();
    }
    loop {
        // A panic in one pass is logged by the hook; the next pass tries again.
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| eng.tick())) {
            Ok(Err(err)) => crate::lock(&eng.state).snapshot.error = Some(err.to_string()),
            Ok(Ok(())) => {}
            Err(_) => log!("engine: pass panicked, trying again"),
        }
        // Several wake-ups at once (a slider being dragged) need one pass.
        // Windows and the headset tell when something changed; the regular pass is for what nobody tells.
        let mut cmd = rx.recv_timeout(if eng.listening_closely { Duration::from_millis(150) } else { Duration::from_secs(5) });
        while matches!(cmd, Ok(Cmd::Wake)) {
            match rx.try_recv() {
                Ok(next) => cmd = Ok(next),
                Err(_) => break,
            }
        }
        match cmd {
            Ok(Cmd::Reset) => eng.reset(),
            Ok(Cmd::Quit(done)) => {
                log!("engine: quit, moving apps off the EQ device");
                eng.quit();
                let _ = done.send(());
                return;
            }
            Ok(Cmd::Wake) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// "Headphones (7- Arctis Nova 7)" without the number Windows adds per USB port.
pub fn unnumbered(name: &str) -> String {
    if let Some((kind, rest)) = name.split_once(" (") {
        let model = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        if let (true, Some(model)) = (model.len() < rest.len(), model.strip_prefix("- ")) {
            return format!("{kind} ({model}");
        }
    }
    name.to_string()
}

/// The device that a missing one called `name` came back as: the only one present whose name
/// differs just in that number. The very same name is another device (two equal monitors).
fn moved_to<'a>(name: &str, present: impl Iterator<Item = (&'a String, &'a String)>) -> Option<String> {
    let mut same = present.filter(|(_, n)| *n != name && unnumbered(n) == unnumbered(name));
    let first = same.next()?;
    same.next().is_none().then(|| first.0.clone())
}

fn names(devs: &[audio::Device]) -> HashMap<String, String> {
    devs.iter().map(|d| (d.id.clone(), d.name.clone())).collect()
}

impl Engine {
    fn new(state: State, e: IMMDeviceEnumerator, tx: Sender<Cmd>) -> Self {
        Self { state, master: None, audio: audio::Cache::new(e.clone(), tx.clone()), tx, e, policy: None, pins: HashMap::new(), mic: None, pipes: HashMap::new(), mic_pipe: None, walk: None, reach: HashMap::new(), apart: HashMap::new(), parents: HashMap::new(), labels: HashMap::new(), missing: HashSet::new(), headset_mute: None, defaults: None, listening_closely: false, first_pass: true, monitor_level: Default::default() }
    }

    /// First run: copy what Sonar does today, so turning routing on changes nothing audible.
    /// Channel devices become Sonar's virtual devices and apps Sonar pinned join that channel.
    fn import_from_sonar(&mut self) {
        let Ok(outputs) = audio::devices(&self.e, eRender) else { return };
        let inputs = audio::devices(&self.e, eCapture).unwrap_or_default();
        let mut cfg = crate::lock(&self.state).config.clone();
        let find = |devs: &[audio::Device], key: &str| {
            devs.iter().find(|d| d.name.starts_with(&format!("SteelSeries Sonar - {key}"))).map(|d| d.id.clone())
        };
        for (ch, key) in [("game", "Gaming"), ("chat", "Chat"), ("media", "Media"), ("aux", "Aux")] {
            cfg.channels.get_mut(ch).unwrap().device = find(&outputs, key);
        }
        cfg.channels.get_mut("mic").unwrap().device = find(&inputs, "Microphone");
        if let (Some(policy), Ok(sessions)) = (&self.policy, audio::sessions(&self.e, eRender)) {
            for s in sessions {
                let Ok(Some(pin)) = policy.get(s.pid, eRender) else { continue };
                if let Some(ch) = OUTPUT_CHANNELS.iter().find(|c| cfg.channels[**c].device.as_deref() == Some(&pin)) {
                    cfg.rules.insert(s.exe.to_lowercase(), ch.to_string());
                }
            }
        }
        cfg.rules.entry("discord.exe".into()).or_insert("chat".into());
        cfg.rules.entry("spotify.exe".into()).or_insert("media".into());
        cfg.save();
        crate::lock(&self.state).config = cfg;
    }

    fn tick(&mut self) -> windows_core::Result<()> {
        let mut cfg = {
            let mut st = crate::lock(&self.state);
            let now = st.headset.as_ref().filter(|h| h.connected).map(|h| h.mic_muted);
            if let Some(m) = mirror_mute(st.config.mirror_headset_mute, self.headset_mute, now) {
                let mic = st.config.channels.get_mut("mic").unwrap();
                if mic.muted != m {
                    mic.muted = m;
                    log!("mic {} (headset button)", if m { "muted" } else { "unmuted" });
                    st.config.save();
                }
            }
            if now.is_some() {
                self.headset_mute = now;
            }
            st.config.for_audio()
        };
        self.audio.look()?;
        let (outputs, inputs) = (self.audio.devices(eRender), self.audio.devices(eCapture));
        let (render, capture) = (self.audio.sessions(eRender), self.audio.sessions(eCapture));
        let (out_names, in_names) = (names(&outputs), names(&inputs));

        // Windows takes a USB device in another port for a new one: follow it there.
        let chosen: BTreeSet<String> = cfg.channels.values().flat_map(|c| [&c.device, &c.fallback, &c.second]).flatten().cloned().collect();
        for old in chosen.iter().filter(|d| !out_names.contains_key(*d) && !in_names.contains_key(*d)) {
            let Some(name) = audio::device_name(&self.e, old) else { continue };
            let Some(new) = moved_to(&name, out_names.iter().chain(&in_names)) else { continue };
            log!("{name} is now {}: using it instead", out_names.get(&new).or(in_names.get(&new)).map_or("", |n| n.as_str()));
            cfg.replace_device(old, &new);
            let mut st = crate::lock(&self.state);
            st.config.replace_device(old, &new);
            st.config.save();
        }

        // For this pass, a channel whose device is missing (TV off, dongle unplugged) plays on its
        // fallback; it goes back by itself when the device returns. Log each change once.
        let mut missing = HashSet::new();
        // channel -> the devices it plays on now, if it has a second one.
        let mut both: HashMap<String, Vec<(String, OutConfig)>> = HashMap::new();
        for (ch, c) in cfg.channels.iter_mut() {
            let names = if ch == "mic" { &in_names } else { &out_names };
            both.insert(ch.clone(), two_devices(c, |d| names.contains_key(d)));
            let (active, gone) = active_device(c, |d| names.contains_key(d));
            if gone && !self.missing.contains(ch) {
                let on = active.as_ref().and_then(|d| names.get(d)).map_or("the Windows default", |n| n.as_str());
                log!("{ch}: device missing, playing on {on}");
                if !self.first_pass {
                    crate::tray::notify_limited(&format!("missing {ch}"), 30, crate::config::label(ch), &format!("Device unavailable: playing on {on}"));
                }
            } else if !gone && self.missing.contains(ch) {
                log!("{ch}: device is back");
                let on = c.device.as_ref().and_then(|d| names.get(d)).map_or("its device", |n| n.as_str());
                crate::tray::notify_limited(&format!("back {ch}"), 30, crate::config::label(ch), &format!("Back on {on}"));
            }
            if gone {
                missing.insert(ch.clone());
            }
            c.device = active;
        }
        self.missing = missing;
        self.first_pass = false;

        // Master and the default output's Windows volume are one. (volume, mute) for a channel's device:
        let master_dev = self.sync_master(&mut cfg, &out_names);
        let (master_rest, master_volume) = (cfg.master_rest, cfg.master.volume);
        let master = |dev: Option<&String>| master_on(dev, master_dev.as_ref(), master_rest, master_volume);

        let live: HashSet<u32> = render.iter().chain(&capture).map(|s| s.pid).collect();
        self.pins.retain(|(pid, _), _| live.contains(pid));

        let mut new_originals = BTreeMap::new();
        let mut new_rules = BTreeMap::new();
        let mut new_paths = BTreeMap::new();
        let (mut volume_set, mut volume_freed) = (BTreeSet::new(), BTreeSet::new());
        let mut new_apart = BTreeSet::new();
        let sink = outputs.iter().find(|d| d.name.contains(SINK_NAME)).map(|d| d.id.clone());
        let (headset, profiles, own_eqs) = {
            let st = crate::lock(&self.state);
            (st.headset.clone(), channel_eqs(&cfg, &st.profiles), app_eqs(&cfg, &st.profiles))
        };
        let default_name = self.audio.default_id(eRender, eConsole).and_then(|d| out_names.get(&d).cloned());
        let dial = |ch: &str, dev: Option<&String>| chatmix(ch, dev.map_or(default_name.as_ref(), |d| out_names.get(d)), headset.as_ref());
        let captures = sink.is_some() && crate::loopback::works();
        let night = cfg.night.enabled.then_some(cfg.night.strength);
        let eq_on = |exe: &str, ch: &str, c: &Channel| eq_route(cfg.eq, captures, own_eqs.contains_key(exe) || profiles.contains_key(ch) || !both[ch].is_empty() || c.has_effects() || cfg.night.enabled, c, &out_names);
        if render.iter().any(|s| !self.parents.contains_key(&s.pid)) {
            self.parents = audio::parents();
        }
        let aside = if cfg.enabled { steps_aside(&render.iter().map(|s| (s.pid, { let exe = s.exe.to_lowercase(); (cfg.rules.get(&exe).map(String::as_str), own_eqs.get(&exe).map(|p| p.id.as_str())) })).collect::<Vec<_>>(), &self.parents) } else { HashSet::new() };
        // Mic processing: EQ on, VB-Cable present, a mic profile chosen, and the mic channel set to
        // a real mic (Sonar's own mic device already has Sonar's processing).
        let cable_in = outputs.iter().find(|d| d.name.starts_with(CABLE_IN)).map(|d| d.id.clone());
        let cable_out = inputs.iter().find(|d| d.name.starts_with(CABLE_OUT)).map(|d| d.id.clone());
        let mic_dev = cfg.channels["mic"].device.clone();
        let mic_fx = cfg.eq
            && cable_in.is_some()
            && cable_out.is_some()
            && profiles.contains_key("mic")
            && mic_dev.as_ref().and_then(|d| in_names.get(d)).is_some_and(|n| !n.starts_with("SteelSeries Sonar") && !n.starts_with(CABLE_OUT));
        let mut duck_base = BTreeMap::new();
        // pid -> the volume an app should have: for our pipes to apply where Windows' own does nothing.
        let mut wanted_volume: HashMap<u32, f32> = HashMap::new();
        // pid -> the volume its sound has when we capture it, without ducking, and whether that comes on top.
        let mut comes_at: HashMap<u32, (f32, bool)> = HashMap::new();
        if cfg.enabled {
            for s in &render {
                let exe = s.exe.to_lowercase();
                if hidden(&exe) {
                    continue;
                }
                let Some((ch, new_rule)) = channel_for(&cfg, &exe) else {
                    if cfg.volume_set.contains(&exe) {
                        set_session(s, 1.0, false); // taken out of its channel: not muted or quiet any more
                        volume_freed.insert(exe);
                    }
                    continue;
                };
                if new_rule {
                    new_rules.insert(exe.clone(), ch.clone());
                }
                let Some(c) = cfg.channels.get(ch) else { continue };
                // A chosen device that is unplugged (TV off): leave the app where it is.
                if c.device.as_ref().is_none_or(|d| out_names.contains_key(d)) {
                    let apart = cfg.plays_apart.contains(&exe) || self.apart.get(&exe).is_some_and(|a| a.sure);
                    let target = if eq_on(&exe, ch, c) && !apart && !aside.contains(&s.pid) { sink.clone() } else { c.device.clone() };
                    self.pin(s, eRender, target, &cfg, &mut new_originals);
                }
                let app = cfg.app_volume.get(&exe).copied().unwrap_or(1.0);
                // On two devices each gets its own part of Master, after the pipe.
                // (Not yet while it still has a pipe for one device: that one would be too loud for a moment.)
                let two = Some(&s.device_id) == sink.as_ref() && !both[ch].is_empty() && eq_on(&exe, ch, c) && self.pipes.get(&s.pid).is_none_or(|p| p.several());
                let mut volume = app * c.volume * if two { 1.0 } else { dial(ch, c.device.as_ref()) * master(c.device.as_ref()) };
                let ducks = crate::duck::applies(&cfg.duck, ch);
                if two {
                    comes_at.insert(s.pid, (volume, ducks));
                } else {
                    comes_at.entry(s.pid).or_insert((volume, ducks));
                }
                if ducks {
                    duck_base.entry(s.pid).and_modify(|v: &mut f32| *v = v.min(volume)).or_insert(volume);
                    volume *= crate::duck::gain();
                }
                let muted = c.muted || cfg.master.muted;
                set_session(s, volume, muted);
                let wanted = if muted { 0.0 } else { volume };
                if two {
                    wanted_volume.insert(s.pid, wanted);
                } else {
                    wanted_volume.entry(s.pid).or_insert(wanted);
                }
                if !cfg.volume_set.contains(&exe) {
                    volume_set.insert(exe);
                }
            }
            let mic = &cfg.channels["mic"];
            if mic.device.as_ref().is_none_or(|d| in_names.contains_key(d)) {
                let target = if mic_fx { cable_out.clone() } else { mic.device.clone() };
                for s in capture.iter().filter(|s| cfg.rules.contains_key(&s.exe.to_lowercase())) {
                    self.pin(s, eCapture, target.clone(), &cfg, &mut new_originals);
                }
            }
            self.apply_mic(mic);
        } else {
            self.mic = None;
            self.restore_pending(&render, &cfg);
            for s in &render {
                let exe = s.exe.to_lowercase();
                if cfg.volume_set.contains(&exe) {
                    set_session(s, 1.0, false);
                    volume_freed.insert(exe);
                }
            }
        }

        *crate::lock(&crate::duck::BASE) = duck_base;

        // Anything of ours playing on the silent device is re-played to where it belongs, with the
        // channel's EQ when that is on, flat otherwise (e.g. after routing was turned off, until the
        // app reopens its sound). Never leave one of our apps silent.
        let mut want: HashMap<u32, (Option<String>, Option<(String, String)>)> = HashMap::new(); // pid -> (device, eq channel and app)
        if let Some(sink) = &sink {
            let on_sink: Vec<&Session> = render.iter().filter(|s| &s.device_id == sink).collect();
            let parents = &self.parents;
            let streams: Vec<(u32, &str, bool)> = render.iter().map(|s| (s.pid, s.device_id.as_str(), s.active)).collect();
            // A launcher that steps aside keeps its pipe only until its own sound has left the silent device.
            let left = |pid: u32| aside.contains(&pid) && !streams.contains(&(pid, sink.as_str(), true));
            let pids: HashSet<u32> = on_sink.iter().filter(|s| !owns_sink(&s.exe.to_lowercase()) && !left(s.pid)).map(|s| s.pid).collect();
            // An actual device instead of "Windows default", so a pipe moves when the default does.
            let default_out = self.audio.default_id(eRender, eConsole).filter(|d| d != sink);
            let now = Instant::now();
            let mut apart = HashMap::new();
            for s in &on_sink {
                let exe = s.exe.to_lowercase();
                if owns_sink(&exe) || apart.contains_key(&exe) || aside.contains(&s.pid) {
                    continue;
                }
                let (here, away) = (runs(s.pid, true, sink, &streams, parents), runs(s.pid, false, sink, &streams, parents));
                let old = self.apart.get(&exe).copied();
                let Some(a) = Apart::next(old, here && away, here || away, now) else { continue };
                if a.sure && old.is_none_or(|o| !o.sure) {
                    log!("{exe}: plays on two devices at once, so it goes straight to its device without the EQ. For the EQ, choose the default output in its own sound settings");
                    // Browsers can do it for a while with a tab that was open before; chat apps do it every time.
                    if cfg.rules.get(&exe).is_some_and(|ch| ch == "chat") && !cfg.plays_apart.contains(&exe) {
                        new_apart.insert(exe.clone());
                        let name = s.exe.trim_end_matches(".exe");
                        crate::tray::notify_limited(&format!("apart {exe}"), 600, name, &format!("{name} uses a sound device of its own, so open-sonar leaves its sound alone. Missing something? Set its output to Default and join the call again."));
                    }
                }
                apart.insert(exe, a);
            }
            self.apart = apart;
            for s in on_sink {
                // A child of another captured process is already in that capture (process tree).
                if ancestors(s.pid, parents).any(|p| pids.contains(&p)) {
                    continue;
                }
                let exe = s.exe.to_lowercase();
                if owns_sink(&exe) || left(s.pid) {
                    continue;
                }
                let rule = cfg.rules.get(&exe).filter(|_| cfg.enabled).and_then(|ch| Some((ch, cfg.channels.get(ch)?)));
                let original = cfg.original_pins.get(&format!("{exe}|out")).cloned();
                let target = match (rule, original) {
                    (Some((ch, c)), _) => Some((c.device.clone().filter(|d| out_names.contains_key(d)), eq_on(&exe, ch, c).then(|| (ch.clone(), exe.clone())))),
                    (None, Some(orig)) => Some((orig.filter(|d| d != sink && out_names.contains_key(d)), None)),
                    (None, None) => None,
                };
                if let Some((dev, ch)) = target {
                    let apart = cfg.plays_apart.contains(&exe) || self.apart.get(&exe).is_some_and(|a| a.sure);
                    if aside.contains(&s.pid) || needs_pipe(s.pid, sink, ch.is_some(), apart, &streams, parents) {
                        want.insert(s.pid, (dev.or_else(|| default_out.clone()), ch));
                    }
                }
            }
        }
        // Virtual 7.1 for Game: only when the silent device really takes 8 channels.
        let sink_channels = if cfg.surround { sink.as_deref().and_then(|id| audio::mix_channels(&self.e, id)) } else { None };
        let surround = |ch: &Option<(String, String)>| cfg.surround && !cfg.channels["game"].mono && sink_channels == Some(8) && ch.as_ref().is_some_and(|(ch, _)| ch == "game");
        let outs = |ch: &Option<(String, String)>| -> Option<Vec<crate::pipe::Out>> {
            let (name, _) = ch.as_ref()?;
            let list = both.get(name).filter(|l| !l.is_empty())?;
            Some(list.iter().map(|(d, o)| crate::pipe::Out { device: d.clone(), gain: if o.muted { 0.0 } else { o.volume * dial(name, Some(d)) * master(Some(d)) }, delay: o.delay as usize * crate::loopback::RATE as usize / 1000 }).collect())
        };
        // On two devices one may go or change without a break on the other, so those pipes go on.
        self.pipes.retain(|pid, p| p.alive() && want.get(pid).is_some_and(|(dev, ch)| if p.several() { outs(ch).is_some() } else { outs(ch).is_none() && &p.device == dev } && p.surround == surround(ch)));
        let mut eq_apps = Vec::new();
        for (pid, (dev, ch)) in want {
            // Changes when the channel, its profile or the profile's settings change.
            let c = ch.as_ref().and_then(|(c, _)| cfg.channels.get(c)).cloned().unwrap_or_default();
            let profile = ch.as_ref().and_then(|(ch, exe)| own_eqs.get(exe).or_else(|| profiles.get(ch)));
            let key = ch.as_ref().map(|_| sound_key(&c, profile, night)).unwrap_or_default();
            let eq = || sound(&c, profile, night, surround(&ch));
            let outs = outs(&ch);
            if let (Some(p), Some(outs)) = (self.pipes.get(&pid), &outs) {
                p.play_on(outs.clone());
            }
            match self.pipes.get_mut(&pid) {
                Some(p) if p.key != key => p.set_eq(eq(), key.clone()),
                Some(_) => {}
                None => {
                    if outs.is_some() {
                        let _ = self.tx.send(Cmd::Wake); // its volume in Windows changes now
                    }
                    let opts = crate::pipe::Options { surround: surround(&ch), outs, ..Default::default() };
                    self.pipes.insert(pid, crate::pipe::Pipe::start_with(crate::pipe::Source::Process(pid), dev, eq(), key.clone(), opts));
                }
            }
            if !key.is_empty() {
                if let Some(s) = render.iter().find(|s| s.pid == pid) {
                    eq_apps.push(s.exe.clone());
                }
            }
        }
        eq_apps.sort();
        eq_apps.dedup();
        self.listening_closely = self.apart.values().any(|a| !a.sure);
        for (pid, pipe) in &self.pipes {
            let Some(exe) = render.iter().find(|s| s.pid == *pid).map(|s| s.exe.to_lowercase()) else { continue };
            // The pipe captures the app with its children, so their meters count too.
            let meter = render.iter().filter(|s| s.pid == *pid || ancestors(s.pid, &self.parents).any(|p| p == *pid)).fold(0f32, |m, s| m.max(s.peak));
            let (heard, now) = (crate::pipe::heard(*pid), Instant::now());
            let r = self.reach.entry(exe.clone()).or_insert(Reach::Unsure(0, now));
            let next = r.next(meter, heard, now);
            if next == Reach::No && *r != Reach::No {
                log!("{exe}: Windows' app volume does not reach its sound (spatial audio): open-sonar applies it");
            }
            *r = next;
            self.listening_closely |= matches!(next, Reach::Unsure(..)) && heard > 1e-3;
            let (volume, ducks) = comes_at.get(pid).copied().unwrap_or((1.0, false));
            pipe.comes_at(volume, ducks);
            pipe.set_volume(if next == Reach::No { wanted_volume.get(pid).copied().unwrap_or(1.0) } else { 1.0 });
        }

        // The walking test sound takes the same way as an app of its channel.
        let walk = crate::walk::channel().filter(|ch| OUTPUT_CHANNELS.contains(&ch.as_str()));
        if let Some(name) = walk {
            let c = &cfg.channels[&name];
            let on = eq_on("", &name, c);
            let ch = on.then(|| (name.clone(), String::new()));
            let dev = c.device.clone().filter(|d| out_names.contains_key(d)).or_else(|| self.audio.default_id(eRender, eConsole).filter(|d| Some(d) != sink.as_ref()));
            let (outs, around) = (outs(&ch), surround(&ch));
            let volume = if c.muted || cfg.master.muted { 0.0 } else { c.volume * if outs.is_some() { 1.0 } else { dial(&name, dev.as_ref()) * master(dev.as_ref()) } };
            let profile = profiles.get(&name).filter(|_| on);
            let key = if on { sound_key(c, profile, night) } else { String::new() };
            let eq = || if on { sound(c, profile, night, around) } else { crate::profiles::flat() };
            let fits = |p: &crate::pipe::Pipe| p.alive() && p.surround == around && p.several() == outs.is_some() && (p.several() || p.device == dev);
            if !self.walk.as_ref().is_some_and(|(ch, p)| *ch == name && fits(p)) {
                self.walk = None;
                let opts = crate::pipe::Options { surround: around, outs: outs.clone(), ..Default::default() };
                self.walk = Some((name, crate::pipe::Pipe::start_with(crate::pipe::Source::Made(crate::walk::steps(around)), dev.clone(), eq(), key.clone(), opts)));
            }
            if let Some((_, p)) = &mut self.walk {
                p.set_volume(volume);
                p.comes_at(volume, false);
                if p.key != key {
                    p.set_eq(eq(), key);
                }
                p.play_on(outs.unwrap_or_default());
            }
        } else {
            self.walk = None;
        }
        let walk_around = self.walk.as_ref().is_some_and(|(_, p)| p.surround);

        // The mic pipe runs while one of our apps records from CABLE Output (with the mic profile
        // when mic processing is on, flat otherwise, so an app left there still hears the mic).
        // Windows' default devices follow the channels (manage_defaults, routing on).
        if cfg.enabled && cfg.manage_defaults {
            let mic_target = if mic_fx { cable_out.clone() } else { cfg.channels["mic"].device.clone() };
            let current = [eConsole, eCommunications].map(|r| self.audio.default_id(eRender, r));
            let current_in = [eConsole, eCommunications].map(|r| self.audio.default_id(eCapture, r));
            for (what, id) in default_changes(&cfg, mic_target.as_ref(), &current, &current_in) {
                let (flow_roles, names): (&[ERole], _) = match what {
                    "output" => (&[eConsole, eMultimedia], &out_names),
                    "communications" => (&[eCommunications], &out_names),
                    _ => (&[eConsole, eMultimedia, eCommunications], &in_names),
                };
                let name = names.get(&id).map_or(id.as_str(), |n| n.as_str());
                match self.defaults.as_ref().map(|d| d.set(&id, flow_roles)) {
                    Some(Ok(())) => log!("Windows default {what} -> {name}"),
                    Some(Err(e)) => log!("Windows default {what} -> {name} failed: {e}"),
                    None => log!("Windows default {what}: PolicyConfig unavailable"),
                }
            }
        }

        // A muted Mic channel stops the pipe, so apps on CABLE Output get true silence. With
        // managed defaults, any app recording the default (CABLE Output) counts too.
        let testing = mic_test_on();
        self.monitor_level.store(cfg.monitor.level.clamp(0.0, 1.0).to_bits(), std::sync::atomic::Ordering::Relaxed);
        let monitor = cfg.monitor.enabled.then(|| cfg.channels["chat"].device.clone());
        let listening = !cfg.channels["mic"].muted && (testing || monitor.is_some() || cable_out.as_ref().is_some_and(|out| {
            capture.iter().any(|s| {
                let exe = s.exe.to_lowercase();
                &s.device_id == out
                    && (cfg.rules.contains_key(&exe) || cfg.original_pins.contains_key(&format!("{exe}|in")) || (cfg.enabled && cfg.manage_defaults && !hidden(&exe)))
            })
        }));
        let source = mic_dev
            .clone()
            .filter(|d| in_names.contains_key(d) && Some(d) != cable_out.as_ref())
            .or_else(|| self.audio.default_id(eCapture, eConsole).filter(|d| Some(d) != cable_out.as_ref()));
        match (listening, &cable_in, source) {
            (true, Some(cable), Some(src)) => {
                let key = if mic_fx { profiles.get("mic").map(|p| format!("{}:{}:{src}", p.id, p.revision())).unwrap_or_default() } else { format!("flat:{src}") };
                let restart = self.mic_pipe.as_ref().is_none_or(|p| !p.alive() || !p.key.ends_with(&format!(":{src}")) || p.monitor != monitor);
                if restart {
                    self.mic_pipe = None;
                    let eq = if mic_fx { profiles["mic"].build() } else { crate::profiles::flat() };
                    let opts = crate::pipe::Options { monitor: monitor.clone().map(|d| (d, self.monitor_level.clone())), ..Default::default() };
                    self.mic_pipe = Some(crate::pipe::Pipe::start_with(crate::pipe::Source::Device(src), Some(cable.clone()), eq, key, opts));
                } else if let Some(p) = self.mic_pipe.as_mut().filter(|p| p.key != key) {
                    let eq = if mic_fx { profiles["mic"].build() } else { crate::profiles::flat() };
                    p.set_eq(eq, key);
                }
            }
            _ => self.mic_pipe = None,
        }
        // Why the processed mic is or is not running, for the page.
        let real_mic = mic_dev.as_ref().and_then(|d| in_names.get(d)).is_some_and(|n| !n.starts_with("SteelSeries Sonar") && !n.starts_with(CABLE_OUT));
        let mic_status = if !cfg.eq {
            "off: EQ is off"
        } else if cable_in.is_none() || cable_out.is_none() {
            "off: VB-Cable is not installed"
        } else if !profiles.contains_key("mic") {
            "off: no mic profile selected"
        } else if !real_mic {
            "off: set the Mic channel to a real mic"
        } else if cfg.channels["mic"].muted {
            "stopped: the Mic channel is muted"
        } else if !listening {
            "idle: nothing is recording CABLE Output"
        } else if self.mic_pipe.as_ref().is_none_or(|p| !p.alive()) {
            "off: the mic pipe could not start (see the log)"
        } else if testing {
            "running (test)"
        } else {
            "running"
        };

        // Where each app lives, for its icon and name. The first path is kept while it exists, so
        // two programs with the same exe name do not take turns.
        for s in render.iter().filter(|s| !s.path.is_empty()) {
            let exe = s.exe.to_lowercase();
            let known = cfg.app_paths.get(&exe).is_some_and(|p| *p == s.path || std::path::Path::new(p).exists());
            if !known && !unlisted(&exe) {
                cfg.app_paths.insert(exe.clone(), s.path.clone());
                new_paths.insert(exe, s.path.clone());
            }
        }
        for path in cfg.app_paths.values() {
            self.labels.entry(path.clone()).or_insert_with(|| crate::icon::display_name(path));
        }

        let mut st = crate::lock(&self.state);
        let mut changed = !new_originals.is_empty() || !new_rules.is_empty() || !new_paths.is_empty() || !volume_set.is_empty() || !volume_freed.is_empty() || !new_apart.is_empty();
        st.config.plays_apart.append(&mut new_apart);
        st.config.volume_set.append(&mut volume_set);
        st.config.volume_set.retain(|exe| !volume_freed.contains(exe));
        st.config.app_paths.append(&mut new_paths);
        st.config.original_pins.append(&mut new_originals);
        for (exe, ch) in new_rules {
            // Unless the user took it out of its channel during this pass.
            if !st.config.unrouted.contains(&exe) {
                if let std::collections::btree_map::Entry::Vacant(v) = st.config.rules.entry(exe.clone()) {
                    v.insert(ch);
                    st.config.auto_rules.get_or_insert_default().insert(exe);
                }
            }
        }
        if let (true, Some(m)) = (cfg.enabled, &self.mic) {
            changed |= st.config.adopt_mic(&cfg.channels["mic"], m);
        }
        st.snapshot = Snapshot {
            outputs: outputs.into_iter().map(|d| DeviceInfo { about: d.about, ..DeviceInfo::new(d.id, d.name) }).collect(),
            inputs: inputs.into_iter().map(|d| DeviceInfo::new(d.id, d.name)).collect(),
            apps: apps(&render, &st.config, &out_names, &self.labels),
            error: self.policy.is_none().then(|| "per-app routing API unavailable on this Windows build".into()),
            eq_apps,
            eq_available: captures,
            mic_fx: mic_fx && self.mic_pipe.is_some(),
            mic_status: mic_status.to_string(),
            sink_channels,
            walk_around,
            surround_apps: self.pipes.values().filter(|p| p.surround).count(),
            mic_fx_available: cable_in.is_some() && cable_out.is_some(),
            default_output: self.audio.default_id(eRender, eConsole),
            default_input: self.audio.default_id(eCapture, eConsole),
            default_comms: self.audio.default_id(eRender, eCommunications),
        };
        if changed {
            st.config.save();
        }
        drop(st);
        crate::config::touch();
        Ok(())
    }

    /// Pin one session's process to `device`, remembering where it was before the first change.
    fn pin(&mut self, s: &Session, flow: EDataFlow, device: Option<String>, cfg: &Config, originals: &mut BTreeMap<String, Option<String>>) {
        let key = (s.pid, flow.0);
        if self.pins.get(&key) == Some(&device) {
            return;
        }
        self.pins.insert(key, device.clone());
        let Some(policy) = &self.policy else { return };
        let Ok(current) = policy.get(s.pid, flow) else { return };
        if current == device {
            return;
        }
        let k = format!("{}|{}", s.exe.to_lowercase(), if flow == eRender { "out" } else { "in" });
        if !cfg.original_pins.contains_key(&k) {
            originals.entry(k).or_insert(current);
        }
        let _ = policy.set(s.pid, flow, device.as_deref());
    }

    /// Link Master to the default output (again when that changes) and sync them. Returns the
    /// linked device; None while read-only or when the default is a virtual device.
    fn sync_master(&mut self, cfg: &mut Config, names: &HashMap<String, String>) -> Option<String> {
        let device = self.audio.default_id(eRender, eConsole)
            .filter(|d| cfg.enabled && names.get(d).is_some_and(|n| !DeviceInfo::new(d.clone(), n.clone()).internal));
        let before = (cfg.master.volume, cfg.master.muted, cfg.master_rest);
        if self.master.as_ref().map(|l| &l.device) != device.as_ref() {
            self.master = device.and_then(|d| crate::master::Link::new(&self.e, &d, cfg.master_rest, self.tx.clone()));
            if let Some(l) = &self.master {
                (cfg.master.volume, cfg.master.muted) = l.values();
            }
        }
        let link = self.master.as_mut()?;
        let Some(((volume, muted), rest)) = link.sync(&cfg.master) else {
            self.master = None;
            return None;
        };
        let device = link.device.clone();
        (cfg.master.volume, cfg.master.muted, cfg.master_rest) = (volume, muted, rest);
        if before != (volume, muted, rest) {
            let mut st = crate::lock(&self.state);
            // Unless the user moved Master meanwhile: the next pass applies that.
            if (st.config.master.volume, st.config.master.muted) == (before.0, before.1) {
                (st.config.master.volume, st.config.master.muted) = (volume, muted);
            }
            st.config.master_rest = rest;
            st.config.save();
        }
        Some(device)
    }

    /// Mic device volume/mute. The first time, adopt Windows' current values instead of overwriting them.
    fn apply_mic(&mut self, mic: &Channel) {
        // "Windows default" is a real mic too: mute that one.
        let mic = &Channel { device: mic.device.clone().or_else(|| self.audio.default_id(eCapture, eConsole)), ..mic.clone() };
        if self.mic.as_ref().is_some_and(|l| (l.volume, l.muted, &l.device) == (mic.volume, mic.muted, &mic.device)) {
            return; // as it was set last time
        }
        let Some(dev) = mic.device.as_deref().and_then(|id| audio::device(&self.e, id)) else { return };
        let Ok(ep) = audio::endpoint_volume(&dev) else { return };
        unsafe {
            match &self.mic {
                None => {
                    let volume = ep.GetMasterVolumeLevelScalar().unwrap_or(1.0);
                    let muted = ep.GetMute().map(|b| b.as_bool()).unwrap_or(false);
                    self.mic = Some(Channel { volume, muted, device: mic.device.clone(), fallback: None, ..Default::default() });
                }
                Some(last) if last.volume != mic.volume || last.muted != mic.muted || last.device != mic.device => {
                    let _ = ep.SetMasterVolumeLevelScalar(mic.volume, std::ptr::null());
                    let _ = ep.SetMute(mic.muted, std::ptr::null());
                    self.mic = Some(mic.clone());
                }
                _ => {}
            }
        }
    }

    /// While read-only, put back any app open-sonar moved that is running now.
    fn restore_pending(&mut self, render: &[Session], cfg: &Config) {
        if cfg.original_pins.is_empty() {
            return;
        }
        let Some(policy) = &self.policy else { return };
        let mut done = Vec::new();
        let capture = audio::sessions(&self.e, eCapture).unwrap_or_default();
        for (k, original) in &cfg.original_pins {
            let (exe, dir) = k.split_once('|').unwrap_or((k, "out"));
            let (flow, list) = if dir == "in" { (eCapture, &capture[..]) } else { (eRender, render) };
            let mut hit = false;
            for s in list.iter().filter(|s| s.exe.eq_ignore_ascii_case(exe)) {
                if policy.set(s.pid, flow, original.as_deref()).is_ok() {
                    hit = true;
                }
                if flow == eRender {
                    set_session(s, 1.0, false);
                }
            }
            if hit {
                done.push(k.clone());
            }
        }
        if done.is_empty() {
            return;
        }
        let mut st = crate::lock(&self.state);
        for k in done {
            st.config.original_pins.remove(&k);
        }
        st.config.save();
    }

    /// Before exiting: apps pinned to the silent device go back to their channel's device (or
    /// where they were), so they are not left silent once our pipes stop. Their open streams only
    /// move when they reopen them.
    fn quit(&mut self) {
        // On two devices the first one's own volume, Master and the dial come after the pipe. Without it they go
        // into the app's volume, so nothing gets louder.
        for s in audio::sessions(&self.e, eRender).unwrap_or_default() {
            if let Some(gain) = self.pipes.get(&s.pid).and_then(|p| p.first_gain()) {
                set_session(&s, s.volume * gain, s.muted);
            }
        }
        if let Some(policy) = &self.policy {
            let cfg = crate::lock(&self.state).config.clone();
            unpin(&self.e, policy, &cfg);
        }
        self.pipes.clear();
        self.mic_pipe = None;
        self.walk = None;
        crate::config::flush(&self.state);
    }

    fn reset(&mut self) {
        let mut st = crate::lock(&self.state);
        st.config.set_enabled(false, "reset routing");
        st.config.save();
        drop(st);
        self.pins.clear();
    }
}

/// Apps pinned to the silent EQ device go back to their channel's device (or where they were), and
/// apps recording from CABLE Output go back to the mic channel's device, so nothing is left silent
/// once open-sonar's pipes stop. Used on Quit, at shutdown, and by the watchdog after crashes.
pub fn unpin(e: &IMMDeviceEnumerator, policy: &Policy, cfg: &Config) {
    let Ok(outputs) = audio::devices(e, eRender) else { return };
    if let Some(sink) = outputs.iter().find(|d| d.name.contains(SINK_NAME)).map(|d| d.id.clone()) {
        for s in audio::sessions(e, eRender).unwrap_or_default() {
            if policy.get(s.pid, eRender).ok().flatten().as_deref() != Some(sink.as_str()) {
                continue;
            }
            let exe = s.exe.to_lowercase();
            let back = cfg.rules.get(&exe).and_then(|ch| cfg.channels.get(ch)).map(|c| c.device.clone());
            let back = back.unwrap_or_else(|| cfg.original_pins.get(&format!("{exe}|out")).cloned().flatten());
            let _ = policy.set(s.pid, eRender, back.as_deref());
        }
    }
    let Ok(inputs) = audio::devices(e, eCapture) else { return };
    let Some(cable_out) = inputs.iter().find(|d| d.name.starts_with(CABLE_OUT)).map(|d| d.id.clone()) else { return };
    for s in audio::sessions(e, eCapture).unwrap_or_default() {
        if policy.get(s.pid, eCapture).ok().flatten().as_deref() == Some(cable_out.as_str()) {
            let mic = cfg.channels["mic"].device.clone().filter(|d| d != &cable_out);
            let _ = policy.set(s.pid, eCapture, mic.as_deref());
        }
    }
}

fn set_session(s: &Session, volume: f32, muted: bool) {
    unsafe {
        if (s.volume - volume).abs() > 0.004 {
            let _ = s.control.SetMasterVolume(volume, std::ptr::null());
        }
        if s.muted != muted {
            let _ = s.control.SetMute(muted, std::ptr::null());
        }
    }
}

/// Windows default devices to change: ("output" | "communications" | "input", device id) where the
/// wanted device differs from the current default. Wanted: output = Game's device, communications
/// = Chat's device, input = `mic` (the Mic channel's device, or CABLE Output while mic processing
/// is on). `cfg` has the active devices; a channel on "Windows default" leaves its role alone.
/// `out_now` / `in_now`: current [console, communications] defaults.
fn default_changes(cfg: &Config, mic: Option<&String>, out_now: &[Option<String>; 2], in_now: &[Option<String>; 2]) -> Vec<(&'static str, String)> {
    let mut v = Vec::new();
    if let Some(d) = cfg.channels.get("game").and_then(|c| c.device.clone()).filter(|d| out_now[0].as_ref() != Some(d)) {
        v.push(("output", d));
    }
    if let Some(d) = cfg.channels.get("chat").and_then(|c| c.device.clone()).filter(|d| out_now[1].as_ref() != Some(d)) {
        v.push(("communications", d));
    }
    if let Some(d) = mic.filter(|d| in_now.iter().any(|n| n.as_ref() != Some(*d))) {
        v.push(("input", d.clone()));
    }
    v
}

/// Mic mute to apply after the headset button: the button's new state, only when it changed since
/// the last time it was seen (so muting from the PC is not undone), and only when mirroring is on.
fn mirror_mute(enabled: bool, last: Option<bool>, now: Option<bool>) -> Option<bool> {
    match (last, now) {
        (Some(l), Some(n)) if enabled && l != n => Some(n),
        _ => None,
    }
}

/// Device a channel plays on now, and whether its own device is missing: its device while it is
/// present; while it is missing, the second one it plays on anyway, or the fallback if that is present, else the
/// Windows default (None).
pub fn active_device(c: &Channel, present: impl Fn(&str) -> bool) -> (Option<String>, bool) {
    match &c.device {
        Some(d) if !present(d) => (c.second.clone().filter(|s| present(s) && !c.outs[1].muted).or_else(|| c.fallback.clone()).filter(|f| present(f)), true),
        d => (d.clone(), false),
    }
}

/// What open-sonar itself does for Master on a device. `linked`: the one whose Windows volume is Master.
fn master_on(dev: Option<&String>, linked: Option<&String>, rest: f32, volume: f32) -> f32 {
    match linked {
        Some(linked) if dev.is_none_or(|d| d == linked) => 1.0, // Windows applies it
        Some(_) => rest,
        None => volume,
    }
}

/// The devices a channel with a second one plays on now, with what each has for itself. Empty = it plays on
/// one device like any channel: no second one, the same twice, both missing, the first is "Windows default", or the
/// first is missing and the second muted (then the spare device plays, see `active_device`).
fn two_devices(c: &Channel, present: impl Fn(&str) -> bool) -> Vec<(String, OutConfig)> {
    let (Some(first), Some(second)) = (&c.device, &c.second) else { return Vec::new() };
    if first == second || !present(first) && c.outs[1].muted {
        return Vec::new();
    }
    [first, second].into_iter().cloned().zip(c.outs.iter().cloned()).filter(|(d, _)| present(d)).collect()
}

/// Until when the page's "Test mic" keeps the processed-mic pipe running.
static MIC_TEST_UNTIL: Mutex<Option<std::time::Instant>> = Mutex::new(None);

/// Keep the processed-mic pipe running for 3 s (the page asks again while the test is on).
/// Returns true when the test was not running before (so the engine should be woken).
pub fn request_mic_test() -> bool {
    let mut t = crate::lock(&MIC_TEST_UNTIL);
    let was_on = t.is_some_and(|t| t > std::time::Instant::now());
    *t = Some(std::time::Instant::now() + Duration::from_secs(3));
    !was_on
}

fn mic_test_on() -> bool {
    crate::lock(&MIC_TEST_UNTIL).is_some_and(|t| t > std::time::Instant::now())
}

/// Ids of Sonar's virtual devices that are present now.
pub fn sonar_ids(snap: &Snapshot) -> HashSet<String> {
    snap.outputs.iter().chain(&snap.inputs).filter(|d| d.name.starts_with(SONAR_PREFIX)).map(|d| d.id.clone()).collect()
}

/// Channels, in display order, whose device is one of Sonar's.
pub fn channels_on_sonar(cfg: &Config, sonar: &HashSet<String>) -> Vec<String> {
    ALL_CHANNELS
        .iter()
        .filter(|ch| cfg.channels.get(**ch).and_then(|c| c.device.as_ref()).is_some_and(|d| sonar.contains(d)))
        .map(|ch| ch.to_string())
        .collect()
}

/// Move every channel on a Sonar device to `output` (the mic to `input`), and make original pins
/// that point at Sonar's devices go back to the Windows default instead (those devices disappear
/// with GG). Returns the channels moved. GG and Windows' default devices are not touched.
pub fn leave_sonar(cfg: &mut Config, sonar: &HashSet<String>, output: Option<&str>, input: Option<&str>) -> Result<Vec<String>, String> {
    let moved = channels_on_sonar(cfg, sonar);
    if output.is_none() && moved.iter().any(|ch| ch != "mic") {
        return Err("expected {\"output\": \"<device id>\"}: output channels are on Sonar's devices".into());
    }
    if input.is_none() && moved.iter().any(|ch| ch == "mic") {
        return Err("expected {\"input\": \"<device id>\"}: the mic is on Sonar's device".into());
    }
    for ch in &moved {
        let target = if ch == "mic" { input } else { output };
        cfg.channels.get_mut(ch).unwrap().device = target.map(str::to_string);
    }
    for pin in cfg.original_pins.values_mut() {
        if pin.as_ref().is_some_and(|d| sonar.contains(d)) {
            *pin = None;
        }
    }
    Ok(moved)
}

/// Channel for an app: its rule, else the default channel (`true` = a new rule to remember),
/// except for apps that must never be routed or that the user took out of their channel.
fn channel_for<'a>(cfg: &'a Config, exe: &str) -> Option<(&'a String, bool)> {
    match (cfg.rules.get(exe), &cfg.default_channel) {
        (Some(ch), _) => Some((ch, false)),
        (None, Some(def)) if !owns_sink(exe) && !cfg.unrouted.contains(exe) => Some((def, true)),
        _ => None,
    }
}

/// A channel's sound goes through our EQ: EQ on, silent device present, a profile chosen, and the
/// channel plays straight to a real device (on Sonar's devices Sonar does its own EQ).
fn eq_route(eq: bool, sink: bool, profile: bool, c: &Channel, names: &HashMap<String, String>) -> bool {
    eq && sink && profile && c.device.as_ref().and_then(|d| names.get(d)).is_some_and(|n| !n.starts_with("SteelSeries Sonar"))
}

/// Everything that makes up the sound of a channel or an app, to see when it changed.
fn sound_key(c: &Channel, profile: Option<&crate::profiles::Profile>, night: Option<u8>) -> String {
    let p = profile.map(|p| format!("{}:{}", p.id, p.revision())).unwrap_or_default();
    format!("{p}|{}|{}|{}|{}|{}|{night:?}", c.boost, if c.in_space() { c.width as i32 } else { -1 }, c.distance, c.balance, c.mono)
}

/// That sound, ready to run. `placed`: 7.1 that is mixed for headphones already, so it only gets the room.
fn sound(c: &Channel, profile: Option<&crate::profiles::Profile>, night: Option<u8>, placed: bool) -> dsp::Eq {
    let eq = profile.map_or_else(crate::profiles::flat, |p| p.build()).with_boost(c.boost).with_sides(c.mono, c.balance);
    let rate = crate::loopback::RATE as f32;
    let eq = if let Some(n) = night { eq.with_night(n as f32 / 100.0, rate) } else { eq };
    if c.in_space() { eq.with_spatial(c.width as f32 / 100.0, c.distance as f32 / 100.0, placed, rate) } else { eq }
}

/// Selected profile for each output channel whose EQ would do something.
fn channel_eqs(cfg: &Config, profiles: &[crate::profiles::Profile]) -> HashMap<String, crate::profiles::Profile> {
    crate::config::ALL_CHANNELS
        .iter()
        .filter_map(|ch| {
            // `cfg` carries the active devices, so a profile remembered for the device wins.
            let id = cfg.effective_profile(ch, cfg.channels.get(*ch)?.device.as_ref())?;
            let p = profiles.iter().find(|p| p.channel == *ch && &p.id == id)?;
            Some((ch.to_string(), p.clone()))
        })
        .collect()
}

/// The profiles that apps have for themselves. One that was deleted, or belongs to another channel than the
/// app is in now, does not count: the app sounds like its channel again.
fn app_eqs(cfg: &Config, profiles: &[crate::profiles::Profile]) -> HashMap<String, crate::profiles::Profile> {
    cfg.app_profile.iter().filter_map(|(exe, id)| Some((exe.clone(), profiles.iter().find(|p| Some(&p.channel) == cfg.rules.get(exe) && &p.id == id)?.clone()))).collect()
}

/// An app's channel, and its own profile.
type Way<'a> = (Option<&'a str>, Option<&'a str>);

/// Launchers that go straight to their device for now, without a preset: capture always takes an app with
/// everything it started, so a game with a preset of its own needs its launcher out of the way.
/// The same if the game is in another channel.
/// `apps`: (pid, its channel and own profile) of everything with sound.
fn steps_aside(apps: &[(u32, Way)], parents: &HashMap<u32, u32>) -> HashSet<u32> {
    if apps.windows(2).all(|w| w[0].1 == w[1].1) {
        return HashSet::new();
    }
    let own: HashMap<u32, Way> = apps.iter().copied().collect();
    apps.iter().flat_map(|(pid, mine)| ancestors(*pid, parents).filter(|p| own.get(p).is_some_and(|theirs| theirs != mine)).collect::<Vec<_>>()).collect()
}

/// Parent, grandparent, ... of `pid`.
fn ancestors(pid: u32, parents: &HashMap<u32, u32>) -> impl Iterator<Item = u32> + '_ {
    let mut cur = pid;
    std::iter::from_fn(move || {
        let p = *parents.get(&cur)?;
        if p == 0 || p == cur {
            return None;
        }
        cur = p;
        Some(p)
    })
    .take(32)
}

/// Whether an app with a session on the silent device needs a pipe. Capture takes everything the
/// process tree plays, on any device, and Windows keeps listing the silent-device session after the
/// app has moved on. So a pipe for an app that now plays elsewhere (e.g. on Sonar's device while GG
/// runs) would play its sound a second time.
/// `eq`: the app's channel runs through the EQ, so its next sound is expected on the silent device
/// and the pipe stays ready between sounds. `streams`: (pid, device id, running now).
/// `apart`: it plays on two devices (see `Apart`), so a pipe only helps while all of it is on the silent one.
fn needs_pipe(pid: u32, sink: &str, eq: bool, apart: bool, streams: &[(u32, &str, bool)], parents: &HashMap<u32, u32>) -> bool {
    let running = |on_sink: bool| runs(pid, on_sink, sink, streams, parents);
    if apart { running(true) && !running(false) } else { running(true) || (eq && !running(false)) }
}

/// Whether the process or one of its children plays on the silent device (or, `on_sink` false, on another).
fn runs(pid: u32, on_sink: bool, sink: &str, streams: &[(u32, &str, bool)], parents: &HashMap<u32, u32>) -> bool {
    streams.iter().any(|(p, dev, active)| *active && (*dev == sink) == on_sink && (*p == pid || ancestors(*p, parents).any(|a| a == pid)))
}

/// ChatMix dial: scales Game and Chat where they play on the headset itself, not on a TV or speakers (and not on
/// Sonar's own devices, where GG applies it). `device`: the name of the output.
fn chatmix(ch: &str, device: Option<&String>, headset: Option<&headset::Status>) -> f32 {
    let Some(h) = headset.filter(|h| h.connected && device.is_some_and(|n| n.contains(headset::NAME))) else { return 1.0 };
    match ch {
        "game" => h.game as f32 / 100.0,
        "chat" => h.chat as f32 / 100.0,
        _ => 1.0,
    }
}

/// System processes that are never listed or auto-assigned.
fn hidden(exe: &str) -> bool {
    const HIDDEN: [&str; 5] = ["audiodg.exe", "steelseriessonar.exe", "steelseriesggclient.exe", "shellexperiencehost.exe", "open-sonar.exe"];
    // Our own sound (the EQ pipes) must never be listed, assigned or routed.
    HIDDEN.contains(&exe) || exe.starts_with("pid") || std::env::current_exe().ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase())).as_deref() == Some(exe)
}

/// Never routed or captured: steam.exe (it plays on Steam Streaming Speakers itself, for Remote
/// Play) and the hidden system/own processes.
fn owns_sink(exe: &str) -> bool {
    exe == "steam.exe" || hidden(exe)
}

/// Background processes that are routed like any app but are only noise in the app list.
fn unlisted(exe: &str) -> bool {
    hidden(exe) || exe == "svchost.exe" || exe.starts_with("steelseries")
}

/// One row per exe that has an output session (system processes left out).
fn apps(render: &[Session], cfg: &Config, names: &HashMap<String, String>, labels: &HashMap<String, String>) -> Vec<AppInfo> {
    let label = |exe: &str| cfg.app_paths.get(exe).and_then(|p| labels.get(p)).cloned().unwrap_or_else(|| exe.strip_suffix(".exe").unwrap_or(exe).to_string());
    let mut by_exe: BTreeMap<String, AppInfo> = BTreeMap::new();
    for s in render {
        let key = s.exe.to_lowercase();
        if unlisted(&key) {
            continue;
        }
        let device = names.get(&s.device_id).cloned().unwrap_or_default();
        let app = by_exe.entry(key.clone()).or_insert_with(|| AppInfo {
            exe: s.exe.clone(),
            name: label(&key),
            channel: cfg.rules.get(&key).cloned(),
            device: device.clone(),
            playing: false,
            volume: s.volume,
            muted: s.muted,
            app_volume: cfg.app_volume.get(&key).copied().unwrap_or(1.0),
            remembered: false,
        });
        // Leftover sessions on other devices are listed too: show the one that is playing.
        if s.active && !app.playing {
            (app.device, app.playing) = (device, true);
        }
    }
    // Apps with a rule that are not running are still listed, so they can be reassigned.
    for (exe, ch) in cfg.rules.iter().filter(|(exe, _)| !unlisted(exe)) {
        by_exe.entry(exe.clone()).or_insert_with(|| AppInfo {
            exe: exe.clone(),
            name: label(exe),
            channel: Some(ch.clone()),
            device: String::new(),
            playing: false,
            volume: 0.0,
            muted: false,
            app_volume: cfg.app_volume.get(exe).copied().unwrap_or(1.0),
            remembered: false,
        });
    }
    by_exe.into_values().collect()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Shared state with defaults and no audio.
    pub fn state() -> State {
        Arc::new(Mutex::new(Shared { config: Config::default(), snapshot: Snapshot::default(), headset: None, profiles: Vec::new() }))
    }

    /// Panic in another thread while holding the lock.
    pub fn poison(state: &State) {
        let st = state.clone();
        let _ = std::thread::spawn(move || {
            let _g = st.lock().unwrap();
            panic!("poison the lock (expected in this test)");
        })
        .join();
        assert!(state.is_poisoned());
    }

    fn names() -> HashMap<String, String> {
        [("sonar-game", "SteelSeries Sonar - Gaming (SteelSeries Sonar Virtual Audio Device)"), ("hp", "Headphones (Arctis Nova 7)")]
            .into_iter()
            .map(|(id, n)| (id.to_string(), n.to_string()))
            .collect()
    }

    fn on(device: &str) -> Channel {
        Channel { device: Some(device.into()), ..Channel::default() }
    }

    #[test]
    fn apps_that_play_past_windows_volume_are_found() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        // Heard all the time, the meter at zero: after a while it is sure.
        let mut r = Reach::Unsure(0, start);
        for i in 0..=12 {
            r = r.next(0.0, 0.2, at(i * 150));
            assert_eq!(r == Reach::No, i >= 10, "{i}");
        }
        assert_eq!(r.next(0.3, 0.2, at(3000)), Reach::Yes, "the meter moved after all");
        // An ordinary app: one look at a moving meter is enough, and pauses change nothing.
        let r = Reach::Unsure(3, start).next(0.1, 0.1, at(400));
        assert_eq!((r, r.next(0.0, 0.2, at(9000))), (Reach::Yes, Reach::Yes));
        assert_eq!(Reach::Unsure(5, start).next(0.0, 0.0, at(5000)), Reach::Unsure(5, start), "silence says nothing");
    }

    #[test]
    fn leave_sonar_moves_channels_and_forgets_sonar_pins() {
        let sonar: HashSet<String> = ["sonar-game", "sonar-chat", "sonar-mic"].map(String::from).into();
        let mut cfg = Config::default();
        for (ch, dev) in [("game", "sonar-game"), ("chat", "sonar-chat"), ("media", "hp"), ("mic", "sonar-mic")] {
            cfg.channels.get_mut(ch).unwrap().device = Some(dev.into());
        }
        cfg.original_pins.insert("spotify.exe|out".into(), Some("sonar-chat".into()));
        cfg.original_pins.insert("game.exe|out".into(), Some("hp".into()));
        cfg.original_pins.insert("discord.exe|in".into(), None);
        assert_eq!(channels_on_sonar(&cfg, &sonar), ["game", "chat", "mic"]);
        assert!(leave_sonar(&mut cfg.clone(), &sonar, None, Some("nova-mic")).is_err(), "output needed");
        assert!(leave_sonar(&mut cfg.clone(), &sonar, Some("hp"), None).is_err(), "input needed");

        let moved = leave_sonar(&mut cfg, &sonar, Some("hp"), Some("nova-mic")).unwrap();
        assert_eq!(moved, ["game", "chat", "mic"]);
        let dev = |ch: &str| cfg.channels[ch].device.clone();
        assert_eq!((dev("game"), dev("chat"), dev("media"), dev("aux")), (Some("hp".into()), Some("hp".into()), Some("hp".into()), None));
        assert_eq!(dev("mic").as_deref(), Some("nova-mic"));
        assert_eq!(cfg.original_pins["spotify.exe|out"], None);
        assert_eq!(cfg.original_pins["game.exe|out"].as_deref(), Some("hp"));
        assert_eq!(cfg.original_pins.len(), 3);
        assert!(channels_on_sonar(&cfg, &sonar).is_empty());
        // Nothing on Sonar: nothing needed, nothing moved.
        assert_eq!(leave_sonar(&mut cfg, &sonar, None, None).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn no_pipe_for_an_app_that_plays_on_another_device() {
        // 11 is a child of 10; 20 is unrelated.
        let parents = HashMap::from([(10, 1), (11, 10), (20, 1)]);
        let needs = |eq, streams: &[(u32, &str, bool)]| needs_pipe(10, "sink", eq, false, streams, &parents);
        assert!(needs(true, &[(10, "sink", true)]), "playing into the EQ");
        assert!(needs(false, &[(10, "sink", true)]), "routing just turned off: must not go silent");
        assert!(needs(true, &[(10, "sink", false)]), "EQ app between sounds: stays ready");
        assert!(!needs(false, &[(10, "sink", false)]), "leftover session, channel not on the EQ");
        // The GG bug: a leftover session on the silent device, the sound itself on Sonar's device.
        assert!(!needs(true, &[(10, "sink", false), (10, "sonar", true)]));
        assert!(!needs(true, &[(10, "sink", false), (11, "sonar", true)]), "a child's sound is captured too");
        assert!(needs(true, &[(10, "sink", false), (20, "sonar", true)]), "another app's sound is not");
        assert!(needs(true, &[(10, "sink", true), (10, "sonar", true)]), "both: never silence the EQ stream");
    }

    #[test]
    fn pickers_skip_virtual_devices() {
        let internal = |n: &str| DeviceInfo::new("id".into(), n.into()).internal;
        for n in ["SteelSeries Sonar - Gaming (SteelSeries Sonar Virtual Audio Device)", "Speakers (Steam Streaming Speakers)", "CABLE In 16ch (VB-Audio Virtual Cable)", "CABLE Output (VB-Audio Virtual Cable)"] {
            assert!(internal(n), "{n}");
        }
        for n in ["Headphones (2- Arctis Nova 7)", "SAMSUNG (NVIDIA High Definition Audio)", "Microphone (Brio 101)", "VoiceMeeter Input (VB-Audio VoiceMeeter VAIO)"] {
            assert!(!internal(n), "{n}");
        }
    }

    #[test]
    fn rule_wins_then_default_channel_then_nothing() {
        let mut cfg = Config::default();
        cfg.rules.insert("discord.exe".into(), "chat".into());
        assert_eq!(channel_for(&cfg, "discord.exe"), Some((&"chat".to_string(), false)));
        assert_eq!(channel_for(&cfg, "game.exe"), None);
        cfg.default_channel = Some("game".into());
        assert_eq!(channel_for(&cfg, "discord.exe"), Some((&"chat".to_string(), false)));
        assert_eq!(channel_for(&cfg, "game.exe"), Some((&"game".to_string(), true)));
        cfg.unrouted.insert("game.exe".into());
        assert_eq!(channel_for(&cfg, "game.exe"), None, "the user took it out");
        // Never auto-assigned: Steam (plays on the EQ device itself) and system/own processes.
        for exe in ["steam.exe", "audiodg.exe", "open-sonar.exe", "steelseriessonar.exe"] {
            assert_eq!(channel_for(&cfg, exe), None, "{exe}");
        }
    }

    #[test]
    fn active_device_falls_back_while_missing() {
        let n = names();
        let present = |d: &str| n.contains_key(d);
        let tv = |fallback: Option<&str>| Channel { device: Some("tv".into()), fallback: fallback.map(String::from), ..Channel::default() };
        assert_eq!(active_device(&on("hp"), present), (Some("hp".into()), false));
        assert_eq!(active_device(&Channel::default(), present), (None, false), "Windows default is never missing");
        assert_eq!(active_device(&tv(Some("hp")), present), (Some("hp".into()), true), "TV off: fallback");
        assert_eq!(active_device(&tv(None), present), (None, true), "TV off, no fallback: Windows default");
        assert_eq!(active_device(&tv(Some("gone")), present), (None, true), "fallback missing too");
        let back = |d: &str| d == "tv" || d == "hp";
        assert_eq!(active_device(&tv(Some("hp")), back), (Some("tv".into()), false), "TV back on");
    }

    #[test]
    fn a_second_device_plays_on_when_the_first_goes() {
        let out = |volume: f32, delay: u16| OutConfig { volume, delay, ..Default::default() };
        let c = Channel { device: Some("tv".into()), second: Some("hp".into()), fallback: Some("desk".into()), outs: [out(0.5, 0), out(0.8, 120)], ..Channel::default() };
        let list = |c: &Channel, there: &[&str]| two_devices(c, |d| there.contains(&d)).into_iter().map(|(d, o)| (d, o.volume, o.delay)).collect::<Vec<_>>();
        let active = |c: &Channel, there: &[&str]| active_device(c, |d| there.contains(&d));
        let (tv, hp) = (("tv".to_string(), 0.5, 0), ("hp".to_string(), 0.8, 120));
        assert_eq!(list(&c, &["tv", "hp", "desk"]), [tv.clone(), hp.clone()]);
        assert_eq!(list(&c, &["hp", "desk"]), std::slice::from_ref(&hp), "TV off: the headset goes on as it was");
        assert_eq!(active(&c, &["hp", "desk"]), (Some("hp".into()), true), "and the spare device is not needed");
        assert_eq!(list(&c, &["tv", "desk"]), [tv]);
        assert_eq!(list(&c, &["desk"]), []);
        assert_eq!(active(&c, &["desk"]), (Some("desk".into()), true), "both gone: the spare one, as with one device");
        assert_eq!(list(&Channel { second: Some("tv".into()), ..c.clone() }, &["tv"]), [], "the same twice: an ordinary channel, without a hidden mute");
        let quiet = Channel { outs: [out(0.5, 0), OutConfig { muted: true, ..Default::default() }], ..c.clone() };
        assert_eq!((list(&quiet, &["hp", "desk"]), active(&quiet, &["hp", "desk"])), (vec![], (Some("desk".into()), true)), "the one left is muted: the spare one");
        assert!(list(&Channel { second: None, ..c.clone() }, &["tv", "hp"]).is_empty() && list(&Channel { device: None, ..c }, &["tv", "hp"]).is_empty());
    }

    #[test]
    fn master_reaches_both_devices() {
        let (hp, tv) = ("hp".to_string(), "tv".to_string());
        // The headset is Windows' default output: its own volume is Master, the TV follows through `rest`.
        assert_eq!((master_on(Some(&hp), Some(&hp), 0.3, 0.5), master_on(Some(&tv), Some(&hp), 0.3, 0.5)), (1.0, 0.3));
        // No link (a virtual default output): open-sonar does it on both.
        assert_eq!((master_on(Some(&hp), None, 0.3, 0.5), master_on(Some(&tv), None, 0.3, 0.5)), (0.5, 0.5));
    }

    #[test]
    fn headset_mute_mirrors_only_changes() {
        assert_eq!(mirror_mute(true, Some(false), Some(true)), Some(true), "button pressed");
        assert_eq!(mirror_mute(true, Some(true), Some(false)), Some(false), "pressed again");
        assert_eq!(mirror_mute(true, Some(true), Some(true)), None, "no change: a PC-side unmute stays");
        assert_eq!(mirror_mute(true, None, Some(true)), None, "first sight is only a baseline");
        assert_eq!(mirror_mute(true, Some(true), None), None, "headset off");
        assert_eq!(mirror_mute(false, Some(false), Some(true)), None, "mirroring off");
    }

    #[test]
    fn defaults_follow_the_channels() {
        let mut cfg = Config::default();
        let none = [None, None];
        assert!(default_changes(&cfg, None, &none, &none).is_empty(), "all on Windows default: nothing to do");
        cfg.channels.get_mut("game").unwrap().device = Some("hp".into());
        cfg.channels.get_mut("chat").unwrap().device = Some("hp".into());
        let cable = "cable-out".to_string();
        let now_out = [Some("vb-in".to_string()), Some("vb-in".to_string())];
        let now_in = [Some("cable-out".to_string()), Some("old-mic".to_string())];
        assert_eq!(
            default_changes(&cfg, Some(&cable), &now_out, &now_in),
            [("output", "hp".to_string()), ("communications", "hp".to_string()), ("input", "cable-out".to_string())]
        );
        let done = [Some("hp".to_string()), Some("hp".to_string())];
        let done_in = [Some("cable-out".to_string()), Some("cable-out".to_string())];
        assert!(default_changes(&cfg, Some(&cable), &done, &done_in).is_empty(), "already right: no change");
    }

    #[test]
    fn hidden_and_owns_sink() {
        assert!(hidden("audiodg.exe") && hidden("open-sonar.exe") && hidden("pid1234"));
        assert!(!hidden("discord.exe") && !hidden("steam.exe"));
        assert!(owns_sink("steam.exe") && owns_sink("audiodg.exe") && !owns_sink("spotify.exe"));
    }

    #[test]
    fn eq_only_on_real_devices_with_everything_in_place() {
        let n = names();
        assert!(eq_route(true, true, true, &on("hp"), &n));
        assert!(!eq_route(false, true, true, &on("hp"), &n), "EQ off");
        assert!(!eq_route(true, false, true, &on("hp"), &n), "no silent device");
        assert!(!eq_route(true, true, false, &on("hp"), &n), "no profile");
        assert!(!eq_route(true, true, true, &on("sonar-game"), &n), "Sonar's device");
        assert!(!eq_route(true, true, true, &on("unplugged"), &n), "device not present");
        assert!(!eq_route(true, true, true, &Channel::default(), &n), "Windows default");
    }

    #[test]
    fn chatmix_scales_game_and_chat_on_the_headset() {
        let dial = |game, chat, connected| headset::Status { connected, battery: 50, charging: false, game, chat, mic_muted: false, settings: Default::default() };
        let (hp, tv, sonar) = ("Headphones (7- Arctis Nova 7)".to_string(), "SAMSUNG (NVIDIA High Definition Audio)".to_string(), "SteelSeries Sonar - Gaming (SteelSeries Sonar Virtual Audio Device)".to_string());
        let h = dial(0, 40, true);
        let mix = |ch, device| chatmix(ch, Some(device), Some(&h));
        assert_eq!((mix("game", &hp), mix("chat", &hp), mix("media", &hp)), (0.0, 0.4, 1.0), "only game and chat");
        assert_eq!((mix("game", &tv), mix("chat", &tv)), (1.0, 1.0), "the dial does not silence a TV");
        assert_eq!(mix("game", &sonar), 1.0, "GG applies the dial on its devices");
        assert_eq!(chatmix("game", Some(&hp), Some(&dial(25, 100, false))), 1.0, "headset off");
        assert_eq!((chatmix("game", Some(&hp), None), chatmix("game", None, Some(&h))), (1.0, 1.0), "no dongle, no output");
    }

    #[test]
    fn eq_profile_of_each_channel() {
        let profile = |id: &str, channel: &str| crate::profiles::Profile {
            id: id.into(), name: id.into(), channel: channel.into(), preset: false, source: "user".into(), data: serde_json::value::RawValue::from_string("{}".into()).unwrap(),
        };
        let list = [profile("music", "media"), profile("film", "media"), profile("voice", "mic")];
        let mut cfg = Config::default();
        cfg.profile = [("media", "music"), ("mic", "voice"), ("game", "music"), ("aux", "deleted")].map(|(c, p)| (c.to_string(), p.to_string())).into();
        cfg.device_profiles.insert("media".into(), BTreeMap::from([("tv".into(), "film".into())]));
        let ids = |cfg: &Config| channel_eqs(cfg, &list).into_iter().map(|(c, p)| (c, p.id)).collect::<BTreeMap<_, _>>();
        let want = |media: &str| BTreeMap::from([("media".to_string(), media.to_string()), ("mic".into(), "voice".into())]);
        assert_eq!(ids(&cfg), want("music"), "not another channel's profile, nor a deleted one");
        cfg.channels.get_mut("media").unwrap().device = Some("tv".into());
        assert_eq!(ids(&cfg), want("film"), "the one remembered for the TV");
    }

    #[test]
    fn an_app_can_have_a_profile_of_its_own() {
        let profile = |id: &str, channel: &str| crate::profiles::Profile {
            id: id.into(), name: id.into(), channel: channel.into(), preset: false, source: "user".into(), data: serde_json::value::RawValue::from_string("{}".into()).unwrap(),
        };
        let list = [profile("bass", "game"), profile("steps", "game"), profile("film", "media")];
        let mut cfg = Config::default();
        cfg.rules = [("a.exe", "game"), ("b.exe", "game")].map(|(a, c)| (a.to_string(), c.to_string())).into();
        cfg.app_profile = [("a.exe", "bass"), ("b.exe", "steps"), ("closed.exe", "bass")].map(|(a, p)| (a.to_string(), p.to_string())).into();
        let of = |cfg: &Config, list: &[crate::profiles::Profile], exe: &str| app_eqs(cfg, list).get(exe).map(|p| p.id.clone());
        assert_eq!((of(&cfg, &list, "a.exe"), of(&cfg, &list, "b.exe")), (Some("bass".into()), Some("steps".into())), "two apps in one channel");
        assert_eq!(of(&cfg, &list, "closed.exe"), None, "in no channel");
        assert_eq!(of(&cfg, &list[1..], "a.exe"), None, "deleted: like the channel");
        cfg.rules.insert("a.exe".into(), "media".into());
        assert_eq!(of(&cfg, &list, "a.exe"), None, "moved to another channel");
    }

    #[test]
    fn with_every_effect_off_the_sound_is_the_profiles_own() {
        let data = r#"{"parametricEQ":{"enabled":true,"filter1":{"enabled":true,"type":"peakingEQ","frequency":200,"gain":5,"qFactor":1}},"generalGain":-2,"smartVolume":{"enabled":true,"loudness":"loud"}}"#;
        let p = crate::profiles::Profile {
            id: "p".into(), name: "p".into(), channel: "game".into(), preset: false, source: "user".into(), data: serde_json::value::RawValue::from_string(data.into()).unwrap(),
        };
        let noise: Vec<f32> = (0..96_000).map(|i| ((i * 7919 % 1000) as f32 / 1000.0 - 0.5) * 0.5).collect();
        let run = |mut eq: dsp::Eq| { let mut x = noise.clone(); x.chunks_mut(960).for_each(|c| eq.process(c)); x };
        assert_eq!(run(sound(&Channel::default(), Some(&p), None, false)), run(p.build()), "to the last bit");
        assert_eq!(run(sound(&Channel::default(), None, None, false)), noise);
        assert!(!Channel::default().has_effects() && !Config::default().night.enabled && Config::default().channels.values().all(|c| c.second.is_none()));
    }

    /// The whole engine, paused (so it changes nothing in Windows), with the walking sound on the silent device.
    #[test]
    #[ignore]
    fn the_walking_sound_follows_its_channel() {
        let _one = crate::walk::tests::alone();
        crate::config::tests::sandbox();
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let (tx, _rx) = std::sync::mpsc::channel();
        let e = audio::enumerator().unwrap();
        let outputs = audio::devices(&e, eRender).unwrap();
        let id = |name: &str| outputs.iter().find(|d| d.name.contains(name)).unwrap().id.clone();
        let (silent, other) = (id(SINK_NAME), outputs.iter().find(|d| !d.name.contains(SINK_NAME)).unwrap().id.clone());
        let st = state();
        let mut eng = Engine::new(st.clone(), e, tx);
        let mut set = |change: &dyn Fn(&mut Config)| {
            crate::walk::request(Some("media"));
            change(&mut crate::lock(&st).config);
            eng.tick().unwrap();
            std::thread::sleep(Duration::from_millis(200));
            crate::walk::request(Some("media"));
            let [l, r] = crate::pipe::tests::listen(2200, &[0.0])[0];
            let (_, p) = eng.walk.as_ref().unwrap();
            (20.0 * (l * l + r * r).sqrt().max(1e-6).log10(), p.device.clone(), p.several(), p.alive(), crate::pipe::gaps())
        };
        fn media(c: &mut Config) -> &mut Channel {
            c.channels.get_mut("media").unwrap()
        }
        let full = set(&|c| { c.eq = true; c.enabled = false; *media(c) = Channel { device: Some(silent.clone()), boost: 1.0, ..Default::default() } });
        let half = set(&|c| media(c).volume = 0.5);
        let boost = set(&|c| media(c).boost = 7.0);
        let master = set(&|c| c.master.volume = 0.5);
        let two = set(&|c| { let m = media(c); m.second = Some(other.clone()); m.outs[1].volume = 0.0005; });
        let one = set(&|c| media(c).outs[0].volume = 0.25);
        let muted = set(&|c| media(c).muted = true);
        let moved = set(&|c| { media(c).second = None; media(c).device = Some(other.clone()) });
        println!("full {full:?}\nhalf {half:?}\nboost {boost:?}\nmaster {master:?}\ntwo {two:?}\nquieter on one {one:?}\nmuted {muted:?}\nmoved {moved:?}");
        let near = |a: f32, b: f32| (a - b).abs() < 1.5;
        assert!(near(half.0 - full.0, -6.0) && near(boost.0 - half.0, 6.0) && near(master.0 - boost.0, -6.0));
        assert!(two.2 && near(two.0, master.0) && near(one.0 - two.0, -12.0), "two outputs, each with its own volume, under one Master");
        assert!(muted.0 < -100.0 && moved.1.as_ref() == Some(&other) && moved.3 && !moved.2);
        crate::walk::request(None);
        eng.tick().unwrap();
        assert!(eng.walk.is_none());
    }

    #[test]
    fn a_launcher_makes_way_for_a_game_with_its_own_profile() {
        // 11 and 12 were started by the launcher 10; 20 is another app.
        let parents = HashMap::from([(10, 1), (11, 10), (12, 11), (20, 1)]);
        let sorted = |apps: &[(u32, Way)]| { let mut v: Vec<u32> = steps_aside(apps, &parents).into_iter().collect(); v.sort(); v };
        let aside = |apps: &[(u32, Option<&str>)]| sorted(&apps.iter().map(|(p, own)| (*p, (Some("game"), *own))).collect::<Vec<_>>());
        assert_eq!(sorted(&[(10, (Some("media"), None)), (11, (Some("game"), None))]), [10], "the game is in another channel");
        assert!(aside(&[(10, None), (11, None), (20, None)]).is_empty(), "nobody has one: as before, one pipe for both");
        assert_eq!(aside(&[(10, None), (11, Some("steps")), (20, None)]), [10]);
        assert_eq!(aside(&[(10, Some("bass")), (11, None)]), [10], "the game sounds like the channel, not like its launcher");
        assert!(aside(&[(10, Some("steps")), (11, Some("steps"))]).is_empty(), "both the same: one pipe");
        assert_eq!(aside(&[(10, None), (12, Some("steps"))]), [10], "through a process without sound");
        assert!(aside(&[(10, None), (20, Some("steps"))]).is_empty(), "not started by it");
    }

    #[test]
    fn parents_end_even_in_a_loop() {
        // Windows reuses process ids, so a dead parent's id can point back into the chain.
        let parents = HashMap::from([(10, 9), (9, 8), (8, 0), (20, 21), (21, 20), (30, 30)]);
        assert_eq!(ancestors(10, &parents).collect::<Vec<_>>(), [9, 8]);
        assert_eq!(ancestors(30, &parents).count(), 0, "its own parent");
        assert_eq!(ancestors(20, &parents).count(), 32);
    }

    #[test]
    fn apps_that_are_not_running_stay_listed() {
        let mut cfg = Config::default();
        for exe in ["discord.exe", "chrome.exe", "svchost.exe", "steelseriesgg.exe"] {
            cfg.rules.insert(exe.into(), "chat".into());
        }
        cfg.app_volume.insert("discord.exe".into(), 0.3);
        cfg.app_paths.insert("chrome.exe".into(), r"C:\chrome.exe".into());
        let labels = HashMap::from([(r"C:\chrome.exe".to_string(), "Google Chrome".to_string())]);
        let list = apps(&[], &cfg, &names(), &labels);
        let short: Vec<_> = list.iter().map(|a| (a.exe.as_str(), a.name.as_str(), a.channel.as_deref(), a.device.as_str(), a.playing, a.app_volume)).collect();
        assert_eq!(short, [("chrome.exe", "Google Chrome", Some("chat"), "", false, 1.0), ("discord.exe", "discord", Some("chat"), "", false, 0.3)]);
    }

    #[test]
    fn default_devices_change_one_by_one() {
        let hp = Some("hp".to_string());
        let mut cfg = Config::default();
        cfg.channels.get_mut("chat").unwrap().device = hp.clone();
        assert_eq!(default_changes(&cfg, None, &[None, None], &[None, None]), [("communications", "hp".to_string())], "Game and mic on Windows default: left alone");
        cfg.channels.get_mut("game").unwrap().device = hp.clone();
        assert_eq!(default_changes(&cfg, None, &[None, hp.clone()], &[None, None]), [("output", "hp".to_string())]);
        let mic = "mic".to_string();
        let now = [Some(mic.clone()), None];
        assert_eq!(default_changes(&cfg, Some(&mic), &[hp.clone(), hp], &now), [("input", "mic".to_string())], "only one input role is right");
    }

    #[test]
    fn mic_test_wakes_the_engine_once() {
        assert!(!mic_test_on());
        assert!(request_mic_test(), "just started");
        assert!(mic_test_on());
        assert!(!request_mic_test(), "polls while it runs do not wake the engine again");
    }

    #[test]
    fn a_dongle_in_another_port_is_the_same_headset() {
        let present = |names: &[&str]| -> HashMap<String, String> { names.iter().map(|n| (format!("id of {n}"), n.to_string())).collect() };
        let now = present(&["Headphones (7- Arctis Nova 7)", "Microphone (7- Arctis Nova 7)", "SAMSUNG (NVIDIA High Definition Audio)", "Speakers (2- Other)"]);
        let to = |name: &str| moved_to(name, now.iter());
        assert_eq!(to("Headphones (2- Arctis Nova 7)").as_deref(), Some("id of Headphones (7- Arctis Nova 7)"));
        assert_eq!(to("Headphones (Arctis Nova 7)").as_deref(), Some("id of Headphones (7- Arctis Nova 7)"));
        assert_eq!(to("Microphone (12- Arctis Nova 7)").as_deref(), Some("id of Microphone (7- Arctis Nova 7)"));
        assert_eq!(to("SAMSUNG (NVIDIA High Definition Audio)"), None, "same name = another screen");
        assert_eq!(to("Headphones (2- Arctis Nova 5)"), None);
        let two = present(&["Headphones (7- Arctis Nova 7)", "Headphones (3- Arctis Nova 7)"]);
        assert_eq!(moved_to("Headphones (2- Arctis Nova 7)", two.iter()), None, "two of them: do not guess");
    }

    /// Discord with a headset chosen in its own settings, while a friend streams: voices came twice.
    #[test]
    fn an_app_on_two_devices_is_not_played_twice() {
        let parents = HashMap::from([(11, 10)]);
        let both: &[(u32, &str, bool)] = &[(10, "headset", true), (10, "sink", true)];
        let child: &[(u32, &str, bool)] = &[(11, "headset", true), (10, "sink", true)];
        for s in [both, child] {
            assert!(runs(10, true, "sink", s, &parents) && runs(10, false, "sink", s, &parents));
            assert!(!needs_pipe(10, "sink", true, true, s, &parents), "its voices are heard already");
        }
        assert!(needs_pipe(10, "sink", true, true, &both[1..], &parents), "never silent: all of it is on the silent device");
        assert!(!needs_pipe(10, "sink", true, true, &[(10, "sink", false)], &parents));

        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let a = Apart::next(None, true, true, t);
        assert!(!a.unwrap().sure, "it may be moving from one to the other");
        assert_eq!(Apart::next(a, false, true, at(100)), None, "it was");
        let a = Apart::next(a, true, true, at(700));
        assert!(a.unwrap().sure);
        let a = Apart::next(a, false, true, at(900));
        assert!(a.unwrap().sure, "all on the headset now, as we asked: stays so");
        let a = Apart::next(a, false, false, at(60_000));
        assert!(a.is_some(), "between two calls");
        assert_eq!(Apart::next(a, false, false, at(700_000)), None, "quiet for long: the EQ gets another try");
    }
}

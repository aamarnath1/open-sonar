//! Global hotkeys (RegisterHotKey on the tray window). Ctrl+Alt combinations by default, so games
//! keep their keys. Defaults: Ctrl+Alt+M mic mute, Ctrl+Alt+Up/Down Game volume,
//! Ctrl+Alt+PgUp/PgDn Media volume, Ctrl+Alt+O Game + Media output to the next of `cycle_outputs`.

use crate::engine::{Cmd, State};
use std::collections::BTreeMap;
use std::sync::mpsc::Sender;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey, UnregisterHotKey,
};

/// Every action, in hotkey-id order (id = index + 1).
pub const ACTIONS: [&str; 6] = ["micMute", "gameUp", "gameDown", "mediaUp", "mediaDown", "cycleOutput"];
const STEP: f32 = 0.05;
/// Ids of the combinations in `Config::key_actions` start here, in their order.
const OWN: usize = 100;
const MOST: usize = 50;

/// What an action moves: a channel (or "master") and "Up", "Down", "Mute" or "Preset".
fn of_channel(action: &str) -> Option<(&str, &str)> {
    let (ch, what) = ["Up", "Down", "Mute", "Preset"].iter().find_map(|w| action.strip_suffix(w).map(|ch| (ch, *w)))?;
    (crate::config::ALL_CHANNELS.contains(&ch) || ch == "master" && what != "Preset").then_some((ch, what))
}

/// Actions a key or a combination can do: those above, and the same for every channel.
pub fn known(action: &str) -> bool {
    matches!(action, "cycleOutput" | "chatMixGame" | "chatMixChat") || of_channel(action).is_some()
}

/// It goes on while the key is held.
pub fn repeats(action: &str) -> bool {
    action.starts_with("chatMix") || of_channel(action).is_some_and(|(_, what)| what == "Up" || what == "Down")
}

/// Add, change or (with None) remove a combination of the user's. `replaces`: the one it takes the place of.
pub fn put_own(c: &mut crate::config::Config, combo: &str, d: Option<crate::remap::Do>, replaces: Option<&str>) -> Result<(), String> {
    let keys = parse(combo).ok_or_else(|| format!("bad key combination {combo:?} (e.g. \"Ctrl+Alt+P\")"))?;
    let Some(d) = d else {
        c.key_actions.retain(|k, _| parse(k) != Some(keys));
        return Ok(());
    };
    d.check()?;
    let old = replaces.and_then(parse);
    if let Some((a, _)) = c.hotkeys.iter().find(|(_, k)| parse(k) == Some(keys)) {
        return Err(format!("{combo} is already the hotkey for {a}"));
    }
    if old != Some(keys) && c.key_actions.keys().any(|k| parse(k) == Some(keys)) {
        return Err(format!("{combo} already does something else"));
    }
    let others = c.key_actions.keys().filter(|k| parse(k) != Some(keys) && parse(k) != old).count();
    if others >= MOST {
        return Err(format!("{MOST} combinations are the most"));
    }
    c.key_actions.retain(|k, _| parse(k) != Some(keys) && parse(k) != old);
    c.key_actions.insert(combo.trim().into(), d);
    Ok(())
}

pub fn defaults() -> BTreeMap<String, String> {
    [
        ("micMute", "Ctrl+Alt+M"),
        ("gameUp", "Ctrl+Alt+Up"),
        ("gameDown", "Ctrl+Alt+Down"),
        ("mediaUp", "Ctrl+Alt+PgUp"),
        ("mediaDown", "Ctrl+Alt+PgDn"),
        ("cycleOutput", "Ctrl+Alt+O"),
    ]
    .into_iter()
    .map(|(a, k)| (a.to_string(), k.to_string()))
    .collect()
}

/// "Ctrl+Alt+M" -> (modifier flags, virtual-key code). None if it is not a valid combination
/// (at least one modifier and one key).
pub fn parse(combo: &str) -> Option<(u32, u32)> {
    let (mut mods, mut vk) = (0u32, None);
    for part in combo.split('+').map(str::trim) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods |= MOD_CONTROL.0,
            "alt" => mods |= MOD_ALT.0,
            "shift" => mods |= MOD_SHIFT.0,
            "win" => mods |= MOD_WIN.0,
            key if vk.is_none() => vk = Some(key_code(key)?),
            _ => return None,
        }
    }
    (mods != 0).then_some(())?;
    Some((mods, vk?))
}

fn key_code(key: &str) -> Option<u32> {
    let k = key.to_ascii_uppercase();
    let named = match k.as_str() {
        "UP" => 0x26,
        "DOWN" => 0x28,
        "LEFT" => 0x25,
        "RIGHT" => 0x27,
        "PGUP" | "PAGEUP" => 0x21,
        "PGDN" | "PAGEDOWN" => 0x22,
        "HOME" => 0x24,
        "END" => 0x23,
        "SPACE" => 0x20,
        "INSERT" => 0x2d,
        "DELETE" => 0x2e,
        _ => 0,
    };
    if named != 0 {
        return Some(named);
    }
    if let Some(n) = k.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()).filter(|n| (1..=24).contains(n)) {
        return Some(0x6f + n);
    }
    let mut chars = k.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphanumeric() => Some(c as u32),
        _ => None,
    }
}

/// Actions whose hotkey could not be registered (taken by another program), for the state.
pub static FAILED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// (Re)register the configured hotkeys on the tray window.
pub fn register(hwnd: HWND, state: &State) {
    let (enabled, keys, own) = {
        let st = crate::lock(state);
        (st.config.hotkeys_enabled, st.config.hotkeys.clone(), st.config.key_actions.clone())
    };
    let mut failed = Vec::new();
    for (i, action) in ACTIONS.iter().enumerate() {
        let id = i as i32 + 1;
        unsafe {
            let _ = UnregisterHotKey(hwnd, id);
        }
        let Some(combo) = keys.get(*action).filter(|_| enabled) else { continue };
        let Some((mods, vk)) = parse(combo) else { continue };
        let repeat = if matches!(*action, "micMute" | "cycleOutput") { MOD_NOREPEAT.0 } else { 0 };
        if let Err(e) = unsafe { RegisterHotKey(hwnd, id, HOT_KEY_MODIFIERS(mods | repeat), vk) } {
            log!("hotkey {combo} ({action}) not registered: {e}");
            failed.push(action.to_string());
        }
    }
    for id in OWN..OWN + MOST {
        unsafe {
            let _ = UnregisterHotKey(hwnd, id as i32);
        }
    }
    for (i, (combo, d)) in own.iter().take(if enabled { MOST } else { 0 }).enumerate() {
        let Some((mods, vk)) = parse(combo) else { continue };
        let repeat = if matches!(d, crate::remap::Do::Action(a) if repeats(a)) { 0 } else { MOD_NOREPEAT.0 };
        if let Err(e) = unsafe { RegisterHotKey(hwnd, (OWN + i) as i32, HOT_KEY_MODIFIERS(mods | repeat), vk) } {
            log!("hotkey {combo} not registered: {e}");
            failed.push(combo.clone());
        }
    }
    *crate::lock(&FAILED) = failed;
}

/// WM_HOTKEY with this id.
pub fn run(id: usize, state: &State, tx: &Sender<Cmd>) {
    if crate::remap::just_tapped() {
        return;
    }
    if id >= OWN {
        let own = crate::lock(state).config.key_actions.values().nth(id - OWN).cloned();
        return own.iter().for_each(crate::remap::run);
    }
    let Some(action) = ACTIONS.get(id.wrapping_sub(1)) else { return };
    act(action, state, tx);
}

/// Do one of the `known` actions.
pub fn act(action: &str, state: &State, tx: &Sender<Cmd>) {
    let mut st = crate::lock(state);
    let volume = |st: &mut crate::engine::Shared, ch: &str, d: f32| {
        if let Some(c) = st.config.channel_mut(ch) {
            c.volume = (c.volume + d).clamp(0.0, 1.0);
        }
    };
    match action {
        "micMute" if !st.config.enabled => {
            // Never let someone believe they are muted.
            log!("mic mute (hotkey): routing is off, nothing changed");
            drop(st);
            crate::tray::notify_limited("mic mute", 5, "Mic NOT muted", "Routing is off, so open-sonar changes nothing.");
            return;
        }
        "micMute" => {
            let mic = st.config.channels.get_mut("mic").unwrap();
            mic.muted = !mic.muted;
            let m = mic.muted;
            log!("mic {} (hotkey)", if m { "muted" } else { "unmuted" });
            drop(st);
            crate::cue::play(if m { crate::cue::Cue::Muted } else { crate::cue::Cue::Unmuted });
            st = crate::lock(state);
        }
        // Like the headset's dial: one side louder; once it is at 100%, the other side quieter.
        "chatMixGame" | "chatMixChat" => {
            let (up, down) = if action == "chatMixGame" { ("game", "chat") } else { ("chat", "game") };
            if st.config.channels[up].volume < 1.0 { volume(&mut st, up, STEP) } else { volume(&mut st, down, -STEP) }
        }
        a if of_channel(a).is_some() => match of_channel(a).unwrap() {
            (ch, "Up") => volume(&mut st, ch, STEP),
            (ch, "Down") => volume(&mut st, ch, -STEP),
            (ch, "Mute") => {
                if let Some(c) = st.config.channel_mut(ch) {
                    c.muted = !c.muted;
                }
            }
            (ch, _) => {
                let (device, _) = crate::engine::active_device(&st.config.channels[ch], |d| st.snapshot.outputs.iter().chain(&st.snapshot.inputs).any(|o| o.id == d));
                let Some(next) = next_preset(&st, st.config.effective_profile(ch, device.as_ref()), ch) else { return log!("next preset ({ch}): there is no other one") };
                // One remembered for the device in use is changed in place, as on the page.
                match st.config.device_profiles.get_mut(ch).and_then(|m| m.get_mut(device.as_deref().unwrap_or("default"))) {
                    Some(p) => *p = next,
                    None => drop(st.config.profile.insert(ch.into(), next)),
                }
                crate::cue::play(crate::cue::Cue::Switched);
            }
        },
        "cycleOutput" => {
            let outputs: Vec<(String, String)> = st.snapshot.outputs.iter().map(|d| (d.id.clone(), d.name.clone())).collect();
            let order = cycle_order(&st.config.cycle_outputs, &outputs);
            let current = st.config.channels["game"].device.clone();
            let Some(next) = next_in_cycle(&order, current.as_ref()) else {
                log!("hotkey: no outputs match {:?}", st.config.cycle_outputs);
                return;
            };
            for ch in ["game", "media"] {
                st.config.channels.get_mut(ch).unwrap().device = Some(next.clone());
            }
            let name = outputs.iter().find(|(id, _)| *id == next).map_or(next.clone(), |(_, n)| n.clone());
            log!("game + media output -> {name} (hotkey)");
            drop(st);
            crate::cue::play(crate::cue::Cue::Switched);
            st = crate::lock(state);
        }
        _ => return,
    }
    st.config.save();
    drop(st);
    let _ = tx.send(Cmd::Wake);
}

/// The preset after the one in use, among the user's own for the channel, or the ready-made ones if there are none.
fn next_preset(st: &crate::engine::Shared, now: Option<&String>, ch: &str) -> Option<String> {
    let all: Vec<_> = st.profiles.iter().filter(|p| p.channel == ch).collect();
    let own: Vec<String> = all.iter().filter(|p| !p.preset).map(|p| p.id.clone()).collect();
    let list = if own.is_empty() { all.iter().map(|p| p.id.clone()).collect() } else { own };
    next_in_cycle(&list, now).filter(|n| Some(n) != now)
}

/// Output ids for the cycle: for each name fragment, the first present output containing it.
fn cycle_order(names: &[String], outputs: &[(String, String)]) -> Vec<String> {
    names
        .iter()
        .filter_map(|n| outputs.iter().find(|(_, name)| name.to_lowercase().contains(&n.to_lowercase())).map(|(id, _)| id.clone()))
        .collect()
}

/// The device after `current` in `order` (the first one if `current` is not in it).
fn next_in_cycle(order: &[String], current: Option<&String>) -> Option<String> {
    let i = current.and_then(|c| order.iter().position(|o| o == c));
    order.get(i.map_or(0, |i| (i + 1) % order.len())).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combos_parse() {
        assert_eq!(parse("Ctrl+Alt+M"), Some((MOD_CONTROL.0 | MOD_ALT.0, 'M' as u32)));
        assert_eq!(parse("ctrl + alt + pgdn"), Some((MOD_CONTROL.0 | MOD_ALT.0, 0x22)));
        assert_eq!(parse("Win+Shift+F5"), Some((MOD_WIN.0 | MOD_SHIFT.0, 0x74)));
        assert_eq!(parse("M"), None, "a modifier is required");
        assert_eq!(parse("Ctrl+Alt"), None, "a key is required");
        assert_eq!(parse("Ctrl+Alt+M+N"), None);
        assert_eq!(parse("Ctrl+Banana"), None);
        for k in defaults().values() {
            assert!(parse(k).is_some(), "{k}");
        }
    }

    #[test]
    fn output_cycle() {
        let outs = [("nova", "Headphones (6- Arctis Nova 7)"), ("tv", "SAMSUNG (NVIDIA High Definition Audio)"), ("msi", "MSI MPG341CX")]
            .map(|(a, b)| (a.to_string(), b.to_string()));
        let order = cycle_order(&["Arctis Nova 7".into(), "SAMSUNG".into()], &outs);
        assert_eq!(order, ["nova", "tv"]);
        assert_eq!(next_in_cycle(&order, Some(&"nova".to_string())).as_deref(), Some("tv"));
        assert_eq!(next_in_cycle(&order, Some(&"tv".to_string())).as_deref(), Some("nova"));
        assert_eq!(next_in_cycle(&order, Some(&"msi".to_string())).as_deref(), Some("nova"), "not in the cycle: first");
        assert_eq!(next_in_cycle(&order, None).as_deref(), Some("nova"));
        assert_eq!(next_in_cycle(&[], None), None);
        // TV off: only the Nova 7 is present.
        assert_eq!(cycle_order(&["Arctis Nova 7".into(), "SAMSUNG".into()], &outs[..1]), ["nova"]);
    }

    #[test]
    fn key_names() {
        let vk = |k: &str| parse(&format!("Ctrl+{k}")).map(|p| p.1);
        for (k, code) in [("F1", 0x70), ("F24", 0x87), ("0", 0x30), ("z", 0x5a), ("F", 0x46), ("Left", 0x25), ("Up", 0x26), ("Right", 0x27), ("Down", 0x28), ("PgUp", 0x21), ("PgDn", 0x22), ("End", 0x23), ("Home", 0x24), ("Space", 0x20), ("Insert", 0x2d), ("Delete", 0x2e)] {
            assert_eq!(vk(k), Some(code), "{k}");
        }
        for k in ["", "F0", "F25", "\u{e9}", ";", "+", "10"] {
            assert_eq!(vk(k), None, "{k:?}");
        }
    }

    // Not micMute or a matching cycleOutput: they play a sound.
    #[test]
    fn volume_keys_move_their_own_channel() {
        crate::config::tests::sandbox();
        let s = crate::engine::tests::state();
        let (tx, rx) = std::sync::mpsc::channel();
        let press = |action: &str| run(ACTIONS.iter().position(|a| *a == action).unwrap() + 1, &s, &tx);
        let volumes = || crate::config::ALL_CHANNELS.map(|c| (crate::lock(&s).config.channels[c].volume * 100.0).round() as i32);
        press("gameDown");
        press("mediaDown");
        press("mediaDown");
        assert_eq!(volumes(), [95, 100, 90, 100, 100]);
        press("mediaUp");
        press("gameUp");
        press("gameUp");
        assert_eq!(volumes(), [100, 100, 95, 100, 100], "never above 100%");
        (0..25).for_each(|_| press("gameDown"));
        assert_eq!(volumes()[0], 0, "never below 0%");
        assert_eq!(rx.try_iter().filter(|c| matches!(c, Cmd::Wake)).count(), 31, "each press is applied at once");
    }

    #[test]
    fn a_combination_has_one_use() {
        use crate::remap::Do;
        let mut c = crate::config::Config::default();
        let to = |a: &str| Some(Do::Action(a.into()));
        assert_eq!(put_own(&mut c, "Ctrl+Alt+P", to("gamePreset"), None), Ok(()));
        assert!(put_own(&mut c, "alt + ctrl + p", to("masterUp"), None).unwrap_err().contains("already does something else"));
        assert!(put_own(&mut c, "ctrl+alt+m", to("masterUp"), None).unwrap_err().contains("already the hotkey for micMute"));
        assert!(put_own(&mut c, "P", to("masterUp"), None).is_err() && put_own(&mut c, "Ctrl+Alt+K", to("nope"), None).is_err());
        assert_eq!(c.key_actions.len(), 1);
        assert_eq!(put_own(&mut c, "Ctrl+Alt+P", to("masterUp"), Some("Ctrl+Alt+P")), Ok(()), "changed in place");
        assert_eq!(put_own(&mut c, "Ctrl+Alt+K", to("masterUp"), Some("Ctrl+Alt+P")), Ok(()), "other keys for the same");
        assert_eq!(c.key_actions.keys().collect::<Vec<_>>(), ["Ctrl+Alt+K"]);
        assert_eq!(put_own(&mut c, "Alt+Ctrl+K", None, None), Ok(()));
        assert!(c.key_actions.is_empty());
    }

    #[test]
    fn actions_for_every_channel() {
        crate::config::tests::sandbox();
        for a in ACTIONS.iter().copied().chain(["masterUp", "masterMute", "chatMixGame", "chatMixChat", "auxPreset", "micPreset", "chatDown"]) {
            assert!(known(a), "{a}");
        }
        for a in ["masterPreset", "Up", "game", "nopeUp", ""] {
            assert!(!known(a), "{a}");
        }
        assert!(repeats("masterUp") && repeats("chatMixChat") && !repeats("gameMute") && !repeats("gamePreset"));
        let s = crate::engine::tests::state();
        let (tx, _rx) = std::sync::mpsc::channel();
        let press = |a: &str| act(a, &s, &tx);
        let level = |ch: &str| (crate::lock(&s).config.channel_mut(ch).unwrap().volume * 100.0).round() as i32;
        press("masterDown");
        assert_eq!(level("master"), 95);
        press("masterMute");
        assert!(crate::lock(&s).config.master.muted);
        press("chatMixGame");
        assert_eq!((level("game"), level("chat")), (100, 95));
        press("chatMixChat");
        press("chatMixChat");
        assert_eq!((level("game"), level("chat")), (95, 100), "back over the middle");
    }

    #[test]
    fn next_preset_goes_through_your_own() {
        let p = |id: &str, preset: bool| crate::profiles::Profile { id: id.into(), name: id.into(), channel: "game".into(), preset, source: "user".into(), data: serde_json::value::RawValue::from_string("{}".into()).unwrap() };
        let s = crate::engine::tests::state();
        let mut st = crate::lock(&s);
        let next = |st: &crate::engine::Shared, now: &str| next_preset(st, Some(&now.to_string()), "game");
        assert_eq!(next(&st, "x"), None);
        st.profiles = vec![p("r1", true), p("r2", true)];
        assert_eq!(next(&st, "r1").as_deref(), Some("r2"), "only ready-made ones");
        st.profiles.extend([p("a", false), p("b", false)]);
        assert_eq!((next(&st, "r1").as_deref(), next(&st, "a").as_deref(), next(&st, "b").as_deref()), (Some("a"), Some("b"), Some("a")));
        st.profiles.pop();
        assert_eq!(next(&st, "a"), None, "no other one");
        assert_eq!(next_preset(&st, None, "chat"), None);
    }

    #[test]
    fn nothing_happens_without_an_action_or_an_output() {
        crate::config::tests::sandbox();
        let s = crate::engine::tests::state();
        crate::lock(&s).config.channels.get_mut("game").unwrap().device = Some("tv".into());
        let (tx, rx) = std::sync::mpsc::channel();
        for id in [0, 6, 7] {
            run(id, &s, &tx); // 6 = cycleOutput, with no outputs present
        }
        assert_eq!(rx.try_iter().count(), 0);
        assert_eq!(crate::lock(&s).config.channels["game"].device.as_deref(), Some("tv"));
    }
}

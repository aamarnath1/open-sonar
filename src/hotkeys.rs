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
    let (enabled, keys) = {
        let st = crate::lock(state);
        (st.config.hotkeys_enabled, st.config.hotkeys.clone())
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
    *crate::lock(&FAILED) = failed;
}

/// WM_HOTKEY with this id.
pub fn run(id: usize, state: &State, tx: &Sender<Cmd>) {
    let Some(action) = ACTIONS.get(id.wrapping_sub(1)) else { return };
    let mut st = crate::lock(state);
    let volume = |st: &mut crate::engine::Shared, ch: &str, d: f32| {
        if let Some(c) = st.config.channels.get_mut(ch) {
            c.volume = (c.volume + d).clamp(0.0, 1.0);
        }
    };
    match *action {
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
        "gameUp" => volume(&mut st, "game", STEP),
        "gameDown" => volume(&mut st, "game", -STEP),
        "mediaUp" => volume(&mut st, "media", STEP),
        "mediaDown" => volume(&mut st, "media", -STEP),
        _ => {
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
    }
    st.config.save();
    drop(st);
    let _ = tx.send(Cmd::Wake);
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

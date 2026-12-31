//! Media ducking: while someone talks in the Chat channel (Discord), Media (and optionally Game)
//! is turned down by `amount_db`, and comes back after the voice stops. Runs its own light loop
//! (every 50 ms: session peak meters), because the engine pass is too slow for this.
//! The engine records each ducked app's normal volume in BASE; this loop sets base x gain.

use crate::engine::State;
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use windows::Win32::Media::Audio::eRender;

/// Current duck gain (f32 bits; 1.0 = not ducked).
static GAIN: AtomicU32 = AtomicU32::new(0x3f80_0000);
/// pid -> volume the engine wants for a ducked app (before ducking).
pub static BASE: Mutex<BTreeMap<u32, f32>> = Mutex::new(BTreeMap::new());

pub fn gain() -> f32 {
    f32::from_bits(GAIN.load(Ordering::Relaxed))
}

/// Does ducking apply to this channel?
pub fn applies(cfg: &crate::config::DuckConfig, ch: &str) -> bool {
    cfg.enabled && (ch == "media" || (ch == "game" && cfg.game))
}

/// One 50 ms step of the duck gain: down at 6 dB per step while voice was heard in the last
/// 350 ms, back up at 1.5 dB per step afterwards. Returns the new gain and hold counter.
pub fn step(gain: f32, voice: bool, hold: u32, amount_db: f32) -> (f32, u32) {
    let hold = if voice { 8 } else { hold.saturating_sub(1) };
    let floor = 10f32.powf(-amount_db.abs() / 20.0);
    let db = 20.0 * gain.max(1e-6).log10();
    let next = if hold > 0 { (db - 6.0).max(-amount_db.abs()) } else { (db + 1.5).min(0.0) };
    (10f32.powf(next / 20.0).clamp(floor, 1.0), hold)
}

pub fn run(state: State) {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
    }
    let Ok(e) = crate::audio::enumerator() else { return };
    let mut names: HashMap<u32, String> = HashMap::new();
    let (mut hold, mut applied) = (0u32, 1.0f32);
    loop {
        let (duck, rules) = {
            let st = crate::lock(&state);
            (st.config.duck.clone(), st.config.rules.clone())
        };
        let mut g = gain();
        if duck.enabled {
            let peaks = crate::audio::session_peaks(&e).unwrap_or_default();
            let voice = peaks.iter().any(|(pid, peak)| {
                *peak > duck.threshold
                    && names.entry(*pid).or_insert_with(|| crate::audio::exe_name(*pid).unwrap_or_default().to_lowercase()).as_str() != ""
                    && rules.get(&names[pid]).map(String::as_str) == Some("chat")
            });
            (g, hold) = step(g, voice, hold, duck.amount_db);
        } else {
            (g, hold) = (1.0, 0);
        }
        GAIN.store(g.to_bits(), Ordering::Relaxed);
        if (g - applied).abs() > 0.005 {
            let base = crate::lock(&BASE).clone();
            for s in crate::audio::sessions(&e, eRender).unwrap_or_default() {
                if let Some(b) = base.get(&s.pid) {
                    unsafe {
                        let _ = s.control.SetMasterVolume(b * g, std::ptr::null());
                    }
                }
            }
            if (g < 0.99) != (applied < 0.99) {
                log!("ducking {}", if g < 0.99 { "on (voice in Chat)" } else { "off" });
            }
            applied = g;
        }
        if names.len() > 500 {
            names.clear();
        }
        std::thread::sleep(Duration::from_millis(if duck.enabled { 50 } else { 500 }));
    }
}

#[cfg(test)]
mod tests {
    use super::step;

    #[test]
    fn ducks_fast_and_recovers_slowly() {
        let db = |g: f32| 20.0 * g.log10();
        let (mut g, mut hold) = (1.0, 0);
        (g, hold) = step(g, true, hold, 12.0);
        assert!((db(g) + 6.0).abs() < 0.01, "down 6 dB in the first 50 ms");
        (g, hold) = step(g, true, hold, 12.0);
        assert!((db(g) + 12.0).abs() < 0.01, "full depth after 100 ms");
        (g, hold) = step(g, true, hold, 12.0);
        assert!((db(g) + 12.0).abs() < 0.01, "never deeper than the amount");
        for _ in 0..7 {
            (g, hold) = step(g, false, hold, 12.0);
        }
        assert!((db(g) + 12.0).abs() < 0.01, "held 350 ms after the voice stops");
        for _ in 0..8 {
            (g, hold) = step(g, false, hold, 12.0);
        }
        assert!(g > 0.99, "back to full within 400 ms more: {} dB", db(g));
    }
}

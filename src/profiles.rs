//! Sound profiles (per-channel EQ settings), shaped like Sonar's. Stored in
//! %APPDATA%\open-sonar\profiles.json; filled from Sonar's database on first start.

use crate::dsp::{Band, Filter};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Value, json};

#[derive(Serialize, Deserialize, Clone)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub channel: String,
    pub preset: bool,
    /// "sonar" (imported), "built-in" or "user".
    pub source: String,
    /// Settings in Sonar's own JSON shape (parametricEQ.filter1..10, generalGain, ...).
    /// Kept as text and parsed when needed: hundreds of profiles as parsed JSON cost ~10 MB.
    pub data: Box<RawValue>,
}

fn path() -> std::path::PathBuf {
    crate::config::dir("APPDATA").join("profiles.json")
}

pub fn load() -> Option<Vec<Profile>> {
    serde_json::from_str(std::fs::read_to_string(path()).ok()?.trim_start_matches('\u{feff}')).ok()
}

pub fn save(list: &[Profile]) {
    let p = path();
    let _ = std::fs::create_dir_all(p.parent().unwrap());
    let tmp = p.with_extension("json.tmp");
    if std::fs::write(&tmp, serde_json::to_string(list).unwrap()).is_ok() {
        let _ = std::fs::rename(tmp, p);
    }
}

/// No EQ at all (straight pass-through).
pub fn flat() -> crate::dsp::Eq {
    crate::dsp::Eq::new(&[], 0.0, crate::loopback::RATE as f32, 2)
}

/// Every channel without any profile gets a few to start with (a PC that never had SteelSeries GG).
pub fn add_built_in(list: &mut Vec<Profile>) {
    const OUT: [(&str, f32, f32, f32); 5] = [("Flat", 0.0, 0.0, 0.0), ("More bass", 5.0, 0.0, 0.0), ("Clear voices", -2.0, 1.0, 5.0), ("Bright", 0.0, 4.0, 1.0), ("Warm", 3.0, -3.0, 0.0)];
    for ch in crate::config::ALL_CHANNELS {
        if list.iter().any(|p| p.channel == ch) {
            continue;
        }
        let mut add = |name: &str, gain: f32, [bass, treble, voice]: [f32; 3], extra: Value| {
            let boost = |v: f32| json!({ "enabled": v != 0.0, "value": v });
            let mut d = json!({ "globalEnableState": true, "generalGain": gain, "parametricEQ": { "enabled": true },
                "bassBoostState": boost(bass), "trebleBoostState": boost(treble), "voiceClarityState": boost(voice) });
            for (i, hz) in [31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000].iter().enumerate() {
                d["parametricEQ"][format!("filter{}", i + 1)] = json!({ "enabled": true, "type": "peakingEQ", "frequency": hz, "gain": 0, "qFactor": 1.0 });
            }
            d.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            let id = format!("built-in-{ch}-{}", name.to_lowercase().replace(' ', "-"));
            list.push(Profile { id, name: name.into(), channel: ch.into(), preset: true, source: "built-in".into(), data: RawValue::from_string(d.to_string()).unwrap() });
        };
        let state = |on: bool, value: f32| json!({ "enabled": on, "value": value });
        if ch == "mic" {
            let mic = |cancel: bool, gate: bool, level: bool| json!({ "noiseCancelingState": state(cancel, 0.8), "impactNoiseReductionState": state(false, 0.5),
                "noiseGateState": state(gate, -50.0), "volumeStabilizerState": state(level, 0.0) });
            add("Flat", 0.0, [0.0; 3], mic(false, false, false));
            add("Less noise", 0.0, [0.0; 3], mic(true, false, false));
            add("Clear voice", 0.0, [-2.0, 0.0, 3.0], mic(true, true, true));
        } else {
            for (name, bass, treble, voice) in OUT {
                // The same headroom as the largest boost, so nothing gets clipped.
                let gain = -bass.max(treble).max(voice).max(0.0);
                add(name, gain, [bass, treble, voice], json!({ "smartVolume": { "enabled": false, "loudness": "balanced" } }));
            }
        }
    }
}

impl Profile {
    /// The EQ this profile describes, ready to run on 48 kHz stereo.
    pub fn build(&self) -> crate::dsp::Eq {
        use crate::dsp::{Band, Filter};
        let d = self.parsed();
        let mut bands = if self.eq_enabled() { self.bands() } else { Vec::new() };
        // Sonar's bass / treble / voice-clarity macros. Sonar does not document them; these are
        // approximations (values read as dB): low shelf 120 Hz, high shelf 6 kHz, peak 3 kHz.
        for (key, filter, frequency, q) in [
            ("bassBoostState", Filter::LowShelf, 120.0, 0.7071),
            ("trebleBoostState", Filter::HighShelf, 6000.0, 0.7071),
            ("voiceClarityState", Filter::Peaking, 3000.0, 1.0),
        ] {
            let s = &d[key];
            let gain = s["value"].as_f64().unwrap_or(0.0) as f32;
            if s["enabled"].as_bool().unwrap_or(false) && gain != 0.0 {
                bands.push(Band { enabled: true, filter, frequency, gain, q });
            }
        }
        let rate = crate::loopback::RATE as f32;
        let mut eq = crate::dsp::Eq::new(&bands, self.gain(), rate, 2);
        // Chat and mic profiles: noise cancelling / reduction (RNNoise, amount = Sonar's value,
        // or full when Sonar's value is 0), noise gate (threshold in dB) and volume stabilizer.
        let state = |k: &str| d[k]["enabled"].as_bool().unwrap_or(false).then(|| d[k]["value"].as_f64().unwrap_or(0.0) as f32);
        let amount = [state("noiseCancelingState"), state("noiseReductionState")]
            .into_iter()
            .flatten()
            .map(|v| if v > 0.0 { v.min(1.0) } else { 1.0 })
            .fold(None, |a: Option<f32>, v| Some(a.map_or(v, |a| a.max(v))));
        if let Some(amount) = amount {
            eq = eq.with_denoise(amount);
        }
        // Impact-noise reduction: Sonar's value 0..1 sets how deep (0 = full, like noise cancelling).
        if let Some(v) = state("impactNoiseReductionState") {
            eq = eq.with_impact(-24.0 * if v > 0.0 { v.min(1.0) } else { 1.0 }, rate);
        }
        if let Some(threshold) = state("noiseGateState") {
            eq = eq.with_gate(threshold, rate);
        }
        if state("volumeStabilizerState").is_some() {
            return eq.with_agc(-18.0, rate);
        }
        let smart = &d["smartVolume"];
        if smart["enabled"].as_bool().unwrap_or(false) {
            let target = match smart["loudness"].as_str() {
                Some("quiet") => -24.0,
                Some("loud") => -12.0,
                _ => -18.0,
            };
            return eq.with_agc(target, rate);
        }
        eq
    }

    pub fn summary(&self) -> Value {
        json!({ "id": self.id, "name": self.name, "preset": self.preset, "source": self.source })
    }

    /// Changes whenever the settings change.
    pub fn revision(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.data.get().hash(&mut h);
        h.finish()
    }

    /// A user copy of this profile (presets and Sonar's profiles are edited through a copy).
    pub fn copy(&self, name: &str) -> Profile {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        Profile { id: format!("user-{nanos:x}"), name: name.to_string(), preset: false, source: "user".into(), ..self.clone() }
    }

    /// Apply a partial update in the API shape ({name, enabled, gain, eq: [{enabled, type,
    /// frequency, gain, q}]}) to this profile's Sonar-shaped settings.
    pub fn update(&mut self, change: &Value) -> Result<(), String> {
        let mut d = self.parsed();
        if let Some(n) = change.get("name").and_then(Value::as_str) {
            self.name = n.to_string();
        }
        if let Some(on) = change.get("enabled").and_then(Value::as_bool) {
            d["parametricEQ"]["enabled"] = json!(on);
            d["globalEnableState"] = json!(true);
        }
        if let Some(g) = change.get("gain").and_then(Value::as_f64) {
            d["generalGain"] = json!(g.clamp(-24.0, 24.0));
        }
        // Macros: a number sets the value (and turns it on; 0 turns it off).
        for (k, sonar) in [("bass", "bassBoostState"), ("treble", "trebleBoostState"), ("voiceClarity", "voiceClarityState")] {
            if let Some(v) = change.get(k).and_then(Value::as_f64) {
                d[sonar] = json!({ "enabled": v != 0.0, "value": v.clamp(-12.0, 12.0) });
            }
        }
        // Noise features: {"enabled": bool, "value": number}, either key optional.
        for (k, sonar) in [
            ("noiseGate", "noiseGateState"),
            ("noiseReduction", "noiseReductionState"),
            ("noiseCancelling", "noiseCancelingState"),
            ("impactNoiseReduction", "impactNoiseReductionState"),
            ("volumeStabilizer", "volumeStabilizerState"),
        ] {
            if let Some(c) = change.get(k) {
                if let Some(on) = c.get("enabled").and_then(Value::as_bool) {
                    d[sonar]["enabled"] = json!(on);
                }
                if let Some(v) = c.get("value").and_then(Value::as_f64) {
                    d[sonar]["value"] = json!(if k == "noiseGate" { v.clamp(-90.0, 0.0) } else { v.clamp(0.0, 1.0) });
                }
            }
        }
        if let Some(c) = change.get("smartVolume") {
            if let Some(on) = c.get("enabled").and_then(Value::as_bool) {
                d["smartVolume"]["enabled"] = json!(on);
            }
            if let Some(l) = c.get("loudness").and_then(Value::as_str).filter(|l| ["quiet", "balanced", "loud"].contains(l)) {
                d["smartVolume"]["loudness"] = json!(l);
            }
        }
        if let Some(bands) = change.get("eq") {
            let bands = bands.as_array().filter(|b| b.len() <= 10).ok_or("eq must be a list of up to 10 bands")?;
            for (i, b) in bands.iter().enumerate() {
                let f = &mut d["parametricEQ"][format!("filter{}", i + 1)];
                if let Some(v) = b.get("enabled").and_then(Value::as_bool) {
                    f["enabled"] = json!(v);
                }
                if let Some(v) = b.get("type").and_then(Value::as_str) {
                    f["type"] = json!(crate::dsp::Filter::from_sonar(v).sonar_name());
                }
                if let Some(v) = b.get("frequency").and_then(Value::as_f64) {
                    f["frequency"] = json!(v.clamp(20.0, 20_000.0));
                }
                if let Some(v) = b.get("gain").and_then(Value::as_f64) {
                    f["gain"] = json!(v.clamp(-24.0, 24.0));
                }
                if let Some(v) = b.get("q").and_then(Value::as_f64) {
                    f["qFactor"] = json!(v.clamp(0.1, 10.0));
                }
            }
        }
        self.data = RawValue::from_string(d.to_string()).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn parsed(&self) -> Value {
        serde_json::from_str(self.data.get()).unwrap_or_default()
    }

    /// The 10 EQ bands, in order.
    pub fn bands(&self) -> Vec<Band> {
        let d = self.parsed();
        let eq = &d["parametricEQ"];
        (1..=10)
            .map(|i| {
                let f = &eq[format!("filter{i}")];
                Band {
                    enabled: f["enabled"].as_bool().unwrap_or(false),
                    filter: Filter::from_sonar(f["type"].as_str().unwrap_or("peakingEQ")),
                    frequency: f["frequency"].as_f64().unwrap_or(1000.0) as f32,
                    gain: f["gain"].as_f64().unwrap_or(0.0) as f32,
                    q: f["qFactor"].as_f64().unwrap_or(0.7071) as f32,
                }
            })
            .collect()
    }

    /// EQ on at all (Sonar's master switch and the EQ switch).
    pub fn eq_enabled(&self) -> bool {
        let d = self.parsed();
        d["globalEnableState"].as_bool().unwrap_or(true) && d["parametricEQ"]["enabled"].as_bool().unwrap_or(false)
    }

    pub fn gain(&self) -> f32 {
        self.parsed()["generalGain"].as_f64().unwrap_or(0.0) as f32
    }

    /// The API view (docs/API.md, GET /api/v1/profiles/{channel}/{id}).
    pub fn detail(&self) -> Value {
        let d = &self.parsed();
        let state = |k: &str| d.get(k).map(|s| json!({ "enabled": s["enabled"], "value": s["value"] }));
        let mut v = json!({
            "id": self.id, "name": self.name, "channel": self.channel, "preset": self.preset, "source": self.source,
            "enabled": self.eq_enabled(),
            "gain": self.gain(),
            "eq": self.bands().iter().map(|b| json!({
                "enabled": b.enabled, "type": b.filter.sonar_name(), "frequency": b.frequency, "gain": b.gain, "q": b.q
            })).collect::<Vec<_>>(),
        });
        for (k, sonar) in [("bass", "bassBoostState"), ("treble", "trebleBoostState"), ("voiceClarity", "voiceClarityState")] {
            if let Some(s) = d.get(sonar) {
                v[k] = s["value"].clone();
            }
        }
        for (k, sonar) in [
            ("noiseGate", "noiseGateState"),
            ("noiseReduction", "noiseReductionState"),
            ("noiseCancelling", "noiseCancelingState"),
            ("impactNoiseReduction", "impactNoiseReductionState"),
            ("volumeStabilizer", "volumeStabilizerState"),
        ] {
            if let Some(s) = state(sonar) {
                v[k] = s;
            }
        }
        if let Some(s) = d.get("smartVolume") {
            v["smartVolume"] = json!({ "enabled": s["enabled"], "loudness": s["loudness"] });
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    fn profile(data: &str) -> Profile {
        Profile { id: "t".into(), name: "t".into(), channel: "media".into(), preset: false, source: "user".into(), data: RawValue::from_string(data.into()).unwrap() }
    }

    /// Steady-state gain (dB) of a profile for a stereo sine at `freq`, `amp` peak, after `secs`.
    fn gain_db(p: &Profile, freq: f32, amp: f32, secs: f32) -> f32 {
        let rate = 48_000.0;
        let n = (rate * secs) as usize;
        let mut x: Vec<f32> = (0..n).flat_map(|i| {
            let v = amp * (2.0 * PI * freq * i as f32 / rate).sin();
            [v, v]
        }).collect();
        p.build().process(&mut x);
        let tail = &x[x.len() - 48_000..];
        20.0 * (tail.iter().fold(0f32, |a, v| a.max(v.abs())) / amp).log10()
    }

    const FLAT_EQ: &str = r#""parametricEQ":{"enabled":true},"globalEnableState":true,"generalGain":0"#;

    #[test]
    fn bass_treble_and_voice_clarity_boost_their_own_ranges() {
        let bass = profile(&format!(r#"{{{FLAT_EQ},"bassBoostState":{{"enabled":true,"value":6}}}}"#));
        assert!((gain_db(&bass, 40.0, 0.1, 1.0) - 6.0).abs() < 0.7);
        assert!(gain_db(&bass, 3000.0, 0.1, 1.0).abs() < 0.3);
        let treble = profile(&format!(r#"{{{FLAT_EQ},"trebleBoostState":{{"enabled":true,"value":6}}}}"#));
        assert!((gain_db(&treble, 16_000.0, 0.1, 1.0) - 6.0).abs() < 0.7);
        assert!(gain_db(&treble, 200.0, 0.1, 1.0).abs() < 0.3);
        let voice = profile(&format!(r#"{{{FLAT_EQ},"voiceClarityState":{{"enabled":true,"value":6}}}}"#));
        assert!((gain_db(&voice, 3000.0, 0.1, 1.0) - 6.0).abs() < 0.3);
        assert!(gain_db(&voice, 100.0, 0.1, 1.0).abs() < 0.5);
        // disabled = no effect
        let off = profile(&format!(r#"{{{FLAT_EQ},"bassBoostState":{{"enabled":false,"value":6}}}}"#));
        assert!(gain_db(&off, 40.0, 0.1, 1.0).abs() < 0.05);
    }

    #[test]
    fn channels_without_profiles_get_built_in_ones_that_never_get_louder() {
        let mut list = vec![Profile { channel: "game".into(), ..profile("{}") }];
        add_built_in(&mut list);
        let count = |ch: &str| list.iter().filter(|p| p.channel == ch).count();
        assert_eq!(["game", "chat", "media", "aux", "mic"].map(count), [1, 5, 5, 5, 3], "a channel that has profiles is left alone");
        for p in list.iter().filter(|p| p.channel == "media") {
            for hz in [40.0, 500.0, 3000.0, 14_000.0] {
                assert!(gain_db(p, hz, 0.1, 1.0) < 0.7, "{} at {hz} Hz", p.name);
            }
        }
        let flat = list.iter().find(|p| p.id == "built-in-media-flat").unwrap();
        assert!(gain_db(flat, 1000.0, 0.1, 1.0).abs() < 0.05);
        let n = list.len();
        add_built_in(&mut list);
        assert_eq!(list.len(), n, "only once");
    }

    #[test]
    fn smart_volume_raises_quiet_audio() {
        let p = profile(&format!(r#"{{{FLAT_EQ},"smartVolume":{{"enabled":true,"volumeLevel":0,"loudness":"balanced"}}}}"#));
        // -40 dBFS tone for 20 s: brought up by the full +12 dB the level control allows
        assert!((gain_db(&p, 440.0, 0.01, 20.0) - 12.0).abs() < 1.0);
    }

    #[test]
    fn mic_noise_gate_from_profile_mutes_hiss_and_keeps_voice_level() {
        let p = |amp: f32| gain_db(&profile(&format!(r#"{{{FLAT_EQ},"noiseGateState":{{"enabled":true,"value":-40}}}}"#)), 300.0, amp, 1.0);
        assert!(p(0.001) < -40.0); // -60 dBFS: gated
        assert!(p(0.2).abs() < 0.3); // -14 dBFS: untouched
    }
}

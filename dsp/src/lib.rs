//! Equalizer math: RBJ "Audio EQ Cookbook" biquads, run per channel in f32.

use std::f32::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Filter {
    Peaking,
    LowShelf,
    HighShelf,
    LowPass,
    HighPass,
}

impl Filter {
    pub fn from_sonar(s: &str) -> Filter {
        match s {
            "lowShelving" => Filter::LowShelf,
            "highShelving" => Filter::HighShelf,
            "lowPass" => Filter::LowPass,
            "highPass" => Filter::HighPass,
            _ => Filter::Peaking,
        }
    }

    pub fn sonar_name(self) -> &'static str {
        match self {
            Filter::Peaking => "peakingEQ",
            Filter::LowShelf => "lowShelving",
            Filter::HighShelf => "highShelving",
            Filter::LowPass => "lowPass",
            Filter::HighPass => "highPass",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Band {
    pub enabled: bool,
    pub filter: Filter,
    pub frequency: f32,
    /// dB
    pub gain: f32,
    pub q: f32,
}

/// One biquad section (normalised so a0 = 1) with state for each audio channel.
#[derive(Clone, Debug)]
pub struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    z: Vec<[f32; 2]>,
}

impl Biquad {
    pub fn new(band: &Band, rate: f32, channels: usize) -> Biquad {
        let w = 2.0 * PI * band.frequency.clamp(10.0, rate * 0.49) / rate;
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * band.q.max(0.05));
        let a = 10f32.powf(band.gain / 40.0);
        let (b0, b1, b2, a0, a1, a2) = match band.filter {
            Filter::Peaking => (1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a),
            Filter::LowShelf => {
                let s = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cos + s),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                    a * ((a + 1.0) - (a - 1.0) * cos - s),
                    (a + 1.0) + (a - 1.0) * cos + s,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                    (a + 1.0) + (a - 1.0) * cos - s,
                )
            }
            Filter::HighShelf => {
                let s = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cos + s),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                    a * ((a + 1.0) + (a - 1.0) * cos - s),
                    (a + 1.0) - (a - 1.0) * cos + s,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos),
                    (a + 1.0) - (a - 1.0) * cos - s,
                )
            }
            Filter::LowPass => ((1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            Filter::HighPass => ((1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
        };
        Biquad { b: [b0 / a0, b1 / a0, b2 / a0], a: [a1 / a0, a2 / a0], z: vec![[0.0; 2]; channels] }
    }

    /// What it does to a tone of `hz`, in dB.
    pub fn gain_at(&self, hz: f32, rate: f32) -> f32 {
        let (sin, cos) = (2.0 * PI * hz / rate).sin_cos();
        let (sin2, cos2) = (2.0 * sin * cos, cos * cos - sin * sin);
        let size = |c: [f32; 3]| (c[0] + c[1] * cos + c[2] * cos2).powi(2) + (c[1] * sin + c[2] * sin2).powi(2);
        10.0 * (size(self.b) / size([1.0, self.a[0], self.a[1]])).log10()
    }

    /// Transposed direct form II.
    #[inline]
    fn run(&mut self, ch: usize, x: f32) -> f32 {
        let z = &mut self.z[ch];
        let y = self.b[0] * x + z[0];
        z[0] = self.b[1] * x - self.a[0] * y + z[1];
        z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// A full equalizer: overall gain plus the enabled bands, applied in place to interleaved samples,
/// then optional automatic level (Sonar's "smart volume").
pub struct Eq {
    gain: f32,
    stages: Vec<Biquad>,
    channels: usize,
    agc: Option<Agc>,
    night: Option<Night>,
    denoise: Option<Denoise>,
    gate: Option<Gate>,
    impact: Option<Impact>,
    spatial: Option<Spatial>,
    boost: f32,
    mono: bool,
    /// How much of left and right is left: balance only takes away.
    sides: [f32; 2],
}

impl Eq {
    pub fn new(bands: &[Band], gain_db: f32, rate: f32, channels: usize) -> Eq {
        let stages = bands.iter().filter(|b| b.enabled && (b.gain != 0.0 || matches!(b.filter, Filter::LowPass | Filter::HighPass))).map(|b| Biquad::new(b, rate, channels)).collect();
        Eq { gain: 10f32.powf(gain_db / 20.0), stages, channels, agc: None, night: None, denoise: None, gate: None, impact: None, spatial: None, boost: 1.0, mono: false, sides: [1.0; 2] }
    }

    /// Add voice noise suppression (RNNoise) first in the chain; `amount` 0..1 mixes it in.
    pub fn with_denoise(mut self, amount: f32) -> Eq {
        self.denoise = Some(Denoise::new(amount, self.channels));
        self
    }

    /// Add impact-noise reduction (clicks, bumps) first in the chain, `depth_db` (negative) deep.
    pub fn with_impact(mut self, depth_db: f32, rate: f32) -> Eq {
        self.impact = Some(Impact::new(depth_db, rate, self.channels));
        self
    }

    /// Add a noise gate (closes below `threshold_db`) after noise suppression.
    pub fn with_gate(mut self, threshold_db: f32, rate: f32) -> Eq {
        self.gate = Some(Gate::new(threshold_db, rate, self.channels));
        self
    }

    /// Spatial audio for headphones, `width` 0..1 wide and `distance` 0..1 away (stereo only). `placed`: the
    /// speakers were put in their places before (`Surround`), so only the room is added.
    pub fn with_spatial(mut self, width: f32, distance: f32, placed: bool, rate: f32) -> Eq {
        self.spatial = Some(Spatial::new(width, distance, placed, rate));
        self
    }

    /// Process `samples` while taking over from `old`: one fades into the other and the room goes on ringing,
    /// so moving a slider does not click.
    pub fn take_over(&mut self, mut old: Eq, samples: &mut [f32]) {
        if let (Some(new), Some(old)) = (&mut self.spatial, &old.spatial) {
            if new.hist.len() == old.hist.len() {
                new.hist.clone_from(&old.hist);
                (new.at, new.soft, new.air) = (old.at, old.soft, old.air);
                for (new, old) in new.shade.iter_mut().zip(old.shade) {
                    (new.x, new.y) = (old.x, old.y);
                }
            }
        }
        // What follows the loudness goes on from where it is: an edit is not a jump in volume.
        if let (Some(new), Some(old)) = (&mut self.agc, &old.agc) {
            (new.gain, new.power) = (old.gain, old.power);
        }
        if let (Some(new), Some(old)) = (&mut self.night, &old.night) {
            (new.power, new.db, new.volume) = (old.power, old.db, old.volume);
        }
        if let (Some(new), Some(old)) = (&mut self.gate, &old.gate) {
            (new.gain, new.env, new.held) = (old.gain, old.env, old.held);
        }
        if let (Some(new), Some(old)) = (&mut self.impact, &old.impact) {
            (new.fast, new.slow, new.gain, new.held) = (old.fast, old.slow, old.gain, old.held);
            new.delay.clone_from(&old.delay);
        }
        let mut before = samples.to_vec();
        old.process(&mut before);
        self.process(samples);
        let n = samples.len() as f32;
        for (i, (new, old)) in samples.iter_mut().zip(before).enumerate() {
            let t = (i + 1) as f32 / n;
            *new = old + (*new - old) * t;
        }
    }

    /// Both sides the same, and a balance from -100 (only left) to 100 (only right); stereo only.
    pub fn with_sides(mut self, mono: bool, balance: i8) -> Eq {
        let b = balance.clamp(-100, 100) as f32 / 100.0;
        (self.mono, self.sides) = (mono, [1.0 - b.max(0.0), 1.0 + b.min(0.0)]);
        self
    }

    /// Louder by `db` at the end; the limiter after it catches the peaks.
    pub fn with_boost(mut self, db: f32) -> Eq {
        self.boost = 10f32.powf(db / 20.0);
        self
    }

    /// Add automatic level control towards `target_db` (RMS, dBFS).
    pub fn with_agc(mut self, target_db: f32, rate: f32) -> Eq {
        self.agc = Some(Agc::new(target_db, rate, self.channels));
        self
    }

    /// Night mode, `strength` 0..1, in the place of the automatic level.
    pub fn with_night(mut self, strength: f32, rate: f32) -> Eq {
        self.agc = None;
        self.night = Some(Night::new(strength, rate, self.channels));
        self
    }

    /// The volume the sound already has when it comes here: night mode must not work against a volume slider.
    pub fn comes_at(&mut self, volume: f32) {
        if let Some(n) = &mut self.night {
            n.volume = volume.max(0.001);
        }
    }

    pub fn process(&mut self, samples: &mut [f32]) {
        if let Some(i) = &mut self.impact {
            i.process(samples);
        }
        if let Some(d) = &mut self.denoise {
            d.process(samples);
        }
        if let Some(g) = &mut self.gate {
            g.process(samples);
        }
        for frame in samples.chunks_exact_mut(self.channels) {
            for (ch, s) in frame.iter_mut().enumerate() {
                let mut x = *s * self.gain;
                for st in &mut self.stages {
                    x = st.run(ch, x);
                }
                *s = x;
            }
        }
        if let Some(agc) = &mut self.agc {
            agc.process(samples);
        }
        if let Some(n) = &mut self.night {
            n.process(samples);
        }
        if let Some(s) = &mut self.spatial {
            s.process(samples);
        }
        if self.boost != 1.0 {
            samples.iter_mut().for_each(|x| *x *= self.boost);
        }
        if self.mono || self.sides != [1.0; 2] {
            for f in samples.chunks_exact_mut(2) {
                if self.mono {
                    let m = (f[0] + f[1]) * 0.5;
                    (f[0], f[1]) = (m, m);
                }
                (f[0], f[1]) = (f[0] * self.sides[0], f[1] * self.sides[1]);
            }
        }
    }
}

/// What the head does to sound on its way to the far ear: bass goes around it, treble is held back.
/// A first order filter, 1 for bass and `high` for treble.
#[derive(Clone, Copy)]
struct Shade {
    a: f32,
    b: [f32; 2],
    x: f32,
    y: f32,
}

impl Shade {
    fn new(high: f32, hz: f32, rate: f32) -> Shade {
        let (w, k) = ((PI * hz / rate).tan(), 1.0 / (1.0 + (PI * hz / rate).tan()));
        Shade { a: (w - 1.0) * k, b: [(w + high) * k, (w - high) * k], x: 0.0, y: 0.0 }
    }

    /// Of a head, for sound that comes `angle` radians from the side it faces. Close to a sphere of the size of
    /// a head (Duda and Martens 1998): nearly nothing below 300 Hz, 4 dB at 1 kHz, up to 14 dB at the top.
    fn head(angle: f32, rate: f32) -> Shade {
        Shade::new(Shade::high(angle), 900.0, rate)
    }

    fn high(angle: f32) -> f32 {
        10f32.powf(-14.0 * angle.sin().abs() / 20.0)
    }

    fn run(&mut self, x: f32) -> f32 {
        self.y = self.b[0] * x + self.b[1] * self.x - self.a * self.y;
        self.x = x;
        self.y
    }
}

/// Stereo as if it came from two speakers in a room instead of from inside the head: each side also
/// reaches the other ear, later and with less treble, and a few soft reflections follow. What is the same on
/// both sides (voices, most bass) passes unchanged, so nothing gets dull or hollow. A plain model like
/// `Surround`, so no measured data and no licence question.
pub struct Spatial {
    /// How much crosses over: 0 when the speakers were put in their places before.
    cross: f32,
    shade: [Shade; 2],
    delay: usize,
    side: f32,
    /// Reflections: (delay in frames, gain); every other one swaps sides.
    echoes: [(usize, f32); 4],
    hist: Vec<[f32; 2]>,
    at: usize,
    /// Reflections lose their treble on the walls.
    soft: [f32; 2],
    /// What comes straight from the speakers: quieter and duller from further away.
    direct: f32,
    bright: f32,
    air: [f32; 2],
}

impl Spatial {
    pub fn new(width: f32, distance: f32, placed: bool, rate: f32) -> Spatial {
        let (width, distance) = (width.clamp(0.0, 1.0), distance.clamp(0.0, 1.0));
        let a = (30.0 + 50.0 * width).to_radians(); // where the speakers stand
        let delay = (0.0875 / 343.0 * (a + a.sin()) * rate) as usize;
        let echoes = [(11.3, 0.20), (17.9, 0.16), (23.7, 0.12), (31.1, 0.09)].map(|(ms, g): (f32, f32)| {
            // Further away means a bigger room: its walls answer later and louder against the direct sound.
            ((ms * (1.0 + distance) * rate / 1000.0) as usize, g * (width + 1.6 * distance))
        });
        Spatial {
            cross: if placed { 0.0 } else { 0.5 },
            shade: [Shade::head(a, rate); 2],
            delay,
            side: if placed { 1.0 } else { 1.0 + 0.6 * width },
            echoes,
            hist: vec![[0.0; 2]; (0.065 * rate) as usize],
            at: 0,
            soft: [0.0; 2],
            direct: 1.0 - 0.2 * distance,
            bright: 1.0 - 0.6 * distance,
            air: [0.0; 2],
        }
    }

    fn process(&mut self, samples: &mut [f32]) {
        let n = self.hist.len();
        for f in samples.chunks_exact_mut(2) {
            // Wider: more of what differs between the sides.
            let (mid, side) = ((f[0] + f[1]) * 0.5, (f[0] - f[1]) * 0.5 * self.side);
            let x = [mid + side, mid - side];
            self.hist[self.at] = x;
            let back = |d: usize| self.hist[(self.at + n - d) % n];
            let late = back(self.delay);
            // One ear gains what the other gives up: equal on both sides, it cancels out.
            let over = [0, 1].map(|s| self.cross * self.shade[s].run(late[s]));
            let mut wet = [0.0; 2];
            for (i, (d, g)) in self.echoes.iter().enumerate() {
                let e = back(*d);
                wet[0] += e[i % 2] * g;
                wet[1] += e[1 - i % 2] * g;
            }
            for ear in 0..2 {
                self.soft[ear] += 0.35 * (wet[ear] - self.soft[ear]);
                self.air[ear] += self.bright * (x[ear] - over[ear] + over[1 - ear] - self.air[ear]);
                f[ear] = self.direct * self.air[ear] + self.soft[ear];
            }
            self.at = (self.at + 1) % n;
        }
    }
}

/// RNNoise voice noise suppression on the mono mix, 10 ms frames (adds 10 ms of delay).
/// `amount` blends the cleaned voice with the original (1.0 = fully cleaned).
pub struct Denoise {
    state: Box<nnnoiseless::DenoiseState<'static>>,
    amount: f32,
    channels: usize,
    input: Vec<f32>,
    /// Original frames waiting for their cleaned counterpart (keeps dry and wet aligned).
    dry: std::collections::VecDeque<f32>,
    wet: std::collections::VecDeque<f32>,
}

impl Denoise {
    const FRAME: usize = nnnoiseless::DenoiseState::FRAME_SIZE;

    pub fn new(amount: f32, channels: usize) -> Denoise {
        Denoise {
            state: nnnoiseless::DenoiseState::new(),
            amount: amount.clamp(0.0, 1.0),
            channels,
            input: Vec::with_capacity(Self::FRAME),
            dry: std::collections::VecDeque::new(),
            wet: std::collections::VecDeque::new(),
        }
    }

    pub fn process(&mut self, samples: &mut [f32]) {
        let mut out = [0f32; nnnoiseless::DenoiseState::FRAME_SIZE];
        for frame in samples.chunks_exact_mut(self.channels) {
            let mono = frame.iter().sum::<f32>() / self.channels as f32;
            self.input.push(mono * 32768.0);
            self.dry.extend(frame.iter());
            if self.input.len() == Self::FRAME {
                self.state.process_frame(&mut out, &self.input);
                self.wet.extend(out.iter().map(|v| v / 32768.0));
                self.input.clear();
            }
            // Output lags input by one RNNoise frame; until the first frame is ready, silence.
            if self.dry.len() > Self::FRAME * self.channels {
                let wet = self.wet.pop_front().unwrap_or(0.0);
                for s in frame.iter_mut() {
                    let d = self.dry.pop_front().unwrap_or(0.0);
                    *s = self.amount * wet + (1.0 - self.amount) * d;
                }
            } else {
                frame.iter_mut().for_each(|s| *s = 0.0);
            }
        }
    }
}

/// Impact-noise reduction (keyboard clicks, desk bumps): a sound that jumps far above the recent
/// level within about a millisecond is turned down by `depth` for 30 ms. Voice rises much more
/// slowly, so it passes. 5 ms look-ahead (adds 5 ms of delay) so the start of a click is caught.
pub struct Impact {
    delay: std::collections::VecDeque<f32>,
    look: usize,
    fast: f32,
    slow: f32,
    gain: f32,
    depth: f32,
    hold: usize,
    held: usize,
    fast_keep: f32,
    slow_coef: f32,
    down: f32,
    up: f32,
    channels: usize,
}

impl Impact {
    pub fn new(depth_db: f32, rate: f32, channels: usize) -> Impact {
        let coef = |s: f32| 1.0 - (-1.0 / (s * rate)).exp();
        let look = (0.005 * rate) as usize;
        Impact {
            delay: std::iter::repeat_n(0.0, look * channels).collect(),
            look,
            fast: 0.0,
            slow: 0.0,
            gain: 1.0,
            depth: 10f32.powf(depth_db / 20.0),
            hold: (0.03 * rate) as usize,
            held: 0,
            fast_keep: 1.0 - coef(0.002),
            slow_coef: coef(0.03),
            down: coef(0.0005),
            up: coef(0.01),
            channels,
        }
    }

    pub fn process(&mut self, samples: &mut [f32]) {
        debug_assert!(self.look > 0);
        for frame in samples.chunks_exact_mut(self.channels) {
            let peak = frame.iter().fold(0f32, |p, x| p.max(x.abs()));
            self.fast = peak.max(self.fast * self.fast_keep);
            // A jump to more than 8x (18 dB over) the recent level, and loud enough to matter.
            if self.fast > 8.0 * self.slow && self.fast > 0.01 {
                self.held = self.hold;
            }
            self.slow += (peak - self.slow) * self.slow_coef;
            let target = if self.held > 0 {
                self.held -= 1;
                self.depth
            } else {
                1.0
            };
            self.gain += (target - self.gain) * if target < self.gain { self.down } else { self.up };
            for s in frame {
                self.delay.push_back(*s);
                *s = self.delay.pop_front().unwrap_or(0.0) * self.gain;
            }
        }
    }
}

/// Noise gate: silences the signal while its level stays under `threshold` (5 ms open,
/// 150 ms hold, 100 ms close).
pub struct Gate {
    threshold: f32,
    env: f32,
    gain: f32,
    hold: usize,
    held: usize,
    attack: f32,
    release: f32,
    env_coef: f32,
    channels: usize,
}

impl Gate {
    pub fn new(threshold_db: f32, rate: f32, channels: usize) -> Gate {
        let coef = |s: f32| 1.0 - (-1.0 / (s * rate)).exp();
        Gate {
            threshold: 10f32.powf(threshold_db / 20.0),
            env: 0.0,
            gain: 0.0,
            hold: (0.15 * rate) as usize,
            held: 0,
            attack: coef(0.005),
            release: coef(0.1),
            env_coef: coef(0.01),
            channels,
        }
    }

    pub fn process(&mut self, samples: &mut [f32]) {
        for frame in samples.chunks_exact_mut(self.channels) {
            let peak = frame.iter().fold(0f32, |p, x| p.max(x.abs()));
            self.env += (peak - self.env) * self.env_coef;
            let open = if self.env > self.threshold {
                self.held = self.hold;
                true
            } else if self.held > 0 {
                self.held -= 1;
                true
            } else {
                false
            };
            let target = if open { 1.0 } else { 0.0 };
            self.gain += (target - self.gain) * if open { self.attack } else { self.release };
            for s in frame {
                *s *= self.gain;
            }
        }
    }
}

/// Slow automatic gain: follows the signal's loudness (RMS, ~3 s) and moves the gain towards
/// `target`, within ±12 dB. Silence (below -50 dBFS) leaves the gain alone.
pub struct Agc {
    target: f32,
    gain: f32,
    power: f32,
    coef: f32,
    channels: usize,
}

impl Agc {
    pub fn new(target_db: f32, rate: f32, channels: usize) -> Agc {
        Agc { target: 10f32.powf(target_db / 20.0), gain: 1.0, power: 0.0, coef: 1.0 - (-1.0 / (3.0 * rate)).exp(), channels }
    }

    pub fn process(&mut self, samples: &mut [f32]) {
        let (lo, hi) = (10f32.powf(-12.0 / 20.0), 10f32.powf(12.0 / 20.0));
        let silence = 10f32.powf(-50.0 / 20.0);
        for frame in samples.chunks_exact_mut(self.channels) {
            let p = frame.iter().map(|x| x * x).sum::<f32>() / self.channels as f32;
            self.power += (p - self.power) * self.coef;
            let rms = self.power.sqrt();
            if rms > silence {
                let want = (self.target / rms).clamp(lo, hi);
                self.gain += (want - self.gain) * self.coef;
            }
            for s in frame {
                *s *= self.gain;
            }
        }
    }
}

/// Night mode: brings every sound closer to one level at once, quiet ones up and loud ones down. At full strength
/// 30 dB become 9. Below -50 dBFS it does less and less, and nothing at -60: hiss stays where it is.
pub struct Night {
    slope: f32,
    power: f32,
    /// What it does now.
    db: f32,
    fast: f32,
    fall: f32,
    rise: f32,
    volume: f32,
    channels: usize,
}

impl Night {
    /// dBFS (RMS) that stays as it is.
    const LEVEL: f32 = -20.0;

    pub fn new(strength: f32, rate: f32, channels: usize) -> Night {
        let coef = |s: f32| 1.0 - (-1.0 / (s * rate)).exp();
        Night { slope: 0.7 * strength.clamp(0.0, 1.0), power: 0.0, db: 0.0, fast: coef(0.005), fall: coef(0.03), rise: coef(0.12), volume: 1.0, channels }
    }

    pub fn process(&mut self, samples: &mut [f32]) {
        let scale = 1.0 / (self.volume * self.volume * self.channels as f32);
        for frame in samples.chunks_exact_mut(self.channels) {
            let p = frame.iter().map(|x| x * x).sum::<f32>() * scale;
            self.power += (p - self.power) * if p > self.power { self.fast } else { self.fall };
            let level = 10.0 * (self.power + 1e-12).log10();
            let mut db = (Self::LEVEL - level) * self.slope;
            if db > 0.0 {
                db *= ((level + 60.0) / 10.0).clamp(0.0, 1.0);
            }
            // Down at once, up a little slower: so a low tone does not make it flutter.
            self.db += (db - self.db) * if db < self.db { self.fast } else { self.rise };
            let gain = 10f32.powf(self.db / 20.0);
            for s in frame {
                *s *= gain;
            }
        }
    }
}

/// Peak limiter: instant gain drop when a sample would pass `ceiling`, ~50 ms recovery.
/// Keeps boosted profiles (e.g. +12 dB overall gain) from clipping.
pub struct Limiter {
    gain: f32,
    release: f32,
    channels: usize,
}

impl Limiter {
    pub const CEILING: f32 = 0.98;

    pub fn new(rate: f32, channels: usize) -> Limiter {
        Limiter { gain: 1.0, release: 1.0 - (-1.0 / (0.05 * rate)).exp(), channels }
    }

    pub fn process(&mut self, samples: &mut [f32]) {
        for frame in samples.chunks_exact_mut(self.channels) {
            let peak = frame.iter().fold(0f32, |p, x| p.max(x.abs()));
            if peak * self.gain > Self::CEILING {
                self.gain = Self::CEILING / peak;
            } else {
                self.gain += (1.0 - self.gain) * self.release;
            }
            for s in frame {
                *s *= self.gain;
            }
        }
    }
}

/// 7.1 to stereo for headphones (Game channel with surround on). Each speaker (WAVE order FL FR FC LFE BL
/// BR SL SR) reaches the far ear later (Woodworth's head model, up to 0.66 ms) and with less treble (`Shade`).
/// The near ear gets the treble the far one misses, so a sound is as bright from the side as from the front.
/// Only the speakers behind are a little duller, as the outer ear makes them: that tells back from front.
/// A plain model, no HRTF data (so no licence question).
pub struct Surround {
    speakers: [Speaker; 8],
}

struct Speaker {
    gain: f32,
    near: Shade,
    far: Shade,
    behind: Shade,
    /// Speaker is on the left.
    left: bool,
    /// Recent samples, newest last; the oldest is what the far ear hears now.
    hist: std::collections::VecDeque<f32>,
}

impl Surround {
    pub const AZIMUTHS: [f32; 8] = [-30.0, 30.0, 0.0, 0.0, -150.0, 150.0, -90.0, 90.0];

    pub fn new(rate: f32) -> Surround {
        let mut lfe = [1.0; 8];
        lfe[3] = 0.5;
        let speakers = std::array::from_fn(|ch| {
            let a = Self::AZIMUTHS[ch].to_radians();
            let lateral = a.sin().abs().asin(); // 0..pi/2, the same for front and back
            let itd = 0.0875 / 343.0 * (lateral + lateral.sin());
            let high = Shade::high(a);
            let lift = (2.0 / (1.0 + high * high)).sqrt(); // as much treble in both ears together as from the front
            Speaker {
                gain: lfe[ch] * std::f32::consts::FRAC_1_SQRT_2,
                near: Shade::new(lift, 900.0, rate),
                far: Shade::new(lift * high, 900.0, rate),
                behind: Shade::new(10f32.powf(-6.0 * (-a.cos()).max(0.0) / 20.0), 3000.0, rate),
                left: a < 0.0,
                hist: std::iter::repeat_n(0.0, (itd * rate).round() as usize + 1).collect(),
            }
        });
        Surround { speakers }
    }

    /// `input`: interleaved 8-channel frames; appends interleaved stereo frames to `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        for frame in input.chunks_exact(8) {
            let (mut l, mut r) = (0.0, 0.0);
            for (s, &x) in self.speakers.iter_mut().zip(frame) {
                let x = s.behind.run(x * s.gain);
                s.hist.pop_front();
                s.hist.push_back(x);
                let (near, far) = (s.near.run(x), s.far.run(s.hist[0]));
                if s.left {
                    l += near;
                    r += far;
                } else {
                    r += near;
                    l += far;
                }
            }
            out.extend([l, r]);
        }
    }
}

/// Capture and render run on different clocks. Keeps the audio queued between them near `target`
/// frames by resampling very slightly (linear interpolation, at most 0.5% faster or slower),
/// instead of dropping blocks or running dry (both click). Stereo, interleaved.
pub struct Drift {
    target: f64,
    ratio: f64,
    /// Read position in the current block; frame -1 is `prev` (the last frame of the block before).
    pos: f64,
    prev: [f32; 2],
}

impl Drift {
    pub fn new(target_frames: usize) -> Self {
        Self { target: target_frames as f64, ratio: 1.0, pos: 0.0, prev: [0.0; 2] }
    }

    /// Append `input`, resampled, to `out`. `queued` = frames waiting downstream right now.
    pub fn process(&mut self, input: &[f32], queued: usize, out: &mut std::collections::VecDeque<f32>) {
        let n = input.len() / 2;
        if n == 0 {
            return;
        }
        // Too much queued: read a little faster (fewer frames out); too little: slower.
        let err = (queued as f64 - self.target) / self.target;
        let want = 1.0 + (err * 0.002).clamp(-0.005, 0.005);
        self.ratio += (want - self.ratio) * 0.05;
        let frame = |i: isize| if i < 0 { self.prev } else { [input[i as usize * 2], input[i as usize * 2 + 1]] };
        while self.pos < (n - 1) as f64 {
            let i = self.pos.floor();
            let t = (self.pos - i) as f32;
            let (a, b) = (frame(i as isize), frame(i as isize + 1));
            out.push_back(a[0] + (b[0] - a[0]) * t);
            out.push_back(a[1] + (b[1] - a[1]) * t);
            self.pos += self.ratio;
        }
        self.pos -= n as f64;
        self.prev = [input[(n - 1) * 2], input[(n - 1) * 2 + 1]];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Steady-state gain in dB of `eq` for a sine at `freq` (mono, 48 kHz).
    fn gain_db(bands: &[Band], gain: f32, freq: f32) -> f32 {
        let rate = 48_000.0;
        let mut eq = Eq::new(bands, gain, rate, 1);
        let mut x: Vec<f32> = (0..48_000).map(|i| (2.0 * PI * freq * i as f32 / rate).sin()).collect();
        eq.process(&mut x);
        let tail = &x[24_000..];
        let peak = tail.iter().fold(0f32, |p, v| p.max(v.abs()));
        20.0 * peak.log10()
    }

    fn band(filter: Filter, frequency: f32, gain: f32) -> Band {
        Band { enabled: true, filter, frequency, gain, q: 0.7071 }
    }

    #[test]
    fn spatial_reaches_the_other_ear_later_and_keeps_the_level() {
        for width in [0.0, 0.5, 1.0] {
            let mut click = vec![0.0; 48_00 * 2];
            click[0] = 1.0; // left only
            Spatial::new(width, 0.0, false, 48_000.0).process(&mut click);
            let first = |ear: usize| (0..4800).find(|i| click[i * 2 + ear].abs() > 0.05 && (ear == 0 || *i > 0)).unwrap();
            assert_eq!(first(0), 0);
            assert!((10..40).contains(&first(1)), "{width}: {}", first(1));
            assert!(click[first(1) * 2 + 1] < click[0]);
            // The same sound on both sides stays about as loud (echoes add a little).
            let mut x: Vec<f32> = (0..48_000).flat_map(|i| { let v = 0.1 * (2.0 * PI * 300.0 * i as f32 / 48_000.0).sin(); [v, v] }).collect();
            let mut s = Spatial::new(width, 0.0, false, 48_000.0);
            s.process(&mut x);
            let rms = (x[48_000..].iter().map(|v| v * v).sum::<f32>() / 48_000.0).sqrt() / (0.1 / 2f32.sqrt());
            assert!((0.6..1.6).contains(&rms), "{width}: {rms}");
        }
    }

    #[test]
    fn further_away_is_duller_and_has_more_room() {
        let run = |distance: f32, placed: bool| {
            let mut x = vec![0.0; 9600];
            x[0] = 1.0; // a click on the left
            Spatial::new(0.5, distance, placed, 48_000.0).process(&mut x);
            let energy = |r: std::ops::Range<usize>| x[r].iter().map(|v| v * v).sum::<f32>();
            (energy(0..480), energy(480..9600), x[1..200].iter().skip(2).step_by(2).map(|v| v.abs()).sum::<f32>())
        };
        let (near, far) = (run(0.0, false), run(1.0, false));
        assert!(far.0 < near.0 * 0.6 && far.1 > near.1 * 2.0, "{near:?} {far:?}");
        assert!(run(0.0, true).2 < 1e-6, "7.1 was placed before: nothing crosses over again");
        // Music stays about as loud, wherever the slider is.
        for (width, distance) in [(0.0, 0.0), (0.0, 1.0), (0.5, 0.5), (1.0, 1.0)] {
            let mut seed = 1u32;
            let mut x: Vec<f32> = (0..96_000).map(|_| { seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (seed >> 16) as f32 / 65_536.0 - 0.5 }).scan(0f32, |low, v| { *low += 0.15 * (v - *low); Some(*low) }).collect();
            let before = x.iter().map(|v| v * v).sum::<f32>();
            Spatial::new(width, distance, false, 48_000.0).process(&mut x);
            let db = 10.0 * (x.iter().map(|v| v * v).sum::<f32>() / before).log10();
            assert!(db.abs() < 4.5, "{width} {distance}: {db}");
        }
    }

    #[test]
    fn moving_a_spatial_slider_does_not_click() {
        let tone = |from: usize| (from..from + 4800).flat_map(|i| [0.5 * (2.0 * PI * 200.0 * i as f32 / 48_000.0).sin(); 2]).collect::<Vec<f32>>();
        let eq = |d: f32| Eq::new(&[], 0.0, 48_000.0, 2).with_spatial(0.5, d, false, 48_000.0);
        let (mut old, mut new) = (eq(0.50), eq(0.55));
        let (mut a, mut b) = (tone(0), tone(4800));
        old.process(&mut a);
        new.take_over(old, &mut b);
        a.extend(b);
        let jump = a.windows(3).skip(2000).fold(0f32, |m, w| m.max((w[2] - w[0]).abs()));
        assert!(jump < 0.03, "{jump}");
    }

    #[test]
    fn changing_the_preset_does_not_click() {
        // From one curve to a very different one, in the middle of a loud low tone.
        let tone = |from: usize, n: usize| (from..from + n).flat_map(|i| [0.3 * (2.0 * PI * 60.0 * i as f32 / 48_000.0).sin(); 2]).collect::<Vec<f32>>();
        let eq = |gain: f32| Eq::new(&[band(Filter::LowShelf, 120.0, gain), band(Filter::Peaking, 1000.0, -gain)], 0.0, 48_000.0, 2);
        for (from, to) in [(0.0, 9.0), (9.0, -9.0), (-9.0, 6.0)] {
            let (mut old, mut new) = (eq(from), eq(to));
            let mut all = tone(0, 48_123);
            old.process(&mut all);
            let mut b = tone(48_123, 480);
            new.take_over(old, &mut b);
            all.extend(b);
            let mut rest = tone(48_603, 9600);
            new.process(&mut rest);
            all.extend(rest);
            // The steepest step of the louder of the two tones, and a little for the change itself.
            let steepest = 0.3 * 10f32.powf(from.max(to) / 20.0) * 2.0 * PI * 60.0 / 48_000.0;
            let jump = all.windows(3).skip(90_000).fold(0f32, |m, w| m.max((w[2] - w[0]).abs()));
            assert!(jump < steepest * 1.5, "{from} to {to}: {jump} against {steepest}");
        }
    }

    #[test]
    fn balance_only_takes_away_and_mono_is_the_same_in_both_ears() {
        let sound: Vec<f32> = (0..9600).map(|i| ((i * 7919 % 1000) as f32 / 1000.0 - 0.5) * 1.9).collect();
        let run = |mono: bool, balance: i8| { let mut x = sound.clone(); Eq::new(&[], 0.0, 48_000.0, 2).with_sides(mono, balance).process(&mut x); x };
        assert_eq!(run(false, 0), sound, "the middle changes nothing");
        for b in (-100i32..=100).step_by(10) {
            let x = run(false, b as i8);
            assert!(x.iter().zip(&sound).all(|(a, b)| a.abs() <= b.abs()), "{b}: never louder");
            let (quiet, kept) = if b > 0 { (0, 1) } else { (1, 0) };
            assert!(x.iter().zip(&sound).skip(kept).step_by(2).all(|(a, b)| a == b), "{b}: the other side stays");
            assert!(x.iter().zip(&sound).skip(quiet).step_by(2).all(|(a, s)| (a - s * (1.0 - b.abs() as f32 / 100.0)).abs() < 1e-5), "{b}");
        }
        let m = run(true, 0);
        assert!(m.chunks(2).zip(sound.chunks(2)).all(|(m, s)| m[0] == m[1] && (m[0] - (s[0] + s[1]) / 2.0).abs() < 1e-6));
    }

    #[test]
    fn an_edit_is_no_jump_in_loudness() {
        // Quiet sound that smart volume has brought up, and one band is moved a little.
        let tone = |from: usize, n: usize| (from..from + n).flat_map(|i| [0.02 * (2.0 * PI * 440.0 * i as f32 / 48_000.0).sin(); 2]).collect::<Vec<f32>>();
        let eq = |gain: f32| Eq::new(&[band(Filter::Peaking, 8000.0, gain)], 0.0, 48_000.0, 2).with_agc(-18.0, 48_000.0);
        let (mut old, mut new) = (eq(1.0), eq(1.5));
        let mut a = tone(0, 48_000 * 15);
        old.process(&mut a);
        let (mut b, mut c) = (tone(48_000 * 15, 480), tone(48_000 * 15 + 480, 4800));
        new.take_over(old, &mut b);
        new.process(&mut c);
        let rms = |x: &[f32]| 10.0 * (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).log10();
        let jump = rms(&c) - rms(&a[a.len() - 9600..]);
        assert!(jump.abs() < 0.3, "{jump} dB");
    }

    /// Noise at a level (dBFS RMS), stereo, the same every time.
    fn noise(db: f32, n: usize, seed: &mut u32) -> Vec<f32> {
        let a = 10f32.powf(db / 20.0) * 3f32.sqrt();
        (0..n * 2).map(|_| { *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); a * ((*seed >> 16) as f32 / 32_768.0 - 1.0) }).collect()
    }

    fn rms_db(x: &[f32]) -> f32 {
        10.0 * (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).log10()
    }

    #[test]
    fn night_mode_brings_loud_and_quiet_together_but_not_hiss() {
        let second = 48_000;
        for (loud, quiet) in [(-10.0, -40.0), (-16.0, -46.0), (-5.0, -35.0)] {
            let mut seed = 1;
            let mut eq = Eq::new(&[], 0.0, 48_000.0, 2).with_night(1.0, 48_000.0);
            // Loud and quiet by turns, a second each; the last half of each is how loud it ends up.
            let ends = [loud, quiet, loud, quiet].map(|db| { let mut x = noise(db, second, &mut seed); x.chunks_mut(960).for_each(|c| eq.process(c)); rms_db(&x[second..]) });
            assert!((ends[2] - ends[3]).abs() < 12.0 && ends[2] > ends[3], "{ends:?}");
            assert!(ends[3] > quiet + 5.0 && ends[2] < loud, "quiet up, loud down: {ends:?}");
        }
        let change = |db: f32, strength: f32| { let mut x = noise(db, second, &mut 7); Eq::new(&[], 0.0, 48_000.0, 2).with_night(strength, 48_000.0).process(&mut x); rms_db(&x[second..]) - db };
        assert!(change(-62.0, 1.0) < 0.5 && change(-75.0, 1.0) < 0.1, "hiss: {} {}", change(-62.0, 1.0), change(-75.0, 1.0));
        assert!(change(-40.0, 0.5) > 4.0 && change(-40.0, 0.5) < change(-40.0, 1.0) - 4.0, "strength");
        assert!(change(-40.0, 0.0).abs() < 0.1);
        // A low tone stays a tone: what is not 50 Hz is at least 30 dB below it.
        let mut bass: Vec<f32> = (0..48_000).flat_map(|i| [0.2 * (2.0 * PI * 50.0 * i as f32 / 48_000.0).sin(); 2]).collect();
        Eq::new(&[], 0.0, 48_000.0, 2).with_night(1.0, 48_000.0).process(&mut bass);
        let (mut re, mut im, mut all) = (0f64, 0f64, 0f64);
        for (i, f) in bass.chunks(2).enumerate().skip(24_000) { let (w, x) = (std::f64::consts::TAU * (i % 960) as f64 / 960.0, f[0] as f64); (re, im, all) = (re + x * w.cos(), im + x * w.sin(), all + x * x / 24_000.0); }
        let tone = (re * re + im * im) / 24_000f64.powi(2) * 2.0;
        assert!(10.0 * ((all - tone) / all).log10() < -30.0, "{} dB", 10.0 * ((all - tone) / all).log10());
        let mut silence = vec![0.0; 9600];
        Eq::new(&[], 0.0, 48_000.0, 2).with_night(1.0, 48_000.0).process(&mut silence);
        assert!(silence.iter().all(|x| *x == 0.0));
    }

    #[test]
    fn night_mode_is_right_away_and_the_limiter_catches_the_start() {
        let mut seed = 1;
        let (mut eq, mut limiter) = (Eq::new(&[], 0.0, 48_000.0, 2).with_night(1.0, 48_000.0), Limiter::new(48_000.0, 2));
        let mut x = noise(-42.0, 48_000, &mut seed);
        eq.process(&mut x);
        let mut bang = noise(-6.0, 48_000, &mut seed);
        eq.process(&mut bang);
        limiter.process(&mut bang);
        assert!(bang.iter().all(|x| x.abs() <= Limiter::CEILING + 1e-6));
        let (soon, later) = (rms_db(&bang[2 * 1440..2 * 2880]), rms_db(&bang[48_000..]));
        assert!(soon < later + 1.0 && soon > later - 4.0, "down within 30 ms: {soon} {later}");
        let mut after = noise(-42.0, 48_000, &mut seed);
        eq.process(&mut after);
        assert!(rms_db(&after[48_000..]) > -32.0, "and up again within half a second");
    }

    #[test]
    fn night_mode_leaves_volume_and_edits_alone() {
        // Half the volume stays half as loud, although the sound gets here quieter.
        let run = |volume: f32| { let mut x = noise(-35.0, 48_000, &mut 3); x.iter_mut().for_each(|v| *v *= volume); let mut eq = Eq::new(&[], 0.0, 48_000.0, 2).with_night(1.0, 48_000.0); eq.comes_at(volume); eq.process(&mut x); rms_db(&x[48_000..]) };
        assert!((run(1.0) - run(0.5) - 6.02).abs() < 0.1, "{} {}", run(1.0), run(0.5));
        // An edit in the middle of a quiet part makes no jump.
        let eq = |gain: f32| Eq::new(&[band(Filter::Peaking, 60.0, gain)], 0.0, 48_000.0, 2).with_night(1.0, 48_000.0);
        let mut seed = 5;
        let (mut old, mut new) = (eq(0.5), eq(1.0));
        let mut a = noise(-40.0, 48_000, &mut seed);
        old.process(&mut a);
        let (mut b, mut c) = (noise(-40.0, 480, &mut seed), noise(-40.0, 4800, &mut seed));
        new.take_over(old, &mut b);
        new.process(&mut c);
        let all = rms_db(&a[48_000..]);
        assert!((rms_db(&b) - all).abs() < 1.5 && (rms_db(&c) - all).abs() < 0.7, "{all} {} {}", rms_db(&b), rms_db(&c));
    }

    #[test]
    fn boost_is_in_db() {
        let mut x = vec![0.1; 200];
        Eq::new(&[], 0.0, 48_000.0, 2).with_boost(6.0).process(&mut x);
        assert!((x[100] - 0.1995).abs() < 0.001);
    }

    #[test]
    fn flat_is_unity() {
        assert!(gain_db(&[band(Filter::Peaking, 1000.0, 0.0)], 0.0, 440.0).abs() < 0.05);
    }

    #[test]
    fn peaking_hits_its_gain_at_centre() {
        assert!((gain_db(&[band(Filter::Peaking, 1000.0, 6.0)], 0.0, 1000.0) - 6.0).abs() < 0.1);
        assert!((gain_db(&[band(Filter::Peaking, 1000.0, -12.0)], 0.0, 1000.0) + 12.0).abs() < 0.1);
        // far away it does nothing
        assert!(gain_db(&[band(Filter::Peaking, 1000.0, 6.0)], 0.0, 15_000.0).abs() < 0.3);
    }

    #[test]
    fn shelves_reach_their_gain_on_their_side() {
        assert!((gain_db(&[band(Filter::LowShelf, 200.0, -12.0)], 0.0, 30.0) + 12.0).abs() < 0.5);
        assert!(gain_db(&[band(Filter::LowShelf, 200.0, -12.0)], 0.0, 5000.0).abs() < 0.3);
        assert!((gain_db(&[band(Filter::HighShelf, 4000.0, 6.0)], 0.0, 18_000.0) - 6.0).abs() < 0.5);
    }

    #[test]
    fn overall_gain_and_disabled_bands() {
        assert!((gain_db(&[], 6.0, 1000.0) - 6.0).abs() < 0.05);
        let mut off = band(Filter::Peaking, 1000.0, 12.0);
        off.enabled = false;
        assert!(gain_db(&[off], 0.0, 1000.0).abs() < 0.05);
    }

    #[test]
    fn gain_of_a_band() {
        let at = |filter, hz| Biquad::new(&Band { enabled: true, filter, frequency: 1000.0, gain: 6.0, q: 0.7071 }, 48_000.0, 2).gain_at(hz, 48_000.0);
        assert!((at(Filter::Peaking, 1000.0) - 6.0).abs() < 0.01 && at(Filter::Peaking, 20.0).abs() < 0.1);
        assert!(at(Filter::HighShelf, 50.0).abs() < 0.1 && (at(Filter::HighShelf, 15_000.0) - 6.0).abs() < 0.1);
    }

    #[test]
    fn limiter_caps_peaks_and_leaves_quiet_audio_alone() {
        let mut l = Limiter::new(48_000.0, 1);
        let mut loud: Vec<f32> = (0..4800).map(|i| 4.0 * (2.0 * PI * 1000.0 * i as f32 / 48_000.0).sin()).collect();
        l.process(&mut loud);
        assert!(loud.iter().all(|x| x.abs() <= Limiter::CEILING + 1e-6));
        let mut l = Limiter::new(48_000.0, 1);
        let mut quiet: Vec<f32> = (0..4800).map(|i| 0.5 * (2.0 * PI * 1000.0 * i as f32 / 48_000.0).sin()).collect();
        let before = quiet.clone();
        l.process(&mut quiet);
        assert_eq!(quiet, before);
    }

    #[test]
    fn agc_brings_a_quiet_signal_up_towards_target() {
        let rate = 48_000.0;
        let mut agc = Agc::new(-18.0, rate, 1);
        // -36 dBFS sine for 20 s
        let mut x: Vec<f32> = (0..(rate as usize * 20)).map(|i| 0.0158 * (2.0 * PI * 440.0 * i as f32 / rate).sin()).collect();
        agc.process(&mut x);
        let tail = &x[x.len() - 48_000..];
        let rms = (tail.iter().map(|v| v * v).sum::<f32>() / tail.len() as f32).sqrt();
        let db = 20.0 * rms.log10();
        // capped at +12 dB: -36 + 3 (sine RMS) ... ends near -27 dBFS RMS
        assert!(db > -28.5 && db < -25.5, "{db}");
    }

    #[test]
    fn gate_mutes_quiet_and_passes_loud() {
        let rate = 48_000.0;
        let tone = |amp: f32| -> Vec<f32> { (0..48_000).map(|i| amp * (2.0 * PI * 440.0 * i as f32 / rate).sin()).collect() };
        let mut g = Gate::new(-40.0, rate, 1);
        let mut quiet = tone(0.001); // -60 dB
        g.process(&mut quiet);
        assert!(quiet[24_000..].iter().all(|x| x.abs() < 1e-4));
        let mut g = Gate::new(-40.0, rate, 1);
        let mut loud = tone(0.1); // -20 dB
        g.process(&mut loud);
        let peak = loud[24_000..].iter().fold(0f32, |p, x| p.max(x.abs()));
        assert!((peak - 0.1).abs() < 0.005);
    }

    #[test]
    fn denoise_cuts_steady_noise() {
        // White-ish noise from a simple generator: once RNNoise has learnt it (a few seconds), most
        // of it is taken away.
        let mut seed = 1u32;
        let mut noise: Vec<f32> = (0..480_000)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.1
            })
            .collect();
        let rms = |v: &[f32]| (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt();
        let before = rms(&noise[432_000..]);
        let mut d = Denoise::new(1.0, 1);
        d.process(&mut noise);
        let after = rms(&noise[432_000..]);
        assert!(after < before * 0.3, "before {before} after {after}");
    }

    #[test]
    fn low_and_high_pass() {
        assert!(gain_db(&[band(Filter::LowPass, 1000.0, 0.0)], 0.0, 8000.0) < -30.0);
        assert!(gain_db(&[band(Filter::HighPass, 1000.0, 0.0)], 0.0, 100.0) < -30.0);
    }

    /// 10 minutes of a 1 kHz tone captured at 48000 Hz and played at `play_hz`: the queue stays
    /// bounded, never runs dry after the start, and the output has no jumps (clicks).
    fn drift_run(play_hz: f64) {
        let mut d = Drift::new(1200);
        let mut q = std::collections::VecDeque::new();
        let (mut phase, mut owed, mut last, mut max_q, mut dry) = (0f64, 0f64, 0f32, 0usize, 0);
        let mut packet = Vec::with_capacity(960);
        for ms in 0..600_000u32 {
            if ms % 10 == 0 {
                packet.clear();
                for _ in 0..480 {
                    let v = (phase.sin() * 0.5) as f32;
                    phase += 2.0 * std::f64::consts::PI * 1000.0 / 48_000.0;
                    packet.extend([v, v]);
                }
                let queued = q.len() / 2;
                d.process(&packet, queued, &mut q);
            }
            owed += play_hz / 1000.0;
            while owed >= 1.0 {
                owed -= 1.0;
                match (q.pop_front(), q.pop_front()) {
                    (Some(l), Some(_)) => {
                        assert!((l - last).abs() < 0.08, "jump at {ms} ms");
                        last = l;
                    }
                    _ if ms > 1000 => dry += 1,
                    _ => {}
                }
            }
            if ms > 1000 {
                max_q = max_q.max(q.len() / 2);
            }
        }
        assert_eq!(dry, 0, "ran dry");
        assert!(max_q < 2000, "queue grew to {max_q} frames");
    }

    #[test]
    fn drift_is_absorbed_both_ways() {
        drift_run(48_010.0);
        drift_run(47_990.0);
    }

    #[test]
    fn impact_reduction_ducks_clicks_and_keeps_speech() {
        let rate = 48_000.0;
        // Speech-like: 200 Hz voice whose syllables (300 ms, 30 ms rise and fall) follow silences.
        let speech: Vec<f32> = (0..rate as usize * 3)
            .map(|i| {
                let t = i as f32 / rate;
                let pos = t % 0.5;
                let env = if pos > 0.3 { 0.0 } else { (pos / 0.03).min(1.0).min((0.3 - pos) / 0.03) };
                0.3 * env * (2.0 * PI * 200.0 * t).sin() * (1.0 + 0.3 * (2.0 * PI * 3.0 * t).sin())
            })
            .collect();
        // Clicks: 1 ms decaying bursts every 150 ms over quiet hiss.
        let clicks: Vec<f32> = (0..rate as usize * 3)
            .map(|i| {
                let n = i % 7200;
                let hiss = 0.002 * ((i * 7919 % 1000) as f32 / 500.0 - 1.0);
                hiss + if n < 48 { 0.6 * (-(n as f32) / 12.0).exp() * if n % 2 == 0 { 1.0 } else { -1.0 } } else { 0.0 }
            })
            .collect();
        let run = |x: &[f32]| {
            let mut st: Vec<f32> = x.iter().flat_map(|v| [*v, *v]).collect();
            let mut imp = Impact::new(-24.0, rate, 2);
            imp.process(&mut st);
            st.iter().step_by(2).copied().collect::<Vec<f32>>()
        };
        let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
        let peak = |x: &[f32]| x.iter().fold(0f32, |p, v| p.max(v.abs()));
        let db = |a: f32, b: f32| 20.0 * (a / b).log10();
        let s = run(&speech);
        let speech_db = db(rms(&s), rms(&speech));
        assert!(speech_db.abs() < 1.0, "speech changed by {speech_db} dB");
        let c = run(&clicks);
        let click_db = db(peak(&c[4800..]), peak(&clicks[4800..]));
        assert!(click_db < -15.0, "clicks only down {click_db} dB");
    }

    /// Loudness in dB of a tone after `run`, per ear.
    fn ears(hz: f32, run: impl FnOnce(&dyn Fn(usize) -> f32) -> Vec<f32>) -> [f32; 2] {
        let out = run(&|i| 0.5 * (2.0 * PI * hz * i as f32 / 48_000.0).sin());
        [0, 1].map(|ear| 10.0 * (out.iter().skip(24_000 + ear).step_by(2).map(|v| v * v).sum::<f32>() / (out.len() / 2 - 12_000) as f32 / 0.125).log10())
    }

    #[test]
    fn surround_sounds_like_a_head_between_the_ears() {
        let from = |ch: usize, hz: f32| ears(hz, |tone| {
            let input: Vec<f32> = (0..48_000).flat_map(|i| (0..8).map(move |c| if c == ch { tone(i) } else { 0.0 })).collect();
            let mut out = Vec::new();
            Surround::new(48_000.0).process(&input, &mut out);
            out
        });
        for (left, right) in [(0, 1), (4, 5), (6, 7)] {
            let difference = |hz: f32| { let [l, r] = from(left, hz); let [l2, r2] = from(right, hz); assert!((l - r2).abs() < 0.01 && (r - l2).abs() < 0.01); l - r };
            assert!(difference(125.0) < 0.5, "bass goes around the head: {}", difference(125.0));
            assert!((1.5..6.0).contains(&difference(1000.0)), "{}", difference(1000.0));
            assert!(difference(6000.0) > 6.0, "{}", difference(6000.0));
        }
        // As bright from the side as from the front, a little duller from behind.
        let both = |ch: usize, hz: f32| { let e = from(ch, hz); 10.0 * (10f32.powf(e[0] / 10.0) + 10f32.powf(e[1] / 10.0)).log10() };
        for hz in [125.0, 1000.0, 8000.0] {
            assert!((both(6, hz) - both(2, hz)).abs() < 1.0, "{hz}: {} {}", both(6, hz), both(2, hz));
        }
        let behind = both(0, 8000.0) - both(4, 8000.0);
        assert!((3.0..6.0).contains(&behind), "{behind}");
    }

    #[test]
    fn spatial_leaves_the_middle_alone_and_bass_in_both_ears() {
        let run = |left: f32, right: f32, hz: f32| ears(hz, |tone| {
            let mut x: Vec<f32> = (0..48_000).flat_map(|i| [left * tone(i), right * tone(i)]).collect();
            Spatial::new(0.0, 0.0, false, 48_000.0).process(&mut x);
            x
        });
        for hz in [60.0, 300.0, 1100.0, 3000.0, 10_000.0] {
            let [l, r] = run(1.0, 1.0, hz);
            assert!(l.abs() < 0.05 && r.abs() < 0.05, "voices keep their sound: {hz} Hz {l} {r}");
        }
        let side = |hz: f32| { let [l, r] = run(1.0, 0.0, hz); l - r };
        assert!(side(80.0) < 1.5, "{}", side(80.0));
        assert!(side(5000.0) > 8.0, "{}", side(5000.0));
    }

    #[test]
    fn left_and_right_do_not_mix() {
        let bands = [band(Filter::LowShelf, 200.0, 12.0), band(Filter::Peaking, 1000.0, -6.0)];
        let tone: Vec<f32> = (0..4800).map(|i| 0.3 * (2.0 * PI * 300.0 * i as f32 / 48_000.0).sin()).collect();
        let mut mono = tone.clone();
        Eq::new(&bands, 3.0, 48_000.0, 1).process(&mut mono);
        let mut stereo: Vec<f32> = tone.iter().flat_map(|v| [*v, 0.0]).collect();
        // Packets of any size: the filters carry on where they were.
        let mut eq = Eq::new(&bands, 3.0, 48_000.0, 2);
        stereo.chunks_mut(2 * 441).for_each(|c| eq.process(c));
        assert!(stereo.chunks(2).zip(&mono).all(|(s, m)| s[0] == *m && s[1] == 0.0));
    }

    #[test]
    fn extreme_bands_stay_stable() {
        for filter in [Filter::Peaking, Filter::LowShelf, Filter::HighShelf, Filter::LowPass, Filter::HighPass] {
            for (frequency, gain, q) in [(20.0, 24.0, 10.0), (20_000.0, 24.0, 10.0), (20.0, -24.0, 0.1), (20_000.0, -24.0, 0.1), (90_000.0, 24.0, 0.0)] {
                let mut x = vec![0.0; 480_000];
                x[0] = 1.0;
                Eq::new(&[Band { enabled: true, filter, frequency, gain, q }], 0.0, 48_000.0, 1).process(&mut x);
                let tail = x[432_000..].iter().fold(0f32, |p, v| p.max(v.abs()));
                assert!(x.iter().all(|v| v.is_finite()) && tail < 1e-3, "{filter:?} {frequency} Hz {gain} dB q {q}: {tail}");
            }
        }
    }

    #[test]
    fn filter_names_round_trip() {
        for f in [Filter::Peaking, Filter::LowShelf, Filter::HighShelf, Filter::LowPass, Filter::HighPass] {
            assert_eq!(Filter::from_sonar(f.sonar_name()), f);
        }
        assert_eq!(Filter::from_sonar("new in GG"), Filter::Peaking);
    }

    #[test]
    fn limiter_keeps_the_stereo_image_and_lets_go() {
        let mut l = Limiter::new(48_000.0, 2);
        let mut x = [4.0, 1.0];
        l.process(&mut x);
        assert!((x[0] - Limiter::CEILING).abs() < 1e-6 && (x[1] - Limiter::CEILING / 4.0).abs() < 1e-6, "both sides by the same amount: {x:?}");
        let mut x = vec![0.5; 2 * 24_000];
        l.process(&mut x);
        assert!(x[0] < 0.2 && x[x.len() - 1] > 0.499, "back to full after 0.5 s: {} -> {}", x[0], x[x.len() - 1]);
    }

    #[test]
    fn agc_leaves_silence_alone_and_turns_loud_down() {
        let mut agc = Agc::new(-18.0, 48_000.0, 1);
        let mut hiss = vec![0.001; 48_000 * 10]; // -60 dBFS
        agc.process(&mut hiss);
        assert!(hiss.iter().all(|x| *x == 0.001), "background hiss is not pumped up");
        let mut loud = vec![0.25; 48_000 * 30]; // -12 dBFS
        agc.process(&mut loud);
        let db = 20.0 * loud[loud.len() - 1].log10();
        assert!((db + 18.0).abs() < 0.5, "{db}");
    }

    #[test]
    fn gate_stays_open_between_words() {
        let mut g = Gate::new(-40.0, 48_000.0, 1);
        let run = |g: &mut Gate, v: f32, ms: usize| {
            let mut x = vec![v; 48 * ms];
            g.process(&mut x);
            x[x.len() - 1] / v
        };
        assert!(run(&mut g, 0.1, 200) > 0.99);
        assert!(run(&mut g, 0.001, 140) > 0.99, "a short pause");
        assert!(run(&mut g, 0.001, 1000) < 0.01, "then it closes");
    }

    #[test]
    fn denoise_at_zero_is_only_a_delay() {
        let x: Vec<f32> = (0..9600).map(|i| (i % 97) as f32 / 200.0).collect();
        let mut y = x.clone();
        let mut d = Denoise::new(0.0, 2);
        y.chunks_mut(2 * 333).for_each(|c| d.process(c));
        let lag = 2 * Denoise::FRAME;
        assert!(y[..lag].iter().all(|v| *v == 0.0));
        assert_eq!(y[lag..], x[..x.len() - lag], "10 ms later, left and right kept");
    }

    #[test]
    fn surround_far_ear_hears_the_side_later() {
        let mut s = Surround::new(48_000.0);
        let mut input = vec![0.0; 8 * 100];
        input[6] = 1.0; // side left, first frame
        let mut out = Vec::new();
        s.process(&input, &mut out);
        let first = |off: usize| out.iter().skip(off).step_by(2).position(|v| *v != 0.0);
        assert_eq!((out.len(), first(0), first(1)), (200, Some(0), Some(31)), "0.66 ms at 48 kHz");
    }
}

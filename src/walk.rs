//! A test sound: footsteps that walk around you, through a channel's real settings. Only the sound itself and
//! where it is are made here; the engine plays it with the same pipe as an app's sound.

use crate::loopback::RATE;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Seconds for once around, or to the right, to the left and back to the middle.
pub const LAP: f32 = 12.0;
/// Seconds from one step to the next.
const STEP: f32 = 0.55;
/// From making a sound to hearing it, about: what `pipe` and the device have in hand.
const HEARD_LATER: f32 = 0.045;
/// The page asks again every second; without that it stops.
const STOPS_AFTER: Duration = Duration::from_millis(2500);

#[derive(Clone)]
struct Walk {
    channel: String,
    start: Instant,
    asked: Instant,
}

static WALK: Mutex<Option<Walk>> = Mutex::new(None);

fn now() -> Option<Walk> {
    crate::lock(&WALK).clone().filter(|w| w.asked.elapsed() < STOPS_AFTER)
}

/// Walk on this channel, or go on walking; None = stop. Returns whether the engine has something to do.
pub fn request(channel: Option<&str>) -> bool {
    let was = now();
    let changed = was.as_ref().map(|w| w.channel.as_str()) != channel;
    let asked = Instant::now();
    *crate::lock(&WALK) = channel.map(|c| Walk { channel: c.into(), start: was.filter(|_| !changed).map_or(asked, |w| w.start), asked });
    changed
}

/// The channel it walks on now.
pub fn channel() -> Option<String> {
    now().map(|w| w.channel)
}

/// How far into a lap (0..1) what is heard now is.
pub fn at() -> f32 {
    now().map_or(0.0, |w| ((w.start.elapsed().as_secs_f32() - HEARD_LATER).max(0.0) / LAP).fract())
}

/// Stereo: from the left (-1) to the right (1), `at` into a lap. The page draws its dot with the same formula.
pub fn side(at: f32) -> f32 {
    (at * std::f32::consts::TAU).sin()
}

/// How loud each speaker is, `at` into a lap. Around: clockwise from the front through the seven speakers
/// of 7.1 (WAVE order, as `dsp::Surround` has them); else between left and right.
fn speakers(at: f32, around: bool) -> [f32; 8] {
    let mut g = [0.0; 8];
    if !around {
        let a = (side(at) + 1.0) * std::f32::consts::FRAC_PI_4;
        (g[0], g[1]) = (a.cos(), a.sin());
        return g;
    }
    const RING: [(f32, usize); 8] = [(0.0, 2), (30.0, 1), (90.0, 7), (150.0, 5), (210.0, 4), (270.0, 6), (330.0, 0), (360.0, 2)];
    let angle = at.fract() * 360.0;
    let i = RING.iter().rposition(|r| r.0 <= angle).unwrap().min(6);
    let t = (angle - RING[i].0) / (RING[i + 1].0 - RING[i].0) * std::f32::consts::FRAC_PI_2;
    g[RING[i].1] = t.cos();
    g[RING[i + 1].1] = t.sin();
    g
}

/// The steps as a source for a pipe, 7.1 or stereo. Over when nobody asks for them any more.
pub fn steps(around: bool) -> Box<dyn FnMut(&mut Vec<f32>) -> bool + Send> {
    let mut begin = None;
    let (mut frame, mut noise, mut soft) = (0u32, 1u32, 0f32);
    Box::new(move |out| {
        let Some(w) = now() else { return false };
        let begin = *begin.get_or_insert_with(|| w.start.elapsed().as_secs_f32());
        for _ in 0..480 {
            let t = begin + frame as f32 / RATE as f32;
            let (n, t_in) = ((t / STEP) as u32, t % STEP);
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            soft += 0.35 * ((noise >> 16) as f32 / 32_768.0 - 1.0 - soft);
            // A thump and the scrape of a sole; left and right foot differ a little.
            let hz = if n.is_multiple_of(2) { 82.0 } else { 94.0 };
            let x = (t_in * 400.0).min(1.0) * (0.16 * (-t_in / 0.05).exp() * (std::f32::consts::TAU * hz * t_in).sin() + 0.3 * (-t_in / 0.03).exp() * soft);
            let g = speakers(t / LAP, around);
            out.extend(g[..if around { 8 } else { 2 }].iter().map(|g| g * x));
            frame += 1;
        }
        true
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// There is one walk for the whole program: tests that start or stop it take turns.
    pub fn alone() -> std::sync::MutexGuard<'static, ()> {
        static ONE: Mutex<()> = Mutex::new(());
        crate::lock(&ONE)
    }

    /// Loudness of the left and right ear while it is `at` into a lap.
    fn ears(at: f32, around: bool) -> [f32; 2] {
        let g = speakers(at, around);
        let mut seed = 1u32;
        let sound: Vec<f32> = (0..9600).map(|_| { seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (seed >> 16) as f32 / 65_536.0 - 0.5 }).collect();
        let mut out = Vec::new();
        if around {
            crate::dsp::Surround::new(RATE as f32).process(&sound.iter().flat_map(|x| g.map(|g| g * x)).collect::<Vec<_>>(), &mut out);
        } else {
            out.extend(sound.iter().flat_map(|x| [g[0] * x, g[1] * x]));
        }
        [0, 1].map(|ear| out.iter().skip(ear).step_by(2).map(|x| x * x).sum::<f32>().sqrt())
    }

    #[test]
    fn the_sound_is_where_the_dot_is() {
        // The dot is drawn at `at` x 360 degrees, or at `side(at)` between the two speakers.
        for around in [true, false] {
            for i in 0..48 {
                let at = i as f32 / 48.0;
                let [l, r] = ears(at, around);
                let dot = if around { (at * std::f32::consts::TAU).sin() } else { side(at) };
                match dot {
                    d if d.abs() < 0.01 => assert!((l / r - 1.0).abs() < 0.02, "{around} {at}: in the middle, {l} {r}"),
                    d => assert_eq!(d > 0.0, r > l, "{around} {at}: {l} {r}"),
                }
            }
        }
        // Equally loud all the way, so that only the place changes.
        assert!((0..100).all(|i| [true, false].iter().all(|a| (speakers(i as f32 / 100.0, *a).iter().map(|g| g * g).sum::<f32>() - 1.0).abs() < 1e-4)));
        assert!(speakers(0.5, true)[4] > 0.7 && speakers(0.5, true)[5] > 0.7, "half a lap: behind you");
    }

    #[test]
    fn it_walks_while_it_is_asked_for() {
        let _one = alone();
        assert!(request(Some("game")), "starts");
        assert!(!request(Some("game")), "goes on");
        let mut make = steps(false);
        let mut out = Vec::new();
        assert!((0..120).all(|_| make(&mut out)));
        let peak = out.iter().fold(0f32, |p, x| p.max(x.abs()));
        assert!(out.len() == 120 * 960 && (0.1..0.5).contains(&peak), "{peak}");
        assert!(request(Some("media")) && channel().as_deref() == Some("media"));
        assert!(request(None) && channel().is_none());
        assert!(!make(&mut out), "over");
    }
}

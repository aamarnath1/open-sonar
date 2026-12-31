//! Short sounds that confirm a hotkey (instead of a notification each time).

use std::sync::OnceLock;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
use windows_core::PCWSTR;

#[derive(Clone, Copy)]
pub enum Cue {
    Muted,
    Unmuted,
    /// The output changed: played a moment later, so it is heard on the new device.
    Switched,
}

pub fn play(cue: Cue) {
    static SOUNDS: OnceLock<[Vec<u8>; 3]> = OnceLock::new();
    let sounds = SOUNDS.get_or_init(|| [wav(&[660.0, 440.0]), wav(&[440.0, 660.0]), wav(&[880.0])]);
    let sound = &sounds[cue as usize];
    std::thread::spawn(move || {
        if matches!(cue, Cue::Switched) {
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
        unsafe {
            let _ = PlaySoundW(PCWSTR(sound.as_ptr().cast()), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
        }
    });
}

/// A quiet 16-bit mono WAV: one 70 ms note per frequency, each fading in and out (no clicks).
fn wav(notes: &[f32]) -> Vec<u8> {
    const RATE: u32 = 48_000;
    const LEN: usize = RATE as usize * 70 / 1000;
    let data: Vec<u8> = notes
        .iter()
        .flat_map(|f| {
            (0..LEN).flat_map(move |i| {
                let fade = (std::f32::consts::PI * i as f32 / LEN as f32).sin();
                let v = (std::f32::consts::TAU * f * i as f32 / RATE as f32).sin() * fade * 0.15;
                ((v * i16::MAX as f32) as i16).to_le_bytes()
            })
        })
        .collect();
    let mut w = b"RIFF".to_vec();
    w.extend((36 + data.len() as u32).to_le_bytes());
    w.extend(b"WAVEfmt ");
    w.extend(16u32.to_le_bytes());
    w.extend([1, 0, 1, 0]); // PCM, mono
    w.extend(RATE.to_le_bytes());
    w.extend((RATE * 2).to_le_bytes());
    w.extend([2, 0, 16, 0]);
    w.extend(b"data");
    w.extend((data.len() as u32).to_le_bytes());
    w.extend(data);
    w
}

#[cfg(test)]
mod tests {
    #[test]
    fn wav_sizes_add_up() {
        let w = super::wav(&[440.0, 660.0]);
        assert_eq!(w.len(), 44 + 2 * 3360 * 2);
        assert_eq!(u32::from_le_bytes(w[4..8].try_into().unwrap()) as usize, w.len() - 8);
        assert_eq!(u32::from_le_bytes(w[40..44].try_into().unwrap()) as usize, w.len() - 44);
    }
}

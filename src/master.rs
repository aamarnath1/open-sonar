//! Master = the Windows volume of the default output, both ways: the keyboard's volume keys and
//! Windows' own slider move Master, and Master moves them. Windows applies it to that device;
//! `rest` is the matching volume for channels that play on other devices.

use crate::audio;
use crate::config::Channel;
use crate::engine::Cmd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::Sender;
use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl};
use windows::Win32::Media::Audio::{AUDIO_VOLUME_NOTIFICATION_DATA, IMMDeviceEnumerator};

/// Wakes the engine when the Windows volume changes (once until the engine has looked).
#[windows_core::implement(IAudioEndpointVolumeCallback)]
struct Events(Sender<Cmd>, Arc<AtomicBool>);

impl IAudioEndpointVolumeCallback_Impl for Events_Impl {
    fn OnNotify(&self, _: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows_core::Result<()> {
        if !self.1.swap(true, SeqCst) {
            let _ = self.0.send(Cmd::Wake);
        }
        Ok(())
    }
}

/// The default output Master is linked to.
pub struct Link {
    pub device: String,
    volume: IAudioEndpointVolume,
    events: IAudioEndpointVolumeCallback,
    pending: Arc<AtomicBool>,
    /// Master as last applied, and Windows' values right after that (it rounds them).
    app: (f32, bool),
    win: (f32, bool),
    /// `rest` = this x the device's gain: other devices follow each change by the same amount.
    base: f32,
}

impl Drop for Link {
    fn drop(&mut self) {
        let _ = unsafe { self.volume.UnregisterControlChangeNotify(&self.events) };
    }
}

impl Link {
    /// Link to `device`, keeping other devices as loud as they are now (`rest`).
    pub fn new(e: &IMMDeviceEnumerator, device: &str, rest: f32, tx: Sender<Cmd>) -> Option<Self> {
        let volume = audio::endpoint_volume(&audio::device(e, device)?).ok()?;
        let win = read(&volume)?;
        let pending = Arc::new(AtomicBool::new(false));
        let events: IAudioEndpointVolumeCallback = Events(tx, pending.clone()).into();
        unsafe { volume.RegisterControlChangeNotify(&events).ok()? };
        let base = base(rest, gain(&volume, win.0));
        Some(Self { device: device.into(), volume, events, pending, app: win, win, base })
    }

    /// Bring Master and Windows together: whichever changed since the last pass wins (Master if
    /// both did). Returns Master's values and `rest`.
    pub fn sync(&mut self, master: &Channel) -> Option<((f32, bool), f32)> {
        self.pending.store(false, SeqCst);
        let now = read(&self.volume)?;
        let want = (master.volume, master.muted);
        if want != self.app {
            unsafe {
                let _ = self.volume.SetMasterVolumeLevelScalar(want.0, std::ptr::null());
                let _ = self.volume.SetMute(want.1, std::ptr::null());
            }
            self.app = want;
            self.win = read(&self.volume)?;
        } else if now != self.win {
            (self.app, self.win) = (now, now);
        }
        Some((self.app, rest(self.base, gain(&self.volume, self.win.0))))
    }

    /// Master as Windows has it (a new link starts there: Windows remembers a volume per device).
    pub fn values(&self) -> (f32, bool) {
        self.app
    }
}

fn read(v: &IAudioEndpointVolume) -> Option<(f32, bool)> {
    unsafe { Some((v.GetMasterVolumeLevelScalar().ok()?, v.GetMute().ok()?.as_bool())) }
}

/// What the device's volume does to the sound (its slider is not linear), 0..1.
fn gain(v: &IAudioEndpointVolume, scalar: f32) -> f32 {
    if scalar <= 0.0 {
        return 0.0;
    }
    unsafe { v.GetMasterVolumeLevel() }.map_or(scalar, |db| 10f32.powf(db / 20.0)).min(1.0)
}

fn base(rest: f32, gain: f32) -> f32 {
    rest / gain.max(0.01)
}

fn rest(base: f32, gain: f32) -> f32 {
    (base * gain).min(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_devices_follow_changes_but_not_the_link_itself() {
        let b = base(0.8, 0.25);
        assert!((rest(b, 0.25) - 0.8).abs() < 1e-6, "linking changes nothing");
        assert!((rest(b, 0.125) - 0.4).abs() < 1e-6, "half as loud here: half as loud there");
        assert_eq!(rest(b, 1.0), 1.0, "never above full volume");
        assert!((rest(b, 0.25) - 0.8).abs() < 1e-6, "and back down to where it was");
        assert_eq!(rest(b, 0.0), 0.0);
        assert!(base(1.0, 0.0).is_finite());
    }
}

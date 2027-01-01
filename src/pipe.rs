//! Sound through a profile. Output channels: an app plays on a silent device (Steam Streaming
//! Speakers), we capture it with process loopback, run the channel's profile and a limiter, and
//! play it on the channel's real device (one pipe per app process; Windows mixes them).
//! Mic: we capture the real mic, run the mic profile and play it into VB-Cable's "CABLE Input",
//! which apps hear as the mic "CABLE Output".

use crate::dsp::{Drift, Eq, Limiter};
use crate::loopback::{self, RATE};
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::Threading::{AvSetMmThreadCharacteristicsW, CreateEventW, WaitForSingleObject};

/// Audio queued in the mic monitor's device: a low delay matters most there.
const MONITOR_QUEUED: u32 = RATE / 100; // 10 ms
/// Audio waiting plus audio queued in the device: the drift correction steers towards this.
pub const TARGET_TOTAL: usize = (RATE * 25 / 1000) as usize; // 25 ms
/// Audio to have before a sound starts to play.
const HEAD_START: usize = (RATE * 20 / 1000) as usize; // 20 ms
/// Audio waiting to be queued; past this, older audio is dropped (only if drift correction cannot
/// keep up, e.g. after a stall) so delay cannot build up.
const MAX_PENDING_FRAMES: usize = (RATE * 40 / 1000) as usize; // 40 ms
/// Peak of the processed mic (what apps on CABLE Output hear) since the last read, as f32 bits.
static MIC_OUT_PEAK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Gaps in running sound since open-sonar started: the device ran out of sound and got more right after.
/// An app that pauses or stops is not one.
static GAPS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub fn gaps() -> u32 {
    GAPS.load(Ordering::Relaxed)
}

/// Processed-mic peak since the last call (0 when the mic pipe is not running).
pub fn take_mic_out_peak() -> f32 {
    f32::from_bits(MIC_OUT_PEAK.swap(0, Ordering::Relaxed))
}

/// How often a running pipe logs its drops and underruns (when there were any).
const REPORT_EVERY: Duration = Duration::from_secs(300);

/// Where a pipe's sound comes from.
pub enum Source {
    /// Everything this process (and its children) plays.
    Process(u32),
    /// A capture device (a mic), by id.
    Device(String),
}

/// Extras for a pipe.
#[derive(Default)]
pub struct Options {
    /// Mic monitor: also play the processed sound on this device (None = Windows default), at
    /// this level (f32 bits, changeable while running).
    pub monitor: Option<(Option<String>, Arc<std::sync::atomic::AtomicU32>)>,
    /// Capture 7.1 and mix it to stereo for headphones (dsp::Surround) before the EQ.
    pub surround: bool,
}

/// Level of what each captured app plays right now (f32 bits), by pid: before EQ and volume.
static HEARD: Mutex<BTreeMap<u32, Arc<AtomicU32>>> = Mutex::new(BTreeMap::new());

pub fn heard(pid: u32) -> f32 {
    crate::lock(&HEARD).get(&pid).map_or(0.0, |h| f32::from_bits(h.load(Ordering::Relaxed)))
}

/// From one volume to another within a piece of stereo sound, so that it does not click.
fn fade(buf: &mut [f32], from: f32, to: f32) {
    if (from, to) == (1.0, 1.0) {
        return;
    }
    let frames = (buf.len() / 2) as f32;
    for (i, f) in buf.chunks_exact_mut(2).enumerate() {
        let g = from + (to - from) * (i + 1) as f32 / frames;
        f.iter_mut().for_each(|x| *x *= g);
    }
}

pub struct Pipe {
    stop: Arc<AtomicBool>,
    /// The process it captures, if any.
    pid: Option<u32>,
    /// Volume applied here (f32 bits): 1, except for apps that Windows' volume does not reach.
    volume: Arc<AtomicU32>,
    eq: Arc<Mutex<Option<Eq>>>,
    thread: Option<JoinHandle<()>>,
    /// Output device id (None = Windows default) and EQ identity, to spot changes.
    pub device: Option<String>,
    pub key: String,
    /// Monitor device, if the monitor is on (to spot changes).
    pub monitor: Option<Option<String>>,
    /// Captures 7.1 and mixes it for headphones.
    pub surround: bool,
}

impl Pipe {
    pub fn start_with(source: Source, device: Option<String>, eq: Eq, key: String, opts: Options) -> Pipe {
        let stop = Arc::new(AtomicBool::new(false));
        let slot = Arc::new(Mutex::new(Some(eq)));
        let (s, e, d) = (stop.clone(), slot.clone(), device.clone());
        let volume = Arc::new(AtomicU32::new(1f32.to_bits()));
        let pid = if let Source::Process(pid) = source { Some(pid) } else { None };
        let heard = Arc::new(AtomicU32::new(0));
        if let Some(pid) = pid {
            crate::lock(&HEARD).insert(pid, heard.clone());
        }
        let v = volume.clone();
        let (monitor, surround) = (opts.monitor.as_ref().map(|(dev, _)| dev.clone()), opts.surround);
        let thread = std::thread::Builder::new().name("eq sound".into()).spawn(move || {
            if let Err(err) = run(&source, d.as_deref(), &s, &e, &opts, &v, &heard) {
                if opts.surround || opts.monitor.is_some() {
                    log!("pipe ended: {err}");
                }
            }
        });
        Pipe { stop, pid, volume, eq: slot, thread: thread.ok(), device, key, monitor, surround }
    }

    pub fn set_volume(&self, volume: f32) {
        self.volume.store(volume.to_bits(), Ordering::Relaxed);
    }

    pub fn set_eq(&mut self, eq: Eq, key: String) {
        *crate::lock(&self.eq) = Some(eq);
        self.key = key;
    }

    /// False once the thread has ended (app closed, device gone, error).
    pub fn alive(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        if let Some(pid) = self.pid {
            crate::lock(&HEARD).remove(&pid);
        }
    }
}

fn render_client(device: Option<&str>) -> windows_core::Result<(IAudioClient, IAudioRenderClient, u32)> {
    unsafe {
        let e = crate::audio::enumerator()?;
        let dev = match device {
            Some(id) => crate::audio::device(&e, id).ok_or(windows::Win32::Foundation::E_FAIL)?,
            None => e.GetDefaultAudioEndpoint(eRender, eConsole)?,
        };
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let fmt = WAVEFORMATEX { wFormatTag: 3, nChannels: 2, nSamplesPerSec: RATE, nAvgBytesPerSec: RATE * 8, nBlockAlign: 8, wBitsPerSample: 32, cbSize: 0 };
        // 30 ms buffer.
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            300_000,
            0,
            &fmt,
            None,
        )?;
        let size = client.GetBufferSize()?;
        let render: IAudioRenderClient = client.GetService()?;
        Ok((client, render, size))
    }
}

/// Signalled by Windows when captured sound is ready.
struct Ready(windows::Win32::Foundation::HANDLE);

impl Drop for Ready {
    fn drop(&mut self) {
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.0) };
    }
}

fn device_capture(id: &str, ready: Option<windows::Win32::Foundation::HANDLE>) -> windows_core::Result<(IAudioClient, IAudioCaptureClient)> {
    unsafe {
        let e = crate::audio::enumerator()?;
        let dev = crate::audio::device(&e, id).ok_or(windows::Win32::Foundation::E_FAIL)?;
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let fmt = WAVEFORMATEX { wFormatTag: 3, nChannels: 2, nSamplesPerSec: RATE, nAvgBytesPerSec: RATE * 8, nBlockAlign: 8, wBitsPerSample: 32, cbSize: 0 };
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY | if ready.is_some() { AUDCLNT_STREAMFLAGS_EVENTCALLBACK } else { 0 },
            200_000,
            0,
            &fmt,
            None,
        )?;
        if let Some(ready) = ready {
            client.SetEventHandle(ready)?;
        }
        let capture: IAudioCaptureClient = client.GetService()?;
        Ok((client, capture))
    }
}

/// Windows meters a mic only while something records from it. While the mixer page asks for
/// levels, keep a capture stream open (and drained) on the mic channel's device (None = the
/// default mic); it closes 3 s after the last request. Nothing is routed or changed.
pub fn keep_mic_metered(id: Option<String>) {
    static WANT: Mutex<Option<(Option<String>, std::time::Instant)>> = Mutex::new(None);
    let mut w = crate::lock(&WANT);
    let start = w.is_none();
    *w = Some((id, std::time::Instant::now()));
    drop(w);
    if !start {
        return;
    }
    let _ = std::thread::Builder::new().name("mic meter".into()).spawn(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let mut open: Option<(Option<String>, IAudioClient, IAudioCaptureClient)> = None;
        let mut tried: Option<(Option<String>, std::time::Instant)> = None;
        loop {
            let want = {
                let mut w = crate::lock(&WANT);
                match &*w {
                    Some((id, t)) if t.elapsed() < Duration::from_secs(3) => id.clone(),
                    _ => {
                        *w = None;
                        return;
                    }
                }
            };
            let retry = tried.as_ref().is_none_or(|(id, t)| *id != want || t.elapsed() > Duration::from_secs(2));
            if open.as_ref().map(|o| &o.0) != Some(&want) && retry {
                open = None;
                tried = Some((want.clone(), std::time::Instant::now()));
                let id = want.clone().or_else(|| crate::audio::enumerator().ok().and_then(|e| crate::audio::default_id(&e, eCapture)));
                if let Some(Ok((client, cap))) = id.map(|id| device_capture(&id, None)) {
                    if client.Start().is_ok() {
                        open = Some((want, client, cap));
                    }
                }
            }
            if let Some((_, _, cap)) = &open {
                while cap.GetNextPacketSize().unwrap_or(0) > 0 {
                    let mut data = std::ptr::null_mut();
                    let (mut n, mut flags) = (0u32, 0u32);
                    if cap.GetBuffer(&mut data, &mut n, &mut flags, None, None).is_err() {
                        break;
                    }
                    let _ = cap.ReleaseBuffer(n);
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });
}

fn run(source: &Source, device: Option<&str>, stop: &AtomicBool, slot: &Mutex<Option<Eq>>, opts: &Options, volume: &AtomicU32, heard: &AtomicU32) -> windows_core::Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        // Audio thread priority: on a busy PC a normal thread wakes up too late and the sound breaks.
        let mut task = 0u32;
        if let Err(err) = AvSetMmThreadCharacteristicsW(windows_core::w!("Pro Audio"), &mut task) {
            log!("pipe: no audio priority: {err}");
        }
        let channels: usize = if opts.surround { 8 } else { 2 };
        let ready = Ready(CreateEventW(None, false, false, None)?);
        let (cap_client, capture) = match source {
            Source::Process(pid) => loopback::open_channels(*pid, channels as u16, Some(ready.0))?,
            Source::Device(id) => device_capture(id, Some(ready.0))?,
        };
        let mut surround = opts.surround.then(|| crate::dsp::Surround::new(RATE as f32));
        let mut wide: Vec<f32> = Vec::new();
        // Mic monitor: a second output, kept short (low delay), no drift correction needed.
        let monitor = match &opts.monitor {
            Some((dev, level)) => {
                let (c, r, size) = render_client(dev.as_deref())?;
                c.Start()?;
                Some((c, r, size, level.clone()))
            }
            None => None,
        };
        let mut mon_pending: VecDeque<f32> = VecDeque::new();
        let (out_client, render, size) = render_client(device)?;
        let mut eq = crate::lock(slot).take().unwrap_or_else(|| Eq::new(&[], 0.0, RATE as f32, 2));
        // The one before, until sound has faded from it to the new one.
        let mut leaving: Option<Eq> = None;
        let mut limiter = Limiter::new(RATE as f32, 2);
        let mut drift = Drift::new(TARGET_TOTAL);
        let label = match source {
            Source::Process(pid) => format!("pipe pid {pid}"),
            Source::Device(_) => "mic pipe".to_string(),
        };
        let (mut dropped, mut underruns, mut rendering) = (0usize, 0usize, false);
        let mut report = std::time::Instant::now();
        // Whether the last piece ended in sound: a gap in silence is none.
        let mut loud = false;
        let (mut gain, mut arrived) = (f32::from_bits(volume.load(Ordering::Relaxed)), std::time::Instant::now());
        let (mut dry, mut starting): (Option<std::time::Instant>, Option<std::time::Instant>) = (None, None);
        let mut pending: VecDeque<f32> = VecDeque::new();
        let mut buf: Vec<f32> = Vec::new();
        cap_client.Start()?;
        out_client.Start()?;
        let is_mic = matches!(source, Source::Device(_));
        while !stop.load(Ordering::Relaxed) {
            // Windows says when there is sound (every 10 ms): it goes on at once, and a silent app costs
            // nothing. The time limit is for stopping, and for what still waits to be played.
            WaitForSingleObject(ready.0, if pending.is_empty() && mon_pending.is_empty() { 100 } else { 10 });
            if let Some(new) = crate::lock(slot).take() {
                let old = std::mem::replace(&mut eq, new);
                leaving.get_or_insert(old);
            }
            while capture.GetNextPacketSize()? > 0 {
                let mut data = std::ptr::null_mut();
                let (mut frames, mut flags) = (0u32, 0u32);
                capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                buf.clear();
                let silent = flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
                if silent {
                    buf.resize(frames as usize * 2, 0.0);
                } else if let Some(s) = surround.as_mut() {
                    wide.clear();
                    wide.extend_from_slice(std::slice::from_raw_parts(data as *const f32, frames as usize * channels));
                    s.process(&wide, &mut buf);
                } else {
                    buf.extend_from_slice(std::slice::from_raw_parts(data as *const f32, frames as usize * 2));
                }
                capture.ReleaseBuffer(frames)?;
                // Silence stays silence: skip the EQ / noise suppression / limiter work for it
                // (an idle app in a pipe costs almost nothing).
                let level = if silent { 0.0 } else { buf.iter().fold(0f32, |p, x| p.max(x.abs())) };
                heard.store(level.to_bits(), Ordering::Relaxed);
                arrived = std::time::Instant::now();
                let now = f32::from_bits(volume.load(Ordering::Relaxed));
                if level > 0.0 {
                    fade(&mut buf, gain, now);
                    match leaving.take() {
                        Some(old) => eq.take_over(old, &mut buf),
                        None => eq.process(&mut buf),
                    }
                    limiter.process(&mut buf);
                }
                gain = now;
                if is_mic {
                    let peak = buf.iter().fold(0f32, |p, x| p.max(x.abs()));
                    // Non-negative floats order like their bit patterns.
                    MIC_OUT_PEAK.fetch_max(peak.to_bits(), Ordering::Relaxed);
                }
                if let Some((_, _, _, level)) = &monitor {
                    let g = f32::from_bits(level.load(Ordering::Relaxed));
                    mon_pending.extend(buf.iter().map(|x| x * g));
                }
                let queued = pending.len() / 2 + out_client.GetCurrentPadding()? as usize;
                drift.process(&buf, queued, &mut pending);
            }
            if arrived.elapsed().as_millis() > 100 {
                heard.store(0, Ordering::Relaxed); // nothing comes any more
            }
            let excess = pending.len().saturating_sub(MAX_PENDING_FRAMES * 2);
            if excess > 0 {
                dropped += excess / 2;
                pending.drain(..excess);
            }
            let padding = out_client.GetCurrentPadding()?;
            if rendering && padding == 0 {
                dry = Some(std::time::Instant::now());
                rendering = false; // count each gap once, not every pass until sound returns
            }
            if report.elapsed() >= REPORT_EVERY {
                if dropped > 0 || underruns > 0 {
                    log!("{label}: dropped {dropped} frames, ran dry {underruns} times in {} s", REPORT_EVERY.as_secs());
                }
                (dropped, underruns, report) = (0, 0, std::time::Instant::now());
            }
            // A sound starts with a little in hand: with only the first 10 ms the device would run dry before
            // the next arrive. One that is over sooner does not wait longer than that.
            if rendering || pending.is_empty() {
                starting = None;
            } else if (pending.len() / 2) < HEAD_START && starting.get_or_insert_with(std::time::Instant::now).elapsed().as_millis() < 30 {
                continue;
            }
            // All of it to the device at once: what waits here does not help when this thread wakes up late. The
            // delay stays the same, `drift` steers the sum of both.
            let free = size.saturating_sub(padding);
            let n = free.min((pending.len() / 2) as u32);
            if n > 0 {
                let audible = |x: &f32| x.abs() > 1e-5;
                let was = std::mem::replace(&mut loud, pending.range(..n as usize * 2).rev().take(480).any(audible));
                let goes_on = pending.range(..n as usize * 2).take(480).any(audible);
                let out = render.GetBuffer(n)? as *mut f32;
                for (i, s) in pending.drain(..n as usize * 2).enumerate() {
                    *out.add(i) = s;
                }
                render.ReleaseBuffer(n, 0)?;
                rendering = true;
                if dry.take().is_some_and(|t| t.elapsed().as_millis() < 100) && was && goes_on {
                    underruns += 1;
                    GAPS.fetch_add(1, Ordering::Relaxed);
                }
            }
            if let Some((client, render, size, _)) = &monitor {
                let excess = mon_pending.len().saturating_sub(MAX_PENDING_FRAMES / 2 * 2);
                mon_pending.drain(..excess);
                let free = (*size).min(MONITOR_QUEUED).saturating_sub(client.GetCurrentPadding()?);
                let n = free.min((mon_pending.len() / 2) as u32);
                if n > 0 {
                    let out = render.GetBuffer(n)? as *mut f32;
                    for (i, s) in mon_pending.drain(..n as usize * 2).enumerate() {
                        *out.add(i) = s;
                    }
                    render.ReleaseBuffer(n, 0)?;
                }
            }
        }
        let _ = cap_client.Stop();
        let _ = out_client.Stop();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn volume_changes_without_a_jump() {
        let mut b = vec![1.0; 960];
        super::fade(&mut b, 1.0, 0.0);
        assert!(b[0] > 0.99 && b[959] == 0.0 && b.windows(3).all(|w| w[0] - w[2] < 0.003));
        let mut b = vec![0.5; 960];
        super::fade(&mut b, 0.2, 0.2);
        assert!(b.iter().all(|x| (x - 0.1).abs() < 1e-6));
    }
}

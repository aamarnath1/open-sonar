//! Sound through a profile. Output channels: an app plays on a silent device (Steam Streaming
//! Speakers), we capture it with process loopback, run the channel's profile and a limiter, and
//! play it on the channel's real device (one pipe per app process; Windows mixes them).
//! Mic: we capture the real mic, run the mic profile and play it into VB-Cable's "CABLE Input",
//! which apps hear as the mic "CABLE Output".

use dsp::{Drift, Eq, Limiter};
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
/// Silence before a device is stopped.
const REST_AFTER: Duration = Duration::from_secs(60);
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
    /// Sound that open-sonar makes itself, 10 ms at a time: this fills the buffer (stereo, or 7.1 with
    /// `Options::surround`). False = it is over.
    Made(Box<dyn FnMut(&mut Vec<f32>) -> bool + Send>),
}

/// One of several devices a pipe plays on at the same time.
#[derive(Clone, Debug, PartialEq)]
pub struct Out {
    pub device: String,
    pub gain: f32,
    /// Frames later than it would be.
    pub delay: usize,
}

/// How a device of several has done since somebody last looked (for `open-sonar-cli two-outputs`).
#[derive(Clone, Debug)]
pub struct Stats {
    pub gaps: u32,
    /// Times it was opened.
    pub opened: u32,
    /// Least and most sound in hand, in frames, without the delay.
    pub low: usize,
    pub high: usize,
}

impl Default for Stats {
    fn default() -> Self {
        Stats { gaps: 0, opened: 0, low: usize::MAX, high: 0 }
    }
}

/// Extras for a pipe.
#[derive(Default)]
pub struct Options {
    /// Mic monitor: also play the processed sound on this device (None = Windows default), at
    /// this level (f32 bits, changeable while running).
    pub monitor: Option<(Option<String>, Arc<std::sync::atomic::AtomicU32>)>,
    /// Capture 7.1 and mix it to stereo for headphones (dsp::Surround) before the EQ.
    pub surround: bool,
    /// Play on all of these instead of the one device. They may change while it runs, and one that is missing or
    /// fails does not hold up the others.
    pub outs: Option<Vec<Out>>,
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
    level: Arc<Level>,
    eq: Arc<Mutex<Option<Eq>>>,
    thread: Option<JoinHandle<()>>,
    /// Output device id (None = Windows default) and EQ identity, to spot changes.
    pub device: Option<String>,
    pub key: String,
    /// Monitor device, if the monitor is on (to spot changes).
    pub monitor: Option<Option<String>>,
    /// Captures 7.1 and mixes it for headphones.
    pub surround: bool,
    /// Plays on several devices (see `Options::outs`).
    outs: Option<Arc<Several>>,
}

/// The volume that captured sound has already, for night mode (see `Eq::comes_at`).
struct Level {
    volume: AtomicU32,
    /// Ducking comes on top, which changes faster than the engine looks.
    ducks: AtomicBool,
}

#[derive(Default)]
struct Several {
    outs: Mutex<Vec<Out>>,
    stats: Mutex<BTreeMap<String, Stats>>,
}

impl Pipe {
    pub fn start_with(source: Source, device: Option<String>, eq: Eq, key: String, mut opts: Options) -> Pipe {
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
        let level = Arc::new(Level { volume: AtomicU32::new(1f32.to_bits()), ducks: AtomicBool::new(false) });
        let l = level.clone();
        let outs = opts.outs.take().map(|o| Arc::new(Several { outs: Mutex::new(o), ..Default::default() }));
        let several = outs.clone();
        let (monitor, surround) = (opts.monitor.as_ref().map(|(dev, _)| dev.clone()), opts.surround);
        let thread = std::thread::Builder::new().name("eq sound".into()).spawn(move || {
            if let Err(err) = run(source, d.as_deref(), &s, &e, &opts, &v, &l, &heard, several.as_deref()) {
                if opts.surround || opts.monitor.is_some() || several.is_some() {
                    log!("pipe ended: {err}");
                }
            }
        });
        Pipe { stop, pid, volume, level, eq: slot, thread: thread.ok(), device, key, monitor, surround, outs }
    }

    pub fn set_volume(&self, volume: f32) {
        self.volume.store(volume.to_bits(), Ordering::Relaxed);
    }

    pub fn comes_at(&self, volume: f32, ducks: bool) {
        self.level.volume.store(volume.to_bits(), Ordering::Relaxed);
        self.level.ducks.store(ducks, Ordering::Relaxed);
    }

    pub fn set_eq(&mut self, eq: Eq, key: String) {
        *crate::lock(&self.eq) = Some(eq);
        self.key = key;
    }

    /// Whether it can play on several devices at once.
    pub fn several(&self) -> bool {
        self.outs.is_some()
    }

    /// The devices to play on from now on. Those that stay play on without a break.
    pub fn play_on(&self, outs: Vec<Out>) {
        if let Some(o) = &self.outs {
            *crate::lock(&o.outs) = outs;
        }
    }

    /// What the first of several devices turns the sound down by. None = it plays on one.
    pub fn first_gain(&self) -> Option<f32> {
        crate::lock(&self.outs.as_ref()?.outs).first().map(|o| o.gain)
    }

    /// How each of several devices has done since the last call.
    pub fn take_stats(&self) -> BTreeMap<String, Stats> {
        self.outs.as_ref().map(|o| std::mem::take(&mut *crate::lock(&o.stats))).unwrap_or_default()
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

/// A timer that signals every 10 ms, exact to less than one.
fn every_10_ms() -> windows_core::Result<windows::Win32::Foundation::HANDLE> {
    use windows::Win32::System::Threading::{CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, SetWaitableTimer, TIMER_ALL_ACCESS};
    unsafe {
        let timer = CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0)?;
        SetWaitableTimer(timer, &-100_000, 10, None, None, false)?;
        Ok(timer)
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

/// Sound on its way to one device.
struct Queue {
    pending: VecDeque<f32>,
    drift: Drift,
    /// Only for one of several devices: its volume at the end of the last piece, how much later than it would
    /// be it plays, and how much of what comes next is left out because that has become less.
    gain: f32,
    delay: usize,
    skip: usize,
}

impl Queue {
    fn new() -> Queue {
        Queue { pending: VecDeque::new(), drift: Drift::new(TARGET_TOTAL), gain: 1.0, delay: 0, skip: 0 }
    }

    /// The device plays all there is at once. `in_device`: frames it has already.
    fn push(&mut self, buf: &[f32], in_device: usize) {
        let queued = self.pending.len() / 2 + in_device;
        self.drift.process(buf, queued, &mut self.pending);
    }

    /// The same with a volume and a delay. `idle`: the device has run out of sound, or never had any.
    fn push_to(&mut self, buf: &[f32], in_device: usize, idle: bool, gain: f32, delay: usize) {
        if idle && self.pending.is_empty() {
            (self.delay, self.skip) = (delay, 0);
            self.pending.resize(delay * 2, 0.0);
        }
        // After a short pause, less than the delay is left: wait for the rest of it again.
        let have = self.pending.len() / 2 + in_device;
        if self.skip == 0 && have + RATE as usize / 50 < self.delay {
            self.pending.extend(std::iter::repeat_n(0.0, (self.delay - have) * 2));
        }
        let left_out = self.skip.min(buf.len() / 2);
        self.skip -= left_out;
        let mut buf = buf[left_out * 2..].to_vec();
        // Another delay: fade out, leave something out or wait, and fade in again. So moving the slider does not click.
        let change = delay != self.delay;
        let to = if change { 0.0 } else { gain };
        if !buf.is_empty() {
            fade(&mut buf, self.gain, to);
            self.gain = to;
            let queued = (self.pending.len() / 2 + in_device).saturating_sub(self.delay + self.skip);
            self.drift.process(&buf, queued, &mut self.pending);
        }
        if change && self.gain == 0.0 {
            if delay > self.delay {
                let wait = delay - self.delay;
                let spared = wait.min(self.skip);
                self.skip -= spared;
                self.pending.extend(std::iter::repeat_n(0.0, (wait - spared) * 2));
            } else {
                self.skip += self.delay - delay;
            }
            self.delay = delay;
        }
    }

    /// More than this waiting means that the drift correction cannot keep up: drop the oldest.
    fn drop_excess(&mut self) -> usize {
        let excess = self.pending.len().saturating_sub((MAX_PENDING_FRAMES + self.delay + self.skip) * 2);
        self.pending.drain(..excess);
        excess / 2
    }
}

/// An open device and the sound for it.
struct Output {
    client: IAudioClient,
    render: IAudioRenderClient,
    size: u32,
    queue: Queue,
    rendering: bool,
    /// Whether the last piece ended in sound: a gap in silence is none.
    loud: bool,
    dry: Option<std::time::Instant>,
    starting: Option<std::time::Instant>,
    /// It may rest in silence: while a device plays, Windows does not let the PC sleep.
    rests: bool,
    resting: bool,
    heard_at: std::time::Instant,
    dropped: usize,
    underruns: usize,
}

// Core Audio objects may be used from any thread of the multithreaded apartment, which all pipes are in.
unsafe impl Send for Output {}

impl Output {
    fn open(device: Option<&str>) -> windows_core::Result<Output> {
        let (client, render, size) = render_client(device)?;
        Ok(Output { client, render, size, queue: Queue::new(), rendering: false, loud: false, dry: None, starting: None, rests: true, resting: false, heard_at: std::time::Instant::now(), dropped: 0, underruns: 0 })
    }

    fn in_device(&self) -> windows_core::Result<usize> {
        Ok(unsafe { self.client.GetCurrentPadding()? } as usize)
    }

    /// Give the device what it has room for. False while a sound that starts still waits for a little more.
    fn play(&mut self) -> windows_core::Result<bool> {
        self.dropped += self.queue.drop_excess();
        let pending = &mut self.queue.pending;
        let padding = unsafe { self.client.GetCurrentPadding()? };
        let audible = |x: &f32| x.abs() > 1e-5;
        if self.rests && (self.resting || self.heard_at.elapsed() >= REST_AFTER) {
            let sound = pending.iter().any(audible);
            unsafe {
                if sound && self.resting {
                    self.client.Start()?;
                } else if !sound && !self.resting {
                    self.client.Stop()?;
                    self.client.Reset()?;
                }
            }
            self.resting = !sound;
            if self.resting {
                pending.clear();
                self.rendering = false;
                return Ok(true);
            }
            self.heard_at = std::time::Instant::now();
        }
        if self.rendering && padding == 0 {
            self.dry = Some(std::time::Instant::now());
            self.rendering = false; // count each gap once, not every pass until sound returns
        }
        // A sound starts with a little in hand: with only the first 10 ms the device would run dry before
        // the next arrive. One that is over sooner does not wait longer than that.
        if self.rendering || pending.is_empty() {
            self.starting = None;
        } else if (pending.len() / 2) < HEAD_START + self.queue.delay && self.starting.get_or_insert_with(std::time::Instant::now).elapsed().as_millis() < 30 {
            return Ok(false);
        }
        // All of it to the device at once: what waits here does not help when this thread wakes up late. The
        // delay stays the same, `drift` steers the sum of both.
        let free = self.size.saturating_sub(padding);
        let n = free.min((pending.len() / 2) as u32);
        if n > 0 {
            let was = std::mem::replace(&mut self.loud, pending.range(..n as usize * 2).rev().take(480).any(audible));
            let goes_on = pending.range(..n as usize * 2).take(480).any(audible);
            if self.loud || goes_on {
                self.heard_at = std::time::Instant::now();
            }
            unsafe {
                let out = self.render.GetBuffer(n)? as *mut f32;
                for (i, s) in pending.drain(..n as usize * 2).enumerate() {
                    *out.add(i) = s;
                }
                self.render.ReleaseBuffer(n, 0)?;
            }
            self.rendering = true;
            if self.dry.take().is_some_and(|t| t.elapsed().as_millis() < 100) && was && goes_on {
                self.underruns += 1;
                GAPS.fetch_add(1, Ordering::Relaxed);
            }
        }
        Ok(true)
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        let _ = unsafe { self.client.Stop() };
    }
}

/// A device of several. Opening and closing one takes a while, so other threads do it: the rest play on.
struct Slot {
    device: String,
    out: Option<Output>,
    opening: Option<JoinHandle<windows_core::Result<Output>>>,
    tried: Option<std::time::Instant>,
    failed: bool,
}

impl Slot {
    fn look(&mut self, stats: &Mutex<BTreeMap<String, Stats>>) {
        if self.opening.as_ref().is_some_and(|o| o.is_finished()) {
            match self.opening.take().unwrap().join() {
                Ok(Ok(out)) => {
                    crate::lock(stats).entry(self.device.clone()).or_default().opened += 1;
                    self.out = Some(out);
                    self.failed = false;
                }
                // It is tried again and again, for example while another program has the device to itself.
                Ok(Err(err)) if !std::mem::replace(&mut self.failed, true) => log!("pipe: could not open one of two outputs, trying on: {err}"),
                Ok(Err(_)) => {}
                Err(_) => {}
            }
        }
        if self.out.is_none() && self.opening.is_none() && self.tried.is_none_or(|t| t.elapsed().as_secs() >= 2) {
            self.tried = Some(std::time::Instant::now());
            let device = self.device.clone();
            self.opening = std::thread::Builder::new().name("open output".into()).spawn(move || {
                let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                let out = Output::open(Some(&device))?;
                unsafe { out.client.Start()? };
                Ok(out)
            }).ok();
        }
    }

    fn close(&mut self) {
        if let Some(out) = self.out.take() {
            let _ = std::thread::Builder::new().name("close output".into()).spawn(move || drop(out));
        }
    }

    fn play(&mut self, stats: &Mutex<BTreeMap<String, Stats>>) {
        let Some(out) = &mut self.out else { return };
        let before = out.underruns;
        if let Err(err) = out.play() {
            log!("pipe: one of two outputs is gone: {err}");
            self.close();
            self.tried = Some(std::time::Instant::now());
        } else if out.underruns > before {
            crate::lock(stats).entry(self.device.clone()).or_default().gaps += 1;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run(source: Source, device: Option<&str>, stop: &AtomicBool, slot: &Mutex<Option<Eq>>, opts: &Options, volume: &AtomicU32, outside: &Level, heard: &AtomicU32, several: Option<&Several>) -> windows_core::Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        // Audio thread priority: on a busy PC a normal thread wakes up too late and the sound breaks.
        let mut task = 0u32;
        if let Err(err) = AvSetMmThreadCharacteristicsW(windows_core::w!("Pro Audio"), &mut task) {
            log!("pipe: no audio priority: {err}");
        }
        let channels: usize = if opts.surround { 8 } else { 2 };
        let ready = Ready(match source {
            Source::Made(_) => every_10_ms()?,
            _ => CreateEventW(None, false, false, None)?,
        });
        let is_mic = matches!(source, Source::Device(_));
        let label = match &source {
            Source::Process(pid) => format!("pipe pid {pid}"),
            Source::Device(_) => "mic pipe".to_string(),
            Source::Made(_) => "own sound".to_string(),
        };
        let (capture, mut make) = match source {
            Source::Process(pid) => (Some(loopback::open_channels(pid, channels as u16, Some(ready.0))?), None),
            Source::Device(id) => (Some(device_capture(&id, Some(ready.0))?), None),
            Source::Made(make) => (None, Some(make)),
        };
        let mut surround = opts.surround.then(|| dsp::Surround::new(RATE as f32));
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
        let mut single = match several {
            // The mic goes on: an app listens to it all the time.
            None => {
                let mut out = Output::open(device)?;
                out.rests = !is_mic;
                Some(out)
            }
            Some(_) => None,
        };
        let mut slots: Vec<Slot> = Vec::new();
        let mut eq = crate::lock(slot).take().unwrap_or_else(|| Eq::new(&[], 0.0, RATE as f32, 2));
        // The one before, until sound has faded from it to the new one.
        let mut leaving: Option<Eq> = None;
        let mut limiter = Limiter::new(RATE as f32, 2);
        let mut report = std::time::Instant::now();
        let (mut gain, mut arrived) = (f32::from_bits(volume.load(Ordering::Relaxed)), std::time::Instant::now());
        let mut buf: Vec<f32> = Vec::new();
        if let Some((client, _)) = &capture {
            client.Start()?;
        }
        if let Some(out) = &single {
            out.client.Start()?;
        }
        let (started, mut made) = (std::time::Instant::now(), 0u64);
        while !stop.load(Ordering::Relaxed) {
            // Windows says when there is sound (every 10 ms): it goes on at once, and a silent app costs
            // nothing. The time limit is for stopping, and for what still waits to be played.
            let waiting = single.iter().chain(slots.iter().filter_map(|s| s.out.as_ref())).any(|o| !o.queue.pending.is_empty());
            WaitForSingleObject(ready.0, if !waiting && mon_pending.is_empty() { 100 } else { 10 });
            let outs = several.map(|s| crate::lock(&s.outs).clone()).unwrap_or_default();
            if let Some(s) = several {
                slots.iter_mut().filter(|s| !outs.iter().any(|o| o.device == s.device)).for_each(Slot::close);
                slots.retain(|s| outs.iter().any(|o| o.device == s.device));
                for o in &outs {
                    if !slots.iter().any(|s| s.device == o.device) {
                        slots.push(Slot { device: o.device.clone(), out: None, opening: None, tried: None, failed: false });
                    }
                }
                slots.iter_mut().for_each(|slot| slot.look(&s.stats));
            }
            if let Some(new) = crate::lock(slot).take() {
                let old = std::mem::replace(&mut eq, new);
                leaving.get_or_insert(old);
            }
            loop {
                buf.clear();
                let mut silent = false;
                if let Some((_, capture)) = &capture {
                    if capture.GetNextPacketSize()? == 0 {
                        break;
                    }
                    let mut data = std::ptr::null_mut();
                    let (mut frames, mut flags) = (0u32, 0u32);
                    capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                    silent = flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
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
                } else if let Some(make) = &mut make {
                    if started.elapsed().as_micros() as u64 * RATE as u64 / 1_000_000 < made + 480 {
                        break;
                    }
                    made += 480;
                    wide.clear();
                    if !make(&mut wide) {
                        return Ok(());
                    }
                    match surround.as_mut() {
                        Some(s) => s.process(&wide, &mut buf),
                        None => buf.extend_from_slice(&wide),
                    }
                }
                // Silence stays silence: skip the EQ / noise suppression / limiter work for it
                // (an idle app in a pipe costs almost nothing).
                let level = if silent { 0.0 } else { buf.iter().fold(0f32, |p, x| p.max(x.abs())) };
                heard.store(level.to_bits(), Ordering::Relaxed);
                arrived = std::time::Instant::now();
                let now = f32::from_bits(volume.load(Ordering::Relaxed));
                if level > 0.0 {
                    fade(&mut buf, gain, now);
                    eq.comes_at(f32::from_bits(outside.volume.load(Ordering::Relaxed)) * if outside.ducks.load(Ordering::Relaxed) { crate::duck::gain() } else { 1.0 });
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
                if let Some(out) = &mut single {
                    let queued = out.in_device()?;
                    out.queue.push(&buf, queued);
                }
                for s in &mut slots {
                    let (Some(out), Some(o)) = (&mut s.out, outs.iter().find(|o| o.device == s.device)) else { continue };
                    let Ok(queued) = out.in_device() else { continue }; // `play` sees it too
                    out.queue.push_to(&buf, queued, !out.rendering, o.gain, o.delay);
                    if let (Some(several), true) = (several, out.rendering) {
                        let hand = (out.queue.pending.len() / 2 + queued).saturating_sub(out.queue.delay + out.queue.skip);
                        let mut stats = crate::lock(&several.stats);
                        let st = stats.entry(s.device.clone()).or_default();
                        (st.low, st.high) = (st.low.min(hand), st.high.max(hand));
                    }
                }
            }
            if arrived.elapsed().as_millis() > 100 {
                heard.store(0, Ordering::Relaxed); // nothing comes any more
            }
            if report.elapsed() >= REPORT_EVERY {
                for out in single.iter_mut().chain(slots.iter_mut().filter_map(|s| s.out.as_mut())) {
                    let (dropped, underruns) = (std::mem::take(&mut out.dropped), std::mem::take(&mut out.underruns));
                    if dropped > 0 || underruns > 0 {
                        log!("{label}: dropped {dropped} frames, ran dry {underruns} times in {} s", REPORT_EVERY.as_secs());
                    }
                }
                report = std::time::Instant::now();
            }
            if let Some(s) = several {
                slots.iter_mut().for_each(|slot| slot.play(&s.stats));
            }
            if let Some(out) = &mut single {
                if !out.play()? {
                    continue;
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
        if let Some((client, _)) = &capture {
            let _ = client.Stop();
        }
        Ok(())
    }
}

#[cfg(test)]
pub mod tests {
    #[test]
    fn volume_changes_without_a_jump() {
        let mut b = vec![1.0; 960];
        super::fade(&mut b, 1.0, 0.0);
        assert!(b[0] > 0.99 && b[959] == 0.0 && b.windows(3).all(|w| w[0] - w[2] < 0.003));
        let mut b = vec![0.5; 960];
        super::fade(&mut b, 0.2, 0.2);
        assert!(b.iter().all(|x| (x - 0.1).abs() < 1e-6));
    }

    use super::{Queue, RATE, TARGET_TOTAL};

    /// A device that plays what it has at its own clock, and the queue for it.
    struct Device {
        queue: Queue,
        has: std::collections::VecDeque<f32>,
        hz: f64,
        owed: f64,
        playing: bool,
        played: Vec<f32>,
        dry: usize,
    }

    impl Device {
        fn new(hz: f64) -> Device {
            Device { queue: Queue::new(), has: Default::default(), hz, owed: 0.0, playing: false, played: Vec::new(), dry: 0 }
        }

        /// A millisecond. Like `Output::play`, with a buffer of 30 ms.
        fn tick(&mut self, packet: Option<&[f32]>, gain: f32, delay: usize) {
            if let Some(p) = packet {
                self.queue.push_to(p, self.has.len(), !self.playing, gain, delay);
            }
            self.queue.drop_excess();
            if self.playing || self.queue.pending.len() / 2 >= super::HEAD_START + self.queue.delay {
                let n = (1440 - self.has.len()).min(self.queue.pending.len() / 2);
                self.has.extend(self.queue.pending.drain(..n * 2).step_by(2));
                self.playing = true;
            }
            self.owed += self.hz / 1000.0;
            while self.owed >= 1.0 {
                self.owed -= 1.0;
                match self.has.pop_front() {
                    Some(x) => self.played.push(x),
                    None if self.playing => self.dry += 1,
                    None => self.played.push(0.0), // not started yet
                }
            }
        }
    }

    /// A slow saw: its value says which moment of the sound is heard. One period is 2 s.
    fn saw(frame: usize) -> f32 {
        0.25 + (frame % 96_000) as f32 / 192_000.0
    }

    fn saw_ms(x: f32) -> f32 {
        (x - 0.25) * 4000.0
    }

    /// 10 minutes of two devices whose clocks are further apart than any real pair (M4 in the plan).
    #[test]
    fn two_devices_stay_together_for_as_long_as_they_play() {
        let delay = (RATE / 5) as usize; // 200 ms
        let (mut a, mut b) = (Device::new(48_000.0 * 1.0003), Device::new(48_000.0 * 0.9997));
        let (mut apart, mut hand) = ([f32::MAX, f32::MIN], [usize::MAX, 0]);
        for ms in 0..600_000usize {
            let packet: Option<Vec<f32>> = ms.is_multiple_of(10).then(|| (0..480).flat_map(|i| [saw(ms * 48 + i); 2]).collect());
            a.tick(packet.as_deref(), 1.0, 0);
            b.tick(packet.as_deref(), 1.0, delay);
            if ms > 5000 && ms % 10 == 5 {
                let (x, y) = (a.played[a.played.len() - 1], b.played[b.played.len() - 1]);
                let d = (saw_ms(x) - saw_ms(y)).rem_euclid(2000.0);
                apart = [apart[0].min(d), apart[1].max(d)];
                let h = b.queue.pending.len() / 2 + b.has.len() - delay;
                hand = [hand[0].min(h), hand[1].max(h)];
            }
            a.played.drain(..a.played.len().saturating_sub(9600));
            b.played.drain(..b.played.len().saturating_sub(9600));
        }
        assert_eq!((a.dry, b.dry), (0, 0), "gaps");
        assert!(apart[0] > 190.0 && apart[1] < 210.0, "200 ms apart, it was {apart:?}");
        assert!(hand[0] > 0 && hand[1] < TARGET_TOTAL * 2, "{hand:?} frames in hand");
    }

    #[test]
    fn the_delay_moves_without_a_click_and_lands_where_it_should() {
        let mut d = Device::new(48_000.0);
        let tone = |f: usize| 0.5 * (f as f32 * 0.03).sin();
        let steps = [(0, 0), (1000, 100), (2000, 500), (3000, 480), (3090, 300), (3180, 120), (4500, 0)];
        for ms in 0..6000usize {
            let delay = steps.iter().rev().find(|s| s.0 <= ms).unwrap().1 * 48;
            let packet: Option<Vec<f32>> = ms.is_multiple_of(10).then(|| (0..480).flat_map(|i| [tone(ms * 48 + i); 2]).collect());
            d.tick(packet.as_deref(), 1.0, delay);
            assert!(d.queue.pending.len() / 2 + d.has.len() < 48 * 560, "{ms}");
        }
        assert_eq!(d.dry, 0);
        let jump = d.played.windows(2).fold(0f32, |m, w| m.max((w[1] - w[0]).abs()));
        assert!(jump < 0.017, "{jump}"); // the tone itself moves by 0.015
        // And the sound is as late as asked, as the saw tells.
        let mut d = Device::new(48_000.0);
        for ms in 0..8000usize {
            let delay = if ms < 2000 { 0 } else if ms < 5000 { 24_000 } else { 9600 };
            let packet: Option<Vec<f32>> = ms.is_multiple_of(10).then(|| (0..480).flat_map(|i| [saw(ms * 48 + i); 2]).collect());
            d.tick(packet.as_deref(), 1.0, delay);
            let late = |d: &Device| ((ms * 48) as f32 / 48.0 - saw_ms(d.played[d.played.len() - 1])).rem_euclid(2000.0);
            for (at, want) in [(1900, 0.0), (4900, 500.0), (7900, 200.0)] {
                assert!(ms != at || (late(&d) - want - 20.0).abs() < 12.0, "{at}: {} instead of {want}", late(&d));
            }
        }
    }

    /// What this process plays, captured for a while: level of the left and right side at `hz`.
    pub fn listen(ms: u64, hz: &[f32]) -> Vec<[f32; 2]> {
        let (client, capture) = crate::loopback::open(std::process::id()).unwrap();
        let mut all: Vec<f32> = Vec::new();
        unsafe {
            client.Start().unwrap();
            let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
            while std::time::Instant::now() < end {
                std::thread::sleep(std::time::Duration::from_millis(5));
                while capture.GetNextPacketSize().unwrap() > 0 {
                    let mut data = std::ptr::null_mut();
                    let (mut n, mut flags) = (0u32, 0u32);
                    capture.GetBuffer(&mut data, &mut n, &mut flags, None, None).unwrap();
                    all.extend_from_slice(std::slice::from_raw_parts(data as *const f32, n as usize * 2));
                    capture.ReleaseBuffer(n).unwrap();
                }
            }
            client.Stop().unwrap();
        }
        let level = |hz: f32, side: usize| {
            // In pieces of 10 ms: the drift correction moves the pitch a little, which would add up over a second.
            let pieces = all.chunks_exact(960).map(|piece| {
                let (mut re, mut im) = (0f64, 0f64);
                for (i, x) in piece.iter().skip(side).step_by(2).enumerate() {
                    let w = std::f64::consts::TAU * hz as f64 * i as f64 / RATE as f64;
                    (re, im) = (re + *x as f64 * w.cos(), im + *x as f64 * w.sin());
                }
                (re * re + im * im).sqrt() / 240.0
            }).collect::<Vec<_>>();
            (pieces.iter().sum::<f64>() / pieces.len().max(1) as f64) as f32
        };
        hz.iter().map(|h| if *h == 0.0 { [0, 1].map(|s| (all.iter().skip(s).step_by(2).map(|x| x * x).sum::<f32>() / (all.len() / 2).max(1) as f32).sqrt()) } else { [level(*h, 0), level(*h, 1)] }).collect()
    }

    /// The silent device: nobody hears what these tests play there.
    fn sink() -> String {
        let _ = unsafe { super::CoInitializeEx(None, super::COINIT_MULTITHREADED) };
        let e = crate::audio::enumerator().unwrap();
        crate::audio::devices(&e, super::eRender).unwrap().into_iter().find(|d| d.name.contains(crate::engine::SINK_NAME)).unwrap().id
    }

    /// Not a test: what `two_apps_are_two_curves` starts as an app. TONE="side,hz,..." plays tones; CHILD starts one more.
    #[test]
    #[ignore]
    fn play_tones() {
        let Ok(spec) = std::env::var("TONE") else { return };
        let v: Vec<f32> = spec.split(',').map(|x| x.parse().unwrap()).collect();
        let _child = std::env::var("CHILD").ok().map(|c| std::process::Command::new(std::env::current_exe().unwrap()).args(["--ignored", "play_tones"]).env("TONE", c).env_remove("CHILD").stdout(std::process::Stdio::null()).spawn().unwrap());
        let mut frame = 0u64;
        let tones = Source::Made(Box::new(move |out| {
            for i in 0..480 {
                let x = v[1..].iter().map(|hz| 0.05 * (std::f64::consts::TAU * *hz as f64 * (frame + i) as f64 / RATE as f64).sin() as f32).sum::<f32>();
                out.extend(if v[0] == 0.0 { [x, 0.0] } else { [0.0, x] });
            }
            frame += 480;
            true
        }));
        let _pipe = Pipe::start_with(tones, Some(sink()), crate::profiles::flat(), String::new(), Options::default());
        std::thread::sleep(std::time::Duration::from_secs(12));
    }

    use super::{Options, Pipe, Source};
    use dsp::{Band, Eq, Filter};

    /// Two programs play 200 and 4000 Hz, one left and one right, each through a pipe with a curve of its own. The
    /// second is started by the first, as a game by its launcher.
    #[test]
    #[ignore]
    fn two_apps_are_two_curves() {
        let sink = sink();
        let exe = std::env::current_exe().unwrap();
        let quoted = format!("start /b \"\" \"{}\" --ignored play_tones", exe.display());
        use std::os::windows::process::CommandExt;
        // Through cmd, which ends at once: so they are not this process's own children.
        std::process::Command::new("cmd").raw_arg(format!("/c {quoted}")).env("TONE", "0,200,4000").env("CHILD", "1,200,4000").stdout(std::process::Stdio::null()).spawn().unwrap().wait().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let name = exe.file_name().unwrap().to_string_lossy().to_string();
        let parents = crate::audio::parents();
        let pids: Vec<u32> = crate::audio::process_pids(&name).into_iter().filter(|p| *p != std::process::id()).collect();
        let game = *pids.iter().find(|p| pids.contains(&parents[*p])).expect("the one that was started by the other");
        let eq = |low: f32, high: f32| Eq::new(&[Band { enabled: true, filter: Filter::LowShelf, frequency: 900.0, gain: low, q: 0.7071 }, Band { enabled: true, filter: Filter::HighShelf, frequency: 900.0, gain: high, q: 0.7071 }], 0.0, RATE as f32, 2);
        let pipe = |pid: u32, eq: Eq| Pipe::start_with(Source::Process(pid), Some(sink.clone()), eq, String::new(), Options::default());
        let wait = || std::thread::sleep(std::time::Duration::from_millis(400));
        let db = |x: f32| 20.0 * (x / 0.05).max(1e-5).log10();
        // What a curve does to a tone by itself.
        let alone = |mut eq: Eq, hz: f32| {
            let mut x: Vec<f32> = (0..48_000).flat_map(|i| [0.05 * (std::f32::consts::TAU * hz * i as f32 / RATE as f32).sin(); 2]).collect();
            eq.process(&mut x);
            db(x[48_000..].iter().fold(0f32, |p, v| p.max(v.abs())))
        };
        let launcher = parents[&game];
        let both = pipe(launcher, eq(0.0, 0.0));
        wait();
        let tree = listen(1000, &[200.0, 4000.0]);
        drop(both);
        let mut p = pipe(game, eq(-9.0, 6.0));
        wait();
        let one = listen(1000, &[200.0, 4000.0]);
        p.set_eq(eq(3.0, -12.0), "b".into());
        wait();
        let other = listen(1000, &[200.0, 4000.0]);
        let show = |v: &[[f32; 2]]| v.iter().map(|s| s.map(|x| (db(x) * 10.0).round() / 10.0)).collect::<Vec<_>>();
        println!("200 Hz and 4 kHz, [left = launcher, right = game], dB:\n launcher's capture {:?}\n game, curve 1 {:?}\n game, curve 2 {:?}", show(&tree), show(&one), show(&other));
        assert!(tree.iter().flatten().all(|x| db(*x).abs() < 1.0), "a launcher's capture has the game in it");
        for (heard, (low, high)) in [(&one, (-9.0, 6.0)), (&other, (3.0, -12.0))] {
            for (i, hz) in [200.0, 4000.0].into_iter().enumerate() {
                let want = alone(eq(low, high), hz);
                assert!((db(heard[i][1]) - want).abs() < 1.0, "{hz} Hz: {} instead of {want}", db(heard[i][1]));
                assert!(db(heard[i][0]) < -50.0, "nothing of the launcher");
            }
        }
    }

    /// The steps as they really leave this process: where the dot is, and with the volume of the moment.
    #[test]
    #[ignore]
    fn the_steps_are_heard_where_the_dot_is() {
        let _one = crate::walk::tests::alone();
        let sink = sink();
        crate::walk::request(Some("game"));
        let p = Pipe::start_with(Source::Made(crate::walk::steps(false)), Some(sink), crate::profiles::flat(), String::new(), Options::default());
        std::thread::sleep(std::time::Duration::from_millis(300));
        let mut worst = 0f32;
        for _ in 0..11 {
            let from = crate::walk::at();
            let [l, r] = listen(1100, &[0.0])[0];
            crate::walk::request(Some("game"));
            let heard = (r.atan2(l) / std::f32::consts::FRAC_PI_4) - 1.0; // -1 left, 1 right
            let dot = crate::walk::side(from + 0.55 / crate::walk::LAP);
            worst = worst.max((heard - dot).abs());
            println!("dot {dot:>5.2}, heard {heard:>5.2}");
        }
        assert!(worst < 0.25, "{worst}");
        let loud = listen(1100, &[0.0])[0];
        crate::walk::request(Some("game"));
        p.set_volume(0.25);
        std::thread::sleep(std::time::Duration::from_millis(150));
        let quiet = listen(1100, &[0.0])[0];
        crate::walk::request(Some("game"));
        p.set_volume(0.0);
        std::thread::sleep(std::time::Duration::from_millis(150));
        let muted = listen(600, &[0.0])[0];
        let all = |x: [f32; 2]| (x[0] * x[0] + x[1] * x[1]).sqrt();
        println!("volume 100, 25, 0: {} {} {}", all(loud), all(quiet), all(muted));
        assert!((all(quiet) / all(loud) - 0.25).abs() < 0.04 && all(muted) < 1e-5);
        std::thread::sleep(std::time::Duration::from_millis(2600));
        assert!(!p.alive(), "nobody asks any more: over");
    }

    /// Real devices, a hum far below hearing. OPEN_SONAR_TWO="name,name" says which two.
    #[test]
    #[ignore]
    fn one_device_going_away_does_not_interrupt_the_other() {
        use super::Out;
        let _ = unsafe { super::CoInitializeEx(None, super::COINIT_MULTITHREADED) };
        let two = std::env::var("OPEN_SONAR_TWO").unwrap();
        let e = crate::audio::enumerator().unwrap();
        let all = crate::audio::devices(&e, super::eRender).unwrap();
        let on = |name: &str| Out { device: all.iter().find(|d| d.name.contains(name)).unwrap().id.clone(), gain: 1.0, delay: 0 };
        let (a, b) = two.split_once(',').map(|(a, b)| (on(a), on(b))).unwrap();
        let gone = Out { device: "{0.0.0.00000000}.{00000000-0000-0000-0000-000000000000}".into(), ..a.clone() };
        let mut frame = 0u64;
        let hum = Source::Made(Box::new(move |out| {
            out.extend((0..480).flat_map(|i| [1e-4 * ((frame + i) as f64 * 0.02).sin() as f32; 2]));
            frame += 480;
            true
        }));
        let pipe = Pipe::start_with(hum, None, crate::profiles::flat(), String::new(), Options { outs: Some(vec![a.clone(), b.clone()]), ..Default::default() });
        let wait = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
        wait(3000);
        let before = pipe.take_stats();
        assert!(before[&a.device].high > 0 && before[&b.device].high > 0, "{before:?}");
        for _ in 0..4 {
            for outs in [vec![a.clone(), gone.clone()], vec![a.clone()], vec![a.clone(), b.clone()]] {
                pipe.play_on(outs);
                wait(1500);
            }
        }
        let s = pipe.take_stats();
        assert!(pipe.alive() && pipe.several());
        assert_eq!((s[&a.device].gaps, s[&a.device].opened, s[&b.device].opened), (0, 0, 4), "{s:?}");
        assert!(s[&a.device].low > 0, "{s:?}");
    }

    #[test]
    fn each_device_has_its_own_volume_and_a_pause_starts_over() {
        let mut d = Device::new(48_000.0);
        let one = vec![1.0; 960];
        (0..500).for_each(|ms| d.tick((ms % 10 == 0).then_some(&one[..]), 0.25, 480));
        assert!((d.played[d.played.len() - 1] - 0.25).abs() < 1e-3);
        (0..500).for_each(|ms| d.tick((ms % 10 == 0).then_some(&one[..]), 0.0, 480));
        assert_eq!(d.played[d.played.len() - 1], 0.0, "muted here only");
        // The app stops: what was still on its way is played to the end, and the next sound is as late as the first.
        (0..500).for_each(|ms| d.tick((ms % 10 == 0).then_some(&one[..]), 1.0, 9600));
        (0..400).for_each(|_| d.tick(None, 1.0, 9600));
        assert!(d.queue.pending.is_empty() && d.has.is_empty());
        d.playing = false;
        d.played.clear();
        (0..400).for_each(|ms| d.tick((ms % 10 == 0).then_some(&one[..]), 1.0, 9600));
        let first = d.played.iter().position(|x| *x > 0.01).unwrap() / 48;
        assert!((200..235).contains(&first), "{first} ms");
        // A pause shorter than the delay: what follows is as late as before, not earlier for minutes.
        for pause in [50, 120, 190] {
            let mut d = Device::new(48_000.0);
            (0..1000).for_each(|ms| d.tick((ms % 10 == 0).then_some(&one[..]), 1.0, 9600));
            (0..pause).for_each(|_| d.tick(None, 1.0, 9600));
            (0..100).for_each(|ms| d.tick((ms % 10 == 0).then_some(&one[..]), 1.0, 9600));
            let late = (d.queue.pending.len() / 2 + d.has.len()) / 48;
            assert!((195..245).contains(&late), "{late} ms after a pause of {pause}");
        }
    }
}

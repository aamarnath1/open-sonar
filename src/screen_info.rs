//! Facts for the keyboard's screen that take time to get: what is playing, and how busy the PC is.
//! Looked up once a second, and only while a screen shows them.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSessionManager as Manager, GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Performance::*;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;
use windows_core::{Result, w};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    /// None while nothing plays.
    pub media: Option<Media>,
    pub pc: Option<Pc>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Media {
    pub title: String,
    pub artist: String,
    /// Seconds; length 0 = unknown (a live stream).
    pub position: f64,
    pub length: f64,
}

impl Media {
    pub fn percent(&self) -> Option<u8> {
        (self.length > 0.0).then(|| (self.position / self.length * 100.0).clamp(0.0, 100.0) as u8)
    }
}

/// Percent in use.
#[derive(Clone, Debug, PartialEq)]
pub struct Pc {
    pub cpu: u8,
    pub gpu: Option<u8>,
    pub ram: u8,
}

static INFO: Mutex<Info> = Mutex::new(Info { media: None, pc: None });
static MEDIA: AtomicBool = AtomicBool::new(false);
static PC: AtomicBool = AtomicBool::new(false);

pub fn get() -> Info {
    crate::lock(&INFO).clone()
}

pub fn need_media() {
    MEDIA.store(true, Relaxed);
}

pub fn need_pc() {
    PC.store(true, Relaxed);
}

pub fn run() {
    let mut manager = None;
    let mut load = Load::default();
    loop {
        // A screen that shows them asks again before the next look.
        let (media, pc) = (MEDIA.swap(false, Relaxed), PC.swap(false, Relaxed));
        let info = Info { media: media.then(|| playing(&mut manager)).flatten(), pc: pc.then(|| load.read()).flatten() };
        *crate::lock(&INFO) = info;
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// What Windows says is playing, in any app that tells it (Spotify, browsers, players).
fn playing(manager: &mut Option<Manager>) -> Option<Media> {
    if manager.is_none() {
        *manager = Manager::RequestAsync().and_then(|r| r.get()).ok();
    }
    let sessions = manager.as_ref()?.GetSessions();
    if sessions.is_err() {
        *manager = None; // ask Windows again next time
    }
    for s in sessions.ok()? {
        let read = || -> Result<Option<Media>> {
            if s.GetPlaybackInfo()?.PlaybackStatus()? != Status::Playing {
                return Ok(None);
            }
            let p = s.TryGetMediaPropertiesAsync()?.get()?;
            let t = s.GetTimelineProperties()?;
            let secs = |v: i64| v as f64 / 1e7;
            // Apps report the position now and then; add the time since. 1601 to 1970 is 11644473600 s.
            let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64()) + 11_644_473_600.0;
            let since = (now - secs(t.LastUpdatedTime()?.UniversalTime)).max(0.0);
            Ok(Some(Media {
                title: p.Title()?.to_string(),
                artist: p.Artist()?.to_string(),
                position: secs(t.Position()?.Duration) + since,
                length: secs(t.EndTime()?.Duration),
            }))
        };
        if let Ok(Some(m)) = read()
            && !m.title.is_empty()
        {
            return Some(m);
        }
    }
    None
}

/// Processor times and the GPU counter, compared with the last look.
#[derive(Default)]
struct Load {
    before: Option<(u64, u64)>,
    gpu: Option<Gpu>,
    no_gpu: bool,
}

impl Load {
    fn read(&mut self) -> Option<Pc> {
        let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
        unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).ok()? };
        let t = |f: FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
        let now = (t(idle), t(kernel) + t(user)); // kernel time includes idle time
        let before = self.before.replace(now);
        let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        unsafe { GlobalMemoryStatusEx(&mut m).ok()? };
        if self.gpu.is_none() && !self.no_gpu {
            self.gpu = Gpu::open();
            self.no_gpu = self.gpu.is_none();
        }
        let gpu = self.gpu.as_ref().and_then(Gpu::read);
        Some(Pc { cpu: busy(before?, now), gpu, ram: m.dwMemoryLoad as u8 })
    }
}

/// Percent busy between two (idle, total) times.
fn busy(before: (u64, u64), now: (u64, u64)) -> u8 {
    let (idle, total) = (now.0.saturating_sub(before.0), now.1.saturating_sub(before.1));
    if total == 0 { 0 } else { (100 - (idle * 100 / total).min(100)) as u8 }
}

/// Windows' counter of 3D load, one value per program.
struct Gpu {
    query: isize,
    counter: isize,
}

impl Gpu {
    fn open() -> Option<Gpu> {
        let mut g = Gpu { query: 0, counter: 0 };
        unsafe {
            if PdhOpenQueryW(None, 0, &mut g.query) != 0 {
                return None;
            }
            if PdhAddEnglishCounterW(g.query, w!(r"\GPU Engine(*engtype_3D)\Utilization Percentage"), 0, &mut g.counter) != 0 {
                PdhCloseQuery(g.query);
                return None;
            }
        }
        Some(g)
    }

    fn read(&self) -> Option<u8> {
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let (mut bytes, mut count) = (0, 0);
            PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, None);
            if bytes == 0 {
                return None;
            }
            let mut buf = vec![0u64; (bytes as usize).div_ceil(8)];
            let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, Some(items)) != 0 {
                return None;
            }
            let sum: f64 = std::slice::from_raw_parts(items, count as usize).iter().filter(|i| i.FmtValue.CStatus == 0).map(|i| i.FmtValue.Anonymous.doubleValue).sum();
            Some(sum.clamp(0.0, 100.0) as u8)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_and_song_position() {
        assert_eq!(busy((100, 200), (150, 300)), 50);
        assert_eq!((busy((0, 0), (0, 0)), busy((0, 0), (100, 100)), busy((0, 0), (0, 100))), (0, 0, 100));
        let m = |position, length| Media { title: "a".into(), artist: String::new(), position, length }.percent();
        assert_eq!((m(30.0, 60.0), m(90.0, 60.0), m(5.0, 0.0)), (Some(50), Some(100), None));
    }

    /// Prints what this PC says: `cargo test screen_info_here -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn screen_info_here() {
        let mut load = Load::default();
        load.read();
        std::thread::sleep(Duration::from_secs(1));
        println!("{:?} {:?}", load.read(), playing(&mut None));
    }
}

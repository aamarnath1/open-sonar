//! Core Audio: endpoints and per-app sessions.

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioMeterInformation};
use windows::Win32::Foundation::CloseHandle;
use crate::engine::Cmd;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::mpsc::Sender;
use std::time::Instant;
use windows::Win32::Media::Audio::{
    AudioSessionDisconnectReason, AudioSessionState, AudioSessionStateActive, AudioSessionStateExpired, DEVICE_STATE_ACTIVE, EDataFlow, ERole, IAudioSessionControl,
    IAudioSessionControl2, IAudioSessionEvents, IAudioSessionEvents_Impl, IAudioSessionManager2, IAudioSessionNotification, IAudioSessionNotification_Impl, IMMDevice,
    IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, eCapture, eCommunications, eConsole, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, STGM_READ};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_core::{Interface, PWSTR, Result};

#[derive(Clone)]
pub struct Device {
    pub id: String,
    pub name: String,
    /// Outputs in the `Cache` only.
    pub about: Option<About>,
}

pub struct Session {
    pub pid: u32,
    pub exe: String,
    /// Full path of the exe (empty if the process cannot be read).
    pub path: String,
    pub device_id: String,
    pub volume: f32,
    pub muted: bool,
    /// A stream is running right now (Windows keeps listing sessions whose sound has stopped).
    pub active: bool,
    /// Its level now, before its volume.
    pub peak: f32,
    pub control: ISimpleAudioVolume,
}

pub fn enumerator() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn active(e: &IMMDeviceEnumerator, flow: EDataFlow) -> Result<Vec<IMMDevice>> {
    let col = unsafe { e.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)? };
    (0..unsafe { col.GetCount()? }).map(|i| unsafe { col.Item(i) }).collect()
}

fn describe(d: &IMMDevice) -> Result<Device> {
    unsafe {
        let id = d.GetId()?;
        let id_s = id.to_string().unwrap_or_default();
        windows::Win32::System::Com::CoTaskMemFree(Some(id.0 as _));
        let name = d.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_FriendlyName)?.to_string();
        Ok(Device { id: id_s, name, about: None })
    }
}

/// Device by MMDevice id, if it is present and active.
pub fn device(e: &IMMDeviceEnumerator, id: &str) -> Option<IMMDevice> {
    let d = unsafe { e.GetDevice(&windows_core::HSTRING::from(id)).ok()? };
    (unsafe { d.GetState() }.ok()? == DEVICE_STATE_ACTIVE).then_some(d)
}

/// Name of a device by MMDevice id, also of one that is unplugged now.
pub fn device_name(e: &IMMDeviceEnumerator, id: &str) -> Option<String> {
    let d = unsafe { e.GetDevice(&windows_core::HSTRING::from(id)).ok()? };
    describe(&d).ok().map(|d| d.name)
}

/// Device-level volume (0..1) and mute, e.g. for the microphone.
pub fn endpoint_volume(d: &IMMDevice) -> Result<IAudioEndpointVolume> {
    unsafe { d.Activate(CLSCTX_ALL, None) }
}

pub fn devices(e: &IMMDeviceEnumerator, flow: EDataFlow) -> Result<Vec<Device>> {
    active(e, flow)?.iter().map(describe).collect()
}

/// Every audio session on every active endpoint of `flow` (pid 0 = system sounds, skipped).
pub fn sessions(e: &IMMDeviceEnumerator, flow: EDataFlow) -> Result<Vec<Session>> {
    let mut out = Vec::new();
    for dev in active(e, flow)? {
        let device_id = describe(&dev)?.id;
        let mgr: IAudioSessionManager2 = unsafe { dev.Activate(CLSCTX_ALL, None)? };
        let list = unsafe { mgr.GetSessionEnumerator()? };
        for i in 0..unsafe { list.GetCount()? } {
            let ctl: IAudioSessionControl2 = unsafe { list.GetSession(i)? }.cast()?;
            let pid = unsafe { ctl.GetProcessId() }.unwrap_or(0);
            if pid == 0 {
                continue;
            }
            let vol: ISimpleAudioVolume = ctl.cast()?;
            let path = exe_path(pid).unwrap_or_default();
            out.push(Session {
                pid,
                exe: file_name(&path).unwrap_or_else(|| format!("pid{pid}")),
                path,
                device_id: device_id.clone(),
                volume: unsafe { vol.GetMasterVolume()? },
                muted: unsafe { vol.GetMute()?.as_bool() },
                active: unsafe { ctl.GetState() }.is_ok_and(|s| s == AudioSessionStateActive),
                peak: ctl.cast::<IAudioMeterInformation>().and_then(|m| unsafe { m.GetPeakValue() }).unwrap_or(0.0),
                control: vol,
            });
        }
    }
    Ok(out)
}

/// Counted up by Windows' own notifications: devices or defaults changed, sessions came or went.
static DEVICES_CHANGED: AtomicU32 = AtomicU32::new(1);
static SESSIONS_CHANGED: AtomicU32 = AtomicU32::new(1);
/// A wake-up is on its way to the engine: one is enough until it has looked.
static WOKEN: AtomicBool = AtomicBool::new(false);

pub fn devices_changed() {
    DEVICES_CHANGED.fetch_add(1, SeqCst);
}

fn wake(tx: &Sender<Cmd>) {
    if !WOKEN.swap(true, SeqCst) {
        let _ = tx.send(Cmd::Wake);
    }
}

#[windows_core::implement(IAudioSessionNotification)]
struct NewSessions(Sender<Cmd>);

impl IAudioSessionNotification_Impl for NewSessions_Impl {
    fn OnSessionCreated(&self, _: Option<&IAudioSessionControl>) -> Result<()> {
        SESSIONS_CHANGED.fetch_add(1, SeqCst);
        wake(&self.0);
        Ok(())
    }
}

#[windows_core::implement(IAudioSessionEvents)]
struct SessionEvents(Sender<Cmd>);

impl IAudioSessionEvents_Impl for SessionEvents_Impl {
    fn OnDisplayNameChanged(&self, _: &windows_core::PCWSTR, _: *const windows_core::GUID) -> Result<()> {
        Ok(())
    }
    fn OnIconPathChanged(&self, _: &windows_core::PCWSTR, _: *const windows_core::GUID) -> Result<()> {
        Ok(())
    }
    fn OnSimpleVolumeChanged(&self, _: f32, _: windows::Win32::Foundation::BOOL, _: *const windows_core::GUID) -> Result<()> {
        Ok(()) // mostly our own changes; someone else's are found on the regular pass
    }
    fn OnChannelVolumeChanged(&self, _: u32, _: *const f32, _: u32, _: *const windows_core::GUID) -> Result<()> {
        Ok(())
    }
    fn OnGroupingParamChanged(&self, _: *const windows_core::GUID, _: *const windows_core::GUID) -> Result<()> {
        Ok(())
    }
    fn OnStateChanged(&self, new: AudioSessionState) -> Result<()> {
        if new == AudioSessionStateExpired {
            SESSIONS_CHANGED.fetch_add(1, SeqCst);
        }
        wake(&self.0);
        Ok(())
    }
    fn OnSessionDisconnected(&self, _: AudioSessionDisconnectReason) -> Result<()> {
        SESSIONS_CHANGED.fetch_add(1, SeqCst);
        wake(&self.0);
        Ok(())
    }
}

struct Endpoint {
    device: Device,
    sessions: IAudioSessionManager2,
    news: IAudioSessionNotification,
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        let _ = unsafe { self.sessions.UnregisterSessionNotification(&self.news) };
    }
}

struct Kept {
    pid: u32,
    exe: String,
    path: String,
    device_id: String,
    control: IAudioSessionControl2,
    volume: ISimpleAudioVolume,
    meter: IAudioMeterInformation,
    events: IAudioSessionEvents,
}

impl Drop for Kept {
    fn drop(&mut self) {
        let _ = unsafe { self.control.UnregisterAudioSessionNotification(&self.events) };
    }
}

/// Devices, their sessions and Windows' defaults, kept between the engine's passes. Asking Windows for
/// all of it takes 50 ms, and it says itself when something changed. Looked up again now and then
/// all the same, in case a notification got lost.
pub struct Cache {
    e: IMMDeviceEnumerator,
    tx: Sender<Cmd>,
    /// Outputs, inputs.
    endpoints: [Vec<Endpoint>; 2],
    kept: [Vec<Kept>; 2],
    /// Output, communications output, input, communications input.
    defaults: [Option<String>; 4],
    devices: Option<(u32, Instant)>,
    sessions: Option<(u32, Instant)>,
}

fn side(flow: EDataFlow) -> usize {
    (flow == eCapture) as usize
}

impl Cache {
    pub fn new(e: IMMDeviceEnumerator, tx: Sender<Cmd>) -> Cache {
        Cache { e, tx, endpoints: Default::default(), kept: Default::default(), defaults: Default::default(), devices: None, sessions: None }
    }

    /// Bring it up to date. Cheap when nothing changed.
    pub fn look(&mut self) -> Result<()> {
        WOKEN.store(false, SeqCst);
        let result = self.look_up();
        if result.is_err() {
            (self.devices, self.sessions) = (None, None); // a device went away halfway: all of it next time
        }
        result
    }

    fn look_up(&mut self) -> Result<()> {
        // The counts are read first: a change while looking counts for the next pass.
        let (devices, sessions) = (DEVICES_CHANGED.load(SeqCst), SESSIONS_CHANGED.load(SeqCst));
        let old = |at: &Option<(u32, Instant)>, now: u32, secs: u64| at.is_none_or(|(n, t)| n != now || t.elapsed().as_secs() >= secs);
        if old(&self.devices, devices, 60) {
            self.kept = Default::default();
            self.endpoints = Default::default();
            self.sessions = None;
            for flow in [eRender, eCapture] {
                for d in active(&self.e, flow)? {
                    let sessions: IAudioSessionManager2 = unsafe { d.Activate(CLSCTX_ALL, None)? };
                    let news: IAudioSessionNotification = NewSessions(self.tx.clone()).into();
                    let _ = unsafe { sessions.RegisterSessionNotification(&news) };
                    let mut device = describe(&d)?;
                    if flow == eRender {
                        device.about = about(&self.e, &device.id);
                    }
                    self.endpoints[side(flow)].push(Endpoint { device, sessions, news });
                }
            }
            self.defaults = [(eRender, eConsole), (eRender, eCommunications), (eCapture, eConsole), (eCapture, eCommunications)].map(|(f, r)| default_role_id(&self.e, f, r));
            self.devices = Some((devices, Instant::now()));
        }
        if old(&self.sessions, sessions, 10) {
            let mut kept: [Vec<Kept>; 2] = Default::default();
            for (endpoints, kept) in self.endpoints.iter().zip(&mut kept) {
                for ep in endpoints {
                    let list = unsafe { ep.sessions.GetSessionEnumerator()? };
                    for i in 0..unsafe { list.GetCount()? } {
                        let control: IAudioSessionControl2 = unsafe { list.GetSession(i)? }.cast()?;
                        let pid = unsafe { control.GetProcessId() }.unwrap_or(0);
                        if pid == 0 {
                            continue;
                        }
                        let path = exe_path(pid).unwrap_or_default();
                        let events: IAudioSessionEvents = SessionEvents(self.tx.clone()).into();
                        let _ = unsafe { control.RegisterAudioSessionNotification(&events) };
                        kept.push(Kept {
                            pid,
                            exe: file_name(&path).unwrap_or_else(|| format!("pid{pid}")),
                            path,
                            device_id: ep.device.id.clone(),
                            volume: control.cast()?,
                            meter: control.cast()?,
                            control,
                            events,
                        });
                    }
                }
            }
            self.kept = kept;
            self.sessions = Some((sessions, Instant::now()));
        }
        Ok(())
    }

    pub fn devices(&self, flow: EDataFlow) -> Vec<Device> {
        self.endpoints[side(flow)].iter().map(|e| e.device.clone()).collect()
    }

    /// The sessions with their volume and state as they are now.
    pub fn sessions(&self, flow: EDataFlow) -> Vec<Session> {
        self.kept[side(flow)]
            .iter()
            .filter_map(|k| unsafe {
                Some(Session {
                    pid: k.pid,
                    exe: k.exe.clone(),
                    path: k.path.clone(),
                    device_id: k.device_id.clone(),
                    volume: k.volume.GetMasterVolume().ok()?,
                    muted: k.volume.GetMute().ok()?.as_bool(),
                    active: k.control.GetState().is_ok_and(|s| s == AudioSessionStateActive),
                    peak: k.meter.GetPeakValue().unwrap_or(0.0),
                    control: k.volume.clone(),
                })
            })
            .collect()
    }

    /// Windows' default device for `flow` and `role` (console or communications).
    pub fn default_id(&self, flow: EDataFlow, role: ERole) -> Option<String> {
        self.defaults[side(flow) * 2 + (role == eCommunications) as usize].clone()
    }
}

/// The level meters of all output sessions. Finding them takes several ms, reading them almost nothing.
struct Meters(Instant, u32, Vec<(u32, String, IAudioMeterInformation)>);
/// The mic's meter, for the device it was asked for.
struct MicMeter(Instant, Option<String>, IAudioMeterInformation);
// Core Audio objects may be used from any thread of the multithreaded apartment, which all users are in.
unsafe impl Send for Meters {}
unsafe impl Send for MicMeter {}
static MIC_METER: std::sync::Mutex<Option<MicMeter>> = std::sync::Mutex::new(None);
static METERS: std::sync::Mutex<Option<Meters>> = std::sync::Mutex::new(None);

/// Peak level (0..1) of every output session right now, as (pid, exe, peak). A session that was just
/// opened is in it at once while routing runs, else within 15 s.
pub fn session_peaks(e: &IMMDeviceEnumerator) -> Result<Vec<(u32, String, f32)>> {
    let mut m = crate::lock(&METERS);
    // The engine is told about new sessions; looked for now and then in case that got lost.
    let changed = DEVICES_CHANGED.load(SeqCst).wrapping_add(SESSIONS_CHANGED.load(SeqCst));
    if m.as_ref().is_none_or(|m| m.1 != changed || m.0.elapsed().as_secs() >= 15) {
        *m = Some(Meters(Instant::now(), changed, find_meters(e)?));
    }
    Ok(m.iter().flat_map(|m| &m.2).map(|(pid, exe, meter)| (*pid, exe.clone(), unsafe { meter.GetPeakValue() }.unwrap_or(0.0).max(crate::pipe::heard(*pid)))).collect())
}

fn find_meters(e: &IMMDeviceEnumerator) -> Result<Vec<(u32, String, IAudioMeterInformation)>> {
    let mut out = Vec::new();
    for dev in active(e, eRender)? {
        let mgr: IAudioSessionManager2 = unsafe { dev.Activate(CLSCTX_ALL, None)? };
        let list = unsafe { mgr.GetSessionEnumerator()? };
        for i in 0..unsafe { list.GetCount()? } {
            let ctl: IAudioSessionControl2 = unsafe { list.GetSession(i)? }.cast()?;
            let pid = unsafe { ctl.GetProcessId() }.unwrap_or(0);
            let Ok(meter) = ctl.cast::<IAudioMeterInformation>() else { continue };
            if let Some(exe) = exe_name(pid).filter(|_| pid != 0) {
                out.push((pid, exe, meter));
            }
        }
    }
    Ok(out)
}

/// Channels of a device's shared-mode mix format (Windows' speaker setup for it).
pub fn mix_channels(e: &IMMDeviceEnumerator, id: &str) -> Option<u16> {
    let dev = device(e, id)?;
    unsafe {
        let client: windows::Win32::Media::Audio::IAudioClient = dev.Activate(CLSCTX_ALL, None).ok()?;
        let f = client.GetMixFormat().ok()?;
        let ch = (*f).nChannels;
        windows::Win32::System::Com::CoTaskMemFree(Some(f as *const _));
        Some(ch)
    }
}

/// What an output is and how Windows runs it: what matters when the sound is not as it should be.
#[derive(serde::Serialize, Clone, Default, Debug, PartialEq)]
pub struct About {
    pub rate: u32,
    pub bits: u16,
    pub channels: u16,
    /// "headphones", "speakers", "hdmi", "digital" or "other", as the device says.
    pub kind: &'static str,
    /// "usb", "bluetooth" or "" (built in, or not known).
    pub bus: &'static str,
    /// Dolby Atmos, DTS or Windows Sonic is on for it.
    pub spatial: bool,
}

pub fn about(e: &IMMDeviceEnumerator, id: &str) -> Option<About> {
    use windows::Win32::Media::Audio::{IAudioClient, ISpatialAudioClient, PKEY_AudioEndpoint_FormFactor, WAVEFORMATEX};
    use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;
    // Not in the crate: the format the device itself runs at, and what it is plugged into.
    const DEVICE_FORMAT: PROPERTYKEY = PROPERTYKEY { fmtid: windows_core::GUID::from_u128(0xf19f064d_082c_4e27_bc73_6882a1bb8e4c), pid: 0 };
    const ENUMERATOR: PROPERTYKEY = PROPERTYKEY { fmtid: windows_core::GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 24 };
    let dev = device(e, id)?;
    unsafe {
        let store = dev.OpenPropertyStore(STGM_READ).ok()?;
        let text = |k| store.GetValue(k).map(|v| v.to_string()).unwrap_or_default();
        let mut a = About::default();
        if let Ok(v) = store.GetValue(&DEVICE_FORMAT) {
            let blob = v.as_raw().Anonymous.Anonymous.Anonymous.blob;
            if v.as_raw().Anonymous.Anonymous.vt == 65 && blob.cbSize as usize >= size_of::<WAVEFORMATEX>() {
                let f = std::ptr::read_unaligned(blob.pBlobData as *const WAVEFORMATEX);
                (a.rate, a.bits, a.channels) = (f.nSamplesPerSec, f.wBitsPerSample, f.nChannels);
            }
        }
        if a.rate == 0 {
            let client: IAudioClient = dev.Activate(CLSCTX_ALL, None).ok()?;
            let f = client.GetMixFormat().ok()?;
            (a.rate, a.bits, a.channels) = ((*f).nSamplesPerSec, (*f).wBitsPerSample, (*f).nChannels);
            windows::Win32::System::Com::CoTaskMemFree(Some(f as *const _));
        }
        a.kind = match text(&PKEY_AudioEndpoint_FormFactor).as_str() {
            "1" => "speakers",
            "3" | "5" => "headphones",
            "8" => "digital",
            "9" => "hdmi",
            _ => "other",
        };
        let bus = text(&ENUMERATOR).to_uppercase();
        a.bus = if bus.starts_with("BTH") { "bluetooth" } else if bus.starts_with("USB") { "usb" } else { "" };
        a.spatial = dev.Activate::<ISpatialAudioClient>(CLSCTX_ALL, None).and_then(|c| c.GetMaxDynamicObjectCount()).is_ok_and(|n| n > 0);
        Some(a)
    }
}

/// Id of Windows' default device for `flow`.
pub fn default_id(e: &IMMDeviceEnumerator, flow: EDataFlow) -> Option<String> {
    default_role_id(e, flow, eConsole)
}

/// Id of Windows' default device for `flow` and `role` (console, multimedia, communications).
pub fn default_role_id(e: &IMMDeviceEnumerator, flow: EDataFlow, role: ERole) -> Option<String> {
    let d = unsafe { e.GetDefaultAudioEndpoint(flow, role).ok()? };
    describe(&d).ok().map(|d| d.id)
}

/// Peak level of a capture device (`None` = Windows' default mic).
pub fn mic_peak(e: &IMMDeviceEnumerator, id: Option<&str>) -> Option<f32> {
    let mut m = crate::lock(&MIC_METER);
    if m.as_ref().is_none_or(|m| m.1.as_deref() != id || m.0.elapsed().as_secs() >= 5) {
        *m = None;
        let dev = match id {
            Some(id) => device(e, id)?,
            None => unsafe { e.GetDefaultAudioEndpoint(eCapture, eConsole).ok()? },
        };
        *m = Some(MicMeter(Instant::now(), id.map(str::to_string), unsafe { dev.Activate(CLSCTX_ALL, None).ok()? }));
    }
    unsafe { m.as_ref()?.2.GetPeakValue().ok() }
}

/// "Spotify.exe" for a pid, or None if the process is gone or protected.
pub fn exe_name(pid: u32) -> Option<String> {
    file_name(&exe_path(pid)?)
}

fn file_name(path: &str) -> Option<String> {
    path.rsplit('\\').next().filter(|n| !n.is_empty()).map(str::to_string)
}

pub fn exe_path(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        ok.ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// Pids of every running process. Much cheaper than a snapshot with their names.
pub fn all_pids() -> Vec<u32> {
    let mut ids = vec![0u32; 2048];
    loop {
        let (size, mut used) = ((ids.len() * 4) as u32, 0);
        if unsafe { windows::Win32::System::ProcessStatus::EnumProcesses(ids.as_mut_ptr(), size, &mut used) }.is_err() {
            return Vec::new();
        }
        if used < size {
            ids.truncate(used as usize / 4);
            return ids;
        }
        ids.resize(ids.len() * 2, 0);
    }
}

/// pid -> parent pid for every running process.
pub fn parents() -> std::collections::HashMap<u32, u32> {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    let mut out = std::collections::HashMap::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut pe = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut pe).is_ok();
        while ok {
            out.insert(pe.th32ProcessID, pe.th32ParentProcessID);
            ok = Process32NextW(snap, &mut pe).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// Pids of every running process named `exe` (case-insensitive), audio session or not.
pub fn process_pids(exe: &str) -> Vec<u32> {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut pe = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut pe).is_ok();
        while ok {
            let len = pe.szExeFile.iter().position(|&c| c == 0).unwrap_or(pe.szExeFile.len());
            if String::from_utf16_lossy(&pe.szExeFile[..len]).eq_ignore_ascii_case(exe) {
                out.push(pe.th32ProcessID);
            }
            ok = Process32NextW(snap, &mut pe).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

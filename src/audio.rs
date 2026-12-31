//! Core Audio: endpoints and per-app sessions.

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioMeterInformation};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, DEVICE_STATE_ACTIVE, EDataFlow, IAudioSessionControl2, IAudioSessionManager2, IMMDevice,
    IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, eCapture, eConsole, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, STGM_READ};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_core::{Interface, PWSTR, Result};

pub struct Device {
    pub id: String,
    pub name: String,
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
        Ok(Device { id: id_s, name })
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
                control: vol,
            });
        }
    }
    Ok(out)
}

/// The level meters of all output sessions. Finding them takes several ms, reading them almost nothing.
struct Meters(std::time::Instant, Vec<(u32, String, IAudioMeterInformation)>);
// Core Audio objects may be used from any thread of the multithreaded apartment, which all users are in.
unsafe impl Send for Meters {}
static METERS: std::sync::Mutex<Option<Meters>> = std::sync::Mutex::new(None);

/// Peak level (0..1) of every output session right now, as (pid, exe, peak). A session that was just
/// opened is in it within two seconds.
pub fn session_peaks(e: &IMMDeviceEnumerator) -> Result<Vec<(u32, String, f32)>> {
    let mut m = crate::lock(&METERS);
    if m.as_ref().is_none_or(|m| m.0.elapsed().as_secs() >= 2) {
        *m = Some(Meters(std::time::Instant::now(), find_meters(e)?));
    }
    Ok(m.iter().flat_map(|m| &m.1).map(|(pid, exe, meter)| (*pid, exe.clone(), unsafe { meter.GetPeakValue() }.unwrap_or(0.0))).collect())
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

/// Id of Windows' default device for `flow`.
pub fn default_id(e: &IMMDeviceEnumerator, flow: EDataFlow) -> Option<String> {
    default_role_id(e, flow, eConsole)
}

/// Id of Windows' default device for `flow` and `role` (console, multimedia, communications).
pub fn default_role_id(e: &IMMDeviceEnumerator, flow: EDataFlow, role: windows::Win32::Media::Audio::ERole) -> Option<String> {
    let d = unsafe { e.GetDefaultAudioEndpoint(flow, role).ok()? };
    describe(&d).ok().map(|d| d.id)
}

/// Peak level of a capture device (`None` = Windows' default mic).
pub fn mic_peak(e: &IMMDeviceEnumerator, id: Option<&str>) -> Option<f32> {
    let dev = match id {
        Some(id) => device(e, id)?,
        None => unsafe { e.GetDefaultAudioEndpoint(eCapture, eConsole).ok()? },
    };
    let meter: IAudioMeterInformation = unsafe { dev.Activate(CLSCTX_ALL, None).ok()? };
    unsafe { meter.GetPeakValue().ok() }
}

/// "Spotify.exe" for a pid, or None if the process is gone or protected.
pub fn exe_name(pid: u32) -> Option<String> {
    file_name(&exe_path(pid)?)
}

fn file_name(path: &str) -> Option<String> {
    path.rsplit('\\').next().filter(|n| !n.is_empty()).map(str::to_string)
}

fn exe_path(pid: u32) -> Option<String> {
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

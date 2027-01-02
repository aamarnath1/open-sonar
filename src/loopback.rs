//! Process loopback capture: the audio one process (and its children) plays, without a driver.
//! Base for per-channel EQ (option C).

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};
use windows_core::{Interface, implement};

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Done(HANDLE);

impl IActivateAudioInterfaceCompletionHandler_Impl for Done_Impl {
    fn ActivateCompleted(&self, _: Option<&IActivateAudioInterfaceAsyncOperation>) -> windows_core::Result<()> {
        unsafe { SetEvent(self.0) }
    }
}

/// PROPVARIANT holding a VT_BLOB, laid out by hand (windows 0.58 has no blob constructor).
#[repr(C)]
struct BlobVariant {
    vt: u16,
    reserved: [u16; 3],
    size: u32,
    data: *const u8,
}

pub const RATE: u32 = 48_000;

/// Whether this Windows can capture one app. Microsoft promises it for Windows 11 only; OBS uses it on
/// Windows 10 since 2004. Where it fails, an app on the silent device would never be heard.
pub fn works() -> bool {
    static YES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    use std::sync::atomic::Ordering::Relaxed;
    YES.load(Relaxed) || {
        let ok = open(std::process::id()).map_err(|e| log!("this Windows cannot capture an app's sound: {e}")).is_ok();
        YES.store(ok, Relaxed);
        ok
    }
}

/// Capture client for `pid`'s audio tree as 48 kHz stereo f32.
pub fn open(pid: u32) -> windows_core::Result<(IAudioClient, IAudioCaptureClient)> {
    open_channels(pid, 2, None)
}

/// Like `open`, with 2 or 8 (7.1, WAVE order FL FR FC LFE BL BR SL SR) channels. Windows signals `ready`
/// whenever there is sound.
pub fn open_channels(pid: u32, channels: u16, ready: Option<windows::Win32::Foundation::HANDLE>) -> windows_core::Result<(IAudioClient, IAudioCaptureClient)> {
    unsafe {
        let params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: pid,
                    ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
                },
            },
        };
        let blob = BlobVariant { vt: 65 /* VT_BLOB */, reserved: [0; 3], size: size_of_val(&params) as u32, data: &params as *const _ as *const u8 };
        let event = CreateEventW(None, false, false, None)?;
        let handler: IActivateAudioInterfaceCompletionHandler = Done(event).into();
        let op = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&blob as *const _ as *const windows_core::PROPVARIANT),
            &handler,
        )?;
        let waited = WaitForSingleObject(event, 5000);
        let _ = CloseHandle(event);
        if waited != WAIT_OBJECT_0 {
            return Err(windows::Win32::Foundation::E_FAIL.into());
        }
        let mut hr = windows_core::HRESULT(0);
        let mut unk = None;
        op.GetActivateResult(&mut hr, &mut unk)?;
        hr.ok()?;
        let client: IAudioClient = unk.unwrap().cast()?;
        let block = 4 * channels;
        let fmt = WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX {
                wFormatTag: if channels == 2 { 3 } else { 0xfffe }, // IEEE float / extensible
                nChannels: channels,
                nSamplesPerSec: RATE,
                nAvgBytesPerSec: RATE * block as u32,
                nBlockAlign: block,
                wBitsPerSample: 32,
                cbSize: if channels == 2 { 0 } else { 22 },
            },
            Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 32 },
            dwChannelMask: 0x63f, // 7.1 surround
            SubFormat: windows_core::GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71), // IEEE float
        };
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | if ready.is_some() { AUDCLNT_STREAMFLAGS_EVENTCALLBACK } else { 0 }, 200_000, 0, &fmt.Format, None)?;
        if let Some(ready) = ready {
            client.SetEventHandle(ready)?;
        }
        let capture: IAudioCaptureClient = client.GetService()?;
        Ok((client, capture))
    }
}

/// Debug: capture `pid` for `secs` seconds and return the peak sample level seen.
pub fn peak(pid: u32, secs: f32) -> windows_core::Result<f32> {
    let (client, capture) = open(pid)?;
    let mut peak = 0f32;
    let mut frames_total = 0usize;
    unsafe {
        client.Start()?;
        let end = std::time::Instant::now() + std::time::Duration::from_secs_f32(secs);
        while std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(10));
            while capture.GetNextPacketSize()? > 0 {
                let mut data = std::ptr::null_mut();
                let (mut frames, mut flags) = (0u32, 0u32);
                capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) == 0 {
                    let s = std::slice::from_raw_parts(data as *const f32, frames as usize * 2);
                    peak = s.iter().fold(peak, |p, x| p.max(x.abs()));
                }
                frames_total += frames as usize;
                capture.ReleaseBuffer(frames)?;
            }
        }
        client.Stop()?;
    }
    eprintln!("captured {frames_total} frames");
    Ok(peak)
}

/// Debug: delay the EQ pipe adds. Captures the app (`app_pid`) and open-sonar (`out_pid`) at the
/// same time, mutes the app, and returns (ms until the app capture went quiet, ms until
/// open-sonar's output went quiet). The difference is the pipe's own delay.
pub fn latency(app_pid: u32, out_pid: u32) -> windows_core::Result<(f32, f32)> {
    let e = crate::audio::enumerator()?;
    let session = crate::audio::sessions(&e, windows::Win32::Media::Audio::eRender)?.into_iter().find(|s| s.pid == app_pid).ok_or(windows::Win32::Foundation::E_FAIL)?;
    let mut caps = [open(app_pid)?, open(out_pid)?];
    let mut before = [0f32; 2];
    let mut quiet: [Option<f32>; 2] = [None, None];
    unsafe {
        for (c, _) in &caps {
            c.Start()?;
        }
        let start = std::time::Instant::now();
        let mut muted_at: Option<std::time::Instant> = None;
        while quiet.iter().any(Option::is_none) {
            std::thread::sleep(std::time::Duration::from_millis(1));
            if muted_at.is_none() && start.elapsed().as_millis() > 500 {
                session.control.SetMute(true, std::ptr::null())?;
                muted_at = Some(std::time::Instant::now());
            }
            if muted_at.is_some_and(|t| t.elapsed().as_secs() > 2) {
                break;
            }
            for (i, (_, capture)) in caps.iter_mut().enumerate() {
                while capture.GetNextPacketSize()? > 0 {
                    let mut data = std::ptr::null_mut();
                    let (mut frames, mut flags) = (0u32, 0u32);
                    capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                    let peak = if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 {
                        0.0
                    } else {
                        std::slice::from_raw_parts(data as *const f32, frames as usize * 2).iter().fold(0f32, |p, x| p.max(x.abs()))
                    };
                    capture.ReleaseBuffer(frames)?;
                    match muted_at {
                        None => before[i] = before[i].max(peak),
                        Some(t) if quiet[i].is_none() && peak < before[i] * 0.1 => quiet[i] = Some(t.elapsed().as_secs_f32() * 1000.0),
                        _ => {}
                    }
                }
            }
        }
        session.control.SetMute(false, std::ptr::null())?;
    }
    match quiet {
        [Some(a), Some(b)] => Ok((a, b)),
        _ => Err(windows::Win32::Foundation::E_FAIL.into()),
    }
}

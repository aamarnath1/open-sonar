//! SteelSeries USB HID devices: listing them, and talking to one vendor control interface.

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO, SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList,
    SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
};
use windows::Win32::Devices::HumanInterfaceDevice::{
    HIDP_CAPS, HidD_FlushQueue, HidD_FreePreparsedData, HidD_GetHidGuid, HidD_GetPreparsedData, HidD_GetProductString, HidD_SetFeature, HidP_GetCaps, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile, WriteFile};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResultEx, OVERLAPPED};
use windows::Win32::System::Threading::CreateEventW;
use windows_core::PCWSTR;

/// One HID interface of a plugged-in SteelSeries device.
#[derive(Clone, Debug, PartialEq)]
pub struct Interface {
    pub path: String,
    pub pid: u16,
}

/// Every HID interface with SteelSeries' vendor id (1038).
pub fn interfaces() -> Vec<Interface> {
    let mut v = Vec::new();
    unsafe {
        let guid = HidD_GetHidGuid();
        let Ok(set) = SetupDiGetClassDevsW(Some(&guid), PCWSTR::null(), None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE) else { return v };
        for i in 0.. {
            let mut data = SP_DEVICE_INTERFACE_DATA { cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32, ..Default::default() };
            if SetupDiEnumDeviceInterfaces(set, None, &guid, i, &mut data).is_err() {
                break;
            }
            let Some(path) = interface_path(set, &data) else { continue };
            if let Some(pid) = product_id(&path) {
                v.push(Interface { path, pid });
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    v
}

/// `...vid_1038&pid_1646&mi_03...` -> 0x1646. None for other vendors.
fn product_id(path: &str) -> Option<u16> {
    let lower = path.to_lowercase();
    let at = lower.find("vid_1038&pid_")? + "vid_1038&pid_".len();
    u16::from_str_radix(lower.get(at..at + 4)?, 16).ok()
}

/// The name the device gives itself ("Apex Pro TKL Wireless Gen 3"). Sends nothing.
pub fn product_name(path: &str) -> Option<String> {
    unsafe {
        let handle = open_file(path, 0, FILE_FLAGS_AND_ATTRIBUTES(0))?;
        let mut buf = [0u16; 128];
        let ok = HidD_GetProductString(handle, buf.as_mut_ptr() as *mut _, size_of_val(&buf) as u32).as_bool();
        let _ = CloseHandle(handle);
        let name = String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())]).trim().to_string();
        (ok && !name.is_empty()).then_some(name)
    }
}

/// What an interface is for and how large its reports are, for problem reports. Sends nothing.
pub fn describe(path: &str) -> Option<String> {
    let part = path.to_lowercase();
    let part = part.split('#').nth(1).map(|p| p.split('&').skip(2).collect::<Vec<_>>().join(" ")).unwrap_or_default();
    unsafe {
        let handle = open_file(path, 0, FILE_FLAGS_AND_ATTRIBUTES(0))?;
        let mut pp = PHIDP_PREPARSED_DATA::default();
        let mut caps = HIDP_CAPS::default();
        let ok = HidD_GetPreparsedData(handle, &mut pp).as_bool() && HidP_GetCaps(pp, &mut caps).is_ok();
        if ok {
            let _ = HidD_FreePreparsedData(pp);
        }
        let _ = CloseHandle(handle);
        ok.then(|| format!("{part}: page {:04x} use {:04x}, in {} out {} feature {}", caps.UsagePage, caps.Usage, caps.InputReportByteLength, caps.OutputReportByteLength, caps.FeatureReportByteLength))
    }
}

unsafe fn open_file(path: &str, access: u32, flags: FILE_FLAGS_AND_ATTRIBUTES) -> Option<HANDLE> {
    let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
    unsafe { CreateFileW(PCWSTR(wide.as_ptr()), access, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, flags, None).ok() }
}

/// An open vendor interface: the control one (usage page 0xFFC0) or the one for events (0xFFC1).
pub struct Hid {
    handle: HANDLE,
    event: HANDLE,
    pub out_len: usize,
    pub in_len: usize,
    pub feature_len: usize,
}

unsafe impl Send for Hid {}

impl Drop for Hid {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle);
            let _ = CloseHandle(self.event);
        }
    }
}

impl Hid {
    /// None when `path` is not a control interface (or cannot be opened).
    pub fn open(path: &str) -> Option<Hid> {
        Self::open_page(path, 0xffc0, (GENERIC_READ | GENERIC_WRITE).0).filter(|h| h.out_len > 0)
    }

    /// The interface a keyboard reports its own shortcuts on. It only sends: never typed keys.
    pub fn open_events(path: &str) -> Option<Hid> {
        Self::open_page(path, 0xffc1, GENERIC_READ.0).filter(|h| h.in_len > 0)
    }

    fn open_page(path: &str, page: u16, access: u32) -> Option<Hid> {
        unsafe {
            let handle = open_file(path, access, FILE_FLAG_OVERLAPPED)?;
            let mut pp = PHIDP_PREPARSED_DATA::default();
            let mut caps = HIDP_CAPS::default();
            let ok = HidD_GetPreparsedData(handle, &mut pp).as_bool() && HidP_GetCaps(pp, &mut caps).is_ok();
            if ok {
                let _ = HidD_FreePreparsedData(pp);
            }
            if !ok || caps.UsagePage != page {
                let _ = CloseHandle(handle);
                return None;
            }
            let Ok(event) = CreateEventW(None, true, false, None) else {
                let _ = CloseHandle(handle);
                return None;
            };
            Some(Hid {
                handle,
                event,
                out_len: caps.OutputReportByteLength as usize,
                in_len: caps.InputReportByteLength as usize,
                feature_len: caps.FeatureReportByteLength as usize,
            })
        }
    }

    /// Send one command as an output report: report id 0, then `payload` (command byte first).
    pub fn write(&self, payload: &[u8]) -> Result<(), ()> {
        let mut out = vec![0u8; self.out_len];
        let n = payload.len().min(self.out_len.saturating_sub(1));
        out[1..1 + n].copy_from_slice(&payload[..n]);
        self.io(true, &mut out).map(|_| ())
    }

    /// Send `payload` as a feature report (report id 0, zero padded). Err if it does not fit.
    pub fn feature(&self, payload: &[u8]) -> Result<(), ()> {
        if payload.len() + 1 > self.feature_len {
            return Err(());
        }
        let mut out = vec![0u8; self.feature_len];
        out[1..1 + payload.len()].copy_from_slice(payload);
        unsafe { HidD_SetFeature(self.handle, out.as_ptr() as *const _, out.len() as u32) }.as_bool().then_some(()).ok_or(())
    }

    /// Forget reports that arrived earlier, so the next one read is the answer to the next command.
    pub fn flush(&self) {
        unsafe { HidD_FlushQueue(self.handle) };
    }

    /// Raw reply to `cmd`, without the report-id byte (so r[0] == cmd).
    pub fn request(&self, cmd: u8) -> Result<Vec<u8>, ()> {
        self.write(&[cmd])?;
        self.reply(cmd)
    }

    /// The next report that answers `cmd`.
    pub fn reply(&self, cmd: u8) -> Result<Vec<u8>, ()> {
        // Other reports can arrive in between (the headset also pushes 0xB0 on its own).
        for _ in 0..8 {
            let mut buf = vec![0u8; self.in_len];
            let n = self.io(false, &mut buf)?;
            if n > 1 && buf[1] == cmd {
                return Ok(buf[1..n].to_vec());
            }
        }
        Err(())
    }

    /// A report the device sends by itself within `ms`, without the report id.
    pub fn news(&self, ms: u32) -> Option<Vec<u8>> {
        let mut buf = vec![0u8; self.in_len];
        let n = self.io_for(false, &mut buf, ms).ok()?;
        (n > 1).then(|| buf[1..n].to_vec())
    }

    /// One overlapped read or write with a 500 ms timeout. Returns bytes moved.
    pub fn io(&self, write: bool, buf: &mut [u8]) -> Result<usize, ()> {
        self.io_for(write, buf, 500)
    }

    fn io_for(&self, write: bool, buf: &mut [u8], ms: u32) -> Result<usize, ()> {
        unsafe {
            let mut ov = OVERLAPPED { hEvent: self.event, ..Default::default() };
            let started = if write { WriteFile(self.handle, Some(buf), None, Some(&mut ov)) } else { ReadFile(self.handle, Some(buf), None, Some(&mut ov)) };
            if let Err(e) = started
                && e.code() != windows::Win32::Foundation::ERROR_IO_PENDING.to_hresult()
            {
                return Err(());
            }
            let mut n = 0u32;
            if GetOverlappedResultEx(self.handle, &ov, &mut n, ms, false).is_err() {
                let _ = CancelIoEx(self.handle, Some(&ov));
                let _ = GetOverlappedResultEx(self.handle, &ov, &mut n, 100, false);
                return Err(());
            }
            Ok(n as usize)
        }
    }
}

unsafe fn interface_path(set: HDEVINFO, data: &SP_DEVICE_INTERFACE_DATA) -> Option<String> {
    unsafe {
        let mut size = 0u32;
        let _ = SetupDiGetDeviceInterfaceDetailW(set, data, None, 0, Some(&mut size), None);
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
        let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
        (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
        SetupDiGetDeviceInterfaceDetailW(set, data, Some(detail), size, None, None).ok()?;
        let p = std::ptr::addr_of!((*detail).DevicePath) as *const u16;
        let len = (0..).take_while(|&i| *p.add(i) != 0).count();
        Some(String::from_utf16_lossy(std::slice::from_raw_parts(p, len)))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn product_ids_from_paths() {
        assert_eq!(super::product_id(r"\\?\hid#vid_1038&pid_22A1&mi_03#8&3a7ee091&0&0000#{4d1e55b2}"), Some(0x22a1));
        assert_eq!(super::product_id(r"\\?\hid#vid_046d&pid_1646&mi_03#8"), None);
        assert_eq!(super::product_id(r"\\?\hid#vid_1038&pid_16"), None);
    }
}

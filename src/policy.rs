//! Per-app default audio endpoint, the same setting as Windows'
//! "Settings > Sound > Volume mixer > Output device" for one app.
//!
//! Undocumented WinRT factory `Windows.Media.Internal.AudioPolicyConfig`. The interface below is
//! the one of Windows 11 (IID ab3d4648-...). Windows 10 has the same functions in the same order under
//! another IID (known from EarTrumpet, which serves both). Windows stores the choice per executable, so it outlives the process.
//!
//! Never call ClearAllPersistedApplicationDefaultEndpoints: it would also wipe routing that
//! SteelSeries Sonar or the user set for every other app.

#![allow(non_snake_case)]

use std::ffi::c_void;
use windows::Win32::Media::Audio::{EDataFlow, ERole, eConsole, eMultimedia, eRender};
use windows::Win32::System::WinRT::RoGetActivationFactory;
use windows_core::{GUID, HRESULT, HSTRING, IUnknown, IUnknown_Vtbl, Interface, Result, h};

#[windows_core::interface("ab3d4648-e242-459f-b02f-541c70306324")]
unsafe trait IAudioPolicyConfigFactory: IUnknown {
    // IInspectable methods (declared by hand: the macro only derives from IUnknown here).
    fn _get_iids(&self) -> HRESULT;
    fn _get_runtime_class_name(&self) -> HRESULT;
    fn _get_trust_level(&self) -> HRESULT;
    // 19 methods we do not use, kept only so the vtable offsets line up.
    fn _add_ctx_volume_change(&self) -> HRESULT;
    fn _remove_ctx_volume_changed(&self) -> HRESULT;
    fn _add_ringer_vibrate_state_changed(&self) -> HRESULT;
    fn _remove_ringer_vibrate_state_change(&self) -> HRESULT;
    fn _set_volume_group_gain_for_id(&self) -> HRESULT;
    fn _get_volume_group_gain_for_id(&self) -> HRESULT;
    fn _get_active_volume_group_for_endpoint_id(&self) -> HRESULT;
    fn _get_volume_groups_for_endpoint(&self) -> HRESULT;
    fn _get_current_volume_context(&self) -> HRESULT;
    fn _set_volume_group_mute_for_id(&self) -> HRESULT;
    fn _get_volume_group_mute_for_id(&self) -> HRESULT;
    fn _set_ringer_vibrate_state(&self) -> HRESULT;
    fn _get_ringer_vibrate_state(&self) -> HRESULT;
    fn _set_preferred_chat_application(&self) -> HRESULT;
    fn _reset_preferred_chat_application(&self) -> HRESULT;
    fn _get_preferred_chat_application(&self) -> HRESULT;
    fn _get_current_chat_applications(&self) -> HRESULT;
    fn _add_chat_context_changed(&self) -> HRESULT;
    fn _remove_chat_context_changed(&self) -> HRESULT;
    fn SetPersistedDefaultAudioEndpoint(&self, pid: u32, flow: EDataFlow, role: ERole, device: *mut c_void) -> HRESULT;
    fn GetPersistedDefaultAudioEndpoint(&self, pid: u32, flow: EDataFlow, role: ERole, device: *mut HSTRING) -> HRESULT;
}

const MMDEVAPI_TOKEN: &str = r"\\?\SWD#MMDEVAPI#";
const RENDER_SUFFIX: &str = "#{e6327cad-dcec-4949-ae8a-991e976a79d2}";
const CAPTURE_SUFFIX: &str = "#{2eef81be-33fa-4800-9670-1cd474972c3f}";

/// The same interface on Windows 10.
const WINDOWS_10: GUID = GUID::from_u128(0x2a59116d_6c4f_45e0_a74f_707e3fef9258);

pub struct Policy(IAudioPolicyConfigFactory);

impl Policy {
    pub fn new() -> Result<Self> {
        let f: IUnknown = unsafe { RoGetActivationFactory(h!("Windows.Media.Internal.AudioPolicyConfig"))? };
        Ok(Self(Self::from(&f, &IAudioPolicyConfigFactory::IID).or_else(|_| Self::from(&f, &WINDOWS_10))?))
    }

    fn from(f: &IUnknown, iid: &GUID) -> Result<IAudioPolicyConfigFactory> {
        let mut p = std::ptr::null_mut();
        unsafe {
            f.query(iid, &mut p).ok()?;
            Ok(IAudioPolicyConfigFactory::from_raw(p))
        }
    }

    /// MMDevice id the app (by one of its pids) is pinned to, or None for "Default".
    pub fn get(&self, pid: u32, flow: EDataFlow) -> Result<Option<String>> {
        let mut out = HSTRING::new();
        unsafe { self.0.GetPersistedDefaultAudioEndpoint(pid, flow, eMultimedia, &mut out).ok()? };
        let s = out.to_string();
        Ok(if s.is_empty() { None } else { Some(unpack(&s)) })
    }

    /// Pin the app to an MMDevice id, or reset it to "Default" with None.
    pub fn set(&self, pid: u32, flow: EDataFlow, device_id: Option<&str>) -> Result<()> {
        let full = device_id.map(|id| {
            let suffix = if flow == eRender { RENDER_SUFFIX } else { CAPTURE_SUFFIX };
            HSTRING::from(format!("{MMDEVAPI_TOKEN}{id}{suffix}"))
        });
        let raw = full.as_ref().map_or(std::ptr::null_mut(), |h| unsafe {
            std::mem::transmute_copy::<HSTRING, *mut c_void>(h)
        });
        for role in [eConsole, eMultimedia] {
            unsafe { self.0.SetPersistedDefaultAudioEndpoint(pid, flow, role, raw).ok()? };
        }
        Ok(())
    }
}

fn unpack(id: &str) -> String {
    let id = id.strip_prefix(MMDEVAPI_TOKEN).unwrap_or(id);
    let id = id.strip_suffix(RENDER_SUFFIX).unwrap_or(id);
    id.strip_suffix(CAPTURE_SUFFIX).unwrap_or(id).to_string()
}

/// Windows' own default devices (Sound settings > Output / Input), per role. Undocumented COM
/// class "PolicyConfigClient" with the IPolicyConfig interface (stable since Windows 7; used by
/// many audio switchers). Only SetDefaultEndpoint is called; the rest is declared for the layout.
#[windows_core::interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: IUnknown {
    fn _get_mix_format(&self) -> HRESULT;
    fn _get_device_format(&self) -> HRESULT;
    fn _reset_device_format(&self) -> HRESULT;
    fn _set_device_format(&self) -> HRESULT;
    fn _get_processing_period(&self) -> HRESULT;
    fn _set_processing_period(&self) -> HRESULT;
    fn _get_share_mode(&self) -> HRESULT;
    fn _set_share_mode(&self) -> HRESULT;
    fn _get_property_value(&self) -> HRESULT;
    fn _set_property_value(&self) -> HRESULT;
    fn SetDefaultEndpoint(&self, id: windows_core::PCWSTR, role: ERole) -> HRESULT;
    fn _set_endpoint_visibility(&self) -> HRESULT;
}

const CLSID_POLICY_CONFIG_CLIENT: windows_core::GUID = windows_core::GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

pub struct Defaults(IPolicyConfig);

impl Defaults {
    pub fn new() -> Result<Self> {
        use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
        Ok(Self(unsafe { CoCreateInstance(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL)? }))
    }

    /// Make `id` (an MMDevice id) Windows' default for each of `roles`.
    pub fn set(&self, id: &str, roles: &[ERole]) -> Result<()> {
        let wide = HSTRING::from(id);
        for role in roles {
            unsafe { self.0.SetDefaultEndpoint(windows_core::PCWSTR(wide.as_ptr()), *role).ok()? };
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On GitHub this runs on Windows 11 and on a server version that still has Windows 10's interface.
    #[test]
    fn this_windows_lets_apps_be_routed() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let f: IUnknown = unsafe { RoGetActivationFactory(h!("Windows.Media.Internal.AudioPolicyConfig")).unwrap() };
        println!("Windows 11's: {}, Windows 10's: {}", Policy::from(&f, &IAudioPolicyConfigFactory::IID).is_ok(), Policy::from(&f, &WINDOWS_10).is_ok());
        println!("captures an app: {}", crate::loopback::works());
        assert!(Policy::new().is_ok(), "no way to route apps on this Windows");
    }
}

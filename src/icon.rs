//! An app's own icon and display name, read from its exe, for the mixer page.

use windows::Win32::Graphics::Gdi::{BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, HBITMAP, ReleaseDC};
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, DestroyIcon, GetIconInfo, GetSystemMetrics, HICON, ICONINFO, LR_DEFAULTCOLOR, PrivateExtractIconsW, SM_CXSMICON,
};
use windows_core::HSTRING;

/// Icon size in pixels (shown at about half that, so it stays sharp on high-DPI screens).
const SIZE: i32 = 64;

/// open-sonar's own icon (PNG images from 16 to 256 px).
pub const OWN: &[u8] = include_bytes!("../assets/open-sonar.ico");

/// open-sonar's icon at the tray's size.
pub fn own() -> HICON {
    static ICON: std::sync::OnceLock<isize> = std::sync::OnceLock::new();
    HICON(*ICON.get_or_init(|| unsafe {
        let size = GetSystemMetrics(SM_CXSMICON).max(16);
        CreateIconFromResourceEx(own_image(size as usize), true, 0x30000, size, size, LR_DEFAULTCOLOR).map_or(0, |i| i.0 as isize)
    }) as _)
}

/// The smallest image in OWN that is at least `size` px.
fn own_image(size: usize) -> &'static [u8] {
    let at = |i: usize| u32::from_le_bytes(OWN[i..i + 4].try_into().unwrap()) as usize;
    let entries = || (0..OWN[4] as usize).map(|i| 6 + 16 * i);
    let e = entries().find(|&e| OWN[e] == 0 || OWN[e] as usize >= size).unwrap_or(6);
    &OWN[at(e + 12)..at(e + 12) + at(e + 8)]
}

/// The exe's main icon as an .ico file, or None if it has none or cannot be read.
pub fn ico(path: &str) -> Option<Vec<u8>> {
    let mut file = [0u16; 260];
    let wide: Vec<u16> = path.encode_utf16().collect();
    file.get_mut(..wide.len()).filter(|f| f.len() < 260)?.copy_from_slice(&wide);
    unsafe {
        let mut icon = [HICON::default()];
        let n = PrivateExtractIconsW(&file, 0, SIZE, SIZE, Some(&mut icon), None, 0);
        if n == 0 || n == u32::MAX || icon[0].is_invalid() {
            return None;
        }
        let mut info = ICONINFO::default();
        let got = GetIconInfo(icon[0], &mut info);
        let _ = DestroyIcon(icon[0]);
        got.ok()?;
        let (color, mask) = (pixels(info.hbmColor), pixels(info.hbmMask));
        let _ = DeleteObject(info.hbmColor);
        let _ = DeleteObject(info.hbmMask);
        let (mut color, mask) = (color?, mask?);
        // Old icons have no alpha channel: take the shape from the mask (black = visible).
        if color.chunks_exact(4).all(|p| p[3] == 0) {
            for (p, m) in color.chunks_exact_mut(4).zip(mask.chunks_exact(4)) {
                p[3] = if m[0] == 0 { 255 } else { 0 };
            }
        }
        Some(wrap(&color))
    }
}

/// A bitmap as SIZE x SIZE bottom-up BGRA.
unsafe fn pixels(bmp: HBITMAP) -> Option<Vec<u8>> {
    let mut out = vec![0u8; (SIZE * SIZE * 4) as usize];
    let header = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: SIZE, biHeight: SIZE, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() };
    let mut info = BITMAPINFO { bmiHeader: header, ..Default::default() };
    let lines = unsafe {
        let dc = GetDC(None);
        let lines = GetDIBits(dc, bmp, 0, SIZE as u32, Some(out.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        lines
    };
    (lines == SIZE).then_some(out)
}

/// An .ico file holding one SIZE x SIZE 32-bit image (its 1-bit mask is empty: alpha decides).
fn wrap(bgra: &[u8]) -> Vec<u8> {
    let mask = vec![0u8; (SIZE * SIZE / 8) as usize];
    let len = 40 + bgra.len() + mask.len();
    let mut v = vec![0, 0, 1, 0, 1, 0, SIZE as u8, SIZE as u8, 0, 0, 1, 0, 32, 0];
    v.extend((len as u32).to_le_bytes());
    v.extend(22u32.to_le_bytes());
    v.extend(40u32.to_le_bytes());
    v.extend(SIZE.to_le_bytes());
    v.extend((SIZE * 2).to_le_bytes()); // image + mask
    v.extend([1, 0, 32, 0]);
    v.extend([0u8; 24]);
    v.extend(bgra);
    v.extend(mask);
    v
}

/// "Microsoft Edge" for msedge.exe: the exe's file description, else its name without ".exe".
pub fn display_name(path: &str) -> String {
    let file = path.rsplit('\\').next().unwrap_or(path);
    let stem = file.strip_suffix(".exe").unwrap_or(file).to_string();
    description(path).map(|d| d.trim().to_string()).filter(|d| !d.is_empty() && d.chars().count() <= 40).unwrap_or(stem)
}

fn description(path: &str) -> Option<String> {
    let file = HSTRING::from(path);
    unsafe {
        let size = GetFileVersionInfoSizeW(&file, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&file, 0, size, data.as_mut_ptr().cast()).ok()?;
        let value = |key: &str| {
            let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
            (VerQueryValueW(data.as_ptr().cast(), &HSTRING::from(key), &mut p, &mut len).as_bool() && !p.is_null() && len > 0).then_some((p as *const u16, len as usize))
        };
        let (lang, _) = value("\\VarFileInfo\\Translation")?;
        let (text, len) = value(&format!("\\StringFileInfo\\{:04x}{:04x}\\FileDescription", *lang, *lang.add(1)))?;
        Some(String::from_utf16_lossy(std::slice::from_raw_parts(text, len)).trim_end_matches('\0').to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_icon_and_name_of_a_windows_exe() {
        let explorer = format!(r"{}\explorer.exe", std::env::var("SystemRoot").unwrap());
        let ico = ico(&explorer).unwrap();
        assert_eq!(ico.len(), 22 + 40 + 64 * 64 * 4 + 64 * 64 / 8);
        assert_eq!(ico[..4], [0, 0, 1, 0]);
        assert!(ico[62..62 + 64 * 64 * 4].chunks_exact(4).any(|p| p[3] != 0), "not fully transparent");
        assert!(!display_name(&explorer).is_empty());
    }

    #[test]
    fn own_icon_loads() {
        for size in [16, 20, 32, 100] {
            assert_eq!(own_image(size)[..4], *b"\x89PNG");
        }
        assert!(own_image(100).len() > own_image(16).len());
        assert!(!own().is_invalid());
    }

    #[test]
    fn a_missing_exe_has_no_icon_and_keeps_its_file_name() {
        assert!(ico(r"C:\nope\game.exe").is_none());
        assert!(ico(&"x".repeat(400)).is_none());
        assert_eq!(display_name(r"C:\nope\game.exe"), "game");
    }
}

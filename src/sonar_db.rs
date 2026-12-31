//! Read-only access to GG's and Sonar's SQLite databases, using the SQLite that ships with
//! Windows (winsqlite3.dll), loaded at run time. Nothing is ever written to GG's files.

use crate::profiles::Profile;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_core::{PCSTR, w};

/// Sonar's "vad" numbers -> our channel ids.
fn channel(vad: &str) -> Option<&'static str> {
    match vad {
        "1" => Some("game"),
        "2" => Some("chat"),
        "3" => Some("mic"),
        "4" => Some("media"),
        "5" => Some("aux"),
        _ => None,
    }
}

fn gg_path(rel: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("ProgramData").unwrap_or_default()).join(r"SteelSeries\GG").join(rel)
}

type Open = unsafe extern "system" fn(*const c_char, *mut *mut c_void, c_int, *const c_char) -> c_int;
type Prepare = unsafe extern "system" fn(*mut c_void, *const c_char, c_int, *mut *mut c_void, *mut *const c_char) -> c_int;
type Step = unsafe extern "system" fn(*mut c_void) -> c_int;
type Count = unsafe extern "system" fn(*mut c_void) -> c_int;
type Text = unsafe extern "system" fn(*mut c_void, c_int) -> *const u8;
type Close = unsafe extern "system" fn(*mut c_void) -> c_int;

const SQLITE_OPEN_READONLY: c_int = 1;
const SQLITE_ROW: c_int = 100;

/// Run one query on a database opened read-only; every column comes back as text.
/// None if the file or winsqlite3.dll is missing or the query fails to prepare.
pub fn query(path: &Path, sql: &str) -> Option<Vec<Vec<String>>> {
    unsafe {
        if !path.exists() {
            return None;
        }
        let lib = LoadLibraryW(w!("winsqlite3.dll")).ok()?;
        macro_rules! f {
            ($name:literal, $t:ty) => {
                std::mem::transmute::<_, $t>(GetProcAddress(lib, PCSTR(concat!($name, "\0").as_ptr()))?)
            };
        }
        let open: Open = f!("sqlite3_open_v2", Open);
        let prepare: Prepare = f!("sqlite3_prepare_v2", Prepare);
        let step: Step = f!("sqlite3_step", Step);
        let count: Count = f!("sqlite3_column_count", Count);
        let text: Text = f!("sqlite3_column_text", Text);
        let finalize: Close = f!("sqlite3_finalize", Close);
        let close: Close = f!("sqlite3_close", Close);

        let file = CString::new(path.to_string_lossy().as_bytes()).ok()?;
        let sql = CString::new(sql).ok()?;
        let mut db = std::ptr::null_mut();
        if open(file.as_ptr(), &mut db, SQLITE_OPEN_READONLY, std::ptr::null()) != 0 {
            close(db);
            return None;
        }
        let mut stmt = std::ptr::null_mut();
        let mut rows = None;
        if prepare(db, sql.as_ptr(), -1, &mut stmt, std::ptr::null_mut()) == 0 {
            let mut out = Vec::new();
            while step(stmt) == SQLITE_ROW {
                out.push(
                    (0..count(stmt))
                        .map(|i| {
                            let t = text(stmt, i);
                            if t.is_null() { String::new() } else { CStr::from_ptr(t as *const c_char).to_string_lossy().into_owned() }
                        })
                        .collect(),
                );
            }
            rows = Some(out);
        }
        finalize(stmt);
        close(db);
        rows
    }
}

/// All Sonar profiles plus the id selected on each channel. None if Sonar's database is missing.
pub fn import() -> Option<(Vec<Profile>, Vec<(String, String)>)> {
    let db = gg_path(r"apps\sonar\db\database.db");
    let profiles = query(&db, "SELECT id, name, vad, is_preset, data FROM configs ORDER BY vad, is_preset, name")?
        .into_iter()
        .filter_map(|r| {
            let ch = channel(&r[2])?;
            let data = serde_json::value::RawValue::from_string(r[4].clone()).ok()?;
            Some(Profile { id: r[0].clone(), name: r[1].clone(), channel: ch.into(), preset: r[3] == "1", source: "sonar".into(), data })
        })
        .collect();
    let selected = query(&db, "SELECT vad, config_id FROM selected_config")?
        .into_iter()
        .filter_map(|r| Some((channel(&r[0])?.to_string(), r[1].clone())))
        .collect();
    Some((profiles, selected))
}

/// GG's active settings for the device with USB product id `pid` (its JSON), if GG has any.
pub fn gg_device_settings(pid: u16) -> Option<serde_json::Value> {
    let full = (0x1038u32 << 16) | pid as u32;
    let sql = format!(
        "SELECT c.settings FROM configurations c JOIN devices d ON d.id = c.device_id \
         WHERE c.active = 1 AND (d.connected_product_id = {full} OR d.product_id = {full}) LIMIT 1"
    );
    let rows = query(&gg_path(r"apps\engine\db\database.db"), &sql)?;
    serde_json::from_str(rows.first()?.first()?).ok()
}

/// Every configuration GG has for the device with USB product id `pid`: name and settings.
pub fn gg_configurations(pid: u16) -> Option<Vec<(String, serde_json::Value)>> {
    let full = (0x1038u32 << 16) | pid as u32;
    let sql = format!(
        "SELECT c.name, c.settings FROM configurations c JOIN devices d ON d.id = c.device_id \
         WHERE c.is_deleted = 0 AND (d.connected_product_id = {full} OR d.product_id = {full}) ORDER BY c.name"
    );
    let rows = query(&gg_path(r"apps\engine\db\database.db"), &sql)?;
    Some(rows.into_iter().filter_map(|r| Some((r[0].clone(), serde_json::from_str(&r[1]).ok()?))).collect())
}

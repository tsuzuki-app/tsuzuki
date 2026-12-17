//! Runs Tsuzuki when the user signs in to Windows, through the per-user `Run` registry key.
//! The registry is the source of truth, so the menu check always matches what Windows does.

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
};

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const VALUE: PCWSTR = w!("Tsuzuki");

/// Whether Tsuzuki starts when the user signs in.
pub fn is_enabled() -> bool {
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, None, KEY_QUERY_VALUE, &mut key)
            != ERROR_SUCCESS
        {
            return false;
        }
        let found = RegQueryValueExW(key, VALUE, None, None, None, None) == ERROR_SUCCESS;
        let _ = RegCloseKey(key);
        found
    }
}

/// Turns the start at sign-in on or off.
pub fn set_enabled(on: bool) -> Result<(), String> {
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, None, KEY_SET_VALUE, &mut key) != ERROR_SUCCESS
        {
            return Err("Could not open the startup list of this Windows user.".to_owned());
        }
        let status = if on {
            let exe = std::env::current_exe().map_err(|error| error.to_string())?;
            // Quoted, because the path may contain spaces.
            let command = format!("\"{}\"", exe.display());
            let mut units: Vec<u16> = command.encode_utf16().collect();
            units.push(0);
            let bytes: Vec<u8> = units.iter().flat_map(|unit| unit.to_le_bytes()).collect();
            RegSetValueExW(key, VALUE, None, REG_SZ, Some(&bytes))
        } else {
            let status = RegDeleteValueW(key, VALUE);
            // Already off is fine.
            if status.0 == 2 {
                ERROR_SUCCESS
            } else {
                status
            }
        };
        let _ = RegCloseKey(key);
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err("Could not change the startup setting.".to_owned())
        }
    }
}

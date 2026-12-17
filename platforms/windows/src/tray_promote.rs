//! Keeps the tray icon out of the overflow flyout. Windows 11 hides a new tray icon until the
//! user turns "Show in taskbar" on; the setting lives in
//! `HKCU\Control Panel\NotifyIconSettings\<id>`, which Windows creates once the icon first
//! appears, so the entry for this executable is found by its `ExecutablePath` and `IsPromoted`
//! is set. A user who later switches the icon off keeps that choice: it is only promoted when
//! the entry has no `IsPromoted` value yet.

use std::time::Duration;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_DWORD,
};

const ROOT: PCWSTR = w!("Control Panel\\NotifyIconSettings");

/// Promotes this executable's tray icon in the background; Windows registers the icon a moment
/// after it is added, so this retries for a few seconds.
pub fn promote_in_background() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let exe = exe.to_string_lossy().to_lowercase();
    let _ = std::thread::Builder::new()
        .name("tray-promote".into())
        .spawn(move || {
            for _ in 0..20 {
                if unsafe { promote(&exe) } {
                    return;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        });
}

/// Returns true once the entry was found (whether or not it needed a change).
unsafe fn promote(exe: &str) -> bool {
    let mut root = HKEY::default();
    if RegOpenKeyExW(HKEY_CURRENT_USER, ROOT, None, KEY_READ, &mut root) != ERROR_SUCCESS {
        return false;
    }
    let mut found = false;
    let mut index = 0;
    loop {
        let mut name = [0u16; 256];
        let mut length = name.len() as u32;
        let status = RegEnumKeyExW(
            root,
            index,
            Some(windows::core::PWSTR(name.as_mut_ptr())),
            &mut length,
            None,
            None,
            None,
            None,
        );
        if status != ERROR_SUCCESS {
            break;
        }
        index += 1;
        let mut entry = HKEY::default();
        if RegOpenKeyExW(
            root,
            PCWSTR(name.as_ptr()),
            None,
            KEY_READ | KEY_SET_VALUE,
            &mut entry,
        ) != ERROR_SUCCESS
        {
            continue;
        }
        if read_string(entry, w!("ExecutablePath")).is_some_and(|path| path.to_lowercase() == exe) {
            found = true;
            if !has_value(entry, w!("IsPromoted")) {
                let _ = RegSetValueExW(
                    entry,
                    w!("IsPromoted"),
                    None,
                    REG_DWORD,
                    Some(&1u32.to_le_bytes()),
                );
            }
        }
        let _ = RegCloseKey(entry);
    }
    let _ = RegCloseKey(root);
    found
}

unsafe fn has_value(key: HKEY, name: PCWSTR) -> bool {
    RegQueryValueExW(key, name, None, None, None, None) == ERROR_SUCCESS
}

unsafe fn read_string(key: HKEY, name: PCWSTR) -> Option<String> {
    let mut buffer = [0u16; 1024];
    let mut size = (buffer.len() * 2) as u32;
    let status = RegQueryValueExW(
        key,
        name,
        None,
        None,
        Some(buffer.as_mut_ptr().cast()),
        Some(&mut size),
    );
    if status != ERROR_SUCCESS {
        return None;
    }
    let units = (size as usize / 2).min(buffer.len());
    let text = String::from_utf16_lossy(&buffer[..units]);
    Some(text.trim_end_matches('\0').to_owned())
}

//! Opt-in access to Tsuzuki's OS secret store. No secrets are printed or written to reports.
//! The credentials are identified by the exact request endpoint, as in the desktop shells.

#[cfg(target_os = "macos")]
mod platform {
    use security_framework::passwords::{get_generic_password, set_generic_password};
    use std::fs::{File, OpenOptions};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;

    const SERVICE: &str = "org.tsuzuki.lab";

    pub fn get(key: &str) -> Option<String> {
        String::from_utf8(get_generic_password(SERVICE, key).ok()?).ok()
    }

    pub fn set(key: &str, secret: &str) -> Result<(), String> {
        set_generic_password(SERVICE, key, secret.as_bytes()).map_err(|error| {
            format!(
                "Could not update saved sign-in (Keychain error {}).",
                error.code()
            )
        })
    }

    // The app holds this same lock. Holding it across a run prevents refresh-token rotation
    // by the app and evaluator at the same time.
    pub struct Lock {
        _file: File,
    }

    pub fn lock() -> Result<Lock, String> {
        let paths =
            tsuzuki_core::AppPaths::for_current_user().ok_or("Cannot locate Tsuzuki settings.")?;
        std::fs::create_dir_all(&paths.config_dir).map_err(|e| e.to_string())?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(paths.config_dir.join(".instance.lock"))
            .map_err(|e| e.to_string())?;
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err("Quit Tsuzuki before using its saved ChatGPT sign-in in eval.".into());
        }
        Ok(Lock { _file: file })
    }
}

#[cfg(windows)]
mod platform {
    use windows::core::{w, HSTRING, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
    use windows::Win32::Security::Credentials::{
        CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_FLAGS, CRED_PERSIST_LOCAL_MACHINE,
        CRED_TYPE_GENERIC,
    };
    use windows::Win32::System::Threading::CreateMutexW;

    fn target(key: &str) -> String {
        format!("Tsuzuki:{key}")
    }

    pub fn get(key: &str) -> Option<String> {
        unsafe {
            let mut ptr = std::ptr::null_mut();
            CredReadW(
                &HSTRING::from(target(key)),
                CRED_TYPE_GENERIC,
                None,
                &mut ptr,
            )
            .ok()?;
            if ptr.is_null() {
                return None;
            }
            let credential = &*ptr;
            let size = credential.CredentialBlobSize as usize;
            let blob = credential.CredentialBlob;
            let value = if !blob.is_null() && size > 0 && size.is_multiple_of(2) {
                let bytes = std::slice::from_raw_parts(blob, size);
                let units: Vec<u16> = bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| u16::from_le_bytes(*pair))
                    .collect();
                String::from_utf16(&units).ok()
            } else {
                None
            };
            CredFree(ptr.cast());
            value
        }
    }

    pub fn set(key: &str, secret: &str) -> Result<(), String> {
        let mut target: Vec<u16> = target(key).encode_utf16().chain([0]).collect();
        let mut user: Vec<u16> = "Tsuzuki".encode_utf16().chain([0]).collect();
        let mut blob: Vec<u8> = secret.encode_utf16().flat_map(u16::to_le_bytes).collect();
        if blob.len() > 2560 {
            return Err("Saved sign-in exceeds the Credential Manager limit.".into());
        }
        let credential = CREDENTIALW {
            Flags: CRED_FLAGS(0),
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(target.as_mut_ptr()),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: PWSTR(user.as_mut_ptr()),
            ..Default::default()
        };
        unsafe { CredWriteW(&credential, 0) }
            .map_err(|_| "Could not update saved sign-in in Credential Manager.".into())
    }

    pub struct Lock(HANDLE);
    impl Drop for Lock {
        fn drop(&mut self) {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
    pub fn lock() -> Result<Lock, String> {
        let handle = unsafe { CreateMutexW(None, false, w!("Local\\Tsuzuki.SingleInstance")) }
            .map_err(|_| "Could not acquire Tsuzuki's instance lock.")?;
        let lock = Lock(handle);
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            return Err("Quit Tsuzuki before using its saved ChatGPT sign-in in eval.".into());
        }
        Ok(lock)
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod platform {
    pub fn get(_: &str) -> Option<String> {
        None
    }
    pub fn set(_: &str, _: &str) -> Result<(), String> {
        Err("Saved authentication is supported on macOS and Windows.".into())
    }
    pub struct Lock;
    pub fn lock() -> Result<Lock, String> {
        Err("Saved authentication is supported on macOS and Windows.".into())
    }
}

pub use platform::Lock;
pub fn lock_chatgpt() -> Result<Lock, String> {
    platform::lock()
}

/// Read only the particular endpoint requested by the engine. Never scan other credentials.
pub fn get(key: &str) -> Option<String> {
    if !key.starts_with("https://") {
        return None;
    }
    platform::get(key).filter(|secret| !secret.trim().is_empty())
}

// Only the sign-in refresh may update the store, not API key evaluation.
pub fn set_chatgpt(key: &str, secret: &str) -> Result<(), String> {
    if key != tsuzuki_core::CHATGPT_CREDENTIALS_KEY {
        return Err("Evaluation cannot modify other saved credentials.".into());
    }
    platform::set(key, secret)
}

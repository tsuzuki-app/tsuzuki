//! What the settings page needs from Windows: the Credential Manager for API keys, the start at
//! sign-in, the browser, the window, and the tray. The page's own logic is
//! `tsuzuki_core::settings_page::backend`, which the macOS shell uses too.

use crate::secrets::Secrets;
use std::sync::Arc;
use tsuzuki_core::settings_page::backend::Shell;
use tsuzuki_core::Engine;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};

pub struct WindowsShell {
    pub engine: Arc<Engine>,
    pub secrets: Arc<Secrets>,
    /// The window the page is in.
    pub window: isize,
}

impl Shell for WindowsShell {
    fn app_version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }

    fn secret_exists(&self, endpoint: &str) -> bool {
        self.secrets.exists(endpoint)
    }

    fn secret_set(&self, endpoint: &str, key: &str) -> Result<(), String> {
        self.secrets.set(endpoint, key)
    }

    fn secret_delete(&self, endpoint: &str) -> Result<(), String> {
        self.secrets.delete(endpoint)
    }

    fn autostart_enabled(&self) -> bool {
        // The registry is the truth, as for the tray menu.
        crate::autostart::is_enabled()
    }

    fn set_autostart(&self, enabled: bool) -> Result<(), String> {
        crate::autostart::set_enabled(enabled)
    }

    fn open_url(&self, url: &str) -> Result<(), String> {
        crate::app::open_url(url)
    }

    fn close_window(&self) -> Result<(), String> {
        // Posted, not sent: the page that asked is still running inside this window.
        unsafe {
            PostMessageW(
                Some(HWND(self.window as *mut _)),
                WM_CLOSE,
                Default::default(),
                Default::default(),
            )
        }
        .map_err(|error| error.to_string())
    }

    fn settings_changed(&self) {
        crate::tray::report_paused(self.engine.settings().paused);
    }

    fn chatgpt_verified(&self) {
        crate::tray::report_chatgpt_verified();
    }

    fn connection_verified(&self) {
        crate::tray::report_connection_verified();
    }

    fn needs_chatgpt_verification(&self) -> bool {
        crate::tray::needs_chatgpt_verification()
    }
}

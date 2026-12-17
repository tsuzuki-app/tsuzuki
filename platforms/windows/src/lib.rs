//! The Windows shell for Tsuzuki. It implements the core's `PlatformHost` with Win32 and UI
//! Automation and owns the tray icon, the prediction overlay, and the settings window.
//!
//! The modules that only compute (command line, language choice, geometry, notice text) build on
//! every platform so that their tests also run on Linux CI; the rest is Windows only.

pub mod capture_info;
pub mod capture_worker;
pub mod cli;
pub mod field_logic;
pub mod geometry;
pub mod ime_logic;
pub mod input_logic;
pub mod insert_logic;
pub mod language;
pub mod notification_logic;
pub mod overlay_logic;
pub mod presentation;
pub mod tray_status;

#[cfg(windows)]
mod app;
#[cfg(windows)]
mod autostart;
#[cfg(windows)]
mod demo;
#[cfg(windows)]
mod diag;
#[cfg(windows)]
mod field;
#[cfg(windows)]
mod host;
#[cfg(windows)]
mod input;
#[cfg(windows)]
mod insert;
#[cfg(windows)]
mod layered;
#[cfg(any(windows, test))]
mod memory_watch;
#[cfg(windows)]
mod notification;
#[cfg(windows)]
mod overlay;
#[cfg(windows)]
mod render;
#[cfg(windows)]
mod secrets;
#[cfg(windows)]
mod settings_shell;
#[cfg(windows)]
mod settings_window;
#[cfg(windows)]
mod strings;
#[cfg(all(test, windows))]
mod testing;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod tray_promote;
#[cfg(windows)]
mod ui;
#[cfg(windows)]
mod window_image;

#[cfg(windows)]
pub use app::run;

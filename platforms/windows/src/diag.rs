//! Console logging for `--log-to-console`, `--log-content`, and `--trace-native`.
//!
//! The program has no console of its own, so logging attaches to the parent console (or opens
//! one) unless standard output was already redirected to a file or a pipe.

use crate::cli::Options;
use log::{Level, LevelFilter, Log, Metadata, Record};
use windows::core::w;
use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Console::{
    AllocConsole, AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS,
    STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
};
use windows::Win32::System::SystemInformation::GetLocalTime;

/// Events that carry private text (the input and the candidate) use this target.
pub const CONTENT_TARGET: &str = tsuzuki_core::CONTENT_LOG_TARGET;
/// Events that show where the Windows side spends its time use this target.
pub const NATIVE_TARGET: &str = "tsuzuki::native";

struct Logger {
    content: bool,
    native: bool,
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        match metadata.target() {
            CONTENT_TARGET => self.content,
            NATIVE_TARGET => self.native,
            // Only this program's own events; libraries it uses stay quiet.
            target if target.starts_with("tsuzuki") => metadata.level() <= Level::Info,
            _ => false,
        }
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let now = unsafe { GetLocalTime() };
        println!(
            "{:02}:{:02}:{:02}.{:03} {}",
            now.wHour,
            now.wMinute,
            now.wSecond,
            now.wMilliseconds,
            record.args()
        );
    }

    fn flush(&self) {}
}

/// Starts logging when any logging option is set. Returns whether logging is on.
pub fn init(options: &Options) -> bool {
    let wanted = options.log_to_console
        || options.log_content
        || options.trace_native
        || options.diagnose_input;
    if !wanted {
        return false;
    }
    attach_console();
    let logger = Box::new(Logger {
        content: options.log_content,
        native: options.trace_native,
    });
    if log::set_boxed_logger(logger).is_ok() {
        log::set_max_level(LevelFilter::Trace);
    }
    true
}

/// Makes standard output work for a program without a console window.
pub fn attach_console() {
    unsafe {
        let usable = |handle: windows::core::Result<HANDLE>| {
            handle.is_ok_and(|handle| !handle.is_invalid() && !handle.0.is_null())
        };
        if usable(GetStdHandle(STD_OUTPUT_HANDLE)) {
            return;
        }
        if AttachConsole(ATTACH_PARENT_PROCESS).is_err() {
            let _ = AllocConsole();
        }
        if let Ok(console) = CreateFileW(
            w!("CONOUT$"),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        ) {
            let _ = SetStdHandle(STD_OUTPUT_HANDLE, console);
            let _ = SetStdHandle(STD_ERROR_HANDLE, console);
        }
    }
}

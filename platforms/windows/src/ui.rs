//! Runs closures on the UI thread. The core calls the host from its own threads, so everything
//! that touches a window is posted here and runs inside the message loop.

use std::collections::VecDeque;
use std::any::Any;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

/// Posted to the UI thread's window to run queued closures.
pub const WM_RUN: u32 = WM_APP + 2;

type Task = Box<dyn FnOnce() + Send>;

/// Runs `body`, which a native callback calls. A panic cannot unwind through the Win32 frames
/// below it: Rust aborts there, and Windows reports the exit as 0xC0000409. The panic is logged
/// instead, and `fallback` supplies the callback's result.
pub(crate) fn guarded<R>(what: &str, fallback: impl FnOnce() -> R, body: impl FnOnce() -> R) -> R {
    match catch_unwind(AssertUnwindSafe(body)) {
        Ok(result) => result,
        Err(payload) => {
            log::error!("{what} panicked: {}", panic_message(payload.as_ref()));
            fallback()
        }
    }
}

fn panic_message(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("an unknown panic")
}

pub struct Ui {
    window: AtomicIsize,
    queue: Mutex<VecDeque<Task>>,
}

impl Ui {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            window: AtomicIsize::new(0),
            queue: Mutex::new(VecDeque::new()),
        })
    }

    /// Sets the window that receives [`WM_RUN`]. Closures queued earlier run on the next message.
    pub fn attach(&self, window: HWND) {
        self.window.store(window.0 as isize, Ordering::SeqCst);
        self.wake();
    }

    /// Queues a closure for the UI thread. It never blocks.
    pub fn post(&self, task: impl FnOnce() + Send + 'static) {
        self.queue
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push_back(Box::new(task));
        self.wake();
    }

    /// Runs the queued closures. Call from the UI thread when [`WM_RUN`] arrives.
    pub fn drain(&self) {
        loop {
            let task = self
                .queue
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .pop_front();
            match task {
                // One failing closure must not stop the others, or take the process down.
                Some(task) => guarded("a UI task", || (), task),
                None => return,
            }
        }
    }

    fn wake(&self) {
        let window = self.window.load(Ordering::SeqCst);
        if window != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(window as *mut c_void)),
                    WM_RUN,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn a_panic_in_a_callback_becomes_the_fallback() {
        assert_eq!(guarded("test", || 7, || panic!("boom")), 7);
        assert_eq!(guarded("test", || 7, || 1), 1);
        assert_eq!(guarded("test", || 7, || std::panic::panic_any(5_u8)), 7);
    }

    #[test]
    fn a_panicking_task_does_not_stop_the_queue() {
        let ui = Ui::new();
        let ran = Arc::new(AtomicUsize::new(0));
        for fail in [false, true, false] {
            let ran = ran.clone();
            ui.post(move || {
                if fail {
                    panic!("task failed");
                }
                ran.fetch_add(1, Ordering::SeqCst);
            });
        }
        ui.drain();
        assert_eq!(ran.load(Ordering::SeqCst), 2);
    }
}

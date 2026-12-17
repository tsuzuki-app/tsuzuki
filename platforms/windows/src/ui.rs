//! Runs closures on the UI thread. The core calls the host from its own threads, so everything
//! that touches a window is posted here and runs inside the message loop.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

/// Posted to the UI thread's window to run queued closures.
pub const WM_RUN: u32 = WM_APP + 2;

type Task = Box<dyn FnOnce() + Send>;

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
                Some(task) => task(),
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

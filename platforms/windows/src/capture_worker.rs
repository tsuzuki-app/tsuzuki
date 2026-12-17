//! A single long-lived thread that owns some state and runs jobs on it, one at a time, with a
//! deadline for the caller.
//!
//! UI Automation calls cross into other processes and can hang in a provider that does not
//! answer. The shell keeps every such call on one thread (created once, so that its COM
//! apartment and `IUIAutomation` object are reused) and waits for it with a timeout. A late
//! answer goes to a reply channel whose receiver is gone and is dropped. While the thread is
//! still busy, a new job is refused at once instead of queueing behind the stuck one, so callers
//! never pile up.

use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

type Job<S> = Box<dyn FnOnce(&mut S) + Send>;

/// Why a job gave no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunError {
    /// An earlier job is still running; this one was not started.
    Busy,
    /// The job did not finish in time. It may still finish; its answer is dropped.
    TimedOut,
    /// The thread has ended, or the job panicked.
    Stopped,
}

pub struct Worker<S> {
    sender: Option<Sender<Job<S>>>,
    busy: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl<S: 'static> Worker<S> {
    /// Starts the thread and builds its state there with `init`. Fails when the thread cannot
    /// start or `init` fails.
    pub fn start(
        name: &str,
        init: impl FnOnce() -> Result<S, String> + Send + 'static,
    ) -> Result<Self, String> {
        let (sender, receiver) = mpsc::channel::<Job<S>>();
        let (ready_sender, ready) = mpsc::channel();
        let thread = thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let mut state = match init() {
                    Ok(state) => {
                        let _ = ready_sender.send(Ok(()));
                        state
                    }
                    Err(message) => {
                        let _ = ready_sender.send(Err(message));
                        return;
                    }
                };
                while let Ok(job) = receiver.recv() {
                    job(&mut state);
                }
                // The state (for example a COM apartment) is released on this thread.
                drop(state);
            })
            .map_err(|error| format!("could not start the {name} thread: {error}"))?;
        match ready.recv() {
            Ok(Ok(())) => Ok(Self {
                sender: Some(sender),
                busy: Arc::new(AtomicBool::new(false)),
                thread: Some(thread),
            }),
            Ok(Err(message)) => {
                let _ = thread.join();
                Err(message)
            }
            Err(_) => {
                let _ = thread.join();
                Err(format!("the {name} thread stopped while starting"))
            }
        }
    }

    /// Runs `job` on the thread and waits up to `timeout` for its result.
    pub fn run<R: Send + 'static>(
        &self,
        timeout: Duration,
        job: impl FnOnce(&mut S) -> R + Send + 'static,
    ) -> Result<R, RunError> {
        let sender = self.sender.as_ref().ok_or(RunError::Stopped)?;
        if self
            .busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(RunError::Busy);
        }
        let (reply, answer) = mpsc::sync_channel(1);
        let busy = self.busy.clone();
        let boxed: Job<S> = Box::new(move |state: &mut S| {
            let result = panic::catch_unwind(AssertUnwindSafe(|| job(state)));
            // Free before answering, so that a caller that got the answer can start the next
            // job at once.
            busy.store(false, Ordering::SeqCst);
            if let Ok(result) = result {
                // Fails when the caller gave up waiting; the late answer is dropped.
                let _ = reply.try_send(result);
            }
        });
        if sender.send(boxed).is_err() {
            self.busy.store(false, Ordering::SeqCst);
            return Err(RunError::Stopped);
        }
        match answer.recv_timeout(timeout) {
            Ok(result) => Ok(result),
            Err(RecvTimeoutError::Timeout) => Err(RunError::TimedOut),
            Err(RecvTimeoutError::Disconnected) => Err(RunError::Stopped),
        }
    }
}

impl<S> Drop for Worker<S> {
    fn drop(&mut self) {
        // Closing the channel ends the thread after its current job.
        drop(self.sender.take());
        if let Some(thread) = self.thread.take() {
            let deadline = Instant::now() + Duration::from_secs(2);
            while !thread.is_finished() {
                if Instant::now() >= deadline {
                    // Stuck in a job; leave it rather than hang the caller.
                    return;
                }
                thread::sleep(Duration::from_millis(5));
            }
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::Receiver;
    use std::sync::Mutex;

    const SHORT: Duration = Duration::from_millis(100);
    const LONG: Duration = Duration::from_secs(5);

    #[test]
    fn runs_jobs_on_one_thread_with_its_state() {
        let worker = Worker::start("test-worker", || Ok(0_u32)).unwrap();
        let first = worker
            .run(LONG, |count: &mut u32| {
                *count += 1;
                (*count, thread::current().id())
            })
            .unwrap();
        let second = worker
            .run(LONG, |count: &mut u32| {
                *count += 1;
                (*count, thread::current().id())
            })
            .unwrap();
        assert_eq!(first.0, 1);
        assert_eq!(second.0, 2);
        assert_eq!(first.1, second.1);
        assert_ne!(first.1, thread::current().id());
    }

    #[test]
    fn init_runs_on_the_worker_thread_and_can_fail() {
        let error = Worker::<()>::start("test-worker", || Err("no automation".into()));
        assert_eq!(error.err().as_deref(), Some("no automation"));
        let worker = Worker::start("test-worker", || Ok(thread::current().id())).unwrap();
        let init_thread = worker.run(LONG, |id: &mut thread::ThreadId| *id).unwrap();
        let job_thread = worker
            .run(LONG, |_: &mut _| thread::current().id())
            .unwrap();
        assert_eq!(init_thread, job_thread);
    }

    type Gate = Arc<Mutex<Receiver<()>>>;

    /// A worker whose next job blocks until the test releases it.
    fn blocked_worker() -> (Worker<Gate>, Sender<()>) {
        let (release, gate) = mpsc::channel::<()>();
        let gate = Arc::new(Mutex::new(gate));
        let worker = Worker::start("test-worker", move || Ok(gate)).unwrap();
        (worker, release)
    }

    #[test]
    fn a_stuck_job_times_out_and_later_jobs_return_busy_quickly() {
        let (worker, release) = blocked_worker();
        let started = Instant::now();
        let result = worker.run(SHORT, |gate: &mut Gate| {
            let _ = gate.lock().unwrap().recv();
            "late"
        });
        assert_eq!(result, Err(RunError::TimedOut));
        assert!(started.elapsed() >= SHORT);
        let started = Instant::now();
        assert_eq!(worker.run(LONG, |_| "next"), Err(RunError::Busy));
        assert!(started.elapsed() < SHORT, "a busy worker refuses at once");

        // Once the stuck job ends, its late answer is dropped and new jobs run again.
        release.send(()).unwrap();
        let deadline = Instant::now() + LONG;
        loop {
            match worker.run(LONG, |_| "next") {
                Ok(answer) => {
                    assert_eq!(answer, "next");
                    break;
                }
                Err(RunError::Busy) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(5))
                }
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[test]
    fn a_panicking_job_does_not_end_the_thread() {
        let worker = Worker::start("test-worker", || Ok(())).unwrap();
        let result: Result<(), RunError> = worker.run(LONG, |_| panic!("provider vanished"));
        assert_eq!(result, Err(RunError::Stopped));
        assert_eq!(worker.run(LONG, |_| 5), Ok(5));
    }

    #[test]
    fn dropping_a_stuck_worker_does_not_hang() {
        let (worker, release) = blocked_worker();
        let result = worker.run(SHORT, |gate: &mut Gate| {
            let _ = gate.lock().unwrap().recv();
        });
        assert_eq!(result, Err(RunError::TimedOut));
        let started = Instant::now();
        drop(worker);
        assert!(started.elapsed() < LONG);
        drop(release);
    }
}

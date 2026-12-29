//! Progress reporting. Workers only touch atomics; the interface is woken through a callback at
//! most a few times per second instead of polling.

use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

type Waker = Arc<dyn Fn() + Send + Sync>;

pub struct Progress {
    done: AtomicU64,
    total: AtomicU64,
    cancelled: AtomicBool,
    text: Mutex<String>,
    waker: Mutex<Option<Waker>>,
    started: Instant,
    last_wake_ms: AtomicU64,
}

impl Default for Progress {
    fn default() -> Self {
        Self {
            done: AtomicU64::new(0),
            total: AtomicU64::new(0),
            cancelled: AtomicBool::new(false),
            text: Mutex::new(String::new()),
            waker: Mutex::new(None),
            started: Instant::now(),
            last_wake_ms: AtomicU64::new(0),
        }
    }
}

impl Progress {
    pub fn set_waker(&self, waker: impl Fn() + Send + Sync + 'static) {
        *self.waker.lock() = Some(Arc::new(waker));
    }

    /// Starts a new phase with `total` units of work. `total == 0` means unknown.
    pub fn begin(&self, text: impl Into<String>, total: u64) {
        *self.text.lock() = text.into();
        self.done.store(0, Ordering::Relaxed);
        self.total.store(total, Ordering::Relaxed);
        self.wake(true);
    }

    pub fn add_total(&self, amount: u64) {
        self.total.fetch_add(amount, Ordering::Relaxed);
    }

    pub fn advance(&self, amount: u64) {
        self.done.fetch_add(amount, Ordering::Relaxed);
        self.wake(false);
    }

    pub fn set_text(&self, text: impl Into<String>) {
        *self.text.lock() = text.into();
        self.wake(true);
    }

    pub fn finish(&self) {
        self.begin("", 0);
    }

    pub fn text(&self) -> String {
        self.text.lock().clone()
    }

    /// `None` while idle or when the amount of work is unknown.
    pub fn fraction(&self) -> Option<f32> {
        let total = self.total.load(Ordering::Relaxed);
        (total > 0).then(|| (self.done.load(Ordering::Relaxed) as f32 / total as f32).min(1.0))
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.wake(true);
    }

    pub fn reset_cancel(&self) {
        self.cancelled.store(false, Ordering::Release);
    }

    #[inline]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    fn wake(&self, force: bool) {
        let now = self.started.elapsed().as_millis() as u64;
        let last = self.last_wake_ms.load(Ordering::Relaxed);
        if !force && now.saturating_sub(last) < 100 {
            return;
        }
        self.last_wake_ms.store(now, Ordering::Relaxed);
        let waker = self.waker.lock().clone();
        if let Some(waker) = waker {
            waker();
        }
    }
}

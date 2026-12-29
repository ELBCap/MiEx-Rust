//! Work that takes longer than a frame.

use crate::util::progress::Progress;
use eframe::egui::Context;
use parking_lot::{Condvar, Mutex};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

/// Runs one long job at a time and hands its result to the interface.
pub struct Jobs<T> {
    ctx: Context,
    pub progress: Arc<Progress>,
    /// What is running, for the status bar.
    pub running: Option<Running>,
    sender: Sender<Option<T>>,
    results: Receiver<Option<T>>,
}

pub struct Running {
    pub title: String,
    pub can_cancel: bool,
}

impl<T: Send + 'static> Jobs<T> {
    pub fn new(ctx: Context) -> Self {
        let (sender, results) = channel();
        let progress = Arc::new(Progress::default());
        let waker = ctx.clone();
        progress.set_waker(move || waker.request_repaint());
        Self { ctx, progress, running: None, sender, results }
    }

    pub fn context(&self) -> Context {
        self.ctx.clone()
    }

    pub fn is_idle(&self) -> bool {
        self.running.is_none()
    }

    /// Does nothing if another job is still running; callers disable their controls meanwhile.
    pub fn start(&mut self, title: &str, can_cancel: bool, job: impl FnOnce(&Progress) -> T + Send + 'static) {
        if self.running.is_some() {
            return;
        }
        self.running = Some(Running { title: title.to_owned(), can_cancel });
        self.progress.reset_cancel();
        let (progress, sender, ctx) = (self.progress.clone(), self.sender.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            // The panic hook has already logged the reason.
            let result = catch_unwind(AssertUnwindSafe(|| job(&progress))).ok();
            progress.finish();
            let _ = sender.send(result);
            ctx.request_repaint();
        });
    }

    /// The result of the job that ended since the last call. `Some(None)` if it crashed.
    pub fn poll(&mut self) -> Option<Option<T>> {
        let result = self.results.try_recv().ok()?;
        self.running = None;
        Some(result)
    }
}

struct Slot<I, O> {
    input: Option<I>,
    output: Option<O>,
    closed: bool,
}

/// Answers only the latest question, on its own thread.
pub struct Latest<I, O> {
    shared: Arc<(Mutex<Slot<I, O>>, Condvar)>,
}

impl<I: Send + 'static, O: Send + 'static> Latest<I, O> {
    pub fn new(ctx: Context, mut answer: impl FnMut(I) -> O + Send + 'static) -> Self {
        let slot = Slot { input: None, output: None, closed: false };
        let shared = Arc::new((Mutex::new(slot), Condvar::new()));
        let worker = shared.clone();
        std::thread::spawn(move || {
            let (slot, wake) = &*worker;
            loop {
                let input = {
                    let mut slot = slot.lock();
                    loop {
                        if slot.closed {
                            return;
                        }
                        match slot.input.take() {
                            Some(input) => break input,
                            None => wake.wait(&mut slot),
                        }
                    }
                };
                let output = answer(input);
                slot.lock().output = Some(output);
                ctx.request_repaint();
            }
        });
        Self { shared }
    }

    pub fn ask(&self, input: I) {
        self.shared.0.lock().input = Some(input);
        self.shared.1.notify_one();
    }

    pub fn poll(&self) -> Option<O> {
        self.shared.0.lock().output.take()
    }
}

impl<I, O> Drop for Latest<I, O> {
    fn drop(&mut self) {
        self.shared.0.lock().closed = true;
        self.shared.1.notify_one();
    }
}

/// A value that is being computed on another thread.
pub struct Fetch<T> {
    slot: Arc<Mutex<Option<T>>>,
    value: Option<T>,
}

impl<T: Send + 'static> Fetch<T> {
    /// Never has a value.
    pub fn empty() -> Self {
        Self { slot: Arc::default(), value: None }
    }

    pub fn start(ctx: &Context, compute: impl FnOnce() -> T + Send + 'static) -> Self {
        let slot = Arc::new(Mutex::new(None));
        let (target, ctx) = (slot.clone(), ctx.clone());
        std::thread::spawn(move || {
            *target.lock() = Some(compute());
            ctx.request_repaint();
        });
        Self { slot, value: None }
    }

    /// The value once it is there. Call `update` first in every frame.
    pub fn get(&self) -> Option<&T> {
        self.value.as_ref()
    }

    pub fn get_mut(&mut self) -> Option<&mut T> {
        self.update();
        self.value.as_mut()
    }

    pub fn update(&mut self) {
        if self.value.is_none() {
            self.value = self.slot.lock().take();
        }
    }

    pub fn take(&mut self) -> Option<T> {
        self.update();
        self.value.take()
    }
}

//! Logging to stdout, an optional log file and a ring buffer that the interface shows.
//! Repeated errors are only reported once, so a broken block cannot flood the log.

use parking_lot::Mutex;
use rustc_hash::FxHashSet;
use std::collections::VecDeque;
use std::fmt::Display;
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Warning,
    Error,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub level: Level,
    pub text: String,
}

const MAX_ENTRIES: usize = 5000;

struct State {
    entries: VecDeque<Entry>,
    seen: FxHashSet<String>,
    file: Option<File>,
    listener: Option<Box<dyn Fn() + Send>>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static REVISION: AtomicU64 = AtomicU64::new(0);

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut guard = STATE.lock();
    f(guard.get_or_insert_with(|| State {
        entries: VecDeque::new(),
        seen: FxHashSet::default(),
        file: None,
        listener: None,
    }))
}

pub fn set_file(path: &Path) -> std::io::Result<()> {
    let file = File::create(path)?;
    with_state(|s| s.file = Some(file));
    Ok(())
}

/// Called (outside of any render loop) every time an entry is added.
pub fn set_listener(listener: impl Fn() + Send + 'static) {
    with_state(|s| s.listener = Some(Box::new(listener)));
}

/// Increases with every entry, so that a viewer knows when to refresh.
pub fn revision() -> u64 {
    REVISION.load(Ordering::Relaxed)
}

pub fn entries() -> Vec<Entry> {
    with_state(|s| s.entries.iter().cloned().collect())
}

pub fn clear() {
    with_state(|s| s.entries.clear());
    REVISION.fetch_add(1, Ordering::Relaxed);
}

/// Forget which errors were already reported. Called when a new world is opened.
pub fn reset_seen() {
    with_state(|s| s.seen.clear());
}

fn push(level: Level, text: String) {
    with_state(|s| {
        let prefix = match level {
            Level::Info => "",
            Level::Warning => "Warning: ",
            Level::Error => "Error: ",
        };
        let line = format!("{prefix}{text}");
        let _ = writeln!(std::io::stdout().lock(), "{line}");
        if let Some(file) = &mut s.file {
            let _ = writeln!(file, "{line}");
        }
        if s.entries.len() == MAX_ENTRIES {
            s.entries.pop_front();
        }
        s.entries.push_back(Entry { level, text });
        REVISION.fetch_add(1, Ordering::Relaxed);
        if let Some(listener) = &s.listener {
            listener();
        }
    });
}

pub fn info(text: impl Display) {
    push(Level::Info, text.to_string());
}

pub fn warn(text: impl Display) {
    push(Level::Warning, text.to_string());
}

pub fn error(text: impl Display) {
    push(Level::Error, text.to_string());
}

/// Reports `text` as a warning the first time it is seen.
pub fn warn_once(text: impl Display) {
    let text = text.to_string();
    if with_state(|s| s.seen.insert(text.clone())) {
        push(Level::Warning, text);
    }
}

/// Reports `text` as an error the first time it is seen.
pub fn error_once(text: impl Display) {
    let text = text.to_string();
    if with_state(|s| s.seen.insert(text.clone())) {
        push(Level::Error, text);
    }
}

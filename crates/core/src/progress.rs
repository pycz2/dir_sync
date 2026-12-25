//! Counters that a worker updates and the interface reads.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

#[derive(Debug, Default)]
pub struct Progress {
    /// Entries found while walking, for each side.
    pub found: [AtomicU64; 2],
    pub files_done: AtomicU64,
    pub files_total: AtomicU64,
    pub bytes_done: AtomicU64,
    pub bytes_total: AtomicU64,
    /// The walk is over and the totals are known.
    pub measured: AtomicBool,
    current: Mutex<String>,
    stop: AtomicBool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub found: [u64; 2],
    pub files_done: u64,
    pub files_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub measured: bool,
    pub current: String,
}

impl Snapshot {
    /// Share of the finished work, 0 to 1. `None` while the total is unknown.
    pub fn fraction(&self) -> Option<f32> {
        if !self.measured {
            return None;
        }
        // A file counts as a few kilobytes, so many small files move the bar too.
        const FILE_WEIGHT: u64 = 16 * 1024;
        let total = self.bytes_total + self.files_total * FILE_WEIGHT;
        let done = self.bytes_done + self.files_done * FILE_WEIGHT;
        if total == 0 {
            return Some(1.0);
        }
        Some((done as f64 / total as f64).min(1.0) as f32)
    }
}

impl Progress {
    pub fn stop(&self) {
        self.stop.store(true, Relaxed);
    }

    pub fn stopped(&self) -> bool {
        self.stop.load(Relaxed)
    }

    pub fn set_current(&self, text: String) {
        *self.current.lock().unwrap() = text;
    }

    pub fn set_totals(&self, files: u64, bytes: u64) {
        self.files_total.store(files, Relaxed);
        self.bytes_total.store(bytes, Relaxed);
        self.measured.store(true, Relaxed);
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            found: [self.found[0].load(Relaxed), self.found[1].load(Relaxed)],
            files_done: self.files_done.load(Relaxed),
            files_total: self.files_total.load(Relaxed),
            bytes_done: self.bytes_done.load(Relaxed),
            bytes_total: self.bytes_total.load(Relaxed),
            measured: self.measured.load(Relaxed),
            current: self.current.lock().unwrap().clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fraction_needs_totals() {
        let p = Progress::default();
        assert_eq!(p.snapshot().fraction(), None);
        p.set_totals(0, 0);
        assert_eq!(p.snapshot().fraction(), Some(1.0));
        p.set_totals(2, 0);
        p.files_done.store(1, Relaxed);
        assert_eq!(p.snapshot().fraction(), Some(0.5));
        p.set_current("x".into());
        assert_eq!(p.snapshot().current, "x");
        assert!(!p.stopped());
        p.stop();
        assert!(p.stopped());
    }
}

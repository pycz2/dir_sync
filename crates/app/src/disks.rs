//! Keeps an eye on the two folders: are they there and how much space is left.
//!
//! A network disk that has gone away can hold up such a question for minutes,
//! so while the window is open the question is asked in another thread.

use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use dir_sync_core::fsutil::free_space;
use dir_sync_core::model::Side;

pub const EVERY: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Seen {
    present: [bool; 2],
    free: [Option<u64>; 2],
}

impl Seen {
    fn look(roots: [&Path; 2]) -> Self {
        let present = roots.map(Path::is_dir);
        Self {
            present,
            // Windows answers for a missing folder too, with the space of its disk.
            free: [0, 1].map(|i| present[i].then(|| free_space(roots[i])).flatten()),
        }
    }
}

pub struct Disks {
    seen: Seen,
    asked: Option<Receiver<Seen>>,
    next: Instant,
}

impl Disks {
    /// Waits for the answer.
    pub fn look(roots: [&Path; 2]) -> Self {
        Self {
            seen: Seen::look(roots),
            asked: None,
            next: Instant::now() + EVERY,
        }
    }

    /// Takes the latest answer and asks again when it is time. Never waits.
    pub fn poll(&mut self, roots: [&Path; 2]) {
        if let Some(answer) = self.asked.as_ref().map(Receiver::try_recv) {
            if let Ok(seen) = answer {
                self.seen = seen;
                self.asked = None;
                self.next = Instant::now() + EVERY;
            }
        } else if Instant::now() >= self.next {
            let (sender, receiver) = channel();
            let roots = roots.map(Path::to_owned);
            thread::spawn(move || {
                let _ = sender.send(Seen::look(roots.each_ref().map(|r| r.as_path())));
            });
            self.asked = Some(receiver);
        }
    }

    pub fn missing(&self) -> Option<Side> {
        Side::BOTH
            .into_iter()
            .find(|side| !self.seen.present[side.index()])
    }

    pub fn free(&self, side: Side) -> Option<u64> {
        self.seen.free[side.index()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_a_folder_that_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let (left, right) = (dir.path().join("l"), dir.path().join("r"));
        std::fs::create_dir(&left).unwrap();
        let mut disks = Disks::look([&left, &right]);
        assert_eq!(disks.missing(), Some(Side::Right));
        assert!(disks.free(Side::Left).is_some());
        assert_eq!(disks.free(Side::Right), None);
        std::fs::create_dir(&right).unwrap();
        disks.poll([&left, &right]);
        assert_eq!(disks.missing(), Some(Side::Right), "it is not time yet");
        disks.next = Instant::now();
        while disks.missing().is_some() {
            disks.poll([&left, &right]);
            thread::yield_now();
        }
        assert!(disks.free(Side::Right).is_some());
    }
}

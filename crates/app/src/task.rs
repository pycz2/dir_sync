//! Work that runs in background threads.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use dir_sync_core::hash::HashStore;
use dir_sync_core::jobs::Job;
use dir_sync_core::model::Tree;
use dir_sync_core::progress::{Progress, Snapshot};
use dir_sync_core::store::{Info, Library, Session, StoreError};
use dir_sync_core::sync::{self, Pause, Setup, Sink, Start, Stop};

/// Deeply nested folders need more than the usual two megabytes.
const STACK: usize = 64 * 1024 * 1024;

pub struct Task<T> {
    pub progress: Arc<Progress>,
    thread: Option<JoinHandle<T>>,
}

impl<T: Send + 'static> Task<T> {
    pub fn spawn(work: impl FnOnce(&Progress) -> T + Send + 'static) -> Self {
        let progress = Arc::new(Progress::default());
        let shared = progress.clone();
        let thread = thread::Builder::new()
            .stack_size(STACK)
            .spawn(move || work(&shared))
            .expect("the system can start a thread");
        Self {
            progress,
            thread: Some(thread),
        }
    }

    pub fn is_over(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Waits for the result. `None` if it was taken before.
    pub fn take(&mut self) -> Option<T> {
        let thread = self.thread.take()?;
        Some(
            thread
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
        )
    }
}

impl<T> Drop for Task<T> {
    /// Nothing may keep working on the files after the window is gone.
    fn drop(&mut self) {
        self.progress.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Saves job updates and passes them on to the interface.
struct Reporter {
    session: Session,
    updates: Sender<(usize, Job)>,
}

impl Sink for Reporter {
    fn update(&mut self, index: usize, job: &Job) -> Result<(), StoreError> {
        let _ = self.updates.send((index, job.clone()));
        self.session.save_job(job)
    }
}

pub struct CopyTask {
    task: Task<Result<(), Stop>>,
    updates: Receiver<(usize, Job)>,
    pub rate: Rate,
    pub stopping: bool,
    /// Keeps the computer from falling asleep.
    _awake: Option<keepawake::KeepAwake>,
}

impl CopyTask {
    /// Runs `jobs`. The session file is opened a second time, because the
    /// interface keeps using its own connection.
    pub fn start(
        library: &Library,
        info: &Info,
        tree: Arc<Tree>,
        hashes: Arc<dyn HashStore + Send + Sync>,
        mut jobs: Vec<Job>,
        start: Start,
        run_name: String,
    ) -> Result<Self, StoreError> {
        let session = library.load(&info.id)?;
        let info = info.clone();
        let (updates, receiver) = channel();
        let task = Task::spawn(move |progress| {
            let mut reporter = Reporter { session, updates };
            let saved = reporter.session.save_jobs(&jobs);
            saved.map_err(|e| Stop {
                why: Pause::Store(e.0),
                recheck: start != Start::Normal,
            })?;
            let setup = Setup {
                tree: &tree,
                left: info.left.as_ref(),
                right: info.right.as_ref(),
                session: &info.id,
                backup: info.backup.then_some(run_name.as_str()),
                verify: info.verify,
                start,
                progress,
                hashes: hashes.as_ref(),
            };
            sync::run(&setup, &mut jobs, &mut reporter)
        });
        let awake = keepawake::Builder::default()
            .idle(true)
            .reason("Copying files")
            .app_name("Dir Sync")
            .app_reverse_domain("io.github.pycz2.dir_sync")
            .create()
            .ok();
        Ok(Self {
            task,
            updates: receiver,
            rate: Rate::default(),
            stopping: false,
            _awake: awake,
        })
    }

    pub fn stop(&mut self) {
        self.stopping = true;
        self.task.progress.stop();
    }

    pub fn snapshot(&self) -> Snapshot {
        self.task.progress.snapshot()
    }

    /// Jobs that changed since the last call.
    pub fn updates(&self) -> Vec<(usize, Job)> {
        self.updates.try_iter().collect()
    }

    pub fn result(&mut self) -> Option<Result<(), Stop>> {
        if self.task.is_over() {
            self.task.take()
        } else {
            None
        }
    }

    pub fn finish_now(&mut self) -> Option<Result<(), Stop>> {
        self.stop();
        self.task.take()
    }
}

/// Speed over the last few seconds.
#[derive(Default)]
pub struct Rate {
    points: VecDeque<(Instant, u64, f32)>,
}

const WINDOW: Duration = Duration::from_secs(10);

impl Rate {
    pub fn add(&mut self, now: Instant, progress: &Snapshot) {
        let done = progress.fraction().unwrap_or(0.0);
        self.points.push_back((now, progress.bytes_done, done));
        while self.points.len() > 2 && now - self.points[0].0 > WINDOW {
            self.points.pop_front();
        }
    }

    /// Bytes per second, and seconds until the end. `None` while it is too early.
    pub fn estimate(&self) -> Option<(f64, f64)> {
        let (first, last) = (self.points.front()?, self.points.back()?);
        let seconds = (last.0 - first.0).as_secs_f64();
        let gained = f64::from(last.2 - first.2);
        if seconds < 1.0 || gained <= 0.0 {
            return None;
        }
        let speed = last.1.saturating_sub(first.1) as f64 / seconds;
        Some((speed, f64::from(1.0 - last.2) / (gained / seconds)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_and_early_exit() {
        let mut task = Task::spawn(|_| 5);
        assert_eq!(task.take(), Some(5));
        assert_eq!(task.take(), None);
        assert!(task.is_over());
        // Dropping an endless task stops it.
        let task = Task::spawn(|progress| {
            while !progress.stopped() {
                thread::yield_now();
            }
        });
        assert!(!task.is_over());
        drop(task);
    }

    #[test]
    #[should_panic(expected = "trouble")]
    fn panics_are_passed_on() {
        Task::spawn(|_| panic!("trouble")).take();
    }

    #[test]
    fn rate_needs_a_second_and_forgets_the_past() {
        let start = Instant::now();
        let at = |bytes_done| Snapshot {
            bytes_done,
            bytes_total: 1000,
            measured: true,
            ..Snapshot::default()
        };
        let mut rate = Rate::default();
        assert_eq!(rate.estimate(), None);
        rate.add(start, &at(0));
        rate.add(start + Duration::from_millis(500), &at(50));
        assert_eq!(rate.estimate(), None);
        rate.add(start + Duration::from_secs(2), &at(200));
        let (speed, left) = rate.estimate().unwrap();
        assert!((speed - 100.0).abs() < 0.1);
        assert!((left - 8.0).abs() < 0.1);
        for s in 3..30 {
            rate.add(start + Duration::from_secs(s), &at(200 + s));
        }
        assert!((rate.estimate().unwrap().0 - 1.0).abs() < 0.1);
    }
}

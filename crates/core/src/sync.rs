//! Carries out jobs one by one.
//!
//! A copy is written to a temporary file next to its target and gets its real
//! name only when it is complete. Any error leaves the original files alone.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use crate::fsutil::{flush_disk, make_dirs, volume_id};
use crate::glob::{BACKUP_DIR, part_name};
use crate::hash::{self, BLOCK, Hash, HashStore, read_full, same_start};
use crate::jobs::{Job, JobKind, JobState, SkipReason, Tally};
use crate::model::{Meta, NO_NODE, NodeId, Side, Tree};
use crate::progress::Progress;
use crate::scan::meta_of;
use crate::store::{StoreError, now};

/// Large files are flushed to the disk, and their progress saved, this often.
const FLUSH_EVERY: u64 = 64 * 1024 * 1024;
/// Small files are flushed together this often.
const FLUSH_PAUSE: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 30_000 });
/// After a crash, jobs finished in this many last seconds are checked again.
/// Older ones were flushed for certain, because every flush ends before the
/// next job does.
const RECHECK_SECONDS: i64 = 60;

/// What is known about the time before this run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    /// Nothing special.
    Normal,
    /// The last run ended without a proper stop, or the disk could not keep
    /// the data. The latest copies have to be checked.
    AfterCrash,
    /// The same, and the user has said that an empty root folder is the right one.
    Emptied,
}

pub struct Setup<'a> {
    pub tree: &'a Tree,
    pub left: &'a Path,
    pub right: &'a Path,
    /// Short unique text for temporary file names.
    pub session: &'a str,
    /// Folder name for replaced files, or `None` to drop them.
    pub backup: Option<&'a str>,
    pub verify: bool,
    pub start: Start,
    pub progress: &'a Progress,
    /// Has to forget the hashes of files that get new content.
    pub hashes: &'a dyn HashStore,
}

/// Why the run stopped before the end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pause {
    User,
    /// The root folder is gone or belongs to another volume now.
    RootGone(Side),
    /// The root folder has none of the compared entries.
    RootEmpty(Side),
    DiskFull(Side),
    /// The disk took the data but could not keep it.
    WriteFailed(Side, String),
    /// The session file could not be written.
    Store(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stop {
    pub why: Pause,
    /// The latest copies may be damaged, so the next run must not be `Normal`.
    pub recheck: bool,
}

/// Receives every change of a job.
pub trait Sink {
    fn update(&mut self, index: usize, job: &Job) -> Result<(), StoreError>;

    /// Called before each block is written. Tests use it to cause failures.
    fn before_write(&mut self, _written: u64) -> io::Result<()> {
        Ok(())
    }

    /// Puts everything written to the disk of `root` on it. Tests make it fail.
    fn flush(&mut self, root: &Path) -> io::Result<()> {
        flush_disk(root)
    }
}

enum Fail {
    Skip(SkipReason),
    Pause(Pause),
}

impl From<StoreError> for Fail {
    fn from(err: StoreError) -> Self {
        Fail::Pause(Pause::Store(err.0))
    }
}

type Step<T = ()> = Result<T, Fail>;

/// Runs all pending jobs. `Ok` means that none are left.
pub fn run(setup: &Setup, jobs: &mut [Job], sink: &mut dyn Sink) -> Result<(), Stop> {
    let mut runner = Runner {
        volumes: [0; 2],
        setup,
        sink,
        recheck: setup.start != Start::Normal,
        emptied: [false; 2],
        unflushed: [false; 2],
        flush_failed: false,
        flushed_at: Instant::now(),
    };
    let result = run_all(&mut runner, jobs);
    // The system reports lost data only once, so a second try would hide it.
    let flushed = if runner.flush_failed {
        Ok(())
    } else {
        runner.flush()
    };
    result.and(flushed).map_err(|why| Stop {
        why,
        recheck: runner.recheck || runner.flush_failed,
    })
}

fn run_all(runner: &mut Runner, jobs: &mut [Job]) -> Result<(), Pause> {
    let setup = runner.setup;
    let tally = Tally::of(jobs);
    let progress = setup.progress;
    progress
        .files_done
        .store(tally.done + tally.skipped, Relaxed);
    progress.bytes_done.store(tally.bytes_done, Relaxed);
    progress.set_totals(tally.total, tally.bytes_total);

    runner.check_roots(jobs)?;
    if runner.recheck {
        runner.recheck(jobs)?;
        runner.recheck = false;
    }
    for (index, job) in jobs.iter_mut().enumerate() {
        if !job.is_pending() {
            continue;
        }
        if progress.stopped() {
            return Err(Pause::User);
        }
        progress.set_current(setup.tree.display_path(job.node));
        let before = progress.bytes_done.load(Relaxed) - job.written;
        let result = runner.job(index, job);
        job.state = match result {
            Ok(()) => JobState::Done,
            Err(Fail::Skip(reason)) => {
                job.written = 0;
                JobState::Skipped(reason)
            }
            Err(Fail::Pause(pause)) => {
                // The pause matters more than a failure to note it down.
                let _ = runner.sink.update(index, job);
                return Err(pause);
            }
        };
        job.finished_at = now();
        let done = if job.state == JobState::Done {
            runner.unflushed[job.source.other().index()] = true;
            job.size
        } else {
            0
        };
        progress.bytes_done.store(before + done, Relaxed);
        progress.files_done.fetch_add(1, Relaxed);
        runner
            .sink
            .update(index, job)
            .map_err(|e| Pause::Store(e.0))?;
        runner.flush_in_time()?;
    }
    Ok(())
}

struct Runner<'a, 'b> {
    setup: &'a Setup<'a>,
    sink: &'b mut dyn Sink,
    volumes: [u64; 2],
    /// The latest copies of the last run still have to be checked.
    recheck: bool,
    /// Sides where the root folder is empty and the user has agreed to that.
    emptied: [bool; 2],
    /// Sides with new files that may not be on the disk yet.
    unflushed: [bool; 2],
    flush_failed: bool,
    flushed_at: Instant,
}

struct Places {
    source: PathBuf,
    target: PathBuf,
    part: PathBuf,
}

fn root<'a>(setup: &Setup<'a>, side: Side) -> &'a Path {
    match side {
        Side::Left => setup.left,
        Side::Right => setup.right,
    }
}

fn part_path(setup: &Setup, job: &Job) -> PathBuf {
    let side = job.source.other();
    let target = setup.tree.abs_path(job.node, side, root(setup, side));
    target.with_file_name(part_name(setup.session, job.node))
}

/// Deletes temporary files of jobs that will not be finished.
pub fn remove_parts<'j>(setup: &Setup, jobs: impl IntoIterator<Item = &'j Job>) {
    // After a crash the record of the running job may be missing its progress.
    let mut running = true;
    for job in jobs {
        if job.written > 0 || job.is_pending() && std::mem::take(&mut running) {
            let _ = fs::remove_file(part_path(setup, job));
        }
    }
}

/// `None` if there is nothing at this path.
fn stat(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

fn file_meta(path: &Path) -> io::Result<Option<Meta>> {
    Ok(stat(path)?
        .filter(fs::Metadata::is_file)
        .map(|m| meta_of(&m)))
}

fn require(ok: bool, reason: SkipReason) -> Step {
    if ok { Ok(()) } else { Err(Fail::Skip(reason)) }
}

/// The result of writing a temporary file.
struct Filled {
    /// An earlier part was continued.
    resumed: bool,
    /// Hash of the source, if the copy has to be checked.
    hash: Option<Hash>,
}

impl Runner<'_, '_> {
    /// Waits until finished files are on the disk. Until then a write error
    /// can still turn up, and a power cut can still damage them.
    fn flush(&mut self) -> Result<(), Pause> {
        for side in Side::BOTH {
            if !self.unflushed[side.index()] {
                continue;
            }
            let result = self.sink.flush(root(self.setup, side));
            self.flush_failed = true;
            if let Some(side) = self.lost_root() {
                return Err(Pause::RootGone(side));
            }
            result.map_err(|err| match err.kind() {
                ErrorKind::StorageFull | ErrorKind::QuotaExceeded => Pause::DiskFull(side),
                _ => Pause::WriteFailed(side, err.to_string()),
            })?;
            self.flush_failed = false;
            self.unflushed[side.index()] = false;
        }
        self.flushed_at = Instant::now();
        Ok(())
    }

    fn flush_in_time(&mut self) -> Result<(), Pause> {
        if self.flushed_at.elapsed() > FLUSH_PAUSE {
            self.flush()?;
        }
        Ok(())
    }

    fn check_roots(&mut self, jobs: &[Job]) -> Result<(), Pause> {
        for side in Side::BOTH {
            let root = root(self.setup, side);
            let volume = volume_id(root).ok().filter(|_| root.is_dir());
            self.volumes[side.index()] = volume.ok_or(Pause::RootGone(side))?;
            // A disk can be gone while its empty mount point is still there.
            // Renames move files around, so any known name will do.
            let tree = self.setup.tree;
            let top = || {
                let ids = 0..tree.len() as NodeId;
                ids.filter(|id| tree.node(*id).parent == NO_NODE)
            };
            let copied = |j: &Job| j.state == JobState::Done && j.source.other() == side;
            let known = top().any(|id| tree.node(id).meta(side).is_some());
            let known = known || jobs.iter().any(copied);
            let here = |id| tree.abs_path(id, side, root).symlink_metadata().is_ok();
            let kept = root.join(BACKUP_DIR).exists();
            if known && !kept && !top().any(here) {
                if self.setup.start != Start::Emptied {
                    return Err(Pause::RootEmpty(side));
                }
                self.emptied[side.index()] = true;
            }
        }
        Ok(())
    }

    fn lost_root(&self) -> Option<Side> {
        Side::BOTH.into_iter().find(|side| {
            volume_id(root(self.setup, *side)).ok() != Some(self.volumes[side.index()])
        })
    }

    /// Decides whether an error concerns one file or the whole run.
    fn fail(&self, err: io::Error, side: Side) -> Fail {
        if let Some(side) = self.lost_root() {
            return Fail::Pause(Pause::RootGone(side));
        }
        match err.kind() {
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => Fail::Pause(Pause::DiskFull(side)),
            ErrorKind::PermissionDenied => Fail::Skip(SkipReason::NoPermission),
            _ => Fail::Skip(SkipReason::Io(err.to_string())),
        }
    }

    fn places(&self, job: &Job) -> Places {
        let (tree, to) = (self.setup.tree, job.source.other());
        Places {
            source: tree.abs_path(job.node, job.source, root(self.setup, job.source)),
            target: tree.abs_path(job.node, to, root(self.setup, to)),
            part: part_path(self.setup, job),
        }
    }

    /// Looks again at jobs that were finished just before a crash.
    fn recheck(&mut self, jobs: &mut [Job]) -> Result<(), Pause> {
        let last = jobs.iter().map(|j| j.finished_at).max().unwrap_or(0);
        let emptied = self.emptied;
        let doubtful = |job: &Job| {
            let recent = job.finished_at >= last - RECHECK_SECONDS;
            job.state == JobState::Done && (recent || emptied[job.source.other().index()])
        };
        for job in jobs.iter().filter(|j| doubtful(j)) {
            self.unflushed[job.source.other().index()] = true;
        }
        // The check has to see what is on the disk, not what is in memory.
        self.flush()?;
        for (index, job) in jobs.iter_mut().enumerate() {
            if !doubtful(job) {
                continue;
            }
            let progress = self.setup.progress;
            progress.set_current(self.setup.tree.display_path(job.node));
            let state = self.recheck_job(job);
            if progress.stopped() {
                return Err(Pause::User);
            }
            if state == JobState::Done {
                continue;
            }
            if state == JobState::Pending {
                progress.files_done.fetch_sub(1, Relaxed);
            }
            job.state = state;
            job.redo = true;
            job.written = 0;
            progress.bytes_done.fetch_sub(job.size, Relaxed);
            self.sink
                .update(index, job)
                .map_err(|e| Pause::Store(e.0))?;
        }
        Ok(())
    }

    fn recheck_job(&self, job: &Job) -> JobState {
        // Doing these twice does no harm.
        if matches!(job.kind, JobKind::Rename | JobKind::MakeDir) {
            return JobState::Pending;
        }
        let p = self.places(job);
        let Ok(Some(target)) = file_meta(&p.target) else {
            return JobState::Pending; // If it cannot be made again, the reason is shown.
        };
        let node = self.setup.tree.node(job.node);
        let is = |side, meta: Meta| node.meta(side).is_some_and(|m| m.matches(&meta));
        // A disk that has lost its last changes shows the old version again.
        let old = is(job.source.other(), target);
        let source = file_meta(&p.source).ok().flatten();
        let good = match source.filter(|m| is(job.source, *m)) {
            Some(source) => target.size == source.size && self.same_content(&p, source.size),
            // There is nothing left to compare with.
            None => is(job.source, target) && !old,
        };
        let ours = node.meta(job.source).is_some_and(|m| m.same_time(&target));
        if good {
            JobState::Done
        } else if old || ours {
            JobState::Pending
        } else {
            // Another date means that someone has worked with the copy since.
            JobState::Skipped(SkipReason::TargetChanged)
        }
    }

    fn same_content(&self, p: &Places, size: u64) -> bool {
        let go_on = |_| !self.setup.progress.stopped();
        let open = || Ok((File::open(&p.source)?, open_uncached(&p.target)?));
        open()
            .and_then(|(source, target)| same_start(source, target, size, true, &go_on))
            .unwrap_or(false)
    }

    fn job(&mut self, index: usize, job: &mut Job) -> Step {
        if let Some(side) = self.lost_root() {
            return Err(Fail::Pause(Pause::RootGone(side)));
        }
        match job.kind {
            JobKind::Copy | JobKind::Replace => {
                let result = self.copy(index, job);
                if let Err(Fail::Skip(_)) = &result {
                    let _ = fs::remove_file(part_path(self.setup, job));
                }
                result
            }
            JobKind::Rename => self.rename(job),
            JobKind::MakeDir => self.make_dir(job),
        }
    }

    fn make_parents(&self, target: &Path, side: Side) -> Step {
        let parent = target.parent().unwrap_or(target);
        make_dirs(root(self.setup, side), parent).map_err(|e| self.fail(e, side))
    }

    fn make_dir(&self, job: &Job) -> Step {
        let (p, to) = (self.places(job), job.source.other());
        self.make_parents(&p.target, to)?;
        match fs::create_dir(&p.target) {
            Err(_) if p.target.is_dir() => Ok(()),
            result => result.map_err(|e| self.fail(e, to)),
        }
    }

    fn rename(&self, job: &Job) -> Step {
        let (tree, to) = (self.setup.tree, job.source.other());
        let p = self.places(job);
        let pair = tree.node(job.node).pair;
        let old = tree.abs_path(pair, to, root(self.setup, to));
        let expected = tree
            .node(pair)
            .meta(to)
            .unwrap_or(Meta { size: 0, mtime: 0 });
        let check = |path: &Path| file_meta(path).map_err(|e| self.fail(e, to));
        let unchanged = |meta: Option<Meta>| meta.is_some_and(|m| m.matches(&expected));

        let taken = stat(&p.target).map_err(|e| self.fail(e, to))?.is_some();
        let before = check(&old)?;
        if before.is_none() && unchanged(check(&p.target)?) {
            return Ok(()); // Renamed just before a crash.
        }
        self.check_source(job, &p)?;
        require(unchanged(before), SkipReason::TargetChanged)?;
        // On some disks `a.txt` and `A.txt` are one file, and that is fine here.
        // If only a folder differs in case, renaming the file changes nothing.
        let itself = || {
            old.file_name() != p.target.file_name()
                && same_file::is_same_file(&old, &p.target).unwrap_or(false)
        };
        require(!taken || itself(), SkipReason::TargetExists)?;
        self.make_parents(&p.target, to)?;
        fs::rename(&old, &p.target).map_err(|e| self.fail(e, to))?;
        self.setup.hashes.forget(&p.target);
        Ok(())
    }

    /// The source has to be the file that was compared.
    fn check_source(&self, job: &Job, p: &Places) -> Step<Meta> {
        let from = job.source;
        let node = self.setup.tree.node(job.node);
        let expected = node.meta(from).unwrap_or(Meta { size: 0, mtime: 0 });
        let source = file_meta(&p.source).map_err(|e| self.fail(e, from))?;
        let source = source.ok_or(Fail::Skip(SkipReason::SourceGone))?;
        require(source.matches(&expected), SkipReason::SourceChanged)?;
        Ok(source)
    }

    fn copy(&mut self, index: usize, job: &mut Job) -> Step {
        let to = job.source.other();
        let p = self.places(job);
        let node = self.setup.tree.node(job.node);

        let taken = stat(&p.target).map_err(|e| self.fail(e, to))?.is_some();
        let target = file_meta(&p.target).map_err(|e| self.fail(e, to))?;
        let source = match self.check_source(job, &p) {
            // A crash hit between setting the old file aside and naming the new
            // one. The new one is complete, and without it there would be none.
            Err(Fail::Skip(_)) if !taken && node.meta(to).is_some() && self.is_ready(job, &p) => {
                return fs::rename(&p.part, &p.target).map_err(|e| self.fail(e, to));
            }
            source => source?,
        };
        let looks_same = target.is_some_and(|t| t.matches(&source));
        if looks_same && self.same_content(&p, source.size) {
            let _ = fs::remove_file(&p.part);
            return Ok(()); // Finished just before a crash.
        }
        if self.setup.progress.stopped() {
            return Err(Fail::Pause(Pause::User));
        }
        let again = job.redo || self.setup.start != Start::Normal;
        // After a crash a file with the date of the source is our own damaged
        // copy. If someone has changed it since, it is theirs.
        let ours = again && target.is_some_and(|t| t.same_time(&source))
            || looks_same && self.setup.backup.is_some();
        // The old file may have been set aside just before a crash.
        let lost = !taken && (again || p.part.exists());
        match node.meta(to) {
            None => require(!taken || ours, SkipReason::TargetExists)?,
            Some(expected) => {
                let same = target.is_some_and(|t| t.matches(&expected));
                require(same || ours || lost, SkipReason::TargetChanged)?;
            }
        }

        self.make_parents(&p.target, to)?;
        self.fill_and_publish(index, job, &p, source, target)
    }

    /// The date is set last, so a temporary file that has it is complete.
    fn is_ready(&self, job: &Job, p: &Places) -> bool {
        let part = file_meta(&p.part).ok().flatten();
        let expected = self.setup.tree.node(job.node).meta(job.source);
        part.zip(expected).is_some_and(|(p, e)| p.matches(&e))
    }

    fn fill_and_publish(
        &mut self,
        index: usize,
        job: &mut Job,
        p: &Places,
        expected: Meta,
        target: Option<Meta>,
    ) -> Step {
        let (from, to) = (job.source, job.source.other());
        let mut filled = self.fill(index, job, p)?;
        if filled.resumed && !self.is_intact(p, &filled).map_err(|e| self.fail(e, to))? {
            // The old part was bad after all, so start over once.
            fs::remove_file(&p.part).map_err(|e| self.fail(e, to))?;
            filled = self.fill(index, job, p)?;
        }
        if !filled.resumed {
            let intact = self.is_intact(p, &filled).map_err(|e| self.fail(e, to))?;
            require(intact, SkipReason::CheckFailed)?;
        }
        let after = file_meta(&p.source).map_err(|e| self.fail(e, from))?;
        let steady = after.is_some_and(|m| m.matches(&expected)) && job.written == expected.size;
        require(steady, SkipReason::SourceChanged)?;
        // Copying takes time, and someone may have used it.
        let now = file_meta(&p.target).map_err(|e| self.fail(e, to))?;
        let taken = stat(&p.target).map_err(|e| self.fail(e, to))?.is_some();
        require(taken == target.is_some(), SkipReason::TargetExists)?;
        require(now == target, SkipReason::TargetChanged)?;
        self.publish(job, p, taken).map_err(|e| self.fail(e, to))?;
        self.setup.hashes.forget(&p.target);
        Ok(())
    }

    /// Copies the data into the temporary file, after what is already there.
    fn fill(&mut self, index: usize, job: &mut Job, p: &Places) -> Step<Filled> {
        let (from, to) = (job.source, job.source.other());
        let progress = self.setup.progress;
        let mut source = File::open(&p.source).map_err(|e| self.fail(e, from))?;
        let mut part = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&p.part)
            .map_err(|e| self.fail(e, to))?;

        let old_part = part.metadata().is_ok_and(|m| m.len() > 0);
        let mut hasher = (old_part || self.setup.verify).then(blake3::Hasher::new);
        let good =
            common_start(&mut source, &mut part, hasher.as_mut()).map_err(|e| self.fail(e, to))?;
        part.set_len(good).map_err(|e| self.fail(e, to))?;
        source
            .seek(SeekFrom::Start(good))
            .map_err(|e| self.fail(e, from))?;
        part.seek(SeekFrom::Start(good))
            .map_err(|e| self.fail(e, to))?;
        progress.bytes_done.fetch_sub(job.written, Relaxed);
        progress.bytes_done.fetch_add(good, Relaxed);
        job.written = good;

        let mut unsaved = 0;
        let mut buf = vec![0; BLOCK];
        loop {
            if progress.stopped() {
                return Err(Fail::Pause(Pause::User));
            }
            // Finished small files should not wait for a large one.
            self.flush_in_time().map_err(Fail::Pause)?;
            let n = read_full(&mut source, &mut buf).map_err(|e| self.fail(e, from))?;
            if n == 0 {
                break;
            }
            let ready = self.sink.before_write(job.written);
            ready
                .and_then(|()| part.write_all(&buf[..n]))
                .map_err(|e| self.fail(e, to))?;
            if let Some(hasher) = &mut hasher {
                hasher.update(&buf[..n]);
            }
            job.written += n as u64;
            unsaved += n as u64;
            progress.bytes_done.fetch_add(n as u64, Relaxed);
            if unsaved >= FLUSH_EVERY {
                part.sync_data().map_err(|e| self.fail(e, to))?;
                self.sink.update(index, job)?;
                unsaved = 0;
            }
        }
        if job.written >= FLUSH_EVERY || hasher.is_some() {
            part.sync_data().map_err(|e| self.fail(e, to))?;
        }
        Ok(Filled {
            resumed: good > 0,
            hash: hasher.map(|h| *h.finalize().as_bytes()),
        })
    }

    /// Reads the copy back, if it has to be checked.
    fn is_intact(&self, p: &Places, filled: &Filled) -> io::Result<bool> {
        let Some(expected) = filled.hash else {
            return Ok(true);
        };
        // These bytes are not part of the promised amount, so they are not counted.
        let copy = hash::hash_open(open_uncached(&p.part)?, &Progress::default())?;
        Ok(copy == expected)
    }

    fn publish(&self, job: &Job, p: &Places, replace: bool) -> io::Result<()> {
        let source = fs::metadata(&p.source)?;
        // Some disks keep neither exact dates nor permissions. The copy is still good.
        if let Ok(time) = source.modified() {
            let part = OpenOptions::new().write(true).open(&p.part);
            let _ = part.and_then(|f| f.set_modified(time));
        }
        match self.setup.backup.filter(|_| replace) {
            Some(run) => {
                let old = self.place_for_old(job, run)?;
                swap(&p.part, &p.target, &old, &|a, b| fs::rename(a, b))?;
            }
            None => fs::rename(&p.part, &p.target)?,
        }
        // Not earlier: a read-only temporary file could not be continued after a crash.
        let _ = fs::set_permissions(&p.target, source.permissions());
        Ok(())
    }

    /// A free name among the replaced files.
    fn place_for_old(&self, job: &Job, run: &str) -> io::Result<PathBuf> {
        let side = job.source.other();
        let root = root(self.setup, side);
        let rel = self.setup.tree.rel_path(job.node, side);
        let wanted = root.join(BACKUP_DIR).join(run).join(rel);
        make_dirs(root, wanted.parent().unwrap_or(&wanted))?;
        let mut place = wanted.clone();
        for n in 2.. {
            if stat(&place)?.is_none() {
                break;
            }
            let mut name = wanted.file_name().unwrap_or_default().to_owned();
            name.push(format!(" ({n})"));
            place.set_file_name(name);
        }
        Ok(place)
    }
}

/// Puts `part` in place of `target` and keeps the old file as `old`. If
/// anything goes wrong, the old file is still there under one of the two names.
fn swap(
    part: &Path,
    target: &Path,
    old: &Path,
    rename: &dyn Fn(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    // With a second name for the old file there is no moment without any file.
    if fs::hard_link(target, old).is_ok() {
        let Err(err) = rename(part, target) else {
            return Ok(());
        };
        // Network disks can report an error for a rename that has worked. Then
        // the second name is the only one left.
        if !same_file::is_same_file(target, old).unwrap_or(false) {
            return Err(err);
        }
        fs::remove_file(old)?;
    }
    rename(target, old)
        .and_then(|()| rename(part, target))
        .inspect_err(|_| {
            if matches!(stat(target), Ok(None)) {
                let _ = rename(old, target);
            }
        })
}

/// How many first bytes of `part` are the same as in `source`, in whole blocks.
fn common_start(
    source: &mut File,
    part: &mut File,
    mut hasher: Option<&mut blake3::Hasher>,
) -> io::Result<u64> {
    let (mut a, mut b) = (vec![0; BLOCK], vec![0; BLOCK]);
    let mut good = 0;
    loop {
        let n = read_full(part, &mut b)?;
        if n == 0 || read_full(source, &mut a[..n])? != n || a[..n] != b[..n] {
            return Ok(good);
        }
        if let Some(hasher) = &mut hasher {
            hasher.update(&b[..n]);
        }
        good += n as u64;
    }
}

/// Opens a file so that reads come from the disk and not from memory.
fn open_uncached(path: &Path) -> io::Result<File> {
    let file = File::open(path)?;
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: the descriptor is open, and the call only sets a flag on it.
        unsafe { libc::fcntl(file.as_raw_fd(), libc::F_NOCACHE, 1) };
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: the descriptor is open, and the call only gives advice.
        unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
    }
    Ok(file)
}

#[cfg(test)]
mod tests;

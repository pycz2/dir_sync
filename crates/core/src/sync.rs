//! Carries out jobs one by one.
//!
//! A copy is written to a temporary file next to its target and gets its real
//! name only when it is complete. Any error leaves the original files alone.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;

use crate::fsutil::volume_id;
use crate::glob::{BACKUP_DIR, part_name};
use crate::hash::{self, BLOCK, Hash, read_full, same_start};
use crate::jobs::{Job, JobKind, JobState, SkipReason, Tally};
use crate::model::{Meta, NO_NODE, NodeId, Side, Tree};
use crate::progress::Progress;
use crate::scan::meta_of;
use crate::store::{StoreError, now};

/// Large files are flushed to the disk, and their progress saved, this often.
const FLUSH_EVERY: u64 = 64 * 1024 * 1024;
/// After a crash, jobs finished in this many last seconds are checked again.
const RECHECK_SECONDS: i64 = 60;

pub struct Setup<'a> {
    pub tree: &'a Tree,
    pub left: &'a Path,
    pub right: &'a Path,
    /// Short unique text for temporary file names.
    pub session: &'a str,
    /// Folder name for replaced files, or `None` to drop them.
    pub backup: Option<&'a str>,
    pub verify: bool,
    /// The last run ended without a proper stop.
    pub after_crash: bool,
    pub progress: &'a Progress,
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
    /// The session file could not be written.
    Store(String),
}

/// Receives every change of a job.
pub trait Sink {
    fn update(&mut self, index: usize, job: &Job) -> Result<(), StoreError>;

    /// Called before each block is written. Tests use it to cause failures.
    fn before_write(&mut self, _written: u64) -> io::Result<()> {
        Ok(())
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
pub fn run(setup: &Setup, jobs: &mut [Job], sink: &mut dyn Sink) -> Result<(), Pause> {
    let mut runner = Runner {
        volumes: [0; 2],
        setup,
        sink,
    };
    let tally = Tally::of(jobs);
    let progress = setup.progress;
    progress
        .files_done
        .store(tally.done + tally.skipped, Relaxed);
    progress.bytes_done.store(tally.bytes_done, Relaxed);
    progress.set_totals(tally.total, tally.bytes_total);

    runner.check_roots()?;
    if setup.after_crash {
        runner.recheck(jobs)?;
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
    }
    Ok(())
}

struct Runner<'a, 'b> {
    setup: &'a Setup<'a>,
    sink: &'b mut dyn Sink,
    volumes: [u64; 2],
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
    fn check_roots(&mut self) -> Result<(), Pause> {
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
            let known = top().any(|id| tree.node(id).meta(side).is_some());
            let here = |id| tree.abs_path(id, side, root).symlink_metadata().is_ok();
            if known && !top().any(here) {
                return Err(Pause::RootEmpty(side));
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

    /// Looks again at files that were finished just before a crash.
    fn recheck(&mut self, jobs: &mut [Job]) -> Result<(), Pause> {
        let last = jobs.iter().map(|j| j.finished_at).max().unwrap_or(0);
        for (index, job) in jobs.iter_mut().enumerate() {
            let copied = matches!(job.kind, JobKind::Copy | JobKind::Replace);
            let recent = job.finished_at >= last - RECHECK_SECONDS;
            if !(copied && recent && job.state == JobState::Done) {
                continue;
            }
            let p = self.places(job);
            let (Ok(Some(from)), Ok(Some(to))) = (file_meta(&p.source), file_meta(&p.target))
            else {
                continue;
            };
            // Another date means that someone has worked with the copy since.
            if !to.same_time(&from) || self.same_file(&p, from, to) {
                continue;
            }
            job.state = JobState::Pending;
            job.redo = true;
            job.written = 0;
            let progress = self.setup.progress;
            progress.files_done.fetch_sub(1, Relaxed);
            progress.bytes_done.fetch_sub(job.size, Relaxed);
            self.sink
                .update(index, job)
                .map_err(|e| Pause::Store(e.0))?;
        }
        Ok(())
    }

    /// Whether the target already has the content of the source.
    fn same_file(&self, p: &Places, from: Meta, to: Meta) -> bool {
        let equal = || same_start(&p.source, &p.target, from.size, true, &Progress::default());
        to.matches(&from) && equal().unwrap_or(false)
    }

    fn job(&mut self, index: usize, job: &mut Job) -> Step {
        if let Some(side) = self.lost_root() {
            return Err(Fail::Pause(Pause::RootGone(side)));
        }
        match job.kind {
            JobKind::Copy | JobKind::Replace => self.copy(index, job),
            JobKind::Rename => self.rename(job),
            JobKind::MakeDir => self.make_dir(job),
        }
    }

    /// Creates missing folders, but never the root itself.
    fn make_parents(&self, target: &Path, side: Side) -> Step {
        let parent = target.parent().unwrap_or(target);
        fs::create_dir_all(parent).map_err(|e| self.fail(e, side))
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
        require(unchanged(before), SkipReason::TargetChanged)?;
        // On some disks `a.txt` and `A.txt` are one file, and that is fine here.
        let itself = || same_file::is_same_file(&old, &p.target).unwrap_or(false);
        require(!taken || itself(), SkipReason::TargetExists)?;
        self.make_parents(&p.target, to)?;
        fs::rename(&old, &p.target).map_err(|e| self.fail(e, to))
    }

    fn copy(&mut self, index: usize, job: &mut Job) -> Step {
        let (from, to) = (job.source, job.source.other());
        let p = self.places(job);
        let node = self.setup.tree.node(job.node);
        let expected = node.meta(from).unwrap_or(Meta { size: 0, mtime: 0 });

        let source = file_meta(&p.source).map_err(|e| self.fail(e, from))?;
        let source = source.ok_or(Fail::Skip(SkipReason::SourceGone))?;
        require(source.matches(&expected), SkipReason::SourceChanged)?;

        let taken = stat(&p.target).map_err(|e| self.fail(e, to))?.is_some();
        let target = file_meta(&p.target).map_err(|e| self.fail(e, to))?;
        if target.is_some_and(|t| self.same_file(&p, source, t)) {
            let _ = fs::remove_file(&p.part);
            return Ok(()); // Finished just before a crash.
        }
        match node.meta(to) {
            _ if job.redo => {}
            None => require(!taken, SkipReason::TargetExists)?,
            // The old file was set aside just before a crash; its successor is ready.
            Some(_) if !taken && p.part.is_file() => {}
            Some(old) => {
                let same = target.is_some_and(|t| t.matches(&old));
                require(same, SkipReason::TargetChanged)?;
            }
        }

        self.make_parents(&p.target, to)?;
        let result = self.fill_and_publish(index, job, &p, expected, taken);
        if let Err(Fail::Skip(_)) = &result {
            let _ = fs::remove_file(&p.part);
        }
        result
    }

    fn fill_and_publish(
        &mut self,
        index: usize,
        job: &mut Job,
        p: &Places,
        expected: Meta,
        replace: bool,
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
        self.publish(job, p, replace).map_err(|e| self.fail(e, to))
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
        // The date goes first, because a read-only file cannot be opened for writing.
        if let Ok(time) = source.modified() {
            let part = OpenOptions::new().write(true).open(&p.part);
            let _ = part.and_then(|f| f.set_modified(time));
        }
        let _ = fs::set_permissions(&p.part, source.permissions());
        let Some(run) = self.setup.backup.filter(|_| replace && !job.redo) else {
            return fs::rename(&p.part, &p.target);
        };
        let side = job.source.other();
        let old = root(self.setup, side)
            .join(BACKUP_DIR)
            .join(run)
            .join(self.setup.tree.rel_path(job.node, side));
        fs::create_dir_all(old.parent().unwrap_or(&old))?;
        fs::rename(&p.target, &old)?;
        fs::rename(&p.part, &p.target).inspect_err(|_| {
            let _ = fs::rename(&old, &p.target);
        })
    }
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

//! Walks one directory.

use std::fs::{self, DirEntry, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::Ordering::Relaxed;
use std::time::UNIX_EPOCH;

use rayon::prelude::*;

use crate::fsutil::name_not_allowed;
use crate::glob::Excludes;
use crate::model::{Block, Issue, Meta, Side};
use crate::progress::Progress;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub meta: Meta,
    pub block: Option<Block>,
    /// Where a symbolic link points.
    pub link: Option<PathBuf>,
    /// `None` for anything but a directory.
    pub children: Option<Vec<Entry>>,
}

pub fn meta_of(m: &Metadata) -> Meta {
    let mtime = match m.modified() {
        Ok(time) => match time.duration_since(UNIX_EPOCH) {
            Ok(after) => after.as_nanos() as i64,
            Err(before) => -(before.duration().as_nanos() as i64),
        },
        Err(_) => 0,
    };
    let size = if m.is_file() { m.len() } else { 0 };
    Meta { size, mtime }
}

struct Walker<'a> {
    side: Side,
    excludes: &'a Excludes,
    progress: &'a Progress,
    issues: Mutex<Vec<Issue>>,
}

/// Threads per side. Network folders answer slowly, so a few requests go at once.
const THREADS: usize = 4;

/// Reads the whole tree under `root`. Fails only if `root` itself is unreadable.
pub fn walk(
    root: &Path,
    side: Side,
    excludes: &Excludes,
    progress: &Progress,
) -> io::Result<(Vec<Entry>, Vec<Issue>)> {
    let walker = Walker {
        side,
        excludes,
        progress,
        issues: Mutex::default(),
    };
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(THREADS)
        .stack_size(16 * 1024 * 1024)
        .build()
        .map_err(io::Error::other)?;
    let entries = pool.install(|| walker.dir(root, Path::new("")))?;
    let mut issues = walker.issues.into_inner().unwrap();
    issues.sort_by(|a, b| a.path.cmp(&b.path));
    Ok((entries, issues))
}

impl Walker<'_> {
    fn dir(&self, abs: &Path, rel: &Path) -> io::Result<Vec<Entry>> {
        let mut raw = Vec::new();
        for entry in fs::read_dir(abs)? {
            if self.progress.stopped() {
                return Ok(Vec::new());
            }
            raw.push(entry?);
        }
        Ok(raw
            .into_par_iter()
            .with_min_len(16)
            .filter_map(|e| self.entry(e, rel))
            .collect())
    }

    fn entry(&self, entry: DirEntry, parent: &Path) -> Option<Entry> {
        if self.progress.stopped() {
            return None;
        }
        let raw_name = entry.file_name();
        let name = raw_name.to_string_lossy().into_owned();
        if self.excludes.skips(parent, &name) {
            return None;
        }
        let found = self.progress.found[self.side.index()].fetch_add(1, Relaxed);
        let rel = parent.join(&raw_name);
        if found.is_multiple_of(256) {
            self.progress.set_current(rel.display().to_string());
        }
        let bad_name = raw_name.to_str().is_none() || name_not_allowed(&name, cfg!(windows));
        let mut out = Entry {
            name,
            meta: Meta { size: 0, mtime: 0 },
            block: bad_name.then_some(Block::BadName),
            link: None,
            children: None,
        };
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(err) => {
                self.issue(&rel, &err);
                out.block = Some(Block::Unreadable);
                return Some(out);
            }
        };
        out.meta = meta_of(&meta);
        let kind = meta.file_type();
        if kind.is_symlink() {
            out.block = Some(Block::Symlink);
            out.link = fs::read_link(entry.path()).ok();
        } else if kind.is_dir() {
            out.children = Some(match self.dir(&entry.path(), &rel) {
                Ok(children) => children,
                Err(err) => {
                    self.issue(&rel, &err);
                    out.block = Some(Block::Unreadable);
                    Vec::new()
                }
            });
        } else if !kind.is_file() {
            out.block = Some(Block::Special);
        }
        Some(out)
    }

    fn issue(&self, rel: &Path, err: &io::Error) {
        self.issues.lock().unwrap().push(Issue {
            side: self.side,
            path: rel.display().to_string(),
            message: err.to_string(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    fn walk_all(root: &Path) -> (Vec<Entry>, Vec<Issue>) {
        let progress = Progress::default();
        let (mut entries, issues) =
            walk(root, Side::Left, &Excludes::new(["skip*"]), &progress).unwrap();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        (entries, issues)
    }

    #[test]
    fn reads_nested_entries_and_applies_excludes() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("a/b")).unwrap();
        fs::write(dir.path().join("a/b/file"), "123").unwrap();
        fs::write(dir.path().join("skip.me"), "").unwrap();
        fs::write(dir.path().join("z"), "").unwrap();
        let (entries, issues) = walk_all(dir.path());
        assert!(issues.is_empty());
        assert_eq!(entries.len(), 2);
        let b = &entries[0].children.as_ref().unwrap()[0];
        assert_eq!(b.name, "b");
        assert_eq!(b.children.as_ref().unwrap()[0].meta.size, 3);
    }

    #[test]
    fn missing_root_is_an_error() {
        let progress = Progress::default();
        let ex = Excludes::default();
        assert!(walk(Path::new("/no/such/dir"), Side::Left, &ex, &progress).is_err());
    }

    #[test]
    fn stop_ends_the_walk() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("z"), "").unwrap();
        let progress = Progress::default();
        progress.stop();
        let ex = Excludes::default();
        let (entries, _) = walk(dir.path(), Side::Left, &ex, &progress).unwrap();
        assert!(entries.is_empty());
    }

    #[test]
    fn times_before_the_epoch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old");
        let file = fs::File::create(&path).unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH - Duration::from_secs(10))
            .unwrap();
        drop(file);
        assert_eq!(
            meta_of(&fs::metadata(&path).unwrap()).mtime,
            -10_000_000_000
        );
    }

    #[cfg(unix)]
    #[test]
    fn links_special_files_and_locked_directories() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("nowhere", dir.path().join("link")).unwrap();
        let _socket = std::os::unix::net::UnixListener::bind(dir.path().join("sock")).unwrap();
        let locked = dir.path().join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let (entries, issues) = walk_all(dir.path());
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        let block = |name: &str| entries.iter().find(|e| e.name == name).unwrap().block;
        assert_eq!(block("link"), Some(Block::Symlink));
        let link = entries.iter().find(|e| e.name == "link").unwrap();
        assert_eq!(link.link.as_deref(), Some(Path::new("nowhere")));
        assert_eq!(block("sock"), Some(Block::Special));
        if !issues.is_empty() {
            // Root can read everything, so there is nothing to check for it.
            assert_eq!(block("locked"), Some(Block::Unreadable));
            assert_eq!(issues[0].path, "locked");
        }
    }
}

//! Small file system helpers.

use std::cmp::Ordering;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::model::Side;

/// Names that Windows refuses or silently changes.
pub fn name_not_allowed(name: &str, windows: bool) -> bool {
    if !windows {
        return false;
    }
    let bad_char = |c: char| c < ' ' || r#"<>:"/\|?*"#.contains(c);
    if name.ends_with(['.', ' ']) || name.contains(bad_char) {
        return true;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end()
        .to_uppercase();
    if ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) {
        return true;
    }
    let port = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    port.is_some_and(|n| n.len() == 1 && n != "0" && n.chars().all(|c| c.is_ascii_digit()))
}

/// What is wrong with a pair of folders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairProblem {
    /// The path does not lead to a readable directory.
    Unavailable(Side),
    SameFolder,
    /// The folder on this side lies inside the other one.
    Nested(Side),
}

pub fn check_pair(left: &Path, right: &Path) -> Result<(), PairProblem> {
    let resolve = |path: &Path, side| -> Result<PathBuf, PairProblem> {
        fs::canonicalize(path)
            .ok()
            .filter(|p| p.is_dir())
            .ok_or(PairProblem::Unavailable(side))
    };
    let (l, r) = (resolve(left, Side::Left)?, resolve(right, Side::Right)?);
    if l == r {
        Err(PairProblem::SameFolder)
    } else if l.starts_with(&r) {
        Err(PairProblem::Nested(Side::Left))
    } else if r.starts_with(&l) {
        Err(PairProblem::Nested(Side::Right))
    } else {
        Ok(())
    }
}

pub fn free_space(path: &Path) -> Option<u64> {
    fs4::available_space(path).ok()
}

/// Makes sure that everything written to the disk of `path` is really on it.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn flush_disk(path: &Path) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    #[cfg(target_os = "macos")]
    unsafe extern "C" {
        fn fsync_volume_np(fd: i32, flags: i32) -> i32;
    }

    let folder = fs::File::open(path)?;
    let fd = folder.as_raw_fd();
    // This one returns the error itself and does not touch `errno`.
    #[cfg(target_os = "macos")]
    let code = {
        const FULL_AND_WAIT: i32 = 1 | 2;
        // SAFETY: the descriptor is open until the end of this function.
        unsafe { fsync_volume_np(fd, FULL_AND_WAIT) }
    };
    #[cfg(target_os = "linux")]
    // SAFETY: the descriptor is open until the end of this function.
    let code = match unsafe { libc::syncfs(fd) } {
        0 => 0,
        _ => io::Error::last_os_error().raw_os_error().unwrap_or(0),
    };
    if lost_data(code) {
        return Err(io::Error::from_raw_os_error(code));
    }
    Ok(())
}

/// Tells lost data from disks that simply cannot flush on request. Many
/// network and foreign disks are like that, and their users should not wait.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn lost_data(code: i32) -> bool {
    use libc::{EDQUOT, EIO, ENODEV, ENOSPC, ENXIO, EROFS, ESTALE, ETIMEDOUT};
    [EIO, ENOSPC, EDQUOT, EROFS, ENXIO, ENODEV, ESTALE, ETIMEDOUT].contains(&code)
}

/// Windows lets only administrators do this. It writes files out within seconds anyway.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn flush_disk(_: &Path) -> io::Result<()> {
    Ok(())
}

/// Creates the missing folders between `root` and `dir`, but never `root` itself.
pub fn make_dirs(root: &Path, dir: &Path) -> io::Result<()> {
    if dir == root || dir.is_dir() {
        return Ok(());
    }
    if let Some(parent) = dir.parent() {
        make_dirs(root, parent)?;
    }
    match fs::create_dir(dir) {
        Err(_) if dir.is_dir() => Ok(()),
        result => result,
    }
}

/// Identifies the volume, to notice when a disk goes away.
#[cfg(unix)]
pub fn volume_id(path: &Path) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(fs::metadata(path)?.dev())
}

/// Windows drops the whole drive letter, so reading the folder is enough.
#[cfg(not(unix))]
pub fn volume_id(path: &Path) -> io::Result<u64> {
    fs::read_dir(path).map(|_| 0)
}

/// Orders names the way people read them: `file2` before `file10`.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut a_rest, mut b_rest) = (a, b);
    loop {
        let (Some(x), Some(y)) = (a_rest.chars().next(), b_rest.chars().next()) else {
            return a_rest.len().cmp(&b_rest.len());
        };
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let (num_a, tail_a) = split_number(a_rest);
            let (num_b, tail_b) = split_number(b_rest);
            let order = num_a.len().cmp(&num_b.len()).then_with(|| num_a.cmp(num_b));
            if order != Ordering::Equal {
                return order;
            }
            (a_rest, b_rest) = (tail_a, tail_b);
        } else if x != y {
            return x.cmp(&y);
        } else {
            a_rest = &a_rest[x.len_utf8()..];
            b_rest = &b_rest[y.len_utf8()..];
        }
    }
}

/// Splits off leading digits, without the zeros in front.
fn split_number(s: &str) -> (&str, &str) {
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    (s[..end].trim_start_matches('0'), &s[end..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_names() {
        for bad in [
            "a:b", "a.", "a ", "con", "NUL.txt", "com1", "LPT9.log", "a\u{1}", "x?",
        ] {
            assert!(name_not_allowed(bad, true), "{bad:?}");
            assert!(!name_not_allowed(bad, false));
        }
        for good in [
            "a.b",
            "console",
            "com0",
            "com10",
            "lpt",
            "файл 1.txt",
            ".hidden",
        ] {
            assert!(!name_not_allowed(good, true), "{good:?}");
        }
    }

    #[test]
    fn folder_pairs() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        fs::create_dir_all(a.join("in")).unwrap();
        assert_eq!(
            check_pair(&a, &b),
            Err(PairProblem::Unavailable(Side::Right))
        );
        fs::write(&b, "a file").unwrap();
        assert_eq!(
            check_pair(&b, &a),
            Err(PairProblem::Unavailable(Side::Left))
        );
        fs::remove_file(&b).unwrap();
        fs::create_dir(&b).unwrap();
        assert_eq!(check_pair(&a, &b), Ok(()));
        assert_eq!(
            check_pair(&a, &a.join("in/..")),
            Err(PairProblem::SameFolder)
        );
        assert_eq!(
            check_pair(&a.join("in"), &a),
            Err(PairProblem::Nested(Side::Left))
        );
        assert_eq!(
            check_pair(&a, &a.join("in")),
            Err(PairProblem::Nested(Side::Right))
        );
    }

    #[test]
    fn volumes() {
        let dir = tempfile::tempdir().unwrap();
        assert!(free_space(dir.path()).unwrap() > 0);
        assert!(volume_id(dir.path()).is_ok());
        assert!(volume_id(&dir.path().join("none")).is_err());
        flush_disk(dir.path()).unwrap();
        #[cfg(unix)]
        {
            assert!(flush_disk(&dir.path().join("none")).is_err());
            // Not a real disk, so there is nothing to flush and nothing to lose.
            flush_disk(Path::new("/dev")).unwrap();
            assert!(lost_data(libc::EIO) && !lost_data(libc::ENOTSUP) && !lost_data(0));
        }
    }

    #[test]
    fn folders_are_made_below_the_root_only() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        assert!(make_dirs(&root, &root.join("a/b")).is_err());
        assert!(!root.exists());
        fs::create_dir(&root).unwrap();
        make_dirs(&root, &root.join("a/b")).unwrap();
        make_dirs(&root, &root.join("a/b")).unwrap();
        make_dirs(&root, &root).unwrap();
        assert!(root.join("a/b").is_dir());
        fs::write(root.join("file"), "").unwrap();
        assert!(make_dirs(&root, &root.join("file/c")).is_err());
    }

    #[test]
    fn natural_order() {
        let mut names = vec!["f10", "f2", "f02a", "f", "g1", "f2b", "e"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, ["e", "f", "f2", "f02a", "f2b", "f10", "g1"]);
        assert_eq!(natural_cmp("a", "a"), Ordering::Equal);
        assert_eq!(natural_cmp("ё2", "ё10"), Ordering::Less);
    }
}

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

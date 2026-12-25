//! Name patterns for entries that are left out of the comparison.

use std::path::Path;

/// Where replaced files are kept. Always left out, only at the root.
pub const BACKUP_DIR: &str = ".dir_sync_old";
const PART_PREFIX: &str = ".dirsync-";
const PART_SUFFIX: &str = ".part";

/// Name of the temporary file for a job.
pub fn part_name(session: &str, node: u32) -> String {
    format!("{PART_PREFIX}{session}-{node}{PART_SUFFIX}")
}

pub fn is_part_name(name: &str) -> bool {
    name.starts_with(PART_PREFIX) && name.ends_with(PART_SUFFIX)
}

/// Files that operating systems create on their own.
pub const DEFAULT_EXCLUDES: [&str; 12] = [
    ".DS_Store",
    "._*",
    "Thumbs.db",
    "desktop.ini",
    ".Spotlight-V100",
    ".Trashes",
    ".fseventsd",
    ".TemporaryItems",
    ".DocumentRevisions-V100",
    "System Volume Information",
    "$RECYCLE.BIN",
    "lost+found",
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Excludes {
    patterns: Vec<Vec<char>>,
}

impl Excludes {
    pub fn new<S: AsRef<str>>(patterns: impl IntoIterator<Item = S>) -> Self {
        let patterns = patterns
            .into_iter()
            .map(|p| p.as_ref().trim().to_lowercase().chars().collect::<Vec<_>>())
            .filter(|p| !p.is_empty())
            .collect();
        Self { patterns }
    }

    /// `parent` is the path relative to the compared root.
    pub fn skips(&self, parent: &Path, name: &str) -> bool {
        if is_part_name(name) || (name == BACKUP_DIR && parent.as_os_str().is_empty()) {
            return true;
        }
        let name: Vec<char> = name.to_lowercase().chars().collect();
        self.patterns.iter().any(|p| matches(p, &name))
    }
}

/// `*` stands for any run of characters, `?` for exactly one.
fn matches(pattern: &[char], name: &[char]) -> bool {
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, n));
            p += 1;
        } else if p < pattern.len() && (pattern[p] == '?' || pattern[p] == name[n]) {
            p += 1;
            n += 1;
        } else if let Some((star_p, star_n)) = star {
            star = Some((star_p, star_n + 1));
            p = star_p + 1;
            n = star_n + 1;
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skips(pattern: &str, name: &str) -> bool {
        Excludes::new([pattern]).skips(Path::new(""), name)
    }

    #[test]
    fn patterns() {
        assert!(skips("Thumbs.db", "thumbs.DB"));
        assert!(!skips("Thumbs.db", "Thumbs.db2"));
        assert!(skips("*.tmp", "a.b.tmp"));
        assert!(!skips("*.tmp", "a.tmp.txt"));
        assert!(skips("a?c*", "abc"));
        assert!(skips("*b*d", "aabcbd"));
        assert!(!skips("a?c", "ac"));
        assert!(skips("Кэш*", "кэш браузера"));
        assert!(!skips("  ", "anything"));
    }

    #[test]
    fn default_list() {
        let ex = Excludes::new(DEFAULT_EXCLUDES);
        for name in [".DS_Store", "._photo.jpg", "Thumbs.db", "$RECYCLE.BIN"] {
            assert!(ex.skips(Path::new("x"), name), "{name}");
        }
        assert!(!ex.skips(Path::new(""), "photo.jpg"));
    }

    #[test]
    fn own_files_are_always_skipped() {
        let ex = Excludes::default();
        assert!(ex.skips(Path::new("deep"), &part_name("s", 7)));
        assert!(ex.skips(Path::new(""), BACKUP_DIR));
        assert!(!ex.skips(Path::new("deep"), BACKUP_DIR));
    }
}

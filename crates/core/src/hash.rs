//! Content hashes.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::Ordering::Relaxed;

use crate::model::Meta;
use crate::progress::Progress;

pub type Hash = [u8; 32];

/// Files are read in blocks of this size.
pub const BLOCK: usize = 1024 * 1024;
/// Size of one piece in a quick look at a large file.
const PIECE: usize = 64 * 1024;

/// Remembers hashes between comparisons.
pub trait HashStore: Sync {
    fn get(&self, path: &Path, meta: Meta) -> Option<Hash>;
    fn put(&self, path: &Path, meta: Meta, hash: Hash);
    /// The file has another content now, maybe with the same size and date.
    fn forget(&self, path: &Path);
    fn flush(&self);
}

/// Remembers nothing.
pub struct NoStore;

impl HashStore for NoStore {
    fn get(&self, _: &Path, _: Meta) -> Option<Hash> {
        None
    }
    fn put(&self, _: &Path, _: Meta, _: Hash) {}
    fn forget(&self, _: &Path) {}
    fn flush(&self) {}
}

fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "stopped")
}

/// Fills `buf` as far as the file allows.
pub fn read_full(file: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    Ok(filled)
}

/// Hashes a whole file and adds the bytes to `progress`.
pub fn hash_file(path: &Path, progress: &Progress) -> io::Result<Hash> {
    hash_open(File::open(path)?, progress)
}

pub fn hash_open(mut file: File, progress: &Progress) -> io::Result<Hash> {
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0; BLOCK];
    loop {
        if progress.stopped() {
            return Err(stopped());
        }
        let n = read_full(&mut file, &mut buf)?;
        if n == 0 {
            return Ok(*hasher.finalize().as_bytes());
        }
        hasher.update(&buf[..n]);
        progress.bytes_done.fetch_add(n as u64, Relaxed);
    }
}

/// Whether [`sample_file`] saves reading for a file of this size.
pub fn worth_sampling(size: u64) -> bool {
    size > BLOCK as u64
}

/// Hashes the beginning, the middle and the end.
pub fn sample_file(path: &Path, size: u64) -> io::Result<Hash> {
    let mut file = File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0; PIECE];
    for at in offsets(size, 3) {
        file.seek(SeekFrom::Start(at))?;
        let n = read_full(&mut file, &mut buf)?;
        hasher.update(&buf[..n]);
    }
    Ok(*hasher.finalize().as_bytes())
}

/// Evenly spread piece offsets that always include both ends.
fn offsets(size: u64, count: u64) -> Vec<u64> {
    let last = size.saturating_sub(PIECE as u64);
    let mut out: Vec<u64> = (0..count).map(|i| last / (count - 1) * i).collect();
    out.push(last);
    out.dedup();
    out
}

/// Whether the first `size` bytes of both files are equal.
///
/// Reads 16 pieces, or everything if `whole` is set. `go_on` gets the size of
/// each piece before it is read and can end the work.
pub fn same_start(
    a: &Path,
    b: &Path,
    size: u64,
    whole: bool,
    go_on: &dyn Fn(u64) -> bool,
) -> io::Result<bool> {
    let (mut a, mut b) = (File::open(a)?, File::open(b)?);
    let step = if whole { BLOCK } else { PIECE };
    let (mut buf_a, mut buf_b) = (vec![0; step], vec![0; step]);
    let starts: Vec<u64> = if whole {
        (0..size).step_by(step).collect()
    } else {
        offsets(size, 16)
    };
    for at in starts {
        let len = (size - at).min(step as u64) as usize;
        if !go_on(len as u64) {
            return Err(stopped());
        }
        a.seek(SeekFrom::Start(at))?;
        b.seek(SeekFrom::Start(at))?;
        let n = read_full(&mut a, &mut buf_a[..len])?;
        let m = read_full(&mut b, &mut buf_b[..len])?;
        if n != len || m != len || buf_a[..n] != buf_b[..m] {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Flaky(Vec<io::Result<usize>>);

    impl Read for Flaky {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            self.0.remove(0)
        }
    }

    #[test]
    fn read_full_retries_interrupts_and_reports_errors() {
        let interrupted = || Err(io::Error::from(io::ErrorKind::Interrupted));
        let mut r = Flaky(vec![Ok(2), interrupted(), Ok(1), Ok(0)]);
        assert_eq!(read_full(&mut r, &mut [0; 8]).unwrap(), 3);
        let mut r = Flaky(vec![Ok(2), Err(io::Error::other("disk"))]);
        assert!(read_full(&mut r, &mut [0; 8]).is_err());
    }

    #[test]
    fn hash_matches_the_library() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        let data = vec![7u8; BLOCK + 5];
        fs::write(&path, &data).unwrap();
        let progress = Progress::default();
        assert_eq!(
            hash_file(&path, &progress).unwrap(),
            *blake3::hash(&data).as_bytes()
        );
        assert_eq!(progress.snapshot().bytes_done, data.len() as u64);
        progress.stop();
        assert!(hash_file(&path, &progress).is_err());
        assert!(same_start(&path, &path, 10, true, &|_| false).is_err());
    }

    #[test]
    fn samples_see_both_ends_and_the_middle() {
        let dir = tempfile::tempdir().unwrap();
        let size = 3 * BLOCK;
        let base = vec![1u8; size];
        let path = dir.path().join("a");
        fs::write(&path, &base).unwrap();
        let first = sample_file(&path, size as u64).unwrap();
        for spot in [0, size / 2, size - 1] {
            let mut other = base.clone();
            other[spot] = 2;
            fs::write(&path, &other).unwrap();
            assert_ne!(sample_file(&path, size as u64).unwrap(), first, "{spot}");
        }
        assert!(worth_sampling(size as u64) && !worth_sampling(10));
    }

    #[test]
    fn same_start_checks_prefixes() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        let long: Vec<u8> = (0..3 * BLOCK).map(|i| (i % 251) as u8).collect();
        fs::write(&a, &long).unwrap();
        fs::write(&b, &long[..2 * BLOCK]).unwrap();
        let go_on = |_| true;
        let size = 2 * BLOCK as u64;
        for whole in [false, true] {
            assert!(same_start(&a, &b, size, whole, &go_on).unwrap());
            assert!(same_start(&a, &b, 0, whole, &go_on).unwrap());
            // Shorter than it claims to be.
            assert!(!same_start(&a, &b, size + 10, whole, &go_on).unwrap());
        }
        let mut other = long[..2 * BLOCK].to_vec();
        *other.last_mut().unwrap() ^= 1;
        fs::write(&b, &other).unwrap();
        assert!(!same_start(&a, &b, size, false, &go_on).unwrap());
        assert!(!same_start(&a, &b, size, true, &go_on).unwrap());
    }

    #[test]
    fn no_store_forgets() {
        let meta = Meta { size: 1, mtime: 1 };
        NoStore.put(Path::new("x"), meta, [0; 32]);
        NoStore.forget(Path::new("x"));
        NoStore.flush();
        assert_eq!(NoStore.get(Path::new("x"), meta), None);
    }
}

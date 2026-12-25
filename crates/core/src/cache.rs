//! Hashes kept between runs in a small SQLite database.

use std::path::Path;
use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, params};

use crate::hash::{Hash, HashStore};
use crate::model::Meta;

pub struct HashCache {
    inner: Mutex<Inner>,
}

struct Inner {
    db: Connection,
    pending: Vec<(String, Meta, Hash)>,
}

const BATCH: usize = 512;

impl HashCache {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        match Self::try_open(path) {
            Ok(cache) => Ok(cache),
            // The cache can always be rebuilt, so a damaged file is replaced.
            Err(_) => {
                let _ = std::fs::remove_file(path);
                Self::try_open(path)
            }
        }
    }

    fn try_open(path: &Path) -> rusqlite::Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS hashes (
                 path TEXT PRIMARY KEY,
                 size INTEGER NOT NULL,
                 mtime INTEGER NOT NULL,
                 hash BLOB NOT NULL
             ) WITHOUT ROWID;",
        )?;
        Ok(Self {
            inner: Mutex::new(Inner {
                db,
                pending: Vec::new(),
            }),
        })
    }
}

impl Inner {
    fn get(&self, path: &str, meta: Meta) -> rusqlite::Result<Option<Hash>> {
        self.db
            .prepare_cached("SELECT hash FROM hashes WHERE path = ? AND size = ? AND mtime = ?")?
            .query_row(params![path, meta.size as i64, meta.mtime], |row| {
                row.get(0)
            })
            .optional()
    }

    fn flush(&mut self) -> rusqlite::Result<()> {
        let tx = self.db.transaction()?;
        {
            let mut insert =
                tx.prepare_cached("INSERT OR REPLACE INTO hashes VALUES (?, ?, ?, ?)")?;
            for (path, meta, hash) in self.pending.drain(..) {
                insert.execute(params![path, meta.size as i64, meta.mtime, hash])?;
            }
        }
        tx.commit()
    }
}

/// Failures only cost time, so they are ignored: the hash is computed again.
impl HashStore for HashCache {
    fn get(&self, path: &Path, meta: Meta) -> Option<Hash> {
        let inner = self.inner.lock().unwrap();
        inner.get(path.to_str()?, meta).ok().flatten()
    }

    fn forget(&self, path: &Path) {
        let Some(path) = path.to_str() else { return };
        let mut inner = self.inner.lock().unwrap();
        inner.pending.retain(|(p, _, _)| p != path);
        let _ = inner
            .db
            .prepare_cached("DELETE FROM hashes WHERE path = ?")
            .and_then(|mut delete| delete.execute([path]));
    }

    fn put(&self, path: &Path, meta: Meta, hash: Hash) {
        let Some(path) = path.to_str() else { return };
        let mut inner = self.inner.lock().unwrap();
        inner.pending.push((path.to_owned(), meta, hash));
        if inner.pending.len() >= BATCH {
            let _ = inner.flush();
        }
    }

    fn flush(&self) {
        let _ = self.inner.lock().unwrap().flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_until_the_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cache.sqlite");
        let (path, meta) = (Path::new("/a/б"), Meta { size: 5, mtime: -7 });
        {
            let cache = HashCache::open(&file).unwrap();
            cache.put(path, meta, [9; 32]);
            cache.flush();
        }
        let cache = HashCache::open(&file).unwrap();
        assert_eq!(cache.get(path, meta), Some([9; 32]));
        assert_eq!(cache.get(path, Meta { size: 6, ..meta }), None);
        assert_eq!(cache.get(path, Meta { mtime: 0, ..meta }), None);
        assert_eq!(cache.get(Path::new("/other"), meta), None);
        cache.forget(path);
        assert_eq!(cache.get(path, meta), None);
        // Also before it reaches the disk.
        cache.put(path, meta, [9; 32]);
        cache.forget(path);
        cache.flush();
        assert_eq!(cache.get(path, meta), None);
    }

    #[test]
    fn full_batches_are_written_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let cache = HashCache::open(&dir.path().join("c")).unwrap();
        let meta = Meta { size: 1, mtime: 1 };
        for i in 0..BATCH {
            cache.put(Path::new(&format!("/{i}")), meta, [1; 32]);
        }
        assert_eq!(cache.get(Path::new("/0"), meta), Some([1; 32]));
    }

    #[test]
    fn a_damaged_cache_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cache.sqlite");
        std::fs::write(&file, "this is not a database, not even close to one").unwrap();
        assert!(HashCache::open(&file).is_ok());
    }
}

//! Sessions on disk. Each one lives in its own SQLite file.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::compare::Mode;
use crate::jobs::{Job, Tally};
use crate::model::{Side, Tree};
use crate::plan::{Action, Choice, HISTORY_LIMIT, Plan};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    /// Started, but the comparison is not finished.
    Comparing,
    /// Files are being chosen.
    Choosing,
    /// Files are being copied. Found on start, it means the program was cut off.
    Running,
    Paused,
    Finished,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Info {
    pub id: String,
    pub created: i64,
    pub updated: i64,
    pub left: String,
    pub right: String,
    pub mode: Mode,
    pub excludes: Vec<String>,
    pub state: State,
    /// Keep replaced files.
    pub backup: bool,
    /// Check the hash of every copy.
    pub verify: bool,
    pub tally: Tally,
    /// Ticks to repeat after the comparison.
    pub inherit: Vec<(String, Side)>,
}

impl Info {
    pub fn root(&self, side: Side) -> &Path {
        Path::new(match side {
            Side::Left => &self.left,
            Side::Right => &self.right,
        })
    }

    pub fn roots(&self) -> [&Path; 2] {
        Side::BOTH.map(|side| self.root(side))
    }
}

/// Settings for a new session.
#[derive(Debug, Clone, Default)]
pub struct NewSession {
    pub left: String,
    pub right: String,
    pub mode: Mode,
    pub excludes: Vec<String>,
    pub inherit: Vec<(String, Side)>,
}

#[derive(Debug)]
pub enum Listed {
    Session {
        info: Info,
        bytes: u64,
    },
    /// The file cannot be read, but it can be deleted.
    Damaged {
        id: String,
        bytes: u64,
    },
}

impl Listed {
    pub fn id(&self) -> &str {
        match self {
            Listed::Session { info, .. } => &info.id,
            Listed::Damaged { id, .. } => id,
        }
    }

    pub fn bytes(&self) -> u64 {
        match self {
            Listed::Session { bytes, .. } | Listed::Damaged { bytes, .. } => *bytes,
        }
    }
}

pub type Result<T> = std::result::Result<T, StoreError>;

#[derive(Debug)]
pub struct StoreError(pub String);

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

macro_rules! store_error_from {
    ($($kind:ty),*) => {
        $(impl From<$kind> for StoreError {
            fn from(err: $kind) -> Self {
                Self(err.to_string())
            }
        })*
    };
}

store_error_from!(
    rusqlite::Error,
    io::Error,
    postcard::Error,
    serde_json::Error,
    lz4_flex::block::DecompressError
);

pub fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.unwrap_or_default().as_secs() as i64
}

/// The folder with all sessions.
#[derive(Debug, Clone)]
pub struct Library {
    dir: PathBuf,
}

const EXTENSION: &str = "sqlite";

impl Library {
    pub fn open(dir: impl Into<PathBuf>) -> io::Result<Self> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }

    fn file(&self, id: &str) -> PathBuf {
        self.dir.join(id).with_extension(EXTENSION)
    }

    pub fn create(&self, new: NewSession) -> Result<Session> {
        let created = now();
        let mut serial = 0;
        let id = loop {
            let id = format!("{created:x}{serial}");
            if !self.file(&id).exists() {
                break id;
            }
            serial += 1;
        };
        let info = Info {
            id: id.clone(),
            created,
            updated: created,
            left: new.left,
            right: new.right,
            mode: new.mode,
            excludes: new.excludes,
            state: State::Comparing,
            backup: true,
            verify: false,
            tally: Tally::default(),
            inherit: new.inherit,
        };
        let session = Session {
            db: connect(&self.file(&id))?,
            info,
        };
        session.db.execute_batch(SCHEMA)?;
        session.save_info()?;
        Ok(session)
    }

    pub fn load(&self, id: &str) -> Result<Session> {
        let path = self.file(id);
        if !path.exists() {
            return Err(StoreError(format!("no session {id}")));
        }
        let db = connect(&path)?;
        let info = read_info(&db)?;
        Ok(Session { db, info })
    }

    /// All sessions, the latest first.
    pub fn list(&self) -> Vec<Listed> {
        let mut out: Vec<Listed> = fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == EXTENSION))
            .filter_map(|p| Some(self.describe(p.file_stem()?.to_str()?)))
            .collect();
        out.sort_by_key(|l| match l {
            Listed::Session { info, .. } => (0, std::cmp::Reverse(info.updated), info.id.clone()),
            Listed::Damaged { id, .. } => (1, std::cmp::Reverse(0), id.clone()),
        });
        out
    }

    fn describe(&self, id: &str) -> Listed {
        let path = self.file(id);
        let sizes = self
            .parts(id)
            .into_iter()
            .filter_map(|p| fs::metadata(p).ok());
        let bytes = sizes.map(|m| m.len()).sum();
        match connect(&path)
            .map_err(StoreError::from)
            .and_then(|db| read_info(&db))
        {
            Ok(info) => Listed::Session { info, bytes },
            Err(_) => Listed::Damaged {
                id: id.to_owned(),
                bytes,
            },
        }
    }

    /// SQLite keeps recent changes in two files next to the database.
    fn parts(&self, id: &str) -> [PathBuf; 3] {
        ["", "-wal", "-shm"].map(|tail| {
            let mut name = self.file(id).into_os_string();
            name.push(tail);
            PathBuf::from(name)
        })
    }

    pub fn delete(&self, id: &str) -> io::Result<()> {
        for path in self.parts(id) {
            match fs::remove_file(path) {
                Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
                _ => {}
            }
        }
        Ok(())
    }
}

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS blobs (key TEXT PRIMARY KEY, value BLOB NOT NULL);
    CREATE TABLE IF NOT EXISTS history (seq INTEGER PRIMARY KEY AUTOINCREMENT, action BLOB NOT NULL);
    CREATE TABLE IF NOT EXISTS jobs (node INTEGER PRIMARY KEY, job BLOB NOT NULL);
    PRAGMA user_version = 1;
";

fn connect(path: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open(path)?;
    db.busy_timeout(Duration::from_secs(10))?;
    db.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
    Ok(db)
}

fn read_info(db: &Connection) -> Result<Info> {
    let raw = read_blob(db, "info")?.ok_or(StoreError("no session data".into()))?;
    Ok(serde_json::from_slice(&raw)?)
}

fn read_blob(db: &Connection, key: &str) -> Result<Option<Vec<u8>>> {
    let mut query = db.prepare_cached("SELECT value FROM blobs WHERE key = ?")?;
    Ok(query.query_row([key], |row| row.get(0)).optional()?)
}

fn write_blob(db: &Connection, key: &str, value: &[u8]) -> Result<()> {
    db.prepare_cached("INSERT OR REPLACE INTO blobs VALUES (?, ?)")?
        .execute(params![key, value])?;
    Ok(())
}

fn pack<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>> {
    Ok(lz4_flex::compress_prepend_size(&postcard::to_stdvec(
        value,
    )?))
}

fn unpack<T: DeserializeOwned>(raw: &[u8]) -> Result<T> {
    Ok(postcard::from_bytes(&lz4_flex::decompress_size_prepended(
        raw,
    )?)?)
}

pub struct Session {
    db: Connection,
    pub info: Info,
}

impl Session {
    /// Writes `info` and marks the session as just used.
    pub fn touch(&mut self) -> Result<()> {
        self.info.updated = now();
        self.save_info()
    }

    fn save_info(&self) -> Result<()> {
        write_blob(&self.db, "info", &serde_json::to_vec(&self.info)?)
    }

    /// Stores a finished comparison together with the ticks it starts with, or nothing at all.
    pub fn save_comparison(
        &mut self,
        tree: &Tree,
        plan: &mut Plan,
        action: Option<&Action>,
    ) -> Result<()> {
        self.info.state = State::Choosing;
        self.info.updated = now();
        let tx = self.db.transaction()?;
        write_blob(&tx, "tree", &pack(tree)?)?;
        if let Some(action) = action {
            write_action(&tx, plan, action)?;
        }
        write_blob(&tx, "info", &serde_json::to_vec(&self.info)?)?;
        Ok(tx.commit()?)
    }

    /// `None` if the comparison was never finished.
    pub fn load_tree(&self) -> Result<Option<Tree>> {
        read_blob(&self.db, "tree")?
            .map(|raw| unpack(&raw))
            .transpose()
    }

    /// Interface state, such as open folders. Its format is up to the caller.
    pub fn save_view(&self, view: &[u8]) -> Result<()> {
        write_blob(&self.db, "view", view)
    }

    pub fn load_view(&self) -> Result<Option<Vec<u8>>> {
        read_blob(&self.db, "view")
    }

    /// Stores a new action. Call it right after the plan has recorded one.
    pub fn save_action(&mut self, plan: &mut Plan, action: &Action) -> Result<()> {
        let tx = self.db.transaction()?;
        write_action(&tx, plan, action)?;
        Ok(tx.commit()?)
    }

    /// Stores the position in the history after undo or redo.
    pub fn save_cursor(&self, plan: &Plan) -> Result<()> {
        write_cursor(&self.db, plan)
    }

    pub fn load_plan(&self, tree: &Tree) -> Result<Plan> {
        let base: Vec<Choice> = match read_blob(&self.db, "base")? {
            Some(raw) => unpack(&raw)?,
            None => vec![Choice::Skip; tree.len()],
        };
        let mut query = self.db.prepare("SELECT action FROM history ORDER BY seq")?;
        let rows = query.query_map([], |row| row.get::<_, Vec<u8>>(0))?;
        let mut history: Vec<Action> = Vec::new();
        for raw in rows {
            history.push(unpack(&raw?)?);
        }
        let fits = |a: &Action| a.changes.iter().all(|c| (c.node as usize) < tree.len());
        if base.len() != tree.len() || !history.iter().all(fits) {
            return Err(StoreError("the plan does not match the comparison".into()));
        }
        let cursor: usize = match read_blob(&self.db, "cursor")? {
            Some(raw) => postcard::from_bytes(&raw)?,
            None => 0,
        };
        Ok(Plan::restore(base, history, cursor))
    }

    pub fn save_jobs(&mut self, jobs: &[Job]) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM jobs", [])?;
        for job in jobs {
            write_job(&tx, job)?;
        }
        Ok(tx.commit()?)
    }

    pub fn save_job(&self, job: &Job) -> Result<()> {
        write_job(&self.db, job)
    }

    pub fn load_jobs(&self) -> Result<Vec<Job>> {
        let mut query = self.db.prepare("SELECT job FROM jobs ORDER BY node")?;
        let rows = query.query_map([], |row| row.get::<_, Vec<u8>>(0))?;
        rows.map(|raw| Ok(postcard::from_bytes(&raw?)?)).collect()
    }
}

fn write_action(db: &Connection, plan: &mut Plan, action: &Action) -> Result<()> {
    let before = plan.cursor() as i64 - 1;
    db.execute(
        "DELETE FROM history WHERE seq IN
             (SELECT seq FROM history ORDER BY seq LIMIT -1 OFFSET ?)",
        [before],
    )?;
    db.execute("INSERT INTO history (action) VALUES (?)", [pack(action)?])?;
    let dropped = plan.trim(HISTORY_LIMIT);
    if dropped > 0 {
        db.execute(
            "DELETE FROM history WHERE seq IN
                 (SELECT seq FROM history ORDER BY seq LIMIT ?)",
            [dropped as i64],
        )?;
        write_blob(db, "base", &pack(plan.base())?)?;
    }
    write_cursor(db, plan)
}

fn write_cursor(db: &Connection, plan: &Plan) -> Result<()> {
    write_blob(db, "cursor", &postcard::to_stdvec(&plan.cursor())?)
}

fn write_job(db: &Connection, job: &Job) -> Result<()> {
    db.prepare_cached("INSERT OR REPLACE INTO jobs VALUES (?, ?)")?
        .execute(params![job.node, postcard::to_stdvec(job)?])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs;
    use crate::model::Status;
    use crate::model::testing::tree;
    use crate::plan::Label;
    use Side::{Left, Right};

    fn library() -> (tempfile::TempDir, Library) {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(dir.path().join("sessions")).unwrap();
        (dir, lib)
    }

    fn new(left: &str) -> NewSession {
        NewSession {
            left: left.into(),
            right: "/right".into(),
            ..NewSession::default()
        }
    }

    fn sample() -> Tree {
        tree(&[(0, "a", Status::Changed), (0, "b", Status::OnlyLeft)])
    }

    #[test]
    fn everything_survives_a_restart() {
        let (_dir, lib) = library();
        let t = sample();
        let mut s = lib.create(new("/left")).unwrap();
        let id = s.info.id.clone();
        assert!(s.load_tree().unwrap().is_none());
        assert!(s.load_view().unwrap().is_none());
        s.save_view(b"view").unwrap();
        let mut plan = Plan::new(t.len());
        s.save_comparison(&t, &mut plan, None).unwrap();
        assert_eq!(s.info.state, State::Choosing);
        for side in [Left, Right, Left] {
            let action = plan.set(&t, [0], side, true, Label::Tick).unwrap().clone();
            s.save_action(&mut plan, &action).unwrap();
        }
        plan.undo();
        s.save_cursor(&plan).unwrap();
        s.save_jobs(&jobs::build(&t, &plan, vec![])).unwrap();
        s.info.state = State::Paused;
        s.touch().unwrap();
        drop(s);

        let s = lib.load(&id).unwrap();
        assert_eq!(s.info.state, State::Paused);
        assert_eq!(s.info.root(Left), Path::new("/left"));
        assert_eq!(s.info.root(Right), Path::new("/right"));
        assert_eq!(s.load_tree().unwrap().unwrap(), t);
        assert_eq!(s.load_view().unwrap().unwrap(), b"view");
        let mut again = s.load_plan(&t).unwrap();
        assert_eq!(again, plan);
        assert!(again.is_ticked(0, Right));
        assert!(again.redo() && again.is_ticked(0, Left));
        let mut jobs = s.load_jobs().unwrap();
        assert_eq!(jobs.len(), 1);
        jobs[0].written = 3;
        s.save_job(&jobs[0]).unwrap();
        assert_eq!(s.load_jobs().unwrap()[0].written, 3);
    }

    #[test]
    fn a_comparison_is_saved_with_its_first_ticks() {
        let (_dir, lib) = library();
        let t = sample();
        let mut s = lib.create(new("/left")).unwrap();
        let mut plan = Plan::new(t.len());
        let old = [("a".to_string(), Right)];
        let action = plan.inherit(&t, &old).unwrap().clone();
        s.save_comparison(&t, &mut plan, Some(&action)).unwrap();
        let s = lib.load(&s.info.id).unwrap();
        assert_eq!(s.info.state, State::Choosing);
        assert_eq!(s.load_tree().unwrap().unwrap(), t);
        assert_eq!(s.load_plan(&t).unwrap(), plan);
        assert!(plan.is_ticked(0, Right));
    }

    #[test]
    fn a_new_action_replaces_the_redo_tail() {
        let (_dir, lib) = library();
        let t = sample();
        let mut s = lib.create(new("/left")).unwrap();
        let mut plan = Plan::new(t.len());
        let tick = |s: &mut Session, plan: &mut Plan, node, side| {
            let action = plan
                .set(&t, [node], side, true, Label::Tick)
                .unwrap()
                .clone();
            s.save_action(plan, &action).unwrap();
        };
        tick(&mut s, &mut plan, 0, Left);
        tick(&mut s, &mut plan, 0, Right);
        plan.undo();
        s.save_cursor(&plan).unwrap();
        tick(&mut s, &mut plan, 1, Left);
        assert_eq!(s.load_plan(&t).unwrap(), plan);
        assert_eq!(plan.cursor(), 2);
    }

    #[test]
    fn a_long_history_is_shortened() {
        let (_dir, lib) = library();
        let t = sample();
        let mut s = lib.create(new("/left")).unwrap();
        let mut plan = Plan::new(t.len());
        for i in 0..HISTORY_LIMIT + 5 {
            let side = if i % 2 == 0 { Left } else { Right };
            let action = plan.set(&t, [0], side, true, Label::Tick).unwrap().clone();
            s.save_action(&mut plan, &action).unwrap();
        }
        assert_eq!(plan.cursor(), HISTORY_LIMIT);
        assert_eq!(s.load_plan(&t).unwrap(), plan);
    }

    #[test]
    fn a_plan_for_another_tree_is_rejected() {
        let (_dir, lib) = library();
        let t = sample();
        let mut s = lib.create(new("/left")).unwrap();
        let mut plan = Plan::new(t.len());
        let action = plan.set(&t, [1], Left, true, Label::Tick).unwrap().clone();
        s.save_action(&mut plan, &action).unwrap();
        let small = tree(&[(0, "a", Status::Changed)]);
        let err = s.load_plan(&small).unwrap_err();
        assert!(err.to_string().contains("does not match"));
    }

    #[test]
    fn listing_and_deleting() {
        let (dir, lib) = library();
        let mut first = lib.create(new("/first")).unwrap();
        let second = lib.create(new("/second")).unwrap();
        assert_ne!(first.info.id, second.info.id);
        first.info.updated += 100;
        first.save_info().unwrap();
        fs::write(dir.path().join("sessions/broken.sqlite"), "garbage").unwrap();
        fs::write(dir.path().join("sessions/notes.txt"), "ignored").unwrap();
        let list = lib.list();
        assert_eq!(list.len(), 3);
        assert!(matches!(&list[0], Listed::Session { info, .. } if info.left == "/first"));
        assert!(matches!(&list[2], Listed::Damaged { .. }));
        assert_eq!(list[2].id(), "broken");
        assert!(list.iter().all(|l| l.bytes() > 0));
        let ids: Vec<String> = list.iter().map(|l| l.id().to_owned()).collect();
        drop((first, second));
        for id in ids {
            lib.delete(&id).unwrap();
        }
        assert!(lib.list().is_empty());
        assert!(lib.load("broken").is_err());
        fs::create_dir(dir.path().join("sessions/dir.sqlite")).unwrap();
        assert!(lib.delete("dir").is_err());
    }
}

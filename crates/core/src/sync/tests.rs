use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use tempfile::TempDir;

use super::*;
use crate::compare::{Mode, Request, compare};
use crate::glob::Excludes;
use crate::hash::NoStore;
use crate::jobs;
use crate::plan::{Label, Plan};
use Side::{Left, Right};

/// Collects updates and causes trouble on request.
#[derive(Default)]
struct Probe<'a> {
    updates: Vec<(usize, Job)>,
    on_write: Option<Box<dyn FnMut(u64) -> io::Result<()> + 'a>>,
    broken: bool,
    /// Results of the next flushes.
    flushes: Vec<io::Result<()>>,
    flushed: usize,
}

impl Sink for Probe<'_> {
    fn update(&mut self, index: usize, job: &Job) -> Result<(), StoreError> {
        if self.broken {
            return Err(StoreError("no room".into()));
        }
        self.updates.push((index, job.clone()));
        Ok(())
    }

    fn before_write(&mut self, written: u64) -> io::Result<()> {
        self.on_write.as_mut().map_or(Ok(()), |f| f(written))
    }

    fn flush(&mut self, root: &Path) -> io::Result<()> {
        self.flushed += 1;
        if self.flushes.is_empty() {
            return flush_disk(root);
        }
        self.flushes.remove(0)
    }
}

struct World {
    dir: TempDir,
    tree: Tree,
    plan: Plan,
    jobs: Vec<Job>,
    backup: bool,
    verify: bool,
    after_crash: bool,
    emptied: bool,
}

impl World {
    /// `files` lists `(side, path, content)`; a path that ends with `/` is a folder.
    fn new(files: &[(Side, &str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("l")).unwrap();
        fs::create_dir(dir.path().join("r")).unwrap();
        let mut world = Self {
            dir,
            tree: Tree::default(),
            plan: Plan::default(),
            jobs: vec![],
            backup: true,
            verify: false,
            after_crash: false,
            emptied: false,
        };
        for (side, path, data) in files {
            world.write(*side, path, data.as_bytes(), 1000);
        }
        world.compare();
        world
    }

    fn root(&self, side: Side) -> PathBuf {
        self.dir.path().join(if side == Left { "l" } else { "r" })
    }

    fn at(&self, side: Side, path: &str) -> PathBuf {
        self.root(side).join(path)
    }

    fn write(&self, side: Side, path: &str, data: &[u8], time: u64) {
        let full = self.at(side, path);
        if path.ends_with('/') {
            return fs::create_dir_all(full).unwrap();
        }
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(&full, data).unwrap();
        let file = OpenOptions::new().write(true).open(&full).unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(time))
            .unwrap();
    }

    fn compare(&mut self) {
        self.tree = compare(&Request {
            left: &self.root(Left),
            right: &self.root(Right),
            mode: Mode::Normal,
            excludes: &Excludes::default(),
            store: &NoStore,
            progress: &Progress::default(),
        })
        .unwrap();
        self.plan = Plan::new(self.tree.len());
    }

    fn tick(&mut self, side: Side, paths: &[&str]) {
        let ids: Vec<NodeId> = paths.iter().map(|p| self.tree.find(p).expect(p)).collect();
        self.plan
            .set(&self.tree, ids, side, true, Label::Tick)
            .unwrap();
        self.jobs = jobs::build(&self.tree, &self.plan, std::mem::take(&mut self.jobs));
    }

    fn run_with(&mut self, sink: &mut dyn Sink, progress: &Progress) -> Result<(), Pause> {
        let (left, right) = (self.root(Left), self.root(Right));
        let setup = Setup {
            tree: &self.tree,
            left: &left,
            right: &right,
            session: "t",
            backup: self.backup.then_some("run"),
            verify: self.verify,
            start: match (self.emptied, self.after_crash) {
                (true, _) => Start::Emptied,
                (_, true) => Start::AfterCrash,
                _ => Start::Normal,
            },
            progress,
            hashes: &NoStore,
        };
        let result = run(&setup, &mut self.jobs, sink);
        self.after_crash = result.as_ref().is_err_and(|stop| stop.recheck);
        let result = result.map_err(|stop| stop.why);
        let seen = progress.snapshot();
        if result.is_ok() {
            let tally = Tally::of(&self.jobs);
            assert_eq!(seen.files_done, tally.total, "the bar reaches the end");
            assert_eq!(seen.bytes_done, tally.bytes_done);
        }
        result
    }

    fn run(&mut self) -> Result<(), Pause> {
        self.run_with(&mut Probe::default(), &Progress::default())
    }

    fn state(&self, path: &str) -> &JobState {
        let id = self.tree.find(path).unwrap();
        &self.jobs.iter().find(|j| j.node == id).unwrap().state
    }

    fn skipped(&self, path: &str) -> &SkipReason {
        match self.state(path) {
            JobState::Skipped(reason) => reason,
            other => panic!("{path}: {other:?}"),
        }
    }

    /// Every file on one side with its content.
    fn files(&self, side: Side) -> BTreeMap<String, Vec<u8>> {
        fn visit(dir: &Path, root: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
            for entry in fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                let name = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .replace('\\', "/");
                if path.is_dir() {
                    out.insert(format!("{name}/"), vec![]);
                    visit(&path, root, out);
                } else {
                    out.insert(name, fs::read(&path).unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        visit(&self.root(side), &self.root(side), &mut out);
        out
    }

    fn text(&self, side: Side, path: &str) -> String {
        fs::read_to_string(self.at(side, path)).unwrap()
    }

    fn part(&self, side: Side, path: &str) -> PathBuf {
        let id = self.tree.find(path).unwrap();
        self.at(side, path).with_file_name(part_name("t", id))
    }

    fn has_parts(&self) -> bool {
        Side::BOTH
            .iter()
            .any(|s| self.files(*s).keys().any(|n| n.contains(".part")))
    }
}

fn big(blocks: usize) -> Vec<u8> {
    (0..blocks * BLOCK + 10)
        .map(|i| (i / 7 % 256) as u8)
        .collect()
}

#[test]
fn all_kinds_of_jobs_in_both_directions() {
    let mut w = World::new(&[
        (Left, "sub/deep/new.txt", "new"),
        (Right, "right.txt", "from the right"),
        (Left, "changed", "left version"),
        (Right, "changed", "old"),
        (Left, "photos/named.jpg", "photo"),
        (Right, "IMG_1.jpg", "photo"),
        (Left, "empty/", ""),
        (Left, "untouched", "stays"),
    ]);
    w.tick(
        Left,
        &["sub/deep/new.txt", "changed", "photos/named.jpg", "empty"],
    );
    w.tick(Right, &["right.txt"]);
    w.run().unwrap();
    assert_eq!(w.text(Right, "sub/deep/new.txt"), "new");
    assert_eq!(w.text(Left, "right.txt"), "from the right");
    assert_eq!(w.text(Right, "changed"), "left version");
    assert_eq!(w.text(Right, ".dir_sync_old/run/changed"), "old");
    assert_eq!(w.text(Right, "photos/named.jpg"), "photo");
    assert!(!w.at(Right, "IMG_1.jpg").exists());
    assert!(w.at(Right, "empty").is_dir());
    assert!(!w.at(Right, "untouched").exists());
    assert!(!w.has_parts());
    let time = |side| {
        fs::metadata(w.at(side, "changed"))
            .unwrap()
            .modified()
            .unwrap()
    };
    assert_eq!(time(Left), time(Right));

    // A second comparison finds only the file that was left alone.
    w.compare();
    let different = w
        .tree
        .nodes
        .iter()
        .filter(|n| n.status != crate::model::Status::Same);
    let names: Vec<_> = different.map(|n| n.name.as_ref()).collect();
    assert_eq!(names, ["untouched"]);
}

#[test]
fn old_versions_can_be_dropped() {
    let mut w = World::new(&[(Left, "a", "new one"), (Right, "a", "old")]);
    w.backup = false;
    w.verify = true;
    w.tick(Left, &["a"]);
    w.run().unwrap();
    assert_eq!(
        w.files(Right),
        BTreeMap::from([("a".into(), b"new one".to_vec())])
    );
}

#[test]
fn files_that_changed_after_the_comparison_are_skipped() {
    let mut w = World::new(&[
        (Left, "gone", "1"),
        (Left, "edited", "22"),
        (Left, "appeared", "333"),
        (Left, "replaced", "left"),
        (Right, "replaced", "right side"),
        (Left, "vanished", "left"),
        (Right, "vanished", "right side"),
        (Left, "name-new", "renamed"),
        (Right, "name-old", "renamed"),
        (Left, "other-new", "rename 2"),
        (Right, "other-old", "rename 2"),
        (Left, "fine", "fine"),
    ]);
    let all = [
        "gone",
        "edited",
        "appeared",
        "replaced",
        "vanished",
        "name-new",
        "other-new",
        "fine",
    ];
    w.tick(Left, &all);
    fs::remove_file(w.at(Left, "gone")).unwrap();
    w.write(Left, "edited", b"more text", 1000);
    w.write(Right, "appeared", b"mine", 1000);
    w.write(Right, "replaced", b"right side", 5000);
    fs::remove_file(w.at(Right, "vanished")).unwrap();
    w.write(Right, "name-old", b"different", 9000);
    w.write(Right, "other-new", b"in the way", 1000);
    w.run().unwrap();
    assert_eq!(*w.skipped("gone"), SkipReason::SourceGone);
    assert_eq!(*w.skipped("edited"), SkipReason::SourceChanged);
    assert_eq!(*w.skipped("appeared"), SkipReason::TargetExists);
    assert_eq!(*w.skipped("replaced"), SkipReason::TargetChanged);
    assert_eq!(*w.skipped("vanished"), SkipReason::TargetChanged);
    assert_eq!(*w.skipped("name-new"), SkipReason::TargetChanged);
    assert_eq!(*w.skipped("other-new"), SkipReason::TargetExists);
    assert_eq!(*w.state("fine"), JobState::Done);
    assert_eq!(w.text(Right, "appeared"), "mine");
    assert_eq!(w.text(Right, "replaced"), "right side");
    assert_eq!(w.text(Right, "other-new"), "in the way");
}

#[test]
fn a_source_edited_during_the_copy_is_not_published() {
    let mut w = World::new(&[]);
    w.write(Left, "f", &big(3), 1000);
    w.compare();
    w.tick(Left, &["f"]);
    let source = w.at(Left, "f");
    let mut probe = Probe {
        on_write: Some(Box::new(move |at| {
            if at == 0 {
                fs::write(&source, "now it is short").unwrap();
            }
            Ok(())
        })),
        ..Probe::default()
    };
    w.run_with(&mut probe, &Progress::default()).unwrap();
    assert_eq!(*w.skipped("f"), SkipReason::SourceChanged);
    assert!(w.files(Right).is_empty());
}

/// Runs until `blocks` blocks of the current file are written, then presses pause.
fn pause_after(w: &mut World, blocks: usize) {
    let progress = Progress::default();
    let mut probe = Probe {
        on_write: Some(Box::new(|at| {
            if at == ((blocks - 1) * BLOCK) as u64 {
                progress.stop();
            }
            Ok(())
        })),
        ..Probe::default()
    };
    assert_eq!(w.run_with(&mut probe, &progress), Err(Pause::User));
    let seen = progress.snapshot().bytes_done;
    drop(probe);
    assert_eq!(seen, (blocks * BLOCK) as u64);
}

#[test]
fn a_paused_file_continues_from_the_same_place() {
    let mut w = World::new(&[]);
    let data = big(4);
    w.write(Left, "sub/f", &data, 1000);
    w.compare();
    w.tick(Left, &["sub/f"]);
    pause_after(&mut w, 2);
    assert_eq!(w.jobs[0].written, 2 * BLOCK as u64);
    assert!(
        !w.at(Right, "sub/f").exists(),
        "no half-made file under the real name"
    );

    let mut first = None;
    let mut probe = Probe {
        on_write: Some(Box::new(|at| {
            first.get_or_insert(at);
            Ok(())
        })),
        ..Probe::default()
    };
    w.run_with(&mut probe, &Progress::default()).unwrap();
    drop(probe);
    assert_eq!(
        first,
        Some(2 * BLOCK as u64),
        "the first half is not written again"
    );
    assert_eq!(fs::read(w.at(Right, "sub/f")).unwrap(), data);
    assert!(!w.has_parts());
}

#[test]
fn progress_inside_a_large_file_is_noted() {
    let mut w = World::new(&[]);
    w.write(Left, "f", b"", 1000);
    let file = OpenOptions::new().write(true).open(w.at(Left, "f"));
    file.unwrap().set_len(FLUSH_EVERY + 5).unwrap();
    w.compare();
    w.tick(Left, &["f"]);
    let mut broken = Probe {
        broken: true,
        ..Probe::default()
    };
    let result = w.run_with(&mut broken, &Progress::default());
    assert_eq!(result, Err(Pause::Store("no room".into())));
    assert_eq!(w.jobs[0].written, FLUSH_EVERY);

    fs::remove_file(w.part(Right, "f")).unwrap();
    let mut probe = Probe::default();
    w.run_with(&mut probe, &Progress::default()).unwrap();
    let notes: Vec<_> = probe.updates.iter().map(|(_, j)| &j.state).collect();
    assert_eq!(notes, [&JobState::Pending, &JobState::Done]);
    assert_eq!(probe.updates[0].1.written, FLUSH_EVERY);
}

#[test]
fn a_damaged_part_is_not_trusted() {
    let mut w = World::new(&[]);
    let data = big(4);
    w.write(Left, "f", &data, 1000);
    w.compare();
    w.tick(Left, &["f"]);
    pause_after(&mut w, 3);
    let part = w.part(Right, "f");
    let mut bytes = fs::read(&part).unwrap();
    bytes[BLOCK + 5] ^= 1;
    bytes.extend([0; 100]);
    fs::write(&part, bytes).unwrap();
    w.run().unwrap();
    assert_eq!(fs::read(w.at(Right, "f")).unwrap(), data);
}

#[test]
fn a_copy_that_reads_back_wrong_is_made_again_or_rejected() {
    for (damage_twice, resumed) in [(false, true), (true, true), (true, false)] {
        let mut w = World::new(&[]);
        let data = big(3);
        w.write(Left, "f", &data, 1000);
        w.compare();
        w.tick(Left, &["f"]);
        w.verify = true;
        if resumed {
            pause_after(&mut w, 1);
        }
        let part = w.part(Right, "f");
        let mut times = 0;
        let mut probe = Probe {
            on_write: Some(Box::new(|at| {
                // Spoil an earlier byte behind the back of the copier.
                if at == 2 * BLOCK as u64 && (times == 0 || damage_twice) {
                    times += 1;
                    let mut file = OpenOptions::new().write(true).open(&part)?;
                    file.seek(SeekFrom::Start(3))?;
                    file.write_all(b"spoiled")?;
                }
                Ok(())
            })),
            ..Probe::default()
        };
        w.run_with(&mut probe, &Progress::default()).unwrap();
        drop(probe);
        if damage_twice {
            assert_eq!(*w.skipped("f"), SkipReason::CheckFailed);
            assert!(w.files(Right).is_empty());
        } else {
            assert_eq!(fs::read(w.at(Right, "f")).unwrap(), data);
        }
    }
}

#[test]
fn a_full_disk_pauses_and_a_bad_file_does_not() {
    let mut w = World::new(&[(Left, "a", "aaa"), (Left, "b", "bbb")]);
    w.tick(Left, &["a", "b"]);
    for (kind, pause) in [
        (ErrorKind::StorageFull, Some(Pause::DiskFull(Right))),
        (ErrorKind::PermissionDenied, None),
        (ErrorKind::Other, None),
    ] {
        let mut calls = 0;
        let mut probe = Probe {
            on_write: Some(Box::new(|_| {
                calls += 1;
                if calls == 1 {
                    Err(io::Error::new(kind, "trouble"))
                } else {
                    Ok(())
                }
            })),
            ..Probe::default()
        };
        let result = w.run_with(&mut probe, &Progress::default());
        drop(probe);
        assert_eq!(result.err(), pause);
        if pause.is_some() {
            assert!(w.jobs.iter().all(Job::is_pending));
            continue;
        }
        let reason = w.skipped("a").clone();
        match kind {
            ErrorKind::PermissionDenied => assert_eq!(reason, SkipReason::NoPermission),
            _ => assert_eq!(reason, SkipReason::Io("trouble".into())),
        }
        assert_eq!(*w.state("b"), JobState::Done);
        assert!(!w.has_parts());
        // The next round starts with the same two files.
        fs::remove_file(w.at(Right, "b")).unwrap();
        w.jobs.iter_mut().for_each(|j| j.state = JobState::Pending);
    }
}

#[test]
fn a_missing_root_pauses() {
    let mut w = World::new(&[(Left, "a", "aaa"), (Left, "b", "bbb"), (Right, "c", "c")]);
    w.tick(Left, &["a", "b"]);
    let (right, away) = (w.root(Right), w.dir.path().join("away"));
    fs::rename(&right, &away).unwrap();
    assert_eq!(w.run(), Err(Pause::RootGone(Right)));
    // The mount point is there, the disk is not.
    fs::create_dir(&right).unwrap();
    assert_eq!(w.run(), Err(Pause::RootEmpty(Right)));
    assert!(
        fs::read_dir(&right).unwrap().next().is_none(),
        "nothing went to the wrong place"
    );
    fs::remove_dir(&right).unwrap();
    fs::rename(&away, &right).unwrap();

    // The disk goes away between two files.
    let gone = std::cell::Cell::new(false);
    struct Unplug<'a>(&'a Path, &'a Path, &'a std::cell::Cell<bool>);
    impl Sink for Unplug<'_> {
        fn update(&mut self, _: usize, _: &Job) -> Result<(), StoreError> {
            if !self.2.replace(true) {
                fs::rename(self.0, self.1).unwrap();
            }
            Ok(())
        }
    }
    let result = w.run_with(&mut Unplug(&right, &away, &gone), &Progress::default());
    assert_eq!(result, Err(Pause::RootGone(Right)));
    assert!(w.jobs[1].is_pending());
    fs::rename(&away, &right).unwrap();
    w.run().unwrap();
    assert_eq!(w.text(Right, "b"), "bbb");
}

// Windows does not let a folder with open files be renamed.
#[cfg(unix)]
#[test]
fn an_error_after_the_root_is_gone_pauses() {
    let mut w = World::new(&[(Left, "a", "aaa")]);
    w.tick(Left, &["a"]);
    let (left, away) = (w.root(Left), w.dir.path().join("away"));
    let mut probe = Probe {
        on_write: Some(Box::new(move |_| {
            fs::rename(&left, &away).unwrap();
            Err(io::Error::other("device not configured"))
        })),
        ..Probe::default()
    };
    let result = w.run_with(&mut probe, &Progress::default());
    assert_eq!(result, Err(Pause::RootGone(Left)));
}

#[test]
fn renaming_everything_does_not_look_like_a_missing_disk() {
    let mut w = World::new(&[
        (Left, "a", "one"),
        (Right, "b", "one"),
        (Left, "c", "three"),
    ]);
    w.tick(Left, &["a"]);
    w.run().unwrap();
    assert_eq!(*w.state("a"), JobState::Done);
    w.tick(Left, &["c"]);
    w.run().unwrap();
    assert_eq!(w.text(Right, "c"), "three");
}

#[test]
fn a_broken_session_file_pauses() {
    let mut w = World::new(&[(Left, "a", "aaa")]);
    w.tick(Left, &["a"]);
    let mut probe = Probe {
        broken: true,
        ..Probe::default()
    };
    let result = w.run_with(&mut probe, &Progress::default());
    assert_eq!(result, Err(Pause::Store("no room".into())));
    // The file was copied, only the note is missing. The next run sees that.
    w.jobs[0].state = JobState::Pending;
    w.run().unwrap();
    assert_eq!(*w.state("a"), JobState::Done);
}

#[test]
fn stop_before_the_first_file() {
    let mut w = World::new(&[(Left, "a", "aaa")]);
    w.tick(Left, &["a"]);
    let progress = Progress::default();
    progress.stop();
    assert_eq!(
        w.run_with(&mut Probe::default(), &progress),
        Err(Pause::User)
    );
    assert!(w.files(Right).is_empty());
}

#[test]
fn crashes_between_steps_are_repaired() {
    let mut w = World::new(&[
        (Left, "replace", "new text"),
        (Right, "replace", "old"),
        (Left, "to", "moved"),
        (Right, "from", "moved"),
        (Left, "dir/", ""),
        (Right, "stay", "x"),
    ]);
    w.tick(Left, &["replace", "to", "dir"]);
    // The old file was set aside, but the new one did not get its name.
    fs::rename(w.at(Right, "replace"), w.dir.path().join("aside")).unwrap();
    fs::write(w.part(Right, "replace"), "new text").unwrap();
    // The rename and the new folder were done, but not noted down.
    fs::rename(w.at(Right, "from"), w.at(Right, "to")).unwrap();
    fs::create_dir(w.at(Right, "dir")).unwrap();
    w.run().unwrap();
    assert!(w.jobs.iter().all(|j| j.state == JobState::Done));
    assert_eq!(w.text(Right, "replace"), "new text");
    assert!(!w.has_parts());
}

#[test]
fn recent_copies_are_checked_after_a_crash() {
    let mut w = World::new(&[
        (Left, "bad", "important"),
        (Left, "good", "fine"),
        (Left, "edited", "was here"),
        (Left, "gone", "was here too"),
        (Left, "early", "long ago"),
        (Left, "moved on", "first"),
        (Left, "blocked", "x"),
        (Left, "to", "renamed"),
        (Right, "from", "renamed"),
        (Left, "empty/", ""),
    ]);
    w.tick(
        Left,
        &[
            "bad", "good", "edited", "gone", "early", "moved on", "blocked", "to", "empty",
        ],
    );
    w.run().unwrap();
    let early = w.tree.find("early").unwrap();
    let job = w.jobs.iter_mut().find(|j| j.node == early).unwrap();
    job.finished_at -= 1000;
    w.write(Right, "bad", b"import\0\0\0", 1000);
    w.write(Right, "early", b"broken!!", 1000);
    w.write(Right, "edited", b"by the user", 7000);
    w.write(Left, "moved on", b"second", 8000);
    fs::remove_file(w.at(Right, "gone")).unwrap();
    fs::remove_file(w.at(Right, "blocked")).unwrap();
    fs::create_dir(w.at(Right, "blocked")).unwrap();
    // The disk lost the last changes of names.
    fs::rename(w.at(Right, "to"), w.at(Right, "from")).unwrap();
    fs::remove_dir(w.at(Right, "empty")).unwrap();

    w.after_crash = true;
    let mut probe = Probe::default();
    w.run_with(&mut probe, &Progress::default()).unwrap();
    assert!(!w.after_crash);
    assert_eq!(w.text(Right, "bad"), "important");
    assert_eq!(w.text(Right, "gone"), "was here too");
    assert_eq!(w.text(Right, "edited"), "by the user");
    assert_eq!(*w.skipped("edited"), SkipReason::TargetChanged);
    assert_eq!(*w.skipped("blocked"), SkipReason::TargetExists);
    assert_eq!(*w.state("moved on"), JobState::Done);
    assert_eq!(w.text(Right, "moved on"), "first");
    assert_eq!(w.text(Right, "to"), "renamed");
    assert!(w.at(Right, "empty").is_dir());
    assert_eq!(
        w.text(Right, "early"),
        "broken!!",
        "too long ago to be checked"
    );
    // It looked like our copy, but nobody can know for sure.
    let kept = fs::read(w.at(Right, ".dir_sync_old/run/bad")).unwrap();
    assert_eq!(kept, b"import\0\0\0");
    let good = w.tree.find("good").unwrap();
    assert!(probe.updates.iter().all(|(_, job)| job.node != good));
    // The same check with a broken session file.
    w.write(Right, "bad", b"import\0\0\0", 1000);
    w.after_crash = true;
    let mut probe = Probe {
        broken: true,
        ..Probe::default()
    };
    let result = w.run_with(&mut probe, &Progress::default());
    assert!(matches!(result, Err(Pause::Store(_))));
    assert!(w.after_crash);
}

#[test]
fn the_check_after_a_crash_is_not_lost() {
    let mut w = World::new(&[(Left, "a", "aaa"), (Right, "stay", "x")]);
    w.tick(Left, &["a"]);
    w.run().unwrap();
    w.write(Right, "a", b"a\0\0", 1000);
    w.after_crash = true;
    // The disk is not back yet.
    let (right, away) = (w.root(Right), w.dir.path().join("away"));
    fs::rename(&right, &away).unwrap();
    assert_eq!(w.run(), Err(Pause::RootGone(Right)));
    assert!(w.after_crash);
    fs::rename(&away, &right).unwrap();
    // The user changes their mind during the check.
    let progress = Progress::default();
    progress.stop();
    let result = w.run_with(&mut Probe::default(), &progress);
    assert_eq!(result, Err(Pause::User));
    assert!(w.after_crash);
    assert_eq!(*w.state("a"), JobState::Done);
    w.run().unwrap();
    assert!(!w.after_crash);
    assert_eq!(w.text(Right, "a"), "aaa");
}

// Windows does not let a folder with open files be renamed.
#[cfg(unix)]
#[test]
fn a_disk_that_goes_away_calls_for_a_check() {
    let mut w = World::new(&[(Left, "a", "aaa"), (Left, "b", "bbb"), (Right, "c", "c")]);
    w.tick(Left, &["a", "b"]);
    let (right, away) = (w.root(Right), w.dir.path().join("away"));
    let mut probe = Probe {
        on_write: Some(Box::new({
            let (right, away) = (right.clone(), away.clone());
            let mut files = 0;
            move |_| {
                files += 1;
                if files == 2 {
                    fs::rename(&right, &away)?;
                    return Err(io::Error::other("no such device"));
                }
                Ok(())
            }
        })),
        ..Probe::default()
    };
    let result = w.run_with(&mut probe, &Progress::default());
    drop(probe);
    assert_eq!(result, Err(Pause::RootGone(Right)));
    assert!(w.after_crash, "the first copy may be damaged");
    fs::write(away.join("a"), "").unwrap();
    fs::remove_file(away.join("a")).unwrap();
    fs::rename(&away, &right).unwrap();
    w.run().unwrap();
    assert_eq!(w.text(Right, "a"), "aaa");
    assert_eq!(w.text(Right, "b"), "bbb");
}

#[test]
fn an_empty_mount_point_is_noticed_after_the_first_file_too() {
    let mut w = World::new(&[(Left, "a", "aaa"), (Left, "b", "bbb")]);
    w.tick(Left, &["a"]);
    w.run().unwrap();
    w.tick(Left, &["b"]);
    fs::remove_file(w.at(Right, "a")).unwrap();
    assert_eq!(w.run(), Err(Pause::RootEmpty(Right)));
    assert!(w.files(Right).is_empty());
}

#[test]
fn a_lost_replacement_is_repeated_and_keeps_the_old_version() {
    // With the same date the old version looks like a damaged copy.
    for date in [500, 1000] {
        let mut w = World::new(&[(Left, "a", "left text"), (Right, "stay", "x")]);
        w.write(Right, "a", b"old", date);
        w.compare();
        w.tick(Left, &["a"]);
        w.run().unwrap();
        // The disk went away before the flush, and nothing of that is left.
        fs::remove_dir_all(w.at(Right, BACKUP_DIR)).unwrap();
        w.write(Right, "a", b"old", date);
        w.after_crash = true;
        w.run().unwrap();
        assert_eq!(*w.state("a"), JobState::Done);
        assert_eq!(w.text(Right, "a"), "left text");
        assert_eq!(w.text(Right, ".dir_sync_old/run/a"), "old");
    }
}

#[test]
fn a_lost_copy_of_a_changed_source_is_not_done() {
    let mut w = World::new(&[
        (Left, "edited", "aaa"),
        (Left, "gone", "bbb"),
        (Left, "fine", "ccc"),
        (Left, "cut", "ddd"),
        (Right, "stay", "x"),
    ]);
    w.tick(Left, &["edited", "gone", "fine", "cut"]);
    w.run().unwrap();
    fs::remove_file(w.at(Right, "edited")).unwrap();
    fs::remove_file(w.at(Right, "gone")).unwrap();
    w.write(Right, "cut", b"d", 1000);
    w.write(Left, "edited", b"edited later", 9000);
    for name in ["gone", "fine", "cut"] {
        fs::remove_file(w.at(Left, name)).unwrap();
    }
    w.after_crash = true;
    w.run().unwrap();
    assert_eq!(*w.skipped("edited"), SkipReason::SourceChanged);
    assert_eq!(*w.skipped("gone"), SkipReason::SourceGone);
    assert_eq!(*w.skipped("cut"), SkipReason::SourceGone);
    // Everything that is still known about this one is right.
    assert_eq!(*w.state("fine"), JobState::Done);
}

#[test]
fn a_cut_off_copy_that_was_not_noted_down_is_repaired() {
    for old in [false, true] {
        let mut w = World::new(&[(Left, "a", "new text"), (Right, "stay", "x")]);
        if old {
            w.write(Right, "a", b"old", 500);
            w.compare();
        }
        w.tick(Left, &["a"]);
        // The name and the date reached the disk, the data did not.
        w.write(Right, "a", b"", 1000);
        w.after_crash = true;
        w.run().unwrap();
        assert_eq!(w.text(Right, "a"), "new text");
    }
}

#[test]
fn a_replacement_that_vanished_in_a_crash_is_made_again() {
    let mut w = World::new(&[
        (Left, "a", "new text"),
        (Right, "a", "old"),
        (Right, "stay", "x"),
    ]);
    w.tick(Left, &["a"]);
    fs::remove_file(w.at(Right, "a")).unwrap();
    w.after_crash = true;
    w.run().unwrap();
    assert_eq!(w.text(Right, "a"), "new text");
}

#[test]
fn a_disk_that_cannot_keep_the_data_calls_for_a_check() {
    let trouble = |kind| Err(io::Error::new(kind, "trouble"));
    for (kind, why) in [
        (
            ErrorKind::Other,
            Pause::WriteFailed(Right, "trouble".into()),
        ),
        (ErrorKind::StorageFull, Pause::DiskFull(Right)),
    ] {
        // The error comes after the last file, then in the middle of the second one.
        for (slow_file, pending) in [(1, 0), (2, 1)] {
            let mut w = World::new(&[(Left, "a", "aaa"), (Left, "b", "bbb"), (Right, "c", "c")]);
            w.tick(Left, &["a", "b"]);
            let mut files = 0;
            let mut probe = Probe {
                on_write: Some(Box::new(|_| {
                    files += 1;
                    if files == slow_file {
                        std::thread::sleep(FLUSH_PAUSE + Duration::from_millis(20));
                    }
                    Ok(())
                })),
                flushes: vec![trouble(kind)],
                ..Probe::default()
            };
            let result = w.run_with(&mut probe, &Progress::default());
            assert_eq!(probe.flushed, 1, "a second try would hide the error");
            drop(probe);
            assert_eq!(result, Err(why.clone()));
            assert!(w.after_crash);
            assert_eq!(Tally::of(&w.jobs).pending(), pending);
            // The copy was damaged, and the disk is still in trouble.
            w.write(Right, "a", b"\0\0\0", 1000);
            let mut probe = Probe {
                flushes: vec![trouble(kind)],
                ..Probe::default()
            };
            let result = w.run_with(&mut probe, &Progress::default());
            assert_eq!(result, Err(why.clone()));
            assert!(w.after_crash);
            w.run().unwrap();
            assert_eq!(w.text(Right, "a"), "aaa");
            assert_eq!(w.text(Right, "b"), "bbb");
        }
    }
}

#[test]
fn small_files_are_flushed_while_a_large_one_is_copied() {
    let mut w = World::new(&[(Left, "a", "aaa")]);
    w.write(Left, "b", &big(3), 1000);
    w.compare();
    w.tick(Left, &["a", "b"]);
    let mut probe = Probe {
        on_write: Some(Box::new(|at| {
            if at == BLOCK as u64 {
                std::thread::sleep(FLUSH_PAUSE + Duration::from_millis(20));
            }
            Ok(())
        })),
        flushes: vec![Err(io::Error::other("trouble"))],
        ..Probe::default()
    };
    let result = w.run_with(&mut probe, &Progress::default());
    drop(probe);
    assert!(matches!(result, Err(Pause::WriteFailed(..))));
    assert_eq!(w.jobs[1].written, 2 * BLOCK as u64);
    w.run().unwrap();
    assert_eq!(fs::read(w.at(Right, "b")).unwrap(), big(3));
}

#[test]
fn an_empty_folder_is_filled_again_if_the_user_agrees() {
    let mut w = World::new(&[
        (Left, "a", "aaa"),
        (Left, "b", "bbb"),
        (Left, "c", "new text"),
        (Right, "c", "old"),
        (Right, "own", "x"),
    ]);
    w.tick(Left, &["a", "b"]);
    w.run().unwrap();
    // Copied long ago, so it would not be checked after a crash.
    w.jobs[0].finished_at -= 1000;
    w.tick(Left, &["c"]);
    for name in ["a", "b", "c", "own"] {
        fs::remove_file(w.at(Right, name)).unwrap();
    }
    for crashed in [false, true] {
        w.after_crash = crashed;
        assert_eq!(w.run(), Err(Pause::RootEmpty(Right)));
    }
    w.emptied = true;
    w.run().unwrap();
    assert_eq!(w.text(Right, "a"), "aaa");
    assert_eq!(w.text(Right, "b"), "bbb");
    assert_eq!(w.text(Right, "c"), "new text");
}

#[test]
fn the_old_file_survives_a_failed_swap() {
    // What the renames do: work, fail, or work and report an error.
    type Rename = fn(&Path, &Path) -> io::Result<()>;
    let works: Rename = |a, b| fs::rename(a, b);
    let fails: Rename = |_, _| Err(io::Error::other("trouble"));
    let lies: Rename = |a, b| fs::rename(a, b).and_then(|()| Err(io::Error::other("trouble")));
    for (link, steps, new_in_place) in [
        (true, vec![lies], true),
        (true, vec![fails, fails], false),
        (true, vec![fails, lies], false),
        (false, vec![works, fails], false),
        (false, vec![works, lies], true),
        (false, vec![lies], false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let [part, target, old] = ["part", "target", "old"].map(|n| dir.path().join(n));
        fs::write(&part, "new").unwrap();
        fs::write(&target, "old").unwrap();
        // A link cannot be made to an existing name, so this forces the other way.
        if !link {
            fs::write(&old, "in the way").unwrap();
        }
        let left = std::cell::RefCell::new(steps.into_iter());
        let result = swap(&part, &target, &old, &|a, b| {
            let step = left.borrow_mut().next();
            step.map_or_else(|| fs::rename(a, b), |step| step(a, b))
        });
        assert_eq!(result.unwrap_err().to_string(), "trouble");
        let text = |path: &Path| fs::read_to_string(path).ok();
        if new_in_place {
            assert_eq!(text(&target).unwrap(), "new");
            assert_eq!(text(&old).unwrap(), "old");
        } else {
            assert_eq!(text(&target).unwrap(), "old");
        }
    }
}

#[test]
fn replaced_files_do_not_push_each_other_out() {
    let mut w = World::new(&[(Left, "a", "new text"), (Right, "a", "old")]);
    w.write(Right, ".dir_sync_old/run/a", b"older", 1000);
    w.write(Right, ".dir_sync_old/run/a (2)", b"oldest", 1000);
    w.tick(Left, &["a"]);
    w.run().unwrap();
    assert_eq!(w.text(Right, ".dir_sync_old/run/a"), "older");
    assert_eq!(w.text(Right, ".dir_sync_old/run/a (2)"), "oldest");
    assert_eq!(w.text(Right, ".dir_sync_old/run/a (3)"), "old");
}

#[test]
fn a_repeat_does_not_touch_later_work() {
    let mut w = World::new(&[(Left, "a", "important"), (Right, "stay", "x")]);
    w.tick(Left, &["a"]);
    // The run was cut off after it had decided to repeat the copy.
    w.jobs[0].redo = true;
    w.write(Right, "a", b"by the user", 7000);
    w.run().unwrap();
    assert_eq!(*w.skipped("a"), SkipReason::TargetExists);
    assert_eq!(w.text(Right, "a"), "by the user");
}

#[test]
fn a_damaged_file_with_the_right_date_is_replaced() {
    for backup in [true, false] {
        let mut w = World::new(&[(Left, "a", "new one"), (Right, "a", "old")]);
        w.backup = backup;
        w.tick(Left, &["a"]);
        w.write(Right, "a", b"n\0\0\0\0\0\0", 1000);
        w.run().unwrap();
        if backup {
            assert_eq!(w.text(Right, "a"), "new one");
            let kept = fs::read(w.at(Right, ".dir_sync_old/run/a")).unwrap();
            assert_eq!(kept, b"n\0\0\0\0\0\0");
        } else {
            // Nothing is thrown away without a copy.
            assert_eq!(*w.skipped("a"), SkipReason::TargetChanged);
        }
    }
}

#[test]
fn a_file_that_appears_during_the_copy_is_kept() {
    let mut w = World::new(&[
        (Left, "new", "from the left"),
        (Left, "both", "left version"),
        (Right, "both", "old"),
    ]);
    w.tick(Left, &["new", "both"]);
    let paths = ["new", "both"].map(|name| w.at(Right, name));
    let mut probe = Probe {
        on_write: Some(Box::new(|_| {
            paths.iter().try_for_each(|p| fs::write(p, "mine"))
        })),
        ..Probe::default()
    };
    w.run_with(&mut probe, &Progress::default()).unwrap();
    drop(probe);
    // The second file was already there when its own copy began.
    assert_eq!(*w.skipped("both"), SkipReason::TargetChanged);
    assert_eq!(*w.skipped("new"), SkipReason::TargetExists);
    assert_eq!(w.text(Right, "new"), "mine");
    assert_eq!(w.text(Right, "both"), "mine");
    assert!(!w.has_parts());
}

#[test]
fn a_complete_part_is_used_when_everything_else_is_gone() {
    let mut w = World::new(&[
        (Left, "a", "new text"),
        (Right, "a", "old"),
        (Left, "stay", "x"),
    ]);
    w.tick(Left, &["a"]);
    fs::create_dir_all(w.at(Right, ".dir_sync_old/run")).unwrap();
    fs::rename(w.at(Right, "a"), w.at(Right, ".dir_sync_old/run/a")).unwrap();
    let part = w.part(Right, "a");
    let name = part.file_name().unwrap().to_str().unwrap().to_owned();
    w.write(Right, &name, b"new text", 1000);
    fs::remove_file(w.at(Left, "a")).unwrap();
    w.run().unwrap();
    assert_eq!(*w.state("a"), JobState::Done);
    assert_eq!(w.text(Right, "a"), "new text");
    assert!(!w.has_parts());
}

#[test]
fn a_rename_needs_the_file_it_copies_the_name_from() {
    let mut w = World::new(&[
        (Left, "gone-new", "one"),
        (Right, "gone-old", "one"),
        (Left, "edited-new", "three"),
        (Right, "edited-old", "three"),
    ]);
    w.tick(Left, &["gone-new", "edited-new"]);
    fs::remove_file(w.at(Left, "gone-new")).unwrap();
    w.write(Left, "edited-new", b"another", 5000);
    w.run().unwrap();
    assert_eq!(*w.skipped("gone-new"), SkipReason::SourceGone);
    assert_eq!(*w.skipped("edited-new"), SkipReason::SourceChanged);
    assert_eq!(w.text(Right, "gone-old"), "one");
    assert_eq!(w.text(Right, "edited-old"), "three");
}

#[test]
fn read_only_files_are_replaced() {
    let mut w = World::new(&[(Left, "a", "new text"), (Right, "a", "old")]);
    w.tick(Left, &["a"]);
    for side in Side::BOTH {
        let mut mode = fs::metadata(w.at(side, "a")).unwrap().permissions();
        mode.set_readonly(true);
        fs::set_permissions(w.at(side, "a"), mode).unwrap();
    }
    w.run().unwrap();
    assert_eq!(*w.state("a"), JobState::Done);
    assert_eq!(w.text(Right, "a"), "new text");
    assert_eq!(w.text(Right, ".dir_sync_old/run/a"), "old");
    let copied = fs::metadata(w.at(Right, "a")).unwrap();
    assert!(copied.permissions().readonly());
}

#[test]
fn hashes_of_changed_files_are_forgotten() {
    struct Forgotten(std::sync::Mutex<Vec<PathBuf>>);
    impl HashStore for Forgotten {
        fn get(&self, _: &Path, _: Meta) -> Option<Hash> {
            None
        }
        fn put(&self, _: &Path, _: Meta, _: Hash) {}
        fn forget(&self, path: &Path) {
            self.0.lock().unwrap().push(path.to_owned());
        }
        fn flush(&self) {}
    }
    let mut w = World::new(&[
        (Left, "a", "new"),
        (Left, "to", "same text"),
        (Right, "from", "same text"),
    ]);
    w.tick(Left, &["a", "to"]);
    let (left, right) = (w.root(Left), w.root(Right));
    let hashes = Forgotten(Vec::new().into());
    let setup = Setup {
        tree: &w.tree,
        left: &left,
        right: &right,
        session: "t",
        backup: None,
        verify: false,
        start: Start::Normal,
        progress: &Progress::default(),
        hashes: &hashes,
    };
    run(&setup, &mut w.jobs, &mut Probe::default()).unwrap();
    let seen = hashes.0.into_inner().unwrap();
    assert_eq!(seen, [w.at(Right, "a"), w.at(Right, "to")]);
}

#[test]
fn leftover_parts_are_removed_on_request() {
    let mut w = World::new(&[]);
    w.write(Left, "f", &big(3), 1000);
    w.compare();
    w.tick(Left, &["f"]);
    pause_after(&mut w, 1);
    assert!(w.has_parts());
    let (left, right) = (w.root(Left), w.root(Right));
    let setup = Setup {
        tree: &w.tree,
        left: &left,
        right: &right,
        session: "t",
        backup: None,
        verify: false,
        start: Start::Normal,
        progress: &Progress::default(),
        hashes: &NoStore,
    };
    remove_parts(&setup, &w.jobs);
    assert!(!w.has_parts());
}

#[test]
fn a_blocked_parent_folder_is_an_error_for_one_file() {
    let mut w = World::new(&[(Left, "d/f", "1"), (Left, "e/", ""), (Left, "z", "zz")]);
    w.tick(Left, &["d/f", "e", "z"]);
    w.write(Right, "d", b"a file instead of a folder", 1000);
    w.write(Right, "e", b"the same", 1000);
    w.run().unwrap();
    assert!(matches!(w.skipped("d/f"), SkipReason::Io(_)));
    assert!(matches!(w.skipped("e"), SkipReason::Io(_)));
    assert_eq!(*w.state("z"), JobState::Done);
}

#[cfg(unix)]
#[test]
fn permissions_are_kept_and_respected() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path, bits| {
        fs::set_permissions(path, fs::Permissions::from_mode(bits)).unwrap();
    };
    let mut w = World::new(&[
        (Left, "script", "#!/bin/sh"),
        (Left, "locked/new", "1"),
        (Right, "locked/x", "2"),
    ]);
    mode(&w.at(Left, "script"), 0o555);
    mode(&w.at(Right, "locked"), 0o555);
    w.tick(Left, &["script", "locked/new"]);
    w.run().unwrap();
    mode(&w.at(Right, "locked"), 0o755);
    let copied = fs::metadata(w.at(Right, "script")).unwrap();
    assert_eq!(copied.permissions().mode() & 0o777, 0o555);
    assert_eq!(
        meta_of(&copied).mtime,
        1_000_000_000_000,
        "the date survives a read-only mode"
    );
    if *w.state("locked/new") != JobState::Done {
        // Root may write anywhere, so there is nothing to check for it.
        assert_eq!(*w.skipped("locked/new"), SkipReason::NoPermission);
    }
}

#[test]
fn a_folder_that_differs_only_in_case() {
    let mut w = World::new(&[
        (Left, "Trip/a.jpg", "picture"),
        (Right, "trip/a.jpg", "picture"),
    ]);
    w.tick(Left, &["Trip/a.jpg"]);
    w.run().unwrap();
    // On most Macs and Windows disks both names lead to one folder, and a
    // rename would only claim to have done something.
    if w.at(Right, "TRIP").exists() {
        assert_eq!(*w.skipped("Trip/a.jpg"), SkipReason::TargetExists);
        assert_eq!(w.text(Right, "trip/a.jpg"), "picture");
    } else {
        assert_eq!(w.text(Right, "Trip/a.jpg"), "picture");
    }
}

#[test]
fn names_that_differ_only_in_case() {
    let mut w = World::new(&[
        (Left, "Photo.JPG", "picture"),
        (Right, "photo.jpg", "picture"),
    ]);
    w.tick(Left, &["Photo.JPG"]);
    w.run().unwrap();
    assert_eq!(*w.state("Photo.JPG"), JobState::Done);
    assert_eq!(
        w.files(Right).into_keys().collect::<Vec<_>>(),
        ["Photo.JPG"]
    );
}

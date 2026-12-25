//! Builds the merged tree and decides how the two sides differ.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;

use serde::{Deserialize, Serialize};
use unicode_normalization::{UnicodeNormalization, is_nfc};

use crate::fsutil::natural_cmp;
use crate::glob::Excludes;
use crate::hash::{self, Hash, HashStore};
use crate::model::{Block, Issue, Kind, NO_NODE, Node, NodeId, Side, Status, Tree};
use crate::progress::Progress;
use crate::scan::{self, Entry};

/// When to read files that have the same path and size on both sides.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    /// Never.
    Quick,
    /// Only if the modification times differ.
    #[default]
    Normal,
    /// Always, without trusting hashes from earlier runs.
    Full,
}

#[derive(Debug)]
pub enum CompareError {
    Stopped,
    Root(Side, io::Error),
}

impl fmt::Display for CompareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CompareError::Stopped => write!(f, "stopped"),
            CompareError::Root(side, err) => write!(f, "{side:?}: {err}"),
        }
    }
}

pub struct Request<'a> {
    pub left: &'a Path,
    pub right: &'a Path,
    pub mode: Mode,
    pub excludes: &'a Excludes,
    pub store: &'a dyn HashStore,
    pub progress: &'a Progress,
}

pub fn compare(req: &Request) -> Result<Tree, CompareError> {
    let (left, right) = std::thread::scope(|s| {
        let right = s.spawn(|| scan::walk(req.right, Side::Right, req.excludes, req.progress));
        let left = scan::walk(req.left, Side::Left, req.excludes, req.progress);
        (left, right.join().unwrap())
    });
    let (left, mut issues) = left.map_err(|e| CompareError::Root(Side::Left, e))?;
    let (right, right_issues) = right.map_err(|e| CompareError::Root(Side::Right, e))?;
    if req.progress.stopped() {
        return Err(CompareError::Stopped);
    }
    issues.extend(right_issues);
    let mut tree = Tree {
        nodes: merge(left, right),
        issues,
    };
    let result = Contents::new(req, &mut tree).run();
    req.store.flush();
    result.map(|()| tree)
}

// ---- Merging ----

fn nfc(name: &str) -> Cow<'_, str> {
    if name.is_ascii() || is_nfc(name) {
        Cow::Borrowed(name)
    } else {
        Cow::Owned(name.nfc().collect())
    }
}

struct Pair {
    sort_key: String,
    is_dir: bool,
    left: Option<Entry>,
    right: Option<Entry>,
    /// The same name is a file on one side and a directory on the other.
    conflict: bool,
}

/// Finds the entry with the same name on the right for each one on the left.
/// A name written with other Unicode characters counts only if nobody has the exact one.
fn partners(left: &[Entry], right: &[Entry]) -> Vec<Option<usize>> {
    let exact: HashMap<&str, usize> = (right.iter().map(|e| e.name.as_str())).zip(0..).collect();
    let mut found: Vec<Option<usize>> = left
        .iter()
        .map(|l| exact.get(l.name.as_str()).copied())
        .collect();
    let mut free = vec![true; right.len()];
    found.iter().flatten().for_each(|i| free[*i] = false);
    let mut loose: HashMap<Cow<str>, usize> = right
        .iter()
        .enumerate()
        .filter(|(i, _)| free[*i])
        .map(|(i, e)| (nfc(&e.name), i))
        .collect();
    for (l, slot) in left.iter().zip(&mut found) {
        if slot.is_none() {
            *slot = loose.remove(&nfc(&l.name));
        }
    }
    found
}

/// Whether two entries with the same name differ, as far as this shows without reading.
fn unlike(a: &Entry, b: &Entry, block: Option<Block>) -> bool {
    let is_file = a.children.is_none();
    a.block != b.block
        || a.meta.size != b.meta.size
        || a.link != b.link
        || block == Some(Block::Unreadable)
        // The contents of blocked files are never read, so only the date is left.
        || block.is_some() && a.link.is_none() && is_file && !a.meta.same_time(&b.meta)
}

fn pair_up(left: Vec<Entry>, right: Vec<Entry>) -> Vec<Pair> {
    let partners = partners(&left, &right);
    let mut right: Vec<Option<Entry>> = right.into_iter().map(Some).collect();
    let mut pairs = Vec::with_capacity(left.len().max(right.len()));
    let mut add = |left: Option<Entry>, right: Option<Entry>, conflict: bool| {
        let any = left.as_ref().or(right.as_ref()).unwrap();
        pairs.push(Pair {
            sort_key: nfc(&any.name).to_lowercase(),
            is_dir: any.children.is_some(),
            left,
            right,
            conflict,
        });
    };
    for (l, partner) in left.into_iter().zip(partners) {
        match partner.and_then(|i| right[i].take()) {
            Some(r) if l.children.is_some() == r.children.is_some() => {
                add(Some(l), Some(r), false);
            }
            Some(r) => {
                add(Some(l), None, true);
                add(None, Some(r), true);
            }
            None => add(Some(l), None, false),
        }
    }
    for r in right.into_iter().flatten() {
        add(None, Some(r), false);
    }
    pairs.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| natural_cmp(&a.sort_key, &b.sort_key))
            .then_with(|| a.sort_key.cmp(&b.sort_key))
    });
    pairs
}

fn merge(left: Vec<Entry>, right: Vec<Entry>) -> Vec<Node> {
    let mut nodes = Vec::new();
    merge_dir(&mut nodes, left, right, NO_NODE, 0, None);
    nodes
}

fn merge_dir(
    nodes: &mut Vec<Node>,
    left: Vec<Entry>,
    right: Vec<Entry>,
    parent: NodeId,
    depth: u16,
    inherited: Option<Block>,
) {
    for pair in pair_up(left, right) {
        let id = nodes.len();
        let (l, r) = (pair.left, pair.right);
        let own = l
            .as_ref()
            .and_then(|e| e.block)
            .or(r.as_ref().and_then(|e| e.block))
            .or(pair.conflict.then_some(Block::TypeConflict));
        // Nothing can be copied into or out of an unreadable or clashing directory.
        let block = inherited.or(own);
        let status = match (&l, &r) {
            (Some(_), None) => Status::OnlyLeft,
            (None, _) => Status::OnlyRight,
            (Some(a), Some(b)) if unlike(a, b, block) => Status::Changed,
            _ => Status::Same,
        };
        let (left_meta, right_meta) = (l.as_ref().map(|e| e.meta), r.as_ref().map(|e| e.meta));
        let (left_name, left_children) = l.map(|e| (e.name, e.children)).unzip();
        let (right_name, right_children) = r.map(|e| (e.name, e.children)).unzip();
        let name = left_name.or_else(|| right_name.clone()).unwrap();
        nodes.push(Node {
            right_name: right_name.filter(|n| *n != name).map(Into::into),
            name: name.into(),
            parent,
            end: 0,
            depth,
            kind: if pair.is_dir { Kind::Dir } else { Kind::File },
            block,
            left: left_meta,
            right: right_meta,
            status,
            pair: NO_NODE,
        });
        if pair.is_dir {
            merge_dir(
                nodes,
                left_children.flatten().unwrap_or_default(),
                right_children.flatten().unwrap_or_default(),
                id as NodeId,
                depth + 1,
                block,
            );
        }
        nodes[id].end = nodes.len() as NodeId;
    }
}

// ---- Reading contents ----

struct Contents<'a> {
    req: &'a Request<'a>,
    tree: &'a mut Tree,
}

#[derive(Clone, Copy)]
struct Task {
    node: NodeId,
    size: u64,
    sample: bool,
}

type Hashed = HashMap<NodeId, Option<Hash>>;

impl<'a> Contents<'a> {
    fn new(req: &'a Request<'a>, tree: &'a mut Tree) -> Self {
        Self { req, tree }
    }

    fn run(mut self) -> Result<(), CompareError> {
        let twins = self.same_path_tasks();
        let prefixes = self.prefix_tasks();
        let lost = self.unpaired();
        self.set_totals(&twins, &prefixes, &lost);

        self.settle_twins(&twins)?;
        self.settle_prefixes(&prefixes)?;
        self.settle_renames(lost)
    }

    fn files(&self) -> impl Iterator<Item = (NodeId, &Node)> {
        let nodes = self.tree.nodes.iter().enumerate();
        nodes
            .filter(|(_, n)| n.kind == Kind::File && n.block.is_none())
            .map(|(id, n)| (id as NodeId, n))
    }

    /// Files with the same path and size whose contents must be compared.
    fn same_path_tasks(&self) -> Vec<Task> {
        self.files()
            .filter_map(|(node, n)| {
                let (l, r) = (n.left?, n.right?);
                let read = match self.req.mode {
                    Mode::Quick => false,
                    Mode::Normal => !l.same_time(&r),
                    Mode::Full => true,
                };
                (l.size == r.size && l.size > 0 && read).then_some(Task {
                    node,
                    size: l.size,
                    sample: false,
                })
            })
            .collect()
    }

    /// Changed files, one of which may be a cut-off copy of the other.
    fn prefix_tasks(&self) -> Vec<Task> {
        self.files()
            .filter_map(|(node, n)| {
                let (l, r) = (n.left?, n.right?);
                (l.size != r.size).then_some(Task {
                    node,
                    size: l.size.min(r.size),
                    sample: true,
                })
            })
            .collect()
    }

    /// Files present on one side only, if the other side has a lone file of the same size.
    fn unpaired(&self) -> [Vec<Task>; 2] {
        let mut by_size: HashMap<u64, [Vec<NodeId>; 2]> = HashMap::new();
        for (id, n) in self.files() {
            let (side, meta) = match (n.left, n.right) {
                (Some(meta), None) => (Side::Left, meta),
                (None, Some(meta)) => (Side::Right, meta),
                _ => continue,
            };
            // All empty files are equal, so they say nothing about renames.
            if meta.size > 0 {
                by_size.entry(meta.size).or_default()[side.index()].push(id);
            }
        }
        by_size.retain(|_, [l, r]| !l.is_empty() && !r.is_empty());
        Side::BOTH.map(|side| {
            let mut tasks: Vec<Task> = by_size
                .iter()
                .flat_map(|(size, ids)| {
                    ids[side.index()].iter().map(|node| Task {
                        node: *node,
                        size: *size,
                        sample: hash::worth_sampling(*size),
                    })
                })
                .collect();
            // Tree order keeps the reads close together on the disk.
            tasks.sort_by_key(|t| t.node);
            tasks
        })
    }

    fn set_totals(&self, twins: &[Task], prefixes: &[Task], lost: &[Vec<Task>; 2]) {
        let bytes = |tasks: &[Task]| tasks.iter().map(|t| t.size).sum::<u64>();
        let lost_files = lost[0].len() + lost[1].len();
        self.req.progress.set_totals(
            (2 * twins.len() + prefixes.len() + lost_files) as u64,
            2 * bytes(twins) + bytes(prefixes) + bytes(&lost[0]) + bytes(&lost[1]),
        );
    }

    fn check_stop(&self) -> Result<(), CompareError> {
        if self.req.progress.stopped() {
            return Err(CompareError::Stopped);
        }
        Ok(())
    }

    fn root(&self, side: Side) -> &Path {
        match side {
            Side::Left => self.req.left,
            Side::Right => self.req.right,
        }
    }

    fn path(&self, node: NodeId, side: Side) -> PathBuf {
        self.tree.abs_path(node, side, self.root(side))
    }

    /// Hashes both lists at the same time, each side in order.
    fn hash_sides(&mut self, tasks: [&[Task]; 2]) -> Result<[Hashed; 2], CompareError> {
        let this = &*self;
        let (left, right) = std::thread::scope(|s| {
            let right = s.spawn(|| this.hash_list(tasks[1], Side::Right));
            let left = this.hash_list(tasks[0], Side::Left);
            (left, right.join().unwrap())
        });
        self.check_stop()?;
        self.tree.issues.extend(left.1);
        self.tree.issues.extend(right.1);
        Ok([left.0, right.0])
    }

    fn hash_list(&self, tasks: &[Task], side: Side) -> (Hashed, Vec<Issue>) {
        let progress = self.req.progress;
        let mut hashes = Hashed::with_capacity(tasks.len());
        let mut issues = Vec::new();
        for task in tasks {
            if progress.stopped() {
                break;
            }
            let path = self.path(task.node, side);
            progress.set_current(self.tree.display_path(task.node));
            let result = if task.sample {
                hash::sample_file(&path, task.size)
            } else {
                self.cached_hash(&path, task.node, side)
            };
            if let Err(err) = &result {
                issues.push(Issue {
                    side,
                    path: self.tree.display_path(task.node),
                    message: err.to_string(),
                });
            }
            hashes.insert(task.node, result.ok());
            if !task.sample {
                progress.files_done.fetch_add(1, Relaxed);
            }
        }
        (hashes, issues)
    }

    fn cached_hash(&self, path: &Path, node: NodeId, side: Side) -> io::Result<Hash> {
        let meta = self.tree.node(node).meta(side).unwrap();
        if self.req.mode != Mode::Full
            && let Some(hash) = self.req.store.get(path, meta)
        {
            self.req.progress.bytes_done.fetch_add(meta.size, Relaxed);
            return Ok(hash);
        }
        let hash = hash::hash_file(path, self.req.progress)?;
        self.req.store.put(path, meta, hash);
        Ok(hash)
    }

    fn settle_twins(&mut self, tasks: &[Task]) -> Result<(), CompareError> {
        let [left, right] = self.hash_sides([tasks, tasks])?;
        for task in tasks {
            let node = &mut self.tree.nodes[task.node as usize];
            match (left[&task.node], right[&task.node]) {
                (Some(l), Some(r)) if l == r => {}
                (Some(_), Some(_)) => node.status = Status::Changed,
                _ => {
                    node.status = Status::Changed;
                    node.block = Some(Block::Unreadable);
                }
            }
        }
        Ok(())
    }

    fn settle_prefixes(&mut self, tasks: &[Task]) -> Result<(), CompareError> {
        let progress = self.req.progress;
        for task in tasks {
            self.check_stop()?;
            progress.set_current(self.tree.display_path(task.node));
            let before = progress.bytes_done.load(Relaxed);
            let start = |whole: bool, go_on: &dyn Fn(u64) -> bool| {
                let open = |side| File::open(self.path(task.node, side));
                let (left, right) = (open(Side::Left)?, open(Side::Right)?);
                hash::same_start(left, right, task.size, whole, go_on)
            };
            // A few pieces tell most changed files from cut-off ones.
            let cut_off = start(false, &|_| !progress.stopped()).and_then(|alike| {
                let count = |n| {
                    progress.bytes_done.fetch_add(n, Relaxed);
                    !progress.stopped()
                };
                Ok(alike && start(true, &count)?)
            });
            self.check_stop()?;
            let node = &mut self.tree.nodes[task.node as usize];
            node.status = match cut_off {
                Ok(true) if node.left.unwrap().size < node.right.unwrap().size => {
                    Status::Partial(Side::Left)
                }
                Ok(true) => Status::Partial(Side::Right),
                // An unreadable file is reported when it is copied.
                Ok(false) | Err(_) => Status::Changed,
            };
            progress.files_done.fetch_add(1, Relaxed);
            progress.bytes_done.store(before + task.size, Relaxed);
        }
        Ok(())
    }

    fn settle_renames(&mut self, lost: [Vec<Task>; 2]) -> Result<(), CompareError> {
        // Photos from one camera often have equal sizes. A quick look at three
        // pieces weeds most of them out before whole files are read.
        let lost = self.drop_unlike_samples(lost)?;
        let [left, right] = self.hash_sides([&lost[0], &lost[1]])?;
        let mut by_hash: HashMap<Hash, [Vec<NodeId>; 2]> = HashMap::new();
        for (side, hashes) in [left, right].iter().enumerate() {
            for task in &lost[side] {
                if let Some(hash) = hashes[&task.node] {
                    by_hash.entry(hash).or_default()[side].push(task.node);
                }
            }
        }
        for [left, right] in by_hash.into_values() {
            for (l, r) in self.match_copies(left, right) {
                self.tree.nodes[l as usize].status = Status::Renamed(Side::Left);
                self.tree.nodes[l as usize].pair = r;
                self.tree.nodes[r as usize].status = Status::Renamed(Side::Right);
                self.tree.nodes[r as usize].pair = l;
            }
        }
        Ok(())
    }

    fn drop_unlike_samples(
        &mut self,
        lost: [Vec<Task>; 2],
    ) -> Result<[Vec<Task>; 2], CompareError> {
        let large = lost.each_ref().map(|tasks| {
            tasks
                .iter()
                .copied()
                .filter(|t| t.sample)
                .collect::<Vec<_>>()
        });
        let samples = self.hash_sides([&large[0], &large[1]])?;
        let seen = samples.each_ref().map(|hashes| {
            let known = hashes.values().flatten();
            known.copied().collect::<std::collections::HashSet<Hash>>()
        });
        let progress = self.req.progress;
        let keep = |side: usize, task: &Task| {
            if !task.sample {
                return true;
            }
            let twin = samples[side][&task.node].is_some_and(|h| seen[1 - side].contains(&h));
            if !twin {
                progress.files_done.fetch_add(1, Relaxed);
                progress.bytes_done.fetch_add(task.size, Relaxed);
            }
            twin
        };
        let [left, right] = lost;
        Ok([(0, left), (1, right)].map(|(side, tasks)| {
            let kept = tasks.into_iter().filter(|t| keep(side, t));
            kept.map(|t| Task { sample: false, ..t }).collect()
        }))
    }

    /// Pairs equal files: first by name, then by folder, then in order.
    fn match_copies(&self, mut left: Vec<NodeId>, mut right: Vec<NodeId>) -> Vec<(NodeId, NodeId)> {
        let name = |id: NodeId| nfc(&self.tree.node(id).name).into_owned();
        let parent = |id: NodeId| self.tree.node(id).parent;
        let mut pairs = Vec::new();
        pair_by(&mut left, &mut right, name, &mut pairs);
        pair_by(&mut left, &mut right, parent, &mut pairs);
        pairs.extend(left.into_iter().zip(right));
        pairs
    }
}

/// Moves nodes with equal keys from both lists into `pairs`.
fn pair_by<K: Eq + std::hash::Hash>(
    left: &mut Vec<NodeId>,
    right: &mut Vec<NodeId>,
    key: impl Fn(NodeId) -> K,
    pairs: &mut Vec<(NodeId, NodeId)>,
) {
    let mut waiting: HashMap<K, Vec<NodeId>> = HashMap::new();
    for r in right.iter().rev() {
        waiting.entry(key(*r)).or_default().push(*r);
    }
    left.retain(|l| {
        let twin = waiting.get_mut(&key(*l)).and_then(Vec::pop);
        pairs.extend(twin.map(|r| (*l, r)));
        twin.is_none()
    });
    let rest: std::collections::HashSet<NodeId> = waiting.into_values().flatten().collect();
    right.retain(|r| rest.contains(r));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::HashCache;
    use crate::hash::{BLOCK, NoStore};
    use crate::model::Class;
    use std::fs;
    use std::time::{Duration, SystemTime};
    use tempfile::TempDir;

    struct Fixture {
        dir: TempDir,
        mode: Mode,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            fs::create_dir(dir.path().join("l")).unwrap();
            fs::create_dir(dir.path().join("r")).unwrap();
            Self {
                dir,
                mode: Mode::Normal,
            }
        }

        fn root(&self, side: Side) -> PathBuf {
            self.dir
                .path()
                .join(if side == Side::Left { "l" } else { "r" })
        }

        /// Writes a file; `age` moves its modification time into the past.
        fn file(&self, side: Side, path: &str, data: impl AsRef<[u8]>, age: u64) -> &Self {
            let path = self.root(side).join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, data).unwrap();
            let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 - age);
            let file = fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(time).unwrap();
            self
        }

        fn compare_with(
            &self,
            store: &dyn HashStore,
            progress: &Progress,
        ) -> Result<Tree, CompareError> {
            compare(&Request {
                left: &self.root(Side::Left),
                right: &self.root(Side::Right),
                mode: self.mode,
                excludes: &Excludes::default(),
                store,
                progress,
            })
        }

        fn compare(&self) -> Tree {
            let progress = Progress::default();
            let tree = self.compare_with(&NoStore, &progress).unwrap();
            let p = progress.snapshot();
            assert_eq!(p.files_done, p.files_total, "every planned file is counted");
            assert_eq!(p.bytes_done, p.bytes_total, "every planned byte is counted");
            tree
        }
    }

    fn status(tree: &Tree, path: &str) -> Status {
        tree.node(tree.find(path).expect(path)).status
    }

    use Side::{Left, Right};

    #[test]
    fn basic_differences_and_order() {
        let f = Fixture::new();
        f.file(Left, "same", "x", 0).file(Right, "same", "x", 0);
        f.file(Left, "left10", "aa", 0)
            .file(Left, "left9", "bbbb", 0);
        f.file(Right, "dir/right", "ccc", 0);
        f.file(Left, "Changed", "short", 0)
            .file(Right, "Changed", "something else", 0);
        let tree = f.compare();
        let names: Vec<_> = tree.nodes.iter().map(|n| n.name.as_ref()).collect();
        assert_eq!(
            names,
            ["dir", "right", "Changed", "left9", "left10", "same"]
        );
        assert_eq!(status(&tree, "same"), Status::Same);
        assert_eq!(status(&tree, "left9"), Status::OnlyLeft);
        assert_eq!(status(&tree, "dir"), Status::OnlyRight);
        assert_eq!(status(&tree, "dir/right"), Status::OnlyRight);
        assert_eq!(status(&tree, "Changed"), Status::Changed);
        assert_eq!(tree.node(0).end, 2);
        assert_eq!(tree.node(1).parent, 0);
        assert_eq!(tree.node(1).depth, 1);
    }

    #[test]
    fn modes_decide_when_equal_sizes_are_read() {
        let mut f = Fixture::new();
        f.file(Left, "same-date", "aaaa", 0)
            .file(Right, "same-date", "bbbb", 1);
        f.file(Left, "other-date", "aaaa", 0)
            .file(Right, "other-date", "bbbb", 100);
        f.file(Left, "copy", "aaaa", 0)
            .file(Right, "copy", "aaaa", 100);
        f.file(Left, "empty", "", 0).file(Right, "empty", "", 100);
        for (mode, same_date, other_date) in [
            (Mode::Quick, Status::Same, Status::Same),
            (Mode::Normal, Status::Same, Status::Changed),
            (Mode::Full, Status::Changed, Status::Changed),
        ] {
            f.mode = mode;
            let tree = f.compare();
            assert_eq!(status(&tree, "same-date"), same_date, "{mode:?}");
            assert_eq!(status(&tree, "other-date"), other_date, "{mode:?}");
            assert_eq!(status(&tree, "copy"), Status::Same, "{mode:?}");
            assert_eq!(status(&tree, "empty"), Status::Same, "{mode:?}");
        }
    }

    #[test]
    fn cut_off_copies() {
        let mut f = Fixture::new();
        let long: Vec<u8> = (0..BLOCK + 100).map(|i| (i % 253) as u8).collect();
        f.file(Left, "a", &long, 0)
            .file(Right, "a", &long[..BLOCK], 0);
        f.file(Left, "b", "", 0).file(Right, "b", "text", 0);
        f.file(Left, "c", "tex", 0).file(Right, "c", "nope", 0);
        // The difference is where the samples do not look.
        let mut other = [&long[..], &long[..]].concat();
        f.file(Left, "d", &other, 0);
        other[300_000] ^= 1;
        f.file(Right, "d", &other[..other.len() - 5], 0);
        for mode in [Mode::Normal, Mode::Full] {
            f.mode = mode;
            let tree = f.compare();
            assert_eq!(status(&tree, "a"), Status::Partial(Right));
            assert_eq!(status(&tree, "b"), Status::Partial(Left));
            assert_eq!(status(&tree, "c"), Status::Changed);
            assert_eq!(status(&tree, "d"), Status::Changed);
        }
    }

    #[test]
    fn renames_across_the_tree() {
        let f = Fixture::new();
        f.file(Left, "new name.jpg", "photo", 0)
            .file(Right, "old/name.jpg", "photo", 0);
        f.file(Left, "x", "12345", 0);
        f.file(Left, "empty1", "", 0).file(Right, "empty2", "", 0);
        let tree = f.compare();
        let (l, r) = (
            tree.find("new name.jpg").unwrap(),
            tree.find("old/name.jpg").unwrap(),
        );
        assert_eq!(tree.node(l).status, Status::Renamed(Left));
        assert_eq!(tree.node(r).status, Status::Renamed(Right));
        assert_eq!((tree.node(l).pair, tree.node(r).pair), (r, l));
        assert_eq!(tree.node(l).status.class(Right), Class::Renamed);
        assert_eq!(
            status(&tree, "x"),
            Status::OnlyLeft,
            "same size, other content"
        );
        assert_eq!(status(&tree, "empty1"), Status::OnlyLeft);
    }

    #[test]
    fn large_files_of_equal_size() {
        let f = Fixture::new();
        let data = |byte: u8, spot: usize| {
            let mut v = vec![byte; 2 * BLOCK];
            v[spot] = 99;
            v
        };
        // `c` differs from its candidate only where the samples do not look.
        f.file(Left, "a", data(1, 0), 0)
            .file(Right, "a2", data(1, 0), 0);
        f.file(Left, "b", data(2, 0), 0)
            .file(Left, "c", data(3, 300_000), 0);
        f.file(Right, "c2", data(3, 300_001), 0);
        let tree = f.compare();
        assert_eq!(status(&tree, "a"), Status::Renamed(Left));
        for path in ["b", "c"] {
            assert_eq!(status(&tree, path), Status::OnlyLeft, "{path}");
        }
        assert_eq!(status(&tree, "c2"), Status::OnlyRight);
    }

    #[test]
    fn several_copies_pair_by_name_then_folder_then_order() {
        let f = Fixture::new();
        for path in ["1/keep", "2/other", "3/last", "4/extra"] {
            f.file(Left, path, "same content", 0);
        }
        for path in ["2/another", "8/keep", "9/zzz"] {
            f.file(Right, path, "same content", 0);
        }
        let tree = f.compare();
        let pair = |path: &str| {
            let id = tree.node(tree.find(path).unwrap()).pair;
            (id != NO_NODE).then(|| tree.display_path(id))
        };
        assert_eq!(pair("1/keep").unwrap(), "8/keep");
        assert_eq!(pair("2/other").unwrap(), "2/another");
        assert_eq!(pair("3/last").unwrap(), "9/zzz");
        assert_eq!(pair("4/extra"), None);
        assert_eq!(status(&tree, "4/extra"), Status::OnlyLeft);
    }

    #[test]
    fn file_against_directory_is_blocked() {
        let f = Fixture::new();
        f.file(Left, "x", "file", 0)
            .file(Right, "x/inner", "file", 0);
        let tree = f.compare();
        assert_eq!(tree.len(), 3);
        for node in &tree.nodes {
            assert_eq!(node.block, Some(Block::TypeConflict), "{}", node.name);
        }
    }

    #[test]
    fn accents_written_differently_are_one_name() {
        let entry = |name: &str| Entry {
            name: name.into(),
            meta: crate::model::Meta { size: 1, mtime: 0 },
            block: None,
            link: None,
            children: None,
        };
        let nodes = merge(vec![entry("\u{439}")], vec![entry("\u{438}\u{306}")]);
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].status, Status::Same);
        assert_eq!(nodes[0].name_on(Right), "\u{438}\u{306}");
        assert_eq!(nodes[0].name_on(Left), "\u{439}");
        // Two spellings side by side on one disk: the exact one is the pair.
        for turned in [false, true] {
            let mut both = vec![entry("\u{439}"), entry("\u{438}\u{306}")];
            if turned {
                both.reverse();
            }
            for name in ["\u{439}", "\u{438}\u{306}"] {
                let nodes = merge(vec![entry(name)], both.clone());
                assert_eq!(nodes.len(), 2);
                let pair = nodes.iter().find(|n| n.status == Status::Same).unwrap();
                assert_eq!((pair.name_on(Left), pair.name_on(Right)), (name, name));
            }
        }
    }

    #[test]
    fn hashes_come_from_the_store_except_in_full_mode() {
        let mut f = Fixture::new();
        f.file(Left, "a", "aaaa", 0).file(Right, "a", "aaaa", 100);
        let cache = HashCache::open(&f.dir.path().join("cache")).unwrap();
        let progress = Progress::default();
        assert_eq!(
            status(&f.compare_with(&cache, &progress).unwrap(), "a"),
            Status::Same
        );
        // Plant a wrong hash to see who reads it.
        let id = crate::scan::meta_of(&fs::metadata(f.root(Left).join("a")).unwrap());
        cache.put(&f.root(Left).join("a"), id, [0; 32]);
        cache.flush();
        assert_eq!(
            status(&f.compare_with(&cache, &progress).unwrap(), "a"),
            Status::Changed
        );
        f.mode = Mode::Full;
        assert_eq!(
            status(&f.compare_with(&cache, &progress).unwrap(), "a"),
            Status::Same
        );
    }

    #[test]
    fn stopping_and_missing_roots() {
        let f = Fixture::new();
        f.file(Left, "a", "a", 0);
        let progress = Progress::default();
        progress.stop();
        let err = f.compare_with(&NoStore, &progress).unwrap_err();
        assert_eq!(err.to_string(), "stopped");
        fs::remove_dir_all(f.root(Right)).unwrap();
        let err = f.compare_with(&NoStore, &Progress::default()).unwrap_err();
        assert!(matches!(err, CompareError::Root(Right, _)));
        assert!(err.to_string().starts_with("Right"));
    }

    /// Stops the comparison as soon as the first hash is stored.
    struct StopOnPut<'a>(&'a Progress);

    impl HashStore for StopOnPut<'_> {
        fn get(&self, _: &Path, _: crate::model::Meta) -> Option<Hash> {
            None
        }
        fn put(&self, _: &Path, _: crate::model::Meta, _: Hash) {
            self.0.stop();
        }
        fn forget(&self, _: &Path) {}
        fn flush(&self) {}
    }

    #[test]
    fn stopping_between_files() {
        let f = Fixture::new();
        for i in 0..10 {
            f.file(Left, &format!("{i}"), "aaaa", 0)
                .file(Right, &format!("{i}"), "aaaa", 100);
        }
        let progress = Progress::default();
        let result = f.compare_with(&StopOnPut(&progress), &progress);
        assert!(matches!(result, Err(CompareError::Stopped)));
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_files_are_reported() {
        use std::os::unix::fs::PermissionsExt;
        let f = Fixture::new();
        f.file(Left, "a", "aaaa", 0).file(Right, "a", "aaaa", 100);
        f.file(Left, "p", "aa", 0).file(Right, "p", "aaaa", 100);
        for name in ["a", "p"] {
            let path = f.root(Right).join(name);
            fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        }
        if fs::read(f.root(Right).join("a")).is_ok() {
            return; // Root reads everything.
        }
        let progress = Progress::default();
        let tree = f.compare_with(&NoStore, &progress).unwrap();
        assert_eq!(
            tree.node(tree.find("a").unwrap()).block,
            Some(Block::Unreadable)
        );
        assert_eq!(status(&tree, "p"), Status::Changed);
        assert_eq!(tree.issues[0].path, "a");
    }

    #[cfg(unix)]
    #[test]
    fn links_are_shown_but_blocked() {
        let f = Fixture::new();
        for side in Side::BOTH {
            std::os::unix::fs::symlink("target", f.root(side).join("both")).unwrap();
        }
        std::os::unix::fs::symlink("target", f.root(Left).join("mixed")).unwrap();
        f.file(Right, "mixed", "a file", 0);
        std::os::unix::fs::symlink("here", f.root(Left).join("other")).unwrap();
        std::os::unix::fs::symlink("away", f.root(Right).join("other")).unwrap();
        let tree = f.compare();
        assert_eq!(status(&tree, "both"), Status::Same);
        assert_eq!(status(&tree, "other"), Status::Changed);
        assert_eq!(status(&tree, "mixed"), Status::Changed);
        assert_eq!(tree.node(1).block, Some(Block::Symlink));
    }

    #[test]
    fn blocked_files_are_compared_by_date() {
        let entry = |size, seconds: i64, block| Entry {
            name: "f".into(),
            meta: crate::model::Meta {
                size,
                mtime: seconds * 1_000_000_000,
            },
            block: Some(block),
            link: None,
            children: None,
        };
        let status = |a: &Entry, b: &Entry| merge(vec![a.clone()], vec![b.clone()])[0].status;
        let old = entry(5, 0, Block::BadName);
        assert_eq!(status(&old, &old), Status::Same);
        assert_eq!(
            status(&old, &entry(5, 100, Block::BadName)),
            Status::Changed
        );
        assert_eq!(status(&old, &entry(6, 0, Block::BadName)), Status::Changed);
        // Nobody knows what is inside.
        let closed = entry(5, 0, Block::Unreadable);
        assert_eq!(status(&closed, &closed), Status::Changed);
    }
}

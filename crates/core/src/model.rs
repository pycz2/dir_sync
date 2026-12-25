//! The merged tree of both directories.
//!
//! Nodes are stored in depth-first order. A directory knows the index just past
//! its last descendant, so a whole branch is a contiguous range.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub type NodeId = u32;
pub const NO_NODE: NodeId = u32::MAX;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    pub const BOTH: [Side; 2] = [Side::Left, Side::Right];

    pub fn other(self) -> Side {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }
}

/// Size and modification time (nanoseconds since the Unix epoch).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    pub size: u64,
    pub mtime: i64,
}

/// FAT stores times with a two second step, so closer times count as equal.
pub const MTIME_TOLERANCE_NS: i64 = 2_000_000_000;

impl Meta {
    pub fn same_time(&self, other: &Meta) -> bool {
        self.mtime.abs_diff(other.mtime) <= MTIME_TOLERANCE_NS as u64
    }

    /// The file still looks like it did when it was scanned.
    pub fn matches(&self, other: &Meta) -> bool {
        self.size == other.size && self.same_time(other)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Dir,
    File,
}

/// Why a node is shown but cannot be copied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Block {
    /// Symbolic link.
    Symlink,
    /// Socket, pipe or device.
    Special,
    /// A file on one side and a directory on the other.
    TypeConflict,
    /// The entry could not be read.
    Unreadable,
    /// The name is not valid Unicode or is not allowed on this system.
    BadName,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Status {
    OnlyLeft,
    OnlyRight,
    /// Different content under the same path.
    Changed,
    /// The file on this side is a cut-off copy of the other one.
    Partial(Side),
    /// The same content under another path; see [`Node::pair`].
    Renamed(Side),
    Same,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    pub name: Box<str>,
    /// The name on the right when it is spelled with other Unicode code points.
    pub right_name: Option<Box<str>>,
    pub parent: NodeId,
    /// Index just past the last descendant.
    pub end: NodeId,
    pub depth: u16,
    pub kind: Kind,
    pub block: Option<Block>,
    pub left: Option<Meta>,
    pub right: Option<Meta>,
    pub status: Status,
    /// The counterpart of a renamed file.
    pub pair: NodeId,
}

impl Node {
    pub fn meta(&self, side: Side) -> Option<Meta> {
        match side {
            Side::Left => self.left,
            Side::Right => self.right,
        }
    }

    pub fn name_on(&self, side: Side) -> &str {
        match (side, &self.right_name) {
            (Side::Right, Some(name)) => name,
            _ => &self.name,
        }
    }

    pub fn is_dir(&self) -> bool {
        self.kind == Kind::Dir
    }
}

/// What a panel shows for a node, seen from its own side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Class {
    /// Present here, absent on the other side.
    Here,
    /// Absent here, present on the other side.
    Missing,
    Changed,
    Partial,
    Renamed,
    Same,
}

impl Class {
    pub const ALL: [Class; 6] = [
        Class::Here,
        Class::Missing,
        Class::Changed,
        Class::Partial,
        Class::Renamed,
        Class::Same,
    ];

    pub fn bit(self) -> u8 {
        1 << self as u8
    }
}

impl Status {
    pub fn class(self, side: Side) -> Class {
        match self {
            Status::OnlyLeft if side == Side::Left => Class::Here,
            Status::OnlyRight if side == Side::Right => Class::Here,
            Status::OnlyLeft | Status::OnlyRight => Class::Missing,
            Status::Changed => Class::Changed,
            Status::Partial(_) => Class::Partial,
            Status::Renamed(_) => Class::Renamed,
            Status::Same => Class::Same,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issue {
    pub side: Side,
    pub path: String,
    pub message: String,
}

/// The result of a comparison.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tree {
    pub nodes: Vec<Node>,
    pub issues: Vec<Issue>,
}

impl Tree {
    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id as usize]
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    fn chain(&self, id: NodeId) -> Vec<NodeId> {
        let mut chain = Vec::new();
        let mut at = id;
        while at != NO_NODE {
            chain.push(at);
            at = self.node(at).parent;
        }
        chain.reverse();
        chain
    }

    /// Path relative to the root, spelled as on `side`.
    pub fn rel_path(&self, id: NodeId, side: Side) -> PathBuf {
        self.chain(id)
            .into_iter()
            .map(|n| self.node(n).name_on(side))
            .collect()
    }

    /// Path relative to the root with `/` separators, for display and lookups.
    pub fn display_path(&self, id: NodeId) -> String {
        let names: Vec<&str> = self
            .chain(id)
            .into_iter()
            .map(|n| self.node(n).name.as_ref())
            .collect();
        names.join("/")
    }

    pub fn abs_path(&self, id: NodeId, side: Side, root: &Path) -> PathBuf {
        root.join(self.rel_path(id, side))
    }

    /// Looks a node up by the path that [`Tree::display_path`] returns.
    pub fn find(&self, path: &str) -> Option<NodeId> {
        let mut at = 0;
        let mut end = self.nodes.len() as NodeId;
        let mut found = None;
        for part in path.split('/') {
            let mut child = at;
            loop {
                if child >= end {
                    return None;
                }
                let node = self.node(child);
                if node.name.as_ref() == part {
                    break;
                }
                child = node.end;
            }
            found = Some(child);
            at = child + 1;
            end = self.node(child).end;
        }
        found
    }

    /// An empty directory that exists on one side only. It is copied on its own.
    pub fn is_lone_dir(&self, id: NodeId) -> bool {
        let node = self.node(id);
        node.is_dir() && node.end == id + 1 && node.left.is_some() != node.right.is_some()
    }

    /// Whether ticking the node on `side` means anything.
    pub fn can_copy_from(&self, id: NodeId, side: Side) -> bool {
        let node = self.node(id);
        if node.block.is_some() || node.status == Status::Same || node.meta(side).is_none() {
            return false;
        }
        node.kind == Kind::File || self.is_lone_dir(id)
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// Builds a tree from `(depth, name, status)`; a trailing `/` marks a directory.
    pub fn tree(rows: &[(u16, &str, Status)]) -> Tree {
        let mut nodes: Vec<Node> = Vec::new();
        for (i, (depth, name, status)) in rows.iter().enumerate() {
            let parent = (0..i)
                .rev()
                .find(|p| rows[*p].0 < *depth)
                .map_or(NO_NODE, |p| p as NodeId);
            let end = (i + 1..rows.len())
                .find(|n| rows[*n].0 <= *depth)
                .unwrap_or(rows.len()) as NodeId;
            let meta = Some(Meta { size: 10, mtime: 0 });
            let (left, right) = match status {
                Status::OnlyLeft | Status::Renamed(Side::Left) => (meta, None),
                Status::OnlyRight | Status::Renamed(Side::Right) => (None, meta),
                _ => (meta, meta),
            };
            nodes.push(Node {
                name: name.trim_end_matches('/').into(),
                right_name: None,
                parent,
                end,
                depth: *depth,
                kind: if name.ends_with('/') {
                    Kind::Dir
                } else {
                    Kind::File
                },
                block: None,
                left,
                right,
                status: *status,
                pair: NO_NODE,
            });
        }
        Tree {
            nodes,
            issues: vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::tree;
    use super::*;

    #[test]
    fn sides_and_classes() {
        assert_eq!(Side::Left.other(), Side::Right);
        assert_eq!(Side::Right.other(), Side::Left);
        assert_eq!(Side::Right.index(), 1);
        assert_eq!(Status::OnlyLeft.class(Side::Left), Class::Here);
        assert_eq!(Status::OnlyLeft.class(Side::Right), Class::Missing);
        assert_eq!(Status::OnlyRight.class(Side::Right), Class::Here);
        assert_eq!(Status::Changed.class(Side::Left), Class::Changed);
        assert_eq!(
            Status::Partial(Side::Left).class(Side::Left),
            Class::Partial
        );
        assert_eq!(
            Status::Renamed(Side::Left).class(Side::Right),
            Class::Renamed
        );
        assert_eq!(Status::Same.class(Side::Left), Class::Same);
        let all = Class::ALL.iter().fold(0, |acc, c| acc | c.bit());
        assert_eq!(all, 0b11_1111);
    }

    #[test]
    fn times_within_the_fat_step_match() {
        let a = Meta { size: 1, mtime: 0 };
        assert!(a.matches(&Meta {
            size: 1,
            mtime: MTIME_TOLERANCE_NS
        }));
        assert!(!a.matches(&Meta {
            size: 1,
            mtime: MTIME_TOLERANCE_NS + 1
        }));
        assert!(!a.matches(&Meta { size: 2, mtime: 0 }));
    }

    #[test]
    fn paths_and_lookup() {
        let mut t = tree(&[
            (0, "a/", Status::Same),
            (1, "b/", Status::Same),
            (2, "one", Status::Changed),
            (1, "two", Status::Same),
            (0, "c", Status::OnlyLeft),
        ]);
        assert_eq!(t.len(), 5);
        assert!(!t.is_empty());
        t.nodes[2].right_name = Some("ONE".into());
        assert_eq!(t.display_path(2), "a/b/one");
        assert_eq!(t.rel_path(2, Side::Right), Path::new("a/b/ONE"));
        assert_eq!(
            t.abs_path(4, Side::Left, Path::new("/root")),
            Path::new("/root/c")
        );
        assert_eq!(t.find("a/b/one"), Some(2));
        assert_eq!(t.find("a/two"), Some(3));
        assert_eq!(t.find("c"), Some(4));
        assert_eq!(t.find("a/b/none"), None);
        assert_eq!(t.find("zzz"), None);
    }

    #[test]
    fn what_can_be_copied() {
        let mut t = tree(&[
            (0, "full/", Status::OnlyLeft),
            (1, "file", Status::OnlyLeft),
            (0, "empty/", Status::OnlyRight),
            (0, "same", Status::Same),
            (0, "changed", Status::Changed),
        ]);
        assert!(
            !t.can_copy_from(0, Side::Left),
            "a directory with files is not an item"
        );
        assert!(t.can_copy_from(1, Side::Left));
        assert!(!t.can_copy_from(1, Side::Right));
        assert!(t.can_copy_from(2, Side::Right));
        assert!(!t.can_copy_from(3, Side::Left));
        assert!(t.can_copy_from(4, Side::Left) && t.can_copy_from(4, Side::Right));
        t.nodes[4].block = Some(Block::Symlink);
        assert!(!t.can_copy_from(4, Side::Left));
    }
}

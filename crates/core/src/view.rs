//! Decides which rows a panel shows.

use serde::{Deserialize, Serialize};

use crate::model::{Class, NodeId, Side, Tree};
use crate::plan::Plan;

/// A set of [`Class`] values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Filter(u8);

impl Default for Filter {
    /// Every difference.
    fn default() -> Self {
        Self::new(&Class::ALL).with(Class::Same, false)
    }
}

impl Filter {
    pub fn new(classes: &[Class]) -> Self {
        Self(classes.iter().fold(0, |acc, c| acc | c.bit()))
    }

    pub fn has(self, class: Class) -> bool {
        self.0 & class.bit() != 0
    }

    #[must_use]
    pub fn with(self, class: Class, on: bool) -> Self {
        Self(if on {
            self.0 | class.bit()
        } else {
            self.0 & !class.bit()
        })
    }

    /// The same set seen from the other side.
    #[must_use]
    pub fn mirrored(self) -> Self {
        self.with(Class::Here, self.has(Class::Missing))
            .with(Class::Missing, self.has(Class::Here))
    }
}

/// What a node shows now. Copied files no longer differ.
pub fn class_of(tree: &Tree, plan: &Plan, id: NodeId, side: Side) -> Class {
    if plan.is_done(id) {
        Class::Same
    } else {
        tree.node(id).status.class(side)
    }
}

/// How many files under a node can be ticked, and how many are.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Ticks {
    pub total: u32,
    pub on: u32,
}

/// The rows of one panel.
#[derive(Debug, Clone)]
pub struct Rows {
    side: Side,
    filter: Filter,
    /// Visible nodes from top to bottom.
    pub ids: Vec<NodeId>,
    /// For every node, seen through the filter.
    ticks: Vec<Ticks>,
}

impl Rows {
    pub fn build(tree: &Tree, plan: &Plan, side: Side, filter: Filter, open: &[bool]) -> Self {
        let count = tree.len();
        let mut shown = vec![false; count];
        let mut ticks = vec![Ticks::default(); count];
        // Children come after their parents, so one backward pass adds everything up.
        for id in (0..count as NodeId).rev() {
            let node = tree.node(id);
            let at = id as usize;
            let leaf = node.end == id + 1;
            if leaf && filter.has(class_of(tree, plan, id, side)) {
                shown[at] = true;
                if tree.can_copy_from(id, side) && !plan.is_done(id) {
                    ticks[at].total = 1;
                    ticks[at].on = u32::from(plan.is_ticked(id, side));
                }
            }
            if let Some(parent) = ticks.get(node.parent as usize).copied() {
                let parent_at = node.parent as usize;
                shown[parent_at] |= shown[at];
                ticks[parent_at] = Ticks {
                    total: parent.total + ticks[at].total,
                    on: parent.on + ticks[at].on,
                };
            }
        }
        let mut ids = Vec::new();
        let mut id = 0;
        while (id as usize) < count {
            let node = tree.node(id);
            if shown[id as usize] {
                ids.push(id);
            }
            let closed = node.is_dir() && !open[id as usize];
            id = if closed || !shown[id as usize] {
                node.end
            } else {
                id + 1
            };
        }
        Self {
            side,
            filter,
            ids,
            ticks,
        }
    }

    pub fn ticks(&self, id: NodeId) -> Ticks {
        self.ticks[id as usize]
    }

    /// The files that a tick on `id` affects: only those that pass the filter.
    pub fn affected(&self, tree: &Tree, plan: &Plan, id: NodeId) -> Vec<NodeId> {
        (id..tree.node(id).end)
            .filter(|n| {
                tree.can_copy_from(*n, self.side)
                    && !plan.is_done(*n)
                    && self.filter.has(class_of(tree, plan, *n, self.side))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Status;
    use crate::model::testing::tree;
    use crate::plan::Label;
    use Side::{Left, Right};

    fn sample() -> Tree {
        tree(&[
            (0, "a/", Status::Same),
            (1, "b/", Status::Same),
            (2, "l", Status::OnlyLeft),
            (2, "same", Status::Same),
            (1, "changed", Status::Changed),
            (0, "quiet/", Status::Same),
            (1, "same", Status::Same),
            (0, "empty/", Status::OnlyRight),
            (0, "r", Status::OnlyRight),
        ])
    }

    #[test]
    fn filters() {
        let f = Filter::default();
        assert!(f.has(Class::Here) && f.has(Class::Renamed) && !f.has(Class::Same));
        let here = Filter::new(&[Class::Here, Class::Same]);
        assert_eq!(here.mirrored(), Filter::new(&[Class::Missing, Class::Same]));
        assert_eq!(f.mirrored(), f);
    }

    #[test]
    fn rows_follow_filter_and_open_folders() {
        let (t, p) = (sample(), Plan::new(9));
        let (open, closed) = (vec![true; 9], vec![false; 9]);
        let ids = |filter, open: &[bool]| Rows::build(&t, &p, Left, filter, open).ids;
        assert_eq!(ids(Filter::default(), &open), [0, 1, 2, 4, 7, 8]);
        assert_eq!(ids(Filter::default(), &closed), [0, 7, 8]);
        assert_eq!(ids(Filter::new(&[Class::Here]), &open), [0, 1, 2]);
        assert_eq!(ids(Filter::new(&[Class::Missing]), &open), [7, 8]);
        assert_eq!(ids(Filter::new(&[Class::Same]), &open), [0, 1, 3, 5, 6]);
        assert!(ids(Filter::new(&[]), &open).is_empty());
    }

    #[test]
    fn a_folder_ticks_only_what_the_filter_shows() {
        let (t, mut p) = (sample(), Plan::new(9));
        let open = vec![true; 9];
        let rows = Rows::build(&t, &p, Left, Filter::new(&[Class::Here]), &open);
        assert_eq!(rows.affected(&t, &p, 0), [2]);
        let rows = Rows::build(&t, &p, Left, Filter::default(), &open);
        assert_eq!(rows.affected(&t, &p, 0), [2, 4]);
        assert_eq!(rows.ticks(0), Ticks { total: 2, on: 0 });
        p.set(&t, [4], Left, true, Label::Tick);
        let rows = Rows::build(&t, &p, Left, Filter::default(), &open);
        assert_eq!(rows.ticks(0), Ticks { total: 2, on: 1 });
        assert_eq!(rows.ticks(1), Ticks { total: 1, on: 0 });
        let right = Rows::build(&t, &p, Right, Filter::default(), &open);
        assert_eq!(
            right.ticks(7),
            Ticks { total: 1, on: 0 },
            "an empty folder is an item"
        );
    }

    #[test]
    fn copied_files_count_as_equal() {
        let (t, mut p) = (sample(), Plan::new(9));
        p.set(&t, [2], Left, true, Label::Tick);
        p.set_done(&t, 2, true);
        assert_eq!(class_of(&t, &p, 2, Left), Class::Same);
        let rows = Rows::build(&t, &p, Left, Filter::default(), &[true; 9]);
        assert_eq!(rows.ids, [0, 4, 7, 8]);
        assert_eq!(rows.ticks(0).total, 1);
        assert_eq!(rows.affected(&t, &p, 0), [4]);
    }
}

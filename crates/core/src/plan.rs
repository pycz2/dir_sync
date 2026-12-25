//! What will be copied where, with undo and redo.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::model::{Kind, NO_NODE, NodeId, Side, Status, Tree};

/// The side a file is taken from, if it is taken at all.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Choice {
    #[default]
    Skip,
    FromLeft,
    FromRight,
}

impl Choice {
    pub fn from(side: Side) -> Choice {
        match side {
            Side::Left => Choice::FromLeft,
            Side::Right => Choice::FromRight,
        }
    }

    pub fn source(self) -> Option<Side> {
        match self {
            Choice::Skip => None,
            Choice::FromLeft => Some(Side::Left),
            Choice::FromRight => Some(Side::Right),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub node: NodeId,
    pub old: Choice,
    pub new: Choice,
}

/// Names an action in the undo history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Label {
    Tick,
    Untick,
    /// Everything that the other side lacks, taken from this side.
    Missing(Side),
    Newer,
    Clear,
    /// Ticks carried over from an earlier session.
    Inherited,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Action {
    pub label: Label,
    pub changes: Vec<Change>,
}

/// Older actions can no longer be undone.
pub const HISTORY_LIMIT: usize = 500;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    /// Choices before the first action in the history.
    base: Vec<Choice>,
    choices: Vec<Choice>,
    /// Nodes that are already copied.
    done: Vec<bool>,
    history: Vec<Action>,
    /// Number of applied actions; the rest can be redone.
    cursor: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    pub files: u64,
    pub bytes: u64,
    pub renames: u64,
}

impl Plan {
    pub fn new(len: usize) -> Self {
        Self::restore(vec![Choice::Skip; len], Vec::new(), 0)
    }

    pub fn restore(base: Vec<Choice>, history: Vec<Action>, cursor: usize) -> Self {
        let mut plan = Self {
            choices: base.clone(),
            done: vec![false; base.len()],
            base,
            cursor: cursor.min(history.len()),
            history,
        };
        for i in 0..plan.cursor {
            apply(&mut plan.choices, &plan.done, &plan.history[i], false);
        }
        plan
    }

    pub fn choice(&self, id: NodeId) -> Choice {
        self.choices[id as usize]
    }

    pub fn is_ticked(&self, id: NodeId, side: Side) -> bool {
        self.choice(id) == Choice::from(side)
    }

    pub fn is_done(&self, id: NodeId) -> bool {
        self.done[id as usize]
    }

    /// Protects a copied node, and its counterpart, from further changes.
    pub fn set_done(&mut self, tree: &Tree, id: NodeId, done: bool) {
        self.done[id as usize] = done;
        let pair = tree.node(id).pair;
        if pair != NO_NODE {
            self.done[pair as usize] = done;
        }
    }

    pub fn base(&self) -> &[Choice] {
        &self.base
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn is_empty(&self) -> bool {
        self.choices.iter().all(|c| *c == Choice::Skip)
    }

    /// The action that undo would revert.
    pub fn undo_label(&self) -> Option<Label> {
        Some(self.history[self.cursor.checked_sub(1)?].label)
    }

    pub fn redo_label(&self) -> Option<Label> {
        Some(self.history.get(self.cursor)?.label)
    }

    /// Ticks or clears `nodes` on `side`. Returns the action if anything changed.
    pub fn set(
        &mut self,
        tree: &Tree,
        nodes: impl IntoIterator<Item = NodeId>,
        side: Side,
        on: bool,
        label: Label,
    ) -> Option<&Action> {
        let wanted = nodes.into_iter().map(|id| (id, side, on));
        self.record(tree, wanted.collect(), label)
    }

    /// Takes everything the other side lacks, including cut-off copies there.
    pub fn take_missing(&mut self, tree: &Tree, side: Side) -> Option<&Action> {
        let wanted = |status| match side {
            Side::Left => matches!(status, Status::OnlyLeft | Status::Partial(Side::Right)),
            Side::Right => matches!(status, Status::OnlyRight | Status::Partial(Side::Left)),
        };
        let nodes: Vec<NodeId> = ids(tree)
            .filter(|id| wanted(tree.node(*id).status))
            .collect();
        self.set(tree, nodes, side, true, Label::Missing(side))
    }

    /// Takes the newer version of changed files and the complete one of cut-off files.
    pub fn take_newer(&mut self, tree: &Tree) -> Option<&Action> {
        let wanted = ids(tree).filter_map(|id| {
            let node = tree.node(id);
            let side = match node.status {
                Status::Partial(cut_off) => cut_off.other(),
                Status::Changed => {
                    let (l, r) = (node.left?, node.right?);
                    if l.same_time(&r) {
                        return None;
                    }
                    if l.mtime > r.mtime {
                        Side::Left
                    } else {
                        Side::Right
                    }
                }
                _ => return None,
            };
            Some((id, side, true))
        });
        self.record(tree, wanted.collect(), Label::Newer)
    }

    pub fn clear(&mut self, tree: &Tree) -> Option<&Action> {
        let ticked = ids(tree).filter_map(|id| Some((id, self.choice(id).source()?, false)));
        self.record(tree, ticked.collect(), Label::Clear)
    }

    /// Repeats choices from an earlier session where they still make sense.
    pub fn inherit(&mut self, tree: &Tree, old: &[(String, Side)]) -> Option<&Action> {
        let old: HashMap<&str, Side> = old.iter().map(|(p, s)| (p.as_str(), *s)).collect();
        if old.is_empty() {
            return None;
        }
        let choice = |id| old.get(tree.display_path(id).as_str()).copied();
        let wanted = ids(tree).filter_map(|id| {
            let side = choice(id)?;
            // Two different files have become one with two names. Which name to
            // keep is a new question.
            let pair = tree.node(id).pair;
            let unclear = pair != NO_NODE && choice(pair).is_some();
            (!unclear).then_some((id, side, true))
        });
        self.record(tree, wanted.collect(), Label::Inherited)
    }

    fn record(
        &mut self,
        tree: &Tree,
        wanted: Vec<(NodeId, Side, bool)>,
        label: Label,
    ) -> Option<&Action> {
        let mut changes = Vec::new();
        for (id, side, on) in wanted {
            if !tree.can_copy_from(id, side) || self.is_done(id) {
                continue;
            }
            let old = self.choice(id);
            let new = match on {
                true => Choice::from(side),
                false if old == Choice::from(side) => Choice::Skip,
                false => old,
            };
            if old != new {
                changes.push(Change { node: id, old, new });
            }
            // A renamed file has one direction, whichever of its two rows is ticked.
            let pair = tree.node(id).pair;
            if on && pair != NO_NODE && self.choice(pair) != Choice::Skip {
                changes.push(Change {
                    node: pair,
                    old: self.choice(pair),
                    new: Choice::Skip,
                });
            }
        }
        if changes.is_empty() {
            return None;
        }
        self.history.truncate(self.cursor);
        self.history.push(Action { label, changes });
        self.cursor += 1;
        let action = &self.history[self.cursor - 1];
        apply(&mut self.choices, &self.done, action, false);
        Some(action)
    }

    pub fn undo(&mut self) -> bool {
        let Some(last) = self.cursor.checked_sub(1) else {
            return false;
        };
        self.cursor = last;
        apply(&mut self.choices, &self.done, &self.history[last], true);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(action) = self.history.get(self.cursor) else {
            return false;
        };
        apply(&mut self.choices, &self.done, action, false);
        self.cursor += 1;
        true
    }

    /// Forgets the oldest actions beyond `limit` and returns their number.
    pub fn trim(&mut self, limit: usize) -> usize {
        let extra = self.history.len().saturating_sub(limit).min(self.cursor);
        for action in self.history.drain(..extra) {
            apply(&mut self.base, &[], &action, false);
        }
        self.cursor -= extra;
        extra
    }

    /// Work that is still ahead, taken from `side`.
    pub fn totals(&self, tree: &Tree, side: Side) -> Totals {
        let mut totals = Totals::default();
        for id in ids(tree) {
            if !self.is_ticked(id, side) || self.is_done(id) {
                continue;
            }
            let node = tree.node(id);
            if matches!(node.status, Status::Renamed(_)) {
                totals.renames += 1;
            } else {
                totals.files += u64::from(node.kind == Kind::File);
                totals.bytes += node.meta(side).map_or(0, |m| m.size);
            }
        }
        totals
    }
}

fn ids(tree: &Tree) -> impl Iterator<Item = NodeId> + use<> {
    0..tree.len() as NodeId
}

fn apply(choices: &mut [Choice], done: &[bool], action: &Action, back: bool) {
    for change in &action.changes {
        let at = change.node as usize;
        if !done.get(at).copied().unwrap_or(false) {
            choices[at] = if back { change.old } else { change.new };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Meta;
    use crate::model::testing::tree;
    use Side::{Left, Right};

    fn sample() -> Tree {
        let mut t = tree(&[
            (0, "dir/", Status::Same),
            (1, "l", Status::OnlyLeft),
            (1, "r", Status::OnlyRight),
            (0, "changed", Status::Changed),
            (0, "cut", Status::Partial(Right)),
            (0, "new", Status::Renamed(Left)),
            (0, "old", Status::Renamed(Right)),
            (0, "same", Status::Same),
        ]);
        t.nodes[5].pair = 6;
        t.nodes[6].pair = 5;
        t
    }

    fn ticked(plan: &Plan, side: Side) -> Vec<NodeId> {
        (0..plan.choices.len() as NodeId)
            .filter(|id| plan.is_ticked(*id, side))
            .collect()
    }

    #[test]
    fn last_tick_wins_and_undo_restores() {
        let (t, mut p) = (sample(), Plan::new(8));
        assert!(p.is_empty() && p.undo_label().is_none() && p.redo_label().is_none());
        assert!(!p.undo() && !p.redo());
        p.set(&t, [3], Left, true, Label::Tick).unwrap();
        p.set(&t, [3], Right, true, Label::Tick).unwrap();
        assert_eq!(p.choice(3), Choice::FromRight);
        assert!(
            p.set(&t, [3], Left, false, Label::Untick).is_none(),
            "not ticked there"
        );
        assert!(p.undo());
        assert_eq!(p.choice(3), Choice::FromLeft);
        assert!(p.undo());
        assert!(p.is_empty());
        assert_eq!(p.redo_label(), Some(Label::Tick));
        assert!(p.redo() && p.redo());
        assert_eq!(p.choice(3).source(), Some(Right));
        // A new action drops what could be redone.
        p.undo();
        p.set(&t, [1], Left, true, Label::Tick).unwrap();
        assert!(!p.redo());
        assert_eq!(p.undo_label(), Some(Label::Tick));
    }

    #[test]
    fn useless_ticks_are_ignored() {
        let (t, mut p) = (sample(), Plan::new(8));
        assert!(p.set(&t, [0, 2, 7], Left, true, Label::Tick).is_none());
    }

    #[test]
    fn renamed_pair_has_one_direction() {
        let (t, mut p) = (sample(), Plan::new(8));
        p.set(&t, [5], Left, true, Label::Tick);
        p.set(&t, [6], Right, true, Label::Tick);
        assert_eq!(
            (p.choice(5), p.choice(6)),
            (Choice::Skip, Choice::FromRight)
        );
        p.undo();
        assert_eq!((p.choice(5), p.choice(6)), (Choice::FromLeft, Choice::Skip));
        assert_eq!(
            p.totals(&t, Left),
            Totals {
                files: 0,
                bytes: 0,
                renames: 1
            }
        );
    }

    #[test]
    fn bulk_buttons() {
        let mut t = sample();
        t.nodes[3].left = Some(Meta {
            size: 1,
            mtime: 9_000_000_000,
        });
        let mut p = Plan::new(8);
        p.take_missing(&t, Left).unwrap();
        assert_eq!(ticked(&p, Left), [1, 4]);
        p.take_missing(&t, Right).unwrap();
        assert_eq!(ticked(&p, Right), [2]);
        assert_eq!(
            p.totals(&t, Left),
            Totals {
                files: 2,
                bytes: 20,
                renames: 0
            }
        );
        p.clear(&t).unwrap();
        assert!(p.is_empty());
        p.take_newer(&t).unwrap();
        assert_eq!(ticked(&p, Left), [3, 4]);
        t.nodes[3].left = Some(Meta {
            size: 1,
            mtime: -9_000_000_000,
        });
        p.take_newer(&t).unwrap();
        assert_eq!(ticked(&p, Right), [3]);
        t.nodes[3].left = t.nodes[3].right;
        p.clear(&t);
        p.take_newer(&t).unwrap();
        assert!(ticked(&p, Right).is_empty(), "equal dates say nothing");
    }

    #[test]
    fn done_nodes_do_not_change() {
        let (t, mut p) = (sample(), Plan::new(8));
        p.set(&t, [1, 5], Left, true, Label::Tick);
        p.set_done(&t, 1, true);
        p.set_done(&t, 5, true);
        assert!(p.is_done(6), "the counterpart is done too");
        p.undo();
        assert_eq!(p.choice(1), Choice::FromLeft);
        assert!(p.set(&t, [1], Left, false, Label::Untick).is_none());
        assert_eq!(p.totals(&t, Left), Totals::default());
        p.set_done(&t, 1, false);
        assert_eq!(p.totals(&t, Left).files, 1);
    }

    #[test]
    fn inheriting_skips_what_no_longer_differs() {
        let (t, mut p) = (sample(), Plan::new(8));
        let old = [
            ("dir/l", Left),
            ("same", Left),
            ("gone", Right),
            ("changed", Right),
        ];
        p.inherit(&t, &old.map(|(path, side)| (path.to_string(), side)))
            .unwrap();
        assert_eq!((ticked(&p, Left), ticked(&p, Right)), (vec![1], vec![3]));
        assert!(Plan::new(8).inherit(&t, &[]).is_none());
    }

    #[test]
    fn two_old_ticks_do_not_turn_into_a_rename() {
        let t = sample();
        let pair = ids(&t).find(|id| t.node(*id).pair != NO_NODE).unwrap();
        let paths = [pair, t.node(pair).pair].map(|id| t.display_path(id));
        let mut p = Plan::new(8);
        let old = [(paths[0].clone(), Left), (paths[1].clone(), Right)];
        assert!(p.inherit(&t, &old).is_none());
        // One old tick still says which name was wanted.
        assert!(p.inherit(&t, &old[..1]).is_some());
        assert_eq!(p.choice(pair), Choice::FromLeft);
    }

    #[test]
    fn trimming_keeps_the_result() {
        let (t, mut p) = (sample(), Plan::new(8));
        for i in 0..6 {
            p.set(
                &t,
                [3],
                if i % 2 == 0 { Left } else { Right },
                true,
                Label::Tick,
            );
        }
        p.set(&t, [1], Left, true, Label::Tick);
        let choices = p.choices.clone();
        assert_eq!(p.trim(3), 4);
        assert_eq!(p.trim(3), 0);
        let again = Plan::restore(p.base().to_vec(), p.history.clone(), p.cursor());
        assert_eq!(again.choices, choices);
        assert!(p.undo() && p.undo() && p.undo() && !p.undo());
        assert_eq!(p.choice(3), Choice::FromRight);
        // Actions that can be redone are not trimmed.
        assert_eq!(p.trim(0), 0);
    }
}

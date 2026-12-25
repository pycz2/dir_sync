//! The list of things to do that a plan turns into.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::model::{Kind, NodeId, Side, Status, Tree};
use crate::plan::Plan;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobKind {
    /// Create a file that the other side lacks.
    Copy,
    /// Put this version in place of the other one.
    Replace,
    /// Move the other side's file to this side's path.
    Rename,
    /// Create an empty directory.
    MakeDir,
}

/// Why a job was passed over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SkipReason {
    SourceGone,
    /// The source is not the file that was compared.
    SourceChanged,
    /// The file to replace or rename is not the one that was compared.
    TargetChanged,
    /// Something already has the new name.
    TargetExists,
    NoPermission,
    /// The copy does not match the source.
    CheckFailed,
    Io(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobState {
    Pending,
    Done,
    Skipped(SkipReason),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub node: NodeId,
    /// The side the content or the name comes from.
    pub source: Side,
    pub kind: JobKind,
    pub size: u64,
    pub state: JobState,
    /// Bytes already written to the temporary file.
    pub written: u64,
    /// Unix time in seconds, 0 if not finished.
    pub finished_at: i64,
    /// The target is our own damaged copy and may be written over.
    pub redo: bool,
}

impl Job {
    pub fn is_pending(&self) -> bool {
        self.state == JobState::Pending
    }
}

/// Turns the plan into jobs. Finished work and half-copied files are kept.
pub fn build(tree: &Tree, plan: &Plan, old: Vec<Job>) -> Vec<Job> {
    let mut old: HashMap<NodeId, Job> = old.into_iter().map(|j| (j.node, j)).collect();
    let mut jobs = Vec::new();
    for node in 0..tree.len() as NodeId {
        let before = old.remove(&node);
        if let Some(job) = before.as_ref().filter(|j| j.state == JobState::Done) {
            jobs.push(job.clone());
            continue;
        }
        let Some(source) = plan.choice(node).source() else {
            continue;
        };
        if let Some(job) = before.filter(|j| j.source == source) {
            jobs.push(job);
            continue;
        }
        let n = tree.node(node);
        let kind = if n.kind == Kind::Dir {
            JobKind::MakeDir
        } else if matches!(n.status, Status::Renamed(_)) {
            JobKind::Rename
        } else if n.meta(source.other()).is_some() {
            JobKind::Replace
        } else {
            JobKind::Copy
        };
        let copies = matches!(kind, JobKind::Copy | JobKind::Replace);
        jobs.push(Job {
            node,
            source,
            kind,
            size: if copies {
                n.meta(source).map_or(0, |m| m.size)
            } else {
                0
            },
            state: JobState::Pending,
            written: 0,
            finished_at: 0,
            redo: false,
        });
    }
    jobs
}

/// Counts for the summary screens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tally {
    pub total: u64,
    pub done: u64,
    pub skipped: u64,
    pub bytes_total: u64,
    pub bytes_done: u64,
}

impl Tally {
    pub fn of(jobs: &[Job]) -> Self {
        let mut tally = Tally::default();
        for job in jobs {
            tally.total += 1;
            tally.bytes_total += job.size;
            match job.state {
                JobState::Done => {
                    tally.done += 1;
                    tally.bytes_done += job.size;
                }
                JobState::Skipped(_) => tally.skipped += 1,
                JobState::Pending => tally.bytes_done += job.written,
            }
        }
        tally
    }

    pub fn pending(&self) -> u64 {
        self.total - self.done - self.skipped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testing::tree;
    use crate::plan::Label;
    use Side::{Left, Right};

    #[test]
    fn kinds_and_kept_jobs() {
        let mut t = tree(&[
            (0, "empty/", Status::OnlyLeft),
            (0, "copy", Status::OnlyRight),
            (0, "changed", Status::Changed),
            (0, "new", Status::Renamed(Left)),
            (0, "old", Status::Renamed(Right)),
        ]);
        t.nodes[3].pair = 4;
        t.nodes[4].pair = 3;
        let mut plan = Plan::new(5);
        plan.set(&t, [0, 2, 3], Left, true, Label::Tick);
        plan.set(&t, [1], Right, true, Label::Tick);
        let mut jobs = build(&t, &plan, vec![]);
        let kinds: Vec<_> = jobs.iter().map(|j| (j.node, j.kind, j.size)).collect();
        assert_eq!(
            kinds,
            [
                (0, JobKind::MakeDir, 0),
                (1, JobKind::Copy, 10),
                (2, JobKind::Replace, 10),
                (3, JobKind::Rename, 0)
            ]
        );
        jobs[0].state = JobState::Done;
        jobs[1].written = 4;
        jobs[3].state = JobState::Skipped(SkipReason::SourceGone);
        let tally = Tally::of(&jobs);
        assert_eq!(
            tally,
            Tally {
                total: 4,
                done: 1,
                skipped: 1,
                bytes_total: 20,
                bytes_done: 4
            }
        );
        assert_eq!(tally.pending(), 2);

        // Turning a file around starts it from scratch; the rest is kept.
        jobs[2].written = 5;
        plan.set(&t, [2], Right, true, Label::Tick);
        plan.set(&t, [0], Left, false, Label::Untick);
        plan.set(&t, [3], Left, false, Label::Untick);
        let again = build(&t, &plan, jobs.clone());
        assert_eq!(again.len(), 3);
        assert_eq!(
            again[0].state,
            JobState::Done,
            "finished work stays in the list"
        );
        assert_eq!(again[1].written, 4);
        assert_eq!((again[2].source, again[2].written), (Right, 0));
        assert!(again[2].is_pending());
    }
}

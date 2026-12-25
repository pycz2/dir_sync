//! An open session: the comparison, the plan and what the panels show.

use std::path::Path;
use std::sync::Arc;

use dir_sync_core::compare::{CompareError, Request, compare};
use dir_sync_core::glob::Excludes;
use dir_sync_core::hash::{HashStore, NoStore};
use dir_sync_core::jobs::{self, Job, JobState, Tally};
use dir_sync_core::model::{Class, Kind, NodeId, Side, Status, Tree};
use dir_sync_core::plan::{Action, Label, Plan, Totals};
use dir_sync_core::progress::Progress;
use dir_sync_core::store::{Session, State, StoreError};
use dir_sync_core::sync::{Setup, Start, remove_parts};
use dir_sync_core::view::{Filter, Rows, Ticks, class_of};
use serde::{Deserialize, Serialize};

use crate::disks::Disks;

/// What one panel shows. Kept in the session.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Panel {
    pub filter: Filter,
    /// Open folders.
    open: Vec<NodeId>,
    /// Pixels above the first visible one.
    pub scroll: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct SavedView {
    split: bool,
    panels: [Panel; 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fill {
    Missing(Side),
    Newer,
    Clear,
}

pub struct Workspace {
    pub session: Session,
    pub tree: Arc<Tree>,
    plan: Plan,
    pub jobs: Vec<Job>,
    /// The job that was reported last.
    pub current_job: usize,
    /// The program was cut off while copying.
    pub after_crash: bool,
    split: bool,
    panels: [Panel; 2],
    open: [Vec<bool>; 2],
    rows: [Rows; 2],
    counts: [u64; 6],
    totals: [Totals; 2],
    planned: bool,
    /// The highlighted row.
    pub cursor: Option<(Side, NodeId)>,
    view_changed: bool,
    disks: Disks,
}

pub type Stored<T = ()> = Result<T, StoreError>;

/// How the first comparison of a session can end badly.
pub enum Unfinished {
    Compare(CompareError),
    Store(StoreError),
}

impl From<StoreError> for Unfinished {
    fn from(err: StoreError) -> Self {
        Unfinished::Store(err)
    }
}

impl Workspace {
    /// Compares the folders of a new session.
    pub fn compare(
        mut session: Session,
        store: &dyn HashStore,
        progress: &Progress,
    ) -> Result<Self, Unfinished> {
        let info = &session.info;
        let tree = compare(&Request {
            left: info.left.as_ref(),
            right: info.right.as_ref(),
            mode: info.mode,
            excludes: &Excludes::new(&info.excludes),
            store,
            progress,
        })
        .map_err(Unfinished::Compare)?;
        let mut plan = Plan::new(tree.len());
        let old = std::mem::take(&mut session.info.inherit);
        let action = plan.inherit(&tree, &old).cloned();
        session.save_comparison(&tree, &mut plan, action.as_ref())?;
        Ok(Self::new(session, tree, plan, Vec::new()))
    }

    /// Opens a session whose comparison is finished.
    pub fn open(session: Session, tree: Tree) -> Stored<Self> {
        let mut plan = session.load_plan(&tree)?;
        let jobs = session.load_jobs()?;
        for job in jobs.iter().filter(|j| j.state == JobState::Done) {
            plan.set_done(&tree, job.node, true);
        }
        // The state stays as it is until the latest copies are checked.
        let after_crash = session.info.state == State::Running;
        let started = session.info.state != State::Choosing;
        let view = session.load_view()?;
        let mut work = Self::new(session, tree, plan, jobs);
        work.after_crash = after_crash;
        if started {
            // The plan may have changed since the jobs were saved.
            work.prepare_jobs();
        }
        // An unreadable view is not worth an error message.
        let saved = view.and_then(|raw| postcard::from_bytes::<SavedView>(&raw).ok());
        if let Some(saved) = saved {
            work.split = saved.split;
            work.panels = saved.panels;
            for (flags, panel) in work.open.iter_mut().zip(&work.panels) {
                for id in &panel.open {
                    if let Some(flag) = flags.get_mut(*id as usize) {
                        *flag = true;
                    }
                }
            }
            work.refresh();
        }
        work.view_changed = false;
        Ok(work)
    }

    fn new(session: Session, tree: Tree, plan: Plan, jobs: Vec<Job>) -> Self {
        let closed = vec![false; tree.len()];
        let disks = Disks::look(session.info.roots());
        let rows = Side::BOTH.map(|s| Rows::build(&tree, &plan, s, Filter::default(), &closed));
        let mut work = Self {
            session,
            tree: Arc::new(tree),
            plan,
            jobs,
            current_job: 0,
            after_crash: false,
            split: false,
            panels: Default::default(),
            open: [closed.clone(), closed],
            rows,
            counts: [0; 6],
            totals: Default::default(),
            planned: false,
            cursor: None,
            view_changed: false,
            disks,
        };
        work.refresh();
        work
    }

    // ---- What the panels show ----

    /// Linked panels both follow the first one.
    fn panel_index(&self, side: Side) -> usize {
        if self.split { side.index() } else { 0 }
    }

    pub fn is_split(&self) -> bool {
        self.split
    }

    pub fn filter(&self, side: Side) -> Filter {
        let filter = self.panels[self.panel_index(side)].filter;
        if self.split || side == Side::Left {
            filter
        } else {
            filter.mirrored()
        }
    }

    pub fn rows(&self, side: Side) -> &Rows {
        &self.rows[side.index()]
    }

    pub fn is_open(&self, side: Side, id: NodeId) -> bool {
        self.open[self.panel_index(side)][id as usize]
    }

    pub fn scroll(&self, side: Side) -> f64 {
        self.panels[self.panel_index(side)].scroll
    }

    pub fn set_scroll(&mut self, side: Side, scroll: f64) {
        let index = self.panel_index(side);
        if self.panels[index].scroll != scroll {
            self.panels[index].scroll = scroll;
            self.view_changed = true;
        }
    }

    pub fn class(&self, side: Side, id: NodeId) -> Class {
        class_of(&self.tree, &self.plan, id, side)
    }

    pub fn ticks(&self, side: Side, id: NodeId) -> Ticks {
        self.rows(side).ticks(id)
    }

    /// The side a file is taken from.
    pub fn direction(&self, id: NodeId) -> Option<Side> {
        self.plan.choice(id).source()
    }

    pub fn is_done(&self, id: NodeId) -> bool {
        self.plan.is_done(id)
    }

    /// Number of files of a class, seen from `side`.
    pub fn count(&self, side: Side, class: Class) -> u64 {
        let seen_from_left = match (side, class) {
            (Side::Right, Class::Here) => Class::Missing,
            (Side::Right, Class::Missing) => Class::Here,
            _ => class,
        };
        self.counts[seen_from_left as usize]
    }

    pub fn is_identical(&self) -> bool {
        self.counts.iter().sum::<u64>() == self.count(Side::Left, Class::Same)
    }

    /// Planned work taken from `side`.
    pub fn totals(&self, side: Side) -> Totals {
        self.totals[side.index()]
    }

    /// Whether anything is waiting to be copied, empty folders included.
    pub fn has_plan(&self) -> bool {
        self.planned
    }

    fn refresh(&mut self) {
        self.rows = Side::BOTH.map(|side| {
            let open = &self.open[self.panel_index(side)];
            Rows::build(&self.tree, &self.plan, side, self.filter(side), open)
        });
        self.totals = Side::BOTH.map(|side| self.plan.totals(&self.tree, side));
        self.counts = [0; 6];
        self.planned = false;
        for id in 0..self.tree.len() as NodeId {
            self.planned |= self.direction(id).is_some() && !self.plan.is_done(id);
            let node = self.tree.node(id);
            // A renamed file has two rows, but it is one file.
            let twin = node.status == Status::Renamed(Side::Right);
            if !twin && (node.kind == Kind::File || self.tree.is_lone_dir(id)) {
                self.counts[self.class(Side::Left, id) as usize] += 1;
            }
        }
    }

    pub fn set_split(&mut self, split: bool) {
        if split && !self.split {
            // Both panels start from the picture that was shared.
            self.panels[1] = self.panels[0].clone();
            self.panels[1].filter = self.panels[0].filter.mirrored();
            self.open[1] = self.open[0].clone();
        }
        self.split = split;
        self.change_view();
    }

    pub fn set_class(&mut self, side: Side, class: Class, on: bool) {
        let index = self.panel_index(side);
        self.panels[index].filter = self.panels[index].filter.with(class, on);
        self.change_view();
    }

    pub fn toggle_open(&mut self, side: Side, id: NodeId) {
        let index = self.panel_index(side);
        let flag = &mut self.open[index][id as usize];
        *flag = !*flag;
        self.change_view();
    }

    pub fn open_all(&mut self, side: Side, open: bool) {
        let index = self.panel_index(side);
        self.open[index].fill(open);
        self.change_view();
    }

    fn change_view(&mut self) {
        self.view_changed = true;
        self.refresh();
    }

    /// Writes the look of the panels if it has changed.
    pub fn save_view(&mut self) -> Stored {
        if !self.view_changed {
            return Ok(());
        }
        self.view_changed = false;
        for (panel, flags) in self.panels.iter_mut().zip(&self.open) {
            let open = (0..self.tree.len() as NodeId)
                .filter(|id| flags[*id as usize] && self.tree.node(*id).is_dir());
            panel.open = open.collect();
        }
        let view = SavedView {
            split: self.split,
            panels: self.panels.clone(),
        };
        self.session.save_view(&postcard::to_stdvec(&view)?)
    }

    pub fn needs_saving(&self) -> bool {
        self.view_changed
    }

    // ---- Changing the plan ----

    fn save_action(&mut self, action: Option<Action>) -> Stored {
        let Some(action) = action else { return Ok(()) };
        self.refresh();
        self.session.save_action(&mut self.plan, &action)
    }

    /// Ticks everything under `id` that the filter shows, or clears it if all is ticked.
    pub fn toggle(&mut self, side: Side, id: NodeId) -> Stored {
        let ticks = self.ticks(side, id);
        let on = ticks.on < ticks.total;
        let nodes = self.rows(side).affected(&self.tree, &self.plan, id);
        let label = if on { Label::Tick } else { Label::Untick };
        let action = self.plan.set(&self.tree, nodes, side, on, label).cloned();
        self.save_action(action)
    }

    pub fn fill(&mut self, fill: Fill) -> Stored {
        let action = match fill {
            Fill::Missing(side) => self.plan.take_missing(&self.tree, side),
            Fill::Newer => self.plan.take_newer(&self.tree),
            Fill::Clear => self.plan.clear(&self.tree),
        };
        let action = action.cloned();
        self.save_action(action)
    }

    pub fn undo_label(&self) -> Option<Label> {
        self.plan.undo_label()
    }

    pub fn redo_label(&self) -> Option<Label> {
        self.plan.redo_label()
    }

    pub fn undo(&mut self) -> Stored {
        self.step(Plan::undo)
    }

    pub fn redo(&mut self) -> Stored {
        self.step(Plan::redo)
    }

    fn step(&mut self, go: fn(&mut Plan) -> bool) -> Stored {
        if go(&mut self.plan) {
            self.refresh();
            self.session.save_cursor(&self.plan)?;
        }
        Ok(())
    }

    /// Moves the highlighted row by `by` rows. Returns its new position.
    pub fn move_cursor(&mut self, by: isize) -> Option<usize> {
        let (side, id) = self.cursor.unwrap_or((Side::Left, 0));
        let ids = &self.rows(side).ids;
        let last = ids.len().checked_sub(1)?;
        // A hidden row passes the cursor on to the nearest one.
        let at = ids.partition_point(|n| *n < id);
        let next = if self.cursor.is_some() {
            at.saturating_add_signed(by).min(last)
        } else {
            0
        };
        self.cursor = Some((side, ids[next]));
        Some(next)
    }

    // ---- Copying ----

    /// Turns the plan into jobs before a run.
    pub fn prepare_jobs(&mut self) {
        let old = std::mem::take(&mut self.jobs);
        let before = old.clone();
        self.jobs = jobs::build(&self.tree, &self.plan, old);
        let kept = |job: &Job| {
            let at = self.jobs.binary_search_by_key(&job.node, |j| j.node);
            at.is_ok_and(|i| self.jobs[i].source == job.source)
        };
        let dropped: Vec<&Job> = before.iter().filter(|j| !kept(j)).collect();
        self.remove_parts(dropped);
    }

    /// Deletes temporary files, for example before the session is deleted.
    pub fn remove_parts(&self, jobs: Vec<&Job>) {
        let info = &self.session.info;
        let progress = Progress::default();
        let setup = Setup {
            tree: &self.tree,
            left: info.left.as_ref(),
            right: info.right.as_ref(),
            session: &info.id,
            backup: None,
            verify: false,
            start: Start::Normal,
            progress: &progress,
            hashes: &NoStore,
        };
        remove_parts(&setup, jobs);
    }

    /// Gives skipped files another chance.
    pub fn retry_skipped(&mut self) {
        for job in &mut self.jobs {
            if matches!(job.state, JobState::Skipped(_)) {
                job.state = JobState::Pending;
            }
        }
    }

    pub fn apply_updates(&mut self, updates: Vec<(usize, Job)>) {
        for (index, job) in updates {
            self.plan
                .set_done(&self.tree, job.node, job.state == JobState::Done);
            self.jobs[index] = job;
            self.current_job = index;
        }
    }

    pub fn set_state(&mut self, state: State) -> Stored {
        self.session.info.state = state;
        self.session.info.tally = Tally::of(&self.jobs);
        self.session.touch()?;
        self.refresh();
        Ok(())
    }

    /// Ticks to repeat in a new session.
    pub fn choices(&self) -> Vec<(String, Side)> {
        (0..self.tree.len() as NodeId)
            .filter_map(|id| Some((self.tree.display_path(id), self.direction(id)?)))
            .collect()
    }

    /// Checks from time to time whether the folders are still there.
    pub fn watch_disks(&mut self) {
        self.disks.poll(self.session.info.roots());
    }

    pub fn missing_root(&self) -> Option<Side> {
        self.disks.missing()
    }

    pub fn free_space(&self, side: Side) -> Option<u64> {
        self.disks.free(side)
    }

    pub fn root(&self, side: Side) -> &Path {
        self.session.info.root(side)
    }

    /// The same folder now has another path, for example another drive letter.
    pub fn set_root(&mut self, side: Side, path: String) -> Stored {
        match side {
            Side::Left => self.session.info.left = path,
            Side::Right => self.session.info.right = path,
        }
        self.disks = Disks::look(self.session.info.roots());
        self.session.touch()
    }
}

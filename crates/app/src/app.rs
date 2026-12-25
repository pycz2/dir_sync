//! Switches between screens and carries out what they ask for.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use dir_sync_core::cache::HashCache;
use dir_sync_core::compare::CompareError;
use dir_sync_core::fsutil::{PairProblem, check_pair};
use dir_sync_core::hash::{HashStore, NoStore};
use dir_sync_core::jobs::Tally;
use dir_sync_core::model::Side;
use dir_sync_core::progress::Snapshot;
use dir_sync_core::store::{Library, Listed, NewSession, Session, State, StoreError};
use dir_sync_core::sync::{Pause, Start, Stop};
use eframe::egui::{self, CentralPanel, Frame, Margin, Panel, Ui};

use crate::disks;
use crate::format::run_name;
use crate::i18n::{Lang, Text};
use crate::screens::setup::Form;
use crate::screens::{choose, compare, copy, home, review, setup};
use crate::settings::Settings;
use crate::task::{CopyTask, Task};
use crate::theme::{self, Palette, bold};
use crate::widgets::{note, quiet, small};
use crate::workspace::{Unfinished, Workspace};

/// Asks the user for a folder; the argument is where to start.
pub type PickFolder = Box<dyn Fn(Option<&Path>) -> Option<PathBuf>>;

/// What a screen wants the program to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    Home,
    NewSession,
    Open(String),
    Repeat(String),
    AskDelete(String),
    CancelDelete,
    Delete(String),
    Browse(Side),
    StartCompare,
    StopCompare,
    CompareAgain,
    Choose,
    Review,
    StartCopy,
    PauseCopy,
    ContinueCopy,
    /// Continue although a root folder is empty.
    ContinueEmptied,
    RetrySkipped,
    /// Pick a new path for a folder of the open session.
    Relink(Side),
    Language(Option<Lang>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Home,
    Setup,
    Compare,
    Choose,
    Review,
    Copy,
}

/// Work in the background. Only one thing happens at a time.
enum Working {
    Nothing,
    Compare(Task<Result<Workspace, Unfinished>>),
    Open(Task<Result<Opened, StoreError>>),
    Copy(Box<CopyTask>),
}

enum Opened {
    Ready(Box<Workspace>),
    /// The comparison was never finished.
    Unfinished(Box<Session>),
}

pub struct App {
    library: Library,
    hashes: Arc<dyn HashStore + Send + Sync>,
    settings: Settings,
    settings_path: PathBuf,
    lang: Lang,
    pick_folder: PickFolder,
    pub screen: Screen,
    sessions: Vec<Listed>,
    deleting: Option<String>,
    form: Form,
    work: Option<Box<Workspace>>,
    unfinished: Option<Session>,
    working: Working,
    pause: Option<Pause>,
    list: copy::ListState,
    notice: Option<String>,
    view_changed_at: Option<Instant>,
}

impl App {
    pub fn new(data: &Path, pick_folder: PickFolder) -> std::io::Result<Self> {
        let library = Library::open(data.join("sessions"))?;
        let hashes: Arc<dyn HashStore + Send + Sync> =
            match HashCache::open(&data.join("hashes.sqlite")) {
                Ok(cache) => Arc::new(cache),
                Err(_) => Arc::new(NoStore),
            };
        let settings_path = data.join("settings.json");
        let settings = Settings::load(&settings_path);
        let mut app = Self {
            library,
            hashes,
            lang: settings.language(),
            form: Form::new(&settings),
            settings,
            settings_path,
            pick_folder,
            screen: Screen::Home,
            sessions: Vec::new(),
            deleting: None,
            work: None,
            unfinished: None,
            working: Working::Nothing,
            pause: None,
            list: copy::ListState::default(),
            notice: None,
            view_changed_at: None,
        };
        match app.settings.open_session.clone() {
            Some(id) => app.open(id),
            None => app.go_home(),
        }
        Ok(app)
    }

    pub fn workspace(&mut self) -> Option<&mut Workspace> {
        self.work.as_deref_mut()
    }

    pub fn is_busy(&self) -> bool {
        !matches!(self.working, Working::Nothing)
    }

    // ---- One frame ----

    pub fn show(&mut self, ui: &mut Ui) {
        self.poll(ui.ctx());
        if let Some(work) = &mut self.work {
            work.watch_disks();
            ui.ctx().request_repaint_after(disks::EVERY);
        }
        let mut cmd = None;
        let p = Palette::of(ui);
        let frame = Frame::new()
            .fill(p.back)
            .inner_margin(Margin::symmetric(16, 8));
        Panel::top("top")
            .frame(frame)
            .show(ui, |ui| self.top_bar(ui, &mut cmd));
        let frame = Frame::new().fill(p.back).inner_margin(Margin {
            left: 16,
            right: 16,
            top: 4,
            bottom: 12,
        });
        CentralPanel::default().frame(frame).show(ui, |ui| {
            self.show_notice(ui);
            let shown = self.show_screen(ui);
            cmd = cmd.take().or(shown);
        });
        self.delete_dialog(ui, &mut cmd);
        if let Some(cmd) = cmd {
            self.run(cmd);
            ui.ctx().request_repaint();
        }
        self.save_view_later(ui.ctx());
    }

    fn top_bar(&self, ui: &mut Ui, cmd: &mut Option<Cmd>) {
        let lang = self.lang;
        ui.horizontal(|ui| {
            if self.screen != Screen::Home {
                let home = ui.add_enabled_ui(!self.is_busy(), |ui| {
                    quiet(ui, &format!("‹ {}", lang.t(Text::Sessions)))
                });
                if home.inner.clicked() {
                    *cmd = Some(Cmd::Home);
                }
                ui.add_space(theme::GAP);
                self.steps(ui);
            } else {
                ui.label(bold("Dir Sync"));
            }
            crate::widgets::from_right(ui, |ui| {
                let current = lang.pick("Русский", "English");
                ui.menu_button(current, |ui| {
                    let choices = [
                        (None, lang.t(Text::SystemLanguage)),
                        (Some(Lang::Ru), "Русский"),
                        (Some(Lang::En), "English"),
                    ];
                    for (choice, name) in choices {
                        let on = self.settings.lang == choice;
                        if ui.selectable_label(on, name).clicked() {
                            *cmd = Some(Cmd::Language(choice));
                            ui.close();
                        }
                    }
                });
            });
        });
    }

    fn steps(&self, ui: &mut Ui) {
        let p = Palette::of(ui);
        let steps = [
            (Screen::Setup, Text::StepFolders),
            (Screen::Compare, Text::StepCompare),
            (Screen::Choose, Text::StepChoose),
            (Screen::Review, Text::StepReview),
            (Screen::Copy, Text::StepCopy),
        ];
        let now = steps
            .iter()
            .position(|(s, _)| *s == self.screen)
            .unwrap_or(0);
        ui.spacing_mut().item_spacing.x = 6.0;
        for (i, (_, text)) in steps.iter().enumerate() {
            if i > 0 {
                small(ui, "›");
            }
            let text = self.lang.t(*text);
            ui.label(match i.cmp(&now) {
                Ordering::Less => egui::RichText::new(text).color(p.dim),
                Ordering::Equal => bold(text),
                Ordering::Greater => egui::RichText::new(text).color(p.faint),
            });
        }
    }

    fn show_notice(&mut self, ui: &mut Ui) {
        let Some(text) = self.notice.clone() else {
            return;
        };
        let lang = self.lang;
        note(ui, Palette::of(ui).red, |ui| {
            ui.label(text);
            crate::widgets::from_right(ui, |ui| {
                if quiet(ui, lang.t(Text::Close)).clicked() {
                    self.notice = None;
                }
            });
        });
        ui.add_space(4.0);
    }

    fn show_screen(&mut self, ui: &mut Ui) -> Option<Cmd> {
        let lang = self.lang;
        match (self.screen, self.work.as_deref_mut()) {
            (Screen::Home, _) => home::show(ui, lang, &self.sessions),
            (Screen::Setup, _) => setup::show(ui, lang, &mut self.form),
            (Screen::Choose, Some(work)) => match choose::show(ui, lang, work) {
                Ok(cmd) => cmd,
                Err(err) => {
                    self.notice = Some(err.to_string());
                    None
                }
            },
            (Screen::Review, Some(work)) => review::show(ui, lang, work, &mut self.list),
            (Screen::Copy, Some(work)) => {
                let running = match &self.working {
                    Working::Copy(task) => Some(&**task),
                    _ => None,
                };
                copy::show(ui, lang, work, running, self.pause.as_ref(), &mut self.list)
            }
            _ => {
                let phase = match &self.working {
                    Working::Compare(task) => compare::Phase::Comparing(task.progress.snapshot()),
                    Working::Open(_) => compare::Phase::Opening,
                    _ => compare::Phase::Interrupted,
                };
                compare::show(ui, lang, &phase)
            }
        }
    }

    fn delete_dialog(&self, ui: &mut Ui, cmd: &mut Option<Cmd>) {
        let Some(id) = &self.deleting else { return };
        let lang = self.lang;
        let modal = egui::Modal::new(egui::Id::unique("delete")).show(ui.ctx(), |ui| {
            ui.set_width(360.0);
            ui.heading(lang.t(Text::DeleteQuestion));
            crate::widgets::dim(ui, lang.t(Text::DeleteHint));
            ui.add_space(theme::GAP);
            crate::widgets::from_right(ui, |ui| {
                if crate::widgets::primary(ui, lang.t(Text::Delete), true).clicked() {
                    *cmd = Some(Cmd::Delete(id.clone()));
                }
                if ui.button(lang.t(Text::Cancel)).clicked() {
                    *cmd = Some(Cmd::CancelDelete);
                }
            });
        });
        if modal.should_close() && cmd.is_none() {
            *cmd = Some(Cmd::CancelDelete);
        }
    }

    // ---- Background work ----

    /// Collects results of background work.
    fn poll(&mut self, ctx: &egui::Context) {
        match &mut self.working {
            Working::Nothing => return,
            Working::Compare(task) if task.is_over() => {
                let result = task.take();
                self.working = Working::Nothing;
                if let Some(result) = result {
                    self.compared(result);
                }
            }
            Working::Open(task) if task.is_over() => {
                let result = task.take();
                self.working = Working::Nothing;
                if let Some(result) = result {
                    self.opened(result);
                }
            }
            Working::Copy(task) => {
                task.rate.add(Instant::now(), &task.snapshot());
                // The result first: updates sent before the end must not be lost.
                let result = task.result();
                let updates = task.updates();
                if let Some(work) = &mut self.work {
                    work.apply_updates(updates);
                }
                if let Some(result) = result {
                    self.copied(result);
                }
            }
            _ => {}
        }
        ctx.request_repaint_after(Duration::from_millis(80));
    }

    fn compared(&mut self, result: Result<Workspace, Unfinished>) {
        match result {
            Ok(work) => {
                self.unfinished = None;
                self.enter(Box::new(work));
            }
            Err(Unfinished::Compare(CompareError::Stopped)) => {}
            Err(Unfinished::Compare(CompareError::Root(side, err))) => {
                let problem = self.lang.pair_problem(PairProblem::Unavailable(side));
                self.notice = Some(format!("{problem} {err}"));
            }
            Err(Unfinished::Store(err)) => self.notice = Some(err.to_string()),
        }
    }

    fn opened(&mut self, result: Result<Opened, StoreError>) {
        match result {
            Ok(Opened::Ready(work)) => self.enter(work),
            Ok(Opened::Unfinished(session)) => {
                self.unfinished = Some(*session);
                self.screen = Screen::Compare;
            }
            Err(err) => {
                self.go_home();
                self.notice = Some(err.to_string());
            }
        }
    }

    fn enter(&mut self, work: Box<Workspace>) {
        self.screen = match work.session.info.state {
            State::Comparing | State::Choosing => Screen::Choose,
            State::Running | State::Paused | State::Finished => Screen::Copy,
        };
        self.remember_session(Some(work.session.info.id.clone()));
        self.pause = None;
        self.list = copy::ListState::default();
        self.work = Some(work);
    }

    fn copied(&mut self, result: Result<(), Stop>) {
        self.working = Working::Nothing;
        let recheck = result.as_ref().is_err_and(|stop| stop.recheck);
        let state = match result {
            Ok(()) => State::Finished,
            // The same as after a crash, also if the program closes now.
            Err(_) if recheck => State::Running,
            Err(_) => State::Paused,
        };
        self.pause = result.err().map(|stop| stop.why);
        let saved = self.work.as_mut().map_or(Ok(()), |work| {
            work.after_crash = recheck;
            work.set_state(state)
        });
        self.report(saved);
    }

    fn report<T>(&mut self, result: Result<T, StoreError>) -> Option<T> {
        result
            .map_err(|err| self.notice = Some(err.to_string()))
            .ok()
    }

    // ---- Commands ----

    pub fn run(&mut self, cmd: Cmd) {
        self.notice = None;
        match cmd {
            Cmd::Home => self.go_home(),
            Cmd::NewSession => {
                self.form = Form::new(&self.settings);
                self.screen = Screen::Setup;
            }
            Cmd::Open(id) => self.open(id),
            Cmd::Repeat(id) => {
                let form = self.form_from(&id);
                if let Some(form) = self.report(form) {
                    self.form = form;
                    self.screen = Screen::Setup;
                    self.start_compare();
                }
            }
            Cmd::AskDelete(id) => self.deleting = Some(id),
            Cmd::CancelDelete => self.deleting = None,
            Cmd::Delete(id) => self.delete(&id),
            Cmd::Browse(side) => {
                let field = &mut self.form.paths[side.index()];
                let start = Some(Path::new(field.as_str())).filter(|p| p.is_dir());
                if let Some(path) = (self.pick_folder)(start) {
                    *field = path.display().to_string();
                    self.form.problem = None;
                }
            }
            Cmd::StartCompare => self.start_compare(),
            Cmd::StopCompare => {
                if let Working::Compare(task) = &self.working {
                    task.progress.stop();
                }
            }
            Cmd::CompareAgain => {
                let id = self.unfinished.take().map(|s| s.info.id.clone());
                let session = id.map(|id| self.library.load(&id));
                if let Some(session) = session.and_then(|s| self.report(s)) {
                    self.compare(session);
                }
            }
            Cmd::Choose => self.screen = Screen::Choose,
            Cmd::Review => {
                if let Some(work) = &mut self.work {
                    work.prepare_jobs();
                    self.list = copy::ListState::default();
                    self.screen = Screen::Review;
                }
            }
            Cmd::StartCopy => {
                if let Some(work) = &mut self.work {
                    work.retry_skipped();
                    let info = &work.session.info;
                    self.settings.backup = info.backup;
                    self.settings.verify = info.verify;
                    self.save_settings();
                    self.start_copy();
                }
            }
            Cmd::PauseCopy => {
                if let Working::Copy(task) = &mut self.working {
                    task.stop();
                }
            }
            Cmd::ContinueCopy => self.start_copy(),
            Cmd::ContinueEmptied => self.start_copy_after(Start::Emptied),
            Cmd::RetrySkipped => {
                if let Some(work) = &mut self.work {
                    work.retry_skipped();
                    self.start_copy();
                }
            }
            Cmd::Relink(side) => self.relink(side),
            Cmd::Language(lang) => {
                self.settings.lang = lang;
                self.lang = self.settings.language();
                self.save_settings();
            }
        }
    }

    fn save_settings(&mut self) {
        if let Err(err) = self.settings.save(&self.settings_path) {
            self.notice = Some(err.to_string());
        }
    }

    fn remember_session(&mut self, id: Option<String>) {
        if self.settings.open_session != id {
            self.settings.open_session = id;
            self.save_settings();
        }
    }

    fn go_home(&mut self) {
        self.save_view();
        self.work = None;
        self.unfinished = None;
        self.deleting = None;
        self.remember_session(None);
        self.sessions = self.library.list();
        self.screen = Screen::Home;
    }

    fn open(&mut self, id: String) {
        self.screen = Screen::Compare;
        let library = self.library.clone();
        self.working = Working::Open(Task::spawn(move |_| {
            let session = library.load(&id)?;
            Ok(match session.load_tree()? {
                Some(tree) => Opened::Ready(Box::new(Workspace::open(session, tree)?)),
                None => Opened::Unfinished(Box::new(session)),
            })
        }));
    }

    /// Settings of an old session, together with its ticks.
    fn form_from(&self, id: &str) -> Result<Form, StoreError> {
        let session = self.library.load(id)?;
        let info = session.info.clone();
        let inherit = match session.load_tree()? {
            Some(tree) => Workspace::open(session, tree)?.choices(),
            None => info.inherit,
        };
        Ok(Form {
            paths: [info.left, info.right],
            mode: info.mode,
            excludes: info.excludes.join("\n"),
            inherit,
            problem: None,
        })
    }

    fn delete(&mut self, id: &str) {
        self.deleting = None;
        self.delete_parts(id);
        if let Err(err) = self.library.delete(id) {
            self.notice = Some(err.to_string());
        }
        self.sessions = self.library.list();
    }

    /// Half-copied files belong to the session, so they go away with it.
    fn delete_parts(&self, id: &str) {
        let load = || -> Result<Option<Workspace>, StoreError> {
            let session = self.library.load(id)?;
            let tree = session.load_tree()?;
            tree.map(|tree| Workspace::open(session, tree)).transpose()
        };
        if let Ok(Some(work)) = load() {
            work.remove_parts(work.jobs.iter().filter(|j| j.is_pending()).collect());
        }
    }

    fn start_compare(&mut self) {
        let [left, right] = self.form.paths.clone().map(|p| p.trim().to_owned());
        if let Err(problem) = check_pair(Path::new(&left), Path::new(&right)) {
            self.form.problem = Some(problem);
            return;
        }
        self.settings.mode = self.form.mode;
        self.settings.excludes = self.form.exclude_list();
        self.save_settings();
        let session = self.library.create(NewSession {
            left,
            right,
            mode: self.form.mode,
            excludes: self.form.exclude_list(),
            inherit: std::mem::take(&mut self.form.inherit),
        });
        if let Some(mut session) = self.report(session) {
            session.info.backup = self.settings.backup;
            session.info.verify = self.settings.verify;
            self.compare(session);
        }
    }

    fn compare(&mut self, session: Session) {
        self.remember_session(Some(session.info.id.clone()));
        self.screen = Screen::Compare;
        // Kept in case the comparison is stopped. The task has its own connection.
        self.unfinished = self.library.load(&session.info.id).ok();
        let hashes = self.hashes.clone();
        self.working = Working::Compare(Task::spawn(move |progress| {
            Workspace::compare(session, hashes.as_ref(), progress)
        }));
    }

    fn start_copy(&mut self) {
        let crashed = self.work.as_ref().is_some_and(|work| work.after_crash);
        self.start_copy_after(if crashed {
            Start::AfterCrash
        } else {
            Start::Normal
        });
    }

    fn start_copy_after(&mut self, start: Start) {
        let Some(work) = &mut self.work else { return };
        let started = work.set_state(State::Running).and_then(|()| {
            CopyTask::start(
                &self.library,
                &work.session.info,
                work.tree.clone(),
                self.hashes.clone(),
                work.jobs.clone(),
                start,
                run_name(),
            )
        });
        self.pause = None;
        self.list.follow = true;
        self.screen = Screen::Copy;
        if started.is_ok() {
            work.after_crash = false;
        }
        if let Some(task) = self.report(started) {
            self.working = Working::Copy(Box::new(task));
        }
    }

    fn relink(&mut self, side: Side) {
        let Some(path) = (self.pick_folder)(None) else {
            return;
        };
        let Some(work) = &mut self.work else { return };
        let other = work.root(side.other()).to_path_buf();
        let pair = match side {
            Side::Left => check_pair(&path, &other),
            Side::Right => check_pair(&other, &path),
        };
        // The other folder may be missing too; it gets its own turn.
        if let Err(problem) = pair
            && problem != PairProblem::Unavailable(side.other())
        {
            self.notice = Some(self.lang.pair_problem(problem).to_owned());
            return;
        }
        let saved = work.set_root(side, path.display().to_string());
        self.pause = None;
        self.report(saved);
    }

    // ---- Saving ----

    fn save_view(&mut self) {
        let saved = self.work.as_mut().map_or(Ok(()), |work| work.save_view());
        self.view_changed_at = None;
        self.report(saved);
    }

    /// Scrolling changes the view on every frame, so it is saved with a delay.
    fn save_view_later(&mut self, ctx: &egui::Context) {
        const DELAY: Duration = Duration::from_millis(700);
        if !self.work.as_ref().is_some_and(|work| work.needs_saving()) {
            return;
        }
        let since = *self.view_changed_at.get_or_insert_with(Instant::now);
        if since.elapsed() >= DELAY {
            self.save_view();
        } else {
            ctx.request_repaint_after(DELAY);
        }
    }

    /// Stops the work in an orderly way before the window closes.
    pub fn close(&mut self) {
        self.save_view();
        if let Working::Copy(task) = &mut self.working {
            let result = task.finish_now();
            let updates = task.updates();
            if let Some(work) = &mut self.work {
                work.apply_updates(updates);
            }
            if let Some(result) = result {
                self.copied(result);
            }
        }
        self.working = Working::Nothing;
    }

    /// Totals of the current jobs, for the screens and tests.
    pub fn tally(&self) -> Tally {
        self.work
            .as_ref()
            .map(|w| Tally::of(&w.jobs))
            .unwrap_or_default()
    }

    pub fn progress(&self) -> Option<Snapshot> {
        match &self.working {
            Working::Copy(task) => Some(task.snapshot()),
            Working::Compare(task) => Some(task.progress.snapshot()),
            _ => None,
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.show(ui);
    }

    fn on_exit(&mut self) {
        self.close();
    }
}

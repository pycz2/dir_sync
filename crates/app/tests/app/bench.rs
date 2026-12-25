//! A window without a screen, two folders and a place for the program's data.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use dir_sync::app::{App, Cmd, Screen};
use dir_sync::i18n::Lang;
use dir_sync::settings::Settings;
use dir_sync::theme;
use dir_sync::workspace::Workspace;
use dir_sync_core::model::Side;
use dir_sync_core::store::{Library, Session};
use eframe::egui::{
    Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, Rect, Role, TouchPhase, Vec2,
};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use tempfile::TempDir;

pub struct Bench {
    pub window: Harness<'static, App>,
    /// Answers for the folder dialog.
    pub picks: Rc<RefCell<VecDeque<PathBuf>>>,
    pub dir: TempDir,
}

fn start(data: &Path, picks: &Rc<RefCell<VecDeque<PathBuf>>>) -> Harness<'static, App> {
    let picks = picks.clone();
    let pick = move |_: Option<&Path>| picks.borrow_mut().pop_front();
    let app = App::new(data, Box::new(pick)).unwrap();
    let mut window = Harness::builder()
        .with_size([1240.0, 800.0])
        .with_context_setup(theme::install)
        .build_ui_state(|ui, app: &mut App| app.show(ui), app);
    window.run_steps(2);
    window
}

impl Bench {
    pub fn new() -> Self {
        Self::with_settings(Settings::default())
    }

    pub fn with_settings(settings: Settings) -> Self {
        Self::prepared(settings, |_| ())
    }

    /// `prepare` gets the data folder before the program starts.
    pub fn prepared(settings: Settings, prepare: impl FnOnce(&Path)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for name in ["left", "right", "data"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        let settings = Settings {
            lang: settings.lang.or(Some(Lang::En)),
            ..settings
        };
        let data = dir.path().join("data");
        settings.save(&data.join("settings.json")).unwrap();
        prepare(&data);
        let picks = Rc::default();
        Self {
            window: start(&data, &picks),
            picks,
            dir,
        }
    }

    /// Closes the window the normal way and starts the program again.
    pub fn restart(&mut self) {
        self.window.state_mut().close();
        self.window = start(&self.path("data"), &self.picks);
        self.settle();
    }

    // ---- Files ----

    pub fn path(&self, path: &str) -> PathBuf {
        self.dir.path().join(path)
    }

    pub fn write(&self, path: &str, content: &str) {
        let path = self.path(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    /// Makes a file a day older.
    pub fn age(&self, path: &str) {
        let file = fs::File::options().write(true).open(self.path(path));
        let yesterday = SystemTime::now() - Duration::from_secs(86_400);
        file.unwrap().set_modified(yesterday).unwrap();
    }

    pub fn read(&self, path: &str) -> String {
        fs::read_to_string(self.path(path)).unwrap_or_else(|err| panic!("{path}: {err}"))
    }

    pub fn exists(&self, path: &str) -> bool {
        self.path(path).exists()
    }

    pub fn library(&self) -> Library {
        Library::open(self.path("data/sessions")).unwrap()
    }

    /// The only session, opened next to the program.
    pub fn session(&self) -> Session {
        let list = self.library().list();
        assert_eq!(list.len(), 1);
        self.library().load(list[0].id()).unwrap()
    }

    // ---- The window ----

    pub fn step(&mut self) {
        self.window.run_steps(3);
    }

    pub fn sees(&self, text: &str) -> bool {
        self.texts().iter().any(|t| t.contains(text))
    }

    #[track_caller]
    pub fn expect(&self, text: &str) {
        assert!(self.sees(text), "no “{text}” among {:#?}", self.texts());
    }

    /// Everything a screen reader would read, with plain spaces.
    fn texts(&self) -> Vec<String> {
        let mut nodes = vec![self.window.root()];
        let mut texts = Vec::new();
        while let Some(node) = nodes.pop() {
            let inner = node.accesskit_node();
            let text = inner.label().or_else(|| inner.value());
            texts.extend(text.map(|t| t.replace('\u{a0}', " ")));
            nodes.extend(node.children());
        }
        texts
    }

    #[track_caller]
    pub fn click(&mut self, label: &str) {
        self.expect(label);
        let found = self.window.query_all_by_label(label).next();
        found
            .unwrap_or_else(|| panic!("“{label}” is only a part of a label"))
            .click();
        self.step();
    }

    #[track_caller]
    pub fn click_nth(&mut self, label: &str, n: usize) {
        self.window
            .query_all_by_label(label)
            .nth(n)
            .unwrap()
            .click();
        self.step();
    }

    #[track_caller]
    pub fn rect(&self, label: &str) -> Rect {
        self.window
            .query_all_by_label(label)
            .next()
            .unwrap_or_else(|| panic!("no “{label}”"))
            .rect()
    }

    /// Rests the pointer until the explanation appears.
    pub fn hover(&mut self, label: &str) {
        let center = self.rect(label).center();
        self.window.hover_at(center);
        self.window.run_steps(12);
    }

    pub fn wheel(&mut self, label: &str, lines: f32) {
        let center = self.rect(label).center();
        self.window.hover_at(center);
        self.window.step();
        self.window.event(Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: Vec2::new(0.0, lines),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        });
        self.window.run_steps(30);
    }

    pub fn key(&mut self, key: Key) {
        self.window.key_press(key);
        self.step();
    }

    pub fn command(&mut self, modifiers: Modifiers, key: Key) {
        self.window
            .key_press_modifiers(Modifiers::COMMAND | modifiers, key);
        self.step();
    }

    #[track_caller]
    pub fn enabled(&self, label: &str) -> bool {
        let found = self
            .window
            .query_all_by_role_and_label(Role::Button, label)
            .next();
        !found
            .unwrap_or_else(|| panic!("no “{label}”"))
            .accesskit_node()
            .is_disabled()
    }

    // ---- The program ----

    pub fn run(&mut self, cmd: Cmd) {
        self.window.state_mut().run(cmd);
        self.step();
    }

    pub fn screen(&self) -> Screen {
        self.window.state().screen
    }

    /// Waits for the work in the background.
    #[track_caller]
    pub fn settle(&mut self) {
        for _ in 0..6000 {
            self.window.step();
            if !self.window.state().is_busy() {
                self.step();
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("the work does not end");
    }

    /// Goes from the list of sessions to the trees.
    #[track_caller]
    pub fn compare(&mut self) {
        for side in ["left", "right"] {
            let path = self.path(side);
            self.picks.borrow_mut().push_back(path);
        }
        self.click("New comparison");
        self.click_nth("Browse…", 0);
        self.click_nth("Browse…", 1);
        self.click("Compare");
        self.settle();
        assert_eq!(self.screen(), Screen::Choose);
    }

    pub fn work(&mut self) -> &mut Workspace {
        self.window
            .state_mut()
            .workspace()
            .expect("an open session")
    }

    #[track_caller]
    pub fn tick(&mut self, side: Side, path: &str) {
        let work = self.work();
        let id = work.tree.find(path).unwrap_or_else(|| panic!("no {path}"));
        work.toggle(side, id).unwrap();
        self.step();
    }

    /// Reviews the plan, copies and waits for the end.
    #[track_caller]
    pub fn copy(&mut self) {
        self.click("Review the plan");
        self.click("Start copying");
        self.settle();
        assert_eq!(self.screen(), Screen::Copy);
    }
}

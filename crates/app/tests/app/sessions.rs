//! The list of sessions.

use std::fs;

use dir_sync::app::{App, Cmd, Screen};
use dir_sync::settings::Settings;
use dir_sync_core::model::Side;
use eframe::egui::Key;

use crate::bench::Bench;

#[test]
fn repeating_keeps_the_ticks() {
    let mut b = Bench::new();
    b.write("left/a", "1");
    b.write("left/b", "22");
    b.write("left/c", "333");
    b.compare();
    b.tick(Side::Left, "a");
    b.tick(Side::Left, "b");
    let first = b.session().info.id;
    b.click("‹ Sessions");
    b.expect("choosing files");
    b.write("right/a", "1");
    b.write("left/d", "4444");
    b.click("Repeat");
    b.settle();
    // `a` is equal by now, `d` is new.
    b.expect("To the right: 1 file, 2 B");
    b.click("Undo");
    b.expect("Tick the files you want to copy.");
    b.click("‹ Sessions");
    assert_eq!(b.library().list().len(), 2);
    // The old record is as it was.
    b.run(Cmd::Open(first));
    b.settle();
    b.expect("To the right: 2 files, 3 B");
    assert!(b.work().tree.find("d").is_none());
}

#[test]
fn repeating_an_unfinished_comparison() {
    let mut b = Bench::new();
    b.write("left/a", "1");
    b.compare();
    b.tick(Side::Left, "a");
    b.click("‹ Sessions");
    let first = b.session().info.id;
    b.window.state_mut().run(Cmd::Repeat(first));
    b.window.state_mut().run(Cmd::StopCompare);
    b.settle();
    b.window.state_mut().close();
    let second = b.library().list()[0].id().to_owned();
    b.run(Cmd::Repeat(second));
    b.settle();
    b.expect("To the right: 1 file, 1 B");
}

#[test]
fn deleting_asks_first_and_spares_the_files() {
    let mut b = Bench::new();
    b.write("left/a", "1");
    b.compare();
    b.tick(Side::Left, "a");
    b.click("Review the plan");
    let work = b.work();
    let part = format!(
        "right/.dirsync-{}-{}.part",
        work.session.info.id, work.jobs[0].node
    );
    let jobs = work.jobs.clone();
    b.session().save_jobs(&jobs).unwrap();
    b.write(&part, "half");
    b.click("‹ Sessions");
    let left = b.path("left").display().to_string();
    b.expect(&left);
    b.click("Delete");
    b.expect("Your files stay where they are.");
    b.click("Cancel");
    assert!(!b.sees("Your files stay where they are."));
    b.click("Delete");
    b.key(Key::Escape);
    assert!(!b.sees("Your files stay where they are."));
    b.click("Delete");
    b.click_nth("Delete", 1);
    b.expect("Your comparisons will appear here.");
    assert!(!b.exists(&part), "half-copied files go away");
    assert_eq!(b.read("left/a"), "1");
    fs::create_dir(b.path("data/sessions/folder.sqlite")).unwrap();
    b.run(Cmd::Delete("folder".into()));
    b.expect("Close");
}

#[test]
fn a_click_on_the_paths_opens_the_session() {
    let mut b = Bench::new();
    b.write("left/a", "1");
    b.compare();
    b.click("‹ Sessions");
    let paths = ["left", "right"].map(|p| b.path(p).display().to_string());
    b.hover(&paths.join(" | "));
    b.click(&paths.join(" | "));
    b.settle();
    assert_eq!(b.screen(), Screen::Choose);
}

#[test]
fn damaged_files_do_not_stop_the_program() {
    let mut b = Bench::new();
    b.compare();
    b.click("‹ Sessions");
    let id = b.session().info.id;
    for extra in ["-wal", "-shm"] {
        let _ = fs::remove_file(b.path(&format!("data/sessions/{id}.sqlite{extra}")));
    }
    b.write(&format!("data/sessions/{id}.sqlite"), "nonsense");
    let settings = Settings {
        open_session: Some(id.clone()),
        lang: Some(dir_sync::i18n::Lang::En),
        ..Settings::default()
    };
    settings.save(&b.path("data/settings.json")).unwrap();
    b.restart();
    assert_eq!(b.screen(), Screen::Home);
    b.expect("The session file is damaged");
    b.expect("Close");
    assert!(!b.sees("Repeat"));
    b.run(Cmd::Repeat(id));
    b.expect("Close");
    b.click("Delete");
    b.click_nth("Delete", 1);
    b.expect("Your comparisons will appear here.");
}

#[test]
fn problems_with_the_data_folder() {
    // Hashes cannot be kept, but comparing still works.
    let mut b = Bench::prepared(Settings::default(), |data| {
        fs::create_dir(data.join("hashes.sqlite")).unwrap();
    });
    b.write("left/a", "1");
    b.write("right/b", "1");
    b.compare();
    b.expect("Other name 1");
    // Settings cannot be written.
    fs::create_dir(b.path("data/settings.new")).unwrap();
    b.run(Cmd::Language(None));
    assert!(b.sees("Close") || b.sees("Закрыть"));
    // The folder itself cannot be made.
    let pick = Box::new(|_: Option<&std::path::Path>| None);
    b.write("file", "");
    assert!(App::new(&b.path("file"), pick).is_err());
}

//! Carrying out the plan.

use std::fs;

use dir_sync::app::{Cmd, Screen};
use dir_sync_core::jobs::JobState;
use dir_sync_core::model::Side;
use dir_sync_core::store::State;

use crate::bench::Bench;

#[test]
fn both_directions_at_once() {
    let mut b = Bench::new();
    b.write("left/photos/1.jpg", "first");
    b.write("left/notes.txt", "new and longer");
    b.write("right/notes.txt", "old");
    b.write("right/music/song.mp3", "la la la");
    b.write("left/ice.jpg", "the same picture");
    b.write("right/IMG_1.jpg", "the same picture");
    fs::create_dir(b.path("left/empty")).unwrap();
    b.compare();
    for (side, path) in [
        (Side::Left, "photos"),
        (Side::Left, "notes.txt"),
        (Side::Left, "ice.jpg"),
        (Side::Left, "empty"),
        (Side::Right, "music"),
    ] {
        b.tick(side, path);
    }
    b.click("Review the plan");
    b.expect("IMG_1.jpg → ice.jpg: waiting");
    b.expect("2 files, 19 B, 1 rename");
    b.expect("Free: ");
    b.click("Back");
    assert_eq!(b.screen(), Screen::Choose);
    b.click("Review the plan");
    b.click("Check the hash of every copy");
    b.click("Start copying");
    b.settle();
    b.expect("Finished");
    b.expect("5 of 5");
    b.expect("notes.txt: done");

    assert_eq!(b.read("right/photos/1.jpg"), "first");
    assert_eq!(b.read("right/notes.txt"), "new and longer");
    assert_eq!(b.read("left/music/song.mp3"), "la la la");
    assert_eq!(b.read("right/ice.jpg"), "the same picture");
    assert!(!b.exists("right/IMG_1.jpg"));
    assert!(b.exists("right/empty"));
    assert!(b.exists("left/ice.jpg"), "nothing is deleted");
    let runs: Vec<_> = fs::read_dir(b.path("right/.dir_sync_old"))
        .unwrap()
        .collect();
    assert_eq!(runs.len(), 1);
    let old = runs[0].as_ref().unwrap().path().join("notes.txt");
    assert_eq!(fs::read_to_string(old).unwrap(), "old");

    let session = b.session();
    assert_eq!(session.info.state, State::Finished);
    assert_eq!(session.info.tally.done, 5);
    assert_eq!(b.window.state().tally().done, 5);

    // Finished files are locked and take no more ticks.
    b.click("Change the plan");
    b.click("Same 5");
    b.expect("Left: photos");
    assert!(!b.sees("Tick Left: photos"));
    b.hover("Left: photos");
    b.click("‹ Sessions");
    b.expect("finished  ·  5 of 5");
}

#[test]
fn replaced_files_are_not_kept_if_so_wished() {
    let mut b = Bench::new();
    b.write("left/a", "longer");
    b.write("right/a", "old");
    b.compare();
    b.tick(Side::Left, "a");
    b.click("Review the plan");
    b.click("Keep replaced files");
    b.click("Start copying");
    b.settle();
    assert_eq!(b.read("right/a"), "longer");
    assert!(!b.exists("right/.dir_sync_old"));
    // The next session starts with the same choice.
    b.click("Compare again");
    b.settle();
    assert!(!b.work().session.info.backup);
}

/// Many files, so that there is time to press a button.
fn many() -> Bench {
    let mut b = Bench::new();
    for i in 0..1500 {
        b.write(&format!("left/{i:04}.txt"), &format!("file {i}"));
    }
    b.compare();
    b.click("Missing to the right");
    b.click("Review the plan");
    b
}

fn count(b: &Bench) -> usize {
    let names = fs::read_dir(b.path("right")).unwrap();
    names
        .filter(|e| {
            !e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with('.')
        })
        .count()
}

#[test]
fn pause_change_of_plan_and_continue() {
    let mut b = many();
    b.window.state_mut().run(Cmd::StartCopy);
    b.window.step();
    b.expect("Copying");
    assert!(b.window.state().progress().is_some());
    while b.work().current_job < 100 {
        b.window.step();
    }
    assert!(!b.sees("0000.txt: done"), "the list follows the work");
    b.wheel("Copying", 0.0);
    b.click("Pause");
    b.settle();
    b.expect("Paused");
    let before = count(&b);
    assert!(before < 1500, "{before} files are too few for this test");
    assert_eq!(b.session().info.state, State::Paused);
    b.click("Change the plan");
    b.tick(Side::Left, "1499.txt");
    b.click("Review the plan");
    b.click("Start copying");
    b.settle();
    b.expect("Finished");
    assert_eq!(count(&b), 1499);
    assert!(!b.exists("right/1499.txt"));
}

#[test]
fn closing_while_copying() {
    let mut b = many();
    b.window.state_mut().run(Cmd::StartCopy);
    b.restart();
    b.expect("Paused");
    assert_eq!(b.screen(), Screen::Copy);
    assert!(count(&b) < 1500);
    b.click("Continue");
    b.settle();
    b.expect("Finished");
    assert_eq!(count(&b), 1500);
}

#[test]
fn after_a_crash() {
    let mut b = Bench::new();
    b.write("left/a", "1");
    b.write("left/b", "2");
    b.write("right/stay", "3");
    b.compare();
    b.click("Missing to the right");
    b.click("Review the plan");
    b.window.state_mut().close();
    let mut session = b.session();
    let jobs = b.work().jobs.clone();
    session.save_jobs(&jobs).unwrap();
    session.info.state = State::Running;
    session.touch().unwrap();
    b.restart();
    const NOTE: &str = "The copying was cut off. The latest copies will be checked";
    b.expect(NOTE);
    // The disk is not there at the first try. The check still has to come.
    fs::rename(b.path("right"), b.path("away")).unwrap();
    b.run(Cmd::ContinueCopy);
    b.settle();
    b.expect("The right folder is gone.");
    assert_eq!(b.session().info.state, State::Running);
    fs::rename(b.path("away"), b.path("right")).unwrap();
    b.restart();
    b.expect(NOTE);
    b.click("Continue");
    b.settle();
    assert_eq!(b.read("right/a") + &b.read("right/b"), "12");
    assert!(!b.sees(NOTE));
}

#[test]
fn damaged_copies_are_repaired_after_a_crash() {
    let mut b = Bench::new();
    b.write("left/a", "important");
    b.write("left/b", "2");
    b.compare();
    b.click("Missing to the right");
    b.copy();
    b.window.state_mut().close();
    let mut session = b.session();
    session.info.state = State::Running;
    session.touch().unwrap();
    fs::remove_file(b.path("right/a")).unwrap();
    b.restart();
    b.expect("Paused");
    b.click("Continue");
    b.settle();
    b.expect("2 of 2");
    b.expect("Finished");
    assert_eq!(b.read("right/a"), "important");
}

#[test]
fn an_empty_folder_can_be_filled_again() {
    let mut b = Bench::new();
    b.write("left/a", "1");
    b.write("left/b", "2");
    b.write("left/c", "3");
    b.compare();
    b.tick(Side::Left, "a");
    b.tick(Side::Left, "b");
    b.copy();
    for name in ["a", "b"] {
        fs::remove_file(b.path(&format!("right/{name}"))).unwrap();
    }
    b.click("Change the plan");
    b.tick(Side::Left, "c");
    b.copy();
    b.expect("The right folder has none of the known files.");
    assert!(!b.exists("right/c"));
    b.click("The disk is connected, continue");
    b.settle();
    b.expect("Finished");
    let copied = ["a", "b", "c"].map(|name| b.read(&format!("right/{name}")));
    assert_eq!(copied, ["1", "2", "3"]);
}

#[test]
fn a_file_dropped_from_the_plan_stays_dropped_after_a_restart() {
    let mut b = Bench::new();
    for name in ["a", "b"] {
        b.write(&format!("left/{name}"), "new text");
        b.write(&format!("right/{name}"), "old");
    }
    b.compare();
    b.tick(Side::Left, "a");
    b.tick(Side::Left, "b");
    b.click("Review the plan");
    b.work().set_state(State::Paused).unwrap();
    b.restart();
    b.expect("Paused");
    b.click("Change the plan");
    b.tick(Side::Left, "b");
    b.restart();
    b.run(Cmd::ContinueCopy);
    b.settle();
    assert_eq!(b.read("right/a"), "new text");
    assert_eq!(b.read("right/b"), "old");
}

#[test]
fn skipped_files_get_another_try() {
    let mut b = Bench::new();
    b.write("left/a", "1");
    b.write("left/b", "2");
    b.compare();
    b.click("Missing to the right");
    fs::rename(b.path("left/b"), b.path("b")).unwrap();
    b.copy();
    b.expect("Skipped: 1");
    b.expect("b: the source is gone");
    b.click("Only skipped");
    assert!(!b.sees("a: done"));
    b.hover("b: the source is gone");
    fs::rename(b.path("b"), b.path("left/b")).unwrap();
    b.click("Try skipped files again");
    b.settle();
    b.expect("2 of 2");
    b.expect("a: done");
    assert_eq!(b.read("right/b"), "2");
}

#[test]
fn skipped_files_are_counted_in_the_list() {
    let mut b = Bench::new();
    b.write("left/a", "1");
    b.write("left/b", "stays");
    b.compare();
    b.tick(Side::Left, "a");
    fs::remove_file(b.path("left/a")).unwrap();
    b.copy();
    b.click("‹ Sessions");
    b.expect("0 of 1  ·  Skipped: 1");
}

#[test]
fn a_plan_of_empty_folders_can_be_paused() {
    let mut b = Bench::new();
    fs::create_dir(b.path("left/a")).unwrap();
    b.compare();
    b.click("Missing to the right");
    b.window.state_mut().run(Cmd::Review);
    b.window.state_mut().run(Cmd::StartCopy);
    b.window.state_mut().run(Cmd::PauseCopy);
    b.settle();
    if b.sees("Paused") {
        b.click("Continue");
        b.settle();
    }
    b.expect("1 of 1");
    assert!(b.exists("right/a"));
}

#[test]
fn a_file_dropped_from_the_plan_leaves_no_traces() {
    let mut b = Bench::new();
    b.write("left/a", "1");
    b.compare();
    b.tick(Side::Left, "a");
    b.click("Review the plan");
    let work = b.work();
    work.jobs[0].written = 1;
    let part = format!(
        ".dirsync-{}-{}.part",
        work.session.info.id, work.jobs[0].node
    );
    b.write(&format!("right/{part}"), "1");
    b.click("Back");
    b.tick(Side::Left, "a");
    b.tick(Side::Left, "a");
    b.click("Review the plan");
    assert!(b.exists(&format!("right/{part}")), "it can still be used");
    b.click("Back");
    b.tick(Side::Left, "a");
    b.run(Cmd::Review);
    b.expect("Tick the files you want to copy.");
    assert!(!b.enabled("Start copying"));
    assert!(!b.exists(&format!("right/{part}")));
}

#[test]
fn a_missing_disk() {
    let mut b = Bench::new();
    b.write("left/a", "1");
    b.write("right/z", "known");
    b.compare();
    b.click("Missing to the right");
    b.click("Review the plan");
    fs::rename(b.path("right"), b.path("moved")).unwrap();
    b.click("Start copying");
    b.settle();
    b.expect("The right folder is gone. Connect the disk and continue.");
    assert_eq!(b.work().jobs[0].state, JobState::Pending);
    b.restart();
    b.expect("The folder is not available.");
    assert!(!b.enabled("Continue"));
    b.click("Change the plan");
    b.expect("The folder is not available.");
    b.click("Review the plan");
    assert!(!b.enabled("Start copying"));
    b.click("Back");

    // Nothing picked, a wrong folder, then the right one.
    b.click("Pick a path");
    let (left, moved) = (b.path("left"), b.path("moved"));
    b.picks.borrow_mut().extend([left, moved]);
    b.click("Pick a path");
    b.expect("This is the same folder twice.");
    b.click("Pick a path");
    assert!(!b.sees("The folder is not available."));
    b.copy();
    b.expect("Finished");
    assert_eq!(b.read("moved/a"), "1");
    assert_eq!(
        b.session().info.right,
        b.path("moved").display().to_string()
    );
}

#[test]
fn both_disks_missing() {
    let mut b = Bench::new();
    b.write("left/a", "1");
    b.compare();
    b.window.state_mut().close();
    fs::rename(b.path("left"), b.path("l")).unwrap();
    fs::rename(b.path("right"), b.path("r")).unwrap();
    b.restart();
    let (l, r) = (b.path("l"), b.path("r"));
    b.picks.borrow_mut().extend([l, r]);
    b.click("Pick a path");
    b.expect("The folder is not available.");
    b.click("Pick a path");
    assert!(!b.sees("The folder is not available."));
}

#[cfg(unix)]
#[test]
fn too_little_space() {
    let mut b = Bench::new();
    b.write("left/huge", "");
    // The file only claims to be this large.
    let file = fs::File::options().write(true).open(b.path("left/huge"));
    file.unwrap().set_len(8 << 40).unwrap();
    b.compare();
    b.click("Missing to the right");
    b.click("Review the plan");
    b.expect("Not enough space");
}

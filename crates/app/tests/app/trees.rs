//! Choosing folders, comparing them and ticking files.

use dir_sync::app::{Cmd, Screen};
use dir_sync::i18n::Lang;
use dir_sync::settings::Settings;
use dir_sync_core::compare::Mode;
use dir_sync_core::model::{Class, Side};
use eframe::egui::{Key, Modifiers, Pos2, Role};
use egui_kittest::kittest::Queryable as _;

use crate::bench::Bench;

/// One file of every kind.
fn sample() -> Bench {
    let b = Bench::new();
    for side in ["left", "right"] {
        b.write(&format!("{side}/same/a.txt"), "same");
        b.write(&format!("{side}/same/b.txt"), "same too");
    }
    b.write("left/photos/1.jpg", "first");
    b.write("left/photos/2.jpg", "second one");
    b.write("right/music/song.mp3", "la la la");
    b.write("left/notes.txt", "new and longer");
    b.write("right/notes.txt", "old");
    b.age("right/notes.txt");
    b.write("left/deep/name.txt", "the same words");
    b.write("right/deep/other.txt", "the same words");
    b
}

#[test]
fn paths_can_be_typed_and_are_checked() {
    let mut b = Bench::new();
    b.expect("Your comparisons will appear here.");
    b.click("New comparison");
    assert!(!b.enabled("Compare"));
    let left = b.path("left").display().to_string();
    for title in ["Left folder", "Right folder"] {
        let field = b.window.get_by_role_and_label(Role::TextInput, title);
        field.focus();
        b.step();
        let field = b.window.get_by_role_and_label(Role::TextInput, title);
        field.type_text(&left);
        b.step();
    }
    b.click("Compare");
    b.expect("This is the same folder twice.");
    assert_eq!(b.screen(), Screen::Setup);
    // A cancelled dialog changes nothing.
    b.click_nth("Browse…", 1);
    b.expect("This is the same folder twice.");
    let field = b
        .window
        .get_by_role_and_label(Role::TextInput, "Right folder");
    field.focus();
    b.step();
    let field = b
        .window
        .get_by_role_and_label(Role::TextInput, "Right folder");
    field.type_text("/nowhere");
    b.step();
    assert!(!b.sees("This is the same folder twice."));
    b.click("Compare");
    b.expect("The right folder cannot be opened.");
}

#[test]
fn settings_of_the_comparison_are_remembered() {
    let mut b = Bench::with_settings(Settings {
        excludes: vec!["*.tmp".into()],
        ..Settings::default()
    });
    b.write("left/a.tmp", "");
    b.write("left/.DS_Store", "");
    b.picks
        .borrow_mut()
        .extend([b.dir.path().join("left"), b.dir.path().join("right")]);
    b.click("New comparison");
    b.click_nth("Browse…", 0);
    b.click_nth("Browse…", 1);
    b.click("Do not read");
    b.click("Compare");
    b.settle();
    assert!(b.work().tree.find("a.tmp").is_none());
    assert!(b.work().tree.find(".DS_Store").is_some());
    assert_eq!(b.session().info.mode, Mode::Quick);
    b.click("‹ Sessions");
    b.click("New comparison");
    b.click("Restore the original list");
    let list = b.window.get_by_role(Role::MultilineTextInput);
    assert!(list.value().unwrap().contains("Thumbs.db"));
}

#[test]
fn colors_and_counts() {
    let mut b = sample();
    b.compare();
    for label in [
        "Only left 2",
        "Only right 1",
        "Changed 1",
        "Cut off 0",
        "Other name 1",
        "Same 2",
    ] {
        b.expect(label);
    }
    b.expect("Tick the files you want to copy.");
    assert!(!b.enabled("Review the plan"));
    assert!(!b.sees("Left: same"), "equal files are hidden at first");
    b.click("Same 2");
    b.expect("Left: same");
    b.expect("Right: same");
    b.click("Only left 2");
    assert!(!b.sees("Left: photos"));
    b.click("Expand all");
    b.expect("Left: same/a.txt");
    b.expect("Right: music/song.mp3");
    b.click("Collapse all");
    assert!(!b.sees("same/a.txt"));
}

#[test]
fn ticks_follow_folders_and_filters() {
    let mut b = sample();
    b.compare();
    b.click("Left: photos");
    b.click("Tick Left: photos");
    b.expect("To the right: 2 files, 15 B");
    b.click("Tick Left: photos/1.jpg");
    b.expect("To the right: 1 file, 10 B");
    b.click("Tick Left: photos");
    b.expect("To the right: 2 files, 15 B");
    b.click("Tick Left: photos");
    b.expect("Tick the files you want to copy.");
    b.click("Tick Right: music");
    b.expect("To the left: 1 file, 8 B");
    b.click("Clear ticks");
    b.expect("Tick the files you want to copy.");

    b.click("Missing to the right");
    b.expect("To the right: 2 files, 15 B");
    b.click("Missing to the left");
    b.expect("To the left: 1 file, 8 B");
    b.click("Tick Left: deep");
    b.expect("To the right: 2 files, 15 B, 1 rename");
    b.click("Newer of the changed");
    let notes = b.work().tree.find("notes.txt").unwrap();
    assert_eq!(b.work().direction(notes), Some(Side::Left));
}

#[test]
fn undo_and_redo_survive_a_restart() {
    let mut b = sample();
    b.compare();
    assert!(!b.enabled("Undo") && !b.enabled("Redo"));
    b.click("Tick Left: photos");
    b.click("Tick Right: music");
    b.click("Undo");
    assert!(!b.sees("To the left:"));
    b.restart();
    b.expect("To the right: 2 files, 15 B");
    b.click("Redo");
    b.expect("To the left: 1 file, 8 B");
    b.command(Modifiers::NONE, Key::Z);
    assert!(!b.sees("To the left:"));
    b.command(Modifiers::NONE, Key::Z);
    b.expect("Tick the files you want to copy.");
    b.command(Modifiers::SHIFT, Key::Z);
    b.expect("To the right: 2 files, 15 B");
    b.command(Modifiers::NONE, Key::Y);
    b.expect("To the left: 1 file, 8 B");
    b.command(Modifiers::NONE, Key::Y);
    b.expect("To the left: 1 file, 8 B");
}

#[test]
fn the_keyboard_moves_and_ticks() {
    let mut b = sample();
    b.compare();
    let at = |b: &mut Bench| {
        let (side, id) = b.work().cursor.unwrap();
        (side, b.work().tree.display_path(id))
    };
    b.key(Key::Space);
    assert_eq!(b.work().cursor, None);
    b.key(Key::ArrowDown);
    assert_eq!(at(&mut b), (Side::Left, "deep".into()));
    b.key(Key::End);
    assert_eq!(at(&mut b).1, "notes.txt");
    b.key(Key::ArrowUp);
    assert_eq!(at(&mut b).1, "photos");
    b.key(Key::ArrowRight);
    b.expect("Left: photos/2.jpg");
    b.key(Key::ArrowDown);
    b.key(Key::Space);
    b.expect("To the right: 1 file, 5 B");
    b.key(Key::Home);
    b.key(Key::PageDown);
    b.key(Key::ArrowUp);
    b.key(Key::ArrowUp);
    b.key(Key::ArrowUp);
    assert_eq!(at(&mut b).1, "photos");
    b.key(Key::ArrowLeft);
    assert!(!b.sees("Left: photos/2.jpg"));
    b.key(Key::PageUp);
    assert_eq!(at(&mut b).1, "deep");
    b.click("Right: notes.txt");
    assert_eq!(at(&mut b), (Side::Right, "notes.txt".into()));
    b.key(Key::Space);
    b.expect("To the left: 1 file, 3 B");
}

#[test]
fn split_panels_have_their_own_filter_and_folders() {
    let mut b = sample();
    b.compare();
    b.click("Split panels");
    b.expect("Missing here 1");
    b.expect("Missing here 2");
    b.click("Only here 2");
    assert!(!b.sees("Left: photos"));
    b.expect("Right: photos");
    b.click("Right: music");
    b.expect("Right: music/song.mp3");
    assert!(!b.sees("Left: music/song.mp3"));
    b.work().set_scroll(Side::Right, 0.0);
    b.restart();
    assert!(b.work().is_split());
    assert!(!b.work().filter(Side::Left).has(Class::Here));
    assert!(b.work().filter(Side::Right).has(Class::Here));
    b.expect("Right: music/song.mp3");
    b.click("Link panels");
    b.expect("Only right 1");
    assert!(!b.sees("Right: photos"));
}

#[test]
fn long_lists_scroll() {
    let mut b = Bench::new();
    for i in 0..200 {
        b.write(&format!("left/{i:03}.txt"), "x");
    }
    b.compare();
    b.expect("Left: 000.txt");
    assert!(!b.sees("Left: 199.txt"));
    b.wheel("Left: 005.txt", -100.0);
    assert!(!b.sees("Left: 000.txt"));
    let scrolled = b.work().scroll(Side::Left);
    assert!(scrolled > 0.0);
    // The place is saved on its own after a while.
    std::thread::sleep(std::time::Duration::from_millis(750));
    b.step();
    assert!(!b.work().needs_saving());
    b.restart();
    assert_eq!(b.work().scroll(Side::Left), scrolled);
    b.key(Key::End);
    b.key(Key::End);
    b.expect("Left: 199.txt");
    b.key(Key::Home);
    b.expect("Left: 000.txt");

    let bar = b.rect("scroll");
    b.window.drag_at(Pos2::new(bar.center().x, bar.min.y + 5.0));
    b.window.step();
    b.window.hover_at(bar.center_bottom());
    b.window.run_steps(2);
    b.window.drop_at(bar.center_bottom());
    b.step();
    b.expect("Left: 199.txt");
}

#[test]
fn hovering_explains() {
    let mut b = sample();
    b.write("left/folder or file", "a file");
    b.write("right/folder or file/inside.txt", "a folder");
    b.compare();
    b.click("Expand all");
    b.hover("Left: deep/name.txt");
    b.expect("≈ deep/other.txt");
    b.hover("Left: folder or file");
    b.expect("a file on one side, a folder on the other");
    b.hover("Left: notes.txt");
    b.expect("Right: 3 B");
    b.click("Tick Left: notes.txt");
    b.hover("Undo");
    b.expect("Undo tick");
}

#[test]
fn folders_without_differences() {
    let mut b = Bench::new();
    b.write("left/a", "1");
    b.write("right/a", "1");
    b.compare();
    // The text is painted, so its absence from the list is what can be checked.
    assert!(b.work().is_identical());
    assert!(!b.sees("Left: a"));
    b.key(Key::ArrowDown);
    assert_eq!(b.work().cursor, None);
    b.click("Same 1");
    b.expect("Left: a");
    b.click("Same 1");
    b.write("left/b", "2");
    b.click("‹ Sessions");
    b.click("Repeat");
    b.settle();
    assert!(!b.work().is_identical());
    b.click("Only left 1");
    assert!(!b.sees("Left: b"));
}

#[cfg(unix)]
#[test]
fn unreadable_places_are_reported() {
    use std::fs::{Permissions, set_permissions};
    use std::os::unix::fs::PermissionsExt;
    let mut b = Bench::new();
    b.write("left/closed/a", "1");
    b.write("left/open", "1");
    let closed = b.path("left/closed");
    set_permissions(&closed, Permissions::from_mode(0o000)).unwrap();
    b.compare();
    b.expect("Could not be read: 1");
    b.hover("Could not be read: 1");
    b.expect("closed: ");
    set_permissions(&closed, Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn a_comparison_can_be_stopped_and_repeated() {
    let mut b = sample();
    b.picks
        .borrow_mut()
        .extend([b.dir.path().join("left"), b.dir.path().join("right")]);
    b.click("New comparison");
    b.click_nth("Browse…", 0);
    b.click_nth("Browse…", 1);
    b.window.state_mut().run(Cmd::StartCompare);
    b.window.state_mut().run(Cmd::StopCompare);
    b.settle();
    if b.screen() == Screen::Compare {
        b.expect("The comparison was interrupted.");
        b.restart();
        b.expect("The comparison was interrupted.");
        // The folder may be gone by then.
        std::fs::rename(b.path("right"), b.path("away")).unwrap();
        b.click("Compare again");
        b.settle();
        b.expect("The right folder cannot be opened.");
        b.click("Close");
        assert!(!b.sees("The right folder cannot be opened."));
        std::fs::rename(b.path("away"), b.path("right")).unwrap();
        b.click("Compare again");
        b.settle();
    }
    assert_eq!(b.screen(), Screen::Choose);
}

#[test]
fn stopping_while_large_files_are_read() {
    let mut b = Bench::new();
    for side in ["left", "right"] {
        b.write(&format!("{side}/large"), "");
        let path = b.path(&format!("{side}/large"));
        let file = std::fs::File::options().write(true).open(path);
        file.unwrap().set_len(2 << 30).unwrap();
    }
    b.age("right/large");
    b.picks
        .borrow_mut()
        .extend([b.dir.path().join("left"), b.dir.path().join("right")]);
    b.click("New comparison");
    b.click_nth("Browse…", 0);
    b.click_nth("Browse…", 1);
    b.click("Compare");
    b.click("Stop");
    b.settle();
    b.expect("The comparison was interrupted.");
    std::fs::remove_file(b.path("left/large")).unwrap();
    b.click("Compare again");
    b.settle();
    b.expect("Only right 1");
}

#[test]
fn closing_during_a_comparison() {
    let mut b = Bench::new();
    for i in 0..300 {
        b.write(&format!("left/{i}"), &"a".repeat(1000 + i));
        b.write(&format!("right/x{i}"), &"a".repeat(1000 + i));
    }
    b.picks
        .borrow_mut()
        .extend([b.dir.path().join("left"), b.dir.path().join("right")]);
    b.click("New comparison");
    b.click_nth("Browse…", 0);
    b.click_nth("Browse…", 1);
    b.window.state_mut().run(Cmd::StartCompare);
    b.window.step();
    b.expect("Stop");
    assert!(b.window.state().progress().is_some());
    b.restart();
    b.expect("The comparison was interrupted.");
    b.click("‹ Sessions");
    b.expect("comparison not finished");
    b.click("Open");
    b.settle();
    b.click("Compare again");
    b.settle();
    b.expect("Other name 300");
}

#[test]
fn the_language_can_be_changed() {
    let mut b = Bench::with_settings(Settings {
        lang: Some(Lang::Ru),
        ..Settings::default()
    });
    b.expect("Новое сравнение");
    b.click("Русский");
    b.click("English");
    b.expect("New comparison");
    b.restart();
    b.expect("New comparison");
    b.click("English");
    b.click("Same as the system");
    assert_eq!(Settings::load(&b.path("data/settings.json")).lang, None);
}

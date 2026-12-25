//! Renders every screen to PNG files:
//! `cargo run --example screens -- OUT_DIR LEFT_ROOT RIGHT_ROOT [WIDTH HEIGHT]`.
//!
//! The pictures in `README.md` come from here.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use dir_sync::app::{App, Cmd, Screen};
use dir_sync::i18n::Lang;
use dir_sync::settings::Settings;
use dir_sync::theme;
use dir_sync_core::jobs::JobState;
use dir_sync_core::model::Side;
use eframe::egui::Theme;
use egui_kittest::Harness;

fn write(path: PathBuf, size: usize, seed: u8, days_ago: u64) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        &path,
        (0..size).map(|i| (i / 3) as u8 ^ seed).collect::<Vec<u8>>(),
    )
    .unwrap();
    let time = SystemTime::now() - Duration::from_secs(days_ago * 86_400);
    let file = fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(time).unwrap();
}

/// A photo archive and its unfinished copy.
fn sample(left: &Path, right: &Path) {
    let both = |path: &str, size, seed| {
        write(left.join(path), size, seed, 200);
        write(right.join(path), size, seed, 200);
    };
    for i in 1..=9 {
        both(
            &format!("2024/Алтай/IMG_{i:04}.jpg"),
            2_400_000 + i * 71_000,
            i as u8,
        );
    }
    for i in 10..=14 {
        write(
            left.join(format!("2024/Алтай/IMG_{i:04}.jpg")),
            2_100_000 + i * 83_000,
            i as u8,
            150,
        );
    }
    let clip = "2024/Алтай/переправа.mp4";
    write(left.join(clip), 9_000_000, 3, 150);
    write(right.join(clip), 5_300_000, 3, 1);
    write(
        left.join("2025/Байкал/лёд на рассвете.jpg"),
        3_300_000,
        77,
        90,
    );
    write(right.join("2025/Байкал/DSC_0412.jpg"), 3_300_000, 77, 90);
    for i in 1..=4 {
        write(
            left.join(format!("2025/Байкал/DSC_05{i:02}.jpg")),
            2_900_000 + i * 50_000,
            40 + i as u8,
            80,
        );
        write(
            right.join(format!("2025/Дача/PXL_{i:02}.jpg")),
            1_700_000 + i * 90_000,
            90 + i as u8,
            40,
        );
    }
    write(left.join("заметки.txt"), 4_200, 5, 2);
    write(right.join("заметки.txt"), 3_100, 6, 30);
    both("список.xlsx", 18_000, 8);
}

struct Shots {
    out: PathBuf,
    name: &'static str,
}

impl Shots {
    fn take(&self, harness: &mut Harness<'_, App>, screen: &str) {
        for _ in 0..3 {
            harness.step();
        }
        let image = harness.render().expect("a graphics adapter");
        image
            .save(self.out.join(format!("{screen}-{}.png", self.name)))
            .unwrap();
    }
}

fn wait(harness: &mut Harness<'_, App>, screen: Screen) {
    for _ in 0..2000 {
        harness.step();
        if harness.state().screen == screen && !harness.state().is_busy() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("{screen:?} did not open");
}

fn main() {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [out, left_root, right_root, size @ ..] = &args[..] else {
        panic!("OUT_DIR LEFT_ROOT RIGHT_ROOT [WIDTH HEIGHT]");
    };
    let side = |i: usize, default| {
        let given = size.get(i).and_then(|s| s.to_str()?.parse().ok());
        given.unwrap_or(default)
    };
    let size: [f32; 2] = [side(0, 1240.0), side(1, 800.0)];
    fs::create_dir_all(out).unwrap();
    for (theme, name, lang) in [
        (Theme::Dark, "dark", Lang::Ru),
        (Theme::Light, "light", Lang::En),
    ] {
        let dir = std::env::temp_dir().join(format!("dir-sync-screens-{}", std::process::id()));
        let (left, right) = (left_root.join("Фото"), right_root.join("Фото"));
        sample(&left, &right);
        let data = dir.join("data");
        fs::create_dir_all(&data).unwrap();
        let settings = Settings {
            lang: Some(lang),
            ..Settings::default()
        };
        settings.save(&data.join("settings.json")).unwrap();

        let next = std::cell::Cell::new(0);
        let folders = [left.clone(), right.clone()];
        let pick = move |_: Option<&Path>| {
            next.set(next.get() + 1);
            folders.get(next.get() - 1).cloned()
        };
        let app = App::new(&data, Box::new(pick)).unwrap();
        let mut harness = Harness::builder()
            .with_size(size)
            .with_pixels_per_point(2.0)
            .with_theme(theme)
            .with_render_cursor(false)
            .with_context_setup(theme::install)
            .build_ui_state(|ui, app: &mut App| app.show(ui), app);
        let shots = Shots {
            out: out.clone(),
            name,
        };
        shots.take(&mut harness, "empty");
        for cmd in [
            Cmd::NewSession,
            Cmd::Browse(Side::Left),
            Cmd::Browse(Side::Right),
        ] {
            harness.state_mut().run(cmd);
        }
        shots.take(&mut harness, "setup");
        harness.state_mut().run(Cmd::StartCompare);
        wait(&mut harness, Screen::Choose);
        let work = harness.state_mut().workspace().unwrap();
        work.open_all(Side::Left, true);
        for path in [
            "2024/Алтай",
            "2025/Байкал/лёд на рассвете.jpg",
            "заметки.txt",
        ] {
            let id = work.tree.find(path).unwrap();
            work.toggle(Side::Left, id).unwrap();
        }
        let id = work.tree.find("2025/Дача/PXL_02.jpg").unwrap();
        work.toggle(Side::Right, id).unwrap();
        shots.take(&mut harness, "choose");
        harness.state_mut().workspace().unwrap().set_split(true);
        shots.take(&mut harness, "split");
        harness.state_mut().workspace().unwrap().set_split(false);
        harness.state_mut().run(Cmd::Review);
        shots.take(&mut harness, "review");
        fs::remove_file(left.join("2024/Алтай/IMG_0012.jpg")).unwrap();
        harness.state_mut().run(Cmd::StartCopy);
        wait(&mut harness, Screen::Copy);
        let jobs = &harness.state_mut().workspace().unwrap().jobs;
        assert!(jobs.iter().any(|j| j.state == JobState::Done));
        shots.take(&mut harness, "copy");
        harness.state_mut().run(Cmd::Home);
        shots.take(&mut harness, "home");
        drop(harness);
        for made in [&dir, &left, &right] {
            fs::remove_dir_all(made).unwrap();
        }
    }
}

//! Progress of the copying and its results.

use dir_sync_core::jobs::{Job, JobKind, JobState, Tally};
use dir_sync_core::model::Side;
use dir_sync_core::sync::Pause;
use eframe::egui::{self, Align2, Pos2, Rect, RichText, Role, Sense, Ui, Vec2, WidgetInfo};

use super::choose::root_note;
use crate::app::Cmd;
use crate::i18n::{Lang, Text};
use crate::task::CopyTask;
use crate::theme::{GAP, Palette, ROW, SMALL, bold};
use crate::widgets::{
    SCROLL_BAR, Scroll, arrow, bar, button, card, checkbox, dim, from_right, line, note, primary,
    quiet,
};
use crate::workspace::Workspace;

#[derive(Debug, Default)]
pub struct ListState {
    scroll: f64,
    only_skipped: bool,
    /// Keeps the current file in sight until the user scrolls.
    pub follow: bool,
}

pub fn show(
    ui: &mut Ui,
    lang: Lang,
    work: &Workspace,
    running: Option<&CopyTask>,
    pause: Option<&Pause>,
    list: &mut ListState,
) -> Option<Cmd> {
    let mut cmd = None;
    let tally = Tally::of(&work.jobs);
    if running.is_none() {
        if let Some(side) = work.missing_root() {
            root_note(ui, lang, side, work, &mut cmd);
        } else if let Some(pause) = pause.filter(|p| **p != Pause::User) {
            note(ui, Palette::of(ui).orange, |ui| {
                ui.label(lang.pause(pause));
                if matches!(pause, Pause::RootEmpty(_)) {
                    from_right(ui, |ui| {
                        if button(ui, lang.t(Text::DiskIsHere), true).clicked() {
                            cmd = Some(Cmd::ContinueEmptied);
                        }
                    });
                }
            });
        } else if work.after_crash {
            note(ui, Palette::of(ui).orange, |ui| {
                ui.label(lang.t(Text::CrashNote));
            });
        }
    }
    ui.add_space(4.0);
    card(ui, |ui| match running {
        Some(task) => working(ui, lang, task, &mut cmd),
        None => resting(ui, lang, work, &tally, &mut cmd),
    });
    ui.add_space(GAP);
    if tally.skipped > 0 {
        ui.horizontal(|ui| {
            let color = Palette::of(ui).orange;
            ui.label(RichText::new(lang.skipped(tally.skipped)).color(color));
            let color = Palette::of(ui).text;
            checkbox(ui, &mut list.only_skipped, lang.t(Text::OnlySkipped), color);
        });
    } else {
        list.only_skipped = false;
    }
    list.follow &= running.is_some();
    job_list(ui, lang, work, list);
    cmd
}

fn title(ui: &mut Ui, text: &str) {
    ui.label(bold(text).size(17.0));
}

fn working(ui: &mut Ui, lang: Lang, task: &CopyTask, cmd: &mut Option<Cmd>) {
    let progress = task.snapshot();
    ui.horizontal(|ui| {
        title(
            ui,
            lang.t(if task.stopping {
                Text::Pausing
            } else {
                Text::Copying
            }),
        );
        from_right(ui, |ui| {
            if primary(ui, lang.t(Text::Pause), !task.stopping).clicked() {
                *cmd = Some(Cmd::PauseCopy);
            }
        });
    });
    bar(ui, progress.fraction(), lang.t(Text::Copying));
    let mut parts = vec![
        lang.count_of(progress.files_done, progress.files_total),
        lang.bytes_of(progress.bytes_done, progress.bytes_total),
    ];
    if let Some((speed, seconds)) = task.rate.estimate() {
        parts.push(lang.speed(speed));
        parts.push(lang.left_to_go(&lang.duration(seconds)));
    }
    ui.label(parts.join("  ·  "));
    ui.add(egui::Label::new(RichText::new(&progress.current).weak().size(SMALL)).truncate());
}

fn resting(ui: &mut Ui, lang: Lang, work: &Workspace, tally: &Tally, cmd: &mut Option<Cmd>) {
    // After a crash even finished files need another look.
    let more = tally.pending() > 0 || work.after_crash;
    title(ui, lang.t(if more { Text::Paused } else { Text::Finished }));
    let share = if tally.total == 0 {
        1.0
    } else if tally.bytes_total == 0 {
        (tally.done + tally.skipped) as f32 / tally.total as f32
    } else {
        (tally.bytes_done as f64 / tally.bytes_total as f64) as f32
    };
    bar(
        ui,
        Some(if more { share } else { 1.0 }),
        lang.t(Text::Copying),
    );
    ui.label(format!(
        "{}  ·  {}",
        lang.count_of(tally.done, tally.total),
        lang.bytes_of(tally.bytes_done, tally.bytes_total)
    ));
    ui.horizontal(|ui| {
        let ready = work.missing_root().is_none();
        if more && primary(ui, lang.t(Text::Continue), ready).clicked() {
            *cmd = Some(Cmd::ContinueCopy);
        }
        if tally.skipped > 0 && button(ui, lang.t(Text::RetrySkipped), ready).clicked() {
            *cmd = Some(Cmd::RetrySkipped);
        }
        if button(ui, lang.t(Text::ChangePlan), true).clicked() {
            *cmd = Some(Cmd::Choose);
        }
        if !more {
            let again = quiet(ui, lang.t(Text::CompareAgain));
            if again.on_hover_text(lang.t(Text::RepeatHint)).clicked() {
                *cmd = Some(Cmd::Repeat(work.session.info.id.clone()));
            }
        }
    });
}

/// All jobs with their state.
pub fn job_list(ui: &mut Ui, lang: Lang, work: &Workspace, list: &mut ListState) {
    let area = ui.available_rect_before_wrap();
    ui.allocate_rect(area, Sense::hover());
    let p = Palette::of(ui);
    ui.painter().rect_filled(area, 6.0, p.panel);
    if work.jobs.is_empty() {
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(area.shrink(16.0)));
        dim(&mut ui, lang.t(Text::NothingTicked));
        return;
    }
    let skipped = |job: &Job| matches!(job.state, JobState::Skipped(_));
    let shown: Option<Vec<usize>> = list.only_skipped.then(|| {
        let jobs = work.jobs.iter().enumerate();
        jobs.filter(|(_, j)| skipped(j)).map(|(i, _)| i).collect()
    });
    let count = shown.as_ref().map_or(work.jobs.len(), Vec::len);
    let mut scroll = Scroll::new(count, ROW, area.height(), list.scroll);
    if list.follow && shown.is_none() {
        scroll.reveal(work.current_job, ROW);
    }
    let before = scroll.offset;
    if ui.rect_contains_pointer(area) {
        scroll.by(-f64::from(ui.input(|i| i.smooth_scroll_delta().y)));
    }
    let mut bar = area;
    bar.min.x = bar.max.x - SCROLL_BAR;
    scroll.bar(ui, bar, egui::Id::unique("job scroll"));
    list.follow &= scroll.offset == before;
    list.scroll = scroll.offset;
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(area));
    ui.set_clip_rect(area.intersect(ui.clip_rect()));
    for (index, y) in scroll.visible(count, ROW) {
        let job = &work.jobs[shown.as_ref().map_or(index, |s| s[index])];
        let min = Pos2::new(area.min.x, area.min.y + y);
        let size = Vec2::new(area.width() - SCROLL_BAR, ROW);
        job_row(&mut ui, lang, work, job, Rect::from_min_size(min, size));
    }
}

fn job_row(ui: &mut Ui, lang: Lang, work: &Workspace, job: &Job, rect: Rect) {
    let p = Palette::of(ui);
    let y = rect.center().y;
    let to_right = job.source == Side::Left;
    let done = job.state == JobState::Done;
    arrow(
        ui.painter(),
        Pos2::new(rect.min.x + 18.0, y),
        to_right,
        if done { p.faint } else { p.text },
    );

    let mut path = work.tree.display_path(job.node);
    if job.kind == JobKind::Rename {
        let pair = work.tree.node(job.node).pair;
        path = format!("{} → {path}", work.tree.display_path(pair));
    }
    let (state, color) = match &job.state {
        JobState::Done => (lang.t(Text::CopiedNow).to_owned(), p.green),
        JobState::Skipped(reason) => (lang.skip_reason(reason), p.orange),
        JobState::Pending if job.written > 0 => (lang.bytes_of(job.written, job.size), p.text),
        JobState::Pending => (lang.t(Text::Waiting).to_owned(), p.faint),
    };
    let response = ui.interact(rect, egui::Id::unique(("job", job.node)), Sense::hover());
    let name = format!("{path}: {state}");
    response.widget_info(|| WidgetInfo::labeled(Role::ListItem, true, &name));

    let mut right = rect.max.x - 8.0;
    let width = (rect.width() * 0.3).clamp(120.0, 320.0);
    line(
        ui,
        Pos2::new(right, y),
        Align2::RIGHT_CENTER,
        &state,
        SMALL,
        color,
        width,
    );
    right -= width + 8.0;
    if matches!(job.kind, JobKind::Copy | JobKind::Replace) {
        let size = lang.bytes(job.size);
        line(
            ui,
            Pos2::new(right, y),
            Align2::RIGHT_CENTER,
            &size,
            SMALL,
            p.dim,
            80.0,
        );
    }
    right -= 84.0;
    let action = lang.job(job.kind);
    line(
        ui,
        Pos2::new(right, y),
        Align2::RIGHT_CENTER,
        action,
        SMALL,
        p.dim,
        100.0,
    );
    right -= 108.0;
    let left = rect.min.x + 38.0;
    let color = if done { p.dim } else { p.text };
    line(
        ui,
        Pos2::new(left, y),
        Align2::LEFT_CENTER,
        &path,
        14.0,
        color,
        right - left,
    );
    response.on_hover_text(name);
}

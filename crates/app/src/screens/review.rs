//! The last look at the plan before anything is written.

use dir_sync_core::jobs::{Job, JobKind};
use dir_sync_core::model::Side;
use eframe::egui::{FontId, Frame, Margin, Panel, RichText, Ui};

use super::copy::{ListState, job_list};
use crate::app::Cmd;
use crate::i18n::{Lang, Text};
use crate::theme::{GAP, Palette, bold};
use crate::widgets::{self, button, card, checkbox, from_right, path, primary, small};
use crate::workspace::Workspace;

/// Bytes that will appear on `side` and are not there yet.
fn needed(work: &Workspace, side: Side) -> u64 {
    let copies = |job: &&Job| matches!(job.kind, JobKind::Copy | JobKind::Replace);
    let jobs = work.jobs.iter().filter(copies);
    jobs.filter(|j| j.source.other() == side && j.is_pending())
        .map(|j| j.size - j.written.min(j.size))
        .sum()
}

pub fn show(ui: &mut Ui, lang: Lang, work: &mut Workspace, list: &mut ListState) -> Option<Cmd> {
    let mut cmd = None;
    ui.add_space(4.0);
    ui.columns(2, |columns| {
        for (ui, side) in columns.iter_mut().zip([Side::Left, Side::Right]) {
            card(ui, |ui| direction(ui, lang, work, side));
        }
    });
    ui.add_space(GAP);
    card(ui, |ui| {
        for (on, text, hint) in [
            (
                &mut work.session.info.backup,
                Text::KeepOld,
                Text::KeepOldHint,
            ),
            (
                &mut work.session.info.verify,
                Text::CheckCopies,
                Text::CheckCopiesHint,
            ),
        ] {
            checkbox(ui, on, lang.t(text), Palette::of(ui).text);
            widgets::hint(ui, lang.t(hint));
        }
    });
    ui.add_space(GAP);
    let frame = Frame::new().inner_margin(Margin {
        top: 10,
        ..Default::default()
    });
    Panel::bottom("start").frame(frame).show(ui, |ui| {
        ui.horizontal(|ui| {
            if button(ui, lang.t(Text::Back), true).clicked() {
                cmd = Some(Cmd::Choose);
            }
            from_right(ui, |ui| {
                let ready = work.missing_root().is_none() && !work.jobs.is_empty();
                if primary(ui, lang.t(Text::Start), ready).clicked() {
                    cmd = Some(Cmd::StartCopy);
                }
            });
        });
    });
    job_list(ui, lang, work, list);
    cmd
}

/// What goes from `source` to the other side.
fn direction(ui: &mut Ui, lang: Lang, work: &Workspace, source: Side) {
    let p = Palette::of(ui);
    let target = source.other();
    let title = if source == Side::Left {
        Text::ToRight
    } else {
        Text::ToLeft
    };
    ui.label(bold(lang.t(title)));
    let text = work.root(target).display().to_string();
    path(ui, &text, FontId::proportional(14.0), p.dim);
    let t = work.totals(source);
    let mut text = format!("{}, {}", lang.files(t.files), lang.bytes(t.bytes));
    if t.renames > 0 {
        text = format!("{text}, {}", lang.renames(t.renames));
    }
    ui.label(RichText::new(text).size(17.0));
    let Some(free) = work.free_space(target) else {
        ui.label(
            RichText::new(lang.t(Text::FolderGone))
                .color(p.orange)
                .size(12.0),
        );
        return;
    };
    let text = format!("{}: {}", lang.t(Text::FreeSpace), lang.bytes(free));
    if needed(work, target) > free {
        let text = format!("{text}. {}.", lang.t(Text::NotEnoughSpace));
        ui.label(RichText::new(text).color(p.red).size(12.0));
    } else {
        small(ui, text);
    }
}

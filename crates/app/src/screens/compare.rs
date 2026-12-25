//! Progress of the comparison.

use dir_sync_core::model::Side;
use dir_sync_core::progress::Snapshot;
use eframe::egui::{RichText, Ui};

use crate::app::Cmd;
use crate::i18n::{Lang, Text};
use crate::theme::{GAP, bold};
use crate::widgets::{bar, button, card, centered, from_right, primary, small};

pub enum Phase {
    Opening,
    Comparing(Snapshot),
    /// Stopped by the user or cut off when the program closed.
    Interrupted,
}

pub fn show(ui: &mut Ui, lang: Lang, phase: &Phase) -> Option<Cmd> {
    let mut cmd = None;
    ui.add_space(80.0);
    centered(ui, 620.0, |ui| {
        card(ui, |ui| match phase {
            Phase::Opening => {
                title(ui, lang.t(Text::Loading));
                bar(ui, None, lang.t(Text::Loading));
            }
            Phase::Comparing(progress) => {
                comparing(ui, lang, progress);
                ui.add_space(GAP);
                from_right(ui, |ui| {
                    if button(ui, lang.t(Text::Stop), true).clicked() {
                        cmd = Some(Cmd::StopCompare);
                    }
                });
            }
            Phase::Interrupted => {
                ui.label(lang.t(Text::Interrupted));
                ui.add_space(GAP);
                from_right(ui, |ui| {
                    if primary(ui, lang.t(Text::CompareAgain), true).clicked() {
                        cmd = Some(Cmd::CompareAgain);
                    }
                });
            }
        });
    });
    cmd
}

fn title(ui: &mut Ui, text: &str) {
    ui.label(bold(text).size(17.0));
    ui.add_space(4.0);
}

fn comparing(ui: &mut Ui, lang: Lang, progress: &Snapshot) {
    let text = lang.t(if progress.measured {
        Text::Reading
    } else {
        Text::Walking
    });
    title(ui, text);
    bar(ui, progress.fraction(), text);
    ui.horizontal(|ui| {
        let summary = if progress.measured {
            format!(
                "{}  ·  {}",
                lang.count_of(progress.files_done, progress.files_total),
                lang.bytes_of(progress.bytes_done, progress.bytes_total)
            )
        } else {
            let [left, right] = Side::BOTH.map(|s| progress.found[s.index()]);
            format!("{}  |  {}", lang.found(left), lang.found(right))
        };
        small(ui, summary);
    });
    ui.add(eframe::egui::Label::new(RichText::new(&progress.current).weak().size(12.0)).truncate());
}

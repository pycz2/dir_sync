//! The history of sessions.

use dir_sync_core::store::{Info, Listed, State};
use eframe::egui::{Align2, FontId, Pos2, RichText, Role, ScrollArea, Sense, Ui, Vec2, WidgetInfo};

use crate::app::Cmd;
use crate::i18n::{Lang, Text};
use crate::theme::{GAP, Palette, bold};
use crate::widgets::{button, centered, dim, elide_start, from_right, line, primary, quiet, small};

const WIDTH: f32 = 920.0;

pub fn show(ui: &mut Ui, lang: Lang, sessions: &[Listed]) -> Option<Cmd> {
    let mut cmd = None;
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        centered(ui, WIDTH, |ui| {
            ui.add_space(GAP);
            ui.horizontal(|ui| {
                ui.heading(bold(lang.t(Text::Sessions)));
                from_right(ui, |ui| {
                    if primary(ui, lang.t(Text::NewComparison), true).clicked() {
                        cmd = Some(Cmd::NewSession);
                    }
                });
            });
            ui.add_space(GAP);
            if sessions.is_empty() {
                ui.add_space(48.0);
                ui.vertical_centered(|ui| {
                    ui.label(lang.t(Text::NoSessions));
                    dim(ui, lang.t(Text::NoSessionsHint));
                });
            }
            for listed in sessions {
                row(ui, lang, listed, &mut cmd);
            }
        });
    });
    cmd
}

fn row(ui: &mut Ui, lang: Lang, listed: &Listed, cmd: &mut Option<Cmd>) {
    let p = Palette::of(ui);
    let id = listed.id();
    ui.separator();
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 300.0).max(200.0);
        ui.vertical(|ui| {
            ui.set_width(width);
            match listed {
                Listed::Session { info, .. } => {
                    if paths(ui, info, width) {
                        *cmd = Some(Cmd::Open(id.to_owned()));
                    }
                }
                Listed::Damaged { .. } => {
                    ui.label(RichText::new(lang.t(Text::Damaged)).color(p.red));
                }
            }
            small(ui, details(lang, listed));
        });
        from_right(ui, |ui| {
            if quiet(ui, lang.t(Text::Delete)).clicked() {
                *cmd = Some(Cmd::AskDelete(id.to_owned()));
            }
            if matches!(listed, Listed::Session { .. }) {
                let repeat = button(ui, lang.t(Text::Repeat), true);
                if repeat.on_hover_text(lang.t(Text::RepeatHint)).clicked() {
                    *cmd = Some(Cmd::Repeat(id.to_owned()));
                }
                if button(ui, lang.t(Text::Open), true).clicked() {
                    *cmd = Some(Cmd::Open(id.to_owned()));
                }
            }
        });
    });
}

/// Both folders on two lines. A click opens the session.
fn paths(ui: &mut Ui, info: &Info, width: f32) -> bool {
    let p = Palette::of(ui);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 42.0), Sense::click());
    let name = format!("{} | {}", info.left, info.right);
    response.widget_info(|| WidgetInfo::labeled(Role::Link, true, &name));
    for (i, path) in [&info.left, &info.right].into_iter().enumerate() {
        let pos = Pos2::new(rect.min.x, rect.min.y + 21.0 * i as f32 + 10.0);
        let color = if response.hovered() {
            p.text
        } else {
            p.text.gamma_multiply(0.9)
        };
        let text = elide_start(ui, path, &FontId::proportional(14.0), width);
        line(ui, pos, Align2::LEFT_CENTER, &text, 14.0, color, width);
    }
    response.clicked()
}

fn details(lang: Lang, listed: &Listed) -> String {
    let size = lang.bytes(listed.bytes());
    let Listed::Session { info, .. } = listed else {
        return size;
    };
    let mut parts = vec![
        lang.date_from_seconds(info.updated),
        lang.state(info.state).to_owned(),
    ];
    let t = &info.tally;
    if t.total > 0 && !matches!(info.state, State::Choosing | State::Comparing) {
        parts.push(lang.count_of(t.done, t.total));
        if t.skipped > 0 {
            parts.push(lang.skipped(t.skipped));
        }
    }
    parts.push(size);
    parts.join("  ·  ")
}

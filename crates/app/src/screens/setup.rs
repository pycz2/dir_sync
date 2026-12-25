//! Choosing the folders and how to compare them.

use dir_sync_core::compare::Mode;
use dir_sync_core::fsutil::PairProblem;
use dir_sync_core::model::Side;
use eframe::egui::{Frame, Margin, Panel, RichText, ScrollArea, TextEdit, Ui};

use crate::app::Cmd;
use crate::i18n::{Lang, Text};
use crate::settings::{Settings, default_excludes};
use crate::theme::{GAP, Palette, bold};
use crate::widgets::{self, button, card, centered, from_right, primary, quiet, small};

const WIDTH: f32 = 760.0;

pub struct Form {
    pub paths: [String; 2],
    pub mode: Mode,
    /// One pattern per line.
    pub excludes: String,
    /// Ticks from an earlier session.
    pub inherit: Vec<(String, Side)>,
    pub problem: Option<PairProblem>,
}

impl Form {
    pub fn new(settings: &Settings) -> Self {
        Self {
            paths: Default::default(),
            mode: settings.mode,
            excludes: settings.excludes.join("\n"),
            inherit: Vec::new(),
            problem: None,
        }
    }

    pub fn exclude_list(&self) -> Vec<String> {
        let lines = self.excludes.lines().map(str::trim);
        lines.filter(|l| !l.is_empty()).map(String::from).collect()
    }
}

pub fn show(ui: &mut Ui, lang: Lang, form: &mut Form) -> Option<Cmd> {
    let mut cmd = None;
    let frame = Frame::new().inner_margin(Margin {
        top: 10,
        ..Default::default()
    });
    Panel::bottom("compare").frame(frame).show(ui, |ui| {
        centered(ui, WIDTH, |ui| {
            from_right(ui, |ui| {
                let ready = form.paths.iter().all(|p| !p.trim().is_empty());
                if primary(ui, lang.t(Text::Compare), ready).clicked() {
                    cmd = Some(Cmd::StartCompare);
                }
                if let Some(problem) = form.problem {
                    let text = lang.pair_problem(problem);
                    ui.label(RichText::new(text).color(Palette::of(ui).red));
                }
            });
        });
    });
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        centered(ui, WIDTH, |ui| {
            ui.add_space(GAP);
            card(ui, |ui| {
                let titles = [Text::LeftFolder, Text::RightFolder];
                for (side, title) in Side::BOTH.into_iter().zip(titles) {
                    folder(ui, lang, form, side, lang.t(title), &mut cmd);
                }
            });
            ui.add_space(4.0);
            card(ui, |ui| mode(ui, lang, form));
            ui.add_space(4.0);
            card(ui, |ui| excludes(ui, lang, form));
        });
    });
    cmd
}

fn folder(
    ui: &mut Ui,
    lang: Lang,
    form: &mut Form,
    side: Side,
    title: &str,
    cmd: &mut Option<Cmd>,
) {
    let label = ui.label(bold(title));
    ui.horizontal(|ui| {
        let width = ui.available_width() - 108.0;
        let field = TextEdit::singleline(&mut form.paths[side.index()])
            .hint_text(lang.t(Text::PathHint))
            .desired_width(width);
        if ui.add(field).labelled_by(label.id).changed() {
            form.problem = None;
        }
        if button(ui, lang.t(Text::Browse), true).clicked() {
            *cmd = Some(Cmd::Browse(side));
        }
    });
}

fn mode(ui: &mut Ui, lang: Lang, form: &mut Form) {
    ui.label(bold(lang.t(Text::HowToCompare)));
    for (mode, title, hint) in [
        (Mode::Normal, Text::ModeNormal, Text::ModeNormalHint),
        (Mode::Quick, Text::ModeQuick, Text::ModeQuickHint),
        (Mode::Full, Text::ModeFull, Text::ModeFullHint),
    ] {
        ui.radio_value(&mut form.mode, mode, lang.t(title));
        widgets::hint(ui, lang.t(hint));
    }
}

fn excludes(ui: &mut Ui, lang: Lang, form: &mut Form) {
    ui.horizontal(|ui| {
        ui.label(bold(lang.t(Text::Excludes)));
        from_right(ui, |ui| {
            if quiet(ui, lang.t(Text::ResetExcludes)).clicked() {
                form.excludes = default_excludes().join("\n");
            }
        });
    });
    let hint = small(ui, lang.t(Text::ExcludesHint));
    ScrollArea::vertical()
        .id_salt("excludes")
        .max_height(130.0)
        .show(ui, |ui| {
            let field = TextEdit::multiline(&mut form.excludes)
                .desired_width(f32::INFINITY)
                .desired_rows(6);
            ui.add(field).labelled_by(hint.id);
        });
}

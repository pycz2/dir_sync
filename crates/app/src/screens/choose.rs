//! Both trees side by side, with filters and ticks.

use dir_sync_core::model::{Class, NO_NODE, NodeId, Side};
use eframe::egui::{
    self, Align2, Key, Modifiers, Panel, Pos2, Rect, Response, RichText, Role, Sense, Ui, Vec2,
    WidgetInfo,
};

use crate::app::Cmd;
use crate::i18n::{Lang, Text};
use crate::theme::{Palette, ROW, SMALL, bold_font, sign};
use crate::widgets::{
    Mark, SCROLL_BAR, Scroll, arrow, button, checkbox, chevron, dim, from_right, line, note, path,
    primary, quiet, tick,
};
use crate::workspace::{Fill, Stored, Workspace};

/// Space between linked panels, where arrows show the direction.
const GUTTER: f32 = 36.0;
const INDENT: f32 = 16.0;

/// Clicks are collected while the rows are painted and handled afterwards.
#[derive(Debug, Clone, Copy)]
enum Act {
    Toggle(Side, NodeId),
    Open(Side, NodeId),
    Cursor(Side, NodeId),
}

pub fn show(ui: &mut Ui, lang: Lang, work: &mut Workspace) -> Stored<Option<Cmd>> {
    let mut cmd = None;
    if let Some(side) = work.missing_root() {
        root_note(ui, lang, side, work, &mut cmd);
    }
    let keys = keyboard(ui, work);
    toolbar(ui, lang, work)?;
    headers(ui, lang, work);
    let frame = egui::Frame::new().inner_margin(egui::Margin {
        top: 10,
        ..Default::default()
    });
    Panel::bottom("summary")
        .frame(frame)
        .show(ui, |ui| summary(ui, lang, work, &mut cmd));
    trees(ui, lang, work)?;
    keys.map(|()| cmd)
}

/// Offers to point the session at another path when a folder is gone.
pub fn root_note(ui: &mut Ui, lang: Lang, side: Side, work: &Workspace, cmd: &mut Option<Cmd>) {
    note(ui, Palette::of(ui).orange, |ui| {
        ui.label(format!(
            "{} {}",
            work.root(side).display(),
            lang.t(Text::FolderGone)
        ));
        from_right(ui, |ui| {
            if button(ui, lang.t(Text::PickOther), true).clicked() {
                *cmd = Some(Cmd::Relink(side));
            }
        });
    });
}

fn keyboard(ui: &mut Ui, work: &mut Workspace) -> Stored {
    if ui.ctx().egui_wants_keyboard_input() {
        return Ok(());
    }
    // Matching ignores an extra Shift, so redo goes first. On a Mac both Cmd and Ctrl work.
    let pressed = |mods: Modifiers, key| ui.input_mut(|i| i.consume_key(mods, key));
    let either = |mods: Modifiers, key| {
        pressed(Modifiers::COMMAND | mods, key) || pressed(Modifiers::CTRL | mods, key)
    };
    if either(Modifiers::SHIFT, Key::Z) || either(Modifiers::NONE, Key::Y) {
        return work.redo();
    }
    if either(Modifiers::NONE, Key::Z) {
        return work.undo();
    }
    let plain = |key| pressed(Modifiers::NONE, key);
    for (key, by) in [
        (Key::ArrowUp, -1),
        (Key::ArrowDown, 1),
        (Key::PageUp, -20),
        (Key::PageDown, 20),
        (Key::Home, isize::MIN),
        (Key::End, isize::MAX),
    ] {
        if plain(key)
            && let Some(row) = work.move_cursor(by)
        {
            let id = egui::Id::unique("reveal");
            ui.data_mut(|d| d.insert_temp(id, row));
        }
    }
    let Some((side, id)) = work.cursor else {
        return Ok(());
    };
    if plain(Key::Space) && work.ticks(side, id).total > 0 {
        return work.toggle(side, id);
    }
    let wants_open = if plain(Key::ArrowRight) {
        Some(true)
    } else {
        plain(Key::ArrowLeft).then_some(false)
    };
    if let Some(open) = wants_open
        && work.tree.node(id).is_dir()
        && work.is_open(side, id) != open
    {
        work.toggle_open(side, id);
    }
    Ok(())
}

fn toolbar(ui: &mut Ui, lang: Lang, work: &mut Workspace) -> Stored {
    let mut result = Ok(());
    ui.horizontal_wrapped(|ui| {
        for (fill, text, hint) in [
            (
                Fill::Missing(Side::Left),
                Text::MissingRight,
                Some(Text::MissingHint),
            ),
            (
                Fill::Missing(Side::Right),
                Text::MissingLeft,
                Some(Text::MissingHint),
            ),
            (Fill::Newer, Text::Newer, Some(Text::NewerHint)),
            (Fill::Clear, Text::ClearAll, None),
        ] {
            let enabled = fill != Fill::Clear || work.has_plan();
            let mut response = button(ui, lang.t(text), enabled);
            if let Some(hint) = hint {
                response = response.on_hover_text(lang.t(hint));
            }
            if response.clicked() {
                result = work.fill(fill);
            }
        }
        ui.add_space(8.0);
        for (text, label) in [
            (Text::Undo, work.undo_label()),
            (Text::Redo, work.redo_label()),
        ] {
            let mut response = button(ui, lang.t(text), label.is_some());
            if let Some(label) = label {
                let hint = format!("{} {}", lang.t(text), lang.label(label));
                response = response.on_hover_text(hint);
            }
            if response.clicked() {
                result = if text == Text::Undo {
                    work.undo()
                } else {
                    work.redo()
                };
            }
        }
        ui.add_space(8.0);
        let split = work.is_split();
        if quiet(ui, lang.t(if split { Text::Join } else { Text::Split })).clicked() {
            work.set_split(!split);
        }
    });
    if !work.is_split() {
        ui.horizontal_wrapped(|ui| filter(ui, lang, work, Side::Left));
    }
    result
}

fn open_all(ui: &mut Ui, lang: Lang, work: &mut Workspace, side: Side) {
    for (text, open) in [(Text::ExpandAll, true), (Text::CollapseAll, false)] {
        if quiet(ui, lang.t(text)).clicked() {
            work.open_all(side, open);
        }
    }
}

fn filter(ui: &mut Ui, lang: Lang, work: &mut Workspace, side: Side) {
    let p = Palette::of(ui);
    let (here, missing) = if work.is_split() {
        (Text::Here, Text::Missing)
    } else {
        (Text::OnlyLeft, Text::OnlyRight)
    };
    ui.spacing_mut().item_spacing.x = 14.0;
    for (class, text) in [
        (Class::Here, here),
        (Class::Missing, missing),
        (Class::Changed, Text::Changed),
        (Class::Partial, Text::Partial),
        (Class::Renamed, Text::Renamed),
        (Class::Same, Text::Same),
    ] {
        let mut on = work.filter(side).has(class);
        let count = lang.number(work.count(side, class));
        let label = format!("{} {count}", lang.t(text));
        if checkbox(ui, &mut on, &label, p.class(class)) {
            work.set_class(side, class, on);
        }
    }
    open_all(ui, lang, work, side);
}

/// Splits the available width between the panels.
fn columns(split: bool, area: Rect) -> [Rect; 2] {
    let (gap, bar) = if split {
        (16.0, 0.0)
    } else {
        (GUTTER, SCROLL_BAR)
    };
    let width = ((area.width() - gap - bar) / 2.0).max(0.0);
    let left = Rect::from_min_size(area.min, Vec2::new(width, area.height()));
    [left, left.translate(Vec2::new(width + gap, 0.0))]
}

/// Paths above the panels and, for split panels, their own filters.
fn headers(ui: &mut Ui, lang: Lang, work: &mut Workspace) {
    let split = work.is_split();
    let area = ui.available_rect_before_wrap();
    let mut bottom = area.min.y;
    for (side, rect) in Side::BOTH.into_iter().zip(columns(split, area)) {
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        let text = work.root(side).display().to_string();
        let color = Palette::of(ui).text;
        path(&mut child, &text, bold_font(14.0), color);
        if split {
            child.push_id(side, |ui| {
                ui.horizontal_wrapped(|ui| filter(ui, lang, work, side));
            });
        }
        bottom = child.min_rect().max.y.max(bottom);
    }
    ui.allocate_space(Vec2::new(area.width(), bottom - area.min.y));
}

fn summary(ui: &mut Ui, lang: Lang, work: &Workspace, cmd: &mut Option<Cmd>) {
    ui.horizontal(|ui| {
        if work.has_plan() {
            for (side, text) in [(Side::Left, Text::ToRight), (Side::Right, Text::ToLeft)] {
                let t = work.totals(side);
                if t.files + t.renames == 0 {
                    continue;
                }
                let mut parts = Vec::new();
                if t.files > 0 {
                    parts.push(format!("{}, {}", lang.files(t.files), lang.bytes(t.bytes)));
                }
                if t.renames > 0 {
                    parts.push(lang.renames(t.renames));
                }
                ui.label(format!("{}: {}", lang.t(text), parts.join(", ")));
                ui.add_space(16.0);
            }
        } else {
            dim(ui, lang.t(Text::NothingTicked));
        }
        if !work.tree.issues.is_empty() {
            let count = lang.number(work.tree.issues.len() as u64);
            let text = format!("{}: {count}", lang.t(Text::Issues));
            let color = Palette::of(ui).orange;
            ui.label(RichText::new(text).color(color))
                .on_hover_ui(|ui| {
                    for issue in work.tree.issues.iter().take(20) {
                        ui.label(format!("{}: {}", issue.path, issue.message));
                    }
                });
        }
        from_right(ui, |ui| {
            if primary(ui, lang.t(Text::ToReview), work.has_plan()).clicked() {
                *cmd = Some(Cmd::Review);
            }
        });
    });
}

// ---- The trees ----

fn trees(ui: &mut Ui, lang: Lang, work: &mut Workspace) -> Stored {
    let area = ui.available_rect_before_wrap();
    ui.allocate_rect(area, Sense::hover());
    let p = Palette::of(ui);
    let split = work.is_split();
    let mut acts = Vec::new();
    let columns = columns(split, area);
    if split {
        for (side, rect) in Side::BOTH.into_iter().zip(columns) {
            let mut inner = rect;
            inner.max.x -= SCROLL_BAR;
            let scroll = scrolled(ui, work, side, rect);
            ui.painter().rect_filled(inner, 6.0, p.panel);
            panel(ui, lang, work, side, inner, &scroll, &mut acts);
        }
    } else {
        let scroll = scrolled(ui, work, Side::Left, area);
        for (side, rect) in Side::BOTH.into_iter().zip(columns) {
            ui.painter().rect_filled(rect, 6.0, p.panel);
            panel(ui, lang, work, side, rect, &scroll, &mut acts);
        }
        arrows(ui, work, columns, &scroll);
    }
    for act in acts {
        match act {
            Act::Toggle(side, id) => {
                work.cursor = Some((side, id));
                work.toggle(side, id)?;
            }
            Act::Open(side, id) => {
                work.cursor = Some((side, id));
                work.toggle_open(side, id);
            }
            Act::Cursor(side, id) => work.cursor = Some((side, id)),
        }
    }
    Ok(())
}

/// Applies the wheel, the bar and the keyboard to the position of a panel.
fn scrolled(ui: &mut Ui, work: &mut Workspace, side: Side, area: Rect) -> Scroll {
    let count = work.rows(side).ids.len();
    let mut scroll = Scroll::new(count, ROW, area.height(), work.scroll(side));
    if ui.rect_contains_pointer(area) {
        scroll.by(-f64::from(ui.input(|i| i.smooth_scroll_delta().y)));
    }
    let on_cursor = work.cursor.is_some_and(|(s, _)| s == side) || !work.is_split();
    if on_cursor {
        let row = ui.data_mut(|d| d.remove_temp::<usize>(egui::Id::unique("reveal")));
        if let Some(row) = row {
            scroll.reveal(row, ROW);
        }
    }
    let mut bar = area;
    bar.min.x = bar.max.x - SCROLL_BAR;
    scroll.bar(ui, bar, egui::Id::unique(("scroll", side)));
    work.set_scroll(side, scroll.offset);
    scroll
}

fn panel(
    ui: &mut Ui,
    lang: Lang,
    work: &Workspace,
    side: Side,
    rect: Rect,
    scroll: &Scroll,
    acts: &mut Vec<Act>,
) {
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    ui.set_clip_rect(rect.intersect(ui.clip_rect()));
    let ids = &work.rows(side).ids;
    if ids.is_empty() {
        let text = if work.is_identical() {
            Text::Identical
        } else {
            Text::NothingToShow
        };
        let color = Palette::of(&ui).dim;
        let at = rect.center_top() + Vec2::new(0.0, 48.0);
        line(
            &ui,
            at,
            Align2::CENTER_CENTER,
            lang.t(text),
            14.0,
            color,
            rect.width() - 24.0,
        );
        return;
    }
    for (index, y) in scroll.visible(ids.len(), ROW) {
        let min = Pos2::new(rect.min.x, rect.min.y + y);
        let row = Rect::from_min_size(min, Vec2::new(rect.width(), ROW));
        draw_row(&mut ui, lang, work, side, ids[index], row, acts);
    }
}

fn side_name(lang: Lang, side: Side) -> &'static str {
    match side {
        Side::Left => lang.pick("Слева", "Left"),
        Side::Right => lang.pick("Справа", "Right"),
    }
}

fn draw_row(
    ui: &mut Ui,
    lang: Lang,
    work: &Workspace,
    side: Side,
    id: NodeId,
    rect: Rect,
    acts: &mut Vec<Act>,
) {
    let p = Palette::of(ui);
    let node = work.tree.node(id);
    let class = work.class(side, id);
    let here = node.meta(side);
    let path = work.tree.display_path(id);
    let name = format!("{}: {path}", side_name(lang, side));
    let response = ui.interact(rect, egui::Id::unique(("row", side, id)), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::TreeItem, true, &name));

    // Folders are colored only if a whole folder is on one side.
    let one_sided = matches!(class, Class::Here | Class::Missing);
    let colored = class != Class::Same && (!node.is_dir() || one_sided);
    let color = if colored { p.class(class) } else { p.text };
    if work.cursor == Some((side, id)) {
        ui.painter().rect_filled(rect, 0.0, p.cursor);
    } else if response.hovered() {
        ui.painter().rect_filled(rect, 0.0, p.hover);
    } else if colored {
        ui.painter()
            .rect_filled(rect, 0.0, color.gamma_multiply(0.09));
    }

    let ticks = work.ticks(side, id);
    if ticks.total > 0 {
        let mark = match ticks.on {
            0 => Mark::Off,
            on if on < ticks.total => Mark::Some,
            _ => Mark::On,
        };
        let square = Rect::from_min_size(rect.min, Vec2::new(28.0, ROW));
        let label = format!("{} {name}", lang.pick("Отметить", "Tick"));
        if tick(
            ui,
            square,
            egui::Id::unique(("tick", side, id)),
            mark,
            &label,
        )
        .clicked()
        {
            acts.push(Act::Toggle(side, id));
        }
    }

    let y = rect.center().y;
    let mut x = rect.min.x + 34.0 + f32::from(node.depth) * INDENT;
    if node.is_dir() {
        let open = work.is_open(side, id);
        chevron(ui.painter(), Pos2::new(x + 6.0, y), open, p.dim);
    } else {
        line(
            ui,
            Pos2::new(x + 6.0, y),
            Align2::CENTER_CENTER,
            sign(class),
            14.0,
            color,
            16.0,
        );
    }
    x += 18.0;

    let end = columns_on_the_right(ui, lang, work, side, id, rect);
    let shown = if here.is_some() {
        color
    } else {
        color.gamma_multiply(0.75)
    };
    let title = node.name_on(side);
    line(
        ui,
        Pos2::new(x, y),
        Align2::LEFT_CENTER,
        title,
        14.0,
        shown,
        end - x - 8.0,
    );

    row_clicks(&response, side, id, node.is_dir(), acts);
    if response.hovered() {
        response.on_hover_text(hint(lang, work, id, &path));
    }
}

fn row_clicks(response: &Response, side: Side, id: NodeId, is_dir: bool, acts: &mut Vec<Act>) {
    if response.clicked() {
        acts.push(if is_dir {
            Act::Open(side, id)
        } else {
            Act::Cursor(side, id)
        });
    }
}

/// Size, date or an explanation. Returns where the name has to end.
fn columns_on_the_right(
    ui: &Ui,
    lang: Lang,
    work: &Workspace,
    side: Side,
    id: NodeId,
    rect: Rect,
) -> f32 {
    let p = Palette::of(ui);
    let node = work.tree.node(id);
    let y = rect.center().y;
    let mut right = rect.max.x - 10.0;
    let text = |right: f32, text: &str, color, width| {
        line(
            ui,
            Pos2::new(right, y),
            Align2::RIGHT_CENTER,
            text,
            SMALL,
            color,
            width,
        )
    };
    if let Some(block) = node.block {
        return right - text(right, lang.block(block), p.faint, rect.width() * 0.5);
    }
    if work.is_done(id) {
        return right - text(right, lang.t(Text::CopiedNow), p.green, 80.0);
    }
    if node.is_dir() {
        let ticks = work.ticks(side, id);
        if ticks.on > 0 {
            let count = lang.count_of(ticks.on.into(), ticks.total.into());
            return right - text(right, &count, p.dim, 160.0);
        }
        return right;
    }
    let Some(meta) = node.meta(side) else {
        if node.pair != NO_NODE {
            let path = lang.also_known_as(&work.tree.display_path(node.pair));
            return right - text(right, &path, p.blue, rect.width() * 0.5);
        }
        return right
            - text(
                right,
                lang.t(Text::NotHere),
                p.red.gamma_multiply(0.8),
                90.0,
            );
    };
    if rect.width() > 430.0 {
        text(right, &lang.date_from_nanos(meta.mtime), p.faint, 130.0);
        right -= 124.0;
    }
    text(right, &lang.bytes(meta.size), p.dim, 90.0);
    right - 72.0
}

fn hint(lang: Lang, work: &Workspace, id: NodeId, path: &str) -> String {
    let node = work.tree.node(id);
    let mut lines = vec![path.to_owned()];
    if let Some(block) = node.block {
        lines.push(lang.block(block).to_owned());
    }
    if node.pair != NO_NODE {
        lines.push(format!("≈ {}", work.tree.display_path(node.pair)));
    }
    if !node.is_dir() {
        for side in Side::BOTH {
            if let Some(meta) = node.meta(side) {
                lines.push(format!(
                    "{}: {}, {}",
                    side_name(lang, side),
                    lang.bytes(meta.size),
                    lang.date_from_nanos(meta.mtime)
                ));
            }
        }
    }
    lines.join("\n")
}

/// Shows between linked panels where each ticked file goes.
fn arrows(ui: &Ui, work: &Workspace, [left, right]: [Rect; 2], scroll: &Scroll) {
    let p = Palette::of(ui);
    let ids = &work.rows(Side::Left).ids;
    let x = (left.max.x + right.min.x) / 2.0;
    let painter = ui.painter().with_clip_rect(left.union(right));
    for (index, y) in scroll.visible(ids.len(), ROW) {
        if let Some(source) = work.direction(ids[index]) {
            let color = if work.is_done(ids[index]) {
                p.faint
            } else {
                p.text
            };
            let center = Pos2::new(x, left.min.y + y + ROW / 2.0);
            arrow(&painter, center, source == Side::Left, color);
        }
    }
}

//! Small building blocks shared by the screens.

use eframe::egui::{
    self, Align, Align2, Button, Color32, CornerRadius, FontId, Frame, Layout, Margin, Pos2, Rect,
    Response, RichText, Role, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, WidgetInfo,
};

use crate::theme::{Palette, SMALL, bold};

/// The main action of a screen.
pub fn primary(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    let p = Palette::of(ui);
    let label = bold(text).color(p.on_ink);
    let button = Button::new(label)
        .fill(p.ink)
        .min_size(Vec2::new(0.0, 34.0));
    ui.add_enabled(enabled, button)
}

pub fn button(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    ui.add_enabled(enabled, Button::new(text))
}

/// A button without a frame for less important actions.
pub fn quiet(ui: &mut Ui, text: &str) -> Response {
    let p = Palette::of(ui);
    ui.add(Button::new(RichText::new(text).color(p.dim)).frame(false))
}

pub fn dim(ui: &mut Ui, text: impl Into<String>) -> Response {
    let color = Palette::of(ui).dim;
    ui.label(RichText::new(text).color(color))
}

pub fn small(ui: &mut Ui, text: impl Into<String>) -> Response {
    let color = Palette::of(ui).dim;
    ui.label(RichText::new(text).color(color).size(SMALL))
}

/// An explanation under a tick box or a radio button.
pub fn hint(ui: &mut Ui, text: &str) {
    let margin = Margin {
        left: 24,
        bottom: 6,
        ..Default::default()
    };
    Frame::new()
        .inner_margin(margin)
        .show(ui, |ui| small(ui, text));
}

/// A labelled tick box in the style of the trees.
pub fn checkbox(ui: &mut Ui, on: &mut bool, text: &str, color: Color32) -> bool {
    let font = FontId::proportional(14.0);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, color);
    let size = Vec2::new(24.0 + galley.size().x, 26.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let square = Rect::from_min_size(rect.min, Vec2::new(15.0, rect.height()));
    let mark = if *on { Mark::On } else { Mark::Off };
    let id = ui.next_auto_id();
    ui.skip_ahead_auto_ids(1);
    let response = tick_in(ui, rect, square, id, mark, text);
    let at = Pos2::new(rect.min.x + 24.0, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(at, galley, color);
    if response.clicked() {
        *on = !*on;
    }
    response.clicked()
}

/// Cuts the beginning of a path, because its end says more.
pub fn elide_start(ui: &Ui, text: &str, font: &FontId, width: f32) -> String {
    let fits = |text: String| {
        let galley = ui
            .painter()
            .layout_no_wrap(text, font.clone(), Color32::PLACEHOLDER);
        galley.size().x <= width
    };
    if fits(text.to_owned()) {
        return text.to_owned();
    }
    let starts: Vec<usize> = text.char_indices().map(|(at, _)| at).collect();
    let cut = starts.partition_point(|at| !fits(format!("…{}", &text[*at..])));
    format!(
        "…{}",
        &text[starts.get(cut).copied().unwrap_or(text.len())..]
    )
}

/// A path on one line with the full text in a hint.
pub fn path(ui: &mut Ui, text: &str, font: FontId, color: Color32) {
    let short = elide_start(ui, text, &font, ui.available_width());
    let label = ui.label(RichText::new(&short).font(font).color(color));
    if short != text {
        label.on_hover_text(text);
    }
}

pub fn card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let p = Palette::of(ui);
    Frame::new()
        .fill(p.panel)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

/// A message with a colored edge.
pub fn note(ui: &mut Ui, color: Color32, add: impl FnOnce(&mut Ui)) {
    let p = Palette::of(ui);
    let shown = Frame::new()
        .fill(p.panel)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin {
            left: 16,
            right: 12,
            top: 8,
            bottom: 8,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(add);
        });
    let rect = shown.response.rect;
    let edge = Rect::from_min_max(rect.min, Pos2::new(rect.min.x + 4.0, rect.max.y));
    let corners = CornerRadius {
        nw: 8,
        sw: 8,
        ne: 0,
        se: 0,
    };
    ui.painter().rect_filled(edge, corners, color);
}

/// Lays out `add` from the right edge.
pub fn from_right(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.with_layout(Layout::right_to_left(Align::Center), add);
}

/// A column in the middle of the window.
pub fn centered(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui)) {
    let width = width.min(ui.available_width());
    let side = (ui.available_width() - width) / 2.0;
    ui.horizontal_top(|ui| {
        ui.add_space(side);
        ui.vertical(|ui| {
            ui.set_width(width);
            add(ui);
        });
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Off,
    Some,
    On,
}

/// Paints a tick box and reports clicks. `name` is for screen readers and tests.
pub fn tick(ui: &mut Ui, rect: Rect, id: egui::Id, mark: Mark, name: &str) -> Response {
    tick_in(ui, rect, rect, id, mark, name)
}

/// `rect` takes clicks, the box is painted in the middle of `around`.
fn tick_in(
    ui: &mut Ui,
    rect: Rect,
    around: Rect,
    id: egui::Id,
    mark: Mark,
    name: &str,
) -> Response {
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, mark == Mark::On, name));
    let p = Palette::of(ui);
    let square = Rect::from_center_size(around.center(), Vec2::splat(15.0));
    let line = if response.hovered() { p.text } else { p.faint };
    let painter = ui.painter();
    match mark {
        Mark::Off => {
            painter.rect_stroke(square, 4.0, Stroke::new(1.3, line), StrokeKind::Inside);
        }
        Mark::Some => {
            painter.rect_stroke(square, 4.0, Stroke::new(1.3, p.ink), StrokeKind::Inside);
            painter.rect_filled(square.shrink2(Vec2::new(3.5, 6.0)), 1.0, p.ink);
        }
        Mark::On => {
            painter.rect_filled(square, 4.0, p.ink);
            check(painter, square, p.on_ink);
        }
    }
    response
}

pub fn check(painter: &egui::Painter, square: Rect, color: Color32) {
    let at = |x: f32, y: f32| square.min + Vec2::new(square.width() * x, square.height() * y);
    let points = vec![at(0.24, 0.52), at(0.43, 0.71), at(0.77, 0.31)];
    painter.add(Shape::line(points, Stroke::new(1.8, color)));
}

/// The triangle in front of a folder.
pub fn chevron(painter: &egui::Painter, center: Pos2, open: bool, color: Color32) {
    let (a, b) = (3.6, 2.2);
    let points = if open {
        [Vec2::new(-a, -b), Vec2::new(a, -b), Vec2::new(0.0, a - 0.4)]
    } else {
        [Vec2::new(-b, -a), Vec2::new(-b, a), Vec2::new(a - 0.4, 0.0)]
    };
    let points = points.map(|v| center + v).to_vec();
    painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
}

/// An arrow that shows where a file goes.
pub fn arrow(painter: &egui::Painter, center: Pos2, to_right: bool, color: Color32) {
    let dir = if to_right { 1.0 } else { -1.0 };
    let stroke = Stroke::new(1.6, color);
    let tip = center + Vec2::new(6.5 * dir, 0.0);
    painter.line_segment([center - Vec2::new(6.5 * dir, 0.0), tip], stroke);
    for y in [-3.5, 3.5] {
        painter.line_segment([tip, tip + Vec2::new(-3.8 * dir, y)], stroke);
    }
}

/// Text on one line that ends with `…` if it is too long. Returns its width.
pub fn line(
    ui: &Ui,
    pos: Pos2,
    align: Align2,
    text: &str,
    size: f32,
    color: Color32,
    width: f32,
) -> f32 {
    let font = FontId::proportional(size);
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(0.0));
    let galley = ui.painter().layout_job(job);
    let rect = align.anchor_size(pos, galley.size());
    let drawn = rect.width();
    ui.painter().galley(rect.min, galley, color);
    drawn
}

/// A progress bar. Without a known share it shows a moving stripe.
pub fn bar(ui: &mut Ui, share: Option<f32>, name: &str) {
    let size = Vec2::new(ui.available_width(), 8.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::ProgressIndicator, true, name);
        info.value = share.map(|s| f64::from(s * 100.0).round());
        info
    });
    let p = Palette::of(ui);
    ui.painter().rect_filled(rect, 4.0, p.hover);
    let (from, to) = match share {
        Some(share) => (0.0, share),
        None => {
            let phase = (ui.input(|i| i.time) * 0.6).fract() as f32 * 1.3 - 0.3;
            (phase.max(0.0), (phase + 0.3).min(1.0))
        }
    };
    let fill = Rect::from_min_max(
        Pos2::new(rect.min.x + rect.width() * from, rect.min.y),
        Pos2::new(rect.min.x + rect.width() * to, rect.max.y),
    );
    ui.painter().rect_filled(fill, 4.0, p.ink);
}

/// Virtual scrolling for a list of equal rows.
///
/// The position is kept in 64 bits: a million rows are taller than what 32-bit
/// screen coordinates can place exactly.
pub struct Scroll {
    pub offset: f64,
    max: f64,
    view: f32,
    pub width: f32,
}

pub const SCROLL_BAR: f32 = 12.0;

impl Scroll {
    pub fn new(rows: usize, row: f32, view: f32, offset: f64) -> Self {
        let max = (rows as f64 * f64::from(row) - f64::from(view)).max(0.0);
        Self {
            offset: offset.clamp(0.0, max),
            max,
            view,
            width: SCROLL_BAR,
        }
    }

    pub fn by(&mut self, delta: f64) {
        self.offset = (self.offset + delta).clamp(0.0, self.max);
    }

    /// Moves just far enough to show a row.
    pub fn reveal(&mut self, index: usize, row: f32) {
        let top = index as f64 * f64::from(row);
        let bottom = top + f64::from(row) - f64::from(self.view);
        self.offset = self.offset.clamp(bottom.min(top), top).clamp(0.0, self.max);
    }

    /// Visible rows with their distance from the top of the list.
    pub fn visible(&self, rows: usize, row: f32) -> impl Iterator<Item = (usize, f32)> + use<> {
        let first = (self.offset / f64::from(row)) as usize;
        let count = (self.view / row) as usize + 2;
        let offset = self.offset;
        (first..rows.min(first + count))
            .map(move |i| (i, (i as f64 * f64::from(row) - offset) as f32))
    }

    /// Paints the bar and handles dragging it.
    pub fn bar(&mut self, ui: &mut Ui, rect: Rect, id: egui::Id) {
        if self.max <= 0.0 {
            return;
        }
        let share = f64::from(self.view) / (self.max + f64::from(self.view));
        let height = (f64::from(rect.height()) * share).max(28.0) as f32;
        let free = f64::from(rect.height() - height);
        let response = ui.interact(rect, id, Sense::click_and_drag());
        response.widget_info(|| WidgetInfo::labeled(Role::Slider, true, "scroll"));
        if let Some(pos) = response.interact_pointer_pos()
            && (response.dragged() || response.clicked())
        {
            let grabbed = f64::from(pos.y - rect.min.y) - f64::from(height) / 2.0;
            self.offset = (grabbed / free * self.max).clamp(0.0, self.max);
        }
        let top = rect.min.y + (free * self.offset / self.max) as f32;
        let handle = Rect::from_min_size(
            Pos2::new(rect.center().x - 3.0, top),
            Vec2::new(6.0, height),
        );
        let p = Palette::of(ui);
        let color = if response.hovered() || response.dragged() {
            p.dim
        } else {
            p.faint
        };
        ui.painter()
            .rect_filled(handle, 3.0, color.gamma_multiply(0.7));
    }
}

#[cfg(test)]
mod tests {
    use dir_sync_core::model::Class;

    use super::*;

    #[test]
    fn long_paths_lose_their_beginning() {
        let mut harness = egui_kittest::Harness::builder()
            .with_size([200.0, 60.0])
            .with_theme(egui::Theme::Light)
            .with_context_setup(crate::theme::install)
            .build_ui(|ui| {
                let font = FontId::proportional(14.0);
                assert_eq!(elide_start(ui, "/short", &font, 150.0), "/short");
                let long = "/Volumes/Архив/Фото/2024/Алтай/переправа.mp4";
                let cut = elide_start(ui, long, &font, 150.0);
                assert!(cut.starts_with('…') && cut.ends_with("переправа.mp4"));
                assert!(cut.chars().count() > 15, "{cut}");
                assert_eq!(elide_start(ui, long, &font, 0.0), "…");
                path(ui, long, font, Palette::of(ui).class(Class::Partial));
            });
        harness.hover_at(Pos2::new(60.0, 20.0));
        harness.run_steps(12);
    }

    #[test]
    fn scrolling_stays_in_range_and_exact() {
        let mut s = Scroll::new(1_000_000, 24.0, 240.0, 1e12);
        assert_eq!(s.offset, 24e6 - 240.0);
        let rows: Vec<_> = s.visible(1_000_000, 24.0).collect();
        assert_eq!(rows[0], (999_990, 0.0));
        assert_eq!(rows.len(), 10);
        s.by(-1e12);
        assert_eq!(s.offset, 0.0);
        s.reveal(20, 24.0);
        assert_eq!(s.offset, 20.0 * 24.0 + 24.0 - 240.0);
        let same = s.offset;
        s.reveal(15, 24.0);
        assert_eq!(s.offset, same, "a visible row does not move the list");
        s.reveal(2, 24.0);
        assert_eq!(s.offset, 48.0);
        let short = Scroll::new(3, 24.0, 240.0, 50.0);
        assert_eq!(short.offset, 0.0);
        assert_eq!(short.visible(3, 24.0).count(), 3);
    }
}

//! Colors and common sizes. Color in the window means a file status and nothing
//! else, so buttons and marks stay neutral.

use dir_sync_core::model::Class;
use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, RichText,
    Stroke, TextStyle, Theme, Vec2,
};

pub struct Palette {
    pub back: Color32,
    pub panel: Color32,
    pub field: Color32,
    pub hover: Color32,
    pub cursor: Color32,
    pub line: Color32,
    pub text: Color32,
    pub dim: Color32,
    pub faint: Color32,
    pub ink: Color32,
    pub on_ink: Color32,
    pub green: Color32,
    pub red: Color32,
    pub yellow: Color32,
    pub orange: Color32,
    pub blue: Color32,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub const DARK: Palette = Palette {
    back: rgb(0x16181C),
    panel: rgb(0x1D2025),
    field: rgb(0x111317),
    hover: rgb(0x272B32),
    cursor: rgb(0x323843),
    line: rgb(0x2E333B),
    text: rgb(0xE4E7EB),
    dim: rgb(0xA0A7B1),
    faint: rgb(0x6F7783),
    ink: rgb(0xE9ECF0),
    on_ink: rgb(0x16181C),
    green: rgb(0x63C98A),
    red: rgb(0xEF7B7B),
    yellow: rgb(0xE3BE58),
    orange: rgb(0xF09A5B),
    blue: rgb(0x6FB1F2),
};

pub const LIGHT: Palette = Palette {
    back: rgb(0xF3F4F6),
    panel: rgb(0xFFFFFF),
    field: rgb(0xFFFFFF),
    hover: rgb(0xE9ECF0),
    cursor: rgb(0xDCE1E8),
    line: rgb(0xD9DDE3),
    text: rgb(0x1B1F24),
    dim: rgb(0x545C67),
    faint: rgb(0x7D8692),
    ink: rgb(0x1F242B),
    on_ink: rgb(0xFFFFFF),
    green: rgb(0x1B7F45),
    red: rgb(0xC23B3B),
    yellow: rgb(0x8F6A00),
    orange: rgb(0xB65310),
    blue: rgb(0x1E6BB8),
};

impl Palette {
    pub fn of(ui: &egui::Ui) -> &'static Palette {
        if ui.visuals().dark_mode {
            &DARK
        } else {
            &LIGHT
        }
    }

    pub fn class(&self, class: Class) -> Color32 {
        match class {
            Class::Here => self.green,
            Class::Missing => self.red,
            Class::Changed => self.yellow,
            Class::Partial => self.orange,
            Class::Renamed => self.blue,
            Class::Same => self.dim,
        }
    }
}

/// Marks that repeat what the color says.
pub fn sign(class: Class) -> &'static str {
    match class {
        Class::Here => "+",
        Class::Missing => "−",
        Class::Changed => "*",
        Class::Partial => "…",
        Class::Renamed => "≈",
        Class::Same => "=",
    }
}

pub const ROW: f32 = 24.0;
pub const GAP: f32 = 12.0;
pub const SMALL: f32 = 12.0;

/// Text in the heavier cut of the font.
pub fn bold(text: impl Into<String>) -> RichText {
    RichText::new(text).family(FontFamily::Name(BOLD.into()))
}

pub fn bold_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(BOLD.into()))
}

const BOLD: &str = "bold";

fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let regular = include_bytes!("../assets/fonts/GolosText-Regular.ttf");
    let bold = include_bytes!("../assets/fonts/GolosText-SemiBold.ttf");
    for (name, data) in [("golos", &regular[..]), (BOLD, &bold[..])] {
        fonts
            .font_data
            .insert(name.into(), FontData::from_static(data).into());
    }
    // The built-in fonts stay behind as a fallback for rare symbols.
    let mut family = fonts.families[&FontFamily::Proportional].clone();
    family.insert(0, BOLD.into());
    fonts.families.insert(FontFamily::Name(BOLD.into()), family);
    let family = fonts.families.get_mut(&FontFamily::Proportional).unwrap();
    family.insert(0, "golos".into());
    fonts
}

pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    ctx.set_visuals_of(Theme::Dark, visuals(&DARK, egui::Visuals::dark()));
    ctx.set_visuals_of(Theme::Light, visuals(&LIGHT, egui::Visuals::light()));
    ctx.all_styles_mut(|style| {
        let sizes = [
            (TextStyle::Heading, 22.0),
            (TextStyle::Body, 14.0),
            (TextStyle::Button, 14.0),
            (TextStyle::Small, SMALL),
        ];
        for (name, size) in sizes {
            style
                .text_styles
                .insert(name, FontId::new(size, FontFamily::Proportional));
        }
        style.spacing.item_spacing = Vec2::new(8.0, 8.0);
        style.spacing.button_padding = Vec2::new(12.0, 6.0);
        style.spacing.interact_size.y = 30.0;
        style.spacing.icon_width = 16.0;
        style.spacing.menu_margin = Margin::same(8);
        style.interaction.selectable_labels = false;
    });
}

fn visuals(p: &Palette, mut v: egui::Visuals) -> egui::Visuals {
    v.panel_fill = p.back;
    v.window_fill = p.panel;
    v.window_stroke = Stroke::new(1.0, p.line);
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(8);
    v.extreme_bg_color = p.field;
    v.faint_bg_color = p.panel;
    v.weak_text_color = Some(p.dim);
    v.hyperlink_color = p.blue;
    v.warn_fg_color = p.orange;
    v.error_fg_color = p.red;
    v.selection.bg_fill = p.cursor;
    v.selection.stroke = Stroke::new(1.0, p.text);
    let w = &mut v.widgets;
    for (state, fill, line) in [
        (&mut w.noninteractive, p.panel, p.line),
        (&mut w.inactive, p.hover, p.line),
        (&mut w.hovered, p.cursor, p.faint),
        (&mut w.active, p.cursor, p.dim),
        (&mut w.open, p.hover, p.line),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(1.0, line);
        state.fg_stroke = Stroke::new(1.0, p.text);
        state.corner_radius = CornerRadius::same(6);
        state.expansion = 0.0;
    }
    v
}

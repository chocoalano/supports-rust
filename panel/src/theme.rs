//! Warna dan gaya jendela, untuk tema terang dan gelap (mengikuti sistem).

use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Margin, Stroke, TextStyle, Theme, vec2,
};

#[derive(Clone, Copy)]
pub struct Palette {
    pub page: Color32,
    pub surface: Color32,
    pub ink: Color32,
    pub muted: Color32,
    pub hairline: Color32,
    /// Warna mengikuti subjek: layanan selalu biru, komputer selalu jingga.
    pub service: Color32,
    pub system: Color32,
    pub accent: Color32,
    /// Warna status hanya untuk status, selalu disertai tulisan.
    pub good: Color32,
    pub warning: Color32,
    pub critical: Color32,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

// Pasangan service/system sudah lolos pemeriksaan buta warna untuk kedua tema.
pub const LIGHT: Palette = Palette {
    page: rgb(0xf5f6f8),
    surface: rgb(0xffffff),
    ink: rgb(0x191919),
    muted: rgb(0x666666),
    hairline: rgb(0xe3e5e9),
    service: rgb(0x257de0),
    system: rgb(0xf47230),
    accent: rgb(0x1b64be),
    good: rgb(0x0aac23),
    warning: rgb(0xfbb315),
    critical: rgb(0xdc3c3d),
};

pub const DARK: Palette = Palette {
    page: rgb(0x0f0f10),
    surface: rgb(0x191919),
    ink: rgb(0xefefef),
    muted: rgb(0x9c9c9c),
    hairline: rgb(0x303030),
    service: rgb(0x338ced),
    system: rgb(0xe76624),
    accent: rgb(0x2370cd),
    good: rgb(0x0aac23),
    warning: rgb(0xfbb315),
    critical: rgb(0xeb6263),
};

pub fn palette(ui: &egui::Ui) -> &'static Palette {
    of(ui.visuals().dark_mode)
}

pub fn palette_of(ctx: &egui::Context) -> &'static Palette {
    of(ctx.theme() == Theme::Dark)
}

fn of(dark: bool) -> &'static Palette {
    if dark { &DARK } else { &LIGHT }
}

pub fn card(ui: &egui::Ui) -> egui::Frame {
    let p = palette(ui);
    egui::Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.hairline))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(14, 12))
}

/// Tombol aksi utama.
pub fn primary(ui: &egui::Ui, text: &str) -> egui::Button<'static> {
    egui::Button::new(egui::RichText::new(text.to_owned()).color(Color32::WHITE))
        .fill(palette(ui).accent)
        .min_size(vec2(84.0, 32.0))
}

pub fn apply(ctx: &egui::Context) {
    for (theme, p) in [(Theme::Light, &LIGHT), (Theme::Dark, &DARK)] {
        ctx.style_mut_of(theme, |style| {
            let visuals = &mut style.visuals;
            visuals.panel_fill = p.page;
            visuals.window_fill = p.surface;
            visuals.extreme_bg_color = p.surface;
            visuals.weak_text_color = Some(p.muted);
            visuals.selection.bg_fill = p.accent;
            visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);
            visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.hairline);
            for widget in [
                &mut visuals.widgets.noninteractive,
                &mut visuals.widgets.inactive,
                &mut visuals.widgets.hovered,
                &mut visuals.widgets.active,
                &mut visuals.widgets.open,
            ] {
                widget.fg_stroke.color = p.ink;
                widget.corner_radius = CornerRadius::same(7);
            }
            style.spacing.item_spacing = vec2(8.0, 8.0);
            style.spacing.button_padding = vec2(12.0, 6.0);
            style.spacing.interact_size.y = 28.0;
            for (name, size, family) in [
                (TextStyle::Heading, 18.0, FontFamily::Proportional),
                (TextStyle::Body, 14.0, FontFamily::Proportional),
                (TextStyle::Button, 14.0, FontFamily::Proportional),
                (TextStyle::Small, 12.0, FontFamily::Proportional),
                (TextStyle::Monospace, 12.5, FontFamily::Monospace),
            ] {
                style.text_styles.insert(name, FontId::new(size, family));
            }
        });
    }
}

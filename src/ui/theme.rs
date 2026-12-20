//! Colours, rounding and widget styling for the light and dark themes.

use eframe::egui::{self, Color32, CornerRadius, FontId, Shadow, Stroke, TextStyle, Visuals};

/// Named colours used across the UI. Copy it into a local at the start of each frame.
#[derive(Clone, Copy)]
pub struct Palette {
    /// Window background behind the transcript.
    pub panel: Color32,
    /// Top bar, input dock, task list, and cards.
    pub surface: Color32,
    /// Input field, buttons, and notice pills.
    pub raised: Color32,
    pub border: Color32,
    pub text: Color32,
    pub weak: Color32,
    pub accent: Color32,
    pub user_bubble: Color32,
    pub success: Color32,
    pub danger: Color32,
    pub info: Color32,
}

/// Corner radius shared by buttons, inputs and cards.
pub const RADIUS: u8 = 10;

pub fn palette(light: bool) -> Palette {
    if light {
        Palette {
            panel: rgb(246, 244, 239),
            surface: rgb(255, 255, 255),
            raised: rgb(239, 236, 229),
            border: rgb(222, 218, 209),
            text: rgb(35, 33, 30),
            weak: rgb(112, 108, 100),
            accent: rgb(201, 100, 66),
            user_bubble: rgb(234, 229, 218),
            success: rgb(38, 140, 88),
            danger: rgb(198, 56, 56),
            info: rgb(54, 104, 191),
        }
    } else {
        Palette {
            panel: rgb(16, 17, 21),
            surface: rgb(25, 27, 33),
            raised: rgb(35, 38, 46),
            border: rgb(47, 51, 61),
            text: rgb(232, 233, 238),
            weak: rgb(138, 145, 162),
            accent: rgb(217, 119, 87),
            user_bubble: rgb(41, 46, 60),
            success: rgb(80, 196, 140),
            danger: rgb(232, 90, 90),
            info: rgb(124, 164, 250),
        }
    }
}

/// Installs the palette and spacing into the egui context.
pub fn apply(ctx: &egui::Context, light: bool) {
    let p = palette(light);
    let mut v = if light {
        Visuals::light()
    } else {
        Visuals::dark()
    };
    v.panel_fill = p.panel;
    v.window_fill = p.surface;
    v.window_stroke = Stroke::new(1.0, p.border);
    v.window_corner_radius = CornerRadius::same(14);
    v.extreme_bg_color = p.raised;
    v.weak_text_color = Some(p.weak);
    v.hyperlink_color = p.accent;
    v.selection.bg_fill = with_alpha(p.accent, 0.35);
    v.selection.stroke = Stroke::new(1.0, p.accent);

    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);

    let radius = CornerRadius::same(RADIUS);
    for widget in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        widget.corner_radius = radius;
    }

    v.widgets.inactive.weak_bg_fill = p.raised;
    v.widgets.inactive.bg_fill = p.raised;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);

    // Hover: a faint accent wash and a 1px lift (expansion) so buttons feel responsive.
    let hover = blend(p.raised, p.accent, 0.18);
    v.widgets.hovered.weak_bg_fill = hover;
    v.widgets.hovered.bg_fill = hover;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, with_alpha(p.accent, 0.7));
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.hovered.expansion = 1.0;

    let pressed = blend(p.raised, p.accent, 0.32);
    v.widgets.active.weak_bg_fill = pressed;
    v.widgets.active.bg_fill = pressed;
    v.widgets.active.bg_stroke = Stroke::new(1.0, p.accent);
    v.widgets.active.fg_stroke = Stroke::new(1.0, p.text);

    v.window_shadow = card_shadow(light, 1.0);

    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(10.0, 10.0);
        s.spacing.button_padding = egui::vec2(14.0, 7.0);
        s.text_styles
            .insert(TextStyle::Body, FontId::proportional(15.0));
        s.text_styles
            .insert(TextStyle::Button, FontId::proportional(14.0));
        s.text_styles
            .insert(TextStyle::Small, FontId::proportional(12.0));
        s.text_styles
            .insert(TextStyle::Heading, FontId::proportional(20.0));
        s.text_styles
            .insert(TextStyle::Monospace, FontId::monospace(13.0));
    });
}

/// A soft drop shadow for floating cards. `strength` scales its opacity (1.0 = normal).
pub fn card_shadow(light: bool, strength: f32) -> Shadow {
    let alpha = if light { 26.0 } else { 110.0 } * strength;
    Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(alpha.clamp(0.0, 255.0) as u8),
    }
}

fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// `color` with its opacity set to `alpha` (0.0 to 1.0).
pub fn with_alpha(color: Color32, alpha: f32) -> Color32 {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a)
}

/// Linear blend of two opaque colours; `t = 0` gives `a`, `t = 1` gives `b`.
pub fn blend(a: Color32, b: Color32, t: f32) -> Color32 {
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

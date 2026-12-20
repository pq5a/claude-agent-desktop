//! Motion helpers: easing curves, the typewriter text renderer, and the Windows animation setting.

use eframe::egui::{
    self, epaint::text::cursor::CCursor, Color32, CornerRadius, FontId, RichText, Sense,
};

use super::theme::{blend, with_alpha};

/// A solid button that lifts on hover and presses in to 97% scale, like a physical key.
/// With `motion` off it snaps to the final state. Check the result with `.clicked()`.
pub fn press_button(
    ui: &mut egui::Ui,
    label: &str,
    fill: Color32,
    enabled: bool,
    motion: bool,
) -> egui::Response {
    let text_color = if enabled {
        Color32::WHITE
    } else {
        with_alpha(Color32::WHITE, 0.5)
    };
    let galley =
        ui.painter()
            .layout_no_wrap(label.to_string(), FontId::proportional(14.0), text_color);
    let size = (galley.size() + egui::vec2(28.0, 12.0)).max(egui::vec2(72.0, 34.0));
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);

    let ctx = ui.ctx().clone();
    let (hover, press) = if motion {
        (
            ctx.animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.14),
            ctx.animate_bool_with_time(
                response.id.with("press"),
                response.is_pointer_button_down_on(),
                0.06,
            ),
        )
    } else {
        (
            f32::from(u8::from(response.hovered())),
            f32::from(u8::from(response.is_pointer_button_down_on())),
        )
    };

    // Hover lifts 2px; pressing scales the body to 97%.
    let center = rect.center() + egui::vec2(0.0, -2.0 * hover);
    let body = egui::Rect::from_center_size(center, rect.size() * (1.0 - 0.03 * press));
    let painter = ui.painter();
    if enabled && hover > 0.0 {
        painter.rect_filled(
            body.translate(egui::vec2(0.0, 3.0)).expand(1.0),
            CornerRadius::same(11),
            with_alpha(Color32::BLACK, 0.2 * hover),
        );
    }
    let base = if enabled {
        blend(fill, Color32::WHITE, 0.12 * hover)
    } else {
        with_alpha(fill, 0.45)
    };
    painter.rect_filled(body, CornerRadius::same(10), base);
    painter.galley(center - galley.size() / 2.0, galley, text_color);
    response
}

/// Entrance timing copied from serpantinum's `AnimatedCharField`: each character scales in on an
/// OutBack curve (overshoot 3.2), drops 10px, and fades in over 150ms, all within 420ms.
pub const ENTER_SECS: f64 = 0.42;
const FADE_SECS: f64 = 0.15;
pub const ENTER_OVERSHOOT: f32 = 3.2;
pub const ENTER_DROP: f32 = 10.0;
/// Delay between the characters of a whole message that enters at once, in seconds.
const STAGGER_SECS: f64 = 0.012;
/// The longest a whole message's stagger can take. Keeps long messages from crawling in.
const STAGGER_CAP_SECS: f64 = 0.8;
/// How long a transcript item may still be animating, so the window keeps repainting.
pub const ITEM_SECS: f64 = ENTER_SECS + STAGGER_CAP_SECS;

/// Fraction of `duration` elapsed since `start`, clamped to 0..=1.
/// A `start` of negative infinity counts as long finished.
pub fn progress(now: f64, start: f64, duration: f64) -> f32 {
    (((now - start) / duration) as f32).clamp(0.0, 1.0)
}

pub fn ease_out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// Back-out easing with a chosen overshoot. Matches Qt's `Easing.OutBack`.
pub fn back_out_with(t: f32, overshoot: f32) -> f32 {
    let u = t.clamp(0.0, 1.0) - 1.0;
    1.0 + (overshoot + 1.0) * u.powi(3) + overshoot * u.powi(2)
}

/// Smooth 0..=1 oscillation for pulsing indicators.
pub fn pulse(now: f64, speed: f64) -> f32 {
    0.5 + 0.5 * (now * speed).sin() as f32
}

/// Draws `text` as a typewriter. `times[i]` is when character `i` was revealed; characters
/// revealed less than `ENTER_SECS` ago enter individually with the input-field motion. Older characters
/// are laid out as whole words, so long messages stay cheap to draw.
pub fn typewriter(
    ui: &mut egui::Ui,
    text: &str,
    times: &[f64],
    now: f64,
    font: &FontId,
    color: Color32,
    caret: Option<Color32>,
) {
    let lines: Vec<&str> = text.split('\n').collect();
    let last = lines.len() - 1;
    let mut start = 0usize;
    for (n, line) in lines.iter().enumerate() {
        let is_last = n == last;
        if line.is_empty() && !is_last {
            ui.add_space(font.size * 0.9);
        } else {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                for (offset, token) in tokens(line) {
                    draw_token(ui, &token, start + offset, times, now, font, color);
                }
                if let (true, Some(c)) = (is_last, caret) {
                    ui.label(RichText::new("▍").font(font.clone()).color(c));
                }
            });
        }
        start += line.chars().count() + 1;
    }
}

/// Splits a line into alternating word and whitespace runs, with each run's char offset.
fn tokens(line: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut buf_start = 0usize;
    let mut buf_ws = false;
    for (i, ch) in line.chars().enumerate() {
        let ws = ch.is_whitespace();
        if !buf.is_empty() && ws != buf_ws {
            out.push((buf_start, std::mem::take(&mut buf)));
        }
        if buf.is_empty() {
            buf_start = i;
            buf_ws = ws;
        }
        buf.push(ch);
    }
    if !buf.is_empty() {
        out.push((buf_start, buf));
    }
    out
}

fn draw_token(
    ui: &mut egui::Ui,
    token: &str,
    start: usize,
    times: &[f64],
    now: f64,
    font: &FontId,
    color: Color32,
) {
    let painter = ui.painter().clone();
    // One layout per token. Its cursor positions give every glyph's x, so no prefix is re-laid out.
    let whole = painter.layout_no_wrap(token.to_string(), font.clone(), color);
    let (rect, _) = ui.allocate_exact_size(whole.size(), Sense::hover());
    let fresh = token
        .chars()
        .enumerate()
        .any(|(j, _)| times.get(start + j).is_some_and(|t| now - t < ENTER_SECS));
    if !fresh {
        painter.galley(rect.min, whole, color);
        return;
    }

    // Fresh characters are drawn one by one, each exactly once. Settled ones sit in their slot.
    for (j, ch) in token.chars().enumerate() {
        if ch.is_whitespace() {
            continue;
        }
        let x = whole.pos_from_cursor(CCursor::new(j)).min.x;
        let slot_w = whole.pos_from_cursor(CCursor::new(j + 1)).min.x - x;
        let (scale, drop, alpha) = match times.get(start + j) {
            Some(&t) => {
                let p = progress(now, t, ENTER_SECS);
                let grow = back_out_with(p, ENTER_OVERSHOOT);
                let settle = back_out_with(p, ENTER_OVERSHOOT * 0.8);
                let fade = ease_out_cubic(progress(now, t, FADE_SECS));
                (0.3 + 0.7 * grow, ENTER_DROP * (1.0 - settle), fade)
            }
            None => (1.0, 0.0, 1.0),
        };
        if alpha <= 0.0 {
            continue;
        }
        let size = (font.size * scale).max(0.5);
        let glyph = painter.layout_no_wrap(
            ch.to_string(),
            FontId::new(size, font.family.clone()),
            with_alpha_color(color, alpha),
        );
        // Scale around the slot's centre, so the glyph grows in place rather than from its corner.
        let pos = rect.min
            + egui::vec2(
                x + (slot_w - glyph.size().x) / 2.0,
                (rect.height() - glyph.size().y) / 2.0 + drop,
            );
        painter.galley(pos, glyph, color);
    }
}

/// Shows a whole message as if it were being typed in, starting at `born`. Characters enter
/// in order, each with the same motion as the input field's characters.
pub fn entrance_text(
    ui: &mut egui::Ui,
    text: &str,
    born: f64,
    now: f64,
    font: &FontId,
    color: Color32,
) {
    let n = text.chars().count().max(1);
    let step = STAGGER_SECS.min(STAGGER_CAP_SECS / n as f64);
    let times: Vec<f64> = (0..n).map(|i| born + i as f64 * step).collect();
    typewriter(ui, text, &times, now, font, color, None);
}

pub fn with_alpha_color(color: Color32, alpha: f32) -> Color32 {
    super::theme::with_alpha(color, alpha)
}

/// Whether the OS "Show animations" setting is on. Defaults to true if it cannot be read.
#[cfg(windows)]
pub fn windows_animations_enabled() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION,
    };
    let mut enabled: i32 = 1;
    // SAFETY: SPI_GETCLIENTAREAANIMATION writes one BOOL (a 32-bit int) into the buffer we pass.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&mut enabled as *mut i32).cast(),
            0,
        )
    };
    ok == 0 || enabled != 0
}

#[cfg(not(windows))]
pub fn windows_animations_enabled() -> bool {
    true
}

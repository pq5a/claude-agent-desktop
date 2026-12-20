//! Per-character motion for the input box, matching serpantinum's `AnimatedCharField`.
//! The text editor still handles typing, selection and the caret. Its own text is hidden and
//! this draws each glyph on top, so characters can enter, shift and leave as they do in the
//! search bar.

use eframe::egui::{self, epaint::text::cursor::CCursor, Color32, FontId, Pos2, Vec2};

use super::anim::{self, back_out_with, ease_out_cubic, progress};

/// A character that was deleted. It shrinks and falls away where it was.
struct Ghost {
    ch: char,
    pos: Pos2,
    at: f64,
}

/// Qt's `Easing.InBack` with its default overshoot.
fn in_back(t: f32) -> f32 {
    const C1: f32 = 1.70158;
    const C3: f32 = C1 + 1.0;
    C3 * t.powi(3) - C1 * t.powi(2)
}

/// Displaced characters bounce into their new slot over this long (Qt: 250ms, OutBack 1.6).
const SHIFT_SECS: f64 = 0.25;
const SHIFT_OVERSHOOT: f32 = 1.6;
/// Deleted characters leave over this long (Qt: 160ms, with the opacity fade at 90% of it).
const EXIT_SECS: f64 = 0.16;
const FADE_SECS: f64 = 0.15;
const GHOST_LIMIT: usize = 200;

#[derive(Default)]
pub struct CharField {
    /// The text as last drawn.
    chars: Vec<char>,
    /// When each character entered.
    entered: Vec<f64>,
    /// Where each character was drawn last frame, and where it is now.
    pos: Vec<Pos2>,
    /// Offset from its new slot to its old one, and when it started moving.
    moved_from: Vec<Vec2>,
    moved_at: Vec<f64>,
    ghosts: Vec<Ghost>,
}

impl CharField {
    /// Records the new text. `pos_of(i)` gives where character `i` is laid out this frame.
    /// Call it every frame, after the editor has shown the text.
    pub fn sync(&mut self, text: &str, now: f64, pos_of: &dyn Fn(usize) -> Pos2) {
        self.ghosts.retain(|g| now - g.at < EXIT_SECS);
        let new: Vec<char> = text.chars().collect();
        let old = std::mem::take(&mut self.chars);
        let (old_len, new_len) = (old.len(), new.len());

        let mut prefix = 0;
        while prefix < old_len.min(new_len) && old[prefix] == new[prefix] {
            prefix += 1;
        }
        let mut suffix = 0;
        while suffix < old_len - prefix
            && suffix < new_len - prefix
            && old[old_len - 1 - suffix] == new[new_len - 1 - suffix]
        {
            suffix += 1;
        }

        for (o, &ch) in old.iter().enumerate().take(old_len - suffix).skip(prefix) {
            if let Some(&pos) = self.pos.get(o) {
                self.ghosts.push(Ghost { ch, pos, at: now });
            }
        }
        let overflow = self.ghosts.len().saturating_sub(GHOST_LIMIT);
        self.ghosts.drain(..overflow);

        let mut entered = Vec::with_capacity(new_len);
        let mut moved_from = Vec::with_capacity(new_len);
        let mut moved_at = Vec::with_capacity(new_len);
        let mut pos = Vec::with_capacity(new_len);
        for i in 0..new_len {
            let here = pos_of(i);
            // The old character this one came from, if it was not typed just now.
            let from = if i < prefix {
                Some(i)
            } else if i >= new_len - suffix {
                Some(i + old_len - new_len)
            } else {
                None
            };
            match from {
                Some(o) if o < old_len => {
                    entered.push(self.entered.get(o).copied().unwrap_or(f64::NEG_INFINITY));
                    let before = self.pos.get(o).copied().unwrap_or(here);
                    let delta = before - here;
                    if delta.length() > 0.5 {
                        moved_from.push(delta);
                        moved_at.push(now);
                    } else {
                        moved_from.push(self.moved_from.get(o).copied().unwrap_or(Vec2::ZERO));
                        moved_at.push(self.moved_at.get(o).copied().unwrap_or(f64::NEG_INFINITY));
                    }
                }
                _ => {
                    entered.push(now);
                    moved_from.push(Vec2::ZERO);
                    moved_at.push(f64::NEG_INFINITY);
                }
            }
            pos.push(here);
        }

        self.chars = new;
        self.entered = entered;
        self.moved_from = moved_from;
        self.moved_at = moved_at;
        self.pos = pos;
    }

    /// Whether anything is still moving, so the window should keep repainting.
    pub fn is_animating(&self, now: f64) -> bool {
        self.entered.iter().any(|&t| now - t < anim::ENTER_SECS)
            || self.moved_at.iter().any(|&t| now - t < SHIFT_SECS)
            || self.ghosts.iter().any(|g| now - g.at < EXIT_SECS)
    }

    /// Draws every character and every departing one. Call after `sync`.
    pub fn draw(&self, painter: &egui::Painter, now: f64, font: &FontId, color: Color32) {
        for (i, &ch) in self.chars.iter().enumerate() {
            if ch.is_whitespace() {
                continue;
            }
            let Some(&here) = self.pos.get(i) else {
                continue;
            };
            let shift = self.moved_from.get(i).copied().unwrap_or(Vec2::ZERO)
                * (1.0
                    - back_out_with(progress(now, self.moved_at[i], SHIFT_SECS), SHIFT_OVERSHOOT));
            let enter_t = self.entered[i];
            let p = progress(now, enter_t, anim::ENTER_SECS);
            if p >= 1.0 {
                painter.galley(
                    here + shift,
                    painter.layout_no_wrap(ch.to_string(), font.clone(), color),
                    color,
                );
                continue;
            }
            // Entering: grow from 30% on an overshooting curve, drop in, and fade up.
            let grow = back_out_with(p, anim::ENTER_OVERSHOOT);
            let scale = 0.3 + 0.7 * grow;
            let drop = anim::ENTER_DROP * (1.0 - back_out_with(p, anim::ENTER_OVERSHOOT * 0.8));
            let alpha = ease_out_cubic(progress(now, enter_t, FADE_SECS));
            if alpha <= 0.0 {
                continue;
            }
            let base = painter.layout_no_wrap(ch.to_string(), font.clone(), color);
            let glyph = painter.layout_no_wrap(
                ch.to_string(),
                FontId::new((font.size * scale).max(0.5), font.family.clone()),
                anim::with_alpha_color(color, alpha),
            );
            // Grow around the slot's centre.
            let centre_offset = (base.size() - glyph.size()) / 2.0;
            painter.galley(
                here + shift + centre_offset + Vec2::new(0.0, drop),
                glyph,
                color,
            );
        }

        for ghost in &self.ghosts {
            let p = progress(now, ghost.at, EXIT_SECS);
            let scale = (1.0 - 0.7 * in_back(p)).max(0.1);
            let drop = -8.0 * p.powi(3);
            let alpha = 1.0 - p.powi(3);
            let base = painter.layout_no_wrap(ghost.ch.to_string(), font.clone(), color);
            let glyph = painter.layout_no_wrap(
                ghost.ch.to_string(),
                FontId::new((font.size * scale).max(0.5), font.family.clone()),
                anim::with_alpha_color(color, alpha),
            );
            let centre_offset = (base.size() - glyph.size()) / 2.0;
            painter.galley(
                ghost.pos + centre_offset + Vec2::new(0.0, drop),
                glyph,
                color,
            );
        }
    }
}

/// Position of character `index` in a galley placed at `origin`.
pub fn galley_pos(galley: &egui::Galley, origin: Pos2, index: usize) -> Pos2 {
    galley
        .pos_from_cursor(CCursor::new(index))
        .translate(origin.to_vec2())
        .min
}

//! Colours, taken from Plexo's design (`design-preview/downloads.html`).

use eframe::egui::Color32;

#[derive(Clone, Copy)]
pub struct Pal {
    pub dark: bool,
    pub ink: Color32,
    pub muted: Color32,
    pub faint: Color32,
    pub line: Color32,
    pub bg: Color32,
    pub card: Color32,
    pub seg: Color32,
    pub seg_on: Color32,
    pub track: Color32,
    pub button: Color32,
    pub button_ink: Color32,
    /// The frosted cards on the hero panel.
    pub strip: Color32,
    pub sheet: Color32,
    pub sheet_field: Color32,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub const WEB: Color32 = rgb(0x3b74e0);
pub const WEB_GRADIENT: [Color32; 3] = [rgb(0x2753c4), rgb(0x3b74e0), rgb(0x5ea2f0)];
pub const WARN: Color32 = rgb(0xe5401f);

impl Pal {
    pub fn light() -> Self {
        Self {
            dark: false,
            ink: rgb(0x17181b),
            muted: rgb(0x6a6b6f),
            faint: rgb(0xb9bbbf),
            line: Color32::from_black_alpha(23),
            bg: Color32::WHITE,
            card: Color32::WHITE,
            seg: rgb(0xf2f2f1),
            seg_on: Color32::WHITE,
            track: rgb(0xeeedea),
            button: rgb(0x17181b),
            button_ink: Color32::WHITE,
            strip: Color32::from_white_alpha(140),
            sheet: Color32::WHITE,
            sheet_field: rgb(0xf3f2ef),
        }
    }

    pub fn dark() -> Self {
        Self {
            dark: true,
            ink: rgb(0xececec),
            muted: rgb(0x8a8c92),
            faint: rgb(0x5c5d61),
            line: Color32::from_white_alpha(28),
            bg: Color32::BLACK,
            card: rgb(0x0d0d0f),
            seg: rgb(0x161618),
            seg_on: rgb(0x2a2b2e),
            track: rgb(0x1f2023),
            button: rgb(0xececec),
            button_ink: Color32::BLACK,
            strip: Color32::from_white_alpha(14),
            sheet: rgb(0x0d0d0f),
            sheet_field: rgb(0x18181a),
        }
    }
}

/// What the hero panel is showing; it picks the glow at the bottom.
#[derive(Clone, Copy, PartialEq)]
pub enum Situation {
    Empty,
    Downloading,
    Paused,
    Error,
}

/// The two glow colours (`--g1`, `--g2` in the design).
pub fn glow(sit: Situation, dark: bool) -> (Color32, Color32) {
    match sit {
        Situation::Downloading => (rgb(0x3d7be0), rgb(0x1c48a8)),
        Situation::Paused => (rgb(0xa7a8ac), rgb(0x6d6e72)),
        Situation::Error => (rgb(0xd39283), rgb(0xa35a4b)),
        Situation::Empty if dark => (Color32::BLACK, Color32::BLACK),
        Situation::Empty => (rgb(0xeeece9), rgb(0xeeece9)),
    }
}

/// The hero background: flat at the top, the glow rising from the bottom.
pub fn hero_stops(g1: Color32, g2: Color32, dark: bool) -> [(f32, Color32); 5] {
    use crate::anim::mix;
    if dark {
        let k = Color32::BLACK;
        [(0.0, k), (0.5, k), (0.68, mix(k, g2, 0.14)), (0.88, mix(k, g2, 0.5)), (1.0, mix(k, g1, 0.62))]
    } else {
        let base = rgb(0xeeece9);
        [(0.0, rgb(0xf2f0ed)), (0.48, base), (0.64, mix(base, g1, 0.22)), (0.84, g1), (1.0, g2)]
    }
}

fn hsl(hue: f64, sat: f64, light: f64) -> Color32 {
    let c = (1.0 - (2.0 * light - 1.0).abs()) * sat;
    let h = hue.rem_euclid(360.0) / 60.0;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = light - c / 2.0;
    Color32::from_rgb(((r + m) * 255.0) as u8, ((g + m) * 255.0) as u8, ((b + m) * 255.0) as u8)
}

/// Standby: the glow walks slowly round the colour wheel, one lap every 40 s
/// (`hero-hue` in the released app).
pub fn idle_glow(seconds: f64) -> (Color32, Color32) {
    let turn = seconds / 40.0 * 360.0;
    (hsl(10.0 + turn, 0.72, 0.54), hsl(28.0 + turn, 0.74, 0.38))
}

/// Text colours that follow the background they sit on. The side panel's glow runs from
/// near-white to a saturated colour (and changes colour), so a fixed grey is readable at the
/// top and lost at the bottom. This samples the panel's gradient where the text is and picks
/// black or white at the lowest strength that still meets a reading contrast.
#[derive(Clone, Copy)]
pub struct Tone {
    stops: [(f32, Color32); 5],
    top: f32,
    height: f32,
}

fn luminance(c: Color32) -> f32 {
    let lin = |v: u8| {
        let v = v as f32 / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
}

pub fn contrast(a: Color32, b: Color32) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

impl Tone {
    pub fn new(stops: [(f32, Color32); 5], rect: eframe::egui::Rect) -> Self {
        Self { stops, top: rect.top(), height: rect.height().max(1.0) }
    }

    /// The panel's colour at height `y`.
    pub fn under(&self, y: f32) -> Color32 {
        let t = ((y - self.top) / self.height).clamp(0.0, 1.0);
        for pair in self.stops.windows(2) {
            if t <= pair[1].0 {
                let k = (t - pair[0].0) / (pair[1].0 - pair[0].0).max(1e-4);
                return crate::anim::mix(pair[0].1, pair[1].1, k.clamp(0.0, 1.0));
            }
        }
        self.stops[4].1
    }

    fn pick(&self, y: f32, want: f32) -> Color32 {
        let bg = self.under(y);
        let base = if contrast(bg, Color32::WHITE) >= contrast(bg, Color32::BLACK) { Color32::WHITE } else { Color32::BLACK };
        // The lightest touch that still reads; full strength if even that falls short.
        for step in 4..=10 {
            let c = crate::anim::mix(bg, base, step as f32 / 10.0);
            if contrast(bg, c) >= want {
                return c;
            }
        }
        base
    }

    /// Secondary text (labels, captions).
    pub fn soft(&self, y: f32) -> Color32 {
        self.pick(y, 4.6)
    }

    /// Primary text (values).
    pub fn strong(&self, y: f32) -> Color32 {
        self.pick(y, 11.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_on_the_glow_always_meets_reading_contrast() {
        for dark in [false, true] {
            for sit in [Situation::Empty, Situation::Downloading, Situation::Paused, Situation::Error] {
                let (g1, g2) = glow(sit, dark);
                let tone = Tone::new(hero_stops(g1, g2, dark), eframe::egui::Rect::from_min_size(eframe::egui::pos2(0.0, 0.0), eframe::egui::vec2(372.0, 720.0)));
                for y in (0..720).step_by(8) {
                    let y = y as f32;
                    let bg = tone.under(y);
                    let best = contrast(bg, Color32::WHITE).max(contrast(bg, Color32::BLACK));
                    assert!(best >= 4.5, "no readable colour exists at {y}, dark {dark}: {best}");
                    assert!(contrast(bg, tone.soft(y)) >= 4.5, "soft text at {y}, dark {dark}");
                    // On a mid-tone neither black nor white reaches 7:1; strong text must then be the better of the two.
                    assert!(contrast(bg, tone.strong(y)) >= best.min(7.0) - 0.01, "strong text at {y}, dark {dark}");
                }
            }
        }
    }

    #[test]
    fn list_greys_meet_reading_contrast() {
        for pal in [Pal::light(), Pal::dark()] {
            assert!(contrast(pal.bg, pal.muted) >= 4.5);
            assert!(contrast(pal.card, pal.muted) >= 4.5);
        }
    }
}

/// The darker partner of a glow colour (the foot of the panel).
pub fn deeper(c: Color32) -> Color32 {
    crate::anim::mix(c, Color32::from_rgb(8, 10, 40), 0.42)
}

/// The colour at `u` (0 to 1 across the panel) when the running colours are laid side by
/// side, each as wide as its share, and blended into one another.
pub fn share_color(shares: &[(Color32, f32)], u: f32) -> Color32 {
    let total: f32 = shares.iter().map(|s| s.1).sum::<f32>().max(1e-3);
    // Each colour is at its purest in the middle of its stretch.
    let mut start = 0.0;
    let centres: Vec<(f32, Color32)> = shares
        .iter()
        .map(|(c, n)| {
            let mid = (start + n / 2.0) / total;
            start += n;
            (mid, *c)
        })
        .collect();
    let Some(first) = centres.first() else { return Color32::TRANSPARENT };
    if u <= first.0 {
        return first.1;
    }
    for pair in centres.windows(2) {
        if u <= pair[1].0 {
            let k = crate::anim::ease_in_out((u - pair[0].0) / (pair[1].0 - pair[0].0).max(1e-4));
            return crate::anim::mix(pair[0].1, pair[1].1, k);
        }
    }
    centres[centres.len() - 1].1
}

/// The panel's background: flat at the top, the glow rising from the bottom, as `hero_stops`
/// has it, but the glow's colour may change across the width (`cols`, evenly spaced). With
/// `stir` (the time), the colours drift and breathe a little, like slow smoke.
pub fn glow_mesh(p: &eframe::egui::Painter, rect: eframe::egui::Rect, cols: &[Color32], dark: bool, stir: Option<f64>) {
    use eframe::egui::{pos2, Mesh, Shape};
    const ROWS: [f32; 10] = [0.0, 0.48, 0.56, 0.64, 0.70, 0.76, 0.82, 0.88, 0.94, 1.0];
    const ACROSS: usize = 20;
    let tau = std::f32::consts::TAU;
    // One slow turn every `LOOP` seconds; everything below moves by whole turns of it, so the
    // motion comes back exactly to where it began and goes round again with no jump.
    const LOOP: f64 = 48.0;
    let turn = stir.map_or(0.0, |s| ((s % LOOP) / LOOP) as f32 * tau);
    let at = |u: f32| {
        let x = u.clamp(0.0, 1.0) * (cols.len() - 1) as f32;
        let i = (x.floor() as usize).min(cols.len() - 2);
        crate::anim::mix(cols[i], cols[i + 1], x - i as f32)
    };
    let mut mesh = Mesh::default();
    for (r, fy) in ROWS.iter().enumerate() {
        for c in 0..=ACROSS {
            let fx = c as f32 / ACROSS as f32;
            let (mut u, mut light) = (fx, 0.0);
            if stir.is_some() {
                // The colours are carried round a small circle, a wave runs through them once
                // per turn, and a soft light and shade goes round twice.
u += 0.16 * (turn + tau * 0.8 * fy).sin() + 0.08 * (tau * 1.6 * fx - turn).sin() + 0.05 * (tau * 2.3 * fy + 2.0 * turn).sin();
                light = 0.08 * (tau * (1.1 * fx + 0.9 * fy) + 2.0 * turn).sin() * (tau * 0.4 * fx - turn).cos();
            }
            let mut g1 = at(u);
            g1 = if light >= 0.0 { crate::anim::mix(g1, Color32::WHITE, light) } else { crate::anim::mix(g1, Color32::BLACK, -light) };
            let stops = hero_stops(g1, deeper(g1), dark);
            let mut color = stops[stops.len() - 1].1;
            for pair in stops.windows(2) {
                if *fy <= pair[1].0 {
                    color = crate::anim::mix(pair[0].1, pair[1].1, ((fy - pair[0].0) / (pair[1].0 - pair[0].0).max(1e-4)).clamp(0.0, 1.0));
                    break;
                }
            }
            mesh.colored_vertex(pos2(rect.left() + rect.width() * fx, rect.top() + rect.height() * fy), color);
            if r > 0 && c > 0 {
                let w = ACROSS as u32 + 1;
                let b = r as u32 * w + c as u32;
                mesh.add_triangle(b - w - 1, b - w, b - 1);
                mesh.add_triangle(b - w, b - 1, b);
            }
        }
    }
    p.add(Shape::mesh(mesh));
}

/// The one colour the running colours make together, by how many downloads wear each.
pub fn blend(shares: &[(Color32, f32)]) -> Color32 {
    let total: f32 = shares.iter().map(|s| s.1).sum::<f32>().max(1e-3);
    let sum = shares.iter().fold([0.0f32; 3], |acc, (c, n)| [acc[0] + c.r() as f32 * n, acc[1] + c.g() as f32 * n, acc[2] + c.b() as f32 * n]);
    Color32::from_rgb((sum[0] / total) as u8, (sum[1] / total) as u8, (sum[2] / total) as u8)
}

/// The colour at `phase` (0 to 1, going round) when the running colours take turns: each
/// holds for a stretch as long as its share, and melts into the next one, the last into the first.
pub fn cycle_color(shares: &[(Color32, f32)], phase: f32) -> Color32 {
    let total: f32 = shares.iter().map(|s| s.1).sum::<f32>().max(1e-3);
    let mut start = 0.0;
    for (i, (color, n)) in shares.iter().enumerate() {
        let span = n / total;
        if phase < start + span || i == shares.len() - 1 {
            // Held for the first fifth of its stretch; the rest of it is the slow way to the next.
            let k = ((phase - start) / span.max(1e-4) - 0.2) / 0.8;
            let next = shares[(i + 1) % shares.len()].0;
            return crate::anim::mix(*color, next, crate::anim::ease_in_out(k.clamp(0.0, 1.0)));
        }
        start += span;
    }
    Color32::TRANSPARENT
}

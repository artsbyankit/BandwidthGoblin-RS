//! Drawing helpers: text, icons, the cat mark, pills and gradients.

use eframe::egui::{
    self, pos2,
    text::{LayoutJob, TextFormat, TextWrapping},
    vec2, Align2, Color32, FontFamily, FontId, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2,
};

#[derive(Clone, Copy, PartialEq)]
pub enum Weight {
    Thin,
    Light,
    Medium,
    Semi,
    /// Headlines: the same face, bold.
    Display,
}

pub fn font(size: f32, weight: Weight) -> FontId {
    let family = match weight {
        Weight::Medium => FontFamily::Proportional,
        Weight::Thin => FontFamily::Name("thin".into()),
        Weight::Light => FontFamily::Name("light".into()),
        Weight::Semi => FontFamily::Name("semi".into()),
        Weight::Display => FontFamily::Name("display".into()),
    };
    // Small print is set a point larger than the design's figures: easier to read at arm's length.
    FontId::new(if size <= 14.0 { size + 1.0 } else { size }, family)
}

fn galley(p: &Painter, s: &str, size: f32, weight: Weight, color: Color32, spacing: f32, max_width: f32) -> std::sync::Arc<egui::Galley> {
    let format = TextFormat { font_id: font(size, weight), color, extra_letter_spacing: spacing, ..Default::default() };
    let mut job = LayoutJob::single_section(s.to_owned(), format);
    job.wrap = TextWrapping { max_width, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    p.layout_job(job)
}

/// One line of text; returns the box it took.
pub fn text(p: &Painter, pos: Pos2, anchor: Align2, s: &str, size: f32, weight: Weight, color: Color32) -> Rect {
    text_ex(p, pos, anchor, s, size, weight, color, 0.0, f32::INFINITY)
}

/// One line with letter spacing and a maximum width (longer text ends in "…").
#[allow(clippy::too_many_arguments)]
pub fn text_ex(p: &Painter, pos: Pos2, anchor: Align2, s: &str, size: f32, weight: Weight, color: Color32, spacing: f32, max_width: f32) -> Rect {
    let g = galley(p, s, size, weight, color, spacing, max_width);
    let rect = seat(p, anchor, anchor.anchor_size(pos, g.size()), size, weight);
    p.galley(rect.min, g, color);
    rect
}

/// The height of Inter's capitals, as a part of the font size.
const CAPITALS: f32 = 0.727;

/// How far below the middle of its line the capitals of a font sit, in points. A line's box
/// has room for accents and tails, so its middle is not the middle of the letters the eye
/// sees; text centred by its box looks low in a button or beside an icon. Measured up from
/// the baseline: a letter's own box starts at a whole pixel, which can be almost empty.
pub fn sag(p: &Painter, size: f32, weight: Weight) -> f32 {
    let g = galley(p, "H", size, weight, Color32::WHITE, 0.0, f32::INFINITY);
    let Some(placed) = g.rows.first() else { return 0.0 };
    let visuals = &placed.row.visuals;
    let baseline = visuals.mesh.vertices[visuals.glyph_vertex_range.clone()].iter().map(|v| v.pos.y + placed.pos.y).fold(0.0, f32::max);
    if baseline <= 0.0 {
        return 0.0;
    }
    baseline - CAPITALS * font(size, weight).size / 2.0 - g.size().y / 2.0
}

/// Text that is centred on a height is centred by its capitals (see `sag`).
fn seat(p: &Painter, anchor: Align2, rect: Rect, size: f32, weight: Weight) -> Rect {
    if anchor.y() == eframe::egui::Align::Center { rect.translate(vec2(0.0, -sag(p, size, weight))) } else { rect }
}

pub fn measure(p: &Painter, s: &str, size: f32, weight: Weight, spacing: f32) -> Vec2 {
    galley(p, s, size, weight, Color32::WHITE, spacing, f32::INFINITY).size()
}

/// Several lines, wrapped at `width`; returns the height used.
pub fn paragraph(p: &Painter, pos: Pos2, width: f32, s: &str, size: f32, color: Color32) -> f32 {
    let mut job = LayoutJob::single_section(s.to_owned(), TextFormat { font_id: font(size, Weight::Medium), color, line_height: Some(size * 1.45), ..Default::default() });
    job.wrap.max_width = width;
    let g = p.layout_job(job);
    let h = g.size().y;
    p.galley(pos, g, color);
    h
}

pub fn v_gradient(p: &Painter, rect: Rect, stops: &[(f32, Color32)]) {
    let mut mesh = egui::Mesh::default();
    for (i, (t, c)) in stops.iter().enumerate() {
        let y = rect.top() + rect.height() * t;
        mesh.colored_vertex(pos2(rect.left(), y), *c);
        mesh.colored_vertex(pos2(rect.right(), y), *c);
        if i > 0 {
            let b = i as u32 * 2;
            mesh.add_triangle(b - 2, b - 1, b);
            mesh.add_triangle(b - 1, b, b + 1);
        }
    }
    p.add(Shape::mesh(mesh));
}

/// A progress bar: a rounded track with a left-to-right gradient fill.
pub fn bar(p: &Painter, rect: Rect, fraction: f32, track: Color32, colors: &[Color32]) {
    let r = rect.height() / 2.0;
    p.rect_filled(rect, r, track);
    let w = rect.width() * fraction.clamp(0.0, 1.0);
    if w < 0.5 {
        return;
    }
    if w <= rect.height() || colors.len() < 2 {
        p.rect_filled(Rect::from_min_size(rect.min, vec2(w.max(rect.height()), rect.height())), r, colors[colors.len() / 2]);
        return;
    }
    // Round caps in the end colours, the gradient between them.
    let (first, last) = (colors[0], colors[colors.len() - 1]);
    p.circle_filled(pos2(rect.left() + r, rect.center().y), r, first);
    p.circle_filled(pos2(rect.left() + w - r, rect.center().y), r, last);
    let inner = Rect::from_min_max(pos2(rect.left() + r, rect.top()), pos2(rect.left() + w - r, rect.bottom()));
    let mut mesh = egui::Mesh::default();
    for (i, c) in colors.iter().enumerate() {
        let x = inner.left() + inner.width() * i as f32 / (colors.len() - 1) as f32;
        mesh.colored_vertex(pos2(x, inner.top()), *c);
        mesh.colored_vertex(pos2(x, inner.bottom()), *c);
        if i > 0 {
            let b = i as u32 * 2;
            mesh.add_triangle(b - 2, b - 1, b);
            mesh.add_triangle(b - 1, b, b + 1);
        }
    }
    p.add(Shape::mesh(mesh));
}

/// The on/off switch from the design: 28x16, knob slides in 0.2 s.
pub fn switch(p: &Painter, ctx: &egui::Context, id: egui::Id, rect: Rect, on: bool, on_color: Color32, off_color: Color32, knob: Color32) {
    // The knob is thrown across: it stretches on the way, runs a touch past and settles.
    let t = crate::anim::motion(ctx, ("switch", id), on as u8 as f32, crate::anim::Motion::FastSpatial, true);
    p.rect_filled(rect, 8.0, crate::anim::mix(off_color, on_color, t.clamp(0.0, 1.0)));
    let stretch = 4.5 * (std::f32::consts::PI * t.clamp(0.0, 1.0)).sin().max(0.0);
    let cx = rect.left() + 8.0 + 12.0 * t;
    p.rect_filled(Rect::from_center_size(pos2(cx, rect.center().y), vec2(12.0 + stretch, 12.0)), 6.0, knob);
}

pub fn card(p: &Painter, rect: Rect, radius: f32, fill: Color32, line: Color32) {
    p.rect_filled(rect, radius, fill);
    p.rect_stroke(rect, radius, Stroke::new(1.0, line), StrokeKind::Inside);
}

#[derive(Clone, Copy)]
pub enum Icon {
    Wifi,
    Phone,
    Ethernet,
    Hotspot,
    IPhone,
    Android,
    Dongle,
    Lan,
    Router,
    Cellular,
    Globe,
    List,
    Folder,
    Cross,
    Check,
    Plus,
    Sliders,
    Gear,
    Sun,
    Moon,
    Search,
    Chevron,
    Pause,
    Play,
    Retry,
}

/// Line icons on the design's 24x24 grid, drawn `size` points wide around `center`.
pub fn icon(p: &Painter, center: Pos2, size: f32, color: Color32, width: f32, which: Icon) {
    let s = size / 24.0;
    let at = |x: f32, y: f32| pos2(center.x + (x - 12.0) * s, center.y + (y - 12.0) * s);
    let stroke = Stroke::new(width, color);
    let line = |pts: &[(f32, f32)]| {
        p.line(pts.iter().map(|&(x, y)| at(x, y)).collect(), stroke);
    };
    match which {
        Icon::Wifi => {
            for radius in [4.5f32, 9.0, 13.5] {
                let pts = (0..=10)
                    .map(|i| {
                        let a = (-135.0 + 9.0 * i as f32).to_radians();
                        at(12.0 + radius * a.cos(), 19.0 + radius * a.sin())
                    })
                    .collect();
                p.line(pts, stroke);
            }
            p.circle_filled(at(12.0, 19.0), width * 0.8, color);
        }
        Icon::Phone => {
            p.rect_stroke(Rect::from_min_max(at(7.5, 3.0), at(16.5, 21.0)), 2.5 * s, stroke, StrokeKind::Middle);
            line(&[(10.8, 6.0), (13.2, 6.0)]);
        }
        Icon::Ethernet => {
            p.rect_stroke(Rect::from_min_max(at(4.0, 5.0), at(20.0, 15.0)), 2.0 * s, stroke, StrokeKind::Middle);
            line(&[(12.0, 15.0), (12.0, 19.0)]);
            line(&[(7.0, 19.0), (17.0, 19.0)]);
        }
        Icon::Hotspot => {
            // A dot sending out to both sides.
            p.circle_filled(at(12.0, 12.0), 1.9 * s, color);
            for radius in [5.0f32, 9.0] {
                for facing in [0.0f32, 180.0] {
                    let pts = (0..=10).map(|i| { let a = (facing - 48.0 + 9.6 * i as f32).to_radians(); at(12.0 + radius * a.cos(), 12.0 + radius * a.sin()) }).collect();
                    p.line(pts, stroke);
                }
            }
        }
        Icon::IPhone => {
            // Rounder corners, the island at the top and the bar at the foot.
            p.rect_stroke(Rect::from_min_max(at(7.0, 2.5), at(17.0, 21.5)), 3.2 * s, stroke, StrokeKind::Middle);
            line(&[(10.6, 5.6), (13.4, 5.6)]);
            line(&[(10.4, 18.8), (13.6, 18.8)]);
        }
        Icon::Android => {
            // Squarer corners and a single camera dot.
            p.rect_stroke(Rect::from_min_max(at(7.0, 2.5), at(17.0, 21.5)), 1.8 * s, stroke, StrokeKind::Middle);
            p.circle_filled(at(12.0, 5.8), 1.1 * s, color);
        }
        Icon::Dongle => {
            // A USB stick: the body, and the plug with its two contacts.
            p.rect_stroke(Rect::from_min_max(at(7.5, 9.5), at(16.5, 21.0)), 2.0 * s, stroke, StrokeKind::Middle);
            line(&[(9.5, 9.5), (9.5, 3.0), (14.5, 3.0), (14.5, 9.5)]);
            p.circle_filled(at(11.0, 6.2), 0.8 * s, color);
            p.circle_filled(at(13.0, 6.2), 0.8 * s, color);
        }
        Icon::Lan => {
            // A network socket.
            p.rect_stroke(Rect::from_min_max(at(4.0, 5.5), at(20.0, 18.5)), 2.0 * s, stroke, StrokeKind::Middle);
            line(&[(8.0, 18.5), (8.0, 13.5), (10.0, 13.5), (10.0, 11.0), (14.0, 11.0), (14.0, 13.5), (16.0, 13.5), (16.0, 18.5)]);
        }
        Icon::Router => {
            p.rect_stroke(Rect::from_min_max(at(3.0, 13.0), at(21.0, 19.5)), 2.0 * s, stroke, StrokeKind::Middle);
            line(&[(7.5, 13.0), (5.5, 6.0)]);
            line(&[(16.5, 13.0), (18.5, 6.0)]);
            p.circle_filled(at(7.0, 16.25), 0.9 * s, color);
            p.circle_filled(at(10.0, 16.25), 0.9 * s, color);
        }
        Icon::Cellular => {
            for (x, top) in [(5.5, 15.5), (9.8, 12.0), (14.2, 8.5), (18.5, 5.0)] {
                line(&[(x, 19.0), (x, top)]);
            }
        }
        Icon::Globe => {
            p.circle_stroke(at(12.0, 12.0), 8.5 * s, stroke);
            line(&[(3.5, 12.0), (20.5, 12.0)]);
            let pts = (0..=24).map(|i| { let a = (i as f32 * 15.0).to_radians(); at(12.0 + 3.6 * a.cos(), 12.0 + 8.5 * a.sin()) }).collect();
            p.add(Shape::closed_line(pts, stroke));
        }
        Icon::List => {
            line(&[(4.0, 7.0), (20.0, 7.0)]);
            line(&[(4.0, 12.0), (14.0, 12.0)]);
            line(&[(4.0, 17.0), (10.0, 17.0)]);
        }
        Icon::Folder => {
            let pts = [(3.0, 7.0), (4.6, 5.0), (9.0, 5.0), (11.0, 7.0), (19.4, 7.0), (21.0, 8.6), (21.0, 17.4), (19.4, 19.0), (4.6, 19.0), (3.0, 17.4)];
            p.add(Shape::closed_line(pts.iter().map(|&(x, y)| at(x, y)).collect(), stroke));
        }
        Icon::Cross => {
            line(&[(6.0, 6.0), (18.0, 18.0)]);
            line(&[(18.0, 6.0), (6.0, 18.0)]);
        }
        Icon::Check => line(&[(5.0, 12.0), (10.0, 17.0), (19.0, 7.0)]),
        Icon::Plus => {
            line(&[(12.0, 5.0), (12.0, 19.0)]);
            line(&[(5.0, 12.0), (19.0, 12.0)]);
        }
        Icon::Gear => {
            // Eight flat teeth round a ring, and the hub.
            let mut pts = Vec::new();
            for i in 0..8 {
                let a = (i as f32 * 45.0).to_radians();
                for (da, r) in [(-0.27, 7.0), (-0.15, 9.4), (0.15, 9.4), (0.27, 7.0)] {
                    pts.push(at(12.0 + r * (a + da as f32).cos(), 12.0 + r * (a + da as f32).sin()));
                }
            }
            p.add(Shape::closed_line(pts, stroke));
            p.circle_stroke(at(12.0, 12.0), 3.1 * s, stroke);
        }
        Icon::Sun => {
            p.circle_stroke(at(12.0, 12.0), 4.0 * s, stroke);
            for i in 0..8 {
                let a = (i as f32 * 45.0).to_radians();
                p.line_segment([at(12.0 + 7.0 * a.cos(), 12.0 + 7.0 * a.sin()), at(12.0 + 9.5 * a.cos(), 12.0 + 9.5 * a.sin())], stroke);
            }
        }
        Icon::Moon => {
            // A crescent: a disc with a second disc bitten out of its upper right.
            let (c1, r1, c2, r2) = ((11.5_f32, 12.5_f32), 8.0_f32, (16.5_f32, 7.5_f32), 7.2_f32);
            let toward = (c2.1 - c1.1).atan2(c2.0 - c1.0);
            let mut pts = Vec::new();
            for i in 0..=72 {
                let a = toward + (i as f32 * 5.0).to_radians();
                let (x, y) = (c1.0 + r1 * a.cos(), c1.1 + r1 * a.sin());
                if ((x - c2.0).powi(2) + (y - c2.1).powi(2)).sqrt() >= r2 {
                    pts.push(at(x, y));
                }
            }
            let back = toward + std::f32::consts::PI;
            for i in 0..=72 {
                let a = back + std::f32::consts::PI - (i as f32 * 5.0).to_radians();
                let (x, y) = (c2.0 + r2 * a.cos(), c2.1 + r2 * a.sin());
                if ((x - c1.0).powi(2) + (y - c1.1).powi(2)).sqrt() <= r1 {
                    pts.push(at(x, y));
                }
            }
            p.add(Shape::closed_line(pts, stroke));
        }
        Icon::Search => {
            p.circle_stroke(at(11.0, 11.0), 6.5 * s, stroke);
            line(&[(16.0, 16.0), (20.0, 20.0)]);
        }
        Icon::Chevron => line(&[(6.0, 9.0), (12.0, 15.0), (18.0, 9.0)]),
        Icon::Pause => {
            line(&[(9.0, 6.0), (9.0, 18.0)]);
            line(&[(15.0, 6.0), (15.0, 18.0)]);
        }
        Icon::Play => {
            p.add(Shape::closed_line([(8.5, 6.0), (18.0, 12.0), (8.5, 18.0)].iter().map(|&(x, y)| at(x, y)).collect(), stroke));
        }
        Icon::Retry => {
            let pts = (0..=20).map(|i| { let a = (-60.0 + i as f32 * 15.0).to_radians(); at(12.0 + 7.0 * a.cos(), 12.0 + 7.0 * a.sin()) }).collect();
            p.line(pts, stroke);
            line(&[(15.5, 1.5), (15.5, 6.0), (20.0, 6.0)]);
        }
        Icon::Sliders => {
            line(&[(4.0, 8.0), (20.0, 8.0)]);
            line(&[(4.0, 16.0), (20.0, 16.0)]);
            p.circle_filled(at(9.0, 8.0), 2.6 * s, color);
            p.circle_filled(at(15.0, 16.0), 2.6 * s, color);
        }
    }
}

/// The cat mark (Plexo's logo path), as a white picture to tint. 367:410 wide to tall.
pub fn mark_image(height: usize) -> egui::ColorImage {
    const PATH: &str = "M 345 217 C 331 174 315 120 272 117 C 229 117 193 204 194 300 C 194 451 259 512 373 516 C 487 512 551 453 553 300 C 553 194 515 118 475 118 C 437 112 403 181 402 217 Z M 293 342 L 293 419 C 293 431 303 441 315 441 C 327 441 337 431 337 419 L 337 342 C 337 330 327 320 315 320 C 303 320 293 330 293 342 Z M 409 342 L 409 419 C 409 431 419 441 431 441 C 443 441 453 431 453 419 L 453 342 C 453 330 443 320 431 320 C 419 320 409 330 409 342 Z";
    // Flatten the path into straight edges.
    let mut edges: Vec<[(f32, f32); 2]> = Vec::new();
    let mut tokens = PATH.split_whitespace();
    let num = |t: &mut std::str::SplitWhitespace| -> f32 { t.next().and_then(|v| v.parse().ok()).unwrap_or(0.0) };
    let (mut start, mut cur) = ((0.0, 0.0), (0.0, 0.0));
    while let Some(cmd) = tokens.next() {
        match cmd {
            "M" => {
                cur = (num(&mut tokens), num(&mut tokens));
                start = cur;
            }
            "L" => {
                let to = (num(&mut tokens), num(&mut tokens));
                edges.push([cur, to]);
                cur = to;
            }
            "C" => {
                let c1 = (num(&mut tokens), num(&mut tokens));
                let c2 = (num(&mut tokens), num(&mut tokens));
                let to = (num(&mut tokens), num(&mut tokens));
                let mut prev = cur;
                for i in 1..=16 {
                    let t = i as f32 / 16.0;
                    let u = 1.0 - t;
                    let f = |a: f32, b: f32, c: f32, d: f32| u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d;
                    let next = (f(cur.0, c1.0, c2.0, to.0), f(cur.1, c1.1, c2.1, to.1));
                    edges.push([prev, next]);
                    prev = next;
                }
                cur = to;
            }
            _ => {
                edges.push([cur, start]);
                cur = start;
            }
        }
    }
    // Even-odd fill, 4x4 samples per pixel.
    let width = height * 367 / 410;
    let scale = 410.0 / height as f32;
    let mut rgba = Vec::with_capacity(width * height * 4);
    for py in 0..height {
        for px in 0..width {
            let mut hits = 0;
            for sy in 0..4 {
                for sx in 0..4 {
                    let x = 190.0 + (px as f32 + (sx as f32 + 0.5) / 4.0) * scale;
                    let y = 110.0 + (py as f32 + (sy as f32 + 0.5) / 4.0) * scale;
                    let crossings = edges.iter().filter(|[a, b]| (a.1 > y) != (b.1 > y) && x < a.0 + (y - a.1) / (b.1 - a.1) * (b.0 - a.0)).count();
                    hits += crossings % 2;
                }
            }
            rgba.extend_from_slice(&[255, 255, 255, (hits * 255 / 16) as u8]);
        }
    }
    egui::ColorImage::from_rgba_unmultiplied([width, height], &rgba)
}

/// Width of rolling text, measured the way `roll` draws it (one character at a time).
pub fn roll_width(p: &Painter, text: &str, size: f32, weight: Weight, spacing: f32) -> f32 {
    if text.is_empty() { 0.0 } else { measure(p, text, size, weight, spacing).x }
}

/// Where each character of `text` starts when the text is set as one piece, pairs of letters
/// tucked together as the font asks. Letters that move one by one are placed by this, so
/// a word sits exactly where it will rest and nothing jumps when it stops moving.
pub fn starts(p: &Painter, text: &str, size: f32, weight: Weight, spacing: f32) -> Vec<f32> {
    text.char_indices().map(|(i, _)| if i == 0 { 0.0 } else { measure(p, &text[..i], size, weight, spacing).x }).collect()
}

/// Draws rolling text starting at `left`, centred on `cy`. `t` is the roll's progress
/// (1 or more = settled). Characters line up from the right, so "9.8" to "10.2" rolls each column.
#[allow(clippy::too_many_arguments)]
pub fn roll(p: &Painter, from: &str, to: &str, t: f32, left: f32, cy: f32, size: f32, weight: Weight, spacing: f32, color: Color32) {
    // Each digit springs into its place and settles; its fade does not overshoot.
    let e = crate::anim::Motion::FastSpatial.at(t * crate::anim::Roll::SECS as f32);
    let seen = e.clamp(0.0, 1.0);
    let old: Vec<char> = from.chars().collect();
    let new: Vec<char> = to.chars().collect();
    let places = starts(p, to, size, weight, spacing);
    for (i, c) in new.iter().enumerate() {
        let x = left + places[i];
        let mut buf = [0; 4];
        let glyph = &*c.encode_utf8(&mut buf);
        let before = (i + old.len()).checked_sub(new.len()).and_then(|j| old.get(j)).copied();
        if t < 1.0 && before != Some(*c) {
            let travel = size * 0.32;
            text_ex(p, pos2(x, cy + (1.0 - e) * travel), Align2::LEFT_CENTER, glyph, size, weight, color.gamma_multiply(seen), spacing, f32::INFINITY);
            if let Some(b) = before {
                let mut buf = [0; 4];
                text_ex(p, pos2(x, cy - e * travel), Align2::LEFT_CENTER, b.encode_utf8(&mut buf), size, weight, color.gamma_multiply(1.0 - seen), spacing, f32::INFINITY);
            }
        } else {
            text_ex(p, pos2(x, cy), Align2::LEFT_CENTER, glyph, size, weight, color, spacing, f32::INFINITY);
        }
    }
}

/// A word that arrives and leaves, as the Beta's rolling text does: the old word's letters
/// slide up out of the line one after another, and once it has gone the new word's letters
/// roll up from below. The line never shows both. `secs` is the time since the change;
/// `align` is 0 for text starting at `x`, 0.5 for text centred on it, 1 for text ending there.
/// Returns where the new word sits and whether it is still moving.
#[allow(clippy::too_many_arguments)]
pub fn roll_word(p: &Painter, from: &str, to: &str, secs: f32, x: f32, align: f32, cy: f32, size: f32, weight: Weight, spacing: f32, color: Color32) -> (Rect, bool) {
    const OUT: f32 = 0.2;
    const OUT_STEP: f32 = 0.012;
    const IN: f32 = 0.55;
    const IN_STEP: f32 = 0.018;
    let width = roll_width(p, to, size, weight, spacing);
    let home = Rect::from_min_size(pos2(x - width * align, cy - size * 0.6), vec2(width, size * 1.2));
    let in_after = if from.is_empty() { 0.0 } else { OUT * 0.8 + from.chars().count() as f32 * OUT_STEP };
    let end = in_after + IN + to.chars().count() as f32 * IN_STEP;
    if secs >= end {
        text_ex(p, pos2(home.left(), cy), Align2::LEFT_CENTER, to, size, weight, color, spacing, f32::INFINITY);
        return (home, false);
    }
    // The line is a window: letters come and go through its top and bottom edges.
    let travel = size * 1.25;
    let line = |w: f32| Rect::from_min_size(pos2(x - w * align - size * 0.2, cy - size * 0.62), vec2(w + size * 0.4, size * 1.24));
    let letters = |word: &str, lined: &Painter, left: f32, place: &dyn Fn(usize) -> f32| {
        let places = starts(p, word, size, weight, spacing);
        for (i, c) in word.chars().enumerate() {
            let mut buf = [0; 4];
            let glyph = &*c.encode_utf8(&mut buf);
            let dy = place(i);
            if dy.abs() < travel {
                text_ex(lined, pos2(left + places[i], cy + dy), Align2::LEFT_CENTER, glyph, size, weight, color, spacing, f32::INFINITY);
            }
        }
    };
    if secs < in_after + 0.02 && !from.is_empty() {
        let w = roll_width(p, from, size, weight, spacing);
        let lined = p.with_clip_rect(line(w).intersect(p.clip_rect()));
        letters(from, &lined, x - w * align, &|i| -crate::anim::Motion::Effects.at(secs - i as f32 * OUT_STEP).min(1.0) * travel);
    }
    if secs >= in_after {
        let lined = p.with_clip_rect(line(width).intersect(p.clip_rect()));
        letters(to, &lined, home.left(), &|i| (1.0 - crate::anim::Motion::FastSpatial.at(secs - in_after - i as f32 * IN_STEP)) * travel);
    }
    (home, true)
}

/// Text that sits back, softly out of focus (the Beta's 1 px blur on things that matter
/// less). The toolkit has no blur filter, so the word is blurred here, once: its letters are
/// copied out of the font's picture, given a true Gaussian blur, and kept as a small picture
/// of their own. `blur` runs 0 (sharp) to 1 (fully soft); in between the two cross-fade.
pub fn text_soft(p: &Painter, pos: Pos2, anchor: Align2, s: &str, size: f32, weight: Weight, color: Color32, blur: f32) -> Rect {
    let k = blur.clamp(0.0, 1.0);
    if k < 0.02 {
        return text(p, pos, anchor, s, size, weight, color);
    }
    if std::env::var_os("BG_NOSOFT").is_some() {
        return text(p, pos, anchor, s, size, weight, color);
    }
    let Some((soft, pad)) = soft_picture(p, s, size, weight) else {
        return text(p, pos, anchor, s, size, weight, color);
    };
    let rect = if k < 0.98 {
        text(p, pos, anchor, s, size, weight, color.gamma_multiply(1.0 - k))
    } else {
        seat(p, anchor, anchor.anchor_size(pos, measure(p, s, size, weight, 0.0)), size, weight)
    };
    let ppp = p.ctx().pixels_per_point();
    // On whole pixels, as the sharp text is, so the two sit exactly on each other.
    let min = pos2(((rect.left() - pad) * ppp).round() / ppp, ((rect.top() - pad) * ppp).round() / ppp);
    p.image(soft.id(), Rect::from_min_size(min, soft.resolution_vec2() / ppp), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), color.gamma_multiply(k));
    rect
}

/// How far the soft text's blur reaches, in points (the Gaussian's sigma).
const SOFT_SIGMA: f32 = 1.15;

/// The blurred picture of a word, and how far it reaches beyond the word's box on each side
/// (points). Made the first time the word is drawn soft, then reused.
fn soft_picture(p: &Painter, s: &str, size: f32, weight: Weight) -> Option<(egui::TextureHandle, f32)> {
    let ctx = p.ctx();
    let ppp = ctx.pixels_per_point();
    let sigma = SOFT_SIGMA * ppp;
    let reach = (sigma * 3.0).ceil() as usize;
    let pad = reach as f32 / ppp;
    let key = egui::Id::unique(("soft-text", s, size.to_bits(), weight as u8, ppp.to_bits()));
    if let Some(done) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(key)) {
        return Some((done, pad));
    }
    if std::env::var_os("BG_SOFTLOG").is_some() {
        eprintln!("soft picture made for {s:?}");
    }
    let g = galley(p, s, size, weight, Color32::WHITE, 0.0, f32::INFINITY);
    let (w, h) = ((g.size().x * ppp).ceil() as usize + reach * 2, (g.size().y * ppp).ceil() as usize + reach * 2);
    if w * h == 0 || w * h > 600 * 120 {
        return None;
    }
    // The letters, copied texel for texel from the font's picture.
    let atlas = ctx.fonts(|f| f.image());
    let mut ink = vec![0.0f32; w * h];
    for placed in &g.rows {
        let mesh = &placed.row.visuals.mesh;
        for quad in mesh.vertices[placed.row.visuals.glyph_vertex_range.clone()].chunks_exact(4) {
            let (to, from) = (quad[0].pos + placed.pos.to_vec2(), quad[0].uv);
            let (gw, gh) = ((quad[3].uv.x - from.x).round() as usize, (quad[3].uv.y - from.y).round() as usize);
            let (x0, y0) = ((to.x * ppp).round() as isize + reach as isize, (to.y * ppp).round() as isize + reach as isize);
            for y in 0..gh {
                for x in 0..gw {
                    let (ax, ay) = (from.x as usize + x, from.y as usize + y);
                    let (tx, ty) = (x0 + x as isize, y0 + y as isize);
                    if ax < atlas.width() && ay < atlas.height() && tx >= 0 && ty >= 0 && (tx as usize) < w && (ty as usize) < h {
                        let at = ty as usize * w + tx as usize;
                        ink[at] = ink[at].max(atlas.pixels()[ay * atlas.width() + ax].a() as f32 / 255.0);
                    }
                }
            }
        }
    }
    // A Gaussian blur, done across and then down.
    let kernel: Vec<f32> = (0..=reach * 2).map(|i| (-((i as f32 - reach as f32).powi(2)) / (2.0 * sigma * sigma)).exp()).collect();
    let total: f32 = kernel.iter().sum();
    let pass = |src: &[f32], step: usize, line: usize, count: usize| {
        let mut out = vec![0.0f32; src.len()];
        for l in 0..count {
            for i in 0..line {
                let mut sum = 0.0;
                for (j, weight) in kernel.iter().enumerate() {
                    let at = i as isize + j as isize - reach as isize;
                    if at >= 0 && (at as usize) < line {
                        let index = if step == 1 { l * line + at as usize } else { at as usize * step + l };
                        sum += src[index] * weight;
                    }
                }
                out[if step == 1 { l * line + i } else { i * step + l }] = sum / total;
            }
        }
        out
    };
    let across = pass(&ink, 1, w, h);
    let both = pass(&across, w, h, w);
    let pixels = both.iter().map(|a| Color32::from_white_alpha((a.clamp(0.0, 1.0) * 255.0).round() as u8)).collect();
    let image = egui::ColorImage::new([w, h], pixels);
    let handle = ctx.load_texture(format!("soft-{s}"), image, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(key, handle.clone()));
    Some((handle, pad))
}

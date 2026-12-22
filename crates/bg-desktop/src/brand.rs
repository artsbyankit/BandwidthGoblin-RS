//! Where a download comes from, when it is a place with a name of its own: the name is
//! written in that place's colour, lettered a little like its logo, and the speed chart
//! takes the same colour.

use crate::draw::{self, Weight};
use crate::theme::Pal;
use eframe::egui::{pos2, Color32, Painter, Pos2, Rect};

#[derive(Clone, Copy, PartialEq)]
pub enum Brand {
    YouTube,
    Torrent,
    X,
    Facebook,
    Instagram,
    TikTok,
    Reddit,
    Pinterest,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

const INSTAGRAM: [Color32; 4] = [rgb(0xf58529), rgb(0xdd2a7b), rgb(0x8134af), rgb(0x515bd4)];

/// The place a link belongs to, if it is one the app knows by name.
pub fn of(url: &str) -> Option<Brand> {
    use bandwidthgoblin_core::social::Site;
    if url.starts_with("magnet:") || url.split(['?', '#']).next().is_some_and(|u| u.ends_with(".torrent")) {
        return Some(Brand::Torrent);
    }
    if bandwidthgoblin_core::youtube::video_id(url).is_some() {
        return Some(Brand::YouTube);
    }
    if let Some(site) = bandwidthgoblin_core::social::site(url) {
        return Some(match site {
            Site::Facebook => Brand::Facebook,
            Site::Pinterest => Brand::Pinterest,
            Site::Instagram => Brand::Instagram,
            Site::TikTok => Brand::TikTok,
            Site::Reddit => Brand::Reddit,
            Site::X => Brand::X,
        });
    }
    let host = crate::fmt::host(url);
    let host = host.strip_prefix("www.").or_else(|| host.strip_prefix("mobile.")).unwrap_or(host);
    matches!(host, "x.com" | "twitter.com").then_some(Brand::X)
}

impl Brand {
    pub fn name(self) -> &'static str {
        match self {
            Brand::YouTube => "YouTube",
            Brand::Torrent => "Torrent",
            Brand::X => "X",
            Brand::Facebook => "Facebook",
            Brand::Instagram => "Instagram",
            Brand::TikTok => "TikTok",
            Brand::Reddit => "Reddit",
            Brand::Pinterest => "Pinterest",
        }
    }

    /// Its main colour: for the chart, the dot and the name. The black ones turn to the
    /// theme's ink, so they are white on the dark theme, as those brands are themselves.
    pub fn color(self, pal: &Pal) -> Color32 {
        match self {
            Brand::YouTube => rgb(0xff0000),
            Brand::Torrent if pal.dark => rgb(0x3fc98a),
            Brand::Torrent => rgb(0x12905f),
            Brand::X | Brand::TikTok => pal.ink,
            Brand::Facebook => rgb(0x1877f2),
            Brand::Instagram => INSTAGRAM[1],
            Brand::Reddit => rgb(0xff4500),
            Brand::Pinterest => rgb(0xe60023),
        }
    }

    /// Its colour as a glow on the panel: a little calmer than the pure one, and for the black
    /// ones a charcoal, since the cat and the words on the glow are white.
    pub fn glow(self, pal: &Pal) -> Color32 {
        match self {
            Brand::X | Brand::TikTok => rgb(0x34353a),
            _ => crate::anim::mix(self.color(pal), rgb(0x8a8a8a), 0.16),
        }
    }

    /// The colours of its progress bar, left to right, while it is on its way down.
    pub fn bar(self, pal: &Pal) -> Vec<Color32> {
        use crate::anim::mix;
        let c = self.color(pal);
        match self {
            Brand::Instagram => INSTAGRAM.to_vec(),
            _ => vec![mix(c, Color32::BLACK, 0.18), c, mix(c, Color32::WHITE, 0.22)],
        }
    }

    pub fn width(self, p: &Painter, size: f32) -> f32 {
        draw::measure(p, self.name(), size, Weight::Semi, -0.2).x
    }

    /// Writes the name with its left edge at `pos`, centred on its height.
    pub fn mark(self, p: &Painter, pal: &Pal, pos: Pos2, size: f32) -> Rect {
        use eframe::egui::Align2;
        let write = |at: Pos2, color: Color32| draw::text_ex(p, at, Align2::LEFT_CENTER, self.name(), size, Weight::Semi, color, -0.2, f32::INFINITY);
        match self {
            Brand::Instagram => {
                // Letter by letter along its sunset.
                let count = self.name().chars().count() as f32;
                let mut x = pos.x;
                for (i, ch) in self.name().chars().enumerate() {
                    let t = i as f32 / (count - 1.0) * (INSTAGRAM.len() - 1) as f32;
                    let k = (t.floor() as usize).min(INSTAGRAM.len() - 2);
                    let color = crate::anim::mix(INSTAGRAM[k], INSTAGRAM[k + 1], t - k as f32);
                    let mut buf = [0; 4];
                    let glyph = &*ch.encode_utf8(&mut buf);
                    draw::text_ex(p, pos2(x, pos.y), Align2::LEFT_CENTER, glyph, size, Weight::Semi, color, -0.2, f32::INFINITY);
                    x += draw::measure(p, glyph, size, Weight::Semi, -0.2).x;
                }
                Rect::from_min_max(pos2(pos.x, pos.y - size * 0.6), pos2(x, pos.y + size * 0.6))
            }
            _ => write(pos, self.color(pal)),
        }
    }
}

/// Writes "<where from> · rest" on one line: the place's own name in its colour when the
/// link is from one the app knows, otherwise `plain`. `align` is 0 for left at `pos`, 0.5 for
/// centred on it.
#[allow(clippy::too_many_arguments)]
pub fn line(p: &Painter, pal: &Pal, url: &str, plain: &str, rest: &str, pos: Pos2, align: f32, size: f32, ink: Color32, max_width: f32) {
    use eframe::egui::Align2;
    let brand = of(url);
    let lead_w = match brand {
        Some(b) => b.width(p, size),
        None => draw::measure(p, plain, size, Weight::Medium, 0.0).x.min(max_width),
    };
    let rest = if rest.is_empty() { String::new() } else { format!(" · {rest}") };
    let rest_room = (max_width - lead_w).max(0.0);
    let rest_w = if rest.is_empty() || rest_room < 24.0 { 0.0 } else { draw::measure(p, &rest, size, Weight::Medium, 0.0).x.min(rest_room) };
    let x = pos.x - (lead_w + rest_w) * align;
    match brand {
        Some(b) => {
            b.mark(p, pal, pos2(x, pos.y), size);
        }
        None => {
            draw::text_ex(p, pos2(x, pos.y), Align2::LEFT_CENTER, plain, size, Weight::Medium, ink, 0.0, max_width);
        }
    }
    if rest_w > 0.0 {
        draw::text_ex(p, pos2(x + lead_w, pos.y), Align2::LEFT_CENTER, &rest, size, Weight::Medium, ink, 0.0, rest_room);
    }
}

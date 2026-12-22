//! The left panel: the big speed number, networks and the cat. Two layouts,
//! Simple and Detailed, laid out to the measurements of Plexo's design.

use crate::app::{drawn_so_far, hit, round_button, switch, Action, App, Confirm, Part, Sheet};
use crate::draw::{self, Icon, Weight};
use crate::fmt;
use crate::pet::Mood;
use crate::theme::{self, Pal, Situation};
use bandwidthgoblin_core::{DownloadView, Status};
use eframe::egui::{self, pos2, vec2, Align2, Color32, Painter, Pos2, Rect, Stroke};

const MAC: bool = cfg!(target_os = "macos");
const UV: Rect = Rect { min: pos2(0.0, 0.0), max: pos2(1.0, 1.0) };

impl App {
    /// The colours of everything on its way down, each with how many downloads wear it:
    /// a named site's own colour, the app's blue for any other link.
    fn running_colors(&self, pal: &Pal) -> Vec<(Color32, f32)> {
        let mut out: Vec<(Color32, f32)> = Vec::new();
        for d in self.downloads.iter().filter(|d| matches!(d.status, Status::Downloading | Status::Starting)) {
            let color = crate::brand::of(&d.url).map_or(theme::glow(Situation::Downloading, pal.dark).0, |b| b.glow(pal));
            match out.iter_mut().find(|(c, _)| *c == color) {
                Some(entry) => entry.1 += 1.0,
                None => out.push((color, 1.0)),
            }
        }
        out
    }

    /// Draws the panel; returns true while something on it is animating.
    pub fn hero(&mut self, ui: &mut egui::Ui, pal: &Pal, rect: Rect, now: f64, dt: f32) -> bool {
        let p = ui.painter_at(rect);
        let sit = self.situation();
        let mut moving = false;
        let panel = drawn_so_far(ui);
        let running = if sit == Situation::Downloading { self.running_colors(pal) } else { Vec::new() };
        // The glow moves 24 times a second and no more, in every mode and on every screen:
        // it is atmosphere. Between those steps it is drawn as it stood.
        let tick = (now * 24.0).floor();
        let glow_now = tick / 24.0;
        if tick != self.glow_tick {
            let gdt = (((tick - self.glow_tick) / 24.0) as f32).clamp(1.0 / 24.0, 0.25);
            self.glow_tick = tick;
            let mut going = false;
            if sit == Situation::Empty {
                // Standby: the glow walks round the colour wheel. It eases into the walk, then follows it.
                let (g1, g2) = theme::idle_glow(glow_now);
                if !(self.g1.step(g1, gdt * 2.0) | self.g2.step(g2, gdt * 2.0)) {
                    self.g1.set(g1);
                    self.g2.set(g2);
                }
                going = true;
            } else {
                let (mut g1, mut g2) = theme::glow(sit, pal.dark);
                if !running.is_empty() {
                    // The panel's own colour is the blend of what is running, by how many of each.
                    g1 = theme::blend(&running);
                    g2 = theme::deeper(g1);
                }
                going |= self.g1.step(g1, gdt);
                going |= self.g2.step(g2, gdt);
            }
            // With several sites running the glow stays close to their common colour and only
            // leans, slowly, towards each site's own in turn; each turn lasts as long as its
            // share. The lean crosses the panel as a wave. It should hardly be noticed.
            let count = self.glow_cols.len();
            for i in 0..count {
                if running.len() > 1 {
                    let turn = glow_now / (32.0 * running.len() as f64);
                    let lean = theme::cycle_color(&running, (turn + 0.12 * i as f64 / (count - 1) as f64).fract() as f32);
                    self.glow_cols[i].step(crate::anim::mix(theme::blend(&running), lean, 0.38), gdt * 0.6);
                    going = true;
                } else if sit == Situation::Empty {
                    self.glow_cols[i].set(self.g1.color());
                } else {
                    // One colour: follow the panel's own, which is already easing.
                    going |= self.glow_cols[i].step(self.g1.color(), gdt * 1.5);
                }
            }
            self.glow_moving = going || sit == Situation::Downloading;
        }
        if self.glow_moving {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(1.0 / 24.0));
        }

        // When the window narrows past the point where the panel fits, the panel slides away
        // to the left, the way it came in, and slides back when there is room again.
        let slide = self.shape.slide;
        if slide > 0.0 {
            let cols: Vec<Color32> = self.glow_cols.iter().map(|c| c.color()).collect();
            // A slow turbulence runs through the glow while downloads run.
            let stir = (sit == Situation::Downloading).then_some(glow_now);
            theme::glow_mesh(&p, rect, &cols, pal.dark, stir);
            p.line_segment([pos2(rect.right() - 0.5, rect.top()), pos2(rect.right() - 0.5, rect.bottom())], Stroke::new(1.0, pal.line));
            // The body rises in when the layout or the situation swaps it (hero-rise).
            let (lift, shown) = self.rise(self.rise_at, 0.45, 6.0);
            let mut body = p.clone();
            body.set_opacity(shown);
            let lifted = rect.translate(vec2(0.0, lift));
            moving |= if self.settings.detailed && self.current().is_some() {
                self.hero_detailed(ui, &body, pal, lifted, sit, now, dt)
            } else {
                self.hero_simple(ui, &body, pal, lifted, sit, now, dt)
            };
            if slide < 1.0 {
                crate::app::shift(ui, panel, vec2(-(1.0 - slide) * rect.width(), 0.0), 1.0);
                self.animate_for(0.1);
            }
        }
        // The title row stays where it is: its right end runs out to the window's edge as the
        // panel leaves, taking the layout switch with it, and a hairline comes in under it.
        let full = self.shape.full;
        let title = Rect::from_min_max(rect.min, pos2(full.right() + (rect.right() - full.right()) * slide, rect.top() + crate::app::Shape::TITLE));
        let brand = drawn_so_far(ui);
        let tp = if slide < 1.0 { ui.painter().clone() } else { p.clone() };
        if slide < 1.0 {
            let y = self.shape.side.top() - 0.5;
            tp.line_segment([pos2(self.shape.side.left(), y), pos2(full.right(), y)], Stroke::new(1.0, pal.line.gamma_multiply(1.0 - slide)));
        }
        self.titlebar(ui, &tp, pal, title);
        self.land(ui, brand, Part::Brand);
        self.land(ui, panel, Part::Panel);
        moving
    }

    fn titlebar(&mut self, ui: &mut egui::Ui, p: &Painter, pal: &Pal, rect: Rect) {
        let live = self.live();
        // On macOS the window's own buttons sit at the top left; line the row up with them.
        let cy = rect.top() + crate::app::BAR_Y;
        let x = rect.left() + if MAC { 96.0 } else { 22.0 };
        crate::app::drag_strip(ui, rect, "drag");
        let mark = Rect::from_center_size(pos2(x + 7.5, cy), vec2(15.0, 16.7));
        p.image(self.mark.id(), mark, UV, pal.ink);
        // Layout switch, as in the Beta: a soft pill slides behind the current one;
        // the other sits back, greyed.
        let labels = [("Simple", false), ("Detailed", true)];
        let widths: Vec<f32> = labels.iter().map(|(l, _)| draw::measure(p, l, 12.0, Weight::Medium, 0.0).x + 28.0).collect();
        let total: f32 = widths.iter().sum();
        let seg_left = rect.right() - 22.0 - total;
        // The name shortens to "BG" when the switch needs the room.
        let full = "BandwidthGoblin";
        let brand = if seg_left - (x + 24.0) > draw::measure(p, full, 14.0, Weight::Medium, 0.0).x + 20.0 { full } else { "BG" };
        // It rolls over when the room changes, instead of being swapped.
        let name = self.word(p, "brand-name", brand, x + 24.0, 0.0, cy, 14.0, Weight::Medium, 0.0, pal.ink);
        if hit(ui, mark.union(name), "brand", live).on_hover_text("About and credits").clicked() {
            self.actions.push(Action::Open(Sheet::About));
        }
        let secs = if self.motion() { 0.28 } else { 0.0 };
        let on = self.settings.detailed as usize;
        let pill_x = crate::anim::motion(ui.ctx(), "view-x", widths[..on].iter().sum::<f32>(), crate::anim::Motion::FastSpatial, secs > 0.0);
        let pill_w = crate::anim::motion(ui.ctx(), "view-w", widths[on], crate::anim::Motion::FastSpatial, secs > 0.0);
        p.rect_filled(Rect::from_min_size(pos2(seg_left + pill_x, cy - 15.0), vec2(pill_w, 30.0)), 15.0, if pal.dark { pal.seg_on } else { Color32::from_black_alpha(15) });
        let mut cell_x = seg_left;
        for ((label, detailed), w) in labels.iter().zip(&widths) {
            let cell = Rect::from_min_size(pos2(cell_x, cy - 15.0), vec2(*w, 30.0));
            let response = hit(ui, cell, ("view", label), live);
            // The one not chosen sits back, greyed and softly out of focus; it comes into
            // focus as the pointer reaches it.
            let chosen = self.settings.detailed == *detailed;
            let focus = crate::anim::motion(ui.ctx(), ("view-focus", label), if chosen || response.hovered() { 1.0 } else { 0.0 }, crate::anim::Motion::Effects, self.motion());
            let ink = crate::anim::mix(pal.muted, pal.ink, focus);
            draw::text_soft(p, cell.center(), Align2::CENTER_CENTER, label, 12.0, Weight::Medium, ink, 1.0 - focus);
            if response.clicked() && self.settings.detailed != *detailed {
                self.settings.detailed = *detailed;
                // Hidden from this very frame, so the new panel never shows before it rises in.
                self.rise_at = self.now;
            }
            cell_x += w;
        }
    }

    fn big_speed(&mut self, p: &Painter, pal: &Pal, cx: f32, cy: f32, bytes_per_sec: f64, size: f32) {
        let k = size / 76.0;
        let (number, unit) = fmt::speed_parts(bytes_per_sec);
        let (from, to, t) = self.roll("speed", &number);
        let wn = draw::roll_width(p, &to, size, Weight::Thin, -3.0 * k);
        let wu = draw::measure(p, unit, 20.0 * k, Weight::Light, 0.0).x;
        let x = cx - (wn + 9.0 * k + wu) / 2.0;
        draw::roll(p, &from, &to, t, x, cy, size, Weight::Thin, -3.0 * k, pal.ink);
        draw::text(p, pos2(x + wn + 9.0 * k, cy + 22.0 * k), Align2::LEFT_CENTER, unit, 20.0 * k, Weight::Light, pal.ink);
    }

    /// The big word shown when nothing is downloading; it rolls when it changes.
    fn big_word(&mut self, p: &Painter, pal: &Pal, cx: f32, cy: f32, word: &str, size: f32) {
        // The figure starts clean next time, not rolling from what it last showed.
        self.rolls.remove("speed");
        self.word(p, "word", word, cx, 0.5, cy, size, Weight::Thin, -2.0, pal.ink);
    }

    /// The round button with the cat on it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn pet_button(&mut self, ui: &mut egui::Ui, p: &Painter, pal: &Pal, center: Pos2, radius: f32, face: f32, base: Mood, show_play: bool, on_glow: bool, now: f64, dt: f32) -> (egui::Response, bool) {
        let response = hit(ui, Rect::from_center_size(center, vec2(radius * 2.0, radius * 2.0)), "pet", self.live());
        let hovered = response.hovered();
        // On the coloured glow the cat is frosted white; on a plain panel it is drawn in ink.
        let (disc, ink) = if on_glow {
            (Color32::from_white_alpha(if hovered { 70 } else { 44 }), Color32::WHITE)
        } else {
            (pal.ink.gamma_multiply(if hovered { 0.1 } else { 0.06 }), pal.ink.gamma_multiply(0.75))
        };
        if response.clicked() {
            self.pet.press.value = 0.8;
            self.pet.react(Mood::Surprised, now, 0.4);
        }
        let look = ui.ctx().pointer_latest_pos().map(|pos| pos - center);
        let moving = self.pet.update(base, show_play, hovered, look, now, dt, !self.settings.performance);
        // The cat's head, ears and all; it folds into a round button when the pointer is on it.
        let size = radius * (0.9 + 0.1 * self.pet.press.value);
        crate::pet::head(p, center, size, self.pet.fold(), disc, ink.gamma_multiply(if on_glow { 0.95 } else { 0.5 }));
        // While a download runs the face breathes: a slow 0.6-point bob (pet-breathe).
        let breathe = if self.motion() && self.situation() == Situation::Downloading { 0.6 * (now as f32 * std::f32::consts::TAU / 3.2).sin() } else { 0.0 };
        self.pet.paint(p, center + vec2(0.0, breathe + radius * 0.1 * (1.0 - self.pet.fold())), face, ink, now);
        (response, moving)
    }

    /// The line above the big figure and the line below it, for the whole app.
    pub(crate) fn summary(&self, sit: Situation) -> (String, String) {
        let count = |f: fn(&Status) -> bool| self.downloads.iter().filter(|d| f(&d.status)).count();
        let plural = |n: usize| if n == 1 { "" } else { "s" };
        let status = match sit {
            Situation::Downloading => {
                let n = count(|s| matches!(s, Status::Downloading | Status::Starting));
                format!("Devouring {n} file{}", plural(n))
            }
            Situation::Paused => {
                let n = count(|s| matches!(s, Status::Paused | Status::Queued));
                format!("Paused · {n} file{}", plural(n))
            }
            Situation::Error => {
                let n = count(|s| matches!(s, Status::Failed(_)));
                format!("{n} download{} choked", plural(n))
            }
            Situation::Empty => "Nothing to chew on".to_owned(),
        };
        if sit == Situation::Empty {
            return (status, "Paste a link anywhere to start".to_owned());
        }
        let session: u64 = self.networks.iter().map(|n| n.session_bytes).sum();
        let left: u64 = self
            .downloads
            .iter()
            .filter(|d| d.status == Status::Downloading)
            .filter_map(|d| d.total_bytes.map(|t| t.saturating_sub(d.downloaded_bytes)))
            .sum();
        let mut sub = format!("This session: {}", fmt::size(session));
        if sit == Situation::Downloading && self.shown_speed > 1024.0 && left > 0 {
            sub.push_str(&format!("     {} left", fmt::about(left as f64 / self.shown_speed)));
        }
        (status, sub)
    }

    /// What the cat button does for the whole app, and the words under it.
    pub(crate) fn all_action(sit: Situation) -> (Mood, bool, &'static str, Action) {
        match sit {
            Situation::Empty => (Mood::Neutral, false, "Feed me a link", Action::Open(Sheet::New)),
            Situation::Error => (Mood::Worried, false, "Resume all", Action::ResumeAll),
            Situation::Paused => (Mood::Neutral, true, "Resume all", Action::ResumeAll),
            Situation::Downloading => (Mood::Neutral, false, "Pause all", Action::PauseAll),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn hero_simple(&mut self, ui: &mut egui::Ui, p: &Painter, pal: &Pal, rect: Rect, sit: Situation, now: f64, dt: f32) -> bool {
        let tone = theme::Tone::new(theme::hero_stops(self.g1.color(), self.g2.color(), pal.dark), rect);
        let cx = rect.center().x;
        let (status, sub) = self.summary(sit);
        // The figures grow a little with the panel; what follows them moves down to make room.
        let k = self.shape.scale;
        let grow = (k - 1.0) * 60.0;
        // The block (words, figure, networks) sits in the room between the title row and the
        // cat, a third of the way down what is spare; on a short window the networks card,
        // the one part that can be done without, steps aside.
        let room = |block_end: f32| (rect.bottom() - 140.0) - (rect.top() + block_end + grow + 16.0);
        let show_card = sit != Situation::Empty && room(398.0) >= 0.0;
        let spare = room(if show_card { 398.0 } else { 262.0 });
        // A taller panel gives the picture of the networks more height first; what is still
        // spare after that goes above and below the block as before.
        // It keeps growing with the window, so the room is always shared out the same way:
        // most to the picture, the rest above the block and between the figure and the cat.
        let tall = if show_card { spare.max(0.0) * 0.64 } else { 0.0 };
        let top = rect.top() + (spare - tall).max(0.0) * 0.42;

        let done = self.downloads.iter().filter(|d| d.status == Status::Completed).count();
        let count = format!("{done} of {} download{}", self.downloads.len(), if self.downloads.len() == 1 { "" } else { "s" });
        let mut moving = false;
        if show_card {
            // The networks in use stand in a row at the top, each with its own speed; a dashed
            // line runs down from each and they join into the one figure below: the total.
            draw::text(p, pos2(cx, top + 84.0), Align2::CENTER_CENTER, &status, 11.5, Weight::Medium, tone.soft(top + 84.0));
            let nets: Vec<_> = self.networks.iter().enumerate().filter(|(_, n)| n.selected).take(4).collect();
            let (head, join) = (top + 118.0, top + 232.0 + grow * 0.4 + tall);
            let span = (rect.width() - 44.0).min(110.0 * nets.len() as f32);
            let w = span / nets.len().max(1) as f32;
            let flowing = sit == Situation::Downloading && self.motion();
            let running = sit == Situation::Downloading;
            let drawn: Vec<(f32, Color32, bool, Icon, String, String, String, f64)> = nets
                .iter()
                .enumerate()
                .map(|(slot, (i, n))| {
                    let live = n.speed > 1.0 && running;
                    (cx - span / 2.0 + w * (slot as f32 + 0.5), crate::app::net_color(*i), live, self.network_icon(n), fmt::speed(n.speed), self.network_name(n), n.network.id.clone(), n.speed)
                })
                .collect();
            let mut growing = false;
            for (x, color, live, icon, speed_words, name, id, speed) in &drawn {
                draw::icon(p, pos2(*x, head), 17.0, if *live { pal.ink } else { pal.faint }, 1.4, *icon);
                draw::text(p, pos2(*x, head + 22.0), Align2::CENTER_CENTER, speed_words, 12.5, Weight::Medium, pal.ink);
                draw::text_ex(p, pos2(*x, head + 39.0), Align2::CENTER_CENTER, name, 10.5, Weight::Medium, pal.muted, 0.0, w - 8.0);
                // One thread per whole MB/s (fewer above ten), each with its own bend; they
                // come and go one at a time, and their beads keep the network's pace.
                let fresh = !self.threads.contains_key(id);
                let state = self.threads.entry(id.clone()).or_default();
                if fresh || !flowing {
                    state.settle(if running { *speed } else { 0.0 });
                }
                if flowing {
                    growing |= state.step(*speed, *live, now, dt);
                }
                let seed = id.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3));
                crate::page::threads(p, pos2(*x, head + 54.0), pos2(cx, join), *color, if running { pal.ink } else { pal.faint }, state, seed, (w * 0.62).min(64.0), flowing && *live);
            }
            let _ = growing;
            if nets.is_empty() {
                draw::text(p, pos2(cx, head + 22.0), Align2::CENTER_CENTER, "No network in use", 12.0, Weight::Medium, pal.muted);
            } else {
                // The one line they make runs on a little way and ends in a point above the figure.
                let lit = if running { pal.ink } else { pal.faint };
                p.line_segment([pos2(cx, join), pos2(cx, join + 20.0)], Stroke::new(2.2, lit.gamma_multiply(0.9)));
                p.circle_filled(pos2(cx, join + 20.0), 3.0, lit);
            }
            if flowing {
                self.animate_for(0.1);
                moving = true;
            }
            let fy = top + 296.0 + grow * 0.9 + tall;
            self.big_speed(p, pal, cx, fy, self.shown_speed, 76.0 * k);
            draw::text(p, pos2(cx, fy + 58.0 + grow * 0.4), Align2::CENTER_CENTER, &sub, 12.0, Weight::Medium, tone.soft(fy + 58.0));
            draw::text(p, pos2(cx, fy + 80.0 + grow * 0.4), Align2::CENTER_CENTER, &count, 12.0, Weight::Medium, tone.soft(fy + 80.0));
        } else {
            draw::text(p, pos2(cx, top + 121.0), Align2::CENTER_CENTER, &status, 11.5, Weight::Medium, tone.soft(top + 121.0));
            if sit == Situation::Empty {
                self.big_word(p, pal, cx, top + 185.0 + grow * 0.5, "Hungry", 56.0 * k);
            } else {
                self.big_speed(p, pal, cx, top + 185.0 + grow * 0.5, self.shown_speed, 76.0 * k);
            }
            draw::text(p, pos2(cx, top + 246.0 + grow), Align2::CENTER_CENTER, &sub, 12.0, Weight::Medium, tone.soft(top + 246.0 + grow));
            if sit != Situation::Empty {
                draw::text(p, pos2(cx, top + 268.0 + grow), Align2::CENTER_CENTER, &count, 12.0, Weight::Medium, tone.soft(top + 268.0 + grow));
            }
        }

        let (base, play, label, action) = Self::all_action(sit);
        let center = pos2(cx, rect.bottom() - 85.0);
        let cat_from = drawn_so_far(ui);
        let (response, pet_moving) = self.pet_button(ui, p, pal, center, 39.0, 48.0, base, play, true, now, dt);
        moving |= pet_moving;
        self.word(p, "pet-label", label, cx, 0.5, rect.bottom() - 28.0, 13.0, Weight::Medium, 0.0, Color32::WHITE);
        self.land(ui, cat_from, Part::Cat);
        if response.clicked() {
            self.actions.push(action);
        }
        moving
    }

    /// "66%   2.1 of 3.1 GB   47 s left", centred on `cx`.
    fn figures(&self, p: &Painter, pal: &Pal, soft: Color32, cx: f32, y: f32, d: &DownloadView) {
        let mut parts: Vec<(String, Color32)> = Vec::new();
        match d.total_bytes {
            Some(total) if total > 0 => {
                parts.push((format!("{}%", d.downloaded_bytes * 100 / total), pal.ink));
                parts.push((fmt::of(d.downloaded_bytes, total), soft));
            }
            _ if fmt::checking(d).is_some() => return,
            _ => parts.push((fmt::size(d.downloaded_bytes), soft)),
        }
        if let (Status::Downloading, Some(eta)) = (&d.status, d.eta_secs) {
            parts.push((format!("{} left", fmt::duration(eta)), soft));
        }
        let widths: Vec<f32> = parts.iter().map(|(s, _)| draw::measure(p, s, 12.0, Weight::Medium, 0.0).x).collect();
        let mut x = cx - (widths.iter().sum::<f32>() + 14.0 * (parts.len() - 1) as f32) / 2.0;
        for ((s, ink), w) in parts.iter().zip(&widths) {
            draw::text(p, pos2(x, y), Align2::LEFT_CENTER, s, 12.0, Weight::Medium, *ink);
            x += w + 14.0;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn hero_detailed(&mut self, ui: &mut egui::Ui, p: &Painter, pal: &Pal, rect: Rect, _sit: Situation, now: f64, dt: f32) -> bool {
        let tone = theme::Tone::new(theme::hero_stops(self.g1.color(), self.g2.color(), pal.dark), rect);
        let Some(d) = self.current().cloned() else { return false };
        let live = self.live();
        let (cx, left, right) = (rect.center().x, rect.left() + 22.0, rect.right() - 22.0);
        let width = right - left;
        let k = self.shape.scale;
        let grow = (k - 1.0) * 60.0;

        // The lower half is placed from the bottom up (buttons, caption, networks); the chart
        // takes what is left between it and the figures, within sensible bounds, and whatever
        // is still spare is shared out above and below the figures. So the panel suits a short
        // window (one network row, a low chart, or no chart at all) and a tall one alike.
        let caption_y = rect.bottom() - 118.0;
        let below = caption_y - 22.0;
        let space = below - (rect.top() + 262.0 + grow);
        let fit = ((space - 8.0 - 76.0 - 42.0) / 36.0).floor().max(1.0) as usize;
        let rows = self.networks.len().min(fit).min(6);
        let nets_h = if rows == 0 { 0.0 } else { 8.0 + 36.0 * rows as f32 };
        let nets_top = below - nets_h;
        let labels_y = nets_top - 24.0;
        let chart_h = (space - nets_h - 42.0).min(150.0);
        let show_chart = chart_h >= 48.0;
        let used = nets_h + if show_chart { 42.0 + chart_h } else { 0.0 };
        let top = rect.top() + ((space - used) * 0.5).max(0.0);
        let chart = Rect::from_min_max(pos2(left, labels_y - 18.0 - chart_h), pos2(right, labels_y - 18.0));

        draw::text_ex(p, pos2(cx, top + 85.0), Align2::CENTER_CENTER, &d.file_name, 13.0, Weight::Medium, pal.ink, 0.0, width);
        let soft = tone.soft(top + 106.0);
        let (state, state_ink) = match &d.status {
            Status::Downloading => ("Downloading", soft),
            Status::Starting => (fmt::checking(&d).unwrap_or("Starting"), soft),
            Status::Queued => ("Waiting its turn", soft),
            Status::Paused => ("Paused", soft),
            Status::Completed => ("Finished", soft),
            Status::Failed(why) => (why.as_str(), theme::WARN),
        };
        crate::brand::line(p, pal, &d.url, fmt::host(&d.url), state, pos2(cx, top + 106.0), 0.5, 11.5, state_ink, width);
        // Sampled twice a second, like the total, so the digits finish rolling before they change.
        self.big_speed(p, pal, cx, top + 164.0 + grow * 0.5, if d.status == Status::Downloading { self.shown_dl_speed } else { 0.0 }, 76.0 * k);
        self.figures(p, pal, tone.soft(top + 216.0 + grow), cx, top + 216.0 + grow, &d);
        if self.settings.slow_mode {
            draw::text(p, pos2(cx, top + 240.0 + grow), Align2::CENTER_CENTER, &format!("Limit {} MB/s", self.settings.slow_limit_mb), 11.0, Weight::Medium, tone.soft(top + 240.0 + grow));
        }

        if show_chart {
            // The chart wears the panel's colour, or the colour of the place the download is from.
            let brand = crate::brand::of(&d.url);
            let line = brand.map_or(self.g1.color(), |b| b.color(pal));
            let ring = if pal.dark { Color32::from_rgb(8, 8, 10) } else { Color32::from_rgb(0xf1, 0xef, 0xea) };
            let (average, peak) = self.chart(p, chart, line, ring, dt);
            let pair = |x: f32, anchor: Align2, label: &str, value: f64| {
                let value = fmt::speed(value);
                if anchor == Align2::LEFT_CENTER {
                    let r = draw::text(p, pos2(x, labels_y), anchor, label, 11.0, Weight::Medium, tone.soft(labels_y));
                    draw::text(p, pos2(r.right() + 4.0, labels_y), anchor, &value, 11.0, Weight::Medium, tone.strong(labels_y));
                } else {
                    let r = draw::text(p, pos2(x, labels_y), anchor, &value, 11.0, Weight::Medium, tone.strong(labels_y));
                    draw::text(p, pos2(r.left() - 4.0, labels_y), anchor, label, 11.0, Weight::Medium, tone.soft(labels_y));
                }
            };
            pair(left, Align2::LEFT_CENTER, "Average", average);
            pair(right, Align2::RIGHT_CENTER, "Peak", peak);
        }

        // Networks, each with its share and a switch.
        if rows > 0 {
            let nets = Rect::from_min_size(pos2(left, nets_top), vec2(width, nets_h));
            draw::card(p, nets, 14.0, pal.strip, pal.line);
            let total_speed: f64 = self.networks.iter().map(|n| n.speed).sum();
            let networks: Vec<_> = self.networks.iter().take(rows).cloned().collect();
            for (i, n) in networks.iter().enumerate() {
                let row = Rect::from_min_size(pos2(nets.left() + 12.0, nets.top() + 4.0 + 36.0 * i as f32), vec2(nets.width() - 24.0, 36.0));
                let cy = row.center().y;
                if i > 0 {
                    p.line_segment([row.left_top(), row.right_top()], Stroke::new(1.0, pal.line));
                }
                let ink = if n.selected { pal.ink } else { pal.muted };
                let tint = crate::app::net_color(i);
                draw::icon(p, pos2(row.left() + 6.0, cy), 14.0, if n.selected { tint } else { pal.muted.gamma_multiply(0.6) }, 1.4, self.network_icon(n));
                draw::text_ex(p, pos2(row.left() + 22.0, cy), Align2::LEFT_CENTER, &self.network_name(n), 12.5, Weight::Medium, ink, 0.0, row.width() - 196.0);
                let (speed, share) = if !n.selected {
                    ("Off".to_owned(), "–".to_owned())
                } else if total_speed > 1.0 {
                    (fmt::speed(n.speed), format!("{:.0}%", n.speed / total_speed * 100.0))
                } else {
                    (fmt::speed(n.speed), "–".to_owned())
                };
                draw::text(p, pos2(row.right() - 90.0, cy), Align2::RIGHT_CENTER, &speed, 12.5, Weight::Medium, ink);
                draw::text(p, pos2(row.right() - 40.0, cy), Align2::RIGHT_CENTER, &share, 11.5, Weight::Medium, pal.muted);
                let sw = Rect::from_min_size(pos2(row.right() - 28.0, cy - 8.0), vec2(28.0, 16.0));
                switch(ui, p, pal, sw, n.selected, ("net", &n.network.id));
                if hit(ui, sw.expand(6.0), ("net-hit", &n.network.id), live).clicked() {
                    self.actions.push(Action::ToggleNetwork(n.network.id.clone()));
                }
            }
        }

        // (The chunk grid that sat here was dropped, as in the Beta.)
        let more = self.networks.len() - rows;
        let mut label = format!("{} stream{} · Saving to {}", d.streams, if d.streams == 1 { "" } else { "s" }, fmt::tilde(d.path.parent().unwrap_or(&self.engine.download_dir())));
        if more > 0 {
            // The ones that didn't fit are a click away, not gone.
            label = format!("{more} more network{} in Settings · {label}", if more == 1 { "" } else { "s" });
        }
        draw::text_ex(p, pos2(left, caption_y), Align2::LEFT_CENTER, &label, 10.5, Weight::Medium, tone.soft(caption_y), 0.0, width);
        self.detail_buttons(ui, p, pal, pos2(cx, rect.bottom() - 52.0), 1.0, &d, now, dt)
    }

    /// Show in folder, the cat (pause / resume this download), hold to cancel.
    #[allow(clippy::too_many_arguments)]
    fn detail_buttons(&mut self, ui: &mut egui::Ui, p: &Painter, pal: &Pal, center: Pos2, size: f32, d: &DownloadView, now: f64, dt: f32) -> bool {
        let from = drawn_so_far(ui);
        let moving = self.detail_buttons_inner(ui, p, pal, center, size, d, now, dt);
        self.land(ui, from, Part::Cat);
        moving
    }

    #[allow(clippy::too_many_arguments)]
    fn detail_buttons_inner(&mut self, ui: &mut egui::Ui, p: &Painter, pal: &Pal, center: Pos2, size: f32, d: &DownloadView, now: f64, dt: f32) -> bool {
        let live = self.live();
        let (fill, edge, ink) = (Color32::from_white_alpha(31), Color32::from_white_alpha(102), Color32::WHITE);
        let (apart, small) = (66.0 * size, 20.0 * size);
        if round_button(ui, p, center - vec2(apart, 0.0), small, fill, edge, ink, Icon::Folder, 16.0 * size, "hero-folder", live).on_hover_text(crate::app::SHOW_IN_FOLDER).clicked() {
            self.actions.push(Action::Reveal(d.path.clone()));
        }
        let (base, play) = match &d.status {
            Status::Completed => (Mood::Happy, false),
            Status::Failed(_) => (Mood::Worried, false),
            Status::Paused => (Mood::Neutral, true),
            _ => (Mood::Neutral, false),
        };
        let (response, moving) = self.pet_button(ui, p, pal, center, 32.0 * size, 44.0 * size, base, play, true, now, dt);
        if response.clicked() {
            self.actions.push(match &d.status {
                Status::Paused | Status::Failed(_) => Action::Resume(d.id),
                Status::Completed => Action::Reveal(d.path.clone()),
                _ => Action::Pause(d.id),
            });
        }
        let cancel_at = center + vec2(apart, 0.0);
        let cancel = round_button(ui, p, cancel_at, small, fill, edge, ink, Icon::Cross, 15.0 * size, "hero-cancel", live).on_hover_text(if d.status == Status::Completed { "Hold to take off the list" } else { "Hold to cancel" });
        // A tap asks first; holding skips the question.
        let held = self.hold(ui, &cancel, egui::Id::unique(("hold-x", d.id)), live);
        if held.tapped {
            self.actions.push(Action::Ask(if d.status == Status::Completed { Confirm::Remove(d.id) } else { Confirm::Cancel(d.id) }));
        }
        if held.fired {
            // A finished file stays on disk; the unfinished part always goes.
            self.actions.push(Action::Remove(d.id, false));
        }
        if held.progress > 0.0 && !held.fired {
            let points = (0..=(held.progress * 48.0) as usize).map(|i| {
                let a = (i as f32 / 48.0) * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
                cancel_at + vec2(a.cos(), a.sin()) * (small + 2.0)
            });
            p.line(points.collect(), Stroke::new(2.0, ink));
            return true;
        }
        moving
    }

    fn chart(&mut self, p: &Painter, rect: Rect, ink: Color32, ring: Color32, dt: f32) -> (f64, f64) {
        const WINDOW: f64 = 15.0;
        const DELAY: f64 = 1.2;
        let list: Vec<(f64, f32)> = self.chart_samples.iter().copied().collect();
        // Average and peak are of what the chart shows, not of readings that have left it.
        let busy: Vec<f32> = list.iter().filter(|s| s.0 >= self.now - WINDOW - DELAY && (!self.motion() || s.0 <= self.now - DELAY)).map(|s| s.1).filter(|v| *v > 0.0).collect();
        let peak = busy.iter().copied().fold(0.0f32, f32::max);
        let average = if busy.is_empty() { 0.0 } else { busy.iter().sum::<f32>() / busy.len() as f32 };
        if list.is_empty() {
            return (0.0, 0.0);
        }
        let still = !self.motion();
        let at = if still { list[list.len() - 1].0 } else { self.now - DELAY };
        let from = at - WINDOW;

        // The tip: between the readings either side of this moment, eased so it never kinks.
        let mut tip_v = list[list.len() - 1].1;
        for i in (1..list.len()).rev() {
            if list[i - 1].0 <= at && list[i].0 > at {
                let k = ((at - list[i - 1].0) / (list[i].0 - list[i - 1].0)) as f32;
                tip_v = list[i - 1].1 + (list[i].1 - list[i - 1].1) * (k * k * (3.0 - 2.0 * k));
                break;
            }
        }
        if list[0].0 > at {
            tip_v = list[0].1;
        }
        // Height: what is on screen and what the tip is heading for, critically damped.
        let top = list.iter().filter(|s| s.0 >= from - 1.0).map(|s| s.1).fold(tip_v, f32::max);
        let target = top.max(32.0 * 1024.0) * 1.15;
        if self.chart_scale == 0.0 || still {
            self.chart_scale = target;
            self.chart_vel = 0.0;
        } else {
            let (w, step) = (6.0, dt.min(0.05));
            self.chart_vel += (w * w * (target - self.chart_scale) - 2.0 * w * self.chart_vel) * step;
            self.chart_scale += self.chart_vel * step;
        }
        if self.chart_scale < tip_v * 1.02 {
            self.chart_scale = tip_v * 1.02;
            self.chart_vel = self.chart_vel.max(0.0);
        }
        if !still && (!busy.is_empty() || (self.chart_scale - target).abs() > target * 0.01) {
            self.animate_for(0.2);
        }

        let (left, right) = (rect.left() + 4.0, rect.right() - 4.0);
        let span = right - left;
        let scale = self.chart_scale;
        let y = |v: f32| rect.top() + 10.0 + (1.0 - v / scale) * (rect.height() - 22.0);
        let mut points: Vec<Pos2> = Vec::new();
        for (i, s) in list.iter().enumerate() {
            if s.0 > at {
                break;
            }
            // One reading past the left edge, so the line runs off it rather than ending.
            if s.0 < from && list.get(i + 1).is_some_and(|n| n.0 < from) {
                continue;
            }
            points.push(pos2(right - ((at - s.0) / WINDOW) as f32 * span, y(s.1)));
        }
        let tip = pos2(right, y(tip_v));
        if points.last().is_some_and(|l| right - l.x < 0.5) {
            points.pop();
        }
        points.push(tip);
        if points.len() < 2 {
            // Nothing behind it yet: the line grows out of the dot.
            points.insert(0, tip - vec2(1.0, 0.0));
        }
        // A smooth path through the points (Catmull-Rom as cubic Béziers), flattened.
        let mut curve = vec![points[0]];
        for i in 0..points.len() - 1 {
            let p0 = points[i.saturating_sub(1)];
            let (p1, p2) = (points[i], points[i + 1]);
            let p3 = points[(i + 2).min(points.len() - 1)];
            let (c1, c2) = (p1 + (p2 - p0) / 6.0, p2 - (p3 - p1) / 6.0);
            for k in 1..=8 {
                let t = k as f32 / 8.0;
                let u = 1.0 - t;
                curve.push((p1.to_vec2() * (u * u * u) + c1.to_vec2() * (3.0 * u * u * t) + c2.to_vec2() * (3.0 * u * t * t) + p2.to_vec2() * (t * t * t)).to_pos2());
            }
        }
        // Fades in from the left: nothing at the edge, 35% at 18% of the width, full by 48%.
        let mask = |x: f32| {
            let k = ((x - rect.left()) / rect.width()).clamp(0.0, 1.0);
            if k < 0.18 { 0.35 * k / 0.18 } else { (0.35 + 0.65 * (k - 0.18) / 0.30).min(1.0) }
        };
        let p = p.with_clip_rect(Rect::from_min_max(pos2(rect.left(), rect.top() - 8.0), pos2(rect.right() + 8.0, rect.bottom())));
        // The fill under the line: 38% at the top of the chart, 8% at 60% down, none at the foot.
        let depth = |py: f32| {
            let k = ((py - rect.top()) / rect.height()).clamp(0.0, 1.0);
            if k < 0.6 { 0.38 - 0.30 * k / 0.6 } else { 0.08 * (1.0 - (k - 0.6) / 0.4) }
        };
        let mid_y = rect.top() + rect.height() * 0.6;
        let mut mesh = egui::Mesh::default();
        for (i, c) in curve.iter().enumerate() {
            let m = mask(c.x);
            let mid = c.y.max(mid_y);
            mesh.colored_vertex(*c, ink.gamma_multiply(depth(c.y) * m));
            mesh.colored_vertex(pos2(c.x, mid), ink.gamma_multiply(depth(mid) * m));
            mesh.colored_vertex(pos2(c.x, rect.bottom()), Color32::TRANSPARENT);
            if i > 0 {
                let b = (i as u32 - 1) * 3;
                for (q0, q1, q2) in [(b, b + 3, b + 1), (b + 1, b + 3, b + 4), (b + 1, b + 4, b + 2), (b + 2, b + 4, b + 5)] {
                    mesh.add_triangle(q0, q1, q2);
                }
            }
        }
        p.add(egui::Shape::mesh(mesh));
        for pair in curve.windows(2) {
            p.line_segment([pair[0], pair[1]], Stroke::new(2.0, ink.gamma_multiply(mask(pair[1].x))));
        }
        p.circle_filled(tip, 6.0, ring);
        p.circle_filled(tip, 4.0, ink);
        (average as f64, peak as f64)
    }
}

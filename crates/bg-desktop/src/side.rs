//! The right side: the downloads list, in the Simple and the Detailed layout.

use crate::app::{drawn_so_far, hit, link, pill_button, round_button, switch, Action, App, Confirm, Filter, ListFilter, Part, Sheet};
use crate::draw::{self, Icon, Weight};
use crate::fmt;
use crate::theme::{self, Pal};
use bandwidthgoblin_core::{DownloadView, Status};
use eframe::egui::{self, pos2, vec2, Align2, Color32, Painter, Rect, Sense, Stroke, StrokeKind};

fn is_active(d: &DownloadView) -> bool {
    d.status != Status::Completed
}

fn fraction(d: &DownloadView) -> Option<f32> {
    d.total_bytes.filter(|t| *t > 0).map(|t| (d.downloaded_bytes as f64 / t as f64) as f32)
}

fn passes(filter: ListFilter, status: &Status) -> bool {
    match filter {
        ListFilter::All => true,
        ListFilter::InProgress => !matches!(status, Status::Completed | Status::Failed(_)),
        ListFilter::Finished => *status == Status::Completed,
        ListFilter::Attention => matches!(status, Status::Failed(_)),
    }
}

impl App {
    /// Whether the list, as filtered and searched right now, shows this download.
    pub fn listed(&self, d: &DownloadView) -> bool {
        if self.settings.detailed {
            let needle = self.search.trim().to_lowercase();
            passes(self.list_filter, &d.status) && (needle.is_empty() || d.file_name.to_lowercase().contains(&needle) || d.url.to_lowercase().contains(&needle))
        } else {
            match self.filter {
                Filter::All => true,
                Filter::Active => is_active(d),
                Filter::Done => !is_active(d),
            }
        }
    }

    /// The left and right edges of the list's column, and the header line's height.
    fn column(&self, ui: &egui::Ui, rect: Rect) -> (f32, f32, f32) {
        // Beside the panel the header shares the window's top line, so it can be dragged by it.
        if self.shape.slide >= 1.0 {
            crate::app::drag_strip(ui, rect, "drag-side");
        }
        let pad = ((rect.width() - crate::app::COLUMN) / 2.0).max(24.0);
        (rect.left() + pad, rect.right() - pad, rect.top() + crate::app::BAR_Y)
    }

    /// In a narrow window, where the panel has stepped aside: the cat (pause all, resume all
    /// or feed me a link) and beside it the total speed and what is going on, on one line.
    fn status(&mut self, ui: &mut egui::Ui, p: &Painter, pal: &Pal, left: f32, cy: f32) {
        let sit = self.situation();
        let (base, play, label, action) = Self::all_action(sit);
        let (now, dt) = (self.now, self.dt);
        let (response, moving) = self.pet_button(ui, p, pal, pos2(left + 13.0, cy), 13.0, 17.0, base, play, false, now, dt);
        if moving {
            self.animate_for(0.2);
        }
        if response.on_hover_text(label).clicked() {
            self.actions.push(action);
        }
        let (status, _) = self.summary(sit);
        let mut x = left + 36.0;
        if sit == crate::theme::Situation::Downloading {
            let speed = draw::text(p, pos2(x, cy), Align2::LEFT_CENTER, &fmt::speed(self.shown_speed), 12.5, Weight::Semi, pal.ink);
            x = speed.right() + 8.0;
        }
        draw::text(p, pos2(x, cy), Align2::LEFT_CENTER, &status, 11.5, Weight::Medium, pal.muted);
    }

    /// The button that starts a download: the words where there is room (`wide` across), a
    /// "+" where there is not. It grows and shrinks between the two; the words roll in and
    /// away, and the "+" turns as it leaves.
    fn new_button(&mut self, ui: &egui::Ui, p: &Painter, pal: &Pal, right: f32, cy: f32, wide: f32) -> Rect {
        const WORDS: f32 = 140.0;
        let w = crate::anim::motion(ui.ctx(), "new-width", wide, crate::anim::Motion::FastSpatial, self.motion());
        let open = ((w - 48.0) / (WORDS - 48.0)).clamp(0.0, 1.0);
        let home = Rect::from_min_size(pos2(right - w, cy - 16.0), vec2(w, 32.0));
        let response = hit(ui, home, "new", self.live()).on_hover_text("New download");
        let press = crate::anim::motion(ui.ctx(), "new-press", response.is_pointer_button_down_on() as u8 as f32, crate::anim::Motion::FastSpatial, true);
        let new = home.shrink2(vec2(1.2 * press, 2.0 * press));
        p.rect_filled(new, new.height() / 2.0, if response.hovered() { pal.button.gamma_multiply(0.86) } else { pal.button });
        let inside = p.with_clip_rect(new.intersect(p.clip_rect()));
        if open < 1.0 {
            // The plus: two strokes, turning a quarter and fading as the words come.
            let (turn, ink) = (open * std::f32::consts::FRAC_PI_2, pal.button_ink.gamma_multiply(1.0 - open));
            for a in [turn, turn + std::f32::consts::FRAC_PI_2] {
                let arm = vec2(a.cos(), a.sin()) * 5.5;
                inside.line_segment([new.center() - arm, new.center() + arm], Stroke::new(1.8, ink));
            }
        }
        let words = if wide > 48.0 { "New download" } else { "" };
        self.word(&inside, "new-words", words, new.center().x, 0.5, cy, 13.0, Weight::Medium, 0.0, pal.button_ink);
        if w != wide {
            self.animate_for(0.1);
        }
        if response.clicked() {
            self.actions.push(Action::Open(Sheet::New));
        }
        home
    }

    /// One row of the list: its place, and a click area that follows the download (not the
    /// position, which changes as the list re-sorts under an open menu or a pressed button).
    fn row(&mut self, ui: &mut egui::Ui, height: f32, d: &DownloadView) -> (Rect, egui::Response) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
        let response = ui.interact(rect, egui::Id::unique(("row", d.id)), if self.live() { Sense::click() } else { Sense::hover() });
        // Rows already in the list when it is first scrolled to are not new arrivals.
        let now = self.now;
        self.born.entry(d.id).or_insert(now);
        (rect, response)
    }

    pub fn side(&mut self, ui: &mut egui::Ui, pal: &Pal, rect: Rect) {
        // A download's own page takes the list's place; if the download has gone, so has the page.
        if let Some(d) = self.page.and_then(|id| self.downloads.iter().find(|d| d.id == id)).cloned() {
            self.side_page(ui, pal, rect, &d);
            return;
        }
        self.page = None;
        if self.settings.detailed {
            self.side_detailed(ui, pal, rect);
        } else {
            self.side_simple(ui, pal, rect);
        }
    }

    /// The list area: a scrolling column of fixed-height rows.
    fn list(&mut self, ui: &mut egui::Ui, area: Rect, gap: f32, mut rows: impl FnMut(&mut Self, &mut egui::Ui)) {
        // No scroll bar is drawn: the list scrolls by wheel or trackpad, and its rows melting
        // away at the foot show there is more.
        ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
            ui.set_clip_rect(area);
            egui::ScrollArea::vertical().auto_shrink(false).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, gap);
                ui.add_space(4.0);
                rows(self, ui);
                ui.add_space(30.0);
            });
        });
        // The rows melt away into the page as they reach the footer, instead of being cut.
        let bg = if ui.visuals().dark_mode { Pal::dark() } else { Pal::light() }.bg;
        let band = Rect::from_min_max(pos2(area.left() - 8.0, area.bottom() - 40.0), pos2(area.right() + 8.0, area.bottom()));
        let mut mesh = egui::Mesh::default();
        for (i, t) in [0.0f32, 0.35, 0.7, 1.0].into_iter().enumerate() {
            let y = band.top() + band.height() * t;
            let color = bg.gamma_multiply(t * t * (3.0 - 2.0 * t));
            mesh.colored_vertex(pos2(band.left(), y), color);
            mesh.colored_vertex(pos2(band.right(), y), color);
            if i > 0 {
                let b = i as u32 * 2;
                mesh.add_triangle(b - 2, b - 1, b);
                mesh.add_triangle(b - 1, b, b + 1);
            }
        }
        ui.painter().add(egui::Shape::mesh(mesh));
    }

    fn menu(&mut self, response: &egui::Response, d: &DownloadView) {
        response.context_menu(|ui| {
            let mut pick = |ui: &mut egui::Ui, label: &str, action: Action| {
                if ui.button(label).clicked() {
                    self.actions.push(action);
                    ui.close();
                }
            };
            match &d.status {
                Status::Paused => pick(ui, "Resume", Action::Resume(d.id)),
                Status::Failed(_) => pick(ui, "Try again", Action::Resume(d.id)),
                Status::Completed => {}
                _ => pick(ui, "Pause", Action::Pause(d.id)),
            }
            pick(ui, crate::app::SHOW_IN_FOLDER, Action::Reveal(d.path.clone()));
            ui.separator();
            pick(ui, "Copy link", Action::CopyLink(d.url.clone()));
            ui.separator();
            match &d.status {
                Status::Completed => {
                    pick(ui, "Remove from list", Action::Ask(Confirm::Remove(d.id)));
                    pick(ui, "Delete file", Action::Ask(Confirm::Delete(d.id)));
                }
                Status::Failed(_) => pick(ui, "Remove from list", Action::Ask(Confirm::Cancel(d.id))),
                _ => pick(ui, "Cancel download", Action::Ask(Confirm::Cancel(d.id))),
            }
        });
    }

    /// "● Direct link · cdn.kernel.org · Paused"
    fn meta(&self, p: &Painter, pal: &Pal, x: f32, cy: f32, max_width: f32, d: &DownloadView, with_size: bool) {
        let brand = crate::brand::of(&d.url);
        p.circle_filled(pos2(x + 3.5, cy), 3.5, brand.map_or(theme::WEB, |b| b.color(pal)));
        let lead = 12.0;
        let host = fmt::host(&d.url);
        // A place with a name of its own is named once, in its colour; any other link shows its address.
        let mut plain = format!("Direct link · {host}");
        let rest = match &d.status {
            Status::Queued => "Queued".to_owned(),
            Status::Starting => fmt::checking(d).unwrap_or("Starting").to_owned(),
            Status::Paused => "Paused".to_owned(),
            Status::Completed => {
                plain = "Direct link".to_owned();
                let mut text = fmt::size(d.downloaded_bytes);
                if brand.is_none() {
                    text.push_str(&format!(" · {host}"));
                }
                let when = fmt::when(d.added_at);
                if !when.is_empty() {
                    text.push_str(&format!(" · {when}"));
                }
                text
            }
            Status::Failed(why) => {
                draw::text_ex(p, pos2(x + lead, cy), Align2::LEFT_CENTER, why, 11.5, Weight::Medium, theme::WARN, 0.0, max_width - lead);
                return;
            }
            Status::Downloading => match (with_size, d.total_bytes) {
                (true, Some(total)) => {
                    plain = "Direct link".to_owned();
                    let mut text = fmt::of(d.downloaded_bytes, total);
                    if let Some(eta) = d.eta_secs {
                        text.push_str(&format!(" · {} left", fmt::duration(eta)));
                    }
                    text
                }
                _ => String::new(),
            },
        };
        crate::brand::line(p, pal, &d.url, &plain, &rest, pos2(x + lead, cy), 0.0, 11.5, pal.muted, max_width - lead);
    }

    fn progress_bar(&self, ui: &egui::Ui, p: &Painter, pal: &Pal, rect: Rect, d: &DownloadView) {
        // Glides to the new value, like the design's one-second transition.
        let shown = crate::anim::motion(ui.ctx(), ("bar", d.id), fraction(d).unwrap_or(0.0), crate::anim::Motion::SlowEffects, self.motion());
        // On its way down the bar wears the colour of the place it comes from; at rest it is grey.
        let colors: Vec<Color32> = if !matches!(d.status, Status::Downloading | Status::Starting) {
            vec![pal.faint]
        } else {
            crate::brand::of(&d.url).map_or_else(|| theme::WEB_GRADIENT.to_vec(), |b| b.bar(pal))
        };
        draw::bar(p, rect, shown, pal.track, &colors);
    }

    /// The theme and Settings buttons at the right end of both headers. Returns their left edge.
    fn header_buttons(&mut self, ui: &egui::Ui, p: &Painter, pal: &Pal, right: f32, cy: f32) -> f32 {
        let live = self.live();
        let gear = pos2(right - 15.0, cy);
        if round_button(ui, p, gear, 15.0, Color32::TRANSPARENT, Color32::TRANSPARENT, pal.ink, Icon::Gear, 15.0, "settings", live).on_hover_text("Settings").clicked() {
            self.actions.push(Action::Open(Sheet::Settings));
        }
        let theme_at = pos2(gear.x - 44.0, cy);
        let (which, tip) = if pal.dark { (Icon::Sun, "Switch to light theme") } else { (Icon::Moon, "Switch to dark theme") };
        if round_button(ui, p, theme_at, 15.0, Color32::TRANSPARENT, Color32::TRANSPARENT, pal.ink, which, 15.0, "theme", live).on_hover_text(tip).clicked() {
            self.settings.theme = if pal.dark { "light" } else { "dark" }.into();
        }
        theme_at.x - 15.0 - 18.0
    }

    // ---------- Simple ----------

    fn side_simple(&mut self, ui: &mut egui::Ui, pal: &Pal, rect: Rect) {
        let live = self.live();
        let p = ui.painter_at(rect);
        let (left, right, cy) = self.column(ui, rect);
        let part = drawn_so_far(ui);
        let active = self.downloads.iter().filter(|d| is_active(d)).count();
        let done = self.downloads.len() - active;
        // Tabs as in the Beta: a soft pill glides behind the current one; the others sit back,
        // greyed and softly out of focus, and sharpen as the pointer reaches them.
        let tabs = [("All", self.downloads.len(), Filter::All), ("Active", active, Filter::Active), ("Done", done, Filter::Done)];
        let widths: Vec<f32> = tabs.iter().map(|(label, count, _)| draw::measure(&p, label, 15.0, Weight::Medium, 0.0).x + draw::measure(&p, &count.to_string(), 9.0, Weight::Medium, 0.0).x + 28.0).collect();
        let tabs_w = widths.iter().sum::<f32>() + 4.0 * (tabs.len() - 1) as f32;
        let buttons_left = self.header_buttons(ui, &p, pal, right, cy);
        // What fits on the line decides what is on it: as the window narrows the button
        // shrinks to a "+" first, then the heading makes way for the tabs.
        let title_w = draw::measure(&p, "Downloads", 24.0, Weight::Display, -0.6).x;
        let room = buttons_left - left;
        let cta_w = if room >= title_w + 24.0 + tabs_w + 20.0 + 140.0 { 140.0 } else { 48.0 };
        let mut x = left;
        if room >= title_w + 24.0 + tabs_w + 20.0 + cta_w {
            let title = self.word(&p, "heading", "Downloads", left, 0.0, cy, 24.0, Weight::Display, -0.6, pal.ink);
            x = title.right() + 24.0;
        }
        let mut cells = Vec::new();
        for w in &widths {
            cells.push(Rect::from_min_size(pos2(x, cy - 16.0), vec2(*w, 32.0)));
            x += w + 4.0;
        }
        let on = tabs.iter().position(|t| t.2 == self.filter).unwrap_or(0);
        let secs = if self.motion() { 0.28 } else { 0.0 };
        // Measured from the first tab, so it slides between tabs but never trails a moving layout.
        let pill_x = cells[0].left() + crate::anim::motion(ui.ctx(), "tab-x", cells[on].left() - cells[0].left(), crate::anim::Motion::FastSpatial, secs > 0.0);
        let pill_w = crate::anim::motion(ui.ctx(), "tab-w", cells[on].width(), crate::anim::Motion::FastSpatial, secs > 0.0);
        p.rect_filled(Rect::from_min_size(pos2(pill_x, cy - 16.0), vec2(pill_w, 32.0)), 16.0, pal.seg);
        for ((label, count, filter), cell) in tabs.iter().zip(&cells) {
            let response = hit(ui, *cell, ("tab", label), live);
            let focus = crate::anim::motion(ui.ctx(), ("tab-focus", label), if self.filter == *filter || response.hovered() { 1.0 } else { 0.0 }, crate::anim::Motion::Effects, self.motion());
            let ink = crate::anim::mix(pal.muted, pal.ink, focus);
            let blur = 1.0 - focus;
            let text = draw::text_soft(&p, pos2(cell.left() + 13.0, cy), Align2::LEFT_CENTER, label, 15.0, Weight::Medium, ink, blur);
            draw::text_soft(&p, pos2(text.right() + 2.0, cy - 6.0), Align2::LEFT_CENTER, &count.to_string(), 9.0, Weight::Medium, ink, blur);
            if response.clicked() {
                self.filter = *filter;
                self.list_at = self.now;
                self.animate_for(0.5);
            }
        }
        // On the sheet, once there is a list, the way in is the round button floating over its
        // corner (drawn last, below), as on a phone.
        let floating = false;
        if floating {
        } else {
            self.new_button(ui, &p, pal, buttons_left, cy, cta_w);
        }
        self.land(ui, part, Part::Toolbar);

        let part = drawn_so_far(ui);
        let area = Rect::from_min_max(pos2(left, cy + 34.0), pos2(right, rect.bottom() - 40.0));
        let filter = self.filter;
        let shown: Vec<DownloadView> = self.downloads.iter().filter(|d| self.listed(d)).cloned().collect();
        if shown.is_empty() {
            let message = match filter {
                Filter::All => "Nothing to eat yet",
                Filter::Active => "Nothing on the fire right now",
                Filter::Done => "Nothing devoured yet",
            };
            if self.downloads.is_empty() {
                // Nothing at all yet: say so, and offer the way in.
                let top = area.top() + 46.0;
                let cx = area.center().x;
                self.word(&p, "empty", message, cx, 0.5, top, 16.0, Weight::Display, 0.0, pal.ink);
                draw::text(&p, pos2(cx, top + 30.0), Align2::CENTER_CENTER, "Paste a link (⌘V) anywhere in this window. I’ll eat the lot.", 12.5, Weight::Medium, pal.muted);
                let button = Rect::from_center_size(pos2(cx, top + 78.0), vec2(188.0, 34.0));
                if pill_button(ui, &p, button, "+  New download   ⌘N", 13.0, Some(pal.button), None, pal.button_ink, "empty-new", live).clicked() {
                    self.actions.push(Action::Open(Sheet::New));
                }
            } else {
                draw::text(&p, area.center(), Align2::CENTER_CENTER, message, 13.0, Weight::Medium, pal.muted);
            }
        }
        self.list(ui, area, 10.0, |app, ui| {
            for d in &shown {
                let height = match d.status {
                    Status::Completed => 64.0,
                    Status::Queued => 84.0,
                    _ => 122.0,
                };
                let (card, response) = app.row(ui, height, d);
                if ui.is_rect_visible(card) {
                    app.simple_card(ui, pal, card, &response, d);
                }
                app.menu(&response, d);
            }
        });
        self.land(ui, part, Part::List);

        let part = drawn_so_far(ui);
        if floating {
            let at = pos2(right - 28.0, rect.bottom() - 76.0);
            let response = hit(ui, Rect::from_center_size(at, vec2(56.0, 56.0)), "new", live).on_hover_text("New download");
            p.circle_filled(at + vec2(0.0, 3.0), 29.0, Color32::from_black_alpha(26));
            p.circle_filled(at, 28.0, if response.hovered() { pal.button.gamma_multiply(0.86) } else { pal.button });
            draw::icon(&p, at, 18.0, pal.button_ink, 2.0, Icon::Plus);
            if response.clicked() {
                self.actions.push(Action::Open(Sheet::New));
            }
        }
        // A quiet footer: where settings and credits live in this layout.
        let fy = rect.bottom() - 20.0;
        let quiet = pal.muted;
        if self.shape.slide <= 0.0 {
            self.status(ui, &p, pal, left, fy);
        } else if link(ui, &p, pos2(left, fy), Align2::LEFT_CENTER, "About and credits", 11.5, quiet, pal.ink, "foot-about", live).clicked() {
            self.actions.push(Action::Open(Sheet::About));
        }
        let nets = self.networks.iter().filter(|n| n.selected).count();
        let free = self.free.map_or(String::new(), |f| format!(" · {} free", fmt::size(f)));
        let note = format!("{nets} network{} in use{free}", if nets == 1 { "" } else { "s" });
        draw::text_ex(&p, pos2(right, fy), Align2::RIGHT_CENTER, &note, 11.5, Weight::Medium, quiet, 0.0, right - left - if self.shape.slide <= 0.0 { 250.0 } else { 150.0 });
        self.land(ui, part, Part::Footer);
    }

    // ---------- One download's page ----------

    /// Everything about one download, in place of the list: what it is, how far along,
    /// what can be done with it and (in Detailed) what each network brought.
    /// The ways out: the link at the top, Escape, or the download leaving the list.
    fn side_page(&mut self, ui: &mut egui::Ui, pal: &Pal, rect: Rect, d: &DownloadView) {
        let live = self.live();
        let p = ui.painter_at(rect);
        let (left, right, cy) = self.column(ui, rect);
        let part = drawn_so_far(ui);
        self.header_buttons(ui, &p, pal, right, cy);
        let back = hit(ui, Rect::from_min_size(pos2(left - 6.0, cy - 16.0), vec2(118.0, 32.0)), "page-back", live);
        let ink = if back.hovered() { pal.ink } else { pal.muted };
        p.line(vec![pos2(left + 6.0, cy - 5.0), pos2(left + 1.0, cy), pos2(left + 6.0, cy + 5.0)], Stroke::new(1.6, ink));
        draw::text(&p, pos2(left + 16.0, cy), Align2::LEFT_CENTER, "Downloads", 14.0, Weight::Medium, ink);
        if back.clicked() {
            self.actions.push(Action::Page(None));
        }
        p.line_segment([pos2(rect.left(), cy + 28.0), pos2(rect.right(), cy + 28.0)], Stroke::new(1.0, pal.line));
        self.land(ui, part, Part::Toolbar);
        let part = drawn_so_far(ui);
        // The page scrolls when what is on it (a torrent's files, the parts, the table) is
        // taller than the window, and melts away at the edge it runs under.
        let body = Rect::from_min_max(pos2(rect.left(), cy + 29.0), rect.max);
        if self.page_of != Some(d.id) {
            (self.page_of, self.page_scroll) = (Some(d.id), 0.0);
        }
        if live && ui.rect_contains_pointer(body) {
            self.page_scroll -= ui.input(|i| i.smooth_scroll_delta.y);
        }
        self.page_scroll = self.page_scroll.clamp(0.0, self.page_over.max(0.0));
        let scroll = self.page_scroll.round();
        let old_clip = ui.clip_rect();
        ui.set_clip_rect(body.intersect(old_clip));
        let end = self.side_page_body(ui, pal, rect, d, p.with_clip_rect(body.intersect(p.clip_rect())), (left, right, cy), scroll);
        ui.set_clip_rect(old_clip);
        self.page_over = end + scroll + 20.0 - rect.bottom();
        for (top, strength) in [(true, (scroll / 30.0).min(1.0)), (false, ((self.page_over - scroll) / 30.0).clamp(0.0, 1.0))] {
            if strength <= 0.0 {
                continue;
            }
            let (edge, inward) = if top { (body.top(), 34.0) } else { (body.bottom(), -44.0) };
            let mut mesh = egui::Mesh::default();
            for (i, t) in [0.0f32, 0.3, 0.65, 1.0].into_iter().enumerate() {
                let k = 1.0 - t;
                let color = pal.bg.gamma_multiply(strength * k * k * (3.0 - 2.0 * k));
                mesh.colored_vertex(pos2(body.left(), edge + inward * t), color);
                mesh.colored_vertex(pos2(body.right(), edge + inward * t), color);
                if i > 0 {
                    let b = i as u32 * 2;
                    mesh.add_triangle(b - 2, b - 1, b);
                    mesh.add_triangle(b - 1, b, b + 1);
                }
            }
            p.add(egui::Shape::mesh(mesh));
        }
        self.land(ui, part, Part::List);
    }

    fn side_page_body(&mut self, ui: &mut egui::Ui, pal: &Pal, rect: Rect, d: &DownloadView, p: Painter, (left, right, cy): (f32, f32, f32), scroll: f32) -> f32 {
        let live = self.live();
        // It rises in, as a swapped list does.
        let (lift, shown) = self.rise(self.list_at, 0.32, 8.0);
        let mut p = p.clone();
        p.set_opacity(shown);
        let detailed = self.settings.detailed;
        let width = (right - left).min(if detailed { 1180.0 } else { 560.0 });
        let (x0, x1) = if detailed { (left, left + width) } else { ((left + right - width) / 2.0, (left + right + width) / 2.0) };
        let cx = (x0 + x1) / 2.0;
        let (anchor, ax) = if detailed { (Align2::LEFT_CENTER, x0) } else { (Align2::CENTER_CENTER, cx) };
        // In Simple it sits a little way down the page, on its own; in Detailed it starts at the top.
        let room = rect.bottom() - (cy + 28.0);
        let mut y = cy + 28.0 + lift - scroll + if detailed { 36.0 } else { ((room - 300.0) * 0.36).max(36.0) };

        let width_top = width;
        // The name comes into focus as the page arrives.
        if shown < 0.97 && draw::measure(&p, &d.file_name, 19.0, Weight::Display, 0.0).x <= width_top {
            draw::text_soft(&p, pos2(ax, y), anchor, &d.file_name, 19.0, Weight::Display, pal.ink, 1.0 - shown);
        } else {
            draw::text_ex(&p, pos2(ax, y), anchor, &d.file_name, 19.0, Weight::Display, pal.ink, 0.0, width_top);
        }
        y += 26.0;
        let state = match &d.status {
            Status::Downloading => "Downloading".to_string(),
            Status::Starting => fmt::checking(d).unwrap_or("Starting").to_string(),
            Status::Queued => "Waiting its turn".to_string(),
            Status::Paused => "Paused".to_string(),
            Status::Completed => format!("Finished · {}", fmt::when(d.added_at)),
            Status::Failed(why) => why.clone(),
        };
        let tint = if matches!(d.status, Status::Failed(_)) { theme::WARN } else { pal.muted };
        crate::brand::line(&p, pal, &d.url, &format!("Direct link · {}", fmt::host(&d.url)), &state, pos2(ax, y), if detailed { 0.0 } else { 0.5 }, 12.0, tint, width_top);
        y += if detailed { 44.0 } else { 62.0 };

        // What each network brought.
        let rows: Vec<(String, Color32, u64, Option<Icon>)> = d
            .by_network
            .iter()
            .map(|(id, bytes)| match self.networks.iter().position(|n| n.network.id == *id) {
                Some(i) => (self.network_name(&self.networks[i]), crate::app::net_color(i), *bytes, Some(self.network_icon(&self.networks[i]))),
                None => (id.clone(), pal.faint, *bytes, None),
            })
            .collect();
        let sum: u64 = rows.iter().map(|r| r.2).sum();
        let feeds: Vec<crate::page::Feed> = rows.iter().map(|r| crate::page::Feed { name: r.0.clone(), color: r.1, share: if sum > 0 { r.2 as f32 / sum as f32 } else { 0.0 } }).collect();

        // The figure: this download's own speed.
        let (figure, unit) = fmt::speed_parts(if d.status == Status::Downloading { d.speed } else { 0.0 });
        let size = if detailed { 44.0 } else { 60.0 };
        let fw = draw::measure(&p, &figure, size, Weight::Thin, -2.0).x;
        let uw = draw::measure(&p, unit, size * 0.3, Weight::Medium, 0.0).x;
        let fx = if detailed { x0 } else { cx - (fw + 6.0 + uw) / 2.0 };
        draw::text_ex(&p, pos2(fx, y), Align2::LEFT_CENTER, &figure, size, Weight::Thin, pal.ink, -2.0, f32::INFINITY);
        draw::text(&p, pos2(fx + fw + 6.0, y + size * 0.22), Align2::LEFT_CENTER, unit, size * 0.3, Weight::Medium, pal.muted);
        y += size * 0.5 + 30.0;

        // How far along.
        let bar = Rect::from_min_size(pos2(x0, y - 3.0), vec2(width, 6.0));
        self.progress_bar(ui, &p, pal, bar, d);
        y += 20.0;
        let done = match d.total_bytes {
            _ if fmt::checking(d).is_some() => String::new(),
            Some(total) => fmt::of(d.downloaded_bytes, total),
            None => fmt::size(d.downloaded_bytes),
        };
        let left_words = match (d.status == Status::Downloading, d.eta_secs) {
            (true, Some(secs)) => format!("{done} · {}", fmt::about(secs)),
            _ => done,
        };
        draw::text(&p, pos2(x0, y), Align2::LEFT_CENTER, &left_words, 12.0, Weight::Medium, pal.muted);
        if let Some(f) = fraction(d) {
            draw::text(&p, pos2(x1, y), Align2::RIGHT_CENTER, &format!("{:.0}%", (f * 100.0).floor()), 12.5, Weight::Semi, pal.ink);
        }
        y += 40.0;

        // What can be done with it. Never nothing: there is always at least "show" and "remove".
        let mut buttons: Vec<(&str, Action, bool)> = Vec::new();
        match &d.status {
            Status::Completed => {
                buttons.push((crate::app::SHOW_IN_FOLDER, Action::Reveal(d.path.clone()), false));
                buttons.push(("Remove from list", Action::Ask(Confirm::Remove(d.id)), false));
                buttons.push(("Delete file", Action::Ask(Confirm::Delete(d.id)), true));
            }
            Status::Paused => {
                buttons.push(("Resume", Action::Resume(d.id), false));
                buttons.push((crate::app::SHOW_IN_FOLDER, Action::Reveal(d.path.clone()), false));
                buttons.push(("Cancel download", Action::Ask(Confirm::Cancel(d.id)), true));
            }
            Status::Failed(_) => {
                buttons.push(("Try again", Action::Resume(d.id), false));
                buttons.push(("Copy link", Action::CopyLink(d.url.clone()), false));
                buttons.push(("Cancel download", Action::Ask(Confirm::Cancel(d.id)), true));
            }
            _ => {
                buttons.push(("Pause", Action::Pause(d.id), false));
                buttons.push((crate::app::SHOW_IN_FOLDER, Action::Reveal(d.path.clone()), false));
                buttons.push(("Cancel download", Action::Ask(Confirm::Cancel(d.id)), true));
            }
        }
        let widths: Vec<f32> = buttons.iter().map(|b| draw::measure(&p, b.0, 13.0, Weight::Medium, 0.0).x + 32.0).collect();
        let total_w = widths.iter().sum::<f32>() + 8.0 * (buttons.len() - 1) as f32;
        let mut bx = if detailed { x0 } else { cx - total_w / 2.0 };
        for (i, ((label, action, grave), w)) in buttons.into_iter().zip(&widths).enumerate() {
            let r = Rect::from_min_size(pos2(bx, y - 16.0), vec2(*w, 32.0));
            let (fill, line, ink) = if i == 0 { (Some(pal.button), None, pal.button_ink) } else if grave { (Some(theme::WARN.gamma_multiply(if pal.dark { 0.26 } else { 0.12 })), None, if pal.dark { Color32::from_rgb(0xff, 0x7a, 0x5c) } else { theme::WARN }) } else { (None, Some(pal.line), pal.ink) };
            let response = pill_button(ui, &p, r, label, 13.0, fill, line, ink, ("page-do", i), live);
            if label == "Cancel download" {
                // A tap asks first; pressing and holding fills the pill and then cancels.
                let held = self.hold(ui, &response.clone().on_hover_text("Hold to cancel without being asked"), egui::Id::unique(("hold-page", d.id)), live);
                if held.progress > 0.0 {
                    let filled = Rect::from_min_max(r.min, pos2(r.left() + r.width() * held.progress, r.bottom()));
                    p.with_clip_rect(filled.intersect(p.clip_rect())).rect_filled(r, 16.0, theme::WARN.gamma_multiply(0.4));
                }
                if held.fired {
                    self.actions.push(Action::Remove(d.id, false));
                } else if held.tapped {
                    self.actions.push(action);
                }
            } else if response.clicked() {
                self.actions.push(action);
            }
            bx += w + 8.0;
        }
        y += 44.0;
        if !detailed {
            return y - 30.0;
        }

        // Where it is going, and what each network brought.
        let folder = d.path.parent().map(fmt::tilde).unwrap_or_default();
        if !folder.is_empty() {
            draw::text_ex(&p, pos2(x0, y), Align2::LEFT_CENTER, &match (d.status == Status::Completed, d.streams) {
                (true, _) => format!("Saved to {folder}"),
                (false, 0) => format!("Saving to {folder}"),
                (false, n) => format!("Saving to {folder} · {n} stream{}", if n == 1 { "" } else { "s" }),
            }, 12.0, Weight::Medium, pal.muted, 0.0, width);
            y += 28.0;
        }
        // A torrent: who it is coming from and what is in it.
        if !d.files.is_empty() {
            let after = x0;
            let picked = d.files.iter().filter(|f| f.chosen).count();
            let label = if picked == d.files.len() { format!("{} file{}", picked, if picked == 1 { "" } else { "s" }) } else { format!("{picked} of {} files", d.files.len()) };
            let chip = Rect::from_min_size(pos2(after, y - 13.0), vec2(draw::measure(&p, &label, 11.5, Weight::Medium, 0.0).x + 24.0, 26.0));
            let (fill, ink) = if self.files_open { (Some(pal.button), pal.button_ink) } else { (None, pal.ink) };
            if pill_button(ui, &p, chip, &label, 11.5, fill, Some(pal.line), ink, "page-files", live).on_hover_text("Choose which files to download").clicked() {
                self.files_open = !self.files_open;
                self.animate_for(0.3);
            }
            // Who it is coming from, while it runs.
            let peers = d.peers.map(|n| format!("{n} peer{}", if n == 1 { "" } else { "s" }));
            let note = if d.seeding { Some(format!("Sharing, {} sent", crate::fmt::size(d.uploaded_bytes))) } else { peers };
            if let Some(note) = note {
                draw::text(&p, pos2(chip.right() + 12.0, y), Align2::LEFT_CENTER, &note, 11.5, Weight::Medium, pal.muted);
            }
            y += 26.0;
            let quick = if self.motion() { 1.0 } else { 0.0 };
            let open = crate::anim::motion(ui.ctx(), "files-open", self.files_open as u8 as f32, crate::anim::Motion::Spatial, 0.24 * quick > 0.0).clamp(0.0, 1.0);
            if open > 0.01 {
                // The picker: a quiet head line, then one row a file. A row is the whole
                // control: tick, name, how far along, size.
                const ROW: f32 = 36.0;
                let shown_files = d.files.len().min(7);
                let full_h = 38.0 + ROW * shown_files as f32 + 6.0;
                let list = Rect::from_min_size(pos2(x0, y), vec2(width, full_h * open));
                let mut inner = p.with_clip_rect(list.intersect(p.clip_rect()));
                inner.set_opacity(shown * open);
                draw::card(&inner, list, 14.0, pal.card, pal.line);
                let head = y + 19.0;
                draw::text(&inner, pos2(x0 + 16.0, head), Align2::LEFT_CENTER, &format!("{picked} of {} chosen", d.files.len()), 11.0, Weight::Medium, pal.muted);
                let usable = live && self.files_open;
                let mut choice: Option<Vec<usize>> = None;
                let none = link(ui, &inner, pos2(x1 - 16.0, head), Align2::RIGHT_CENTER, "None", 11.0, pal.muted, pal.ink, "files-none", usable);
                if none.clicked() {
                    choice = Some(Vec::new());
                }
                if link(ui, &inner, pos2(none.rect.left() - 8.0, head), Align2::RIGHT_CENTER, "All", 11.0, pal.muted, pal.ink, "files-all", usable).clicked() {
                    choice = Some((0..d.files.len()).collect());
                }
                for (i, file) in d.files.iter().take(shown_files).enumerate() {
                    let row = Rect::from_min_size(pos2(x0 + 6.0, y + 38.0 + ROW * i as f32), vec2(width - 12.0, ROW - 2.0));
                    let response = hit(ui, row, ("file", d.id, i), usable);
                    let near = crate::anim::motion(ui.ctx(), ("file-near", i), response.hovered() as u8 as f32, crate::anim::Motion::FastEffects, 0.12 * quick > 0.0);
                    if near > 0.01 {
                        inner.rect_filled(row, 10.0, pal.seg.gamma_multiply(0.7 * near));
                    }
                    let on = crate::anim::motion(ui.ctx(), ("file-on", d.id, i), file.chosen as u8 as f32, crate::anim::Motion::FastSpatial, 0.16 * quick > 0.0).clamp(0.0, 1.0);
                    let cy = row.center().y;
                    // The tick box fills with ink and the tick draws itself.
                    let tick = Rect::from_center_size(pos2(row.left() + 19.0, cy), vec2(16.0, 16.0));
                    inner.rect_filled(tick, 5.0, crate::anim::mix(pal.card, pal.button, on));
                    inner.rect_stroke(tick, 5.0, Stroke::new(1.0, crate::anim::mix(pal.faint, pal.button, on)), StrokeKind::Inside);
                    if on > 0.05 {
                        let (a, b, c) = (tick.center() + vec2(-3.6, 0.2), tick.center() + vec2(-1.0, 2.8), tick.center() + vec2(3.8, -2.8));
                        let first = (on / 0.4).min(1.0);
                        let second = ((on - 0.4) / 0.6).clamp(0.0, 1.0);
                        inner.line_segment([a, a + (b - a) * first], Stroke::new(1.7, pal.button_ink));
                        if second > 0.0 {
                            inner.line_segment([b, b + (c - b) * second], Stroke::new(1.7, pal.button_ink));
                        }
                    }
                    let far = if file.size > 0 { file.downloaded as f32 / file.size as f32 } else { 0.0 };
                    let ink = crate::anim::mix(pal.muted, pal.ink, on);
                    draw::text_ex(&inner, pos2(row.left() + 38.0, cy), Align2::LEFT_CENTER, &file.name, 12.5, Weight::Medium, ink, 0.0, row.width() - 38.0 - 200.0);
                    let quiet = pal.muted.gamma_multiply(0.45 + 0.55 * on);
                    draw::bar(&inner, Rect::from_min_size(pos2(row.right() - 186.0, cy - 1.5), vec2(64.0, 3.0)), far * on, pal.track, &[pal.ink.gamma_multiply(0.7)]);
                    draw::text(&inner, pos2(row.right() - 82.0, cy), Align2::RIGHT_CENTER, &format!("{:.0}%", (far * 100.0).floor()), 11.5, Weight::Medium, quiet);
                    draw::text(&inner, pos2(row.right() - 10.0, cy), Align2::RIGHT_CENTER, &fmt::size(file.size), 11.5, Weight::Medium, quiet);
                    if response.clicked() {
                        let mut now_chosen: Vec<usize> = d.files.iter().enumerate().filter(|(_, f)| f.chosen).map(|(k, _)| k).collect();
                        if file.chosen {
                            now_chosen.retain(|k| *k != i);
                        } else {
                            now_chosen.push(i);
                            now_chosen.sort_unstable();
                        }
                        choice = Some(now_chosen);
                    }
                }
                if let Some(chosen) = choice {
                    let all = chosen.len() == d.files.len();
                    self.engine.set_torrent_files(d.id, (!all).then_some(chosen));
                    self.animate_for(0.3);
                }
                y += full_h * open + 10.0;
            } else {
                y += 2.0;
            }
        }
        let table_h = 36.0 + 40.0 * rows.len() as f32;
        if rows.is_empty() {
            return y - 20.0;
        }
        // The file's parts, in as many whole rows as there is room for above the table; when
        // the window is short they keep four rows and the page scrolls instead.
        let room = (rect.bottom() - 12.0 - table_h - 12.0 - (y + scroll)).max(31.0 + 14.0 + 12.0 * 4.0);
        let used = crate::page::pieces(&p, pal, pos2(x0, y), width, room, &feeds, &d.blocks);
        if used > 0.0 {
            y += used + 12.0;
        }
        let table = Rect::from_min_size(pos2(x0, y), vec2(width, table_h));
        draw::card(&p, table, 14.0, pal.card, pal.line);
        let (c_name, c_bar, c_share, c_bytes) = (table.left() + 16.0, table.left() + (width * 0.26).max(150.0), table.right() - 120.0, table.right() - 16.0);
        let head = table.top() + 18.0;
        for (label, x, a) in [("Network", c_name, Align2::LEFT_CENTER), ("Share of this download", c_bar, Align2::LEFT_CENTER), ("Downloaded", c_bytes, Align2::RIGHT_CENTER)] {
            draw::text(&p, pos2(x, head), a, label, 11.0, Weight::Medium, pal.muted);
        }
        for (i, (name, color, bytes, icon)) in rows.iter().enumerate() {
            let ry = table.top() + 36.0 + 40.0 * i as f32 + 20.0;
            p.line_segment([pos2(table.left() + 1.0, ry - 20.0), pos2(table.right() - 1.0, ry - 20.0)], Stroke::new(1.0, pal.line));
            match icon {
                Some(icon) => draw::icon(&p, pos2(c_name + 5.0, ry), 14.0, *color, 1.4, *icon),
                None => {
                    p.circle_filled(pos2(c_name + 4.0, ry), 3.5, *color);
                }
            }
            draw::text_ex(&p, pos2(c_name + 20.0, ry), Align2::LEFT_CENTER, name, 13.0, Weight::Medium, pal.ink, 0.0, c_bar - c_name - 28.0);
            let share = if sum > 0 { *bytes as f32 / sum as f32 } else { 0.0 };
            draw::bar(&p, Rect::from_min_max(pos2(c_bar, ry - 3.0), pos2(c_share - 56.0, ry + 3.0)), share, pal.track, &[*color]);
            draw::text(&p, pos2(c_share, ry), Align2::RIGHT_CENTER, &format!("{:.0}%", share * 100.0), 12.5, Weight::Semi, pal.ink);
            draw::text(&p, pos2(c_bytes, ry), Align2::RIGHT_CENTER, &fmt::size(*bytes), 12.0, Weight::Medium, pal.muted);
        }
        table.bottom()
    }

    /// A new row rises into the list: returns its painter (fading in) and where to draw it.
    fn entrance(&mut self, ui: &egui::Ui, rect: Rect, d: &DownloadView) -> (Painter, Rect) {
        let now = self.now;
        // A swapped list (another tab or filter) rises in afresh, like a new row does.
        let born = (*self.born.entry(d.id).or_insert(now)).max(self.list_at);
        if now - born < 0.4 {
            self.animate_for(0.4);
        }
        let (lift, shown) = self.rise(born, 0.4, 10.0);
        let mut p = ui.painter().clone();
        p.set_opacity(shown);
        (p, rect.translate(vec2(0.0, lift)))
    }

    fn simple_card(&mut self, ui: &mut egui::Ui, pal: &Pal, card: Rect, response: &egui::Response, d: &DownloadView) {
        let (p, card) = self.entrance(ui, card, d);
        let live = self.live();
        draw::card(&p, card, 14.0, pal.card, if response.hovered() { pal.faint } else { pal.line });
        let (left, right, top) = (card.left() + 16.0, card.right() - 16.0, card.top());
        if response.clicked() {
            self.actions.push(Action::Page(Some(d.id)));
        }

        if d.status == Status::Completed {
            let cy = card.center().y;
            // The tick pops in where it lands, overshooting a little (goblin-check).
            let pop = match self.done_at.get(&d.id) {
                Some(at) if self.motion() => {
                    let t = (((self.now - at) / 0.36) as f32).clamp(0.0, 1.0);
                    let back = 1.0 + 2.56 * (t - 1.0).powi(3) + 1.56 * (t - 1.0).powi(2);
                    0.4 + 0.6 * back
                }
                _ => 1.0,
            };
            p.circle_filled(pos2(left + 13.0, cy), 13.0 * pop, pal.seg);
            draw::icon(&p, pos2(left + 13.0, cy), 13.0 * pop, pal.ink, 2.0, Icon::Check);
            let show = Rect::from_min_size(pos2(right - 56.0, cy - 13.0), vec2(56.0, 26.0));
            draw::text_ex(&p, pos2(left + 38.0, cy - 9.0), Align2::LEFT_CENTER, &d.file_name, 13.5, Weight::Medium, pal.ink, 0.0, show.left() - left - 50.0);
            self.meta(&p, pal, left + 38.0, cy + 10.0, show.left() - left - 50.0, d, false);
            if pill_button(ui, &p, show, "Show", 11.5, None, Some(pal.line), pal.muted, ("show", d.id), live).clicked() {
                self.actions.push(Action::Reveal(d.path.clone()));
            }
            return;
        }

        // Name on the left, the big percentage on the right.
        let mut name_width = right - left;
        if let Some(f) = fraction(d) {
            let sign = draw::text(&p, pos2(right, top + 35.0), Align2::RIGHT_CENTER, "%", 12.0, Weight::Medium, pal.muted);
            let number = draw::text_ex(&p, pos2(sign.left() - 1.0, top + 31.0), Align2::RIGHT_CENTER, &format!("{:.0}", (f * 100.0).floor()), 26.0, Weight::Light, pal.ink, -0.6, f32::INFINITY);
            name_width = number.left() - left - 14.0;
        }
        draw::text_ex(&p, pos2(left, top + 36.0), Align2::LEFT_CENTER, &d.file_name, 13.5, Weight::Medium, pal.ink, 0.0, name_width);
        self.meta(&p, pal, left, top + 60.0, right - left, d, false);
        if d.status == Status::Queued {
            return;
        }
        self.progress_bar(ui, &p, pal, Rect::from_min_size(pos2(left, top + 80.0), vec2(right - left, 4.0)), d);

        let fy = top + 100.0;
        let amount = match d.total_bytes {
            // The line under the name already says it is being checked.
            _ if fmt::checking(d).is_some() => String::new(),
            Some(total) => fmt::of(d.downloaded_bytes, total),
            None => fmt::size(d.downloaded_bytes),
        };
        draw::text(&p, pos2(left, fy), Align2::LEFT_CENTER, &amount, 11.0, Weight::Medium, pal.muted);
        // On the right: time left. With the pointer on the card it becomes the pause / resume control.
        let paused = matches!(d.status, Status::Paused | Status::Failed(_));
        if response.contains_pointer() && live {
            let (label, action) = if paused { ("Resume", Action::Resume(d.id)) } else { ("Pause", Action::Pause(d.id)) };
            if link(ui, &p, pos2(right, fy), Align2::RIGHT_CENTER, label, 11.5, pal.ink, theme::WEB, ("toggle", d.id), live).clicked() {
                self.actions.push(action);
            }
        } else {
            let note = match (&d.status, d.eta_secs) {
                (Status::Downloading, Some(eta)) => format!("{} left", fmt::duration(eta)),
                (Status::Downloading, None) => fmt::speed(d.speed),
                (Status::Starting, _) if fmt::checking(d).is_some() => String::new(),
                (Status::Starting, _) => "Starting".to_owned(),
                (Status::Failed(_), _) => "Try again".to_owned(),
                _ => "Paused".to_owned(),
            };
            draw::text(&p, pos2(right, fy), Align2::RIGHT_CENTER, &note, 11.0, Weight::Medium, pal.muted);
        }
    }

    // ---------- Detailed ----------

    fn side_detailed(&mut self, ui: &mut egui::Ui, pal: &Pal, rect: Rect) {
        let live = self.live();
        let p = ui.painter_at(rect);
        let (left, right, cy) = self.column(ui, rect);
        let part = drawn_so_far(ui);
        // Filter menu heading: "All downloads ⌄"
        let filters = [(ListFilter::All, "All downloads"), (ListFilter::InProgress, "In progress"), (ListFilter::Finished, "Finished"), (ListFilter::Attention, "Needs attention")];
        let current = filters.iter().find(|(f, _)| *f == self.list_filter).map_or("All downloads", |(_, l)| *l);
        let heading = self.word(&p, "filter-heading", current, left, 0.0, cy, 14.0, Weight::Semi, -0.3, pal.ink);
        let turn = crate::anim::motion(ui.ctx(), "filter-turn", self.filter_open as u8 as f32, crate::anim::Motion::FastSpatial, self.motion());
        let chev = pos2(heading.right() + 12.0, cy + 1.0);
        p.line(vec![chev + vec2(-4.0, -2.0 + 4.0 * turn), chev + vec2(0.0, 2.0 - 4.0 * turn), chev + vec2(4.0, -2.0 + 4.0 * turn)], Stroke::new(1.6, pal.ink));
        let menu_button = hit(ui, heading.expand2(vec2(6.0, 8.0)).union(Rect::from_center_size(chev, vec2(16.0, 16.0))), "filter", live);
        if menu_button.clicked() {
            self.filter_open = !self.filter_open;
            self.menu_at = self.now;
            self.animate_for(0.6);
        }
        // From the right: Settings, theme, New download, networks, search. On the left, beside
        // the heading as in the Beta, the Slow mode switch. What room is left between the two
        // decides how much is spelled out: the free space goes first, then the switch's label,
        // then the networks pill keeps only its dots; the search field opens no further than
        // the switch.
        let buttons_left = self.header_buttons(ui, &p, pal, right, cy);
        let new = self.new_button(ui, &p, pal, buttons_left, cy, 48.0);
        let sw = Rect::from_min_size(pos2(chev.x + 22.0, cy - 8.0), vec2(28.0, 16.0));
        switch(ui, &p, pal, sw, self.settings.slow_mode, "slow");
        if hit(ui, sw.expand(6.0), "slow-hit", live).on_hover_text(format!("Slow mode: limit downloads to {} MB/s", self.settings.slow_limit_mb)).clicked() {
            self.settings.slow_mode = !self.settings.slow_mode;
        }
        let label_right = sw.right() + 9.0 + draw::measure(&p, "Slow mode", 11.5, Weight::Medium, 0.0).x;

        let nets = self.networks.iter().filter(|n| n.selected).count();
        let net_label = format!("{nets} network{}", if nets == 1 { "" } else { "s" });
        let dots = nets.clamp(1, 4) as f32;
        let spelled_w = draw::measure(&p, &net_label, 12.0, Weight::Medium, 0.0).x + 32.0 + dots * 8.0;
        // Search opens when the pointer comes to it, and stays open while it is being used.
        let search_id = egui::Id::unique("search-field");
        let over_search = live && ui.ctx().pointer_latest_pos().is_some_and(|at| self.search_rect.expand(4.0).contains(at));
        let wanted = over_search || self.focus_search || !self.search.is_empty() || ui.ctx().memory(|m| m.has_focus(search_id));
        // When there is not room for both, the networks pill gives way: it keeps only its dots
        // while the search field is open.
        let room_for = |pill: f32, field: f32| new.left() - 12.0 - pill - 12.0 - field >= sw.right() + 14.0;
        let spelled = new.left() - 12.0 - spelled_w - 12.0 - 32.0 >= label_right + 16.0 && (!wanted || room_for(spelled_w, 200.0));
        let quick = if self.motion() { 0.2 } else { 0.0 };
        let spelled_k = crate::anim::motion(ui.ctx(), "nets-spelled", spelled as u8 as f32, crate::anim::Motion::FastSpatial, quick > 0.0).clamp(0.0, 1.0);
        let width = 20.0 + dots * 8.0 + (spelled_w - 20.0 - dots * 8.0) * spelled_k;
        let net_button = Rect::from_min_size(pos2(new.left() - 12.0 - width, cy - 16.0), vec2(width, 32.0));
        let response = hit(ui, net_button, "nets", live).on_hover_text(if spelled { "Networks and limits".to_owned() } else { format!("{net_label} in use") });
        p.rect_filled(net_button, 16.0, if response.hovered() { pal.track } else { pal.seg });
        let mut dot_x = net_button.left() + 14.0;
        for (i, _) in self.networks.iter().enumerate().filter(|(_, n)| n.selected).take(4) {
            p.circle_filled(pos2(dot_x, cy), 4.0, crate::app::net_color(i));
            dot_x += 8.0;
        }
        if spelled_k > 0.05 {
            draw::text(&p.with_clip_rect(net_button.intersect(p.clip_rect())), pos2(dot_x + 4.0, cy), Align2::LEFT_CENTER, &net_label, 12.0, Weight::Medium, pal.ink.gamma_multiply(spelled_k));
        }
        if response.clicked() {
            self.actions.push(Action::Open(Sheet::Settings));
        }
        // Search: a round button that opens into a field.
        let open = crate::anim::motion(ui.ctx(), "search-open", wanted as u8 as f32, crate::anim::Motion::FastSpatial, quick > 0.0).clamp(0.0, 1.0);
        let search_right = net_button.left() - 12.0;
        let search_w = (32.0 + 168.0 * open).min(search_right - (sw.right() + 14.0)).max(32.0);
        let search = Rect::from_min_size(pos2(search_right - search_w, cy - 16.0), vec2(search_w, 32.0));
        self.search_rect = search;
        p.rect_stroke(search, 16.0, Stroke::new(1.0, pal.line), StrokeKind::Inside);
        draw::icon(&p, pos2(search.left() + 16.0, cy), 13.0, pal.muted, 1.6, Icon::Search);
        // There from the first frame it is asked for, so nothing typed while it opens is lost.
        if (open > 0.6 && search_w > 90.0) || self.focus_search {
            let edit = egui::TextEdit::singleline(&mut self.search)
                .vertical_align(egui::Align::Center)
                .id(egui::Id::unique("search-field"))
                .frame(egui::Frame::NONE)
                .hint_text("Search downloads")
                .font(draw::font(12.0, Weight::Medium))
                .text_color(pal.ink)
                .desired_width(f32::INFINITY);
            let field = ui.put(Rect::from_min_max(pos2((search.left() + 30.0).min(search.right() - 12.0), cy - 10.0), pos2(search.right() - 10.0, cy + 10.0)).translate(vec2(0.0, -draw::sag(&p, 12.0, Weight::Medium))), edit);
            if std::mem::take(&mut self.focus_search) {
                field.request_focus();
            }
            // Escape takes the keyboard off the field before this runs, so ask what just happened.
            if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.search.clear();
            }
        } else if hit(ui, search, "search-open-hit", live).on_hover_text("Search downloads").clicked() {
            self.focus_search = true;
        }
        // The label fades out as the search field (or a narrow window) reaches it.
        // It is there only if it fits whole beside the closed search button.
        let fits = search_right - 32.0 - label_right >= 16.0;
        let label_room = if fits { ((search.left() - label_right - 8.0) / 24.0).clamp(0.0, 1.0) } else { 0.0 };
        if label_room > 0.0 {
            let ink = if self.settings.slow_mode { pal.ink } else { pal.muted };
            draw::text(&p, pos2(sw.right() + 9.0, cy), Align2::LEFT_CENTER, "Slow mode", 11.5, Weight::Medium, ink.gamma_multiply(label_room));
        }


        self.land(ui, part, Part::Toolbar);
        let part = drawn_so_far(ui);

        // Groups, in the design's order.
        type Pick = fn(&Status) -> bool;
        // Each group's link acts on that group's downloads only.
        #[derive(Clone, Copy)]
        enum Each {
            Pause,
            Resume,
            Clear,
        }
        let groups: [(&str, Pick, Option<(&str, Each)>); 5] = [
            ("Downloading", |s| matches!(s, Status::Downloading | Status::Starting), Some(("Pause all", Each::Pause))),
            ("Paused", |s| *s == Status::Paused, Some(("Resume all", Each::Resume))),
            ("Needs a look", |s| matches!(s, Status::Failed(_)), Some(("Try all again", Each::Resume))),
            ("Queued", |s| *s == Status::Queued, None),
            ("Finished", |s| *s == Status::Completed, Some(("Clear finished list", Each::Clear))),
        ];
        let needle = self.search.trim().to_lowercase();
        let list_filter = self.list_filter;
        let all: Vec<DownloadView> = self.downloads.iter().filter(|d| self.listed(d)).cloned().collect();
        let area = Rect::from_min_max(pos2(left, rect.top() + 56.0), pos2(right, rect.bottom() - 44.0));
        if all.is_empty() {
            let message = if !needle.is_empty() && list_filter != ListFilter::All {
                format!("Nothing under “{current}” matching “{}”", self.search.trim())
            } else if !needle.is_empty() {
                format!("No downloads matching “{}”", self.search.trim())
            } else {
                match list_filter {
                    ListFilter::All => "No downloads yet".to_owned(),
                    ListFilter::InProgress => "No downloads in progress".to_owned(),
                    ListFilter::Finished => "No finished downloads".to_owned(),
                    ListFilter::Attention => "No downloads need attention".to_owned(),
                }
            };
            draw::text(&p, area.center(), Align2::CENTER_CENTER, &message, 13.0, Weight::Medium, pal.muted);
            if self.downloads.is_empty() {
                draw::text(&p, area.center() + vec2(0.0, 22.0), Align2::CENTER_CENTER, "Paste a link anywhere in this window to start one", 11.5, Weight::Medium, pal.muted);
            }
        }
        self.list(ui, area, 10.0, |app, ui| {
            // Headings come into focus when the list is swapped.
            let (_, arrived) = app.rise(app.list_at, 0.45, 0.0);
            for (title, pick, act) in &groups {
                let members: Vec<&DownloadView> = all.iter().filter(|d| pick(&d.status)).collect();
                if members.is_empty() {
                    continue;
                }
                let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::hover());
                let p = ui.painter().clone();
                let hy = head.bottom() - 9.0;
                let name = draw::text_soft(&p, pos2(head.left(), hy), Align2::LEFT_CENTER, title, 14.0, Weight::Medium, pal.ink, 1.0 - arrived);
                // The count rolls over when a download joins or leaves the group.
                let (was, is, t) = app.roll(title, &members.len().to_string());
                draw::roll(&p, &was, &is, t, name.right() + 2.0, hy - 5.0, 9.0, Weight::Medium, 0.0, pal.muted);
                if let Some((label, action)) = act {
                    // Kept clear of the scroll bar at the list's edge.
                    if link(ui, &p, pos2(head.right() - 12.0, hy), Align2::RIGHT_CENTER, label, 11.5, pal.muted, pal.ink, ("group", title), live).clicked() {
                        match action {
                            Each::Pause => app.actions.extend(members.iter().map(|d| Action::Pause(d.id))),
                            Each::Resume => app.actions.extend(members.iter().map(|d| Action::Resume(d.id))),
                            Each::Clear => app.actions.push(Action::Ask(Confirm::ClearFinished)),
                        }
                    }
                }
                for d in members {
                    let has_bar = !matches!(d.status, Status::Completed | Status::Queued) && fraction(d).is_some();
                    let height = if has_bar { 70.0 } else { 60.0 };
                    let (item, response) = app.row(ui, height, d);
                    if ui.is_rect_visible(item) {
                        app.detailed_item(ui, pal, item, &response, d, has_bar);
                    }
                    app.menu(&response, d);
                }
            }
        });

        self.land(ui, part, Part::List);
        let part = drawn_so_far(ui);
        // Status bar.
        let bar_top = rect.bottom() - 44.0;
        let _ = bar_top;
        let sy = rect.bottom() - 22.0;
        let quiet = pal.muted;
        let session: u64 = self.networks.iter().map(|n| n.session_bytes).sum();
        if self.shape.slide <= 0.0 {
            self.status(ui, &p, pal, left, sy);
        } else {
            draw::text(&p, pos2(left, sy), Align2::LEFT_CENTER, &format!("{} this session", fmt::size(session)), 11.5, Weight::Medium, quiet);
        }
        // Bottom right: the room left on the disk, with a small drive beside it; it rolls
        // when the figure changes. What is waiting, or Slow mode, sits to its left.
        let mut right_edge = right;
        if let Some(free) = self.free {
            let words = self.word(&p, "free-space", &format!("{} free", fmt::size(free)), right, 1.0, sy, 11.5, Weight::Medium, 0.0, quiet);
            // A drive: a rounded box, the line of its front, and its light.
            let drive = Rect::from_center_size(pos2(words.left() - 14.0, sy), vec2(14.0, 10.0));
            p.rect_stroke(drive, 2.5, Stroke::new(1.2, quiet), StrokeKind::Inside);
            p.line_segment([pos2(drive.left() + 1.0, drive.bottom() - 3.6), pos2(drive.right() - 1.0, drive.bottom() - 3.6)], Stroke::new(1.0, quiet));
            p.circle_filled(pos2(drive.right() - 3.2, drive.bottom() - 1.9), 0.75, quiet);
            right_edge = drive.left() - 14.0;
        }
        let waiting = self.downloads.iter().filter(|d| d.status == Status::Queued).count();
        let note = if waiting > 0 { format!("{waiting} waiting for a turn") } else if self.settings.slow_mode { format!("Slow mode · {} MB/s", self.settings.slow_limit_mb) } else { String::new() };
        if !note.is_empty() && right_edge - draw::measure(&p, &note, 11.5, Weight::Medium, 0.0).x > left + 190.0 {
            draw::text(&p, pos2(right_edge, sy), Align2::RIGHT_CENTER, &note, 11.5, Weight::Medium, quiet);
        }

        self.land(ui, part, Part::Footer);

        // The filter menu, drawn last so it sits on top of the list.
        if self.filter_open {
            // Rows are 34 tall with 4 between them, so the highlight of the chosen row and the one
            // under the pointer never touch; 6 of padding all round.
            let menu = Rect::from_min_size(pos2(left - 8.0, cy + 22.0), vec2(228.0, 12.0 + 38.0 * filters.len() as f32 - 4.0));
            let p = ui.painter().clone();
            let away = ui.interact(rect, egui::Id::unique("filter-away"), Sense::click());
            p.rect_filled(menu.expand(1.0), 15.0, pal.line);
            p.rect_filled(menu, 14.0, pal.sheet);
            for (i, (f, label)) in filters.iter().enumerate() {
                let row = Rect::from_min_size(pos2(menu.left() + 6.0, menu.top() + 6.0 + 38.0 * i as f32), vec2(menu.width() - 12.0, 34.0));
                let response = hit(ui, row, ("filter-row", i), true);
                if response.hovered() || *f == self.list_filter {
                    p.rect_filled(row, 10.0, pal.seg);
                }
                // Each item drops in a beat after the one above it (goblin-menu-item).
                let (drop, shown) = self.rise(self.menu_at + 0.03 * i as f64, 0.32, -4.0);
                let mut p = p.clone();
                p.set_opacity(shown);
                let row = row.translate(vec2(0.0, drop));
                draw::text(&p, pos2(row.left() + 12.0, row.center().y), Align2::LEFT_CENTER, label, 12.5, Weight::Medium, pal.ink);
                // Counted the way the list is: within the search, when there is one.
                let count = self.downloads.iter().filter(|d| passes(*f, &d.status) && (needle.is_empty() || d.file_name.to_lowercase().contains(&needle) || d.url.to_lowercase().contains(&needle))).count();
                draw::text(&p, pos2(row.right() - 12.0, row.center().y), Align2::RIGHT_CENTER, &count.to_string(), 11.5, Weight::Medium, pal.muted);
                if response.clicked() {
                    self.list_filter = *f;
                    self.list_at = self.now;
                    self.animate_for(0.5);
                    self.filter_open = false;
                }
            }
            if away.clicked() {
                self.filter_open = false;
            }
        }
    }

    fn detailed_item(&mut self, ui: &mut egui::Ui, pal: &Pal, item: Rect, response: &egui::Response, d: &DownloadView, has_bar: bool) {
        let (p, item) = self.entrance(ui, item, d);
        let live = self.live();
        let selected = self.current().is_some_and(|c| c.id == d.id);
        // Rows at rest have the faintest of edges; the one under the pointer firms up.
        let near = crate::anim::motion(ui.ctx(), ("row-near", d.id), response.hovered() as u8 as f32, crate::anim::Motion::FastEffects, self.motion());
        let edge = if selected { pal.ink.gamma_multiply(0.35) } else { crate::anim::mix(pal.line.gamma_multiply(0.75), pal.faint, near) };
        draw::card(&p, item, 14.0, pal.card, edge);
        if response.clicked() {
            self.actions.push(Action::Select(d.id));
        }
        let (left, mut right, top) = (item.left() + 14.0, item.right() - 14.0, item.top());
        // The way to this download's own page.
        let more = pos2(right - 8.0, item.center().y);
        let open = hit(ui, Rect::from_center_size(more, vec2(24.0, 32.0)), ("page", d.id), live).on_hover_text("Details");
        let ink = if open.hovered() { pal.ink } else { pal.muted };
        p.line(vec![more + vec2(-3.0, -5.0), more + vec2(3.0, 0.0), more + vec2(-3.0, 5.0)], Stroke::new(1.6, ink));
        if open.clicked() || response.double_clicked() {
            self.actions.push(Action::Page(Some(d.id)));
        }
        right -= 26.0;
        // The next sensible action for this download, as a small round button.
        let next = match &d.status {
            Status::Downloading | Status::Starting | Status::Queued => Some((Icon::Pause, "Pause", Action::Pause(d.id))),
            Status::Paused => Some((Icon::Play, "Resume", Action::Resume(d.id))),
            _ => None,
        };
        if let Some((which, tip, action)) = next {
            let at = pos2(right - 13.0, item.center().y);
            if round_button(ui, &p, at, 13.0, Color32::TRANSPARENT, pal.line, pal.ink, which, 12.0, ("next", d.id), live).on_hover_text(tip).clicked() {
                self.actions.push(action);
            }
            right -= 38.0;
        }
        let end = right - 88.0;

        match &d.status {
            Status::Completed => {
                let show = Rect::from_min_size(pos2(right - 56.0, item.center().y - 13.0), vec2(56.0, 26.0));
                if pill_button(ui, &p, show, "Show", 11.5, None, Some(pal.line), pal.muted, ("show", d.id), live).clicked() {
                    self.actions.push(Action::Reveal(d.path.clone()));
                }
            }
            Status::Failed(_) => {
                let again = Rect::from_min_size(pos2(right - 78.0, item.center().y - 13.0), vec2(78.0, 26.0));
                if pill_button(ui, &p, again, "Try again", 11.5, None, Some(pal.line), pal.muted, ("again", d.id), live).clicked() {
                    self.actions.push(Action::Resume(d.id));
                }
            }
            _ => {
                if let Some(f) = fraction(d) {
                    let cy = if d.status == Status::Downloading { top + 25.0 } else { item.center().y };
                    let sign = draw::text(&p, pos2(right, cy + 3.0), Align2::RIGHT_CENTER, "%", 11.0, Weight::Medium, pal.muted);
                    let ink = if d.status == Status::Queued { pal.muted } else { pal.ink };
                    // The figure rolls over as it climbs.
                    let (was, is, t) = self.row_roll(0, d.id, &format!("{:.0}", (f * 100.0).floor()));
                    let w = draw::roll_width(&p, &is, 22.0, Weight::Light, -0.5);
                    draw::roll(&p, &was, &is, t, sign.left() - 1.0 - w, cy, 22.0, Weight::Light, -0.5, ink);
                }
                if d.status == Status::Downloading {
                    draw::text(&p, pos2(right, top + 48.0), Align2::RIGHT_CENTER, &fmt::speed(d.speed), 11.0, Weight::Medium, pal.muted);
                }
            }
        }
        let (name_y, meta_y) = if has_bar { (top + 22.0, top + 41.0) } else { (item.center().y - 9.5, item.center().y + 9.5) };
        draw::text_ex(&p, pos2(left, name_y), Align2::LEFT_CENTER, &d.file_name, 13.0, Weight::Medium, pal.ink, 0.0, end - left);
        self.meta(&p, pal, left, meta_y, end - left, d, true);
        if has_bar {
            self.progress_bar(ui, &p, pal, Rect::from_min_size(pos2(left, top + 55.0), vec2(end - left, 3.0)), d);
        }
    }
}

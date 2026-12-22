//! App state, the frame loop, and the sheets (New download, Settings, About).

use crate::anim::{Drift, Roll};
use crate::draw::{self, Icon, Weight};
use crate::pet::{Mood, Pet};
use crate::theme::{self, Pal, Situation};
use bandwidthgoblin_core::{DownloadId, DownloadView, Engine, EngineConfig, NetworkView, SoundFormat, Status};
use eframe::egui::{self, pos2, vec2, Align2, Color32, Painter, Pos2, Rect, Sense, Stroke, StrokeKind};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How the window is divided this frame. Worked out from its size alone, so any shape of
/// window gets a layout made for it: wide ones put the panel beside the list, tall or
/// narrow ones put it on top.
#[derive(Clone, Copy)]
pub struct Shape {
    pub stacked: bool,
    pub hero: Rect,
    pub side: Rect,
    /// How much larger than the design's size the panel's big figures are drawn (1.0 to 1.22).
    pub scale: f32,
    pub slide: f32,
    /// The whole window.
    pub full: Rect,
}

impl Shape {
    /// Below this width the panel goes on top of the list.
    pub const STACK_BELOW: f32 = 860.0;
    /// The title row's height in a narrow window.
    pub const TITLE: f32 = 52.0;

    /// `slide` is how far the panel is in: 1 beside the list, 0 gone (a narrow window),
    /// in between while it slides.
    pub fn of(full: Rect, slide: f32) -> Self {
        let (w, h) = (full.width(), full.height());
        // About a third of the window, within what the panel's contents can use.
        let hero_w = (w * 0.34).clamp(348.0, 480.0);
        let hero = Rect::from_min_size(full.min, vec2(hero_w, h));
        let scale = (hero_w / 372.0).min(h / 640.0).clamp(1.0, 1.22);
        // The list takes the room the panel leaves, and moves down under the title row
        // that is left behind when the panel has gone.
        let side = Rect::from_min_max(pos2(full.left() + hero_w * slide, full.top() + Self::TITLE * (1.0 - slide)), full.max);
        Self { stacked: w < Self::STACK_BELOW, hero, side, scale, slide, full }
    }
}

/// The widest the list's column gets; on a very wide window it is centred rather than stretched.
pub const COLUMN: f32 = 1180.0;
const MIB: u64 = 1024 * 1024;

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// "system", "light" or "dark".
    pub theme: String,
    pub detailed: bool,
    /// 60 or 120.
    pub fps: u32,
    /// 30 fps and no idle motion, for slow computers.
    pub performance: bool,
    pub slow_mode: bool,
    pub slow_limit_mb: u64,
    pub max_active: usize,
    /// Networks the user switched off, by id.
    pub skipped_networks: Vec<String>,
    /// The total speed limit in MB/s; none = no limit.
    pub speed_limit_mb: Option<u64>,
    /// Where downloads are saved; none = the system's Downloads folder.
    pub download_dir: Option<String>,
    /// The user's own names for networks, by id.
    pub network_names: std::collections::BTreeMap<String, String>,
    /// Videos no taller than this; none = the best there is.
    pub video_height: Option<u32>,
    /// AV1 instead of H.264 for videos.
    pub video_av1: bool,
    /// Finished torrents are shared with others until as much was sent as downloaded.
    pub seed: bool,
    /// Only a video's sound, as an M4A file.
    pub audio_only: bool,
    /// With `audio_only`: the kind of file the sound is saved as.
    pub sound: SoundFormat,
    /// How the choice of MP3 was kept before there was `sound`: read once, never written.
    #[serde(skip_serializing)]
    pub audio_mp3: bool,
    /// The icon chosen for a network, by id (a key of `NET_ICONS`); none = by its kind.
    pub network_icons: std::collections::BTreeMap<String, String>,
    /// Fetch a video's subtitles with it: its own language, then English.
    pub subtitles: bool,
    /// The most data a network may carry, in GB, by id; none = no limit. (The engine cannot
    /// hold a network to it yet.)
    pub data_caps: std::collections::BTreeMap<String, u32>,
}

/// The icons a network can wear: (what is saved, what it is called, the drawing).
pub const NET_ICONS: [(&str, &str, Icon); 11] = [
    ("wifi", "Wi-Fi", Icon::Wifi),
    ("hotspot", "Hotspot", Icon::Hotspot),
    ("iphone", "iPhone", Icon::IPhone),
    ("android", "Android", Icon::Android),
    ("phone", "Phone", Icon::Phone),
    ("dongle", "Dongle", Icon::Dongle),
    ("lan", "LAN", Icon::Lan),
    ("router", "Router", Icon::Router),
    ("cellular", "Mobile data", Icon::Cellular),
    ("computer", "Computer", Icon::Ethernet),
    ("globe", "Internet", Icon::Globe),
];

/// "Show in Finder" on a Mac, "Show in folder" elsewhere: the same words wherever it is offered.
pub const SHOW_IN_FOLDER: &str = if cfg!(target_os = "macos") { "Show in Finder" } else { "Show in folder" };

impl Default for Settings {
    fn default() -> Self {
        Self { theme: "system".into(), detailed: false, fps: 60, performance: false, slow_mode: false, slow_limit_mb: 2, max_active: 2, skipped_networks: Vec::new(), speed_limit_mb: None, download_dir: None, network_names: Default::default(), video_height: None, video_av1: false, network_icons: Default::default(), subtitles: true, data_caps: Default::default(), seed: false, audio_only: false, audio_mp3: false, sound: SoundFormat::M4a }
    }
}

impl Settings {
    /// Keeps hand-edited or old values inside what the controls can show.
    fn tidy(&mut self) {
        if std::mem::take(&mut self.audio_mp3) && self.sound == SoundFormat::M4a {
            self.sound = SoundFormat::Mp3;
        }
        self.max_active = self.max_active.clamp(1, 4);
        self.fps = if self.fps >= 120 { 120 } else { 60 };
        self.slow_limit_mb = self.slow_limit_mb.clamp(1, 200);
        self.speed_limit_mb = self.speed_limit_mb.map(|mb| mb.clamp(1, 200));
        self.network_names.retain(|_, name| {
            *name = name.trim().chars().take(24).collect();
            !name.is_empty()
        });
        self.network_icons.retain(|_, key| NET_ICONS.iter().any(|(k, ..)| k == key));
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Sheet {
    None,
    New,
    Settings,
    About,
    Confirm,
}

/// A question asked before something is thrown away.
#[derive(Clone, Copy, PartialEq)]
pub enum Confirm {
    Cancel(DownloadId),
    Remove(DownloadId),
    Delete(DownloadId),
    ClearFinished,
}

/// The Detailed list's filter menu.
#[derive(Clone, Copy, PartialEq)]
pub enum ListFilter {
    All,
    InProgress,
    Finished,
    Attention,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Filter {
    All,
    Active,
    Done,
}

/// The open file picker; it answers without the window having to wait for it.
type TorrentPick = std::pin::Pin<Box<dyn std::future::Future<Output = Option<rfd::FileHandle>>>>;

/// Draws a frame when the file picker has its answer.
struct Redraw(egui::Context);

impl std::task::Wake for Redraw {
    fn wake(self: std::sync::Arc<Self>) {
        self.0.request_repaint();
    }
}

pub enum Action {
    Pause(DownloadId),
    Resume(DownloadId),
    PauseAll,
    ResumeAll,
    Remove(DownloadId, bool),
    ClearFinished,
    Reveal(PathBuf),
    CopyLink(String),
    Select(DownloadId),
    /// Open a download's own page, or (None) go back to the list.
    Page(Option<DownloadId>),
    ToggleNetwork(String),
    Open(Sheet),
    Ask(Confirm),
    Submit,
    PickTorrent,
}

/// The parts of the window that arrive one after another, each from its own side, as the
/// opening picture steps aside.
#[derive(Clone, Copy, PartialEq)]
pub enum Part {
    /// The panel with the big figure: from the left (from the top when it is stacked).
    Panel,
    /// The mark, the name and the Simple/Detailed switch: from the top.
    Brand,
    /// The list's toolbar: from the top.
    Toolbar,
    /// The list itself: from the right.
    List,
    /// The line under the list: from the bottom.
    Footer,
    /// The cat button and its words: from the bottom.
    Cat,
}

/// How long the opening picture holds, how long it takes to fade, and how long after the
/// hold the last part of the window has landed.
const INTRO_HOLD: f64 = 1.75;
const INTRO_LEAVE: f64 = 0.42;
const INTRO_ARRIVE: f64 = 0.85;

/// Where the drawing has got to: taken before a part is drawn, and given to `App::land` after.
pub fn drawn_so_far(ui: &egui::Ui) -> egui::layers::ShapeIdx {
    ui.ctx().graphics(|g| g.get(ui.layer_id()).map_or(egui::layers::ShapeIdx(0), |list| list.next_idx()))
}

/// What `App::hold` found: how far the hold has got (0 to 1), whether it has just gone all
/// the way, and whether the control was only tapped.
pub struct Held {
    pub progress: f32,
    pub fired: bool,
    pub tapped: bool,
}

/// Moves everything drawn since `from` by `offset`, and fades it to `shown` (1 = as drawn).
/// Only the picture moves; what can be clicked stays where it was laid out.
pub fn shift(ui: &egui::Ui, from: egui::layers::ShapeIdx, offset: egui::Vec2, shown: f32) {
    ui.ctx().graphics_mut(|g| {
        let list = g.entry(ui.layer_id());
        let end = list.next_idx();
        if shown < 1.0 {
            for i in from.0..end.0 {
                list.mutate_shape(egui::layers::ShapeIdx(i), |s| egui::epaint::shape_transform::adjust_colors(&mut s.shape, move |c| *c = c.gamma_multiply(shown)));
            }
        }
        if offset != egui::Vec2::ZERO {
            list.transform_range(from, end, egui::emath::TSTransform::from_translation(offset));
        }
    });
}

/// Developer hooks, set through environment variables: BG_SHOT=<png path> saves a
/// picture of the window after BG_SHOT_AFTER seconds and quits; BG_MEASURE=<secs>
/// prints the frame rate and quits.
struct Dev {
    shot: Option<PathBuf>,
    shot_after: f64,
    shot_sent: bool,
    shot_done: Arc<AtomicBool>,
    measure: Option<f64>,
    frames: u64,
    cpu: f32,
    started: Instant,
}

pub struct App {
    pub engine: Engine,
    pub settings: Settings,
    saved: Settings,
    settings_path: PathBuf,
    pub downloads: Vec<DownloadView>,
    pub networks: Vec<NetworkView>,
    pub history: Vec<f32>,
    refreshed: f64,
    completed_seen: Option<usize>,
    pub selected: Option<DownloadId>,
    /// The download whose own page is open in place of the list.
    pub page: Option<DownloadId>,
    /// The torrent's list of files is open on its page.
    pub files_open: bool,
    /// Where the search control was drawn last frame: the pointer coming to it opens it.
    pub search_rect: Rect,
    /// How far a download's page is scrolled, how far it can be, and whose page it is.
    pub page_scroll: f32,
    pub page_over: f32,
    pub page_of: Option<DownloadId>,
    pub filter: Filter,
    pub sheet: Sheet,
    pub confirm: Option<Confirm>,
    /// Settings are edited on a copy and applied on Save.
    draft: Settings,
    settings_page: usize,
    default_dir: PathBuf,
    pub free: Option<u64>,
    free_checked: f64,
    pub search: String,
    pub focus_search: bool,
    pub list_filter: ListFilter,
    pub filter_open: bool,
    new_url: String,
    new_error: String,
    focus_field: bool,
    /// The file picker for a .torrent, while it is open.
    torrent_pick: Option<TorrentPick>,
    pub pet: Pet,
    pub g1: Drift,
    pub g2: Drift,
    /// The glow's colour at nine places across the panel (see `hero`).
    pub glow_cols: [Drift; 9],
    /// The glow moves 24 times a second, whatever the screen and the settings: the step it
    /// last moved on, and whether it is still on its way somewhere.
    pub glow_tick: f64,
    pub glow_moving: bool,
    /// Each network's threads in the Simple panel's picture, by the network's id.
    pub threads: std::collections::HashMap<String, crate::page::Threads>,
    pub shown_speed: f64,
    /// The time this frame, and until when a one-off animation still needs frames.
    pub now: f64,
    /// The time since the frame before.
    pub dt: f32,
    pub anim_until: f64,
    /// Until when something that is rising into place needs frames.
    pub rise_until: std::cell::Cell<f64>,
    /// Rolling figures, by name ("speed", "title").
    pub rolls: std::collections::HashMap<&'static str, Roll>,
    /// Words that roll in and away, by place.
    pub words: std::collections::HashMap<&'static str, Roll>,
    /// When the opening picture began; none once it has stepped aside.
    intro_at: Option<f64>,
    speed_sampled: f64,
    /// When the hero body last changed (layout or situation): it rises in from there.
    pub rise_at: f64,
    last_view: (bool, Situation),
    sheet_at: f64,
    /// When the sheet on show last changed (also from one sheet to another).
    sheet_changed_at: f64,
    sheet_scroll: f32,
    /// The sheet's card as last drawn, and when the last sheet was closed: it shrinks away.
    sheet_shell: egui::Vec2,
    sheet_closed_at: f64,
    /// Another copy of the app was started: bring this window forward.
    wake_window: bool,
    /// When each download first appeared in the list, for its entrance.
    pub born: std::collections::HashMap<DownloadId, f64>,
    /// When the list was last swapped (tab, filter, layout): its rows rise in again from there.
    pub list_at: f64,
    /// The speed chart's readings, each stamped with when it came, and its eased height.
    pub chart_samples: std::collections::VecDeque<(f64, f32)>,
    pub chart_scale: f32,
    pub chart_vel: f32,
    pub menu_at: f64,
    /// When each download finished while the app was open: its tick pops in.
    pub done_at: std::collections::HashMap<DownloadId, f64>,
    pub hold: f32,
    pub shape: Shape,
    /// The download the cancel button was pressed on, and whether that press already fired.
    pub hold_id: Option<egui::Id>,
    /// Figures in list rows that roll when they change, by what they are and whose.
    pub row_rolls: std::collections::HashMap<(u8, DownloadId), Roll>,
    pub hold_fired: bool,
    about_from_settings: bool,
    /// The download the chart's readings belong to.
    chart_id: Option<DownloadId>,
    /// The selected download's speed, sampled twice a second like the big total.
    pub shown_dl_speed: f64,
    pub actions: Vec<Action>,
    pub mark: egui::TextureHandle,
    dark_applied: Option<bool>,
    last_frame: Instant,
    dev: Dev,
}

fn home() -> PathBuf {
    // Git Bash sets HOME on Windows too, in a form Windows itself can't read.
    let (first, second) = if cfg!(windows) { ("USERPROFILE", "HOME") } else { ("HOME", "USERPROFILE") };
    std::env::var_os(first).or_else(|| std::env::var_os(second)).map_or_else(|| PathBuf::from("."), PathBuf::from)
}

pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("BG_DATA_DIR") {
        return dir.into();
    }
    // Its own folder, so it never touches the Electron app's data.
    if cfg!(target_os = "macos") {
        home().join("Library/Application Support/BandwidthGoblin Rust")
    } else if cfg!(windows) {
        std::env::var_os("APPDATA").map_or_else(home, PathBuf::from).join("BandwidthGoblin Rust")
    } else {
        std::env::var_os("XDG_DATA_HOME").map_or_else(|| home().join(".local/share"), PathBuf::from).join("bandwidthgoblin-rust")
    }
}

/// The folder downloads go to unless another is chosen. Elsewhere than on macOS it may have been
/// moved or have a name in the system's language ("Téléchargements"), so the system is asked.
fn downloads_dir() -> PathBuf {
    #[cfg(not(target_os = "macos"))]
    if let Some(dir) = directories::UserDirs::new().and_then(|dirs| dirs.download_dir().map(Path::to_path_buf)) {
        return dir;
    }
    home().join("Downloads")
}

fn setup_fonts(ctx: &egui::Context) {
    // All text is Inter: one variable font file, set in several weights (headlines are the
    // same face, bolder). It travels inside the app (SIL Open Font License; see fonts/), so
    // it looks the same on every system.
    let mut fonts = egui::FontDefinitions::default();
    let fallback = fonts.families.get(&egui::FontFamily::Proportional).cloned().unwrap_or_default();
    let system = Some(Arc::new(include_bytes!("../fonts/Inter.ttf").to_vec()));
    for (name, weight) in [("medium", 500.0), ("thin", 200.0), ("light", 300.0), ("semi", 600.0), ("display", 700.0)] {
        let mut list = fallback.clone();
        if let Some(bytes) = &system {
            let key = format!("system-{name}");
            let tweak = egui::FontTweak { coords: egui::epaint::text::VariationCoords::new([(b"wght", weight)]), ..Default::default() };
            fonts.font_data.insert(key.clone(), Arc::new(egui::FontData::from_blob(bytes.clone(), 0).tweak(tweak)));
            list.insert(0, key);
        }
        let family = if name == "medium" { egui::FontFamily::Proportional } else { egui::FontFamily::Name(name.into()) };
        fonts.families.insert(family, list);
    }
    ctx.set_fonts(fonts);
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        setup_fonts(&cc.egui_ctx);
        let data_dir = data_dir();
        let download_dir = std::env::var_os("BG_DOWNLOAD_DIR").map_or_else(downloads_dir, PathBuf::from);
        std::fs::create_dir_all(&data_dir)?;
        // Not fatal: the engine makes the folder again when a download starts.
        let _ = std::fs::create_dir_all(&download_dir);
        let settings_path = data_dir.join("settings.json");
        let mut settings: Settings = std::fs::read(&settings_path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        settings.tidy();
        let default_dir = download_dir.clone();
        let engine = Engine::new(EngineConfig { data_dir, download_dir, networks: None })?;
        let ctx = cc.egui_ctx.clone();
        engine.set_waker(move || ctx.request_repaint());
        engine.open_to_browser();
        let mark = cc.egui_ctx.load_texture("mark", draw::mark_image(120), egui::TextureOptions::LINEAR);
        let env_secs = |name: &str| std::env::var(name).ok().and_then(|v| v.parse::<f64>().ok());
        let mut app = Self {
            engine,
            saved: settings.clone(),
            settings,
            settings_path,
            downloads: Vec::new(),
            networks: Vec::new(),
            history: Vec::new(),
            refreshed: -1.0,
            completed_seen: None,
            selected: None,
            page: None,
            files_open: false,
            search_rect: Rect::NOTHING,
            page_scroll: 0.0,
            page_over: 0.0,
            page_of: None,
            filter: Filter::All,
            sheet: match std::env::var("BG_SHEET").as_deref() {
                Ok("new") => Sheet::New,
                Ok("settings") => Sheet::Settings,
                Ok("about") => Sheet::About,
                _ => Sheet::None,
            },
            confirm: None,
            draft: Settings::default(),
            // BG_SETTINGS_PAGE (dev): which page of Settings is open, for pictures.
            settings_page: std::env::var("BG_SETTINGS_PAGE").ok().and_then(|v| v.parse().ok()).unwrap_or(0),
            default_dir,
            free: None,
            free_checked: -10.0,
            search: std::env::var("BG_SEARCH").unwrap_or_default(),
            focus_search: false,
            list_filter: ListFilter::All,
            filter_open: false,
            new_url: String::new(),
            new_error: String::new(),
            focus_field: true,
            torrent_pick: None,
            pet: Pet::default(),
            g1: Drift::new(Color32::from_rgb(0xee, 0xec, 0xe9)),
            g2: Drift::new(Color32::from_rgb(0xee, 0xec, 0xe9)),
            glow_cols: [Drift::new(Color32::from_rgb(0xee, 0xec, 0xe9)); 9],
            glow_tick: 0.0,
            glow_moving: false,
            threads: Default::default(),
            shown_speed: 0.0,
            now: 0.0,
            dt: 0.0,
            anim_until: 0.0,
            rise_until: Default::default(),
            rolls: Default::default(),
            words: Default::default(),
            intro_at: Some(-1.0),
            speed_sampled: -1.0,
            rise_at: -10.0,
            last_view: (false, Situation::Empty),
            sheet_at: -10.0,
            sheet_changed_at: -10.0,
            sheet_scroll: 0.0,
            sheet_shell: egui::Vec2::ZERO,
            sheet_closed_at: -10.0,
            wake_window: false,
            born: Default::default(),
            list_at: -10.0,
            chart_samples: Default::default(),
            chart_scale: 0.0,
            chart_vel: 0.0,
            menu_at: -10.0,
            done_at: Default::default(),
            hold: 0.0,
            shape: Shape::of(Rect::from_min_size(pos2(0.0, 0.0), vec2(1100.0, 720.0)), 1.0),
            hold_id: None,
            row_rolls: Default::default(),
            hold_fired: false,
            about_from_settings: false,
            chart_id: None,
            shown_dl_speed: 0.0,
            actions: Vec::new(),
            mark,
            dark_applied: None,
            last_frame: Instant::now(),
            dev: Dev {
                shot: std::env::var_os("BG_SHOT").map(PathBuf::from),
                shot_after: env_secs("BG_SHOT_AFTER").unwrap_or(3.0),
                shot_sent: false,
                shot_done: Arc::new(AtomicBool::new(false)),
                measure: env_secs("BG_MEASURE"),
                frames: 0,
                cpu: 0.0,
                started: Instant::now(),
            },
        };
        app.draft = app.settings.clone();
        app.apply_settings();
        // Links given on the command line start downloading straight away.
        let known: Vec<String> = app.engine.downloads().into_iter().map(|d| d.url).collect();
        for arg in std::env::args().skip(1).filter(|a| (a.starts_with("http") || a.starts_with("magnet:")) && !known.contains(a)) {
            if let Err(why) = app.engine.add(&arg) {
                eprintln!("{arg}: {why}");
            }
        }
        Ok(app)
    }

    fn apply_settings(&mut self) {
        let s = &self.settings;
        // Slow mode can only slow things down: the lower of the two limits wins while it is on.
        let limit = if s.slow_mode { Some(s.speed_limit_mb.map_or(s.slow_limit_mb, |total| total.min(s.slow_limit_mb))) } else { s.speed_limit_mb };
        self.engine.set_speed_limit(limit.map(|mb| mb.clamp(1, 100_000).saturating_mul(MIB)));
        self.engine.set_max_active(s.max_active.clamp(1, 4));
        self.engine.set_data_caps(s.data_caps.iter().map(|(id, gb)| (id.clone(), *gb as u64 * 1_073_741_824)).collect());
        self.engine.set_seeding(s.seed);
        self.engine.set_video_prefs(bandwidthgoblin_core::VideoPrefs { max_height: s.video_height, av1: s.video_av1, subtitles: s.subtitles, audio_only: s.audio_only, sound: s.sound });
        let dir = s.download_dir.as_ref().map(PathBuf::from).filter(|d| d.is_dir()).unwrap_or_else(|| self.default_dir.clone());
        self.engine.set_download_dir(dir);
        self.free_checked = -10.0;
        self.apply_networks();
    }

    /// Tells the engine which networks are on: every one present that wasn't switched off.
    fn apply_networks(&mut self) {
        let s = &self.settings;
        let all: Vec<String> = self.engine.networks().into_iter().map(|n| n.network.id).collect();
        let chosen: Vec<String> = all.iter().filter(|id| !s.skipped_networks.contains(id)).cloned().collect();
        // Never leave the engine with no network at all.
        self.engine.set_selected_networks(if chosen.is_empty() || chosen.len() == all.len() { None } else { Some(chosen) });
    }

    fn refresh(&mut self, now: f64) {
        if now - self.refreshed < 0.1 {
            return;
        }
        self.refreshed = now;
        let rank = |s: &Status| match s {
            Status::Downloading | Status::Starting => 0,
            Status::Paused => 1,
            Status::Failed(_) => 2,
            Status::Queued => 3,
            Status::Completed => 4,
        };
        let mut downloads = self.engine.downloads();
        downloads.sort_by_key(|d| (rank(&d.status), std::cmp::Reverse(d.added_at)));
        for d in &downloads {
            let was_running = self.downloads.iter().any(|old| old.id == d.id && old.status != Status::Completed);
            if d.status == Status::Completed && was_running {
                self.done_at.insert(d.id, now);
                self.anim_until = self.anim_until.max(now + 0.5);
            }
        }
        let completed = downloads.iter().filter(|d| d.status == Status::Completed).count();
        if self.completed_seen.is_some_and(|seen| completed > seen) {
            self.pet.finished(now);
        }
        self.completed_seen = Some(completed);
        self.downloads = downloads;
        self.born.retain(|id, _| self.downloads.iter().any(|d| d.id == *id));
        self.done_at.retain(|id, _| self.downloads.iter().any(|d| d.id == *id));
        let before: Vec<String> = self.networks.iter().map(|n| n.network.id.clone()).collect();
        self.networks = self.engine.networks();
        if self.networks.iter().map(|n| &n.network.id).ne(before.iter()) {
            // One came or went: a new one is on unless it was switched off before.
            self.apply_networks();
            self.networks = self.engine.networks();
        }
        self.history = self.engine.speed_history();
        // Links another copy of the app was started with: taken in here, and the window shown.
        let inbox = data_dir().join("inbox.txt");
        if let Ok(text) = std::fs::read_to_string(&inbox) {
            let _ = std::fs::remove_file(&inbox);
            for link in text.lines().map(str::trim).filter(|l| l.starts_with("http") || l.starts_with("magnet:")) {
                if !self.downloads.iter().any(|d| d.url == link) {
                    let _ = self.engine.add(link);
                }
            }
            self.wake_window = true;
        }
        if now - self.free_checked > 3.0 {
            self.free_checked = now;
            self.free = crate::fmt::free_space(&self.engine.download_dir());
        }
    }

    pub fn situation(&self) -> Situation {
        let any = |f: fn(&Status) -> bool| self.downloads.iter().any(|d| f(&d.status));
        if any(|s| matches!(s, Status::Downloading | Status::Starting)) {
            Situation::Downloading
        } else if any(|s| matches!(s, Status::Failed(_))) {
            Situation::Error
        } else if any(|s| matches!(s, Status::Paused | Status::Queued)) {
            Situation::Paused
        } else {
            Situation::Empty
        }
    }

    /// The download the Detailed panel is about.
    pub fn current(&self) -> Option<&DownloadView> {
        self.selected.and_then(|id| self.downloads.iter().find(|d| d.id == id)).or_else(|| self.downloads.first())
    }

    /// A network's name; when two share a name ("Ethernet" twice), the device is added.
    pub fn network_name(&self, n: &NetworkView) -> String {
        // The user's own name for it, as typed so far while Settings is open.
        let names = if self.sheet == Sheet::Settings || (self.sheet == Sheet::About && self.about_from_settings) { &self.draft.network_names } else { &self.settings.network_names };
        if let Some(name) = names.get(&n.network.id).map(|name| name.trim()).filter(|name| !name.is_empty()) {
            return name.to_string();
        }
        if self.networks.iter().filter(|o| o.network.label == n.network.label).count() > 1 {
            format!("{} {}", n.network.label, n.network.id)
        } else {
            n.network.label.clone()
        }
    }

    /// The key of the icon a network wears: the one chosen for it, or one that suits its kind.
    fn network_icon_key(&self, n: &NetworkView) -> &'static str {
        let icons = if self.sheet == Sheet::Settings || (self.sheet == Sheet::About && self.about_from_settings) { &self.draft.network_icons } else { &self.settings.network_icons };
        if let Some((key, ..)) = icons.get(&n.network.id).and_then(|chosen| NET_ICONS.iter().find(|(k, ..)| k == chosen)) {
            return key;
        }
        match n.network.kind {
            bandwidthgoblin_core::NetworkKind::Wifi => "wifi",
            bandwidthgoblin_core::NetworkKind::Usb => "phone",
            _ => "computer",
        }
    }

    /// A network's icon, the same wherever the network is shown.
    pub fn network_icon(&self, n: &NetworkView) -> Icon {
        let key = self.network_icon_key(n);
        NET_ICONS.iter().find(|(k, ..)| *k == key).map_or(Icon::Wifi, |(.., icon)| *icon)
    }

    /// False in Performance mode: things change at once instead of animating.
    pub fn motion(&self) -> bool {
        !self.settings.performance
    }

    /// A control that acts at once when pressed and held, and asks first when only tapped.
    /// Call it every frame with the control's response; `key` names the control.
    pub fn hold(&mut self, ui: &egui::Ui, response: &egui::Response, key: egui::Id, live: bool) -> Held {
        let primary = ui.input(|i| i.pointer.primary_down());
        // egui stops calling it a press on a click-only button after 0.8 s, so once the press
        // has begun here it is followed by the mouse button itself.
        let down = live && (response.is_pointer_button_down_on() || (self.hold_id == Some(key) && primary));
        if !down {
            // Only a plain click asks. A press that was held a while and let go early is a
            // change of mind: it does nothing, and asks nothing.
            let brief = self.hold_id != Some(key) || self.hold < 0.2;
            let tapped = response.clicked() && self.hold_id.is_none_or(|k| k == key) && !self.hold_fired && brief;
            if self.hold_id == Some(key) || !primary {
                (self.hold, self.hold_id, self.hold_fired) = (0.0, None, false);
            }
            return Held { progress: 0.0, fired: false, tapped };
        }
        // The press belongs to the control it began on; sliding off it calls the hold off.
        if *self.hold_id.get_or_insert(key) != key {
            return Held { progress: 0.0, fired: false, tapped: false };
        }
        if self.hold_fired || !response.contains_pointer() {
            self.hold = 0.0;
            return Held { progress: 0.0, fired: false, tapped: false };
        }
        self.hold += self.dt / 1.1;
        self.animate_for(0.1);
        if self.hold >= 1.0 {
            (self.hold, self.hold_fired) = (0.0, true);
            return Held { progress: 1.0, fired: true, tapped: false };
        }
        Held { progress: self.hold, fired: false, tapped: false }
    }

    /// A figure in a list row that rolls over when it changes: what it was, what it is, and
    /// how far the roll has got.
    pub fn row_roll(&mut self, kind: u8, id: DownloadId, text: &str) -> (String, String, f32) {
        let (now, motion) = (self.now, self.motion());
        let roll = self.row_rolls.entry((kind, id)).or_default();
        let fresh = roll.to.is_empty();
        roll.set(text, now);
        if fresh || !motion {
            roll.at = -10.0;
        }
        let t = roll.progress(now);
        let out = (roll.from.clone(), roll.to.clone(), t);
        if t < 1.0 {
            self.animate_for(Roll::SECS);
        }
        out
    }

    /// Asks for frames for the next `secs` seconds (a one-off animation is running).
    pub fn animate_for(&mut self, secs: f64) {
        self.anim_until = self.anim_until.max(self.now + secs);
    }

    /// Draws a word that rolls in when it first appears and rolls away before the next one
    /// rolls in (see `draw::roll_word`). Returns where the word sits.
    #[allow(clippy::too_many_arguments)]
    pub fn word(&mut self, p: &Painter, key: &'static str, text: &str, x: f32, align: f32, cy: f32, size: f32, weight: Weight, spacing: f32, color: Color32) -> Rect {
        let (now, motion) = (self.now, self.motion());
        let roll = self.words.entry(key).or_insert_with(|| Roll { from: String::new(), to: String::new(), at: now, seen: 0.0 });
        roll.set(text, now);
        // Seen again after a while away (another layout showed in its place): it arrives afresh.
        if now - roll.seen > 0.25 && roll.seen > 0.0 {
            roll.from.clear();
            roll.at = now;
        }
        roll.seen = now;
        // Behind the opening picture the words wait, and roll in as it steps aside.
        if let Some(intro) = self.intro_at {
            roll.at = roll.at.max(if intro < 0.0 { now } else { intro } + INTRO_HOLD + 0.1);
        }
        let secs = if motion { (now - roll.at) as f32 } else { f32::INFINITY };
        let (from, to) = (roll.from.clone(), roll.to.clone());
        let (rect, moving) = draw::roll_word(p, &from, &to, secs, x, align, cy, size, weight, spacing, color);
        if moving {
            self.animate_for(0.2);
        }
        rect
    }

    /// How far a part still is from its place, and how much of it shows, while the window
    /// assembles itself at start-up. At rest (and always in Performance mode): no way, all of it.
    pub fn arrive(&self, part: Part) -> (egui::Vec2, f32) {
        let Some(at) = self.intro_at else { return (egui::Vec2::ZERO, 1.0) };
        let hero = self.shape.hero;
        // (wait after the opening picture starts to leave, seconds on the way, where from)
        let (wait, secs, from) = match part {
            Part::Panel if self.shape.stacked => (0.0, 0.55, vec2(0.0, -Shape::TITLE)),
            Part::Panel => (0.0, 0.55, vec2(-hero.width(), 0.0)),
            Part::Toolbar => (0.06, 0.5, vec2(0.0, -40.0)),
            Part::Brand => (0.12, 0.5, vec2(0.0, -40.0)),
            Part::List => (0.12, 0.55, vec2(72.0, 0.0)),
            Part::Footer => (0.2, 0.5, vec2(0.0, 36.0)),
            Part::Cat => (0.24, 0.55, vec2(0.0, 56.0)),
        };
        let _ = secs;
        let since = (self.now - at.max(0.0) - INTRO_HOLD - wait) as f32;
        // The panel is a solid surface: it slides in whole, on the slow spring, and stops at
        // its edge (running past would open a gap). The rest spring into place, a little past
        // and back, and fade in as they come.
        if part == Part::Panel {
            return (from * (1.0 - crate::anim::Motion::SlowSpatial.at(since).min(1.0)), 1.0);
        }
        (from * (1.0 - crate::anim::Motion::Spatial.at(since)), crate::anim::Motion::Effects.at(since).min(1.0))
    }

    /// Puts everything drawn since `from` where its part is on its way in (see `arrive`).
    /// Only the picture moves; what can be clicked is where it will land, and is held back
    /// until the window has assembled.
    pub fn land(&self, ui: &egui::Ui, from: egui::layers::ShapeIdx, part: Part) {
        if self.intro_at.is_none() {
            return;
        }
        let (mut offset, shown) = self.arrive(part);
        // These two are drawn inside the panel, which is moved as a whole afterwards.
        if matches!(part, Part::Brand | Part::Cat) {
            offset -= self.arrive(Part::Panel).0;
        }
        shift(ui, from, offset, shown);
    }

    /// Sets a rolling figure and returns (old text, new text, progress).
    pub fn roll(&mut self, key: &'static str, text: &str) -> (String, String, f32) {
        let (now, motion) = (self.now, self.motion());
        let roll = self.rolls.entry(key).or_default();
        let fresh = roll.to.is_empty();
        roll.set(text, now);
        if fresh || !motion {
            roll.at = -10.0;
        }
        let t = roll.progress(now);
        let out = (roll.from.clone(), roll.to.clone(), t);
        if t < 1.0 {
            self.animate_for(Roll::SECS);
        }
        out
    }

    /// How far a rise-in that started at `since` has come: (lift in points, opacity).
    pub fn rise(&self, since: f64, secs: f64, lift: f32) -> (f32, f32) {
        if !self.motion() {
            return (0.0, 1.0);
        }
        // Small, quick arrivals ride the fast springs; larger ones the plain ones. The place
        // runs a little past and settles; the fade never overshoots.
        let (place, fade) = if secs <= 0.25 { (crate::anim::Motion::FastSpatial, crate::anim::Motion::FastEffects) } else { (crate::anim::Motion::Spatial, crate::anim::Motion::Effects) };
        self.rise_on(since, place, fade, lift)
    }

    /// `rise` on springs of the caller's choosing.
    pub fn rise_on(&self, since: f64, place: crate::anim::Motion, fade: crate::anim::Motion, lift: f32) -> (f32, f32) {
        if !self.motion() {
            return (0.0, 1.0);
        }
        let t = (self.now - since) as f32;
        self.rise_until.set(self.rise_until.get().max(since + place.settle()));
        ((1.0 - place.at(t)) * lift, fade.at(t).min(1.0))
    }

    /// The figure for the big speed number. It is sampled twice a second so the digits can roll.
    pub fn live(&self) -> bool {
        self.sheet == Sheet::None
    }

    fn run_actions(&mut self, ctx: &egui::Context, now: f64) {
        if self.actions.is_empty() {
            return;
        }
        for action in std::mem::take(&mut self.actions) {
            match action {
                Action::Pause(id) => self.engine.pause(id),
                Action::Resume(id) => self.engine.resume(id),
                Action::PauseAll => self.engine.pause_all(),
                Action::ResumeAll => self.engine.resume_all(),
                Action::Remove(id, delete_files) => self.engine.remove(id, delete_files),
                Action::ClearFinished => {
                    // Only the ones on show: a search may be hiding the rest.
                    for d in self.downloads.iter().filter(|d| d.status == Status::Completed && self.listed(d)) {
                        self.engine.remove(d.id, false);
                    }
                }
                Action::Reveal(path) => reveal(&path),
                Action::CopyLink(link) => ctx.copy_text(link),
                Action::Select(id) => self.selected = Some(id),
                Action::Page(id) => {
                    if let Some(id) = id {
                        self.selected = Some(id);
                    }
                    self.page = id;
                    self.list_at = now;
                    self.animate_for(0.5);
                }
                Action::ToggleNetwork(id) => {
                    // Judged by what the switch shows: with every present network switched off,
                    // they are all in use, and the last one can't be turned off.
                    let skipped = &mut self.settings.skipped_networks;
                    let left = self.networks.iter().filter(|n| !skipped.contains(&n.network.id)).count();
                    let on = left == 0 || !skipped.contains(&id);
                    if !on {
                        skipped.retain(|s| *s != id);
                    } else if left > 1 {
                        skipped.push(id);
                    } else if left == 0 {
                        // All shown as on: this one goes off, so the others here come on for real.
                        skipped.retain(|s| *s == id || !self.networks.iter().any(|n| n.network.id == *s));
                    }
                }
                Action::Ask(what) => {
                    drop_focus(ctx);
                    self.filter_open = false;
                    self.confirm = Some(what);
                    if self.sheet == Sheet::None {
                        self.sheet_at = now;
                        self.animate_for(0.3);
                    }
                    self.sheet = Sheet::Confirm;
                }
                Action::Open(sheet) => {
                    self.filter_open = false;
                    // Leaving About any way at all (Done, Escape, a click outside) goes back to
                    // the settings it was opened from.
                    let sheet = if sheet == Sheet::None && self.sheet == Sheet::About && self.about_from_settings { Sheet::Settings } else { sheet };
                    if sheet == Sheet::None && self.sheet != Sheet::None {
                        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("overlay-closed"), now));
                        self.sheet_closed_at = now;
                        self.animate_for(0.2);
                    }
                    // Coming back from About keeps what was being edited.
                    if sheet == Sheet::Settings && self.sheet != Sheet::About {
                        self.draft = self.settings.clone();
                    }
                    if sheet == Sheet::About {
                        self.about_from_settings = self.sheet == Sheet::Settings;
                    }
                    if sheet != Sheet::New {
                        drop_focus(ctx);
                    }
                    if self.sheet == Sheet::None {
                        self.sheet_at = now;
                        self.animate_for(0.3);
                    }
                    if sheet != self.sheet {
                        self.sheet_scroll = 0.0;
                        self.sheet_changed_at = now;
                    }
                    self.sheet = sheet;
                    self.new_error.clear();
                    self.focus_field = true;
                    if sheet == Sheet::None {
                        self.new_url.clear();
                    }
                }
                Action::Submit => match self.engine.add(self.new_url.trim()) {
                    Ok(id) => {
                        self.selected = Some(id);
                        self.sheet = Sheet::None;
                        self.new_url.clear();
                        self.pet.react(Mood::Happy, now, 1.5);
                    }
                    Err(why) => {
                        self.new_error = why;
                        self.focus_field = true;
                    }
                },
                Action::PickTorrent => {
                    if self.torrent_pick.is_none() {
                        self.torrent_pick = Some(Box::pin(rfd::AsyncFileDialog::new().add_filter("Torrent", &["torrent"]).pick_file()));
                    }
                }
            }
        }
        self.refreshed = -1.0;
    }

    /// Starts the torrent chosen in the file picker, once there is one.
    fn torrent_picked(&mut self, ctx: &egui::Context) {
        let Some(pick) = &mut self.torrent_pick else { return };
        let waker = std::task::Waker::from(std::sync::Arc::new(Redraw(ctx.clone())));
        let std::task::Poll::Ready(file) = pick.as_mut().poll(&mut std::task::Context::from_waker(&waker)) else { return };
        self.torrent_pick = None;
        let Some(link) = file.and_then(|f| bandwidthgoblin_core::torrent_file_link(f.path())) else { return };
        if let Some(d) = self.downloads.iter().find(|d| d.url == link) {
            // Already in the list: show it instead of adding it twice.
            self.selected = Some(d.id);
            self.actions.push(Action::Open(Sheet::None));
        } else {
            self.new_url = link;
            self.actions.push(Action::Submit);
        }
    }

    fn keys(&mut self, ctx: &egui::Context) {
        // A torrent file dropped on the window starts like a pasted link.
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        for link in &dropped.iter().filter_map(|path| bandwidthgoblin_core::torrent_file_link(path)).collect::<Vec<String>>() {
            if !self.downloads.iter().any(|d| d.url == *link) {
                let _ = self.engine.add(link);
            }
        }
        let (escape, new, pasted) = ctx.input(|i| {
            let pasted = i.events.iter().find_map(|e| match e {
                // Only the first of several pasted lines.
                egui::Event::Paste(text) if text.trim().starts_with("http") || text.trim().starts_with("magnet:") => text.split_whitespace().next().map(str::to_owned),
                _ => None,
            });
            (i.key_pressed(egui::Key::Escape), i.modifiers.command && i.key_pressed(egui::Key::N), pasted)
        });
        let (comma, find, delete) = ctx.input(|i| (i.modifiers.command && i.key_pressed(egui::Key::Comma), i.modifiers.command && i.key_pressed(egui::Key::F), i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace)));
        if self.sheet == Sheet::None {
            if comma {
                self.actions.push(Action::Open(Sheet::Settings));
            }
            if find {
                self.settings.detailed = true;
                self.focus_search = true;
            }
            if delete && !ctx.egui_wants_keyboard_input() && !self.focus_search {
                // The one the outline is on: in Detailed that is the one the panel shows.
                let marked = if self.settings.detailed { self.current() } else { self.selected.and_then(|id| self.downloads.iter().find(|d| d.id == id)) };
                if let Some(d) = marked.filter(|d| self.listed(d)) {
                    self.actions.push(Action::Ask(if d.status == Status::Completed { Confirm::Remove(d.id) } else { Confirm::Cancel(d.id) }));
                }
            }
        }
        if escape && self.filter_open {
            self.filter_open = false;
        }
        if escape && self.sheet != Sheet::None {
            self.actions.push(Action::Open(Sheet::None));
        } else if escape && self.page.is_some() && !ctx.egui_wants_keyboard_input() {
            // Escape is always a way back to the list.
            self.actions.push(Action::Page(None));
        }
        if new && self.sheet == Sheet::None {
            self.actions.push(Action::Open(Sheet::New));
        }
        // Pasting a link anywhere opens the New download sheet with it.
        if let (Some(link), Sheet::None, false) = (pasted, self.sheet, ctx.egui_wants_keyboard_input()) {
            self.new_url = link;
            self.sheet = Sheet::New;
            self.sheet_at = self.now;
            self.animate_for(0.3);
            self.focus_field = true;
        }
    }

    // ---------- Sheets ----------

    /// The opening picture, as in the Beta: the cat pops in, the name rolls up letter by
    /// letter, and once it has landed the picture steps aside for the app behind it.
    /// Starts the opening picture's clock, and ends it once the window has assembled.
    fn intro_tick(&mut self) {
        let Some(at) = self.intro_at else { return };
        // Not in Performance mode, and not while a developer picture is being taken.
        if !self.motion() || (self.dev.shot.is_some() && std::env::var_os("BG_INTRO").is_none()) {
            self.intro_at = None;
            return;
        }
        let at = if at < 0.0 { self.now } else { at };
        self.intro_at = (self.now - at < INTRO_HOLD + INTRO_ARRIVE).then_some(at);
        self.animate_for(0.2);
    }

    fn intro(&mut self, ui: &mut egui::Ui, pal: &Pal, full: Rect) {
        let Some(at) = self.intro_at else { return };
        let t = (self.now - at) as f32;
        const HOLD: f32 = INTRO_HOLD as f32;
        const LEAVE: f32 = INTRO_LEAVE as f32;
        // Nothing behind it is clicked until every part has landed.
        ui.interact(full, egui::Id::unique("intro-hold"), Sense::click_and_drag());
        if t >= HOLD + LEAVE {
            return;
        }
        let leave = crate::anim::Motion::Effects.at(t - HOLD).min(1.0);
        let mut p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("intro")));
        p.set_opacity(1.0 - leave);
        p.rect_filled(full, 0.0, pal.bg);
        let grow = 1.0 + 0.03 * leave;
        let c = full.center();
        // The cat: up from 60 % with a little overshoot.
        let k = (t / 0.62).clamp(0.0, 1.0);
        let back = crate::anim::Motion::Spatial.at(t);
        let scale = (0.6 + 0.4 * back) * grow;
        let size = vec2(46.0 * 0.9, 46.0) * scale;
        let mark = Rect::from_center_size(pos2(c.x, c.y - 22.0 * grow + (1.0 - back) * 6.0), size);
        p.image(self.mark.id(), mark, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), pal.ink.gamma_multiply((k * 3.0).min(1.0)));
        // It wakes like a tube light: two soft flickers that don't quite catch, then the eyes
        // open for good. Each move is eased, so it reads as blinking, not as a fault.
        const KEYS: [(f32, f32); 7] = [(0.42, 0.0), (0.54, 0.5), (0.66, 0.0), (0.80, 0.72), (0.93, 0.06), (1.30, 1.0), (9.0, 1.0)];
        let open = KEYS.windows(2).find(|w| t < w[1].0).map_or(1.0, |w| {
            let k = crate::anim::Motion::FastEffects.at(t - w[0].0).min(1.0);
            w[0].1 + (w[1].1 - w[0].1) * k
        });
        if open < 0.995 {
            let ink = pal.ink.gamma_multiply((k * 3.0).min(1.0));
            // The eyes are holes in the mark (its drawing is 367 by 410, from 190, 110):
            // each is filled in, and reopened as a pill as tall as the eye is open.
            for (x0, x1) in [(293.0, 337.0), (409.0, 453.0)] {
                let at = |x: f32, y: f32| pos2(mark.left() + (x - 190.0) / 367.0 * mark.width(), mark.top() + (y - 110.0) / 410.0 * mark.height());
                let eye = Rect::from_min_max(at(x0, 320.0), at(x1, 441.0));
                p.rect_filled(eye.expand(0.7), eye.width() / 2.0 + 0.7, ink);
                let gap = Rect::from_center_size(eye.center(), vec2(eye.width(), eye.height() * open));
                if gap.height() > 0.4 {
                    p.rect_filled(gap, (gap.width().min(gap.height())) / 2.0, pal.bg);
                }
            }
        }
        // The name: each letter rolls up into a clipped line, 32 ms after the one before.
        let name = "BandwidthGoblin";
        let font = 22.0 * grow;
        let width = draw::roll_width(&p, name, font, Weight::Medium, -0.4);
        let cy = c.y + 30.0 * grow;
        let lined = p.with_clip_rect(Rect::from_center_size(pos2(c.x, cy), vec2(width + 12.0, font * 1.5)));
        let places = draw::starts(&p, name, font, Weight::Medium, -0.4);
        for (i, ch) in name.chars().enumerate() {
            let x = c.x - width / 2.0 + places[i];
            let mut buf = [0; 4];
            let glyph = &*ch.encode_utf8(&mut buf);
            let e = crate::anim::Motion::FastSpatial.at(t - 0.22 - i as f32 * 0.032);
            draw::text_ex(&lined, pos2(x, cy + (1.0 - e) * font * 1.6), Align2::LEFT_CENTER, glyph, font, Weight::Medium, pal.ink, -0.4, f32::INFINITY);
        }
    }

    fn sheet_ui(&mut self, ui: &mut egui::Ui, pal: &Pal, full: Rect) {
        let (lift, shown) = self.rise_on(self.sheet_at, crate::anim::Motion::CalmSpatial, crate::anim::Motion::FastEffects, 10.0);
        let mut p = ui.painter().clone();
        p.rect_filled(full, 0.0, Color32::from_black_alpha(((if pal.dark { 150.0 } else { 70.0 }) * shown) as u8));
        p.set_opacity(shown);
        let scrim = ui.interact(full, egui::Id::unique("scrim"), Sense::click());
        let size = match self.sheet {
            Sheet::New => vec2(480.0, 264.0),
            Sheet::Settings => vec2(660.0, 640.0),
            Sheet::Confirm => vec2(400.0, 168.0),
            Sheet::About => vec2(460.0, 452.0),
            _ => vec2(460.0, 400.0),
        };
        // Never wider than the window: what is on the sheet makes room (see `sheet_settings`).
        let fits = full.width() - 28.0;
        let squeezed = size.x > fits;
        let size = vec2(size.x.min(fits), size.y);
        // The card pops open a touch small and springs to size; going from one sheet to
        // another (Settings to About) it reshapes itself instead of being swapped.
        let quick = if self.motion() { 1.0 } else { 0.0 };
        if self.now - self.sheet_at < 0.02 && quick > 0.0 {
            // Just opened: start the spring from a little under the size.
            crate::anim::spring_set(ui.ctx(), "sheet-w", size.x * 0.96);
            crate::anim::spring_set(ui.ctx(), "sheet-h", size.y * 0.96);
        }
        let shell = vec2(crate::anim::motion(ui.ctx(), "sheet-w", size.x, crate::anim::Motion::CalmSpatial, 0.2 * quick > 0.0), crate::anim::motion(ui.ctx(), "sheet-h", size.y, crate::anim::Motion::CalmSpatial, 0.2 * quick > 0.0));
        // While the window itself is being narrowed the card keeps to it, without trailing.
        let shell = if squeezed && self.now - self.sheet_changed_at > 0.4 {
            crate::anim::spring_set(ui.ctx(), "sheet-w", size.x);
            vec2(size.x, shell.y)
        } else {
            shell
        };
        self.sheet_shell = shell;
        // A sheet taller than the window starts at the top and scrolls, so its last row and its
        // buttons can always be reached; nothing is ever cut off for good.
        let over = (size.y + 44.0 + 14.0 - full.height()).max(0.0);
        if over > 0.0 {
            self.sheet_scroll = (self.sheet_scroll - ui.input(|i| i.smooth_scroll_delta.y)).clamp(0.0, over);
        } else {
            self.sheet_scroll = 0.0;
        }
        let middle = if over > 0.0 { pos2(full.center().x, full.top() + 44.0 + size.y / 2.0 - self.sheet_scroll.round()) } else { full.center() };
        let card = Rect::from_center_size(middle + vec2(0.0, lift), size);
        let shell = Rect::from_center_size(card.center(), shell);
        ui.interact(card, egui::Id::unique("sheet"), Sense::click());
        p.rect_filled(shell.expand(1.0), 23.0, pal.line);
        p.rect_filled(shell, 22.0, pal.sheet);
        // What is on it arrives a beat after the card moves: it rises a little and clears.
        let (settle, clear) = self.rise_on(self.sheet_changed_at, crate::anim::Motion::CalmFastSpatial, crate::anim::Motion::FastEffects, 7.0);
        let mut p = p.with_clip_rect(shell.intersect(p.clip_rect()));
        p.set_opacity(shown * clear);
        let card = card.translate(vec2(0.0, settle));
        if clear < 1.0 {
            self.animate_for(0.1);
        }
        // Not in its first moments: the second half of a double click must not shut it again.
        if scrim.clicked() && self.now - self.sheet_changed_at > 0.3 {
            self.actions.push(Action::Open(Sheet::None));
        }
        let inner = card.shrink2(vec2(24.0, 22.0));
        match self.sheet {
            Sheet::New => self.sheet_new(ui, &p, pal, inner),
            Sheet::Settings => self.sheet_settings(ui, &p, pal, inner),
            Sheet::Confirm => self.sheet_confirm(ui, &p, pal, inner),
            _ => self.sheet_about(ui, &p, pal, inner),
        }
    }

    fn pick_folder(&self) -> Option<String> {
        rfd::FileDialog::new().set_directory(self.engine.download_dir()).pick_folder().map(|p| p.display().to_string())
    }

    fn sheet_confirm(&mut self, ui: &mut egui::Ui, p: &Painter, pal: &Pal, r: Rect) {
        let Some(what) = self.confirm else { return };
        let (title, body, keep, go, action) = match what {
            Confirm::Cancel(id) => ("Cancel download?", "The part already downloaded will be deleted.", "Keep", "Cancel download", Action::Remove(id, false)),
            Confirm::Remove(id) => ("Remove from list?", "The downloaded file stays on your computer.", "Cancel", "Remove", Action::Remove(id, false)),
            Confirm::Delete(id) => ("Delete file?", "The file will be deleted from your computer.", "Keep", "Delete file", Action::Remove(id, true)),
            Confirm::ClearFinished => ("Clear finished list?", "The downloaded files stay on your computer.", "Cancel", "Clear list", Action::ClearFinished),
        };
        draw::text(p, pos2(r.left(), r.top() + 10.0), Align2::LEFT_CENTER, title, 16.0, Weight::Display, pal.ink);
        draw::paragraph(p, pos2(r.left(), r.top() + 34.0), r.width(), body, 12.5, pal.muted);
        let go_w = draw::measure(p, go, 13.0, Weight::Medium, 0.0).x + 36.0;
        let go_rect = Rect::from_min_size(pos2(r.right() - go_w, r.bottom() - 32.0), vec2(go_w, 32.0));
        let keep_rect = Rect::from_min_size(pos2(go_rect.left() - 92.0, go_rect.top()), vec2(84.0, 32.0));
        // Enter means "go" only while no button has the keyboard (Tab can put it on Keep).
        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter)) && !ui.ctx().egui_wants_keyboard_input();
        // It finished while the question was up: there is nothing left to cancel, so its file stays.
        let action = match (what, action) {
            (Confirm::Cancel(id), _) if self.downloads.iter().any(|d| d.id == id && d.status == Status::Completed) => Action::Remove(id, false),
            (_, action) => action,
        };
        if pill_button(ui, p, keep_rect, keep, 13.0, None, Some(pal.line), pal.ink, "confirm-keep", true).clicked() {
            self.actions.push(Action::Open(Sheet::None));
        }
        if pill_button(ui, p, go_rect, go, 13.0, Some(pal.button), None, pal.button_ink, "confirm-go", true).clicked() || enter {
            self.actions.push(action);
            self.actions.push(Action::Open(Sheet::None));
        }
    }

    fn sheet_new(&mut self, ui: &mut egui::Ui, p: &Painter, pal: &Pal, r: Rect) {
        draw::text(p, pos2(r.left(), r.top() + 10.0), Align2::LEFT_CENTER, "New download", 16.0, Weight::Display, pal.ink);
        let label = "Open .torrent…";
        let w = draw::measure(p, label, 11.5, Weight::Medium, 0.0).x + 28.0;
        let torrent = Rect::from_min_size(pos2(r.right() - w, r.top() - 3.0), vec2(w, 26.0));
        if pill_button(ui, p, torrent, label, 11.5, None, Some(pal.line), pal.ink, "new-torrent", true).clicked() {
            self.actions.push(Action::PickTorrent);
        }
        let field = Rect::from_min_size(pos2(r.left(), r.top() + 34.0), vec2(r.width(), 44.0));
        p.rect_filled(field, 12.0, pal.sheet_field);
        let edit = egui::TextEdit::singleline(&mut self.new_url)
                .vertical_align(egui::Align::Center)
            .frame(egui::Frame::NONE)
            .hint_text("Paste a link: https://")
            .font(draw::font(13.0, Weight::Medium))
            .text_color(pal.ink)
            .desired_width(f32::INFINITY);
        let response = ui.put(field.shrink2(vec2(14.0, 12.0)).translate(vec2(0.0, -draw::sag(p, 13.0, Weight::Medium))), edit);
        if std::mem::take(&mut self.focus_field) {
            response.request_focus();
        }
        if response.changed() {
            self.new_error.clear();
        }
        let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));

        // Save to: the folder, how much room it has, and a way to change it.
        let y = field.bottom() + 24.0;
        draw::text(p, pos2(r.left(), y), Align2::LEFT_CENTER, "Save to", 11.5, Weight::Medium, pal.muted);
        let folder = draw::text_ex(p, pos2(r.left() + 72.0, y), Align2::LEFT_CENTER, &crate::fmt::tilde(&self.engine.download_dir()), 12.5, Weight::Medium, pal.ink, 0.0, r.width() - 260.0);
        if let Some(free) = self.free {
            draw::text(p, pos2(folder.right() + 8.0, y), Align2::LEFT_CENTER, &format!("({} free)", crate::fmt::size(free)), 11.5, Weight::Medium, pal.muted);
        }
        let change = Rect::from_min_size(pos2(r.right() - 72.0, y - 13.0), vec2(72.0, 26.0));
        if pill_button(ui, p, change, "Change", 11.5, None, Some(pal.line), pal.ink, "new-folder", true).clicked() {
            if let Some(dir) = self.pick_folder() {
                self.settings.download_dir = Some(dir);
            }
        }

        // Networks: a chip each; click to leave one out (at least one stays on).
        let y = y + 36.0;
        draw::text(p, pos2(r.left(), y), Align2::LEFT_CENTER, "Networks", 11.5, Weight::Medium, pal.muted);
        let mut x = r.left() + 72.0;
        let networks: Vec<(String, String, bool)> = self.networks.iter().map(|n| (n.network.id.clone(), self.network_name(n), n.selected)).collect();
        let icons: Vec<Icon> = self.networks.iter().map(|n| self.network_icon(n)).collect();
        for (i, (id, name, on)) in networks.iter().enumerate() {
            let w = draw::measure(p, name, 12.0, Weight::Medium, 0.0).x + 36.0;
            let chip = Rect::from_min_size(pos2(x, y - 13.0), vec2(w, 26.0));
            if chip.right() > r.right() {
                break;
            }
            let tint = crate::app::net_color(i);
            let response = hit(ui, chip, ("new-net", id), true);
            p.rect_filled(chip, 13.0, if *on { tint.gamma_multiply(0.14) } else { Color32::TRANSPARENT });
            p.rect_stroke(chip, 13.0, Stroke::new(1.0, if *on { tint.gamma_multiply(0.45) } else { pal.line }), StrokeKind::Inside);
            draw::icon(p, pos2(chip.left() + 14.0, y), 12.0, if *on { tint } else { pal.faint }, 1.3, icons[i]);
            draw::text(p, pos2(chip.left() + 24.0, y), Align2::LEFT_CENTER, name, 12.0, Weight::Medium, if *on { pal.ink } else { pal.muted });
            if response.clicked() {
                self.actions.push(Action::ToggleNetwork(id.clone()));
            }
            x += w + 6.0;
        }

        if !self.new_error.is_empty() {
            draw::text_ex(p, pos2(r.left(), r.bottom() - 16.0), Align2::LEFT_CENTER, &self.new_error, 11.5, Weight::Medium, theme::WARN, 0.0, r.width() - 220.0);
        }
        let busy = self.downloads.iter().filter(|d| matches!(d.status, Status::Downloading | Status::Starting)).count() >= self.settings.max_active;
        let label = if busy { "Add to queue" } else { "Download" };
        let go_w = draw::measure(p, label, 13.0, Weight::Medium, 0.0).x + 40.0;
        let go = Rect::from_min_size(pos2(r.right() - go_w, r.bottom() - 32.0), vec2(go_w, 32.0));
        let cancel = Rect::from_min_size(pos2(go.left() - 92.0, go.top()), vec2(84.0, 32.0));
        if pill_button(ui, p, cancel, "Cancel", 13.0, None, Some(pal.line), pal.ink, "new-cancel", true).clicked() {
            self.actions.push(Action::Open(Sheet::None));
        }
        let ready = !self.new_url.trim().is_empty();
        let fill = if ready { pal.button } else { pal.faint };
        if (pill_button(ui, p, go, label, 13.0, Some(fill), None, pal.button_ink, "new-go", true).clicked() || enter) && ready {
            self.actions.push(Action::Submit);
        }
    }

    fn sheet_settings(&mut self, ui: &mut egui::Ui, p: &Painter, pal: &Pal, r: Rect) {
        draw::text(p, pos2(r.left(), r.top() + 10.0), Align2::LEFT_CENTER, "Settings", 16.0, Weight::Display, pal.ink);

        // Left: the pages. General first, then one per network, as in the Beta.
        // Without room for it beside the settings, it folds to a column of icons (0 = open,
        // 1 = folded); names are then shown on hover.
        let fold = crate::anim::motion(ui.ctx(), "set-fold", (r.width() < 600.0) as u8 as f32, crate::anim::Motion::Spatial, self.motion()).clamp(0.0, 1.0);
        let nav_w = 168.0 - 128.0 * fold;
        let mut named = p.clone();
        named.set_opacity(p.opacity() * (1.0 - fold * 1.6).max(0.0));
        let mut ny = r.top() + 40.0;
        let limit_note = if self.draft.slow_mode {
            "Slow mode on".to_owned()
        } else {
            self.draft.speed_limit_mb.map_or_else(|| "No limit".to_owned(), |mb| format!("Limit {mb} MB/s"))
        };
        let mut pages: Vec<(String, String, Option<Color32>)> = vec![("All downloads".into(), limit_note, None)];
        // With every present network switched off, all of them are used: shown as such.
        let none_left = !self.networks.iter().any(|x| !self.draft.skipped_networks.contains(&x.network.id));
        for (i, n) in self.networks.iter().take(5).enumerate() {
            let on = none_left || !self.draft.skipped_networks.contains(&n.network.id);
            pages.push((self.network_name(n), if !on { "Off" } else if n.over_limit { "At its limit" } else { "In use" }.into(), Some(crate::app::net_color(i))));
        }
        pages.push(("About and credits".into(), String::new(), None));
        let nav_icons: Vec<Icon> = self.networks.iter().take(5).map(|n| self.network_icon(n)).collect();
        let last = pages.len() - 1;
        // The last entry opens About; it is never a page. A network that went away falls back to General.
        if self.settings_page >= last {
            self.settings_page = 0;
        }
        for (i, (name, note, dot)) in pages.iter().enumerate() {
            if i == 0 || i == 1 || i == last {
                // A new group stands a little clear of the entry above it.
                if i != 0 {
                    ny += 8.0;
                }
                let head = if i == 0 { "General" } else if i == last { "More" } else { "Networks" };
                draw::text(&named, pos2(r.left(), ny + 8.0), Align2::LEFT_CENTER, head, 11.0, Weight::Medium, pal.muted);
                if fold > 0.0 && i != 0 {
                    p.line_segment([pos2(r.left(), ny + 8.0), pos2(r.left() + 28.0, ny + 8.0)], Stroke::new(1.0, pal.line.gamma_multiply(fold)));
                }
                ny += 24.0;
            }
            let h = if note.is_empty() { 34.0 } else { 46.0 };
            let item = Rect::from_min_size(pos2(r.left() - 6.0, ny), vec2(nav_w, h));
            let mut response = hit(ui, item, ("set-page", i), true);
            if fold > 0.5 {
                response = response.on_hover_text(if note.is_empty() { name.clone() } else { format!("{name} · {note}") });
            }
            if i == self.settings_page {
                // The highlight glides to the entry that was picked.
                let secs = if self.motion() { 0.17 } else { 0.0 };
                let top = crate::anim::motion(ui.ctx(), "set-nav-top", item.top(), crate::anim::Motion::FastSpatial, secs > 0.0);
                let tall = crate::anim::motion(ui.ctx(), "set-nav-tall", h, crate::anim::Motion::FastSpatial, secs > 0.0);
                p.rect_filled(Rect::from_min_size(pos2(item.left(), top), vec2(nav_w, tall)), 12.0, pal.seg);
            }
            match (dot, i.checked_sub(1).and_then(|n| nav_icons.get(n))) {
                (Some(tint), Some(icon)) => draw::icon(p, pos2(item.left() + 14.0 + 6.0 * fold, item.top() + 17.0 + (h / 2.0 - 17.0) * fold), 13.0 + 3.0 * fold, *tint, 1.4, *icon),
                _ => {
                    // A dot beside a name; on its own in the folded column, a picture of the page.
                    let c = pos2(item.left() + 14.0 + 6.0 * fold, item.top() + 17.0 + (h / 2.0 - 17.0) * fold);
                    p.circle_filled(c, 3.5 * (1.0 - fold), pal.muted);
                    if fold > 0.05 && i == last {
                        p.image(self.mark.id(), Rect::from_center_size(c, vec2(16.2, 18.0) * fold), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), pal.muted.gamma_multiply(fold));
                    } else if fold > 0.05 {
                        draw::icon(p, c, 16.0 * fold, pal.muted.gamma_multiply(fold), 1.4, Icon::Sliders);
                    }
                }
            }
            draw::text_ex(&named, pos2(item.left() + 26.0, item.top() + 17.0), Align2::LEFT_CENTER, name, 12.5, Weight::Medium, pal.ink, 0.0, 134.0);
            if !note.is_empty() {
                draw::text(&named, pos2(item.left() + 26.0, item.top() + 33.0), Align2::LEFT_CENTER, note, 11.0, Weight::Medium, pal.muted);
            }
            if response.clicked() {
                if i == last {
                    self.actions.push(Action::Open(Sheet::About));
                } else {
                    self.settings_page = i;
                }
            }
            ny += h + 2.0;
        }
        let x0 = r.left() + nav_w + 14.0;
        p.line_segment([pos2(x0 - 10.0, r.top() + 34.0), pos2(x0 - 10.0, r.bottom() - 44.0)], Stroke::new(1.0, pal.line));

        // Right: the chosen page.
        let y = std::cell::Cell::new(r.top() + 34.0);
        // The first page has the most rows: a little closer together, all of them fit.
        let tall = if self.settings_page == 0 { 42.0 } else { 44.0 };
        // How far the words of the row just drawn reach: its control keeps clear of them.
        let words = std::cell::Cell::new(0.0f32);
        let room = || r.right() - x0 - words.get() - 14.0;
        // `taken` is the room the row's control needs; the words are cut short before it.
        let row_for = |p: &Painter, label: &str, note: &str, taken: f32| -> f32 {
            let cy = y.get() + tall / 2.0;
            if note.is_empty() {
                words.set(draw::text(p, pos2(x0, cy), Align2::LEFT_CENTER, label, 13.0, Weight::Medium, pal.ink).width());
            } else {
                let a = draw::text(p, pos2(x0, cy - 8.0), Align2::LEFT_CENTER, label, 13.0, Weight::Medium, pal.ink);
                let b = draw::text_ex(p, pos2(x0, cy + 9.0), Align2::LEFT_CENTER, note, 11.0, Weight::Medium, pal.muted, 0.0, r.right() - x0 - taken);
                words.set(a.width().max(b.width()));
            }
            p.line_segment([pos2(x0, y.get() + tall), pos2(r.right(), y.get() + tall)], Stroke::new(1.0, pal.line));
            y.set(y.get() + tall);
            cy
        };
        let row = |p: &Painter, label: &str, note: &str| row_for(p, label, note, 170.0);
        const SPEEDS: [u64; 8] = [1, 2, 5, 10, 20, 50, 100, 200];
        let step_speed = |now: u64, delta: i32| -> u64 {
            let i = SPEEDS.iter().position(|v| *v >= now).unwrap_or(SPEEDS.len() - 1) as i32;
            SPEEDS[(i + delta).clamp(0, SPEEDS.len() as i32 - 1) as usize]
        };

        if self.settings_page == 0 {
            let folder = self.draft.download_dir.clone().map_or_else(|| format!("{}  (system default)", crate::fmt::tilde(&self.default_dir)), |d| crate::fmt::tilde(Path::new(&d)));
            let cy = row(p, "Default download folder", &folder);
            let change = Rect::from_min_size(pos2(r.right() - 72.0, cy - 13.0), vec2(72.0, 26.0));
            if pill_button(ui, p, change, "Change", 11.5, None, Some(pal.line), pal.ink, "set-folder", true).clicked() {
                if let Some(dir) = self.pick_folder() {
                    self.draft.download_dir = Some(dir);
                }
            }
            if self.draft.download_dir.is_some() && link(ui, p, pos2(change.left() - 12.0, cy), Align2::RIGHT_CENTER, "Reset", 11.5, pal.muted, pal.ink, "set-folder-reset", true).clicked() {
                self.draft.download_dir = None;
            }
            let s = &mut self.draft;
            let cy = row(p, "Appearance", "");
            let now = ["system", "light", "dark"].iter().position(|t| *t == s.theme).unwrap_or(0);
            if let Some(i) = seg(ui, p, pal, r.right(), room(), cy, "set-theme", &["Follow device", "Light", "Dark"], now) {
                s.theme = ["system", "light", "dark"][i].into();
            }
            let cy = row_for(p, "Performance mode", "No animation, 30 fps. Easier on slow computers.", 44.0);
            let sw = Rect::from_center_size(pos2(r.right() - 14.0, cy), vec2(28.0, 16.0));
            switch(ui, p, pal, sw, s.performance, "set-perf");
            if hit(ui, sw.expand(6.0), "set-perf-hit", true).clicked() {
                s.performance = !s.performance;
            }
            let cy = row(p, "Smoothness", if s.performance { "Off while Performance mode is on" } else { "How often moving things are redrawn" });
            if let Some(i) = seg(ui, p, pal, r.right(), room(), cy, "set-fps", &["60 Hz", "120 Hz"], (s.fps >= 120) as usize) {
                s.fps = [60, 120][i];
            }
            let cy = row_for(p, "Total speed", "For all downloads", if s.speed_limit_mb.is_some() { 260.0 } else { 170.0 });
            if let Some(mb) = s.speed_limit_mb {
                let delta = stepper(ui, p, pal, r.right() - 132.0, cy, "set-total", &format!("{mb} MB/s"));
                if delta != 0 {
                    s.speed_limit_mb = Some(step_speed(mb, delta));
                }
            }
            if let Some(i) = seg(ui, p, pal, r.right(), room(), cy, "set-total-on", &["No limit", "Limit"], s.speed_limit_mb.is_some() as usize) {
                s.speed_limit_mb = (i == 1).then_some(20);
            }
            let cy = row(p, "Slow mode", "A lower limit to switch on and off");
            let sw = Rect::from_center_size(pos2(r.right() - 14.0, cy), vec2(28.0, 16.0));
            switch(ui, p, pal, sw, s.slow_mode, "set-slow");
            if hit(ui, sw.expand(6.0), "set-slow-hit", true).clicked() {
                s.slow_mode = !s.slow_mode;
            }
            let delta = stepper(ui, p, pal, sw.left() - 12.0, cy, "set-slow-speed", &format!("{} MB/s", s.slow_limit_mb));
            if delta != 0 {
                s.slow_limit_mb = step_speed(s.slow_limit_mb, delta);
            }
            let cy = row(p, "Downloads at once", "The rest wait their turn");
            let delta = stepper(ui, p, pal, r.right(), cy, "set-active", &s.max_active.to_string());
            s.max_active = (s.max_active as i32 + delta).clamp(1, 4) as usize;
            let heights = [None, Some(2160), Some(1440), Some(1080), Some(720), Some(480)];
            let cy = row(p, "Video quality", match (s.video_height, s.video_av1) {
                (None, true) => "The best there is",
                (None, false) => "Up to 1080p",
                _ => "No sharper than this",
            });
            if let Some(i) = seg(ui, p, pal, r.right(), room(), cy, "set-video-height", &["Best", "4K", "1440p", "1080p", "720p", "480p"], heights.iter().position(|h| *h == s.video_height).unwrap_or(0)) {
                s.video_height = heights[i];
                // Above 1080p there is only AV1 / VP9, so asking for it switches the format too.
                if s.video_height.is_some_and(|h| h > 1080) {
                    s.video_av1 = true;
                }
            }
            let cy = row(p, "Video format", if s.video_av1 { "Up to 4K; plays in VLC and IINA" } else { "Plays everywhere, up to 1080p" });
            if let Some(i) = seg(ui, p, pal, r.right(), room(), cy, "set-video-av1", &["H.264", "AV1 / VP9"], s.video_av1 as usize) {
                s.video_av1 = i == 1;
                // H.264 stops at 1080p: a sharper choice comes down to it.
                if !s.video_av1 && s.video_height.is_some_and(|h| h > 1080) {
                    s.video_height = Some(1080);
                }
            }
            // M4A is YouTube's own sound untouched; the others are made from it, for players and
            // editors that need them, and cannot sound better than it.
            const SOUNDS: [Option<SoundFormat>; 4] = [None, Some(SoundFormat::M4a), Some(SoundFormat::Mp3), Some(SoundFormat::Wav)];
            let sound = s.audio_only.then_some(s.sound);
            let cy = row(p, "Sound only", match sound {
                None => "Save just the audio (YouTube)",
                Some(SoundFormat::M4a) => "The sound exactly as YouTube has it",
                Some(SoundFormat::Mp3) => "320 kbps; plays on anything",
                Some(SoundFormat::Wav) => "For editing; about 10 MB a minute",
            });
            if let Some(i) = seg(ui, p, pal, r.right(), room(), cy, "set-audio", &["Off", "M4A", "MP3", "WAV"], SOUNDS.iter().position(|x| *x == sound).unwrap_or(0)) {
                s.audio_only = SOUNDS[i].is_some();
                s.sound = SOUNDS[i].unwrap_or(s.sound);
            }

            let cy = row_for(p, "Subtitles", "The video's own language, then English (YouTube)", 44.0);
            let sw = Rect::from_center_size(pos2(r.right() - 14.0, cy), vec2(28.0, 16.0));
            switch(ui, p, pal, sw, s.subtitles, "set-subs");
            if hit(ui, sw.expand(6.0), "set-subs-hit", true).clicked() {
                s.subtitles = !s.subtitles;
            }

            let cy = row_for(p, "Share finished torrents", "Sends back as much as you downloaded", 44.0);
            let sw = Rect::from_center_size(pos2(r.right() - 14.0, cy), vec2(28.0, 16.0));
            switch(ui, p, pal, sw, s.seed, "set-seed");
            if hit(ui, sw.expand(6.0), "set-seed-hit", true).clicked() {
                s.seed = !s.seed;
            }

            // In line with Cancel and Save.
            let reset = Rect::from_center_size(pos2(x0 + 64.0, r.bottom() - 16.0), vec2(128.0, 26.0));
            if pill_button(ui, p, reset, "Reset to defaults", 11.5, None, Some(pal.line), pal.ink, "set-reset", true).clicked() {
                // Only what this page shows: the layout and the networks' switches stay.
                self.draft = Settings { detailed: self.draft.detailed, skipped_networks: self.draft.skipped_networks.clone(), network_names: self.draft.network_names.clone(), network_icons: self.draft.network_icons.clone(), ..Settings::default() };
            }
        } else if let Some(n) = self.networks.get(self.settings_page - 1).cloned() {
            draw::text(p, pos2(x0, y.get() + 14.0), Align2::LEFT_CENTER, &self.network_name(&n), 17.0, Weight::Display, pal.ink);
            let about = format!("{} · {} · {} downloaded since the app opened", n.network.kind.label(), n.network.address, crate::fmt::size(n.session_bytes));
            draw::text_ex(p, pos2(x0, y.get() + 36.0), Align2::LEFT_CENTER, &about, 11.5, Weight::Medium, pal.muted, 0.0, r.right() - x0);
            y.set(y.get() + 54.0);
            p.line_segment([pos2(x0, y.get()), pos2(r.right(), y.get())], Stroke::new(1.0, pal.line));
            let on = none_left || !self.draft.skipped_networks.contains(&n.network.id);
            let cy = row_for(p, "Use this network", "Let downloads come over this network", 44.0);
            let sw = Rect::from_center_size(pos2(r.right() - 14.0, cy), vec2(28.0, 16.0));
            switch(ui, p, pal, sw, on, ("set-net", &n.network.id));
            if hit(ui, sw.expand(6.0), ("set-net-hit", &n.network.id), true).clicked() {
                let skipped = &mut self.draft.skipped_networks;
                if on {
                    let left = self.networks.iter().filter(|x| !skipped.contains(&x.network.id)).count();
                    if left > 1 {
                        skipped.push(n.network.id.clone());
                    } else if left == 0 && self.networks.len() > 1 {
                        skipped.retain(|s| *s == n.network.id || !self.networks.iter().any(|x| x.network.id == *s));
                    }
                } else {
                    skipped.retain(|s| *s != n.network.id);
                }
            }
            let cy = row_for(p, "Name", "Your own name for this network", 204.0);
            let field = Rect::from_min_max(pos2(r.right() - 190.0, cy - 15.0), pos2(r.right(), cy + 15.0));
            p.rect_stroke(field, 15.0, Stroke::new(1.0, pal.line), egui::StrokeKind::Inside);
            let name = self.draft.network_names.entry(n.network.id.clone()).or_default();
            let edit = egui::TextEdit::singleline(name)
                .vertical_align(egui::Align::Center)
                .id(egui::Id::unique(("set-net-name", &n.network.id)))
                .frame(egui::Frame::NONE)
                .hint_text(n.network.label.as_str())
                .font(draw::font(12.5, Weight::Medium))
                .text_color(pal.ink)
                .char_limit(24)
                .desired_width(f32::INFINITY);
            ui.put(Rect::from_min_max(pos2(field.left() + 14.0, cy - 10.0), pos2(field.right() - 12.0, cy + 10.0)).translate(vec2(0.0, -draw::sag(p, 12.5, Weight::Medium))), edit);
            // A data limit: for a phone plan with only so much in it. Off, or so many GB; past
            // that the network is left alone and the others carry on.
            let cap = self.draft.data_caps.get(&n.network.id).copied();
            let used = n.used_bytes;
            let note = match cap {
                // Folded there is less room: "Start again" stands after these words.
                Some(gb) if fold > 0.5 && n.over_limit => format!("{gb} GB used up"),
                Some(gb) if fold > 0.5 => format!("{} of {gb} GB used", crate::fmt::size(used)),
                Some(gb) if n.over_limit => format!("{gb} GB used up; left alone until the 1st"),
                Some(gb) => format!("{} of {gb} GB used this month", crate::fmt::size(used)),
                None => "Stop using this network after so much data".to_owned(),
            };
            let cy = row_for(p, "Data limit", &note, if cap.is_some() { 170.0 } else { 44.0 });
            // The count starts again by itself each month; this starts it again now.
            if cap.is_some() && used > 0 {
                let after = x0 + draw::measure(p, &note, 11.0, Weight::Medium, 0.0).x.min(r.right() - x0 - 170.0) + 10.0;
                if link(ui, p, pos2(after, cy + 9.0), Align2::LEFT_CENTER, "Start again", 11.0, pal.ink, pal.muted, ("cap-again", &n.network.id), true).on_hover_text("Count this network's data from zero again").clicked() {
                    self.engine.reset_data_used(Some(&n.network.id));
                    self.animate_for(0.3);
                }
            }
            let sw = Rect::from_center_size(pos2(r.right() - 14.0, cy), vec2(28.0, 16.0));
            switch(ui, p, pal, sw, cap.is_some(), ("set-cap", &n.network.id));
            if hit(ui, sw.expand(6.0), ("set-cap-hit", &n.network.id), true).clicked() {
                match cap {
                    Some(_) => self.draft.data_caps.remove(&n.network.id),
                    None => self.draft.data_caps.insert(n.network.id.clone(), 2),
                };
            }
            // The amount slides in beside the switch when the limit is on.
            let shown = crate::anim::motion(ui.ctx(), ("cap-shown", &n.network.id), cap.is_some() as u8 as f32, crate::anim::Motion::FastSpatial, self.motion()).clamp(0.0, 1.0);
            if let Some(gb) = cap.filter(|_| shown > 0.05) {
                let mut dim = p.clone();
                dim.set_opacity(shown);
                let step = stepper(ui, &dim, pal, sw.left() - 12.0 + (1.0 - shown) * 10.0, cy, "set-cap-gb", &format!("{gb} GB"));
                if step != 0 {
                    // Fine steps while small, coarser as it grows.
                    let by = if gb < 10 { 1 } else if gb < 50 { 5 } else { 10 };
                    let next = if step > 0 { gb + by } else { gb.saturating_sub(if gb <= 10 { 1 } else if gb <= 50 { 5 } else { 10 }) };
                    self.draft.data_caps.insert(n.network.id.clone(), next.clamp(1, 500));
                }
                // How much of it is gone, as a thin line under the row.
                let far = (used as f64 / (gb as f64 * 1_073_741_824.0)).min(1.0) as f32;
                draw::bar(&dim, Rect::from_min_size(pos2(x0, y.get() - 3.0), vec2(r.right() - x0, 2.0)), far, pal.track, &[if far >= 1.0 { theme::WARN } else { pal.ink.gamma_multiply(0.7) }]);
            }
            // Its icon: one of a set, worn wherever the network is shown.
            let top = y.get();
            let step = ((r.right() - x0 - 30.0) / (NET_ICONS.len() - 1) as f32).min(37.0);
            let current = self.network_icon_key(&n);
            draw::text(p, pos2(x0, top + 20.0), Align2::LEFT_CENTER, "Icon", 13.0, Weight::Medium, pal.ink);
            let chosen = NET_ICONS.iter().find(|(k, ..)| *k == current).map_or("", |(_, label, _)| *label);
            draw::text(p, pos2(r.right(), top + 20.0), Align2::RIGHT_CENTER, chosen, 11.5, Weight::Medium, pal.muted);
            // The ring glides to the icon that was picked; an icon grows a touch under the pointer.
            let quick = if self.motion() { 1.0 } else { 0.0 };
            if let Some(at) = NET_ICONS.iter().position(|(k, ..)| *k == current) {
                let slot = crate::anim::motion(ui.ctx(), ("icon-ring", &n.network.id), at as f32, crate::anim::Motion::FastSpatial, 0.18 * quick > 0.0);
                let c = pos2(x0 + 15.0 + step * slot, top + 54.0);
                p.circle_filled(c, 15.0, pal.seg);
                p.circle_stroke(c, 14.5, Stroke::new(1.0, pal.line));
            }
            for (i, (key, label, icon)) in NET_ICONS.iter().enumerate() {
                let c = pos2(x0 + 15.0 + step * i as f32, top + 54.0);
                let response = hit(ui, Rect::from_center_size(c, vec2(32.0, 32.0)), ("set-net-icon", key), true).on_hover_text(*label);
                let on = *key == current;
                let near = crate::anim::motion(ui.ctx(), ("icon-near", key), (response.hovered() && !on) as u8 as f32, crate::anim::Motion::FastEffects, 0.12 * quick > 0.0).max(0.0);
                if near > 0.01 {
                    p.circle_filled(c, 15.0, pal.seg.gamma_multiply(0.6 * near));
                }
                draw::icon(p, c, 16.0 + 2.0 * near, if on { pal.ink } else { crate::anim::mix(pal.muted, pal.ink, near) }, 1.4, *icon);
                if response.clicked() {
                    self.draft.network_icons.insert(n.network.id.clone(), key.to_string());
                }
            }
            p.line_segment([pos2(x0, top + 82.0), pos2(r.right(), top + 82.0)], Stroke::new(1.0, pal.line));
            y.set(top + 82.0);
            draw::paragraph(p, pos2(x0, y.get() + 16.0), r.right() - x0, "A speed limit for each network is in the Beta but not in the Rust edition yet.", 12.0, pal.muted);
        }

        // Nothing applies until Save.
        let save = Rect::from_min_size(pos2(r.right() - 84.0, r.bottom() - 32.0), vec2(84.0, 32.0));
        let cancel = Rect::from_min_size(pos2(save.left() - 92.0, save.top()), vec2(84.0, 32.0));
        if pill_button(ui, p, cancel, "Cancel", 13.0, None, Some(pal.line), pal.ink, "set-cancel", true).clicked() {
            self.actions.push(Action::Open(Sheet::None));
        }
        if pill_button(ui, p, save, "Save", 13.0, Some(pal.button), None, pal.button_ink, "set-save", true).clicked() {
            self.draft.detailed = self.settings.detailed;
            self.draft.tidy();
            self.settings = self.draft.clone();
            self.actions.push(Action::Open(Sheet::None));
        }
    }

    fn sheet_about(&mut self, ui: &mut egui::Ui, p: &Painter, pal: &Pal, r: Rect) {
        let mark = Rect::from_min_size(pos2(r.left(), r.top() + 2.0), vec2(26.0, 29.0));
        p.image(self.mark.id(), mark, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), pal.ink);
        draw::text(p, pos2(mark.right() + 10.0, r.top() + 9.0), Align2::LEFT_CENTER, "BandwidthGoblin", 17.0, Weight::Display, pal.ink);
        let version = format!("Version {} · Rust edition · free and open source (MIT)", env!("CARGO_PKG_VERSION"));
        draw::text(p, pos2(mark.right() + 10.0, r.top() + 28.0), Align2::LEFT_CENTER, &version, 11.5, Weight::Medium, pal.muted);

        let mut y = r.top() + 56.0;
        for line in [
            "BandwidthGoblin is not original work. It is based on Plexo by Anmol Kapil (MIT licence): the idea of one download over several networks, the design, and the download logic all come from Plexo.",
            "Reading video sites follows the methods of yt-dlp (Unlicense). This edition does that, and the joining FFmpeg does in the original app, in its own Rust code; neither program is inside.",
            "The work on top of Plexo is vibe coded with AI (Claude).",
            "Torrents run on librqbit (Apache 2.0). Sound is decoded by Symphonia (MPL 2.0) and saved as MP3 by rusty_mp3 (Apache 2.0). Built with egui, tokio, reqwest, hyper and rustls. The font is Inter (SIL Open Font License).",
            "The rules for how many connections to open follow Gopeed, aria2 and Surge, as Plexo's notes say.",
        ] {
            y += draw::paragraph(p, pos2(r.left(), y), r.width(), line, 12.5, pal.ink) + 10.0;
        }
        let mut x = r.left();
        for (label, url) in [("Plexo", "https://github.com/anmolkapil/plexo"), ("yt-dlp", "https://github.com/yt-dlp/yt-dlp"), ("FFmpeg", "https://ffmpeg.org"), ("librqbit", "https://github.com/ikatson/rqbit"), ("Symphonia", "https://github.com/pdeljanov/Symphonia")] {
            let response = link(ui, p, pos2(x, r.bottom() - 16.0), Align2::LEFT_CENTER, label, 12.0, pal.muted, pal.ink, ("about", label), true);
            if response.clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(url));
            }
            x = response.rect.right() + 16.0;
        }
        let done = Rect::from_min_size(pos2(r.right() - 84.0, r.bottom() - 32.0), vec2(84.0, 32.0));
        if pill_button(ui, p, done, "Done", 13.0, Some(pal.button), None, pal.button_ink, "about-done", true).clicked() {
            self.actions.push(Action::Open(if self.about_from_settings { Sheet::Settings } else { Sheet::None }));
        }
    }

    fn dev_hooks(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        self.dev.frames += 1;
        self.dev.cpu += frame.info().cpu_usage.unwrap_or(0.0);
        let elapsed = self.dev.started.elapsed().as_secs_f64();
        if let Some(path) = self.dev.shot.clone() {
            ctx.request_repaint();
            if !self.dev.shot_sent && elapsed >= self.dev.shot_after {
                self.dev.shot_sent = true;
                let done = self.dev.shot_done.clone();
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |shot| {
                    let [w, h] = shot.resolution();
                    if let Err(why) = image::save_buffer(&path, shot.as_raw(), w as u32, h as u32, image::ColorType::Rgba8) {
                        eprintln!("screenshot: {why}");
                    }
                    done.store(true, Ordering::SeqCst);
                })));
            }
            if self.dev.shot_done.load(Ordering::SeqCst) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        if self.dev.measure.is_some_and(|secs| elapsed >= secs) {
            self.dev.measure = None;
            println!(
                "{} frames in {:.1} s = {:.1} fps, {:.2} ms of CPU per frame",
                self.dev.frames,
                elapsed,
                self.dev.frames as f64 / elapsed,
                self.dev.cpu / self.dev.frames as f32 * 1000.0
            );
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, root: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = root.ctx().clone();
        let fps = if self.settings.performance { 30.0 } else { self.settings.fps.clamp(30, 240) as f64 };
        let budget = Duration::from_secs_f64(1.0 / fps);
        // A hard cap: frames asked for early (mouse movement, say) wait their turn.
        let since = self.last_frame.elapsed();
        if since + Duration::from_micros(700) < budget {
            std::thread::sleep(budget - since - Duration::from_micros(500));
        }
        self.last_frame = Instant::now();

        #[cfg(target_os = "macos")]
        place_traffic_lights(frame);
        // The real gap since the last frame: egui's steadier figure assumes 60 a second whenever
        // a frame was asked for later rather than at once, which would slow every animation.
        let (now, dt) = ctx.input(|i| (i.time, i.unstable_dt.min(0.05)));
        self.now = now;
        self.dt = dt;
        self.refresh(now);
        // BG_PAGE (dev): open the first download's page, for pictures.
        if now < 1.0 && self.page.is_none() && std::env::var_os("BG_PAGE").is_some() {
            self.files_open = std::env::var_os("BG_FILES").is_some();
            let nth = std::env::var("BG_PAGE").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(1).max(1);
            self.page = self.downloads.get(nth - 1).map(|d| d.id);
            if std::env::var("BG_PAGE").is_ok_and(|v| v == "torrent") {
                self.page = self.downloads.iter().find(|d| d.url.starts_with("magnet:")).map(|d| d.id);
            }
        }
        let view = (self.settings.detailed, self.situation());
        if view != self.last_view {
            // Empty <-> busy and Simple <-> Detailed swap the panel's contents: let them rise in.
            if view.0 != self.last_view.0 || (view.1 == Situation::Empty) != (self.last_view.1 == Situation::Empty) {
                self.rise_at = now;
                self.animate_for(0.5);
            }
            if view.0 != self.last_view.0 {
                self.list_at = now;
            }
            self.last_view = view;
        }
        if !self.settings.detailed {
            self.filter_open = false;
        }
        // While Settings is open the app wears what is picked there, saved or not.
        let previewing = self.sheet == Sheet::Settings || (self.sheet == Sheet::About && self.about_from_settings);
        let dark = match if previewing { &self.draft.theme } else { &self.settings.theme }.as_str() {
            "light" => false,
            "dark" => true,
            _ => ctx.system_theme() == Some(egui::Theme::Dark),
        };
        let pal = if dark { Pal::dark() } else { Pal::light() };
        if self.dark_applied != Some(dark) {
            self.dark_applied = Some(dark);
            // The layout is made for its own sizes; the window's minimum doesn't follow a zoom.
            ctx.options_mut(|o| o.zoom_with_keyboard = false);
            let mut visuals = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
            visuals.override_text_color = Some(pal.ink);
            visuals.panel_fill = pal.bg;
            visuals.selection.bg_fill = theme::WEB.gamma_multiply(0.35);
            ctx.set_visuals(visuals);
        }
        self.torrent_picked(&ctx);
        self.keys(&ctx);
        // Below the size the layout is drawn for, the whole picture shrinks with the window
        // instead of stopping it: everything keeps its place and simply gets smaller.
        let native = ctx.content_rect().size() * ctx.zoom_factor();
        // Text keeps its size in every window; the layout makes room instead.
        let fit = if std::env::var_os("BG_SHRINK").is_some() { (native.x / 720.0).min(native.y / 560.0).clamp(0.5, 1.0) } else { 1.0 };
        if (fit - ctx.zoom_factor()).abs() > 0.002 {
            ctx.set_zoom_factor(fit);
            ctx.request_repaint();
        }
        if std::mem::take(&mut self.wake_window) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }

        // The big number follows the engine's figure, refreshed twice a second so its digits can roll.
        let target = self.engine.total_speed();
        if now - self.speed_sampled >= 0.5 {
            self.speed_sampled = now;
            self.shown_speed = target;
            self.shown_dl_speed = self.current().map_or(0.0, |d| d.speed);
        }
        // One reading a second for the chart; it is drawn a little behind real time, so it
        // always has the next reading in hand and can glide toward it.
        // The Detailed chart is about the download on show; the Simple one about everything.
        let (chart_id, reading) = match self.current() {
            Some(d) if self.settings.detailed => (Some(d.id), d.speed),
            _ => (None, target),
        };
        // A different download, or a gap (the window was hidden, the Mac slept): start afresh
        // rather than draw a line across readings that don't belong together.
        if chart_id != self.chart_id || self.chart_samples.back().is_some_and(|(t, _)| now - t > 3.0) {
            if chart_id != self.chart_id {
                // The figure and the chart's height belong to the download just left.
                self.shown_dl_speed = reading;
                self.chart_scale = 0.0;
            }
            self.chart_id = chart_id;
            self.chart_samples.clear();
        }
        if self.chart_samples.back().is_none_or(|(t, _)| now - t >= 1.0) {
            self.chart_samples.push_back((now, reading as f32));
            while self.chart_samples.len() > 3 && self.chart_samples[1].0 < now - 21.0 {
                self.chart_samples.pop_front();
            }
        }
        let mut moving = false;
        self.intro_tick();

        egui::CentralPanel::default().frame(egui::Frame::new().fill(pal.bg)).show(root, |ui| {
            let full = ui.max_rect();
            let wide = full.width() >= Shape::STACK_BELOW;
            let slide = crate::anim::motion(ui.ctx(), "panel-slide", wide as u8 as f32, crate::anim::Motion::Spatial, self.motion()).clamp(0.0, 1.0);
            self.shape = Shape::of(full, slide);
            let Shape { hero, side, .. } = self.shape;
            moving |= self.hero(ui, &pal, hero, now, dt);
            self.side(ui, &pal, side);
            if self.sheet != Sheet::None {
                self.sheet_ui(ui, &pal, full);
            } else if self.motion() && now - self.sheet_closed_at < 0.14 {
                // A sheet that was just closed draws in on itself and fades: gone in a blink,
                // but not cut.
                let k = crate::anim::Motion::FastEffects.at((now - self.sheet_closed_at) as f32).min(1.0);
                let p = ui.painter();
                p.rect_filled(full, 0.0, Color32::from_black_alpha(((if pal.dark { 150.0 } else { 70.0 }) * (1.0 - k)) as u8));
                let ghost = Rect::from_center_size(full.center() + vec2(0.0, 6.0 * k), self.sheet_shell * (1.0 - 0.06 * k));
                p.rect_filled(ghost.expand(1.0), 23.0, pal.line.gamma_multiply(1.0 - k));
                p.rect_filled(ghost, 22.0, pal.sheet.gamma_multiply(1.0 - k));
                self.animate_for(0.1);
            }
            self.intro(ui, &pal, full);
        });

        self.run_actions(&ctx, now);
        if self.settings != self.saved {
            self.saved = self.settings.clone();
            self.apply_settings();
            if let Ok(json) = serde_json::to_vec_pretty(&self.settings) {
                // Written beside the real file and moved over it, so a crash never leaves half a file.
                let tmp = self.settings_path.with_extension("json.tmp");
                if std::fs::write(&tmp, json).is_ok() {
                    let _ = std::fs::rename(&tmp, &self.settings_path);
                }
            }
            moving = true;
        }
        self.dev_hooks(&ctx, frame);

        // Redraw at the chosen rate while something moves; otherwise sleep until
        // the engine has news or the cat is due a blink.
        let sit = self.situation();
        let busy = moving || sit == Situation::Downloading || now < self.anim_until || now < self.rise_until.get();
        if busy {
            ctx.request_repaint_after(budget.saturating_sub(self.last_frame.elapsed()));
        } else if sit == Situation::Empty {
            // Standby: only the glow's slow colour walk is moving. 20 steps a second is
            // plenty for a 40-second lap; Performance mode takes 6, as the released app does.
            ctx.request_repaint_after(Duration::from_secs_f64(if self.settings.performance { 1.0 / 6.0 } else { 0.05 }));
        } else {
            let idle = if self.settings.performance { 1.0 } else { self.pet.next_event(now).clamp(0.05, 1.0) };
            ctx.request_repaint_after(Duration::from_secs_f64(idle));
        }
    }
}

// ---------- Small shared controls ----------

/// The top strip of a panel moves the window when dragged, and zooms it on a double click,
/// as a title bar would. Call it before the strip's own controls, so they stay on top.
pub fn drag_strip(ui: &egui::Ui, rect: Rect, id: &str) {
    let strip = ui.interact(Rect::from_min_size(rect.min, vec2(rect.width(), BAR_Y * 2.0)), egui::Id::unique(id), Sense::click_and_drag());
    // A real drag only: holding a button in the strip still is not one.
    if strip.drag_started() && ui.input(|i| i.pointer.is_moving()) {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
    }
    // Not the tail of a double click that just closed a sheet, and not in full screen.
    let now = ui.input(|i| i.time);
    let just_closed = ui.ctx().data(|d| d.get_temp::<f64>(egui::Id::unique("overlay-closed"))).is_some_and(|t| now - t < 0.4);
    let full_screen = ui.input(|i| i.viewport().fullscreen.unwrap_or(false));
    if strip.double_clicked() && !just_closed && !full_screen {
        let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
    }
}

/// Takes the keyboard away from whatever had it (the search field, under a sheet that opens).
fn drop_focus(ctx: &egui::Context) {
    ctx.memory_mut(|m| {
        if let Some(id) = m.focused() {
            m.surrender_focus(id);
        }
    });
}

pub fn hit(ui: &egui::Ui, rect: Rect, id: impl std::hash::Hash + std::fmt::Debug, live: bool) -> egui::Response {
    let response = ui.interact(rect, egui::Id::unique(id), if live { Sense::click() } else { Sense::hover() });
    if live {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

/// A pill-shaped button. `fill` for the solid kind, `line` for the outlined kind.
#[allow(clippy::too_many_arguments)]
pub fn pill_button(ui: &egui::Ui, p: &Painter, rect: Rect, label: &str, size: f32, fill: Option<Color32>, line: Option<Color32>, ink: Color32, id: impl std::hash::Hash + std::fmt::Debug, live: bool) -> egui::Response {
    let response = hit(ui, rect, id, live);
    // It gives a little under the finger.
    // It squashes under the finger and springs back a touch past its size.
    let press = crate::anim::motion(ui.ctx(), ("pill-press", response.id), response.is_pointer_button_down_on() as u8 as f32, crate::anim::Motion::FastSpatial, true);
    let rect = rect.shrink2(vec2(1.2 * press, 2.0 * press));
    let r = rect.height() / 2.0;
    // On the dark theme's black an outline alone is lost: the outlined kind gets a faint
    // fill and a firmer edge there. The background itself stays black.
    let dark = ui.visuals().dark_mode;
    let (fill, line) = match (fill, line) {
        (None, Some(_)) if dark => (Some(Color32::from_white_alpha(if response.hovered() { 26 } else { 14 })), Some(Color32::from_white_alpha(58))),
        other => other,
    };
    let outlined = line.is_some();
    if let Some(fill) = fill {
        p.rect_filled(rect, r, if response.hovered() { fill.gamma_multiply(0.86) } else { fill });
    }
    if let Some(line) = line {
        p.rect_stroke(rect, r, Stroke::new(1.0, line), StrokeKind::Inside);
    }
    let ink = if outlined && response.hovered() { ui.visuals().text_color() } else { ink };
    draw::text(p, rect.center(), Align2::CENTER_CENTER, label, size, Weight::Medium, ink);
    response
}

/// Text that acts as a button.
#[allow(clippy::too_many_arguments)]
pub fn link(ui: &egui::Ui, p: &Painter, pos: Pos2, anchor: Align2, label: &str, size: f32, color: Color32, hover: Color32, id: impl std::hash::Hash + std::fmt::Debug, live: bool) -> egui::Response {
    let rect = anchor.anchor_size(pos, draw::measure(p, label, size, Weight::Medium, 0.0));
    let response = hit(ui, rect.expand(4.0), id, live);
    draw::text(p, pos, anchor, label, size, Weight::Medium, if response.hovered() { hover } else { color });
    response
}

pub fn switch(ui: &egui::Ui, p: &Painter, pal: &Pal, rect: Rect, on: bool, id: impl std::hash::Hash + std::fmt::Debug) {
    let knob = if pal.dark && on {
        Color32::BLACK
    } else if pal.dark {
        pal.faint
    } else {
        Color32::WHITE
    };
    draw::switch(p, ui.ctx(), egui::Id::unique(id), rect, on, pal.ink, pal.track, knob);
}

/// A segmented control, right-aligned at `right`. Returns the option clicked.
#[allow(clippy::too_many_arguments)]
pub fn seg(ui: &egui::Ui, p: &Painter, pal: &Pal, right: f32, room: f32, cy: f32, id: &str, options: &[&str], current: usize) -> Option<usize> {
    // The choices stand closer together when the row is short of room.
    let mut widths: Vec<f32> = options.iter().map(|o| draw::measure(p, o, 11.5, Weight::Medium, 0.0).x).collect();
    let air = ((room - 6.0 - widths.iter().sum::<f32>()) / widths.len() as f32).clamp(9.0, 22.0);
    widths.iter_mut().for_each(|w| *w += air);
    let total: f32 = widths.iter().sum::<f32>() + 6.0;
    let outer = Rect::from_min_size(pos2(right - total, cy - 14.0), vec2(total, 28.0));
    p.rect_filled(outer, 14.0, pal.seg);
    // The white pill glides to the chosen option.
    let before: f32 = widths.iter().take(current).sum();
    let pill_x = crate::anim::motion(ui.ctx(), (id, "pill-x"), before, crate::anim::Motion::FastSpatial, true);
    let pill_w = crate::anim::motion(ui.ctx(), (id, "pill-w"), widths[current.min(widths.len() - 1)], crate::anim::Motion::FastSpatial, true);
    let pill = Rect::from_min_size(pos2(outer.left() + 3.0 + pill_x, outer.top() + 3.0), vec2(pill_w, 22.0));
    p.rect_filled(pill, 11.0, pal.seg_on);
    if !pal.dark {
        p.rect_stroke(pill, 11.0, Stroke::new(1.0, Color32::from_black_alpha(14)), StrokeKind::Outside);
    }
    let mut x = outer.left() + 3.0;
    let mut clicked = None;
    for (i, (label, w)) in options.iter().zip(widths.iter().copied()).enumerate() {
        let cell = Rect::from_min_size(pos2(x, outer.top() + 3.0), vec2(w, 22.0));
        let response = hit(ui, cell, (id, i), true);
        let ink = if i == current || response.hovered() { pal.ink } else { pal.muted };
        draw::text(p, cell.center(), Align2::CENTER_CENTER, label, 11.5, Weight::Medium, ink);
        if response.clicked() {
            clicked = Some(i);
        }
        x += w;
    }
    clicked
}

/// The one line every header control sits on, from the window's top: the traffic lights,
/// the name, the layout switch and the list's toolbar.
pub const BAR_Y: f32 = 26.0;

/// Moves macOS's close/minimise/zoom buttons down onto the header line (they sit at 14 pt
/// by default) by making the system's title bar strip as tall as our header, the way
/// Electron's `trafficLightPosition` does. Redone each frame because resizing resets it.
#[cfg(target_os = "macos")]
#[allow(unused_unsafe)]
fn place_traffic_lights(frame: &eframe::Frame) {
    use objc2_app_kit::{NSView, NSWindowButton, NSWindowStyleMask};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = frame.window_handle() else { return };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else { return };
    // Safety: the handle is this window's live NSView, and eframe calls us on the main thread.
    unsafe {
        let view: &NSView = handle.ns_view.cast::<NSView>().as_ref();
        let Some(window) = view.window() else { return };
        // In full screen the buttons live in a window of AppKit's own: leave them to it.
        if window.styleMask().contains(NSWindowStyleMask::FullScreen) {
            return;
        }
        let Some(close) = window.standardWindowButton(NSWindowButton::CloseButton) else { return };
        let Some(strip) = close.superview().and_then(|bar| bar.superview()) else { return };
        let height = (BAR_Y * 2.0) as f64;
        let mut frame = strip.frame();
        let y = window.frame().size.height - height;
        if (frame.size.height - height).abs() > 0.5 || (frame.origin.y - y).abs() > 0.5 {
            frame.origin.y = y;
            frame.size.height = height;
            strip.setFrame(frame);
        }
        // The buttons keep their distance from the strip's bottom edge when it grows, so each
        // is put back on its centre line, a little in from the window's corner.
        for (i, which) in [NSWindowButton::CloseButton, NSWindowButton::MiniaturizeButton, NSWindowButton::ZoomButton].into_iter().enumerate() {
            let Some(button) = window.standardWindowButton(which) else { continue };
            let mut at = button.frame();
            let (x, y) = (20.0 + 20.0 * i as f64, (height - at.size.height) / 2.0);
            if (at.origin.x - x).abs() > 0.5 || (at.origin.y - y).abs() > 0.5 {
                at.origin.x = x;
                at.origin.y = y;
                button.setFrame(at);
            }
        }
    }
}

/// Ten colours for networks, set apart so neighbours never look alike: the Beta's six
/// (Teal, Steel, Amber, Rose, Violet, Lime) and four more.
pub const NET_COLORS: [Color32; 10] = [
    Color32::from_rgb(0x2f, 0x9e, 0x8f),
    Color32::from_rgb(0x4f, 0x6b, 0xc4),
    Color32::from_rgb(0xd9, 0x94, 0x2b),
    Color32::from_rgb(0xd6, 0x5a, 0x7a),
    Color32::from_rgb(0x8a, 0x63, 0xec),
    Color32::from_rgb(0x8c, 0xb3, 0x3a),
    Color32::from_rgb(0x2b, 0xa3, 0xd4),
    Color32::from_rgb(0xe0, 0x6c, 0x3c),
    Color32::from_rgb(0xc2, 0x5f, 0xc9),
    Color32::from_rgb(0x4c, 0xae, 0x62),
];

/// The colour of the network in place `i`. The first ten are the set above; past that each
/// gets a hue of its own, a golden-angle step on from the one before, so no two are close.
pub fn net_color(i: usize) -> Color32 {
    if let Some(color) = NET_COLORS.get(i) {
        return *color;
    }
    let hue = ((i - NET_COLORS.len()) as f32 * 0.618_034 + 0.08).fract();
    egui::ecolor::Hsva::new(hue, 0.58, 0.78, 1.0).into()
}

/// "− value +", right-aligned at `right`. Returns -1, 0 or +1.
pub fn stepper(ui: &egui::Ui, p: &Painter, pal: &Pal, right: f32, cy: f32, id: &str, value: &str) -> i32 {
    let w = draw::measure(p, value, 12.0, Weight::Medium, 0.0).x.max(18.0) + 68.0;
    let outer = Rect::from_min_size(pos2(right - w, cy - 14.0), vec2(w, 28.0));
    p.rect_filled(outer, 14.0, pal.seg);
    draw::text(p, outer.center(), Align2::CENTER_CENTER, value, 12.0, Weight::Medium, pal.ink);
    let mut delta = 0;
    for (sign, x, label) in [(-1, outer.left() + 15.0, "−"), (1, outer.right() - 15.0, "+")] {
        let cell = Rect::from_center_size(pos2(x, cy), vec2(24.0, 24.0));
        let response = hit(ui, cell, (id, sign), true);
        if response.hovered() {
            p.circle_filled(cell.center(), 11.0, pal.seg_on);
        }
        draw::text(p, cell.center(), Align2::CENTER_CENTER, label, 14.0, Weight::Medium, pal.ink);
        if response.clicked() {
            delta = sign;
        }
    }
    delta
}

/// A round outlined button with an icon.
#[allow(clippy::too_many_arguments)]
pub fn round_button(ui: &egui::Ui, p: &Painter, center: Pos2, radius: f32, fill: Color32, line: Color32, ink: Color32, which: Icon, icon_size: f32, id: impl std::hash::Hash + std::fmt::Debug, live: bool) -> egui::Response {
    let response = hit(ui, Rect::from_center_size(center, vec2(radius * 2.0, radius * 2.0)), id, live);
    p.circle_filled(center, radius, if response.hovered() { line.gamma_multiply(0.6) } else { fill });
    p.circle_stroke(center, radius - 0.5, Stroke::new(1.0, line));
    draw::icon(p, center, icon_size, ink, 1.5, which);
    response
}

/// Shows a file in Finder / Explorer / the file manager.
fn reveal(path: &Path) {
    use std::process::Command;
    // An unfinished download is still its part file; failing both, the folder itself.
    let mut part = path.as_os_str().to_owned();
    part.push(".bgpart");
    let part = PathBuf::from(part);
    let target = if path.exists() {
        path.to_path_buf()
    } else if part.exists() {
        part
    } else {
        // Not named yet, or its folder has gone: the nearest folder that is still there.
        match path.ancestors().skip(1).find(|a| !a.as_os_str().is_empty() && a.exists()) {
            Some(folder) => folder.to_path_buf(),
            None => return,
        }
    };
    #[cfg(target_os = "macos")]
    let result = if target.is_dir() { Command::new("open").arg(&target).spawn() } else { Command::new("open").arg("-R").arg(&target).spawn() };
    #[cfg(windows)]
    let result = {
        use std::os::windows::process::CommandExt;
        // Explorer wants the quotes around the path only, not around the whole argument.
        Command::new("explorer").raw_arg(format!("/select,\"{}\"", target.display())).spawn()
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let result = Command::new("xdg-open").arg(if target.is_dir() { target.as_path() } else { target.parent().unwrap_or(&target) }).spawn();
    match result {
        // Waited for, so it doesn't linger as a dead process.
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(why) => eprintln!("could not show {}: {why}", target.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(json: &str) -> Settings {
        let mut s: Settings = serde_json::from_str(json).unwrap();
        s.tidy();
        s
    }

    #[test]
    fn the_sound_choice_is_kept() {
        for sound in [SoundFormat::M4a, SoundFormat::Mp3, SoundFormat::Wav] {
            let saved = serde_json::to_string(&Settings { audio_only: true, sound, ..Settings::default() }).unwrap();
            let back = read(&saved);
            assert!(back.audio_only && back.sound == sound);
        }
    }

    #[test]
    fn an_mp3_choice_from_before_wav_carries_over() {
        let old = read(r#"{"audio_only":true,"audio_mp3":true}"#);
        assert!(old.sound == SoundFormat::Mp3 && !old.audio_mp3);
        assert!(read("{}").sound == SoundFormat::M4a);
    }
}

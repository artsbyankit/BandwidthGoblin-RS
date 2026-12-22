//! The download engine: a queue of downloads, each fetched in ranged blocks over every selected
//! network at once, with pause, resume and saved progress.
//!
//! The behaviour follows Plexo's `downloadManager.ts` and `httpTransfer.ts` (MIT, Anmol Kapil);
//! the rules it runs on are in `plan.rs`, `scheduler.rs`, `concurrency.rs` and `progress.rs`.
//!
//! The engine owns its own Tokio runtime, so a UI (desktop now, Android later) only calls plain
//! functions and reads snapshots; it never has to be async itself.

use crate::concurrency::{Action, ConcurrencyController, NetworkSnapshot};
use crate::limit::SpeedLimit;
use crate::net::{client_for, list_networks, Network};
use crate::plan::{plan_blocks, plan_cut_blocks, plan_download, starting_streams, Block, BlockStatus, MAX_STREAMS_PER_NETWORK, START_STREAMS_PER_NETWORK};
use crate::probe::{describe, probe, ProbeError};
use crate::progress::{advance_block, restore_blocks, restore_cut_blocks, retract_block, save_blocks, SavedBlocks};
use crate::scheduler::{pick_work, AttemptView, Requester, SchedulerPolicy, SchedulerState, StreamView, WorkKind};
use reqwest::header::{ACCEPT_ENCODING, CONTENT_RANGE, RANGE};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

pub type DownloadId = u64;

/// The part file's suffix while a download is unfinished.
pub const PART_SUFFIX: &str = ".bgpart";

const TICK: Duration = Duration::from_millis(250);
/// A connection that sends nothing for this long is given up on.
const SILENT_AFTER: Duration = Duration::from_secs(20);
/// A download that gains nothing for this long, while its requests fail, is reported as failed.
/// Long enough to wait out a busy server or a network that dropped for a moment.
const GIVE_UP_AFTER: Duration = Duration::from_secs(120);
const RETRY_BASE: Duration = Duration::from_millis(500);
const RETRY_MAX: Duration = Duration::from_secs(15);
/// The longest a server's Retry-After is honoured for.
const RETRY_AFTER_MAX: Duration = Duration::from_secs(120);
/// How long nothing starts after the engine opens: the app sets its data limits and choices
/// right after, and downloads left from last time must not run without them.
const SETTLE: Duration = Duration::from_millis(500);
/// No file is this big (16 TiB): a server that says so would have the memory filled with blocks.
const MOST_BYTES: u64 = 1 << 44;
/// The biggest .torrent file that is read.
const MOST_TORRENT_FILE: usize = 64 * 1024 * 1024;
/// Speed samples kept for the chart: one per tick.
const HISTORY_LEN: usize = 240;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    /// Waiting for a free slot.
    Queued,
    /// Asking the server what the file is.
    Starting,
    Downloading,
    Paused,
    Completed,
    Failed(String),
}

impl Status {
    pub fn is_active(&self) -> bool {
        matches!(self, Status::Starting | Status::Downloading)
    }
}

#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// Where the engine keeps its own state (the download list and saved progress).
    pub data_dir: PathBuf,
    /// Where downloads are saved unless one says otherwise.
    pub download_dir: PathBuf,
    /// The networks to use instead of asking the OS. For tests.
    pub networks: Option<Vec<Network>>,
}

/// What a UI shows for one download.
#[derive(Debug, Clone)]
pub struct DownloadView {
    pub id: DownloadId,
    pub url: String,
    pub file_name: String,
    /// Where the finished file is (or will be).
    pub path: PathBuf,
    pub status: Status,
    pub total_bytes: Option<u64>,
    pub downloaded_bytes: u64,
    pub speed: f64,
    pub eta_secs: Option<f64>,
    /// How far each block is, 0 to 1, in file order.
    pub blocks: Vec<f32>,
    pub streams: usize,
    /// Bytes each network delivered.
    pub by_network: Vec<(String, u64)>,
    pub added_at: u64,
    /// A torrent's files, once they are known; empty for everything else.
    pub files: Vec<FileView>,
    /// A running torrent's connected peers; `None` for everything else.
    pub peers: Option<u32>,
    /// What a torrent has sent to other people, in all; 0 for everything else.
    pub uploaded_bytes: u64,
    /// A finished torrent that is still being shared (see [`Engine::set_seeding`]).
    pub seeding: bool,
}

/// One file of a torrent.
#[derive(Debug, Clone, PartialEq)]
pub struct FileView {
    /// Its place inside the torrent ("Season 1/Episode 2.mkv").
    pub name: String,
    pub size: u64,
    pub downloaded: u64,
    /// Whether it is to be downloaded.
    pub chosen: bool,
}

#[derive(Debug, Clone)]
pub struct NetworkView {
    pub network: Network,
    /// Downloads use it.
    pub selected: bool,
    pub speed: f64,
    /// Bytes it delivered since the engine started.
    pub session_bytes: u64,
    /// Bytes it has brought in the current counting period (see [`DataPeriod`]), across launches.
    pub used_bytes: u64,
    /// It has reached its data limit and is left alone until the count starts again.
    pub over_limit: bool,
}

/// When a network's data count starts again from zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DataPeriod {
    /// At midnight, by this computer's clock.
    Day,
    /// On the first of each month, at midnight by this computer's clock.
    #[default]
    Month,
    /// Only when asked to ([`Engine::reset_data_used`]).
    Never,
}

/// How far this computer's clock is ahead of UTC, in seconds (0 where it can't be asked).
fn local_offset() -> i64 {
    #[cfg(unix)]
    {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) as libc::time_t;
        let mut parts: libc::tm = unsafe { std::mem::zeroed() };
        // SAFETY: both pointers are to live values of the right types; localtime_r writes only `parts`.
        if !unsafe { libc::localtime_r(&now, &mut parts) }.is_null() {
            return parts.tm_gmtoff as i64;
        }
    }
    #[cfg(windows)]
    return crate::win::local_offset();
    #[cfg(not(windows))]
    0
}

/// Which period it is now: a number that changes when a new day or month begins.
fn period_key(period: DataPeriod) -> u64 {
    let days = (SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64) + local_offset()).max(0) as u64 / 86_400;
    match period {
        DataPeriod::Day => days,
        DataPeriod::Month => {
            // Days since 1970 to a year and month (the civil-calendar arithmetic of H. Hinnant).
            let z = days as i64 + 719_468;
            let era = z.div_euclid(146_097);
            let doe = z.rem_euclid(146_097);
            let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
            let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
            let mp = (5 * doy + 2) / 153;
            let month = if mp < 10 { mp + 3 } else { mp - 9 };
            let year = yoe + era * 400 + (month <= 2) as i64;
            (year * 12 + month) as u64
        }
        DataPeriod::Never => 1,
    }
}

/// A video site's page that doesn't name one plain video file.
const NO_VIDEO_NAMED: &str = "This site plays its videos in a way the app can't save yet";
const PAGE_INSTEAD: &str = "The site sent a web page instead of the file. The link may have run out, or the site is busy: try again later";
const ALL_AT_LIMIT: &str = "Every network in use has reached its data limit. Raise a limit in Settings, or wait until the count starts again";

struct StreamRt {
    id: u64,
    network_id: String,
    idle: bool,
    speed: f64,
    /// How fast it fetched its last finished block.
    last_block_speed: Option<f64>,
    answered: bool,
    refused: bool,
    tick_bytes: u64,
    retiring: bool,
}

/// What only exists while a download runs.
struct Rt {
    streams: Vec<StreamRt>,
    attempts: HashMap<usize, Vec<AttemptView>>,
    avoid: HashMap<usize, String>,
    hedges_used: HashMap<usize, u32>,
    next_stream_id: u64,
    last_gain: Instant,
    last_error: Option<String>,
    fatal: Option<String>,
    /// By network id: until when the server asked (Retry-After) not to be sent new requests.
    hold_until: HashMap<String, Instant>,
}

struct Dl {
    id: DownloadId,
    url: String,
    final_url: String,
    file_name: String,
    path: PathBuf,
    status: Status,
    total: Option<u64>,
    splittable: bool,
    validator: Option<String>,
    block_size: u64,
    blocks: Vec<Block>,
    added_at: u64,
    /// A torrent's files (name, size, bytes had), and which to fetch (`None`: all).
    files: Vec<(String, u64, u64)>,
    /// The file or folder a torrent was given, which was not there before it: nothing but the
    /// torrent put anything there unless the user did since.
    place: Option<PathBuf>,
    peers: Option<u32>,
    chosen: Option<Vec<usize>>,
    uploaded: u64,
    seeding: bool,

    /// While it runs: the progress that is known to be on the disk (the file was flushed after
    /// it was noted). This, not the live progress, is what gets saved, so a power cut can't
    /// leave the list claiming bytes the disk never got.
    safe_blocks: Option<Vec<Block>>,
    running: bool,
    /// Taken off the list: `Some(true)` also deletes its files.
    removed: Option<bool>,
    cancel: Option<CancellationToken>,
    speed: f64,
    tick_gained: u64,
    rt: Option<Rt>,
}

impl Dl {
    fn downloaded(&self) -> u64 {
        self.blocks.iter().map(|b| b.downloaded).sum()
    }
    fn part_path(&self) -> PathBuf {
        part_path(&self.path)
    }
}

fn part_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(PART_SUFFIX);
    PathBuf::from(name)
}

#[derive(Serialize, Deserialize)]
struct SavedDownload {
    id: DownloadId,
    url: String,
    final_url: String,
    file_name: String,
    path: PathBuf,
    status: Status,
    total: Option<u64>,
    splittable: bool,
    validator: Option<String>,
    block_size: u64,
    block_count: u64,
    blocks: SavedBlocks,
    /// Where the blocks start, when they aren't all of one size (a video in pieces).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    cuts: Vec<u64>,
    added_at: u64,
    /// A torrent's chosen files; absent means all.
    #[serde(default)]
    chosen: Option<Vec<usize>>,
    /// What a torrent has sent to other people.
    #[serde(default)]
    uploaded: u64,
    /// A torrent's files, so that deleting it later deletes those and nothing else.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    files: Vec<(String, u64, u64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    place: Option<PathBuf>,
}

#[derive(Serialize, Deserialize, Default)]
struct SavedState {
    next_id: DownloadId,
    /// `None`: every network.
    selected_networks: Option<Vec<String>>,
    speed_limit: Option<u64>,
    max_active: Option<usize>,
    downloads: Vec<SavedDownload>,
    /// Bytes each network has brought in the counting period `data_key`.
    #[serde(default)]
    data_used: HashMap<String, u64>,
    #[serde(default)]
    data_key: u64,
    #[serde(default)]
    data_period: DataPeriod,
}

type DlHandle = Arc<Mutex<Dl>>;

struct NetRt {
    id: String,
    client: reqwest::Client,
    counter: Arc<AtomicU64>,
    sent: Arc<AtomicU64>,
    /// Set while the network is at its data limit.
    over: Arc<AtomicBool>,
}

struct State {
    downloads: Vec<DlHandle>,
    next_id: DownloadId,
    networks: Vec<Network>,
    selected_networks: Option<Vec<String>>,
    max_active: usize,
    counters: HashMap<String, Arc<AtomicU64>>,
    /// By network id: bytes that count towards its data limit but aren't downloads (what
    /// torrents send, and tracker traffic).
    sent: HashMap<String, Arc<AtomicU64>>,
    /// Data limits in bytes by network id; a network without one is never held back.
    data_caps: HashMap<String, u64>,
    /// What each network had used when the app opened, and how much of this launch's count
    /// (`counters`) doesn't belong to the period (it was counted before the count started again).
    data_base: HashMap<String, u64>,
    data_offset: HashMap<String, u64>,
    data_period: DataPeriod,
    data_key: u64,
    /// By network id: set while it is at its limit. Running downloads watch these.
    over: HashMap<String, Arc<AtomicBool>>,
    net_speeds: HashMap<String, f64>,
    clients: HashMap<String, reqwest::Client>,
    history: VecDeque<f32>,
    dirty: bool,
}

struct Inner {
    config: EngineConfig,
    opened: Instant,
    /// Where new downloads are saved; starts as the configured folder and can be changed.
    download_dir: Mutex<PathBuf>,
    state: Mutex<State>,
    limit: Arc<SpeedLimit>,
    video_prefs: Mutex<crate::youtube::VideoPrefs>,
    /// The torrent engines in use, by network device and folder.
    torrents: tokio::sync::Mutex<HashMap<String, (Arc<librqbit::Session>, Arc<crate::relay::Relay>)>>,
    dht_nodes: Arc<crate::trackers::DhtNodes>,
    /// Whether finished torrents are shared for a while.
    seeding: AtomicBool,
    waker: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    shutdown: CancellationToken,
    handle: tokio::runtime::Handle,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub struct Engine {
    inner: Arc<Inner>,
    runtime: Option<tokio::runtime::Runtime>,
}

impl Engine {
    pub fn new(config: EngineConfig) -> std::io::Result<Self> {
        std::fs::create_dir_all(&config.data_dir)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            // One worker per processor core, within reason: checking torrent pieces and joining
            // videos use them; plain downloading mostly waits on the network.
            .worker_threads(std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(2, 8))
            .thread_name("bg-engine")
            .enable_all()
            .build()?;

        let state_path = config.data_dir.join("engine.json");
        let saved: SavedState = match std::fs::read(&state_path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|_| {
                // Unreadable (cut short by a crash, or from another version): keep it beside the
                // new one instead of writing an empty list over it.
                let _ = std::fs::rename(&state_path, config.data_dir.join("engine.json.bad"));
                SavedState::default()
            }),
            Err(_) => SavedState::default(),
        };
        let limit = Arc::new(SpeedLimit::default());
        limit.set(saved.speed_limit);
        let downloads = saved.downloads.into_iter().filter_map(restore_download).collect();
        let networks = config.networks.clone().unwrap_or_else(list_networks);

        let inner = Arc::new(Inner {
            state: Mutex::new(State {
                downloads,
                next_id: saved.next_id.max(1),
                networks,
                selected_networks: saved.selected_networks,
                max_active: saved.max_active.unwrap_or(3).max(1),
                counters: HashMap::new(),
                sent: HashMap::new(),
                data_caps: HashMap::new(),
                data_base: saved.data_used,
                data_offset: HashMap::new(),
                data_period: saved.data_period,
                data_key: if saved.data_key == 0 { period_key(saved.data_period) } else { saved.data_key },
                over: HashMap::new(),
                net_speeds: HashMap::new(),
                clients: HashMap::new(),
                history: VecDeque::from(vec![0.0; HISTORY_LEN]),
                dirty: false,
            }),
            download_dir: Mutex::new(config.download_dir.clone()),
            video_prefs: Mutex::new(Default::default()),
            torrents: Default::default(),
            dht_nodes: Default::default(),
            seeding: AtomicBool::new(false),
            opened: Instant::now(),
            config,
            limit,
            waker: Mutex::new(None),
            shutdown: CancellationToken::new(),
            handle: runtime.handle().clone(),
        });
        runtime.spawn(engine_ticker(inner.clone()));
        Ok(Self { inner, runtime: Some(runtime) })
    }

    /// Called (from an engine thread) whenever there is something new to show.
    pub fn set_waker(&self, waker: impl Fn() + Send + Sync + 'static) {
        *lock(&self.inner.waker) = Some(Box::new(waker));
    }

    /// Lets the browser extension send links here, for as long as the engine lives.
    pub fn open_to_browser(&self) {
        let inner = Arc::downgrade(&self.inner);
        let shutdown = self.inner.shutdown.clone();
        self.inner.handle.spawn(async move {
            let Some((listener, port)) = crate::bridge::listen().await else { return };
            let take = Arc::new(move |files: Vec<crate::bridge::Sent>| inner.upgrade().map_or(0, |inner| take_sent(&inner, files)));
            tokio::select! {
                _ = shutdown.cancelled() => {}
                _ = crate::bridge::serve(listener, port, take) => {}
            }
        });
    }

    /// Queues a link. It starts as soon as a slot is free.
    pub fn add(&self, url: &str) -> Result<DownloadId, String> {
        let url = url.trim();
        let parsed = url::Url::parse(url).map_err(|_| "That doesn't look like a link".to_string())?;
        if torrent_link(url) {
            if !matches!(parsed.scheme(), "magnet" | "http" | "https" | "file") {
                return Err("That torrent link isn't one this app can open".to_string());
            }
            // A magnet link often carries the torrent's name (dn=); otherwise it is learned later.
            let name = parsed.query_pairs().find(|(k, _)| k == "dn").map(|(_, v)| v.into_owned()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Torrent".to_string());
            let id = push_download(&self.inner, url, name);
            pump(&self.inner);
            return Ok(id);
        }
        // A video page is a web page, not a file: saving it would only save the page.
        let video = crate::youtube::video_id(url).is_some();
        let social = crate::social::site(url);
        if !video && social.is_none() && crate::youtube::other_video_site(url) && parsed.host_str().is_some_and(|h| h.contains("youtu")) {
            return Err("Only single YouTube videos are supported so far, not playlists or channels".to_string());
        }
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err("Only http and https links are supported so far".to_string());
        }
        let waiting = if video {
            "YouTube video".to_string()
        } else if let Some(site) = social {
            format!("{} post", site.name())
        } else {
            parsed.host_str().unwrap_or("download").to_string()
        };
        let id = push_download(&self.inner, url, waiting);
        pump(&self.inner);
        Ok(id)
    }

    fn find(&self, id: DownloadId) -> Option<DlHandle> {
        lock(&self.inner.state).downloads.iter().find(|dl| lock(dl).id == id).cloned()
    }

    /// Stops a download where it is; what it has is kept for `resume`.
    pub fn pause(&self, id: DownloadId) {
        if let Some(handle) = self.find(id) {
            let mut dl = lock(&handle);
            if matches!(dl.status, Status::Queued | Status::Starting | Status::Downloading) {
                dl.status = Status::Paused;
                dl.speed = 0.0;
                if let Some(cancel) = dl.cancel.take() {
                    cancel.cancel();
                }
            } else if dl.seeding {
                // Finished already: only the sharing stops.
                if let Some(cancel) = dl.cancel.take() {
                    cancel.cancel();
                }
            }
        }
        self.mark_dirty();
    }

    /// Puts a paused or failed download back in the queue.
    pub fn resume(&self, id: DownloadId) {
        if let Some(handle) = self.find(id) {
            let mut dl = lock(&handle);
            if matches!(dl.status, Status::Paused | Status::Failed(_)) {
                dl.status = Status::Queued;
            }
        }
        self.mark_dirty();
        pump(&self.inner);
    }

    pub fn pause_all(&self) {
        for view in self.downloads() {
            self.pause(view.id);
        }
    }

    pub fn resume_all(&self) {
        for view in self.downloads() {
            self.resume(view.id);
        }
    }

    /// Takes a download off the list, stopping it first. `delete_files` also deletes what it
    /// downloaded: always the unfinished part, and the finished file too.
    pub fn remove(&self, id: DownloadId, delete_files: bool) {
        let Some(handle) = self.find(id) else { return };
        lock(&self.inner.state).downloads.retain(|dl| !Arc::ptr_eq(dl, &handle));
        let mut dl = lock(&handle);
        // The finished file goes only if it was finished when the user asked: a cancel that
        // lands while the last bytes are being put in place must not delete the whole file.
        dl.removed = Some(delete_files && dl.status == Status::Completed);
        if let Some(cancel) = dl.cancel.take() {
            cancel.cancel();
        }
        // A running download cleans up after its streams have stopped writing. Its part file
        // goes now all the same, where the system lets an open file go (not on Windows): if
        // the app is closed in the next moment, nothing is left that no entry knows about.
        if !dl.running {
            clean_up_removed(&dl);
        } else if !dl.path.as_os_str().is_empty() && !torrent_link(&dl.url) {
            let _ = std::fs::remove_file(dl.part_path());
        }
        drop(dl);
        self.mark_dirty();
        pump(&self.inner);
    }

    fn mark_dirty(&self) {
        lock(&self.inner.state).dirty = true;
    }

    pub fn downloads(&self) -> Vec<DownloadView> {
        let handles = lock(&self.inner.state).downloads.clone();
        handles.iter().map(|handle| view_of(&lock(handle))).collect()
    }

    pub fn download(&self, id: DownloadId) -> Option<DownloadView> {
        self.find(id).map(|handle| view_of(&lock(&handle)))
    }

    pub fn networks(&self) -> Vec<NetworkView> {
        let state = lock(&self.inner.state);
        state
            .networks
            .iter()
            .map(|network| NetworkView {
                selected: state.selected_networks.as_ref().is_none_or(|ids| ids.contains(&network.id)),
                speed: state.net_speeds.get(&network.id).copied().unwrap_or(0.0),
                session_bytes: state.counters.get(&network.id).map_or(0, |c| c.load(Ordering::Relaxed)),
                used_bytes: data_used(&state, &network.id),
                over_limit: state.over.get(&network.id).is_some_and(|o| o.load(Ordering::Relaxed)),
                network: network.clone(),
            })
            .collect()
    }

    /// A data limit in bytes for each network named; the others have none. A network at its
    /// limit is left alone (running downloads carry on over the others) until the count
    /// starts again. With every network at its limit, downloads stop with a message.
    pub fn set_data_caps(&self, caps: HashMap<String, u64>) {
        let mut state = lock(&self.inner.state);
        state.data_caps = caps;
        refresh_limits(&mut state);
        drop(state);
        wake(&self.inner);
    }

    /// When the count starts again by itself (each month unless told otherwise).
    pub fn set_data_period(&self, period: DataPeriod) {
        let mut state = lock(&self.inner.state);
        if state.data_period != period {
            state.data_period = period;
            // The count so far is kept; only the next start moves.
            state.data_key = period_key(period);
            state.dirty = true;
        }
    }

    /// Starts one network's data count (or every network's, with `None`) again from zero.
    pub fn reset_data_used(&self, id: Option<&str>) {
        let mut state = lock(&self.inner.state);
        reset_used(&mut state, id);
        refresh_limits(&mut state);
        drop(state);
        wake(&self.inner);
    }

    /// Which networks new downloads use. `None`: all of them.
    pub fn set_selected_networks(&self, ids: Option<Vec<String>>) {
        let mut state = lock(&self.inner.state);
        state.selected_networks = ids;
        state.dirty = true;
    }

    /// Bytes per second across every download; `None` is unlimited.
    pub fn set_speed_limit(&self, bytes_per_sec: Option<u64>) {
        self.inner.limit.set(bytes_per_sec);
        self.mark_dirty();
    }

    pub fn speed_limit(&self) -> Option<u64> {
        self.inner.limit.get()
    }

    /// How many downloads run at once; the rest wait in the queue.
    pub fn set_max_active(&self, count: usize) {
        let mut state = lock(&self.inner.state);
        state.max_active = count.max(1);
        state.dirty = true;
        drop(state);
        pump(&self.inner);
    }

    pub fn max_active(&self) -> usize {
        lock(&self.inner.state).max_active
    }

    /// Total speed over the last minute, oldest first, four samples a second.
    pub fn speed_history(&self) -> Vec<f32> {
        lock(&self.inner.state).history.iter().copied().collect()
    }

    pub fn total_speed(&self) -> f64 {
        lock(&self.inner.state).history.back().copied().unwrap_or(0.0) as f64
    }

    /// What to take of a video: applies to videos started (or resumed) from now on.
    /// Chooses which of a torrent's files to download, by their place in `DownloadView::files`.
    /// `None` is all of them. Takes effect at once on a running torrent; files already had stay.
    pub fn set_torrent_files(&self, id: DownloadId, chosen: Option<Vec<usize>>) {
        if let Some(handle) = self.find(id) {
            lock(&handle).chosen = chosen;
            self.mark_dirty();
        }
    }

    /// Whether finished torrents go on being shared until as much was sent as was downloaded.
    /// Off unless turned on here; turning it off stops the sharing going on now. Pausing a
    /// torrent that is being shared stops it too.
    pub fn set_seeding(&self, on: bool) {
        self.inner.seeding.store(on, Ordering::Relaxed);
    }

    pub fn seeding(&self) -> bool {
        self.inner.seeding.load(Ordering::Relaxed)
    }

    pub fn set_video_prefs(&self, prefs: crate::youtube::VideoPrefs) {
        *lock(&self.inner.video_prefs) = prefs;
    }

    pub fn download_dir(&self) -> PathBuf {
        lock(&self.inner.download_dir).clone()
    }

    /// Changes where new downloads are saved. Downloads already on the list keep their place.
    pub fn set_download_dir(&self, dir: PathBuf) {
        *lock(&self.inner.download_dir) = dir;
    }

    /// Writes the download list and progress to disk now.
    pub fn save(&self) {
        save_state(&self.inner);
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // Stop every stream, then write down where each download got to.
        self.inner.shutdown.cancel();
        let handles = lock(&self.inner.state).downloads.clone();
        for handle in &handles {
            if let Some(cancel) = lock(handle).cancel.take() {
                cancel.cancel();
            }
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && handles.iter().any(|handle| lock(handle).running) {
            std::thread::sleep(Duration::from_millis(10));
        }
        save_state(&self.inner);
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_secs(1));
        }
    }
}

/// Puts a new download on the list, waiting its turn.
/// Queues what the browser extension sent; says how many are on the list for it.
fn take_sent(inner: &Arc<Inner>, files: Vec<crate::bridge::Sent>) -> usize {
    let count = files.len();
    for file in files {
        let link = match &file.name {
            Some(name) => format!("{}#bg-name={}", file.url, percent_encoding::utf8_percent_encode(name, percent_encoding::NON_ALPHANUMERIC)),
            None => file.url.clone(),
        };
        // A second click while it is still coming doesn't fetch it twice.
        let there = lock(&inner.state).downloads.iter().any(|dl| {
            let mut dl = lock(dl);
            let there = dl.url == link && dl.status != Status::Completed;
            // One that failed is tried again, as the click asked.
            if there && matches!(dl.status, Status::Failed(_)) {
                dl.status = Status::Queued;
            }
            there
        });
        if !there {
            let shown = file.name.unwrap_or_else(|| url::Url::parse(&file.url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_else(|| "download".to_string()));
            push_download(inner, &link, shown);
        }
    }
    pump(inner);
    wake(inner);
    count
}

fn push_download(inner: &Inner, url: &str, file_name: String) -> DownloadId {
    let mut state = lock(&inner.state);
    let id = state.next_id;
    state.next_id += 1;
    state.downloads.push(Arc::new(Mutex::new(Dl {
        id,
        url: url.to_string(),
        final_url: url.to_string(),
        file_name,
        path: PathBuf::new(),
        status: Status::Queued,
        total: None,
        splittable: false,
        validator: None,
        block_size: 0,
        blocks: Vec::new(),
        added_at: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
        files: Vec::new(),
        place: None,
        peers: None,
        chosen: None,
        uploaded: 0,
        seeding: false,
        safe_blocks: None,
        running: false,
        removed: None,
        cancel: None,
        speed: 0.0,
        tick_gained: 0,
        rt: None,
    })));
    state.dirty = true;
    id
}

/// Puts the further files of the post that `first` downloads on the list, unless an earlier
/// start of it did already. Their addresses are new each time, so they are known by name.
fn add_rest(inner: &Inner, first: DownloadId, files: impl IntoIterator<Item = crate::social::Media>) {
    for file in files {
        let name = format!("{}.{}", file.name, file.ext);
        let mark = format!("#bg-name={}", percent_encoding::utf8_percent_encode(&name, percent_encoding::NON_ALPHANUMERIC));
        let there = lock(&inner.state).downloads.iter().any(|dl| {
            let dl = lock(dl);
            dl.id > first && dl.url.ends_with(&mark)
        });
        if !there {
            push_download(inner, &format!("{}{mark}", file.url), crate::probe::sanitize_file_name(&name));
        }
    }
}

/// A name carried on a file's own link (after "#bg-name="), for the further files of a post:
/// the link without it, and the name.
fn named_link(url: &str) -> Option<(String, String)> {
    let (link, name) = url.split_once("#bg-name=")?;
    Some((link.to_string(), percent_encoding::percent_decode_str(name).decode_utf8_lossy().into_owned()))
}

/// `stem` with the extension the server's own name has, or `ext` if that has none worth keeping.
fn named(stem: &str, served: &str, ext: &str) -> String {
    let known = ["mp4", "mov", "webm", "m4v", "jpg", "jpeg", "png", "gif", "webp", "heic"];
    let served = served.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).filter(|e| known.contains(&e.as_str()));
    crate::probe::sanitize_file_name(&format!("{stem}.{}", served.as_deref().unwrap_or(ext)))
}

fn view_of(dl: &Dl) -> DownloadView {
    let downloaded = dl.downloaded();
    let mut by_network: HashMap<&str, u64> = HashMap::new();
    for block in &dl.blocks {
        for (network, bytes) in &block.by_network {
            *by_network.entry(network).or_default() += bytes;
        }
    }
    let mut by_network: Vec<(String, u64)> = by_network.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    by_network.sort();
    DownloadView {
        id: dl.id,
        url: dl.url.clone(),
        file_name: dl.file_name.clone(),
        path: dl.path.clone(),
        status: dl.status.clone(),
        total_bytes: dl.total,
        downloaded_bytes: downloaded,
        speed: dl.speed,
        eta_secs: match dl.total {
            Some(total) if dl.speed > 1.0 && dl.status == Status::Downloading => {
                Some(total.saturating_sub(downloaded) as f64 / dl.speed)
            }
            _ => None,
        },
        blocks: dl
            .blocks
            .iter()
            .map(|b| match (b.status, b.len()) {
                (BlockStatus::Completed, _) => 1.0,
                (_, Some(len)) if len > 0 => b.downloaded as f32 / len as f32,
                _ => 0.0,
            })
            .collect(),
        streams: dl.rt.as_ref().map_or(0, |rt| rt.streams.iter().filter(|s| !s.idle).count()),
        by_network,
        added_at: dl.added_at,
        peers: dl.peers.filter(|_| dl.running),
        uploaded_bytes: dl.uploaded,
        seeding: dl.seeding,
        files: dl
            .files
            .iter()
            .enumerate()
            .map(|(i, (name, size, downloaded))| FileView { name: name.clone(), size: *size, downloaded: *downloaded, chosen: dl.chosen.as_ref().is_none_or(|c| c.contains(&i)) })
            .collect(),
    }
}

fn restore_download(saved: SavedDownload) -> Option<DlHandle> {
    let torrent = torrent_link(&saved.url);
    let blocks = if saved.block_count == 0 {
        Vec::new()
    } else if torrent {
        // A torrent's progress is read back from its files when it starts again.
        restore_blocks(saved.total.unwrap_or(0), saved.block_size, saved.block_count, &saved.blocks).unwrap_or_default()
    } else if !saved.cuts.is_empty() {
        restore_cut_blocks(saved.total.unwrap_or(0), &saved.cuts, &saved.blocks)?
    } else {
        restore_blocks(saved.total.unwrap_or(0), saved.block_size, saved.block_count, &saved.blocks)?
    };
    // What was running when the app closed carries on, unless its file had already been
    // moved into place (the app stopped before it could note that down).
    let status = if saved.status.is_active() {
        // (A torrent's files are full-sized from the start, so their size proves nothing.)
        let whole = !torrent && saved.total.is_some_and(|total| total > 0 && std::fs::metadata(&saved.path).is_ok_and(|m| m.len() == total));
        if whole && !part_path(&saved.path).exists() { Status::Completed } else { Status::Queued }
    } else {
        saved.status.clone()
    };
    Some(Arc::new(Mutex::new(Dl {
        id: saved.id,
        url: saved.url,
        final_url: saved.final_url,
        file_name: saved.file_name,
        path: saved.path,
        status,
        total: saved.total,
        splittable: saved.splittable,
        validator: saved.validator,
        block_size: saved.block_size,
        blocks,
        added_at: saved.added_at,
        files: saved.files,
        place: saved.place,
        peers: None,
        chosen: saved.chosen,
        uploaded: saved.uploaded,
        seeding: false,
        safe_blocks: None,
        running: false,
        removed: None,
        cancel: None,
        speed: 0.0,
        tick_gained: 0,
        rt: None,
    })))
}

/// Everything a network has carried since the engine started.
fn carried(state: &State, id: &str) -> u64 {
    [&state.counters, &state.sent].iter().filter_map(|by| by.get(id)).map(|c| c.load(Ordering::Relaxed)).sum()
}

/// What a network has carried in the current counting period.
fn data_used(state: &State, id: &str) -> u64 {
    let now = carried(state, id);
    state.data_base.get(id).copied().unwrap_or(0) + now.saturating_sub(state.data_offset.get(id).copied().unwrap_or(0))
}

fn reset_used(state: &mut State, id: Option<&str>) {
    let ids: Vec<String> = state.data_base.keys().chain(state.counters.keys()).filter(|known| id.is_none_or(|id| id == *known)).cloned().collect();
    for id in ids {
        state.data_base.remove(&id);
        let now = carried(state, &id);
        state.data_offset.insert(id, now);
    }
    state.dirty = true;
}

/// Starts the count again when a new period has begun, and marks which networks are at their limit.
fn refresh_limits(state: &mut State) {
    let key = period_key(state.data_period);
    if key != state.data_key {
        state.data_key = key;
        reset_used(state, None);
    }
    let ids: Vec<String> = state.data_caps.keys().chain(state.over.keys()).cloned().collect();
    for id in ids {
        let over = state.data_caps.get(&id).is_some_and(|cap| data_used(state, &id) >= *cap);
        state.over.entry(id).or_default().store(over, Ordering::Relaxed);
    }
}

fn save_state(inner: &Inner) {
    // One writer at a time, and in the order they looked: the ticker's save, the one when a
    // file is put in place and the one at shutdown share the tmp file.
    static SAVING: Mutex<()> = Mutex::new(());
    let _saving = SAVING.lock().unwrap_or_else(|e| e.into_inner());
    let saved = {
        let mut state = lock(&inner.state);
        state.dirty = false;
        SavedState {
            next_id: state.next_id,
            selected_networks: state.selected_networks.clone(),
            speed_limit: inner.limit.get(),
            max_active: Some(state.max_active),
            data_used: state.data_base.keys().chain(state.counters.keys()).map(|id| (id.clone(), data_used(&state, id))).filter(|(_, used)| *used > 0).collect(),
            data_key: state.data_key,
            data_period: state.data_period,
            downloads: state
                .downloads
                .iter()
                .map(|handle| {
                    let dl = lock(handle);
                    SavedDownload {
                        id: dl.id,
                        url: dl.url.clone(),
                        final_url: dl.final_url.clone(),
                        file_name: dl.file_name.clone(),
                        path: dl.path.clone(),
                        status: dl.status.clone(),
                        total: dl.total,
                        splittable: dl.splittable,
                        validator: dl.validator.clone(),
                        block_size: dl.block_size,
                        block_count: dl.blocks.len() as u64,
                        blocks: save_blocks(dl.safe_blocks.as_ref().filter(|safe| dl.running && safe.len() == dl.blocks.len()).unwrap_or(&dl.blocks)),
                        cuts: if dl.blocks.iter().any(|b| b.start != b.index as u64 * dl.block_size) { dl.blocks.iter().map(|b| b.start).collect() } else { Vec::new() },
                        added_at: dl.added_at,
                        chosen: dl.chosen.clone(),
                        uploaded: dl.uploaded,
                        files: dl.files.clone(),
                        place: dl.place.clone(),
                    }
                })
                .collect(),
        }
    };
    // Written beside the real file and moved over it, so a crash never leaves half a file.
    let path = inner.config.data_dir.join("engine.json");
    let tmp = inner.config.data_dir.join("engine.json.tmp");
    if let Ok(bytes) = serde_json::to_vec(&saved) {
        let written = File::create(&tmp).and_then(|mut file| {
            use std::io::Write;
            file.write_all(&bytes)?;
            file.sync_all()
        });
        if written.is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

fn clean_up_removed(dl: &Dl) {
    if dl.path.as_os_str().is_empty() {
        return;
    }
    // The unfinished part is of no use without its entry in the list.
    let _ = std::fs::remove_file(dl.part_path());
    let ours = std::fs::metadata(&dl.path).is_ok_and(|m| dl.total.is_none_or(|total| m.len() == total));
    if dl.removed == Some(true) && dl.status == Status::Completed && ours {
        let _ = std::fs::remove_file(&dl.path);
    }
    // A torrent's own files go, then the folders that leaves empty. Never the folder with
    // whatever is in it: the user may have put something there. One that was cancelled goes too,
    // when it had a place of its own.
    let cancelled = dl.status != Status::Completed && dl.place.is_some();
    if torrent_link(&dl.url) && (dl.removed == Some(true) || cancelled) {
        let many = dl.files.len() > 1;
        let folder = torrent_folder(&dl.path, &dl.files);
        let top = dl.place.as_ref().unwrap_or(&dl.path);
        for (name, size, _) in &dl.files {
            let file = folder.join(name);
            if many || cancelled || std::fs::metadata(&file).is_ok_and(|m| m.len() == *size) {
                let _ = std::fs::remove_file(&file);
            }
            for up in file.ancestors().skip(1).take_while(|up| up.starts_with(top)) {
                // (Finder's own note about a folder doesn't count as something in it.)
                if !std::fs::read_dir(up).is_ok_and(|mut all| all.all(|e| e.is_ok_and(|e| e.file_name() == ".DS_Store"))) {
                    break;
                }
                let _ = std::fs::remove_file(up.join(".DS_Store"));
                let _ = std::fs::remove_dir(up);
            }
        }
    }
}

/// The folder a torrent's file names start from: `path` itself, or for a single file the folder
/// it is in.
fn torrent_folder(path: &Path, files: &[(String, u64, u64)]) -> PathBuf {
    let up = match files {
        [(name, ..)] => Path::new(name).components().count(),
        [] => 1,
        _ => 0,
    };
    path.ancestors().nth(up).unwrap_or(path).to_path_buf()
}

fn wake(inner: &Inner) {
    if let Some(waker) = lock(&inner.waker).as_ref() {
        waker();
    }
}

/// Starts queued downloads while there are free slots.
fn pump(inner: &Arc<Inner>) {
    // (The heartbeat comes by again once the first moment has passed.)
    if inner.shutdown.is_cancelled() || inner.opened.elapsed() < SETTLE {
        return;
    }
    let state = lock(&inner.state);
    let mut active = state.downloads.iter().filter(|dl| lock(dl).status.is_active()).count();
    // The allowance was lowered: the newest ones go back to waiting (their progress is kept).
    // One that can't pick up where it stopped is left to finish instead of starting over.
    for handle in state.downloads.iter().rev() {
        if active <= state.max_active {
            break;
        }
        let mut dl = lock(handle);
        if dl.status.is_active() && (dl.splittable || dl.downloaded() == 0) {
            dl.status = Status::Queued;
            if let Some(cancel) = dl.cancel.take() {
                cancel.cancel();
            }
            active -= 1;
        }
    }
    for handle in &state.downloads {
        if active >= state.max_active {
            break;
        }
        let mut dl = lock(handle);
        // One that was just paused may still be winding down: it starts on a later pump.
        if dl.status != Status::Queued || dl.running {
            continue;
        }
        let cancel = inner.shutdown.child_token();
        dl.status = Status::Starting;
        dl.running = true;
        dl.cancel = Some(cancel.clone());
        active += 1;
        inner.handle.spawn(run_download(inner.clone(), handle.clone(), cancel));
    }
}

/// The engine's heartbeat: network speeds, the chart's history, saving, and the queue.
async fn engine_ticker(inner: Arc<Inner>) {
    let mut last_totals: HashMap<String, u64> = HashMap::new();
    let mut last_save = Instant::now();
    let mut last_network_scan = Instant::now();
    let mut interval = tokio::time::interval(TICK);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = inner.shutdown.cancelled() => return,
            _ = interval.tick() => {}
        }
        let busy = {
            let mut state = lock(&inner.state);
            refresh_limits(&mut state);
            let mut total = 0.0;
            let counters: Vec<(String, u64)> =
                state.counters.iter().map(|(id, c)| (id.clone(), c.load(Ordering::Relaxed))).collect();
            for (id, now) in counters {
                let before = last_totals.insert(id.clone(), now).unwrap_or(now);
                let instant = (now - before) as f64 / TICK.as_secs_f64();
                let speed = state.net_speeds.entry(id).or_insert(0.0);
                *speed = if instant == 0.0 && *speed < 1024.0 { 0.0 } else { *speed * 0.7 + instant * 0.3 };
                total += *speed;
            }
            state.history.pop_front();
            state.history.push_back(total as f32);
            total > 0.0 || state.downloads.iter().any(|dl| lock(dl).status.is_active())
        };
        if busy {
            wake(&inner);
        }
        if last_save.elapsed() >= Duration::from_secs(2) && (busy || lock(&inner.state).dirty) {
            last_save = Instant::now();
            let inner = inner.clone();
            let _ = tokio::task::spawn_blocking(move || save_state(&inner)).await;
        }
        if inner.config.networks.is_none() && last_network_scan.elapsed() >= Duration::from_secs(5) {
            last_network_scan = Instant::now();
            if let Ok(networks) = tokio::task::spawn_blocking(list_networks).await {
                let mut state = lock(&inner.state);
                if state.networks != networks {
                    state.networks = networks;
                    drop(state);
                    wake(&inner);
                }
            }
        }
        pump(&inner);
    }
}

/// The networks a download starting now uses, each with its bound client.
fn networks_for_run(inner: &Inner) -> Result<Vec<NetRt>, String> {
    let mut state = lock(&inner.state);
    let chosen: Vec<Network> = state
        .networks
        .iter()
        .filter(|n| state.selected_networks.as_ref().is_none_or(|ids| ids.contains(&n.id)))
        .cloned()
        .collect();
    // A network at its data limit is left out; with all of them there, nothing is fetched.
    refresh_limits(&mut state);
    let within: Vec<Network> = chosen.iter().filter(|n| !state.over.get(&n.id).is_some_and(|o| o.load(Ordering::Relaxed))).cloned().collect();
    if within.is_empty() && !chosen.is_empty() {
        return Err(ALL_AT_LIMIT.to_string());
    }
    let chosen = within;
    // With no network found (or none ticked), the OS default route still works.
    let targets: Vec<(String, Option<Network>)> = if chosen.is_empty() {
        vec![("default".to_string(), None)]
    } else {
        chosen.into_iter().map(|n| (n.id.clone(), Some(n))).collect()
    };
    let mut out = Vec::new();
    for (id, network) in targets {
        // A device that changed address needs a client bound to the new one.
        let key = network.as_ref().map_or(id.clone(), |n| format!("{}@{}", n.id, n.address));
        let client = match state.clients.get(&key) {
            Some(client) => client.clone(),
            None => {
                let client = client_for(network.as_ref()).map_err(|e| describe(&e))?;
                state.clients.insert(key, client.clone());
                client
            }
        };
        let counter = state.counters.entry(id.clone()).or_default().clone();
        let over = state.over.entry(id.clone()).or_default().clone();
        let sent = state.sent.entry(id.clone()).or_default().clone();
        out.push(NetRt { id, client, counter, sent, over });
    }
    Ok(out)
}

/// A free path for `name` in `dir`: "file (1).zip" if "file.zip" or its part file exists.
fn unique_path(dir: &Path, name: &str, taken: &[PathBuf]) -> PathBuf {
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if dot > 0 => (&name[..dot], &name[dot..]),
        _ => (name, ""),
    };
    (0u32..)
        .map(|n| if n == 0 { dir.join(name) } else { dir.join(format!("{stem} ({n}){extension}")) })
        .find(|path| {
            // Most Mac and Windows drives treat File.zip and file.zip as one file.
            let lower = path.to_string_lossy().to_lowercase();
            !path.exists() && !part_path(path).exists() && !taken.iter().any(|t| t.to_string_lossy().to_lowercase() == lower)
        })
        .expect("some number is free")
}

/// A folder in `dir` that isn't there yet: `name`, or `name (1)` and so on, from `first` up.
fn unique_folder(dir: &Path, name: &str, first: u32, taken: &[PathBuf]) -> PathBuf {
    (first..)
        .map(|n| if n == 0 { dir.join(name) } else { dir.join(format!("{name} ({n})")) })
        .find(|path| {
            let lower = path.to_string_lossy().to_lowercase();
            // (A link that leads nowhere is something too.)
            path.symlink_metadata().is_err() && !taken.iter().any(|t| t.to_string_lossy().to_lowercase() == lower)
        })
        .expect("some number is free")
}

/// A stretch of the part file that comes from its own address: a video's picture track,
/// then its sound track, lie one after the other and are joined at the end.
struct Segment {
    start: u64,
    len: u64,
    /// Where it starts in the file at its address, and that whole file's size.
    from: u64,
    whole: u64,
    /// The file at the address is asked for whole, without a range (a piece of a stream).
    entire: bool,
    /// By network: the addresses YouTube hands out are tied to the address that asked.
    urls: HashMap<String, String>,
}

struct RunCtx {
    inner: Arc<Inner>,
    /// Empty for an ordinary file.
    segments: Vec<Segment>,
    dl: DlHandle,
    file: File,
    final_url: String,
    /// The link as it was given, asked afresh once the address it led to stops working
    /// (a signed address that has run out).
    url: String,
    stale: std::sync::atomic::AtomicBool,
    /// The file's strong ETag: sent along so a file that changed mid-way isn't stitched together.
    etag: Option<String>,
    splittable: bool,
    /// Wakes idle streams when there may be work again.
    work: Notify,
    cancel: CancellationToken,
    started: Instant,
    policy: SchedulerPolicy,
}

enum Outcome {
    /// Its block is complete (or its body ended, for a file of unknown size).
    Done,
    /// Another attempt finished the block first.
    Lost,
    Cancelled,
    /// 503, 429 or 403: the server wants fewer connections, or is busy. With how long it asked
    /// to be left alone (Retry-After), if it said.
    Refused(String, Option<Duration>),
    /// Trying again won't help.
    Fatal(String),
    Failed(String),
}

async fn run_download(inner: Arc<Inner>, handle: DlHandle, cancel: CancellationToken) {
    // A panic (in a library, say) is a failed download, not one that stays "starting" for ever.
    let run = std::panic::AssertUnwindSafe(run_download_inner(&inner, &handle, &cancel));
    let result = futures_util::FutureExt::catch_unwind(run).await.unwrap_or_else(|_| Err("The download stopped unexpectedly".to_string()));
    let mut dl = lock(&handle);
    dl.rt = None;
    dl.speed = 0.0;
    dl.running = false;
    dl.safe_blocks = None;
    dl.cancel = None;
    if result.is_ok() {
        // The file is whole and in its place: a pause that landed while it was being moved
        // there must not leave it listed as unfinished (resume would fetch it all again).
        dl.status = Status::Completed;
    }
    if dl.removed.is_some() {
        clean_up_removed(&dl);
    } else if dl.status.is_active() {
        // Still active means nobody paused it: it finished or failed by itself.
        dl.status = match result {
            Ok(()) => Status::Completed,
            Err(_) if inner.shutdown.is_cancelled() => Status::Queued,
            Err(message) => Status::Failed(message),
        };
    }
    drop(dl);
    lock(&inner.state).dirty = true;
    wake(&inner);
    pump(&inner);
}

async fn run_download_inner(inner: &Arc<Inner>, handle: &DlHandle, cancel: &CancellationToken) -> Result<(), String> {
    let cancelled = || "Stopped".to_string();
    let mut networks = networks_for_run(inner)?;
    let mut url = lock(handle).url.clone();
    if torrent_link(&url) {
        return run_torrent(inner, handle, cancel, &networks, &url).await;
    }
    // A video that was joined just before the app stopped only needs its name.
    {
        let (mark, part, path, total) = {
            let dl = lock(handle);
            (dl.validator.clone(), dl.part_path(), dl.path.clone(), dl.total)
        };
        if mark.as_deref() == Some(JOINED) && !path.as_os_str().is_empty() {
            let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).ok();
            let joined = {
                let mut name = path.as_os_str().to_owned();
                name.push(".bgjoin");
                PathBuf::from(name)
            };
            if total.is_some() && size(&joined) == total {
                let _ = std::fs::rename(&joined, &part);
            }
            if total.is_some() && size(&part) == total {
                return place(inner, handle, &part, path);
            }
            // Neither is there whole: it is fetched again from the start.
            let _ = std::fs::remove_file(&joined);
            let _ = std::fs::remove_file(&part);
            let mut dl = lock(handle);
            dl.validator = None;
            dl.blocks.clear();
            dl.total = None;
            dl.block_size = 0;
        }
    }
    // What to call the file, when the link is a post's and not the file's own: (name, extension).
    let mut called: Option<(String, String)> = None;
    if let Some((link, name)) = named_link(&url) {
        let (stem, ext) = name.rsplit_once('.').map_or((name.clone(), String::new()), |(s, e)| (s.to_string(), e.to_string()));
        called = Some((stem, ext));
        url = link;
    } else if crate::social::site(&url).is_some() {
        // A post: the site is asked what is in it, through each network until one gets an answer.
        let mut files = None;
        let mut why = String::new();
        let compatible = !lock(&inner.video_prefs).av1;
        for network in &networks {
            let answer = tokio::select! {
                _ = cancel.cancelled() => return Err(cancelled()),
                answer = tokio::time::timeout(SILENT_AFTER, crate::social::resolve(&network.client, &url, compatible)) => answer,
            };
            match answer {
                Ok(Ok(found)) if !found.is_empty() => {
                    files = Some(found);
                    break;
                }
                Ok(Ok(_)) => why = "The post has nothing to download".to_string(),
                Ok(Err(error)) => why = error,
                Err(_) => why = "The site didn't answer".to_string(),
            }
        }
        let mut files = files.ok_or(why)?.into_iter();
        let first = files.next().expect("not empty");
        // A post with several pictures: this download is the first, and each of the others
        // joins the list as its own. Only when it is new, not each time it is resumed.
        if lock(handle).path.as_os_str().is_empty() {
            let id = lock(handle).id;
            add_rest(inner, id, files);
            wake(inner);
        }
        called = Some((first.name, first.ext.to_string()));
        url = first.url;
    }

    let mut probed = None;
    let mut last_error = String::new();
    let mut answered = 0;
    let mut segments = Vec::new();
    let mut texts: Vec<crate::mux::Text> = Vec::new();
    if let Some(id) = crate::youtube::video_id(&url) {
        // A video: every network asks YouTube for itself, since the addresses it hands out
        // only work from the address that asked.
        let prefs = *lock(&inner.video_prefs);
        let asks = networks.iter().map(|n| tokio::time::timeout(SILENT_AFTER, crate::youtube::resolve(&n.client, &id, prefs)));
        let answers = tokio::select! {
            _ = cancel.cancelled() => return Err(cancelled()),
            answers = futures_util::future::join_all(asks) => answers,
        };
        let mut found: Option<crate::youtube::Video> = None;
        let (mut pictures, mut sounds) = (HashMap::new(), HashMap::new());
        for (network, answer) in networks.iter().zip(answers) {
            match answer {
                Ok(Ok(video)) => {
                    // Only networks that were offered the very same streams can share the work.
                    let same = |f: &crate::youtube::Video| (prefs.audio_only || (f.video.itag, f.video.bytes) == (video.video.itag, video.video.bytes)) && (f.audio.itag, f.audio.bytes) == (video.audio.itag, video.audio.bytes);
                    if found.as_ref().is_none_or(same) {
                        pictures.insert(network.id.clone(), video.video.url.clone());
                        sounds.insert(network.id.clone(), video.audio.url.clone());
                        found.get_or_insert(video);
                    }
                }
                Ok(Err(error)) => last_error = error,
                Err(_) => last_error = "YouTube didn't answer".to_string(),
            }
        }
        let video = found.ok_or_else(|| last_error.clone())?;
        networks.retain(|n| pictures.contains_key(&n.id));
        // Its subtitles are small: they are fetched now and built into the file at the end.
        if let Some(network) = networks.first() {
            texts = tokio::select! {
                _ = cancel.cancelled() => return Err(cancelled()),
                texts = crate::youtube::fetch_captions(&network.client, &video) => texts,
            };
        }
        let title: String = video.title.chars().take(120).collect();
        if prefs.audio_only {
            // Only the sound: one piece, wrapped as an M4A file at the end.
            probed = Some(crate::probe::Probe {
                html: false,
                final_url: url.clone(),
                total_bytes: Some(video.audio.bytes),
                splittable: true,
                file_name: crate::probe::sanitize_file_name(&format!("{title} [{}].{}", video.id, prefs.sound.ext())),
                validator: Some(format!("yt:{}:{}:{}", match prefs.sound { crate::youtube::SoundFormat::M4a => "a", other => other.ext() }, video.audio.itag, video.audio.bytes)),
            });
            segments = vec![Segment { start: 0, len: video.audio.bytes, from: 0, whole: video.audio.bytes, entire: false, urls: sounds }];
        } else {
            probed = Some(crate::probe::Probe {
                html: false,
                final_url: url.clone(),
                total_bytes: Some(video.video.bytes + video.audio.bytes),
                splittable: true,
                file_name: crate::probe::sanitize_file_name(&format!("{title} [{}].mp4", video.id)),
                validator: Some(format!("yt:{}:{}:{}", video.video.itag, video.audio.itag, video.video.bytes)),
            });
            segments = vec![
                Segment { start: 0, len: video.video.bytes, from: 0, whole: video.video.bytes, entire: false, urls: pictures },
                Segment { start: video.video.bytes, len: video.audio.bytes, from: 0, whole: video.audio.bytes, entire: false, urls: sounds },
            ];
        }
    }
    // A video in pieces: the link of its playlist (or of a page that `hls` reads), and what
    // the page it was on calls it.
    let mut playlist = (segments.is_empty() && crate::hls::reads(&url)).then(|| (url.clone(), None));
    let mut layout: Option<crate::hls::Layout> = None;
    if let Some((link, name)) = &playlist {
        // Vimeo has some videos as one plain file: that is then fetched like any other.
        if let Some((whole, stem)) = read_pieces(inner, cancel, &networks, link, name.clone(), &mut probed, &mut segments, &mut layout).await? {
            called = Some((stem, "mp4".to_string()));
            url = whole;
            playlist = None;
        }
    }
    // Ask through each network in turn until one reaches the server. A server that tells
    // every network it is too busy (429, 503) is left alone for a while and asked again,
    // with longer pauses each time, before the download is given up.
    let mut pauses = [5u64, 15, 30, 60].into_iter();
    // Whether a link that turned out to be a web page has been read for the video it names.
    let mut looked = called.is_some() || !segments.is_empty();
    'ask: loop {
    let mut busy = false;
    for (index, network) in networks.iter().enumerate() {
        if probed.is_some() || playlist.is_some() {
            break;
        }
        let answer = tokio::select! {
            _ = cancel.cancelled() => return Err(cancelled()),
            answer = tokio::time::timeout(SILENT_AFTER, probe(&network.client, &url)) => answer,
        };
        // A server that accepts the connection and then says nothing counts as unreachable.
        let Ok(answer) = answer else {
            last_error = "The server didn't answer".to_string();
            continue;
        };
        match answer {
            Ok(found) => {
                if found.html && !looked {
                    // A web page, not a file: if it names its video, that is what is wanted.
                    looked = true;
                    let page = tokio::select! {
                        _ = cancel.cancelled() => return Err(cancelled()),
                        page = tokio::time::timeout(SILENT_AFTER, crate::social::any_page(&network.client, &url)) => page,
                    };
                    match page {
                        Ok(Ok(Some(files))) => {
                            if let Some(first) = files.into_iter().next() {
                                if first.ext == "m3u8" {
                                    playlist = Some((first.url, Some(first.name)));
                                    continue 'ask;
                                }
                                called = Some((first.name, first.ext.to_string()));
                                url = first.url;
                                continue 'ask;
                            } else if crate::youtube::other_video_site(&url) {
                                return Err(NO_VIDEO_NAMED.to_string());
                            }
                        }
                        // A page that can't be read is saved as any link is.
                        _ => {}
                    }
                }
                // A link that leads to a playlist without its own name saying so.
                if crate::hls::is_playlist(&found.final_url) || found.file_name.to_ascii_lowercase().ends_with(".m3u8") {
                    playlist = Some((found.final_url, None));
                    continue 'ask;
                }
                // A page where a video should be (a link that ran out, a site that is busy) must not
                // be saved as the video, nor take the place of what is there of it. A "page" of
                // many megabytes is a file its server has the wrong name for.
                if found.html && found.total_bytes.is_none_or(|total| total < 5 << 20) {
                    let dl = lock(handle);
                    let video = dl.path.extension().and_then(|e| e.to_str()).is_some_and(|e| ["mp4", "webm", "mov"].contains(&e));
                    let other = dl.downloaded() > 0 && (dl.total != found.total_bytes || dl.validator != found.validator);
                    if called.is_some() || (video && other) {
                        return Err(PAGE_INSTEAD.to_string());
                    }
                }
                probed = Some(found);
                answered = index;
                break;
            }
            // The server's own answer is the same on every network, unless it is only busy
            // or (403) has shut out one address.
            Err(ProbeError::Status(status)) if status.is_client_error() && !matches!(status.as_u16(), 403 | 408 | 429) => {
                return Err(status_message(status))
            }
            Err(ProbeError::Status(status)) => {
                busy |= crate::net::busy(status);
                last_error = status_message(status)
            }
            Err(error) => last_error = error.to_string(),
        }
    }
    let Some(pause) = pauses.next().filter(|_| probed.is_none() && busy) else { break 'ask };
    tokio::select! {
        _ = cancel.cancelled() => return Err(cancelled()),
        _ = tokio::time::sleep(Duration::from_secs(pause)) => {}
    }
    }
    if let Some((link, name)) = playlist.filter(|_| probed.is_none()) {
        read_pieces(inner, cancel, &networks, &link, name, &mut probed, &mut segments, &mut layout).await?;
    }
    let mut probed = probed.ok_or(last_error)?;
    if probed.total_bytes.is_some_and(|total| total > MOST_BYTES) {
        return Err("The server gives a size no file has".to_string());
    }
    if let Some((stem, ext)) = called.as_ref().filter(|_| layout.is_none()) {
        probed.file_name = named(stem, &probed.file_name, ext);
    }

    // Other downloads' files, so two started together never pick the same name.
    // The list stays locked until this download has its name, or two could both take it.
    let others = |inner: &Inner| -> Vec<PathBuf> {
        lock(&inner.state).downloads.iter().filter(|other| !Arc::ptr_eq(other, handle)).map(|other| lock(other).path.clone()).collect()
    };
    // The disk is asked before the list is locked: a slow or sleeping drive must not hold up
    // the window, which reads the list on every frame.
    let (unnamed, old_part) = {
        let dl = lock(handle);
        (dl.path.as_os_str().is_empty(), dl.part_path())
    };
    let part_there = !unnamed && old_part.exists();
    let candidate = if unnamed {
        let dir = lock(&inner.download_dir).clone();
        Some(unique_path(&dir, &probed.file_name, &others(inner)))
    } else {
        None
    };
    let (part, total, splittable) = {
        let naming = lock(&inner.state);
        let taken: Vec<PathBuf> =
            naming.downloads.iter().filter(|other| !Arc::ptr_eq(other, handle)).map(|other| lock(other).path.clone()).collect();
        let mut dl = lock(handle);
        let same_file = !dl.blocks.is_empty()
            && dl.total == probed.total_bytes
            && dl.validator == probed.validator
            && dl.splittable == probed.splittable
            && part_there;
        if !same_file {
            // New, or the file changed on the server, or its part is gone: start over.
            let total = probed.total_bytes.unwrap_or(0);
            let plan = plan_download(total, probed.splittable, networks.len());
            if dl.path.as_os_str().is_empty() {
                // The name picked above stands unless another download took it in between.
                let lower = |p: &Path| p.to_string_lossy().to_lowercase();
                dl.path = match candidate {
                    Some(path) if !taken.iter().any(|t| lower(t) == lower(&path)) => path,
                    _ => unique_path(&lock(&inner.download_dir).clone(), &probed.file_name, &taken),
                };
                dl.file_name = dl.path.file_name().map_or(probed.file_name.clone(), |n| n.to_string_lossy().into_owned());
            }
            dl.total = probed.total_bytes;
            dl.splittable = probed.splittable;
            dl.validator = probed.validator.clone();
            dl.block_size = plan.block_size;
            dl.blocks = layout.as_ref().and_then(|l| plan_cut_blocks(total, &l.cuts(plan.block_size))).unwrap_or_else(|| plan_blocks(total, plan.block_size));
        }
        // A block that can't be resumed mid-way starts from its first byte.
        if !dl.splittable {
            for block in &mut dl.blocks {
                if block.status != BlockStatus::Completed {
                    retract_block(block, 0, None);
                }
            }
        }
        for block in &mut dl.blocks {
            if block.status == BlockStatus::Downloading {
                block.status = BlockStatus::Pending;
            }
        }
        dl.final_url = probed.final_url.clone();
        if dl.status != Status::Starting {
            return Err(cancelled());
        }
        dl.status = Status::Downloading;
        (dl.part_path(), dl.total, dl.splittable)
    };
    if unnamed {
        // The name is noted down before the first byte lands: a crash in the next moments
        // would otherwise leave a part file that no entry in the list knows about.
        save_state(inner);
    }
    // A join that a crash cut short is of no use: it is made afresh from the pieces.
    let mut half_joined = part.with_extension("").into_os_string();
    half_joined.push(".bgjoin");
    let half_joined = PathBuf::from(half_joined);
    for left in crate::hls::leftovers(&half_joined) {
        let _ = std::fs::remove_file(left);
    }
    let _ = std::fs::remove_file(half_joined);

    if let Some(parent) = part.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Couldn't create the download folder: {e}"))?;
    }
    let file = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&part)
        .map_err(|e| format!("Couldn't create the file: {e}"))?;
    #[cfg(windows)]
    crate::win::make_sparse(&file);
    if let Some(total) = total {
        // Sparse on every modern filesystem: takes no room until written.
        file.set_len(total).map_err(|e| format!("Couldn't make room for the file: {e}"))?;
    }

    // One request has to carry a file that can't be split: one network, one stream.
    if !splittable {
        // The one that reached the server, not just the first on the list.
        networks.swap(0, answered);
        networks.truncate(1);
    }
    let networks = Arc::new(networks);
    // For a post, the file's own address: the post's page must never be saved in its place.
    let original_url = if called.is_some() { url.clone() } else { lock(handle).url.clone() };
    let ctx = Arc::new(RunCtx {
        inner: inner.clone(),
        segments,
        dl: handle.clone(),
        file,
        url: original_url,
        stale: std::sync::atomic::AtomicBool::new(false),
        etag: probed.validator.clone().filter(|v| v.starts_with('"')),
        final_url: probed.final_url,
        splittable,
        work: Notify::new(),
        cancel: cancel.child_token(),
        started: Instant::now(),
        policy: SchedulerPolicy::default(),
    });

    let mut tasks = tokio::task::JoinSet::new();
    {
        let mut dl = lock(handle);
        dl.rt = Some(Rt {
            streams: Vec::new(),
            attempts: HashMap::new(),
            avoid: HashMap::new(),
            hedges_used: HashMap::new(),
            next_stream_id: 1,
            last_gain: Instant::now(),
            last_error: None,
            fatal: None,
            hold_until: HashMap::new(),
        });
        // What was restored is on the disk already.
        dl.safe_blocks = Some(dl.blocks.clone());
        let waiting = dl.blocks.iter().filter(|b| b.status == BlockStatus::Pending).count();
        let each = starting_streams(waiting, networks.len(), START_STREAMS_PER_NETWORK);
        for index in 0..networks.len() {
            for _ in 0..each {
                spawn_stream(&ctx, &mut dl, &networks, index, &mut tasks);
            }
        }
    }

    let mut controller = ConcurrencyController::new(MAX_STREAMS_PER_NETWORK);
    let mut interval = tokio::time::interval(TICK);
    let mut ticks = 0u64;
    let mut flushed_at = Instant::now();
    let result = loop {
        tokio::select! {
            _ = cancel.cancelled() => break Err(cancelled()),
            _ = interval.tick() => {}
        }
        ticks += 1;
        if networks.iter().all(|n| n.over.load(Ordering::Relaxed)) {
            break Err(ALL_AT_LIMIT.to_string());
        }
        // Every few seconds the file is flushed to the disk; progress noted before the flush is
        // then safe to save.
        if flushed_at.elapsed() >= Duration::from_secs(3) {
            let noted = lock(handle).blocks.clone();
            if let Ok(file) = ctx.file.try_clone() {
                if tokio::task::spawn_blocking(move || file.sync_data()).await.is_ok_and(|done| done.is_ok()) {
                    lock(handle).safe_blocks = Some(noted);
                }
            }
            flushed_at = Instant::now();
        }
        let mut dl = lock(handle);
        if dl.blocks.iter().all(|b| b.status == BlockStatus::Completed) {
            break Ok(());
        }
        let gained = std::mem::take(&mut dl.tick_gained);
        let instant = gained as f64 / TICK.as_secs_f64();
        dl.speed = if dl.speed == 0.0 { instant } else { dl.speed * 0.75 + instant * 0.25 };
        let waiting = dl.blocks.iter().filter(|b| b.status == BlockStatus::Pending).count();
        let rt = dl.rt.as_mut().expect("set above");
        if let Some(fatal) = rt.fatal.take() {
            break Err(fatal);
        }
        // A server that asked for a wait is given that wait before the silence counts.
        // Only so much, though: one that keeps asking would otherwise never be given up on.
        let waiting_out = rt.hold_until.values().any(|until| Instant::now() < *until);
        let patience = if rt.hold_until.is_empty() { GIVE_UP_AFTER } else { GIVE_UP_AFTER + RETRY_AFTER_MAX };
        if rt.last_gain.elapsed() >= patience && !(waiting_out && rt.last_gain.elapsed() < patience + RETRY_AFTER_MAX) {
            if let Some(error) = rt.last_error.take() {
                break Err(error);
            }
        }
        for stream in &mut rt.streams {
            let instant = std::mem::take(&mut stream.tick_bytes) as f64 / TICK.as_secs_f64();
            stream.speed = stream.speed * 0.7 + instant * 0.3;
        }
        // Stream counts are looked at once a second: long enough for a request to be answered.
        if splittable && ticks % 4 == 0 {
            let idle = rt.streams.iter().filter(|s| s.idle).count();
            let snapshots: Vec<NetworkSnapshot> = networks
                .iter()
                .map(|network| {
                    let mine = || rt.streams.iter().filter(|s| s.network_id == network.id && !s.retiring);
                    NetworkSnapshot {
                        id: network.id.clone(),
                        streams: mine().count(),
                        answered: mine().filter(|s| s.answered).count(),
                        refused: mine().filter(|s| s.refused).count(),
                        // Being served means bytes are arriving now, not that some arrived a minute ago.
                        served: mine().filter(|s| !s.refused && s.speed > 1024.0).count(),
                    }
                })
                .collect();
            let actions = controller.tick(ctx.started.elapsed().as_millis() as u64, &snapshots, waiting.saturating_sub(idle));
            for action in actions {
                match action {
                    Action::Add { network_id, count } => {
                        if let Some(index) = networks.iter().position(|n| n.id == network_id) {
                            for _ in 0..count {
                                spawn_stream(&ctx, &mut dl, &networks, index, &mut tasks);
                            }
                        }
                    }
                    Action::Retire { network_id, count } => {
                        // The refused ones go first: they are the ones the server turned away.
                        let rt = dl.rt.as_mut().expect("set above");
                        let mut mine: Vec<&mut StreamRt> =
                            rt.streams.iter_mut().filter(|s| s.network_id == network_id && !s.retiring).collect();
                        mine.sort_by_key(|s| !s.refused);
                        for stream in mine.into_iter().take(count) {
                            stream.retiring = true;
                        }
                    }
                }
            }
            for stream in &mut dl.rt.as_mut().expect("set above").streams {
                stream.refused = false;
            }
        }
        drop(dl);
        ctx.work.notify_waiters();
    };

    // Every stream stops writing before the file is touched again.
    ctx.cancel.cancel();
    ctx.work.notify_waiters();
    while tasks.join_next().await.is_some() {}
    let flushed = ctx.file.sync_all();
    result?;
    flushed.map_err(|e| format!("Couldn't write to the file: {e}"))?;

    let (part, path, total, downloaded) = {
        let dl = lock(handle);
        (dl.part_path(), dl.path.clone(), dl.total, dl.downloaded())
    };
    if !ctx.segments.is_empty() {
        // A video: its picture and sound, downloaded one after the other into the part file,
        // are joined into the file that plays. That takes the part's place.
        let joined = {
            let mut name = path.as_os_str().to_owned();
            name.push(".bgjoin");
            PathBuf::from(name)
        };
        let source = ctx.file.try_clone().map_err(|e| format!("Couldn't read the downloaded video: {e}"))?;
        let parts: Vec<(u64, u64)> = ctx.segments.iter().map(|s| (s.start, s.len)).collect();
        let target = joined.clone();
        // Sound asked for as an MP3 or WAV is decoded for it; everything else is joined as it is.
        let sound = path.extension().map(|e| e.to_ascii_lowercase()).filter(|_| parts.len() == 1);
        let made = tokio::task::spawn_blocking(move || match (layout, sound.as_ref().and_then(|e| e.to_str())) {
            // A stream's pieces are put together first; its sound is converted there too.
            (Some(layout), _) => crate::hls::join(&source, &layout, &target),
            (None, Some("mp3")) => crate::audio::to_mp3(source, &target),
            (None, Some("wav")) => crate::audio::to_wav(source, &target),
            (None, _) => crate::mux::join(&source, &parts, &texts, &target),
        }).await.map_err(|_| "Joining the video stopped unexpectedly".to_string());
        if let Err(error) = made.and_then(|r| r) {
            let _ = std::fs::remove_file(&joined);
            return Err(error);
        }
        die("made");
        // Noted down before the joined file takes the part's place: after a crash from here on,
        // the next start finds a finished video waiting to be named, not pieces to join again.
        let size = std::fs::metadata(&joined).map(|m| m.len()).map_err(|e| format!("Couldn't read the finished video: {e}"))?;
        {
            let mut dl = lock(handle);
            dl.validator = Some(JOINED.to_string());
            dl.total = Some(size);
            dl.splittable = false;
            dl.block_size = size;
            dl.blocks = vec![Block { index: 0, start: 0, end: Some(size.saturating_sub(1)), status: BlockStatus::Completed, downloaded: size, by_network: dl.blocks.iter().flat_map(|b| b.by_network.iter()).fold(Default::default(), |mut all: std::collections::BTreeMap<String, u64>, (k, v)| { *all.entry(k.clone()).or_default() += v; all }) }];
            dl.safe_blocks = None;
            // The pieces were bigger than the joined file by a little: the shares are scaled to fit.
            let had: u64 = dl.blocks[0].by_network.values().sum();
            if had > 0 && had != size {
                let mut left = size;
                let last = dl.blocks[0].by_network.len();
                for (i, bytes) in dl.blocks[0].by_network.values_mut().enumerate() {
                    *bytes = if i + 1 == last { left } else { (*bytes as u128 * size as u128 / had as u128) as u64 };
                    left = left.saturating_sub(*bytes);
                }
            }
        }
        save_state(inner);
        die("noted");
        // Closed first: some Windows drives won't put a file in the place of an open one.
        drop(ctx);
        move_file(&joined, &part).map_err(|e| format!("Couldn't move the finished file into place: {e}"))?;
        die("moved");
        return place(inner, handle, &part, path);
    }
    if total.is_none() {
        // Its size is whatever arrived.
        ctx.file.set_len(downloaded).map_err(|e| format!("Couldn't finish the file: {e}"))?;
        lock(handle).total = Some(downloaded);
        // Noted down now: without its size, a crash right after would download it all again.
        save_state(inner);
    }
    place(inner, handle, &part, path)
}

/// Reads the playlist of a video in pieces and fills in what is to be fetched: every network
/// asks for itself, since the addresses can be tied to the one that asked, and all of them share
/// the pieces out. Gives back the address and name of a video that is one plain file after all.
#[allow(clippy::too_many_arguments)]
async fn read_pieces(inner: &Arc<Inner>, cancel: &CancellationToken, networks: &[NetRt], link: &str, name: Option<String>, probed: &mut Option<crate::probe::Probe>, segments: &mut Vec<Segment>, layout: &mut Option<crate::hls::Layout>) -> Result<Option<(String, String)>, String> {
    use crate::hls::{Found, Layout};
    let prefs = *lock(&inner.video_prefs);
    let mut asks: futures_util::stream::FuturesUnordered<_> = networks.iter().enumerate().map(|(i, n)| async move { (i, crate::hls::open(&n.client, link, prefs).await) }).collect();
    let mut best: Option<crate::hls::Stream> = None;
    let mut why = None;
    let mut told: Vec<Option<crate::hls::Stream>> = networks.iter().map(|_| None).collect();
    let mut until = tokio::time::Instant::now() + SILENT_AFTER * 2;
    loop {
        let answer = tokio::select! {
            _ = cancel.cancelled() => return Err("Stopped".to_string()),
            answer = tokio::time::timeout_at(until, futures_util::StreamExt::next(&mut asks)) => answer,
        };
        let Ok(Some((index, answer))) = answer else { break };
        // Once one network has its answer, a slow one doesn't hold the others up for long.
        let grace = Duration::from_secs(if answer.is_ok() { 3 } else { 8 });
        until = until.min(tokio::time::Instant::now() + grace);
        match answer {
            Ok(Found::Whole(url, name)) => return Ok(Some((url, name))),
            Ok(Found::Pieces(stream)) => {
                // A site can offer networks different sizes: the sharpest is the one to get.
                if best.as_ref().is_none_or(|b| stream.sharp > b.sharp) {
                    best = Some(stream.clone());
                }
                told[index] = Some(stream);
            }
            // The first to say no is the site itself; a network that fails takes longer.
            Err(error) => {
                why.get_or_insert(error);
            }
        }
    }
    drop(asks);
    let best = best.ok_or_else(|| why.unwrap_or_else(|| "The server didn't answer".to_string()))?;
    // A network that got no answer, or another cut of the video, tries the addresses of the best one.
    let told: Vec<(reqwest::Client, crate::hls::Stream)> = networks.iter().zip(told).map(|(n, s)| (n.client.clone(), s.filter(|s| s.same(&best)).unwrap_or_else(|| best.clone()))).collect();
    let sizes = tokio::select! {
        _ = cancel.cancelled() => return Err("Stopped".to_string()),
        sizes = crate::hls::measure(&told) => sizes?,
    };
    let laid = Layout::new(&told[0].1, &sizes, prefs)?;
    *segments = laid
        .stretches
        .iter()
        .map(|s| Segment { start: s.start, len: s.len, from: s.from, whole: s.whole, entire: s.entire, urls: networks.iter().zip(&told).map(|(n, (_, stream))| (n.id.clone(), stream.groups[s.piece.0][s.piece.1].url.clone())).collect() })
        .collect();
    let stem: String = name.unwrap_or(best.name).chars().take(140).collect();
    *probed = Some(crate::probe::Probe {
        html: false,
        final_url: link.to_string(),
        total_bytes: Some(laid.total),
        splittable: true,
        file_name: crate::probe::sanitize_file_name(&format!("{stem}.{}", laid.extension())),
        validator: Some(laid.mark()),
    });
    *layout = Some(laid);
    Ok(None)
}

/// The mark, kept where a server's validator goes, of a video whose pieces are already joined.
const JOINED: &str = "bg:joined";

/// A test hook: with BG_DIE set to `at`, the app stops dead here, as in a crash, so what the
/// next start makes of the half-done work can be checked.
fn die(at: &str) {
    if std::env::var("BG_DIE").is_ok_and(|v| v == at) {
        std::process::abort();
    }
}

/// Renames a file. On Windows a virus scanner often holds a fresh file for a moment, which
/// refuses the move: it is tried again for two seconds before that counts as a failure.
fn move_file(from: &Path, to: &Path) -> std::io::Result<()> {
    for _ in 0..if cfg!(windows) { 20 } else { 0 } {
        match std::fs::rename(from, to) {
            // Access denied, or in use by another program.
            Err(e) if matches!(e.raw_os_error(), Some(5 | 32)) => std::thread::sleep(Duration::from_millis(100)),
            done => return done,
        }
    }
    std::fs::rename(from, to)
}

/// Gives the finished part its real name.
fn place(inner: &Arc<Inner>, handle: &DlHandle, part: &Path, path: PathBuf) -> Result<(), String> {
    let others = |inner: &Inner| -> Vec<PathBuf> {
        let id = lock(handle).id;
        let handles: Vec<DlHandle> = lock(&inner.state).downloads.clone();
        handles.iter().filter_map(|h| { let d = lock(h); (d.id != id && !d.path.as_os_str().is_empty()).then(|| d.path.clone()) }).collect()
    };
    // Someone may have made a file of this name while it downloaded.
    let path = if path.exists() {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("download").to_string();
        // Not a name another download on the list still points to, even if that file has gone.
        let fresh = unique_path(path.parent().unwrap_or(Path::new(".")), &name, &others(inner));
        {
            let mut dl = lock(handle);
            dl.file_name = fresh.file_name().and_then(|n| n.to_str()).unwrap_or(&name).to_string();
            dl.path = fresh.clone();
        }
        // The part takes the new name first and that is noted down before the last move: after
        // a crash in between, the list points at this part, not at the other file of the old name.
        let moved = part_path(&fresh);
        move_file(part, &moved).map_err(|e| format!("Couldn't move the finished file into place: {e}"))?;
        save_state(inner);
        return move_file(&moved, &fresh).map_err(|e| format!("Couldn't move the finished file into place: {e}"));
    } else {
        path
    };
    move_file(part, &path).map_err(|e| format!("Couldn't move the finished file into place: {e}"))
}

/// Whether a link is a torrent: a magnet link, or a .torrent file (on the web or on this computer).
/// The link for a torrent file on this computer, as [`Engine::add`] takes it; `None` if the
/// file isn't a torrent.
pub fn torrent_file_link(path: &Path) -> Option<String> {
    let torrent = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("torrent"));
    url::Url::from_file_path(path).ok().filter(|_| torrent).map(String::from)
}

pub fn torrent_link(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("magnet:") || lower.split(['?', '#']).next().is_some_and(|path| path.ends_with(".torrent"))
}

/// Tells the relay a torrent's peer list is gone, however its run ends.
struct OwnPort(Arc<crate::relay::Relay>, u16);
impl Drop for OwnPort {
    fn drop(&mut self) {
        self.0.allow_own(self.1, false);
    }
}

/// Downloads a torrent with the librqbit engine. As Plexo does with its torrent library: every
/// peer connection is pinned to one of the networks in use (through `relay`), and nothing is
/// announced on the local network. Peers are looked for through each of the networks (see
/// `trackers`). It stops when it is done, unless finished torrents are to be shared.
async fn run_torrent(inner: &Arc<Inner>, handle: &DlHandle, cancel: &CancellationToken, networks: &[NetRt], url: &str) -> Result<(), String> {
    use librqbit::{AddTorrent, AddTorrentOptions, ConnectionOptions, Session, SessionOptions};
    let cancelled = || "Stopped".to_string();
    // One that has its place already stays there, whatever folder new downloads go to by now.
    let placed = {
        let dl = lock(handle);
        dl.path.parent().filter(|_| dl.path.file_name().is_some_and(|n| n.to_string_lossy() == dl.file_name)).map(Path::to_path_buf)
    };
    let fresh = placed.is_none();
    let dir = placed.unwrap_or_else(|| lock(&inner.download_dir).clone());
    let key = dir.display().to_string();
    let (session, relay) = {
        let mut sessions = inner.torrents.lock().await;
        match sessions.get(&key) {
            Some(pair) => pair.clone(),
            None => {
                let relay = Arc::new(crate::relay::Relay::start(inner.limit.clone()).await.map_err(|e| format!("The torrent engine couldn't start: {e}"))?);
                let options = SessionOptions {
                    // Peers are looked for by `trackers`, over every network.
                    dht: None,
                    connect: Some(ConnectionOptions { proxy_url: Some(format!("socks5://127.0.0.1:{}", relay.port)), enable_tcp: true, peer_opts: None }),
                    persistence: None,
                    fastresume: false,
                    disable_local_service_discovery: true,
                    client_name_and_version: Some("BandwidthGoblin".to_string()),
                    ..Default::default()
                };
                let session = Session::new_with_opts(dir.clone(), options).await.map_err(|e| format!("The torrent engine couldn't start: {e:#}"))?;
                sessions.insert(key, (session.clone(), relay.clone()));
                (session, relay)
            }
        }
    };
    // Peers are found and reached through the networks in use now.
    let ways: Vec<crate::trackers::Way> = {
        let state = lock(&inner.state);
        networks
            .iter()
            .map(|n| crate::trackers::Way {
                route: crate::relay::Route { id: n.id.clone(), address: state.networks.iter().find(|known| known.id == n.id).map(|known| known.address), counter: n.counter.clone(), sent: n.sent.clone(), closed: n.over.clone() },
                client: n.client.clone(),
            })
            .collect()
    };
    relay.set_routes(ways.iter().map(|way| way.route.clone()).collect());
    let client = &networks[0].client;
    let lower = url.to_ascii_lowercase();
    let file: Option<Vec<u8>> = if lower.starts_with("magnet:") {
        None
    } else if lower.starts_with("file:") {
        let path = url::Url::parse(url).ok().and_then(|u| u.to_file_path().ok()).ok_or("That torrent file's place couldn't be read")?;
        Some(tokio::fs::read(&path).await.map_err(|e| format!("The torrent file couldn't be opened: {e}"))?)
    } else {
        let failed = |e: reqwest::Error| format!("The torrent file couldn't be fetched: {}", describe(&e));
        let fetched = async {
            let mut response = client.get(url).timeout(Duration::from_secs(60)).send().await.map_err(failed)?;
            if !response.status().is_success() {
                return Err(format!("The torrent file couldn't be fetched: {}", status_message(response.status())));
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(failed)? {
                bytes.extend_from_slice(&chunk);
                if bytes.len() > MOST_TORRENT_FILE {
                    return Err("That file is too big to be a torrent file".to_string());
                }
            }
            Ok(bytes)
        };
        Some(tokio::select! {
            _ = cancel.cancelled() => return Err(cancelled()),
            fetched = fetched => fetched?,
        })
    };
    let unreadable = || "That isn't a torrent file this app can read".to_string();
    let described = match &file {
        Some(bytes) => crate::trackers::describe_file(bytes).ok_or_else(unreadable)?,
        None => crate::trackers::describe_magnet(url),
    };
    let search = crate::trackers::PeerSearch::start(ways, described, inner.dht_nodes.clone()).await.map_err(|e| format!("The torrent engine couldn't start: {e}"))?;
    relay.allow_own(search.port, true);
    let _own_port = OwnPort(relay.clone(), search.port);
    // The library is told of one tracker only: the search's own.
    let source = match &file {
        Some(bytes) => AddTorrent::from_bytes(crate::trackers::file_with(bytes, &search.link).ok_or_else(unreadable)?),
        None => AddTorrent::from_url(crate::trackers::magnet_with(url, &search.link)),
    };
    // Finding a magnet link's details can take a while, or forever when nobody has the torrent.
    let mut applied = lock(handle).chosen.clone();
    // What is in it comes first, before anything is written: that decides where it goes.
    let listed = tokio::select! {
        _ = cancel.cancelled() => return Err(cancelled()),
        listed = session.add_torrent(source, Some(AddTorrentOptions { list_only: true, ..Default::default() })) => listed.map_err(|e| format!("The torrent couldn't be started: {e:#}"))?,
    };
    let librqbit::AddTorrentResponse::ListOnly(listed) = listed else { return Err("The torrent couldn't be started".to_string()) };
    let inside: Vec<(String, u64, u64)> = listed.info.iter_file_details().map(|f| (f.filename.to_pathbuf().to_string_lossy().into_owned(), f.len, 0)).collect();
    let folder = {
        // The list stays locked until this torrent has its place, or two could both take it.
        let state = lock(&inner.state);
        let taken: Vec<PathBuf> = state.downloads.iter().filter(|other| !Arc::ptr_eq(other, handle)).map(|other| lock(other).path.clone()).collect();
        let mut dl = lock(handle);
        if fresh {
            // Never over something that is there already, whoever's it is.
            let place = match &inside[..] {
                [(name, ..)] => {
                    let top = Path::new(name).iter().next().map_or_else(|| dir.join("Torrent"), |first| dir.join(first));
                    let free = top.symlink_metadata().is_err() && unique_folder(&dir, &top.file_name().unwrap_or_default().to_string_lossy(), 0, &taken) == top;
                    if free { top } else { unique_folder(&dir, &Path::new(name).file_stem().unwrap_or_default().to_string_lossy(), 1, &taken) }
                }
                _ => {
                    let name = listed.output_folder.strip_prefix(&dir).ok().and_then(|n| n.to_str()).filter(|n| !n.is_empty()).unwrap_or("Torrent");
                    unique_folder(&dir, &crate::probe::sanitize_file_name(name), 0, &taken)
                }
            };
            dl.path = match &inside[..] {
                // A single file goes into the download folder, or into a folder of its own there.
                [(name, ..)] if dir.join(name).starts_with(&place) => dir.join(name),
                [(name, ..)] => place.join(name),
                _ => place.clone(),
            };
            dl.file_name = dl.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            dl.place = Some(place);
        }
        if dl.files.len() != inside.len() {
            dl.files = inside;
        }
        torrent_folder(&dl.path, &dl.files)
    };
    save_state(inner);
    let whole = crate::trackers::file_with(&listed.torrent_bytes, &search.link).ok_or_else(unreadable)?;
    let options = AddTorrentOptions {
        overwrite: true,
        only_files: applied.clone().or(listed.only_files),
        output_folder: Some(folder.to_string_lossy().into_owned()),
        initial_peers: Some(listed.seen_peers),
        ..Default::default()
    };
    let added = tokio::select! {
        _ = cancel.cancelled() => return Err(cancelled()),
        added = session.add_torrent(AddTorrent::from_bytes(whole), Some(options)) => added.map_err(|e| format!("The torrent couldn't be started: {e:#}"))?,
    };
    // Two entries on one torrent would stop each other's when either is paused or removed.
    if matches!(added, librqbit::AddTorrentResponse::AlreadyManaged(..)) {
        if fresh {
            let mut dl = lock(handle);
            (dl.path, dl.place, dl.files) = (PathBuf::new(), None, Vec::new());
        }
        return Err("This torrent is on the list already".to_string());
    }
    let torrent = added.into_handle().ok_or("The torrent couldn't be started")?;
    if torrent.with_metadata(|m| m.info.info().private).unwrap_or(false) {
        search.set_private();
    }
    let sent_before = lock(handle).uploaded;
    // What came from peers now, beyond what was on the disk already.
    let mut fetched = 0;
    let first = networks[0].id.clone();
    let mut last: Option<(u64, Instant)> = None;
    let mut seen = relay.carried();
    // What each network brought, carried over from an earlier run when it still adds up.
    let mut by: std::collections::BTreeMap<String, u64> = lock(handle).blocks.first().map(|b| b.by_network.clone()).unwrap_or_default();
    let mut names: Vec<(String, u64)> = Vec::new();
    loop {
        if networks.iter().all(|n| n.over.load(Ordering::Relaxed)) {
            let _ = session.delete(torrent.id().into(), false).await;
            return Err(ALL_AT_LIMIT.to_string());
        }
        // A changed choice of files is passed on.
        let wanted = lock(handle).chosen.clone();
        if wanted != applied && !names.is_empty() {
            let set: std::collections::HashSet<usize> = wanted.clone().unwrap_or_else(|| (0..names.len()).collect()).into_iter().collect();
            if let Err(e) = session.update_only_files(&torrent, &set).await {
                lock(handle).chosen = applied.clone();
                eprintln!("torrent files: {e:#}");
            } else {
                applied = wanted;
            }
        }
        let stats = torrent.stats();
        if let Some(error) = stats.error {
            let _ = session.delete(torrent.id().into(), false).await;
            return Err(format!("The torrent stopped: {error}"));
        }
        if names.is_empty() {
            if let Ok(found) = torrent.with_metadata(|m| m.file_infos.iter().map(|f| (f.relative_filename.to_string_lossy().into_owned(), f.len)).collect::<Vec<_>>()) {
                names = found;
            }
        }
        let (total, have) = (stats.total_bytes, stats.progress_bytes.min(stats.total_bytes));
        if let Some(live) = &stats.live {
            fetched = live.snapshot.downloaded_and_checked_bytes;
            search.progress(fetched, total - have, stats.uploaded_bytes);
        }
        // This tick's bytes go to the networks in the shares the relay saw them arrive.
        let now = relay.carried();
        let arrived: Vec<(String, u64)> = now.iter().map(|(id, bytes)| (id.clone(), bytes.saturating_sub(seen.get(id).copied().unwrap_or(0)))).filter(|(_, bytes)| *bytes > 0).collect();
        seen = now;
        let known: u64 = by.values().sum();
        if known > have {
            by.clear();
        }
        let mut gained = have.saturating_sub(by.values().sum());
        if last.is_none() || arrived.is_empty() {
            // Found on disk, or nothing seen arriving: it can't be told apart by network.
            *by.entry(first.clone()).or_default() += gained;
        } else {
            let all: u64 = arrived.iter().map(|(_, bytes)| bytes).sum();
            let whole = gained;
            for (i, (id, bytes)) in arrived.iter().enumerate() {
                let share = if i + 1 == arrived.len() { gained } else { (whole as u128 * *bytes as u128 / all as u128) as u64 };
                *by.entry(id.clone()).or_default() += share;
                gained -= share;
            }
        }
        {
            let mut dl = lock(handle);
            dl.total = (total > 0).then_some(total);
            dl.splittable = false;
            if dl.status == Status::Starting && total > 0 {
                dl.status = Status::Downloading;
            }
            dl.peers = stats.live.as_ref().map(|live| live.snapshot.peer_stats.live as u32);
            dl.uploaded = dl.uploaded.max(sent_before + stats.uploaded_bytes);
            dl.files = names.iter().enumerate().map(|(i, (name, size))| (name.clone(), *size, stats.file_progress.get(i).copied().unwrap_or(0).min(*size))).collect();
            // What was already on disk is not speed: only what arrives after the first look counts.
            if let Some((before, at)) = last {
                let instant = have.saturating_sub(before) as f64 / at.elapsed().as_secs_f64().max(0.05);
                dl.speed = if dl.speed == 0.0 { instant } else { dl.speed * 0.75 + instant * 0.25 };
            }
            let done = total > 0 && stats.finished;
            dl.blocks = vec![Block {
                index: 0,
                start: 0,
                end: (total > 0).then(|| total - 1),
                status: if done { BlockStatus::Completed } else { BlockStatus::Downloading },
                downloaded: have,
                by_network: by.clone(),
            }];
        }
        last = Some((have, Instant::now()));
        lock(&inner.state).dirty = true;
        wake(inner);
        if total > 0 && stats.finished {
            break;
        }
        tokio::select! {
            _ = cancel.cancelled() => {
                // The files stay: starting it again checks them and carries on.
                let _ = session.delete(torrent.id().into(), false).await;
                return Err(cancelled());
            }
            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
        }
    }
    let share = inner.seeding.load(Ordering::Relaxed);
    search.finished(fetched > 0, share);
    if share {
        seed(inner, handle, cancel, networks, &torrent, &search, sent_before, fetched).await;
    }
    let _ = session.delete(torrent.id().into(), false).await;
    Ok(())
}

/// Shares a finished torrent until as much was sent as was downloaded, sharing is turned off,
/// or it is stopped. The download counts as completed meanwhile and holds up no other. Only
/// peers we can connect to are served: nothing listens for incoming connections.
#[allow(clippy::too_many_arguments)]
async fn seed(inner: &Arc<Inner>, handle: &DlHandle, cancel: &CancellationToken, networks: &[NetRt], torrent: &Arc<librqbit::ManagedTorrent>, search: &crate::trackers::PeerSearch, sent_before: u64, fetched: u64) {
    {
        let mut dl = lock(handle);
        // Paused or taken off the list in the very last moment.
        if !dl.status.is_active() {
            return;
        }
        dl.status = Status::Completed;
        dl.speed = 0.0;
        dl.seeding = true;
    }
    pump(inner);
    loop {
        let stats = torrent.stats();
        let sent = sent_before + stats.uploaded_bytes;
        search.progress(fetched, 0, stats.uploaded_bytes);
        {
            let mut dl = lock(handle);
            dl.uploaded = dl.uploaded.max(sent);
            dl.peers = stats.live.as_ref().map(|live| live.snapshot.peer_stats.live);
        }
        lock(&inner.state).dirty = true;
        wake(inner);
        if sent >= stats.total_bytes || stats.error.is_some() || !inner.seeding.load(Ordering::Relaxed) || networks.iter().all(|n| n.over.load(Ordering::Relaxed)) {
            break;
        }
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
        }
    }
    lock(handle).seeding = false;
}

fn status_message(status: StatusCode) -> String {
    match status.as_u16() {
        404 | 410 => "The file isn't there any more (the link may have expired)".to_string(),
        401 | 403 => "The server refused access to this link".to_string(),
        429 | 503 => crate::net::busy_message("The server"),
        _ => format!("The server answered {status}"),
    }
}

fn spawn_stream(ctx: &Arc<RunCtx>, dl: &mut Dl, networks: &Arc<Vec<NetRt>>, index: usize, tasks: &mut tokio::task::JoinSet<()>) {
    let rt = dl.rt.as_mut().expect("a running download");
    let id = rt.next_stream_id;
    rt.next_stream_id += 1;
    rt.streams.push(StreamRt {
        id,
        network_id: networks[index].id.clone(),
        idle: true,
        speed: 0.0,
        last_block_speed: None,
        answered: false,
        refused: false,
        tick_bytes: 0,
        retiring: false,
    });
    tasks.spawn(stream_loop(ctx.clone(), networks.clone(), index, id));
}

struct Claimed {
    block: usize,
    kind: WorkKind,
    /// The file offset of the block's first byte.
    block_start: u64,
    /// Where in the block this attempt starts.
    offset: u64,
    /// The block's length, if known.
    len: Option<u64>,
}

/// One connection's life: take a block, fetch it, repeat.
async fn stream_loop(ctx: Arc<RunCtx>, networks: Arc<Vec<NetRt>>, index: usize, id: u64) {
    let network = &networks[index];
    let mut failures = 0u32;
    loop {
        if ctx.cancel.is_cancelled() {
            return;
        }
        let claimed = {
            let mut guard = lock(&ctx.dl);
            let dl = &mut *guard;
            let Some(rt) = dl.rt.as_mut() else { return };
            let Some(position) = rt.streams.iter().position(|s| s.id == id) else { return };
            if rt.streams[position].retiring {
                rt.streams.remove(position);
                return;
            }
            rt.streams[position].idle = true;
            // The server asked this network to wait: no new request until then.
            let held = rt.hold_until.get(&network.id).is_some_and(|until| Instant::now() < *until) || network.over.load(Ordering::Relaxed);
            let views: Vec<StreamView> = rt
                .streams
                .iter()
                .map(|s| {
                    // A stream told to wait can't take work, so it isn't free for it either.
                    let waits = rt.hold_until.get(&s.network_id).is_some_and(|until| Instant::now() < *until);
                    StreamView { id: s.id, network_id: s.network_id.clone(), idle: s.idle && !waits, speed: s.speed }
                })
                .collect();
            let state = SchedulerState {
                blocks: &dl.blocks,
                streams: &views,
                attempts: &rt.attempts,
                avoid: &rt.avoid,
                hedges_used: &rt.hedges_used,
            };
            let who = Requester { id, network_id: network.id.clone(), speed: rt.streams[position].last_block_speed };
            let now = ctx.started.elapsed().as_millis() as u64;
            let work = if held { None } else { pick_work(&state, &who, now, &ctx.policy) };
            work.map(|work| {
                let block = &mut dl.blocks[work.block];
                if !ctx.splittable {
                    // No Range request is sent for these, so the server starts at byte 0 again:
                    // what an earlier attempt wrote is thrown away rather than written after.
                    retract_block(block, 0, None);
                }
                block.status = BlockStatus::Downloading;
                rt.streams[position].idle = false;
                rt.attempts.entry(work.block).or_default().push(AttemptView {
                    kind: work.kind,
                    stream_id: id,
                    network_id: network.id.clone(),
                    started_at: now,
                });
                if work.kind == WorkKind::Hedge {
                    *rt.hedges_used.entry(work.block).or_default() += 1;
                }
                Claimed { block: work.block, kind: work.kind, block_start: block.start, offset: block.downloaded, len: block.len() }
            })
        };

        let Some(claimed) = claimed else {
            // Nothing to take for now: wait until a block frees up or the download ends.
            tokio::select! {
                _ = ctx.cancel.cancelled() => return,
                _ = ctx.work.notified() => {}
                _ = tokio::time::sleep(Duration::from_millis(500)) => {}
            }
            continue;
        };

        let began = Instant::now();
        let mut received = 0u64;
        let outcome = fetch(&ctx, network, id, &claimed, &mut received).await;

        if std::env::var_os("BG_LOG").is_some() {
            let what = match &outcome {
                Outcome::Done => "done".to_string(),
                Outcome::Lost => "lost the race".to_string(),
                Outcome::Cancelled => "cancelled".to_string(),
                Outcome::Refused(m, wait) => format!("refused: {m} (retry after {wait:?})"),
                Outcome::Fatal(m) => format!("fatal: {m}"),
                Outcome::Failed(m) => format!("failed: {m}"),
            };
            eprintln!(
                "[{:>7.2}s] stream {id} on {} block {} from {} ({:?}): {what} after {received} bytes in {:.2}s",
                ctx.started.elapsed().as_secs_f64(), network.id, claimed.block, claimed.offset, claimed.kind, began.elapsed().as_secs_f64()
            );
        }
        let mut backoff = None;
        {
            let mut guard = lock(&ctx.dl);
            let dl = &mut *guard;
            let Some(rt) = dl.rt.as_mut() else { return };
            if let Some(attempts) = rt.attempts.get_mut(&claimed.block) {
                attempts.retain(|a| a.stream_id != id);
                if attempts.is_empty() {
                    rt.attempts.remove(&claimed.block);
                }
            }
            let block = &mut dl.blocks[claimed.block];
            // Nobody left on it: back to the queue, keeping what it has.
            if block.status == BlockStatus::Downloading && !rt.attempts.contains_key(&claimed.block) {
                block.status = BlockStatus::Pending;
            }
            let stream = rt.streams.iter_mut().find(|s| s.id == id);
            match &outcome {
                Outcome::Done => {
                    failures = 0;
                    rt.avoid.remove(&claimed.block);
                    let secs = began.elapsed().as_secs_f64();
                    if let (Some(stream), true) = (stream, secs > 0.0 && received > 0) {
                        stream.last_block_speed = Some(received as f64 / secs);
                    }
                }
                Outcome::Lost | Outcome::Cancelled => {}
                Outcome::Refused(message, _) | Outcome::Failed(message) | Outcome::Fatal(message) => {
                    failures += 1;
                    rt.last_error = Some(message.clone());
                    if matches!(outcome, Outcome::Fatal(_)) {
                        rt.fatal = Some(message.clone());
                    }
                    if received == 0 {
                        rt.avoid.insert(claimed.block, network.id.clone());
                    }
                    // Doubling from RETRY_BASE, so a server that is down isn't hammered; with ±20%
                    // jitter, so streams that failed together don't all come back at one instant.
                    let exact = RETRY_BASE.saturating_mul(1 << (failures - 1).min(8)).min(RETRY_MAX);
                    let jitter = 0.8 + 0.4 * ((id.wrapping_mul(2654435761) ^ began.elapsed().subsec_nanos() as u64) % 1000) as f64 / 1000.0;
                    let mut wait = exact.mul_f64(jitter);
                    if let Outcome::Refused(_, asked) = &outcome {
                        if let Some(stream) = stream {
                            stream.refused = true;
                        }
                        // What the server asked for holds for every stream of this network.
                        if let Some(asked) = asked {
                            let until = Instant::now() + (*asked).min(RETRY_AFTER_MAX);
                            let hold = rt.hold_until.entry(network.id.clone()).or_insert(until);
                            *hold = (*hold).max(until);
                            wait = wait.max((*asked).min(RETRY_AFTER_MAX));
                        }
                    }
                    backoff = Some(wait);
                }
            }
        }
        ctx.work.notify_waiters();

        if let Some(wait) = backoff {
            tokio::select! {
                _ = ctx.cancel.cancelled() => return,
                _ = tokio::time::sleep(wait) => {}
            }
        }
    }
}

/// Fetches one attempt's bytes into the file, moving its block's frontier as they land.
/// How one request ended: for good, or at the end of a segment with more of the block to
/// fetch from the next one (from this position in the block).
enum Step {
    End(Outcome),
    Further(u64),
}

async fn fetch(ctx: &RunCtx, network: &NetRt, stream_id: u64, claimed: &Claimed, received: &mut u64) -> Outcome {
    let mut offset = claimed.offset;
    loop {
        match fetch_part(ctx, network, stream_id, claimed, offset, received).await {
            Step::End(outcome) => return outcome,
            Step::Further(position) => offset = position,
        }
    }
}

async fn fetch_part(ctx: &RunCtx, network: &NetRt, stream_id: u64, claimed: &Claimed, offset: u64, received: &mut u64) -> Step {
    let start = claimed.block_start + offset;
    let stale = ctx.stale.load(std::sync::atomic::Ordering::Relaxed);
    // Within a segment, the request goes to that segment's address and counts from its start.
    let segment = ctx.segments.iter().find(|s| start >= s.start && start < s.start + s.len);
    // `ask` is where the wanted bytes start in the file at `address`.
    let (address, ask, whole) = match segment {
        Some(s) => match s.urls.get(&network.id) {
            Some(address) => (address, start - s.start + s.from, Some(s.whole)),
            None => return Step::End(Outcome::Refused("This network has no address for the video".to_string(), None)),
        },
        None => (if stale { &ctx.url } else { &ctx.final_url }, start, None),
    };
    // Where in the block this request stops: the block's end, or the segment's if sooner.
    let limit = match (claimed.len, segment) {
        (Some(len), Some(s)) => Some(len.min(s.start + s.len - claimed.block_start)),
        (len, _) => len,
    };
    let mut request = network.client.get(address).header(ACCEPT_ENCODING, "identity");
    if ctx.splittable {
        let entire = segment.is_some_and(|s| s.entire);
        let end = claimed.block_start + limit.expect("a splittable file's blocks have lengths") - 1;
        if !entire {
            request = request.header(RANGE, format!("bytes={}-{}", ask, ask + (end - start)));
        }
        if let Some(etag) = &ctx.etag {
            request = request.header(reqwest::header::IF_RANGE, etag);
        }
    }
    let response = tokio::select! {
        _ = ctx.cancel.cancelled() => return Step::End(Outcome::Cancelled),
        answer = tokio::time::timeout(SILENT_AFTER, request.send()) => match answer {
            Err(_) => return Step::End(Outcome::Failed("The server didn't answer".to_string())),
            Ok(Err(error)) => return Step::End(Outcome::Failed(describe(&error))),
            Ok(Ok(response)) => response,
        },
    };
    let status = response.status();
    match status.as_u16() {
        503 | 429 | 403 => {
            // A refusal from the address the link led to: go back through the link next time.
            if status.as_u16() == 403 && ctx.final_url != ctx.url {
                ctx.stale.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            // Retry-After in seconds; the HTTP-date form is rare and falls back to the backoff.
            let asked = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
                .map(Duration::from_secs);
            return Step::End(Outcome::Refused(status_message(status), asked));
        }
        404 | 410 | 401 => return Step::End(Outcome::Fatal(status_message(status))),
        _ if !status.is_success() => return Step::End(Outcome::Failed(status_message(status))),
        _ => {}
    }
    // Bytes to pass over before the wanted ones.
    let mut skip = 0u64;
    if ctx.splittable {
        // Anything but the range asked for would put the wrong bytes in the file.
        let range = response.headers().get(CONTENT_RANGE).and_then(|v| v.to_str().ok()).and_then(parse_content_range);
        let expected_total = lock(&ctx.dl).total;
        match range {
            Some((from, total)) if status == StatusCode::PARTIAL_CONTENT && from == ask => {
                if total.is_some() && total != whole.or(expected_total) {
                    return Step::End(Outcome::Fatal("The file changed on the server while it was downloading".to_string()));
                }
            }
            // A piece that comes whole: what is already there is passed over.
            _ if status == StatusCode::OK && whole.is_some() && response.content_length().is_none_or(|l| Some(l) == whole) => skip = ask,
            _ => return Step::End(Outcome::Failed("The server stopped answering range requests".to_string())),
        }
    }

    let mut response = response;
    let mut position = offset;
    loop {
        let chunk = tokio::select! {
            _ = ctx.cancel.cancelled() => return Step::End(Outcome::Cancelled),
            chunk = tokio::time::timeout(SILENT_AFTER, response.chunk()) => match chunk {
                Err(_) => return Step::End(Outcome::Failed("The connection went quiet".to_string())),
                Ok(Err(error)) => return Step::End(Outcome::Failed(describe(&error))),
                Ok(Ok(chunk)) => chunk,
            },
        };
        let Some(mut chunk) = chunk else {
            // The body ended. With a known length that is only right at the block's end.
            return Step::End(match limit {
                Some(limit) if position < limit => Outcome::Failed("The connection closed early".to_string()),
                Some(_) => Outcome::Done,
                None => {
                    lock(&ctx.dl).blocks[claimed.block].status = BlockStatus::Completed;
                    Outcome::Done
                }
            });
        };
        if skip > 0 {
            let passed = skip.min(chunk.len() as u64);
            skip -= passed;
            network.counter.fetch_add(passed, Ordering::Relaxed);
            tokio::select! {
                _ = ctx.cancel.cancelled() => return Step::End(Outcome::Cancelled),
                _ = ctx.inner.limit.throttle(passed) => {}
            }
            chunk = chunk.split_off(passed as usize);
        }
        if let Some(limit) = limit {
            chunk.truncate((limit - position).min(chunk.len() as u64) as usize);
        }
        if chunk.is_empty() {
            continue;
        }
        tokio::select! {
            _ = ctx.cancel.cancelled() => return Step::End(Outcome::Cancelled),
            _ = ctx.inner.limit.throttle(chunk.len() as u64) => {}
        }
        if let Err(error) = write_all_at(&ctx.file, &chunk, claimed.block_start + position) {
            return Step::End(Outcome::Fatal(format!("Couldn't write to the file: {error}")));
        }
        position += chunk.len() as u64;
        *received += chunk.len() as u64;

        let mut guard = lock(&ctx.dl);
        let dl = &mut *guard;
        let block = &mut dl.blocks[claimed.block];
        if block.status == BlockStatus::Completed {
            return Step::End(Outcome::Lost);
        }
        let gained = advance_block(block, &network.id, position);
        let complete = Some(block.downloaded) == block.len();
        if complete {
            block.status = BlockStatus::Completed;
        }
        dl.tick_gained += gained;
        network.counter.fetch_add(gained, Ordering::Relaxed);
        if let Some(rt) = dl.rt.as_mut() {
            if gained > 0 {
                rt.last_gain = Instant::now();
                rt.last_error = None;
            }
            if let Some(stream) = rt.streams.iter_mut().find(|s| s.id == stream_id) {
                stream.answered = true;
                stream.tick_bytes += chunk.len() as u64;
            }
        }
        if complete {
            return Step::End(Outcome::Done);
        }
        if limit.is_some_and(|limit| position >= limit) {
            // The segment ends inside this block: the rest comes from the next one.
            drop(guard);
            return Step::Further(position);
        }
    }
}

/// "bytes 100-199/1000" → (100, Some(1000)); the total is `None` for "/*".
fn parse_content_range(value: &str) -> Option<(u64, Option<u64>)> {
    let (range, total) = value.trim().strip_prefix("bytes")?.trim().split_once('/')?;
    let from = range.split_once('-')?.0.trim().parse().ok()?;
    Some((from, total.trim().parse().ok()))
}

#[cfg(unix)]
fn write_all_at(file: &File, bytes: &[u8], offset: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, bytes, offset)
}

#[cfg(windows)]
fn write_all_at(file: &File, mut bytes: &[u8], mut offset: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !bytes.is_empty() {
        let written = file.seek_write(bytes, offset)?;
        bytes = &bytes[written..];
        offset += written as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idle_engine(dir: &Path) -> Engine {
        let engine = Engine::new(EngineConfig { data_dir: dir.join("state"), download_dir: dir.into(), networks: Some(Vec::new()) }).unwrap();
        // Nothing starts: these tests look at the list only.
        engine.inner.shutdown.cancel();
        engine
    }

    #[test]
    fn a_post_started_again_does_not_add_its_pictures_twice() {
        let dir = tempfile::tempdir().unwrap();
        let engine = idle_engine(dir.path());
        let media = |n: u32, sign: &str| crate::social::Media { url: format!("https://i.example/{n}.jpg?sign={sign}"), name: format!("Post ({n})"), ext: "jpg" };
        let first = push_download(&engine.inner, "https://www.instagram.com/p/abc/", "Instagram post".into());
        // The site signs its addresses anew each time it is asked.
        add_rest(&engine.inner, first, vec![media(2, "a"), media(3, "a")]);
        add_rest(&engine.inner, first, vec![media(2, "b"), media(3, "b")]);
        assert_eq!(engine.downloads().len(), 3);
        // The same post added once more by the user is a download of its own.
        let second = push_download(&engine.inner, "https://www.instagram.com/p/abc/", "Instagram post".into());
        add_rest(&engine.inner, second, vec![media(2, "c"), media(3, "c")]);
        assert_eq!(engine.downloads().len(), 6);
    }

    #[test]
    fn a_failed_file_sent_again_by_the_browser_is_tried_again() {
        let dir = tempfile::tempdir().unwrap();
        let engine = idle_engine(dir.path());
        let sent = || vec![crate::bridge::Sent { url: "https://v.example/a.mp4".into(), name: Some("a.mp4".into()) }];
        take_sent(&engine.inner, sent());
        lock(&engine.find(1).unwrap()).status = Status::Failed("gone".into());
        assert_eq!(take_sent(&engine.inner, sent()), 1);
        assert_eq!(engine.downloads().iter().map(|d| d.status.clone()).collect::<Vec<_>>(), [Status::Queued]);
    }

    #[test]
    fn deleting_a_torrent_leaves_other_files_in_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        // The user had a folder of the torrent's name already.
        let folder = dir.path().join("Music");
        std::fs::create_dir_all(folder.join("disc 1")).unwrap();
        for name in ["mine.mp3", "disc 1/a.mp3", "b.mp3"] {
            std::fs::write(folder.join(name), b"x").unwrap();
        }
        let id = {
            let engine = idle_engine(dir.path());
            let id = push_download(&engine.inner, "magnet:?xt=urn:btih:abc", "Music".into());
            let handle = engine.find(id).unwrap();
            let mut dl = lock(&handle);
            dl.path = folder.clone();
            dl.status = Status::Completed;
            dl.files = vec![("disc 1/a.mp3".into(), 1, 1), ("b.mp3".into(), 1, 1)];
            id
        };
        // Also after the app was closed and opened.
        let engine = idle_engine(dir.path());
        engine.remove(id, true);
        assert!(folder.join("mine.mp3").exists(), "the user's own file was deleted");
        assert!(!folder.join("disc 1").exists() && !folder.join("b.mp3").exists());
    }

    #[test]
    fn cancelling_a_torrent_takes_only_what_it_made() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Music (1)");
        std::fs::create_dir_all(folder.join("disc 1")).unwrap();
        for name in ["Music (1)/disc 1/a.mp3", "Music (1)/b.mp3", "old.mp3"] {
            std::fs::write(dir.path().join(name), b"x").unwrap();
        }
        let engine = idle_engine(dir.path());
        let add = |path: PathBuf, place: Option<PathBuf>, files: &[&str]| {
            let id = push_download(&engine.inner, "magnet:?xt=urn:btih:abc", "x".into());
            let handle = engine.find(id).unwrap();
            let mut dl = lock(&handle);
            (dl.path, dl.place, dl.status) = (path, place, Status::Paused);
            dl.files = files.iter().map(|f| (f.to_string(), 9, 1)).collect();
            id
        };
        engine.remove(add(folder.clone(), Some(folder.clone()), &["disc 1/a.mp3", "b.mp3"]), false);
        assert!(!folder.exists());
        // One from before places were noted down may lie over the user's own file.
        engine.remove(add(dir.path().join("old.mp3"), None, &["old.mp3"]), false);
        assert!(dir.path().join("old.mp3").exists());
    }

    #[test]
    fn content_range_is_parsed() {
        assert_eq!(parse_content_range("bytes 100-199/1000"), Some((100, Some(1000))));
        assert_eq!(parse_content_range("bytes 0-0/*"), Some((0, None)));
        assert_eq!(parse_content_range("items 0-1/2"), None);
    }

    #[test]
    fn unique_paths_skip_taken_names() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(unique_path(dir.path(), "a.zip", &[]), dir.path().join("a.zip"));
        std::fs::write(dir.path().join("a.zip"), b"x").unwrap();
        assert_eq!(unique_path(dir.path(), "a.zip", &[]), dir.path().join("a (1).zip"));
        std::fs::write(dir.path().join("a (1).zip.bgpart"), b"x").unwrap();
        assert_eq!(unique_path(dir.path(), "a.zip", &[]), dir.path().join("a (2).zip"));
        assert_eq!(unique_path(dir.path(), "a.zip", &[dir.path().join("a (2).zip")]), dir.path().join("a (3).zip"));
        assert_eq!(unique_path(dir.path(), "noext", &[]), dir.path().join("noext"));
    }
}

//! BandwidthGoblin's download engine, with no UI.
//!
//! A Rust reimplementation of the engine of Plexo by Anmol Kapil
//! (<https://github.com/anmolkapil/plexo>, MIT): the same block plan, scheduler, stream-count
//! rules and saved-progress format ideas, ported from its TypeScript. The desktop app and, later,
//! the Android app are thin shells over this crate.

pub mod concurrency;
pub mod engine;
pub mod hls;
pub mod limit;
pub mod audio;
pub mod bridge;
pub mod mux;
pub mod relay;
pub mod net;
pub mod plan;
pub mod probe;
pub mod progress;
pub mod scheduler;
pub mod social;
pub mod trackers;
pub mod youtube;
#[cfg(windows)]
mod win;

pub use engine::{torrent_file_link, DataPeriod, DownloadId, DownloadView, Engine, FileView, EngineConfig, NetworkView, Status, PART_SUFFIX};
pub use net::{Network, NetworkKind};
pub use youtube::{SoundFormat, VideoPrefs};

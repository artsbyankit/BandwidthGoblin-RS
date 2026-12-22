//! Who should fetch what, decided from a snapshot of the download and nothing else: no I/O and
//! no clock of its own, so every rule can be checked against exact situations.
//!
//! Ported from Plexo's `src/main/download/scheduler.ts` (MIT, Anmol Kapil).
//!
//! A free stream is given one of two kinds of work:
//!
//! - **primary**: a block nobody is fetching. The normal case, and the only one until the queue
//!   runs dry.
//! - **hedge**: a second attempt at a block someone else is fetching too slowly. Only handed out
//!   once no block is left waiting, so it never takes bandwidth from work that still needs
//!   doing. Whichever attempt finishes first wins.
//!
//! Plexo also splits the tail of a slow block between free streams; that isn't ported yet.

use crate::plan::{Block, BlockStatus};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkKind {
    Primary,
    Hedge,
}

#[derive(Debug, Clone)]
pub struct AttemptView {
    pub kind: WorkKind,
    pub stream_id: u64,
    pub network_id: String,
    /// When its request was sent (ms on the caller's clock).
    pub started_at: u64,
}

#[derive(Debug, Clone)]
pub struct StreamView {
    pub id: u64,
    pub network_id: String,
    /// Waiting for work.
    pub idle: bool,
    pub speed: f64,
}

pub struct SchedulerState<'a> {
    pub blocks: &'a [Block],
    pub streams: &'a [StreamView],
    /// Attempts in flight, by block index.
    pub attempts: &'a HashMap<usize, Vec<AttemptView>>,
    /// For a block whose last attempt on some network delivered nothing, that network.
    pub avoid: &'a HashMap<usize, String>,
    /// How many hedges each block has had so far.
    pub hedges_used: &'a HashMap<usize, u32>,
}

#[derive(Debug, Clone, Copy)]
pub struct SchedulerPolicy {
    /// A block is only raced once every attempt at it has been going this long.
    pub hedge_after_ms: u64,
    /// Bounds the duplicate work on a block whose hedges keep failing.
    pub max_hedges_per_block: u32,
    /// What a new request costs before its first byte arrives.
    pub startup_ms: u64,
}

impl Default for SchedulerPolicy {
    fn default() -> Self {
        Self { hedge_after_ms: 4000, max_hedges_per_block: 2, startup_ms: 1000 }
    }
}

#[derive(Debug, Clone)]
pub struct Requester {
    pub id: u64,
    pub network_id: String,
    /// How fast this stream fetched its last block, if it has finished one.
    pub speed: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Work {
    pub kind: WorkKind,
    pub block: usize,
}

fn other_network_free(state: &SchedulerState, network_id: &str) -> bool {
    state.streams.iter().any(|s| s.network_id != network_id && s.idle)
}

/// The first waiting block, except that one whose last attempt on this network delivered nothing
/// is left to another network for as long as a stream there is free to take it. With no other
/// network free the block is taken anyway, so it can never be stranded.
fn next_waiting_block(state: &SchedulerState, network_id: &str) -> Option<usize> {
    let other_free = other_network_free(state, network_id);
    state
        .blocks
        .iter()
        .find(|b| {
            b.status == BlockStatus::Pending
                && !(other_free && state.avoid.get(&b.index).map(String::as_str) == Some(network_id))
        })
        .map(|b| b.index)
}

/// The block most worth another attempt: the one that will be longest yet, if the requester
/// would clearly beat it. A block is as slow as its fastest attempt.
fn next_hedge_target(state: &SchedulerState, who: &Requester, now: u64, policy: &SchedulerPolicy) -> Option<usize> {
    // Only when everything left is already being fetched.
    if state.blocks.iter().any(|b| b.status == BlockStatus::Pending) {
        return None;
    }
    let speed_of = |id: u64| state.streams.iter().find(|s| s.id == id).map_or(0.0, |s| s.speed);

    let mut target = None;
    let mut latest = 0.0_f64;
    for (&index, attempts) in state.attempts {
        let Some(block) = state.blocks.get(index) else { continue };
        let Some(len) = block.len() else { continue };
        if block.status != BlockStatus::Downloading || attempts.is_empty() {
            continue;
        }
        if attempts.iter().any(|a| a.stream_id == who.id) {
            continue;
        }
        if !attempts.iter().any(|a| a.kind == WorkKind::Primary) {
            continue;
        }
        if state.hedges_used.get(&index).copied().unwrap_or(0) >= policy.max_hedges_per_block {
            continue;
        }
        // A network that got nothing from this block won't do better on a second try.
        if state.avoid.get(&index) == Some(&who.network_id) {
            continue;
        }
        // Speeds only mean something once every attempt has been going a while.
        if attempts.iter().any(|a| now.saturating_sub(a.started_at) < policy.hedge_after_ms) {
            continue;
        }
        let remaining = len.saturating_sub(block.downloaded) as f64;
        if remaining <= 0.0 {
            continue;
        }
        // A holder that has gone quiet has no finish time at all.
        let eta = attempts
            .iter()
            .map(|a| {
                let speed = speed_of(a.stream_id);
                if speed > 0.0 { remaining / speed * 1000.0 } else { f64::INFINITY }
            })
            .fold(f64::INFINITY, f64::min);
        // Worth it only if the requester would finish in under half that time. One whose speed
        // isn't known yet races a block that needs at least hedge_after_ms more.
        let worth_it = match who.speed {
            Some(speed) if speed > 0.0 => eta >= 2.0 * (policy.startup_ms as f64 + remaining / speed * 1000.0),
            _ => eta >= policy.hedge_after_ms as f64,
        };
        if !worth_it {
            continue;
        }
        // The holders' network may be what is slow, so a stream on another network gets the
        // first go, unless none of those would take it either.
        let holds = |network: &str| attempts.iter().any(|a| a.network_id == network);
        let other_free = state
            .streams
            .iter()
            .any(|s| !holds(&s.network_id) && s.idle && state.avoid.get(&index) != Some(&s.network_id));
        if holds(&who.network_id) && other_free {
            continue;
        }
        if eta > latest {
            target = Some(index);
            latest = eta;
        }
    }
    target
}

pub fn pick_work(state: &SchedulerState, who: &Requester, now: u64, policy: &SchedulerPolicy) -> Option<Work> {
    if let Some(block) = next_waiting_block(state, &who.network_id) {
        return Some(Work { kind: WorkKind::Primary, block });
    }
    next_hedge_target(state, who, now, policy).map(|block| Work { kind: WorkKind::Hedge, block })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::plan_blocks;

    const MIB: u64 = 1024 * 1024;

    fn stream(id: u64, network: &str, idle: bool, speed: f64) -> StreamView {
        StreamView { id, network_id: network.into(), idle, speed }
    }
    fn who(id: u64, network: &str, speed: Option<f64>) -> Requester {
        Requester { id, network_id: network.into(), speed }
    }
    fn primary(stream_id: u64, network: &str, started_at: u64) -> AttemptView {
        AttemptView { kind: WorkKind::Primary, stream_id, network_id: network.into(), started_at }
    }

    #[test]
    fn waiting_blocks_come_first_in_order() {
        let mut blocks = plan_blocks(3 * MIB, MIB);
        blocks[0].status = BlockStatus::Completed;
        let streams = [stream(1, "wifi", true, 0.0)];
        let (attempts, avoid, hedges) = (HashMap::new(), HashMap::new(), HashMap::new());
        let state = SchedulerState { blocks: &blocks, streams: &streams, attempts: &attempts, avoid: &avoid, hedges_used: &hedges };
        let work = pick_work(&state, &who(1, "wifi", None), 0, &SchedulerPolicy::default());
        assert_eq!(work, Some(Work { kind: WorkKind::Primary, block: 1 }));
    }

    #[test]
    fn a_block_a_network_failed_on_is_left_to_another_free_network() {
        let blocks = plan_blocks(2 * MIB, MIB);
        let avoid = HashMap::from([(0usize, "wifi".to_string())]);
        let (attempts, hedges) = (HashMap::new(), HashMap::new());
        let policy = SchedulerPolicy::default();

        // Another network has a free stream: wifi skips block 0.
        let streams = [stream(1, "wifi", true, 0.0), stream(2, "usb", true, 0.0)];
        let state = SchedulerState { blocks: &blocks, streams: &streams, attempts: &attempts, avoid: &avoid, hedges_used: &hedges };
        assert_eq!(pick_work(&state, &who(1, "wifi", None), 0, &policy).unwrap().block, 1);
        assert_eq!(pick_work(&state, &who(2, "usb", None), 0, &policy).unwrap().block, 0);

        // No other network free: it is taken anyway, never stranded.
        let streams = [stream(1, "wifi", true, 0.0), stream(2, "usb", false, 0.0)];
        let state = SchedulerState { blocks: &blocks, streams: &streams, attempts: &attempts, avoid: &avoid, hedges_used: &hedges };
        assert_eq!(pick_work(&state, &who(1, "wifi", None), 0, &policy).unwrap().block, 0);
    }

    fn racing_state() -> (Vec<Block>, HashMap<usize, Vec<AttemptView>>) {
        let mut blocks = plan_blocks(MIB, MIB);
        blocks[0].status = BlockStatus::Downloading;
        blocks[0].downloaded = MIB / 2;
        (blocks, HashMap::from([(0usize, vec![primary(1, "usb", 0)])]))
    }

    #[test]
    fn a_slow_block_is_raced_by_a_clearly_faster_stream() {
        let (blocks, attempts) = racing_state();
        let (avoid, hedges) = (HashMap::new(), HashMap::new());
        let policy = SchedulerPolicy::default();
        // The holder crawls at 10 KB/s: ~52 s left. The requester does 1 MB/s.
        let streams = [stream(1, "usb", false, 10_000.0), stream(2, "wifi", true, 1_000_000.0)];
        let state = SchedulerState { blocks: &blocks, streams: &streams, attempts: &attempts, avoid: &avoid, hedges_used: &hedges };
        let fast = who(2, "wifi", Some(1_000_000.0));
        assert_eq!(pick_work(&state, &fast, 10_000, &policy), Some(Work { kind: WorkKind::Hedge, block: 0 }));
        // Not before the attempt has been going long enough to have a real speed.
        assert_eq!(pick_work(&state, &fast, 1_000, &policy), None);
        // Not by a stream that wouldn't clearly win.
        assert_eq!(pick_work(&state, &who(2, "wifi", Some(15_000.0)), 10_000, &policy), None);
        // Not by the stream already on it.
        assert_eq!(pick_work(&state, &who(1, "usb", Some(1_000_000.0)), 10_000, &policy), None);
    }

    #[test]
    fn hedges_wait_until_no_block_is_waiting_and_are_bounded() {
        let (mut blocks, attempts) = racing_state();
        let (avoid, policy) = (HashMap::new(), SchedulerPolicy::default());
        let streams = [stream(1, "usb", false, 10_000.0), stream(2, "wifi", true, 1_000_000.0)];
        let fast = who(2, "wifi", Some(1_000_000.0));

        // Used up its hedges.
        let hedges = HashMap::from([(0usize, 2u32)]);
        let state = SchedulerState { blocks: &blocks, streams: &streams, attempts: &attempts, avoid: &avoid, hedges_used: &hedges };
        assert_eq!(pick_work(&state, &fast, 10_000, &policy), None);

        // A waiting block always wins over a hedge.
        blocks.push(Block { index: 1, start: MIB, end: Some(2 * MIB - 1), status: BlockStatus::Pending, downloaded: 0, by_network: Default::default() });
        let hedges = HashMap::new();
        let state = SchedulerState { blocks: &blocks, streams: &streams, attempts: &attempts, avoid: &avoid, hedges_used: &hedges };
        assert_eq!(pick_work(&state, &fast, 10_000, &policy), Some(Work { kind: WorkKind::Primary, block: 1 }));
    }

    #[test]
    fn the_holders_own_network_lets_another_network_race_first() {
        let (blocks, attempts) = racing_state();
        let (avoid, hedges, policy) = (HashMap::new(), HashMap::new(), SchedulerPolicy::default());
        let streams = [stream(1, "usb", false, 10_000.0), stream(2, "wifi", true, 0.0), stream(3, "usb", true, 0.0)];
        let state = SchedulerState { blocks: &blocks, streams: &streams, attempts: &attempts, avoid: &avoid, hedges_used: &hedges };
        assert_eq!(pick_work(&state, &who(3, "usb", Some(1_000_000.0)), 10_000, &policy), None);
        assert!(pick_work(&state, &who(2, "wifi", Some(1_000_000.0)), 10_000, &policy).is_some());
    }
}

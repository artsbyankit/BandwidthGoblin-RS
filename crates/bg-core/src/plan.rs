//! How a download is cut into blocks, and how many streams a network starts on them.
//!
//! Ported from Plexo's `src/main/download/plan.ts` (MIT, Anmol Kapil). Pure, so every rule here
//! can be checked against exact situations.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MIB: u64 = 1024 * 1024;

/// The largest block. A racing second attempt re-fetches what is left of a block, so the last
/// block's size is how long the slowest connection can hold the download up.
pub const DEFAULT_MAX_BLOCK_BYTES: u64 = 8 * MIB;
/// No block is planned smaller than this: each block is its own request.
pub const MIN_BLOCK_BYTES: u64 = MIB;
/// Streams each network starts with, as download managers do (IDM, XDM: 8).
pub const START_STREAMS_PER_NETWORK: usize = 8;
/// The most streams a network can grow to.
pub const MAX_STREAMS_PER_NETWORK: usize = 32;
/// Blocks planned per stream a network could grow to, so a fast network can take more of them.
const BLOCKS_PER_STREAM: u64 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownloadPlan {
    /// Bytes per block; the last block holds the remainder.
    pub block_size: u64,
    pub block_count: u64,
}

pub fn plan_download(total_bytes: u64, splittable: bool, network_count: usize) -> DownloadPlan {
    plan_download_with(total_bytes, splittable, network_count, DEFAULT_MAX_BLOCK_BYTES)
}

pub fn plan_download_with(
    total_bytes: u64,
    splittable: bool,
    network_count: usize,
    max_block_bytes: u64,
) -> DownloadPlan {
    // One request has to carry the whole file.
    if !splittable || total_bytes == 0 {
        return DownloadPlan { block_size: total_bytes, block_count: 1 };
    }
    let networks = network_count.max(1) as u64;
    let target_blocks = networks * MAX_STREAMS_PER_NETWORK as u64 * BLOCKS_PER_STREAM;
    let block_size = total_bytes
        .div_ceil(target_blocks)
        .clamp(MIN_BLOCK_BYTES.min(max_block_bytes), max_block_bytes);
    DownloadPlan { block_size, block_count: total_bytes.div_ceil(block_size) }
}

/// Streams to start on each of `network_count` networks joining a download with `waiting` blocks
/// nobody has taken. Fewer near the end or on a small file, but never none.
pub fn starting_streams(waiting: usize, network_count: usize, requested: usize) -> usize {
    let per_network = waiting.div_ceil(network_count.max(1));
    requested.clamp(1, MAX_STREAMS_PER_NETWORK).min(per_network).max(1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlockStatus {
    Pending,
    Downloading,
    Completed,
}

/// One ranged piece of the file. `downloaded` is its frontier: how much of it, from its first
/// byte, is secured (see `progress.rs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub index: usize,
    pub start: u64,
    /// Inclusive last byte; `None` when the file's size is unknown.
    pub end: Option<u64>,
    pub status: BlockStatus,
    pub downloaded: u64,
    /// Bytes each network delivered; always adds up to `downloaded`.
    pub by_network: BTreeMap<String, u64>,
}

impl Block {
    pub fn len(&self) -> Option<u64> {
        self.end.map(|end| end - self.start + 1)
    }
    pub fn is_empty(&self) -> bool {
        self.len() == Some(0)
    }
}

/// The blocks a file of `total_bytes` is cut into, none started. Unknown size is one open block.
pub fn plan_blocks(total_bytes: u64, block_size: u64) -> Vec<Block> {
    let fresh = |index, start, end| Block {
        index,
        start,
        end,
        status: BlockStatus::Pending,
        downloaded: 0,
        by_network: BTreeMap::new(),
    };
    if total_bytes == 0 || block_size == 0 {
        return vec![fresh(0, 0, None)];
    }
    (0..total_bytes.div_ceil(block_size))
        .map(|i| {
            let start = i * block_size;
            fresh(i as usize, start, Some((start + block_size).min(total_bytes) - 1))
        })
        .collect()
}

/// Blocks that start at `cuts` (the first at 0, each after the one before), none started. For a
/// file made of pieces, whose blocks go by those. `None` when the cuts don't add up.
pub fn plan_cut_blocks(total_bytes: u64, cuts: &[u64]) -> Option<Vec<Block>> {
    let ends = cuts.iter().skip(1).copied().chain([total_bytes]);
    let sound = cuts.first() == Some(&0) && cuts.iter().zip(ends.clone()).all(|(start, end)| *start < end);
    sound.then(|| cuts.iter().zip(ends).enumerate().map(|(index, (start, end))| Block { index, start: *start, end: Some(end - 1), status: BlockStatus::Pending, downloaded: 0, by_network: BTreeMap::new() }).collect())
}

#[cfg(test)]
mod tests {
    #[test]
    fn cut_blocks_cover_the_file_or_are_refused() {
        let blocks = plan_cut_blocks(10, &[0, 4, 9]).unwrap();
        assert_eq!(blocks.iter().map(|b| (b.index, b.start, b.end)).collect::<Vec<_>>(), [(0, 0, Some(3)), (1, 4, Some(8)), (2, 9, Some(9))]);
        for bad in [&[][..], &[1], &[0, 4, 4], &[0, 5, 3], &[0, 10]] {
            assert!(plan_cut_blocks(10, bad).is_none(), "{bad:?}");
        }
    }

    use super::*;

    #[test]
    fn unsplittable_is_one_block() {
        assert_eq!(plan_download(500 * MIB, false, 2), DownloadPlan { block_size: 500 * MIB, block_count: 1 });
        assert_eq!(plan_download(0, true, 2).block_count, 1);
    }

    #[test]
    fn block_size_is_clamped() {
        // Small file: blocks never go below 1 MiB.
        let small = plan_download(10 * MIB, true, 1);
        assert_eq!(small.block_size, MIB);
        assert_eq!(small.block_count, 10);
        // Huge file: blocks never go above 8 MiB.
        let big = plan_download(100 * 1024 * MIB, true, 1);
        assert_eq!(big.block_size, 8 * MIB);
        // In between: two blocks per possible stream.
        let mid = plan_download(256 * MIB, true, 1);
        assert_eq!(mid.block_size, 4 * MIB);
        assert_eq!(mid.block_count, 64);
    }

    #[test]
    fn blocks_cover_the_file_exactly() {
        let blocks = plan_blocks(10 * MIB + 5, MIB);
        assert_eq!(blocks.len(), 11);
        assert_eq!(blocks[0].start, 0);
        assert_eq!(blocks[10].end, Some(10 * MIB + 4));
        assert_eq!(blocks.iter().map(|b| b.len().unwrap()).sum::<u64>(), 10 * MIB + 5);
        for pair in blocks.windows(2) {
            assert_eq!(pair[0].end.unwrap() + 1, pair[1].start);
        }
    }

    #[test]
    fn starting_streams_never_none_and_never_more_than_work() {
        assert_eq!(starting_streams(100, 2, START_STREAMS_PER_NETWORK), 8);
        assert_eq!(starting_streams(3, 2, START_STREAMS_PER_NETWORK), 2);
        assert_eq!(starting_streams(0, 2, START_STREAMS_PER_NETWORK), 1);
        assert_eq!(starting_streams(100, 1, 99), 32);
    }
}

//! Block frontiers and saved progress.
//!
//! Ported from Plexo's `blockProgress.ts` and `savedProgress.ts` (MIT, Anmol Kapil).
//!
//! A block's `downloaded` is its frontier: how much of it, from its first byte, is secured. Near
//! the end of a download two attempts can race for one block, so the frontier is the furthest
//! either has reached, not the sum of what they received. `by_network` splits it by network and
//! always adds up to it.

use crate::plan::{plan_blocks, plan_cut_blocks, Block, BlockStatus};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Moves the frontier forward to `position` (a byte offset into the block), crediting the bytes
/// it gains to `network`. Does nothing if something already got further. Returns the gain.
pub fn advance_block(block: &mut Block, network: &str, position: u64) -> u64 {
    let next = block.len().map_or(position, |len| position.min(len));
    if next <= block.downloaded {
        return 0;
    }
    let gained = next - block.downloaded;
    block.downloaded = next;
    *block.by_network.entry(network.to_string()).or_insert(0) += gained;
    gained
}

/// Pulls the frontier back to `position`, for bytes that turned out not to be there. The lost
/// bytes come off `blamed` first, then the rest. Returns how much it removed.
pub fn retract_block(block: &mut Block, position: u64, blamed: Option<&str>) -> u64 {
    if block.downloaded <= position {
        return 0;
    }
    let removed = block.downloaded - position;
    let mut excess = removed;
    let mut order: Vec<String> = block.by_network.keys().cloned().collect();
    order.sort_by_key(|id| Some(id.as_str()) != blamed);
    for id in order {
        if excess == 0 {
            break;
        }
        let have = block.by_network[&id];
        let taken = have.min(excess);
        excess -= taken;
        if have == taken {
            block.by_network.remove(&id);
        } else {
            block.by_network.insert(id, have - taken);
        }
    }
    block.downloaded = position;
    removed
}

/// How a download's blocks are checkpointed. Their ranges follow from the plan, so only progress
/// is saved.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedBlocks {
    /// Per network id, the bytes it delivered of each block, by block index.
    pub progress: BTreeMap<String, Vec<u64>>,
    /// Every block is complete. Needed where a block's length is unknown.
    pub complete: bool,
}

pub fn save_blocks(blocks: &[Block]) -> SavedBlocks {
    let mut progress: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    for block in blocks {
        for (network, bytes) in &block.by_network {
            progress.entry(network.clone()).or_insert_with(|| vec![0; blocks.len()])[block.index] = *bytes;
        }
    }
    SavedBlocks { progress, complete: blocks.iter().all(|b| b.status == BlockStatus::Completed) }
}

/// The blocks saved as `saved` for a download planned with these numbers. The saved file is read
/// back from disk, so it is checked like any input: a plan that doesn't add up is refused (`None`),
/// and progress that doesn't fit the plan is dropped, so the download starts its blocks over
/// rather than trusting bytes it can't account for.
pub fn restore_blocks(total_bytes: u64, block_size: u64, total_blocks: u64, saved: &SavedBlocks) -> Option<Vec<Block>> {
    let expected = if total_bytes > 0 && block_size > 0 { total_bytes.div_ceil(block_size) } else { 1 };
    if expected != total_blocks {
        return None;
    }
    Some(restore_onto(|| plan_blocks(total_bytes, block_size), saved))
}

/// The same for a file whose blocks go by its pieces, starting at `cuts`.
pub fn restore_cut_blocks(total_bytes: u64, cuts: &[u64], saved: &SavedBlocks) -> Option<Vec<Block>> {
    plan_cut_blocks(total_bytes, cuts)?;
    Some(restore_onto(|| plan_cut_blocks(total_bytes, cuts).expect("checked above"), saved))
}

fn restore_onto(fresh: impl Fn() -> Vec<Block>, saved: &SavedBlocks) -> Vec<Block> {
    let mut blocks = fresh();
    for (network, column) in &saved.progress {
        if column.len() != blocks.len() {
            return fresh();
        }
        for (index, &bytes) in column.iter().enumerate() {
            if bytes == 0 {
                continue;
            }
            blocks[index].by_network.insert(network.clone(), bytes);
            blocks[index].downloaded = blocks[index].downloaded.saturating_add(bytes);
        }
    }
    for block in &blocks {
        if let Some(len) = block.len() {
            if block.downloaded > len {
                return fresh();
            }
        }
    }
    for block in &mut blocks {
        if saved.complete || Some(block.downloaded) == block.len() {
            block.status = BlockStatus::Completed;
        }
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;
    const MIB: u64 = 1024 * 1024;

    #[test]
    fn frontier_is_the_furthest_not_the_sum() {
        let mut block = plan_blocks(4 * MIB, 2 * MIB).remove(0);
        assert_eq!(advance_block(&mut block, "wifi", 1000), 1000);
        // A racing attempt on another network that is behind gains nothing.
        assert_eq!(advance_block(&mut block, "usb", 600), 0);
        assert_eq!(advance_block(&mut block, "usb", 1500), 500);
        assert_eq!(block.downloaded, 1500);
        assert_eq!(block.by_network["wifi"], 1000);
        assert_eq!(block.by_network["usb"], 500);
        // Never past the end of the block.
        assert_eq!(advance_block(&mut block, "usb", 9 * MIB), 2 * MIB - 1500);
        assert_eq!(block.downloaded, 2 * MIB);
    }

    #[test]
    fn retract_blames_the_last_writer_first() {
        let mut block = plan_blocks(4 * MIB, 2 * MIB).remove(0);
        advance_block(&mut block, "wifi", 1000);
        advance_block(&mut block, "usb", 1500);
        assert_eq!(retract_block(&mut block, 800, Some("usb")), 700);
        assert_eq!(block.downloaded, 800);
        assert!(!block.by_network.contains_key("usb"));
        assert_eq!(block.by_network["wifi"], 800);
    }

    #[test]
    fn save_and_restore_round_trip() {
        let mut blocks = plan_blocks(3 * MIB, MIB);
        advance_block(&mut blocks[0], "wifi", MIB);
        blocks[0].status = BlockStatus::Completed;
        advance_block(&mut blocks[1], "usb", 4096);
        let saved = save_blocks(&blocks);
        let restored = restore_blocks(3 * MIB, MIB, 3, &saved).unwrap();
        assert_eq!(restored[0].status, BlockStatus::Completed);
        assert_eq!(restored[1].downloaded, 4096);
        assert_eq!(restored[1].status, BlockStatus::Pending);
        assert_eq!(restored[2].downloaded, 0);
    }

    #[test]
    fn uneven_blocks_round_trip() {
        let mut blocks = plan_cut_blocks(100, &[0, 30, 90]).unwrap();
        advance_block(&mut blocks[1], "usb", 60);
        advance_block(&mut blocks[2], "wifi", 4);
        let restored = restore_cut_blocks(100, &[0, 30, 90], &save_blocks(&blocks)).unwrap();
        assert_eq!(restored.iter().map(|b| (b.start, b.downloaded, b.status)).collect::<Vec<_>>(), [(0, 0, BlockStatus::Pending), (30, 60, BlockStatus::Completed), (90, 4, BlockStatus::Pending)]);
        assert!(restore_cut_blocks(100, &[0, 200], &save_blocks(&blocks)).is_none());
    }

    #[test]
    fn progress_that_does_not_fit_is_dropped() {
        let blocks = plan_blocks(3 * MIB, MIB);
        // A plan that doesn't add up is refused.
        assert!(restore_blocks(3 * MIB, MIB, 7, &save_blocks(&blocks)).is_none());
        // More bytes than a block holds: start over.
        let mut saved = SavedBlocks::default();
        saved.progress.insert("wifi".into(), vec![2 * MIB, 0, 0]);
        let restored = restore_blocks(3 * MIB, MIB, 3, &saved).unwrap();
        assert!(restored.iter().all(|b| b.downloaded == 0));
        // A column of the wrong length: start over.
        saved.progress.insert("wifi".into(), vec![10]);
        assert!(restore_blocks(3 * MIB, MIB, 3, &saved).unwrap().iter().all(|b| b.downloaded == 0));
    }
}

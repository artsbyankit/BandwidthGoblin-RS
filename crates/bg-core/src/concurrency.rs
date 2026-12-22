//! How many streams each network runs. Deliberately simple, after Gopeed and aria2: no timers
//! and no speed comparisons, so noise on a flaky network can't move it.
//!
//! Ported from Plexo's `src/main/download/concurrency.ts` (MIT, Anmol Kapil), without its disk
//! watch (not ported yet).
//!
//! - A network starts with `START_STREAMS_PER_NETWORK`.
//! - Once every one of its streams has received data, it doubles, up to the limit.
//! - A server that refuses some of a network's streams (503, 429, 403) while it is sending data
//!   down others is saying it wants fewer connections from this address: the refused streams
//!   close, and the network stays at the ones left. After `RECOVER_MS` without another refusal
//!   it may have one more, and so on back up to the limit.
//! - A server that refuses while sending nothing isn't limiting connections; the count stays.

use std::collections::HashMap;

/// How long a lowered limit holds before it may rise by one.
pub const RECOVER_MS: u64 = 60_000;

#[derive(Debug, Clone)]
pub struct NetworkSnapshot {
    pub id: String,
    /// Its streams, not counting any retiring.
    pub streams: usize,
    /// Its streams that have received data.
    pub answered: usize,
    /// Its streams the server refused a request from since the last snapshot.
    pub refused: usize,
    /// Its streams that received data since the last snapshot.
    pub served: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Add { network_id: String, count: usize },
    Retire { network_id: String, count: usize },
}

pub struct ConcurrencyController {
    max_per_network: usize,
    /// Networks a server has refused on: the most streams each may run for now, and since when.
    ceilings: HashMap<String, (usize, u64)>,
}

impl ConcurrencyController {
    pub fn new(max_per_network: usize) -> Self {
        Self { max_per_network, ceilings: HashMap::new() }
    }

    /// `spare_work`: how many more streams the waiting blocks could keep busy.
    pub fn tick(&mut self, now: u64, networks: &[NetworkSnapshot], spare_work: usize) -> Vec<Action> {
        let mut actions = Vec::new();
        let mut spare = spare_work;
        for network in networks {
            let refused_now = network.refused > 0 && network.served > 0;
            if refused_now {
                let previous = self.ceilings.get(&network.id).map_or(usize::MAX, |c| c.0);
                let limit = network.streams.saturating_sub(network.refused).min(previous).max(1);
                self.ceilings.insert(network.id.clone(), (limit, now));
            } else if network.refused == 0 {
                if let Some(entry) = self.ceilings.get_mut(&network.id) {
                    if now.saturating_sub(entry.1) >= RECOVER_MS {
                        entry.0 += 1;
                        entry.1 = now;
                        if entry.0 >= self.max_per_network {
                            self.ceilings.remove(&network.id);
                        }
                    }
                }
            }

            let ceiling = self.limit(&network.id);
            if network.streams > ceiling {
                actions.push(Action::Retire { network_id: network.id.clone(), count: network.streams - ceiling });
                continue;
            }
            // Not while the server is turning requests away, or before every stream has data.
            if network.refused > 0 || network.streams == 0 || network.answered < network.streams {
                continue;
            }
            let count = network.streams.min(ceiling - network.streams).min(spare);
            if count < 1 {
                continue;
            }
            spare -= count;
            actions.push(Action::Add { network_id: network.id.clone(), count });
        }
        actions
    }

    /// The most streams a network may run now.
    pub fn limit(&self, network_id: &str) -> usize {
        self.max_per_network.min(self.ceilings.get(network_id).map_or(usize::MAX, |c| c.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(streams: usize, answered: usize, refused: usize, served: usize) -> NetworkSnapshot {
        NetworkSnapshot { id: "wifi".into(), streams, answered, refused, served }
    }
    fn add(count: usize) -> Vec<Action> {
        vec![Action::Add { network_id: "wifi".into(), count }]
    }

    #[test]
    fn doubles_once_every_stream_has_data_up_to_the_limit() {
        let mut c = ConcurrencyController::new(32);
        assert_eq!(c.tick(0, &[net(8, 7, 0, 7)], 100), vec![]);
        assert_eq!(c.tick(0, &[net(8, 8, 0, 8)], 100), add(8));
        assert_eq!(c.tick(0, &[net(16, 16, 0, 16)], 100), add(16));
        assert_eq!(c.tick(0, &[net(32, 32, 0, 32)], 100), vec![]);
        // Never more than the waiting blocks could keep busy.
        assert_eq!(c.tick(0, &[net(8, 8, 0, 8)], 3), add(3));
    }

    #[test]
    fn refusals_while_serving_lower_the_ceiling_then_it_recovers() {
        let mut c = ConcurrencyController::new(32);
        // 4 of 16 refused while others are served: stay at 12.
        assert_eq!(c.tick(0, &[net(16, 12, 4, 12)], 100), vec![Action::Retire { network_id: "wifi".into(), count: 4 }]);
        assert_eq!(c.limit("wifi"), 12);
        assert_eq!(c.tick(1000, &[net(12, 12, 0, 12)], 100), vec![]);
        // A minute without refusals: one more.
        assert_eq!(c.tick(RECOVER_MS, &[net(12, 12, 0, 12)], 100), add(1));
    }

    #[test]
    fn refusals_while_nothing_is_served_keep_the_count() {
        let mut c = ConcurrencyController::new(32);
        assert_eq!(c.tick(0, &[net(8, 0, 8, 0)], 100), vec![]);
        assert_eq!(c.limit("wifi"), 32);
    }
}

//! The duplicate filter of a stream (contract 3.3): one cache of `eventId` values per stream.

use std::collections::{HashSet, VecDeque};

/// The most `eventId` values a stream remembers. The oldest is forgotten first. A larger
/// `Config::dedupe_cache_size` is cut to this value.
pub const DEDUPE_CACHE_SIZE: usize = 10_000;

/// Remembers the last `capacity` event ids, first in, first out: a hit does not refresh the
/// position. Owned by the task of one stream, so it survives reconnects and rotations and is
/// never shared with another stream.
#[derive(Debug)]
pub(crate) struct EventIdCache {
    capacity: usize,
    order: VecDeque<String>,
    ids: HashSet<String>,
}

impl EventIdCache {
    /// A capacity above [`DEDUPE_CACHE_SIZE`] is cut to it; 0 remembers nothing.
    pub(crate) fn new(capacity: usize) -> Self {
        EventIdCache {
            capacity: capacity.min(DEDUPE_CACHE_SIZE),
            order: VecDeque::new(),
            ids: HashSet::new(),
        }
    }

    /// `true` for an id not seen before (deliver), `false` for a duplicate (drop).
    pub(crate) fn add(&mut self, id: &str) -> bool {
        if self.capacity == 0 {
            return true;
        }
        if self.ids.contains(id) {
            return false;
        }
        self.ids.insert(id.to_owned());
        self.order.push_back(id.to_owned());
        while self.order.len() > self.capacity {
            if let Some(old) = self.order.pop_front() {
                self.ids.remove(&old);
            }
        }
        true
    }
}

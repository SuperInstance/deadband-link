//! Fixed-capacity store-and-forward queue.
//!
//! Storage is a plain array inside the struct — no allocation, capacity
//! is a const generic chosen at compile time. Records leave in priority
//! order (alarm first), FIFO within a priority class.
//!
//! Overflow policy: when the queue is full, the victim is the
//! **lowest-priority, oldest** record. It is evicted only if the incoming
//! record's priority is greater than or equal to the victim's; otherwise
//! the incoming record is itself dropped. Every drop — eviction or
//! rejection — is counted in [`Queue::dropped`]. Nothing vanishes quietly.

use crate::record::Record;

/// Outcome of a [`Queue::push`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushOutcome {
    /// Stored, nothing dropped.
    Stored,
    /// Stored, evicting the returned record (the victim).
    StoredEvicting(Record),
    /// Not stored: the incoming record was the lowest-priority candidate.
    DroppedIncoming,
}

impl PushOutcome {
    /// Whether the incoming record was stored in the queue (as opposed
    /// to rejected by the overflow policy).
    pub fn is_stored(&self) -> bool {
        matches!(self, PushOutcome::Stored | PushOutcome::StoredEvicting(_))
    }
}

/// A store-and-forward queue holding at most `N` records.
#[derive(Clone, Debug)]
pub struct Queue<const N: usize> {
    slots: [Option<Record>; N],
    len: usize,
    /// Total records dropped by the overflow policy (evicted + rejected).
    pub dropped: u64,
    /// Drops broken down by the dropped record's priority index
    /// (`Priority as usize`).
    pub dropped_by_priority: [u64; 3],
}

impl<const N: usize> Default for Queue<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Queue<N> {
    /// An empty queue.
    pub const fn new() -> Self {
        Queue {
            slots: [None; N],
            len: 0,
            dropped: 0,
            dropped_by_priority: [0; 3],
        }
    }

    /// Records currently held.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the queue is empty.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Whether the queue is at capacity.
    pub fn is_full(&self) -> bool {
        self.len == N
    }

    /// Compile-time capacity.
    pub fn capacity(&self) -> usize {
        N
    }

    /// Record at storage index `i` (insertion order), if `i < len`.
    pub fn get(&self, i: usize) -> Option<&Record> {
        if i < self.len {
            self.slots[i].as_ref()
        } else {
            None
        }
    }

    /// Push a record, applying the overflow policy when full.
    pub fn push(&mut self, rec: Record) -> PushOutcome {
        if self.len < N {
            self.slots[self.len] = Some(rec);
            self.len += 1;
            return PushOutcome::Stored;
        }
        if N == 0 {
            self.count_drop(rec);
            return PushOutcome::DroppedIncoming;
        }
        // Victim: lowest priority; ties broken by oldest (lowest index).
        let mut victim = 0usize;
        for (i, slot) in self.slots.iter().enumerate().take(self.len).skip(1) {
            if slot.unwrap().priority < self.slots[victim].unwrap().priority {
                victim = i;
            }
        }
        let victim_rec = self.slots[victim].unwrap();
        if rec.priority >= victim_rec.priority {
            self.count_drop(victim_rec);
            self.remove_at(victim);
            self.slots[self.len] = Some(rec);
            self.len += 1;
            PushOutcome::StoredEvicting(victim_rec)
        } else {
            self.count_drop(rec);
            PushOutcome::DroppedIncoming
        }
    }

    /// Index of the next record to transmit: highest priority, oldest
    /// first within the class. `None` when empty.
    pub fn peek_next_index(&self) -> Option<usize> {
        let mut best: Option<usize> = None;
        for (i, slot) in self.slots.iter().enumerate().take(self.len) {
            let p = slot.unwrap().priority;
            match best {
                None => best = Some(i),
                Some(b) if p > self.slots[b].unwrap().priority => best = Some(i),
                _ => {}
            }
        }
        best
    }

    /// Remove and return the next record to transmit.
    pub fn pop_next(&mut self) -> Option<Record> {
        let idx = self.peek_next_index()?;
        Some(self.remove_at(idx))
    }

    /// Remove the record at storage index `i`, preserving the insertion
    /// order of the rest. Panics if `i >= len` (programmer error).
    pub fn remove_at(&mut self, i: usize) -> Record {
        assert!(i < self.len, "remove_at out of bounds");
        let rec = self.slots[i].take().unwrap();
        let mut j = i;
        while j + 1 < self.len {
            self.slots[j] = self.slots[j + 1].take();
            j += 1;
        }
        self.len -= 1;
        rec
    }

    fn count_drop(&mut self, rec: Record) {
        self.dropped += 1;
        self.dropped_by_priority[rec.priority as usize] += 1;
    }
}

//! The packer: fill one frame of at most `MTU` bytes from the queue.
//!
//! Rules, in order:
//! 1. A record is never split across frames.
//! 2. Records are taken highest-priority first, FIFO within a class —
//!    except that a record too big for the *remaining* space is skipped
//!    for this frame (a smaller, lower-priority record may still fit);
//!    it stays queued for the next frame.
//! 3. A record too big for an *empty* frame is unrepresentable:
//!    [`Refusal::RecordTooLarge`], and it is dropped-and-counted by the
//!    caller-visible [`Packer::oversize_dropped`] counter rather than
//!    wedging the queue forever.
//! 4. The ledger is charged only when a complete frame is committed.
//!    If the ledger refuses, the queue is left exactly as it was —
//!    packing is a peek-then-commit operation, never a destructive one.
//!
//! Frame layout: `[epoch_lo: u8][count: u8][record …]`, each record in
//! [`Record`](crate::Record)'s wire encoding.

use crate::ledger::{Ledger, Refusal};
use crate::queue::Queue;
use crate::record::{Record, FRAME_HEADER};

/// Stateless packer for frames of `MTU` bytes (default 80).
#[derive(Clone, Copy, Debug, Default)]
pub struct Packer<const MTU: usize = 80> {
    /// Records dropped because they could never fit a frame.
    pub oversize_dropped: u64,
}

impl<const MTU: usize> Packer<MTU> {
    /// A new packer.
    pub const fn new() -> Self {
        Packer {
            oversize_dropped: 0,
        }
    }

    /// The MTU this packer was built with.
    pub fn mtu(&self) -> usize {
        MTU
    }

    /// Pack one frame from `queue`, charging `ledger`.
    ///
    /// On success returns the frame length written into `frame`
    /// (`frame.len()` must be `>= MTU`; only the first `MTU` bytes are
    /// touched). Returns `Ok(0)` when the queue is empty. On a ledger
    /// refusal the queue is unchanged.
    pub fn pack_next<const N: usize>(
        &mut self,
        queue: &mut Queue<N>,
        ledger: &mut Ledger,
        frame: &mut [u8],
    ) -> Result<usize, Refusal> {
        if queue.is_empty() {
            return Ok(0);
        }
        // Phase 1 (peek): choose records, in transmission order, that fit.
        // chosen[] holds queue storage indices; N is the queue capacity so
        // a stack array of N booleans suffices — no allocation.
        let mut chosen = [false; N];
        let mut used = FRAME_HEADER;
        let mut count = 0usize;
        loop {
            // Highest-priority, oldest, not-yet-chosen record that fits
            // the remaining space.
            let mut best: Option<usize> = None;
            for (i, &is_chosen) in chosen.iter().enumerate().take(queue.len()) {
                if is_chosen {
                    continue;
                }
                let rec = queue.get(i).unwrap();
                if used + rec.encoded_len() > MTU {
                    continue;
                }
                match best {
                    None => best = Some(i),
                    Some(b) => {
                        if rec.priority > queue.get(b).unwrap().priority {
                            best = Some(i);
                        }
                    }
                }
            }
            match best {
                Some(i) => {
                    chosen[i] = true;
                    used += queue.get(i).unwrap().encoded_len();
                    count += 1;
                }
                None => break,
            }
        }
        if count == 0 {
            // Nothing fit even though the queue is non-empty: the
            // highest-priority record is unrepresentable in this MTU.
            // Drop-and-count it so the queue can make progress.
            let idx = queue.peek_next_index().unwrap();
            let len = queue.get(idx).unwrap().encoded_len();
            queue.remove_at(idx);
            self.oversize_dropped += 1;
            return Err(Refusal::RecordTooLarge { len, mtu: MTU });
        }
        // Phase 2 (ledger): charge for the frame as a whole.
        ledger.try_admit(used as u32)?;
        // Phase 3 (commit): write the frame, then remove chosen records
        // from the queue (highest storage index first, so indices of the
        // remaining chosen records stay valid).
        frame[0] = (ledger.epoch() & 0xFF) as u8;
        frame[1] = count as u8;
        let mut off = FRAME_HEADER;
        // Write in transmission order: repeatedly take the best chosen.
        let mut written = [false; N];
        for _ in 0..count {
            let mut best: Option<usize> = None;
            for (i, (&is_chosen, &is_written)) in chosen
                .iter()
                .zip(written.iter())
                .enumerate()
                .take(queue.len())
            {
                if !is_chosen || is_written {
                    continue;
                }
                let rec = queue.get(i).unwrap();
                match best {
                    None => best = Some(i),
                    Some(b) => {
                        if rec.priority > queue.get(b).unwrap().priority {
                            best = Some(i);
                        }
                    }
                }
            }
            let i = best.unwrap();
            written[i] = true;
            let rec: Record = *queue.get(i).unwrap();
            off += rec.encode_into(&mut frame[off..]).unwrap();
        }
        debug_assert_eq!(off, used);
        let mut i = queue.len();
        while i > 0 {
            i -= 1;
            if chosen[i] {
                queue.remove_at(i);
            }
        }
        Ok(used)
    }
}

//! # deadband-link
//!
//! Telemetry over an extreme link: **80-byte MTU**, **0.4–2 s per small
//! uplink packet**, and a link that lives for **~60 s / ~20 uplink
//! packets** before it drops and reconnects. (Envelope measured by the
//! NoModem project — software LTE on ESP32-S3; see the README's license
//! boundary. This crate is original code answering the same constraints.)
//!
//! Sending everything is not a policy on such a link, it is a denial of
//! service against yourself. This crate is the policy:
//!
//! 1. **Deadband coalescing** ([`channel`]): a sample earns transmission
//!    only by moving at least `delta` from the last *sent* value, or by
//!    the heartbeat expiring.
//! 2. **A budget ledger** ([`ledger`]): every window has capacity `C` in
//!    bytes and packets; spent `gamma` plus headroom `H` always equals
//!    `C`. Overspend is unrepresentable; refusals are typed and counted.
//! 3. **Priority store-and-forward** ([`queue`] + [`packer`]): alarms
//!    outrank state, state outranks telemetry; records wait out dead
//!    windows in a fixed-size queue and are packed, unsplit, into
//!    `<= MTU` frames when a window opens.
//!
//! Every packed frame ends with an integrity trailer — a full 32-bit
//! epoch and a CRC-16 — so a bit flip on the radio link is detected
//! instead of being decoded as a valid but wrong reading
//! ([`integrity`]).
//!
//! `#![no_std]`, no alloc, zero dependencies, `forbid(unsafe_code)`.
//! All state lives in const-generic fixed arrays sized at compile time.
//!
//! ## Quick start
//!
//! ```
//! use deadband_link::{DeadbandLink, Priority};
//!
//! // 6 channels, queue of 32 records, 80-byte frames,
//! // window budget: 20 packets and 20*80 bytes.
//! let mut link = DeadbandLink::<6, 32, 80>::new(20 * 80, 20);
//! link.set_channel(0, 5, 120); // temp: delta 0.5 (tenths), heartbeat 120 s
//! link.set_channel(1, 1, 60);  // position steps: delta 1, heartbeat 60 s
//!
//! // A sample that barely moved is coalesced away.
//! assert!(link.offer(0, 215, 0).is_send());
//! assert!(!link.offer(0, 217, 10).is_send()); // +0.2 < delta 0.5
//! assert!(link.offer(0, 221, 20).is_send());  // +0.6 from last *sent*
//!
//! // Alarms bypass the deadband entirely.
//! link.alarm(0, &[1], 21).unwrap();
//!
//! // When a window opens, pack frames until the queue drains or the
//! // ledger refuses (budget spent) — refusals are values, not panics.
//! let mut frame = [0u8; 80];
//! let n = link.pack_next(&mut frame).unwrap();
//! assert!(n > 0 && n <= 80);
//! let _ = Priority::Telemetry; // classes: Alarm > State > Telemetry
//! ```

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod channel;
pub mod integrity;
pub mod ledger;
pub mod packer;
pub mod queue;
pub mod record;

pub use channel::{Channel, Decision};
pub use integrity::{crc16, decode_frame, verify_frame, FrameError};
pub use ledger::{Ledger, Refusal};
pub use packer::Packer;
pub use queue::{PushOutcome, Queue};
pub use record::{Priority, Record, MAX_PAYLOAD};

/// Outcome of offering a sample to [`DeadbandLink::offer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfferOutcome {
    /// Suppressed by the deadband; nothing was queued.
    Suppressed,
    /// Queued (possibly evicting a lower-priority record, or rejected
    /// by the queue's overflow policy).
    Queued(PushOutcome),
}

impl OfferOutcome {
    /// Whether the sample was stored in the queue for transmission.
    ///
    /// This is `false` for a suppressed sample *and* for a sample the
    /// queue rejected ([`PushOutcome::DroppedIncoming`]): a record that
    /// was dropped was never sent, and counting it as sent would make
    /// the channel's accounting lie (outside-builder finding ob-04 F2).
    pub fn is_send(&self) -> bool {
        match self {
            OfferOutcome::Queued(outcome) => outcome.is_stored(),
            OfferOutcome::Suppressed => false,
        }
    }
}

/// The assembled policy: `CH` deadband channels feeding one
/// store-and-forward queue, drained by the packer against the ledger.
///
/// - `CH`: number of sensor channels.
/// - `N`: queue capacity in records.
/// - `MTU`: frame size cap in bytes (default 80).
///
/// State size is fixed and computable: for the documented configuration
/// `DeadbandLink<6, 32, 80>` the struct is under 2.5 KiB (measured in
/// the integration tests) — small enough to live on core 0 of an
/// ESP32-S3 next to a radio stack that owns core 1. This crate makes
/// no timing assumptions and never blocks: every call is bounded,
/// allocation-free work.
pub struct DeadbandLink<const CH: usize, const N: usize, const MTU: usize = 80> {
    channels: [Channel; CH],
    /// The store-and-forward queue.
    pub queue: Queue<N>,
    /// The window budget ledger.
    pub ledger: Ledger,
    /// The frame packer.
    pub packer: Packer<MTU>,
}

impl<const CH: usize, const N: usize, const MTU: usize> DeadbandLink<CH, N, MTU> {
    /// Create a link with per-window byte and packet budgets. Channels
    /// start as `delta = 0, heartbeat = 0` (send everything) until
    /// configured with [`DeadbandLink::set_channel`] — a safe default
    /// that cannot silently swallow data.
    pub fn new(byte_budget: u32, packet_budget: u32) -> Self {
        DeadbandLink {
            channels: [Channel::new(0, 0); CH],
            queue: Queue::new(),
            ledger: Ledger::new(byte_budget, packet_budget),
            packer: Packer::new(),
        }
    }

    /// Configure one channel's deadband width (in the caller's scaled
    /// units) and heartbeat interval in seconds.
    ///
    /// This is a *reconfiguration*, not a reset: the channel's counters
    /// and its last-sent reference are preserved, so re-applying the
    /// same parameters (or raising the heartbeat to save battery) never
    /// silently loses accounting and never forces the next sample to
    /// send. Use [`DeadbandLink::reset_channel`] to forget a channel's
    /// last-sent reference, and note that a change of the value's
    /// *scale* needs that reset — the preserved reference would be
    /// meaningless in the new units.
    pub fn set_channel(&mut self, idx: usize, delta: i32, heartbeat_s: u32) {
        self.channels[idx].configure(delta, heartbeat_s);
    }

    /// Access a channel's counters.
    pub fn channel(&self, idx: usize) -> &Channel {
        &self.channels[idx]
    }

    /// Forget a channel's last-sent reference: the next sample offered
    /// on it is sent whatever the deadband says. The channel's counters
    /// are kept.
    pub fn reset_channel(&mut self, idx: usize) {
        self.channels[idx].reset();
    }

    /// Offer a scaled-integer sample on channel `idx` at `now_s`.
    /// The payload carried is the value's little-endian `i32` bytes.
    /// Priority is [`Priority::Telemetry`].
    pub fn offer(&mut self, idx: usize, value: i32, now_s: u32) -> OfferOutcome {
        self.enqueue(idx, value, Priority::Telemetry, &value.to_le_bytes(), now_s)
    }

    /// Offer a sample with an explicit payload and priority, still
    /// subject to the channel deadband. For state-class signals.
    pub fn offer_record(
        &mut self,
        idx: usize,
        value: i32,
        priority: Priority,
        payload: &[u8],
        now_s: u32,
    ) -> OfferOutcome {
        self.enqueue(idx, value, priority, payload, now_s)
    }

    /// Raise an alarm on channel `idx`: bypasses the deadband (alarms
    /// are not samples) and takes [`Priority::Alarm`]. The channel's
    /// counters and its last-sent reference are untouched — an alarm is
    /// not a sample of the channel's value.
    /// Returns the push outcome so evictions are visible.
    pub fn alarm(&mut self, idx: usize, payload: &[u8], now_s: u32) -> Option<PushOutcome> {
        let rec = Record::try_new(idx as u8, Priority::Alarm, 0, now_s, payload)?;
        Some(self.queue.push(rec))
    }

    /// A reconnect happened: reset the ledger to a fresh window and
    /// forget every channel's last-sent reference.
    ///
    /// The queue survives; queued records keep their order and priority.
    ///
    /// The deadband state is reset because the receiver's state is
    /// unknown after a link drop: keeping the old reference would let a
    /// small drift stay suppressed forever. The channel *counters* are
    /// kept — a reconnect is not a reset of the accounting. Use
    /// [`DeadbandLink::reconnect_preserving_deadband`] to keep the
    /// references (only safe when the receiver really did keep them).
    pub fn reconnect(&mut self) {
        self.ledger.new_epoch();
        for channel in self.channels.iter_mut() {
            channel.reset();
        }
    }

    /// A reconnect happened, but the deadband references are kept.
    ///
    /// Use this only when the receiver is known to have kept its state
    /// (for example a store-and-forward link that never lost an
    /// acknowledged frame).
    pub fn reconnect_preserving_deadband(&mut self) {
        self.ledger.new_epoch();
    }

    /// Pack the next frame (see [`Packer::pack_next`]).
    pub fn pack_next(&mut self, frame: &mut [u8]) -> Result<usize, Refusal> {
        self.packer
            .pack_next(&mut self.queue, &mut self.ledger, frame)
    }

    /// Deadband gate, queue push, commit — in that order.
    ///
    /// The channel's last-sent reference moves only when the queue
    /// actually stored the record: a record the queue rejected was
    /// never sent, so it must not be counted as sent (outside-builder
    /// finding ob-04 F2).
    fn enqueue(
        &mut self,
        idx: usize,
        value: i32,
        priority: Priority,
        payload: &[u8],
        now_s: u32,
    ) -> OfferOutcome {
        if !self.channels[idx].gate(value, now_s) {
            return OfferOutcome::Suppressed;
        }
        // The sequence number is stamped by the packer, in transmit
        // order; a queued record carries 0.
        let rec = Record::new(idx as u8, priority, 0, now_s, payload);
        let outcome = self.queue.push(rec);
        if outcome.is_stored() {
            self.channels[idx].commit_sent(value, now_s);
        }
        OfferOutcome::Queued(outcome)
    }
}

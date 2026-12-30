//! Per-channel deadband: send-on-delta against the last **sent** value,
//! plus a heartbeat that bounds silence.
//!
//! Values are caller-scaled integers (`i32`): a temperature in tenths of
//! a degree, a position in metres, a heart rate in bpm. Scaling is the
//! caller's choice; the deadband only compares differences.
//!
//! # Two counters, one meaning each
//!
//! The gate and the transport are counted separately, because they can
//! disagree (outside-builder finding ob-04 F2):
//!
//! - `offered` — samples handed to the channel.
//! - `passed` — samples that opened the gate (deadband or heartbeat).
//! - `sent` — samples actually committed for transmission, i.e. the
//!   transport accepted them. A sample the queue rejected is *not*
//!   counted as sent.
//! - `suppressed` — samples the gate closed on.
//!
//! The facade ([`crate::DeadbandLink`]) uses [`Channel::gate`] followed
//! by [`Channel::commit_sent`] so a rejected record leaves `sent`
//! untouched. A caller using [`Channel::offer`] alone has no queue to
//! reject anything, so the commit happens immediately.

/// What a channel decided about one offered sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Queue this sample for transmission.
    Send,
    /// Coalesced away: too close to the last sent value, heartbeat not due.
    Suppress,
}

/// Deadband state for one channel.
///
/// Invariants:
/// - Comparison is always against the last value actually *sent*, never
///   the last value *seen* — otherwise a slow drift in steps each smaller
///   than `delta` would never be reported (the classic deadband leak).
/// - `heartbeat_s == 0` disables the heartbeat; `delta == 0` sends every
///   sample (deadband off). Both are legitimate configurations.
#[derive(Clone, Copy, Debug)]
pub struct Channel {
    /// Minimum absolute change from the last sent value that earns a send.
    pub delta: i32,
    /// Maximum seconds of silence before a sample is sent regardless.
    pub heartbeat_s: u32,
    last_sent_value: Option<i32>,
    last_sent_s: u32,
    /// Samples offered.
    pub offered: u64,
    /// Samples that opened the deadband gate.
    pub passed: u64,
    /// Samples committed for transmission (the transport accepted them).
    pub sent: u64,
    /// Samples suppressed.
    pub suppressed: u64,
}

impl Channel {
    /// A channel with the given deadband width and heartbeat interval.
    pub const fn new(delta: i32, heartbeat_s: u32) -> Self {
        Channel {
            delta,
            heartbeat_s,
            last_sent_value: None,
            last_sent_s: 0,
            offered: 0,
            passed: 0,
            sent: 0,
            suppressed: 0,
        }
    }

    /// Apply new deadband parameters, keeping the channel's accounting
    /// and its last-sent reference.
    ///
    /// This is the "live policy update" path: raising a heartbeat to
    /// save battery must not wipe the counters or force the next sample
    /// to send. Use [`Channel::reset`] to forget the last-sent
    /// reference, and [`Channel::new`] for a channel that starts over.
    pub fn configure(&mut self, delta: i32, heartbeat_s: u32) {
        self.delta = delta;
        self.heartbeat_s = heartbeat_s;
    }

    /// Evaluate the deadband for a sample and update the counters,
    /// *without* committing the last-sent state.
    ///
    /// Returns `true` when the gate is open (the sample should be
    /// transmitted). The caller commits the sample with
    /// [`Channel::commit_sent`] once the transport has accepted it; if
    /// the transport rejects it, the last-sent reference is untouched
    /// and the next sample is judged against the previous one.
    pub fn gate(&mut self, value: i32, now_s: u32) -> bool {
        self.offered += 1;
        let send = match self.last_sent_value {
            None => true,
            Some(last) => {
                value.abs_diff(last) >= self.delta.unsigned_abs()
                    || (self.heartbeat_s > 0
                        && now_s.saturating_sub(self.last_sent_s) >= self.heartbeat_s)
            }
        };
        if send {
            self.passed += 1;
        } else {
            self.suppressed += 1;
        }
        send
    }

    /// Record that `value` was committed for transmission at `now_s`:
    /// the last-sent reference moves and `sent` is incremented.
    pub fn commit_sent(&mut self, value: i32, now_s: u32) {
        self.last_sent_value = Some(value);
        self.last_sent_s = now_s;
        self.sent += 1;
    }

    /// Offer a sample at time `now_s`. On [`Decision::Send`] the channel
    /// updates its last-sent state immediately — there is no queue here
    /// that could reject the sample.
    ///
    /// The facade uses [`Channel::gate`] and [`Channel::commit_sent`]
    /// instead, so a record the queue drops never counts as sent.
    pub fn offer(&mut self, value: i32, now_s: u32) -> Decision {
        if self.gate(value, now_s) {
            self.commit_sent(value, now_s);
            Decision::Send
        } else {
            Decision::Suppress
        }
    }

    /// Last value actually sent, if any.
    pub fn last_sent(&self) -> Option<i32> {
        self.last_sent_value
    }

    /// Forget the last-sent state: the next offered sample always sends.
    ///
    /// Use after a reconnect if the receiver's state is unknown. The
    /// counters are kept — this forgets a *reference value*, not the
    /// accounting.
    pub fn reset(&mut self) {
        self.last_sent_value = None;
        self.last_sent_s = 0;
    }
}

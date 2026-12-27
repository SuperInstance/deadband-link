//! Per-channel deadband: send-on-delta against the last **sent** value,
//! plus a heartbeat that bounds silence.
//!
//! Values are caller-scaled integers (`i32`): a temperature in tenths of
//! a degree, a position in metres, a heart rate in bpm. Scaling is the
//! caller's choice; the deadband only compares differences.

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
    /// Samples sent.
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
            sent: 0,
            suppressed: 0,
        }
    }

    /// Offer a sample at time `now_s`. On [`Decision::Send`] the channel
    /// updates its last-sent state immediately — the caller must actually
    /// enqueue the sample (the facade [`crate::DeadbandLink`] does).
    pub fn offer(&mut self, value: i32, now_s: u32) -> Decision {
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
            self.last_sent_value = Some(value);
            self.last_sent_s = now_s;
            self.sent += 1;
            Decision::Send
        } else {
            self.suppressed += 1;
            Decision::Suppress
        }
    }

    /// Last value actually sent, if any.
    pub fn last_sent(&self) -> Option<i32> {
        self.last_sent_value
    }

    /// Forget the last-sent state: the next offered sample always sends.
    /// Use after a reconnect if the receiver's state is unknown.
    pub fn reset(&mut self) {
        self.last_sent_value = None;
    }
}

//! The unit of work: one fixed-size telemetry record.
//!
//! A record is never split across frames (see [`crate::packer`]). Its
//! on-wire encoding is `9 + payload_len` bytes:
//! `[channel: u8][priority: u8][payload_len: u8][seq: u16 LE]
//!   [time_s: u32 LE][payload …]`.
//!
//! A packed frame is
//! `[epoch_lo: u8][count: u8][record …][epoch: u32 LE][crc16: u16 LE]`
//! — see [`crate::integrity`] for the trailer's integrity tag.

/// Largest payload a record can carry. With the default 80-byte MTU and
/// the 2-byte frame header, a maximal record still fits in one frame.
pub const MAX_PAYLOAD: usize = 32;

/// Frame header bytes prepended by the packer (`epoch_lo`, `count`).
///
/// `epoch_lo` is the low byte of the epoch, kept for cheap
/// correlation; the authoritative 32-bit epoch is in the frame trailer
/// (see [`FRAME_TRAILER`]).
pub const FRAME_HEADER: usize = 2;

/// Frame trailer bytes appended by the packer: a full 32-bit epoch
/// (`u32 LE`) followed by a CRC-16 integrity tag (`u16 LE`).
///
/// The trailer is reserved before records are chosen, so a frame never
/// exceeds the MTU and the CRC always covers a whole frame.
pub const FRAME_TRAILER: usize = 6;

/// Delivery priority. Declaration order is the sort order:
/// `Alarm > State > Telemetry`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Priority {
    /// Routine periodic samples. First to be coalesced, first to drop.
    Telemetry = 0,
    /// State changes a receiver must eventually see (mode, config echo).
    State = 1,
    /// Rare, must-not-lose events. Bypass deadband, jump the queue.
    Alarm = 2,
}

impl Priority {
    pub(crate) fn from_u8(v: u8) -> Self {
        match v {
            2 => Priority::Alarm,
            1 => Priority::State,
            _ => Priority::Telemetry,
        }
    }
}

/// One telemetry sample (or event), fixed size, copyable, no heap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    /// Producing channel index (0-based, caller's numbering).
    pub channel: u8,
    /// Priority class.
    pub priority: Priority,
    /// Link-wide transmit sequence number, assigned by the packer when
    /// the record is written into a frame (so it is monotonic in
    /// transmit order, whatever the priority ordering does).
    ///
    /// It is `0` while the record is still queued — the number only
    /// exists on the wire. A hole in the sequence means a record never
    /// reached the wire (rejected by the queue or evicted); a sample
    /// the deadband coalesced away consumes no sequence number at all.
    /// The counter wraps at 65536.
    pub seq: u16,
    /// Caller-supplied timestamp in seconds (monotonic clock of choice).
    pub time_s: u32,
    /// Payload bytes actually used (`<= MAX_PAYLOAD`).
    pub payload_len: u8,
    /// Fixed payload storage; bytes past `payload_len` are zero.
    pub payload: [u8; MAX_PAYLOAD],
}

impl Record {
    /// Create a record. `payload` longer than [`MAX_PAYLOAD`] is truncated
    /// — callers that cannot tolerate truncation should check first;
    /// [`Record::try_new`] is the checked form.
    pub fn new(channel: u8, priority: Priority, seq: u16, time_s: u32, payload: &[u8]) -> Self {
        let mut buf = [0u8; MAX_PAYLOAD];
        let n = payload.len().min(MAX_PAYLOAD);
        buf[..n].copy_from_slice(&payload[..n]);
        Record {
            channel,
            priority,
            seq,
            time_s,
            payload_len: n as u8,
            payload: buf,
        }
    }

    /// Checked constructor: `None` if `payload` exceeds [`MAX_PAYLOAD`].
    pub fn try_new(
        channel: u8,
        priority: Priority,
        seq: u16,
        time_s: u32,
        payload: &[u8],
    ) -> Option<Self> {
        if payload.len() > MAX_PAYLOAD {
            None
        } else {
            Some(Self::new(channel, priority, seq, time_s, payload))
        }
    }

    /// Bytes this record occupies inside a frame: `9 + payload_len`.
    pub fn encoded_len(&self) -> usize {
        9 + self.payload_len as usize
    }

    /// Payload as a slice.
    pub fn payload(&self) -> &[u8] {
        &self.payload[..self.payload_len as usize]
    }

    /// Write the wire encoding into `out`; returns bytes written, or
    /// `None` (writing nothing) if `out` is too small.
    pub fn encode_into(&self, out: &mut [u8]) -> Option<usize> {
        let n = self.encoded_len();
        if out.len() < n {
            return None;
        }
        out[0] = self.channel;
        out[1] = self.priority as u8;
        out[2] = self.payload_len;
        out[3..5].copy_from_slice(&self.seq.to_le_bytes());
        out[5..9].copy_from_slice(&self.time_s.to_le_bytes());
        out[9..n].copy_from_slice(self.payload());
        Some(n)
    }

    /// Decode one record from the front of `buf`; returns the record and
    /// bytes consumed, or `None` on a truncated/malformed buffer.
    pub fn decode_from(buf: &[u8]) -> Option<(Self, usize)> {
        if buf.len() < 9 {
            return None;
        }
        let len = buf[2] as usize;
        if len > MAX_PAYLOAD || buf.len() < 9 + len {
            return None;
        }
        let seq = u16::from_le_bytes([buf[3], buf[4]]);
        let time_s = u32::from_le_bytes([buf[5], buf[6], buf[7], buf[8]]);
        let rec = Record::new(
            buf[0],
            Priority::from_u8(buf[1]),
            seq,
            time_s,
            &buf[9..9 + len],
        );
        Some((rec, 9 + len))
    }
}

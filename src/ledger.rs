//! The link-window budget ledger.
//!
//! Each link window (one connection epoch) has a fixed capacity `C`,
//! expressed twice: a byte budget and a packet budget. At every instant
//!
//! ```text
//! gamma + H = C
//! ```
//!
//! where `gamma` is what the window has already spent and `H` is the
//! remaining headroom. Nothing in this crate can spend past `C`: the
//! packer asks the ledger first, and a refusal is a typed value with the
//! counts incremented — never a silent drop and never an overrun.
//!
//! On reconnect the caller starts a new epoch: budgets reset to full,
//! the queue (owned elsewhere) survives untouched.

/// Why the ledger (or packer) refused a frame or record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Frame did not fit the remaining byte headroom.
    ByteBudget {
        /// Bytes the frame needed.
        needed: u32,
        /// Bytes left in this window.
        headroom: u32,
    },
    /// The window's packet budget is exhausted.
    PacketBudget,
    /// A single record can never fit in an (empty) frame of this MTU.
    RecordTooLarge {
        /// Encoded length of the record.
        len: usize,
        /// MTU it had to fit in.
        mtu: usize,
    },
}

/// Byte + packet budgets for one link window / epoch.
#[derive(Clone, Copy, Debug)]
pub struct Ledger {
    /// Byte capacity `C` per window.
    pub byte_budget: u32,
    /// Packet capacity per window.
    pub packet_budget: u32,
    bytes_used: u32,
    packets_used: u32,
    epoch: u32,
    /// Frames refused for byte budget, cumulative across epochs.
    pub byte_refusals: u64,
    /// Frames refused for packet budget, cumulative across epochs.
    pub packet_refusals: u64,
}

impl Ledger {
    /// A ledger with per-window byte and packet capacities.
    pub const fn new(byte_budget: u32, packet_budget: u32) -> Self {
        Ledger {
            byte_budget,
            packet_budget,
            bytes_used: 0,
            packets_used: 0,
            epoch: 0,
            byte_refusals: 0,
            packet_refusals: 0,
        }
    }

    /// Current epoch (0 at construction, +1 per [`Ledger::new_epoch`]).
    pub fn epoch(&self) -> u32 {
        self.epoch
    }

    /// Bytes spent this window (`gamma`, byte side).
    pub fn bytes_used(&self) -> u32 {
        self.bytes_used
    }

    /// Packets spent this window (`gamma`, packet side).
    pub fn packets_used(&self) -> u32 {
        self.packets_used
    }

    /// Byte headroom `H = C - gamma`.
    pub fn byte_headroom(&self) -> u32 {
        self.byte_budget.saturating_sub(self.bytes_used)
    }

    /// Packet headroom.
    pub fn packet_headroom(&self) -> u32 {
        self.packet_budget.saturating_sub(self.packets_used)
    }

    /// Ask to spend one packet of `bytes` bytes. On success the spend is
    /// recorded; on refusal nothing is spent and the matching refusal
    /// counter is incremented.
    pub fn try_admit(&mut self, bytes: u32) -> Result<(), Refusal> {
        if self.packet_headroom() == 0 {
            self.packet_refusals += 1;
            return Err(Refusal::PacketBudget);
        }
        if bytes > self.byte_headroom() {
            self.byte_refusals += 1;
            return Err(Refusal::ByteBudget {
                needed: bytes,
                headroom: self.byte_headroom(),
            });
        }
        self.packets_used += 1;
        self.bytes_used += bytes;
        Ok(())
    }

    /// Start a new epoch (a reconnect happened): spend resets to zero,
    /// capacity is full again. Queued records are not the ledger's
    /// business and are unaffected.
    pub fn new_epoch(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.bytes_used = 0;
        self.packets_used = 0;
    }
}

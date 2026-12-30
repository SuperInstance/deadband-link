# CONTRACT — deadband-link
Agent-facing contract. If behaviour and this file disagree, that is a bug.

## Inputs
Per-channel scaled-integer samples (`i32`) with caller-supplied `now_s`;
per-channel config `(delta, heartbeat_s)`; alarm payloads (`<= 32` bytes);
window budgets `(byte_budget, packet_budget)`; reconnect signals via
`reconnect()` (resets the budgets *and* the deadband references) or
`reconnect_preserving_deadband()` (resets only the budgets), or
`Ledger::new_epoch()` (budgets only).
## Outputs
`OfferOutcome` (Suppressed | Queued(PushOutcome)); frames of `<= MTU`
bytes written by `pack_next` with their length; typed `Refusal`
(ByteBudget | PacketBudget | RecordTooLarge); typed `FrameError`
(TooShort | BadCrc | BadRecord | TooManyRecords) from
`integrity::decode_frame`; counters for offered, passed, sent,
suppressed, dropped (by priority), byte/packet refusals, oversize drops.

## Wire format
A frame is `[epoch_lo: u8][count: u8][record …][epoch: u32 LE]
[crc16: u16 LE]`. A record is 9 header bytes
(`channel, priority, len, seq u16 LE, time_s u32 LE`) plus its payload.
The CRC-16 covers every byte of the frame except the CRC field itself,
so a corrupted frame is detected, not decoded. The frame's epoch is the
full 32-bit value; the header's `epoch_lo` byte is only the low byte of
it, for cheap correlation. `seq` is a link-wide transmit sequence
number stamped by the packer: monotonic in transmit order, `0` while the
record is still queued. A hole in `seq` means a record never reached
the wire (rejected by the queue or evicted) — a coalesced-away sample
consumes no sequence number.

## Invariants (tested)
Ledger: gamma + H = C in bytes and packets at all times. Frames never
exceed MTU; records never split. A ledger refusal leaves the queue
unchanged. Deadband compares against last *sent* value. Overflow drops
lowest-priority oldest (or a strictly-lower incoming record), counted.
New epoch resets budgets, never the queue. A reconnect also forgets
every channel's last-sent reference; the channel counters survive it.
`set_channel` reconfigures a channel without resetting its counters or
its last-sent reference; `reset_channel` is the explicit reset.
`OfferOutcome::is_send()` is true only for a record the queue stored.
Sequence numbers on the wire are monotonic in transmit order. Every
frame carries a CRC-16 over its whole contents and the full 32-bit
epoch, and `integrity::decode_frame` rejects a corrupted frame whole.

## Refusals / errors
No panics on data paths: oversize payloads return `None` from
`try_new`/`alarm`; oversize records return `Refusal::RecordTooLarge`
and are drop-counted. `remove_at` out of bounds panics — programmer
error, documented. Channel indices out of range panic — programmer error.
A frame whose CRC does not match returns `FrameError::BadCrc`.

## Determinism
No randomness, no I/O, no clock, no allocation. Same inputs, same
outputs, cross-architecture. Caller supplies all time.

## License boundary
Original MIT code. The link envelope (80-byte MTU, ~60 s / ~20-packet
windows) was measured by the AGPL-3.0 NoModem project; no NoModem code
or text is used here.
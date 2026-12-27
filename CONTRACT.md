# CONTRACT — deadband-link
Agent-facing contract. If behaviour and this file disagree, that is a bug.

## Inputs
Per-channel scaled-integer samples (`i32`) with caller-supplied `now_s`;
per-channel config `(delta, heartbeat_s)`; alarm payloads (`<= 32` bytes);
window budgets `(byte_budget, packet_budget)`; reconnect signals via
`reconnect()` / `Ledger::new_epoch()`.
## Outputs
`OfferOutcome` (Suppressed | Queued(PushOutcome)); frames of `<= MTU`
bytes written by `pack_next` with their length; typed `Refusal`
(ByteBudget | PacketBudget | RecordTooLarge); counters for sent,
suppressed, dropped (by priority), byte/packet refusals, oversize drops.
## Invariants (tested)
Ledger: gamma + H = C in bytes and packets at all times. Frames never
exceed MTU; records never split. A ledger refusal leaves the queue
unchanged. Deadband compares against last *sent* value. Overflow drops
lowest-priority oldest (or a strictly-lower incoming record), counted.
New epoch resets budgets, never the queue.
## Refusals / errors
No panics on data paths: oversize payloads return `None` from
`try_new`/`alarm`; oversize records return `Refusal::RecordTooLarge`
and are drop-counted. `remove_at` out of bounds panics — programmer
error, documented. Channel indices out of range panic — programmer error.
## Determinism
No randomness, no I/O, no clock, no allocation. Same inputs, same
outputs, cross-architecture. Caller supplies all time.
## License boundary
Original MIT code. The link envelope (80-byte MTU, ~60 s / ~20-packet
windows) was measured by the AGPL-3.0 NoModem project; no NoModem code
or text is used here.

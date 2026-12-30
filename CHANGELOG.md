# Changelog

All notable changes to `deadband-link` are recorded here.

Evidence labels: `[proved]` ran it; `[measured]` observed count; `[design]`
design/architecture choice; `[inferred]` reasoned; `[unverified]` not
checked; `[speculation]` guess.

## [0.1.2] - 2026-12-30

### Changed
- Metadata only: added `documentation = "https://docs.rs/deadband-link"` to Cargo.toml so
  docs.rs is linked from crates.io (the 0.1.x crates were published before the
  documentation metadata convention). No code or behaviour change.

## 0.1.1 — 2026-12-29

Fixes the outside-builder findings ob-04 F1, F2, F3, F4, F5, F8 and F10
raised by `sensor-telemetry-gate` (see
`.research-cache/outside-builders/sensor-telemetry-gate/FINDINGS.md`).
The reproduction tests are `tests/ob04_findings.rs`; all seven failed on
0.1.0 and pass on 0.1.1 `[proved]`.

F6, F7, F9 and F11 were explicitly out of scope for this release
(F7 belongs to `honest-core`; F11 is a crates.io discoverability nit).

### Fixed

- **F1 — `reconnect()` resets the channels' deadband state.** A reconnect
  used to reset only the ledger epoch, so a channel kept comparing
  against its old last-sent value and a small drift after a link drop
  stayed suppressed forever. `reconnect()` now forgets every channel's
  last-sent reference; the channel *counters* survive, because a
  reconnect is not a reset of the accounting. `Channel::reset()` was
  unreachable through the facade — `reset_channel()` and
  `reconnect_preserving_deadband()` are now public. `[proved]`
- **F2 — a record the queue rejects is no longer counted as sent.**
  `OfferOutcome::is_send()` was `true` for
  `Queued(PushOutcome::DroppedIncoming)` and `Channel.sent` was
  incremented for a record the queue threw away. `is_send()` now means
  "stored in the queue", the channel's last-sent reference moves only
  when the record was actually stored, and `Channel` separates the two
  counts: `passed` (the gate opened) and `sent` (the transport accepted
  it). `[proved]`
- **F3 — sequence numbers follow transmit order.** Per-channel sequence
  numbers were assigned at enqueue, so priority packing could put a
  higher number on the wire before a lower one — a sequence hole that
  healed inside one frame, with no loss at all. The packer now stamps a
  link-wide transmit sequence number as it writes each record, so the
  numbers on the wire are monotonic in transmit order. `[proved]`
- **F4 — `Record::seq` documentation matches the behaviour.** The doc
  claimed a sequence gap reveals suppression; suppressed samples consume
  no sequence number. The doc now says what a gap does mean: a record
  that never reached the wire (rejected by the queue or evicted). `[proved]`
- **F5 — frames carry an integrity tag.** A single flipped payload bit
  used to decode as a valid record (`100` read back as `101`). Every
  frame now ends with a CRC-16/CCITT-FALSE trailer over the whole frame,
  and the new `integrity` module ships `verify_frame()` and a checked
  `decode_frame()` so the safe path is the easy path. `[proved]`
- **F8 — the frame carries the full epoch.** The header only carried
  `epoch_lo`, so epoch 0 and epoch 256 produced byte-identical frames.
  The trailer carries the full 32-bit epoch next to the CRC. `[proved]`
- **F10 — `set_channel` no longer silently resets a channel.**
  Reconfiguring a channel used to wipe `offered`, `sent`, `suppressed`
  and the last-sent reference. `set_channel` is now a reconfiguration:
  the new parameters are applied, the accounting and the last-sent
  reference are kept. `reset_channel()` is the explicit reset. `[proved]`

### Changed

- **Wire format.** A frame is now
  `[epoch_lo: u8][count: u8][record …][epoch: u32 LE][crc16: u16 LE]`.
  The 2-byte header is unchanged, so a receiver that reads the header
  still reads it correctly, but it must now skip the 6-byte trailer.
  `[design]`
- **Cost of the trailer.** `[measured]` At the 80-byte MTU the trailer
  reserves 6 bytes, so a frame holds five 13-byte records instead of
  six. The host simulation (`experiments/sim.py`, same policy, same
  seed) spends 359 packets instead of 312 for the same 30 minutes, and
  still drops nothing and still delivers all six alarms. The table in
  `README.md` was re-measured with the new frame format.
- **`Record::seq` is a link-wide transmit sequence number**, stamped by
  the packer when the record is written into a frame. A record that is
  still queued carries `0`. The counter wraps at 65536.
- **`OfferOutcome::is_send()` means "stored in the queue"** — `false`
  for a suppressed sample and for a sample the queue rejected.
  `PushOutcome::is_stored()` is the same question asked of a push.
- **`Channel` gained `passed`** (samples that opened the deadband gate)
  next to `sent` (samples the transport accepted).
- **New `Channel` API**: `configure()` (reconfigure, keeping state),
  `gate()` (decide without committing), `commit_sent()` (commit).
  `Channel::offer()` keeps its old self-contained behaviour.
- **New `DeadbandLink` API**: `reset_channel()`,
  `reconnect_preserving_deadband()`.
- **New `integrity` module**: `crc16()`, `verify_frame()`,
  `decode_frame()`, `FrameError`, `CRC_LEN`.
- **`Packer` has a private field now** (`next_seq`), so it can no
  longer be built with a struct literal outside the crate; use
  `Packer::new()`.

### Unchanged

- Still `no_std`, no `alloc`, zero dependencies, `forbid(unsafe_code)`,
  MSRV 1.70.
- The ledger, the queue overflow policy, the deadband comparison
  (against the last *sent* value), and the typed refusals are untouched.
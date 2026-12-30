# OB04 repro — outside-builder findings on deadband-link 0.1.0

> **Resolved in 0.1.1.** All seven tests below now pass against the
> fixed crate: `cargo test` reports 7 passed for `ob04_findings`
> `[proved]`. What changed, and the wire-format cost, is written up in
> `CHANGELOG.md` (0.1.1). The table below is kept as the original
> 0.1.0 reproduction record.

Working copy: `.research-cache/deadband-link` (published deadband-link 0.1.0).
Test file: `tests/ob04_findings.rs` (registered as `[[test]] name = "ob04_findings"` in `Cargo.toml`).
Run: `cargo test --offline`. Baseline unchanged: **10 integration + 1 doc test pass**; the **7 new tests below fail** on current 0.1.0 because each asserts the desired ndb-02 behaviour. `src/` is untouched.

Evidence labels: `[proved]` ran it; `[measured]` observed count; `[design]` design/architecture note; `[inferred]` reasoned; `[unverified]` not checked; `[speculation]` guess.

| Finding | Test name | Assertion (desired behaviour) | Observed failure on current 0.1.0 | Reproduces | Evidence |
|---|---|---|---|---|---|
| F1 (medium) | `f1_reconnect_resets_channel_deadband_state` | After `reconnect()`, `channel(0).last_sent()` is `None` and offering 110 is not `Suppressed` (reconnect resets deadband state; `Channel::reset()` is otherwise unreachable through immutable `channel()`). | `F1: reconnect() reset only the ledger epoch: channel(0).last_sent()=Some(100), offer(0, 110, 2) after reconnect returned Suppressed` | **yes** | `[proved]` |
| F2 (medium) | `f2_queue_rejection_is_not_reported_as_sent` | When two alarms fill the queue and `offer(0,100,1)` is rejected, `outcome.is_send()` is false and `Channel.sent == 0` (dropped incoming must not count as sent). | `F2: queue rejected the incoming record (outcome=Queued(DroppedIncoming), queue.dropped=1), yet is_send()=true and Channel.sent=1 (offered=1, suppressed=0, last_sent=Some(100))` | **yes** | `[proved]` |
| F3 (medium) | `f3_sequence_numbers_follow_transmit_order` | Clean zero-loss telemetry-then-alarm frame on one channel transmits per-channel seqs `[0, 1]` (monotonic in transmit order; no in-frame hole). | `transmit order (priority, seq) = [(Alarm, 1), (Telemetry, 0)]; expected seq [0, 1] with no hole that heals in-frame` (`left: [1, 0] right: [0, 1]`) | **yes** | `[proved]` |
| F4 (low) | `f4_sequence_gap_docs_match_behaviour` | Docs and behaviour agree: either two suppressed samples consume seqs (next queued seq `3`, so gaps reveal suppression) or `Record::seq` no longer claims gaps reveal suppression. | `two suppressed samples consumed no seq (first seq=0, next queued seq=1, expected 3 if gaps reveal suppression); Record::seq docs still claim gaps reveal suppression (docs_claim=true)` | **yes** | `[proved]` |
| F5 (medium) | `f5_frames_carry_or_document_integrity` | Frame carries integrity bytes beyond the record (CRC/MAC/trailer or header integrity tag) or docs explicitly require transport integrity. Current payload bit-flip is shown in failure: `100 -> 101`. | `frame is 15 bytes = 2-byte header + 13-byte record (bytes beyond records=0, no CRC/MAC/trailer); flipping one payload bit still decodes as a valid record reading Some(101); docs mention integrity=false` | **yes** | `[proved]` |
| F8 (low) | `f8_epoch_wrap_distinguishable_or_documented` | A byte-identical record packed at epoch 0 vs epoch 256 produces distinguishable frames (wider epoch or frame sequence), or docs warn that `epoch_lo` wraps. | `F8: epoch 0 frame (len 15, header [0, 1]) and epoch 256 frame (len 15, header [0, 1]) are byte-identical for a byte-identical record: epoch_lo u8 wraps at 256 and no frame sequence distinguishes windows (docs_warn=false)` | **yes** | `[proved]` |
| F10 (low) | `f10_set_channel_reset_is_not_silent` | Re-calling `set_channel(0, 50, 0)` with identical parameters preserves counters/last-sent state (next offer 110 suppressed) or the reset is explicitly documented. | `F10: re-calling set_channel with identical parameters silently reset channel state (offered=0, sent=0, suppressed=0, last_sent=None, next offer(110)=Queued(Stored)); expected preserved counters/last_sent or an explicit doc warning (documented=false)` | **yes** | `[proved]` |
| F6 (low) | — (excluded) | Per-window/epoch budgets lack hourly/rolling cap and receiver gap/liveness companion. | No test added: design/architecture feature addition, explicitly out of scope per task ("Do NOT expand scope for F6/F7/F9"). | no (excluded) | `[design]` |
| F7 (low) | — (excluded) | `honest-core Chain` keeps only head/count; row-level tamper localization needs caller-stored per-row heads. | No test added: belongs to `honest-core` not deadband-link, and is an API-friction/design note; out of scope per task. | no (excluded) | `[design]` |
| F9 (low) | — (excluded) | No hysteresis/Schmitt or relative-band mode in `Channel`. | No test added: feature/design gap (documented suggestion to pair with another crate), explicitly out of scope per task. | no (excluded) | `[design]` |
| F11 (nit) | — (excluded) | crates.io 'telemetry' search discoverability mismatch (and `seqe-guard` naming). | No test added: crates.io/network/discoverability nit; task scopes to F1-F10 and forbids network. | no (excluded) | `[unverified]` (not network-checked here) |

## Notes / assumptions for ndb-02

- All tests compile against the current public API (no new APIs assumed and no source edits), so the crate's existing suite still builds and passes.
- `F4`, `F5`, `F8`, `F10` deliberately accept either the behaviour fix or the explicitly documented behaviour in the crate's docs/source, matching each finding's stated suggestion (docs-or-behaviour). If ndb-02 fixes only the documentation, the doc-text check in the test passes; if it fixes behaviour, the runtime assertion passes.
- `F1` asserts the facade-level desired path that `reconnect()` resets channel deadband state (the only reachable reset path today is absent). If ndb-02 instead adds a separate mutable/reset accessor and leaves `reconnect()` untouched, update this test to exercise that accessor.
- `F3` asserts per-channel seqs are monotonic in transmit order; if ndb-02 assigns sequence numbers at pack/transmit time or uses a separate sequence space per class, verify the assertion's expected `[0, 1]` still matches the chosen design.
- `F5` checks for integrity bytes beyond records or an integrity/CRC/checksum/auth mention in source/docs (the crate has no public frame decoder to call); if ndb-02 adds a frame-decoding API, tighten this test to assert the corrupted frame is rejected by it.
- `Cargo.toml` change is only the added `[[test]]` entry for `tests/ob04_findings.rs` because the packaged manifest sets `autotests = false`; `src/` is untouched and zero dependencies were added.

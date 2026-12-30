# deadband-link

**Telemetry over an extreme link: deadband coalescing + a byte-budget
ledger + priority store-and-forward.** `no_std`, no alloc, zero
dependencies, `forbid(unsafe_code)`, MIT.

## The problem this answers

The NoModem project (software LTE on an ESP32-S3) measured a link
envelope that breaks every default telemetry habit:

- **80-byte MTU** — a frame holds a handful of small records, not a batch.
- **0.4–2 s per small uplink packet** — packets, not bytes, are the
  scarce currency; an idle second spent sending a redundant sample is gone.
- **The link lives ~60 s / ~20 uplink packets, then drops** and
  auto-reconnects — any window may be the last for a while, and the
  budget resets on reconnect whether you spent it wisely or not.
- **The radio owns core 1** — telemetry policy must be cheap, bounded,
  allocation-free work that can live on core 0 and never block.

> **License boundary.** NoModem is AGPL-3.0. This crate is **original
> code, written from the measured constraints above and nothing else**:
> no NoModem code, structure, or text was copied or adapted. The
> constraints are facts about a link; the policy here is ours. This
> crate is MIT-licensed. If you build on NoModem itself, its AGPL-3.0
> terms apply to *that* work, not to this crate.

Question: *how should telemetry cross such a link?* Answer: most of it
shouldn't — and the part that should must be able to prove it stayed
inside the window's budget.

## The policy, in three pieces

1. **Deadband coalescing** (`channel`). Each channel sends on delta
   against the last **sent** value (never the last *seen* — comparing
   against last-seen lets a slow drift leak forever in sub-delta steps),
   with a per-channel heartbeat that bounds silence. Alarms bypass the
   deadband entirely.
2. **Budget ledger** (`ledger`). Every window has capacity `C`, in
   bytes *and* packets. Spent `gamma` + headroom `H` = `C`, always.
   The packer asks before spending; a refusal is a typed `Refusal`
   value with a counter incremented — never a silent drop, never an
   overrun. `new_epoch()` on reconnect resets the spend; the queue
   survives.
3. **Priority store-and-forward** (`queue`, `packer`). Records wait
   out dead windows in a fixed-capacity queue and leave alarm-first,
   then state, then telemetry, FIFO within a class. Frames are packed
   to `<= MTU` (const generic, default 80); a record is never split.
   Overflow drops the lowest-priority oldest record, counted, by
   priority class.

Packing is peek-then-commit: if the ledger refuses a frame, the queue
is left exactly as it was. Nothing is consumed by a failed attempt.

**Frame integrity.** Every packed frame ends with a 6-byte trailer: the
full 32-bit epoch and a CRC-16 over the whole frame. A bit flip on the
radio link is *detected* instead of being decoded as a valid-but-wrong
reading, and the epoch in the trailer identifies the window (the
header's `epoch_lo` byte only carries its low 8 bits). The trailer is
reserved before records are chosen, so a frame never overflows — and at
the 80-byte MTU it costs one 13-byte record per frame (6 -> 5).
`integrity::verify_frame` and `integrity::decode_frame` do the check
for you.

**Batching rule (caller-side, used in the simulation):** don't call
`pack_next` the instant one record lands — you will spend whole packets
on single records. Transmit when an alarm is queued, when a full frame
is available, or in the last seconds of a window (flush partial).

## When to use it / when NOT

**Use it when** your link is packet-expensive and windowed (cellular
IoT with tiny MTUs, LoRa, satellite store-and-forward, intermittent
mesh), your signals are mostly slow, and losing intermediate samples
is acceptable but losing *alarms* or *budget discipline* is not.

**Do NOT use it when**

- You need the waveform, not the story: deadband is lossy by design.
  In the simulation below, the fast vitals channel kept 770 of 1,800
  samples and the bursty accel channel 569 of 1,800. If a clinician or
  a control loop needs every sample, this is the wrong tool.
- Your link is cheap and continuous — deadband only adds staleness.
- A channel changes faster than its heartbeat for long stretches:
  the deadband stops helping (nearly everything sends) while the
  batching rule still adds up to a frame-fill of latency. Size
  `delta` per channel or set `delta = 0` (deadband off) for that
  channel and let priority + ledger do the work.
- You need delivery *guarantees* across power loss: the queue is RAM.
  Persist it yourself if the device can die mid-window.

## Simulation (host, deterministic)

`experiments/sim.py` (Python, seed 42, no dependencies) mirrors the
crate's policy and pits it against a naive FIFO send-everything policy
using the same frame format and queue capacity. Six channels over
30 min: slow temp/humidity/pressure, GPS-ish steps, fast vitals-like,
bursty accel, plus rare alarms. Link: 60 s up / 10 s reconnect,
20 packets per window, 1 s per packet, 80-byte frames, 13-byte records
(5 per frame, with the 6-byte integrity trailer). 4,506 samples
generated.

| metric | naive FIFO | deadband-link |
|---|---|---|
| packets used | 520 | **359** (−31%) |
| samples suppressed by deadband | 0 | 3,009 (67%) |
| records dropped (queue overflow) | 1,700 | **0** |
| delivered samples | 2,550 | 1,497 |
| mean staleness at delivery | 87.08 s | **3.71 s** |
| alarm latency (mean) | 91.0 s | **2.17 s** |
| alarms delivered | 4 / 6 | **6 / 6** |
| windows exhausted | 26 / 26 (100%) | **0 / 26 (0%)** |

**Honest losses.** The naive policy *delivers more raw samples*
(2,550 vs 1,497) — that is the trade, stated plainly: deadband-link
delivers fewer, fresher, prioritised samples and spends 31% fewer
packets doing it, while the naive queue silently drops 1,700 records
(including, in effect, an alarm's timeliness: one alarm arrived after
the run's accounting of useful latency, mean 91.0 s) and exhausts every
single window. If your application values sample count over freshness
and alarm latency, the naive column is your answer and this crate is
not. Staleness is measured only over delivered samples in both
columns. The batching rule trades a bounded wait (until a frame fills,
an alarm lands, or the window is about to close) for packet economy.

Reproduce: `python3 experiments/sim.py`.

## ESP32-S3 envelope

- `DeadbandLink<6, 32, 80>` (6 channels, 32-record queue, 80-byte MTU)
  is **1,840 bytes** of state (measured by an integration test that
  fails if it grows past 2.5 KiB).
- No heap, no locks, no clock reads, no radio assumptions: callers pass
  `now_s` in. Every operation is bounded array work — core-0 friendly
  next to a radio stack that owns core 1.
- Wire format per record: 9-byte header
  (`channel, priority, len, seq u16 LE, time_s u32 LE`) + payload
  (≤ 32 bytes); frame: 2-byte header (`epoch_lo, count`) + records +
  6-byte trailer (`epoch u32 LE, crc16 u16 LE`). The `seq` is a
  link-wide transmit sequence number, stamped by the packer, so it is
  monotonic in transmit order; a hole means a record never reached the
  wire (the queue dropped it), never that a sample was coalesced away.

## Invariants (tested)

1. `gamma + H = C` in the ledger, in bytes and in packets, at all times.
2. A frame never exceeds `MTU`; a record is never split across frames.
3. A ledger refusal leaves the queue byte-for-byte unchanged.
4. Deadband compares against last sent, so monotone drift in sub-delta
   steps is reported within one accumulated delta.
5. Overflow only ever drops the lowest-priority oldest record, or the
   incoming record if it is strictly the lowest — and always counts it.
6. Reconnect (`new_epoch`) resets budgets and never touches the queue.
7. A reconnect also forgets every channel's last-sent reference (the
   receiver's state is unknown after a link drop); the channel counters
   survive it.
8. `set_channel` reconfigures a channel: its counters and its
   last-sent reference are kept, so a live policy update loses no
   accounting. `reset_channel` is the explicit reset.
9. Sequence numbers on the wire are monotonic in transmit order, so
   priority packing cannot produce a hole that heals inside one frame.
10. Every frame carries a CRC-16 over its whole contents and the full
    32-bit epoch; `integrity::decode_frame` rejects a corrupted frame
    as a whole.

## Near-miss routing — what this crate is *not*

- **sensor-geometry** — where sensors *are* and how their geometry
  constrains what can be known. This crate starts after a sample exists.
- **conservation-core** — general conservation-law machinery. The
  ledger's `gamma + H = C` is one small, link-specific budget, not a
  conservation framework.
- **escrow-budget** — budget held *between agents* against delegation
  faults (double-spend, retries, partitions). This ledger is one
  device's window budget against a radio schedule; no escrow, no agents.
- **agent-perception** — deciding what a stream *means*. This crate
  decides what a stream can *afford to say*; it never interprets values
  beyond comparing them to the last sent one.

Improve/expand invitations: per-channel adaptive deltas (delta as a
function of recent variance), a persistence adapter trait for the
queue, and a receiver-side reassembly/gap-report companion crate are
all welcome — open an issue or a PR.

## Usage

```rust
use deadband_link::DeadbandLink;

let mut link = DeadbandLink::<6, 32, 80>::new(20 * 80, 20);
link.set_channel(0, 5, 120); // temp, tenths: delta 0.5, heartbeat 120 s
link.offer(0, 215, 0);       // sent (first sample)
link.offer(0, 217, 10);      // suppressed: +0.2 < delta
link.alarm(0, &[1], 11);     // bypasses deadband, jumps the queue
let mut frame = [0u8; 80];
let n = link.pack_next(&mut frame).unwrap(); // charge ledger, fill frame
link.reconnect();            // new epoch: budgets reset, queue survives,
                               // and the deadband reference is forgotten
```

MSRV 1.70. License MIT.

#!/usr/bin/env python3
"""
deadband-link host simulation (deterministic, seed 42).

Mirrors the crate's policy in Python (deadband vs last *sent*, heartbeat,
priority store-and-forward, 80-byte frames, records never split, ledger
of 20 packets / 1600 bytes per window) and compares it against a naive
FIFO send-everything policy using the same frame format and the same
queue capacity.

Link model (the NoModem-measured envelope, see README):
  - cycle: 60 s link-up window + 10 s reconnect gap
  - per window: at most 20 frames (packets), each frame takes 1 s to send
  - frame: 2-byte header + records of 13 bytes (9 header + 4 payload)
    + 6-byte trailer (32-bit epoch + CRC-16)
    -> at most 5 records per 80-byte frame

Channels (30 minutes = 1800 s):
  0 temp      every 10 s, slow random walk,        delta 5,   heartbeat 120
  1 humidity  every 10 s, slow random walk,        delta 4,   heartbeat 120
  2 gps_step  every  5 s, mostly-still steps,      delta 3,   heartbeat  60
  3 pressure  every 10 s, very slow drift,         delta 2,   heartbeat 180
  4 vitals    every  1 s, fast oscillation,        delta 6,   heartbeat  30
  5 accel     every  1 s, bursty,                  delta 40,  heartbeat  30
  alarms: rare events (mean gap ~300 s) on channel 0, priority alarm,
          bypass deadband in the deadband policy; in the naive policy
          they are ordinary FIFO records.

Run: python3 experiments/sim.py   (prints the table used in README.md)
"""
import random
from collections import deque

SEED = 42
DURATION = 1800
WINDOW_UP = 60
CYCLE = 70            # 60 s up + 10 s reconnect
PACKETS_PER_WINDOW = 20
BYTES_PER_WINDOW = 20 * 80
MTU = 80
FRAME_HEADER = 2
FRAME_TRAILER = 6     # 4-byte epoch + 2-byte CRC-16
REC = 13              # 9-byte record header + 4-byte payload
PER_FRAME = (MTU - FRAME_HEADER - FRAME_TRAILER) // REC   # 5
QUEUE_CAP = 256

# name, period_s, delta, heartbeat_s, generator kind
CHANNELS = [
    ("temp",     10, 5,  120, "walk_slow"),
    ("humidity", 10, 4,  120, "walk_slow"),
    ("gps_step",  5, 3,   60, "steps"),
    ("pressure", 10, 2,  180, "walk_vslow"),
    ("vitals",    1, 6,   30, "fast"),
    ("accel",     1, 40,  30, "burst"),
]
PRI_T, PRI_S, PRI_A = 0, 1, 2


def gen_series(rng):
    """Return list of (t, channel, value, priority) sample events + alarms."""
    events = []
    state = {}
    for idx, (name, period, _d, _h, kind) in enumerate(CHANNELS):
        v = {"walk_slow": 200, "walk_vslow": 1000, "walk_slow2": 500,
             "steps": 0, "fast": 70, "burst": 0}[kind if kind != "walk_slow" or idx == 0 else "walk_slow2"]
        state[idx] = v
        t = 0
        while t < DURATION:
            if kind == "walk_slow":
                v += rng.choice([-1, 0, 0, 1])
            elif kind == "walk_vslow":
                v += rng.choice([0, 0, 0, 1, -1])
            elif kind == "steps":
                v += rng.choice([0, 0, 0, 0, 1, 2, 8])
            elif kind == "fast":
                v += rng.randint(-9, 9)
            elif kind == "burst":
                v = rng.randint(0, 30) if rng.random() < 0.8 else rng.randint(60, 160)
            state[idx] = v
            events.append((t, idx, v, PRI_T))
            t += period
    # rare alarms
    t = rng.randint(60, 240)
    while t < DURATION:
        events.append((t, 0, 999, PRI_A))
        t += rng.randint(180, 420)
    events.sort(key=lambda e: e[0])
    return events


class Deadband:
    def __init__(self):
        self.last_sent = {}
        self.last_s = {}

    def offer(self, ch, value, t):
        _n, _p, delta, hb, _k = CHANNELS[ch]
        if ch not in self.last_sent:
            send = True
        else:
            send = abs(value - self.last_sent[ch]) >= delta or (t - self.last_s[ch]) >= hb
        if send:
            self.last_sent[ch] = value
            self.last_s[ch] = t
        return send


def run(events, use_deadband):
    """Simulate one policy. Returns metrics dict."""
    queue = deque()          # records: (t_gen, ch, pri)
    db = Deadband()
    suppressed = 0
    dropped = 0
    delivered = []           # (t_gen, t_delivered, pri)
    kept_by_channel = [0] * len(CHANNELS)
    packets = 0
    windows = 0
    windows_exhausted = 0
    ei = 0
    t = 0
    while t < DURATION:
        cycle_start = (t // CYCLE) * CYCLE
        in_window = (t - cycle_start) < WINDOW_UP
        # ingest all events up to now
        while ei < len(events) and events[ei][0] <= t:
            et, ch, val, pri = events[ei]
            ei += 1
            if use_deadband and pri != PRI_A and not db.offer(ch, val, et):
                suppressed += 1
                continue
            rec = (et, ch, pri)
            if len(queue) >= QUEUE_CAP:
                if use_deadband:
                    # drop lowest priority, oldest (crate policy)
                    victim = min(range(len(queue)), key=lambda i: (queue[i][2], i))
                    if pri >= queue[victim][2]:
                        del queue[victim]
                        dropped += 1
                        queue.append(rec)
                    else:
                        dropped += 1
                else:
                    queue.popleft()   # naive FIFO drop-oldest
                    dropped += 1
                    queue.append(rec)
            else:
                queue.append(rec)
        if in_window:
            # per-window budgets tracked by window index
            widx = t // CYCLE
            if widx != run.cur_window:
                run.cur_window = widx
                run.win_packets = 0
                windows += 1
                if run.prev_exhausted:
                    windows_exhausted += 1
                run.prev_exhausted = False
            send_now = bool(queue)
            if use_deadband and queue:
                # Batching rule (documented in README): transmit when an
                # alarm is queued, when a full frame is available, or in
                # the last 5 s of the window (flush partial). Packing every
                # trickle sample into its own frame would waste the very
                # packets the deadband saved.
                pos = t - cycle_start
                has_alarm = any(r[2] == PRI_A for r in queue)
                send_now = has_alarm or len(queue) >= PER_FRAME or pos >= WINDOW_UP - 5
            if send_now and run.win_packets < PACKETS_PER_WINDOW:
                # build one frame
                frame_recs = []
                if use_deadband:
                    # priority order, FIFO within class, never split
                    order = sorted(range(len(queue)), key=lambda i: (-queue[i][2], i))
                    chosen = []
                    for i in order:
                        if len(chosen) < PER_FRAME:
                            chosen.append(i)
                    frame_recs = [queue[i] for i in chosen]
                    for i in sorted(chosen, reverse=True):
                        del queue[i]
                else:
                    for _ in range(min(PER_FRAME, len(queue))):
                        frame_recs.append(queue.popleft())
                packets += 1
                run.win_packets += 1
                if run.win_packets >= PACKETS_PER_WINDOW:
                    run.prev_exhausted = True
                for (gt, ch, pri) in frame_recs:
                    delivered.append((gt, t + 1, pri))
                    kept_by_channel[ch] += 1
                t += 1   # 1 s per packet
                continue
        t += 1
    if run.prev_exhausted:
        windows_exhausted += 1
    # drain remaining events count for accounting
    remaining = len(queue) + (len(events) - ei)
    tel_del = [d - g for (g, d, p) in delivered if p == PRI_T]
    alm_del = [d - g for (g, d, p) in delivered if p == PRI_A]
    alm_total = sum(1 for e in events if e[3] == PRI_A)
    return {
        "packets": packets,
        "delivered": len(delivered),
        "suppressed": suppressed,
        "dropped": dropped,
        "undelivered_end": remaining - (len(events) - ei) if False else len(queue),
        "mean_staleness_s": round(sum(tel_del) / len(tel_del), 2) if tel_del else None,
        "alarm_mean_latency_s": round(sum(alm_del) / len(alm_del), 2) if alm_del else None,
        "alarms_delivered": f"{len(alm_del)}/{alm_total}",
        "kept_by_channel": kept_by_channel,
        "windows": windows,
        "windows_exhausted": windows_exhausted,
        "pct_windows_exhausted": round(100.0 * windows_exhausted / windows, 1) if windows else 0.0,
    }


run.cur_window = -1
run.win_packets = 0
run.prev_exhausted = False


def main():
    rng = random.Random(SEED)
    events = gen_series(rng)
    total = len(events)
    out = {}
    for name, flag in [("naive_fifo", False), ("deadband_link", True)]:
        run.cur_window = -1
        run.win_packets = 0
        run.prev_exhausted = False
        out[name] = run(events, flag)
    print(f"seed={SEED} duration={DURATION}s samples_generated={total} "
          f"windows_cycle={CYCLE}s up={WINDOW_UP}s cap={PACKETS_PER_WINDOW} pkt/window")
    for name, m in out.items():
        print(name, m)


if __name__ == "__main__":
    main()

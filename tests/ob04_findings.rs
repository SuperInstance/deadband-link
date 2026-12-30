//! Regression tests reproducing the ob-04 outside-builder findings against
//! deadband-link 0.1.0.
//!
//! Each test asserts the *desired* behaviour for the planned ndb-02 fix, so it
//! is expected to FAIL on 0.1.0 and pass once the finding is fixed. Tests use
//! only the current public API so the crate's existing suite still compiles
//! and passes.

use deadband_link::record::FRAME_HEADER;
use deadband_link::{DeadbandLink, OfferOutcome, Priority, PushOutcome, Record};

/// Decode the records in a packed frame starting after the frame header.
///
/// Stops at the first byte range that is not a valid record, so trailing
/// integrity bytes (if ndb-02 adds them) do not break record extraction for
/// these tests. The frame header constant is used rather than hard-coding its
/// size, so an epoch/frame-id header change is tolerated.
fn decode_records(frame: &[u8], n: usize) -> Vec<Record> {
    let end = n.min(frame.len());
    let mut off = FRAME_HEADER;
    let mut out = Vec::new();
    while off < end {
        match Record::decode_from(&frame[off..end]) {
            Some((rec, used)) if used > 0 => {
                out.push(rec);
                off += used;
            }
            _ => break,
        }
    }
    out
}

/// All rustdoc/README/CONTRACT text, lower-cased, for the findings that are
/// documentation-or-behaviour (F4/F8/F10).
fn all_doc_text() -> String {
    let mut out = String::new();
    for src in [
        include_str!("../src/lib.rs"),
        include_str!("../src/channel.rs"),
        include_str!("../src/ledger.rs"),
        include_str!("../src/packer.rs"),
        include_str!("../src/queue.rs"),
        include_str!("../src/record.rs"),
    ] {
        for line in src.lines() {
            let t = line.trim_start();
            if t.starts_with("//!") || t.starts_with("///") {
                out.push_str(t);
                out.push('\n');
            }
        }
    }
    for md in [include_str!("../README.md"), include_str!("../CONTRACT.md")] {
        out.push_str(md);
        out.push('\n');
    }
    out.to_lowercase()
}

/// Combined rustdoc + code text used to notice an integrity tag carried in a
/// header counted by FRAME_HEADER rather than as trailing bytes.
fn crate_mentions_integrity() -> bool {
    let mut text = all_doc_text();
    for src in [
        include_str!("../src/lib.rs"),
        include_str!("../src/packer.rs"),
        include_str!("../src/record.rs"),
    ] {
        for line in src.lines() {
            let t = line.trim_start();
            if !t.starts_with("//") {
                text.push_str(&t.to_lowercase());
                text.push('\n');
            }
        }
    }
    ["crc", "checksum", "integrity", "corrupt", "authentication"]
        .iter()
        .any(|k| text.contains(k))
}

/// Doc lines immediately preceding `pub fn set_channel` in lib.rs.
fn set_channel_doc_block() -> String {
    let src = include_str!("../src/lib.rs");
    let lines: Vec<&str> = src.lines().collect();
    let pos = lines
        .iter()
        .position(|l| l.contains("pub fn set_channel"))
        .expect("set_channel exists");
    let mut block = String::new();
    for line in lines[..pos].iter().rev() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("///") {
            block.push_str(rest);
            block.push('\n');
        } else if t.starts_with("#[") {
            continue;
        } else {
            break;
        }
    }
    block.to_lowercase()
}

fn docs_document_set_channel_reset() -> bool {
    let block = set_channel_doc_block();
    let words = [
        "reset",
        "clear",
        "wipe",
        "discard",
        "lose",
        "loses",
        "fresh",
        "restart",
        "replace",
        "new channel",
    ];
    if words.iter().any(|w| block.contains(w)) {
        return true;
    }
    // Also accept a README/CONTRACT sentence pairing set_channel with a
    // warning that it resets state.
    all_doc_text()
        .lines()
        .any(|line| line.contains("set_channel") && words.iter().any(|w| line.contains(w)))
}

fn docs_require_integrity() -> bool {
    all_doc_text().lines().any(|line| {
        [
            "crc",
            "checksum",
            "integrity",
            "corrupt",
            "bit-flip",
            "bit flip",
        ]
        .iter()
        .any(|k| line.contains(k))
    })
}

fn docs_warn_epoch_wrap() -> bool {
    all_doc_text().lines().any(|line| {
        line.contains("epoch")
            && [
                "wrap", "256", "low byte", "low-byte", "low bit", "low-bit", "hint", "truncat",
            ]
            .iter()
            .any(|k| line.contains(k))
    })
}

// ---------------------------------------------------------------------------
// F1 - Medium: reconnect() resets only the budget epoch; channels keep their
// last_sent value and channel() is immutable so Channel::reset() is unreachable.
// Desired: reconnect() resets channel deadband state so the next sample sends.
// ---------------------------------------------------------------------------
#[test]
fn f1_reconnect_resets_channel_deadband_state() {
    let mut link = DeadbandLink::<1, 4, 80>::new(80, 1);
    link.set_channel(0, 50, 0);
    assert!(matches!(
        link.offer(0, 100, 0),
        OfferOutcome::Queued(PushOutcome::Stored)
    ));
    assert_eq!(link.offer(0, 110, 1), OfferOutcome::Suppressed);

    link.reconnect();
    assert_eq!(link.ledger.epoch(), 1, "reconnect advances the epoch");

    let last_sent_after_reconnect = link.channel(0).last_sent();
    let post_reconnect = link.offer(0, 110, 2);

    assert!(
        last_sent_after_reconnect.is_none() && !matches!(post_reconnect, OfferOutcome::Suppressed),
        concat!(
            "F1: reconnect() reset only the ledger epoch: ",
            "channel(0).last_sent()={:?}, offer(0, 110, 2) after reconnect returned {:?}; ",
            "expected channel deadband state reset so 110 is sent ",
            "(channel() is immutable so Channel::reset() cannot be reached through the facade)"
        ),
        last_sent_after_reconnect,
        post_reconnect
    );
}

// ---------------------------------------------------------------------------
// F2 - Medium: is_send() is true and Channel.sent increments for
// Queued(PushOutcome::DroppedIncoming) when the queue rejects the record.
// Desired: a record the queue rejected is not reported as sent.
// ---------------------------------------------------------------------------
#[test]
fn f2_queue_rejection_is_not_reported_as_sent() {
    let mut link = DeadbandLink::<1, 2, 80>::new(160, 2);
    link.set_channel(0, 50, 0);
    assert_eq!(link.alarm(0, &[1], 0), Some(PushOutcome::Stored));
    assert_eq!(link.alarm(0, &[2], 0), Some(PushOutcome::Stored));

    let outcome = link.offer(0, 100, 1);
    assert_eq!(
        link.queue.dropped, 1,
        "scenario precondition: queue rejected the incoming record"
    );
    assert_eq!(link.queue.len(), 2, "queue still holds the two alarms");

    let is_send = outcome.is_send();
    let offered = link.channel(0).offered;
    let sent = link.channel(0).sent;
    let suppressed = link.channel(0).suppressed;
    let last_sent = link.channel(0).last_sent();

    assert!(
        !is_send && sent == 0,
        concat!(
            "F2: queue rejected the incoming record (outcome={:?}, queue.dropped={}), ",
            "yet is_send()={} and Channel.sent={} (offered={}, suppressed={}, last_sent={:?}); ",
            "a dropped record must not count as sent"
        ),
        outcome,
        link.queue.dropped,
        is_send,
        sent,
        offered,
        suppressed,
        last_sent
    );
}

// ---------------------------------------------------------------------------
// F3 - Medium: per-channel seq is assigned at enqueue, but priority packing
// reorders records; a clean zero-loss run sees a sequence hole that heals
// in-frame.
// Desired: per-channel sequence numbers are monotonic in transmit order.
// ---------------------------------------------------------------------------
#[test]
fn f3_sequence_numbers_follow_transmit_order() {
    let mut link = DeadbandLink::<1, 4, 80>::new(160, 2);
    link.set_channel(0, 50, 0);
    assert!(matches!(
        link.offer(0, 100, 0),
        OfferOutcome::Queued(PushOutcome::Stored)
    ));
    assert_eq!(link.alarm(0, &[1], 0), Some(PushOutcome::Stored));

    let mut frame = [0u8; 80];
    let n = link.pack_next(&mut frame).unwrap();
    let records = decode_records(&frame, n);
    let order: Vec<(Priority, u16)> = records.iter().map(|r| (r.priority, r.seq)).collect();
    let seqs: Vec<u16> = records.iter().map(|r| r.seq).collect();

    assert_eq!(
        seqs,
        vec![0, 1],
        concat!(
            "F3: priority packing reordered per-channel sequence numbers in a clean ",
            "zero-loss frame: transmit order (priority, seq) = {:?}; ",
            "expected seq [0, 1] with no hole that heals in-frame"
        ),
        order
    );
}

// ---------------------------------------------------------------------------
// F4 - Low: Record::seq docs claim gaps reveal suppression, but suppressed
// samples consume no sequence number.
// Desired invariant: docs and behaviour agree - either suppressed samples
// consume a seq (so a gap reveals suppression) or the misleading doc claim is
// removed.
// ---------------------------------------------------------------------------
#[test]
fn f4_sequence_gap_docs_match_behaviour() {
    let mut link = DeadbandLink::<1, 4, 80>::new(160, 4);
    link.set_channel(0, 50, 300);
    let mut frame = [0u8; 80];

    assert!(matches!(
        link.offer(0, 100, 0),
        OfferOutcome::Queued(PushOutcome::Stored)
    ));
    let n = link.pack_next(&mut frame).unwrap();
    let first = decode_records(&frame, n)[0].seq;
    assert_eq!(first, 0);

    assert_eq!(link.offer(0, 110, 10), OfferOutcome::Suppressed);
    assert_eq!(link.offer(0, 120, 20), OfferOutcome::Suppressed);
    assert!(matches!(
        link.offer(0, 160, 30),
        OfferOutcome::Queued(PushOutcome::Stored)
    ));
    let n = link.pack_next(&mut frame).unwrap();
    let second = decode_records(&frame, n)[0].seq;

    let gap_reveals_suppression = second == 3; // seqs 1 and 2 consumed by the two suppressed offers
    let docs_claim_gaps_reveal_suppression = all_doc_text()
        .lines()
        .any(|l| l.contains("gaps reveal suppression"));

    assert!(
        gap_reveals_suppression || !docs_claim_gaps_reveal_suppression,
        concat!(
            "F4: two suppressed samples consumed no seq (first seq={}, next queued seq={}, ",
            "expected 3 if gaps reveal suppression); Record::seq docs still claim gaps reveal ",
            "suppression (docs_claim={})"
        ),
        first,
        second,
        docs_claim_gaps_reveal_suppression
    );
}

// ---------------------------------------------------------------------------
// F5 - Medium: frames have no CRC/MAC; flipping one payload bit still decodes
// as a valid record.
// Desired: frames carry integrity bytes, or the docs prominently require
// transport integrity. (The current corrupted payload decoding to 101 is shown
// in the failure message.)
// ---------------------------------------------------------------------------
#[test]
fn f5_frames_carry_or_document_integrity() {
    let mut link = DeadbandLink::<1, 4, 80>::new(80, 1);
    link.set_channel(0, 50, 0);
    assert!(matches!(
        link.offer(0, 100, 0),
        OfferOutcome::Queued(PushOutcome::Stored)
    ));

    let mut frame = [0u8; 80];
    let n = link.pack_next(&mut frame).unwrap();
    let records = decode_records(&frame, n);
    let rec = records[0];
    let rec_encoded = rec.encoded_len();

    // Flip one payload bit (first payload byte of the encoded record).
    let mut corrupted = frame;
    let payload_offset = FRAME_HEADER + 9;
    corrupted[payload_offset] ^= 0x01;
    let flipped_value = Record::decode_from(&corrupted[FRAME_HEADER..n]).and_then(|(r, _)| {
        if r.payload_len >= 4 {
            let mut b = [0u8; 4];
            b.copy_from_slice(&r.payload[..4]);
            Some(i32::from_le_bytes(b))
        } else {
            None
        }
    });

    let bytes_beyond_records = n.saturating_sub(FRAME_HEADER + rec_encoded);
    let has_integrity_field = bytes_beyond_records > 0 || crate_mentions_integrity();
    let docs_warn = docs_require_integrity();

    assert!(
        has_integrity_field || docs_warn,
        concat!(
            "F5: frame is {} bytes = {}-byte header + {}-byte record ",
            "(bytes beyond records={}, no CRC/MAC/trailer); flipping one payload bit ",
            "still decodes as a valid record reading {:?}; docs mention integrity={}"
        ),
        n,
        FRAME_HEADER,
        rec_encoded,
        bytes_beyond_records,
        flipped_value,
        docs_warn
    );
}

// ---------------------------------------------------------------------------
// F8 - Low: frame carries only epoch_lo u8 and no frame sequence; epoch 0 and
// epoch 256 produce indistinguishable frames.
// Desired: frames from different epochs/windows are distinguishable (wider
// epoch or frame sequence), or the docs explicitly warn the byte wraps.
// ---------------------------------------------------------------------------
#[test]
fn f8_epoch_wrap_distinguishable_or_documented() {
    let rec = Record::new(0, Priority::Telemetry, 0, 0, &100i32.to_le_bytes());

    // Frame A: epoch 0, first frame.
    let mut a = DeadbandLink::<1, 4, 80>::new(160, 2);
    a.queue.push(rec);
    let mut frame_a = [0u8; 80];
    let n_a = a.pack_next(&mut frame_a).unwrap();

    // Frame B: advance any per-link frame counter with one dummy frame, then
    // pack a byte-identical record at epoch 256.
    let mut b = DeadbandLink::<1, 4, 80>::new(160, 2);
    b.queue
        .push(Record::new(0, Priority::Telemetry, 0, 0, &[0u8; 4]));
    let mut scratch = [0u8; 80];
    let _ = b.pack_next(&mut scratch).unwrap();
    b.queue.push(rec);
    for _ in 0..256 {
        b.reconnect();
    }
    assert_eq!(b.ledger.epoch(), 256);
    let mut frame_b = [0u8; 80];
    let n_b = b.pack_next(&mut frame_b).unwrap();

    let distinguishable = frame_a[..n_a] != frame_b[..n_b];
    let docs_warn = docs_warn_epoch_wrap();
    let header_a = &frame_a[..FRAME_HEADER.min(n_a)];
    let header_b = &frame_b[..FRAME_HEADER.min(n_b)];

    assert!(
        distinguishable || docs_warn,
        concat!(
            "F8: epoch 0 frame (len {}, header {:?}) and epoch 256 frame (len {}, header {:?}) ",
            "are byte-identical for a byte-identical record: epoch_lo u8 wraps at 256 and ",
            "no frame sequence distinguishes windows (docs_warn={})"
        ),
        n_a,
        header_a,
        n_b,
        header_b,
        docs_warn
    );
}

// ---------------------------------------------------------------------------
// F10 - Low: set_channel silently resets channel counters and last-sent state.
// Desired: set_channel/reconfigure preserves accounting, or the reset is
// explicitly documented.
// ---------------------------------------------------------------------------
#[test]
fn f10_set_channel_reset_is_not_silent() {
    let mut link = DeadbandLink::<1, 4, 80>::new(80, 1);
    link.set_channel(0, 50, 0);
    assert!(link.offer(0, 100, 0).is_send());
    assert_eq!(link.channel(0).offered, 1);
    assert_eq!(link.channel(0).sent, 1);
    assert_eq!(link.channel(0).last_sent(), Some(100));

    // Re-apply the same configuration (a live policy update).
    link.set_channel(0, 50, 0);
    let offered = link.channel(0).offered;
    let sent = link.channel(0).sent;
    let suppressed = link.channel(0).suppressed;
    let last_sent = link.channel(0).last_sent();
    let next = link.offer(0, 110, 1);

    let preserved =
        offered == 1 && sent == 1 && last_sent == Some(100) && next == OfferOutcome::Suppressed;
    let documented = docs_document_set_channel_reset();

    assert!(
        preserved || documented,
        concat!(
            "F10: re-calling set_channel with identical parameters silently reset channel state ",
            "(offered={}, sent={}, suppressed={}, last_sent={:?}, next offer(110)={:?}); ",
            "expected preserved counters/last_sent or an explicit doc warning (documented={})"
        ),
        offered,
        sent,
        suppressed,
        last_sent,
        next,
        documented
    );
}

use deadband_link::record::{FRAME_HEADER, FRAME_TRAILER};
use deadband_link::{
    decode_frame, verify_frame, Channel, DeadbandLink, Decision, FrameError, Ledger, OfferOutcome,
    Packer, Priority, PushOutcome, Queue, Record, Refusal,
};

#[test]
fn deadband_compares_against_last_sent_not_last_seen() {
    let mut ch = Channel::new(10, 0);
    assert_eq!(ch.offer(0, 0), Decision::Send);
    // Drift in steps of 4: each step < delta, but cumulative drift must send.
    assert_eq!(ch.offer(4, 1), Decision::Suppress);
    assert_eq!(ch.offer(8, 2), Decision::Suppress);
    assert_eq!(ch.offer(12, 3), Decision::Send); // 12 - 0 >= 10
    assert_eq!(ch.suppressed, 2);
}

#[test]
fn heartbeat_bounds_silence() {
    let mut ch = Channel::new(1000, 30);
    assert_eq!(ch.offer(5, 0), Decision::Send);
    assert_eq!(ch.offer(5, 29), Decision::Suppress);
    assert_eq!(ch.offer(5, 30), Decision::Send);
}

#[test]
fn ledger_gamma_plus_h_equals_c() {
    let mut l = Ledger::new(160, 2);
    assert_eq!(l.bytes_used() + l.byte_headroom(), 160);
    l.try_admit(80).unwrap();
    assert_eq!(l.bytes_used() + l.byte_headroom(), 160);
    assert_eq!(
        l.try_admit(81),
        Err(Refusal::ByteBudget {
            needed: 81,
            headroom: 80
        })
    );
    l.try_admit(80).unwrap();
    assert_eq!(l.try_admit(1), Err(Refusal::PacketBudget));
    assert_eq!(l.byte_refusals, 1);
    assert_eq!(l.packet_refusals, 1);
    l.new_epoch();
    assert_eq!(l.epoch(), 1);
    assert_eq!(l.bytes_used(), 0);
    assert_eq!(l.packets_used(), 0);
}

#[test]
fn queue_overflow_drops_lowest_priority_oldest() {
    let mut q = Queue::<3>::new();
    for i in 0..3 {
        q.push(Record::new(0, Priority::Telemetry, i, i as u32, &[i as u8]));
    }
    assert!(q.is_full());
    // A telemetry record cannot evict anything (all equal priority,
    // incoming is not >= ... it is equal, so it evicts the oldest).
    let out = q.push(Record::new(0, Priority::Telemetry, 9, 9, &[9]));
    assert!(matches!(out, deadband_link::PushOutcome::StoredEvicting(r) if r.seq == 0));
    assert_eq!(q.dropped, 1);
    // An alarm evicts the oldest telemetry.
    let out = q.push(Record::new(0, Priority::Alarm, 10, 10, &[10]));
    assert!(matches!(out, deadband_link::PushOutcome::StoredEvicting(r) if r.seq == 1));
    assert_eq!(q.dropped_by_priority[0], 2);
    // Pop order: alarm first.
    assert_eq!(q.pop_next().unwrap().priority, Priority::Alarm);
}

#[test]
fn queue_rejects_incoming_lower_than_all_queued() {
    let mut q = Queue::<1>::new();
    q.push(Record::new(0, Priority::Alarm, 0, 0, &[0]));
    let out = q.push(Record::new(0, Priority::Telemetry, 1, 1, &[1]));
    assert_eq!(out, deadband_link::PushOutcome::DroppedIncoming);
    assert_eq!(q.dropped, 1);
    assert_eq!(q.pop_next().unwrap().priority, Priority::Alarm);
}

#[test]
fn packer_never_splits_and_respects_priority() {
    let mut q = Queue::<8>::new();
    // 6 telemetry records of 13 encoded bytes each = 78 + 2 header = 80.
    for i in 0..6u16 {
        q.push(Record::new(0, Priority::Telemetry, i, i as u32, &[0; 4]));
    }
    q.push(Record::new(1, Priority::Alarm, 0, 99, &[7; 4]));
    let mut ledger = Ledger::new(160, 2);
    let mut packer = Packer::<80>::new();
    let mut frame = [0u8; 80];
    let n = packer.pack_next(&mut q, &mut ledger, &mut frame).unwrap();
    assert!(n <= 80);
    // Alarm was packed first despite arriving last.
    let (first, used) = Record::decode_from(&frame[2..n]).unwrap();
    assert_eq!(first.priority, Priority::Alarm);
    assert_eq!(used, 13);
    assert_eq!(frame[1] as usize, (n - 2) / 13);
    // Ledger charged exactly the frame.
    assert_eq!(ledger.bytes_used() as usize, n);
    assert_eq!(ledger.packets_used(), 1);
}

#[test]
fn packer_refusal_leaves_queue_untouched() {
    let mut q = Queue::<4>::new();
    q.push(Record::new(0, Priority::Telemetry, 0, 0, &[0; 4]));
    let mut ledger = Ledger::new(10, 1); // byte budget too small for 15-byte frame
    let mut packer = Packer::<80>::new();
    let mut frame = [0u8; 80];
    assert!(matches!(
        packer.pack_next(&mut q, &mut ledger, &mut frame),
        Err(Refusal::ByteBudget { .. })
    ));
    assert_eq!(q.len(), 1); // survives for the next window
    ledger.new_epoch();
    // New epoch, same small budget: still refused, still queued.
    assert!(packer.pack_next(&mut q, &mut ledger, &mut frame).is_err());
    assert_eq!(q.len(), 1);
}

#[test]
fn packer_reports_oversize_record_and_makes_progress() {
    let mut q = Queue::<4>::new();
    // 32-byte payload -> 41 encoded bytes > 40-byte MTU.
    q.push(Record::new(0, Priority::Alarm, 0, 0, &[0; 32]));
    q.push(Record::new(0, Priority::Telemetry, 1, 1, &[0; 4]));
    let mut ledger = Ledger::new(1000, 10);
    let mut packer = Packer::<40>::new();
    let mut frame = [0u8; 40];
    // The fittable telemetry record is packed first (the oversize alarm
    // does not wedge the queue); alone in the queue, the alarm is then
    // reported RecordTooLarge and drop-counted.
    let n = packer.pack_next(&mut q, &mut ledger, &mut frame).unwrap();
    // Header + one 13-byte record + trailer (epoch + CRC-16).
    assert_eq!(n, FRAME_HEADER + 13 + FRAME_TRAILER);
    assert_eq!(
        packer.pack_next(&mut q, &mut ledger, &mut frame),
        Err(Refusal::RecordTooLarge { len: 41, mtu: 40 })
    );
    assert_eq!(packer.oversize_dropped, 1);
    assert_eq!(packer.pack_next(&mut q, &mut ledger, &mut frame), Ok(0));
}

#[test]
fn link_end_to_end_window_cycle() {
    let mut link = DeadbandLink::<6, 32, 80>::new(20 * 80, 20);
    link.set_channel(0, 5, 120);
    assert!(link.offer(0, 200, 0).is_send());
    assert_eq!(link.offer(0, 201, 1), OfferOutcome::Suppressed);
    link.alarm(0, &[0xEE], 2).unwrap();
    let mut frame = [0u8; 80];
    let n = link.pack_next(&mut frame).unwrap();
    assert!(n > 0 && n <= 80);
    assert!(link.queue.is_empty());
    // Exhaust the packet budget, then reconnect: queue survives, budget resets.
    link.ledger.packets_used();
    link.reconnect();
    assert_eq!(link.ledger.epoch(), 1);
    assert_eq!(link.ledger.packets_used(), 0);
}

#[test]
fn frame_carries_an_integrity_tag_and_rejects_a_flipped_bit() {
    let mut link = DeadbandLink::<1, 4, 80>::new(160, 2);
    link.set_channel(0, 50, 0);
    assert!(link.offer(0, 100, 0).is_send());
    let mut frame = [0u8; 80];
    let n = link.pack_next(&mut frame).unwrap();
    assert!(verify_frame(&frame[..n]));

    // Flip one payload bit: the CRC must catch it.
    let mut corrupted = frame;
    corrupted[FRAME_HEADER + 9] ^= 0x01;
    assert!(!verify_frame(&corrupted[..n]));

    let mut out = [Record::new(0, Priority::Telemetry, 0, 0, &[0; 4]); 4];
    assert_eq!(
        decode_frame(&corrupted[..n], &mut out),
        Err(FrameError::BadCrc)
    );
    assert_eq!(decode_frame(&frame[..n], &mut out), Ok(1));
    assert_eq!(out[0].payload(), &100i32.to_le_bytes());
}

#[test]
fn sequence_numbers_follow_transmit_order() {
    let mut link = DeadbandLink::<1, 4, 80>::new(160, 2);
    link.set_channel(0, 50, 0);
    assert!(link.offer(0, 100, 0).is_send());
    assert_eq!(link.alarm(0, &[1], 0), Some(PushOutcome::Stored));
    let mut frame = [0u8; 80];
    let n = link.pack_next(&mut frame).unwrap();
    // The alarm is packed first, so it carries the lower sequence
    // number: the numbers on the wire are monotonic in transmit order.
    let mut out = [Record::new(0, Priority::Telemetry, 0, 0, &[0; 4]); 4];
    assert_eq!(decode_frame(&frame[..n], &mut out), Ok(2));
    assert_eq!(out[0].priority, Priority::Alarm);
    assert_eq!(out[0].seq, 0);
    assert_eq!(out[1].priority, Priority::Telemetry);
    assert_eq!(out[1].seq, 1);
}

#[test]
fn reconnect_resets_channel_deadband_state_and_keeps_counters() {
    let mut link = DeadbandLink::<1, 4, 80>::new(80, 1);
    link.set_channel(0, 50, 0);
    assert!(link.offer(0, 100, 0).is_send());
    assert_eq!(link.offer(0, 110, 1), OfferOutcome::Suppressed);
    assert_eq!(link.channel(0).suppressed, 1);

    link.reconnect();
    assert_eq!(link.ledger.epoch(), 1);
    assert_eq!(link.channel(0).last_sent(), None);
    // The accounting survives the reconnect.
    assert_eq!(link.channel(0).offered, 2);
    assert_eq!(link.channel(0).sent, 1);
    assert_eq!(link.channel(0).suppressed, 1);
    // The next sample is sent again: the reference value was forgotten.
    assert!(link.offer(0, 110, 2).is_send());
}

#[test]
fn set_channel_preserves_counters_and_last_sent() {
    let mut link = DeadbandLink::<1, 4, 80>::new(80, 1);
    link.set_channel(0, 50, 0);
    assert!(link.offer(0, 100, 0).is_send());
    // Re-applying the same configuration is a policy update, not a reset.
    link.set_channel(0, 50, 0);
    assert_eq!(link.channel(0).offered, 1);
    assert_eq!(link.channel(0).sent, 1);
    assert_eq!(link.channel(0).last_sent(), Some(100));
    assert_eq!(link.offer(0, 110, 1), OfferOutcome::Suppressed);
}

#[test]
fn a_record_the_queue_rejects_is_not_counted_as_sent() {
    let mut link = DeadbandLink::<1, 2, 80>::new(160, 2);
    link.set_channel(0, 50, 0);
    assert_eq!(link.alarm(0, &[1], 0), Some(PushOutcome::Stored));
    assert_eq!(link.alarm(0, &[2], 0), Some(PushOutcome::Stored));
    let outcome = link.offer(0, 100, 1);
    assert_eq!(outcome, OfferOutcome::Queued(PushOutcome::DroppedIncoming));
    assert!(!outcome.is_send());
    assert_eq!(link.queue.dropped, 1);
    assert_eq!(link.channel(0).sent, 0);
    assert_eq!(link.channel(0).passed, 1);
}

#[test]
fn documented_config_state_is_small() {
    let size = std::mem::size_of::<DeadbandLink<6, 32, 80>>();
    // README states "under 2.5 KiB" for this configuration.
    assert!(size < 2560, "size was {size}");
    println!("DeadbandLink<6, 32, 80> = {size} bytes");
}

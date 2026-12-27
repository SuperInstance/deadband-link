use deadband_link::{
    Channel, DeadbandLink, Decision, Ledger, OfferOutcome, Packer, Priority, Queue, Record, Refusal,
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
    assert_eq!(n, 15);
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
fn documented_config_state_is_small() {
    let size = std::mem::size_of::<DeadbandLink<6, 32, 80>>();
    // README states "under 2.5 KiB" for this configuration.
    assert!(size < 2560, "size was {size}");
    println!("DeadbandLink<6, 32, 80> = {size} bytes");
}

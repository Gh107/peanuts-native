use rt_scheduler::latency::*;

#[test]
fn comparison_tracks_reservation_and_protects_local_play() {
    assert_eq!(pn_sched_latency_configure(12, false, 0), 1);
    assert!(!pn_sched_latency_can_wait());
    assert_eq!(pn_sched_latency_configure(12, true, 18), 12);
    assert!(pn_sched_latency_can_wait());
    assert!(pn_sched_latency_log_long(100));
    assert!(!pn_sched_latency_log_long(200));
    assert!(pn_sched_latency_log_long(1_000_000_100));
    let mut seen = std::collections::BTreeSet::new();
    for id in (3601..20881).step_by(360) {
        let t = pn_sched_latency_selection(12, id, false);
        seen.insert((t.mode, t.predictor));
        pn_sched_latency_reserve(id - 1, id);
        assert_eq!(
            pn_sched_latency_wait_ticket(id, false) != 0,
            matches!(t.mode, 5 | 6 | 9 | 10)
        );
        assert_eq!(pn_sched_latency_wait_ticket(id, true), 0);
        assert!(!pn_sched_latency_skip_wait(
            id, -1, false, false, true, 1, 1
        ));
        pn_sched_latency_reserve(id + 359, id);
        assert_eq!(
            pn_sched_latency_skip_wait(id, -1, false, false, false, 1, 1),
            t.mode >= 7
        );
    }
    assert_eq!(seen.len(), 24);
    for mode in 13..=26 {
        pn_sched_latency_configure(mode, true, 18);
        let flags = 1 + (mode - 13) % 7;
        assert_eq!(pn_sched_latency_can_wait(), flags & 2 != 0);
        assert_eq!(
            pn_sched_latency_wait_ticket(1, false),
            u64::from(flags & 2 != 0)
        );
        assert_eq!(
            pn_sched_latency_skip_wait(1, -1, false, false, false, 1, 1),
            flags & 4 != 0
        );
    }
}

#[test]
fn gpu_clock_wrap_and_stale_samples() {
    let convert = pn_sched_latency_timestamp;
    assert_eq!(convert(2, 254, 255, 100, 2.0), 108);
    assert_eq!(convert(254, 2, 255, 100, 2.0), 92);
    assert_eq!(convert(1, 2, 255, 1, 2.0), 0);
    assert_eq!(convert(1, 2, 255, 100, f64::NAN), 0);
    assert_eq!(convert(1_000_000_002, 1, u64::MAX, 3_000_000_000, 1.0), 0);
}

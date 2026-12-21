use rt_scheduler::latency::*;
use std::ffi::CStr;

#[test]
fn reverse_pass_reports_the_displayed_ticket() {
    extern "C" fn gpu(_: u64) -> f64 {
        2.0
    }
    assert_eq!(pn_sched_latency_configure(12, false, 5), 1);
    pn_sched_latency_benchmark(0);
    assert!(!pn_sched_latency_can_wait());
    assert_eq!(pn_sched_latency_configure(12, true, 5), 12);
    let mut windows = 0;
    for id in 1..=4816 {
        let scene = pn_sched_latency_benchmark((id - 1) as u32);
        let frame = (id - 1) % 600;
        assert_eq!(scene.draws == 64, (240..360).contains(&frame));
        let now = id * 16_666_667;
        pn_sched_latency_acquire(now, id, 16_666_667, false, 0, 0, false, false);
        pn_sched_latency_sample(now + 1);
        pn_sched_latency_draw(id, now + 2);
        pn_sched_latency_reserve(id, now + 3);
        let bypass = pn_sched_latency_skip_wait(id, -1, false, false, false, 1, 1);
        assert_eq!(bypass, matches!((id - 1) / 600, 1 | 2 | 5 | 6));
        pn_sched_latency_submit(id, now + 4, now + 5);
        pn_sched_latency_present(id, 0, 1, false, bypass);
        pn_sched_latency_shown(id as u32, now + 10_000_001);
        let report = pn_sched_latency_complete(id, false, 0, 0, gpu);
        if report.is_null() {
            continue;
        }
        // SAFETY: the thread-local report is valid until the next completed window.
        let line = unsafe { CStr::from_ptr(report) }.to_str().unwrap();
        let expected = [1, 7, 23, 2, 2, 23, 7, 1][windows / 5];
        assert!(
            line.starts_with(&format!(
                "mode={expected} driver=5 end={} ",
                (windows + 1) * 120
            )),
            "{line}"
        );
        assert!(line.contains("sample_shown=10.000/10.000/120"));
        assert!(line.contains("sched=197 "));
        windows += 1;
    }
    assert_eq!(windows, 40);
}

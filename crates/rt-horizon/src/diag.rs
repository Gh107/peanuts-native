// SPDX-License-Identifier: GPL-3.0-only
// Based on igawa6's game log handling in engine/host/hle_sdk16.c.
//! Repeated lines of the game's log (`host_os/game_log.rs`). Only guest lines participate in a run. Host messages between them do not break it.

/// Accessed under the host's diagnostic mutex.
#[repr(C)]
pub struct PnDiagRun {
    last: [u8; 512],
    len: usize,
    repeats: u64,
    since: u64,
}

impl PnDiagRun {
    pub const fn new() -> Self {
        Self {
            last: [0; 512],
            len: 0,
            repeats: 0,
            since: 0,
        }
    }
}

impl Default for PnDiagRun {
    fn default() -> Self {
        Self::new()
    }
}

/// Emit the summary before printing the next line. The first repeat also
/// tells the host to install its exit handler.
#[repr(C)]
#[derive(Default, Debug, PartialEq)]
pub struct PnDiagLine {
    pub summary: u64,
    pub print_len: usize,
    pub repeated: bool,
}

/// Drain pending repeats without ending the run or acquiring a lock.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_diag_flush(run: &mut PnDiagRun) -> u64 {
    std::mem::take(&mut run.repeats)
}

fn observe(run: &mut PnDiagRun, mut line: &[u8], now: u64) -> PnDiagLine {
    while matches!(line.last(), Some(b'\n' | 0)) {
        line = &line[..line.len() - 1];
    }
    if line.is_empty() {
        return PnDiagLine::default();
    }
    if line == &run.last[..run.len] {
        run.repeats = run.repeats.wrapping_add(1);
        let summary = if now.saturating_sub(run.since) >= 10_000_000_000 {
            run.since = now;
            pn_hz_diag_flush(run)
        } else {
            0
        };
        return PnDiagLine {
            summary,
            print_len: 0,
            repeated: true,
        };
    }
    run.len = if line.len() <= run.last.len() {
        run.last[..line.len()].copy_from_slice(line);
        line.len()
    } else {
        0
    };
    run.since = now;
    PnDiagLine {
        summary: pn_hz_diag_flush(run),
        print_len: line.len(),
        repeated: false,
    }
}

/// # Safety
/// The host supplies a readable, disjoint message of `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_diag_line(
    run: &mut PnDiagRun,
    message: *const u8,
    len: usize,
    now: u64,
) -> PnDiagLine {
    if message.is_null() || len == 0 || len > isize::MAX as usize {
        return PnDiagLine::default();
    }
    // SAFETY: the caller provides the message for the duration of this call.
    observe(
        run,
        unsafe { std::slice::from_raw_parts(message, len) },
        now,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run() -> PnDiagRun {
        PnDiagRun {
            last: [0; 512],
            len: 0,
            repeats: 0,
            since: 0,
        }
    }

    #[test]
    fn summary_precedes_the_next_line_and_flush_drains_once() {
        let mut r = run();
        assert_eq!(observe(&mut r, b"a", 0).print_len, 1);
        assert!(observe(&mut r, b"a\n\0", 1).repeated);
        assert_eq!(observe(&mut r, b"\0\n", 2), PnDiagLine::default());
        assert!(observe(&mut r, b"a", 3).repeated);
        let next = observe(&mut r, b"b\n", 4);
        assert_eq!((next.summary, next.print_len), (2, 1));
        assert!(observe(&mut r, b"b", 5).repeated);
        assert_eq!(pn_hz_diag_flush(&mut r), 1);
        assert_eq!(pn_hz_diag_flush(&mut r), 0);
    }

    #[test]
    fn interval_and_storage_boundaries() {
        let mut r = run();
        let full = &[1; 512];
        assert_eq!(observe(&mut r, full, 10).print_len, 512);
        assert_eq!(observe(&mut r, full, 9).summary, 0);
        assert_eq!(observe(&mut r, full, 10_000_000_009).summary, 0);
        assert_eq!(observe(&mut r, full, 10_000_000_010).summary, 3);
        for now in 11..13 {
            assert_eq!(observe(&mut r, &[1; 513], now).print_len, 513);
        }
        assert_eq!(observe(&mut r, full, 13).print_len, 512);
    }
}

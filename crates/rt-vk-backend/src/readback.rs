// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A reusable transfer destination and the source hold that must stay with a pending copy.

pub(crate) enum Completion {
    NotSubmitted,
    Pending,
    Complete,
}

impl Completion {
    pub(crate) fn submitted(result: i32) -> Self {
        match result {
            0 => Self::NotSubmitted,
            1 => Self::Complete,
            _ => Self::Pending,
        }
    }

    #[cfg(any(target_os = "android", feature = "c-host", test))]
    pub(crate) fn present(fence: u64, wait: impl FnOnce() -> i32) -> Self {
        if fence == 0 {
            Self::NotSubmitted
        } else if wait() == 0 {
            Self::Complete
        } else {
            Self::Pending
        }
    }
}

pub(crate) struct Readback<B, H> {
    buffer: B,
    pending: Option<H>,
}

impl<B, H> Readback<B, H> {
    pub(crate) const fn new(buffer: B) -> Self {
        Self {
            buffer,
            pending: None,
        }
    }

    /// A submit that outlived its wait still owns the source and the destination.
    /// No resetting command buffers or growing scratch memory before this succeeds.
    pub(crate) fn begin(&mut self, ready: impl FnOnce(bool) -> bool) -> Option<&mut B> {
        if !ready(self.pending.is_some()) {
            return None;
        }
        self.pending = None;
        Some(&mut self.buffer)
    }

    /// Prepare the destination before waiting for the source writes, unless a
    /// previous copy still owns it. In that case one wait covers both copies.
    pub(crate) fn begin_copy(
        &mut self,
        prepare: impl FnOnce(&mut B) -> bool,
        idle: impl FnOnce() -> bool,
    ) -> Option<&mut B> {
        if self.pending.is_some() {
            let buffer = self.begin(|_| idle())?;
            prepare(buffer).then_some(buffer)
        } else {
            (prepare(&mut self.buffer) && idle()).then_some(&mut self.buffer)
        }
    }

    /// Only a completed copy has valid bytes. A rejected submission has no GPU owner.
    pub(crate) fn finish(&mut self, status: Completion, hold: H) -> Option<&B> {
        debug_assert!(self.pending.is_none());
        match status {
            Completion::Complete => Some(&self.buffer),
            Completion::NotSubmitted => None,
            Completion::Pending => {
                self.pending = Some(hold);
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct Resource<'a>(&'a Cell<u32>);
    impl Drop for Resource<'_> {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    #[test]
    fn only_a_pending_copy_needs_the_wait_before_preparation() {
        let mut reader = Readback::new(0);
        let waits = Cell::new(0);
        let idle = || {
            waits.set(waits.get() + 1);
            true
        };
        assert!(reader.begin_copy(|_| false, idle).is_none());
        assert_eq!(waits.get(), 0);
        let prepare = |buffer: &mut usize| {
            *buffer = waits.get();
            true
        };
        assert_eq!(reader.begin_copy(prepare, idle).copied(), Some(0));
        assert_eq!(waits.get(), 1);
        reader.finish(Completion::Pending, ());
        assert!(
            reader
                .begin_copy(|_| panic!("still in use"), || false)
                .is_none()
        );
        assert_eq!(reader.begin_copy(prepare, idle).copied(), Some(2));
        assert_eq!(waits.get(), 2);
    }

    #[test]
    fn timed_out_texture_keeps_the_hold_and_prevents_resize_or_reset() {
        let freed = Cell::new(0);
        let dropped = Cell::new(0);
        let mut reader = Readback::new((16, Resource(&freed)));
        assert!(
            reader
                .finish(Completion::submitted(-1), Resource(&dropped))
                .is_none()
        );
        for size in [16, 64] {
            if let Some(buffer) = reader.begin(|pending| !pending) {
                *buffer = (size, Resource(&freed));
            }
            assert_eq!((freed.get(), dropped.get()), (0, 0));
        }
        let buffer = reader.begin(|pending| pending).unwrap();
        assert_eq!(dropped.get(), 1);
        *buffer = (64, Resource(&freed));
        assert_eq!(freed.get(), 1);
        assert!(
            reader
                .finish(Completion::submitted(0), Resource(&dropped))
                .is_none()
        );
        assert_eq!(dropped.get(), 2);
        assert!(reader.begin(|pending| !pending).is_some());
        assert!(
            reader
                .finish(Completion::submitted(1), Resource(&dropped))
                .is_some()
        );
        assert_eq!(dropped.get(), 3);
    }

    #[test]
    fn screenshot_cancellation_never_waits_and_timeout_blocks_buffer_replacement() {
        let freed = Cell::new(0);
        let mut shot = Readback::new(Some(Resource(&freed)));
        let cancelled = Completion::present(0, || panic!("no submit"));
        assert!(shot.finish(cancelled, ()).is_none());
        assert!(shot.begin(|pending| !pending).is_some());
        assert!(shot.finish(Completion::present(7, || 2), ()).is_none());
        assert!(shot.begin(|pending| !pending).is_none());
        assert_eq!(freed.get(), 0);
        *shot.begin(|pending| pending).unwrap() = Some(Resource(&freed));
        assert_eq!(freed.get(), 1);
        assert!(shot.finish(Completion::present(8, || 0), ()).is_some());
    }
}

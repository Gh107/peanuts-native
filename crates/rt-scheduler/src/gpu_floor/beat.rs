// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The GPU clock floor's beat on Adreno kernels where the queue's own power constraint never reaches the clock
//! (`vka_dev.c` `vka_gpu_floor`). It shortens the serial chain of a game that waits for the GPU end of the frame it just
//! submitted (Super Mario Odyssey 1.4.1), and holds the clock a dynamic frame rate needs (#113).
//!
//! `vka_dev.c` sets `KGSL_PROP_PWR_CONSTRAINT` {PWRLEVEL, highest} on the kernel contexts Turnip made for the device's
//! queue. The 8 Gen 2's kernel (graphics-kernel, gen7 hwsched: `gen7_hwsched_submit_drawobj` ->
//! `adreno_drawobj_set_constraint`) applies the stored constraint to the clock only when a command is submitted on a
//! context created with `KGSL_CONTEXT_PWR_CONSTRAINT` (0x800) or a command carries `KGSL_CMDBATCH_PWR_CONSTRAINT` (the
//! same bit). Turnip sets neither, so the log said "GPU clock floor (KGSL): 100 % (highest)" while the GPU ran at 401-550
//! of 680 MHz (AYN Thor, Adreno 740; #113 and #257 on 8 Gen 2 / 8 Gen 3).
//!
//! So this makes a kernel context of its own on its own descriptor, with that flag and the constraint, and submits one
//! CP_NOP to it per replayed submission, at most every `PN_GPU_FLOOR_BEAT_MS`. Each submit applies the constraint
//! device-wide (`kgsl_pwrctrl_set_constraint`): the clock goes to the highest level at once, and the kernel holds it
//! until the owning command has retired and its interval (`QCOM_KGSL_IDLE_TIMEOUT`, 80 ms by default) has passed. With no
//! frames (paused, in the background) the beat stops and the floor lapses within that interval. The game's own commands
//! are untouched. `PN_GPU_FLOOR_BEAT=1` turns it on.

/// One beat of the floor, at a replayed submission's start: `pct` is the floor's level (0: no floor), `ms` the shortest
/// time between two beats, `enabled` whether `PN_GPU_FLOOR_BEAT` asks for it. The first call with a floor decides: not
/// enabled, a refused set-up or four refused beats turn it off for the rest of the run.
#[unsafe(no_mangle)]
pub extern "C" fn pn_sched_gpu_floor_beat(pct: i32, ms: u32, enabled: bool) {
    #[cfg(target_os = "android")]
    {
        use std::sync::{Mutex, PoisonError};
        static BEAT: Mutex<Beat<kgsl::Queue>> = Mutex::new(Beat::new());
        BEAT.lock().unwrap_or_else(PoisonError::into_inner).step(
            std::time::Instant::now(),
            pct,
            ms,
            || kgsl::Queue::open(ms, enabled),
        );
    }
    #[cfg(not(target_os = "android"))]
    let _ = (pct, ms, enabled);
}

#[cfg(any(target_os = "android", test))]
fn log(line: std::fmt::Arguments) {
    use std::io::Write;
    // One write per line, so that C's lines do not land in the middle of it.
    let line = format!("[dm] [peanuts] GPU clock floor beat: {line}\n");
    let _ = std::io::stderr().write_all(line.as_bytes());
}

/// A queue whose every command raises the clock: the command's timestamp, or the errno it was refused with.
#[cfg(any(target_os = "android", test))]
trait Submit {
    fn submit(&self) -> Result<u32, i32>;
}

#[cfg(any(target_os = "android", test))]
struct Beat<Q> {
    queue: Option<Q>,
    off: bool,
    last: Option<std::time::Instant>,
    submitted: bool,
    refused: u32,
}

#[cfg(any(target_os = "android", test))]
impl<Q: Submit> Beat<Q> {
    const MAX_REFUSED: u32 = 4;

    const fn new() -> Self {
        Self {
            queue: None,
            off: false,
            last: None,
            submitted: false,
            refused: 0,
        }
    }

    fn step(
        &mut self,
        now: std::time::Instant,
        pct: i32,
        ms: u32,
        open: impl FnOnce() -> Option<Q>,
    ) {
        let period = std::time::Duration::from_millis(ms.into());
        if pct <= 0
            || self.off
            || self
                .last
                .is_some_and(|last| now.saturating_duration_since(last) < period)
        {
            return;
        }
        if self.queue.is_none() {
            self.queue = open();
        }
        let Some(queue) = &self.queue else {
            self.off = true;
            return;
        };
        self.last = Some(now);
        match queue.submit() {
            Ok(timestamp) => {
                if !self.submitted {
                    self.submitted = true;
                    log(format_args!(
                        "first command submitted (timestamp {timestamp})"
                    ));
                }
            }
            Err(errno) => {
                self.refused += 1;
                self.off = self.refused >= Self::MAX_REFUSED;
                log(format_args!(
                    "submit refused (-{errno}){}",
                    if self.off { ": off" } else { "" }
                ));
                if self.off {
                    self.queue = None;
                }
            }
        }
    }
}

/// The parts of `msm_kgsl.h` (uapi) the beat uses.
#[cfg(target_os = "android")]
mod kgsl {
    use super::log;
    use std::ffi::{c_int, c_void};
    use std::fs::{File, OpenOptions};
    use std::io::Error;
    use std::os::fd::AsRawFd;
    use std::ptr::null_mut;

    #[repr(C)]
    #[derive(Default)]
    struct DrawctxtCreate {
        flags: u32,
        id: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct GpumemAllocId {
        id: u32,
        flags: u32,
        size: usize,
        mmapsize: usize,
        gpuaddr: usize,
        pad: [usize; 2],
    }

    #[repr(C)]
    struct CommandObject {
        offset: u64,
        gpuaddr: u64,
        size: u64,
        flags: u32,
        id: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct GpuCommand {
        flags: u64,
        cmdlist: u64,
        cmdsize: u32,
        numcmds: u32,
        objlist: u64,
        objsize: u32,
        numobjs: u32,
        synclist: u64,
        syncsize: u32,
        numsyncs: u32,
        context_id: u32,
        timestamp: u32,
    }

    #[repr(C)]
    struct DeviceConstraint {
        kind: u32,
        context_id: u32,
        data: *const c_void,
        size: usize,
    }

    #[repr(C)]
    struct SetProperty {
        kind: u32,
        value: *const c_void,
        size: usize,
    }

    const DRAWCTXT_CREATE: c_int = libc::_IOWR::<DrawctxtCreate>(0x09, 0x13);
    const SETPROPERTY: c_int = libc::_IOW::<SetProperty>(0x09, 0x32);
    const GPUMEM_ALLOC_ID: c_int = libc::_IOWR::<GpumemAllocId>(0x09, 0x34);
    const GPU_COMMAND: c_int = libc::_IOWR::<GpuCommand>(0x09, 0x4a);

    const CONTEXT_NO_GMEM_ALLOC: u32 = 0x2;
    const CONTEXT_PREAMBLE: u32 = 0x10;
    /// `KGSL_CONTEXT_PWR_CONSTRAINT` and `KGSL_CMDBATCH_PWR_CONSTRAINT`.
    const PWR_CONSTRAINT: u32 = 0x800;
    const CMDLIST_IB: u32 = 0x1;
    const PROP_PWR_CONSTRAINT: u32 = 0x12;
    const CONSTRAINT_PWRLEVEL: u32 = 1;
    const PWR_MAX: u32 = 1;
    /// A type-7 packet, CP_NOP (0x10), no payload, with its parity bits.
    const CP_NOP: u32 = 0x7010_8000;
    const PAGE: usize = 4096;

    /// `arg` must be the structure `req` was made from; pointers in it must be valid for the call.
    unsafe fn ioctl<T>(dev: &File, req: c_int, arg: &mut T) -> Result<(), i32> {
        loop {
            if unsafe { libc::ioctl(dev.as_raw_fd(), req, &raw mut *arg) } >= 0 {
                return Ok(());
            }
            match errno() {
                libc::EINTR | libc::EAGAIN => {}
                e => return Err(e),
            }
        }
    }

    fn errno() -> i32 {
        Error::last_os_error().raw_os_error().unwrap_or(0)
    }

    /// A context whose commands apply the constraint, and a buffer that holds a CP_NOP. Closing the descriptor destroys
    /// the context and frees the buffer.
    pub struct Queue {
        dev: File,
        context: u32,
        buffer: u32,
        address: u64,
    }

    impl Queue {
        pub fn open(ms: u32, enabled: bool) -> Option<Self> {
            if !enabled {
                log(format_args!("off (PN_GPU_FLOOR_BEAT=0)"));
                return None;
            }
            match Self::try_open() {
                Ok(queue) => {
                    log(format_args!(
                        "kernel context {} with KGSL_CONTEXT_PWR_CONSTRAINT, highest clock; one CP_NOP per replayed \
                         submission, at most every {ms} ms (PN_GPU_FLOOR_BEAT=0: off)",
                        queue.context
                    ));
                    Some(queue)
                }
                Err((what, code)) => {
                    log(format_args!("{what} ({code}): off"));
                    None
                }
            }
        }

        fn try_open() -> Result<Self, (&'static str, i32)> {
            let dev = OpenOptions::new()
                .read(true)
                .write(true)
                .open("/dev/kgsl-3d0")
                .map_err(|e| ("/dev/kgsl-3d0 not opened", e.raw_os_error().unwrap_or(0)))?;
            let mut context = DrawctxtCreate {
                flags: CONTEXT_NO_GMEM_ALLOC | CONTEXT_PREAMBLE | PWR_CONSTRAINT,
                ..Default::default()
            };
            // SAFETY: each request below gets the structure it was made from.
            unsafe { ioctl(&dev, DRAWCTXT_CREATE, &mut context) }
                .map_err(|e| ("no kernel context", -e))?;
            let mut buffer = GpumemAllocId {
                size: PAGE,
                ..Default::default()
            };
            unsafe { ioctl(&dev, GPUMEM_ALLOC_ID, &mut buffer) }
                .map_err(|e| ("no command buffer", -e))?;
            if buffer.gpuaddr == 0 {
                return Err(("no command buffer", 0));
            }
            // SAFETY: a new shared map of the page allocated above, written inside its bounds and unmapped once.
            unsafe {
                let map = libc::mmap(
                    null_mut(),
                    PAGE,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    dev.as_raw_fd(),
                    libc::off_t::from(buffer.id) << 12,
                );
                if map == libc::MAP_FAILED {
                    return Err(("command buffer not mapped", errno()));
                }
                for i in 0..4 {
                    map.cast::<u32>().add(i).write_volatile(CP_NOP);
                }
                libc::munmap(map, PAGE);
            }
            let level = PWR_MAX;
            let constraint = DeviceConstraint {
                kind: CONSTRAINT_PWRLEVEL,
                context_id: context.id,
                data: (&raw const level).cast(),
                size: size_of_val(&level),
            };
            let mut property = SetProperty {
                kind: PROP_PWR_CONSTRAINT,
                value: (&raw const constraint).cast(),
                size: size_of_val(&constraint),
            };
            // SAFETY: the property names `constraint`, which names `level`; both outlive the call.
            unsafe { ioctl(&dev, SETPROPERTY, &mut property) }
                .map_err(|e| ("the constraint was refused", -e))?;
            Ok(Self {
                dev,
                context: context.id,
                buffer: buffer.id,
                address: buffer.gpuaddr as u64,
            })
        }
    }

    impl super::Submit for Queue {
        fn submit(&self) -> Result<u32, i32> {
            let object = CommandObject {
                offset: 0,
                gpuaddr: self.address,
                size: 4,
                flags: CMDLIST_IB,
                id: self.buffer,
            };
            let mut command = GpuCommand {
                flags: PWR_CONSTRAINT.into(),
                cmdlist: (&raw const object) as u64,
                cmdsize: size_of_val(&object) as u32,
                numcmds: 1,
                context_id: self.context,
                ..Default::default()
            };
            // SAFETY: the command list names `object`, which outlives the call.
            unsafe { ioctl(&self.dev, GPU_COMMAND, &mut command) }?;
            Ok(command.timestamp)
        }
    }

    // The request numbers of msm_kgsl.h on a 64-bit kernel: they hold the structures' sizes.
    const _: () = assert!(
        DRAWCTXT_CREATE as u32 == 0xc008_0913
            && GPUMEM_ALLOC_ID as u32 == 0xc030_0934
            && GPU_COMMAND as u32 == 0xc040_094a
            && SETPROPERTY as u32 == 0x4018_0932
            && size_of::<CommandObject>() == 32
            && size_of::<DeviceConstraint>() == 24
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::time::{Duration, Instant};

    struct Fake<'a> {
        answer: Result<u32, i32>,
        sent: &'a Cell<u32>,
    }

    impl Submit for Fake<'_> {
        fn submit(&self) -> Result<u32, i32> {
            self.sent.set(self.sent.get() + 1);
            self.answer
        }
    }

    #[test]
    fn interval_and_refusals() {
        let (sent, start) = (Cell::new(0), Instant::now());
        let open = || {
            Some(Fake {
                answer: Err(22),
                sent: &sent,
            })
        };
        let mut beat = Beat::new();
        beat.step(start, 0, 1000, || panic!("no floor: nothing to set up"));
        beat.step(start, 100, 1000, open);
        assert_eq!(sent.get(), 1, "the first beat waits for nothing");
        let again = || panic!("set up once");
        beat.step(start + Duration::from_millis(999), 100, 1000, again);
        assert_eq!(sent.get(), 1);
        beat.step(start + Duration::from_millis(1000), 100, 1000, again);
        beat.step(start + Duration::from_millis(1000), 100, 0, again);
        assert_eq!(
            (sent.get(), beat.off),
            (3, false),
            "0 ms: a beat at every call"
        );
        beat.step(start + Duration::from_millis(1000), 100, 0, again);
        assert!(
            beat.off && beat.queue.is_none(),
            "the fourth refusal turns it off"
        );
        beat.step(start + Duration::from_secs(9), 100, 0, again);
        assert_eq!(sent.get(), 4);
    }

    #[test]
    fn accepted_beats_go_on_and_a_failed_open_does_not_retry() {
        let (sent, start) = (Cell::new(0), Instant::now());
        let mut beat = Beat::new();
        for i in 0..10 {
            beat.step(start + Duration::from_millis(8 * i), 100, 8, || {
                Some(Fake {
                    answer: Ok(1),
                    sent: &sent,
                })
            });
        }
        assert_eq!((sent.get(), beat.off), (10, false));

        let mut beat = Beat::<Fake>::new();
        beat.step(start, 100, 8, || None);
        beat.step(start + Duration::from_secs(1), 100, 8, || {
            panic!("set up once")
        });
        assert!(beat.off);
    }
}

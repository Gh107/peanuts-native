// SPDX-License-Identifier: GPL-3.0-only
//! Android scan scheduling and the once-per-run ASTC sampling diagnostic.
//! The C bridge owns the Vulkan objects, mapped results and command buffer.
use super::{G, PnVkbNanScan};

const COLORS: [[u16; 4]; 4] = [
    [0x1212, 0x1212, 0x1212, 0xffff],
    [0x8000, 0x4000, 0xc000, 0x8000],
    [0x3c00, 0x3800, 0x3400, 0x3c00],
    [0xffff, 0x0000, 0xffff, 0xffff],
];
const HDR: usize = 2;

// Four 4x4 void-extent blocks. All extent bits are set. Only block 2 uses FP16.
const fn blocks() -> [[u8; 16]; 4] {
    let mut data = [[0xff; 16]; 4];
    let mut i = 0;
    while i < 4 {
        data[i][0] = 0xfc;
        data[i][1] = if i == HDR { 0xff } else { 0xfd };
        let mut c = 0;
        while c < 4 {
            let [lo, hi] = COLORS[i][c].to_le_bytes();
            data[i][8 + 2 * c] = lo;
            data[i][9 + 2 * c] = hi;
            c += 1;
        }
        i += 1;
    }
    data
}

fn astc_line(b: usize, pixels: &[[f32; 4]; 64]) -> String {
    let encoding = if b == HDR {
        "HDR: FP16"
    } else {
        "LDR: UNORM16"
    };
    let [r, g, blue, a] = COLORS[b];
    let [x, y, z, w] = pixels[(b / 2) * 32 + (b % 2) * 4].map(|v| G(f64::from(v)));
    format!(
        "NaN scan: ASTC check: void-extent block {b} ({encoding}, colour {r:04x} {g:04x} {blue:04x} {a:04x}) samples as ({x}, {y}, {z}, {w})"
    )
}

fn groups(scan: &PnVkbNanScan) -> [u32; 3] {
    [
        scan.width.div_ceil(8),
        scan.height.div_ceil(8),
        scan.depth.max(1),
    ]
}

#[cfg(target_os = "android")]
mod android {
    use super::super::*;
    use super::{astc_line, blocks, groups};
    use std::ptr::{null, null_mut};
    use std::sync::OnceLock;
    use std::sync::atomic::AtomicPtr;

    // vka_nanscan.c publishes a constant callback table. The replay thread owns
    // command recording and commits. Completion callbacks read only fenced data.
    unsafe extern "C" {
        static vka_nan_host: PnVkbDiagHost;
        fn vka_nan_push_desc() -> i32;
        fn vka_nan_pipelines() -> i32;
        fn vka_nan_results() -> *const PnVkbNanResult;
        // PnVkbNanScan is repr(C). Its image points to an opaque Vulkan
        // handle that is never passed by value across this boundary.
        #[allow(improper_ctypes)]
        fn vka_nan_record(
            cmd: *mut c_void,
            scan: *const PnVkbNanScan,
            blocks: *const u8,
            initial: *const PnVkbNanResult,
            groups: *const u32,
        ) -> *mut c_void;
        fn vka_enc_on() -> i32;
        fn vka_after(fence: u64, callback: unsafe extern "C" fn(*mut c_void), arg: *mut c_void);
        fn vka_barrier_at(cmd: *mut c_void, file: *const std::ffi::c_char, line: i32);
    }

    fn host() -> &'static PnVkbDiagHost {
        // SAFETY: immutable for the lifetime of the host.
        unsafe { &vka_nan_host }
    }

    fn ready() -> bool {
        static READY: OnceLock<bool> = OnceLock::new();
        // SAFETY: invoked by the replay thread after device creation.
        *READY.get_or_init(|| unsafe { vka_nan_pipelines() != 0 })
    }

    #[unsafe(no_mangle)]
    extern "C" fn vka_nan_on() -> i32 {
        static LEVEL: OnceLock<i32> = OnceLock::new();
        // SAFETY: the replay queries this after reading device capabilities.
        *LEVEL.get_or_init(|| unsafe { pn_vkb_nan_read(host(), vka_nan_push_desc() != 0) })
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn vka_nan_split(images: *const *mut PnTexImg, n: i32) -> i32 {
        // SAFETY: the replay supplies n attachment pointers.
        i32::from(unsafe { pn_vkb_nan_split(host(), images, n) })
    }

    #[unsafe(no_mangle)]
    extern "C" fn vka_nan_draw(vs: u64, fs: u64) {
        pn_vkb_nan_draw(vs, fs)
    }

    #[unsafe(no_mangle)]
    extern "C" fn vka_nan_probe(fs: u64) -> i32 {
        // SAFETY: all queries use the static replay callbacks.
        i32::from(unsafe { pn_vkb_nan_probe(host(), fs) })
    }

    #[unsafe(no_mangle)]
    extern "C" fn vka_texstats_on() -> i32 {
        // SAFETY: device capabilities are available before the first probe.
        i32::from(unsafe { pn_vkb_texstats_on(host()) && vka_nan_push_desc() != 0 })
    }

    #[unsafe(no_mangle)]
    extern "C" fn vka_texstats_probe(fs: u64) -> i32 {
        // SAFETY: encoder state belongs to this replay.
        i32::from(
            vka_texstats_on() != 0
                && unsafe { vka_enc_on() == 0 && pn_vkb_texstats_probe(host(), fs) },
        )
    }

    #[unsafe(no_mangle)]
    extern "C" fn vka_texstats_room() -> i32 {
        // SAFETY: immutable host table.
        i32::from(unsafe { pn_vkb_texstats_room(host()) })
    }

    #[unsafe(no_mangle)]
    extern "C" fn vka_texstats_table_new(tid: i32) -> i32 {
        // SAFETY: immutable host table.
        i32::from(unsafe { pn_vkb_texstats_new(host(), tid) })
    }

    #[unsafe(no_mangle)]
    extern "C" fn vka_texstats_desc_new(fs: u64, bind: i32, tid: i32) -> i32 {
        i32::from(pn_vkb_texstats_desc_new(fs, bind, tid))
    }

    unsafe extern "C" fn scan_one(cmd: *mut c_void, scan: *const PnVkbNanScan) -> i32 {
        if !ready() {
            return 0;
        }
        let none = PnVkbNanResult {
            first: u32::MAX,
            ..Default::default()
        };
        // SAFETY: the scanner reserved this slot and calls us synchronously.
        unsafe {
            i32::from(!vka_nan_record(cmd, scan, null(), &none, groups(&*scan).as_ptr()).is_null())
        }
    }

    static FETCH: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

    unsafe fn astc_check(cmd: *mut c_void) {
        static ONCE: std::sync::Once = std::sync::Once::new();
        static BLOCKS: [[u8; 16]; 4] = blocks();
        ONCE.call_once(|| {
            let s = PnVkbNanScan {
                image: null_mut(),
                level: 0,
                layer: 0,
                width: 8,
                height: 8,
                depth: 0,
                big: 0,
                slot: 0,
            };
            // SAFETY: the fetch path uses static blocks instead of a replay image
            // and allocates its own mapped output instead of a normal result slot.
            unsafe {
                let pixels =
                    vka_nan_record(cmd, &s, BLOCKS.as_ptr().cast(), null(), groups(&s).as_ptr());
                if !pixels.is_null() {
                    vka_barrier_at(cmd, c"nanscan/replay.rs".as_ptr(), line!() as i32);
                    FETCH.store(pixels, Relaxed);
                }
            }
        });
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn vka_nan_inputs(
        cmd: *mut c_void,
        images: *const *mut PnTexImg,
        binds: *const i32,
        ids: *const i32,
        n: i32,
        stats: u64,
    ) {
        // SAFETY: the three arrays have n entries for the current command buffer.
        unsafe {
            if ready() && pn_vkb_nan_inputs(host(), images, binds, ids, n, stats, scan_one, cmd) {
                vka_barrier_at(cmd, c"nanscan/replay.rs".as_ptr(), line!() as i32);
            }
        }
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn vka_nan_pass(
        cmd: *mut c_void,
        images: *const *mut PnTexImg,
        levels: *const u32,
        layers: *const u32,
        n: i32,
    ) {
        // SAFETY: images and their level and layer arrays belong to this pass.
        unsafe {
            if pn_vkb_nan_started(host()) {
                if !ready() {
                    return;
                }
                astc_check(cmd);
            }
            if pn_vkb_nan_pass(host(), images, levels, layers, n, scan_one, cmd) {
                vka_barrier_at(cmd, c"nanscan/replay.rs".as_ptr(), line!() as i32);
            }
        }
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn vka_nan_dispatch(
        cmd: *mut c_void,
        key: u64,
        images: *const *mut PnTexImg,
        n: i32,
    ) {
        // SAFETY: images holds n storage images for this dispatch.
        unsafe {
            if pn_vkb_nan_started(host())
                && ready()
                && pn_vkb_nan_dispatch(host(), key, images, n, scan_one, cmd)
            {
                vka_barrier_at(cmd, c"nanscan/replay.rs".as_ptr(), line!() as i32);
            }
        }
    }

    unsafe extern "C" fn report(batch: *mut c_void) {
        // SAFETY: the fence protects all writes to this result batch.
        unsafe { pn_vkb_nan_report(host(), batch as i32, vka_nan_results()) }
    }

    unsafe extern "C" fn astc_report(arg: *mut c_void) {
        // SAFETY: the fetch buffer holds 64 RGBA floats and its fence has passed.
        let pixels = unsafe { &*arg.cast::<[[f32; 4]; 64]>() };
        for b in 0..4 {
            host().log(astc_line(b, pixels))
        }
    }

    #[unsafe(no_mangle)]
    extern "C" fn vka_nan_commit(fence: u64) {
        let batch = pn_vkb_nan_commit();
        // SAFETY: the host owns both mapped allocations through fence completion.
        unsafe {
            if batch >= 0 {
                vka_after(fence, report, batch as *mut c_void)
            }
            let pixels = FETCH.swap(null_mut(), Relaxed);
            if !pixels.is_null() {
                vka_after(fence, astc_report, pixels)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workgroups_cover_layers_and_volumes() {
        let mut s = PnVkbNanScan {
            image: std::ptr::null_mut(),
            level: 0,
            layer: 0,
            width: 8,
            height: 9,
            depth: 0,
            big: 0,
            slot: 0,
        };
        assert_eq!(groups(&s), [1, 2, 1]);
        s.depth = 3;
        assert_eq!(groups(&s), [1, 2, 3]);
    }

    #[test]
    fn astc_blocks_and_first_texels() {
        let data = blocks();
        for (i, b) in data.iter().enumerate() {
            assert_eq!(
                &b[..8],
                &[
                    0xfc,
                    if i == 2 { 0xff } else { 0xfd },
                    255,
                    255,
                    255,
                    255,
                    255,
                    255
                ]
            );
        }
        assert_eq!(&data[2][8..], &[0, 60, 0, 56, 0, 52, 0, 60]);
        let mut pixels = [[0.0; 4]; 64];
        for (b, idx) in [0, 4, 32, 36].into_iter().enumerate() {
            pixels[idx] = [1.0, 0.5, 0.25, 1.0];
            let line = astc_line(b, &pixels);
            assert_eq!(line.contains("HDR: FP16"), b == 2);
            assert!(line.ends_with("(1, 0.5, 0.25, 1)"), "{line}");
            pixels[idx] = [0.0; 4];
        }
    }
}

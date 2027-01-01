// SPDX-License-Identifier: GPL-3.0-only
//! A sampled colour attachment cannot supply a stable input while its draw writes it.
//! Snapshot plain 2D images before rendering. The pass owns the mapping, the regular
//! texture cache owns the images. A kept guest barrier already ends the pass before
//! another attachment read. Keep the source registered for all hazard and memo checks.

use super::registry::image_of;
use super::vk::*;
use super::{lock, tex};
use crate::bind_reuse::{PnVkbStageRes, is_sampled_tex_res, writes_image};
use rt_ir::objects::PnNvnTexture;
use rt_texture::image::PnTexImg;
use rt_texture::layout::pn_tex_layout;
use std::sync::Mutex;

#[derive(PartialEq, Eq, Clone, Copy)]
struct Shape {
    format: i32,
    w: u32,
    h: u32,
    slot: u32,
}

// The replay owns the cache and command buffer. Match vka.h and diag/host/replay.rs.
#[allow(improper_ctypes)] // VkImage_T stays behind its opaque pointer, as in diag/host/replay.rs.
unsafe extern "C" {
    safe fn nvn_new_serial() -> u64;
    fn vka_tex_get(texture: *const PnNvnTexture, cmd: Handle) -> *mut PnTexImg;
    fn vka_tex_own(image: *mut PnTexImg, cmd: Handle);
    fn vka_tex_id_img(id: i32, cmd: Handle) -> *mut PnTexImg;
}

fn acquire(
    shape: Shape,
    next: extern "C" fn() -> u64,
    get: impl FnOnce(&PnNvnTexture) -> *mut PnTexImg,
    own: impl FnOnce(*mut PnTexImg),
) -> Option<*mut PnTexImg> {
    static TABLE: Mutex<Vec<(Shape, u64)>> = Mutex::new(Vec::new());
    let Shape { format, w, h, .. } = shape;
    let mut table = lock(&TABLE);
    let id = if let Some(&(_, id)) = table.iter().find(|e| e.0 == shape) {
        id
    } else {
        if table.len() >= 256 || table.try_reserve(1).is_err() {
            return None;
        }
        let id = next();
        table.push((shape, id));
        id
    };
    drop(table);
    // SAFETY: C descriptor containing only numbers and raw pointers.
    let mut t: PnNvnTexture = unsafe { std::mem::zeroed() };
    t.d.target = 1;
    t.d.format = format;
    t.d.width = w;
    t.d.height = h;
    t.d.depth = 1;
    t.d.levels = 1;
    t.serial = id;
    // SAFETY: distinct fields of the initialized descriptor.
    unsafe { pn_tex_layout(&t.d, false, &mut t.L) };
    let image = get(&t);
    // Cache hits may have returned to zero-shared storage since the last pass.
    if !image.is_null() {
        own(image);
    }
    Some(image)
}

fn store_mask(
    resources: &[PnVkbStageRes],
    colors: &[*mut PnTexImg],
    mut resolve: impl FnMut(i32) -> *mut PnTexImg,
) -> u8 {
    let mut mask = 0;
    for r in resources.iter().filter(|r| writes_image(r) && r.tid > 0) {
        let image = resolve(r.tid);
        if !image.is_null() {
            for (i, &color) in colors.iter().enumerate() {
                if image == color {
                    mask |= 1 << i;
                }
            }
        }
    }
    mask
}

/// Color targets written by storage bindings in one active stage.
///
/// # Safety
/// The recording thread provides count resources, at least min(n, 8) attachments
/// and the current command buffer. Lookup may materialize the image.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_image_store_colors(
    res: *const PnVkbStageRes,
    count: i32,
    colors: *const *mut PnTexImg,
    n: i32,
    cmd: *mut std::ffi::c_void,
) -> u8 {
    if count <= 0 || n <= 0 {
        return 0;
    }
    // SAFETY: the walk and attachment arrays remain live throughout the lookup.
    unsafe {
        store_mask(
            std::slice::from_raw_parts(res, count as usize),
            std::slice::from_raw_parts(colors, n.min(8) as usize),
            |id| vka_tex_id_img(id, cmd),
        )
    }
}

#[repr(C)]
#[derive(Default)]
pub struct PnVkbFeedback {
    source: [*mut PnTexImg; 8],
    copy: [*mut PnTexImg; 8],
}

fn plain(im: &PnTexImg) -> bool {
    im.d.target == 1
        && im.samples == 1
        && im.levels == 1
        && im.layers == 1
        && im.aspect == ASPECT_COLOR
        && im.usage & USAGE_TRANSFER_SRC != 0
        && !im.img.is_null()
        && im.par.is_null()
        && im.inited != 0
}

/// Return the replacement only for the exact attachment of this pass.
///
/// # Safety
/// The pass is initialized, on the recording thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_feedback_read(
    state: *const PnVkbFeedback,
    im: *mut PnTexImg,
) -> *mut PnTexImg {
    // SAFETY: caller's pass.
    let s = unsafe { &*state };
    s.source
        .iter()
        .zip(&s.copy)
        .find_map(|(&src, &dst)| (src == im && !dst.is_null()).then_some(dst))
        .unwrap_or(im)
}

// Scan only fragment texture descriptors. The recording thread's existing memo
// rejects unrelated images before taking the registry lock.
fn missing(
    state: &PnVkbFeedback,
    colors: &[*mut PnTexImg],
    writes: u8,
    resources: &[PnVkbStageRes],
    mut resolve: impl FnMut(&PnVkbStageRes) -> *mut PnTexImg,
) -> u8 {
    let mut needed = 0;
    for r in resources.iter().filter(|r| is_sampled_tex_res(r)) {
        let src = resolve(r);
        if src.is_null() {
            continue;
        }
        for (i, &p) in colors.iter().enumerate() {
            if p == src && writes & (1 << i) != 0 && state.source[i] != p {
                needed |= 1 << i;
            }
        }
    }
    needed
}

/// With no command buffer, test whether the current pass needs a split.
/// Otherwise take the needed snapshots before opening the pass.
///
/// # Safety
/// The recording thread supplies eight attachment pointers and a zeroed state
/// on pass start. Resources have count entries when positive. A non-null
/// command buffer is recording outside rendering.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_feedback(
    state: *mut PnVkbFeedback,
    colors: *const *mut PnTexImg,
    writes: u8,
    res: *const PnVkbStageRes,
    count: i32,
    cmd: *mut std::ffi::c_void,
    in_pass: extern "C" fn(i32, u8) -> i32,
) -> bool {
    if count <= 0 || writes == 0 {
        return false;
    }
    let Some(t) = tex() else { return false };
    // SAFETY: fixed pass arrays and the current stage's resource walk.
    let (state, colors, resources) = unsafe {
        (
            &mut *state,
            std::slice::from_raw_parts(colors, 8),
            std::slice::from_raw_parts(res, count as usize),
        )
    };
    let needed = missing(state, colors, writes, resources, |r| {
        if in_pass(r.tid, r.dim) != 1 {
            return std::ptr::null_mut();
        }
        // SAFETY: asked holds the image map lock for the lookup.
        t.asked(r.tid, |e| unsafe { image_of(e.t.serial).1 })
    });

    let record = |a: &PnTexImg, b: &PnTexImg| {
        let (w, h) = (a.w, a.h);
        let region = ImageCopy {
            from: Layers::FIRST,
            from_at: [0; 3],
            to: Layers::FIRST,
            to_at: [0; 3],
            extent: [w, h, 1],
        };
        // SAFETY: outside rendering, both whole images in GENERAL. Order prior
        // shader reads of the reused scratch before overwriting it.
        unsafe {
            (t.host.barrier)(cmd, c"feedback.rs".as_ptr(), line!() as i32);
            (t.vk.cmd_copy_image)(
                cmd,
                a.img as u64,
                LAYOUT_GENERAL,
                b.img as u64,
                LAYOUT_GENERAL,
                1,
                (&raw const region).cast(),
            );
            (t.host.barrier)(cmd, c"feedback.rs".as_ptr(), line!() as i32);
        }
    };
    // SAFETY: the selected attachments and shadow callback belong to this recording.
    unsafe {
        snapshots(
            state,
            colors,
            needed,
            cmd.is_null(),
            |format, w, h, slot| {
                acquire(
                    Shape { format, w, h, slot },
                    nvn_new_serial,
                    |texture| vka_tex_get(texture, cmd),
                    |image| vka_tex_own(image, cmd),
                )
                .unwrap_or_else(|| {
                    static SAID: std::sync::atomic::AtomicI32 =
                        std::sync::atomic::AtomicI32::new(0);
                    t.red_once(&SAID, || "feedback shadow: shape cache exhausted".into());
                    std::ptr::null_mut()
                })
            },
            record,
        )
    }
}

// SAFETY: selected slots hold live images. The shadow callback returns null or a live image.
unsafe fn snapshots(
    state: &mut PnVkbFeedback,
    colors: &[*mut PnTexImg],
    mut needed: u8,
    probe: bool,
    mut shadow: impl FnMut(i32, u32, u32, u32) -> *mut PnTexImg,
    mut record: impl FnMut(&PnTexImg, &PnTexImg),
) -> bool {
    while needed != 0 {
        let i = needed.trailing_zeros() as usize;
        needed &= needed - 1;
        let p = colors[i];
        // SAFETY: missing selected a non-null live attachment.
        if !unsafe { plain(&*p) } {
            continue;
        }
        if probe {
            return true;
        }
        // SAFETY: a selected live attachment.
        let (fmt, w, h) = unsafe { ((*p).d.format, (*p).w, (*p).h) };
        // A null copy records a failed attempt. Keep the original binding and
        // retry only when rp_begin clears the state for another pass.
        state.source[i] = p;
        state.copy[i] = std::ptr::null_mut();
        let dst = shadow(fmt, w, h, i as u32);
        if dst.is_null() || dst == p {
            continue;
        }
        // SAFETY: distinct live images, the callback has returned.
        let (a, b) = unsafe { (&*p, &*dst) };
        let usage = USAGE_TRANSFER_DST | USAGE_SAMPLED;
        if b.img.is_null()
            || b.img == a.img
            || b.m.z != 0
            || b.inited == 0
            || b.f.vk != a.f.vk
            || b.usage & usage != usage
            || [b.w, b.h, b.samples] != [w, h, 1]
        {
            continue;
        }
        record(a, b);
        state.copy[i] = dst;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{dangling_mut, null_mut};

    #[test]
    fn shadows_are_bounded_and_independent() {
        use std::sync::atomic::{AtomicU64, Ordering};
        extern "C" fn next() -> u64 {
            static SERIAL: AtomicU64 = AtomicU64::new(1);
            SERIAL.fetch_add(1, Ordering::Relaxed)
        }
        let mut owned = 0;
        let mut shadow = |w, slot| {
            let mut observed = None;
            let image = dangling_mut::<PnTexImg>();
            acquire(
                Shape {
                    format: 0x2c,
                    w,
                    h: 16,
                    slot,
                },
                next,
                |t| {
                    observed = Some((t.serial, t.d.target));
                    image
                },
                |p| {
                    assert_eq!(p, image);
                    owned += 1;
                },
            )?;
            observed
        };
        assert_eq!(shadow(16, 0), Some((1, 1)));
        assert_eq!(shadow(16, 1), Some((2, 1)));
        for i in 2..256 {
            assert_eq!(shadow(16 + i, 0), Some((u64::from(i) + 1, 1)));
        }
        assert_eq!(shadow(4096, 0), None);
        assert_eq!(shadow(16, 0), Some((1, 1)));
        assert_eq!(owned, 257);
    }

    #[test]
    fn storage_writes_match_all_aliases_and_skip_missing_images() {
        let image = dangling_mut::<PnTexImg>();
        let resources = [
            (6, 0, 1),
            (5, 1, 2),
            (6, 1, 0),
            (6, 1, 3),
            (6, 2, 4),
            (6, 1, 5),
        ]
        .map(|(what, flags, tid)| PnVkbStageRes {
            what,
            flags,
            tid,
            ..Default::default()
        });
        let other = image.wrapping_add(1);
        let colors = [image, null_mut(), image, other];
        let mask = store_mask(&resources, &colors, |id| match id {
            3 => image,
            4 => other,
            5 => null_mut(),
            _ => panic!(),
        });
        assert_eq!(mask, 0b1101);
    }

    #[test]
    fn split_once_for_each_new_written_sampled_target() {
        let mut state = PnVkbFeedback::default();
        let a = dangling_mut::<PnTexImg>();
        let b = a.wrapping_add(1);
        let mut colors = [null_mut(); 8];
        colors[0] = a;
        colors[5] = b;
        let combined = PnVkbStageRes {
            what: 5,
            desc: 1,
            tid: 1,
            ..Default::default()
        };
        let separate = PnVkbStageRes {
            tid: 2,
            desc: 2,
            ..combined
        };
        let bindings = [combined, separate, separate];
        let lookup = |r: &PnVkbStageRes| if r.tid == 1 { a } else { b };
        assert_eq!(missing(&state, &colors, 0, &bindings, lookup), 0);
        assert_eq!(missing(&state, &colors, 0x20, &bindings, lookup), 0x20);
        state.source[5] = b;
        state.copy[5] = b.wrapping_add(1);
        assert_eq!(missing(&state, &colors, 0x20, &bindings, lookup), 0);
        assert_eq!(missing(&state, &colors, 0x21, &bindings, lookup), 1);
        // SAFETY: only identities are compared, never dereferenced.
        unsafe {
            assert_eq!(pn_vkb_feedback_read(&state, a), a);
            assert_eq!(pn_vkb_feedback_read(&state, b), state.copy[5]);
        }
        assert_eq!(
            missing(
                &state,
                &colors,
                1,
                &[PnVkbStageRes {
                    desc: 3,
                    ..combined
                }],
                |_| panic!()
            ),
            0
        );
        assert_eq!(missing(&state, &colors, 1, &bindings, |_| null_mut()), 0);
    }

    fn plain_image() -> PnTexImg {
        // SAFETY: the C image record contains only numbers and raw pointers.
        let mut image: PnTexImg = unsafe { std::mem::zeroed() };
        image.d.target = 1;
        image.samples = 1;
        image.levels = 1;
        image.layers = 1;
        image.aspect = ASPECT_COLOR;
        image.img = dangling_mut();
        image.usage = USAGE_TRANSFER_SRC;
        image.inited = 1;
        image
    }

    #[test]
    fn failed_shadow_retries_only_in_a_new_pass() {
        let mut image = plain_image();
        let src = &raw mut image;
        let colors = [src];
        let resources = [PnVkbStageRes {
            what: 5,
            desc: 1,
            tid: 1,
            ..Default::default()
        }];
        let pending = |state: &PnVkbFeedback| missing(state, &colors, 1, &resources, |_| src);
        // SAFETY: same C record as the source.
        let mut target: PnTexImg = unsafe { std::mem::zeroed() };
        target.samples = 1;
        target.usage = USAGE_TRANSFER_DST | USAGE_SAMPLED;
        target.inited = 1;
        let dst = &raw mut target;
        let distinct = image.img.wrapping_byte_add(1);
        for (result, handle, shared, valid) in [
            (null_mut(), distinct, 0, false),
            (src, distinct, 0, false),
            (dst, image.img, 0, false),
            (dst, distinct, 1, false),
            (dst, distinct, 0, true),
        ] {
            // SAFETY: dst points to the local target throughout this loop.
            unsafe {
                (*dst).img = handle;
                (*dst).m.z = shared;
            }
            let mut state = PnVkbFeedback::default();
            assert_eq!(pending(&state), 1);
            let mut copies = 0;
            // SAFETY: both records live through the probe, attempt and read.
            unsafe {
                assert!(snapshots(
                    &mut state,
                    &colors,
                    1,
                    true,
                    |_, _, _, _| panic!(),
                    |_, _| panic!()
                ));
                assert_eq!(pending(&state), 1);
                assert!(!snapshots(
                    &mut state,
                    &colors,
                    1,
                    false,
                    |_, _, _, _| result,
                    |_, _| copies += 1
                ));
                assert_eq!(
                    pn_vkb_feedback_read(&state, src),
                    if valid { dst } else { src }
                );
            }
            assert_eq!(copies, usize::from(valid));
            assert_eq!(pending(&state), 0);
        }
    }

    #[test]
    fn excludes_mips_layers_depth_and_multisampling() {
        let mut im = plain_image();
        assert!(plain(&im));
        for (levels, layers, samples, aspect) in
            [(2, 1, 1, 1), (1, 2, 1, 1), (1, 1, 4, 1), (1, 1, 1, 2)]
        {
            im.levels = levels;
            im.layers = layers;
            im.samples = samples;
            im.aspect = aspect;
            assert!(!plain(&im));
        }
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A depth buffer nothing reads or writes, for passes that draw into one image of [`FORMATS`] and have none of their own.
//! Arm's driver (r44p1, Mali-G615) at times leaves such a pass's target empty, damaged or without a channel, in Super Mario
//! Odyssey: the half-size copy of the scene and its glow (R11G11B10F), the table its environment maps are made from
//! (RGBA32F), the ambient occlusion (R8G8). With a depth buffer attached the same passes come out right (R8G8: more often),
//! also with one that is neither loaded nor stored and that no draw tests against.
//!
//! It has to be of the pass's own size: with one image for all of them, larger than most, the driver damages the target of
//! some passes for seconds at a time (the soft layer the game blends over its scene), also when that image is cleared, stored
//! or in plain memory. The last [`KEPT`] sizes are kept, a game that scales its resolution comes back to them. The game's own depth state stays off: the pass's
//! record keeps "no depth buffer" (`PnVkbPass::df`), and only the pipelines learn of the image (`PnVkbPass::scratch`).

use super::vk::*;
use super::{Tex, lock, tex};
use crate::facts::PnVkbPass;
use rt_pso::prewarm::record::PnVkbKey;
use rt_texture::format::depth_twin;
use std::ffi::c_void;
use std::ptr::{from_ref, null};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// The targets seen to go wrong: R8G8_UNORM, R16_SFLOAT, R32G32B32A32_SFLOAT, B10G11R11_UFLOAT_PACK32.
const FORMATS: [u32; 4] = [16, 76, 109, 122];
const FORMAT_D16: i32 = 124;
/// The sizes kept: Super Mario Odyssey has about a dozen at each of its resolutions.
const KEPT: usize = 64;
/// After one could not be made, none is tried for this long: the passes that want one come many times a frame.
const PAUSE: Duration = Duration::from_secs(5);

struct Scratch {
    size: [u32; 2],
    image: u64,
    memory: u64,
    at: AttachmentInfo,
}

// SAFETY: the only pointer in it, `at.next`, is null.
unsafe impl Send for Scratch {}

/// Those there are, the one used last at the end.
#[expect(
    clippy::vec_box,
    reason = "an attachment is read where it is until the pass has begun"
)]
static SCRATCH: Mutex<Vec<Box<Scratch>>> = Mutex::new(Vec::new());

/// Which passes without a depth buffer get one.
#[derive(Clone, Copy)]
enum Scope {
    /// Those seen to go wrong: into images of [`FORMATS`] only.
    Seen,
    /// Every one with a colour target (`DM_VK_SCRATCH_DEPTH=2`).
    All,
}

/// Whether `pass`, which has no depth buffer, is one of those the driver can get wrong.
fn wanted(pass: &PnVkbPass, scope: Scope) -> bool {
    [pass.layers, pass.samples, pass.df, pass.sf] == [1, 1, 0, 0]
        && match scope {
            Scope::Seen => {
                let mut targets = pass.cf.iter().filter(|f| **f != 0).peekable();
                targets.peek().is_some() && targets.all(|f| FORMATS.contains(f))
            }
            Scope::All => pass.cf.iter().any(|f| *f != 0),
        }
}

/// Moves the one that `fits` to the end of `kept`, the place of the one used last; false = there is none.
fn take_last<T>(kept: &mut [T], fits: impl Fn(&T) -> bool) -> bool {
    let Some(at) = kept.iter().rposition(fits) else {
        return false;
    };
    kept[at..].rotate_left(1);
    true
}

/// Whether `now` is still in the pause after the one that could not be made at `failed`.
fn pausing(failed: Option<Instant>, now: Instant) -> bool {
    failed.is_some_and(|at| now.saturating_duration_since(at) < PAUSE)
}

fn destroy(t: &Tex, x: &Scratch) {
    for (made, destroy) in [
        (x.at.view, t.vk.destroy_image_view),
        (x.image, t.vk.destroy_image),
        (x.memory, t.vk.free_memory),
    ] {
        if made != 0 {
            // SAFETY: made by this device, in use by nothing.
            unsafe { destroy(t.device(), made, null()) }
        }
    }
}

unsafe extern "C" fn destroy_scratch(scratch: *mut c_void) {
    // SAFETY: the box `Tex::scratch_depth` gave up.
    let scratch = unsafe { Box::from_raw(scratch.cast::<Scratch>()) };
    if let Some(t) = tex() {
        destroy(t, &scratch);
    }
}

impl Tex {
    fn make_scratch(&self, x: &mut Scratch) -> Result<(), i32> {
        let info = ImageInfo {
            image_type: IMAGE_2D,
            format: FORMAT_D16,
            extent: [x.size[0], x.size[1], 1],
            levels: 1,
            layers: 1,
            samples: 1,
            usage: USAGE_DEPTH | USAGE_TRANSIENT,
            ..Default::default()
        };
        x.image = Vk::make(self.device(), self.vk.create_image, &info)?;
        let mut need = MemoryRequirements::default();
        // SAFETY: an image of this device.
        unsafe { (self.vk.image_requirements)(self.device(), x.image, &mut need) };
        // memory that is never there where the driver has such: the tiles are not stored
        let memory_type = [MEMORY_LAZILY_ALLOCATED, MEMORY_DEVICE_LOCAL, 0]
            .into_iter()
            // SAFETY: a plain query.
            .map(|want| unsafe { (self.host.memory_type)(need.types, want, 0) })
            .find(|ty| *ty != !0)
            .ok_or(OUT_OF_DEVICE_MEMORY)?;
        let info = AllocateInfo {
            size: need.size,
            memory_type,
            ..Default::default()
        };
        x.memory = Vk::make(self.device(), self.vk.allocate_memory, &info)?;
        // SAFETY: both made just now, for each other.
        match unsafe { (self.vk.bind_image_memory)(self.device(), x.image, x.memory, 0) } {
            0 => {}
            r => return Err(r),
        }
        let info = ImageViewInfo {
            image: x.image,
            view_type: VIEW_2D,
            format: FORMAT_D16,
            range: Range {
                aspect: ASPECT_DEPTH,
                ..Range::FIRST
            },
            ..Default::default()
        };
        x.at.view = Vk::make(self.device(), self.vk.create_image_view, &info)?;
        Ok(())
    }

    /// The attachment for a pass of `size` pixels, null = there is none. `cmd` is outside a pass.
    fn scratch_depth(&self, size: [u32; 2], cmd: Handle) -> *const c_void {
        static SAID: AtomicI32 = AtomicI32::new(0);
        static TOLD: AtomicI32 = AtomicI32::new(0);
        /// When one could last not be made: for [`PAUSE`] only the passes of a kept size get theirs.
        static FAILED: Mutex<Option<Instant>> = Mutex::new(None);
        let mut kept = lock(&SCRATCH);
        if !take_last(&mut kept, |x| x.size == size) {
            let mut failed = lock(&FAILED);
            if pausing(*failed, Instant::now()) {
                return null();
            }
            let mut new = Box::new(Scratch {
                size,
                image: 0,
                memory: 0,
                at: AttachmentInfo {
                    layout: LAYOUT_GENERAL,
                    load: LOAD_DONT_CARE,
                    store: STORE_DONT_CARE,
                    ..Default::default()
                },
            });
            if let Err(why) = self.make_scratch(&mut new) {
                destroy(self, &new);
                *failed = Some(Instant::now());
                self.red_once(&SAID, || {
                    format!("no scratch depth buffer of {size:?}: {why}; passes of a new size go without, tried again after {PAUSE:?}")
                });
                return null();
            }
            let general = ImageBarrier {
                range: Range {
                    aspect: ASPECT_DEPTH,
                    ..Range::FIRST
                },
                ..ImageBarrier::layout(new.image, LAYOUT_UNDEFINED, LAYOUT_GENERAL, ACCESS_DEPTH)
            };
            // SAFETY: the command buffer being recorded, outside a pass, and an image nothing uses yet.
            unsafe {
                (self.vk.cmd_pipeline_barrier)(
                    cmd,
                    STAGE_TOP_OF_PIPE,
                    STAGE_DEPTH_TESTS,
                    0,
                    0,
                    null(),
                    0,
                    null(),
                    1,
                    from_ref(&general).cast(),
                );
            }
            if TOLD.swap(1, Relaxed) == 0 {
                self.log(format!(
                    "scratch depth buffers for passes without one, each of its pass's size: the first is {size:?}"
                ));
            }
            if kept.len() == KEPT {
                self.retire(destroy_scratch, Box::into_raw(kept.remove(0)).cast());
            }
            kept.push(new);
        }
        kept.last().map_or(null(), |x| from_ref(&x.at).cast())
    }

    /// The passes that get one (`DM_VK_SCRATCH_DEPTH`; unset, the driver's default); `None`: no pass does.
    fn scratch_scope(&self) -> Option<Scope> {
        match self.live().map_or(-1, |l| l.scratch_depth.load(Relaxed)) {
            0 => None,
            2 => Some(Scope::All),
            1.. => Some(Scope::Seen),
            _ => self.dev.scratch_depth.then_some(Scope::Seen),
        }
    }
}

/// The key of a pipeline an earlier run or the profile's list names, as a draw here asks for it: a list from another driver
/// has no depth buffer for the passes that get one of ours, and the depth formats of its own device.
pub(crate) fn key_ahead(key: PnVkbKey) -> PnVkbKey {
    let Some(tex) = tex() else { return key };
    let key = with_depth_of(key, |f| tex.image_features(f));
    match tex.scratch_scope() {
        Some(scope) => with_scratch(key, scope),
        None => key,
    }
}

/// Whether this device can read vertex attributes of the format. Without a device to ask, yes.
pub(crate) fn vertex_format(format: u32) -> bool {
    const VERTEX_BUFFER: u32 = 0x40;
    tex().is_none_or(|t| t.buffer_features(format as i32) & VERTEX_BUFFER != 0)
}

fn with_depth_of(mut key: PnVkbKey, mut features: impl FnMut(i32) -> u32) -> PnVkbKey {
    for format in [&mut key.dfmt, &mut key.sfmt] {
        *format = depth_twin(*format as i32, &mut features) as u32;
    }
    key
}

fn with_scratch(mut key: PnVkbKey, scope: Scope) -> PnVkbKey {
    let pass = PnVkbPass {
        cf: key.cfmt,
        ncolor: key.ncolor.into(),
        samples: key.samples.into(),
        layers: 1, // (not in the key: passes with several are not told apart, theirs are made for nothing)
        df: key.dfmt,
        sf: key.sfmt,
        ..Default::default()
    };
    if wanted(&pass, scope) {
        key.dfmt = FORMAT_D16 as u32;
    }
    key
}

/// The depth attachment (`VkRenderingAttachmentInfo`) of the pass about to begin in `cmd`: `depth`, its own. For a pass
/// with none that draws into images of [`FORMATS`] only it is a scratch one (`DM_VK_SCRATCH_DEPTH`; unset, the driver's
/// default), and `pass.scratch` is its format. `keep`: `depth` as it is. The result is read before the next call.
///
/// # Safety
///
/// `pass` is the pass about to begin, `cmd` is being recorded and outside a pass.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_scratch_depth(
    cmd: *mut c_void,
    pass: *mut PnVkbPass,
    depth: *const c_void,
    keep: bool,
) -> *const c_void {
    // SAFETY: as documented.
    let pass = unsafe { &mut *pass };
    pass.scratch = 0;
    let Some(t) = tex().filter(|_| depth.is_null() && !keep) else {
        return depth;
    };
    if !t.scratch_scope().is_some_and(|scope| wanted(pass, scope)) {
        return depth;
    }
    let at = t.scratch_depth([pass.full_w, pass.full_h], cmd);
    if !at.is_null() {
        pass.scratch = FORMAT_D16 as u32;
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_targets_of_the_formats_without_a_depth_buffer_want_one() {
        let mut lone = PnVkbPass {
            layers: 1,
            samples: 1,
            ncolor: 1,
            ..Default::default()
        };
        for format in FORMATS {
            lone.cf[0] = format;
            assert!(wanted(&lone, Scope::Seen), "{format}");
        }
        let others: [fn(&mut PnVkbPass); 6] = [
            |p| p.cf[0] = 97,                  // R16G16B16A16F
            |p| (p.ncolor, p.cf[1]) = (2, 97), // beside one of the formats
            |p| p.layers = 6,
            |p| p.samples = 4,
            |p| p.df = 126,
            |p| p.sf = 127,
        ];
        for change in others {
            let mut other = lone;
            change(&mut other);
            assert!(!wanted(&other, Scope::Seen), "{other:?}");
        }
        // every pass with a colour target: the format and the number of targets do not matter, the rest does
        for (i, change) in others.into_iter().enumerate() {
            let mut other = lone;
            change(&mut other);
            assert_eq!(wanted(&other, Scope::All), i < 2, "{other:?}");
        }
        // two targets, as the first pass of Super Mario Odyssey's glow has them, also with a gap between
        (lone.ncolor, lone.cf) = (3, [122, 0, 122, 0, 0, 0, 0, 0]);
        assert!(wanted(&lone, Scope::Seen));
        lone.cf = [0; 8];
        assert!(!wanted(&lone, Scope::All), "no colour target");
        assert!(!wanted(&lone, Scope::Seen), "no colour target");
    }

    #[test]
    fn a_listed_pipeline_of_such_a_pass_is_made_with_the_depth_format() {
        let mut key = PnVkbKey {
            ncolor: 1,
            samples: 1,
            ..Default::default()
        };
        for format in FORMATS {
            key.cfmt[0] = format;
            let made = with_scratch(key, Scope::Seen);
            assert_eq!((made.dfmt, made.cfmt), (FORMAT_D16 as u32, key.cfmt));
        }
        for own in [126, 124] {
            key.dfmt = own;
            assert_eq!(with_scratch(key, Scope::Seen), key, "its own depth buffer");
        }
        (key.dfmt, key.cfmt[0]) = (0, 97);
        assert_eq!(with_scratch(key, Scope::Seen), key, "another colour format");
        assert_eq!(with_scratch(key, Scope::All).dfmt, FORMAT_D16 as u32);
    }

    #[test]
    fn a_listed_pipeline_has_the_depth_format_of_this_device() {
        const D24S8: u32 = 129;
        let key = |dfmt, sfmt| PnVkbKey {
            dfmt,
            sfmt,
            ..Default::default()
        };
        let amd = |_| 0; // no 24-bit depth
        assert_eq!(with_depth_of(key(D24S8, D24S8), amd), key(130, 130));
        assert_eq!(with_depth_of(key(D24S8, 0), amd), key(130, 0));
        assert_eq!(with_depth_of(key(125, 0), amd), key(126, 0));
        for (d, s) in [(124, 0), (126, 0), (130, 130), (0, 0)] {
            assert_eq!(with_depth_of(key(d, s), amd), key(d, s));
        }
        let has = |_| u32::MAX;
        assert_eq!(with_depth_of(key(D24S8, D24S8), has), key(D24S8, D24S8));
    }

    #[test]
    fn a_pass_gets_one_of_its_own_size_and_the_oldest_is_first_to_go() {
        let mut kept = vec![[1600, 900], [800, 450], [200, 112]];
        assert!(!take_last(&mut kept, |x| *x == [800, 448]), "a larger one");
        assert_eq!(kept, [[1600, 900], [800, 450], [200, 112]]);
        assert!(take_last(&mut kept, |x| *x == [1600, 900]));
        assert_eq!(kept, [[800, 450], [200, 112], [1600, 900]]);
        assert!(take_last(&mut kept, |x| *x == [1600, 900]));
        assert_eq!(kept[0], [800, 450]);
        assert!(!take_last(&mut Vec::<[u32; 2]>::new(), |_| true));
    }

    #[test]
    fn after_a_failure_none_is_tried_until_the_pause_is_over() {
        let at = Instant::now();
        assert!(!pausing(None, at), "none failed");
        assert!(pausing(Some(at), at));
        assert!(pausing(Some(at), at + PAUSE - Duration::from_millis(1)));
        assert!(!pausing(Some(at), at + PAUSE));
        assert!(pausing(Some(at + PAUSE), at), "a clock read before it");
    }

    #[test]
    fn r16f_gets_scratch_depth_on_arm_and_not_on_turnip_or_qualcomm() {
        use rt_gpu_hal::defaults::{PnBackendDefaultsInput, backend_defaults};
        use rt_gpu_hal::{
            VK_DRIVER_ID_ARM_PROPRIETARY, VK_DRIVER_ID_MESA_TURNIP,
            VK_DRIVER_ID_QUALCOMM_PROPRIETARY,
        };

        const R16_SFLOAT: u32 = 76;
        let pass = PnVkbPass {
            cf: [R16_SFLOAT, 0, 0, 0, 0, 0, 0, 0],
            ncolor: 1,
            layers: 1,
            samples: 1,
            ..Default::default()
        };
        let key = PnVkbKey {
            cfmt: [R16_SFLOAT, 0, 0, 0, 0, 0, 0, 0],
            ncolor: 1,
            samples: 1,
            ..Default::default()
        };
        assert!(wanted(&pass, Scope::Seen));
        assert!(wanted(&pass, Scope::All));
        let for_driver = |driver_id, scope| {
            let defaults = backend_defaults(&PnBackendDefaultsInput {
                backend: 0,
                driver_id,
                driver_version: 0,
                adreno_740: false,
                adreno_810: false,
                adreno_735_750: false,
            });
            if defaults.scratch_depth {
                with_scratch(key, scope).dfmt
            } else {
                key.dfmt
            }
        };
        assert_eq!(
            for_driver(VK_DRIVER_ID_ARM_PROPRIETARY, Scope::Seen),
            FORMAT_D16 as u32,
            "Arm gets scratch depth for lone R16F pass (default Scope::Seen)"
        );
        assert_eq!(
            for_driver(VK_DRIVER_ID_ARM_PROPRIETARY, Scope::All),
            FORMAT_D16 as u32,
            "Arm gets scratch depth for lone R16F pass (Scope::All)"
        );
        assert_eq!(
            for_driver(VK_DRIVER_ID_MESA_TURNIP, Scope::Seen),
            0,
            "Turnip does not get scratch depth for lone R16F pass"
        );
        assert_eq!(
            for_driver(VK_DRIVER_ID_QUALCOMM_PROPRIETARY, Scope::Seen),
            0,
            "Qualcomm does not get scratch depth for lone R16F pass"
        );
    }

    #[test]
    fn a_pass_with_its_own_depth_buffer_keeps_it() {
        let mut pass = PnVkbPass::default();
        let own = 0x40 as *const c_void;
        // SAFETY: a pass of this test; no command is recorded.
        let at = unsafe { pn_vkb_scratch_depth(std::ptr::null_mut(), &mut pass, own, false) };
        assert_eq!((at, pass.scratch), (own, 0));
    }
}

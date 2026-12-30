// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A decoded video picture as a texture: `nn::gs::NativeImageHandle`, `nvnNativeImage`, `nvnTextureInitializeFromNativeImage`
//! (Fire Emblem Fortune's Weave's movies, main+0x1900da8, RGBA8). The game imports these by name from the SDK, so they are not in
//! NVN's table. The picture lies as RGBA in the game's memory, and a linear texture over a memory pool of that memory reads each
//! new one with no upload. GameChat's camera pictures come the same way (Mario Kart World 1.8.0 makes textures of its camera
//! storage at boot and aborts if one fails; with no camera they stay black).

use super::{ForceEntry, pools, textures};
use rt_config::log::{Hex, log};
use rt_ir::objects::{PnNvnMemoryPool, PnNvnTexDesc, PnNvnTexture, PnNvnTextureBuilder};
use std::ffi::{c_int, c_void};
use std::ptr::null_mut;

/// Gives a handle's picture: its memory, size and layout.
type Find = unsafe extern "C" fn(
    handle: u32,
    mem: *mut *mut u8,
    size: *mut u64,
    width: *mut u32,
    height: *mut u32,
    stride: *mut u32,
) -> c_int;

unsafe extern "C" {
    // rt-horizon host_os/codec_video/pools.rs
    fn dm_native_image(
        handle: u32,
        mem: *mut *mut u8,
        size: *mut u64,
        width: *mut u32,
        height: *mut u32,
        stride: *mut u32,
    ) -> c_int;
    // host_os/misc.rs
    fn dm_chat_camera_image(
        handle: u32,
        mem: *mut *mut u8,
        size: *mut u64,
        width: *mut u32,
        height: *mut u32,
        stride: *mut u32,
    ) -> c_int;
}

/// `NVNnativeImageBuilder`: the game gives it 0x100 bytes.
#[repr(C)]
struct Builder {
    dev: *mut c_void,
    handle: u32,
    format: c_int,
}

/// `NVNnativeImage`: 0x200 (main+0x1900de0: its texture is 0x200 further on).
#[repr(C)]
struct Image {
    dev: *mut c_void,
    handle: u32,
    format: c_int,
    has_pool: u32,
    pool: PnNvnMemoryPool,
}
const _: () = assert!(size_of::<Image>() <= 0x200);

unsafe extern "C" fn builder_defaults(b: &mut Builder) {
    // The game sets the device first.
    (b.handle, b.format) = (0, 0);
}

unsafe extern "C" fn set_device(b: &mut Builder, device: *mut c_void) {
    b.dev = device;
}

unsafe extern "C" fn set_handle(b: &mut Builder, handle: u32) {
    b.handle = handle;
}

unsafe extern "C" fn set_permission(_: *mut Builder, _: c_int) {}

unsafe extern "C" fn set_format(b: &mut Builder, format: c_int) {
    b.format = format;
}

unsafe extern "C" fn initialize(i: &mut Image, b: &Builder) -> u8 {
    (i.dev, i.handle, i.format, i.has_pool) = (b.dev, b.handle, b.format, 0);
    1
}

unsafe extern "C" fn finalize(i: &mut Image) {
    if i.has_pool != 0 {
        // SAFETY: the pool made here.
        unsafe { pools::finalize(&mut i.pool) };
    }
    i.has_pool = 0;
}

unsafe extern "C" fn initialize_texture(t: *mut PnNvnTexture, i: &mut Image) -> u8 {
    let (mut mem, mut size) = (null_mut(), 0);
    let [mut width, mut height, mut stride] = [0; 3];
    // SAFETY: room for the answers.
    let mut found = |find: Find| unsafe {
        find(
            i.handle,
            &mut mem,
            &mut size,
            &mut width,
            &mut height,
            &mut stride,
        ) != 0
    };
    if !found(dm_native_image) && !found(dm_chat_camera_image) {
        log(format_args!(
            "[RED] nvnTextureInitializeFromNativeImage: handle {} names no picture",
            Hex(i.handle.into())
        ));
        return 0;
    }
    if i.has_pool == 0 {
        // Whether it lies over one of the game's own pools is not looked at.
        if (mem.addr() as u64 | size) & 0xFFF != 0 {
            log(format_args!(
                "[RED] nvnTextureInitializeFromNativeImage: handle {}: picture memory {mem:p} of {} bytes is not whole 4 KiB pages; its pool may not be placed",
                Hex(i.handle.into()),
                Hex(size)
            ));
        }
        const CPU_UNCACHED: u32 = 0x2;
        const GPU_CACHED: u32 = 0x20;
        let builder = pools::Builder {
            dev: i.dev,
            mem,
            size,
            flags: CPU_UNCACHED | GPU_CACHED,
        };
        // SAFETY: the image's own pool, over the picture's memory.
        if unsafe { pools::initialize(&mut i.pool, &builder) } == 0 {
            return 0;
        }
        i.has_pool = 1;
    }
    const TARGET_2D: i32 = 1;
    const LINEAR: i32 = 0x10;
    let builder = PnNvnTextureBuilder {
        dev: i.dev,
        d: PnNvnTexDesc {
            target: TARGET_2D,
            format: i.format,
            flags: LINEAR,
            width,
            height,
            depth: 1,
            levels: 1,
            stride,
            ..PnNvnTexDesc::default()
        },
        pool: &mut i.pool,
        off: 0,
        has_layout: 0,
        layout: [0; 8],
        pkg_data: std::ptr::null(),
        modes: 0,
        swz: 0,
        gl_name: 0,
    };
    // SAFETY: the game's object.
    unsafe { textures::initialize(t, &builder) }
}

pub(super) const TAKEOVERS: [ForceEntry; 8] = [
    ForceEntry {
        name: c"_Z32nvnNativeImageBuilderSetDefaultsP21NVNnativeImageBuilder".as_ptr(),
        function: builder_defaults as *const c_void,
        why: c"native images are the host's".as_ptr(),
    },
    ForceEntry {
        name: c"_Z30nvnNativeImageBuilderSetDeviceP21NVNnativeImageBuilderP9NVNdevice".as_ptr(),
        function: set_device as *const c_void,
        why: c"native images are the host's".as_ptr(),
    },
    ForceEntry {
        name: c"_Z41nvnNativeImageBuilderSetNativeImageHandleP21NVNnativeImageBuilderN2nn2gs17NativeImageHandleE".as_ptr(),
        function: set_handle as *const c_void,
        why: c"native images are the host's".as_ptr(),
    },
    ForceEntry {
        name: c"_Z40nvnNativeImageBuilderSetMemoryPermissionP21NVNnativeImageBuilder30NVNnativeImageMemoryPermission".as_ptr(),
        function: set_permission as *const c_void,
        why: c"native images are the host's: the permission has no meaning there".as_ptr(),
    },
    ForceEntry {
        name: c"_Z30nvnNativeImageBuilderSetFormatP21NVNnativeImageBuilder9NVNformat".as_ptr(),
        function: set_format as *const c_void,
        why: c"native images are the host's".as_ptr(),
    },
    ForceEntry {
        name: c"_Z24nvnNativeImageInitializeP14NVNnativeImagePK21NVNnativeImageBuilder".as_ptr(),
        function: initialize as *const c_void,
        why: c"native images are the host's".as_ptr(),
    },
    ForceEntry {
        name: c"_Z22nvnNativeImageFinalizeP14NVNnativeImage".as_ptr(),
        function: finalize as *const c_void,
        why: c"native images are the host's".as_ptr(),
    },
    ForceEntry {
        name: c"_Z35nvnTextureInitializeFromNativeImageP10NVNtextureP14NVNnativeImage".as_ptr(),
        function: initialize_texture as *const c_void,
        why: c"a linear texture over the picture's memory".as_ptr(),
    },
];

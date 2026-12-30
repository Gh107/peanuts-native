// SPDX-License-Identifier: GPL-3.0-only
//! nn::chat: GameChat (Switch 2 SDKs). The library is ready and no chat is running, so a game has nobody to share its screen with. The SDK's own
//! Initialize connects to the chat:u service, which the host does not serve, and aborts (Result 0xe15; Hyrule Warriors: Age of Imprisonment at
//! boot, main+0x14480b8), and its other calls go through the service object that Initialize would have made: each one a game imports needs a
//! hook here.
//!
//! Camera videos: no camera. Mario Kart World 1.8.0 sets up its local and remote camera storage at boot whatever the chat state (main+0xd32270,
//! main+0xd31b20: 384 x 216, 3 pictures), makes a texture of each picture (nn::gs::NativeImageHandle, nvnNativeImage,
//! nvnTextureInitializeFromNativeImage) and aborts if one fails. The host keeps each storage's pictures in the game's buffer as linear RGBA8
//! (black), over which `rt-nvn`'s native images make textures ([`dm_chat_camera_image`]), and no picture ever comes: streaming starts nothing and
//! the sync handle of a RequestNext*CameraImage never signals ([`NEVER`]), so the game keeps polling and shows no camera.

use super::super::lock;
use super::super::offline::FAIL;
use crate::chat_camera::{
    PN_CHAT_CAMERA_SLOTS, PN_CHAT_CAMERA_TAG, PnChatCameraStore, pn_hz_chat_camera_handle,
    pn_hz_chat_camera_image, pn_hz_chat_camera_layout, pn_hz_chat_camera_register,
    pn_hz_chat_camera_release,
};
use rt_config::log::{Hex, log};
use std::ffi::{c_int, c_void};
use std::sync::{LazyLock, Mutex, Once};

/// `DM_SYNC_NEVER` of `hle.h`: the magic of a sync handle that nn::gs::TryWaitNativeSync reads as not reached.
const NEVER: u32 = 0x4e43_6d44;

/// The room: none. RoomInfo's header (Mario Kart World 1.8.0 reads the owner at +0x28, a flag at +0x30, the member count at +0x38 and the
/// members, 16 bytes each, from +0x40; its callers' frames leave it at most 0xf0 bytes) is zeroed, so no member is listed.
pub unsafe extern "C" fn room_info(info: *mut u8) -> u32 {
    // SAFETY: the game's.
    unsafe { info.write_bytes(0, 0x40) };
    0
}

/// nn::account::Uid, returned in two registers.
#[repr(C)]
pub struct Uid(u64, u64);

pub extern "C" fn chatting_user() -> Uid {
    Uid(0, 0)
}

pub extern "C" fn virtual_camera_window() -> u64 {
    static SAID: Once = Once::new();
    SAID.call_once(|| {
        log(format_args!(
            "chat: GetVirtualCameraNativeWindowHandle: no window (0)"
        ))
    });
    0
}

struct Cameras(PnChatCameraStore);
// SAFETY: the pictures are the game's memory, which any thread may be told of.
unsafe impl Send for Cameras {}
static CAMERAS: LazyLock<Mutex<Cameras>> =
    LazyLock::new(|| Mutex::new(Cameras(PnChatCameraStore::default())));

pub extern "C" fn camera_size(w: c_int, h: c_int, n: c_int) -> u64 {
    let need = pn_hz_chat_camera_layout(w, h, n).total;
    if need == 0 {
        log(format_args!(
            "[RED] GameChat camera video {w}x{h} x{n}: outside the SDK's range (32..1920 x 32..1080, 1..4 pictures)"
        ));
    }
    need
}

pub unsafe extern "C" fn camera_init(
    camera: *const c_void,
    w: c_int,
    h: c_int,
    n: c_int,
    memory: *mut u8,
    size: u64,
) -> u32 {
    let need = camera_size(w, h, n);
    if need == 0 || memory.is_null() || size < need {
        log(format_args!(
            "[RED] GameChat camera video storage {w}x{h} x{n}: buffer {memory:p} of {} bytes, {} needed",
            Hex(size),
            Hex(need)
        ));
        return FAIL;
    }
    // SAFETY: the game's buffer of `size` bytes. Black pictures.
    unsafe { memory.write_bytes(0, need as usize) };
    if !pn_hz_chat_camera_register(
        &mut lock(&CAMERAS).0,
        camera,
        memory,
        w as u32,
        h as u32,
        n as u32,
    ) {
        log(format_args!(
            "[RED] GameChat: more than {PN_CHAT_CAMERA_SLOTS} camera video storages"
        ));
        return FAIL;
    }
    0
}

pub extern "C" fn camera_release(camera: *const c_void) {
    pn_hz_chat_camera_release(&mut lock(&CAMERAS).0, camera);
}

pub extern "C" fn camera_picture(camera: *const c_void, i: c_int) -> u32 {
    let handle = pn_hz_chat_camera_handle(&lock(&CAMERAS).0, camera, i);
    if handle == 0 {
        log(format_args!(
            "[RED] GameChat camera image handle {i} of a storage the host does not hold ({camera:p})"
        ));
    }
    handle
}

/// (out: sync handle, storage, picture, a handle to wait for first[, the remote's account]): the picture never comes.
pub unsafe extern "C" fn camera_next(sync: *mut [u32; 4]) -> u32 {
    // SAFETY: the game's nn::gs::NativeSyncHandle.
    unsafe { *sync = [NEVER, 0, 0, 0] };
    0
}

/// A camera handle's picture for `rt-nvn` `host/native_images.rs`: 1 and its memory, size and layout; 0 for a handle that is no camera picture.
///
/// # Safety
/// The outputs are writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_chat_camera_image(
    handle: u32,
    memory: *mut *mut u8,
    size: *mut u64,
    w: *mut u32,
    h: *mut u32,
    stride: *mut u32,
) -> c_int {
    if handle & 0xffff_0000 != PN_CHAT_CAMERA_TAG {
        return 0;
    }
    let image = pn_hz_chat_camera_image(&lock(&CAMERAS).0, handle);
    if image.mem.is_null() {
        return 0;
    }
    // SAFETY: the contract.
    unsafe {
        *memory = image.mem;
        *size = image.size.into();
        *w = image.w;
        *h = image.h;
        *stride = image.stride;
    }
    1
}

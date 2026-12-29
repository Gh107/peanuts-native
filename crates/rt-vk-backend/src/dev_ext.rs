// SPDX-License-Identifier: GPL-3.0-only
//! Device extensions that `vka_dev.c` asks for here: `VK_EXT_primitive_topology_list_restart`, whose feature says whether the driver
//! restarts triangle lists, and `VK_QCOM_queue_perf_hint`, for the GPU clock floor. Each is added to the extensions the device is made
//! with, its feature is linked into the chain `vka_dev.c` queries the device with and makes it from, and the driver's answer is read here.

use std::ffi::{CStr, c_char, c_void};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering::Relaxed};

/// `sizeof(VkExtensionProperties)`: the name (256 chars), then specVersion.
const PROPERTIES: usize = 260;

/// A Vulkan feature structure of one or two `VkBool32`. The driver writes them, before the first draw.
#[repr(C)]
struct Features {
    s_type: i32,
    next: AtomicPtr<c_void>,
    first: AtomicU32,
    second: AtomicU32,
}

/// An extension and its feature; the feature lives as long as the chain it is in.
struct Extension {
    name: &'static CStr,
    features: Features,
}

impl Extension {
    const fn new(name: &'static CStr, s_type: i32) -> Self {
        Self {
            name,
            features: Features {
                s_type,
                next: AtomicPtr::new(null_mut()),
                first: AtomicU32::new(0),
                second: AtomicU32::new(0),
            },
        }
    }

    /// Whether the driver has the extension's first feature.
    fn on(&self) -> bool {
        self.features.first.load(Relaxed) != 0
    }
}

/// `VkPhysicalDevicePrimitiveTopologyListRestartFeaturesEXT`: `primitiveTopologyListRestart`, then the one for patch lists.
static LIST_RESTART: Extension =
    Extension::new(c"VK_EXT_primitive_topology_list_restart", 1_000_356_000);

/// `VkPhysicalDeviceQueuePerfHintFeaturesQCOM`: `queuePerfHint`. The NDK's headers do not have it yet.
static PERF_HINT: Extension = Extension::new(c"VK_QCOM_queue_perf_hint", 1_000_302_001);

static EXT_MEM_HOST_ON: AtomicBool = AtomicBool::new(false);

const EXT_MEM_HOST_BYTES: &[u8] = b"VK_EXT_external_memory_host\0";

fn ext_mem_host_name() -> &'static CStr {
    // SAFETY: NUL-terminated ASCII literal with no interior NULs.
    unsafe { CStr::from_bytes_with_nul_unchecked(EXT_MEM_HOST_BYTES) }
}

/// Asks for the extensions above that are among the `n` in `props` (`VkExtensionProperties`): adds their names to the `count` the
/// device is made with, and their features in front of the chain `next`. The chain's new head.
///
/// # Safety
/// `props` holds `n` `VkExtensionProperties`; `names` has room for three more names after the `count` in it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_dev_extensions(
    props: *const c_void,
    n: u32,
    names: *mut *const c_char,
    count: *mut u32,
    next: *mut c_void,
) -> *mut c_void {
    let mut chain = next;
    for ext in [&LIST_RESTART, &PERF_HINT] {
        // SAFETY: as documented; Vulkan ends each name with a zero.
        let has = (0..n as usize)
            .any(|i| unsafe { CStr::from_ptr(props.byte_add(i * PROPERTIES).cast()) } == ext.name);
        if has {
            // SAFETY: as documented.
            unsafe {
                names.add(*count as usize).write(ext.name.as_ptr());
                *count += 1;
            }
            ext.features.next.store(chain, Relaxed);
            chain = (&raw const ext.features).cast_mut().cast();
        }
    }
    let ext_mem_host = ext_mem_host_name();
    let has_emh = (0..n as usize).any(|i| {
        // SAFETY: as documented; Vulkan ends each name with a zero.
        let p = unsafe { props.byte_add(i * PROPERTIES).cast() };
        let cur = unsafe { CStr::from_ptr(p) };
        cur == ext_mem_host
    });
    let want_emh = crate::memory::pn_vkb_gident_want_ext(has_emh);
    EXT_MEM_HOST_ON.store(want_emh, Relaxed);
    if want_emh {
        // SAFETY: as documented.
        unsafe {
            names.add(*count as usize).write(ext_mem_host.as_ptr());
            *count += 1;
        }
    }
    chain
}

/// Whether `VK_EXT_external_memory_host` was enabled at device creation for `DM_VK_GIDENT`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_ext_mem_host_on() -> bool {
    EXT_MEM_HOST_ON.load(Relaxed)
}

/// Whether the device restarts triangle lists (`primitiveTopologyListRestart`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_list_restart_on() -> bool {
    LIST_RESTART.on()
}

/// Whether the device's queues take a performance hint (`queuePerfHint`).
#[unsafe(no_mangle)]
pub extern "C" fn pn_vkb_perf_hint_on() -> bool {
    PERF_HINT.on()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_feature_is_linked_only_with_its_extension() {
        let mut props = [[0u8; PROPERTIES]; 3];
        props[0][..19].copy_from_slice(b"VK_KHR_push_descrip");
        let mut names = [std::ptr::null(); 3];
        let mut below = 0u64;
        let next: *mut c_void = (&raw mut below).cast();
        let mut ask = |props: &[[u8; PROPERTIES]; 3]| {
            let mut count = 1;
            // SAFETY: three properties, and room for a second and a third name.
            let chain = unsafe {
                pn_vkb_dev_extensions(
                    props.as_ptr().cast(),
                    3,
                    names.as_mut_ptr(),
                    &mut count,
                    next,
                )
            };
            (chain, count, names[1], names[2])
        };
        assert_eq!(ask(&props), (next, 1, std::ptr::null(), std::ptr::null()));
        assert!(!pn_vkb_list_restart_on() && !pn_vkb_perf_hint_on());

        let (restart, hint) = (LIST_RESTART.name, PERF_HINT.name);
        props[1][..restart.count_bytes()].copy_from_slice(restart.to_bytes());
        let (head, count, name, _) = ask(&props);
        assert_eq!((count, name), (2, restart.as_ptr()));
        assert_eq!(LIST_RESTART.features.next.load(Relaxed), next);
        // the driver's answer, where Vulkan has the feature's bit: after sType and pNext
        // SAFETY: inside the static, in an atomic.
        unsafe { AtomicU32::from_ptr(head.byte_add(16).cast()) }.store(1, Relaxed);
        assert!(pn_vkb_list_restart_on() && !pn_vkb_perf_hint_on());

        props[2][..hint.count_bytes()].copy_from_slice(hint.to_bytes());
        let (both, count, _, name) = ask(&props);
        assert_eq!((count, name), (3, hint.as_ptr()));
        assert_eq!(PERF_HINT.features.next.load(Relaxed), head);
        // SAFETY: as above.
        unsafe { AtomicU32::from_ptr(both.byte_add(16).cast()) }.store(1, Relaxed);
        assert!(pn_vkb_perf_hint_on());
    }
}

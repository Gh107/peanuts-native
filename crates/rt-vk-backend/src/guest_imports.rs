// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Direct Vulkan imports and procedure lookup for the guest WSI wrappers in vka_guest.c.

use std::ffi::{CStr, c_char, c_void};

// Only these direct, platform-independent loader exports are exposed. Never resolve arbitrary
// guest strings with dlsym: a handle also searches dependencies. Loader trampolines dispatch on
// VkInstance/VkDevice/VkQueue etc.; no process-global guest instance or device is assumed.
#[rustfmt::skip]
const DIRECT: &[&[u8]] = &[
    b"vkAllocateCommandBuffers", b"vkAllocateDescriptorSets", b"vkAllocateMemory", b"vkBeginCommandBuffer",
    b"vkBindBufferMemory", b"vkBindImageMemory", b"vkCmdBeginRenderPass", b"vkCmdBindDescriptorSets", b"vkCmdBindIndexBuffer",
    b"vkCmdBindPipeline", b"vkCmdBindVertexBuffers", b"vkCmdClearAttachments", b"vkCmdCopyBufferToImage", b"vkCmdCopyImage",
    b"vkCmdCopyImageToBuffer", b"vkCmdDraw", b"vkCmdDrawIndexed", b"vkCmdEndRenderPass", b"vkCmdPipelineBarrier", b"vkCmdResetQueryPool",
    b"vkCmdResolveImage", b"vkCmdSetBlendConstants", b"vkCmdSetScissor", b"vkCmdSetStencilReference", b"vkCmdSetViewport", b"vkCmdWriteTimestamp",
    b"vkCreateBuffer", b"vkCreateCommandPool", b"vkCreateDescriptorPool", b"vkCreateDescriptorSetLayout", b"vkCreateFence",
    b"vkCreateFramebuffer", b"vkCreateImage", b"vkCreateImageView", b"vkCreatePipelineLayout", b"vkCreateQueryPool",
    b"vkCreateRenderPass", b"vkCreateSampler", b"vkCreateSemaphore", b"vkDestroyBuffer",
    b"vkDestroyCommandPool", b"vkDestroyDescriptorPool", b"vkDestroyDescriptorSetLayout", b"vkDestroyDevice", b"vkDestroyFence", b"vkDestroyFramebuffer",
    b"vkDestroyImage", b"vkDestroyImageView", b"vkDestroyInstance", b"vkDestroyPipeline", b"vkDestroyPipelineLayout", b"vkDestroyQueryPool",
    b"vkDestroyRenderPass", b"vkDestroySampler", b"vkDestroySemaphore", b"vkDestroyShaderModule",
    b"vkEndCommandBuffer", b"vkEnumerateDeviceExtensionProperties", b"vkFlushMappedMemoryRanges",
    b"vkFreeCommandBuffers", b"vkFreeDescriptorSets", b"vkFreeMemory", b"vkGetBufferMemoryRequirements", b"vkGetDeviceQueue", b"vkGetImageMemoryRequirements",
    b"vkGetPhysicalDeviceFeatures", b"vkGetPhysicalDeviceMemoryProperties", b"vkGetPhysicalDeviceProperties", b"vkGetPhysicalDeviceQueueFamilyProperties",
    b"vkGetQueryPoolResults", b"vkGetSwapchainImagesKHR", b"vkMapMemory",
    b"vkResetFences", b"vkUnmapMemory", b"vkUpdateDescriptorSets",
    // Hades: the rest of the Vulkan 1.0 / 1.1 core the Android loader exports (Hades imports 100 vk* names, ~72 called in a minute).
    // vkQueueBindSparse and the sparse queries stay out: no Switch game is known to use them.
    b"vkCreateBufferView", b"vkDestroyBufferView", b"vkEnumerateDeviceLayerProperties", b"vkEnumerateInstanceLayerProperties", b"vkEnumerateInstanceVersion",
    b"vkGetFenceStatus", b"vkResetCommandPool", b"vkResetCommandBuffer", b"vkResetDescriptorPool", b"vkResetEvent", b"vkSetEvent", b"vkGetEventStatus",
    b"vkCreateEvent", b"vkDestroyEvent", b"vkGetPhysicalDeviceFormatProperties", b"vkGetPhysicalDeviceImageFormatProperties",
    b"vkGetPhysicalDeviceFeatures2", b"vkGetPhysicalDeviceProperties2", b"vkGetPhysicalDeviceFormatProperties2", b"vkGetPhysicalDeviceImageFormatProperties2",
    b"vkGetPhysicalDeviceQueueFamilyProperties2", b"vkGetPhysicalDeviceMemoryProperties2", b"vkGetPhysicalDeviceExternalBufferProperties",
    b"vkGetPhysicalDeviceExternalFenceProperties", b"vkGetPhysicalDeviceExternalSemaphoreProperties", b"vkEnumeratePhysicalDeviceGroups",
    b"vkGetDeviceGroupPeerMemoryFeatures", b"vkCmdSetDeviceMask", b"vkCmdDispatchBase", b"vkGetDeviceQueue2", b"vkTrimCommandPool",
    b"vkBindBufferMemory2", b"vkBindImageMemory2", b"vkGetBufferMemoryRequirements2", b"vkGetImageMemoryRequirements2",
    b"vkCreateDescriptorUpdateTemplate", b"vkDestroyDescriptorUpdateTemplate", b"vkUpdateDescriptorSetWithTemplate", b"vkGetDescriptorSetLayoutSupport",
    b"vkCreateSamplerYcbcrConversion", b"vkDestroySamplerYcbcrConversion",
    b"vkDestroyPipelineCache", b"vkGetPipelineCacheData", b"vkMergePipelineCaches", b"vkInvalidateMappedMemoryRanges",
    b"vkGetImageSubresourceLayout", b"vkGetDeviceMemoryCommitment", b"vkGetRenderAreaGranularity",
    b"vkCmdBeginQuery", b"vkCmdEndQuery", b"vkCmdCopyQueryPoolResults", b"vkCmdCopyBuffer", b"vkCmdBlitImage",
    b"vkCmdUpdateBuffer", b"vkCmdFillBuffer", b"vkCmdClearColorImage", b"vkCmdClearDepthStencilImage", b"vkCmdPushConstants",
    b"vkCmdSetLineWidth", b"vkCmdSetDepthBias", b"vkCmdSetDepthBounds", b"vkCmdSetStencilCompareMask", b"vkCmdSetStencilWriteMask",
    b"vkCmdDrawIndirect", b"vkCmdDrawIndexedIndirect", b"vkCmdDispatch", b"vkCmdDispatchIndirect",
    b"vkCmdSetEvent", b"vkCmdResetEvent", b"vkCmdWaitEvents", b"vkCmdNextSubpass", b"vkCmdExecuteCommands",
];

/// Whether the loader may resolve this direct import.
///
/// # Safety
/// The name must be a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_guest_direct(name: *const c_char) -> bool {
    // SAFETY: the caller supplies a valid C string.
    DIRECT.contains(&unsafe { CStr::from_ptr(name) }.to_bytes())
}

#[repr(C)]
pub struct PnVkbGuestProc {
    pub address: *mut c_void,
    pub source: *const c_char,
}

fn lookup(
    name: &CStr,
    wrapped: impl Fn(&CStr) -> *mut c_void,
    driver: impl Fn(&CStr) -> *mut c_void,
) -> PnVkbGuestProc {
    let found = |address, source: &'static CStr| PnVkbGuestProc {
        address,
        source: source.as_ptr(),
    };
    let wrapper = wrapped(name);
    if !wrapper.is_null() {
        return found(wrapper, c"wrapped");
    }
    let address = driver(name);
    let bytes = name.to_bytes();
    if bytes.len() > 3 && bytes.len() < 128 && bytes.ends_with(b"KHR") {
        // A promoted alias must use the same wrapper as the core entry, even if the
        // driver also exports the alias. Keep the temporary name on the caller's stack.
        let mut buf = [0u8; 128];
        let n = bytes.len() - 3;
        buf[..n].copy_from_slice(&bytes[..n]);
        let core = CStr::from_bytes_until_nul(&buf).expect("zero-filled suffix");
        let promoted = wrapped(core);
        if !promoted.is_null() {
            return found(
                promoted,
                if address.is_null() {
                    c"wrapped core"
                } else {
                    c"wrapped core (alias)"
                },
            );
        }
        if address.is_null() {
            return found(driver(core), c"driver core");
        }
    }
    found(address, c"driver")
}

/// Resolve an instance or device procedure in the context of this call.
///
/// # Safety
/// The name must be a NUL-terminated string. The callbacks must accept temporary C
/// strings without retaining them, and the driver must accept the supplied handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_guest_proc(
    name: *const c_char,
    handle: *mut c_void,
    wrapped: unsafe extern "C" fn(*const c_char) -> *mut c_void,
    driver: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
) -> PnVkbGuestProc {
    // SAFETY: each name lives through the callback and the handle is passed through unchanged.
    unsafe {
        lookup(
            CStr::from_ptr(name),
            |n| wrapped(n.as_ptr()),
            |n| driver(handle, n.as_ptr()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn direct_imports() {
        for name in [c"vkCmdDraw", c"vkGetEventStatus", c"vkCmdExecuteCommands"] {
            // SAFETY: string literals are NUL-terminated.
            assert!(unsafe { pn_vkb_guest_direct(name.as_ptr()) });
        }
        for name in [
            c"vkQueueBindSparse",
            c"vkQueuePresentKHR",
            c"vkCmdDrawKHR",
            c"vkCmdDra",
            c"",
        ] {
            // SAFETY: string literals are NUL-terminated.
            assert!(!unsafe { pn_vkb_guest_direct(name.as_ptr()) });
        }
    }

    #[test]
    fn procedure_precedence() {
        let mut tokens = [0u8; 2];
        let host = (&raw mut tokens[0]).cast();
        let driver = (&raw mut tokens[1]).cast();
        let core = |n: &CStr| if n == c"vkExample" { host } else { null_mut() };
        let alias = c"vkExampleKHR";
        assert_eq!(lookup(c"vkExample", core, |_| unreachable!()).address, host);
        assert_eq!(lookup(alias, core, |_| driver).address, host);
        assert_eq!(lookup(alias, core, |_| null_mut()).address, host);
        let no_wrapper = |_: &CStr| null_mut();
        assert_eq!(
            lookup(alias, no_wrapper, |n| if n == alias {
                driver
            } else {
                unreachable!()
            })
            .address,
            driver
        );
        assert_eq!(
            lookup(alias, no_wrapper, |n| if n == alias {
                null_mut()
            } else {
                driver
            })
            .address,
            driver
        );
        assert!(lookup(c"KHR", no_wrapper, |_| null_mut()).address.is_null());
    }
}

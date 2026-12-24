// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the driver says of a lost device (`VK_EXT_device_fault`): its description, the faulting GPU addresses with their
//! kind, and the vendor's codes.

use rt_pso::compile_guard::say;
use std::ffi::{CStr, c_char, c_void};

const COUNTS: i32 = 1_000_341_001;
const INFO: i32 = 1_000_341_002;
const INCOMPLETE: i32 = 5;
/// Addresses and codes asked for at most.
const MOST: usize = 32;
const KINDS: [&str; 7] = [
    "none",
    "read of an invalid address",
    "write to an invalid address",
    "execution at an invalid address",
    "instruction pointer unknown",
    "instruction pointer invalid",
    "instruction pointer of the fault",
];

/// `VkDeviceFaultCountsEXT`.
#[repr(C)]
#[derive(Debug)]
struct Counts {
    stype: i32,
    next: *mut c_void,
    addresses: u32,
    vendors: u32,
    binary: u64,
}

/// `VkDeviceFaultAddressInfoEXT`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct Address {
    kind: i32,
    address: u64,
    precision: u64,
}

/// `VkDeviceFaultVendorInfoEXT`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct Vendor {
    text: [c_char; 256],
    code: u64,
    data: u64,
}

/// `VkDeviceFaultInfoEXT`.
#[repr(C)]
#[derive(Debug)]
struct Info {
    stype: i32,
    next: *mut c_void,
    text: [c_char; 256],
    addresses: *mut Address,
    vendors: *mut Vendor,
    binary: *mut c_void,
}

type Get = unsafe extern "C" fn(*mut c_void, *mut Counts, *mut Info) -> i32;

fn text(t: &[c_char; 256]) -> String {
    let bytes = t.iter().take_while(|c| **c != 0).map(|c| *c as u8);
    String::from_utf8_lossy(&bytes.collect::<Vec<u8>>()).into_owned()
}

/// The report's lines, or the call's error.
fn lines(device: *mut c_void, get: Get) -> Result<Vec<String>, String> {
    let mut n = Counts {
        stype: COUNTS,
        next: std::ptr::null_mut(),
        addresses: 0,
        vendors: 0,
        binary: 0,
    };
    // SAFETY: the driver's function with the structs it takes; without the third it only counts.
    let r = unsafe { get(device, &mut n, std::ptr::null_mut()) };
    if r != 0 && r != INCOMPLETE {
        return Err(format!("vkGetDeviceFaultInfoEXT (counts) {r}"));
    }
    n.addresses = n.addresses.min(MOST as u32);
    n.vendors = n.vendors.min(MOST as u32);
    n.binary = 0; // (the vendor's dump: not read)
    let mut addresses = [Address::default(); MOST];
    let mut vendors = [Vendor {
        text: [0; 256],
        code: 0,
        data: 0,
    }; MOST];
    let mut info = Info {
        stype: INFO,
        next: std::ptr::null_mut(),
        text: [0; 256],
        addresses: match n.addresses {
            0 => std::ptr::null_mut(),
            _ => addresses.as_mut_ptr(),
        },
        vendors: match n.vendors {
            0 => std::ptr::null_mut(),
            _ => vendors.as_mut_ptr(),
        },
        binary: std::ptr::null_mut(),
    };
    // SAFETY: as above; the arrays have room for what the counts say.
    let r = unsafe { get(device, &mut n, &mut info) };
    if r != 0 && r != INCOMPLETE {
        return Err(format!("vkGetDeviceFaultInfoEXT {r}"));
    }
    let mut out = vec![format!(
        "the driver's fault report: \"{}\" ({} addresses, {} vendor codes)",
        text(&info.text),
        n.addresses,
        n.vendors
    )];
    for a in addresses.iter().take(n.addresses as usize) {
        let kind = usize::try_from(a.kind).ok().and_then(|k| KINDS.get(k));
        out.push(format!(
            "fault address {:#x} (within {:#x}): {}",
            a.address,
            a.precision,
            kind.unwrap_or(&"?")
        ));
    }
    for v in vendors.iter().take(n.vendors as usize) {
        out.push(format!(
            "vendor fault \"{}\": code {:#x}, data {:#x}",
            text(&v.text),
            v.code,
            v.data
        ));
    }
    Ok(out)
}

/// Logs the fault report of a lost device. `get`: `vkGetDeviceFaultInfoEXT`; null: why there is none is `off`.
///
/// # Safety
/// `device` is the device `get` belongs to, `get` null or the driver's function, `off` NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_vkb_fault_report(
    device: *mut c_void,
    get: *const c_void,
    off: *const c_char,
) {
    if get.is_null() {
        // SAFETY: as documented.
        let off = unsafe { CStr::from_ptr(off) }.to_string_lossy();
        return say(&format!(
            "[vk] GPU hang: the driver reports no fault details (VK_EXT_device_fault {off})"
        ));
    }
    // SAFETY: a function of this type, as documented.
    let get = unsafe { std::mem::transmute::<*const c_void, Get>(get) };
    match lines(device, get) {
        Ok(all) => all
            .iter()
            .for_each(|l| say(&format!("[RED] vk: GPU hang: {l}"))),
        Err(e) => say(&format!("[RED] vk: GPU hang: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One address and, of 40 codes, those there is room for; -13 for the device 1.
    unsafe extern "C" fn driver(device: *mut c_void, n: *mut Counts, info: *mut Info) -> i32 {
        if device as usize == 1 {
            return -13;
        }
        // SAFETY: what `lines` hands over.
        unsafe {
            let n = &mut *n;
            assert_eq!(n.stype, COUNTS);
            let Some(info) = info.as_mut() else {
                (n.addresses, n.vendors, n.binary) = (1, 40, 9000);
                return 0;
            };
            assert_eq!((n.addresses, n.vendors, n.binary), (1, MOST as u32, 0));
            info.text[..2].copy_from_slice(&[b'M' as c_char, b'T' as c_char]);
            *info.addresses = Address {
                kind: 1,
                address: 0x40,
                precision: 0x1000,
            };
            (*info.vendors).code = 7;
            n.vendors = 1;
            INCOMPLETE
        }
    }

    #[test]
    fn the_report_is_said_line_by_line() {
        assert_eq!(
            lines(std::ptr::null_mut(), driver).unwrap(),
            [
                "the driver's fault report: \"MT\" (1 addresses, 1 vendor codes)",
                "fault address 0x40 (within 0x1000): read of an invalid address",
                "vendor fault \"\": code 0x7, data 0x0",
            ]
        );
        assert_eq!(
            lines(std::ptr::without_provenance_mut(1), driver).unwrap_err(),
            "vkGetDeviceFaultInfoEXT (counts) -13"
        );
    }
}

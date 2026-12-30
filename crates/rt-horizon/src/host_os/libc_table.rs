// SPDX-License-Identifier: GPL-3.0-only
//! The C library functions an import binds to when no module of the game defines them (`HLE` of `hle.h`): the ones whose
//! calling convention is AAPCS64's and which know no struct with a layout of its own go straight to the phone's.

use super::HleEntry;
use std::ffi::c_void;

macro_rules! passthrough {
    ([$($known:ident)*] $($name:ident)*) => {
        /// Only their addresses are taken, so none has its arguments here.
        mod phone {
            pub use libc::{$($known),*};
            unsafe extern "C" {
                $(pub fn $name();)*
            }
        }

        /// The host links with `-u pn_hle_libc`, as for the tables of hooks (`takeovers!`).
        #[unsafe(no_mangle)]
        #[cfg_attr(target_vendor = "apple", unsafe(link_section = "__DATA,swhle"))]
        #[cfg_attr(not(target_vendor = "apple"), unsafe(link_section = "swhle"))]
        static pn_hle_libc: [HleEntry; [$(stringify!($known),)* $(stringify!($name)),*].len()] = [$(HleEntry {
            name: concat!(stringify!($known), "\0").as_ptr().cast(),
            function: phone::$known as *const c_void,
        },)* $(HleEntry {
            name: concat!(stringify!($name), "\0").as_ptr().cast(),
            function: phone::$name as *const c_void,
        }),*];
    };
}

passthrough! {
    [memcpy memset memmove memcmp strlen]
    memchr strnlen strcmp strncmp
    strcpy strncpy strcat strncat strchr strrchr strstr strspn strcspn
    strpbrk strcasecmp strncasecmp atoi atof strtol strtoul strtoll strtoull
    strtod strtof sqrtf cbrtf expf acosf cosf sinf atan2f fmodf cos
    sin powf atanf tanf asinf log10 pow logf ldexpf log10f log
    ldexp frexp atan2 modff exp2f exp2 log2f log2 lroundf
    mktime timegm gmtime_r localtime_r strftime
}

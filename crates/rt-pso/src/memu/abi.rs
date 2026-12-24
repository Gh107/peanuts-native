// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 davdxpx
//! The numbers of `engine/gfx/vk_android/vka_memu_abi.h` the modules made here use, by its names: the helper passes in GLSL
//! include that file, so it stays the one place they are written (the test below compares them).

macro_rules! numbers {
    ($($name:ident = $value:expr,)*) => {
        $(pub(super) const $name: u32 = $value;)*
        /// Every number here, by its name after `VKA_MEMU_`.
        #[cfg(test)]
        const ALL: &[(&str, u32)] = &[$((stringify!($name), $name)),*];
    };
}

numbers! {
    REC_WORDS = 32,
    R_FIRST = 12,
    R_FLAGS = 13,
    R_WT = 14,
    R_VSTRIDE = 15,
    R_PSTRIDE = 16,
    R_VW = 17,
    R_MAXV = 18,
    R_DRAWV = 19,
    R_NTASK = 21,
    R_PAYLOAD = 22,
    R_COUNTS = 23,
    R_TOTAL = 24,
    R_VBASE = 25,
    R_PBASE = 26,
    F_TASK = 1,
    F_INDEXED = 2,
    F_INTERLEAVED = 4,
    ARENA_BINDING = 382,
    REC_BINDING = 383,
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_numbers_are_the_headers() {
        let header = include_str!("../../../../engine/gfx/vk_android/vka_memu_abi.h");
        for (name, value) in super::ALL {
            let define = format!("#define VKA_MEMU_{name} ");
            let line = header.lines().find_map(|l| l.strip_prefix(&define));
            let word = line.and_then(|l| l.split_whitespace().next());
            assert_eq!(word, Some(value.to_string().as_str()), "{name}");
        }
    }
}

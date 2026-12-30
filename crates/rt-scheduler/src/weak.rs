// SPDX-License-Identifier: GPL-3.0-only
//! Names of the host's that a host test may bring itself.

/// A function another definition of the same name replaces. Hidden, so that a call goes straight to it: a linker's stub on the
/// way would lose `x16`.
#[cfg(target_vendor = "apple")]
macro_rules! weak {
    ($name:literal) => {
        concat!(
            ".globl _",
            $name,
            "\n.private_extern _",
            $name,
            "\n.weak_definition _",
            $name,
            "\n.p2align 2\n_",
            $name,
            ":"
        )
    };
}
#[cfg(not(target_vendor = "apple"))]
macro_rules! weak {
    ($name:literal) => {
        concat!(
            ".weak ",
            $name,
            "\n.hidden ",
            $name,
            "\n.p2align 2\n",
            $name,
            ":"
        )
    };
}

#[cfg(target_arch = "aarch64")]
macro_rules! jump {
    ($to:literal) => {
        concat!("b ", $to)
    };
}
#[cfg(target_arch = "x86_64")]
macro_rules! jump {
    ($to:literal) => {
        concat!("jmp ", $to)
    };
}

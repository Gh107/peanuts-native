// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What new BCn textures cost on this device: `tex_bench [frames] [new] [again] [distinct] [device]
//! [encode] [format] [side]`
//! (`src/diag/tex_bench.rs`; how to run it on a phone: `peanuts-docs/reference/rendering.md`, "Many new BCn textures in one
//! frame").

#[cfg(unix)]
fn main() {
    let mut b = rt_vk_backend::texture::tex_bench::TexBench::default();
    let to = [
        &mut b.frames,
        &mut b.new,
        &mut b.again,
        &mut b.distinct,
        &mut b.device,
        &mut b.encode,
        &mut b.format,
        &mut b.side,
    ];
    for (to, arg) in to.into_iter().zip(std::env::args().skip(1)) {
        *to = arg.parse().expect("a number");
    }
    rt_vk_backend::texture::tex_bench::run(&b);
}

#[cfg(not(unix))]
fn main() {}

/// What the crates call of the runtime's C on Android, in parts this never comes to.
#[cfg(target_os = "android")]
mod absent {
    #![allow(non_upper_case_globals)]
    macro_rules! absent {
        ($($name:ident)*) => {
            $(#[unsafe(no_mangle)]
            extern "C" fn $name() -> ! {
                panic!(concat!(stringify!($name), " is not here"))
            })*
        };
    }
    // Pointers a constructor of rt-scheduler fills.
    #[unsafe(no_mangle)]
    static mut dm_core_excl_release: usize = 0;
    #[unsafe(no_mangle)]
    static mut dm_fontll_enter: usize = 0;
    #[unsafe(no_mangle)]
    static mut dm_fontll_leave: usize = 0;
    absent! {
        dm_core_excl_set dm_module_base dm_thread_core_excl_wait
        dm_thread_describe dm_thread_id_self dm_thread_native_wait module_of module_sym
    }
}

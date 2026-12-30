// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The checks that draw through the replay and read every texel back: `diag/conf_draw.rs` says what each needs and judges it.

use super::super::super::conf_draw::*;
use super::super::replay::*;
use super::super::scene::{address, plain, program, texture};
use super::super::written;
use super::memory::Host;
use super::scene::*;
use super::*;
use crate::pipeline::shaders::PnVkbProgramShaders;
use rt_pso::{View, vka_shlib_check_abi};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

/// The checks' shader library, checked once; why it is refused.
fn library() -> Result<&'static View, String> {
    struct Checked(View);
    // SAFETY: read only once it is checked; its image stays.
    unsafe impl Send for Checked {}
    // SAFETY: as above.
    unsafe impl Sync for Checked {}
    static LIBRARY: OnceLock<Result<Checked, String>> = OnceLock::new();
    let check = || {
        let [chain, vulkan] = super::super::library_chains();
        let (mut view, mut size, mut right) = (View::default(), 0, 0);
        // SAFETY: strings, an image that stays, and room for the reason.
        let why = written(256, |to, n| unsafe {
            let image = pn_vkb_conf_library(chain.as_ptr(), vulkan.as_ptr(), &mut size);
            right = vka_shlib_check_abi(
                &mut view,
                image,
                size,
                chain.as_ptr(),
                vulkan.as_ptr(),
                null(),
                null(),
                to,
                n,
                c"".as_ptr(),
                None,
            );
        });
        if right != 0 {
            Ok(Checked(view))
        } else {
            Err(why)
        }
    };
    let library = LIBRARY.get_or_init(check).as_ref();
    library.map(|l| &l.0).map_err(String::clone)
}

fn check(out: &mut Outcome, which: u32) -> Status {
    let library = match library() {
        Ok(library) => library,
        Err(why) => {
            out.detail = why;
            return Status::Fail;
        }
    };
    let need = pn_vkb_conf_draws(which);
    let pool = Pool::new(need.bytes as usize, c"conformance draws");
    let mut made = pool.is_some();
    let mut programs = vec![];
    for keys in need.shaders.iter().take_while(|keys| keys[0] != 0) {
        // SAFETY: a checked library that stays.
        let shaders = keys.map(|key| unsafe { vka_shader_make(library, key) });
        made &= shaders.iter().all(|s| !s.is_null());
        let p = program(2);
        let mut table = PnVkbProgramShaders {
            shaders: [null_mut(); 8],
            bad: 0,
        };
        table.shaders[..2].copy_from_slice(&shaders);
        // SAFETY: the replay copies it.
        unsafe { vka_prog_put(p.serial, &table) };
        programs.push(p);
    }
    let mut images = vec![];
    if let Some(pool) = pool.as_ref().filter(|_| made) {
        for t in need.tex.iter().take_while(|t| t.format != 0) {
            let [w, h, depth] = t.size;
            let mut d = plain(t.format, t.flags, w as u32, h as u32);
            (d.target, d.depth, d.levels) = (t.target, depth as u32, t.levels as _);
            images.push(Image::new(texture(d, pool.at(t.at as usize))));
        }
    }
    let (mut textures, mut addresses) = ([0; 3], [0; 2]);
    textures
        .iter_mut()
        .zip(&images)
        .for_each(|(to, t)| *to = t.address());
    addresses
        .iter_mut()
        .zip(&programs)
        .for_each(|(to, p)| *to = address(&**p));
    let host = Host::new();
    let base = pool.as_ref().map_or(null_mut(), |pool| pool.base);
    let (mut bad, mut status) = (0, 0);
    vka_draw_force(1);
    // SAFETY: the replay's functions, what the check asked for, and room for the text.
    out.detail = written(256, |to, n| unsafe {
        let (textures, programs) = (textures.as_ptr(), addresses.as_ptr());
        status = pn_vkb_conf_draw(
            which, made, &mut bad, &host.0, textures, programs, base, to, n,
        );
    });
    vka_draw_force(0);
    out.number("bad_count", bad);
    drop(host);
    for mut p in programs {
        // SAFETY: its own, which no submission uses any more.
        unsafe { gpb_prog_release(&mut *p) };
    }
    match status {
        0 => Status::Pass,
        1 => Status::Fail,
        _ => Status::Skip,
    }
}

pub(super) fn layers(_: &mut Suite, out: &mut Outcome) -> Status {
    check(out, PN_CONF_DRAW_LAYERS)
}
pub(super) fn lone_target(_: &mut Suite, out: &mut Outcome) -> Status {
    check(out, PN_CONF_DRAW_LONE)
}
pub(super) fn equal_depth(_: &mut Suite, out: &mut Outcome) -> Status {
    check(out, PN_CONF_DRAW_EQUAL)
}
pub(super) fn kept_bc5(_: &mut Suite, out: &mut Outcome) -> Status {
    check(out, PN_CONF_DRAW_KEEP)
}
pub(super) fn bake_once(_: &mut Suite, out: &mut Outcome) -> Status {
    let status = check(out, PN_CONF_DRAW_BAKE);
    let missed = pn_vkb_conf_cold_miss();
    if missed >= 0 {
        out.number("cold_miss", missed);
    }
    status
}

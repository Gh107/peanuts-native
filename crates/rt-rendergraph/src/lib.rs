// Peanuts Native - Render Graph & Barrier Narrowing Runtime Crate
// SPDX-License-Identifier: GPL-3.0-only

pub mod ffi;
pub mod graph;
pub mod vk_bits;

pub use ffi::{
    PnRgPassBeginDesc, PnRgPassEndDesc, pn_rg_check_mid_pass_draw, pn_rg_create, pn_rg_destroy,
    pn_rg_flush_all, pn_rg_flush_stages, pn_rg_has_pending, pn_rg_on_full_barrier,
    pn_rg_on_pass_end, pn_rg_prepare_image_ops, pn_rg_prepare_pass_begin, pn_rg_record_image_write,
    pn_rg_reset_cb, pn_rg_stats,
};
pub use graph::{PnRenderGraph, PnRgBarrier, PnRgImageUse, PnRgResKey, PnRgResKind, PnRgStats};
pub use vk_bits::*;

// Peanuts Native - Render Graph & Barrier Narrowing Runtime Crate
// SPDX-License-Identifier: GPL-3.0-only

//! Thin `extern "C"` FFI surface for `crates/rt-rendergraph`.

use core::slice;

use crate::graph::{PnRenderGraph, PnRgBarrier, PnRgImageUse, PnRgResKey, PnRgStats};

#[repr(C)]
pub struct PnRgPassEndDesc {
    pub color_writes: *const PnRgResKey,
    pub color_write_count: u32,
    pub depth_key: PnRgResKey,
    pub has_depth: bool,
    pub depth_wrote: bool,
    pub pass_reads: *const PnRgImageUse,
    pub pass_read_count: u32,
    pub pass_pool_read_stages: u32,
    pub has_shader_writes: bool,
    pub has_kept_barrier: bool,
    pub need_transfer_after: bool,
}

#[repr(C)]
pub struct PnRgPassBeginDesc {
    pub target_hash: u64,
    pub attachments: *const PnRgImageUse,
    pub attachment_count: u32,
    pub first_draw_uses: *const PnRgImageUse,
    pub first_draw_use_count: u32,
    pub first_draw_pool_stages: u32,
    pub first_draw_writes: bool,
}

#[unsafe(no_mangle)]
pub extern "C" fn pn_rg_create() -> *mut PnRenderGraph {
    Box::into_raw(Box::new(PnRenderGraph::new()))
}

/// # Safety
/// `rg` must be null or a pointer returned by `pn_rg_create` that has not yet been freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_destroy(rg: *mut PnRenderGraph) {
    if !rg.is_null() {
        unsafe { drop(Box::from_raw(rg)) };
    }
}

/// # Safety
/// `rg` must be null or a valid mutable pointer to `PnRenderGraph`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_reset_cb(rg: *mut PnRenderGraph) {
    if let Some(g) = unsafe { rg.as_mut() } {
        g.reset_cb();
    }
}

/// # Safety
/// `rg` must be null or a valid mutable pointer to `PnRenderGraph`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_on_full_barrier(rg: *mut PnRenderGraph) {
    if let Some(g) = unsafe { rg.as_mut() } {
        g.on_full_barrier();
    }
}

/// # Safety
/// `rg` must be null or a valid pointer to `PnRenderGraph`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_has_pending(rg: *const PnRenderGraph) -> bool {
    unsafe { rg.as_ref() }.is_some_and(PnRenderGraph::has_pending)
}

/// # Safety
/// `rg`, `desc`, and `out_bar` must be valid pointers when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_on_pass_end(
    rg: *mut PnRenderGraph,
    desc: *const PnRgPassEndDesc,
    out_bar: *mut PnRgBarrier,
) {
    let Some(out) = (unsafe { out_bar.as_mut() }) else {
        return;
    };
    *out = PnRgBarrier::none();
    let (Some(g), Some(d)) = (unsafe { rg.as_mut() }, unsafe { desc.as_ref() }) else {
        return;
    };
    let color_writes = if d.color_writes.is_null() || d.color_write_count == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(d.color_writes, d.color_write_count as usize) }
    };
    let pass_reads = if d.pass_reads.is_null() || d.pass_read_count == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(d.pass_reads, d.pass_read_count as usize) }
    };
    let depth_key = if d.has_depth { Some(d.depth_key) } else { None };
    *out = g.on_pass_end(
        color_writes,
        depth_key,
        d.depth_wrote,
        pass_reads,
        d.pass_pool_read_stages,
        d.has_shader_writes,
        d.has_kept_barrier,
        d.need_transfer_after,
    );
}

/// # Safety
/// `rg`, `desc`, and `out_bar` must be valid pointers when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_prepare_pass_begin(
    rg: *mut PnRenderGraph,
    desc: *const PnRgPassBeginDesc,
    out_bar: *mut PnRgBarrier,
) {
    let Some(out) = (unsafe { out_bar.as_mut() }) else {
        return;
    };
    *out = PnRgBarrier::none();
    let (Some(g), Some(d)) = (unsafe { rg.as_mut() }, unsafe { desc.as_ref() }) else {
        return;
    };
    let attachments = if d.attachments.is_null() || d.attachment_count == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(d.attachments, d.attachment_count as usize) }
    };
    let first_draw_uses = if d.first_draw_uses.is_null() || d.first_draw_use_count == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(d.first_draw_uses, d.first_draw_use_count as usize) }
    };
    *out = g.prepare_pass_begin(
        d.target_hash,
        attachments,
        first_draw_uses,
        d.first_draw_pool_stages,
        d.first_draw_writes,
    );
}

/// # Safety
/// `rg`, `uses`, and `pass_attachments` must be valid pointers when their counts are non-zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_check_mid_pass_draw(
    rg: *mut PnRenderGraph,
    pass_target_hash: u64,
    uses: *const PnRgImageUse,
    use_count: u32,
    pool_stages: u32,
    pass_attachments: *const PnRgResKey,
    pass_attachment_count: u32,
    draw_writes: bool,
) -> bool {
    let Some(g) = (unsafe { rg.as_mut() }) else {
        return false;
    };
    let uses_slice = if uses.is_null() || use_count == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(uses, use_count as usize) }
    };
    let att_slice = if pass_attachments.is_null() || pass_attachment_count == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(pass_attachments, pass_attachment_count as usize) }
    };
    g.check_mid_pass_draw(
        pass_target_hash,
        uses_slice,
        pool_stages,
        att_slice,
        draw_writes,
    )
}

/// # Safety
/// `rg`, `ops`, and `out_bar` must be valid pointers when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_prepare_image_ops(
    rg: *mut PnRenderGraph,
    ops: *const PnRgImageUse,
    op_count: u32,
    out_bar: *mut PnRgBarrier,
) {
    let Some(out) = (unsafe { out_bar.as_mut() }) else {
        return;
    };
    *out = PnRgBarrier::none();
    let Some(g) = (unsafe { rg.as_mut() }) else {
        return;
    };
    let ops_slice = if ops.is_null() || op_count == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(ops, op_count as usize) }
    };
    *out = g.prepare_image_ops(ops_slice);
}

/// # Safety
/// `rg` must be null or a valid mutable pointer to `PnRenderGraph`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_record_image_write(
    rg: *mut PnRenderGraph,
    key: PnRgResKey,
    stage: u32,
    access: u32,
) {
    if let Some(g) = unsafe { rg.as_mut() } {
        g.record_image_write(key, stage, access);
    }
}

/// # Safety
/// `rg` and `out_bar` must be valid pointers when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_flush_stages(
    rg: *mut PnRenderGraph,
    dst_stage: u32,
    dst_access: u32,
    out_bar: *mut PnRgBarrier,
) {
    let Some(out) = (unsafe { out_bar.as_mut() }) else {
        return;
    };
    *out = PnRgBarrier::none();
    if let Some(g) = unsafe { rg.as_mut() } {
        *out = g.flush_stages(dst_stage, dst_access);
    }
}

/// # Safety
/// `rg` and `out_bar` must be valid pointers when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_flush_all(rg: *mut PnRenderGraph, out_bar: *mut PnRgBarrier) {
    let Some(out) = (unsafe { out_bar.as_mut() }) else {
        return;
    };
    *out = PnRgBarrier::none();
    if let Some(g) = unsafe { rg.as_mut() } {
        *out = g.flush_all();
    }
}

/// # Safety
/// `rg` and `out_stats` must be valid pointers when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_rg_stats(rg: *const PnRenderGraph, out_stats: *mut PnRgStats) {
    let Some(out) = (unsafe { out_stats.as_mut() }) else {
        return;
    };
    *out = PnRgStats::default();
    if let Some(g) = unsafe { rg.as_ref() } {
        *out = g.stats();
    }
}

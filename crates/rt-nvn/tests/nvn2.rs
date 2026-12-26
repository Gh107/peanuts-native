// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! End-to-end C-ABI tests for Switch 2 / NVN2 entrypoints wired in `rt-nvn` (`record/nvn2.rs`).

use rt_ir::objects::PnNvnCommandBuffer;
use rt_ir::{OP_DRAW, OP_PUSH_CONST, PDraw};
use rt_nvn::record::{
    PN_NVN_PUSH_BLOCK, PN_NVN_PUSH_DEFERRED, PnNvnRecHost, PnNvnRecSwitch, pn_nvn_rec_meshes,
    pn_nvn_rec_setup,
};
use rt_nvn::slots::{
    PN_NVN_NAMES, PnNvnEntries, nvn_big_real, nvn_names, nvn_slot, pn_nvn_lookup, pn_nvn_slots_fill,
};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::mem::{size_of, transmute};
use std::ptr::{null, null_mut};
use std::sync::Once;

const NVN_PRIM_MESH: c_int = 0x100;
const DLSS_BUILDER_BYTES: usize = 0x108;
const DLSS_PARAMS_BYTES: usize = 0x100;

static INIT: Once = Once::new();

extern "C" fn dummy_named(_: c_int, _: u64, _: u64) {}
extern "C" fn dummy_place(_: *const c_void, _: u64, _: *const c_char) {}
extern "C" fn dummy_switch(_: PnNvnRecSwitch) -> c_int {
    0
}
unsafe extern "C" fn dummy_room(_: *mut PnNvnCommandBuffer, _: u32) {
    panic!("test command buffer ran out of space");
}
unsafe extern "C" fn dummy_call_site(_: u64, _: *mut c_char, _: usize) {}
unsafe extern "C" fn dummy_unmapped(_: usize, _: usize) -> u64 {
    0
}

const UNIMPL: *const c_void = 0x11 as *const c_void;
const BIG_STACK: *const c_void = 0x22 as *const c_void;
const PROFILED: *const c_void = 0x33 as *const c_void;

fn init() {
    INIT.call_once(|| {
        let host = PnNvnRecHost {
            room: dummy_room,
            named: dummy_named,
            place: dummy_place,
            call_site: dummy_call_site,
            unmapped: dummy_unmapped,
            switch: dummy_switch,
        };
        let entries = PnNvnEntries {
            unimplemented: UNIMPL,
            big_stack: BIG_STACK,
            profiled: PROFILED,
        };
        // SAFETY: static valid host/entries structs for process lifetime.
        unsafe {
            pn_nvn_rec_setup(&host);
            pn_nvn_slots_fill(null(), 0, &entries, false);
        }
    });
}

fn slot_index(name: &CStr) -> usize {
    for (i, entry) in nvn_names.iter().enumerate().take(PN_NVN_NAMES) {
        // SAFETY: `PnNvnName` is `#[repr(transparent)]` around a static C string pointer.
        let s = unsafe { CStr::from_ptr(*(&raw const *entry).cast::<*const c_char>()) };
        if s == name {
            return i;
        }
    }
    panic!("missing symbol in names.txt: {name:?}");
}

fn lookup_cmd(name: &CStr) -> *const c_void {
    init();
    // SAFETY: `name` is a valid C string.
    let ptr = unsafe { pn_nvn_lookup(name.as_ptr(), false) };
    assert!(!ptr.is_null(), "{name:?} returned null");
    assert_ne!(ptr, UNIMPL, "{name:?} is unimplemented");
    assert_ne!(ptr, BIG_STACK, "{name:?} should run inline on game stack");
    ptr
}

fn lookup_dlss(name: &CStr) -> *const c_void {
    init();
    let idx = slot_index(name);
    // SAFETY: filled once by `init()`.
    let (slot, big) = unsafe { (nvn_slot[idx].call, nvn_big_real[idx]) };
    assert_eq!(slot, BIG_STACK, "{name:?} should dispatch via big_stack");
    assert!(!big.is_null(), "{name:?} missing implementation pointer");
    big
}

struct RecBuf {
    mem: Vec<u64>,
    c: PnNvnCommandBuffer,
}

impl RecBuf {
    fn new(words: usize) -> Self {
        let mut mem = vec![0u64; words];
        // SAFETY: zeroed command buffer matches Initialize.
        let mut c = unsafe { std::mem::zeroed::<PnNvnCommandBuffer>() };
        let range = mem.as_mut_ptr_range();
        c.cur = range.start.cast();
        c.end = range.end.cast();
        c.recording = 2;
        Self { mem, c }
    }

    fn records(&self) -> Vec<(u32, Vec<u64>)> {
        let start = self.mem.as_ptr() as usize;
        let used_words = (self.c.cur as usize - start) / 8;
        let mut out = Vec::new();
        let mut at = 0;
        while at < used_words {
            let hdr = self.mem[at];
            let op = hdr as u32;
            let size_words = (hdr >> 32) as usize / 8;
            assert!(size_words >= 1, "invalid zero-sized record");
            out.push((op, self.mem[at + 1..at + size_words].to_vec()));
            at += size_words;
        }
        out
    }

    fn read_draw(payload: &[u64]) -> PDraw {
        let mut d = PDraw {
            prim: 0,
            first: 0,
            count: 0,
            instances: 0,
            base_instance: 0,
            ind: 0,
            mdi_cnt: 0,
            mdi_i: 0,
            mdi_n: 0,
            mdi_stride: 0,
        };
        let bytes = (payload.len() * 8).min(size_of::<PDraw>());
        // SAFETY: `PDraw` is plain integers and `bytes <= size_of::<PDraw>()`.
        unsafe {
            std::ptr::copy_nonoverlapping(
                payload.as_ptr().cast::<u8>(),
                (&raw mut d).cast::<u8>(),
                bytes,
            );
        }
        d
    }
}

#[test]
fn dlss_builder_roundtrip_and_guards() {
    type SetDefaults = unsafe extern "C" fn(*mut c_void);
    type SetPtr = unsafe extern "C" fn(*mut c_void, *const c_void);
    type GetPtr = unsafe extern "C" fn(*const c_void) -> *const c_void;
    type SetMutPtrSize = unsafe extern "C" fn(*mut c_void, *mut c_void, usize);
    type GetMutPtr = unsafe extern "C" fn(*const c_void) -> *mut c_void;
    type GetSize = unsafe extern "C" fn(*const c_void) -> usize;
    type SetI32 = unsafe extern "C" fn(*mut c_void, c_int);
    type GetI32 = unsafe extern "C" fn(*const c_void) -> c_int;
    type SetU32 = unsafe extern "C" fn(*mut c_void, u32);
    type GetU32 = unsafe extern "C" fn(*const c_void) -> u32;
    type SetRes = unsafe extern "C" fn(*mut c_void, c_int, c_int);
    type GetRes = unsafe extern "C" fn(*const c_void, *mut c_int, *mut c_int);
    type SetTexIds = unsafe extern "C" fn(*mut c_void, *const c_void, *const c_int, c_int);
    type GetTexIds = unsafe extern "C" fn(*const c_void, *mut c_int, c_int) -> c_int;
    type GetOptimal = unsafe extern "C" fn(
        *const c_void,
        *mut c_int,
        *mut c_int,
        *mut c_int,
        *mut c_int,
        *mut c_int,
        *mut c_int,
        *mut f32,
    ) -> u8;

    let mut builder = [0xAAu64; DLSS_BUILDER_BYTES.div_ceil(8)];
    let b = builder.as_mut_ptr().cast::<c_void>();
    let bc = b as *const c_void;

    let dev = 0x1234_5678usize as *const c_void;
    let pool = 0x8765_4321usize as *const c_void;
    let mem = 0x00DE_AD00usize as *mut c_void;
    let ids = [3, 7, 11, 42, 99];

    // SAFETY: calling real `nvnDlssNetworkBuilder*` symbols with matching C ABI signatures.
    unsafe {
        let set_defaults: SetDefaults = transmute(lookup_dlss(c"nvnDlssNetworkBuilderSetDefaults"));
        let set_device: SetPtr = transmute(lookup_dlss(c"nvnDlssNetworkBuilderSetDevice"));
        let get_device: GetPtr = transmute(lookup_dlss(c"nvnDlssNetworkBuilderGetDevice"));
        let set_flags: SetU32 = transmute(lookup_dlss(c"nvnDlssNetworkBuilderSetFlags"));
        let get_flags: GetU32 = transmute(lookup_dlss(c"nvnDlssNetworkBuilderGetFlags"));
        let set_max_eval: SetI32 =
            transmute(lookup_dlss(c"nvnDlssNetworkBuilderSetMaxEvaluationEntries"));
        let get_max_eval: GetI32 =
            transmute(lookup_dlss(c"nvnDlssNetworkBuilderGetMaxEvaluationEntries"));
        let set_storage: SetMutPtrSize = transmute(lookup_dlss(c"nvnDlssNetworkBuilderSetStorage"));
        let get_memory: GetMutPtr = transmute(lookup_dlss(c"nvnDlssNetworkBuilderGetMemory"));
        let get_memory_size: GetSize =
            transmute(lookup_dlss(c"nvnDlssNetworkBuilderGetMemorySize"));
        let get_storage_size: GetSize =
            transmute(lookup_dlss(c"nvnDlssNetworkBuilderGetStorageSize"));
        let set_method: SetI32 = transmute(lookup_dlss(c"nvnDlssNetworkBuilderSetMethod"));
        let get_method: GetI32 = transmute(lookup_dlss(c"nvnDlssNetworkBuilderGetMethod"));
        let set_preset: SetI32 = transmute(lookup_dlss(c"nvnDlssNetworkBuilderSetPreset"));
        let get_preset: GetI32 = transmute(lookup_dlss(c"nvnDlssNetworkBuilderGetPreset"));
        let set_res: SetRes = transmute(lookup_dlss(c"nvnDlssNetworkBuilderSetOutputResolution"));
        let get_res: GetRes = transmute(lookup_dlss(c"nvnDlssNetworkBuilderGetOutputResolution"));
        let set_tex_ids: SetTexIds = transmute(lookup_dlss(c"nvnDlssNetworkBuilderSetTextureIDs"));
        let get_tex_ids: GetTexIds = transmute(lookup_dlss(c"nvnDlssNetworkBuilderGetTextureIDs"));
        let get_tex_pool: GetPtr = transmute(lookup_dlss(c"nvnDlssNetworkBuilderGetTexturePool"));
        let get_optimal: GetOptimal =
            transmute(lookup_dlss(c"nvnDlssNetworkBuilderGetOptimalSettings"));

        set_defaults(b);
        assert_eq!(get_device(bc), null());
        assert_eq!(get_flags(bc), 0);
        assert_eq!(get_max_eval(bc), 0);
        assert_eq!(get_memory(bc), null_mut());
        assert_eq!(get_memory_size(bc), 0);
        assert_eq!(get_storage_size(bc), 0x1000);
        assert_eq!(get_method(bc), 0);
        assert_eq!(get_preset(bc), 0);
        assert_eq!(get_tex_pool(bc), null());
        assert_eq!(get_tex_ids(bc, null_mut(), 0), 0);

        set_device(b, dev);
        set_flags(b, 0x1b);
        set_max_eval(b, 4);
        set_storage(b, mem, 0x2400);
        set_method(b, 1);
        set_preset(b, 6);
        set_res(b, 1920, 1080);
        set_tex_ids(b, pool, ids.as_ptr(), ids.len() as c_int);

        assert_eq!(get_device(bc), dev);
        assert_eq!(get_flags(bc), 0x1b);
        assert_eq!(get_max_eval(bc), 4);
        assert_eq!(get_memory(bc), mem);
        assert_eq!(get_memory_size(bc), 0x2400);
        assert_eq!(get_storage_size(bc), 0x1000);
        assert_eq!(get_method(bc), 1);
        assert_eq!(get_preset(bc), 6);
        assert_eq!(get_tex_pool(bc), pool);

        let (mut w, mut h) = (-1, -1);
        get_res(bc, &mut w, &mut h);
        assert_eq!((w, h), (1920, 1080));
        // Null output pointer guards.
        get_res(bc, null_mut(), &mut h);
        get_res(bc, &mut w, null_mut());
        get_res(bc, null_mut(), null_mut());

        // Optimal settings with method=1 (factor 3 -> 640x360) and null pointers.
        let (mut ow, mut oh, mut sharp) = (0, 0, 9.0f32);
        assert_eq!(
            get_optimal(
                bc,
                &mut ow,
                &mut oh,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut sharp
            ),
            1
        );
        assert_eq!((ow, oh, sharp), (640, 360, 0.0));

        // Texture ID query, partial copy, full copy.
        assert_eq!(get_tex_ids(bc, null_mut(), 0), 5);
        let mut small = [-1; 2];
        assert_eq!(get_tex_ids(bc, small.as_mut_ptr(), 2), 2);
        assert_eq!(small, [3, 7]);
        let mut full = [-1; 8];
        assert_eq!(get_tex_ids(bc, full.as_mut_ptr(), 8), 5);
        assert_eq!(&full[..5], &ids);

        // Overflow guard when > 32 texture IDs are passed.
        let many: Vec<c_int> = (0..40).collect();
        set_tex_ids(b, pool, many.as_ptr(), many.len() as c_int);
        assert_eq!(get_tex_ids(bc, null_mut(), 0), 32);
        let mut capped = [-1; 40];
        assert_eq!(get_tex_ids(bc, capped.as_mut_ptr(), 40), 32);
        assert_eq!(&capped[..32], &many[..32]);

        // Clearing with null pointer resets stored count to 0.
        set_tex_ids(b, null(), null(), 10);
        assert_eq!(get_tex_ids(bc, null_mut(), 0), 0);
        assert_eq!(get_tex_pool(bc), null());
    }
}

#[test]
fn dlss_parameters_getters_and_overlays() {
    type SetDefaults = unsafe extern "C" fn(*mut c_void);
    type SetI2 = unsafe extern "C" fn(*mut c_void, c_int, c_int);
    type GetI2 = unsafe extern "C" fn(*const c_void, *mut c_int, *mut c_int);
    type SetF2 = unsafe extern "C" fn(*mut c_void, f32, f32);
    type GetF2 = unsafe extern "C" fn(*const c_void, *mut f32, *mut f32);
    type SetF1 = unsafe extern "C" fn(*mut c_void, f32);
    type GetF1 = unsafe extern "C" fn(*const c_void) -> f32;
    type SetBool = unsafe extern "C" fn(*mut c_void, u32);
    type GetBool = unsafe extern "C" fn(*const c_void) -> u8;
    type SetI1 = unsafe extern "C" fn(*mut c_void, c_int);
    type GetI1 = unsafe extern "C" fn(*const c_void) -> c_int;

    let mut params = [0xBBu64; DLSS_PARAMS_BYTES / 8];
    let p = params.as_mut_ptr().cast::<c_void>();
    let pc = p as *const c_void;

    // SAFETY: calling real `nvnDlssParameters*` symbols with matching C ABI signatures.
    unsafe {
        let set_defaults: SetDefaults = transmute(lookup_dlss(c"nvnDlssParametersSetDefaults"));
        set_defaults(p);

        let get_eval: GetI1 = transmute(lookup_dlss(c"nvnDlssParametersGetEvaluationIndex"));
        let set_eval: SetI1 = transmute(lookup_dlss(c"nvnDlssParametersSetEvaluationIndex"));
        let get_reset: GetBool = transmute(lookup_dlss(c"nvnDlssParametersGetHistoryReset"));
        let set_reset: SetBool = transmute(lookup_dlss(c"nvnDlssParametersSetHistoryReset"));
        let get_exp: GetF1 = transmute(lookup_dlss(c"nvnDlssParametersGetPreExposure"));
        let set_exp: SetF1 = transmute(lookup_dlss(c"nvnDlssParametersSetPreExposure"));
        let get_in_sz: GetI2 = transmute(lookup_dlss(c"nvnDlssParametersGetInputSubrectangleSize"));
        let set_in_sz: SetI2 = transmute(lookup_dlss(c"nvnDlssParametersSetInputSubrectangleSize"));
        let get_jitter: GetF2 = transmute(lookup_dlss(c"nvnDlssParametersGetJitterOffset"));
        let set_jitter: SetF2 = transmute(lookup_dlss(c"nvnDlssParametersSetJitterOffset"));
        let get_mv: GetF2 = transmute(lookup_dlss(c"nvnDlssParametersGetMotionVectorScale"));
        let set_mv: SetF2 = transmute(lookup_dlss(c"nvnDlssParametersSetMotionVectorScale"));

        // Verify defaults.
        assert_eq!(get_eval(pc), 0);
        assert_eq!(get_reset(pc), 0);
        assert_eq!(get_exp(pc), 1.0);
        let (mut mx, mut my) = (0.0f32, 0.0f32);
        get_mv(pc, &mut mx, &mut my);
        assert_eq!((mx, my), (1.0, 1.0));

        // Roundtrip scalar/vector parameters.
        set_eval(p, 3);
        set_reset(p, 0x101);
        set_exp(p, 2.5);
        set_in_sz(p, 960, 540);
        set_jitter(p, -0.25, 0.375);
        set_mv(p, 1.5, -2.0);

        assert_eq!(get_eval(pc), 3);
        assert_eq!(get_reset(pc), 1);
        set_reset(p, 0x100); // high bits ignored (NVNboolean uses low 8 bits)
        assert_eq!(get_reset(pc), 0);
        assert_eq!(get_exp(pc), 2.5);

        let (mut w, mut h) = (0, 0);
        get_in_sz(pc, &mut w, &mut h);
        assert_eq!((w, h), (960, 540));
        get_in_sz(pc, null_mut(), null_mut());

        let (mut jx, mut jy) = (0.0f32, 0.0f32);
        get_jitter(pc, &mut jx, &mut jy);
        assert_eq!((jx, jy), (-0.25, 0.375));
        get_jitter(pc, &mut jx, null_mut());
        get_jitter(pc, null_mut(), &mut jy);

        get_mv(pc, &mut mx, &mut my);
        assert_eq!((mx, my), (1.5, -2.0));
        get_mv(pc, null_mut(), null_mut());

        // Roundtrip all 5 subrectangle base pairs.
        let pairs = [
            (
                c"nvnDlssParametersSetInputColorSubrectangleBase",
                c"nvnDlssParametersGetInputColorSubrectangleBase",
                10,
                20,
            ),
            (
                c"nvnDlssParametersSetDepthSubrectangleBase",
                c"nvnDlssParametersGetDepthSubrectangleBase",
                30,
                40,
            ),
            (
                c"nvnDlssParametersSetMotionVectorSubrectangleBase",
                c"nvnDlssParametersGetMotionVectorSubrectangleBase",
                50,
                60,
            ),
            (
                c"nvnDlssParametersSetOutputSubrectangleBase",
                c"nvnDlssParametersGetOutputSubrectangleBase",
                70,
                80,
            ),
            (
                c"nvnDlssParametersSetBiasCurrentColorSubrectangleBase",
                c"nvnDlssParametersGetBiasCurrentColorSubrectangleBase",
                90,
                100,
            ),
        ];
        for (set_name, get_name, ex, ey) in pairs {
            let set: SetI2 = transmute(lookup_dlss(set_name));
            let get: GetI2 = transmute(lookup_dlss(get_name));
            set(p, ex, ey);
            let (mut x, mut y) = (-1, -1);
            get(pc, &mut x, &mut y);
            assert_eq!((x, y), (ex, ey), "{get_name:?}");
            get(pc, &mut x, null_mut());
            get(pc, null_mut(), &mut y);
            get(pc, null_mut(), null_mut());
        }

        // All 4 debug overlay setters are safe no-ops.
        let ov_layer: SetI1 = transmute(lookup_dlss(c"nvnDlssParametersSetOverlayDebugLayer"));
        let ov_fs: SetBool = transmute(lookup_dlss(c"nvnDlssParametersSetOverlayFullScreen"));
        let ov_jit: SetBool = transmute(lookup_dlss(c"nvnDlssParametersSetOverlayJitterDebug"));
        let ov_nan: SetBool = transmute(lookup_dlss(c"nvnDlssParametersSetOverlayShowNans"));
        ov_layer(p, 2);
        ov_fs(p, 1);
        ov_jit(p, 1);
        ov_nan(p, 1);
    }
}

#[test]
fn mesh_3d_multi_draw_and_deferred_push_constants() {
    type Draw3D =
        unsafe extern "C" fn(*mut PnNvnCommandBuffer, c_int, c_int, c_int, c_int, c_int, c_int);
    type DrawInd = unsafe extern "C" fn(*mut PnNvnCommandBuffer, u64);
    type MultiInd = unsafe extern "C" fn(*mut PnNvnCommandBuffer, u64, c_int, i64);
    type MultiIndCount = unsafe extern "C" fn(*mut PnNvnCommandBuffer, u64, u64, c_int, i64);
    type PushDeferred = unsafe extern "C" fn(*mut PnNvnCommandBuffer, u64, u64, u64, *const u8);

    // SAFETY: calling real `nvnCommandBuffer*` symbols with matching C ABI signatures.
    unsafe {
        let draw_3d: Draw3D = transmute(lookup_cmd(c"nvnCommandBufferDrawMeshTasks3D"));
        let draw_3d_ind: DrawInd =
            transmute(lookup_cmd(c"nvnCommandBufferDrawMeshTasks3DIndirect"));
        let multi_ind: MultiInd =
            transmute(lookup_cmd(c"nvnCommandBufferMultiDrawMeshTasksIndirect"));
        let multi_ind_cnt: MultiIndCount = transmute(lookup_cmd(
            c"nvnCommandBufferMultiDrawMeshTasksIndirectCount",
        ));
        let multi_3d_ind: MultiInd =
            transmute(lookup_cmd(c"nvnCommandBufferMultiDrawMeshTasks3DIndirect"));
        let multi_3d_ind_cnt: MultiIndCount = transmute(lookup_cmd(
            c"nvnCommandBufferMultiDrawMeshTasks3DIndirectCount",
        ));
        let push_gfx_def: PushDeferred =
            transmute(lookup_cmd(c"nvnCommandBufferPushGraphicsConstantsDeferred"));
        let push_cs_def: PushDeferred =
            transmute(lookup_cmd(c"nvnCommandBufferPushComputeConstantsDeferred"));

        // 1D-equivalent 3D draw records directly and flips `pn_nvn_rec_meshes()`.
        assert!(!pn_nvn_rec_meshes());
        let mut buf = RecBuf::new(16384);
        draw_3d(&mut buf.c, 2, 0, 0, 5, 1, 1);
        assert!(pn_nvn_rec_meshes());
        // Non-positive count is skipped.
        draw_3d(&mut buf.c, 0, 0, 0, 0, 1, 1);
        draw_3d(&mut buf.c, 0, 0, 0, 4, 0, 1);
        // 3D draw with y > 1 or z > 1 still records count_x safely without crashing.
        draw_3d(&mut buf.c, 1, 0, 0, 7, 3, 2);

        // 3D indirect draw records indirect mesh draw.
        draw_3d_ind(&mut buf.c, 0x1000);

        // Multi-draw indirect: default stride 8 when stride == 0, explicit stride respected.
        multi_ind(&mut buf.c, 0x2000, 3, 0);
        multi_ind(&mut buf.c, 0x3000, 2, 16);
        multi_ind(&mut buf.c, 0x4000, 0, 8);

        // Negative stride and null parameter address are dropped cleanly.
        multi_ind(&mut buf.c, 0x2000, 2, -8);
        multi_3d_ind(&mut buf.c, 0x7000, 2, -12);
        multi_ind_cnt(&mut buf.c, 0x5000, 0, 2, 8);
        multi_3d_ind_cnt(&mut buf.c, 0x8000, 0x9000, 2, -12);

        // Multi-draw indirect count: mdi_n == 0 && mdi_stride == 0 so C checks mdi_cnt on CPU before `if (mesh)`.
        multi_ind_cnt(&mut buf.c, 0x5000, 0x6000, 2, 0);

        // 3D multi-draw indirect: default stride 12 when stride == 0.
        multi_3d_ind(&mut buf.c, 0x7000, 2, 0);
        multi_3d_ind_cnt(&mut buf.c, 0x8000, 0x9000, 2, 0);

        let recs = buf.records();
        assert_eq!(recs.len(), 14);
        for (op, _) in &recs {
            assert_eq!(*op, OP_DRAW);
        }

        let d0 = RecBuf::read_draw(&recs[0].1);
        assert_eq!(
            (d0.prim, d0.first, d0.count, d0.ind),
            (NVN_PRIM_MESH, 2, 5, 0)
        );
        let d1 = RecBuf::read_draw(&recs[1].1);
        assert_eq!(
            (
                d1.prim,
                d1.first,
                d1.count,
                d1.instances,
                d1.base_instance,
                d1.ind
            ),
            (NVN_PRIM_MESH, 1, 7, 3, 2, 0)
        );
        let d2 = RecBuf::read_draw(&recs[2].1);
        assert_eq!((d2.prim, d2.instances, d2.ind), (NVN_PRIM_MESH, 3, 0x1000));

        // 1D multi-draw default stride 8
        assert_eq!(RecBuf::read_draw(&recs[3].1).ind, 0x2000);
        assert_eq!(RecBuf::read_draw(&recs[4].1).ind, 0x2008);
        assert_eq!(RecBuf::read_draw(&recs[5].1).ind, 0x2010);
        // 1D multi-draw explicit stride 16
        assert_eq!(RecBuf::read_draw(&recs[6].1).ind, 0x3000);
        assert_eq!(RecBuf::read_draw(&recs[7].1).ind, 0x3010);
        // 1D multi-draw indirect count (default stride 8)
        let c0 = RecBuf::read_draw(&recs[8].1);
        let c1 = RecBuf::read_draw(&recs[9].1);
        assert_eq!(
            (
                c0.prim,
                c0.ind,
                c0.mdi_cnt,
                c0.mdi_i,
                c0.mdi_n,
                c0.mdi_stride
            ),
            (NVN_PRIM_MESH, 0x5000, 0x6000, 0, 0, 0)
        );
        assert_eq!(
            (
                c1.prim,
                c1.ind,
                c1.mdi_cnt,
                c1.mdi_i,
                c1.mdi_n,
                c1.mdi_stride
            ),
            (NVN_PRIM_MESH, 0x5008, 0x6000, 1, 0, 0)
        );
        // 3D multi-draw default stride 12
        let md0 = RecBuf::read_draw(&recs[10].1);
        let md1 = RecBuf::read_draw(&recs[11].1);
        assert_eq!((md0.instances, md0.ind), (3, 0x7000));
        assert_eq!((md1.instances, md1.ind), (3, 0x700c));
        // 3D multi-draw indirect count default stride 12
        let m0 = RecBuf::read_draw(&recs[12].1);
        let m1 = RecBuf::read_draw(&recs[13].1);
        assert_eq!(
            (
                m0.instances,
                m0.ind,
                m0.mdi_cnt,
                m0.mdi_i,
                m0.mdi_n,
                m0.mdi_stride
            ),
            (3, 0x8000, 0x9000, 0, 0, 0)
        );
        assert_eq!(
            (
                m1.instances,
                m1.ind,
                m1.mdi_cnt,
                m1.mdi_i,
                m1.mdi_n,
                m1.mdi_stride
            ),
            (3, 0x800c, 0x9000, 1, 0, 0)
        );

        // Cap at MULTI_DRAWS (1024).
        let mut cap_buf = RecBuf::new(16384);
        multi_ind(&mut cap_buf.c, 0x1_0000, 1500, 8);
        let cap_recs = cap_buf.records();
        assert_eq!(cap_recs.len(), 1024);
        assert_eq!(RecBuf::read_draw(&cap_recs[0].1).ind, 0x1_0000);
        assert_eq!(
            RecBuf::read_draw(&cap_recs[1023].1).ind,
            0x1_0000 + 1023 * 8
        );

        // Deferred push constants store the source address (without dereferencing it) and enforce bounds/null guards.
        let mut push_buf = RecBuf::new(1024);
        let payload = [0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
        let gpu_va = 0xDEAD_BEEF_0000usize as *const u8;
        push_gfx_def(&mut push_buf.c, 0, 16, 8, payload.as_ptr());
        push_cs_def(&mut push_buf.c, 0, 32, 8, gpu_va);
        push_gfx_def(&mut push_buf.c, 0, 0, 0, payload.as_ptr()); // zero-size no-op
        push_gfx_def(&mut push_buf.c, 0, 0, 8, null()); // dropped
        push_cs_def(&mut push_buf.c, 0, PN_NVN_PUSH_BLOCK, 4, payload.as_ptr()); // dropped
        push_gfx_def(&mut push_buf.c, 0, u64::MAX, 8, payload.as_ptr()); // wrapped overflow dropped

        let precs = push_buf.records();
        assert_eq!(precs.len(), 2);
        assert_eq!(precs[0].0, OP_PUSH_CONST);
        assert_eq!(
            precs[0].1[0],
            (8u64 << 32) | (16u64 << 16) | u64::from(PN_NVN_PUSH_DEFERRED)
        );
        assert_eq!(precs[0].1[1], payload.as_ptr().addr() as u64);
        assert_eq!(precs[1].0, OP_PUSH_CONST);
        assert_eq!(
            precs[1].1[0],
            (8u64 << 32) | (32u64 << 16) | u64::from(PN_NVN_PUSH_DEFERRED | 1)
        );
        assert_eq!(precs[1].1[1], gpu_va.addr() as u64);
    }
}

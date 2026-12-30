// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What the chain decides, on a library of one shader. That every module's words are the ones the C made is
//! `tests/c_shader`.

use super::host::Host;
use super::library::*;
use super::subgroups::Stages;
use super::*;
use crate::modules::*;
use rt_gpu_hal::{PnBackendDefaults, PnBackendDefaultsInput, backend_defaults};
use std::sync::Mutex;

static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());

unsafe extern "C" fn note(line: *const c_char) {
    // SAFETY: a terminated line.
    let line = unsafe { std::ffi::CStr::from_ptr(line) };
    SAID.lock().unwrap().push(line.to_str().unwrap().to_owned());
}

unsafe extern "C" fn pool(reads: *mut bool) -> u32 {
    // SAFETY: a writable flag.
    unsafe { *reads = true };
    1 << 20
}

unsafe extern "C" fn to_sampler(record: *mut c_void) {
    // SAFETY: one binding record.
    unsafe { (*record.cast::<Bind>()).kind = SAMP };
}

/// Every switch at its default on a driver without rules of its own.
fn host() -> Host {
    let defaults: PnBackendDefaults = backend_defaults(&PnBackendDefaultsInput {
        backend: u8::MAX,
        driver_id: 0,
        driver_version: 0,
        adreno_740: false,
        adreno_810: false,
        adreno_735_750: false,
    });
    let c = PnModuleHost {
        subgroup_size: 64,
        subgroup_min: 64,
        subgroup_max: 64,
        subgroup_stages: 0xff,
        subgroup_req_stages: 0,
        subgroup_ops: 0xff,
        shared_memory: 32768,
        geometry: true,
        tessellation: true,
        task: false,
        mesh: false,
        mesh_compute: false,
        compute_invocations: 1024,
        task_invocations: 128,
        mesh_invocations: 128,
        texel_atomics: false,
        cfg: std::ptr::null(),
        defaults: &defaults,
        one_lane: std::ptr::null(),
        one_lane_count: 0,
        centroid: std::ptr::null(),
        centroid_count: 0,
        decode: None,
        pool: Some(pool),
        table_record: Some(to_sampler),
        flat_inputs: None,
        capture: None,
        log: None,
        red: None,
    };
    // SAFETY: `defaults` is alive, everything else null.
    unsafe { Host::new(&c) }
}

const ONE: [bool; 8] = [true, true, true, true, false, false, false, false];

#[test]
fn stages_pin_what_the_library_is_right_for() {
    // Qualcomm's fixed 64: as built in every stage that has the operations
    let mut h = host();
    assert_eq!(
        Stages::of(&h, 64),
        Stages {
            lib_lanes: 64,
            ..Stages::default()
        }
    );
    h.c.subgroup_stages = 0x30;
    assert_eq!(Stages::of(&h, 64).one, ONE);
    // Turnip on the Adreno 840: 128 lanes, 64 to 128, pixel and compute stages pinnable
    let mut h = host();
    (h.c.subgroup_size, h.c.subgroup_max) = (128, 128);
    (h.c.subgroup_stages, h.c.subgroup_req_stages) = (0x30, 0x30);
    h.cfg.subgroup_pin = 1;
    let plan = Stages::of(&h, 64);
    assert_eq!(plan.pin, [0, 0, 0, 0, 64, 64, 0, 0]);
    assert_eq!(plan.one, ONE);
    // a mask of stages, no pinning at all
    h.cfg.subgroup_pin = 0x20;
    let plan = Stages::of(&h, 64);
    assert_eq!((plan.pin[4], plan.pin[5], plan.one[4]), (0, 64, true));
    h.cfg.subgroup_pin = 0;
    let plan = Stages::of(&h, 64);
    assert_eq!((plan.pin, plan.one[4], plan.one[5]), ([0; 8], true, true));
    // a fixed 16: nothing the library is right for
    let mut h = host();
    (h.c.subgroup_size, h.c.subgroup_min, h.c.subgroup_max) = (16, 16, 16);
    h.c.subgroup_stages = 0x3f;
    assert_eq!(
        Stages::of(&h, 64).one,
        [true, true, true, true, true, true, false, false]
    );
}

#[test]
fn turnips_geometry_stage_runs_one_lane() {
    let mut h = host();
    h.defaults.subgroup_gs = false;
    assert!(Stages::of(&h, 64).one[3]);
    h.cfg.subgroup_gs = 1;
    assert!(!Stages::of(&h, 64).one[3]);
}

/// A checked library image of one entry, `words` as each of its `variants`.
struct Image {
    view: View,
    entry: Box<Entry>,
    _tables: (Vec<Bind>, Vec<u32>, Vec<u32>),
}

fn image(stage: u8, flags: u16, records: Vec<Bind>, words: Vec<u32>, variants: &[i32]) -> Image {
    let modules: Vec<u32> = variants
        .iter()
        .flat_map(|v| [0, words.len() as u32 * 4, words.len() as u32 * 4, *v as u32])
        .collect();
    let entry = Box::new(Entry {
        key: 0xabc,
        stage,
        flags,
        mod_count: variants.len() as u8,
        bind_count: records.len() as u16,
        ..Entry::default()
    });
    Image {
        view: View {
            bindings: records.as_ptr().cast(),
            modules: modules.as_ptr().cast(),
            blob: words.as_ptr().cast(),
            ..View::default()
        },
        entry,
        _tables: (records, modules, words),
    }
}

impl Image {
    fn shader(&self) -> Shader<'_> {
        Shader {
            lib: &self.view,
            entry: &self.entry,
            key: self.entry.key,
            atomics: 0,
        }
    }
}

/// A compute module without anything to rewrite; `lane`: it has subgroup operations.
fn compute(lane: bool) -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, 8, 0, 2 << 16 | 17, 1];
    if lane {
        w.extend([2 << 16 | 17, 61]);
    }
    w.extend([3 << 16 | 14, 0, 1, 5 << 16 | 15, 5, 1, 0x6e69_616d, 0]);
    w.extend([
        2 << 16 | 19,
        2,
        3 << 16 | 33,
        3,
        2,
        5 << 16 | 54,
        2,
        1,
        0,
        3,
    ]);
    w.extend([2 << 16 | 248, 4, 1 << 16 | 253, 1 << 16 | 56]);
    w
}

#[test]
fn a_one_lane_compute_shader_takes_the_base_module() {
    let lib = image(
        CS,
        F_SUBGROUP,
        Vec::new(),
        compute(true),
        &[BASE, SHUFFLE_LDS],
    );
    let mut h = host();
    h.defaults.shuffle_lds = true;
    let m = Maker::new(h);
    assert_eq!(m.compute_variant(&lib.shader()), SHUFFLE_LDS);
    // the profile's key, on a driver the workaround is for
    let mut h = host();
    (h.defaults.shuffle_lds, h.defaults.one_lane_profile) = (true, true);
    h.one_lane = vec![0xabc];
    assert_eq!(Maker::new(h).compute_variant(&lib.shader()), BASE);
    // DM_VK_ONE_LANE=0 turns the profile's keys off
    let mut h = host();
    (h.defaults.shuffle_lds, h.defaults.one_lane_profile) = (true, true);
    h.one_lane = vec![0xabc];
    h.cfg.one_lane_mode = -1;
    assert_eq!(Maker::new(h).compute_variant(&lib.shader()), SHUFFLE_LDS);
    // too little shared memory
    let mut h = host();
    h.defaults.shuffle_lds = true;
    h.c.shared_memory = 16384;
    assert_eq!(Maker::new(h).compute_variant(&lib.shader()), BASE);
}

#[test]
fn a_handle_table_needs_its_buffer_and_eight_byte_steps() {
    let table = Bind {
        kind: TEX_UBO,
        desc: COMBINED_IMAGE_SAMPLER,
        binding: 2,
        count: 32,
        reg: 5,
        off: 16,
        skind: SAMP,
        ..Bind::default()
    };
    let buffer = Bind {
        kind: CBUF,
        binding: 1,
        reg: 5,
        ..Bind::default()
    };
    let found = |records: &[Bind]| {
        let found = super::tables::wanted(records);
        found
            .iter()
            .map(|t| {
                (
                    t.0.binding,
                    t.0.ubo_binding,
                    t.0.off,
                    t.0.sampler_binding,
                    t.1,
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(found(&[table, buffer]), [(2, 1, 16, 0, 0)]);
    assert_eq!(
        found(&[buffer, Bind { step: 8, ..table }]),
        [(2, 1, 16, 0, 1)]
    );
    assert!(found(&[table]).is_empty());
    assert!(found(&[Bind { step: 24, ..table }, buffer]).is_empty());
    assert!(found(&[Bind { count: 1, ..table }, buffer]).is_empty());
    // one handle for both halves, or a raw sampler ID
    let both = Bind {
        skind: SAMP_UBO,
        sreg: 5,
        soff: 16,
        ..table
    };
    assert_eq!(found(&[both, buffer]), [(2, 1, 16, POOL_SAMP_BINDING, 0)]);
    assert!(
        found(&[
            Bind {
                flags: SAMP_RAW,
                ..both
            },
            buffer
        ])
        .is_empty()
    );
}

/// The base module's words on a device `change` was made to.
fn base_words(lib: &Image, change: impl FnOnce(&mut Host)) -> Vec<u32> {
    let mut h = host();
    change(&mut h);
    let m = Maker::new(h);
    m.library(64);
    let made = m.words(&lib.shader(), &PnModuleRecipe::default(), None, None);
    made.words.unwrap().unwrap()
}

#[test]
fn each_rewrite_follows_its_switch_and_the_drivers_default() {
    let cull = GS_CULL.to_vec();
    let lib = image(GS, 0, Vec::new(), cull.clone(), &[BASE]);
    assert_eq!(base_words(&lib, |_| ()), cull);
    assert_ne!(base_words(&lib, |h| h.defaults.gs_fill = true), cull);
    let off = |h: &mut Host| (h.defaults.gs_fill, h.cfg.gs_fill) = (true, 0);
    assert_eq!(base_words(&lib, off), cull);

    // quad shuffles as quad operations only where the stage runs the library's subgroups
    let quad = QSHFL_FRAG.to_vec();
    let lib = image(FS, F_SUBGROUP, Vec::new(), quad.clone(), &[BASE]);
    let built = base_words(&lib, |_| ());
    assert_eq!(built, quad);
    let turnip = base_words(&lib, |h| h.defaults.quad_shfl = true);
    assert_ne!(turnip, quad);
    let alone = |h: &mut Host| (h.defaults.quad_shfl, h.c.subgroup_stages) = (true, 0x20);
    assert_ne!(base_words(&lib, alone), turnip);
    let forced = |h: &mut Host| {
        h.defaults.one_lane_profile = true;
        h.one_lane = vec![0xabc];
    };
    assert_ne!(base_words(&lib, forced), quad);

    // one lane reads its neighbours through derivatives, whether the stage has no subgroups or Mali's 16 lanes
    let none = |h: &mut Host| h.c.subgroup_stages = 0x20;
    let mali = |h: &mut Host| {
        (h.c.subgroup_size, h.c.subgroup_min, h.c.subgroup_max) = (16, 16, 16);
        (h.c.subgroup_stages, h.c.subgroup_req_stages) = (0x3f30, 0x3f30);
    };
    let derived = crate::one_lane(&quad, true);
    assert!(derived.sites > 0);
    let derived = derived.words.unwrap();
    assert_eq!(base_words(&lib, none), derived);
    assert_eq!(base_words(&lib, mali), derived);
    let off = |h: &mut Host| {
        mali(h);
        h.cfg.quad_deriv = false;
    };
    let single = crate::one_lane(&quad, false).words.unwrap();
    assert_eq!(base_words(&lib, off), single);
    assert_eq!(base_words(&lib, forced), single);

    // a capture variant's words are the replay's
    unsafe extern "C" fn captured(key: u64, _: *const u32, _: usize, n: *mut usize) -> *mut u32 {
        assert_eq!(key, 0xabc);
        // SAFETY: a writable length.
        unsafe { to_c(&[1, 2, 3], n) }
    }
    let lib = image(GS, 0, Vec::new(), cull, &[BASE]);
    assert_eq!(
        base_words(&lib, |h| h.c.capture = Some(captured)),
        [1, 2, 3]
    );
}

/// Vertex arithmetic that no compiler fuses; a pixel shader keeps its own (the words are a pixel shader's: the stage decides).
#[test]
fn vertex_arithmetic_is_not_fused_on_arms_driver() {
    let sums = SPV_REMAP_FRAG.to_vec();
    let lib = image(VS, 0, Vec::new(), sums.clone(), &[BASE]);
    assert_eq!(base_words(&lib, |_| ()), sums);
    let arm = |h: &mut Host| h.defaults.precise_pos = true;
    assert_eq!(base_words(&lib, arm), crate::precise_pos(&sums).unwrap().0);
    let off = |h: &mut Host| (h.defaults.precise_pos, h.cfg.precise_pos) = (true, 0);
    assert_eq!(base_words(&lib, off), sums);
    let lib = image(FS, 0, Vec::new(), sums.clone(), &[BASE]);
    assert_eq!(base_words(&lib, arm), sums);
}

#[test]
fn the_records_decide_what_is_read_otherwise() {
    let bound = |kind, binding, reg| Bind {
        kind,
        binding,
        reg,
        count: 1,
        ..Bind::default()
    };
    // a handle table through the pool, and not without a pool
    let table = Bind {
        desc: COMBINED_IMAGE_SAMPLER,
        count: 32,
        off: 16,
        skind: SAMP,
        ..bound(TEX_UBO, 2, 1)
    };
    let words = TAB_FRAG.to_vec();
    let lib = image(
        FS,
        0,
        vec![bound(CBUF, 1, 1), table],
        words.clone(),
        &[BASE],
    );
    assert_ne!(base_words(&lib, |_| ()), words);
    assert_eq!(base_words(&lib, |h| h.cfg.table_pool = false), words);
    assert_eq!(base_words(&lib, |h| h.c.pool = None), words);
    let m = Maker::new(host());
    assert_eq!(
        m.tables_of(&lib.view, &lib.entry).unwrap().records[1].kind,
        SAMP
    );

    // a compute shader's bindless images, one record each, also from the plan's own entry
    let arrays = Bind {
        desc: STORAGE_IMAGE,
        flags: NOSLOT,
        count: 32,
        ..bound(IMG, 4, -1)
    };
    let words = CS_IMG_UBO_OK.to_vec();
    let records = vec![bound(DRVCB, 0, 0), bound(UBO_PTR, 1, 3), arrays];
    let lib = image(CS, 0, records, words.clone(), &[BASE]);
    let m = Maker::new(host());
    let plan = m.images_of(&lib.view, &lib.entry).unwrap();
    assert_eq!((plan.records.len(), plan.entry.bind_count), (4, 4));
    assert!(
        plan.records[2..]
            .iter()
            .all(|b| b.kind == IMG_UBO && b.reg == 3 && b.flags & NOSLOT == 0)
    );
    assert_eq!((plan.records[2].binding, plan.records[2].off), (4, 36));
    let own = Shader {
        entry: &plan.entry,
        ..lib.shader()
    };
    let r = PnModuleRecipe::default();
    let (a, b) = (
        m.words(&lib.shader(), &r, None, None),
        m.words(&own, &r, None, None),
    );
    assert_eq!(a.words, b.words);
    assert_ne!(a.words, Ok(Some(words.clone())));
    assert_eq!(base_words(&lib, |h| h.cfg.cs_img_ubo = false), words);

    // the global memory helper's bogus size checks
    let words = CS_GMEM_BYPASS.to_vec();
    let records = vec![bound(CBUF, 1, 1), bound(6, 2, 0), bound(20, 3, -1)];
    let lib = image(CS, 0, records, words.clone(), &[BASE]);
    assert_ne!(base_words(&lib, |_| ()), words);
    assert_eq!(base_words(&lib, |h| h.cfg.gmem_bypass = false), words);
}

#[test]
fn recipes_answer_with_words_a_reason_or_nothing() {
    let lib = image(CS, 0, Vec::new(), compute(false), &[BASE]);
    let mut h = host();
    h.c.red = Some(note);
    let m = Maker::new(h);
    let made = |sh: &Shader, r: PnModuleRecipe| m.words(sh, &r, None, None);
    let stored = made(&lib.shader(), PnModuleRecipe::default());
    assert_eq!(stored.words, Ok(Some(compute(false))));
    let variant = PnModuleRecipe {
        variant: DUAL,
        ..Default::default()
    };
    assert_eq!(made(&lib.shader(), variant).words, Ok(None));
    // a base module whose atomics moved otherwise than this one's
    let other = Shader {
        atomics: 1,
        ..lib.shader()
    };
    assert_eq!(made(&other, PnModuleRecipe::default()).words, Ok(None));
    let textures = PnModuleRecipe {
        kind: PN_MODULE_TEXTURES,
        variant: 1,
        gl: -1,
        ..Default::default()
    };
    assert_eq!(
        made(&lib.shader(), textures).words,
        Err("no module of variant 1".into())
    );
    let centroid = PnModuleRecipe {
        variant: CENTROID_INPUT,
        ..Default::default()
    };
    assert_eq!(made(&lib.shader(), centroid).words, Ok(None));
    let linked = PnModuleRecipe {
        kind: PN_MODULE_LINKED,
        ..Default::default()
    };
    assert!(made(&lib.shader(), linked).words.is_err());
    assert!(SAID.lock().unwrap().is_empty());
}

#[test]
fn before_the_device_every_call_answers() {
    // SAFETY: null pointers but for the outputs.
    unsafe {
        let mut made = std::mem::zeroed::<PnModuleMade>();
        let recipe = PnModuleRecipe::default();
        let null = std::ptr::null();
        assert!(
            pn_module_words(null, &recipe, null, null, std::ptr::null(), 0, &mut made).is_null()
        );
        assert!(made.refused && made.why[0] != 0);
        assert_eq!(pn_module_compute_variant(null, std::ptr::null_mut()), BASE);
    }
    assert_eq!(
        (pn_module_subgroup_pin(4), pn_module_subgroup_pin(-1)),
        (0, 0)
    );
    assert_eq!(pn_module_centroid(1), -1);
}

#[test]
fn a_binding_in_both_masks_is_single_sampled_and_one_in_one_retyped() {
    let op = |op: u32, args: &[u32]| [&[(args.len() as u32 + 1) << 16 | op], args].concat();
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, 40, 0];
    for (id, n) in [(20, 2), (21, 3)] {
        w.extend([op(71, &[id, 34, 0]), op(71, &[id, 33, n])].concat());
    }
    w.extend(
        [
            op(19, &[1]),
            op(33, &[2, 1]),
            op(22, &[3, 32]),
            op(21, &[4, 32, 0]),
        ]
        .concat(),
    );
    // a multisampled float texture and a plain one
    for (id, multisampled) in [(10, 1), (12, 0)] {
        w.extend(op(25, &[id, 3, 1, 0, 0, multisampled, 1, 0]));
        w.extend(op(32, &[id + 1, 0, id]));
    }
    w.extend([op(59, &[11, 20, 0]), op(59, &[13, 21, 0])].concat());
    w.extend(
        [
            op(54, &[1, 30, 0, 2]),
            op(248, &[31]),
            op(253, &[]),
            op(56, &[]),
        ]
        .concat(),
    );
    let images = |w: &[u32]| {
        let (mut i, mut n) = (5, Vec::new());
        while i < w.len() {
            if w[i] & 0xffff == 25 {
                n.push((w[i + 2], w[i + 6]));
            }
            i += (w[i] >> 16) as usize;
        }
        n
    };
    let made = |u, s| super::chain::bindings_retyped(w.clone(), 0, u, s).map(Option::unwrap);
    assert!(
        made(0, 0).is_err(),
        "no binding named: refused, as img_retype does"
    );
    assert_eq!(images(&made(1 << 2, 1 << 2).unwrap()), [(3, 1), (3, 0)]);
    // the integer type of the texture at binding 3 beside it
    let both = images(&made(1 << 2 | 1 << 3, 1 << 2).unwrap());
    assert_eq!(both, [(3, 1), (3, 0), (4, 0)]);
    assert!(made(1 << 3, 1 << 3).is_err(), "not multisampled");
    // an integer 2x texture at binding 2 and an integer 1x one at 3: both retyped, neither multisampled
    let ints = images(&made(1 << 2 | 1 << 3 | 1 << 63, 1 << 63).unwrap());
    let used: Vec<_> = ints.iter().filter(|i| i.0 != 3).collect();
    assert_eq!(used, [&(4, 0)], "{ints:?}");
}

#[test]
fn a_careful_module_has_no_names_and_no_specialization() {
    let op = |len: u32, op| len << 16 | op;
    let head = [0x0723_0203, 0x0001_0600, 0, 10, 0];
    let uint = [op(4, 21), 3, 32, 0];
    let text = u32::from_le_bytes(*b"abc\0");
    let with = [
        &head[..],
        &[op(3, 3), 2, 450, op(3, 5), 4, text],
        &[op(4, 71), 4, 1, 1], // SpecId 1
        &uint,
        &[op(4, 50), 3, 4, 7, op(1, 317)],
    ]
    .concat();
    let set = |value| [&head[..], &uint, &[op(4, 43), 3, 4, value]].concat();
    assert_eq!(chain::plain(with.clone(), 1, 5).unwrap(), set(5));
    assert_eq!(
        chain::plain(with.clone(), 1, 0).unwrap(),
        set(7),
        "its default"
    );
    assert!(
        chain::plain(with, 0, 5).is_err(),
        "not one of its constants"
    );
    assert_eq!(chain::plain(set(7), 1, 0).unwrap(), set(7));
}

#[test]
fn a_careful_vertex_shader_without_what_its_pixel_shader_never_reads() {
    let m = Maker::new(host());
    // the pixel shader reads location 3, the vertex shader writes location 0
    let mut elsewhere = FS_LOC0.to_vec();
    let at = elsewhere.windows(2).position(|x| x == [30, 0]).unwrap();
    elsewhere[at + 1] = 3;
    let lib = |stage, w: &[u32]| image(stage, 0, Vec::new(), w.to_vec(), &[BASE]);
    let (vs, meets, misses) = (lib(VS, &VS_LOC0), lib(FS, &FS_LOC0), lib(FS, &elsewhere));
    let careful = PnModuleRecipe {
        careful: true,
        ..Default::default()
    };
    let trimmed = |fs: &Image| m.trimmed(&vs.shader(), &careful, &fs.shader());
    assert!(trimmed(&meets).unwrap_err().contains("none is unread"));
    let (words, unread) = trimmed(&misses).unwrap();
    assert_eq!(unread, 1);
    let whole = m.words(&vs.shader(), &careful, None, None).words;
    let whole = whole.unwrap().unwrap();
    assert!(words.len() < whole.len());
    assert_eq!(
        crate::gs_link::unmet(&words, &elsewhere),
        Ok([0, 1 << 3, 0])
    );
    let feeding = m.feeding(&misses.shader()).unwrap();
    assert_eq!(crate::gs_link::unmet(&feeding, &elsewhere), Ok([0; 3]));
    let facts = m.facts(&vs.shader(), &misses.shader()).unwrap();
    assert!(facts.starts_with("built-ins written: none"), "{facts}");
}

#[test]
fn a_device_made_out_to_lack_the_layer_after_the_host_was_made() {
    let m = Maker::new(host());
    assert_eq!(m.way(true, false), None, "modules stay as they are");
    let none = std::ptr::null_mut();
    // SAFETY: a terminated list, no flags.
    unsafe { rt_gpu_hal::pn_hal_caps_off(c"shader_layer".as_ptr(), none, none, none, none) };
    assert_eq!(m.way(true, false), Some(rt_gpu_hal::LayerWay::Geometry));
}

#[test]
fn fs_nan_zero_gate_modes_and_keys() {
    let mut h = host();
    assert!(!h.fs_nan_zero_wanted(0xdead_beef));

    h.cfg.fs_nan_zero_mode = 1;
    assert!(h.fs_nan_zero_wanted(0xdead_beef));
    assert!(h.fs_nan_zero_wanted(0x1234));

    h.cfg.fs_nan_zero_mode = 2;
    h.cfg.fs_nan_zero_keys[0] = 0xaaaa_bbbb_cccc_dddd;
    h.cfg.fs_nan_zero_keys[1] = 0x1111_2222_3333_4444;
    h.cfg.fs_nan_zero_nkeys = 2;
    assert!(h.fs_nan_zero_wanted(0xaaaa_bbbb_cccc_dddd));
    assert!(h.fs_nan_zero_wanted(0x1111_2222_3333_4444));
    assert!(!h.fs_nan_zero_wanted(0x9999));

    h.cfg.fs_nan_zero_mode = 0;
    assert!(!h.fs_nan_zero_wanted(0xaaaa_bbbb_cccc_dddd));
}

#[test]
fn abi_compat_kind_numbers_match_c_header() {
    assert_eq!(TEX_DYN, 23);
    assert_eq!(SAMP_DYN, 24);
    assert_eq!(IMG_UBO, 25);
    assert_eq!(SAMP_RAW, 16);
}

fn half_shuffle_compute_form() -> Vec<u32> {
    let op = |opcode: u32, args: &[u32]| {
        let mut v = Vec::with_capacity(args.len() + 1);
        v.push((((args.len() + 1) as u32) << 16) | opcode);
        v.extend_from_slice(args);
        v
    };
    let mut w = vec![0x0723_0203, 0x0001_0300, 0, 20, 0];
    w.extend(op(17, &[1])); // OpCapability Shader
    w.extend(op(17, &[65])); // OpCapability GroupNonUniformShuffle
    w.extend(op(14, &[0, 1])); // OpMemoryModel Logical GLSL450
    w.extend(op(15, &[5, 11, 0x6e69_616d, 0, 7])); // OpEntryPoint GLCompute
    w.extend(op(16, &[11, 17, 64, 1, 1])); // LocalSize 64x1x1
    w.extend(op(71, &[7, 11, 41])); // BuiltIn SubgroupLocalInvocationId
    w.extend(op(19, &[1])); // void
    w.extend(op(33, &[2, 1])); // fn()
    w.extend(op(21, &[3, 32, 0])); // u32
    w.extend(op(22, &[4, 32])); // f32
    w.extend(op(32, &[5, 1, 3])); // ptr Input u32
    w.extend(op(59, &[5, 7, 1])); // lane var
    w.extend(op(43, &[3, 8, 3])); // Subgroup scope
    w.extend(op(43, &[3, 9, 0xffff_ffe0])); // half mask
    w.extend(op(43, &[3, 10, 7])); // k = 7
    w.extend(op(43, &[4, 12, 1.0f32.to_bits()])); // value
    w.extend(op(54, &[1, 11, 0, 2])); // OpFunction
    w.extend(op(248, &[13])); // OpLabel
    w.extend(op(61, &[3, 14, 7])); // OpLoad lane
    w.extend(op(199, &[3, 15, 14, 9])); // lane & 0xffffffe0
    w.extend(op(197, &[3, 16, 15, 10])); // (lane & ~31) | 7
    w.extend(op(345, &[4, 17, 8, 12, 16])); // OpGroupNonUniformShuffle
    w.extend(op(253, &[])); // OpReturn
    w.extend(op(56, &[])); // OpFunctionEnd
    w
}

fn count_spv_op(w: &[u32], opcode: u32) -> usize {
    let mut n = 0;
    let mut i = 5;
    while i < w.len() {
        let len = (w[i] >> 16) as usize;
        if (w[i] & 0xffff) == opcode {
            n += 1;
        }
        i += len;
    }
    n
}

#[test]
fn half_bcast_checks_effective_subgroup_size_and_library_lanes() {
    let lib = image(
        MS,
        F_SUBGROUP,
        Vec::new(),
        half_shuffle_compute_form(),
        &[BASE],
    );
    let recipe = PnModuleRecipe {
        kind: PN_MODULE_COMPUTE_FORM,
        ..Default::default()
    };
    let run = |m: &Maker| {
        m.words(&lib.shader(), &recipe, None, None)
            .words
            .unwrap()
            .unwrap()
    };

    // 1. Adreno 840 Turnip style: reports 128 (64-128), CS pinned to 64, 64-lane library -> RUNS.
    let mut h = host();
    h.defaults.half_bcast = true;
    (h.c.subgroup_size, h.c.subgroup_min, h.c.subgroup_max) = (128, 64, 128);
    (h.c.subgroup_stages, h.c.subgroup_req_stages) = (0x30, 0x30);
    h.cfg.subgroup_pin = 1;
    let m = Maker::new(h);
    m.library(64);
    assert_eq!(m.stages().pin[usize::from(CS)], 64);
    let out = run(&m);
    assert_eq!(count_spv_op(&out, 337), 2);
    assert_eq!(count_spv_op(&out, 345), 0);

    // 2. Reports 64 (32-64), CS pinned to 32, 32-lane library -> SKIPPED.
    let mut h = host();
    h.defaults.half_bcast = true;
    (h.c.subgroup_size, h.c.subgroup_min, h.c.subgroup_max) = (64, 32, 64);
    (h.c.subgroup_stages, h.c.subgroup_req_stages) = (0x30, 0x30);
    h.cfg.subgroup_pin = 1;
    let m = Maker::new(h);
    m.library(32);
    assert_eq!(m.stages().pin[usize::from(CS)], 32);
    let out = run(&m);
    assert_eq!(count_spv_op(&out, 337), 0);
    assert_eq!(count_spv_op(&out, 345), 1);

    // 3. Fixed 64 (pin = 0), 64-lane library -> RUNS.
    let mut h = host();
    h.defaults.half_bcast = true;
    (h.c.subgroup_size, h.c.subgroup_min, h.c.subgroup_max) = (64, 64, 64);
    let m = Maker::new(h);
    m.library(64);
    assert_eq!(m.stages().pin[usize::from(CS)], 0);
    let out = run(&m);
    assert_eq!(count_spv_op(&out, 337), 2);
    assert_eq!(count_spv_op(&out, 345), 0);

    // 3b. The same without ballot operations, which broadcasts need -> SKIPPED.
    let mut h = host();
    h.defaults.half_bcast = true;
    h.c.subgroup_ops &= !0x08;
    let m = Maker::new(h);
    m.library(64);
    let out = run(&m);
    assert_eq!(count_spv_op(&out, 337), 0);
    assert_eq!(count_spv_op(&out, 345), 1);

    // 4. 32-lane library even when CS pin is forced to 64 -> SKIPPED.
    let mut h = host();
    h.defaults.half_bcast = true;
    (h.c.subgroup_size, h.c.subgroup_min, h.c.subgroup_max) = (128, 64, 128);
    (h.c.subgroup_stages, h.c.subgroup_req_stages) = (0x30, 0x30);
    let m = Maker::new(h);
    {
        let mut plan = m.plan.lock().unwrap();
        plan.0 = Stages {
            lib_lanes: 32,
            pin: [0, 0, 0, 0, 0, 64, 0, 0],
            one: [false; 8],
        };
    }
    let out = run(&m);
    assert_eq!(count_spv_op(&out, 337), 0);
    assert_eq!(count_spv_op(&out, 345), 1);
}

#[test]
fn fadd_reduce_gate_respects_switch_stage_and_one_lane() {
    let op = |opcode: u32, args: &[u32]| {
        let mut v = Vec::with_capacity(args.len() + 1);
        v.push((((args.len() + 1) as u32) << 16) | opcode);
        v.extend_from_slice(args);
        v
    };
    let mut src = vec![0x0723_0203, 0x0001_0300, 0, 50, 0];
    src.extend(op(17, &[1])); // Shader
    src.extend(op(14, &[0, 1])); // Logical GLSL450
    src.extend(op(15, &[5, 1, 0x6e69_616d, 0, 16])); // GLCompute
    src.extend(op(16, &[1, 17, 64, 1, 1]));
    src.extend(op(71, &[10, 6, 4])); // ArrayStride 4
    src.extend(op(72, &[11, 0, 35, 0])); // Offset 0
    src.extend(op(71, &[11, 2])); // Block
    src.extend(op(71, &[15, 34, 0])); // DescriptorSet 0
    src.extend(op(71, &[15, 33, 0])); // Binding 0
    src.extend(op(71, &[16, 11, 28])); // GlobalInvocationId
    src.extend(op(19, &[2]));
    src.extend(op(33, &[3, 2]));
    src.extend(op(21, &[4, 32, 0]));
    src.extend(op(22, &[5, 32]));
    src.extend(op(23, &[6, 4, 3]));
    src.extend(op(32, &[7, 1, 6]));
    src.extend(op(32, &[8, 1, 4]));
    src.extend(op(32, &[9, 12, 4]));
    src.extend(op(29, &[10, 4]));
    src.extend(op(30, &[11, 10]));
    src.extend(op(32, &[12, 12, 11]));
    src.extend(op(59, &[12, 15, 12]));
    src.extend(op(59, &[7, 16, 1]));
    src.extend(op(43, &[4, 17, 0]));
    src.extend(op(43, &[4, 18, 1]));
    src.extend(op(43, &[4, 19, 0]));
    src.extend(op(43, &[5, 20, 1.0f32.to_bits()]));
    src.extend(op(20, &[21]));
    src.extend(op(54, &[2, 1, 0, 3]));
    src.extend(op(248, &[30]));
    src.extend(op(65, &[8, 31, 16, 17]));
    src.extend(op(61, &[4, 32, 31]));
    src.extend(op(65, &[9, 33, 15, 17, 32]));
    src.extend(op(227, &[4, 34, 33, 18, 19]));
    src.extend(op(249, &[35]));
    src.extend(op(248, &[35]));
    src.extend(op(245, &[4, 36, 34, 30, 40, 35]));
    src.extend(op(246, &[42, 35, 0]));
    src.extend(op(124, &[5, 37, 36]));
    src.extend(op(129, &[5, 38, 37, 20]));
    src.extend(op(124, &[4, 39, 38]));
    src.extend(op(230, &[4, 40, 33, 18, 19, 19, 39, 36]));
    src.extend(op(171, &[21, 41, 40, 36]));
    src.extend(op(250, &[41, 35, 42]));
    src.extend(op(248, &[42]));
    src.extend(op(253, &[]));
    src.extend(op(56, &[]));

    let lib = image(CS, 0, Vec::new(), src.clone(), &[BASE]);

    // Active when fadd_reduce is on and compute subgroups run natively.
    let on_out = base_words(&lib, |h| h.fadd_reduce = true);
    assert_eq!(count_spv_op(&on_out, 350), 1);
    assert_eq!(count_spv_op(&on_out, 333), 1);

    // Skipped when disabled (DM_VK_FADD_REDUCE=0).
    assert_eq!(base_words(&lib, |h| h.fadd_reduce = false), src);

    // Skipped when compute stage has no subgroups.
    assert_eq!(
        base_words(&lib, |h| {
            h.fadd_reduce = true;
            h.c.subgroup_stages = 0x10;
        }),
        src
    );

    // Skipped when compute stage runs one-lane subgroups.
    assert_eq!(
        base_words(&lib, |h| {
            h.fadd_reduce = true;
            (h.c.subgroup_size, h.c.subgroup_min, h.c.subgroup_max) = (16, 16, 16);
        }),
        src
    );
}

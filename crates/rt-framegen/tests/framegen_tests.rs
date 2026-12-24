// Peanuts Native — Frame Generation Unit & FFI Tests
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use core::ffi::CStr;
use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::process::Command;

use rt_framegen::{
    evaluate_readiness, extract_pe_shaders, pn_fg_evaluate_readiness, pn_fg_extract_pe_shaders,
    pn_fg_free_lossless_modules, pn_fg_free_shader_archive, pn_fg_load_lossless_dll,
    pn_fg_pacer_init, pn_fg_pacer_reset, pn_fg_pacer_step, pn_fg_pe_status_name,
    pn_fg_plan_lsfg_chain, pn_fg_readiness_name, pn_fg_validate_lossless_dll,
    pn_fg_validate_pe_bytes, required_shader_ids, validate_pe_bytes, PnFgPaceInput,
    PnFgPaceOutput, PnFgPacer, PnLsfgReadiness, PnLsfgReadinessInput, PnLsfgReadinessReport,
    PnLsfgShaderArchive, PnPeStatus, PnSlabPlanSummary, PnSlabPlacement, SlabPlanner,
    PN_LSFG_NATIVE_FP16_OFFSET, PN_LSFG_NMODULES,
};

fn find_cbindgen() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("CBINDGEN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    let exe = if cfg!(windows) {
        "cbindgen.exe"
    } else {
        "cbindgen"
    };
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join(exe);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    for home_var in ["CARGO_HOME", "USERPROFILE", "HOME"] {
        if let Ok(base) = std::env::var(home_var) {
            let cand = if home_var == "CARGO_HOME" {
                Path::new(&base).join("bin").join(exe)
            } else {
                Path::new(&base).join(".cargo").join("bin").join(exe)
            };
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

fn push_u16(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn make_spirv_with_bindings(pairs: &[(u32, u32)]) -> Vec<u8> {
    let mut words = vec![
        0x0723_0203u32,
        0x0001_0300,
        0,
        32,
        0,
    ];
    for (idx, &(set, binding)) in pairs.iter().enumerate() {
        let var_id = 10 + idx as u32;
        // OpDecorate <var_id> DescriptorSet <set>
        words.push((4 << 16) | 71);
        words.push(var_id);
        words.push(34);
        words.push(set);
        // OpDecorate <var_id> Binding <binding>
        words.push((4 << 16) | 71);
        words.push(var_id);
        words.push(33);
        words.push(binding);
    }
    // OpFunction (terminator for decoration scan)
    words.push((5 << 16) | 54);
    words.push(1);
    words.push(2);
    words.push(0);
    words.push(3);

    let mut bytes = Vec::with_capacity(words.len() * 4);
    for w in words {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    bytes
}

fn build_synthetic_pe(pe32_plus: bool, ids: &[u32]) -> Vec<u8> {
    let opt_magic: u16 = if pe32_plus { 0x020B } else { 0x010B };
    let dd_off: usize = if pe32_plus { 112 } else { 96 };
    let opt_size: usize = dd_off + 16 * 8;
    let pe_off = 0x80usize;
    let sec_tab_off = pe_off + 4 + 20 + opt_size;
    let rsrc_raw_off = 0x400usize;
    let rsrc_va = 0x2000u32;

    let mut img = vec![0u8; rsrc_raw_off];
    img[0] = b'M';
    img[1] = b'Z';
    img[0x3C..0x40].copy_from_slice(&(pe_off as u32).to_le_bytes());
    img[pe_off..pe_off + 4].copy_from_slice(&0x0000_4550u32.to_le_bytes());
    // COFF: 1 section, opt_size
    img[pe_off + 6..pe_off + 8].copy_from_slice(&1u16.to_le_bytes());
    img[pe_off + 20..pe_off + 22].copy_from_slice(&(opt_size as u16).to_le_bytes());
    let opt_start = pe_off + 24;
    img[opt_start..opt_start + 2].copy_from_slice(&opt_magic.to_le_bytes());
    // Resource data directory (index 2)
    let rsrc_dd = opt_start + dd_off + 2 * 8;
    img[rsrc_dd..rsrc_dd + 4].copy_from_slice(&rsrc_va.to_le_bytes());
    img[rsrc_dd + 4..rsrc_dd + 8].copy_from_slice(&0x1000u32.to_le_bytes());

    // .rsrc section header at sec_tab_off
    img[sec_tab_off..sec_tab_off + 5].copy_from_slice(b".rsrc");
    img[sec_tab_off + 8..sec_tab_off + 12].copy_from_slice(&0x40000u32.to_le_bytes()); // vsize
    img[sec_tab_off + 12..sec_tab_off + 16].copy_from_slice(&rsrc_va.to_le_bytes()); // va
    img[sec_tab_off + 16..sec_tab_off + 20].copy_from_slice(&0x40000u32.to_le_bytes()); // rsize
    img[sec_tab_off + 20..sec_tab_off + 24].copy_from_slice(&(rsrc_raw_off as u32).to_le_bytes());

    // Build .rsrc section: root dir (1 entry: type=10 RCDATA) -> name dir (N entries) -> lang dirs -> leaves + payloads
    let mut rsrc = Vec::new();
    let root_size = 16 + 8;
    let name_dir_off = root_size;
    let name_dir_size = 16 + ids.len() * 8;
    let lang_dirs_off = name_dir_off + name_dir_size;
    let lang_dir_size = 16 + 8;
    let leaves_off = lang_dirs_off + ids.len() * lang_dir_size;
    let leaf_size = 16;
    let payloads_off = leaves_off + ids.len() * leaf_size;

    // Root dir
    for _ in 0..6 {
        push_u16(&mut rsrc, 0);
    }
    push_u16(&mut rsrc, 0); // named
    push_u16(&mut rsrc, 1); // id count
    push_u32(&mut rsrc, 10); // RT_RCDATA
    push_u32(&mut rsrc, 0x8000_0000 | (name_dir_off as u32));

    // Name dir
    for _ in 0..6 {
        push_u16(&mut rsrc, 0);
    }
    push_u16(&mut rsrc, 0);
    push_u16(&mut rsrc, ids.len() as u16);
    for (idx, &id) in ids.iter().enumerate() {
        push_u32(&mut rsrc, id);
        push_u32(
            &mut rsrc,
            0x8000_0000 | ((lang_dirs_off + idx * lang_dir_size) as u32),
        );
    }

    // Lang dirs
    for idx in 0..ids.len() {
        for _ in 0..6 {
            push_u16(&mut rsrc, 0);
        }
        push_u16(&mut rsrc, 0);
        push_u16(&mut rsrc, 1);
        push_u32(&mut rsrc, 1033);
        push_u32(&mut rsrc, (leaves_off + idx * leaf_size) as u32);
    }

    // Collect payloads and emit leaves
    let mut blobs = Vec::with_capacity(ids.len());
    let mut cur_payload = payloads_off;
    for &id in ids {
        let spv = make_spirv_with_bindings(&[(1, 5), (0, 2), (0, 0)]);
        let sz = spv.len() as u32;
        push_u32(&mut rsrc, rsrc_va + cur_payload as u32); // RVA
        push_u32(&mut rsrc, sz);
        push_u32(&mut rsrc, 0);
        push_u32(&mut rsrc, id); // reserved
        cur_payload += spv.len();
        blobs.push(spv);
    }
    for spv in blobs {
        rsrc.extend_from_slice(&spv);
    }

    img.extend_from_slice(&rsrc);
    img
}

#[test]
fn readiness_allows_missing_null_descriptor_with_dummy_fallback() {
    let base = PnLsfgReadinessInput::default();
    let mut report = PnLsfgReadinessReport {
        status: PnLsfgReadiness::DisabledBuild,
        can_run: false,
        uses_dummy_descriptor: false,
        panel_capped_60hz: false,
    };

    let st = unsafe { pn_fg_evaluate_readiness(&base, &mut report) };
    assert_eq!(st, PnLsfgReadiness::Ready);
    assert!(report.can_run);
    assert!(!report.uses_dummy_descriptor);
    assert!(!report.panel_capped_60hz);

    // Mali without VK_EXT_robustness2 nullDescriptor MUST still be runnable via dummy fallback!
    let mali_no_null = PnLsfgReadinessInput {
        has_null_descriptor: false,
        panel_max_hz: 60,
        ..base
    };
    let r_mali = evaluate_readiness(&mali_no_null);
    assert_eq!(r_mali.status, PnLsfgReadiness::ReadyDummyDescFallback);
    assert!(r_mali.can_run);
    assert!(r_mali.uses_dummy_descriptor);
    assert!(r_mali.panel_capped_60hz);

    // Forced simulation via DM_VK_FORCE_NO_NULL_DESC path.
    let forced = PnLsfgReadinessInput {
        force_no_null_desc: true,
        ..base
    };
    assert_eq!(
        evaluate_readiness(&forced).status,
        PnLsfgReadiness::ReadyDummyDescFallback
    );

    // Missing capabilities map cleanly to structured variants.
    assert_eq!(
        evaluate_readiness(&PnLsfgReadinessInput {
            build_enabled: false,
            ..base
        })
        .status,
        PnLsfgReadiness::DisabledBuild
    );
    assert_eq!(
        evaluate_readiness(&PnLsfgReadinessInput {
            shader_float16: false,
            ..base
        })
        .status,
        PnLsfgReadiness::MissingFloat16
    );
    assert_eq!(
        evaluate_readiness(&PnLsfgReadinessInput {
            storage_rgba16f: false,
            ..base
        })
        .status,
        PnLsfgReadiness::MissingStorageFormat
    );
    assert_eq!(
        evaluate_readiness(&PnLsfgReadinessInput {
            linear_filter_r8: false,
            ..base
        })
        .status,
        PnLsfgReadiness::MissingLinearFilter
    );

    let name = unsafe { CStr::from_ptr(pn_fg_readiness_name(PnLsfgReadiness::ReadyDummyDescFallback)) };
    assert_eq!(name.to_str().unwrap(), "ReadyDummyDescFallback");

    // the largest groups of LSFG 3.1's programs
    let mut small = PnLsfgReadinessInput {
        group_threads: 512,
        ..PnLsfgReadinessInput::default()
    };
    assert_eq!(evaluate_readiness(&small).status, PnLsfgReadiness::SmallGroups);
    assert!(!evaluate_readiness(&small).can_run);
    small.group_threads = 1024;
    assert!(evaluate_readiness(&small).can_run);
}

#[test]
fn slab_planner_aliases_chain_into_three_slabs_without_live_overlap() {
    let specs = SlabPlanner::build_lsfg_specs(1280, 720, 0.75, 4096);
    assert!(specs.len() >= 150 && specs.len() <= 192);
    let (summary, placements) = SlabPlanner::plan(&specs);

    assert_eq!(summary.slab_count, 3);
    assert_eq!(summary.total_images as usize, specs.len());
    assert!(summary.allocation_reduction_pct > 95.0);
    assert!(
        summary.aliased_bytes < summary.unaliased_bytes,
        "expected transient lifetime aliasing to reduce total slab bytes: aliased={} unaliased={}",
        summary.aliased_bytes,
        summary.unaliased_bytes
    );

    // Verify zero memory overlaps among simultaneously live images in each slab.
    for i in 0..placements.len() {
        for j in (i + 1)..placements.len() {
            let a = placements[i];
            let b = placements[j];
            if a.slab_index != b.slab_index {
                continue;
            }
            let live_overlap = a.persistent
                || b.persistent
                || (a.first_pass <= b.last_pass && b.first_pass <= a.last_pass);
            if live_overlap {
                let mem_overlap = a.offset < b.offset + b.size && b.offset < a.offset + a.size;
                assert!(
                    !mem_overlap,
                    "live overlap collision in slab {} between id={} [{}, {}]@{}+{} and id={} [{}, {}]@{}+{}",
                    a.slab_index,
                    a.id,
                    a.first_pass,
                    a.last_pass,
                    a.offset,
                    a.size,
                    b.id,
                    b.first_pass,
                    b.last_pass,
                    b.offset,
                    b.size
                );
            }
        }
    }

    // FFI round-trip check.
    let mut ffi_summary = PnSlabPlanSummary {
        slab_count: 0,
        slab_sizes: [0; 3],
        total_images: 0,
        unaliased_bytes: 0,
        aliased_bytes: 0,
        saved_bytes: 0,
        allocation_reduction_pct: 0.0,
    };
    let mut ffi_placements = vec![
        PnSlabPlacement {
            id: 0,
            slab_index: 0,
            offset: 0,
            size: 0,
            first_pass: 0,
            last_pass: 0,
            persistent: false,
        };
        200
    ];
    let n = unsafe {
        pn_fg_plan_lsfg_chain(
            1280,
            720,
            0.75,
            4096,
            &mut ffi_summary,
            ffi_placements.as_mut_ptr(),
            ffi_placements.len(),
        )
    };
    assert_eq!(n, placements.len());
    assert_eq!(ffi_summary.slab_count, summary.slab_count);
    assert_eq!(ffi_summary.aliased_bytes, summary.aliased_bytes);
}

#[test]
fn closed_loop_pacer_warmups_caps_and_backpressure() {
    let mut pacer = PnFgPacer::new();
    unsafe { pn_fg_pacer_init(&mut pacer) };

    // Simulate steady 30 fps game frames on a 120 Hz panel with 2x fixed multiplier.
    let mut t = 10.0;
    let mut generated = 0usize;
    let mut last_out = PnFgPaceOutput::default();
    for _ in 0..50 {
        t += 1.0 / 30.0;
        let inp = PnFgPaceInput {
            capacity: 3,
            multiplier: 2,
            target_rate: 0,
            period_s: 1.0 / 30.0,
            refresh_ns: 8_333_333, // 120 Hz
            now_s: t,
            acq_s: 0.001,
            game_wait_s: 0.010,
        };
        assert!(unsafe { pn_fg_pacer_step(&mut pacer, &inp, &mut last_out) });
        if last_out.ng > 0 {
            generated += last_out.ng;
        }
    }
    assert!(generated > 0, "expected steady 30fps on 120Hz to generate frames");
    assert!(!last_out.capped);
    assert!((last_out.hold_s - (1.0 / 60.0)).abs() < 0.002);

    // 60 Hz panel cap must stop generation for a 60 fps game.
    unsafe { pn_fg_pacer_reset(&mut pacer) };
    t = 50.0;
    let mut any_cap = false;
    for _ in 0..80 {
        t += 1.0 / 60.0;
        let inp = PnFgPaceInput {
            capacity: 3,
            multiplier: 2,
            target_rate: 0,
            period_s: 1.0 / 60.0,
            refresh_ns: 16_666_667, // 60 Hz
            now_s: t,
            acq_s: 0.001,
            game_wait_s: 0.010,
        };
        let out = pacer.step(&inp);
        assert_eq!(out.ng, 0);
        if out.capped {
            any_cap = true;
        }
    }
    assert!(any_cap, "expected 60 Hz panel cap to report capped");
}

#[test]
fn lossless_pe_parses_pe32_and_pe32_plus_and_rejects_malformed_inputs() {
    let required_res_ids: Vec<u32> = required_shader_ids()
        .iter()
        .map(|id| id + PN_LSFG_NATIVE_FP16_OFFSET)
        .collect();

    for pe32_plus in [false, true] {
        let pe = build_synthetic_pe(pe32_plus, &required_res_ids);
        assert_eq!(validate_pe_bytes(&pe), PnPeStatus::Ok);
        assert_eq!(
            unsafe { pn_fg_validate_pe_bytes(pe.as_ptr(), pe.len()) },
            PnPeStatus::Ok
        );

        let extracted = extract_pe_shaders(&pe).expect("valid PE should extract 25 modules");
        assert_eq!(extracted.len(), PN_LSFG_NMODULES);
        // Verify bindings were renumbered (set 0 binding 0 -> 0, set 0 binding 2 -> 1, set 1 binding 5 -> 2).
        let words = &extracted[0].1;
        // Word layout: header(5) + 6 OpDecorate(4 words each)
        assert_eq!(words[5 + 7], 2); // set 1 binding 5 became 2
        assert_eq!(words[5 + 15], 1); // set 0 binding 2 became 1
        assert_eq!(words[5 + 23], 0); // set 0 binding 0 became 0

        let mut archive = PnLsfgShaderArchive::default();
        assert_eq!(
            unsafe { pn_fg_extract_pe_shaders(pe.as_ptr(), pe.len(), &mut archive) },
            PnPeStatus::Ok
        );
        assert_eq!(archive.count as usize, PN_LSFG_NMODULES);
        unsafe { pn_fg_free_shader_archive(&mut archive) };
        assert_eq!(archive.count, 0);
    }

    // Missing one shader -> MissingShaders.
    let incomplete = build_synthetic_pe(true, &required_res_ids[..required_res_ids.len() - 1]);
    assert_eq!(validate_pe_bytes(&incomplete), PnPeStatus::MissingShaders);

    // Malformed / truncated / adversarial inputs never panic.
    assert_eq!(validate_pe_bytes(&[]), PnPeStatus::NotPe);
    assert_eq!(validate_pe_bytes(b"MZ\x00\x00"), PnPeStatus::NotPe);
    let mut bad_lfanew = vec![0u8; 256];
    bad_lfanew[0] = b'M';
    bad_lfanew[1] = b'Z';
    bad_lfanew[0x3C..0x40].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    assert_eq!(validate_pe_bytes(&bad_lfanew), PnPeStatus::NotPe);

    assert_eq!(
        unsafe { pn_fg_validate_pe_bytes(core::ptr::null(), 0) },
        PnPeStatus::Unreadable
    );
    let st_name = unsafe { CStr::from_ptr(pn_fg_pe_status_name(PnPeStatus::NotPe)) };
    assert_eq!(st_name.to_str().unwrap(), "not a Windows DLL (PE image)");
}

#[test]
fn lossless_dll_path_ffi_validates_loads_and_frees_safely() {
    let required_res_ids: Vec<u32> = required_shader_ids()
        .iter()
        .map(|id| id + PN_LSFG_NATIVE_FP16_OFFSET)
        .collect();
    let pe = build_synthetic_pe(true, &required_res_ids);
    let tmp_dir = std::env::temp_dir().join(format!("pn-fg-dll-test-{}", std::process::id()));
    std::fs::create_dir_all(&tmp_dir).unwrap();

    let dll_path = tmp_dir.join("Lossless.dll");
    std::fs::write(&dll_path, &pe).unwrap();
    let c_path = CString::new(dll_path.to_string_lossy().as_bytes()).unwrap();

    assert_eq!(
        unsafe { pn_fg_validate_lossless_dll(c_path.as_ptr()) },
        PnPeStatus::Ok
    );

    let mut arch = PnLsfgShaderArchive::default();
    assert_eq!(
        unsafe { pn_fg_load_lossless_dll(c_path.as_ptr(), &mut arch) },
        PnPeStatus::Ok
    );
    assert_eq!(arch.count as usize, PN_LSFG_NMODULES);
    let expected_ids = required_shader_ids();
    for (idx, &expected_id) in expected_ids.iter().enumerate() {
        let m = arch.modules[idx];
        assert_eq!(m.id, expected_id);
        assert!(m.nwords >= 5);
        assert!(!m.words.is_null());
        let words = unsafe { core::slice::from_raw_parts(m.words, m.nwords as usize) };
        assert_eq!(words[5 + 7], 2);
        assert_eq!(words[5 + 15], 1);
        assert_eq!(words[5 + 23], 0);
    }
    unsafe { pn_fg_free_lossless_modules(&mut arch) };
    assert_eq!(arch.count, 0);

    // Missing path -> NotInstalled, null -> NotInstalled, empty file -> Unreadable, garbage -> NotPe.
    let missing_path = CString::new(tmp_dir.join("missing.dll").to_string_lossy().as_bytes()).unwrap();
    assert_eq!(
        unsafe { pn_fg_validate_lossless_dll(missing_path.as_ptr()) },
        PnPeStatus::NotInstalled
    );
    assert_eq!(
        unsafe { pn_fg_load_lossless_dll(missing_path.as_ptr(), &mut arch) },
        PnPeStatus::NotInstalled
    );
    assert_eq!(
        unsafe { pn_fg_validate_lossless_dll(core::ptr::null()) },
        PnPeStatus::NotInstalled
    );

    let empty_path = tmp_dir.join("empty.dll");
    std::fs::write(&empty_path, b"").unwrap();
    let c_empty = CString::new(empty_path.to_string_lossy().as_bytes()).unwrap();
    assert_eq!(
        unsafe { pn_fg_validate_lossless_dll(c_empty.as_ptr()) },
        PnPeStatus::Unreadable
    );

    let bad_path = tmp_dir.join("bad.dll");
    std::fs::write(&bad_path, b"not-a-pe").unwrap();
    let c_bad = CString::new(bad_path.to_string_lossy().as_bytes()).unwrap();
    assert_eq!(
        unsafe { pn_fg_validate_lossless_dll(c_bad.as_ptr()) },
        PnPeStatus::NotPe
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn checked_in_header_matches_cbindgen() {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo_root = crate_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("crates/rt-framegen lives two levels below repo root");
    let header_path = repo_root.join("engine").join("include").join("pn_framegen.h");
    assert!(
        header_path.is_file(),
        "missing checked-in header at {}",
        header_path.display()
    );

    let Some(cbindgen_bin) = find_cbindgen() else {
        if std::env::var("CI").is_ok() {
            panic!("cbindgen binary must be installed in CI to verify header parity");
        }
        eprintln!("skipping checked_in_header_matches_cbindgen: cbindgen not found locally");
        return;
    };
    let output = Command::new(cbindgen_bin)
        .arg("--config")
        .arg(crate_dir.join("cbindgen.toml"))
        .arg("--crate")
        .arg("rt-framegen")
        .arg(crate_dir)
        .output()
        .expect("failed to invoke cbindgen");
    assert!(
        output.status.success(),
        "cbindgen failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let generated = String::from_utf8(output.stdout)
        .expect("cbindgen output must be UTF-8")
        .replace("\r\n", "\n");
    let checked_in = std::fs::read_to_string(&header_path).expect("read pn_framegen.h");
    assert!(
        !checked_in.contains('\r'),
        "pn_framegen.h must use LF line endings"
    );
    assert_eq!(
        checked_in, generated,
        "engine/include/pn_framegen.h is out of date; regenerate with cbindgen"
    );
}

/// The generated frames after each of a run of game frames, given their times in ms.
fn paced(target_rate: i32, frames: &[f64]) -> Vec<usize> {
    let (mut pacer, mut now_s) = (PnFgPacer::new(), 10.0);
    frames
        .iter()
        .map(|ms| {
            now_s += ms / 1000.0;
            let input = PnFgPaceInput {
                capacity: 3,
                multiplier: 2,
                target_rate,
                period_s: 1.0 / 30.0,
                refresh_ns: 8_333_333,
                now_s,
                acq_s: 0.001,
                game_wait_s: 0.010,
            };
            pacer.step(&input).ng
        })
        .collect()
}

#[test]
fn a_hitch_costs_a_fixed_multiplier_two_frames() {
    const EVEN: f64 = 1000.0 / 30.0;
    let mut frames = vec![EVEN; 60];
    // one long frame, two in a row, and one with a late frame's quick successor
    frames[20] = 150.0;
    frames[30] = 110.0;
    frames[31] = 700.0;
    frames[45] = 101.0;
    frames[46] = 12.0;
    let without: Vec<usize> = (10..60).filter(|&i| paced(0, &frames)[i] == 0).collect();
    assert_eq!(without, [20, 21, 30, 31, 32, 45, 46]);
    // a loading screen has none
    let loading = [[EVEN, 120.0]; 30].concat();
    assert!(paced(0, &loading)[10..].iter().all(|&n| n == 0));
    // a target rate tries its steps again only after a second of even play
    let tried = paced(60, &[vec![EVEN; 90], vec![150.0], vec![EVEN; 60]].concat());
    assert!(tried[80..90].iter().any(|&n| n > 0));
    assert!(tried[90..119].iter().all(|&n| n == 0), "{tried:?}");
}

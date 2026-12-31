// SPDX-License-Identifier: GPL-3.0-only
//
// PhyreEngine effects: loose, and in `kit!` archives of a folder, a RomFS image and a .nup. Synthetic data only.

use std::io::Cursor;
use std::path::PathBuf;

use archives::nup::{NupBuildPackage, NupPackageKind, NupReader, NupSubtree, build_nup};
use archives::phyre_kit::build_kit;
use archives::romfs::{RomFsReader, build_romfs};
use shader_split::synth::{build_glslc_single, build_nvn_ctl, build_nvn_gfx_code};
use shader_split::{
    DEFAULT_MAX_BLOB_BYTES, ShaderCollector, ShaderStage, SplitConfig, SplitError, scan_blob,
    scan_directory, scan_nup_subtree, scan_switch_romfs,
};

const CLASS: &[u8] = b"PVertexShaderProgramBindingNVN";

/// The code of a program, then its control section.
fn program(stage: ShaderStage, seed: u32) -> Vec<u8> {
    let (mut d, group, id) = match stage {
        ShaderStage::Cs => (
            [seed, 1, 2, 3].map(u32::to_le_bytes).concat().repeat(16),
            Some([8, 8, 1]),
            5u32,
        ),
        s => (
            build_nvn_gfx_code(s, 0, &[seed]),
            None,
            u32::from(s == ShaderStage::Ps),
        ),
    };
    let mut ctl = build_nvn_ctl(d.len() as u32, group, 0, seed);
    ctl[0x714..0x718].copy_from_slice(&id.to_le_bytes());
    d.extend(ctl);
    d
}

/// An effect of 150 KB with a vertex, a pixel and a compute program at odd offsets.
fn effect(seed: u32) -> Vec<u8> {
    let mut d = b"RYHP".to_vec();
    d.extend([0; 60]);
    d.extend(CLASS);
    d.extend((0..150_001u32).map(|i| (i / 5) as u8 & 0x7f));
    for (i, s) in [ShaderStage::Vs, ShaderStage::Cs, ShaderStage::Ps]
        .into_iter()
        .enumerate()
    {
        d.extend(program(s, seed + i as u32));
        d.push(0);
    }
    d
}

fn found(out: &ShaderCollector) -> Vec<(String, ShaderStage)> {
    let mut v: Vec<_> = out
        .unique_shaders()
        .values()
        .map(|s| (s.source.clone(), s.stage))
        .collect();
    v.sort();
    v
}

fn collector() -> ShaderCollector {
    ShaderCollector::new(SplitConfig::default())
}

/// A RomFS with an archive of two parts, one loose effect and a numbered file that is no part.
fn files() -> Vec<(String, Vec<u8>)> {
    let texture = [
        b"RYHP".as_slice(),
        &[1; 250_000],
        &program(ShaderStage::Vs, 90),
    ]
    .concat();
    let (index, parts) = build_kit(&[
        &[
            (1, b"{}", false),
            (2, &effect(10), true),
            (3, &texture, false),
        ],
        &[(4, &effect(20), false)],
    ]);
    let mut v = vec![
        ("Kits/Data.kit".to_string(), index),
        ("loose/a.fx.phyre".to_string(), effect(30)),
        ("log.1".to_string(), b"text".to_vec()),
    ];
    v.extend(
        parts
            .into_iter()
            .enumerate()
            .map(|(i, p)| (format!("Kits/Data.kit.{i}"), p)),
    );
    v.sort();
    v
}

fn check_all(out: &ShaderCollector) {
    let got = found(out);
    assert_eq!(got.len(), 9, "{got:?}");
    for (from, n) in [
        ("/Kits/Data.kit#KIT@00000002#PHYRE@0x", 3),
        ("/Kits/Data.kit#KIT@00000004#PHYRE@0x", 3),
        ("/loose/a.fx.phyre#PHYRE@0x", 3),
    ] {
        let mut stages: Vec<_> = got
            .iter()
            .filter(|g| g.0.starts_with(from))
            .map(|g| g.1)
            .collect();
        stages.sort();
        assert_eq!(stages.len(), n, "{from}");
        assert_eq!(stages, [ShaderStage::Vs, ShaderStage::Ps, ShaderStage::Cs]);
    }
}

fn temp(tag: &str, files: &[(String, Vec<u8>)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("peanuts_phyre_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (rel, data) in files {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, data).unwrap();
    }
    dir
}

#[test]
fn a_folder_a_romfs_and_a_nup_give_the_same_programs() {
    let files = files();
    let refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(r, d)| (r.as_str(), d.as_slice()))
        .collect();

    let dir = temp("same", &files);
    let mut out = collector();
    scan_directory(&dir, &mut out, DEFAULT_MAX_BLOB_BYTES).unwrap();
    check_all(&out);
    let want = found(&out);
    let _ = std::fs::remove_dir_all(&dir);

    let mut out = collector();
    scan_switch_romfs(
        &mut RomFsReader::open(Cursor::new(build_romfs(&refs))).unwrap(),
        &mut out,
        DEFAULT_MAX_BLOB_BYTES,
    )
    .unwrap();
    assert_eq!(found(&out), want);

    let image = build_nup(&[NupBuildPackage {
        title_id: 1,
        version: 0,
        kind: NupPackageKind::Base,
        flags: 0,
        exefs: &[],
        romfs: &refs,
    }]);
    let mut nup = NupReader::open(Cursor::new(image)).unwrap();
    let pkg = nup.packages()[0].clone();
    // A part and the texture in it are over the limit, no effect is: parts are streamed, and what is no effect is not decoded.
    const LIMIT: usize = 200_000;
    assert!(
        effect(0).len() < LIMIT
            && files
                .iter()
                .any(|f| f.0.ends_with(".kit.0") && f.1.len() > LIMIT)
    );
    let mut out = collector();
    scan_nup_subtree(&mut nup, &pkg, NupSubtree::Romfs, &mut out, LIMIT).unwrap();
    assert_eq!(found(&out), want);
}

#[test]
fn a_missing_part_or_index_is_reported() {
    let all = files();
    let without = |name: &str| {
        let left: Vec<_> = all.iter().filter(|f| f.0 != name).cloned().collect();
        let dir = temp(&name.replace(['/', '.'], "_"), &left);
        let r = scan_directory(&dir, &mut collector(), DEFAULT_MAX_BLOB_BYTES);
        let _ = std::fs::remove_dir_all(&dir);
        r
    };
    let text = |r: Result<(), SplitError>| r.unwrap_err().to_string();
    assert!(text(without("Kits/Data.kit.1")).contains("part 1"));
    assert!(text(without("Kits/Data.kit.0")).contains("no parts"));
}

#[test]
fn an_effect_with_glslc_outputs_is_still_read_as_those() {
    let code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[7]);
    let glslc = build_glslc_single(&build_nvn_ctl(code.len() as u32, None, 0, 7), &code);
    let mut out = collector();
    scan_blob(
        &[b"RYHP".as_slice(), &[0; 60], &glslc].concat(),
        "/a.phyre",
        &mut out,
    )
    .unwrap();
    let got = found(&out);
    assert_eq!(got.len(), 1);
    assert!(got[0].0.contains("#GLSLC@"), "{got:?}");
}

#[test]
fn damaged_programs_are_left_out() {
    let whole = program(ShaderStage::Vs, 1);
    let at = whole.len() - 0x880.min(whole.len());
    for (cut, name) in [
        (&whole[..whole.len() - 1], "short control"),
        (&whole[1..], "short code"),
        (&whole[at..], "no code"),
    ] {
        let mut out = collector();
        scan_blob(&[b"RYHP".as_slice(), cut].concat(), "/a.phyre", &mut out).unwrap();
        assert!(found(&out).is_empty(), "{name}");
    }
}

#[test]
fn overlapping_program_is_skipped_without_losing_the_next() {
    use shader_split::extract::phyre::extract_phyre;
    let mut d = program(ShaderStage::Cs, 1);
    let mut overlap = program(ShaderStage::Cs, 2);
    // The second program claims the last byte of the first control section.
    overlap[256 + 0x704..256 + 0x708].copy_from_slice(&257u32.to_le_bytes());
    d.extend(overlap);
    d.extend(program(ShaderStage::Cs, 3));
    let shaders = extract_phyre(&d, "effect");
    assert_eq!(shaders.len(), 2);
    assert_eq!(shaders[0].code[0], 1);
    assert_eq!(shaders[1].code[0], 3);
}

#[test]
fn repeated_kit_offsets_exhaust_the_part_budget_even_for_non_effects() {
    use shader_split::NEST_DEPTH_LIMIT;
    use shader_split::extract::phyre::KitScan;
    let files = vec![(1, b"texture".as_slice(), false); NEST_DEPTH_LIMIT + 1];
    let (mut index, _) = build_kit(&[&files]);
    let end = index.len() - 4;
    for record in index[..end].rchunks_exact_mut(0x38).take(files.len()) {
        record[10..14].fill(0);
    }
    let mut kit = KitScan::new(&index, "archive").unwrap();
    let mut part = Cursor::new(b"texture");
    let err = kit
        .scan_part(0, &mut part, 7, &mut collector(), DEFAULT_MAX_BLOB_BYTES)
        .unwrap_err();
    assert!(err.to_string().contains("scan budget"));
}

#[test]
fn compressed_effects_share_the_decoded_budget() {
    use shader_split::extract::phyre::KitScan;
    let mut effect = b"RYHP".to_vec();
    effect.extend(CLASS);
    effect.resize(128 * 1024, 0);
    let (index, parts) = build_kit(&[&[(1, &effect, true)], &[(2, &effect, true)]]);
    for limit in [effect.len(), 2 * effect.len()] {
        let mut kit = KitScan::new(&index, "archive").unwrap();
        for (i, part) in parts.iter().enumerate() {
            let result = kit.scan_part(
                i as u32,
                &mut Cursor::new(part),
                part.len() as u64,
                &mut collector(),
                limit,
            );
            assert_eq!(result.is_ok(), i == 0 || limit == 2 * effect.len());
        }
    }
}

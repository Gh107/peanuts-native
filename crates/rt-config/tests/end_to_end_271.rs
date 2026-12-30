// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

use std::collections::HashMap;
use std::path::PathBuf;

use pnk_profile::{convert_game_tsv, serialize_runtime_toml};
use rt_config::{
    PnConfigStrTable, PnEngineConfig, PnEngineFamily, PnLiveControls, PnOpModePolicy,
    PnPresentIntervalPolicy, PnTexUploadTrackPolicy,
};

fn extract_tsv_env_pairs(tsv: &str) -> HashMap<String, String> {
    let mut env = HashMap::new();
    for raw in tsv.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut cols = line.split('\t');
        let Some(key) = cols.next().map(str::trim) else {
            continue;
        };
        let Some(val) = cols.next().map(str::trim) else {
            continue;
        };
        if key.starts_with("DM_") || key.starts_with("PN_") {
            env.insert(key.to_owned(), val.to_owned());
        } else if key == "env"
            && let Some((ek, ev)) = val.split_once('=')
        {
            env.insert(ek.trim().to_owned(), ev.trim().to_owned());
        }
    }
    env
}

/// Profiles whose `game.tsv` uses a key the pinned `pnk-profile` converter does not know yet (game id, key).
/// Each entry must still be refused; once the converter learns the key, the entry has to go.
const KNOWN_CONVERT_GAPS: &[(&str, &str)] = &[("0100000000010000", "code_word")];

#[test]
fn all_271_game_tsvs_convert_serialize_and_load_into_rt_config() {
    let games_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("games");
    assert!(
        games_dir.is_dir(),
        "games dir not found: {}",
        games_dir.display()
    );

    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&games_dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir() && p.join("game.tsv").is_file())
        .collect();
    dirs.sort();
    assert_eq!(
        dirs.len(),
        282,
        "expected 282 game profiles, found {}",
        dirs.len()
    );

    let mut failures = Vec::new();
    let mut saw_handheld = 0usize;
    let mut saw_display_interval = 0usize;
    let mut saw_flush_and_dirty = 0usize;
    let mut saw_39bit = 0usize;
    let mut saw_step_elapsed = 0usize;
    let mut simulated_tsv_env_games = 0usize;

    for dir in &dirs {
        let game_id = dir.file_name().unwrap().to_string_lossy().to_string();
        let bytes = std::fs::read(dir.join("game.tsv")).unwrap();
        let gap = KNOWN_CONVERT_GAPS.iter().find(|(id, _)| *id == game_id);
        let conv = match (convert_game_tsv(&game_id, &bytes), gap) {
            (Ok(_), Some((_, key))) => {
                failures.push(format!(
                    "{game_id}: converts now: remove it ({key}) from KNOWN_CONVERT_GAPS"
                ));
                continue;
            }
            (Ok(c), None) => c,
            (Err(e), Some((_, key))) if e.to_string().contains(key) => continue,
            (Err(e), _) => {
                failures.push(format!("{game_id}: convert: {e}"));
                continue;
            }
        };
        let toml_str = match serialize_runtime_toml(&conv.runtime) {
            Ok(s) => s,
            Err(e) => {
                failures.push(format!("{game_id}: serialize: {e}"));
                continue;
            }
        };
        match PnEngineConfig::from_runtime_toml(&toml_str) {
            Ok(mut cfg) => {
                assert_ne!(
                    cfg.identity.title_id, 0,
                    "{game_id}: expected non-zero title_id in PnEngineConfig"
                );
                // Battle 1 default/sentinel/zero-debug invariants on clean profile load.
                assert_eq!(cfg.debug.flags, 0, "{game_id}: expected zero debug.flags");
                assert!(
                    !cfg.debug.any_active,
                    "{game_id}: expected !debug.any_active"
                );
                assert!(
                    cfg.is_zero_idle_cost(),
                    "{game_id}: expected zero idle cost"
                );
                assert_eq!(cfg.dev.auto_env_set_mask, 0, "{game_id}: auto_env_set_mask");
                assert!(
                    cfg.dev.gpl,
                    "{game_id}: expected dev.gpl enabled by default"
                );
                assert_eq!(cfg.dev.memlog_mb, 512, "{game_id}: dev.memlog_mb");
                assert_eq!(cfg.dev.desc_lock, -1, "{game_id}: dev.desc_lock sentinel");
                assert_eq!(cfg.dev.mesh, -1, "{game_id}: dev.mesh sentinel");
                assert_eq!(cfg.pso.prewarm, -1, "{game_id}: pso.prewarm sentinel");
                assert_eq!(
                    cfg.pso.pcache_keep_pct, 50,
                    "{game_id}: pso.pcache_keep_pct"
                );
                assert_eq!(
                    cfg.present.test_hang_at, 600,
                    "{game_id}: present.test_hang_at"
                );
                assert_eq!(
                    cfg.draw.classic_rp, -1,
                    "{game_id}: draw.classic_rp sentinel"
                );
                assert_eq!(
                    cfg.draw.shared_spill_mb, 16,
                    "{game_id}: draw.shared_spill_mb"
                );
                assert_eq!(cfg.tex.samp_slots, 32768, "{game_id}: tex.samp_slots");
                assert_eq!(
                    cfg.tex.sparse_plain_all, -1,
                    "{game_id}: tex.sparse_plain_all"
                );

                // Verify profile-derived env switch simulation against PnEngineConfig, PnLiveControls, and PnConfigStrTable.
                let tsv_text = String::from_utf8_lossy(&bytes);
                let mut tsv_env = extract_tsv_env_pairs(&tsv_text);
                if !tsv_env.is_empty() {
                    simulated_tsv_env_games += 1;
                }
                tsv_env
                    .entry("DM_FPS_LIMIT".to_owned())
                    .or_insert_with(|| cfg.pacing.fps_limit.to_string());
                tsv_env
                    .entry("DM_FPS_TARGET".to_owned())
                    .or_insert_with(|| cfg.pacing.fps_target.to_string());
                let lookup = |k: &str| tsv_env.get(k).cloned();
                cfg.apply_env_with(lookup);
                let _live = PnLiveControls::from_env_with(lookup);
                let _str_tbl = PnConfigStrTable::from_env_with(lookup);

                if cfg.display.op_mode == PnOpModePolicy::Handheld {
                    saw_handheld += 1;
                }
                if cfg.pacing.present_interval == PnPresentIntervalPolicy::Display {
                    saw_display_interval += 1;
                }
                if cfg.gpu.tex_upload_track == PnTexUploadTrackPolicy::FlushAndDirty {
                    saw_flush_and_dirty += 1;
                }
                if cfg.memory.address_space_bits == 39 {
                    saw_39bit += 1;
                }
                if cfg.pacing.fps_step_elapsed {
                    saw_step_elapsed += 1;
                }
                if game_id == "0100000000010000" {
                    assert_eq!(cfg.identity.engine_family, PnEngineFamily::NintendoSead);
                }
            }
            Err(e) => failures.push(format!("{game_id}: from_runtime_toml: {e}")),
        }
    }

    assert!(
        failures.is_empty(),
        "cross-crate 271-game failures: {failures:?}"
    );
    assert!(
        saw_handheld > 0,
        "expected at least one handheld op_mode game"
    );
    assert!(
        saw_display_interval > 0,
        "expected at least one display present_interval game"
    );
    assert!(
        saw_flush_and_dirty > 0,
        "expected at least one flush_and_dirty game"
    );
    assert!(
        saw_39bit > 0,
        "expected at least one 39-bit address space game"
    );
    assert!(
        saw_step_elapsed > 0,
        "expected at least one fps_step_elapsed game"
    );
    let _ = simulated_tsv_env_games;
}

/// `tail_declared_sizes on` and `tail_release on` of a `game.tsv` reach the engine's configuration, through a `runtime.toml` that
/// is read and written again.
#[test]
fn a_kits_tail_keys_reach_the_configuration() {
    let tsv = "title_id\t010000000000BEEF\nprogram_id\t010000000000BEEF\nname\tSynthetic Game\n";
    let load = |toml: &str| {
        let draw = PnEngineConfig::from_runtime_toml(toml).unwrap().draw;
        (draw.tail_declared_sizes, draw.tail_release)
    };
    for (rows, want) in [
        ("", (false, false)),
        ("tail_declared_sizes\ton\n", (true, false)),
        ("tail_release\ton\n", (false, true)),
        ("tail_declared_sizes\ton\ntail_release\ton\n", (true, true)),
    ] {
        let runtime = convert_game_tsv("010000000000BEEF", format!("{tsv}{rows}").as_bytes())
            .unwrap()
            .runtime;
        let toml = serialize_runtime_toml(&runtime).unwrap();
        let again = pnk_profile::parse_runtime_toml(toml.as_bytes()).unwrap();
        assert_eq!(load(&serialize_runtime_toml(&again).unwrap()), want);
    }
}

/// Switch 2 kit fields added in `pnk-crates` `12cadd3` (`shader_hints`, `resolution_presets`,
/// `romfs_substitute`, multi-action `recommend`, `feature.*` predicates, and `option value=`)
/// round-trip through `pnk_profile::parse_runtime_toml`, and `PnEngineConfig::from_runtime_toml`
/// accepts the resulting TOML without error.
#[test]
fn switch2_profile_fields_round_trip_and_load_without_error() {
    let tid = "010000000000BEEF";
    let tsv = concat!(
        "title_id\t010000000000BEEF\n",
        "program_id\t010000000000BEEF\n",
        "name\tSynthetic Switch 2 Game\n",
        "romfs_substitute\tTex/a.bntx.zs\tTex/b.bntx.zs\n",
        "graphics_scale\t1920x1080\t0\thandheld\n",
        "graphics_scale\t1280x720\t2\thandheld\n",
        "scene_scale_palette\tPack/Bootup.pack.zs\tModelParam\t0.75,0.5\n",
        "scene_output\t1920x1080\t1920x1080\tmeasured\n",
        "res_preset\tquality\t1920x1080\tdefault\tQuality\n",
        "res_preset\tperf\t1280x720\tfixed:540\tPerformance\n",
        "res_preset_from\told-perf\tperf\n",
        "scene_scale\t720p\t0.6667\tfixed\tFixed 0.6667\n",
        "fs_nan_zero\t0123456789abcdef\n",
        "skip_layers\tfedcba9876543210\n",
        "mesh_occlusion\t0011223344556677\n",
        "mesh_prepass_cut\t1111222233334444\t5555666677778888\t5:6\n",
        "mesh_vegetation_cut\t9999aaaabbbbcccc\tddddeeeeffff0000\n",
        "recommend\tgpu.vendor=0x5143,driver.id=18,feature.synthetic=1\tfps_cap=30\toption.DM_VK_PUSH_DELTA=on\toption.DM_VK_TS_GAIN=on\n",
        "option\tDM_VK_TS_GAIN\tGain\tScales timestamps\tlive\tvalue=53\tdefault=off\n",
    );
    let conv = convert_game_tsv(tid, tsv.as_bytes()).expect("switch2 game.tsv converts");
    let toml = serialize_runtime_toml(&conv.runtime).expect("serialize runtime.toml");
    let reparsed = pnk_profile::parse_runtime_toml(toml.as_bytes()).expect("reparse runtime.toml");

    assert_eq!(reparsed.shader_hints.fs_nan_zero, vec!["0123456789abcdef"]);
    assert_eq!(reparsed.shader_hints.skip_layers, vec!["fedcba9876543210"]);
    assert_eq!(
        reparsed.shader_hints.mesh_occlusion,
        vec!["0011223344556677"]
    );
    assert_eq!(reparsed.shader_hints.mesh_prepass_cut.len(), 1);
    let prepass = &reparsed.shader_hints.mesh_prepass_cut[0];
    assert_eq!(prepass.prepass_mesh, "1111222233334444");
    assert_eq!(prepass.colour_mesh, "5555666677778888");
    assert_eq!(prepass.input_map.as_deref(), Some("5:6"));

    assert_eq!(reparsed.shader_hints.mesh_vegetation_cut.len(), 1);
    let veg = &reparsed.shader_hints.mesh_vegetation_cut[0];
    assert_eq!(veg.prepass_mesh, "9999aaaabbbbcccc");
    assert_eq!(veg.colour_mesh, "ddddeeeeffff0000");

    assert_eq!(reparsed.resolution_presets.scene_scale_palette.len(), 1);
    let pal = &reparsed.resolution_presets.scene_scale_palette[0];
    assert_eq!(pal.romfs_path, "Pack/Bootup.pack.zs");
    assert_eq!(pal.member_match, "ModelParam");
    assert_eq!(pal.expected_scales, vec!["0.75", "0.5"]);

    assert_eq!(reparsed.resolution_presets.scene_output.len(), 1);
    let out = &reparsed.resolution_presets.scene_output[0];
    assert_eq!(out.window_choice, "1920x1080");
    assert_eq!(out.size, "1920x1080");
    assert_eq!(out.status, "measured");

    assert_eq!(reparsed.resolution_presets.res_preset.len(), 2);
    assert_eq!(reparsed.resolution_presets.res_preset[0].id, "quality");
    assert_eq!(
        reparsed.resolution_presets.res_preset[0].window_choice,
        "1920x1080"
    );
    assert_eq!(reparsed.resolution_presets.res_preset[0].scene, "default");
    assert_eq!(reparsed.resolution_presets.res_preset[0].label, "Quality");
    assert_eq!(reparsed.resolution_presets.res_preset[1].id, "perf");
    assert_eq!(
        reparsed.resolution_presets.res_preset[1].window_choice,
        "1280x720"
    );
    assert_eq!(reparsed.resolution_presets.res_preset[1].scene, "fixed:540");
    assert_eq!(
        reparsed.resolution_presets.res_preset[1].label,
        "Performance"
    );

    assert_eq!(reparsed.resolution_presets.res_preset_from.len(), 1);
    let from = &reparsed.resolution_presets.res_preset_from[0];
    assert_eq!(from.old_id, "old-perf");
    assert_eq!(from.target_id, "perf");

    assert_eq!(reparsed.resolution_presets.scene_scale.len(), 1);
    let sc = &reparsed.resolution_presets.scene_scale[0];
    assert_eq!(sc.name, "720p");
    assert_eq!(sc.scale, "0.6667");
    assert_eq!(sc.mode, "fixed");
    assert_eq!(sc.label, "Fixed 0.6667");

    assert_eq!(reparsed.romfs_substitute.len(), 1);
    assert_eq!(reparsed.romfs_substitute[0].target, "Tex/a.bntx.zs");
    assert_eq!(reparsed.romfs_substitute[0].replacement, "Tex/b.bntx.zs");

    assert_eq!(reparsed.driver_rules.len(), 1);
    assert_eq!(
        reparsed.driver_rules[0]
            .when
            .features
            .get("synthetic")
            .map(String::as_str),
        Some("1")
    );
    assert_eq!(
        reparsed.driver_rules[0].actions,
        vec![
            pnk_profile::DriverAction::Setting {
                key: "fps_cap".into(),
                value: "30".into(),
            },
            pnk_profile::DriverAction::Option {
                name: "DM_VK_PUSH_DELTA".into(),
                value: "on".into(),
            },
            pnk_profile::DriverAction::Option {
                name: "DM_VK_TS_GAIN".into(),
                value: "on".into(),
            },
        ]
    );
    assert_eq!(reparsed.options.len(), 1);
    assert_eq!(reparsed.options[0].id, "DM_VK_TS_GAIN");
    assert_eq!(reparsed.options[0].scope, "live");
    assert_eq!(reparsed.options[0].value.as_deref(), Some("53"));
    assert!(!reparsed.options[0].default);

    let cfg = PnEngineConfig::from_runtime_toml(&toml).expect("load into PnEngineConfig");
    assert_eq!(cfg.identity.title_id, 0x0100_0000_0000_BEEF);
}

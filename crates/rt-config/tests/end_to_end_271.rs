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
const KNOWN_CONVERT_GAPS: &[(&str, &str)] = &[("0100B99019412000", "tail_release")];

#[test]
fn all_271_game_tsvs_convert_serialize_and_load_into_rt_config() {
    let games_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("games");
    assert!(games_dir.is_dir(), "games dir not found: {}", games_dir.display());

    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&games_dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir() && p.join("game.tsv").is_file())
        .collect();
    dirs.sort();
    assert_eq!(dirs.len(), 282, "expected 282 game profiles, found {}", dirs.len());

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
                failures.push(format!("{game_id}: converts now: remove it ({key}) from KNOWN_CONVERT_GAPS"));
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
                assert!(!cfg.debug.any_active, "{game_id}: expected !debug.any_active");
                assert!(cfg.is_zero_idle_cost(), "{game_id}: expected zero idle cost");
                assert_eq!(cfg.dev.auto_env_set_mask, 0, "{game_id}: auto_env_set_mask");
                assert!(cfg.dev.gpl, "{game_id}: expected dev.gpl enabled by default");
                assert_eq!(cfg.dev.memlog_mb, 512, "{game_id}: dev.memlog_mb");
                assert_eq!(cfg.dev.desc_lock, -1, "{game_id}: dev.desc_lock sentinel");
                assert_eq!(cfg.dev.mesh, -1, "{game_id}: dev.mesh sentinel");
                assert_eq!(cfg.pso.prewarm, -1, "{game_id}: pso.prewarm sentinel");
                assert_eq!(cfg.pso.pcache_keep_pct, 50, "{game_id}: pso.pcache_keep_pct");
                assert_eq!(cfg.present.swap_rb, -1, "{game_id}: present.swap_rb sentinel");
                assert_eq!(cfg.present.test_hang_at, 600, "{game_id}: present.test_hang_at");
                assert_eq!(cfg.draw.classic_rp, -1, "{game_id}: draw.classic_rp sentinel");
                assert_eq!(cfg.draw.shared_spill_mb, 16, "{game_id}: draw.shared_spill_mb");
                assert_eq!(cfg.tex.samp_slots, 32768, "{game_id}: tex.samp_slots");
                assert_eq!(cfg.tex.sparse_plain_all, -1, "{game_id}: tex.sparse_plain_all");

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
                let live = PnLiveControls::from_env_with(lookup);
                assert_eq!(live.fps_limit(), cfg.pacing.fps_limit);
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

    assert!(failures.is_empty(), "cross-crate 271-game failures: {failures:?}");
    assert!(saw_handheld > 0, "expected at least one handheld op_mode game");
    assert!(saw_display_interval > 0, "expected at least one display present_interval game");
    assert!(saw_flush_and_dirty > 0, "expected at least one flush_and_dirty game");
    assert!(saw_39bit > 0, "expected at least one 39-bit address space game");
    assert!(saw_step_elapsed > 0, "expected at least one fps_step_elapsed game");
    let _ = simulated_tsv_env_games;
}

/// What the converter will write for `tail_declared_sizes on` and `tail_release on` reaches the engine's configuration, through a
/// `runtime.toml` that is read and written again.
#[test]
fn a_kits_tail_keys_reach_the_configuration() {
    let tsv = "title_id\t010000000000BEEF\nprogram_id\t010000000000BEEF\nname\tSynthetic Game\n";
    let mut runtime = convert_game_tsv("010000000000BEEF", tsv.as_bytes()).unwrap().runtime;
    let load = |toml: &str| {
        let draw = PnEngineConfig::from_runtime_toml(toml).unwrap().draw;
        (draw.tail_declared_sizes, draw.tail_release)
    };
    assert_eq!(load(&serialize_runtime_toml(&runtime).unwrap()), (false, false));
    for (key, want) in [("tail_declared_sizes", (true, false)), ("tail_release", (true, true))] {
        runtime.policies.gpu.extra.insert(key.into(), true.into());
        let toml = serialize_runtime_toml(&runtime).unwrap();
        assert!(toml.contains(&format!("{key} = true")), "{toml}");
        let again = pnk_profile::parse_runtime_toml(toml.as_bytes()).unwrap();
        assert_eq!(load(&serialize_runtime_toml(&again).unwrap()), want);
    }
}

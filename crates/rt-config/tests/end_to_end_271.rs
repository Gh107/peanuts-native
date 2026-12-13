use std::path::PathBuf;

use pnk_profile::{convert_game_tsv, serialize_runtime_toml};
use rt_config::{
    PnEngineConfig, PnEngineFamily, PnOpModePolicy, PnPresentIntervalPolicy, PnTexUploadTrackPolicy,
};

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
    assert_eq!(dirs.len(), 271, "expected 271 game profiles, found {}", dirs.len());

    let mut failures = Vec::new();
    let mut saw_handheld = 0usize;
    let mut saw_display_interval = 0usize;
    let mut saw_flush_and_dirty = 0usize;
    let mut saw_39bit = 0usize;
    let mut saw_step_elapsed = 0usize;

    for dir in &dirs {
        let game_id = dir.file_name().unwrap().to_string_lossy().to_string();
        let bytes = std::fs::read(dir.join("game.tsv")).unwrap();
        let conv = match convert_game_tsv(&game_id, &bytes) {
            Ok(c) => c,
            Err(e) => {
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
            Ok(cfg) => {
                assert_ne!(
                    cfg.identity.title_id, 0,
                    "{game_id}: expected non-zero title_id in PnEngineConfig"
                );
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
}

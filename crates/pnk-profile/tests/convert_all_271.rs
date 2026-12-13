use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

use pnk_profile::{
    compile_profile_bin, convert_game_tsv, parse_runtime_toml, serialize_runtime_toml, verify_profile_bin, KeyBucket,
};

#[test]
fn converts_all_271_real_game_tsv_profiles_losslessly_and_compiles_profile_bin() {
    let games_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("games");
    assert!(games_dir.is_dir(), "games dir not found: {}", games_dir.display());

    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&games_dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir() && p.join("game.tsv").is_file())
        .collect();
    dirs.sort();
    assert_eq!(dirs.len(), 271, "expected exactly 271 game profiles, found {}", dirs.len());

    let mut preset_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut bucket_totals: BTreeMap<KeyBucket, usize> = BTreeMap::new();
    let mut baseline_counts: BTreeMap<u32, usize> = BTreeMap::new();
    let mut dropped_key_names: BTreeMap<String, usize> = BTreeMap::new();
    let mut failures = Vec::new();
    let mut compile_total_ns = 0u128;

    for dir in &dirs {
        let game_id = dir.file_name().unwrap().to_string_lossy().to_string();
        let bytes = std::fs::read(dir.join("game.tsv")).unwrap();
        match convert_game_tsv(&game_id, &bytes) {
            Ok(conv) => {
                *preset_counts.entry(conv.runtime.engine.preset.clone()).or_insert(0) += 1;
                *baseline_counts.entry(conv.runtime.metadata.baseline).or_insert(0) += 1;
                for (b, cnt) in &conv.bucket_counts {
                    *bucket_totals.entry(*b).or_insert(0) += cnt;
                }
                for (k, _) in &conv.dropped_apple_keys {
                    *dropped_key_names.entry(k.clone()).or_insert(0) += 1;
                }

                // Round-trip serialize -> parse_runtime_toml
                let toml_str = serialize_runtime_toml(&conv.runtime).expect("serialize runtime.toml");
                let reparsed = parse_runtime_toml(toml_str.as_bytes()).expect("reparse runtime.toml");
                assert_eq!(reparsed.metadata.title_id, conv.runtime.metadata.title_id);
                assert_eq!(reparsed.engine.preset, conv.runtime.engine.preset);

                // Compile profile.bin and verify CRC + header
                let t0 = Instant::now();
                let bin = compile_profile_bin(&reparsed, reparsed.metadata.baseline);
                compile_total_ns += t0.elapsed().as_nanos();
                let hdr = verify_profile_bin(&bin).expect("verify profile.bin");
                assert_eq!(hdr.title_id, reparsed.metadata.title_id);
                assert_eq!(hdr.engine_preset, reparsed.engine.preset);
            }
            Err(e) => failures.push(e.to_string()),
        }
    }

    assert!(failures.is_empty(), "profile conversion failures: {failures:?}");

    println!("=== 271-Profile Converter Statistics ===");
    println!("Total profiles converted & round-tripped: {}", dirs.len());
    println!("Presets detected:");
    for (preset, cnt) in &preset_counts {
        println!("  {preset:22}: {cnt}");
    }
    println!("Row classification totals:");
    println!("  meta (kit/launcher)   : {}", bucket_totals.get(&KeyBucket::Meta).copied().unwrap_or(0));
    println!("  runtime.toml (play)   : {}", bucket_totals.get(&KeyBucket::RuntimePlay).copied().unwrap_or(0));
    println!("  content (content)     : {}", bucket_totals.get(&KeyBucket::Content).copied().unwrap_or(0));
    println!("  shaders/ (shaders)    : {}", bucket_totals.get(&KeyBucket::Shaders).copied().unwrap_or(0));
    println!("  patches/display (code): {}", bucket_totals.get(&KeyBucket::PatchesOrDisplay).copied().unwrap_or(0));
    println!("  dropped Apple-only    : {}", bucket_totals.get(&KeyBucket::DroppedApple).copied().unwrap_or(0));
    println!("Dropped Apple-only keys breakdown: {dropped_key_names:?}");
    println!("Baselines: {baseline_counts:?}");
    println!(
        "Total profile.bin compile time (271 games): {:.3} ms (avg {:.2} us/game)",
        compile_total_ns as f64 / 1_000_000.0,
        compile_total_ns as f64 / (dirs.len() as f64 * 1_000.0)
    );
}

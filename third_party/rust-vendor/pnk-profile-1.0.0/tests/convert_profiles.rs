use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

use pnk_profile::{
    KeyBucket, compile_profile_bin, convert_game_tsv, parse_runtime_config, parse_runtime_toml, serialize_runtime_toml,
    verify_profile_bin,
};

#[test]
fn converts_synthetic_game_tsv_and_compiles_profile_bin() {
    let tsv = b"title_id\t010000000000BEEF\n\
        program_id\t010000000000BEEF\n\
        name\tSynthetic Game\n\
        fps_limit\t60\n\
        mem_reserve\t0x20000000\n";

    let conv = convert_game_tsv("010000000000BEEF", tsv).expect("convert synthetic game.tsv");
    let toml_str = serialize_runtime_toml(&conv.runtime).expect("serialize runtime.toml");
    let reparsed = parse_runtime_toml(toml_str.as_bytes()).expect("reparse runtime.toml");
    assert_eq!(reparsed.metadata.title_id, "010000000000BEEF");
    assert_eq!(reparsed.pacing.fps_limit, 60);

    let bin = compile_profile_bin(&reparsed, reparsed.metadata.baseline);
    let hdr = verify_profile_bin(&bin).expect("verify profile.bin");
    assert_eq!(hdr.title_id, reparsed.metadata.title_id);
    assert_eq!(hdr.fps_limit, 60);
}

#[test]
fn depth_split_after_is_a_shader_key() {
    let tsv = b"title_id\t010000000000BEEF\n\
        program_id\t010000000000BEEF\n\
        name\tSynthetic Game\n\
        depth_split_after\teb824d256484ca7f\n";
    let conv = convert_game_tsv("010000000000BEEF", tsv).expect("convert game.tsv with depth_split_after");
    assert_eq!(conv.shaders.depth_split_after.as_deref(), Some("eb824d256484ca7f"));
    assert_eq!(conv.bucket_counts[&KeyBucket::Shaders], 1);
}

#[test]
fn the_tail_keys_survive_the_round_trip() {
    let convert = |rows: &str| {
        let tsv = format!("title_id\t010000000000BEEF\nprogram_id\t010000000000BEEF\nname\tSynthetic Game\n{rows}");
        convert_game_tsv("010000000000BEEF", tsv.as_bytes()).expect("convert game.tsv")
    };
    for (rows, want) in [
        ("", (false, false)),
        ("tail_declared_sizes\ton\n", (true, false)),
        ("tail_declared_sizes\toff\n", (false, false)),
        ("tail_release\ton\n", (false, true)),
        ("tail_release\toff\n", (false, false)),
    ] {
        let toml = serialize_runtime_toml(&convert(rows).runtime).expect("serialize runtime.toml");
        // A file says nothing of a key that is off, so the kits from before it keep their bytes.
        assert_eq!(toml.contains("tail_"), want != (false, false), "{rows:?}");
        let again = parse_runtime_toml(toml.as_bytes()).expect("reparse runtime.toml");
        let gpu = &again.policies.gpu;
        assert_eq!((gpu.tail_declared_sizes, gpu.tail_release), want, "{rows:?}");
    }
    for key in ["tail_declared_sizes", "tail_release"] {
        for value in ["1", "ON", ""] {
            let row = format!("{key}\t{value}\n");
            let err = convert_game_tsv("010000000000BEEF", row.as_bytes()).unwrap_err();
            assert!(err.to_string().contains(&format!("{key} must be on or off")), "{err}");
        }
    }
    let play = |rows: &str| {
        convert(rows)
            .bucket_counts
            .get(&KeyBucket::RuntimePlay)
            .copied()
            .unwrap_or(0)
    };
    assert_eq!(play("tail_declared_sizes\ton\ntail_release\ton\n"), play("") + 2);
}

#[test]
fn option_group_titles_its_options() {
    let tsv = b"title_id\t010000000000BEEF\n\
        program_id\t010000000000BEEF\n\
        name\tSynthetic Game\n\
        option_group\tdraw\tDraw distance\tHow far detail reaches.\n\
        option\tDM_DRAW_FAR\tFar\tMore detail.\trestart group=draw\n";
    let conv = convert_game_tsv("010000000000BEEF", tsv).expect("convert game.tsv with option_group");
    assert_eq!(conv.patches_or_display.option_group.len(), 1);
    assert_eq!(conv.runtime.options[0].group.as_deref(), Some("draw"));
    let no_text = b"title_id\t010000000000BEEF\noption_group\tdraw\tDraw distance\n";
    assert!(convert_game_tsv("010000000000BEEF", no_text).is_err());
}

#[test]
fn d16_pass_end_is_a_shader_key() {
    let tsv = b"title_id\t010000000000BEEF\n\
        program_id\t010000000000BEEF\n\
        name\tSynthetic Game\n\
        d16_pass_end\te356305a9fe7e4de\n";
    let conv = convert_game_tsv("010000000000BEEF", tsv).expect("convert game.tsv with d16_pass_end");
    assert_eq!(conv.shaders.d16_pass_end, ["e356305a9fe7e4de".to_string()]);
    assert_eq!(conv.bucket_counts[&KeyBucket::Shaders], 1);
    let missing_key = b"title_id\t010000000000BEEF\nd16_pass_end\t\n";
    assert!(convert_game_tsv("010000000000BEEF", missing_key).is_err());
}

#[test]
fn centroid_input_is_a_shader_key() {
    let tsv = b"title_id\t010000000000BEEF\n\
        program_id\t010000000000BEEF\n\
        name\tSynthetic Game\n\
        centroid_input\t8094803e3085cb63\t1\n";
    let conv = convert_game_tsv("010000000000BEEF", tsv).expect("convert game.tsv with centroid_input");
    assert_eq!(conv.shaders.centroid_input, [("8094803e3085cb63".to_string(), 1)]);
    assert_eq!(conv.bucket_counts[&KeyBucket::Shaders], 1);
    let missing_loc = b"title_id\t010000000000BEEF\ncentroid_input\t8094803e3085cb63\n";
    assert!(convert_game_tsv("010000000000BEEF", missing_loc).is_err());
    let bad_loc = b"title_id\t010000000000BEEF\ncentroid_input\t8094803e3085cb63\tx\n";
    assert!(convert_game_tsv("010000000000BEEF", bad_loc).is_err());
}

#[test]
fn fps_plan_is_the_older_name_of_fpslocker_plan() {
    let tsv = b"title_id\t010000000000BEEF\n\
        program_id\t010000000000BEEF\n\
        name\tSynthetic Game\n\
        fps_plan\ta1b349c65f6ec42d252e16a25e36e507\tm0x6bdc54\t009545bd\tb0x0\n\
        fpslocker_plan\ta1b349c65f6ec42d252e16a25e36e507\tc0x0\t-\t000140bd\n";
    let conv = convert_game_tsv("010000000000BEEF", tsv).expect("convert game.tsv with fps_plan");
    assert_eq!(conv.patches_or_display.fpslocker_plan.len(), 2);
}

#[test]
fn android_thread_tuning_is_launcher_metadata() {
    let tsv = b"title_id\t010000000000BEEF\n\
        program_id\t010000000000BEEF\n\
        name\tSynthetic Game\n\
        android_thread_tuning\tTB323FU\ta1b349c65f6ec42d252e16a25e36e507\n";
    let conv = convert_game_tsv("010000000000BEEF", tsv).expect("convert game.tsv with android_thread_tuning");
    assert_eq!(
        conv.meta.android_thread_tuning,
        [("TB323FU".to_string(), "a1b349c65f6ec42d252e16a25e36e507".to_string())]
    );
    assert_eq!(conv.bucket_counts[&KeyBucket::Meta], 1);
    let bad = b"title_id\t010000000000BEEF\nandroid_thread_tuning\tTB323FU\n";
    assert!(convert_game_tsv("010000000000BEEF", bad).is_err());
}

#[test]
fn converts_switch2_multi_action_recommend_shader_hints_res_presets_and_option_attrs() {
    use pnk_profile::DriverAction;

    let tsv = b"title_id\t010000000000BEEF\n\
        program_id\t010000000000BEEF\n\
        name\tSynthetic Switch 2 Game\n\
        mem_reserve\t0x180000000\n\
        mem_alias\t0x200000000\n\
        sys_resource\t0x140000000\n\
        option\tDM_TEST_OPT\tTest Option\tEnables a synthetic option.\tlive value=2 default=on implies=DM_BASE_OPT needs=marker_a group=visuals\n\
        option\tDM_BASE_OPT\tBase Option\tBase synthetic option.\trestart\n\
        recommend\tdriver.id=18,feature.bundled_query_wait_v3=1\toption.DM_TEST_OPT=on res_preset=balanced fps_cap=60 upscaler=gsr2\tMeasured on device A\n\
        fs_nan_zero\t0123456789abcdef,fedcba9876543210\n\
        skip_layers\t1111222233334444\n\
        mesh_occlusion\t5555666677778888\n\
        mesh_prepass_cut\t9999aaaabbbbcccc\tddddeeeeffff0000\t0:1,2:3\n\
        mesh_vegetation_cut\t1234567890abcdef\tfedcba0987654321\n\
        romfs_substitute\tPack/Orig.pack.zs\tPack/Alt.pack.zs\n\
        scene_scale_palette\tPack/Config.pack.zs\tDynamicRes\t1.0,0.75,0.5\n\
        scene_output\t1920x1080\t1920x1080\tmeasured\n\
        res_preset\tbalanced\t1920x1080\tfloor:720\tBalanced\n\
        res_preset_from\told_balanced\tbalanced\n\
        scene_scale\tlow\t0.5\tfixed\tHalf scale\n";

    let conv = convert_game_tsv("010000000000BEEF", tsv).expect("convert switch2 game.tsv");
    assert_eq!(conv.runtime.memory.mem_reserve, 0x1_8000_0000);
    assert_eq!(conv.runtime.memory.mem_alias, 0x2_0000_0000);
    assert_eq!(conv.runtime.memory.sys_resource, 0x1_4000_0000);

    // Multi-action recommend & feature predicate
    let rule = &conv.runtime.driver_rules[0];
    assert_eq!(rule.when.driver_id, Some(18));
    assert_eq!(
        rule.when.features.get("bundled_query_wait_v3").map(String::as_str),
        Some("1")
    );
    assert_eq!(
        rule.actions,
        vec![
            DriverAction::Option {
                name: "DM_TEST_OPT".into(),
                value: "on".into()
            },
            DriverAction::Setting {
                key: "res_preset".into(),
                value: "balanced".into()
            },
            DriverAction::Setting {
                key: "fps_cap".into(),
                value: "60".into()
            },
            DriverAction::Setting {
                key: "upscaler".into(),
                value: "gsr2".into()
            },
        ]
    );
    assert_eq!(rule.set_option.as_deref(), Some("DM_TEST_OPT=on"));
    assert_eq!(rule.set_policy.as_deref(), Some("res_preset=balanced"));
    assert_eq!(rule.note.as_deref(), Some("Measured on device A"));

    // Option attributes
    let opt = &conv.runtime.options[0];
    assert_eq!(opt.scope, "live");
    assert!(opt.default);
    assert_eq!(opt.value.as_deref(), Some("2"));
    assert_eq!(opt.implies.as_deref(), Some("DM_BASE_OPT"));
    assert_eq!(opt.needs.as_deref(), Some("marker_a"));
    assert_eq!(opt.group.as_deref(), Some("visuals"));

    // Shader hints, resolution presets, romfs_substitute
    assert_eq!(conv.shaders.fs_nan_zero.len(), 2);
    assert_eq!(conv.shaders.skip_layers, ["1111222233334444".to_string()]);
    assert_eq!(conv.shaders.mesh_occlusion, ["5555666677778888".to_string()]);
    assert_eq!(
        conv.runtime.shader_hints.mesh_prepass_cut[0].input_map.as_deref(),
        Some("0:1,2:3")
    );
    assert_eq!(conv.runtime.shader_hints.mesh_vegetation_cut.len(), 1);
    assert_eq!(conv.runtime.romfs_substitute[0].target, "Pack/Orig.pack.zs");
    assert_eq!(
        conv.runtime.resolution_presets.scene_scale_palette[0].expected_scales,
        ["1.0", "0.75", "0.5"]
    );
    assert_eq!(conv.runtime.resolution_presets.scene_output[0].status, "measured");
    assert_eq!(conv.runtime.resolution_presets.res_preset[0].scene, "floor:720");
    assert_eq!(
        conv.runtime.resolution_presets.res_preset_from[0].old_id,
        "old_balanced"
    );
    assert_eq!(conv.runtime.resolution_presets.scene_scale[0].mode, "fixed");

    // Lossless TOML round-trip + RuntimeConfig >4 GiB memory + profile.bin compile
    let toml_text = serialize_runtime_toml(&conv.runtime).expect("serialize");
    let reparsed = parse_runtime_toml(toml_text.as_bytes()).expect("reparse");
    assert_eq!(reparsed, conv.runtime);
    let cfg = parse_runtime_config(toml_text.as_bytes()).expect("parse_runtime_config");
    assert_eq!(cfg.memory.mem_reserve, Some(0x1_8000_0000));
    assert_eq!(cfg.memory.mem_alias, Some(0x2_0000_0000));
    assert_eq!(cfg.memory.sys_resource, Some(0x1_4000_0000));

    let bin = compile_profile_bin(&reparsed, 4);
    let hdr = verify_profile_bin(&bin).expect("verify profile.bin");
    assert_eq!(hdr.mem_reserve, 0x1_8000_0000);
    assert_eq!(hdr.mem_alias, 0x2_0000_0000);
    assert_eq!(hdr.sys_resource, 0x1_4000_0000);

    // Reject invalid shader hash / traversal romfs_substitute
    let bad_hash =
        b"format = \"pnk-runtime/1\"\n[engine]\nfamily = \"custom\"\n[shader_hints]\nfs_nan_zero = [\"not-hex\"]\n";
    assert_eq!(
        parse_runtime_toml(bad_hash).unwrap_err().code,
        "schema:shader_hints.fs_nan_zero"
    );
    let bad_sub = b"format = \"pnk-runtime/1\"\n[engine]\nfamily = \"custom\"\n[[romfs_substitute]]\ntarget = \"../escape\"\nreplacement = \"a.bin\"\n";
    assert_eq!(parse_runtime_toml(bad_sub).unwrap_err().code, "schema:romfs_substitute");
}

#[test]
fn converts_real_game_tsv_profiles_when_env_set() {
    let Ok(raw_dir) = std::env::var("PEANUTS_GAMES_DIR") else {
        return;
    };
    let games_dir = PathBuf::from(raw_dir);
    assert!(games_dir.is_dir(), "games dir not found: {}", games_dir.display());

    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&games_dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir() && p.join("game.tsv").is_file())
        .collect();
    dirs.sort();
    if let Ok(expected_s) = std::env::var("PEANUTS_EXPECT_PROFILE_COUNT") {
        let expected: usize = expected_s
            .parse()
            .expect("PEANUTS_EXPECT_PROFILE_COUNT must be an integer");
        assert_eq!(
            dirs.len(),
            expected,
            "expected {expected} game profiles, found {}",
            dirs.len()
        );
    } else {
        assert!(
            !dirs.is_empty(),
            "no game.tsv profiles found in {}",
            games_dir.display()
        );
    }

    let mut preset_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut bucket_totals: BTreeMap<KeyBucket, usize> = BTreeMap::new();
    let mut baseline_counts: BTreeMap<u32, usize> = BTreeMap::new();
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

                let toml_str = serialize_runtime_toml(&conv.runtime).expect("serialize runtime.toml");
                let reparsed = parse_runtime_toml(toml_str.as_bytes()).expect("reparse runtime.toml");
                assert_eq!(reparsed.metadata.title_id, conv.runtime.metadata.title_id);
                assert_eq!(reparsed.engine.preset, conv.runtime.engine.preset);
                if let Err(e) = parse_runtime_config(toml_str.as_bytes()) {
                    failures.push(format!("{game_id}: {e}"));
                }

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
    println!(
        "Converted {} profiles; total profile.bin compile {:.3} ms",
        dirs.len(),
        compile_total_ns as f64 / 1_000_000.0
    );
}

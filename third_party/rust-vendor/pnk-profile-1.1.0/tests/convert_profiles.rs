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
fn ram_saver_survives_the_round_trip() {
    let convert = |rows: &str| {
        let tsv = format!("title_id\t010000000000BEEF\nprogram_id\t010000000000BEEF\nname\tSynthetic Game\n{rows}");
        convert_game_tsv("010000000000BEEF", tsv.as_bytes()).expect("convert game.tsv")
    };
    for (rows, want) in [("", false), ("ram_saver\toff\n", false), ("ram_saver\ton\n", true)] {
        let toml = serialize_runtime_toml(&convert(rows).runtime).expect("serialize runtime.toml");
        assert_eq!(toml.contains("ram_saver"), want, "{rows:?}");
        let again = parse_runtime_toml(toml.as_bytes()).expect("reparse runtime.toml");
        assert_eq!(again.display_defaults.ram_saver, want, "{rows:?}");
    }
    for value in ["1", "ON", ""] {
        let row = format!("ram_saver\t{value}\n");
        let err = convert_game_tsv("010000000000BEEF", row.as_bytes()).unwrap_err();
        assert!(err.to_string().contains("ram_saver must be on or off"), "{err}");
    }
}

#[test]
fn arch_is_written_only_for_32_bit_code() {
    let convert = |rows: &str| {
        let tsv = format!("title_id\t010000000000BEEF\nprogram_id\t010000000000BEEF\nname\tSynthetic Game\n{rows}");
        convert_game_tsv("010000000000BEEF", tsv.as_bytes())
    };
    let plain = serialize_runtime_toml(&convert("").expect("no arch").runtime).expect("serialize");
    for (rows, want) in [("", 64), ("arch\t64\n", 64), ("arch\t32\n", 32)] {
        let toml = serialize_runtime_toml(&convert(rows).expect("convert arch").runtime).expect("serialize");
        assert_eq!(toml == plain, want == 64, "{rows:?}");
        let again = parse_runtime_toml(toml.as_bytes()).expect("reparse runtime.toml");
        assert_eq!(again.metadata.arch, want, "{rows:?}");
    }

    // One title, a 32-bit version and a 64-bit one: only the row of the 32-bit version says so
    let row = "v65536\t1.1.0\tmain=00000000000000000000000000000001\tarch=32";
    let conv = convert(&format!(
        "build\t{row}\nbuild\tv131072\t2.0.0\tmain=00000000000000000000000000000002\n"
    ))
    .expect("convert mixed builds");
    let toml = serialize_runtime_toml(&conv.runtime).expect("serialize");
    let again = parse_runtime_toml(toml.as_bytes()).expect("reparse runtime.toml");
    assert_eq!(again.metadata.arch, 64);
    assert_eq!(again.metadata.builds.len(), 2);
    assert_eq!(again.metadata.builds[0], row);

    for bad in [
        "arch\t16\n",
        "arch\t032\n",
        "arch\t\n",
        "arch\tarm\n",
        "build\tv0\t1.0.0\tarch=33\n",
    ] {
        let err = convert(bad).unwrap_err();
        assert!(err.to_string().contains("arch must be 32 or 64"), "{bad:?}: {err}");
    }
    let unknown = b"format = \"pnk-runtime/1\"\n[metadata]\narch = 16\n";
    assert_eq!(parse_runtime_toml(unknown).unwrap_err().code, "schema:metadata.arch");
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
fn code_word_converts_and_validates() {
    let base = "title_id\t010000000000BEEF\nprogram_id\t010000000000BEEF\nname\tSynthetic Game\n";
    let with_cw = format!("{base}code_word\t0123456789abcdef0123456789abcdef\t0x1040\t1f2003d5\t000080d2\n");
    let conv_base = convert_game_tsv("010000000000BEEF", base.as_bytes()).expect("convert base");
    let conv_cw = convert_game_tsv("010000000000BEEF", with_cw.as_bytes()).expect("convert code_word");
    assert_eq!(conv_cw.patches_or_display.code_word.len(), 1);
    assert_eq!(
        conv_cw
            .bucket_counts
            .get(&KeyBucket::PatchesOrDisplay)
            .copied()
            .unwrap_or(0),
        conv_base
            .bucket_counts
            .get(&KeyBucket::PatchesOrDisplay)
            .copied()
            .unwrap_or(0)
            + 1
    );
    let toml_base = serialize_runtime_toml(&conv_base.runtime).expect("serialize base");
    let toml_cw = serialize_runtime_toml(&conv_cw.runtime).expect("serialize code_word");
    assert_eq!(toml_base, toml_cw);

    let bad_rows = [
        "code_word\t0123456789abcdef0123456789abcdef\t0x1040\t1f2003d5\n",
        "code_word\t0123456789ABCDEF0123456789abcdef\t0x1040\t1f2003d5\t000080d2\n",
        "code_word\t0123456789abcdef\t0x1040\t1f2003d5\t000080d2\n",
        "code_word\t0123456789abcdef0123456789abcdef\t0x1042\t1f2003d5\t000080d2\n",
        "code_word\t0123456789abcdef0123456789abcdef\t1040\t1f2003d5\t000080d2\n",
        "code_word\t0123456789abcdef0123456789abcdef\t0x1040\t1f20\t000080d2\n",
        "code_word\t0123456789abcdef0123456789abcdef\t0x1040\t1F2003D5\t000080d2\n",
        "code_word\t0123456789abcdef0123456789abcdef\t0x1040\t1f2003d5\t1f2003d5\n",
    ];
    for row in bad_rows {
        let tsv = format!("{base}{row}");
        assert!(
            convert_game_tsv("010000000000BEEF", tsv.as_bytes()).is_err(),
            "expected error for {row:?}"
        );
    }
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

fn convert_rows(rows: &str) -> Result<pnk_profile::ConvertedProfile, pnk_profile::ConvertError> {
    let tsv = format!("title_id\t010000000000BEEF\nprogram_id\t010000000000BEEF\nname\tSynthetic Game\n{rows}\n");
    convert_game_tsv("010000000000BEEF", tsv.as_bytes())
}

/// A row 1.0.0 could hold keeps its bytes: `(action columns, recommend, set_option, set_policy, note)`, as 1.0.0 converted them.
#[test]
fn a_plain_recommend_row_keeps_the_form_of_1_0_0() {
    for (cols, recommend, set_option, set_policy, note) in [
        ("driver=18", Some("turnip"), None, None, None),
        ("driver=819", Some("driver_819"), None, None, None),
        ("pso_async=off", None, None, Some("pso_async=off"), None),
        ("option.DM_A=on", None, Some("DM_A=on"), None, None),
        (
            "option.DM_A=on option.DM_B=on",
            None,
            Some("DM_A=on option.DM_B=on"),
            None,
            None,
        ),
        (
            "fps_cap=30\tMeasured  at fps=60",
            None,
            None,
            Some("fps_cap=30"),
            Some("Measured  at fps=60"),
        ),
    ] {
        let conv = convert_rows(&format!("recommend\tany\t{cols}")).expect(cols);
        let rule = &conv.runtime.driver_rules[0];
        assert_eq!(rule.recommend.as_deref(), recommend, "{cols}");
        assert_eq!(rule.set_option.as_deref(), set_option, "{cols}");
        assert_eq!(rule.set_policy.as_deref(), set_policy, "{cols}");
        assert_eq!(rule.note.as_deref(), note, "{cols}");
        let toml = serialize_runtime_toml(&conv.runtime).expect("serialize");
        assert!(!toml.contains("actions"), "{cols}: {toml}");
    }
    let mixed = convert_rows("recommend\tany\tdriver=18 fps_cap=30\tMeasured at fps=60").expect("mixed");
    let rule = &mixed.runtime.driver_rules[0];
    assert_eq!(rule.actions.len(), 2);
    assert_eq!(rule.note.as_deref(), Some("Measured at fps=60"));
}

#[test]
fn converts_link_play_dlss_standin_nro_build_fps_plan_120_and_guest_vulkan_mode() {
    let conv = convert_rows(
        "link_play\t1\ndlss_standin\t1\nnro_build\t1.0.1\tnro0=ab12\tnro1=cd34\nfps_plan_120\t00\tm0x10\t009545bd\tb0x0\n\
         guest_vulkan\t00112233445566778899aabbccddeeff\thagi",
    )
    .expect("convert");
    assert!(conv.runtime.metadata.link_play && conv.runtime.display_defaults.dlss_standin);
    assert_eq!(conv.runtime.metadata.nro_builds, ["1.0.1\tnro0=ab12\tnro1=cd34"]);
    assert_eq!(conv.patches_or_display.fps_plan_120, ["00\tm0x10\t009545bd\tb0x0"]);
    assert_eq!(
        conv.shaders.guest_vulkan.as_deref(),
        Some("00112233445566778899aabbccddeeff")
    );
    assert_eq!(conv.shaders.guest_vulkan_mode.as_deref(), Some("hagi"));
    let toml = serialize_runtime_toml(&conv.runtime).expect("serialize");
    assert_eq!(parse_runtime_toml(toml.as_bytes()).expect("reparse"), conv.runtime);

    let off = serialize_runtime_toml(&convert_rows("link_play\t0").expect("off").runtime).expect("serialize");
    for key in ["link_play", "dlss_standin", "nro_builds"] {
        assert!(toml.contains(key) && !off.contains(key), "{key}");
    }
    for bad in [
        "link_play\ton",
        "dlss_standin\t0",
        "nro_build\t1.0.1",
        "nro_build\t1.0.1\tnro0=",
    ] {
        assert!(convert_rows(bad).is_err(), "{bad}");
    }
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
    let mut converted = Vec::new();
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
                converted.extend_from_slice(format!("{game_id}\n{toml_str}").as_bytes());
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
    if let Ok(expected) = std::env::var("PEANUTS_EXPECT_RUNTIME_SHA256") {
        assert_eq!(
            pnk_format::sha256_hex(&converted),
            expected,
            "an unchanged game.tsv converts to other bytes than with 1.0.0 (README, What 1.x promises)"
        );
    }
    println!(
        "Converted {} profiles; total profile.bin compile {:.3} ms",
        dirs.len(),
        compile_total_ns as f64 / 1_000_000.0
    );
}

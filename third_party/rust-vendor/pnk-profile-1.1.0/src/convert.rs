//! Lossless `games/<id>/game.tsv` -> `profile/runtime.toml` converter with strict migration boundaries.

use std::collections::BTreeMap;

use thiserror::Error;

use crate::runtime::{
    ARCHES, DriverAction, DriverPredicate, DriverRule, GameOption, MeshPrepassCut, MeshVegetationCut,
    ResPresetFromSpec, ResPresetSpec, RomfsSubstituteSpec, RuntimeProfile, SceneOutputSpec, SceneScalePaletteSpec,
    SceneScaleSpec,
};

/// Error during `game.tsv` parsing or conversion.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ConvertError {
    #[error("{game_id}:{line}: {message}")]
    Parse {
        game_id: String,
        line: usize,
        message: String,
    },
    #[error("{game_id}: missing required key {key}")]
    MissingRequired { game_id: String, key: &'static str },
    #[error("{game_id}: unknown game.tsv key {key:?} (boundary refusal)")]
    UnknownKey { game_id: String, key: String },
}

/// Migration destination bucket for each `game.tsv` key (`02-CORE-KIT-CONTRACT-AND-BASELINES.md` §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum KeyBucket {
    Meta,
    RuntimePlay,
    Content,
    Shaders,
    PatchesOrDisplay,
    DroppedApple,
}

/// Kit/launcher metadata separated out of `game.tsv` (`meta` impact).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct MetaMigrationData {
    pub modules: Vec<String>,
    pub romfs_check: Vec<String>,
    /// Launcher opt-ins for a measured device and build (`android_thread_tuning <device model> <main build ID>`): the launcher reads them,
    /// the runtime profile does not.
    pub android_thread_tuning: Vec<(String, String)>,
}

/// Content overlay rows separated out of `game.tsv` into `content/` (`content` impact).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ContentMigrationData {
    pub romfs_substitute: Vec<String>,
}

/// Shader-impact rows separated out of `game.tsv` into `shaders/` & `kit.toml` (`shaders` impact).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ShaderMigrationData {
    pub shader_versions: Vec<String>,
    pub shader_groups: Vec<String>,
    pub shader_key_skip: Option<String>,
    pub guest_spirv: Vec<String>,
    pub guest_vulkan: Option<String>,
    /// The second value of `guest_vulkan`: how the host presents the game's frames, such as `hagi`.
    pub guest_vulkan_mode: Option<String>,
    pub depth_mode: Option<String>,
    pub subgroup_one_lane: Vec<String>,
    pub mesh_prepass_cut: Vec<String>,
    pub mesh_vegetation_cut: Vec<String>,
    /// Pixel shader keys whose NaN fragment outputs are clamped to zero.
    pub fs_nan_zero: Vec<String>,
    /// Pixel shader keys whose covered layers can be skipped optionally.
    pub skip_layers: Vec<String>,
    /// Task shader keys eligible for mesh occlusion culling.
    pub mesh_occlusion: Vec<String>,
    /// Pixel shader key after whose draw a depth-only D16 pass ends where the driver asks for it.
    pub depth_split_after: Option<String>,
    /// `(shader_key, location)` pairs whose fragment input at `location` needs centroid interpolation.
    pub centroid_input: Vec<(String, u32)>,
    /// Shader keys whose colourless draw into a D16 depth target ends the render pass after it.
    pub d16_pass_end: Vec<String>,
}

/// Code/display-impact rows separated out of `game.tsv` into `patches.toml` / `display/screen.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct CodeDisplayMigrationData {
    pub fpslocker_plan: Vec<String>,
    /// Code-plan rows for a start at 120 fps, in the form of `fpslocker_plan`.
    pub fps_plan_120: Vec<String>,
    pub fpslocker: Vec<String>,
    pub fps_lock: Vec<String>,
    pub fps_memory: Vec<String>,
    pub fps_steps: Vec<String>,
    pub drs_ctl: Vec<String>,
    pub drs_floor: Vec<String>,
    pub aspect_plan: Vec<String>,
    pub aspect: Vec<String>,
    pub window_fn: Vec<String>,
    /// `name, label, description` rows titling the options of one `group=<name>`.
    pub option_group: Vec<String>,
    pub option_patch: Vec<String>,
    /// `<32-hex build> <aligned 0xoffset> <8-hex expect> <8-hex replace>` startup code-word rows (`kit.code_word`).
    pub code_word: Vec<String>,
    pub ue_malloc: Vec<String>,
    pub ue_fps_cvar: Option<String>,
    pub ue_texture_pool: Option<u32>,
    pub variant: Vec<String>,
    pub variant_romfs: Vec<String>,
    pub ue_ui_rules: Vec<(String, String)>,
}

/// Output of converting one legacy `games/<id>/game.tsv`.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ConvertedProfile {
    pub game_id: String,
    pub runtime: RuntimeProfile,
    pub meta: MetaMigrationData,
    pub content: ContentMigrationData,
    pub shaders: ShaderMigrationData,
    pub patches_or_display: CodeDisplayMigrationData,
    pub dropped_apple_keys: Vec<(String, String)>,
    pub bucket_counts: BTreeMap<KeyBucket, usize>,
}

fn parse_u64_hex_or_dec(s: &str, game_id: &str, line: usize) -> Result<u64, ConvertError> {
    let s = s.trim();
    if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(h, 16).map_err(|e| ConvertError::Parse {
            game_id: game_id.into(),
            line,
            message: format!("invalid hex integer {s:?}: {e}"),
        })
    } else {
        s.parse::<u64>().map_err(|e| ConvertError::Parse {
            game_id: game_id.into(),
            line,
            message: format!("invalid integer {s:?}: {e}"),
        })
    }
}

fn parse_arch(s: &str, game_id: &str, line: usize) -> Result<u8, ConvertError> {
    ARCHES
        .iter()
        .copied()
        .find(|a| a.to_string() == s)
        .ok_or_else(|| ConvertError::Parse {
            game_id: game_id.into(),
            line,
            message: format!("arch must be 32 or 64, got {s:?}"),
        })
}

fn is_action_key(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// Whether `recommend`, `set_option` or `set_policy` holds the whole action column: one setting, or only options.
fn is_plain_action(action: &str) -> bool {
    action.split_whitespace().count() == 1 || action.split_whitespace().all(|t| t.starts_with("option."))
}

fn parse_recommend_rule(cols: &[String]) -> DriverRule {
    let pred_raw = cols.first().map(String::as_str).unwrap_or("");
    let action = cols.get(1).map(String::as_str).unwrap_or("");
    let note = cols.get(2..).unwrap_or_default().join(" ").trim().to_string();
    let mut pred = DriverPredicate::default();

    if pred_raw == "any" {
        pred.any = true;
    } else {
        for term in pred_raw.split(',').map(str::trim).filter(|t| !t.is_empty()) {
            pred.raw_terms.push(term.to_string());
            if let Some(val) = term.strip_prefix("driver.id=") {
                pred.driver_id = val.parse::<u32>().ok();
            } else if let Some(val) = term.strip_prefix("driver.version=") {
                pred.driver_version = Some(val.to_string());
            } else if let Some(val) = term.strip_prefix("gpu.vendor=") {
                pred.gpu_vendor = parse_u64_hex_or_dec(val, "", 0).ok().map(|v| v as u32);
            } else if let Some(val) = term.strip_prefix("gpu.device=") {
                pred.gpu_device = parse_u64_hex_or_dec(val, "", 0).ok().map(|v| v as u32);
            } else if term.starts_with("gpu.device&") {
                pred.gpu_device_mask = Some(term.to_string());
            } else if term.starts_with("driver.version") {
                pred.driver_version_expr.push(term.to_string());
            } else if let Some(feat_rest) = term.strip_prefix("feature.")
                && let Some((feat_name, feat_val)) = feat_rest.split_once('=')
                && !feat_name.is_empty()
                && !feat_name.ends_with(['!', '>', '<'])
                && !feat_val.is_empty()
            {
                pred.features.insert(feat_name.to_string(), feat_val.to_string());
            }
        }
    }

    let mut rule = DriverRule {
        when: pred,
        ..Default::default()
    };
    if is_plain_action(action) {
        // the bytes 1.0.0 wrote: a changed runtime.toml makes every player build the kit again
        if let Some(drv) = action.strip_prefix("driver=") {
            rule.recommend = Some(if drv == "18" {
                "turnip".into()
            } else {
                format!("driver_{drv}")
            });
        } else if let Some(opt) = action.strip_prefix("option.") {
            rule.set_option = Some(opt.to_string());
        } else if !action.is_empty() {
            rule.set_policy = Some(action.to_string());
        }
        rule.note = (!note.is_empty()).then_some(note);
        return rule;
    }
    let mut note_parts = Vec::new();
    let mut opt_legacy_parts = Vec::new();

    for tok in action.split_whitespace() {
        if let Some((k, v)) = tok.split_once('=')
            && is_action_key(k)
            && !v.is_empty()
        {
            if k == "driver" {
                let mapped = match v {
                    "18" => "turnip".to_string(),
                    "system" => "system".to_string(),
                    other if other.bytes().all(|b| b.is_ascii_digit()) => format!("driver_{other}"),
                    other => other.to_string(),
                };
                if rule.recommend.is_none() {
                    rule.recommend = Some(mapped.clone());
                }
                rule.actions.push(DriverAction::Driver { value: mapped });
            } else if let Some(opt_name) = k.strip_prefix("option.")
                && !opt_name.is_empty()
            {
                let rendered = format!("{opt_name}={v}");
                opt_legacy_parts.push(rendered);
                rule.actions.push(DriverAction::Option {
                    name: opt_name.to_string(),
                    value: v.to_string(),
                });
            } else {
                if rule.set_policy.is_none() {
                    rule.set_policy = Some(format!("{k}={v}"));
                }
                rule.actions.push(DriverAction::Setting {
                    key: k.to_string(),
                    value: v.to_string(),
                });
            }
        } else if let Some(opt_name) = tok.strip_prefix("option.")
            && !opt_name.is_empty()
        {
            opt_legacy_parts.push(opt_name.to_string());
            rule.actions.push(DriverAction::Option {
                name: opt_name.to_string(),
                value: "on".to_string(),
            });
        } else {
            note_parts.push(tok.to_string());
        }
    }

    if !opt_legacy_parts.is_empty() {
        rule.set_option = Some(opt_legacy_parts.join(" "));
    }
    if !note.is_empty() {
        note_parts.push(note);
    }
    if !note_parts.is_empty() {
        rule.note = Some(note_parts.join(" "));
    }
    rule
}

fn parse_option_row(cols: &[String], game_id: &str, line: usize) -> Result<GameOption, ConvertError> {
    if cols.len() < 3 {
        return Err(ConvertError::Parse {
            game_id: game_id.into(),
            line,
            message: "option row requires at least 3 columns".into(),
        });
    }
    let mut opt = GameOption {
        id: cols[0].clone(),
        label: cols[1].clone(),
        description: cols[2].clone(),
        default: false,
        scope: "restart".into(),
        value: None,
        implies: None,
        needs: None,
        group: None,
        bind_patch_set: None,
    };
    for col in &cols[3..] {
        for tok in col.split_whitespace() {
            if tok == "live" || tok == "restart" {
                opt.scope = tok.to_string();
            } else if let Some(v) = tok.strip_prefix("value=") {
                opt.value = Some(v.to_string());
            } else if let Some(v) = tok.strip_prefix("default=") {
                opt.default = matches!(v, "1" | "on" | "true");
            } else if let Some(v) = tok.strip_prefix("implies=") {
                opt.implies = Some(v.to_string());
            } else if let Some(v) = tok.strip_prefix("needs=") {
                opt.needs = Some(v.to_string());
            } else if let Some(v) = tok.strip_prefix("group=") {
                opt.group = Some(v.to_string());
            }
        }
    }
    Ok(opt)
}

fn detect_engine_family_and_preset(
    rows: &[(usize, String, Vec<String>)],
    runtime: &RuntimeProfile,
    shaders: &ShaderMigrationData,
    code_disp: &CodeDisplayMigrationData,
) -> (String, String) {
    let marker = runtime.metadata.romfs_marker.to_ascii_lowercase();
    let name_lc = runtime.metadata.name.to_ascii_lowercase();
    let args_lc = runtime.metadata.game_args.as_deref().unwrap_or("").to_ascii_lowercase();
    let env_lc = runtime.metadata.game_env.as_deref().unwrap_or("").to_ascii_lowercase();

    if shaders.guest_vulkan.is_some() || !shaders.guest_spirv.is_empty() {
        return ("guest_vk_spirv".into(), "guest_vk_spirv_v1".into());
    }
    if env_lc.contains("dotnet") || marker.ends_with(".dll") || marker.ends_with(".xnb") {
        return ("dotnet_monogame".into(), "dotnet_monogame_v1".into());
    }
    if code_disp.ue_malloc.iter().any(|r| r.contains("UE3"))
        || marker.contains("ue3")
        || marker.contains("cookedconsole")
    {
        return ("ue3".into(), "ue3_v1".into());
    }
    if marker.contains("content/paks/")
        || code_disp.ue_texture_pool.is_some()
        || code_disp.ue_fps_cvar.is_some()
        || !code_disp.ue_ui_rules.is_empty()
        || args_lc.contains("switchvirtualaddressspacesize")
    {
        if runtime.memory.address_space_bits == 39 && runtime.memory.mem_alias >= 0x1_0000_0000 {
            return ("ue5".into(), "ue5_v1".into());
        }
        return ("ue4".into(), "ue4_v1".into());
    }
    if marker.contains("data/managed")
        || marker.contains("il2cpp")
        || marker.ends_with("globalgamemanagers")
        || marker.ends_with("data.unity3d")
        || marker.contains("streamingassets")
        || rows
            .iter()
            .any(|(_, k, v)| k == "fps_lock" && v.iter().any(|c| c.contains("Unity")))
    {
        if runtime.policies.host.core_preempt == "timed_lock_20s" || name_lc.contains("mystery dungeon") {
            return ("unity_2018".into(), "unity_2018_v1".into());
        }
        return ("unity_modern".into(), "unity_modern_v1".into());
    }
    if runtime.pacing.fps_decouple.as_deref() == Some("sead")
        || marker.ends_with(".szs")
        || marker.ends_with(".bfsar")
        || marker.ends_with(".bars")
        || marker.ends_with(".aras")
    {
        return ("nintendo_sead".into(), "nintendo_sead_v1".into());
    }
    if marker.contains(".gfpak") || marker.contains(".trpfd") || marker.contains(".trpfs") {
        return ("game_freak".into(), "game_freak_v1".into());
    }
    if marker.ends_with(".ard") || marker.ends_with(".arh") {
        return ("monolith".into(), "monolith_v1".into());
    }
    if marker.ends_with(".dat") && marker.contains("pk") {
        return ("platinum".into(), "platinum_v1".into());
    }
    if marker.contains("linkdata") || marker.ends_with(".kidssingletondb") {
        return ("ktgl".into(), "ktgl_v1".into());
    }
    ("custom".into(), "custom_v1".into())
}

/// Parses and converts a legacy `games/<id>/game.tsv` into `RuntimeProfile` + separated `shaders/` & `patches.toml` data.
pub fn convert_game_tsv(game_id: &str, tsv_bytes: &[u8]) -> Result<ConvertedProfile, ConvertError> {
    let text = std::str::from_utf8(tsv_bytes).map_err(|e| ConvertError::Parse {
        game_id: game_id.into(),
        line: 0,
        message: format!("invalid UTF-8: {e}"),
    })?;

    let mut rows: Vec<(usize, String, Vec<String>)> = Vec::new();
    for (idx, raw_line) in text.lines().enumerate() {
        let line_no = idx + 1;
        if raw_line.trim().is_empty() || raw_line.trim_start().starts_with('#') {
            continue;
        }
        let mut parts = raw_line.split('\t');
        let key = parts.next().unwrap_or("").trim().to_string();
        let vals: Vec<String> = parts.map(|s| s.trim().to_string()).collect();
        rows.push((line_no, key, vals));
    }

    let mut runtime = RuntimeProfile::default();
    let mut meta = MetaMigrationData::default();
    let mut content = ContentMigrationData::default();
    let mut shaders = ShaderMigrationData::default();
    let mut code_disp = CodeDisplayMigrationData::default();
    let mut dropped_apple = Vec::new();
    let mut counts: BTreeMap<KeyBucket, usize> = BTreeMap::new();

    let mut bump = |b: KeyBucket| {
        *counts.entry(b).or_insert(0) += 1;
    };

    for (line, key, vals) in &rows {
        let joined = vals.join("\t");
        let first = vals.first().map(String::as_str).unwrap_or("");
        match key.as_str() {
            // --- Identity & Launch Metadata (runtime.toml `play`) ---
            "title_id" => {
                runtime.metadata.title_id = first.to_string();
                bump(KeyBucket::RuntimePlay);
            }
            "program_id" => {
                runtime.metadata.program_id = first.to_string();
                bump(KeyBucket::RuntimePlay);
            }
            "name" => {
                runtime.metadata.name = joined;
                bump(KeyBucket::RuntimePlay);
            }
            "package" => {
                runtime.metadata.package = first.to_string();
                bump(KeyBucket::RuntimePlay);
            }
            "modules" => {
                meta.modules = first.split_whitespace().map(str::to_string).collect();
                bump(KeyBucket::Meta);
            }
            "romfs_marker" => {
                runtime.metadata.romfs_marker = joined;
                bump(KeyBucket::RuntimePlay);
            }
            "shader_note" => {
                runtime.metadata.shader_note = joined;
                bump(KeyBucket::RuntimePlay);
            }
            "baseline" => {
                runtime.metadata.baseline = first.parse::<u32>().map_err(|e| ConvertError::Parse {
                    game_id: game_id.into(),
                    line: *line,
                    message: format!("invalid baseline {first:?}: {e}"),
                })?;
                bump(KeyBucket::RuntimePlay);
            }
            "arch" => {
                runtime.metadata.arch = parse_arch(first, game_id, *line)?;
                bump(KeyBucket::RuntimePlay);
            }
            "build" => {
                for arch in vals.iter().filter_map(|v| v.strip_prefix("arch=")) {
                    parse_arch(arch, game_id, *line)?;
                }
                runtime.metadata.builds.push(joined);
                bump(KeyBucket::RuntimePlay);
            }
            "nro_build" => {
                let named = |v: &String| {
                    v.split_once('=')
                        .is_some_and(|(nro, id)| !nro.is_empty() && !id.is_empty())
                };
                if first.is_empty() || vals.len() < 2 || !vals[1..].iter().all(named) {
                    return Err(ConvertError::Parse {
                        game_id: game_id.into(),
                        line: *line,
                        message: "nro_build requires <version> <NRO name>=<build ID>...".into(),
                    });
                }
                runtime.metadata.nro_builds.push(joined);
                bump(KeyBucket::RuntimePlay);
            }
            "android_thread_tuning" => {
                let build = vals.get(1).map(|v| v.trim().to_string()).unwrap_or_default();
                if first.is_empty() || build.is_empty() {
                    return Err(ConvertError::Parse {
                        game_id: game_id.into(),
                        line: *line,
                        message: "android_thread_tuning needs a device model and a main build ID".into(),
                    });
                }
                meta.android_thread_tuning.push((first.to_string(), build));
                bump(KeyBucket::Meta);
            }
            "android_builds" => {
                runtime
                    .metadata
                    .android_builds
                    .extend(first.split_whitespace().map(str::to_string));
                bump(KeyBucket::RuntimePlay);
            }
            "game_args" => {
                runtime.metadata.game_args = Some(joined);
                bump(KeyBucket::RuntimePlay);
            }
            "game_env" => {
                runtime.metadata.game_env = Some(joined);
                bump(KeyBucket::RuntimePlay);
            }
            "fastboot_env" => {
                runtime.metadata.fastboot_env = Some(joined);
                bump(KeyBucket::RuntimePlay);
            }
            "romfs_substitute" => {
                let parts: Vec<&str> = if vals.len() >= 2 {
                    vec![vals[0].as_str(), vals[1].as_str()]
                } else {
                    first.split_whitespace().collect()
                };
                if parts.len() < 2 || parts[0].is_empty() || parts[1].is_empty() {
                    return Err(ConvertError::Parse {
                        game_id: game_id.into(),
                        line: *line,
                        message: "romfs_substitute requires <target> and <replacement>".into(),
                    });
                }
                content.romfs_substitute.push(joined);
                runtime.romfs_substitute.push(RomfsSubstituteSpec {
                    target: parts[0].to_string(),
                    replacement: parts[1].to_string(),
                });
                bump(KeyBucket::Content);
            }
            "romfs_check" => {
                meta.romfs_check.push(joined);
                bump(KeyBucket::Meta);
            }
            "cheats" => {
                runtime.metadata.cheats.push(joined);
                bump(KeyBucket::RuntimePlay);
            }
            "devtools" => {
                runtime.metadata.devtools.push(joined);
                bump(KeyBucket::RuntimePlay);
            }
            "local_play" => {
                runtime.metadata.local_play = Some(joined);
                bump(KeyBucket::RuntimePlay);
            }
            "online_play" => {
                runtime.metadata.online_play = Some(joined);
                bump(KeyBucket::RuntimePlay);
            }
            "link_play" => {
                if !matches!(first, "0" | "1") {
                    return Err(ConvertError::Parse {
                        game_id: game_id.into(),
                        line: *line,
                        message: format!("link_play must be 0 or 1, got {first:?}"),
                    });
                }
                runtime.metadata.link_play = first == "1";
                bump(KeyBucket::RuntimePlay);
            }
            "capture_keys" => {
                runtime.metadata.capture_keys = Some(joined);
                bump(KeyBucket::RuntimePlay);
            }
            "graphics_scale" => {
                runtime.metadata.graphics_scale.push(joined);
                bump(KeyBucket::RuntimePlay);
            }
            "scene_arg" => {
                runtime.metadata.scene_arg.push(joined);
                bump(KeyBucket::RuntimePlay);
            }
            "scene_scale_palette" => {
                if vals.len() < 3 || vals[0].is_empty() || vals[1].is_empty() || vals[2].is_empty() {
                    return Err(ConvertError::Parse {
                        game_id: game_id.into(),
                        line: *line,
                        message: "scene_scale_palette requires <romfs_path> <member_match> <expected_scales>".into(),
                    });
                }
                let expected_scales: Vec<String> = vals[2]
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
                if expected_scales.is_empty() {
                    return Err(ConvertError::Parse {
                        game_id: game_id.into(),
                        line: *line,
                        message: "scene_scale_palette expected_scales must not be empty".into(),
                    });
                }
                runtime
                    .resolution_presets
                    .scene_scale_palette
                    .push(SceneScalePaletteSpec {
                        romfs_path: vals[0].clone(),
                        member_match: vals[1].clone(),
                        expected_scales,
                    });
                bump(KeyBucket::RuntimePlay);
            }
            "scene_output" => {
                if vals.len() < 3 || vals[0].is_empty() || vals[1].is_empty() || vals[2].is_empty() {
                    return Err(ConvertError::Parse {
                        game_id: game_id.into(),
                        line: *line,
                        message: "scene_output requires <window_choice> <WxH> <measured|open>".into(),
                    });
                }
                runtime.resolution_presets.scene_output.push(SceneOutputSpec {
                    window_choice: vals[0].clone(),
                    size: vals[1].clone(),
                    status: vals[2].clone(),
                });
                bump(KeyBucket::RuntimePlay);
            }
            "res_preset" => {
                if vals.len() < 4 || vals[0].is_empty() || vals[1].is_empty() || vals[2].is_empty() {
                    return Err(ConvertError::Parse {
                        game_id: game_id.into(),
                        line: *line,
                        message: "res_preset requires <id> <window_choice> <scene> <label>".into(),
                    });
                }
                runtime.resolution_presets.res_preset.push(ResPresetSpec {
                    id: vals[0].clone(),
                    window_choice: vals[1].clone(),
                    scene: vals[2].clone(),
                    label: vals[3..].join(" ").trim().to_string(),
                });
                bump(KeyBucket::RuntimePlay);
            }
            "res_preset_from" => {
                if vals.len() < 2 || vals[0].is_empty() || vals[1].is_empty() {
                    return Err(ConvertError::Parse {
                        game_id: game_id.into(),
                        line: *line,
                        message: "res_preset_from requires <old_id> <target_id>".into(),
                    });
                }
                runtime.resolution_presets.res_preset_from.push(ResPresetFromSpec {
                    old_id: vals[0].clone(),
                    target_id: vals[1].clone(),
                });
                bump(KeyBucket::RuntimePlay);
            }
            "scene_scale" => {
                if vals.len() < 4 || vals[0].is_empty() || vals[1].is_empty() || vals[2].is_empty() {
                    return Err(ConvertError::Parse {
                        game_id: game_id.into(),
                        line: *line,
                        message: "scene_scale requires <name> <scale> <fixed|floor> <label>".into(),
                    });
                }
                runtime.resolution_presets.scene_scale.push(SceneScaleSpec {
                    name: vals[0].clone(),
                    scale: vals[1].clone(),
                    mode: vals[2].clone(),
                    label: vals[3..].join(" ").trim().to_string(),
                });
                bump(KeyBucket::RuntimePlay);
            }

            // --- Memory (runtime.toml `play`) ---
            "mem_reserve" => {
                runtime.memory.mem_reserve = parse_u64_hex_or_dec(first, game_id, *line)?;
                bump(KeyBucket::RuntimePlay);
            }
            "mem_alias" => {
                runtime.memory.mem_alias = parse_u64_hex_or_dec(first, game_id, *line)?;
                bump(KeyBucket::RuntimePlay);
            }
            "sys_resource" => {
                runtime.memory.sys_resource = parse_u64_hex_or_dec(first, game_id, *line)?;
                bump(KeyBucket::RuntimePlay);
            }
            "app_pool" => {
                runtime.memory.app_pool = parse_u64_hex_or_dec(first, game_id, *line)?;
                bump(KeyBucket::RuntimePlay);
            }
            "mem_stack" => {
                runtime.memory.mem_stack = parse_u64_hex_or_dec(first, game_id, *line)?;
                bump(KeyBucket::RuntimePlay);
            }
            "mem_used" => {
                runtime.memory.mem_used = parse_u64_hex_or_dec(first, game_id, *line)?;
                bump(KeyBucket::RuntimePlay);
            }
            "address_space" => {
                runtime.memory.address_space_bits = first.parse::<u8>().map_err(|e| ConvertError::Parse {
                    game_id: game_id.into(),
                    line: *line,
                    message: format!("invalid address_space {first:?}: {e}"),
                })?;
                bump(KeyBucket::RuntimePlay);
            }
            "stdalloc_cap" => {
                runtime.memory.stdalloc_cap = parse_u64_hex_or_dec(first, game_id, *line)?;
                bump(KeyBucket::RuntimePlay);
            }
            "mem_map_limit" => {
                runtime.memory.mem_map_limit = first != "off" && first != "0";
                bump(KeyBucket::RuntimePlay);
            }

            // --- Pacing (runtime.toml `play`) ---
            "fps_limit" => {
                runtime.pacing.fps_limit = first.parse::<u16>().unwrap_or(0);
                bump(KeyBucket::RuntimePlay);
            }
            "fps_limit_max" => {
                runtime.pacing.fps_limit_max = first.parse::<u16>().unwrap_or(0);
                bump(KeyBucket::RuntimePlay);
            }
            "fps_limit_min" => {
                runtime.pacing.fps_limit_min = first.parse::<u16>().unwrap_or(0);
                bump(KeyBucket::RuntimePlay);
            }
            "fps_target" => {
                runtime.pacing.fps_target = first.parse::<u16>().unwrap_or(0);
                bump(KeyBucket::RuntimePlay);
            }
            "fps_modes" => {
                runtime.pacing.fps_modes = first.split(',').filter_map(|m| m.trim().parse::<u16>().ok()).collect();
                bump(KeyBucket::RuntimePlay);
            }
            "present_interval" => {
                runtime.pacing.present_interval = first.to_string();
                bump(KeyBucket::RuntimePlay);
            }
            "fps_limit_present" => {
                runtime.pacing.fps_limit_present = first == "1" || first == "on" || first == "true";
                bump(KeyBucket::RuntimePlay);
            }
            "fps_hold" => {
                runtime.pacing.fps_hold = first != "off" && first != "0";
                bump(KeyBucket::RuntimePlay);
            }
            "fps_decouple" => {
                runtime.pacing.fps_decouple = Some(first.to_string());
                bump(KeyBucket::RuntimePlay);
            }
            "fps_owned_default" => {
                runtime.pacing.fps_owned_default = first == "1" || first == "on";
                bump(KeyBucket::RuntimePlay);
            }
            "fps_step_elapsed" => {
                runtime.pacing.fps_step_elapsed = first == "1" || first == "on";
                bump(KeyBucket::RuntimePlay);
            }

            // --- Display Defaults (runtime.toml `play`) ---
            "op_mode" => {
                runtime.display_defaults.op_mode = match first {
                    "console" | "auto" | "" => "auto".into(),
                    other => other.to_string(),
                };
                bump(KeyBucket::RuntimePlay);
            }
            "perf_mode" => {
                runtime.display_defaults.perf_mode = first.to_string();
                bump(KeyBucket::RuntimePlay);
            }
            "screen_mode" => {
                runtime.display_defaults.screen_mode = first.to_string();
                if first == "free" {
                    runtime.display_defaults.screen_mode_free = true;
                }
                if vals.len() > 1 {
                    runtime.display_defaults.screen_mode_note = Some(vals[1..].join(" "));
                }
                bump(KeyBucket::RuntimePlay);
            }
            "screen_mode_free" => {
                let enabled = first == "1" || first == "on" || first == "true";
                runtime.display_defaults.screen_mode_free = enabled;
                if enabled && runtime.display_defaults.screen_mode == "default" {
                    runtime.display_defaults.screen_mode = "free".into();
                }
                bump(KeyBucket::RuntimePlay);
            }
            "screen_mode_handheld" => {
                if !first.is_empty() && first != "off" && first != "0" {
                    runtime.display_defaults.screen_mode_handheld = Some(first.to_string());
                    if runtime.display_defaults.screen_mode == "default" {
                        runtime.display_defaults.screen_mode = first.to_string();
                    }
                }
                bump(KeyBucket::RuntimePlay);
            }
            "screen_mode_note" => {
                runtime.display_defaults.screen_mode_note = Some(joined);
                bump(KeyBucket::RuntimePlay);
            }
            "android_window" => {
                runtime.display_defaults.android_window = Some(first.to_string());
                bump(KeyBucket::RuntimePlay);
            }
            "render_base" => {
                runtime.display_defaults.render_base = Some(joined);
                bump(KeyBucket::RuntimePlay);
            }
            "needs_firmware_fonts" => {
                runtime.display_defaults.needs_firmware_fonts = first == "1" || first == "on";
                bump(KeyBucket::RuntimePlay);
            }
            "movie_nv12_colorspace" => {
                runtime.display_defaults.movie_nv12_colorspace = first.parse::<u8>().unwrap_or(0);
                bump(KeyBucket::RuntimePlay);
            }
            "avc_low_latency" => {
                runtime.display_defaults.avc_low_latency = first != "off" && first != "0";
                bump(KeyBucket::RuntimePlay);
            }
            "dlss_standin" => {
                // the app takes any row as on, so a row that says anything else is a mistake
                if first != "1" {
                    return Err(ConvertError::Parse {
                        game_id: game_id.into(),
                        line: *line,
                        message: format!("dlss_standin must be 1 (leave the row out for off), got {first:?}"),
                    });
                }
                runtime.display_defaults.dlss_standin = true;
                bump(KeyBucket::RuntimePlay);
            }
            "ram_saver" => {
                if !matches!(first, "on" | "off") {
                    return Err(ConvertError::Parse {
                        game_id: game_id.into(),
                        line: *line,
                        message: format!("{key} must be on or off, got {first:?}"),
                    });
                }
                runtime.display_defaults.ram_saver = first == "on";
                bump(KeyBucket::RuntimePlay);
            }

            // --- Policies (runtime.toml `play`) ---
            "tex_flush_upload" => {
                if first == "on" && runtime.policies.gpu.tex_upload_track != "flush_and_dirty" {
                    runtime.policies.gpu.tex_upload_track = "flush".into();
                }
                bump(KeyBucket::RuntimePlay);
            }
            "tex_dirty_upload" => {
                if first == "on" {
                    runtime.policies.gpu.tex_upload_track = "flush_and_dirty".into();
                }
                bump(KeyBucket::RuntimePlay);
            }
            "tex_soft" => {
                runtime.policies.gpu.tex_soft_mips = if first == "on" { 1 } else { 0 };
                bump(KeyBucket::RuntimePlay);
            }
            "render_cond" => {
                runtime.policies.gpu.render_cond = first != "off";
                bump(KeyBucket::RuntimePlay);
            }
            "gpu_timestamps" => {
                runtime.policies.gpu.gpu_timestamps = first.to_string();
                bump(KeyBucket::RuntimePlay);
            }
            "image_raw32" => {
                runtime.policies.gpu.image_raw32 = first == "on";
                bump(KeyBucket::RuntimePlay);
            }
            "sparse_plain_all" => {
                runtime.policies.gpu.sparse_textures = match first {
                    "on" => "force_emulated".into(),
                    "off" => "disabled".into(),
                    _ => "auto".into(),
                };
                bump(KeyBucket::RuntimePlay);
            }
            "push_desc_qcom_old" => {
                runtime.policies.gpu.push_desc_qcom_old = first != "off";
                bump(KeyBucket::RuntimePlay);
            }
            "sb_gw" => {
                runtime.policies.gpu.sb_gw = first == "on";
                bump(KeyBucket::RuntimePlay);
            }
            "tail_declared_sizes" | "tail_release" => {
                if !matches!(first, "on" | "off") {
                    return Err(ConvertError::Parse {
                        game_id: game_id.into(),
                        line: *line,
                        message: format!("{key} must be on or off: {first:?}"),
                    });
                }
                let gpu = &mut runtime.policies.gpu;
                if key == "tail_release" {
                    gpu.tail_release = first == "on";
                } else {
                    gpu.tail_declared_sizes = first == "on";
                }
                bump(KeyBucket::RuntimePlay);
            }
            "mem_fileback" => {
                runtime.policies.gpu.mem_fileback = first != "off";
                bump(KeyBucket::RuntimePlay);
            }
            "pool_giveback" => {
                runtime.policies.gpu.pool_giveback = first.to_string();
                bump(KeyBucket::RuntimePlay);
            }
            "tbuf_copy" => {
                runtime.policies.gpu.tbuf_copy = first != "off";
                bump(KeyBucket::RuntimePlay);
            }
            "fg_grid" => {
                runtime.policies.gpu.fg_grid = first == "on";
                bump(KeyBucket::RuntimePlay);
            }
            "fg_compositor_rotate" => {
                runtime.policies.gpu.fg_compositor_rotate = first == "on";
                bump(KeyBucket::RuntimePlay);
            }
            "vconv_range" => {
                runtime.policies.nvn.vconv_range = first != "off";
                bump(KeyBucket::RuntimePlay);
            }
            "core_preempt" => {
                runtime.policies.host.core_preempt = match first {
                    "lock" => "timed_lock_20s".into(),
                    "on" => "yield_on_svc".into(),
                    _ => "off".into(),
                };
                bump(KeyBucket::RuntimePlay);
            }
            "alloc_big_align" => {
                runtime.policies.host.alloc_big_align = first != "off" && first != "0" && first != "false";
                bump(KeyBucket::RuntimePlay);
            }
            "audio_clock" => {
                runtime.policies.host.audio_clock = first.to_string();
                bump(KeyBucket::RuntimePlay);
            }
            "ikb_appear_delay" => {
                runtime.policies.host.ikb_appear_delay = first.parse::<u16>().unwrap_or(0);
                bump(KeyBucket::RuntimePlay);
            }
            "ikb_word_guard" => {
                runtime.policies.host.ikb_word_guard = first == "on";
                bump(KeyBucket::RuntimePlay);
            }
            "thermal_cap" => {
                runtime.policies.power.thermal_cap_30fps = first == "1" || first == "on";
                bump(KeyBucket::RuntimePlay);
            }

            // --- Driver rules & Options (runtime.toml `play`) ---
            "recommend" => {
                let rule = parse_recommend_rule(vals);
                let has_pso_async_off = rule.set_policy.as_deref() == Some("pso_async=off")
                    || rule.actions.iter().any(
                        |a| matches!(a, DriverAction::Setting { key, value } if key == "pso_async" && value == "off"),
                    );
                if has_pso_async_off && rule.when.any {
                    runtime.policies.gpu.pso_async = "sync_on_frame".into();
                }
                runtime.driver_rules.push(rule);
                bump(KeyBucket::RuntimePlay);
            }
            "option" => {
                runtime.options.push(parse_option_row(vals, game_id, *line)?);
                bump(KeyBucket::RuntimePlay);
            }

            // --- Shaders Module Boundary (`shaders` impact) ---
            "shader_versions" => {
                shaders
                    .shader_versions
                    .extend(first.split_whitespace().map(str::to_string));
                bump(KeyBucket::Shaders);
            }
            "shader_groups" => {
                shaders
                    .shader_groups
                    .extend(first.split_whitespace().map(str::to_string));
                bump(KeyBucket::Shaders);
            }
            "shader_key_skip" => {
                shaders.shader_key_skip = Some(first.to_string());
                bump(KeyBucket::Shaders);
            }
            "guest_spirv" => {
                shaders.guest_spirv.push(joined);
                bump(KeyBucket::Shaders);
            }
            "guest_vulkan" => {
                shaders.guest_vulkan = Some(first.to_string());
                shaders.guest_vulkan_mode = vals.get(1).filter(|v| !v.is_empty()).cloned();
                bump(KeyBucket::Shaders);
            }
            "depth_mode" => {
                shaders.depth_mode = Some(first.to_string());
                bump(KeyBucket::Shaders);
            }
            "subgroup_one_lane" => {
                shaders.subgroup_one_lane.push(first.to_string());
                bump(KeyBucket::Shaders);
            }
            "mesh_prepass_cut" => {
                let toks: Vec<&str> = vals.iter().flat_map(|v| v.split_whitespace()).collect();
                if toks.len() < 2 {
                    return Err(ConvertError::Parse {
                        game_id: game_id.into(),
                        line: *line,
                        message: "mesh_prepass_cut requires <prepass_mesh> <colour_mesh> [<map>]".into(),
                    });
                }
                shaders.mesh_prepass_cut.push(joined);
                runtime.shader_hints.mesh_prepass_cut.push(MeshPrepassCut {
                    prepass_mesh: toks[0].to_string(),
                    colour_mesh: toks[1].to_string(),
                    input_map: toks
                        .get(2)
                        .copied()
                        .filter(|m| !m.is_empty() && *m != "-")
                        .map(str::to_string),
                });
                bump(KeyBucket::Shaders);
            }
            "mesh_vegetation_cut" => {
                let toks: Vec<&str> = vals.iter().flat_map(|v| v.split_whitespace()).collect();
                if toks.len() < 2 {
                    return Err(ConvertError::Parse {
                        game_id: game_id.into(),
                        line: *line,
                        message: "mesh_vegetation_cut requires <prepass_mesh> <colour_mesh>".into(),
                    });
                }
                shaders.mesh_vegetation_cut.push(joined);
                runtime.shader_hints.mesh_vegetation_cut.push(MeshVegetationCut {
                    prepass_mesh: toks[0].to_string(),
                    colour_mesh: toks[1].to_string(),
                });
                bump(KeyBucket::Shaders);
            }
            "fs_nan_zero" | "skip_layers" | "mesh_occlusion" => {
                let hashes: Vec<String> = vals
                    .iter()
                    .flat_map(|v| v.split([',', ' ', '\t']))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
                if hashes.is_empty() {
                    return Err(ConvertError::Parse {
                        game_id: game_id.into(),
                        line: *line,
                        message: format!("{key} needs at least one shader hash"),
                    });
                }
                match key.as_str() {
                    "fs_nan_zero" => {
                        shaders.fs_nan_zero.extend(hashes.iter().cloned());
                        runtime.shader_hints.fs_nan_zero.extend(hashes);
                    }
                    "skip_layers" => {
                        shaders.skip_layers.extend(hashes.iter().cloned());
                        runtime.shader_hints.skip_layers.extend(hashes);
                    }
                    "mesh_occlusion" => {
                        shaders.mesh_occlusion.extend(hashes.iter().cloned());
                        runtime.shader_hints.mesh_occlusion.extend(hashes);
                    }
                    _ => unreachable!(),
                }
                bump(KeyBucket::Shaders);
            }
            "depth_split_after" => {
                shaders.depth_split_after = Some(first.to_string());
                bump(KeyBucket::Shaders);
            }
            "centroid_input" => {
                let loc_raw = vals.get(1).map(|v| v.trim()).unwrap_or("");
                let loc = if first.is_empty() || loc_raw.is_empty() {
                    return Err(ConvertError::Parse {
                        game_id: game_id.into(),
                        line: *line,
                        message: "centroid_input needs a shader key and a location".into(),
                    });
                } else {
                    loc_raw.parse::<u32>().map_err(|e| ConvertError::Parse {
                        game_id: game_id.into(),
                        line: *line,
                        message: format!("centroid_input location {loc_raw:?} is invalid: {e}"),
                    })?
                };
                shaders.centroid_input.push((first.to_string(), loc));
                bump(KeyBucket::Shaders);
            }
            "d16_pass_end" => {
                if first.is_empty() {
                    return Err(ConvertError::Parse {
                        game_id: game_id.into(),
                        line: *line,
                        message: "d16_pass_end needs a shader key".into(),
                    });
                }
                shaders.d16_pass_end.push(first.to_string());
                bump(KeyBucket::Shaders);
            }

            // --- Code & Display Module Boundary (`patches.toml` / `display/screen.toml`, `code` / `content` impact) ---
            // fps_plan is the older name of fpslocker_plan, still read everywhere (games/README.md)
            "fpslocker_plan" | "fps_plan" => {
                code_disp.fpslocker_plan.push(joined);
                bump(KeyBucket::PatchesOrDisplay);
            }
            "fps_plan_120" => {
                code_disp.fps_plan_120.push(joined);
                bump(KeyBucket::PatchesOrDisplay);
            }
            "fpslocker" => {
                code_disp.fpslocker.push(joined);
                bump(KeyBucket::PatchesOrDisplay);
            }
            "fps_lock" => {
                code_disp.fps_lock.push(joined);
                bump(KeyBucket::PatchesOrDisplay);
            }
            "fps_memory" => {
                code_disp.fps_memory.push(joined);
                bump(KeyBucket::PatchesOrDisplay);
            }
            "fps_steps" => {
                code_disp.fps_steps.push(joined);
                bump(KeyBucket::PatchesOrDisplay);
            }
            "drs_ctl" => {
                code_disp.drs_ctl.push(joined);
                bump(KeyBucket::PatchesOrDisplay);
            }
            "drs_floor" => {
                code_disp.drs_floor.push(joined);
                bump(KeyBucket::PatchesOrDisplay);
            }
            "aspect_plan" => {
                code_disp.aspect_plan.push(joined);
                bump(KeyBucket::PatchesOrDisplay);
            }
            "aspect" => {
                code_disp.aspect.push(first.to_string());
                bump(KeyBucket::PatchesOrDisplay);
            }
            "window_fn" => {
                code_disp.window_fn.push(joined);
                bump(KeyBucket::PatchesOrDisplay);
            }
            "option_group" => {
                if vals.len() < 3 || vals[..3].iter().any(|v| v.trim().is_empty()) {
                    return Err(ConvertError::Parse {
                        game_id: game_id.into(),
                        line: *line,
                        message: "option_group needs a name, a label and a description".into(),
                    });
                }
                code_disp.option_group.push(joined);
                bump(KeyBucket::PatchesOrDisplay);
            }
            "option_patch" => {
                code_disp.option_patch.push(joined);
                bump(KeyBucket::PatchesOrDisplay);
            }
            "code_word" => {
                let is_lower_hex = |s: &str| s.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'));
                let bad = |message: String| ConvertError::Parse {
                    game_id: game_id.into(),
                    line: *line,
                    message,
                };
                if vals.len() != 4 {
                    return Err(bad(
                        "code_word takes <32-hex build> <aligned 0xoffset> <8-hex expect> <8-hex replace>".into(),
                    ));
                }
                let build_id = vals[0].trim();
                let off_raw = vals[1].trim();
                let expect = vals[2].trim();
                let replace = vals[3].trim();
                if build_id.len() != 32 || !is_lower_hex(build_id) {
                    return Err(bad(format!(
                        "code_word build id must be 32 lowercase hex digits, got {build_id:?}"
                    )));
                }
                let Some(off_hex) = off_raw.strip_prefix("0x") else {
                    return Err(bad(format!("code_word offset must start with 0x, got {off_raw:?}")));
                };
                if off_hex.is_empty() || !is_lower_hex(off_hex) {
                    return Err(bad(format!("code_word offset must be lowercase hex, got {off_raw:?}")));
                }
                let off = u64::from_str_radix(off_hex, 16)
                    .map_err(|e| bad(format!("code_word offset invalid {off_raw:?}: {e}")))?;
                if off % 4 != 0 {
                    return Err(bad(format!("code_word offset must be 4-byte aligned, got {off_raw:?}")));
                }
                if expect.len() != 8 || !is_lower_hex(expect) {
                    return Err(bad(format!(
                        "code_word expect must be 8 lowercase hex digits, got {expect:?}"
                    )));
                }
                if replace.len() != 8 || !is_lower_hex(replace) {
                    return Err(bad(format!(
                        "code_word replace must be 8 lowercase hex digits, got {replace:?}"
                    )));
                }
                if expect == replace {
                    return Err(bad(format!("code_word replace must differ from expect ({expect})")));
                }
                code_disp.code_word.push(joined);
                bump(KeyBucket::PatchesOrDisplay);
            }
            "ue_malloc" => {
                code_disp.ue_malloc.push(joined);
                bump(KeyBucket::PatchesOrDisplay);
            }
            "ue_fps_cvar" => {
                code_disp.ue_fps_cvar = Some(first.to_string());
                bump(KeyBucket::PatchesOrDisplay);
            }
            "ue_texture_pool" => {
                code_disp.ue_texture_pool = first.parse::<u32>().ok();
                bump(KeyBucket::PatchesOrDisplay);
            }
            "variant" => {
                code_disp.variant.push(joined);
                bump(KeyBucket::PatchesOrDisplay);
            }
            "variant_romfs" => {
                code_disp.variant_romfs.push(joined);
                bump(KeyBucket::PatchesOrDisplay);
            }
            k if k.starts_with("ue_ui_") => {
                code_disp.ue_ui_rules.push((k.to_string(), joined));
                bump(KeyBucket::PatchesOrDisplay);
            }

            // --- Apple-only dead keys (dropped automatically) ---
            "app_category" | "ipa" | "zip_store" | "pad_layout" | "present_snap" | "pso_mtl4" | "pso_gpu"
            | "enc_thread" => {
                dropped_apple.push((key.clone(), joined));
                bump(KeyBucket::DroppedApple);
            }

            other => {
                return Err(ConvertError::UnknownKey {
                    game_id: game_id.into(),
                    key: other.to_string(),
                });
            }
        }
    }

    if runtime.metadata.title_id.is_empty() {
        return Err(ConvertError::MissingRequired {
            game_id: game_id.into(),
            key: "title_id",
        });
    }
    if runtime.metadata.name.is_empty() {
        return Err(ConvertError::MissingRequired {
            game_id: game_id.into(),
            key: "name",
        });
    }

    let (family, preset) = detect_engine_family_and_preset(&rows, &runtime, &shaders, &code_disp);
    runtime.engine.family = family;
    runtime.engine.preset = preset;

    Ok(ConvertedProfile {
        game_id: game_id.into(),
        runtime,
        meta,
        content,
        shaders,
        patches_or_display: code_disp,
        dropped_apple_keys: dropped_apple,
        bucket_counts: counts,
    })
}

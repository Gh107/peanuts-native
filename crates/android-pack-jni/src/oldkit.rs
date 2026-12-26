// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! From the unpacked files of an older build kit (`kit-<title ID>-….zip`, the releases up to 0.2.2) to an unsigned
//! `.pnk` kit, which the app then imports like any other kit file (`OldKit`). Each file goes where peanuts-kits puts it
//! (its `kitctl import`), and `profile/runtime.toml` is made from the kit's game.tsv.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use pnk_format::{
    PnkError, TrustPolicy, build_pnk_zip, canonical_tree_digest, validate_zero_game_data,
};
use pnk_profile::RuntimeProfile;

/// The tables of the shader chain, which a kit carries in `shaders/base/` (PnkStore.SHADER_TABLES).
const SHADER_TABLES: [&str; 20] = [
    "shader_facts.tsv",
    "shader_facts_manual.tsv",
    "shader_map.tsv",
    "shader_map.tsv.conflicts.tsv",
    "shader_pairs.tsv",
    "shader_pairs_optional.tsv",
    "shader_files.tsv",
    "shader_optional.tsv",
    "shader_edits.bin",
    "shader_edits_optional.bin",
    "shader_first.tsv",
    "pso_pairs.tsv",
    "pso_pairs_optional.tsv",
    "pso_manifest.tsv",
    "bf_want.tsv",
    "geo_mesh.tsv",
    "dual_want.tsv",
    "vk_delta.tsv",
    "vk_capture.tsv",
    "gl_capture.tsv",
];

/// Profile files that no build kit carries, old or new (build.gradle's nxKits leaves them out).
const LEFT_OUT: [&str; 4] = [
    "README.md",
    "vk_prewarm.bin",
    "vk_programs.bin",
    "pc_build.tsv",
];

/// A kit whose file names no version; every released version counts as newer.
const NO_VERSION: &str = "0.0.0";

fn not_kit() -> PnkError {
    PnkError::new("not_kit", "This file is not a build kit this app can read.")
}

fn not_converted() -> PnkError {
    PnkError::new(
        "convert",
        "This older kit cannot be converted for this version of the app.",
    )
}

fn io_error(e: io::Error) -> PnkError {
    PnkError::new("io", format!("The kit could not be read or saved: {e}"))
}

/// Writes the unsigned `.pnk` of the older kit unpacked in `dir` to `out`, and answers
/// `{"ok":true,"title_id":…,"name":…,"version":…}` once the written file opens and holds every carried file unchanged.
/// `out` is gone after an error.
pub fn pnk_from_folder(dir: &Path, out: &Path) -> Result<String, PnkError> {
    let made = convert(dir, out);
    if made.is_err() {
        let _ = fs::remove_file(out);
    }
    made
}

fn convert(dir: &Path, out: &Path) -> Result<String, PnkError> {
    let head = fs::read_to_string(dir.join("kit.tsv")).map_err(|_| not_kit())?;
    let row = |key: &str| {
        let mut rows = head.lines().filter_map(|l| l.split_once('\t'));
        rows.find(|(k, _)| *k == key).map(|(_, v)| v.trim())
    };
    let id = row("title_id")
        .filter(|t| is_title_id(t))
        .ok_or_else(not_kit)?;
    // a mod kit has a kit.tsv too, with a kind row
    if row("format") != Some("1") || row("kind").is_some() {
        return Err(not_kit());
    }
    let version = row("version")
        .filter(|v| is_semver(v))
        .unwrap_or(NO_VERSION);

    let mut files = BTreeMap::new();
    for (rel, path) in walk(dir).map_err(io_error)? {
        if let Some(to) = place(&rel, id)? {
            files.insert(to, fs::read(path).map_err(io_error)?);
        }
    }
    let seed = "seeds/vk_prewarm.bin";
    if files.get(seed).is_some_and(Vec::is_empty) {
        files.remove(seed); // an old kit of a game without a seed has an empty one
    }
    let game_tsv = files.get("profile/game.tsv").ok_or_else(not_kit)?;
    let profile = pnk_profile::convert_game_tsv(id, game_tsv)
        .map_err(|_| not_converted())?
        .runtime;
    let meta = &profile.metadata;
    if meta.title_id != id || !(meta.program_id.is_empty() || meta.program_id == id) {
        return Err(other_game());
    }
    let runtime = pnk_profile::serialize_runtime_toml(&profile).map_err(|_| not_converted())?;
    files.insert("profile/runtime.toml".into(), runtime.into_bytes());

    let name = meta.name.replace(char::is_control, " ");
    let kit_toml = kit_toml(id, &name, version, &profile, &files)?;
    let entries: Vec<(&str, &[u8], bool)> = files
        .iter()
        .map(|(p, b)| (p.as_str(), b.as_slice(), true))
        .collect();
    let pnk = build_pnk_zip(kit_toml.as_bytes(), None, &entries).map_err(|_| not_converted())?;
    fs::write(out, pnk).map_err(io_error)?;

    let written = fs::read(out).map_err(io_error)?;
    let kit = pnk::load(&written, &TrustPolicy::default()).map_err(|_| not_converted())?;
    if files
        .iter()
        .any(|(path, bytes)| kit.container.get(path) != Some(bytes))
    {
        return Err(PnkError::new(
            "io",
            "The converted kit was not saved correctly. Try again.",
        ));
    }
    let answer = serde_json::json!({"title_id": id, "name": name, "version": version});
    Ok(crate::wrap_ok_json(answer.to_string()))
}

fn other_game() -> PnkError {
    PnkError::new(
        "other_game",
        "This kit holds files that do not belong to its game.",
    )
}

fn is_title_id(s: &str) -> bool {
    s.len() == 16
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
}

/// `X.Y.Z`, with a pre-release or build part or without.
fn is_semver(v: &str) -> bool {
    let core: Vec<&str> = v
        .split(['-', '+'])
        .next()
        .unwrap_or("")
        .split('.')
        .collect();
    core.len() == 3
        && core
            .iter()
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b))
}

/// Every file below `dir`, by its path relative to `dir` with `/` separators.
fn walk(dir: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    let (mut out, mut dirs) = (Vec::new(), vec![(String::new(), dir.to_path_buf())]);
    while let Some((prefix, d)) = dirs.pop() {
        for entry in fs::read_dir(d)? {
            let entry = entry?;
            let rel = format!("{prefix}{}", entry.file_name().to_string_lossy());
            if entry.file_type()?.is_dir() {
                dirs.push((rel + "/", entry.path()));
            } else {
                out.push((rel, entry.path()));
            }
        }
    }
    Ok(out)
}

/// Where a file of the older kit goes in the `.pnk`, or None when no `.pnk` carries it. Its compiled profile.bin stays
/// behind, as the app compiles its own, and so do the shader programs, which the app brings.
fn place(rel: &str, id: &str) -> Result<Option<String>, PnkError> {
    let lower = rel.to_ascii_lowercase();
    if lower.ends_with(".py") || lower.ends_with(".pyc") || validate_zero_game_data(rel).is_err() {
        return Err(PnkError::new(
            "code",
            "This kit holds program code or game files, which a kit file may not bring.",
        ));
    }
    if rel == "kit.tsv" {
        return Ok(None);
    }
    if let Some(play) = rel.strip_prefix(&format!("profiles/{id}.")) {
        return match play {
            "seed" => Ok(Some("seeds/vk_prewarm.bin".into())), // the profile's vk_prewarm.bin, byte for byte
            "profile.bin" | "programs" => Ok(None),
            _ => Err(other_game()),
        };
    }
    let sub = rel
        .strip_prefix(&format!("dm/games/{id}/"))
        .ok_or_else(other_game)?;
    let build_output = |p: &str| ["__pycache__", ".DS_Store", "bin", "obj"].contains(&p);
    Ok(
        if LEFT_OUT.contains(&sub)
            || sub.starts_with("mod_ports/")
            || sub.split('/').any(build_output)
        {
            None
        } else if SHADER_TABLES.contains(&sub) {
            Some(format!("shaders/base/{sub}"))
        } else {
            Some(format!("profile/{sub}"))
        },
    )
}

/// Text as a TOML string: JSON's escapes are TOML's too, and `s` has no control characters (DEL is the one that differs).
fn toml_str(s: &str) -> String {
    serde_json::Value::from(s).to_string()
}

/// kit.toml as peanuts-kits writes it for the same profile, without what the older file does not say: no authors, licence,
/// release date or source.
fn kit_toml(
    id: &str,
    name: &str,
    version: &str,
    profile: &RuntimeProfile,
    files: &BTreeMap<String, Vec<u8>>,
) -> Result<String, PnkError> {
    let meta = &profile.metadata;
    let mut t = format!(
        "format = \"pnk/1\"\nid = \"peanuts/{}\"\ntitle_id = \"{id}\"\nname = {}\nversion = \"{version}\"\n\n\
         [abi]\ncore_api = 2\nmin_app = \"0.2.3\"\nprofile_schema = 8\nshader_chain = 2\n",
        id.to_ascii_lowercase(),
        toml_str(name),
    );
    if meta.baseline > 0 {
        t += &format!("engine_baseline = {}\n", meta.baseline);
    }
    let engine = match profile.engine.family.as_str() {
        "nintendo_sead" => "nintendo",
        "ue4" => "ue4",
        "ue5" => "ue5",
        f if f.starts_with("unity") => "unity",
        _ => "custom",
    };
    t += &format!("\n[game]\nprogram_id = \"{id}\"\nengine = \"{engine}\"\n");
    if !meta.romfs_marker.is_empty() {
        let marker = meta.romfs_marker.replace(char::is_control, " ");
        t += &format!("romfs_marker = {}\n", toml_str(&marker));
    }
    let mut seen = BTreeSet::new();
    for build in &meta.builds {
        let cols: Vec<&str> = build.split('\t').collect();
        let tag = cols[0];
        let display = cols.get(1).copied().unwrap_or("");
        let col = |p: &str| cols.iter().find_map(|c| c.strip_prefix(p));
        let main = col("main=").ok_or_else(not_converted)?;
        // a display version two builds share (or none) is told apart by the build's own tag
        let key = if display.is_empty() || !seen.insert(display) {
            format!("{display} ({tag})").trim().to_string()
        } else {
            display.to_string()
        };
        t += &format!("\n[builds.{}]\nmain = {}\n", toml_str(&key), toml_str(main));
        if let Some(sdk) = col("sdk=") {
            t += &format!("sdk = {}\n", toml_str(sdk));
        }
        t += "status = \"supported\"\nshaders = \"base\"\n";
    }
    t += "\n[capabilities]\nruntime_tuning = true\n\n[modules]\n";
    let refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(p, b)| (p.as_str(), b.as_slice()))
        .collect();
    for (module, digest) in canonical_tree_digest(&refs).map_err(|_| not_converted())? {
        let impact = match module.as_str() {
            "profile" => "code",
            "shaders" => "shaders",
            _ => "play", // seeds
        };
        t += &format!("{module} = {{ sha256 = \"{digest}\", impact = \"{impact}\" }}\n");
    }
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0100000000010000";
    const GAME_TSV: &str = "title_id\t0100000000010000\nname\tA \"Test\" Game\npackage\ttest\nbaseline\t2\n\
        romfs_marker\tSoundData/a.aras\nbuild\t0\t1.0.0\tmain=aa11\tsdk=bb22\nbuild\t1\t1.0.0\tmain=cc33\n";

    /// An older kit's folder with one file more or changed, and the `.pnk` path beside it; both go with the value.
    struct Kit(PathBuf);

    impl Kit {
        fn new(test: &str, extra: &[(&str, &str)]) -> Self {
            let root =
                std::env::temp_dir().join(format!("pn-oldkit-{}-{test}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            let kit = Self(root);
            kit.put(
                "kit.tsv",
                &format!("format\t1\ntitle_id\t{ID}\nversion\t1.2.3\n"),
            );
            kit.put(&format!("dm/games/{ID}/game.tsv"), GAME_TSV);
            kit.put(&format!("dm/games/{ID}/shader_map.tsv"), "a\tb\n");
            kit.put(&format!("dm/games/{ID}/speedfix/a.bin"), "\0\r\n");
            kit.put(&format!("profiles/{ID}.profile.bin"), "compiled");
            kit.put(&format!("profiles/{ID}.seed"), "seed");
            for (rel, text) in extra {
                kit.put(rel, text);
            }
            kit
        }
        fn put(&self, rel: &str, text: &str) {
            let p = self.0.join("kit").join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        }
        fn out(&self) -> PathBuf {
            self.0.join("out.pnk")
        }
        fn convert(&self) -> Result<String, PnkError> {
            fs::write(self.out(), "an earlier file").unwrap();
            pnk_from_folder(&self.0.join("kit"), &self.out())
        }
        /// The code it is refused with; no file may be left.
        fn refused(&self) -> String {
            let code = self.convert().unwrap_err().code;
            assert!(!self.out().exists());
            code
        }
    }

    impl Drop for Kit {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn an_older_kit_becomes_an_unsigned_pnk() {
        let kit = Kit::new("round", &[]);
        let answer: serde_json::Value = serde_json::from_str(&kit.convert().unwrap()).unwrap();
        assert_eq!(
            answer,
            serde_json::json!({"ok": true, "title_id": ID, "name": "A \"Test\" Game", "version": "1.2.3"})
        );
        let pnk = pnk::load(&fs::read(kit.out()).unwrap(), &TrustPolicy::default()).unwrap();
        let paths: Vec<&str> = pnk.container.entries.keys().map(String::as_str).collect();
        assert_eq!(
            paths,
            [
                "kit.toml",
                "profile/game.tsv",
                "profile/runtime.toml",
                "profile/speedfix/a.bin",
                "seeds/vk_prewarm.bin",
                "shaders/base/shader_map.tsv"
            ]
        );
        assert_eq!(
            pnk.container.get("profile/speedfix/a.bin"),
            Some(&b"\0\r\n"[..])
        );
        assert_eq!(pnk.verification.state, pnk_format::SignatureState::Unsigned);
        assert_eq!(pnk.manifest.abi.engine_baseline, 2);
        assert_eq!(pnk.manifest.source, None);
        let builds: Vec<&str> = pnk.manifest.builds.keys().map(String::as_str).collect();
        assert_eq!(builds, ["1.0.0", "1.0.0 (1)"]);
    }

    #[test]
    fn shader_edits_and_first_tables_go_to_shaders_base() {
        let extra = [
            (format!("dm/games/{ID}/shader_edits.bin"), "ed"),
            (format!("dm/games/{ID}/shader_edits_optional.bin"), "eo"),
            (format!("dm/games/{ID}/shader_first.tsv"), "a\tb\n"),
        ];
        let refs: Vec<(&str, &str)> = extra.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        let kit = Kit::new("shader-edits-first", &refs);
        let answer: serde_json::Value = serde_json::from_str(&kit.convert().unwrap()).unwrap();
        assert_eq!(answer["ok"], true);
        let pnk = pnk::load(&fs::read(kit.out()).unwrap(), &TrustPolicy::default()).unwrap();
        assert_eq!(
            pnk.container.get("shaders/base/shader_edits.bin"),
            Some(&b"ed"[..])
        );
        assert_eq!(
            pnk.container.get("shaders/base/shader_edits_optional.bin"),
            Some(&b"eo"[..])
        );
        assert_eq!(
            pnk.container.get("shaders/base/shader_first.tsv"),
            Some(&b"a\tb\n"[..])
        );
        for name in [
            "profile/shader_edits.bin",
            "profile/shader_edits_optional.bin",
            "profile/shader_first.tsv",
        ] {
            assert_eq!(pnk.container.get(name), None, "{name}");
        }
    }

    #[test]
    fn a_kit_without_version_or_seed_has_none() {
        let seed = format!("profiles/{ID}.seed");
        let tsv = format!("format\t1\ntitle_id\t{ID}\nversion\t1.2.3 unsigned\n");
        let kit = Kit::new("bare", &[("kit.tsv", &tsv), (&seed, "")]);
        assert!(kit.convert().unwrap().contains("\"version\":\"0.0.0\""));
        let pnk = pnk::load(&fs::read(kit.out()).unwrap(), &TrustPolicy::default()).unwrap();
        assert_eq!(pnk.container.get("seeds/vk_prewarm.bin"), None);
    }

    #[test]
    fn code_and_game_files_are_refused() {
        for name in ["patches.py", "__pycache__/patches.pyc", "main.nso"] {
            let rel = format!("dm/games/{ID}/{name}");
            assert_eq!(Kit::new("code", &[(&rel, "x")]).refused(), "code", "{name}");
        }
    }

    #[test]
    fn files_of_another_game_are_refused() {
        let other = GAME_TSV.replace(ID, "0100000000020000");
        let own = format!("dm/games/{ID}/game.tsv");
        for (rel, text) in [
            ("dm/games/0100000000020000/game.tsv", GAME_TSV),
            ("profiles/0100000000020000.seed", "x"),
            (own.as_str(), other.as_str()),
        ] {
            assert_eq!(
                Kit::new("other", &[(rel, text)]).refused(),
                "other_game",
                "{rel}"
            );
        }
    }

    #[test]
    fn what_is_no_kit_is_refused() {
        for tsv in [
            "",
            "format\t2\ntitle_id\t0100000000010000\n",
            "format\t1\ntitle_id\t../../x\n",
            "format\t1\nkind\tmod\ntitle_id\t0100000000010000\n",
        ] {
            assert_eq!(
                Kit::new("not", &[("kit.tsv", tsv)]).refused(),
                "not_kit",
                "{tsv}"
            );
        }
        for gone in ["kit.tsv".to_string(), format!("dm/games/{ID}/game.tsv")] {
            let kit = Kit::new("gone", &[]);
            fs::remove_file(kit.0.join("kit").join(&gone)).unwrap();
            assert_eq!(kit.refused(), "not_kit", "{gone}");
        }
    }

    #[test]
    fn settings_that_do_not_convert_are_refused() {
        let rel = format!("dm/games/{ID}/game.tsv");
        for row in ["no_such_key\t1\n", "build\t2\t1.1.0\tsdk=aa\n"] {
            let text = format!("{GAME_TSV}{row}");
            assert_eq!(
                Kit::new("convert", &[(&rel, &text)]).refused(),
                "convert",
                "{row}"
            );
        }
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx

//! What this version makes of kits, keys and archives it was not written for: from a later version, or made to deceive.

use std::collections::{HashMap, HashSet};

use ed25519_dalek::SigningKey;
use pnk::{install_kit_file, load};
use pnk_format::{
    BuildStatus, CompatConfidence, CompatStatus, DelegationRole, GameEngine, KitManifest, NEEDS_NEWER_APP, TrustPolicy,
    TrustTier, UpdateImpact, build_pnk_zip, build_pnk_zip_with_cert, canonical_tree_digest, diff_kits, key_id_hex,
    open_container, parse_and_verify_delegations, parse_kit_manifest, sign_kit_cert, sign_kit_toml, sign_signed_toml,
    unknown_words,
};

const RUNTIME: &[u8] = b"format = \"pnk-runtime/1\"\n[metadata]\ntitle_id = \"010000000000BEEF\"\n";
const PLAIN: &[(&str, &[u8])] = &[("profile/runtime.toml", RUNTIME)];

fn kit_toml(files: &[(&str, &[u8])]) -> String {
    let modules: String = canonical_tree_digest(files)
        .unwrap()
        .iter()
        .map(|(m, d)| format!("{m} = {{ sha256 = \"{d}\", impact = \"code\" }}\n"))
        .collect();
    format!(
        "format = \"pnk/1\"\nid = \"peanuts/x\"\ntitle_id = \"010000000000BEEF\"\nname = \"T\"\nversion = \"1.0.0\"\n\
         [abi]\ncore_api = 2\nmin_app = \"0.4.0\"\nprofile_schema = 8\nshader_chain = 2\nengine_baseline = 1\n\
         [game]\nprogram_id = \"010000000000BEEF\"\nengine = \"custom\"\n\
         [builds.\"1.0\"]\nmain = \"AABBCCDDEEFF00112233445566778899\"\nstatus = \"verified\"\nshaders = \"base\"\n\
         [capabilities]\n[modules]\n{modules}"
    )
}

fn zip(toml: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
    let entries: Vec<_> = files.iter().map(|(p, b)| (*p, *b, true)).collect();
    build_pnk_zip(toml.as_bytes(), None, &entries).unwrap()
}

/// The error code of a kit with one change in kit.toml, or `ok`.
fn read(files: &[(&str, &[u8])], from: &str, to: &str) -> String {
    let toml = kit_toml(files);
    assert!(toml.contains(from), "{from}");
    match load(&zip(&toml.replace(from, to), files), &TrustPolicy::default()) {
        Ok(_) => "ok".into(),
        Err(e) => e.code,
    }
}

#[test]
fn words_of_a_later_version_do_not_make_a_kit_unreadable() {
    let toml = kit_toml(PLAIN)
        .replace("engine = \"custom\"", "engine = \"godot\"")
        .replace("status = \"verified\"", "status = \"gold\"")
        .replace("impact = \"code\"", "impact = \"driver\"");
    let compat = b"format = \"pnk-compat/1\"\n[overall]\nstatus = \"flawless\"\nconfidence = \"tester-verified\"\n\
        [features]\naudio = \"great\"\n[[known_issues]]\nid = \"a\"\nseverity = \"tiny\"\nsummary = \"x\"\n";
    let files: &[(&str, &[u8])] = &[("profile/runtime.toml", RUNTIME), ("compat.toml", compat)];
    let later = kit_toml(files)
        .replace("engine = \"custom\"", "engine = \"godot\"")
        .replace("status = \"verified\"", "status = \"gold\"");
    let kit = load(&zip(&later, files), &TrustPolicy::default()).unwrap();
    assert_eq!(kit.manifest.game.engine, GameEngine::Unknown);
    assert_eq!(kit.manifest.builds["1.0"].status, BuildStatus::Untested);
    let report = kit.compat.unwrap();
    assert_eq!(
        (report.overall.status, report.overall.confidence),
        (CompatStatus::Unknown, CompatConfidence::Unknown)
    );
    assert_eq!(report.features.audio.as_deref(), Some("great"));
    // The impact it does not know asks for the most.
    assert_eq!(
        parse_kit_manifest(toml.as_bytes()).unwrap().modules["profile"].impact,
        UpdateImpact::Code
    );
    // Who writes a kit hears of every one of them.
    assert_eq!(unknown_words(toml.as_bytes(), Some(compat)).len(), 3 + 4);
    assert!(unknown_words(kit_toml(PLAIN).as_bytes(), None).is_empty());
}

#[test]
fn what_cannot_be_ignored_names_the_newer_app() {
    let abi = "core_api = 2";
    let needs = "core_api = 2\nneeds = [\"kit.audio\"]";
    assert_eq!(read(PLAIN, abi, needs), "ok", "needs alone is for the app to judge");

    let audio = format!(
        "[modules]\naudio = {{ sha256 = \"{}\", impact = \"play\" }}\n",
        "0".repeat(64)
    );
    assert_eq!(
        read(PLAIN, "[modules]\n", &audio),
        "schema:modules",
        "a mistake in the kit"
    );
    let toml = kit_toml(PLAIN).replace(abi, needs).replace("[modules]\n", &audio);
    let e = load(&zip(&toml, PLAIN), &TrustPolicy::default()).unwrap_err();
    assert_eq!(e.code, NEEDS_NEWER_APP);
    // Peanuts Native reads the version out of this sentence: it stays as it is within 1.x.
    assert!(
        e.message
            .starts_with("the kit needs a newer app, 0.4.0 or later (kit.audio)"),
        "{e}"
    );

    let shaders = "shaders = \"stack:a,b\"";
    assert_eq!(read(PLAIN, "shaders = \"base\"", shaders), "schema:builds.shaders");
    let toml = kit_toml(PLAIN)
        .replace(abi, needs)
        .replace("shaders = \"base\"", shaders);
    assert_eq!(parse_kit_manifest(toml.as_bytes()).unwrap_err().code, NEEDS_NEWER_APP);

    let patches: &[u8] = b"format = \"patch-ops/1\"\n[[op]]\nop = \"fsel\"\n";
    let files: &[(&str, &[u8])] = &[("profile/runtime.toml", RUNTIME), ("profile/patches.toml", patches)];
    assert_eq!(read(files, abi, needs), NEEDS_NEWER_APP);
    assert_eq!(read(files, abi, abi), "schema:op");

    // A driver no phone of this version has: its rows wait for one that does.
    let driver = b"format = \"pnk-runtime/1\"\n[driver_overrides.kosmickrisp]\na = 1\n";
    assert_eq!(read(&[("profile/runtime.toml", driver)], abi, abi), "ok");
}

fn public(seed: u8) -> [u8; 32] {
    SigningKey::from_bytes(&[seed; 32]).verifying_key().to_bytes()
}

fn delegation(seed: u8, role: &str) -> String {
    let k = public(seed);
    format!(
        "[[delegations]]\nkey_id = \"{}\"\npubkey = \"{}\"\nrole = \"{role}\"\n",
        key_id_hex(&k),
        hex::encode(k)
    )
}

#[test]
fn a_role_of_a_later_version_does_not_cost_the_list() {
    let root = public(1);
    let roots = HashMap::from([(key_id_hex(&root), root)]);
    let body = format!(
        "format = \"pnk-delegations/1\"\nserial = 2\n{}{}{}",
        delegation(2, "official_catalog"),
        "[[delegations]]\nrole = \"tester\"\nkey = \"of another kind\"\n",
        delegation(3, "maintainer")
    );
    let signed = sign_signed_toml(&[1; 32], body.as_bytes()).unwrap();
    let doc = parse_and_verify_delegations(&signed, &roots, &HashSet::new()).unwrap();
    assert_eq!((doc.entries.len(), doc.serial), (2, 2));
    assert_eq!(doc.skipped_roles, ["tester"]);
}

/// The tier of a kit signed by key 2 with this kit.cert, or the error code.
fn tier(cert: Option<&[u8]>, policy: &TrustPolicy) -> Result<TrustTier, String> {
    let toml = kit_toml(PLAIN);
    let sig = sign_kit_toml(&[2; 32], toml.as_bytes());
    let zip = build_pnk_zip_with_cert(
        toml.as_bytes(),
        Some(&sig),
        cert,
        &[("profile/runtime.toml", RUNTIME, true)],
    );
    load(&zip.unwrap(), policy)
        .map(|k| k.verification.tier)
        .map_err(|e| e.code)
}

#[test]
fn a_role_gives_the_same_tier_by_certificate_and_by_delegation() {
    let (root, key) = (public(1), public(2));
    let mut by_cert = TrustPolicy::default();
    by_cert.root_keys.insert(key_id_hex(&root), root);
    for (role, want) in [
        (DelegationRole::OfficialCatalog, TrustTier::Official),
        (DelegationRole::TrustedCi, TrustTier::Official),
        (DelegationRole::Maintainer, TrustTier::TrustedCreator),
    ] {
        assert_eq!(role.tier(), want);
        let cert = sign_kit_cert(&[1; 32], &key, role, &[], None, None).unwrap();
        assert_eq!(tier(Some(&cert), &by_cert), Ok(want), "{role:?} by kit.cert");
        let mut by_list = TrustPolicy::default();
        let keys = match want {
            TrustTier::Official => &mut by_list.official_keys,
            _ => &mut by_list.trusted_creator_keys,
        };
        keys.insert(key_id_hex(&key), key);
        assert_eq!(tier(None, &by_list), Ok(want), "{role:?} by delegations.toml");
    }
}

#[test]
fn a_certificate_that_cannot_be_used_takes_nothing_from_a_known_key() {
    let (root, key) = (public(1), public(2));
    let mut policy = TrustPolicy::default();
    policy.root_keys.insert(key_id_hex(&root), root);
    policy.now_utc_date = Some("2026-12-24".into());
    let role = DelegationRole::OfficialCatalog;
    let expired = sign_kit_cert(&[1; 32], &key, role, &[], None, Some("2026-01-01")).unwrap();
    let other_title = sign_kit_cert(&[1; 32], &key, role, &["0100000000010000"], None, None).unwrap();
    let mut broken = sign_kit_cert(&[1; 32], &key, role, &[], None, None).unwrap();
    broken[30] ^= 1;
    let new_role = format!(
        "format = \"pnk-cert/1\"\ndelegated_key_id = \"{}\"\ndelegated_pubkey = \"{}\"\nrole = \"tester\"\n",
        key_id_hex(&key),
        hex::encode(key)
    );
    let new_role = sign_signed_toml(&[1; 32], new_role.as_bytes()).unwrap();

    // Without another word for the key, the certificate is all there is.
    assert_eq!(tier(Some(&expired), &policy), Err("expired".into()));
    assert_eq!(tier(Some(&other_title), &policy), Err("scope".into()));
    assert_eq!(tier(Some(&broken), &policy), Err("signature".into()));
    assert_eq!(tier(Some(&new_role), &policy), Ok(TrustTier::LocalUnsigned));

    policy.official_keys.insert(key_id_hex(&key), key);
    for cert in [&expired, &other_title, &broken, &new_role] {
        assert_eq!(tier(Some(cert), &policy), Ok(TrustTier::Official));
    }
    // A revoked key stays revoked, whoever else vouches for it.
    policy.revoked_key_ids.insert(key_id_hex(&key));
    assert_eq!(tier(Some(&expired), &policy), Err("revoked".into()));
}

#[test]
fn an_update_says_what_it_asks_for_when_only_kit_toml_changed() {
    let read = |t: &str| -> KitManifest { parse_kit_manifest(t.as_bytes()).unwrap() };
    let toml = kit_toml(PLAIN);
    let old = read(&toml);
    let check = |from: &str, to: &str, impact: UpdateImpact, part: Option<&str>| {
        assert!(toml.contains(from), "{from}");
        let d = diff_kits(&old, &read(&toml.replacen(from, to, 1)));
        assert!(d.metadata_changed, "{to}");
        assert_eq!(d.impact, impact, "{to}");
        let parts: Vec<_> = d.changes.iter().map(|c| c.module.as_str()).collect();
        assert_eq!(parts, Vec::from_iter(part), "{to}");
    };
    use UpdateImpact::{Code, Content, Meta, Play, Shaders};
    check("engine_baseline = 1", "engine_baseline = 3", Play, Some("abi"));
    check(
        "engine_baseline = 1",
        "engine_baseline = 1\nengine_holds = [{ gate = \"a\", reason = \"b\" }]",
        Play,
        Some("abi"),
    );
    check(
        "[capabilities]\n",
        "[capabilities]\nraw_code_cuts = true\n",
        Code,
        Some("capabilities"),
    );
    check(
        "[capabilities]\n",
        "[capabilities]\ncontent_recipes = true\n",
        Content,
        Some("capabilities"),
    );
    check(
        "shaders = \"base\"",
        "shaders = \"standalone:b2\"",
        Shaders,
        Some("builds"),
    );
    check("main = \"AA", "main = \"BB", Code, Some("builds"));
    // These say something about the kit. The game stays as it is built.
    check("status = \"verified\"", "status = \"supported\"", Meta, None);
    check("core_api = 2", "core_api = 2\nneeds = [\"a.b\"]", Meta, None);
}

#[test]
fn two_names_for_one_file_are_refused() {
    let toml = kit_toml(PLAIN);
    for bad in [
        "profile/runtime.toml.",
        "profile/runtime.toml ",
        "profile/Runtime.toml",
        "profile/runtime.toml/x",
        "profile/runtime\u{17f}.toml",
        "profile/runtime.toml::$DATA",
        "profile/a\u{202e}b",
        "profile\\a",
        "Profile/other.toml",
        "profile/../a",
    ] {
        let two = [("profile/runtime.toml", RUNTIME, true), (bad, RUNTIME, true)];
        assert!(build_pnk_zip(toml.as_bytes(), None, &two).is_err(), "written: {bad:?}");
        // The reader does not trust the writer: the same name put into the finished archive.
        let stand_in = "z".repeat(bad.len());
        let path = format!("profile/{}", &stand_in[8..]);
        let two = [("profile/runtime.toml", RUNTIME, true), (path.as_str(), RUNTIME, true)];
        let good = build_pnk_zip(toml.as_bytes(), None, &two).unwrap();
        assert!(open_container(&good).is_ok());
        assert!(
            open_container(&replace(&good, path.as_bytes(), bad.as_bytes())).is_err(),
            "read: {bad:?}"
        );
    }
}

fn replace(data: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    assert_eq!(from.len(), to.len());
    let mut out = data.to_vec();
    for i in 0..=out.len() - from.len() {
        if &out[i..i + from.len()] == from {
            out[i..i + to.len()].copy_from_slice(to);
        }
    }
    out
}

/// Where the central directory of `zip` begins and its end record is.
fn ends(zip: &[u8]) -> (usize, usize) {
    let e = zip.len() - 22;
    (u32::from_le_bytes(zip[e + 16..e + 20].try_into().unwrap()) as usize, e)
}

#[test]
fn an_archive_another_reader_could_take_for_another_is_refused() {
    let good = zip(&kit_toml(PLAIN), PLAIN);
    assert!(open_container(&good).is_ok());
    let (cd, end) = ends(&good);
    let refused = |z: Vec<u8>, what: &str| {
        let e = open_container(&z).expect_err(what);
        assert_eq!(e.code, "zip", "{what}: {e}");
    };
    // A second directory in the comment.
    let mut z = good.clone();
    z.extend_from_slice(&good[cd..]);
    let comment = (good.len() - cd) as u16;
    z[end + 20..end + 22].copy_from_slice(&comment.to_le_bytes());
    refused(z, "comment");
    // Bytes nobody names, between the last file and the directory.
    let mut z = good[..cd].to_vec();
    z.extend_from_slice(b"PK\x03\x04HIDDEN");
    let moved = z.len() as u32;
    z.extend_from_slice(&good[cd..]);
    let e = z.len() - 22;
    z[e + 16..e + 20].copy_from_slice(&moved.to_le_bytes());
    refused(z, "gap");
    // The same between the directory and its end record.
    let mut z = good[..end].to_vec();
    z.extend_from_slice(b"XX");
    z.extend_from_slice(&good[end..]);
    refused(z, "gap before the end record");
    // The local header of the second file names another size.
    let second = 30 + 8 + kit_toml(PLAIN).len();
    assert_eq!(&good[second..second + 4], b"PK\x03\x04");
    let mut z = good.clone();
    z[second + 22] ^= 1;
    refused(z, "local header");
    // Sizes behind the data.
    let mut z = good.clone();
    z[6] |= 8;
    z[cd + 8] |= 8;
    refused(z, "data descriptor");
}

#[test]
fn a_toml_file_has_a_limit_of_its_own() {
    let big = format!("format = \"pnk-compat/1\"\n#{}\n", "x".repeat(1024 * 1024));
    let z = build_pnk_zip(
        kit_toml(PLAIN).as_bytes(),
        None,
        &[("compat.toml", big.as_bytes(), true)],
    )
    .unwrap();
    assert_eq!(open_container(&z).unwrap_err().code, "size");
}

#[test]
fn a_kit_from_later_installs_beside_its_unknown_words() {
    let dir = std::env::temp_dir().join(format!("pnk-later-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let toml = kit_toml(PLAIN).replace("status = \"verified\"", "status = \"gold\"");
    let file = dir.join("k.pnk");
    std::fs::write(&file, zip(&toml, PLAIN)).unwrap();
    let r = install_kit_file(&file, &dir.join("out"), &TrustPolicy::default(), true).unwrap();
    assert_eq!(r.version, "1.0.0");
    std::fs::remove_dir_all(&dir).unwrap();
}

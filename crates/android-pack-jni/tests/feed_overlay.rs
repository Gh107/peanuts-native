//! The signed kit feed and the streaming overlay plan, as the app's calls answer them (made-up feed, keys and RomFS).

use archives::romfs::build_romfs;

#[test]
fn feed_verification_and_streaming_overlay_plan() {
    use ed25519_dalek::{Signer, SigningKey};
    use peanuts_pack::feed::verify_and_filter_feed_json;
    use peanuts_pack::streaming_overlay::{normalize_rel_path, plan_streaming_overlay_json};

    let tmp = std::env::temp_dir().join(format!("peanuts_pnk_feed_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // 1. The feed checked and compared with the app's baseline window
    let (floor, current) = (peanuts_pack::EPOCH_FLOOR, peanuts_pack::EPOCH_CURRENT);
    let feed_json = serde_json::json!({
        "version": 1,
        "channel": "official",
        "generated_at": "2026-12-14T12:00:00Z",
        "kits": [
            {
                "title_id": "0100000000010000",
                "name": "SmokeKit",
                "kit_version": "1.0.0",
                "tier": "official",
                "engine_baseline": current,
                "core_api": 2,
                "sha256": "11".repeat(32),
                "download_url": "https://example.invalid/smoke-1.0.0.pnk"
            },
            {
                "title_id": "0100000000020000",
                "name": "FutureKit",
                "kit_version": "2.0.0",
                "tier": "trusted",
                "engine_baseline": current + 1,
                "core_api": 2,
                "sha256": "22".repeat(32),
                "download_url": "https://example.invalid/future-2.0.0.pnk"
            }
        ]
    })
    .to_string();
    let sk = SigningKey::from_bytes(&[0x33u8; 32]);
    let sig_hex = hex::encode(sk.sign(feed_json.as_bytes()).to_bytes());
    let pk_hex = hex::encode(sk.verifying_key().to_bytes());

    let res_json = verify_and_filter_feed_json(&feed_json, &sig_hex, &pk_hex, "[]", floor, current);
    let res: serde_json::Value = serde_json::from_str(&res_json).unwrap();
    assert_eq!(res["ok"], true);
    assert_eq!(res["signature_verified"], true);
    assert_eq!(res["entries"][0]["action"], "install");
    assert_eq!(res["entries"][1]["action"], "incompatible_epoch");

    let bad_res_json = verify_and_filter_feed_json(
        &feed_json.replacen("SmokeKit", "BadKit", 1),
        &sig_hex,
        &pk_hex,
        "[]",
        floor,
        current,
    );
    let bad_res: serde_json::Value = serde_json::from_str(&bad_res_json).unwrap();
    assert_eq!(bad_res["ok"], false);
    assert_eq!(bad_res["signature_verified"], false);

    // 2. The overlay plan over a made-up RomFS, with its path and size guards
    assert!(normalize_rel_path("../etc/passwd").is_err());
    assert!(normalize_rel_path("C:\\Windows\\System32").is_err());

    let romfs_path = tmp.join("smoke.romfs");
    std::fs::write(&romfs_path, build_romfs(&[("Data/cfg.bin", b"CFG0")])).unwrap();
    let spec_json = serde_json::json!({
        "max_entry_bytes": 64,
        "entries": [
            { "target_rel_path": "Data/cfg.bin", "op": "replace", "byte_size": 16 },
            { "target_rel_path": "../escape", "op": "add", "byte_size": 4 }
        ]
    })
    .to_string();
    let plan_json = plan_streaming_overlay_json("", romfs_path.to_str().unwrap(), &spec_json);
    let plan: serde_json::Value = serde_json::from_str(&plan_json).unwrap();
    assert_eq!(plan["ok"], true);
    assert_eq!(plan["container_kind"], "romfs");
    assert_eq!(plan["base_entries_scanned"], 1);
    assert_eq!(plan["total_bytes"], 16);
    assert_eq!(plan["planned_files"].as_array().unwrap().len(), 1);
    assert_eq!(plan["rejected"].as_array().unwrap().len(), 1);

    let _ = std::fs::remove_dir_all(&tmp);
}

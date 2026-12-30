// SPDX-License-Identifier: GPL-3.0-only
//! Validate the source tables in PnkStore's temporary install directory. Map indices span all parts of one set.
use serde_json::Value;
use std::collections::{HashMap, HashSet};

use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::Path;

fn key(s: &str) -> bool {
    s.len() == 16
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn fact(field: &str, v: &Value) -> bool {
    let int = |n: &Value| n.as_i64().is_some_and(|x| i32::try_from(x).is_ok());
    match field {
        "shared" => int(v) && v.as_u64().is_some(),
        "mesh_topology" | "gl_depth_spec" => int(v),
        "mesh" => v
            .as_array()
            .is_some_and(|a| a.len() >= 3 && a.iter().all(int)),
        "local" => v.as_array().is_some_and(|a| {
            a.len() == 3 && a.iter().all(|n| matches!(n.as_u64(), Some(1..=65535)))
        }),
        "pair" => v
            .as_array()
            .is_some_and(|a| a.iter().all(|n| n.as_str().is_some_and(key))),
        "attr" | "fout" => v.as_object().is_some_and(|o| {
            o.iter().all(|(k, v)| {
                k.len() <= 2
                    && k.bytes().all(|b| b.is_ascii_digit())
                    && k.parse::<u8>()
                        .is_ok_and(|n| n < if field == "attr" { 32 } else { 8 })
                    && v.is_string()
            })
        }),
        "tex" | "img" => v.as_object().is_some_and(|o| {
            o.values().all(|v| {
                v.is_string()
                    || v.is_object()
                        && ["type", "fmt"]
                            .iter()
                            .all(|k| v.get(*k).is_none_or(Value::is_string))
            })
        }),
        _ => false,
    }
}

fn profile(text: &str) -> Result<bool, String> {
    let mut seen = HashSet::new();
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let err = |msg: &str| format!("profile/game.tsv:{}: {msg}", i + 1);
        let (k, v) = line
            .split_once('\t')
            .ok_or_else(|| err("expected a tab after the field name"))?;
        let k = k.trim();
        if matches!(
            k,
            "name" | "title_id" | "program_id" | "modules" | "baseline"
        ) && (v.trim().is_empty() || !seen.insert(k))
        {
            return Err(err(&format!("empty or repeated {k}")));
        }
        if k == "baseline" && v.trim().parse::<u32>().is_err() {
            return Err(err("invalid baseline"));
        }
        if matches!(k, "guest_spirv" | "guest_vulkan") && !v.trim().is_empty() {
            seen.insert(k);
        }
    }
    for k in ["title_id", "program_id", "name"] {
        if !seen.contains(k) {
            return Err(format!("profile/game.tsv: missing {k}"));
        }
    }
    shader_split::SplitConfig::from_game_tsv(text).map_err(|e| format!("profile/game.tsv: {e}"))?;
    Ok(seen.contains("guest_spirv") || seen.contains("guest_vulkan"))
}

fn map_row(line: &str, indices: &mut HashMap<String, usize>) -> Result<(), &'static str> {
    if line == "package\tindex\tstage\tdm_ctl_sha16\tsource" {
        return Ok(());
    }
    let mut cols = line.splitn(5, '\t');
    let (Some(pkg), Some(idx), Some(stage), Some(hash), Some(source)) = (
        cols.next(),
        cols.next(),
        cols.next(),
        cols.next(),
        cols.next(),
    ) else {
        return Err("expected five columns");
    };
    let (prefix, group) = pkg.split_once('_').ok_or("invalid package")?;
    if !group.ends_with(".bin")
        || source.is_empty()
        || source.contains('\t')
        || !shader_split::ShaderStage::from_name(stage)
            .is_some_and(|s| s.short() == prefix && s.long_name() == stage)
    {
        return Err("invalid package, stage or source");
    }
    if !key(hash) {
        return Err("invalid shader key");
    }
    if !indices.contains_key(pkg) {
        indices.insert(pkg.to_owned(), 0);
    }
    let next = indices.get_mut(pkg).unwrap();
    if idx.parse::<usize>() != Ok(*next)
        || idx.starts_with('+')
        || idx.len() > 1 && idx.starts_with('0')
    {
        return Err("non-sequential shader index");
    }
    *next += 1;
    Ok(())
}

fn table(
    root: &Path,
    path: &str,
    more: bool,
    indices: &mut HashMap<String, usize>,
) -> Result<(), String> {
    let name = path.rsplit('/').next().unwrap();
    let map = name == "shader_map.tsv" || name.starts_with("shader_map.part");
    if !map
        && !matches!(
            name,
            "shader_pairs.tsv"
                | "pso_pairs.tsv"
                | "shader_facts.tsv"
                | "shader_facts_manual.tsv"
                | "shader_optional.tsv"
        )
    {
        return Ok(());
    }
    let mut input =
        BufReader::new(File::open(root.join(path)).map_err(|e| format!("{path}: {e}"))?);
    let mut line = String::new();
    for i in 1.. {
        let err = |msg: &str| format!("{path}:{i}: {msg}");
        line.clear();
        if input
            .read_line(&mut line)
            .map_err(|e| err(&e.to_string()))?
            == 0
        {
            if i == 1 && name.starts_with("shader_map.part") {
                return Err(err("empty map part"));
            }
            break;
        }
        if more && !line.ends_with('\n') {
            return Err(err("incomplete map part"));
        }
        let row = line.trim_end_matches('\n');
        if map && row.contains('\r') {
            return Err(err("use LF line endings"));
        }
        if row.trim().is_empty() || row.starts_with('#') {
            continue;
        }
        if map {
            map_row(row, indices).map_err(err)?;
        } else if name.ends_with("pairs.tsv") {
            let mut words = row.split_whitespace();
            if !words.next().is_some_and(key)
                || !words.next().is_some_and(key)
                || words.next().is_some()
            {
                return Err(err("expected two shader keys"));
            }
        } else {
            let mut fields = row.splitn(2, '\t');
            if !key(fields.next().unwrap()) {
                return Err(err("invalid shader key"));
            }
            if name != "shader_optional.tsv" {
                let obj: serde_json::Map<String, Value> =
                    serde_json::from_str(fields.next().unwrap_or(""))
                        .map_err(|_| err("invalid shader facts JSON object"))?;
                for (k, v) in obj {
                    if !fact(&k, &v) {
                        return Err(err(&format!("invalid shader fact {k}")));
                    }
                }
            }
        }
    }
    Ok(())
}

fn names(path: &Path, dirs: bool) -> Result<HashSet<String>, String> {
    let mut names = HashSet::new();
    for entry in fs::read_dir(path).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if entry.file_type().map_err(|e| e.to_string())?.is_dir() == dirs {
            names.insert(entry.file_name().to_string_lossy().into_owned());
        }
    }
    Ok(names)
}

pub fn validate(root: &Path) -> Result<(), String> {
    let profile_path = root.join("profile/game.tsv");
    let shaders = root.join("shaders");
    // Runtime-only and fixes kits have no build tables.
    if !profile_path.try_exists().map_err(|e| e.to_string())?
        && !shaders.try_exists().map_err(|e| e.to_string())?
    {
        return Ok(());
    }
    let text = fs::read_to_string(profile_path).map_err(|e| format!("profile/game.tsv: {e}"))?;
    let guest = profile(&text)?;
    if guest && !shaders.try_exists().map_err(|e| e.to_string())? {
        return Ok(());
    }
    let sets = names(&shaders, true).map_err(|e| format!("shaders: {e}"))?;
    let bytes = fs::read(root.join("kit.toml")).map_err(|e| format!("kit.toml: {e}"))?;
    let manifest = pnk_format::parse_kit_manifest(&bytes).map_err(|e| e.to_string())?;
    let mut full = HashSet::new();
    for b in manifest.builds.values() {
        if b.shaders.uses_base() {
            full.insert("base");
        }
        if let Some(dir) = b.shaders.own_dir() {
            if !guest && !sets.contains(dir) {
                return Err(format!("shaders/{dir}: missing"));
            }
            if !b.shaders.uses_base() {
                full.insert(dir);
            }
        }
    }
    if full.is_empty() {
        if sets.len() > 1 {
            return Err("kit.toml: multiple shader sets require builds".into());
        }
        full.insert(sets.iter().next().map(String::as_str).unwrap_or("base"));
    }
    if !guest && full.contains("base") && !sets.contains("base") {
        return Err("shaders/base: missing".into());
    }
    for set in &sets {
        let files = names(&shaders.join(set), false)?;
        let has = |name: &str| files.contains(name);
        let parts = files
            .iter()
            .filter(|n| n.starts_with("shader_map.part") && n.ends_with(".tsv"))
            .count();
        if parts > 0 && has("shader_map.tsv") {
            return Err(format!("shaders/{set}: both whole and split shader map"));
        }
        let mut indices = HashMap::new();
        for i in 1..=parts {
            table(
                root,
                &format!("shaders/{set}/shader_map.part{i}-of-{parts}.tsv"),
                i < parts,
                &mut indices,
            )?;
        }
        for name in &files {
            if !name.starts_with("shader_map.part") {
                table(root, &format!("shaders/{set}/{name}"), false, &mut indices)?;
            }
        }
        if !guest
            && (parts > 0 || has("shader_map.tsv"))
            && indices.is_empty()
            && !has("gl_capture.tsv")
            && !has("vk_capture.tsv")
            && !text
                .lines()
                .filter_map(|l| l.strip_prefix("shader_note\t"))
                .any(|note| note.to_ascii_lowercase().contains("no nvn shaders"))
        {
            return Err(format!("shaders/{set}/shader_map.tsv: no shader rows"));
        }
        if full.contains(set.as_str()) && !guest && !has("gl_capture.tsv") && !has("vk_capture.tsv")
        {
            if parts == 0 && !has("shader_map.tsv") {
                let seen = File::open(shaders.join(set).join("shader_seen.tsv"))
                    .map_err(|_| format!("shaders/{set}/shader_map.tsv: missing"))?;
                if !BufReader::new(seen)
                    .lines()
                    .map_while(Result::ok)
                    .any(|row| row.split('\t').next().is_some_and(key))
                {
                    return Err(format!("shaders/{set}/shader_seen.tsv: no selected keys"));
                }
            }
            if !has("shader_pairs.tsv") {
                return Err(format!("shaders/{set}/shader_pairs.tsv: missing"));
            }
        }
    }
    Ok(())
}

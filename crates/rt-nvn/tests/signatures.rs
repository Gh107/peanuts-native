// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The game calls an implementation with the signature of `engine/gfx/nvn/nvn_protos.h`, and the table that names it for the
//! host (`record`, `state_objects`) has only its address. So the Rust functions' parameters are held to the C prototypes here,
//! by how each is passed.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// How a value is passed: `8` an address or 64 bits, `4` an int or enum, `1` an `NVNboolean`, `f` a float, `-` nothing.
fn of_c(t: &str) -> char {
    let wide = [
        "size_t",
        "ptrdiff_t",
        "uint64_t",
        "int64_t",
        "NVNbufferAddress",
        "NVNnativeWindow",
        "NVNtextureAddress",
        "NVNtextureHandle",
        "NVNimageHandle",
        "NVNcommandHandle",
        "NVNseparateTextureHandle",
        "NVNseparateSamplerHandle",
        // The header has one function return a pool by value; games take a pointer.
        "NVNmemoryPool",
    ];
    match t.trim().trim_start_matches("const ").trim() {
        t if t.contains('*') || t.starts_with("PFN") || wide.contains(&t) => '8',
        "void" => '-',
        "float" => 'f',
        "NVNboolean" => '1',
        _ => '4',
    }
}

fn of_rust(t: &str) -> char {
    match t.trim() {
        t if t.starts_with(['*', '&']) || t.starts_with("Option<&") => '8',
        "u64" | "i64" | "usize" => '8',
        "c_int" | "u32" => '4',
        "f32" => 'f',
        "u8" => '1',
        "" => '-',
        _ => '?', // of a function no table names
    }
}

/// `module::function` to its result and parameters.
fn functions(module: &str, text: &str, to: &mut HashMap<String, String>) {
    let aliases: HashMap<_, _> = text
        .lines()
        .filter_map(|l| {
            l.strip_prefix("type ")?
                .strip_suffix(';')?
                .split_once(" = ")
        })
        .collect();
    let of_rust = |t: &str| of_rust(aliases.get(t.trim()).unwrap_or(&t));
    let mut inner = String::new();
    for part in text.split_inclusive('\n') {
        if let Some(name) = part
            .strip_prefix("mod ")
            .and_then(|m| m.strip_suffix(" {\n"))
        {
            inner = format!("{name}::");
        } else if part == "}\n" {
            inner.clear();
        }
        // The position in the text, as signatures go over lines.
        let at = part.as_ptr() as usize - text.as_ptr() as usize;
        let rest = &text[at..];
        if let Some(names) = part.trim().strip_prefix("boolean!(") {
            setter_and_getter(module, &inner, names, rest, '1', to);
        } else if let Some(names) = part.trim().strip_prefix("number!(") {
            setter_and_getter(module, &inner, names, rest, '4', to);
        }
        let Some((_, head)) = part.split_once("extern \"C\" fn ") else {
            continue;
        };
        let name = head.split(['(', '<']).next().unwrap();
        let rest = &rest[rest.find(" fn ").unwrap()..];
        let open = rest.find('(').unwrap();
        let close = open + rest[open..].find(')').unwrap();
        let end = close + rest[close..].find('{').unwrap();
        let result = rest[close + 1..end].trim().trim_start_matches("->");
        let mut sort = String::from(of_rust(result));
        for parameter in rest[open + 1..close].split(',') {
            if let Some((_, t)) = parameter.split_once(':') {
                sort.push(of_rust(t));
            }
        }
        to.insert(format!("{module}{inner}{name}"), sort);
    }
}

/// What `state_objects`' two macros make.
fn setter_and_getter(
    module: &str,
    inner: &str,
    names: &str,
    rest: &str,
    got: char,
    to: &mut HashMap<String, String>,
) {
    let end = rest.find(')').unwrap();
    let all = if names.is_empty() {
        &rest[rest.find('(').unwrap() + 1..end]
    } else {
        names.split(')').next().unwrap()
    };
    let mut names = all.split(',').map(str::trim);
    let (set, get) = (names.next().unwrap(), names.next().unwrap());
    to.insert(format!("{module}{inner}{set}"), "-84".into());
    to.insert(format!("{module}{inner}{get}"), format!("{got}8"));
}

#[test]
fn an_implementation_takes_what_the_game_passes() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let header = here.join("../../engine/gfx/nvn/nvn_protos.h");
    let mut prototypes = HashMap::new();
    for line in fs::read_to_string(header).unwrap().lines() {
        let Some((result, rest)) = line
            .strip_prefix("typedef ")
            .and_then(|l| l.split_once(" (*NVNT_"))
        else {
            continue;
        };
        let (name, parameters) = rest.trim_end_matches(");").split_once(")(").unwrap();
        let mut sort = String::from(of_c(result));
        sort.extend(parameters.split(',').map(of_c).filter(|&p| p != '-'));
        prototypes.insert(name.to_owned(), sort);
    }

    let (mut functions_of, mut tables) = (HashMap::new(), Vec::new());
    let mut files = [
        "desc_pools",
        "programs",
        "state_objects",
        "textures",
        "samplers",
        "syncs",
        "queues",
        "device_info",
        "window",
    ]
    .map(|file| here.join(format!("src/{file}.rs")))
    .to_vec();
    for folder in ["src/record", "src/host"] {
        for file in fs::read_dir(here.join(folder)).unwrap() {
            files.push(file.unwrap().path());
        }
    }
    for file in files {
        let text = fs::read_to_string(&file).unwrap().replace("\r\n", "\n");
        let folder = file.parent().unwrap().file_name().unwrap();
        let [folder, name] = [folder, file.file_stem().unwrap()].map(|n| n.to_str().unwrap());
        let module = format!("{folder}/{name}/");
        functions(&module, &text, &mut functions_of);
        for line in text.lines() {
            let entry = line
                .trim()
                .strip_prefix("c\"nvn")
                .and_then(|l| l.split_once("\" => "));
            if let Some((name, call)) = entry {
                let call = call.trim_end_matches(',').split("::<").next().unwrap();
                // The address of the game's call is a parameter more than the game passes.
                let more = call
                    .strip_prefix("with_caller!(")
                    .and_then(|c| c.strip_suffix(')'));
                let (call, n) = more.map_or((call, None), |c| {
                    let (call, n) = c.split_once(", ").unwrap();
                    (call, n.parse::<usize>().ok())
                });
                tables.push((format!("nvn{name}"), format!("{module}{call}"), n));
            }
        }
    }

    let mut checked = 0;
    for (name, call, with_caller) in &tables {
        // One of another module of the crate, by its own name.
        let own = call.rsplit('/').next().unwrap();
        let mut others = functions_of
            .iter()
            .filter(|(f, _)| f.ends_with(&format!("/{own}")));
        let ours = functions_of
            .get(call)
            .or_else(|| others.next().map(|(_, sort)| sort));
        let mut ours = ours
            .unwrap_or_else(|| panic!("{name}: no function {call}"))
            .clone();
        if let Some(n) = with_caller {
            assert_eq!((ours.pop(), ours.len()), (Some('8'), *n), "{name}: {call}");
        }
        // The newer interfaces have no prototype.
        // This one's returns nothing in the header; New Pokémon Snap reads the storage back with it.
        let wrong = name == "nvnMemoryPoolBuilderGetMemory";
        if let Some(theirs) = prototypes.get(name).filter(|_| !wrong) {
            assert_eq!(&ours, theirs, "{name}: {call}");
            checked += 1;
        }
    }
    assert!(tables.len() >= 465 && checked >= 375, "{checked} checked");
}

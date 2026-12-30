// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The command line, the profile and the pipeline cache.

use super::*;

pub(super) struct Args {
    pub(super) path: PathBuf,
    pub(super) png: Option<OsString>,
    pub(super) max_pixels: OsString,
    pub(super) dump: Option<String>,
    pub(super) out: Option<OsString>,
    pub(super) profile: Option<OsString>,
    pub(super) repeat: c_int,
    pub(super) warm: c_int,
    pub(super) index: c_int,
    pub(super) no_png: bool,
    pub(super) list: bool,
    pub(super) dump_targets: bool,
    pub(super) dump_gpu: bool,
    pub(super) no_flip: bool,
    /// Wait for the GPU after every submission (as the capture did), not only before captured changes.
    pub(super) sync: bool,
}

pub(super) fn args(argv: &[OsString]) -> Option<Args> {
    let mut a = Args {
        path: PathBuf::new(),
        png: None,
        max_pixels: "0".into(),
        dump: None,
        out: None,
        profile: None,
        repeat: 1,
        warm: 1,
        index: 1,
        no_png: false,
        list: false,
        dump_targets: false,
        dump_gpu: false,
        no_flip: false,
        sync: false,
    };
    let mut rest = argv.iter().skip(1).peekable();
    while let Some(arg) = rest.next() {
        let count = |v: &OsString| number(v.as_bytes()).max(1);
        // (an option that takes a value and is the last word is no option)
        let has_value = rest.peek().is_some();
        match arg.as_bytes() {
            b"--repeat" if has_value => a.repeat = count(rest.next()?),
            b"--warm" if has_value => a.warm = count(rest.next()?),
            b"--png" if has_value => a.png = rest.next().cloned(),
            b"--no-png" => a.no_png = true,
            b"--profile" if has_value => a.profile = rest.next().cloned(),
            b"--max-pixels" if has_value => a.max_pixels = rest.next()?.clone(),
            b"--index" if has_value => a.index = count(rest.next()?),
            b"--dump" if has_value => a.dump = Some(rest.next()?.to_string_lossy().into()),
            b"--dump-rt" => a.dump_targets = true,
            b"--dump-gpu" => a.dump_gpu = true,
            b"--list" => a.list = true,
            b"--out" if has_value => a.out = rest.next().cloned(),
            b"--no-flip" => a.no_flip = true,
            b"--sync" => a.sync = true,
            b if b.first() != Some(&b'-') && a.path.as_os_str().is_empty() => a.path = arg.into(),
            _ => return None,
        }
    }
    (!a.path.as_os_str().is_empty()).then_some(a)
}

/// The folder a path is in, as far as its text says.
pub(super) fn folder(path: &OsStr) -> OsString {
    let bytes = path.as_bytes();
    let cut = bytes.iter().rposition(|c| *c == b'/');
    cut.map_or(".".into(), |i| OsString::from_vec(bytes[..i].to_vec()))
}

/// Each replay in a fresh process: how many match, and the worst exit status.
pub(super) fn repeated(a: &Args, out: &OsStr) -> c_int {
    let Ok(me) = std::fs::read_link("/proc/self/exe") else {
        fail!("no /proc/self/exe");
    };
    let (mut ok, mut worst) = (0, 0);
    for k in 1..=a.repeat {
        let mut run = std::process::Command::new(&me);
        run.arg(&a.path);
        run.args(["--index", &k.to_string(), "--max-pixels"])
            .arg(&a.max_pixels);
        run.args(["--warm", &a.warm.to_string(), "--out"]).arg(out);
        if let Some(png) = &a.png {
            run.arg("--png").arg(png);
        }
        if let Some(profile) = &a.profile {
            run.arg("--profile").arg(profile);
        }
        for (on, name) in [
            (a.no_png, "--no-png"),
            (a.no_flip, "--no-flip"),
            (a.sync, "--sync"),
        ] {
            if on {
                run.arg(name);
            }
        }
        let _ = std::io::stdout().flush();
        let Ok(status) = run.status() else {
            fail!("cannot run {}", me.display());
        };
        let code = status.code().unwrap_or(2);
        ok += c_int::from(code == 0);
        worst = worst.max(code);
    }
    println!("{ok} of {} fresh replays match the live frame", a.repeat);
    worst
}

/// The generic host needs a profile too: the check of the title reads it. False = there is none, told.
pub(super) fn load_profile(a: &Args, head: &[u8], title: &str) -> bool {
    let loader = profile_loader();
    let (Some(load), Some(overrides), Some(load_seed)) =
        (loader.load, loader.overrides, loader.seed)
    else {
        return true; // a host built for one title
    };
    let some = |s: Option<OsString>| s.filter(|s| !s.is_empty());
    let readable = |p: &OsString| std::fs::File::open(p).is_ok();
    let beside = |dir: OsString| {
        let mut p = dir;
        p.push(format!("/{title}.profile.bin"));
        Some(p).filter(readable)
    };
    let mut found = some(a.profile.clone()).or_else(|| some(std::env::var_os("DM_PROFILE_PATH")));
    if found.is_none() && !title.is_empty() {
        let me = || std::fs::read_link("/proc/self/exe").ok();
        let live = || {
            head.split(|c| *c == b'\n')
                .find_map(|l| l.strip_prefix(b"env\tDM_PROFILE_PATH="))
                .filter(|v| !v.is_empty())
                .map(|v| OsString::from_vec(v.to_vec()))
                .filter(readable)
        };
        found = beside(folder(a.path.as_os_str()))
            .or_else(|| beside(folder(me()?.as_os_str())))
            .or_else(live);
    }
    let Some(path) = found else {
        eprintln!(
            "DM_RUNTIME_PROFILE build with no DM_PROFILE_PATH: nxreplay has no game profile to load"
        );
        return false;
    };
    let seed = std::env::var_os("DM_PROFILE_SEED");
    let seed = seed.map(|s| CString::new(s.into_vec()).unwrap_or_default());
    let name = CString::new(path.as_bytes()).unwrap_or_default();
    // SAFETY: the loader's functions with strings, room for a line, and null for no seed list.
    unsafe {
        let wrong = load(name.as_ptr());
        if !wrong.is_null() {
            eprintln!("profile: {} ({})", text(wrong), path.to_string_lossy());
            return false;
        }
        let mut line = [0 as c_char; 256];
        overrides(line.as_mut_ptr(), line.len());
        if line[0] != 0 {
            eprintln!("profile: environment overrides {}", text(line.as_ptr()));
        }
        let wrong = load_seed(seed.as_ref().map_or(null(), |s| s.as_ptr()));
        if !wrong.is_null() {
            eprintln!("[RED] {}", text(wrong));
        }
    }
    true
}

/// A pipeline cache of this replayer's own beside it, seeded once from the live run's (read only: the app's file is left alone).
pub(super) fn own_pipeline_cache(head: &[u8]) {
    let Ok(me) = std::fs::read_link("/proc/self/exe") else {
        return;
    };
    let mut cache = folder(me.as_os_str());
    cache.push(format!("/vk_pipelines{PCACHE_GENERATION}.bin"));
    set("DM_VK_PCACHE", &cache);
    let Some(live) = value(head, "vk_pcache").filter(|_| std::fs::File::open(&cache).is_err())
    else {
        return;
    };
    let live = OsStr::from_bytes(live);
    let shown = live.to_string_lossy();
    // (a live cache of the generation before, compiled with the game's FPCR (vka_fpenv.h), seeds nothing)
    if !shown.contains(&format!("{PCACHE_GENERATION}.bin")) {
        println!(
            "pipeline cache not seeded: the live run's {shown} is not of this generation ({PCACHE_GENERATION})"
        );
    } else if std::fs::copy(live, &cache).is_ok() {
        println!("pipeline cache seeded from the live run's {shown}");
        // its library stamp (vka_pso.c)
        let [from, to] = [live, &cache].map(|p| {
            let mut p = p.to_os_string();
            p.push(".lib");
            p
        });
        let _ = std::fs::copy(from, to);
    }
}

/// The live run's shader library, and a pipeline cache, where the player of the capture named none.
pub(super) fn library_and_cache(head: &[u8]) {
    if let Some(v) = value(head, "vk_shlib") {
        set_unset("DM_VK_SHLIB", OsStr::from_bytes(v));
    }
    if std::env::var_os("DM_VK_PCACHE").is_none() {
        own_pipeline_cache(head);
    }
}

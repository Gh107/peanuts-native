// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! nximport_cli: the importer on a computer (not in the APK).
//!   nximport_cli [--keys prod.keys] probe <nsp|xci|nsz|xcz>...
//!   nximport_cli [--keys prod.keys] icon <nsp|xci|nsz|xcz> <title id|-> <out.png>
//!   nximport_cli [--keys prod.keys] nup [--keep-base] [--program <n>] <out.nup> <base title id> <nsp|xci|nsz|xcz>...   (Ctrl-C stops it: no .nup, nothing left behind)
//!     --keep-base also writes the base package when an update carries the whole game; --program n takes program n of a multi-program application, a game of its
//!     own, instead of the whole application: probe lists a title's programs
//!   nximport_cli [--keys prod.keys] exefs <out dir> <base title id> <nsp|xci>...   (the game code of a game played from its dumps, and nsp-direct.tsv)
//!   nximport_cli [--keys prod.keys] check <nsp|xci|nsz|xcz>...  (every NCZ rebuilt and checked against its name and its CNMT, every plain NCA read whole against
//!     its own hash layers, an update's RomFS when its base is among the files; nothing is written)
//!   nximport_cli [--keys prod.keys] fonts <firmware dir or zip> <out dir>
//!   nximport_cli [--keys prod.keys] bench <nsp:file[|file...]>   (reads a dump's RomFS as a game does)
//!   nximport_cli [--keys prod.keys] ncainfo <nsp|xci> [<entry name>]
//!   nximport_cli verify <file.nup>                 (lists every entry: size, offset, codec)
//!   nximport_cli cat <file.nup> <entry path> <out file>
//! --keys defaults to $NX_KEYS, else ~/.switch/prod.keys.

use archives::import::ncz::Ncz;
use archives::import::{self, Request, Take, title_what, verify};
use archives::nx::container::Container;
use archives::nx::direct::DirectRomfs;
use archives::nx::keys::Keys;
use archives::nx::nca::{CRYPT_BKTR, FS_PFS0, FS_ROMFS, Nca, named_like};
use archives::nx::titles::{Title, TitleKind, titles_of};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;

const GIB: f64 = 1_073_741_824.0;

fn s(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// The progress on one line of stderr, a new line for each compressed file
struct Shown {
    from: Instant,
    step: String,
    mib: u64,
}

impl Shown {
    fn new() -> Self {
        Self {
            from: Instant::now(),
            step: String::new(),
            mib: 0,
        }
    }

    fn show(&mut self, step: &str, done: u64, total: u64) {
        let (mib, other) = (done >> 20, step != self.step);
        if !other && mib / 64 == self.mib / 64 && done != total {
            return;
        }
        if other && (self.step.starts_with("unpack/") || self.step.starts_with("check/")) {
            eprintln!();
        }
        let t = self.from.elapsed().as_secs_f64();
        eprint!("\r  [{t:6.1}s] {step:<28} {mib:7} / {} MiB", total >> 20);
        let _ = std::io::stderr().flush();
        if other {
            self.step = step.into();
        }
        self.mib = mib;
    }
}

/// The most memory this process had at once, where the system says so
fn peak() {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find_map(|l| l.strip_prefix("VmHWM:"));
    let kib = line.and_then(|l| l.trim().trim_end_matches(" kB").parse::<f64>().ok());
    if let Some(kib) = kib {
        println!("peak memory {:.0} MiB", kib / 1024.0);
    }
}

fn probe(files: &[String]) {
    for f in files {
        let t = Instant::now();
        let all = match import::probe(Path::new(f), 0) {
            Ok(all) => all,
            Err(e) => {
                eprintln!("{f}: {e}");
                continue;
            }
        };
        let (n, secs) = (all.len(), t.elapsed().as_secs_f64());
        println!("{f}  ({n} title{}, {secs:.2}s)", s(n));
        for i in &all {
            let kind = match i.kind {
                TitleKind::Base => "base",
                TitleKind::Update => "update",
                TitleKind::AddOn => "dlc",
            };
            println!(
                "  title {:016x}  app {:016x}  kind {kind}  version {}  name \"{}\"  publisher \"{}\"",
                i.title_id,
                i.app_id,
                i.version,
                String::from_utf8_lossy(&i.name),
                String::from_utf8_lossy(&i.publisher)
            );
        }
        for i in &all {
            println!(
                "  size {:016x}  {}  unpack {}  check 0",
                i.title_id, i.size, i.unpack
            );
        }
        for i in all.iter().filter(|i| i.programs.count_ones() > 1) {
            print!("  programs {:016x} ", i.title_id);
            for b in (0..32).filter(|b| i.programs >> b & 1 != 0) {
                print!(" {b}");
            }
            println!("  (one game each: nup --program <n>; 0 is read by default)");
        }
    }
}

struct Dump {
    path: String,
    c: Container,
    titles: Vec<Title>,
}

/// Every .ncz of the dumps rebuilt (a solid one only hashed: no temporary file) and checked as the import checks it: how many, and how many are bad
fn check_compressed(dumps: &[Dump]) -> (usize, usize) {
    let (mut all, mut all_bad) = (0, 0);
    for d in dumps {
        let (mut seen, mut bad) = (0, 0);
        for e in d.c.entries.iter().filter(|e| e.name.ends_with(".ncz")) {
            seen += 1;
            let id = e.name.trim_end_matches(".ncz");
            let want = d.titles.iter().find_map(|t| {
                let of = [
                    (&t.program, t.program_is),
                    (&t.data, t.data_is),
                    (&t.control, t.control_is),
                ];
                of.into_iter().find(|x| x.0 == id).map(|x| x.1.sha)
            });
            let from = Instant::now();
            let done = Ncz::open(&d.c, e).and_then(|z| {
                let (mut shown, mut done) = (Shown::new(), 0);
                let sha = z.prepare(None, &mut |n| {
                    done += n;
                    shown.show("check", done, z.body());
                });
                eprintln!();
                Ok((sha?, z))
            });
            let says = match done {
                Err(e) => Err(e.0),
                Ok((sha, _)) if !named_like(&e.name, &sha) => {
                    Err("does not match its name: damaged".into())
                }
                Ok((sha, _)) if want.is_some_and(|w| w != sha) => {
                    Err("matches its name but not its CNMT record: damaged".into())
                }
                Ok(_) if want.is_none() => {
                    Ok("ok by its name (no CNMT in the file lists it)".into())
                }
                Ok((_, z)) => Ok(format!(
                    "ok ({}, {:.1} GiB, {:.1}s)",
                    if z.is_solid() { "solid" } else { "blocks" },
                    z.body() as f64 / GIB,
                    from.elapsed().as_secs_f64()
                )),
            };
            bad += usize::from(says.is_err());
            println!("  {}  {}", e.name, says.unwrap_or_else(|e| e));
        }
        if seen != 0 {
            let how = if bad != 0 { "DAMAGED" } else { "all good" };
            println!("{}: {seen} compressed NCA{}, {how}", d.path, s(seen));
        }
        all += seen;
        all_bad += bad;
    }
    (all, all_bad)
}

/// A plain NCA's sections read whole against their own hash layers, as the import checks them (issue #561): how many are bad. A patch's RomFS needs its base
fn check_nca(n: &mut Nca, what: &str, base: Option<&Arc<Nca>>) -> usize {
    let mut bad = 0;
    for sec in 0..4 {
        let Ok(x) = n.sec(sec).cloned() else { continue };
        let part = match x.fs_type {
            FS_ROMFS => "RomFS",
            FS_PFS0 => "ExeFS",
            _ => continue,
        };
        if x.crypt_type == CRYPT_BKTR {
            let base = base.and_then(|b| Some((b.clone(), b.find_section(FS_ROMFS)?)));
            if base.is_none() {
                println!(
                    "  {what}: section {sec} patches the base game's RomFS: give the base too to check it"
                );
                continue;
            }
            if let Err(e) = n.set_base(sec, base) {
                println!("  {what}: section {sec}: {e}");
                bad += 1;
                continue;
            }
        }
        let from = Instant::now();
        let size = n.raw_size(sec).ok().flatten().unwrap_or(0);
        let done = verify::check(n, sec, what).and_then(|v| {
            let (mut buf, mut o) = (vec![0u8; 4 << 20], 0);
            while v.is_some() && o < size {
                let k = (size - o).min(buf.len() as u64) as usize;
                n.read_raw(sec, o, &mut buf[..k])?;
                o += k as u64;
            }
            Ok(v)
        });
        match done {
            Err(e) => {
                println!("  section {sec} ({part}): {e}");
                bad += 1;
            }
            Ok(None) => println!(
                "  {what}: section {sec} has no hash layers this reader knows: not checked"
            ),
            Ok(Some(v)) => {
                let (done, all) = v.count();
                println!(
                    "  {what}: section {sec} ({part}) ok, {done} of {all} blocks, {:.2} GiB in {:.1}s",
                    size as f64 / GIB,
                    from.elapsed().as_secs_f64()
                );
            }
        }
    }
    bad
}

/// Every plain content NCA of the dumps, bases first, so an update finds its base among them: how many, and how many are bad
fn check_plain(dumps: &[Dump], keys: &Keys) -> (usize, usize) {
    let (mut seen, mut bad, mut bases) = (0, 0, Vec::<(u64, Arc<Nca>)>::new());
    for kind in [TitleKind::Base, TitleKind::Update, TitleKind::AddOn] {
        for d in dumps {
            for t in d.titles.iter().filter(|t| t.kind == kind) {
                let id = if kind == TitleKind::AddOn {
                    &t.data
                } else {
                    &t.program
                };
                // an NCZ (checked above) or not in this file
                let Some(e) = d.c.find(&format!("{id}.nca")).filter(|_| !id.is_empty()) else {
                    continue;
                };
                let what = title_what(&d.c, t);
                match Nca::open(&d.c, e, keys) {
                    Err(e) => {
                        println!("  {what}: {e}");
                        bad += 1;
                    }
                    Ok(mut n) => {
                        seen += 1;
                        let base = bases.iter().find(|b| b.0 == t.app_id).map(|b| &b.1);
                        bad += check_nca(&mut n, &what, base);
                        if kind == TitleKind::Base {
                            bases.push((t.title_id, Arc::new(n)));
                        }
                    }
                }
            }
        }
    }
    (seen, bad)
}

fn check(files: &[String]) -> Result<ExitCode, String> {
    let keys = import::keys().map_err(|e| e.0)?;
    let (mut dumps, mut broken) = (Vec::new(), 0);
    for path in files {
        let opened = Container::open(Path::new(path), &keys)
            .and_then(|c| Ok((titles_of(&c, &keys, 0, &mut 0)?, c)));
        match opened {
            Ok((titles, c)) => dumps.push(Dump {
                path: path.clone(),
                c,
                titles,
            }),
            Err(e) => {
                eprintln!("{path}: {e}");
                println!("{path}: {e}");
                broken += 1;
            }
        }
    }
    let (packed, packed_bad) = check_compressed(&dumps);
    let (plain, plain_bad) = check_plain(&dumps, &keys);
    if plain != 0 || packed == 0 {
        let how = match plain {
            _ if plain_bad + broken != 0 => "DAMAGED",
            0 => "nothing to check",
            _ => "all good",
        };
        println!("{plain} plain NCA{}, {how}", s(plain));
    }
    let good = broken + packed_bad + plain_bad == 0 && plain + packed != 0;
    Ok(ExitCode::from(u8::from(!good)))
}

fn bench(spec: &str) -> Result<(), String> {
    let from = Instant::now();
    let keys = import::romfs_keys().map_err(|e| e.0)?;
    let r = DirectRomfs::open(spec, &keys).map_err(|e| e.0)?;
    let files = || r.entries.iter().enumerate().filter(|e| e.1.is_dir == 0);
    let total: u64 = files().map(|e| e.1.size).sum();
    println!(
        "open={:.0}ms entries={} files={} total={:.2}GiB",
        from.elapsed().as_secs_f64() * 1e3,
        r.entries.len(),
        files().count(),
        total as f64 / GIB
    );
    let (from, mut buf) = (Instant::now(), vec![0u8; 1 << 20]);
    for (i, e) in files() {
        let mut off = 0;
        while off < e.size {
            off += r.read(i, off, &mut buf).map_err(|e| e.0)? as u64;
        }
    }
    let t = from.elapsed().as_secs_f64();
    println!(
        "sequential 1MiB read: {:.2} GiB in {t:.2}s = {:.0} MiB/s",
        total as f64 / GIB,
        total as f64 / 1_048_576.0 / t.max(1e-6)
    );
    Ok(())
}

/// For debugging: an NCA's header fields, its sections and their fs headers. No keys
fn ncainfo(file: &str, only: Option<&String>) -> Result<(), String> {
    let keys = import::keys().map_err(|e| e.0)?;
    let c = Container::open(Path::new(file), &keys).map_err(|e| e.0)?;
    for e in &c.entries {
        if only.map_or(!e.name.ends_with(".nca"), |n| *n != e.name) {
            continue;
        }
        println!("{}  off {:#x} size {}", e.name, e.off, e.size);
        let n = match Nca::open(&c, e, &keys) {
            Ok(n) => n,
            Err(e) => {
                println!("  {e}");
                continue;
            }
        };
        println!(
            "  title {:016x} type {} keygen {} rights {} key {}",
            n.title_id,
            n.content_type,
            n.key_gen,
            u8::from(n.has_rights),
            if n.key_ok() { "ok" } else { &n.key_why }
        );
        for i in 0..4 {
            let Ok(x) = n.sec(i) else { continue };
            println!(
                "  sec {i}: off {:#x} size {:#x} fs {} hash {} crypt {} data_off {:#x}{}",
                x.off,
                x.size,
                x.fs_type,
                x.hash_type,
                x.crypt_type,
                x.data_off,
                if x.compressed { " compressed" } else { "" }
            );
            for (row, b) in n.fh(i).chunks(0x20).enumerate() {
                let words = b.chunks(8);
                let words = words.map(|w| w.iter().map(|b| format!("{b:02x}")).collect::<String>());
                let words: Vec<String> = words.collect();
                println!("    {:03x}: {}", row * 0x20, words.join(" "));
            }
        }
    }
    Ok(())
}

fn default_keys() -> PathBuf {
    if let Some(k) = std::env::var_os("NX_KEYS") {
        return k.into();
    }
    let home = |n| std::env::var_os(n).filter(|h| !h.is_empty());
    let home = home("HOME").or_else(|| home("USERPROFILE"));
    PathBuf::from(home.unwrap_or_default()).join(".switch/prod.keys")
}

/// Ctrl-C: the import ends at its next step and cleans up
fn stop_on_ctrl_c() {
    unsafe extern "C" {
        fn signal(which: i32, run: extern "C" fn(i32)) -> usize;
    }
    extern "C" fn stop(_: i32) {
        import::cancel(true);
    }
    const SIGINT: i32 = 2;
    // SAFETY: the handler only stores into an atomic
    unsafe { signal(SIGINT, stop) };
}

fn run(mut args: Vec<String>) -> Result<ExitCode, String> {
    let usage = || {
        eprintln!(
            "usage: nximport_cli [--keys prod.keys] probe|icon|nup|exefs|check|fonts|bench|ncainfo|verify|cat ..."
        );
        Ok(ExitCode::from(2))
    };
    let mut keys = default_keys();
    if args.len() > 1 && args[0] == "--keys" {
        keys = args.remove(1).into();
        args.remove(0);
    }
    if args.is_empty() {
        return usage();
    }
    let cmd = args.remove(0);
    if cmd != "verify" && cmd != "cat" {
        import::load_keys(&keys).map_err(|e| format!("keys: {e}"))?;
    }
    let (mut keep_base, mut program) = (false, 0u8);
    while let Some(flag) = args.first().filter(|_| cmd == "nup") {
        match flag.as_str() {
            "--keep-base" => keep_base = true,
            "--program" if args.len() > 1 => {
                args.remove(0);
                let Ok(n) = args[0].parse() else {
                    eprintln!("--program takes 0 to 255");
                    return Ok(ExitCode::from(2));
                };
                program = n;
            }
            _ => break,
        }
        args.remove(0);
    }
    let failed = |e: archives::nx::NxError| format!("{cmd}: {e}");
    let mut shown = Shown::new();
    let from = shown.from;
    let mut progress = |step: &str, done: u64, total: u64| shown.show(step, done, total);
    match (&cmd[..], &args[..]) {
        ("probe", files) => probe(files),
        ("icon", [file, id, png, ..]) => {
            let id = (id != "-").then_some(&**id);
            import::icon(Path::new(file), id, 0, Path::new(png)).map_err(failed)?;
            println!("wrote {png}");
        }
        ("nup", [out, id, first, more @ ..]) => {
            stop_on_ctrl_c();
            let inputs: Vec<PathBuf> = std::iter::once(first).chain(more).map(Into::into).collect();
            let r = Request {
                out: Path::new(out),
                inputs: &inputs,
                base_title_id: id,
                take: Take::default(),
                program,
                keep_base,
            };
            let done = import::write_nup(&r, &mut progress);
            eprintln!();
            done.map_err(failed)?;
            println!("wrote {out} in {:.1}s", from.elapsed().as_secs_f64());
            peak();
        }
        ("exefs", [out, id, first, more @ ..]) => {
            stop_on_ctrl_c();
            let inputs: Vec<PathBuf> = std::iter::once(first).chain(more).map(Into::into).collect();
            let done = import::extract_exefs(Path::new(out), &inputs, id, &mut progress);
            eprintln!();
            done.map_err(failed)?;
            let t = from.elapsed().as_secs_f64();
            println!("extracted ExeFS to {out} in {t:.2}s");
            peak();
        }
        ("check", files) if !files.is_empty() => return check(files),
        ("bench", [spec, ..]) => bench(spec).map_err(|e| format!("bench: {e}"))?,
        ("fonts", [firmware, out, ..]) => {
            import::firmware_fonts(Path::new(firmware), Path::new(out)).map_err(failed)?;
            println!("wrote {out}/standard.ttf and {out}/nintendo_ext.ttf");
        }
        ("ncainfo", [file, rest @ ..]) => ncainfo(file, rest.first())?,
        ("verify", [nup, ..]) => {
            let (mut n, mut bytes) = (0, 0);
            import::nup_files(Path::new(nup), |path, size, off, codec| {
                println!("{size:12}  {off:#14x}  {codec}  {path}");
                n += 1;
                bytes += size;
                true
            })
            .map_err(|e| format!("verify: {nup}: {e}"))?;
            println!("{nup}: ok, {n} files, {:.2} GiB", bytes as f64 / GIB);
        }
        ("cat", [nup, path, out, ..]) => {
            import::nup_extract(Path::new(nup), path, Path::new(out)).map_err(failed)?;
        }
        _ => return usage(),
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    let args = std::env::args_os().skip(1);
    let args = args.map(|a| a.to_string_lossy().into_owned()).collect();
    run(args).unwrap_or_else(|e| {
        eprintln!("{e}");
        ExitCode::FAILURE
    })
}

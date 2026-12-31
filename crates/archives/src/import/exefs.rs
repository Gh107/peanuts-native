// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A game that is played from its dumps (NSP-DIRECT.md): only its ExeFS, and control.nacp when there is one, is taken out of them. The RomFS and the add-ons are
//! checked to be readable at run time and not copied; nsp-direct.tsv says where they are.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::control;
use super::tree::{self, Node, text};
use super::{Progress, STEP, disk, keys, parse_title_id, stopped, verify};
use crate::nx::container::{Container, leaf};
use crate::nx::direct::{crypt_supported, open_nca, romfs_entries};
use crate::nx::nca::{CRYPT_BKTR, FS_PFS0, FS_ROMFS, Nca};
use crate::nx::read_at::os_text;
use crate::nx::titles::{Title, TitleKind, titles};
use crate::nx::{Result, nx_err};

/// How a file or folder is moved into place
#[derive(Clone, Copy, PartialEq)]
enum Move {
    /// By one rename when the system allows it
    Any,
    /// No rename of a folder
    Files,
}

fn copy_file(src: &Path, dst: &Path) -> Result<()> {
    let tmp = disk::with_end(dst, ".partial");
    let failed = |what: &str, p: &Path| {
        let what = format!("{what} {}", p.display());
        move |e| nx_err!("{what}: {}", os_text(&e))
    };
    let mut from = disk::open(src).map_err(failed("cannot read", src))?;
    let mut to = disk::create(&tmp).map_err(failed("cannot create", &tmp))?;
    let done = std::io::copy(&mut from, &mut to)
        .map_err(|e| nx_err!("write {} failed: {}", tmp.display(), os_text(&e)))
        .and_then(|_| finish(to, &tmp, dst));
    if done.is_err() {
        let _ = disk::remove(&tmp);
    }
    done
}

/// A file written as `tmp` reaches the storage and takes its name
fn finish(f: std::fs::File, tmp: &Path, dst: &Path) -> Result<()> {
    disk::sync(&f, tmp).map_err(|e| nx_err!("fsync {} failed: {}", tmp.display(), os_text(&e)))?;
    drop(f);
    let _ = disk::remove(dst); // Windows does not rename over a file
    disk::rename(tmp, dst).map_err(|e| rename_failed(tmp, dst, &e))
}

fn rename_failed(src: &Path, dst: &Path, e: &std::io::Error) -> crate::nx::NxError {
    nx_err!(
        "rename {} -> {} failed: {}",
        src.display(),
        dst.display(),
        os_text(e)
    )
}

/// Moves a file or a folder into place. On a Galaxy Tab S9+ (Android 16) the rename of <out>/.staging/updates/<version> to <out>/updates/<version> answers
/// "Operation not permitted", on the SD card and on internal storage, every time, while the files in it were written and renamed in their own folder without
/// trouble (GitHub issue #2524). So a folder that will not move is made at the destination and its entries moved one by one, and a file that will not move
/// either is copied (synced) and its source removed
fn move_tree(src: &Path, dst: &Path, how: Move) -> Result<()> {
    let m =
        disk::look(src).map_err(|e| nx_err!("cannot move {}: {}", src.display(), os_text(&e)))?;
    let mut why = None;
    if how == Move::Any || !m.is_dir() {
        if !m.is_dir() {
            let _ = disk::remove(dst); // a file replaces the one there
        }
        match disk::rename(src, dst) {
            Ok(()) => return Ok(()),
            // a folder in the way (one the earlier version left) is not a refused move: never mix files into it
            Err(e)
                if m.is_dir()
                    && matches!(
                        e.kind(),
                        std::io::ErrorKind::DirectoryNotEmpty | std::io::ErrorKind::AlreadyExists
                    ) =>
            {
                return Err(rename_failed(src, dst, &e));
            }
            Err(e) => why = Some(e),
        }
    }
    if !m.is_dir() {
        copy_file(src, dst)?;
        let _ = disk::remove(src);
        return Ok(());
    }
    disk::make_dir(dst).map_err(|e| match &why {
        Some(w) => nx_err!(
            "{}, and the folder cannot be made there: {}",
            rename_failed(src, dst, w),
            os_text(&e)
        ),
        None => nx_err!("cannot create directory {}: {}", dst.display(), os_text(&e)),
    })?;
    let all = disk::list(src);
    for p in all.map_err(|e| nx_err!("cannot list {}: {}", src.display(), os_text(&e)))? {
        move_tree(&p, &dst.join(p.file_name().unwrap_or_default()), how)?;
    }
    // Not empty: the listing left an entry out, and the caller deletes the source next
    match disk::remove_dir(src) {
        Err(_) if std::fs::read_dir(src).is_ok_and(|mut d| d.next().is_some()) => {
            Err(nx_err!("cannot move all of {}", src.display()))
        }
        _ => Ok(()),
    }
}

/// The folder a game's code goes to, and the staging folder in it, where the new version's files go first: a failed or stopped run leaves the earlier version as
/// it was. The earlier version's folders wait there until the new version is in place. `swapped` in it: all of the earlier version is aside, and what is in
/// place is the new one's
struct Place<'a> {
    out: &'a Path,
    stage: PathBuf,
    swapped: PathBuf,
    manifest: PathBuf,
    new_manifest: PathBuf,
}

#[derive(Clone, Copy, PartialEq)]
enum Aside {
    Put,
    /// They return, beside what never left
    Back,
    /// What is in place goes
    Drop,
}

/// The version did not come back: what is in the staging folder is the only copy, and stays
struct OnlyCopy;

impl Place<'_> {
    fn set_aside(&self, how: Aside) -> Result<()> {
        let mut done = Ok(());
        // in this order also after a power loss, on a card that would write them in another one
        disk::sync_dir(&self.stage);
        for name in ["base", "updates"] {
            let (own, aside) = (self.out.join(name), self.stage.join(format!("old-{name}")));
            let from = if how == Aside::Back { &aside } else { &own };
            if how == Aside::Drop {
                disk::remove_tree(&own);
            }
            let moved = match disk::look(from) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => Err(nx_err!(
                    "cannot look at {}: {}",
                    from.display(),
                    os_text(&e)
                )),
                Ok(_) => match how {
                    Aside::Drop => Err(nx_err!("cannot clear {}", own.display())),
                    Aside::Back => move_tree(&aside, &own, Move::Files),
                    Aside::Put => move_tree(&own, &aside, Move::Any),
                },
            };
            if moved.is_err() {
                done = moved;
            }
        }
        disk::sync_dir(&self.stage);
        disk::sync_dir(self.out);
        done
    }

    fn bring_back(&self) -> std::result::Result<(), OnlyCopy> {
        let dropped = !disk::there(&self.swapped)
            || (self.set_aside(Aside::Drop).is_ok() && disk::remove_dir(&self.swapped).is_ok());
        if dropped && self.set_aside(Aside::Back).is_ok() {
            Ok(())
        } else {
            Err(OnlyCopy)
        }
    }

    /// The new version `part`, whole in the staging folder, takes the place of the earlier one, the new manifest last: whatever fails before it brings the earlier
    /// version back
    fn swap(&self, part: &str, inputs: &[PathBuf]) -> Result<()> {
        self.set_aside(Aside::Put)?;
        disk::make_dirs(&self.swapped)?;
        // a dump inside the folders just set aside went with them: it comes back, and is never deleted
        if let Some(p) = inputs.iter().find(|p| !disk::there(p)) {
            return Err(nx_err!(
                "{} is in a folder that the app empties. Move the file to another folder, then try again",
                p.display()
            ));
        }
        disk::sync_dir(&self.stage);
        if part != "base" {
            disk::make_dirs(&self.out.join("updates"))?;
        }
        move_tree(&self.stage.join(part), &self.out.join(part), Move::Any)?;
        disk::sync_dir(self.out);
        if cfg!(windows) {
            let _ = disk::remove(&self.manifest); // Windows does not rename over a file
        }
        disk::rename(&self.new_manifest, &self.manifest)
            .map_err(|e| rename_failed(&self.new_manifest, &self.manifest, &e))
    }
}

struct Files<'a, 'p> {
    progress: Progress<'p>,
    nca: &'a Nca,
    sec: usize,
    done: u64,
    total: u64,
}

impl Files<'_, '_> {
    fn write(&mut self, f: &Node, dst: &Path) -> Result<()> {
        let tmp = disk::with_end(dst, ".partial");
        let mut to = disk::create(&tmp)
            .map_err(|e| nx_err!("cannot create {}: {}", tmp.display(), os_text(&e)))?;
        let mut run = || {
            let (mut b, mut off) = (vec![0u8; f.size.min(STEP) as usize], 0);
            while off < f.size {
                stopped()?;
                let k = (f.size - off).min(STEP) as usize;
                self.nca.read(self.sec, f.off + off, &mut b[..k])?;
                to.write_all(&b[..k])
                    .map_err(|e| nx_err!("write {} failed: {}", tmp.display(), os_text(&e)))?;
                off += k as u64;
                self.done += k as u64;
                (self.progress)("exefs", self.done, self.total);
            }
            Ok(())
        };
        let done = run().and_then(|()| finish(to, &tmp, dst));
        if done.is_err() {
            let _ = disk::remove(&tmp);
        }
        done
    }
}

/// Only the chosen title's control data: the game's display version and languages. Nothing when there is none or it cannot be read
fn write_control(c: &Container, t: &Title, keys: &crate::nx::keys::Keys, dir: &Path) {
    let _ = control::nacp_file(c, t, keys, |nca, sec, f| {
        let dir = dir.join("control");
        disk::make_dirs(&dir)?;
        let mut files = Files {
            progress: &mut |_, _, _| {},
            nca,
            sec,
            done: 0,
            total: f.size,
        };
        files.write(f, &dir.join("control.nacp"))
    });
}

/// `inputs`: uncompressed NSP or XCI files. Refused: NSZ and XCZ, a personalized ticket, AES-XTS, an update's patch without its base. An earlier version in `out`
/// is replaced only by a whole new one
pub fn extract_exefs(
    out: &Path,
    inputs: &[PathBuf],
    base_title_id: &str,
    progress: Progress<'_>,
) -> Result<()> {
    let keys = keys()?;
    let id = base_title_id;
    if out.as_os_str().is_empty() {
        return Err(nx_err!("no output directory"));
    }
    let app = parse_title_id(id)
        .filter(|&id| id != 0)
        .ok_or_else(|| nx_err!("bad base title id {id}"))?;
    if inputs.is_empty() {
        return Err(nx_err!("no inputs"));
    }
    for p in inputs {
        let s = p.to_string_lossy();
        if s.is_empty() || s.contains(['|', '\n', '\r', '\t']) {
            return Err(nx_err!(
                "path contains a character not supported by direct NSP loading ('|', tab or newline): {s}"
            ));
        }
    }
    progress("probe", 0, 0);
    let mut dumps = Vec::new();
    for p in inputs {
        stopped()?;
        let c = Container::open(p, &keys)?;
        let ncz = |n: &str| n.len() > 4 && n.to_ascii_lowercase().ends_with(".ncz");
        if let Some(e) = c.entries.iter().find(|e| ncz(&e.name)) {
            return Err(nx_err!(
                "{} is a compressed dump (NSZ / XCZ: it holds {}), which cannot be read directly: import it to a .nup",
                c.leaf(),
                e.name
            ));
        }
        let titles = titles(&c, &keys)?;
        dumps.push((c, titles));
    }
    let mut base: Option<(&Container, &Title)> = None;
    let mut upd = base;
    let all = || {
        dumps
            .iter()
            .flat_map(|(c, ts)| ts.iter().map(move |t| (c, t)))
    };
    for (c, t) in all() {
        match t.kind {
            TitleKind::Base if t.title_id == app && base.is_none() => base = Some((c, t)),
            TitleKind::Update if t.app_id != app => eprintln!(
                "nximport: skipping update {} (v{} for {:016X}, expected {id})",
                c.leaf(),
                t.version,
                t.app_id
            ),
            TitleKind::Update if upd.is_none_or(|u| t.version > u.1.version) => upd = Some((c, t)),
            _ => {}
        }
    }
    if base.is_none() && upd.is_none() {
        return Err(nx_err!(
            "no base or update of title {id} found in the inputs"
        ));
    }
    let open = |x: Option<(&Container, &Title)>, role: &str| {
        x.map(|(c, t)| open_nca(c, &keys, &t.program, role))
            .transpose()
    };
    let base_nca = open(base, "base program")?;
    let mut upd_nca = open(upd, "update program")?;
    let rom_of = |n: &Option<Nca>| n.as_ref().and_then(|n| n.find_section(FS_ROMFS));
    let (base_rom, upd_rom) = (rom_of(&base_nca), rom_of(&upd_nca));
    let mut base_nca = base_nca.map(Arc::new);

    // the RomFS can be read as the host reads it at run time (crates/rt-horizon/src/nsp): the same checks
    if let (Some(n), Some(sec), Some((_, t))) = (&mut upd_nca, upd_rom, upd) {
        if n.sec(sec)?.crypt_type == CRYPT_BKTR {
            let b = base_nca.as_ref().ok_or_else(|| {
                nx_err!(
                    "the update v{} patches the base game's RomFS: the base dump must be among the files",
                    t.version
                )
            })?;
            if let Some(s) = base_rom {
                crypt_supported(b, s, false, "base")?;
            }
            n.set_update_base(sec, base_rom.map(|s| (b.clone(), s)), t.version)?;
        }
    } else if let (Some(n), Some(sec)) = (&base_nca, base_rom) {
        if n.sec(sec)?.sparse.is_some() {
            return Err(nx_err!(
                "the base dump's RomFS is sparse: the update dump must be among the files"
            ));
        }
    } else {
        return Err(nx_err!("the game {id} has no RomFS section"));
    }
    let Some((base_c, base_t)) = base else {
        return Err(nx_err!(
            "the base dump must be among the files for title {id}"
        ));
    };
    let entries = if let (Some(n), Some(sec)) = (&mut upd_nca, upd_rom) {
        crypt_supported(n, sec, true, "update")?;
        n.prepare(sec)?;
        romfs_entries(n, sec)?
    } else if let (Some(n), Some(sec)) = (base_nca.as_mut().and_then(Arc::get_mut), base_rom) {
        crypt_supported(n, sec, true, "base")?;
        n.prepare(sec)?;
        romfs_entries(n, sec)?
    } else {
        0
    };
    if entries == 1 {
        return Err(nx_err!("the game {id} has an empty RomFS"));
    }

    // and the add-ons'
    let mut addons: Vec<(u64, &Container, &Title)> = Vec::new();
    for (c, t) in all().filter(|(_, t)| t.kind == TitleKind::AddOn && t.app_id == app) {
        let index = t.title_id & 0xFFF;
        if index == 0
            || index > 2000
            || addons.iter().any(|a| a.0 == index)
            || all().any(|(_, candidate)| super::newer_addon(candidate, t))
        {
            continue;
        }
        let mut n = open_nca(c, &keys, &t.data, "add-on data")?;
        let Some(sec) = n.find_section(FS_ROMFS) else {
            continue; // an add-on that is only a key to unlock something
        };
        crypt_supported(&n, sec, false, "add-on")?;
        n.prepare(sec)?;
        romfs_entries(&n, sec)?;
        addons.push((index, c, t));
    }
    addons.sort_by_key(|a| a.0);

    // The update's ExeFS if it has one, else the base's; checked as it is read, as the .nup writer checks it
    let version = upd.map_or(0, |u| u.1.version);
    let exe = |n: Option<&Nca>| n.and_then(|n| n.find_section(FS_PFS0));
    let (mut nca, sec, from) = match (exe(upd_nca.as_ref()), exe(base_nca.as_deref())) {
        (Some(s), _) => (upd_nca, s, upd.map_or("", |u| u.0.path.as_str())),
        (None, Some(s)) => {
            drop(upd_nca); // it holds the base's NCA
            (base_nca.and_then(Arc::into_inner), s, &base_c.path[..])
        }
        _ => return Err(nx_err!("the game {id} has no ExeFS section")),
    };
    let nca = nca
        .as_mut()
        .ok_or_else(|| nx_err!("the game {id} has no ExeFS section"))?;
    verify::check(nca, sec, leaf(from))?;
    nca.prepare(sec)?;
    let files = tree::pfs0(nca, sec)?;
    if files.find("main").is_none() || files.find("main.npdm").is_none() {
        return Err(nx_err!("the program's ExeFS has no main or main.npdm"));
    }
    let total = files.top().fold(0, |n: u64, f| n.saturating_add(f.size));

    disk::make_dirs(out)?;
    let stage = out.join(".staging");
    let manifest = out.join("nsp-direct.tsv");
    let place = Place {
        out,
        swapped: stage.join("swapped"),
        new_manifest: disk::with_end(&manifest, ".partial"),
        manifest,
        stage,
    };
    // A staging folder that a killed run left. While its manifest is not in place, the earlier version may be in there
    if disk::there(&place.new_manifest) && place.bring_back().is_err() {
        return Err(nx_err!(
            "cannot bring back the earlier version in {}",
            out.display()
        ));
    }
    disk::remove_tree(&place.stage);
    if disk::there(&place.stage) {
        // what it still holds would come back over the version that is there
        return Err(nx_err!("cannot clear {}", place.stage.display()));
    }
    let _ = disk::remove(&place.new_manifest);
    let part = if version > 0 {
        format!("updates/{version}")
    } else {
        "base".into()
    };
    let dir = place.stage.join(&part);
    let mut stays = false;
    let mut run = || {
        progress("exefs", 0, total);
        let exefs = dir.join("exefs");
        disk::make_dirs(&exefs)?;
        let mut w = Files {
            progress,
            nca,
            sec,
            done: 0,
            total,
        };
        for f in files.top() {
            let name = text(&f.name);
            if name.is_empty() || name.contains(['/', '\\']) || name == "." || name == ".." {
                continue;
            }
            w.write(f, &exefs.join(&*name))?;
        }
        let (c, t) = upd
            .filter(|u| !u.1.control.is_empty())
            .unwrap_or((base_c, base_t));
        write_control(c, t, &keys, &dir);

        let mut m = String::new();
        let _ = write!(
            m,
            "format\t2\ntitle_id\t{app:016X}\nversion\t{version}\nbase\t{}\n",
            base_c.path
        );
        if let Some((c, _)) = upd {
            let _ = writeln!(m, "update\t{}", c.path);
        }
        let _ = writeln!(
            m,
            "pick\t{app:016X}/{version}/{}/{}",
            base_t.program,
            upd.map_or("-", |u| u.1.program.as_str())
        );
        for (index, c, t) in &addons {
            let _ = writeln!(
                m,
                "aoc\t{index}\t{:016X}\t{}\t{app:016X}/{}/{:016X}/{}",
                t.title_id, c.path, t.version, t.title_id, t.data
            );
        }
        for p in inputs {
            let meta = std::fs::metadata(p)
                .map_err(|_| nx_err!("cannot get source size for {}", p.display()))?;
            let _ = writeln!(
                m,
                "source\t{}\t{}\t{}",
                meta.len(),
                seconds(&meta),
                p.display()
            );
        }
        let tmp = &place.new_manifest;
        let mut f = disk::create(tmp)
            .map_err(|e| nx_err!("cannot create {}: {}", tmp.display(), os_text(&e)))?;
        if f.write_all(m.as_bytes()).is_err() || disk::sync(&f, tmp).is_err() {
            drop(f);
            let _ = disk::remove(tmp);
            return Err(nx_err!("failed writing {}", tmp.display()));
        }
        drop(f);
        // Only now, so that the host sees one version
        place.swap(&part, inputs).inspect_err(|_| {
            match place.bring_back() {
                Ok(()) => drop(disk::remove(tmp)),
                Err(OnlyCopy) => stays = true,
            };
        })?;
        disk::sync_dir(out);
        Ok(())
    };
    let done = run();
    if !stays {
        disk::remove_tree(&place.stage);
    }
    done
}

/// When the file was last changed, in seconds of Unix time
fn seconds(m: &std::fs::Metadata) -> i64 {
    let Ok(t) = m.modified() else { return 0 };
    match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs_f64().ceil() as i64),
    }
}

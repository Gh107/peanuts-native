// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What goes into a .nup: the base of a title and its updates and add-ons among the inputs, each content NCA checked, the updates patched over their base.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::control::{self, ForPackage};
use super::ncz::{self, Ncz};
use super::nup::{Package, Part, Record, meta_block, write};
use super::tree;
use super::verify::{self, Verify};
use super::{Progress, STEP, TmpDir, cancel, debug, keys, ncz_of, open_to_stream, parse_title_id};
use crate::nx::container::{Container, Entry};
use crate::nx::keys::Keys;
use crate::nx::nca::{CRYPT_BKTR, FS_PFS0, FS_ROMFS, Nca, named_like};
use crate::nx::read_at::{ReadAt, u64le};
use crate::nx::sha256_raw::Sha256;
use crate::nx::titles::{Recorded, Title, TitleKind, titles_of};
use crate::nx::{Result, nx_err};

const NPDM_MAX: u64 = 1 << 20;

/// The player's choice of what goes in (issue #867): an input can hold the base, updates and add-ons in one file, so leaving a file out of the inputs does
/// not leave them out
#[derive(Clone, Default)]
pub struct Take {
    /// None: every update the inputs hold; 0: none; else only the one of this version, which must be among them
    pub update: Option<u32>,
    /// The title ids of the add-ons that stay out
    pub without: Vec<u64>,
}

impl Take {
    /// As the app gives it: `update` below 0 for every one; an id that is none is passed over
    pub fn new<'a>(update: i64, without: impl Iterator<Item = &'a str>) -> Self {
        Self {
            update: u64::try_from(update)
                .ok()
                .map(|v| u32::try_from(v).unwrap_or(u32::MAX)),
            without: without.filter_map(parse_title_id).collect(),
        }
    }

    fn takes(&self, t: &Title) -> bool {
        match t.kind {
            TitleKind::Base => true,
            TitleKind::Update => self.update.is_none_or(|v| v != 0 && v == t.version),
            TitleKind::AddOn => !self.without.contains(&t.title_id),
        }
    }
}

pub struct Request<'a> {
    pub out: &'a Path,
    pub inputs: &'a [PathBuf],
    pub base_title_id: &'a str,
    pub take: Take,
    /// Program n of a multi-program application alone, as a game of its own (Hotline Miami Collection: 0 the picker, 1 and 2 the games). 0: the game itself,
    /// and every other program (1-15) goes into the same .nup as program/<n>/ packages of title ID + n (peanuts-docs/development/android/NUP.md, Programs)
    pub program: u8,
    /// Keeps the base package next to an update that carries the whole game (to play version 0 from the .nup). An update's package holds a full RomFS (its
    /// patch applied), so once the newest update has its own exefs/main, exefs/main.npdm and a non-empty RomFS the base package is never read to play it: it
    /// is left out, and the updates are marked standalone. That halves a game whose data is one big archive the update touches (Yoshi's Crafted World: one
    /// 5.6 GB .pak, 10.6 GiB with the base, 5.3 GiB without)
    pub keep_base: bool,
}

struct Input {
    c: Container,
    titles: Vec<Title>,
    /// The same titles read for programs 1, 2, ... of a multi-program application
    programs: Vec<Vec<Title>>,
}

/// Title `t` of `c`
#[derive(Clone, Copy)]
struct Found<'a> {
    c: &'a Container,
    t: &'a Title,
}

/// The updates and then the add-ons of `app` that go in, in the inputs' order. The one place that chooses between two of the same: of two updates of one
/// version the first stays. Replace a duplicate add-on in place so its position stays stable.
fn chosen<'a>(all: &[Found<'a>], app: u64, take: &Take) -> Vec<Found<'a>> {
    let mut out: Vec<Found<'a>> = Vec::new();
    for kind in [TitleKind::Update, TitleKind::AddOn] {
        for f in all {
            let t = f.t;
            if t.app_id != app || t.kind != kind || !take.takes(t) {
                continue;
            }
            let same = |o: &Found| {
                o.t.kind == kind
                    && if kind == TitleKind::Update {
                        o.t.version == t.version
                    } else {
                        o.t.title_id == t.title_id
                    }
            };
            if let Some(held) = out.iter_mut().find(|o| same(o)) {
                if super::newer_addon(t, held.t) {
                    *held = *f;
                }
            } else {
                out.push(*f);
            }
        }
    }
    out
}

#[test]
fn choose_addon_with_data_then_newest_without_reordering() {
    use crate::nx::container::Kind;
    use crate::nx::titles::{cnmt, parse_cnmt};
    let c = Container {
        path: String::new(),
        file: Arc::new(Vec::<u8>::new()),
        kind: Kind::BareNca,
        entries: vec![],
        tickets: vec![],
        personal: 0,
    };
    let addon = |id, v, data| parse_cnmt(&cnmt(0x82, id, v, 1, data)).unwrap();
    let old = addon(0x1001, 1, &[(2, 0, [1; 16])]);
    let new = addon(0x1001, 2, &[(2, 0, [2; 16])]);
    let empty = addon(0x1001, 3, &[]);
    let other = addon(0x1002, 1, &[(2, 0, [3; 16])]);
    for pair in [[&old, &new], [&new, &old], [&empty, &new], [&new, &empty]] {
        let all = [pair[0], &other, pair[1]].map(|t| Found { c: &c, t });
        let selected = chosen(&all, 1, &Take::default());
        assert_eq!(selected.len(), 2);
        assert_eq!(selected[0].t, &new);
        assert_eq!(selected[1].t, &other);
        let take = Take::new(-1, ["0000000000001001"].into_iter());
        assert_eq!(chosen(&all, 1, &take).len(), 1);
    }
}

/// What a title's file is in the messages: "<file>: the base game", "<file>: the update v131072", "<file>: the DLC <id>". The app's card takes the file from
/// there (dev.peanuts.build.Compressed.failure)
pub fn title_what(c: &Container, t: &Title) -> String {
    let f = c.leaf();
    match t.kind {
        TitleKind::Base => format!("{f}: the base game"),
        TitleKind::Update => format!("{f}: the update v{}", t.version),
        TitleKind::AddOn => format!("{f}: the DLC {:016x}", t.title_id),
    }
}

/// The ending of the messages about a compressed file whose bytes are not the original's
const DAMAGED: &str = "does not match its checksum: the file is damaged or incomplete. Nothing was changed. Compress the game again from its dump, or build from the uncompressed file.";

/// A file of the container hashed whole (an NSZ's small plain NCAs: its meta and control): its SHA-256 starts as its name says, and is `want` when given
fn entry_is(c: &Container, e: &Entry, want: Option<&[u8; 32]>) -> Result<()> {
    let (mut h, mut b, mut o) = (Sha256::new(), vec![0u8; STEP as usize], 0);
    while o < e.size {
        let k = (e.size - o).min(STEP) as usize;
        c.file.read_at(e.off.saturating_add(o), &mut b[..k])?;
        h.update(&b[..k]);
        o += k as u64;
    }
    let sha = h.finish();
    if !named_like(&e.name, &sha) || want.is_some_and(|w| *w != sha) {
        return Err(nx_err!("{}: {} {DAMAGED}", c.leaf(), e.name));
    }
    Ok(())
}

struct Job<'a> {
    keys: Arc<Keys>,
    progress: Progress<'a>,
    /// Unpacking and checking NCZs, before the writer: a progress of its own
    prep_total: u64,
    prep_done: u64,
    /// Every NCA the job opened, in its order (resume.rs: another set is another import)
    ncas: Vec<Arc<Nca>>,
    checks: Vec<(String, Arc<Verify>)>,
    /// Where solid NCZs are unpacked. Last: the NCAs above delete their files in it first
    tmp: TmpDir,
}

/// A content NCA, not shared yet; `z`: the NCZ it is read from
struct Content<'a> {
    f: Found<'a>,
    is: Recorded,
    nca: Nca,
    z: Option<Arc<Ncz>>,
}

impl Job<'_> {
    /// The NCA that an NCZ rebuilds, whole, against its name and the SHA-256 its CNMT records; a solid one is unpacked on the way
    fn ncz_whole(&mut self, f: Found, id: &str, is: &Recorded, z: &Ncz) -> Result<()> {
        let file = f.c.leaf();
        let step = format!("{}/{file}", if z.is_solid() { "unpack" } else { "check" });
        if !z.is_solid() {
            self.prep_total += z.body(); // the solid ones are counted already
        }
        let (progress, total) = (&mut *self.progress, self.prep_total);
        let (mut done, mut said) = (self.prep_done, self.prep_done);
        progress(&step, done, total);
        let sha = z.prepare(Some(&self.tmp.path), &mut |n| {
            done += n;
            if done - said >= STEP || done == total {
                said = done;
                progress(&step, done, total);
            }
        })?;
        self.prep_done = done;
        if named_like(id, &sha) && sha == is.sha {
            return Ok(());
        }
        Err(nx_err!("{file}: {id}.ncz {DAMAGED}"))
    }

    /// Section `sec` checked from now on as the writer reads it (verify.rs); a patch once it has its base; not of a solid NCZ, which is checked already
    fn check(&mut self, x: &mut Content, sec: Option<usize>) -> Result<()> {
        let Some(sec) = sec.filter(|_| !x.z.as_ref().is_some_and(|z| z.is_solid())) else {
            return Ok(());
        };
        if x.nca.raw_size(sec)?.is_none() {
            return Ok(());
        }
        let checked = verify::check(&mut x.nca, sec, &title_what(x.f.c, x.f.t))?;
        match (checked, x.z.clone()) {
            (Some(v), _) => self.checks.push((format!("{} section {sec}", x.nca.id), v)),
            (None, Some(z)) => {
                let id = content_id(x.f.t).to_string();
                self.ncz_whole(x.f, &id, &x.is, &z)?;
            }
            _ => {}
        }
        Ok(())
    }

    /// The content NCA of title `f` (its program, an add-on's data): <id>.nca or <id>.ncz, checked against its own hash layers as the writer reads it, a solid
    /// NCZ unpacked and checked whole first
    fn open<'f>(&mut self, f: Found<'f>) -> Result<Content<'f>> {
        let (c, t) = (f.c, f.t);
        let id = content_id(t);
        let is = if t.kind == TitleKind::AddOn {
            t.data_is
        } else {
            t.program_is
        };
        let what = title_what(c, t);
        let e = c
            .find(&format!("{id}.nca"))
            .or_else(|| c.find(&format!("{id}.ncz")))
            .ok_or_else(|| nx_err!("{id}.nca is not in {}", c.path))?;
        let compressed = e.name.to_ascii_lowercase().ends_with(".ncz");
        let z = if compressed {
            Some(Arc::new(Ncz::open(c, e)?))
        } else {
            None
        };
        let size = z.as_ref().map_or(e.size, |z| z.len());
        if is.size != 0 && size != is.size {
            // the container's entry is not the NCA the title's CNMT records (a damaged container header): nothing of it is read
            return Err(nx_err!(
                "{what} is damaged: {} is {size} bytes, its title's metadata says {}",
                e.name,
                is.size
            ));
        }
        let store = z.clone().map(|z| z as Arc<dyn ReadAt>);
        let nca = Nca::open_in(c, e, &self.keys, store)?;
        let Some(key) = nca.body_key() else {
            let end = if compressed { "ncz" } else { "nca" };
            return Err(nx_err!("{id}.{end} in {}: {}", c.path, nca.key_why));
        };
        let says = u64le(&nca.hdr[..], 0x208);
        if says != nca.size {
            return Err(nx_err!(
                "{what} is damaged: {} is {} bytes, its header says {says}",
                e.name,
                nca.size
            ));
        }
        if let Some(z) = &z {
            // its keys are the ones the ticket or prod.keys give (never a key of its own: a compressed file opens only where its uncompressed one would)
            if !z.has_key(key) {
                return Err(nx_err!(
                    "{}: the keys inside {} do not match the ones from its ticket and your keys: the file is damaged, or was compressed from another dump",
                    c.leaf(),
                    e.name
                ));
            }
            // the CNMT is the reference: its meta NCA (plain) against its name, the control NCA against its record, then this one
            if let Some(meta) = c.find(&t.meta) {
                entry_is(c, meta, None)?;
            }
            let control = c.find(&format!("{}.nca", t.control));
            if let Some(control) = control.filter(|_| !t.control.is_empty()) {
                entry_is(c, control, Some(&t.control_is.sha))?;
            }
            if z.is_solid() {
                self.ncz_whole(f, id, &is, z)?;
            }
        }
        let mut x = Content { f, is, nca, z };
        for fs in [FS_PFS0, FS_ROMFS] {
            let sec = x.nca.find_section(fs);
            self.check(&mut x, sec)?;
        }
        Ok(x)
    }

    /// Its ExeFS and RomFS, `romfs` the latter's section when it is one to list; from now on it is shared
    fn parts(
        &mut self,
        x: Content,
        romfs: Option<usize>,
    ) -> Result<(Arc<Nca>, Option<Part>, Option<Part>)> {
        let mut nca = x.nca;
        let mut trees = Vec::new();
        let exefs = nca
            .find_section(FS_PFS0)
            .filter(|_| x.f.t.kind != TitleKind::AddOn);
        for (sec, read) in [
            (exefs, tree::pfs0 as fn(&Nca, usize) -> _),
            (romfs, tree::romfs),
        ] {
            trees.push(match sec {
                Some(sec) => {
                    nca.prepare(sec)?;
                    Some((sec, read(&nca, sec)?))
                }
                None => None,
            });
        }
        let nca = Arc::new(nca);
        self.ncas.push(nca.clone());
        let part = |(sec, tree)| Part {
            nca: nca.clone(),
            sec,
            tree,
        };
        let romfs = trees.pop().flatten().map(part);
        let exefs = trees.pop().flatten().map(part);
        Ok((nca, exefs, romfs))
    }

    /// The base of a program, and its RomFS section when it has one
    fn base<'f>(
        &mut self,
        f: Found<'f>,
        title_id: u64,
        alone: bool,
    ) -> Result<(Added<'f>, Arc<Nca>, Option<usize>)> {
        let x = self.open(f)?;
        let rom = x.nca.find_section(FS_ROMFS);
        // a sparse base RomFS (Castlevania: Belmont's Curse) holds only the ranges its update reads from it, its own header included only in the update: it is
        // the update's base, not a tree of its own
        let listed = rom.filter(|&s| !x.nca.sec(s).is_ok_and(|s| s.sparse.is_some()));
        let (nca, exefs, romfs) = self.parts(x, listed)?;
        Ok((added(f, title_id, alone, exefs, romfs), nca, rom))
    }

    /// An update of a program, or None: it patches the RomFS of a program that has no base among the inputs, and `need` is no error to say so with
    fn update<'f>(
        &mut self,
        f: Found<'f>,
        title_id: u64,
        alone: bool,
        base: Option<(&Arc<Nca>, Option<usize>)>,
        need: Option<String>,
    ) -> Result<Option<Added<'f>>> {
        let mut x = self.open(f)?;
        let rom = x.nca.find_section(FS_ROMFS);
        let patch = rom.filter(|&s| x.nca.sec(s).is_ok_and(|s| s.crypt_type == CRYPT_BKTR));
        if let Some(sec) = patch {
            let Some((nca, base_rom)) = base else {
                return match need {
                    Some(why) => Err(nx_err!("{why}")),
                    None => {
                        self.ncas.push(Arc::new(x.nca));
                        Ok(None)
                    }
                };
            };
            let base = base_rom.map(|s| (nca.clone(), s));
            x.nca.set_update_base(sec, base, f.t.version)?;
            // the patched image against the update's own hash levels: what the update carries and what it maps from the base, as the writer reads it. The
            // base's bytes are checked against the base's levels on the way, so each file is named for its own
            self.check(&mut x, Some(sec))?;
        }
        let (_, exefs, romfs) = self.parts(x, rom)?;
        let mut a = added(f, title_id, alone, exefs, romfs);
        a.p.flags = u8::from(base.is_none());
        Ok(Some(a))
    }
}

/// The NCA a title's content is in
fn content_id(t: &Title) -> &str {
    if t.kind == TitleKind::AddOn {
        &t.data
    } else {
        &t.program
    }
}

/// A package, and the title it was made from
struct Added<'a> {
    f: Found<'a>,
    p: Package,
}

/// `alone`: another program's base or update that is a game of its own here
fn added<'a>(
    f: Found<'a>,
    title_id: u64,
    alone: bool,
    exefs: Option<Part>,
    romfs: Option<Part>,
) -> Added<'a> {
    let program = title_id & 0xF;
    let pre = if f.t.kind != TitleKind::AddOn && program != 0 && !alone {
        format!("program/{program}/")
    } else {
        String::new()
    };
    let (kind, selector) = match f.t.kind {
        TitleKind::Base => (0, format!("{pre}base")),
        TitleKind::Update => (1, format!("{pre}update/{}", f.t.version)),
        TitleKind::AddOn => (2, format!("addon/{title_id:016x}")),
    };
    Added {
        f,
        p: Package {
            kind,
            title_id,
            version: f.t.version,
            flags: 0,
            selector,
            exefs,
            romfs,
            meta: Vec::new(),
        },
    }
}

/// Leaves out the base package of each program whose newest update carries the whole game (`Request::keep_base`). Its dump stays open: the update's patched
/// RomFS reads through it
fn drop_bases(all: &mut Vec<Added>, programs: u8) {
    for q in 0..=u64::from(programs) {
        let of = |a: &Added, kind: u8| a.p.kind == kind && a.p.title_id & 0xF == q;
        let newest = all
            .iter()
            .filter(|a| of(a, 1))
            .fold(None::<&Added>, |n, a| match n {
                Some(n) if n.p.version >= a.p.version => Some(n),
                _ => Some(a),
            });
        let whole = newest.is_some_and(|n| {
            let has = |f: &str| n.p.exefs.as_ref().is_some_and(|x| x.tree.file(f).is_some());
            let data =
                n.p.romfs
                    .as_ref()
                    .is_some_and(|x| x.tree.top().next().is_some());
            has("main") && has("main.npdm") && data
        });
        let Some(base) = all.iter().position(|a| of(a, 0)).filter(|_| whole) else {
            continue;
        };
        all.remove(base);
        for a in all.iter_mut().filter(|a| of(a, 1)) {
            a.p.flags = 1;
        }
    }
}

/// The packages' meta blocks (SPEC, 5). A base or update package gets its main.npdm (which the spec asks of every producer), its control.nacp as it is and that
/// NACP's display version; the application's records go into the base package, else the newest update (where dev.peanuts.ui.NupIcon looks next), else the first
/// package: the icon, the title and the publisher. An add-on has no ExeFS and no control data. Control data that is missing or cannot be read only leaves its
/// records out: the game imports and plays the same, its card has no icon. Before these blocks a .nup made here had no icon of its own, so its game lost the
/// icon once its NSP was gone (issue #158); dev.peanuts.ui.NupIcon reads it back
fn add_meta(all: &mut [Added], keys: &Keys) {
    let game = |a: &Added, kind: u8| a.p.kind == kind && a.p.title_id & 0xF == 0;
    let app = all.iter().position(|a| game(a, 0)).or_else(|| {
        let ups = all.iter().enumerate().filter(|x| game(x.1, 1));
        ups.fold(None, |n: Option<usize>, (i, a)| match n {
            Some(n) if all[n].p.version >= a.p.version => Some(n),
            _ => Some(i),
        })
    });
    let app = app.unwrap_or(0);
    for (i, a) in all.iter_mut().enumerate().filter(|x| x.1.p.kind != 2) {
        let ForPackage {
            nacp,
            version,
            icon,
            labels,
        } = control::for_package(a.f.c, a.f.t, keys);
        let npdm = a.p.exefs.as_ref().and_then(|x| {
            let f = x.tree.file("main.npdm")?;
            tree::read_whole(&x.nca, x.sec, f, NPDM_MAX).ok()
        });
        let of_app = |b| if i == app { b } else { &[][..] };
        a.p.meta = meta_block(&[
            (Record::Npdm, &npdm.unwrap_or_default()),
            (Record::Nacp, &nacp),
            (Record::Icon, of_app(&icon)),
            (Record::Version, &version),
            (Record::Title, of_app(&labels.name)),
            (Record::Publisher, of_app(&labels.publisher)),
        ]);
    }
}

/// The base of `base_title_id` and its updates and add-ons found in the inputs into one .nup (packages base, update/<version>, addon/<title id>), written as
/// nup.rs says. The progress: "probe", the solid NCZs' "unpack/<file name>" (and "check/<file name>" for a block NCZ whose hash layers are not known) with
/// their own bytes, then "base/exefs", "base/romfs", "update/<v>/exefs", ... with the whole job's bytes (the files are written in node order, so the steps of
/// two packages interleave), and "toc". A failed write removes the partial file; a killed one goes on
pub fn write_nup(r: &Request<'_>, progress: Progress<'_>) -> Result<()> {
    let done = write_packages(r, progress);
    ncz::thread_done();
    cancel(false); // a Stop ends this import only
    done
}

fn write_packages(r: &Request<'_>, progress: Progress<'_>) -> Result<()> {
    let keys = keys()?;
    let base_id = r.base_title_id;
    let app = parse_title_id(base_id).ok_or_else(|| nx_err!("bad base title id {base_id}"))?;
    if r.inputs.is_empty() {
        return Err(nx_err!("no inputs"));
    }
    progress("probe", 0, 0);
    let mut last = 0;
    let mut inputs = Vec::new();
    for p in r.inputs {
        let c = open_to_stream(p, &keys)?;
        let titles = titles_of(&c, &keys, r.program, &mut last)?;
        inputs.push(Input {
            c,
            titles,
            programs: Vec::new(),
        });
    }
    // a multi-program application (SONIC X SHADOW GENERATIONS: program 1 is Sonic Generations) has its other programs' NCAs in the same CNMTs, under their
    // program index: one import, one file, one game in the library
    let programs = if r.program == 0 { last } else { 0 };
    for q in 1..=programs {
        for x in &mut inputs {
            x.programs.push(titles_of(&x.c, &keys, q, &mut 0)?);
        }
    }
    let inputs = &inputs[..];
    let of = |q: u8| -> Vec<Found> {
        let all = inputs.iter().flat_map(|x| {
            let titles = match q {
                0 => &x.titles,
                _ => &x.programs[usize::from(q) - 1],
            };
            titles.iter().map(|t| Found { c: &x.c, t })
        });
        all.collect()
    };
    let all = of(0);
    let is_base = |f: &&Found| f.t.kind == TitleKind::Base && f.t.title_id == app;
    // the base first (its RomFS is the updates' base), then the updates by version, then the add-ons
    let base = all.iter().find(is_base).copied();
    let more = chosen(&all, app, &r.take);
    let mut job = Job {
        keys: keys.clone(),
        progress,
        prep_total: 0,
        prep_done: 0,
        ncas: Vec::new(),
        checks: Vec::new(),
        tmp: TmpDir::beside(r.out),
    };
    for f in base.iter().chain(&more) {
        if let Some(z) = ncz_of(f.c, content_id(f.t))?.filter(|z| z.is_solid()) {
            job.prep_total += z.body();
        }
    }
    let mut out: Vec<Added> = Vec::new();
    let alone = r.program != 0;
    let own = u64::from(r.program);
    let no_program = |who: String, t: &Title| {
        if alone {
            nx_err!(
                "{who} has no program {} (its programs: mask {:#x})",
                r.program,
                t.programs
            )
        } else {
            nx_err!("{who} has no program NCA")
        }
    };
    let mut game = None;
    if let Some(f) = base {
        if f.t.program.is_empty() {
            return Err(no_program(format!("the base {base_id}"), f.t));
        }
        let (a, nca, rom) = job.base(f, app.wrapping_add(own), alone)?;
        out.push(a);
        game = Some((nca, rom));
    }
    for f in more {
        let t = f.t;
        if t.kind == TitleKind::Update {
            if t.program.is_empty() {
                let who = format!("update {:016x} v{}", t.title_id, t.version);
                return Err(no_program(who, t));
            }
            let need = format!(
                "the update v{} patches the base game's RomFS: the base {base_id} must be among the inputs",
                t.version
            );
            let over = game.as_ref().map(|(nca, rom)| (nca, *rom));
            let id = t.title_id.wrapping_add(own);
            out.extend(job.update(f, id, alone, over, Some(need))?);
        } else {
            if t.data.is_empty() {
                return Err(nx_err!("add-on {:016x} has no data NCA", t.title_id));
            }
            let x = job.open(f)?;
            let rom = x.nca.find_section(FS_ROMFS);
            if rom.is_none() {
                return Err(nx_err!("add-on {:016x} has no RomFS", t.title_id));
            }
            let (_, exefs, romfs) = job.parts(x, rom)?;
            out.push(added(f, t.title_id, alone, exefs, romfs));
        }
    }
    // programs 1-N: each its base (title ID + N) and its updates (the update's title ID + N), its update's RomFS patched over its own base. The update the
    // pick takes is the application's version, which every program of it has
    for q in 1..=programs {
        let mut all = of(q);
        all.retain(|f| f.t.kind != TitleKind::AddOn && !f.t.program.is_empty());
        let mut over = None;
        if let Some(f) = all.iter().find(is_base) {
            let (a, nca, rom) = job.base(*f, app.wrapping_add(q.into()), alone)?;
            out.push(a);
            over = Some((nca, rom));
        }
        for f in chosen(&all, app, &r.take) {
            let id = f.t.title_id.wrapping_add(q.into());
            let over = over.as_ref().map(|(nca, rom)| (nca, *rom));
            match job.update(f, id, alone, over, None)? {
                Some(a) => out.push(a),
                // no base among the inputs has this program (#2632: an update that lists a program its base does not have): the .nup is the one the inputs
                // give without it
                None => eprintln!(
                    "nximport: the update v{} patches program {q}'s RomFS, and the base {base_id} has no program {q} among the inputs: program {q}'s update is left out",
                    f.t.version
                ),
            }
        }
    }
    let update = r.take.update;
    if let Some(v) = update.filter(|&v| v != 0 && !out.iter().any(|a| a.p.kind == 1)) {
        return Err(nx_err!(
            "the update v{v} that was picked is not in the game's files"
        ));
    }
    // a sparse base has no data of its own to start from
    let sparse = game.as_ref().is_some_and(|(nca, rom)| {
        rom.is_some_and(|s| nca.sec(s).is_ok_and(|s| s.sparse.is_some()))
    });
    if update == Some(0) && sparse {
        return Err(nx_err!(
            "the base game of {base_id} holds only a part of its data: it needs its update"
        ));
    }
    if out.is_empty() {
        return Err(nx_err!(
            "nothing for {base_id} in the inputs (no base, update or add-on with that application id)"
        ));
    }
    if !r.keep_base {
        drop_bases(&mut out, programs);
    }
    add_meta(&mut out, &keys);
    let packages: Vec<Package> = out.into_iter().map(|a| a.p).collect();
    let base = game.as_ref().map(|g| &g.0);
    write(r.out, &packages, &job.ncas, base, job.progress)?;
    if debug() {
        // how much of each checked section the writer read (a base an update replaces whole is read only where the update maps it)
        for (what, v) in &job.checks {
            let (done, all) = v.count();
            eprintln!("nximport: {what}: {done} of {all} blocks checked");
        }
    }
    Ok(())
}

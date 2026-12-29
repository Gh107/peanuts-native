//! Adapter from the importer's already selected and patched file tree.
//! All handles are borrowed during one synchronous write. The writer pulls
//! plaintext from the existing importer, with no intermediate game-sized file.
mod blocks;
mod dnca;
mod manifest;
mod pipeline;
mod replay;
type Worker = unsafe extern "C" fn(Handle, u64, *mut u8, usize) -> i32;

#[cfg(test)]
mod tests;
use super::{ffi, invalid};
use dnca::{Files, Part};
mod catalog;
mod frame;
use crate::nx::format::{Display, SnapshotType};
struct ArchiveInput {
    app_id: u64,
    snapshots: Vec<SnapshotInput>,
}
struct SnapshotInput {
    program_id: Option<u64>,
    snapshot_type: SnapshotType,
    numeric_version: u32,
    content_id: [u8; 16],
    build_id: Option<[u8; 32]>,
    display_version: Option<String>,
    metadata: Display,
    npdm: Option<Vec<u8>>,
    digests: Vec<u8>,
}
use std::{
    collections::HashSet,
    ffi::{CStr, c_char, c_void},
    io,
    path::Path,
};

type Handle = *const c_void;
type ReadNode = unsafe extern "C" fn(Handle, Handle, u64, *mut u8, usize) -> i32;
#[repr(C)]
struct Source {
    job: Handle,
    count: u32,
    package: unsafe extern "C" fn(Handle, u32, *mut Package) -> Handle,
    child: unsafe extern "C" fn(Handle, u32, *mut *const c_char, *mut u64, *mut i32) -> Handle,
    read: ReadNode,
}
#[derive(Default)]
#[repr(C)]
struct Package {
    tid: u64,
    kind: u32,
    version: u32,
    meta: *const u8,
    len: usize,
}

#[derive(Clone, Copy)]
struct Stream {
    job: Handle,
    node: Handle,
    read: ReadNode,
}

impl Stream {
    fn read_at(self, offset: u64, dst: &mut [u8]) -> io::Result<()> {
        if unsafe { (self.read)(self.job, self.node, offset, dst.as_mut_ptr(), dst.len()) } != 0 {
            return Err(invalid("import stopped or source read failed"));
        }
        Ok(())
    }
}

#[derive(Default)]
struct Trees {
    exefs: Files,
    romfs: Files,
    has_romfs: bool,
    bytes: u64,
}

impl Source {
    fn collect(
        &self,
        parent: Handle,
        prefix: &str,
        depth: u32,
        trees: &mut Trees,
    ) -> io::Result<()> {
        if depth > 128 {
            return Err(invalid("NX directory nesting too deep"));
        }
        let mut names = HashSet::new();
        for i in 0.. {
            let mut name = std::ptr::null();
            let (mut size, mut dir) = (0, 0);
            let child = unsafe { (self.child)(parent, i, &mut name, &mut size, &mut dir) };
            if child.is_null() {
                break;
            }
            let name = unsafe { CStr::from_ptr(name) }.to_str().map_err(invalid)?;
            if matches!(name, "" | "." | "..") || name.contains(['/', '\\']) || !names.insert(name)
            {
                return Err(invalid("invalid or duplicate NX path component"));
            }
            let path = format!("{prefix}{name}");
            if dir != 0 {
                if depth == 0 && !matches!(name, "exefs" | "romfs") || prefix == "exefs/" {
                    return Err(invalid("unexpected import directory"));
                }
                trees.has_romfs |= path == "romfs";
                self.collect(child, &format!("{path}/"), depth + 1, trees)?;
                continue;
            }
            let (tree, rel) = path
                .split_once('/')
                .ok_or_else(|| invalid("file outside NX filesystem"))?;
            let files = if tree == "exefs" {
                &mut trees.exefs
            } else {
                &mut trees.romfs
            };
            trees.bytes = trees
                .bytes
                .checked_add(size)
                .filter(|&v| v < 1 << 40)
                .ok_or_else(|| invalid("NX content too large"))?;
            files.push((
                rel.to_owned(),
                Part::Source(
                    size,
                    Stream {
                        job: self.job,
                        node: child,
                        read: self.read,
                    },
                ),
            ));
        }
        Ok(())
    }

    // Stream the payloads now. The returned input is only for NXFormat's
    // catalog and media encoder. Output::finish attaches the actual roots.
    fn stream_snapshots(
        &self,
        out: &mut blocks::Output,
        set_total: impl FnOnce(i64),
    ) -> io::Result<ArchiveInput> {
        let mut packages = Vec::new();
        let mut work = 0u64;
        for i in 0..self.count {
            let mut pkg = Package::default();
            let root = unsafe { (self.package)(self.job, i, &mut pkg) };
            if root.is_null() {
                return Err(invalid("missing package root"));
            }
            let mut trees = Trees::default();
            self.collect(root, "", 0, &mut trees)?;
            work = work
                .checked_add(trees.bytes)
                .ok_or_else(|| invalid("NX progress overflow"))?;
            packages.push((pkg, trees));
        }
        // The callback reads this counter while reading the source nodes.
        set_total(i64::try_from(work).map_err(invalid)?);
        let mut snapshots = Vec::new();
        let mut bases = HashSet::new();
        let app_id = packages
            .iter()
            .find(|(p, _)| p.kind <= 1)
            .map(|(p, _)| p.tid & !0x80f)
            .ok_or_else(|| invalid("no game program"))?;
        for (pkg, trees) in packages {
            let kind = match pkg.kind {
                0 => SnapshotType::Base,
                1 => SnapshotType::Update,
                2 => SnapshotType::Dlc,
                _ => return Err(invalid("unsupported NX package type")),
            };
            let program_id = if kind == SnapshotType::Dlc {
                None
            } else {
                let id = pkg.tid & !0x800;
                if kind == SnapshotType::Base {
                    bases.insert(id);
                }
                let application = id & !0xf;
                if application != app_id {
                    return Err(invalid("mixed NX applications"));
                }
                Some(id)
            };
            let mut metadata = Display::default();
            let mut control = Vec::new();
            let mut npdm = None;
            let mut display_version = None;
            let mut data = if pkg.len == 0 {
                &[][..]
            } else {
                unsafe { std::slice::from_raw_parts(pkg.meta, pkg.len) }
            };
            while !data.is_empty() {
                if data.len() < 8 {
                    return Err(invalid("truncated importer metadata"));
                }
                let n = u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize;
                let bytes = data
                    .get(8..8 + n)
                    .ok_or_else(|| invalid("invalid importer metadata length"))?;
                let text = || String::from_utf8(bytes.to_vec()).map_err(invalid);
                match data[0] {
                    1 => npdm = Some(bytes.to_vec()),
                    2 => {
                        control.push(("control.nacp".into(), Part::Bytes(bytes.into())));
                        metadata.nacp = Some(bytes.to_vec());
                    }
                    3 => {
                        control
                            .push(("icon_AmericanEnglish.dat".into(), Part::Bytes(bytes.into())));
                        metadata.icon = Some(bytes.to_vec());
                    }
                    4 => display_version = Some(text()?),
                    5 => metadata.title = Some(text()?),
                    6 => metadata.publisher = Some(text()?),
                    _ => {}
                }
                data = &data[8 + n..];
            }
            out.probe = trees
                .exefs
                .iter()
                .chain(&trees.romfs)
                .find_map(|(_, part)| match part {
                    Part::Source(len, stream) if *len > 0 => Some(*stream),
                    _ => None,
                });
            let (cid, build_id) = dnca::snapshot(out, app_id, &pkg, trees, control)?;
            snapshots.push(SnapshotInput {
                npdm,
                digests: std::mem::take(&mut out.digests),
                program_id,
                snapshot_type: kind,
                numeric_version: pkg.version,
                content_id: cid,
                build_id,
                display_version,
                metadata,
            });
        }
        for s in &mut snapshots {
            if s.snapshot_type == SnapshotType::Update && !bases.contains(&s.program_id.unwrap()) {
                s.snapshot_type = SnapshotType::StandaloneUpdate;
            }
        }
        Ok(ArchiveInput { app_id, snapshots })
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn pn_nx_write_native(
    source: *const Source,
    path: *const c_char,
    why: *mut c_char,
    len: usize,
    total: *mut i64,
) -> i32 {
    // Older importers provide a single-threaded callback only.
    unsafe { pn_nx_write_native_v2(source, path, why, len, total, None) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn pn_nx_write_native_v2(
    source: *const Source,
    path: *const c_char,
    why: *mut c_char,
    len: usize,
    total: *mut i64,
    worker: Option<Worker>,
) -> i32 {
    let result = ffi::guard(|| {
        let path = Path::new(unsafe { CStr::from_ptr(path) }.to_str().map_err(invalid)?);
        let mut out = blocks::Output::new(path)?;
        out.worker = worker;
        // Set the importer's byte counter before any payload reads.
        let input =
            unsafe { &*source }.stream_snapshots(&mut out, |n| unsafe { total.write(n) })?;
        out.finish(input, path)
    });
    if let Err(e) = result {
        unsafe { ffi::error(why, len, e) };
        return -1;
    }
    0
}

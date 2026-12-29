//! Synthetic importer callbacks. Exercise the real Rust entry point and
//! read the native snapshots back through the package interface.
use super::*;
use crate::nx::format::Archive;
use archives::nup::NupReader;
use archives::nup::NupSubtree;
fn inspect(path: &std::path::Path) -> Archive {
    Archive::read(&fs::File::open(path).unwrap()).unwrap()
}
fn nso(seed: u8) -> Vec<u8> {
    let mut data = vec![seed; 128 * 1024];
    data[..4].copy_from_slice(b"NSO0");
    data
}
fn payload(path: &std::path::Path, selector: &str, subtree: NupSubtree, file: &str) -> Vec<u8> {
    let mut nup = NupReader::open(crate::nx::Package::open(path).unwrap()).unwrap();
    let pkg = nup.select_package(selector).unwrap().clone();
    let mut out = vec![];
    nup.copy_file(&pkg, subtree, file, &mut out).unwrap();
    out
}
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::CString,
    fs,
    path::PathBuf,
    ptr,
};

const APP: u64 = 0x0100_face_00b0_b000;

struct Node(&'static CStr, Vec<u8>, Vec<Node>);

fn tree(id: u64, seed: u8) -> Node {
    let mut children = vec![Node(
        c"romfs",
        vec![],
        vec![
            Node(
                c"nested",
                vec![],
                vec![Node(c"file", vec![seed; 196_613], vec![])],
            ),
            Node(c"empty", vec![], vec![]),
        ],
    )];
    if id < APP + 0x1000 {
        children.push(Node(
            c"exefs",
            vec![],
            vec![
                Node(c"main", nso(seed), vec![]),
                Node(c"main.npdm", b"META".to_vec(), vec![]),
            ],
        ));
    }
    Node(c"", vec![], children)
}

#[derive(Default)]
struct Job {
    packages: Vec<(u64, u32, Node)>,
    read: Cell<i64>,
    offsets: RefCell<HashMap<Handle, u64>>,
    cancel_on_poll: bool,
    metadata: Vec<Vec<u8>>,
    cancel: Option<i64>,
}

unsafe extern "C" fn package(job: Handle, i: u32, out: *mut Package) -> Handle {
    let job = unsafe { &*job.cast::<Job>() };
    let (tid, kind, node) = &job.packages[i as usize];
    let meta = job.metadata.get(i as usize).map_or(&[][..], Vec::as_slice);
    unsafe {
        *out = Package {
            tid: *tid,
            kind: *kind,
            version: *kind * 65536,
            meta: meta.as_ptr(),
            len: meta.len(),
        }
    };
    ptr::from_ref(node).cast()
}

unsafe extern "C" fn child(
    parent: Handle,
    i: u32,
    name: *mut *const c_char,
    size: *mut u64,
    dir: *mut i32,
) -> Handle {
    let parent = unsafe { &*parent.cast::<Node>() };
    let Some(node) = parent.2.get(i as usize) else {
        return ptr::null();
    };
    unsafe {
        *name = node.0.as_ptr();
        *size = node.1.len() as u64;
        *dir = i32::from(!node.2.is_empty());
    }
    ptr::from_ref(node).cast()
}

unsafe extern "C" fn read(job: Handle, node: Handle, off: u64, buf: *mut u8, n: usize) -> i32 {
    let job = unsafe { &*job.cast::<Job>() };
    if job.cancel.is_some_and(|at| job.read.get() >= at) {
        return -1;
    }
    if n == 0 {
        return if job.cancel_on_poll { -1 } else { 0 };
    }
    if node.is_null() {
        job.read.set(job.read.get() + n as i64);
        return 0;
    }
    // Reject gaps, backward seeks and even a second header probe.
    let mut offsets = job.offsets.borrow_mut();
    let next = offsets.entry(node).or_default();
    if *next != off {
        return -1;
    }
    *next += n as u64;
    let node = unsafe { &*node.cast::<Node>() };
    let Some(bytes) = node.1.get(off as usize..off as usize + n) else {
        return -1;
    };
    unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), buf, n) };
    job.read.set(job.read.get() + n as i64);
    0
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn import(job: &Job, tag: &str) -> (Scratch, PathBuf, String) {
    import_with(job, tag, None)
}

unsafe extern "C" fn reader(node: Handle, off: u64, dst: *mut u8, len: usize) -> i32 {
    if dst.is_null() {
        return 0;
    }
    let node = unsafe { &*node.cast::<Node>() };
    let Some(bytes) = node.1.get(off as usize..off as usize + len) else {
        return -1;
    };
    unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), dst, len) };
    0
}

fn import_with(job: &Job, tag: &str, worker: Option<Worker>) -> (Scratch, PathBuf, String) {
    let root = std::env::temp_dir().join(format!("pn-nx-import-{tag}-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let path = root.join("game.nx");
    fs::write(&path, b"previous archive").unwrap();
    let dest = CString::new(path.to_str().unwrap()).unwrap();
    let source = Source {
        job: ptr::from_ref(job).cast(),
        count: job.packages.len() as u32,
        package,
        child,
        read,
    };
    let mut why = [0; 512];
    let mut total = -1;
    let status = unsafe {
        if worker.is_some() {
            pn_nx_write_native_v2(
                &source,
                dest.as_ptr(),
                why.as_mut_ptr(),
                why.len(),
                &mut total,
                worker,
            )
        } else {
            pn_nx_write_native(
                &source,
                dest.as_ptr(),
                why.as_mut_ptr(),
                why.len(),
                &mut total,
            )
        }
    };
    let error = unsafe { CStr::from_ptr(why.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    if status == 0 {
        fn payload(node: &Node) -> i64 {
            node.1.len() as i64 + node.2.iter().map(payload).sum::<i64>()
        }
        let expected: i64 = job.packages.iter().map(|(_, _, tree)| payload(tree)).sum();
        assert_eq!(total, expected);
        assert_eq!(job.read.get(), expected);
    } else {
        assert!(!error.is_empty());
        assert_eq!(fs::read(&path).unwrap(), b"previous archive");
    }
    assert_eq!(
        fs::read_dir(&root).unwrap().count(),
        1,
        "leaked NX scratch data"
    );
    (Scratch(root), path, error)
}

#[test]
fn imports_only_native_ncas_and_extracts_the_selected_programs() {
    for keep in [true, false] {
        let mut job = Job::default();
        if keep {
            job.packages.push((APP, 0, tree(APP, 1)));
            job.packages.push((APP + 1, 0, tree(APP + 1, 2)));
        }
        job.packages.push((APP + 0x800, 1, tree(APP + 0x800, 3)));
        job.packages.push((APP + 0x1001, 2, tree(APP + 0x1001, 4)));
        let (_scratch, path, error) = import(&job, if keep { "full" } else { "solo" });
        assert!(error.is_empty(), "{error}");
        let app = inspect(&path);
        assert_eq!(app.snapshots.len(), job.packages.len());
        for s in app.snapshots {
            let cid = s.content_id().unwrap();
            let entries = &s.files;
            assert_eq!(entries.len(), 2);
            assert!(entries.iter().all(|f| {
                !f.path.contains('/')
                    && f.path.ends_with(".nca")
                    && f.path.starts_with(
                        &f.digest[..16]
                            .iter()
                            .map(|b| format!("{b:02x}"))
                            .collect::<String>(),
                    )
            }));
            assert!(
                entries
                    .iter()
                    .any(|f| f.path.ends_with(".cnmt.nca") && f.digest[..16] == cid)
            );
            let seed = match s.snapshot_type {
                SnapshotType::Base if s.program_id == Some(APP) => 1,
                SnapshotType::Base => 2,
                SnapshotType::Update if keep => 3,
                SnapshotType::StandaloneUpdate if !keep => 3,
                SnapshotType::Dlc => 4,
                _ => panic!("unexpected snapshot type"),
            };
            let sel = match seed {
                1 => "base",
                2 => "program/1/base",
                3 => "update/65536",
                _ => "aoc/1",
            };
            assert!(payload(&path, sel, NupSubtree::Romfs, "nested/file") == vec![seed; 196_613]);
            assert!(payload(&path, sel, NupSubtree::Romfs, "empty").is_empty());
            if seed != 4 {
                assert_eq!(s.build_id, Some([seed; 32]));
                assert!(payload(&path, sel, NupSubtree::Exefs, "main") == nso(seed));
            }
        }
        let nup = NupReader::open(crate::nx::Package::open(&path).unwrap()).unwrap();
        assert_eq!(
            nup.select_package("update/65536").unwrap().flags,
            u8::from(!keep)
        );
        assert_eq!(nup.select_package("aoc/1").unwrap().title_id, APP + 0x1001);
    }
}

#[test]
fn read_errors_stop_import() {
    for at in [0, 110_000, 280_000] {
        let job = Job {
            packages: vec![(APP, 0, tree(APP, 1))],
            cancel: Some(at),
            ..Default::default()
        };
        let (_scratch, _path, error) = import(&job, &format!("fail-{at}"));
        assert!(error.contains("source read failed"), "{error}");
    }
}

#[test]
fn cancellation_during_hash_finalization_keeps_the_previous_archive() {
    let job = Job {
        packages: vec![(APP, 0, tree(APP, 1))],
        cancel_on_poll: true,
        ..Default::default()
    };
    let (_scratch, _path, error) = import(&job, "cancel");
    assert!(error.contains("source read failed"), "{error}");
}

fn noise(n: usize) -> Vec<u8> {
    let mut state = 7u32;
    (0..n)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        })
        .collect()
}

#[test]
fn single_pass_across_unaligned_headers_and_repeated_raw_blocks() {
    let mut root = tree(APP, 7);
    // Move the main NSO so that its build ID straddles a section boundary.
    let files = &mut root.2[1].2;
    let before = archives::pfs0::pfs0_header(&[("first", 0), ("main", 0), ("main.npdm", 0)]).len();
    files.insert(
        0,
        Node(c"first", vec![8; blocks::BLOCK - before - 80], vec![]),
    );
    let block = noise(blocks::BLOCK);
    let data = block.repeat(6);
    root.2[0].2.push(Node(c"raw", data.clone(), vec![]));
    let job = Job {
        packages: vec![(APP, 0, root)],
        ..Default::default()
    };
    let (_scratch, path, error) = import(&job, "raw");
    assert!(error.is_empty(), "{error}");
    let app = inspect(&path);
    let s = &app.snapshots[0];
    assert_eq!(s.build_id, Some([7; 32]));
    let files = &s.files;
    let program = files
        .iter()
        .find(|f| !f.path.ends_with(".cnmt.nca"))
        .unwrap();
    let refs: Vec<_> = (0..program.size.div_ceil(blocks::BLOCK as u64) as usize)
        .map(|i| app.blocks.get(program, i).unwrap())
        .collect();
    assert!(
        refs.windows(2)
            .any(|p| p[0].codec == 0 && p[0].index == p[1].index)
    );
    assert!(refs.iter().any(|b| b.codec == 1));
    assert!(payload(&path, "base", NupSubtree::Romfs, "raw") == data);
}

#[test]
fn catalog_reordering_preserves_control_history_and_shared_members() {
    fn metadata(title: &[u8]) -> Vec<u8> {
        let mut tlvs = Vec::new();
        let npdm = b"META".to_vec();
        let mut nacp = vec![0; 0x4000];
        nacp[..title.len()].copy_from_slice(title);
        for (kind, payload) in [(1u32, npdm.as_slice()), (2, &nacp), (5, title)] {
            tlvs.extend_from_slice(&kind.to_le_bytes());
            tlvs.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            tlvs.extend_from_slice(payload);
        }
        tlvs
    }
    let job = Job {
        packages: vec![
            (APP + 0x800, 1, tree(APP + 0x800, 5)),
            (APP, 0, tree(APP, 5)),
        ],
        metadata: vec![metadata(b"Updated"), metadata(b"Original")],
        ..Default::default()
    };
    let (_scratch, path, error) = import(&job, "history");
    assert!(error.is_empty(), "{error}");
    let app = inspect(&path);
    let mut programs = Vec::new();
    for s in app.snapshots {
        let title = if s.snapshot_type == SnapshotType::Base {
            "Original"
        } else {
            "Updated"
        };
        let display = s.display;
        assert_eq!(display.title.as_deref(), Some(title));
        assert!(display.nacp.unwrap().starts_with(title.as_bytes()));
        let files = &s.files;
        assert_eq!(files.len(), 3);
        let program = files.iter().max_by_key(|e| e.size).unwrap();
        programs.push(
            (0..program.size.div_ceil(blocks::BLOCK as u64) as usize)
                .map(|i| app.blocks.get(program, i).unwrap().index)
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(programs[0], programs[1]);
}

#[test]
fn replay_budget_changes_disk_reads_but_never_nca_hashes() {
    // More than two pages of incompressible data, plus repeated, highly
    // compressible blocks. Use fresh source cursors for each run.
    let root = std::env::temp_dir().join(format!("pn-nx-budget-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let scratch = Scratch(root);
    let run = |mib: usize| {
        let mut node = tree(APP, 4);
        node.2[0]
            .2
            .push(Node(c"bulk", noise(2 * 1024 * 1024 + 193), vec![]));
        let job = Job {
            packages: vec![(APP, 0, node)],
            ..Default::default()
        };
        let source = Source {
            job: ptr::from_ref(&job).cast(),
            count: 1,
            package,
            child,
            read,
        };
        let dest = scratch.0.join(format!("{mib}.nx"));
        let mut out = blocks::Output::new(&dest).unwrap();
        out.set_replay_limit(mib << 20);
        let mut total = 0;
        let input = source.stream_snapshots(&mut out, |n| total = n).unwrap();
        assert_eq!(job.read.get(), total);
        let reads = out.disk_reads;
        out.finish(input, &dest).unwrap();
        inspect(&dest);
        (reads, fs::read(&dest).unwrap())
    };
    let (all, baseline) = run(0);
    let (partial, spill) = run(2);
    let (none, cached) = run(4);
    assert!(all > partial && partial > 0);
    assert_eq!(none, 0);
    assert!(baseline == spill && baseline == cached);
}

#[test]
fn finalizing_a_reused_block_needs_no_second_disk_read() {
    let path = std::env::temp_dir().join("unused.nx");
    let mut out = blocks::Output::new(&path).unwrap();
    out.set_replay_limit(4 << 20);
    let mut buf = vec![0; blocks::BLOCK];
    for data in [noise(blocks::BLOCK), vec![3; blocks::BLOCK]] {
        let id = out.stage_block(&data).unwrap();
        let before = out.disk_reads;
        assert_eq!(out.stage_block(&data).unwrap(), id);
        out.with_block(id, &mut buf, false, |bytes| assert_eq!(bytes, data))
            .unwrap();
        assert_eq!(out.disk_reads, before);
        out.finish_content();
        // The next NCA compares bytes before sharing a previous block.
        assert_eq!(out.stage_block(&data).unwrap(), id);
        assert_eq!(out.disk_reads, before + 1);
        out.with_block(id, &mut buf, false, |bytes| assert_eq!(bytes, data))
            .unwrap();
        assert_eq!(out.disk_reads, before + 1);
        out.finish_content();
    }
}

#[test]
fn torn_header_uses_the_other_generation_and_damaged_index_fails() {
    use std::io::{Read, Seek, SeekFrom, Write};
    let job = Job {
        packages: vec![(APP, 0, tree(APP, 2))],
        ..Default::default()
    };
    let (_scratch, path, error) = import(&job, "torn");
    assert!(error.is_empty(), "{error}");
    let mut file = fs::File::options()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    let mut header = [0; 256];
    file.read_exact(&mut header).unwrap();
    file.rewind().unwrap();
    file.write_all(b"bad!").unwrap();
    Archive::read(&file).unwrap();
    let at = crate::nx::format::u64_at(&header, 88);
    file.seek(SeekFrom::Start(at)).unwrap();
    file.write_all(&[0xff]).unwrap();
    assert!(Archive::read(&file).is_err());
    file.seek(SeekFrom::Start(4096)).unwrap();
    file.write_all(b"bad!").unwrap();
    assert!(Archive::read(&file).is_err());
}

#[test]
fn parallel_romfs_matches_serial_ncas_and_logical_digests() {
    let data = noise((2 << 20) + 765);
    let job = || {
        let mut root = tree(APP, 9);
        root.2[0].2.extend([
            Node(c"a", data.clone(), vec![]),
            Node(c"b", noise(1_155_555), vec![]),
            Node(c"c", data.clone(), vec![]),
            Node(c"d", vec![42; 1_500_099], vec![]),
            Node(c"tail", vec![1; 13], vec![]),
        ]);
        Job {
            packages: vec![(APP, 0, root)],
            ..Default::default()
        }
    };
    let (_s, serial, e) = import(&job(), "serial");
    assert!(e.is_empty(), "{e}");
    let (_p, parallel, e) = import_with(&job(), "parallel", Some(reader));
    assert!(e.is_empty(), "{e}");
    let a = inspect(&serial);
    let b = inspect(&parallel);
    assert!(a.snapshots[0].hashes.is_empty());
    assert_eq!(b.snapshots[0].hashes.len(), 6);
    assert_eq!(a.snapshots[0].content_id(), b.snapshots[0].content_id());
    let view = |path| crate::nx::ffi::open_file(fs::File::open(path).unwrap()).unwrap();
    let a = view(&serial);
    let b = view(&parallel);
    assert!(a.prefix == b.prefix);
    for (_, f) in &b.files {
        let mut content = vec![0; f.size as usize];
        f.source.read_at(f.offset, &mut content).unwrap();
        assert_eq!(f.digest, crate::nx::sha256::Sha256::digest(&content));
    }
    assert!(payload(&parallel, "base", NupSubtree::Romfs, "c") == data);
    let mut j = job();
    j.cancel = Some(1_100_000);
    let (_scratch, _, error) = import_with(&j, "parallel-cancel", Some(reader));
    assert!(error.contains("stopped"), "{error}");
}

#[test]
fn file_hash_table_rejects_wrong_owner_and_overlapping_extents() {
    use crate::nx::format::u64_at;
    let mut root = tree(APP, 3);
    root.2[0].2.push(Node(c"second", vec![4; 1 << 20], vec![]));
    let job = Job {
        packages: vec![(APP, 0, root)],
        ..Default::default()
    };
    let (_s, path, e) = import_with(&job, "hash-owner", Some(reader));
    assert!(e.is_empty(), "{e}");
    let good = fs::read(&path).unwrap();
    let catalog = u64_at(&good, 24) as usize;
    let end = catalog + u64_at(&good, 32) as usize;
    let at = catalog
        + good[catalog..end]
            .windows(4)
            .position(|v| v == b"PNFH")
            .unwrap();
    for bad in [at + 16, at + 24, at + 40 + 48] {
        let mut bytes = good.clone();
        if bad == at + 40 + 48 {
            bytes[bad..bad + 8].fill(0);
        } else {
            bytes[bad] ^= 1;
        }
        // Rebuild the outer checks to reach the extension parser.
        let hash = crate::nx::sha256::Sha256::digest(&bytes[catalog..end]);
        for pos in [0, 4096] {
            let h = &mut bytes[pos..pos + 256];
            h[120..152].copy_from_slice(&hash);
            let crc = crate::nx::checksum::crc32c(&h[..252]);
            h[252..].copy_from_slice(&crc.to_le_bytes());
        }
        fs::write(&path, bytes).unwrap();
        let err = Archive::read(&fs::File::open(&path).unwrap())
            .err()
            .unwrap();
        assert!(err.to_string().contains("hash"), "{err}");
    }
}

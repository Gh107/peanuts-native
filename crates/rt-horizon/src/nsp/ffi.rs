// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! 64-bit layouts from engine/peanuts/import/nx_internal.h. The importer owns the
//! section internals. Only the fields used by the runtime reader are named.
use std::ffi::{c_char, c_void};
use std::mem::offset_of;

#[repr(C)]
pub(super) struct Entry {
    pub name: [c_char; 256],
    extent: [u64; 2],
}
#[repr(C)]
pub(super) struct Container {
    pub fd: i32,
    pub path: [c_char; 1024],
    kind: i32,
    pub entries: *const Entry,
    pub count: i32,
    tickets: *mut c_void,
    ticket_count: i32,
    pub personal: i32,
}
#[repr(C)]
pub(super) struct Title {
    pub id: u64,
    pub app: u64,
    pub kind: i32,
    pub version: u32,
    pub program: [c_char; 33],
    control: [c_char; 33],
    pub data: [c_char; 33],
    hashes: [u8; 96],
    sizes: [u64; 3],
    programs: u32,
    pub container: *const Container,
    meta: *const Entry,
    labels: [u8; 512],
}
// Read-only prefixes of NxBktr and NxComp, valid once nx_sec_share succeeds.
#[repr(C)]
pub(super) struct Patch {
    relocations: *const c_void,
    count: u32,
    subsections: *const c_void,
    parts: u32,
    pub total: u64,
}
#[repr(C)]
pub(super) struct Compression {
    entries: *const c_void,
    count: u32,
    pub total: u64,
}
const _: () = assert!(offset_of!(Patch, total) == 32 && offset_of!(Compression, total) == 16);
#[repr(C)]
pub(super) struct Section {
    header: [i32; 3],
    pub crypt: i32,
    offset: u64,
    pub size: u64,
    counter: [u8; 16],
    pub data_off: u64,
    pub patch: *const Patch,
    base: *mut Nca,
    base_section: i32,
    pub compressed: i32,
    pub compression: *const Compression,
    pub sparse: *mut c_void,
    check: *mut c_void,
}
#[repr(C)]
pub(super) struct Nca {
    fd: i32,
    extent: [u64; 2],
    id: [u8; 0x41],
    header: [u8; 0xc00],
    title_id: u64,
    content_type: i32,
    key_generation: i32,
    pub rights: i32,
    cipher: [u8; 352],
    key: [u8; 16],
    pub key_ok: i32,
    pub reason: [c_char; 160],
    pub sections: [Section; 4],
    store: *mut c_void,
}
// Only borrowed by pointer, so the writer's trailing fields are omitted.
#[repr(C)]
pub(super) struct Node {
    pub name: *const c_char,
    pub dir: i32,
    pub children: *const *const Node,
    pub count: i32,
    capacity: i32,
    pub size: u64,
    nca: *mut Nca,
    section: i32,
    pub offset: u64,
}
const _: () = {
    assert!(
        size_of::<Container>() == 1064
            && size_of::<Title>() == 784
            && offset_of!(Title, container) == 256
    );
    assert!(
        size_of::<Nca>() == 4144
            && offset_of!(Nca, sections) == 3720
            && offset_of!(Nca, key_ok) == 3556
    );
    assert!(size_of::<Section>() == 104 && offset_of!(Node, offset) == 56);
};

unsafe extern "C" {
    // First field of NxKeys. All access is serialized by the mount lock.
    #[link_name = "nx_keys"]
    pub static mut KEYS_LOADED: i32;
    pub fn nximport_keys(path: *const c_char) -> i32;
    pub fn nximport_last_error() -> *const c_char;
    pub fn nx_container_open_rt(c: *mut Container, path: *const c_char, fd: i32) -> i32;
    pub fn nx_container_close(c: *mut Container);
    pub fn nx_container_titles(c: *mut Container, out: *mut *mut Title, count: *mut i32) -> i32;
    pub fn nx_container_find(c: *const Container, name: *const c_char) -> *const Entry;
    pub fn nx_nca_open(n: *mut Nca, c: *const Container, e: *const Entry) -> i32;
    pub fn nx_nca_close(n: *mut Nca);
    pub fn nx_nca_find_section(n: *const Nca, kind: i32) -> i32;
    pub fn nx_nca_set_update_base(
        n: *mut Nca,
        sec: i32,
        base: *mut Nca,
        bsec: i32,
        version: u32,
    ) -> i32;
    pub fn nx_sec_share(n: *mut Nca, sec: i32) -> i32;
    pub fn nx_sec_read_tc(
        n: *mut Nca,
        sec: i32,
        off: u64,
        buf: *mut c_void,
        len: usize,
        cache: *mut c_void,
    ) -> i32;
    pub fn nx_pfs0_tree(n: *mut Nca, sec: i32) -> *mut Node;
    pub fn nx_node_find(root: *mut Node, path: *const c_char) -> *mut Node;
    pub fn nx_node_read(f: *const Node, off: u64, buf: *mut c_void, n: usize) -> i32;
    pub fn nx_node_free(root: *mut Node);
    pub fn free(p: *mut c_void);
    pub fn fcntl(fd: i32, cmd: i32, ...) -> i32;
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What a capture holds, put in place for the replay: memory regions, objects, images.

use super::*;

/// The kinds of `CAP_OBJ`, as [`PN_VKB_CAP_TEXTURE`] and the others.
pub(super) const TEXTURE_IN_RECORD: c_int = PN_VKB_CAP_TEXTURE_IN_RECORD;

pub(super) fn is_address(v: u64) -> bool {
    v >> 56 == 0xca
}

#[derive(Clone, Copy)]
pub(super) struct Region {
    pub(super) old_lo: u64,
    pub(super) size: u64,
    /// 0: pool storage; 1: memory a record points to outside the pools.
    pub(super) kind: u32,
    pub(super) mem: *mut u8,
    pub(super) orig: *const u8,
}

pub(super) const NO_REGION: Region = Region {
    old_lo: 0,
    size: 0,
    kind: 0,
    mem: null_mut(),
    orig: null(),
};

/// What the capture holds, at its places in this process. The tables have their size before any is filled: records and rows name
/// their entries by address.
pub(super) struct State {
    pub(super) regions: Vec<Region>,
    pub(super) pools: Vec<PnNvnMemoryPool>,
    pub(super) textures: Vec<PnNvnTexture>,
    pub(super) programs: Vec<PnNvnProgram>,
    pub(super) program_rows: Vec<Option<ProgramRow>>,
    pub(super) desc_pools: Vec<PnNvnDescriptorPool>,
    pub(super) syncs: Vec<PnNvnSync>,
    /// The segments of the submission being replayed.
    pub(super) segments: Vec<Vec<u64>>,
    /// Captured pointers that name nothing.
    pub(super) bad: u64,
    pub(super) moved: u64,
    pub(super) seen_pools: HashSet<u64>,
    /// Images filled from the capture.
    pub(super) filled: u64,
    pub(super) made_otherwise: u32,
}

pub(super) unsafe extern "C" fn dec_addr(
    s: *mut c_void,
    field: *mut u64,
    len: u64,
    _: c_int,
) -> c_int {
    // SAFETY: the state and a field of a record or a row, perhaps not aligned.
    unsafe { (*s.cast::<State>()).address(field, len).into() }
}

pub(super) unsafe extern "C" fn dec_obj(
    s: *mut c_void,
    kind: c_int,
    field: *mut u64,
    payload: *mut u8,
    size: u32,
) -> c_int {
    // SAFETY: as `dec_addr`, with the record the field is in, or null.
    unsafe {
        (*s.cast::<State>())
            .object(kind, field, payload, size)
            .into()
    }
}

pub(super) static DECODE: RecordOps = RecordOps {
    addr: dec_addr,
    obj: dec_obj,
};

impl State {
    /// # Safety
    ///
    /// `field` is an address the capture encoded, in memory of its own.
    pub(super) unsafe fn address(&mut self, field: *mut u64, len: u64) -> bool {
        // SAFETY: the caller's.
        let v = unsafe { field.read_unaligned() };
        if !is_address(v) {
            return true;
        }
        let (r, offset) = ((v >> 36) as usize & 0xf_ffff, v & ((1 << 36) - 1));
        let region = self.regions.get(r).filter(|r| !r.mem.is_null());
        let inside = region
            .filter(|r| offset <= r.size && (len == 0 || offset + len <= r.size || r.kind == 0));
        let to = inside.map_or(0, |r| r.mem.expose_provenance() as u64 + offset);
        // SAFETY: as above.
        unsafe { field.write_unaligned(to) };
        if inside.is_none() {
            if self.bad < 4 {
                println!(
                    "[RED] nxreplay: region {r} offset {offset:#x} length {len:#x}: {}",
                    if region.is_none() {
                        "no such region in the capture"
                    } else {
                        "past the region's end"
                    }
                );
            }
            self.bad += 1;
        }
        inside.is_some()
    }

    /// # Safety
    ///
    /// `field` is a pointer the capture encoded; `payload` is null or the record's, of `size` bytes with its header.
    pub(super) unsafe fn object(
        &mut self,
        kind: c_int,
        field: *mut u64,
        payload: *mut u8,
        size: u32,
    ) -> bool {
        // SAFETY: the caller's.
        let v = unsafe { field.read_unaligned() };
        if v == 0 {
            return true;
        }
        let top = (v >> 56) as c_int;
        let k = if top > 0xc0 && top < 0xc8 {
            top - 0xc0
        } else {
            0
        };
        let i = (v & ((1 << 56) - 1)) as usize;
        fn entry<T>(of: &mut [T], i: usize) -> *mut c_void {
            of.get_mut(i)
                .map_or(null_mut(), |e| std::ptr::from_mut(e).cast())
        }
        let mut to = null_mut::<c_void>();
        if k != kind && !(kind == PN_VKB_CAP_TEXTURE && k == TEXTURE_IN_RECORD) {
            self.bad += 1;
        } else {
            match k {
                PN_VKB_CAP_TEXTURE => to = entry(&mut self.textures, i),
                TEXTURE_IN_RECORD => {
                    if !payload.is_null() && i + size_of::<PnNvnTexture>() <= size as usize {
                        // SAFETY: inside the record.
                        let t = unsafe { payload.add(i) }.cast::<PnNvnTexture>();
                        self.texture(t);
                        to = t.cast();
                    }
                }
                PN_VKB_CAP_PROGRAM => to = entry(&mut self.programs, i),
                PN_VKB_CAP_DESC_POOL => to = entry(&mut self.desc_pools, i),
                PN_VKB_CAP_SYNC => to = entry(&mut self.syncs, i),
                PN_VKB_CAP_MEMORY_POOL => to = entry(&mut self.pools, i),
                PN_VKB_CAP_SEGMENT => {
                    let segment = self.segments.get_mut(i).filter(|s| !s.is_empty());
                    to = segment.map_or(null_mut(), |s| s.as_mut_ptr().cast());
                }
                _ => {}
            }
            if to.is_null() {
                if self.bad < 4 {
                    println!("[RED] nxreplay: object kind {k} index {i} not in the capture");
                }
                self.bad += 1;
            }
        }
        // SAFETY: the caller's field.
        unsafe { field.write_unaligned(to.expose_provenance() as u64) };
        !to.is_null()
    }

    /// Decodes a texture's storage and pool where it lies.
    pub(super) fn texture(&mut self, t: *mut PnNvnTexture) {
        let me = std::ptr::from_mut(self).cast();
        // SAFETY: a texture of the capture, and this state for the walk.
        unsafe { pn_nvn_cap_texture(t, &DECODE, me) };
    }

    /// [`Self::texture`], whether its pointers were found; one that was not is not counted.
    pub(super) fn texture_found(&mut self, t: *mut PnNvnTexture) -> bool {
        let before = self.bad;
        self.texture(t);
        std::mem::replace(&mut self.bad, before) == before
    }

    /// A region goes at the live run's own address when that is free here (the guest block's range, 0x4000000000 and up, is free in
    /// the replayer's process): the game keeps GPU addresses inside pool memory (pointers to buffers its shaders follow:
    /// `peanuts-docs/reference/shaders.md`, global memory at an address loaded from memory), which a region moved elsewhere would
    /// leave pointing at nothing; at a fresh address those reads go astray (the first replays of DKB's tunnel drew NaN blobs and
    /// black walls). Otherwise a fresh mapping at the same offset within 64 KiB as the live one.
    pub(super) fn map_region(&mut self, h: &RegionHead, bytes: &'static [u8]) {
        let i = h.index as usize;
        if i >= self.regions.len() {
            self.regions.resize(i + 1, NO_REGION);
        }
        let (old, size) = (h.old_lo as usize, h.size as usize);
        let lo = old & !(PAGE - 1);
        let hi = (old + size).next_multiple_of(PAGE);
        let at = |a: usize| std::ptr::with_exposed_provenance_mut::<u8>(a);
        let mut base = null_mut();
        if lo != 0 {
            match map_free(lo, hi - lo) {
                Placed::There => base = at(old),
                Placed::Elsewhere => {}
                Placed::Taken => {
                    // a page shared with a region placed earlier (a record's small read beside a pool): the pages not mapped yet, if
                    // every other one is a region's
                    let known = |a: usize| {
                        self.regions.iter().any(|r| {
                            let there = r.old_lo as usize;
                            !r.mem.is_null()
                                && r.mem.addr() == there
                                && a + PAGE > there
                                && a < there + r.size as usize
                        })
                    };
                    let mut pages = (lo..hi).step_by(PAGE);
                    if pages.all(|a| match map_free(a, PAGE) {
                        Placed::There => true,
                        Placed::Elsewhere => false,
                        Placed::Taken => known(a),
                    }) {
                        base = at(old);
                    }
                }
            }
        }
        if base.is_null() {
            // taken here (or the region overlaps one mapped already): moved
            let lead = old & 0xffff;
            let m = scene::map(size + lead + 0x30000);
            if m.is_null() {
                fail!("cannot map region {i} ({size} bytes)");
            }
            // SAFETY: inside the mapping above.
            base = unsafe { m.add(m.addr().next_multiple_of(0x10000) - m.addr() + lead) };
            if self.moved < 4 {
                println!(
                    "[RED] nxreplay: region {i} ({old:#x}, {size} bytes) is not at its live address: GPU addresses the game keeps in pool memory do not follow it"
                );
            }
            self.moved += 1;
        }
        base.expose_provenance();
        // SAFETY: mapped above, or by an earlier region.
        unsafe { base.copy_from_nonoverlapping(bytes.as_ptr(), size) };
        self.regions[i] = Region {
            old_lo: h.old_lo,
            size: h.size,
            kind: h.kind,
            mem: base,
            orig: bytes.as_ptr(),
        };
    }

    /// The replay's pool list, as `rt-nvn` `host/pools.rs` registers a pool.
    pub(super) fn add_pools(&mut self, c: &Chunk) {
        for row in c.rows::<[u64; 2]>(0) {
            // SAFETY: a row of the chunk; the pool lies in a region, whose memory stays.
            unsafe {
                let [mut mem, size] = row.read_unaligned();
                if !self.address(&mut mem, 0) || mem == 0 {
                    fail!("a pool lies in no captured region");
                }
                if !self.seen_pools.insert(mem) {
                    continue;
                }
                let at = std::ptr::with_exposed_provenance::<c_void>(mem as usize);
                gpb_pool_add(at, size);
                nvn_dirty_add_range(at, size as usize);
                // A pool is placed lazily, when the game first takes a GPU address in it (gpb_pool_need). Those calls happened in the
                // live run, before the frame, so the replay asks for every captured pool now: otherwise, where pools are placed
                // lazily, no buffer, index or uniform range of the frame is in placed memory. Shader-code pools, which the live run
                // may leave unplaced, are placed too: more memory than live, the same pictures.
                gpb_pool_need(at, size, c"a captured pool (nxreplay)".as_ptr());
            }
        }
    }

    /// A `TPIX` chunk: the image made as the replay makes it (`vka_tex_get`), then its levels and slices copied in from the captured
    /// bytes.
    pub(super) fn fill_texture(&mut self, c: &Chunk) {
        if c.size < size_of::<ContentsHead>() {
            fail!("short texture chunk");
        }
        let mut h: ContentsHead = c.head();
        let table = size_of::<ContentsHead>();
        if (c.size - table) / size_of::<PnVkbCapSub>() < h.subs as usize {
            fail!("texture chunk shorter than its table");
        }
        self.texture(&mut h.texture);
        let serial = h.texture.serial;
        let Some(commands) = Commands::begin() else {
            fail!("no command buffer");
        };
        // SAFETY: the texture above for the call; the image is the recording thread's until its commands are done.
        unsafe {
            let im = vka_tex_get(&h.texture, commands.cmd);
            if im.is_null() {
                commands.run();
                fail!(
                    "texture ser={serial} {}x{}: the replay made no image for it",
                    h.width,
                    h.height
                );
            }
            let (subs, _) = subresources(&*im);
            // Another format of the same texel size: live, the texture shared an image another texture of that memory made first
            // (vka_tex.c same_shape, learned view formats); here the captured textures are made in another order. The bytes are the
            // same texels (each subresource's size is checked below), so they fill its own image.
            if (*im).f.vk as u32 != h.format {
                if self.made_otherwise < 4 {
                    say!(
                        "nxreplay: texture ser={serial} captured as VkFormat {}, made as VkFormat {}: filled with the same bytes",
                        h.format,
                        (*im).f.vk
                    );
                }
                self.made_otherwise += 1;
            }
            if [
                (*im).w,
                (*im).h,
                (*im).levels,
                (*im).layers,
                subs.len() as u32,
            ] != [h.width, h.height, h.levels, h.layers, h.subs]
            {
                commands.run();
                fail!(
                    "texture ser={serial}: captured as {}x{} VkFormat {}, {} levels, {} layers; this build makes it {}x{} VkFormat {}, {} levels, {} layers (the replay's image creation changed)",
                    h.width,
                    h.height,
                    h.format,
                    h.levels,
                    h.layers,
                    (*im).w,
                    (*im).h,
                    (*im).f.vk,
                    (*im).levels,
                    (*im).layers
                );
            }
            let Some(staging) = HostBuffer::new(staging_bytes(&subs) + 16) else {
                commands.run();
                fail!("no staging buffer for texture ser={serial}");
            };
            let bytes = c.bytes();
            let mut from = table + subs.len() * size_of::<PnVkbCapSub>();
            let mut to = 0;
            for (i, sub) in subs.iter().enumerate() {
                let at = table + i * size_of::<PnVkbCapSub>();
                let captured = bytes[at..].as_ptr().cast::<PnVkbCapSub>().read_unaligned();
                let n = captured.bytes as usize;
                if captured.bytes != sub.bytes || from + n > bytes.len() {
                    commands.run();
                    fail!("texture ser={serial}: subresource {i} differs from the capture's");
                }
                staging
                    .bytes
                    .add(to)
                    .copy_from_nonoverlapping(bytes[from..].as_ptr(), n);
                from += n;
                to += (n + 15) & !15;
            }
            copy_image(commands.cmd, im, &subs, staging.buffer, true);
            if !commands.run() {
                fail!("texture ser={serial}: the upload did not finish");
            }
            // the captured pixels stay, CPU-written or not: no upload from the pools over them, and no eviction (made again it would
            // hold the pools' bytes)
            (*im).track = 0;
            (*im).gpu_owned = 1;
        }
        self.filled += 1;
    }

    pub(super) fn check_programs(&self, captured_chain: &str) {
        let chain = library_chains()[0].to_string_lossy().into_owned();
        let mut missing = 0;
        for (i, (p, row)) in self.programs.iter().zip(&self.program_rows).enumerate() {
            // SAFETY: a program of the capture.
            let now = unsafe { interfaces(p) };
            let then = row.map_or([0; 6], |r| r.iface);
            for (stage, (now, then)) in now.into_iter().zip(then).enumerate() {
                if now == then {
                    continue;
                }
                if now == 0 || then == 0 {
                    missing += 1;
                    println!(
                        "[RED] nxreplay: program #{i} stage {stage}: {} in this build's library than at capture",
                        if now != 0 {
                            "a shader now, none"
                        } else {
                            "no shader now, one"
                        }
                    );
                    continue;
                }
                fail!(
                    "program #{i} stage {stage}: the library's binding records differ from the ones the records were captured against (capture chain {captured_chain}, this build {chain}): not replaying"
                );
            }
        }
        if missing != 0 {
            fail!(
                "{missing} program stages resolve differently than at capture: the same shader library is needed (DM_VK_SHLIB)"
            );
        }
    }

    /// Back to the state at the first submit: runs of the blocks that changed, their pages unprotected first (the dirty tracker's).
    /// The bytes written.
    pub(super) fn restore(&self) -> u64 {
        let mut restored = 0;
        for r in self.regions.iter().filter(|r| !r.mem.is_null()) {
            let size = r.size as usize;
            // SAFETY: the region's memory and its captured bytes, both of that size.
            unsafe {
                let changed = |at: usize| {
                    let n = PAGE.min(size - at);
                    let same = |p: *const u8| std::slice::from_raw_parts(p.add(at), n);
                    (same(r.mem) != same(r.orig)).then_some(n)
                };
                let mut at = 0;
                while at < size {
                    let mut end = at;
                    while end < size
                        && let Some(n) = changed(end)
                    {
                        end += n;
                    }
                    if end > at {
                        dm_guest_write_prepare(r.mem.add(at).cast(), end - at);
                        r.mem
                            .add(at)
                            .copy_from_nonoverlapping(r.orig.add(at), end - at);
                        restored += (end - at) as u64;
                        at = end;
                    } else {
                        at += PAGE;
                    }
                }
            }
        }
        restored
    }
}

pub(super) enum Placed {
    There,
    Elsewhere,
    Taken,
}

/// Maps pages at an address, if nothing is there.
pub(super) fn map_free(at: usize, size: usize) -> Placed {
    let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | MAP_FIXED_NOREPLACE;
    let want = std::ptr::with_exposed_provenance_mut::<c_void>(at);
    // SAFETY: never over what is mapped; one that lands elsewhere goes again.
    unsafe {
        let m = libc::mmap(want, size, libc::PROT_READ | libc::PROT_WRITE, flags, -1, 0);
        if m == want {
            return Placed::There;
        }
        if m == libc::MAP_FAILED {
            return Placed::Taken;
        }
        libc::munmap(m, size);
    }
    Placed::Elsewhere
}

/// (as 0 the address is a hint, and what lands elsewhere is seen)
#[cfg(any(target_os = "linux", target_os = "android"))]
pub(super) const MAP_FIXED_NOREPLACE: c_int = 0x10_0000;
#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub(super) const MAP_FIXED_NOREPLACE: c_int = 0;

/// The capture's tables, regions first: objects name them.
pub(super) fn load(chunks: &[Chunk], path: &Path) -> (State, u32, PnVkbCapPresent) {
    let of = |tag: u32| chunks.iter().filter(move |c| c.tag == tag);
    // SAFETY: plain numbers and pointers.
    let zeroed = |n: usize| unsafe { vec![std::mem::zeroed::<PnNvnTexture>(); n] };
    let mut s = State {
        regions: vec![],
        pools: vec![],
        textures: vec![],
        programs: vec![],
        program_rows: vec![],
        desc_pools: vec![],
        syncs: vec![],
        segments: vec![],
        bad: 0,
        moved: 0,
        seen_pools: HashSet::new(),
        filled: 0,
        made_otherwise: 0,
    };
    for c in of(REGN) {
        if c.size < size_of::<RegionHead>() {
            fail!("short region chunk");
        }
        let h: RegionHead = c.head();
        let bytes = &c.bytes()[size_of::<RegionHead>()..];
        if h.size != bytes.len() as u64 {
            fail!("region {}: size mismatch", h.index);
        }
        s.map_region(&h, bytes);
    }
    let submits = of(SUBM).map(|c| c.submit).max().unwrap_or(0);
    let present = of(PRES).rfind(|c| c.size == size_of::<PnVkbCapPresent>());
    let Some(present) = present.map(Chunk::head::<PnVkbCapPresent>) else {
        fail!(
            "{}: no present (the capture did not finish)",
            path.display()
        );
    };
    // the object tables, sized before any is filled
    let room = |tag, row: usize| {
        let index = move |c: &Chunk| {
            let rows = (0..c.size / row).map(|i| c.word(i * row) as usize + 1);
            rows.max().unwrap_or(0)
        };
        of(tag).map(index).max().unwrap_or(0)
    };
    s.textures = zeroed(room(TOBJ, 8 + size_of::<PnNvnTexture>()));
    let programs = room(PROG, size_of::<ProgramRow>());
    s.program_rows = vec![None; programs];
    let syncs = of(SYNC).filter(|c| c.size >= 4).map(|c| c.word(0) as usize);
    // SAFETY: as above.
    unsafe {
        s.pools = vec![std::mem::zeroed(); room(POBJ, size_of::<PoolRow>())];
        s.programs = vec![std::mem::zeroed(); programs];
        s.desc_pools = vec![std::mem::zeroed(); room(DPOL, size_of::<DescPoolRow>())];
        s.syncs = vec![std::mem::zeroed(); syncs.max().unwrap_or(0)];
    }
    for p in of(POBJ).flat_map(|c| c.rows::<PoolRow>(0)) {
        // SAFETY: a row of the chunk; the pool's memory is in a region or null.
        unsafe {
            let p = p.read_unaligned();
            let (mut mem, before) = (p.mem, s.bad);
            s.address(&mut mem, 0);
            if s.bad != before {
                println!(
                    "pool object #{}: its memory is in no captured region (a finalized pool a stale texture names): replayed without memory",
                    p.index
                );
                (s.bad, mem) = (before, 0);
            }
            let pool = &mut s.pools[p.index as usize];
            *pool = PnNvnMemoryPool {
                magic: PnNvnMemoryPool::MAGIC,
                flags: p.flags,
                mem: std::ptr::with_exposed_provenance_mut(mem as usize),
                size: p.size,
                vp: null_mut(),
                vmode: p.vmode,
            };
            nvn_pool_note(std::ptr::from_ref(pool).cast());
        }
    }
    for c in of(TOBJ) {
        let step = 8 + size_of::<PnNvnTexture>();
        for (i, t) in c.rows::<PnNvnTexture>(8).enumerate() {
            // SAFETY: a row of the chunk.
            s.textures[c.word(i * step) as usize] = unsafe { t.read_unaligned() };
        }
    }
    for p in of(PROG).flat_map(|c| c.rows::<ProgramRow>(0)) {
        // SAFETY: a row of the chunk.
        let p = unsafe { p.read_unaligned() };
        let program = &mut s.programs[p.index as usize];
        program.magic = PnNvnProgram::MAGIC;
        program.nstage = p.stages;
        program.serial = p.serial;
        s.program_rows[p.index as usize] = Some(p);
    }
    for p in of(DPOL).flat_map(|c| c.rows::<DescPoolRow>(0)) {
        // SAFETY: a row of the chunk.
        let p = unsafe { p.read_unaligned() };
        let mut pool = p.pool;
        // SAFETY: a pointer the capture encoded.
        unsafe { s.object(PN_VKB_CAP_MEMORY_POOL, &mut pool, null_mut(), 0) };
        s.desc_pools[p.index as usize] = PnNvnDescriptorPool {
            pool: std::ptr::with_exposed_provenance(pool as usize),
            off: p.offset,
            n: p.n,
        };
    }
    for i in 0..s.textures.len() {
        // a texture whose storage field names no captured memory (the window's textures may hold none the capture knows): kept without
        // storage
        let t = &raw mut s.textures[i];
        if !s.texture_found(t) {
            let t = &mut s.textures[i];
            println!(
                "texture object #{i} (ser={}, {}x{} format {}): its storage is in no captured region: replayed without storage",
                t.serial,
                t.d.width,
                t.d.height,
                Hex(t.d.format as u32 as u64)
            );
            (t.mem, t.pool) = (null_mut(), null_mut());
        }
    }
    for (p, row) in s.programs.iter().zip(&s.program_rows) {
        let (key, ok) = row.map_or(([[0; 8]; 6], 0), |r| (r.key, r.ok));
        // SAFETY: the program and its six keys.
        unsafe { pn_nvn_prog_set(p, false, key.as_ptr(), ok) };
    }
    for p in of(DPOL).flat_map(|c| c.rows::<DescPoolRow>(0)) {
        // SAFETY: a row of the chunk, and the table's entry.
        unsafe {
            let p = p.read_unaligned();
            let pool = &raw const s.desc_pools[p.index as usize];
            nvn_dpool_base_set(pool.cast(), p.texture_base, p.sampler_base);
        }
    }
    (s, submits, present)
}

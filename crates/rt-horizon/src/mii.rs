// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/host/hle_mii.c.
//! The Miis a game sees: the player's own, then the six default ones every console has, and the stand-in for the
//! MiiModel system data a game builds their heads from. The Android entry points live in host_os/mii.rs.
//!
//! "Mii database answered by the host" and "System data stand-in for the MiiModel archive" in
//! `peanuts-docs/reference/services.md` have the story.

use std::ops::Range;

/// The default Miis of a console.
pub const PN_MII_DEFAULTS: i32 = 6;

/// nn::mii::CharInfo: +0 create ID (16 bytes), +0x10 nickname (10 UTF-16 units and a 0), then a byte each in the order of
/// [`MOST`]. Bytes only, so that a game's copy may lie anywhere.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PnMiiInfo {
    pub bytes: [u8; 0x58],
}

const ID: Range<usize> = 0..0x10;
const NAME: usize = 0x10;
const PARTS: usize = 0x26;
const EYEBROW_Y: usize = 0x41;

/// The ranges CharInfoRaw::Verify checks (SDK 4.4.0 sdk+0x1b68c8), all from 0; `eyebrow_y` starts at 3.
#[rustfmt::skip]
const MOST: [u8; 49] = [
    3, 11, 1, 127, 127, 1, 3,  // font region, favorite color, gender, height, build, type, region move
    11, 9, 11, 11,             // faceline: type, color, wrinkle, make-up
    131, 99, 1,                // hair: type, color, flip
    59, 99, 7, 6, 7, 12, 18,   // eyes: type, color, scale, aspect, rotate, x, y
    23, 99, 8, 6, 11, 12, 18,  // eyebrows: the same
    17, 8, 18,                 // nose: type, scale, y
    35, 99, 8, 6, 18,          // mouth: type, color, scale, aspect, y
    99, 5, 5, 8, 16,           // beard: color, type; mustache: type, scale, y
    19, 99, 7, 20,             // glasses: type, color, scale, y
    1, 8, 16, 30,              // mole: type, scale, x, y
];

/// What the default Miis do not share.
struct Look {
    favorite_color: u8,
    gender: u8,
    skin: u8,
    hair: u8,
    /// Of the eyebrows too.
    hair_color: u8,
    eyes: u8,
    eye_color: u8,
    eye_rotate: u8,
    eyebrows: u8,
}

const fn man(favorite_color: u8, skin: u8, hair: u8, hair_color: u8, eye_color: u8) -> Look {
    Look {
        favorite_color,
        gender: 0,
        skin,
        hair,
        hair_color,
        eyes: 2,
        eye_color,
        eye_rotate: 4,
        eyebrows: 6,
    }
}

const fn woman(favorite_color: u8, skin: u8, hair: u8, hair_color: u8, eye_color: u8) -> Look {
    Look {
        gender: 1,
        eyes: 4,
        eye_rotate: 3,
        eyebrows: 0,
        ..man(favorite_color, skin, hair, hair_color, eye_color)
    }
}

/// The console's six default Miis (nn::mii DefaultMii) as StoreData::BuildDefault turns them into a CharInfo: the 3DS-era
/// parameters with their colors through the Ver3 tables. From Ryujinx (MIT) and Eden (GPL-3.0-or-later,
/// `src/core/hle/service/mii/types/raw_data.cpp`), see `app/NOTICE.md`.
const DEFAULTS: [Look; PN_MII_DEFAULTS as usize] = [
    man(4, 4, 68, 8, 8),
    man(5, 0, 55, 6, 12),
    man(0, 1, 33, 1, 8),
    woman(2, 2, 24, 8, 8),
    woman(6, 0, 14, 7, 13),
    woman(7, 0, 12, 1, 8),
];

impl PnMiiInfo {
    fn new(look: &Look, id: [u8; 16]) -> Self {
        let mut bytes = [0; 0x58];
        bytes[ID].copy_from_slice(&id);
        // a UUID of version 4
        bytes[6] = bytes[6] & 0x0f | 0x40;
        bytes[8] = bytes[8] & 0x3f | 0x80;
        for (unit, c) in bytes[NAME..].chunks_exact_mut(2).zip(b"no name") {
            unit[0] = *c;
        }
        #[rustfmt::skip]
        let parts: [u8; MOST.len()] = [
            0, look.favorite_color, look.gender, 64, 64, 0, 0,
            0, look.skin, 0, 0,
            look.hair, look.hair_color, 0,
            look.eyes, look.eye_color, 4, 3, look.eye_rotate, 2, 12,
            look.eyebrows, look.hair_color, 4, 3, 6, 2, 10,
            1, 4, 9,
            23, 19, 4, 3, 13,
            8, 0, 0, 4, 10,
            0, 8, 4, 10,
            0, 4, 2, 20,
        ];
        bytes[PARTS..][..parts.len()].copy_from_slice(&parts);
        Self { bytes }
    }

    /// Default Mii `index`, with a create ID of its own, so that a game that saved one finds the same Mii again.
    fn of_console(index: usize) -> Self {
        let mut id = [0; 16];
        id[..8].copy_from_slice(&(0x4d49_494e_4445_4641 + index as u64).to_le_bytes());
        id[8..].copy_from_slice(&0x554c_5444_4d48_4f53_u64.to_le_bytes());
        Self::new(&DEFAULTS[index], id)
    }

    fn valid(&self) -> bool {
        self.bytes[NAME..][..2] != [0; 2]
            && self.bytes[EYEBROW_Y] >= 3
            && self.bytes[PARTS..]
                .iter()
                .zip(MOST)
                .all(|(v, most)| *v <= most)
    }
}

/// Whether a game takes this Mii: CharInfoAccessor::IsValid checks the same.
///
/// # Safety
/// `info` is readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_mii_valid(info: *const PnMiiInfo) -> bool {
    // SAFETY: the caller's contract.
    unsafe { info.read() }.valid()
}

/// Database::BuildDefault: default Mii `index`, the first one for an index there is none for.
///
/// # Safety
/// `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_mii_default(index: i32, out: *mut PnMiiInfo) {
    let index = if (0..PN_MII_DEFAULTS).contains(&index) {
        index
    } else {
        0
    };
    // SAFETY: the caller's contract.
    unsafe { out.write(PnMiiInfo::of_console(index as usize)) }
}

/// Database::BuildRandom: a plain Mii of the gender asked for (RandomDesc's: 0 male, 1 female, 2 either), new by its create ID,
/// which is made from the 128 random bits `low` and `high`.
///
/// # Safety
/// `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_mii_random(gender: i32, low: u64, high: u64, out: *mut PnMiiInfo) {
    let look = Look {
        gender: u8::from(gender == 1),
        ..man(0, 0, 33, 1, 8)
    };
    let id = (u128::from(high) << 64 | u128::from(low)).to_le_bytes();
    // SAFETY: the caller's contract.
    unsafe { out.write(PnMiiInfo::new(&look, id)) }
}

/// SourceFlag: the console's database, which holds the player's own Miis, and the default Miis.
const DATABASE: i32 = 1;
const DEFAULT: i32 = 2;

/// Database::GetCount for the sources of `flags`, with `own` Miis of the player's.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_mii_count(own: i32, flags: i32) -> i32 {
    let of = |flag, n| if flags & flag != 0 { n } else { 0 };
    of(DATABASE, own) + of(DEFAULT, PN_MII_DEFAULTS)
}

/// Database::Get: up to `room` Miis of the sources of `flags` into `out`, the `own_count` of the player's first; how many.
/// `elements`: as CharInfoElement, each with its source (u32, 0 database, 1 default) after it. Mario Kart 8 Deluxe asks for the
/// default ones with room for 6 and never reads the count (main+0x81e954).
///
/// # Safety
/// `own` holds `own_count` Miis; `out` is null or has room for `room` CharInfo or CharInfoElement.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_mii_get(
    own: *const PnMiiInfo,
    own_count: i32,
    flags: i32,
    out: *mut u8,
    room: i32,
    elements: bool,
) -> i32 {
    if out.is_null() {
        return 0;
    }
    let count = |flag, n: i32| {
        if flags & flag != 0 {
            n.max(0) as usize
        } else {
            0
        }
    };
    // SAFETY: the caller's contract.
    let own = (0..count(DATABASE, own_count)).map(|i| (unsafe { own.add(i).read() }, 0u32));
    let defaults = (0..count(DEFAULT, PN_MII_DEFAULTS)).map(|i| (PnMiiInfo::of_console(i), 1));
    let size = size_of::<PnMiiInfo>();
    let mut n = 0;
    for (info, source) in own.chain(defaults).take(room.max(0) as usize) {
        // SAFETY: the caller's contract; the game's list may lie anywhere.
        unsafe {
            let at = out.add(n * if elements { size + 4 } else { size });
            at.cast::<PnMiiInfo>().write(info);
            if elements {
                at.add(size).cast::<u32>().write_unaligned(source);
            }
        }
        n += 1;
    }
    n as i32
}

/// The player's Mii with the create ID of `info`, or -1.
///
/// # Safety
/// `own` holds `own_count` Miis; `info` is null or readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_mii_find(
    own: *const PnMiiInfo,
    own_count: i32,
    info: *const PnMiiInfo,
) -> i32 {
    if info.is_null() {
        return -1;
    }
    // SAFETY: the caller's contract; of `info` only the create ID is read.
    let id = unsafe { info.cast::<[u8; ID.end]>().read() };
    (0..own_count)
        // SAFETY: the caller's contract.
        .find(|&i| unsafe { own.add(i as usize).read() }.bytes[ID] == id)
        .unwrap_or(-1)
}

/// The sizes of the stand-in's texture and shape files.
pub const PN_MII_TEXTURE_FILE: usize = 0x2428;
pub const PN_MII_SHAPE_FILE: usize = 0x14e0b;

const TEXTURES: usize = 327;
const SHAPES: usize = 857;
const SHAPE_ENTRIES: usize = 0x6c;
const SHAPE_ENTRY: usize = 0x58;
/// Where the shapes' one mesh is.
const MESH: usize = 0x14de0;
/// The mesh as zlib data: a stored block of 0x20 zeros and its Adler-32.
const MESH_DATA: [u8; 0x2b] = {
    let mut z = [0; 0x2b];
    [z[0], z[1], z[2], z[3], z[4], z[5], z[6]] = [0x78, 0x01, 0x01, 0x20, 0, !0x20, 0xff];
    [z[0x27], z[0x28], z[0x29], z[0x2a]] = [0, 0x20, 0, 1];
    z
};

const _: () = {
    assert!(0x64 + 0x1c * TEXTURES == PN_MII_TEXTURE_FILE);
    // the entries, then the hair and faceline transforms
    assert!(SHAPE_ENTRIES + SHAPE_ENTRY * SHAPES + 0x48 * 132 + 0x24 * 12 <= MESH);
    assert!(MESH + MESH_DATA.len() == PN_MII_SHAPE_FILE);
};

/// The `size` bytes at `out`, zeroed.
///
/// # Safety
/// They are writable, and only the slice uses them while it lives.
unsafe fn zeros<'a>(out: *mut u8, size: usize) -> &'a mut [u8] {
    // SAFETY: the caller's contract.
    unsafe {
        out.write_bytes(0, size);
        std::slice::from_raw_parts_mut(out, size)
    }
}

fn put(file: &mut [u8], at: usize, value: u32) {
    file[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

/// A file's header: the largest size of each kind of part, then their alignments. The sizes give the model's memory pool its
/// size (main+0x8f2e6c) and the first alignment is that pool's, so they are a page each and not 0. The first 12 bytes are not
/// read.
fn header(file: &mut [u8], kinds: usize) {
    for i in 0..2 * kinds {
        put(file, 0xc + 4 * i, 0x1000);
    }
}

/// The stand-in for NXTexture{Low,Mid}{Linear,SRGB}.dat, every texture absent. As the Mii rendering code an application links
/// reads it (Mario Kart 8 Deluxe 4.0.0: main+0x8f1400..+0x8fc000): +0xc the largest decompressed size of each of the 11 kinds
/// of parts, +0x38 their alignments, from +0x64 a 0x1c-byte entry for each part (u32 offset, size, stored size, 4 zlib
/// parameters, then u16 width and height at +0x14, format, mip count and kind at +0x18), hats 132, eyes 62, eyebrows 24, beards
/// 2, wrinkles 12, make-up 12, glasses 20, moles 2, mouths 37, mustaches 6, noselines 18 (main+0x8fb0dc). A texture of size 0
/// is skipped when the model is built (main+0x8faaf4).
///
/// # Safety
/// `out` has room for `PN_MII_TEXTURE_FILE` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_mii_texture_file(out: *mut u8) {
    // SAFETY: the caller's contract.
    header(unsafe { zeros(out, PN_MII_TEXTURE_FILE) }, 11);
}

/// The stand-in for Shape{Mid,High}.dat: +0xc the 12 largest sizes, +0x3c their alignments, from +0x6c a 0x58-byte entry for
/// each part (offset, size, stored size, zlib parameters, five vertex attribute offsets and sizes, index offset and size,
/// bounding box), beards 4, facelines 12, masks 12, hats, foreheads and hair in normal and cap form 132 each, glasses 1, noses
/// 18, noselines 18 (main+0x8faee8); then the hair transforms (132 × 0x48, +0x12704) and the faceline transforms (12 × 0x24,
/// +0x14c24).
///
/// Shapes cannot all be absent: the faceline is drawn without a check (its position buffer, main+0x8286c4: a null buffer read
/// at main+0xa690d0). So every entry names one mesh, 0x20 bytes of zeros inflated: one vertex at the origin (attribute 0, the
/// position: 4 halves) and the triangle (0, 0, 0). It builds, and draws nothing.
///
/// # Safety
/// `out` has room for `PN_MII_SHAPE_FILE` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_mii_shape_file(out: *mut u8) {
    // SAFETY: the caller's contract.
    let file = unsafe { zeros(out, PN_MII_SHAPE_FILE) };
    header(file, 12);
    for i in 0..SHAPES {
        let entry = &mut file[SHAPE_ENTRIES + SHAPE_ENTRY * i..][..SHAPE_ENTRY];
        put(entry, 0, MESH as u32);
        put(entry, 4, 0x20);
        put(entry, 8, MESH_DATA.len() as u32);
        put(entry, 0x24, 8); // attribute 0, at offset 0, is one 8-byte vertex; the others are absent
        put(entry, 0x38, 0x10); // three u16 indices
        put(entry, 0x3c, 6);
    }
    file[MESH..].copy_from_slice(&MESH_DATA);
}

/// MiiStore writes a count followed by CharInfo records. Only valid records count toward the console limit.
#[cfg(any(target_os = "android", test))]
pub(crate) fn database_records(mut file: impl std::io::Read) -> Option<Vec<PnMiiInfo>> {
    let mut header = [0; 12];
    file.read_exact(&mut header).ok()?;
    if &header[..8] != b"PNMII1\0\0" {
        return None;
    }
    let mut records = Vec::new();
    for i in 0..u32::from_le_bytes(header[8..].try_into().unwrap()) {
        let mut info = PnMiiInfo { bytes: [0; 0x58] };
        if file.read_exact(&mut info.bytes).is_err() {
            break;
        }
        if unsafe { pn_hz_mii_valid(&info) } {
            records.push(info);
            if records.len() == 100 {
                break;
            }
        } else {
            rt_config::log::log(format_args!(
                "[RED] mii: Mii {i} of DM_MII_DB is out of range, skipped"
            ));
        }
    }
    Some(records)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default(index: i32) -> PnMiiInfo {
        let mut m = PnMiiInfo {
            bytes: [0xaa; 0x58],
        };
        // SAFETY: `m` is writable.
        unsafe { pn_hz_mii_default(index, &mut m) };
        m
    }

    fn random(gender: i32, low: u64, high: u64) -> PnMiiInfo {
        let mut m = PnMiiInfo {
            bytes: [0xaa; 0x58],
        };
        // SAFETY: `m` is writable.
        unsafe { pn_hz_mii_random(gender, low, high, &mut m) };
        m
    }

    /// The Miis `Get` gives, each with its source when they are elements.
    fn get(own: &[PnMiiInfo], flags: i32, room: i32, elements: bool) -> Vec<(PnMiiInfo, u32)> {
        let size = if elements { 0x5c } else { 0x58 };
        let mut out = vec![0xaa; size * 10];
        // SAFETY: `out` has room for 10, more than any test asks for.
        let n = unsafe {
            pn_hz_mii_get(
                own.as_ptr(),
                own.len() as i32,
                flags,
                out.as_mut_ptr(),
                room,
                elements,
            )
        } as usize;
        assert!(out[n * size..].iter().all(|b| *b == 0xaa), "past the last");
        out.chunks(size)
            .take(n)
            .map(|e| {
                let bytes = e[..0x58].try_into().unwrap();
                let source = e.get(0x58..).filter(|s| !s.is_empty());
                let source = source.map_or(9, |s| u32::from_le_bytes(s.try_into().unwrap()));
                (PnMiiInfo { bytes }, source)
            })
            .collect()
    }

    #[test]
    fn the_default_miis_are_six_that_a_game_takes() {
        let six: Vec<_> = (0..6).map(default).collect();
        assert!(six.iter().all(PnMiiInfo::valid));
        for (i, m) in six.iter().enumerate() {
            assert!(six[..i].iter().all(|o| o.bytes[ID] != m.bytes[ID]));
        }
        assert_eq!(
            six[1].bytes[NAME..PARTS],
            *b"n\0o\0 \0n\0a\0m\0e\0\0\0\0\0\0\0\0\0"
        );
        assert_eq!(
            six.iter().map(|m| m.bytes[0x28]).collect::<Vec<_>>(),
            [0, 0, 0, 1, 1, 1]
        );
        assert_eq!((default(-1), default(6)), (six[0], six[0]));
    }

    #[test]
    fn a_random_mii_is_new_and_of_the_gender_asked_for() {
        let m = random(1, u64::MAX, u64::MAX);
        assert!(m.valid());
        assert_eq!(
            (
                m.bytes[0x28],
                random(0, 1, 2).bytes[0x28],
                random(2, 1, 2).bytes[0x28]
            ),
            (1, 0, 0)
        );
        // version 4, variant 1
        assert_eq!(
            (m.bytes[5], m.bytes[6], m.bytes[8], m.bytes[9]),
            (0xff, 0x4f, 0xbf, 0xff)
        );
        assert_eq!(
            random(0, 0x0102, 0x0304).bytes[..10],
            [2, 1, 0, 0, 0, 0, 0x40, 0, 0x84, 3]
        );
    }

    #[test]
    fn each_part_has_its_range() {
        for (i, most) in MOST.into_iter().enumerate() {
            let mut m = default(0);
            m.bytes[PARTS + i] = most;
            assert!(m.valid(), "part {i}");
            m.bytes[PARTS + i] = most + 1;
            assert!(!m.valid(), "part {i}");
        }
        let mut m = default(0);
        m.bytes[EYEBROW_Y] = 2;
        assert!(!m.valid());
        m = default(0);
        m.bytes[0x57] = 0xff; // reserved
        assert!(m.valid());
        m.bytes[NAME] = 0;
        assert!(!m.valid(), "no name");
        m.bytes[NAME + 1] = 0x30;
        assert!(m.valid(), "a name that starts with U+3000");
    }

    #[test]
    fn the_players_miis_come_before_the_default_ones() {
        let own = [random(0, 1, 1), random(1, 2, 2)];
        let all = get(&own, 3, 9, true);
        assert_eq!(all.len(), 8);
        assert_eq!(all[..3], [(own[0], 0), (own[1], 0), (default(0), 1)]);
        assert_eq!(get(&own, 3, 3, false).last(), Some(&(default(0), 9)));
        assert_eq!(
            (get(&own, 1, 9, false).len(), get(&own, 2, 9, false).len()),
            (2, 6)
        );
        assert_eq!(
            (get(&own, 0, 9, false).len(), get(&own, 3, -1, false).len()),
            (0, 0)
        );
        assert_eq!([0, 1, 2, 3].map(|f| pn_hz_mii_count(2, f)), [0, 2, 6, 8]);
        // SAFETY: nothing is written to a null list.
        let none = unsafe { pn_hz_mii_get(own.as_ptr(), 2, 3, std::ptr::null_mut(), 9, true) };
        assert_eq!(none, 0);
    }

    #[test]
    fn a_players_mii_is_found_by_its_create_id() {
        let own = [random(0, 1, 1), random(1, 2, 2)];
        // SAFETY: the list and the Mii are readable.
        let find = |m: *const PnMiiInfo| unsafe { pn_hz_mii_find(own.as_ptr(), 2, m) };
        let mut edited = own[1];
        edited.bytes[NAME] = b'x';
        assert_eq!((find(&own[0]), find(&edited)), (0, 1));
        assert_eq!((find(&default(0)), find(std::ptr::null())), (-1, -1));
    }

    #[test]
    fn every_shape_is_the_one_mesh() {
        let mut file = vec![0xaa; PN_MII_SHAPE_FILE];
        // SAFETY: the file's size.
        unsafe { pn_hz_mii_shape_file(file.as_mut_ptr()) };
        let word = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap());
        for entry in [SHAPE_ENTRIES, SHAPE_ENTRIES + SHAPE_ENTRY * (SHAPES - 1)] {
            assert_eq!(
                [word(entry), word(entry + 4), word(entry + 8)],
                [0x14de0, 0x20, 0x2b]
            );
        }
        // a stored block: its length, the complement, the data, the checksum of 32 zeros
        assert_eq!(file[MESH..][..7], [0x78, 1, 1, 0x20, 0, 0xdf, 0xff]);
        assert_eq!(file[MESH + 0x27..], [0, 0x20, 0, 1]);
    }

    #[test]
    fn database_limits() {
        assert!(database_records(&[0; 12][..]).is_none());
        let mut data = b"PNMII1\0\0".to_vec();
        data.extend(104u32.to_le_bytes());
        data.extend([255; 0x58]);
        data.extend(default(1).bytes);
        assert_eq!(database_records(&data[..data.len() - 1]).unwrap().len(), 0);
        data.extend(default(2).bytes.repeat(102));
        let records = database_records(&data[..]).unwrap();
        assert_eq!(records.len(), 100);
        assert_eq!(records[0].bytes, default(1).bytes);
    }
}

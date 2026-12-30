// SPDX-License-Identifier: GPL-3.0-only
// The method and what it was checked on are from igawa6's C implementation in engine/host/hle_fs.c.
//! Xbox button labels (`DM_XBOX_LABELS=1`, off by default). The button prompts are drawn with Nintendo's NinDev-HardKey font: U+E0E0..E0E3 are A, B,
//! X, Y. On an Xbox-style pad the letters are the other way round (A bottom, B right, X left, Y top), so the prompts name the wrong button. This swaps
//! the drawings of A with B and X with Y, nothing else: what the buttons do stays the same.
//!
//! The font is the game's own, patched in memory when the game opens a font archive (`<mount>:/Font/*.bfarc.zs`; Donkey Kong Bananza's
//! content:/Font/Font.Nin_Ounce_NVN2.bfarc.zs). The archive (zstd, a SARC inside) holds its fonts as BFTTF: an 8-byte header and an OpenType font,
//! all XOR'ed with a 4-byte key. Each is found by its masked "OTTO", unmasked, checked for the four characters, patched in place and masked again.
//! Its size does not change, so the archive's own tables stay valid. The game gets it as a zstd frame of raw blocks.

use super::files::{DESCRIPTORS, close, open_file, read, size};
use super::image::ZSTD;
use super::{OK, READ, WRITE_OR_APPEND, dm_thread_service_request, show};
use crate::font_file::{checksum, glyph, swap_charstrings, table};
use rt_config::env_store;
use rt_config::log::log;
use std::ffi::{CStr, c_int, c_ulonglong, c_void};
use std::fs::File;
use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd};
use std::sync::OnceLock;

unsafe extern "C" {
    fn ZSTD_getFrameContentSize(from: *const c_void, n: usize) -> c_ulonglong;
}

const KEY: [u8; 4] = [0xa6, 0x01, 0x85, 0x02];
const BLOCK: usize = 131_072;

/// Which pairs are swapped: 1 A and B, 2 X and Y. X and Y alone when A and B already go by their letter (`DM_PAD_LABELLED=2`, confirm and cancel
/// swapped), none when all four do (`DM_PAD_LABELLED=1`): the game's own letters match then.
fn pairs() -> i32 {
    static PAIRS: OnceLock<i32> = OnceLock::new();
    *PAIRS.get_or_init(|| {
        let (on, labelled) = env_store::button_labels();
        let pairs = match labelled {
            _ if on <= 0 => 0,
            1 => 0,
            2 => 2,
            _ => 3,
        };
        if pairs != 0 {
            log(format_args!(
                "Xbox button labels on (DM_XBOX_LABELS): font archives are patched as the game opens them ({})",
                if pairs == 2 {
                    "X / Y; A and B go by label"
                } else {
                    "A / B and X / Y"
                }
            ));
        }
        pairs
    })
}

fn put32(font: &mut [u8], at: usize, value: u32) {
    font[at..at + 4].copy_from_slice(&value.to_be_bytes());
}

/// Swaps the drawings in one font; `None` when it is not the button font.
fn swap_font(font: &mut [u8], pairs: i32) -> Option<()> {
    if font.len() < 12 || !font.starts_with(b"OTTO") {
        return None;
    }
    let span = |(at, len, _): (u32, u32, usize)| at as usize..at as usize + len as usize;
    let map = span(table(font, b"cmap")?);
    let mut glyphs = [0; 4];
    for (g, c) in glyphs.iter_mut().zip(0xE0E0..) {
        *g = glyph(&font[map.clone()], c).filter(|&g| g != 0)?;
    }
    let (cff, widths) = (table(font, b"CFF ")?, table(font, b"hmtx")?);
    let (metrics, head) = (table(font, b"hhea")?, table(font, b"head")?);
    if metrics.1 < 36 || head.1 < 12 {
        return None;
    }
    let count = metrics.0 as usize + 34;
    let count = u32::from(u16::from_be_bytes([font[count], font[count + 1]]));
    if glyphs.iter().any(|&g| g >= count || 4 * g + 4 > widths.1) {
        return None;
    }
    swap_charstrings(&mut font[span(cff)], glyphs, pairs)?;
    let row = |i: usize| widths.0 as usize + 4 * glyphs[i] as usize;
    for first in [0, 2] {
        if pairs >> (first / 2) & 1 != 0 {
            for byte in 0..4 {
                font.swap(row(first) + byte, row(first + 1) + byte);
            }
        }
    }
    let whole = head.0 as usize + 8;
    put32(font, whole, 0);
    for table in [cff, widths, head] {
        let sum = checksum(&font[span(table)]);
        put32(font, table.2 + 4, sum);
    }
    let sum = 0xB1B0_AFBAu32.wrapping_sub(checksum(font));
    put32(font, whole, sum);
    Some(())
}

/// Patches the button fonts of an archive in place: how many.
fn patch(archive: &mut [u8], pairs: i32) -> usize {
    let masked = |bytes: &mut [u8]| {
        bytes
            .iter_mut()
            .zip(KEY.iter().cycle())
            .for_each(|(b, k)| *b ^= k);
    };
    let mut sign = *b"OTTO";
    masked(&mut sign);
    let (mut done, mut at) = (0, 8);
    while at + 4 <= archive.len() {
        if archive[at..at + 4] == sign {
            let mut size = [0; 4];
            size.copy_from_slice(&archive[at - 4..at]);
            masked(&mut size);
            let len = u32::from_be_bytes(size) as usize;
            if len >= 12 && len <= archive.len() - at {
                let mut font = archive[at..at + len].to_vec();
                masked(&mut font);
                if swap_font(&mut font, pairs).is_some() {
                    masked(&mut font);
                    archive[at..at + len].copy_from_slice(&font);
                    done += 1;
                    at += len - 1;
                }
            }
        }
        at += 1;
    }
    done
}

/// A zstd frame of raw blocks: magic, a single segment with an 8-byte content size, the blocks.
fn frame(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x28, 0xb5, 0x2f, 0xfd, 0xe0];
    out.extend_from_slice(&(data.len() as u64).to_le_bytes());
    let blocks = data.len().div_ceil(BLOCK);
    for (i, block) in data.chunks(BLOCK).enumerate() {
        let head = (block.len() as u32) << 3 | u32::from(i + 1 == blocks);
        out.extend_from_slice(&head.to_le_bytes()[..3]);
        out.extend_from_slice(block);
    }
    out
}

/// The whole file, as the game would read it.
fn read_whole(path: &[u8]) -> Option<Vec<u8>> {
    let (mut handle, mut long, mut got) = (0, 0, 0);
    dm_thread_service_request();
    if open_file(&mut handle, path, READ) != OK {
        return None;
    }
    let mut data = Vec::new();
    // SAFETY: room for the answers and the bytes.
    unsafe {
        if size(&mut long, handle) == OK && long > 0 {
            data = vec![0u8; long as usize];
            if read(&mut got, handle, 0, data.as_mut_ptr().cast(), data.len()) != OK {
                got = 0;
            }
        }
    }
    close(handle);
    (!data.is_empty() && got == data.len()).then_some(data)
}

fn unpack(path: &[u8]) -> Option<Vec<u8>> {
    let packed = read_whole(path)?;
    // SAFETY: the bytes given.
    let size = unsafe { ZSTD_getFrameContentSize(packed.as_ptr().cast(), packed.len()) };
    if size == 0 || size >= 1 << 31 {
        log(format_args!(
            "[RED] Xbox button labels: {} has no usable size in its zstd frame: served as it is",
            show(path)
        ));
        return None;
    }
    let mut data = vec![0u8; size as usize];
    // SAFETY: the bytes and the room given.
    let n = unsafe {
        (ZSTD.decompress)(
            data.as_mut_ptr().cast(),
            data.len(),
            packed.as_ptr().cast(),
            packed.len(),
        )
    };
    if n != data.len() {
        // SAFETY: any code may be asked about; the names are static.
        let why = unsafe {
            if (ZSTD.is_error)(n) != 0 {
                CStr::from_ptr((ZSTD.error_name)(n))
            } else {
                c"short"
            }
        };
        log(format_args!(
            "[RED] Xbox button labels: {} does not decompress ({}): served as it is",
            show(path),
            why.to_string_lossy()
        ));
        return None;
    }
    Some(data)
}

/// The descriptor of a patched archive, `None` for any other file and when the patch did not apply.
pub fn open(path: &[u8], mode: c_int) -> Option<c_int> {
    let pairs = pairs();
    let font = path.ends_with(b".bfarc.zs") && path.windows(6).any(|w| w == b"/Font/");
    if pairs == 0 || mode & WRITE_OR_APPEND != 0 || !font {
        return None;
    }
    let mut data = unpack(path)?;
    let fonts = patch(&mut data, pairs);
    if fonts == 0 {
        log(format_args!(
            "Xbox button labels: no button font in {}",
            show(path)
        ));
        return None;
    }
    // SAFETY: a C string; a new descriptor, which nobody else has.
    let mut file = unsafe {
        let fd = libc::memfd_create(c"xbox-labels".as_ptr(), libc::MFD_CLOEXEC);
        if fd < 0 {
            return None;
        }
        File::from_raw_fd(fd)
    };
    file.write_all(&frame(&data)).ok()?;
    if file.as_raw_fd() >= DESCRIPTORS as c_int {
        return None;
    }
    log(format_args!(
        "Xbox button labels: {} served with {} swapped in {fonts} font(s)",
        show(path),
        if pairs == 2 { "X/Y" } else { "A/B and X/Y" }
    ));
    Some(file.into_raw_fd())
}

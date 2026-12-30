// SPDX-License-Identifier: GPL-3.0-only
// The rules are based on igawa6's C implementation in engine/host/hle_sf.c.
//! The requests a game's own service clients send, and the answers they read (`host_os/sf.rs` SendSyncRequest). The sessions, what
//! each service answers and the log are there too.
//!
//! A message (Atmosphère, libnx) is the HIPC header {u16 type, the counts of X / A / B / W descriptors; u32 data words, receive
//! list, special header flag}, the special header with the process ID and the handles, the descriptors, then the data words. Their
//! CMIF part starts 16-byte aligned to the buffer: in a domain session the domain header {u8 type, u8 objects, u16 size, u32 object,
//! u32, u32 token} first, then {"SFCI", version, command, token} and the arguments. The answer is the same with {u32 objects,
//! 3 x u32} and {"SFCO", version, result, token}.

const SFCI: u32 = u32::from_le_bytes(*b"SFCI");
const SFCO: u32 = u32::from_le_bytes(*b"SFCO");
/// HIPC message types: the session ends, a request, and a request with a context (its token).
const CLOSE: u32 = 2;
const REQUESTS: [u32; 2] = [4, 6];
/// The domain header's type for an object the client is done with.
const CLOSE_OBJECT: u8 = 2;
/// The CMIF header, and the domain header before it.
const HEADER: usize = 16;
/// The longest answer: the rest of a larger buffer is left as it is.
const LONGEST: usize = 0x1000;

/// The most buffers of a kind and handles a request is read for.
pub const PN_HIPC_BUFFERS: usize = 4;
pub const PN_HIPC_HANDLES: usize = 8;

/// What a message is.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PnHipcMessage {
    /// A command for the session or one of its objects.
    Command,
    /// Its descriptors and data words do not fit the buffer.
    TooLong,
    /// The session ends.
    Close,
    /// A type the host does not serve.
    OtherType,
    /// The client is done with a domain's object.
    CloseObject,
    /// A request without its "SFCI".
    NoCommand,
}

/// A buffer of the game's: its address and size.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PnHipcBuffer {
    pub addr: u64,
    pub size: u64,
}

/// A request as it was read. What a message ends before is 0.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnHipcRequest {
    /// The HIPC message type, and the count of data words.
    pub kind: u32,
    pub words: u32,
    /// Whether it went to an object of a domain, and to which.
    pub domain: bool,
    pub object: u32,
    /// The CMIF header: its magic, version and command.
    pub magic: u32,
    pub version: u32,
    pub command: u32,
    /// The arguments: where they start in the message, and their bytes.
    pub input: usize,
    pub input_size: usize,
    /// The buffers by their descriptors (`c`: the receive list), and the handles copied to the service.
    pub a: [PnHipcBuffer; PN_HIPC_BUFFERS],
    pub b: [PnHipcBuffer; PN_HIPC_BUFFERS],
    pub x: [PnHipcBuffer; PN_HIPC_BUFFERS],
    pub c: [PnHipcBuffer; PN_HIPC_BUFFERS],
    pub na: u32,
    pub nb: u32,
    pub nx: u32,
    pub nc: u32,
    pub handles: [u32; PN_HIPC_HANDLES],
    pub nhandles: u32,
}

/// What a service answers. A handle, an object or a value of 0 is none.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PnHipcAnswer {
    pub result: u32,
    /// The kernel handle copied to the client, or the session moved to it (which goes out when there are both).
    pub copied: u32,
    pub moved: u32,
    /// The new object of a domain, after the output.
    pub object: u32,
    /// The first word of the output, for an answer that is one word.
    pub value: u32,
    /// The output.
    pub output: *const u8,
    pub output_size: usize,
}

fn half(m: &[u8], at: usize) -> usize {
    m.get(at..at + 2)
        .map_or(0, |b| usize::from(u16::from_le_bytes([b[0], b[1]])))
}

fn word(m: &[u8], at: usize) -> u32 {
    m.get(at..at + 4)
        .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn put(m: &mut [u8], at: usize, v: u32) {
    if let Some(b) = m.get_mut(at..at + 4) {
        b.copy_from_slice(&v.to_le_bytes());
    }
}

fn keep(list: &mut [PnHipcBuffer], n: &mut u32, buffer: PnHipcBuffer) {
    if let Some(slot) = list.get_mut(*n as usize) {
        *slot = buffer;
        *n += 1;
    }
}

/// An X descriptor: {counter, address bits 36 to 38 and 32 to 35, u16 size; u32 address}.
fn pointer(m: &[u8], at: usize) -> PnHipcBuffer {
    let (q, low) = (word(m, at), word(m, at + 4));
    PnHipcBuffer {
        addr: u64::from(low) | u64::from(q >> 12 & 15) << 32 | u64::from(q >> 6 & 7) << 36,
        size: u64::from(q >> 16),
    }
}

/// An A, B or W descriptor: {u32 size, u32 address, their upper bits}.
fn mapped(m: &[u8], at: usize) -> PnHipcBuffer {
    let (size, low, q) = (word(m, at), word(m, at + 4), word(m, at + 8));
    PnHipcBuffer {
        addr: u64::from(low) | u64::from(q >> 28) << 32 | u64::from(q >> 2 & 7) << 36,
        size: u64::from(size) | u64::from(q >> 24 & 15) << 32,
    }
}

/// Reads the message `m` of a session, `domain`: one that was converted to a domain.
pub fn read(m: &[u8], domain: bool) -> (PnHipcMessage, PnHipcRequest) {
    let (h0, h1) = (word(m, 0), word(m, 4));
    let count = |shift: u32| (h0 >> shift & 15) as usize;
    let (nx, na, nb, nw) = (count(16), count(20), count(24), count(28));
    let mut q = PnHipcRequest {
        kind: h0 & 0xffff,
        words: h1 & 0x3ff,
        ..Default::default()
    };
    let mut at = 8;
    let mut handles = (0, 0);
    if h1 >> 31 != 0 {
        let special = word(m, at);
        at += if special & 1 != 0 { 12 } else { 4 }; // the process ID
        handles = (at, (special >> 1 & 15) as usize);
        at += 4 * (handles.1 + (special >> 5 & 15) as usize);
    }
    let descriptors = at;
    let data = at + 8 * nx + 12 * (na + nb + nw);
    let end = data + 4 * q.words as usize;
    let mut cmif = data.next_multiple_of(16);
    q.domain = domain && REQUESTS.contains(&q.kind);
    let mut input_end = end;
    let mut closes = false;
    if q.domain {
        closes = m.get(cmif) == Some(&CLOSE_OBJECT);
        q.object = word(m, cmif + 4);
        input_end = end.min(cmif + HEADER + half(m, cmif + 2));
        cmif += HEADER;
    }
    if cmif + HEADER > m.len() || end > m.len() {
        return (PnHipcMessage::TooLong, q);
    }
    q.magic = word(m, cmif);
    q.version = word(m, cmif + 4);
    q.command = word(m, cmif + 8);
    if q.kind == CLOSE {
        return (PnHipcMessage::Close, q);
    }
    if !REQUESTS.contains(&q.kind) {
        return (PnHipcMessage::OtherType, q);
    }
    if closes {
        return (PnHipcMessage::CloseObject, q);
    }
    if q.magic != SFCI {
        return (PnHipcMessage::NoCommand, q);
    }
    q.input = cmif + HEADER;
    q.input_size = input_end.saturating_sub(q.input);
    q.nhandles = handles.1.min(PN_HIPC_HANDLES) as u32;
    for (i, handle) in q.handles[..q.nhandles as usize].iter_mut().enumerate() {
        *handle = word(m, handles.0 + 4 * i);
    }
    for i in 0..nx {
        keep(&mut q.x, &mut q.nx, pointer(m, descriptors + 8 * i));
    }
    for i in 0..na + nb {
        let buffer = mapped(m, descriptors + 8 * nx + 12 * i);
        if i < na {
            keep(&mut q.a, &mut q.na, buffer);
        } else {
            keep(&mut q.b, &mut q.nb, buffer);
        }
    }
    // the receive list, after the data words: one entry for the flags 2, their number less two above
    let lists = match (h1 >> 10 & 15) as usize {
        0 | 1 => 0,
        2 => 1,
        n => n - 2,
    };
    for at in (0..lists).map(|i| end + 8 * i) {
        if at + 8 > m.len() {
            break;
        }
        let (low, high) = (word(m, at), word(m, at + 4));
        let buffer = PnHipcBuffer {
            addr: u64::from(low) | u64::from(high & 0xffff) << 32,
            size: u64::from(high >> 16),
        };
        keep(&mut q.c, &mut q.nc, buffer);
    }
    (PnHipcMessage::Command, q)
}

/// Writes the answer to the request `q` over it, and gives the bytes of `output` that fit. Without a handle there is no special
/// header, so the data words start at +8; a handle takes one and itself, so they start at +0x10. The CMIF part starts at +0x10
/// either way, and everything after the headers up to the buffer's end reads as zero.
pub fn answer(m: &mut [u8], q: &PnHipcRequest, a: &PnHipcAnswer, output: &[u8]) -> usize {
    let end = m.len().min(LONGEST);
    let m = &mut m[..end];
    m.fill(0);
    let handle = a.copied != 0 || a.moved != 0;
    let words = (end.saturating_sub(if handle { 0x10 } else { 8 }) / 4).min(0x3ff) as u32;
    put(m, 4, words | u32::from(handle) << 31);
    if a.moved != 0 {
        put(m, 8, 1 << 5); // no process ID, one moved handle
        put(m, 12, a.moved);
    } else if a.copied != 0 {
        put(m, 8, 1 << 1); // no process ID, one copied handle
        put(m, 12, a.copied);
    }
    let cmif = 0x10 + if q.domain { HEADER } else { 0 };
    for (i, v) in [SFCO, q.version, a.result].into_iter().enumerate() {
        put(m, cmif + 4 * i, v);
    }
    // the output, then the object after it, both within the message
    let at = cmif + HEADER;
    let n = output.len().min(end.saturating_sub(at + 4));
    if n != 0 {
        m[at..at + n].copy_from_slice(&output[..n]);
    }
    if a.object != 0 {
        put(m, 0x10, 1); // one object out
        put(m, at + n.next_multiple_of(4), a.object);
    }
    if a.value != 0 {
        put(m, at, a.value);
    }
    n
}

/// Reads the `size` bytes of a session's message at `m` into `out`. A message that is no [`PnHipcMessage::Command`] has its
/// headers there alone.
///
/// # Safety
/// `m` must have `size` readable bytes and `out` be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_hipc_read(
    m: *const u8,
    size: usize,
    domain: bool,
    out: *mut PnHipcRequest,
) -> PnHipcMessage {
    // SAFETY: the caller's contract.
    unsafe {
        let (what, q) = read(std::slice::from_raw_parts(m, size), domain);
        out.write(q);
        what
    }
}

/// Writes the answer to `q` into the `size` bytes of its message at `m`, and gives how much of the output fit.
///
/// # Safety
/// `m` must have `size` writable bytes, `q` and `a` be readable, and the output have its bytes, none of them in the message.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_hipc_answer(
    m: *mut u8,
    size: usize,
    q: *const PnHipcRequest,
    a: *const PnHipcAnswer,
) -> usize {
    // SAFETY: the caller's contract; an output of no bytes may be null.
    unsafe {
        let a = &*a;
        let output = if a.output_size == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(a.output, a.output_size)
        };
        answer(std::slice::from_raw_parts_mut(m, size), &*q, a, output)
    }
}

/// The bit of an object and command in a session's set of those that were logged.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_hipc_seen_bit(object: u32, command: u32) -> u64 {
    let key = (object & 0xff) << 16 | command & 0xffff;
    1 << (key.wrapping_mul(2_654_435_761) >> 26)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(words: &[u32]) -> Vec<u8> {
        let mut m: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        m.resize(0x100, 0xcc);
        m
    }

    fn says(result: u32) -> PnHipcAnswer {
        PnHipcAnswer {
            result,
            copied: 0,
            moved: 0,
            object: 0,
            value: 0,
            output: std::ptr::null(),
            output_size: 0,
        }
    }

    #[test]
    fn a_plain_command_has_its_arguments_after_the_header() {
        let m = message(&[4, 10, 0, 0, SFCI, 1, 21, 0, 7, 8]);
        let (what, q) = read(&m, false);
        assert_eq!(what, PnHipcMessage::Command);
        assert_eq!((q.version, q.command, q.object), (1, 21, 0));
        // ten words from +8 end at +0x30: 16 bytes after the header
        assert_eq!((q.input, q.input_size), (0x20, 0x10));
    }

    #[test]
    fn a_domain_command_ends_with_its_payload() {
        // type 1, no objects, a payload of 0x14 bytes, object 3
        let m = message(&[4, 14, 0, 0, 0x14_0001, 3, 0, 0, SFCI, 0, 5, 0, 9]);
        let (what, q) = read(&m, true);
        assert_eq!(what, PnHipcMessage::Command);
        assert_eq!((q.domain, q.object, q.command), (true, 3, 5));
        assert_eq!((q.input, q.input_size), (0x30, 4));
        // the same bytes to a session that is no domain: no command where it has to be
        assert_eq!(read(&m, false).0, PnHipcMessage::NoCommand);
    }

    #[test]
    fn buffers_and_handles_are_read_from_their_descriptors() {
        let m = message(&[
            4 | 1 << 16 | 1 << 20 | 1 << 24,
            8 | 3 << 10 | 1 << 31,
            1 | 2 << 1, // a process ID and two copied handles
            0,
            0,
            0x51,
            0x52,
            0x40 << 16 | 0xa << 12 | 5 << 6, // X
            0x1000,
            0x200, // A
            0x2000,
            0xb << 28 | 1 << 24 | 6 << 2,
            0x300, // B
            0x3000,
            0,
            0, // (the data words start here, the command at +0x40)
            SFCI,
            0,
            1,
            0,
            0,
            0,
            0,
            0x4000, // the receive list
            0x80 << 16 | 0xc,
        ]);
        let (what, q) = read(&m, false);
        assert_eq!(what, PnHipcMessage::Command);
        assert_eq!((q.nhandles, q.handles[0], q.handles[1]), (2, 0x51, 0x52));
        let buffer = |addr, size| PnHipcBuffer { addr, size };
        assert_eq!((q.nx, q.x[0]), (1, buffer(0x5a_0000_1000, 0x40)));
        assert_eq!((q.na, q.a[0]), (1, buffer(0x6b_0000_2000, 0x1_0000_0200)));
        assert_eq!((q.nb, q.b[0]), (1, buffer(0x3000, 0x300)));
        assert_eq!((q.nc, q.c[0]), (1, buffer(0xc_0000_4000, 0x80)));
    }

    #[test]
    fn a_message_that_does_not_fit_is_refused_before_it_is_read() {
        let mut m = message(&[4, 0x3ff, 0, 0, SFCI]);
        assert_eq!(read(&m, false).0, PnHipcMessage::TooLong);
        // every count at its most: the descriptors alone go past the end
        m[..12].copy_from_slice(&[0xff; 12]);
        m[0..2].copy_from_slice(&[4, 0]);
        for size in [0, 3, 8, 0x40, 0x100] {
            assert_eq!(read(&m[..size], true).0, PnHipcMessage::TooLong);
        }
    }

    #[test]
    fn the_end_of_a_session_and_of_an_object() {
        assert_eq!(read(&message(&[2, 0]), true).0, PnHipcMessage::Close);
        assert_eq!(read(&message(&[5, 0]), true).0, PnHipcMessage::OtherType);
        let m = message(&[4, 8, 0, 0, 2, 9]);
        let (what, q) = read(&m, true);
        assert_eq!((what, q.object), (PnHipcMessage::CloseObject, 9));
        assert_eq!(read(&m, false).0, PnHipcMessage::NoCommand);
    }

    #[test]
    fn an_answer_without_a_handle_starts_its_words_at_8() {
        let mut m = message(&[4, 8, 0, 0, SFCI, 1, 2, 0]);
        let q = read(&m, false).1;
        assert_eq!(answer(&mut m, &q, &says(0x7c4), &[]), 0);
        assert_eq!((word(&m, 0), word(&m, 4)), (0, (0x100 - 8) / 4));
        let header = [0x10, 0x14, 0x18, 0x1c].map(|at| word(&m, at));
        assert_eq!(header, [SFCO, 1, 0x7c4, 0]);
        assert!(m[0x20..].iter().all(|b| *b == 0));
    }

    #[test]
    fn a_handle_goes_out_in_the_special_header() {
        for (a, special) in [
            (
                PnHipcAnswer {
                    copied: 5,
                    ..says(0)
                },
                1 << 1,
            ),
            (
                PnHipcAnswer {
                    moved: 5,
                    ..says(0)
                },
                1 << 5,
            ),
        ] {
            let mut m = message(&[4, 8, 0, 0, SFCI]);
            let q = read(&m, false).1;
            answer(&mut m, &q, &a, &[]);
            assert_eq!(word(&m, 4), (1 << 31) | ((0x100 - 0x10) / 4));
            assert_eq!((word(&m, 8), word(&m, 12)), (special, 5));
            assert_eq!(word(&m, 0x10), SFCO);
        }
    }

    #[test]
    fn a_domains_new_object_follows_the_output() {
        let mut m = message(&[4, 12, 0, 0, 0x10_0001, 1, 0, 0, SFCI]);
        let q = read(&m, true).1;
        let a = PnHipcAnswer {
            object: 2,
            ..says(0)
        };
        assert_eq!(answer(&mut m, &q, &a, &[1, 2, 3, 4, 5]), 5);
        assert_eq!((word(&m, 0x10), word(&m, 0x20)), (1, SFCO));
        assert_eq!(m[0x30..0x38], [1, 2, 3, 4, 5, 0, 0, 0]);
        assert_eq!(word(&m, 0x38), 2);
    }

    #[test]
    fn an_output_is_cut_to_the_message_and_leaves_room_for_the_object() {
        let mut m = message(&[4, 8, 0, 0, SFCI]);
        m.truncate(0x40);
        let q = read(&m, false).1;
        let a = PnHipcAnswer {
            object: 2,
            ..says(0)
        };
        assert_eq!(answer(&mut m, &q, &a, &[7; 0x100]), 0x1c);
        assert_eq!(word(&m, 0x3c), 2);
    }

    #[test]
    fn each_command_has_a_bit_of_the_set() {
        assert_eq!(pn_hz_hipc_seen_bit(0, 0), 1);
        assert_eq!(pn_hz_hipc_seen_bit(0x100, 0x1_0000), 1);
        assert_ne!(pn_hz_hipc_seen_bit(0, 1), pn_hz_hipc_seen_bit(0, 2));
    }
}

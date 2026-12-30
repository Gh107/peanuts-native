// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The parts of the host's side that need no host. The rest runs against the C in `tests/test_companion_host_old_c.py`.

use super::copy;
use super::memory::Mapping;
use super::page::Pulse;
use super::text::{Text, general, hex, lines, signed, unsigned};
use std::ffi::c_int;

#[test]
fn text_that_does_not_fit_is_cut() {
    let mut text = Text::<8>::of(format_args!("{}-", 123));
    assert_eq!(text.bytes(), b"123-");
    text.push(b"abcdef");
    assert_eq!(text.bytes(), b"123-abc");
    text.push(b"more");
    assert_eq!(text.c_str(), c"123-abc");
    text.clear();
    assert_eq!(text.c_str(), c"");
    assert_eq!(Text::<5>::literal(b"idle").bytes(), b"idle");
}

#[test]
fn numbers_as_the_c_library_reads_them() {
    assert_eq!(unsigned(b"0x10,8", 0), 16);
    assert_eq!(unsigned(b" 010", 0), 8);
    assert_eq!(unsigned(b"-1", 0), u64::MAX);
    assert_eq!(unsigned(b"0100000000000002\"", 16), 0x0100_0000_0000_0002);
    assert_eq!(signed(b"-5"), -5);
    assert_eq!(hex(b"7f-80"), Some((0x7f, &b"-80"[..])));
    assert_eq!(hex(b"0x20\t1"), Some((0x20, &b"\t1"[..])));
    assert_eq!(hex(b"# 1"), None);
    assert_eq!(general(6.022_140_76e23).bytes(), b"6.02214e+23");
    let pieces: Vec<_> = lines(b"abcdef\nx\0y\n", 5).collect();
    assert_eq!(pieces, [&b"abcd"[..], b"ef\n", b"x"]);
}

#[test]
fn a_line_of_the_memory_map() {
    let line = b"7dddfccfe000-7dddfcffe000 rw-p 00000000 00:00 0                          [anon:nxnative guest]\n";
    let m = Mapping::parse(line).unwrap();
    assert_eq!(
        (m.range.from, m.range.to),
        (0x7ddd_fccf_e000, 0x7ddd_fcff_e000)
    );
    assert_eq!(m.protection, b"rw-p");
    assert_eq!(m.name, b"[anon:nxnative guest]");
    let file = Mapping::parse(b"1000-2000 r--p 00001000 fe:01 4711 /data/a b.so").unwrap();
    assert_eq!(file.name, b"/data/a b.so");
    assert_eq!(
        Mapping::parse(b"1000-2000 ---p 00000000 00:00 0\n")
            .unwrap()
            .name,
        b""
    );
    assert!(Mapping::parse(b"nonsense").is_none());
}

#[test]
fn a_pulse_in_one_number() {
    let pulse = |amplitude, ms, respect_system, kind| Pulse {
        amplitude,
        ms,
        respect_system,
        kind,
    };
    assert_eq!(
        pulse(0.5, 30, true, 7).packed(),
        7 << 25 | 1 << 24 | 128 << 16 | 30
    );
    assert_eq!(pulse(0.0, 0, false, -1).packed(), 1 << 16 | 1);
    assert_eq!(
        pulse(2.0, 100_000, false, 99).packed(),
        15 << 25 | 255 << 16 | 65535
    );
}

/// The hook takes only a read's fault of the copy itself.
#[test]
fn a_fault_that_is_not_the_copys() {
    // SAFETY: registers of no code at all.
    let mut context: libc::ucontext_t = unsafe { std::mem::zeroed() };
    let hook = |is_write: c_int, context: *mut libc::ucontext_t| {
        copy::read_fault(std::ptr::null_mut(), is_write, context.cast())
    };
    assert_eq!(hook(0, &mut context), 0);
    assert_eq!(hook(1, &mut context), 0);
    assert_eq!(hook(0, std::ptr::null_mut()), 0);
}

#[test]
fn a_copy_of_every_size() {
    let from: Vec<u8> = (0..400u32).map(|i| (i * 7) as u8).collect();
    for n in 0..=300 {
        let mut to = [0xEE; 301];
        assert!(copy::copy(
            from[n % 17..].as_ptr().addr() as u64,
            &mut to[..n]
        ));
        assert_eq!(to[..n], from[n % 17..][..n]);
        assert!(to[n..].iter().all(|b| *b == 0xEE), "{n} bytes and no more");
    }
}

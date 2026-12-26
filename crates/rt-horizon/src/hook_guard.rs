// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// The rules are based on igawa6's C implementation in engine/host/hle_hooks.c.
//! The hook guard, in a run with an exlaunch-style hook module (`dm.h` `g_hook_pack`): what the module writes into main's code,
//! against what the rewriter changed there.
//!
//! exlaunch writes into main through a writable view (`hle_svc.c` `process_view`): a hook is one word, `b <callback>`, when the
//! callback is within a branch's reach (the normal case: the hook module stands right after the game's modules), else four or five
//! words (`ldr x17, #8; br x17` and the address, after a nop for alignment); the displaced words go to a trampoline, which runs them
//! when the callback calls the original. A code patch writes its own instructions. Here main runs rewritten (`packer/patch_nso.py`),
//! and `main.changed.tsv` lists every text word whose instruction no longer runs as the file has it, with the file's own bytes of
//! those words in `main.orig.bin`. A write meets such a word in three ways:
//! - the word was changed in place (an x18 site's branch to its stub, a cut, a lock acquire made ldaxr, the first word of a moved
//!   sequence): a one-word hook works, as its trampoline runs that word and the stub returns to the word after it; a patch replaces
//!   the rewritten word, as it replaces the file's;
//! - the word still holds the file's instruction but runs from a copy (the middle of a sequence the rewriter moved, a spin wait
//!   after its first pass): what is written there does not run, or only once; logged in red;
//! - a far hook over any changed word: the stub or the copy returns into the hook's own words, which would crash the game; refused,
//!   the words written back.
//!
//! The same lines `peanuts_helper.cpp` (CheckMainTargets) and `peanuts_patches.cpp` draw for a companion's patches.

use std::ffi::{c_char, c_int};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::sync::OnceLock;

use crate::rows::c_bytes;

/// The most characters of a table's line read as one; what is left of a longer line reads as the next.
const LINE_MAX: u64 = 127;
/// The most characters of a build ID.
const BUILD_MAX: usize = 39;
/// The longest run a table can have.
const RUN_MAX: u64 = 1 << 24;

const LDR_X17: u32 = 0x5800_0051; // ldr x17, #8
const BR_X17: u32 = 0xd61f_0220;
const NOP: u32 = 0xd503_201f;

/// A changed run of main's text, and where its file bytes start in main.orig.bin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Run {
    off: u32,
    len: u32,
    pos: u32,
}

/// The rewriter's tables of main.
#[derive(Debug, Default)]
struct Tables {
    runs: Vec<Run>,
    orig: Vec<u8>,
}

/// Read once, at the first view of main; `None` when they are not there or not main's.
static TABLES: OnceLock<Option<Tables>> = OnceLock::new();

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t'..=b'\r')
}

fn skip_space(text: &[u8]) -> &[u8] {
    let n = text.iter().take_while(|&&b| is_space(b)).count();
    &text[n..]
}

/// scanf's `%lx`, and the text after it: white space, a sign and `0x` may come before the digits, and a number that does not fit is
/// the largest.
fn scan_hex(text: &[u8]) -> Option<(u64, &[u8])> {
    let text = skip_space(text);
    let (negative, text) = match text {
        [b'-', rest @ ..] => (true, rest),
        [b'+', rest @ ..] => (false, rest),
        _ => (false, text),
    };
    let text = match text {
        [b'0', b'x' | b'X', digit, ..] if digit.is_ascii_hexdigit() => &text[2..],
        _ => text,
    };
    let digits = text.iter().take_while(|b| b.is_ascii_hexdigit()).count();
    if digits == 0 {
        return None;
    }
    let (number, rest) = text.split_at(digits);
    let value = number.iter().try_fold(0u64, |v, &b| {
        let digit = char::from(b).to_digit(16)?;
        Some(v.checked_mul(16)? + u64::from(digit))
    });
    let value = match value {
        Some(v) if negative => v.wrapping_neg(),
        Some(v) => v,
        None => u64::MAX,
    };
    Some((value, rest))
}

/// The build ID of a `# BUILD_ID <id>` line.
fn scan_build(line: &[u8]) -> Option<&[u8]> {
    let id = skip_space(skip_space(line.strip_prefix(b"#")?).strip_prefix(b"BUILD_ID")?);
    let n = id
        .iter()
        .take(BUILD_MAX)
        .take_while(|&&b| !is_space(b))
        .count();
    (n > 0).then_some(&id[..n])
}

/// The offset and the length of a run's line.
fn scan_run(line: &[u8]) -> Option<(u32, u32)> {
    let (off, rest) = scan_hex(line)?;
    let (len, _) = scan_hex(rest)?;
    // main's text is far below 4 GiB
    (1..=RUN_MAX)
        .contains(&len)
        .then_some((off as u32, len as u32))
}

/// The next line, or the next [`LINE_MAX`] characters of a long one, up to a 0 in it; false at the end of the file.
fn next_line(file: &mut impl BufRead, line: &mut Vec<u8>) -> bool {
    line.clear();
    if file.take(LINE_MAX).read_until(b'\n', line).is_err() || line.is_empty() {
        return false;
    }
    if let Some(end) = line.iter().position(|&b| b == 0) {
        line.truncate(end);
    }
    true
}

/// A path as C has it.
fn path_of(bytes: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::OsStr::from_bytes(bytes).into()
    }
    #[cfg(not(unix))]
    {
        String::from_utf8_lossy(bytes).into_owned().into()
    }
}

/// The file at `path`, when it has exactly `size` bytes.
fn read_exactly(path: &[u8], size: u32) -> Option<Vec<u8>> {
    let file = File::open(path_of(path)).ok()?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size as usize).ok()?;
    file.take(u64::from(size) + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() == size as usize).then_some(bytes)
}

impl Tables {
    fn load(dir: &[u8], build: &[u8], log: &mut impl FnMut(&[&[u8]])) -> Option<Self> {
        let path = [dir, b"/main.changed.tsv"].concat();
        let Ok(file) = File::open(path_of(&path)) else {
            log(&[
                b"[RED] hooks: no ",
                &path,
                b": what a hook module writes into main is not checked",
            ]);
            return None;
        };
        let (mut file, mut line) = (BufReader::new(file), Vec::new());
        let (mut runs, mut id, mut pos) = (Vec::new(), Vec::new(), 0u32);
        while next_line(&mut file, &mut line) {
            if let Some(found) = scan_build(&line) {
                id = found.to_vec();
            } else if let Some((off, len)) = scan_run(&line) {
                runs.try_reserve(1).ok()?;
                runs.push(Run { off, len, pos });
                pos = pos.wrapping_add(len);
            }
        }
        if !id.eq_ignore_ascii_case(build) {
            log(&[
                b"[RED] hooks: ",
                &path,
                b" is for build ",
                &id,
                b", not main's ",
                build,
                b": hooks into main are not checked",
            ]);
            return None;
        }
        let path = [dir, b"/main.orig.bin"].concat();
        let Some(orig) = read_exactly(&path, pos) else {
            log(&[
                b"[RED] hooks: ",
                &path,
                b" is missing or not the size main.changed.tsv says: hooks into main are not checked (build the game again)",
            ]);
            return None;
        };
        Some(Self { runs, orig })
    }

    /// The changed run holding the word at `off`.
    fn run_at(&self, off: u64) -> Option<&Run> {
        // Written out, as partition_point may probe a table that is not in order elsewhere.
        let (mut first, mut last) = (0, self.runs.len());
        while first < last {
            let mid = first.midpoint(last);
            let run = &self.runs[mid];
            if u64::from(run.off) + u64::from(run.len) <= off {
                first = mid + 1;
            } else {
                last = mid;
            }
        }
        self.runs.get(first).filter(|r| u64::from(r.off) <= off)
    }

    /// The file's own word at `off` in `run`; none when main.orig.bin ends inside it.
    fn orig_word(&self, run: &Run, off: u64) -> Option<&[u8]> {
        let start = usize::try_from(u64::from(run.pos) + (off - u64::from(run.off))).ok()?;
        self.orig.get(start..start.checked_add(4)?)
    }
}

/// `ldr x17, #8; br x17`, also after a nop.
fn is_far(w: [u32; 3]) -> bool {
    matches!(w, [LDR_X17, BR_X17, _] | [NOP, LDR_X17, BR_X17])
}

/// C's `%#llx`, which gives 0 no prefix.
fn offset(at: u64) -> String {
    if at == 0 {
        "0".into()
    } else {
        format!("{at:#x}")
    }
}

/// [`pn_hz_hook_guard`] with the tables read and the log's lines given to `log`.
///
/// # Safety
/// `view` has `n` bytes to read and write, `before` `n` to read, and they do not overlap.
unsafe fn guard(
    tables: Option<&Tables>,
    text_end: u64,
    off: u64,
    view: *mut u8,
    before: *const u8,
    n: usize,
    log: &mut impl FnMut(&[&[u8]]),
) -> c_int {
    // No slice over the view: the game's other threads may write there.
    // SAFETY: only called with at + 4 <= n; a [u8; 4] has no alignment.
    let now = |at: usize| unsafe { view.add(at).cast::<[u8; 4]>().read() };
    // SAFETY: as above.
    let was = |at: usize| unsafe { before.add(at).cast::<[u8; 4]>().read() };
    let end = n & !3; // whole words only
    let mut refused: c_int = 0;
    let mut i = 0;
    while i < end {
        if now(i) == was(i) {
            i += 4;
            continue;
        }
        let start = i; // [start, i): words written in one piece
        while i < end && now(i) != was(i) {
            i += 4;
        }
        let words = (i - start) / 4;
        let s = if words == 1 { "" } else { "s" };
        let at = off.wrapping_add(start as u64);
        let place = offset(at);
        if at >= text_end {
            let line = format!("hooks: main+{place}: {words} word{s} of data written");
            log(&[line.as_bytes()]);
            continue;
        }
        let Some(tables) = tables else {
            let line = format!("[RED] hooks: main+{place}: {words} word{s} written, not checked");
            log(&[line.as_bytes()]);
            continue;
        };
        let (mut changed, mut copied) = (0usize, 0usize);
        for k in (start..i).step_by(4) {
            let word_at = off.wrapping_add(k as u64);
            let Some(run) = tables.run_at(word_at) else {
                continue;
            };
            changed += 1;
            // the file's own word, run from a copy
            copied += usize::from(tables.orig_word(run, word_at) == Some(&was(k)[..]));
        }
        let mut first = [0u32; 3];
        for (k, w) in first.iter_mut().enumerate().take(words) {
            *w = u32::from_le_bytes(now(start + 4 * k));
        }
        let line = if changed > 0 && is_far(first) {
            // SAFETY: [start, i) is inside both, which do not overlap.
            unsafe {
                before
                    .add(start)
                    .copy_to_nonoverlapping(view.add(start), i - start)
            };
            refused = refused.wrapping_add(words as c_int);
            format!(
                "[RED] hooks: main+{place} refused: a {words}-word hook over {changed} word(s) the rewriter changed, whose stub or \
                 copy would return into it (main+{place} stays as rewritten)"
            )
        } else if copied > 0 {
            format!(
                "[RED] hooks: main+{place} ({words} word{s}): {copied} run from a copy the rewriter made (a moved sequence or a \
                 spin wait), so what was written there does not run"
            )
        } else if changed > 0 {
            format!(
                "hooks: main+{place} ({words} word{s}): on {changed} word(s) the rewriter changed in place, which keep working \
                 through the rewritten word"
            )
        } else {
            format!("hooks: main+{place} ({words} word{s}) written")
        };
        log(&[line.as_bytes()]);
    }
    refused
}

/// One write per line, so that C's lines do not land in the middle of it.
fn stderr_line(parts: &[&[u8]]) {
    let line = [b"[dm] ", parts.concat().as_slice(), b"\n"].concat();
    let _ = std::io::stderr().write_all(&line);
}

/// What a writable view changed in main at [`off`, `off` + `n`), against the rewriter's tables: `view` holds the words now, `before`
/// what they were. Writes back the far hooks it refuses and returns their words, and logs every piece written. A rest of `n` that is
/// no whole word is not looked at.
///
/// `dir` is the folder main was loaded from and `build` its build ID; its tables are read once, at the first call, and these two
/// count only then. `text_end` is where main's code ends.
///
/// # Safety
/// `dir` and `build` are NULL or C strings. `view` has `n` bytes to read and write, `before` `n` to read, and they do not overlap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_hook_guard(
    dir: *const c_char,
    build: *const c_char,
    text_end: u64,
    off: u64,
    view: *mut u8,
    before: *const u8,
    n: usize,
) -> c_int {
    let log = &mut stderr_line;
    let tables = TABLES.get_or_init(|| {
        // SAFETY: C strings by the contract, read only during this call.
        let (dir, build) = unsafe { (c_bytes(dir), c_bytes(build)) };
        Tables::load(dir, build, log)
    });
    // SAFETY: the contract is the same.
    unsafe { guard(tables.as_ref(), text_end, off, view, before, n, log) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUILD: &str = "00112233445566778899aabbccddeeff";

    /// A folder with main's tables, gone at the end of the test.
    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str, table: Option<&[u8]>, orig: Option<&[u8]>) -> Self {
            let path = std::env::temp_dir().join(format!("pn_hooks_{}_{name}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            for (file, bytes) in [("main.changed.tsv", table), ("main.orig.bin", orig)] {
                if let Some(bytes) = bytes {
                    std::fs::write(path.join(file), bytes).unwrap();
                }
            }
            Self(path)
        }

        fn load(&self) -> (Option<Tables>, String) {
            let mut log = Vec::new();
            let tables = Tables::load(
                self.0.to_str().unwrap().as_bytes(),
                BUILD.as_bytes(),
                &mut |parts: &[&[u8]]| log.extend(parts.concat()),
            );
            (tables, String::from_utf8(log).unwrap())
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn table(rows: &str) -> Vec<u8> {
        format!("# BUILD_ID\t{BUILD}\n{rows}").into_bytes()
    }

    /// A word changed in place at 0x10 and a moved sequence at 0x20..0x2c, whose words in the file are 1, 2, 3 and 4.
    fn tables() -> Tables {
        let run = |off, len, pos| Run { off, len, pos };
        Tables {
            runs: vec![run(0x10, 4, 0), run(0x20, 12, 4)],
            orig: [1u32, 2, 3, 4]
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect(),
        }
    }

    /// Main's first 0x40 bytes of code, as it runs, after `write`: the words refused, the view and the log.
    fn run(
        tables: Option<&Tables>,
        off: u64,
        write: &[(usize, u32)],
    ) -> (c_int, Vec<u32>, Vec<String>) {
        let mut before = [NOP; 20];
        (before[4], before[8]) = (0x1400_0100, 0x1400_0200);
        (before[9], before[10]) = (3, 4);
        let mut view = before;
        for &(at, word) in write {
            view[at / 4] = word;
        }
        let mut log = Vec::new();
        // SAFETY: two arrays of that size.
        let refused = unsafe {
            guard(
                tables,
                0x40,
                off,
                view.as_mut_ptr().cast(),
                before.as_ptr().cast(),
                size_of_val(&view),
                &mut |parts: &[&[u8]]| log.push(String::from_utf8(parts.concat()).unwrap()),
            )
        };
        (refused, view.to_vec(), log)
    }

    #[test]
    fn numbers_as_scanf_reads_them() {
        assert_eq!(scan_hex(b" \t0x1Fz"), Some((0x1f, &b"z"[..])));
        assert_eq!(scan_hex(b"-4 4"), Some((u64::MAX - 3, &b" 4"[..])));
        assert_eq!(scan_hex(b"+0X10+4"), Some((0x10, &b"+4"[..])));
        assert_eq!(scan_hex(b"0xg"), Some((0, &b"xg"[..])));
        assert_eq!(scan_hex(b"-11112222333344445"), Some((u64::MAX, &b""[..])));
        for none in [&b""[..], b"-", b"x1", b"- 1", b"g"] {
            assert_eq!(scan_hex(none), None);
        }
    }

    #[test]
    fn a_line_is_a_build_a_run_or_nothing() {
        assert_eq!(scan_build(b"# BUILD_ID\tab cd\n"), Some(&b"ab"[..]));
        assert_eq!(scan_build(b"#BUILD_IDab"), Some(&b"ab"[..]));
        assert_eq!(
            scan_build(&[&b"# BUILD_ID "[..], &[b'a'; 60]].concat()).map(<[u8]>::len),
            Some(39)
        );
        for none in [&b"# BUILD_ID \n"[..], b" # BUILD_ID a", b"# BUILD", b""] {
            assert_eq!(scan_build(none), None);
        }
        assert_eq!(scan_run(b"0x200\t0x4\n"), Some((0x200, 4)));
        assert_eq!(
            scan_run(b"1234567890 1000000 more"),
            Some((0x3456_7890, 1 << 24))
        );
        for none in [
            &b"200"[..],
            b"200 0",
            b"200 1000001",
            b"200 -4",
            b"# 200 4",
            b"",
        ] {
            assert_eq!(scan_run(none), None);
        }
    }

    #[test]
    fn a_long_line_reads_in_pieces_and_a_line_ends_at_a_0() {
        let mut text = vec![b'x'; 127];
        text.extend(b"40 8\n50 4\0 60\n\0 60 4\n70 4");
        let (mut file, mut line, mut runs) = (&text[..], Vec::new(), Vec::new());
        while next_line(&mut file, &mut line) {
            runs.extend(scan_run(&line));
        }
        assert_eq!(runs, [(0x40, 8), (0x50, 4), (0x70, 4)]);
    }

    #[test]
    fn the_tables_of_main() {
        let rows = table("0x10\t0x4\n# a comment\n0x20\t0xc\n").to_ascii_uppercase();
        let dir = Dir::new("good", Some(&rows), Some(&tables().orig));
        let (read, log) = dir.load();
        let read = read.unwrap();
        assert_eq!(
            (read.runs, read.orig, log.as_str()),
            (tables().runs, tables().orig, "")
        );
    }

    #[test]
    fn tables_that_are_missing_or_not_mains() {
        let rows = table("10 4\n");
        type Case<'a> = (&'a str, [Option<&'a [u8]>; 2], &'a str);
        let cases: [Case; 6] = [
            ("none", [None, None], "[RED] hooks: no "),
            (
                "other",
                [Some(b"# BUILD_ID 99\n"), Some(b"")],
                " is for build 99, not main's 0011",
            ),
            (
                "nameless",
                [Some(b"10 4\n"), Some(b"1234")],
                " is for build , not main's 0011",
            ),
            (
                "orig",
                [Some(&rows), None],
                "main.orig.bin is missing or not the size",
            ),
            (
                "short",
                [Some(&rows), Some(b"123")],
                "main.orig.bin is missing or not the size",
            ),
            (
                "long",
                [Some(&rows), Some(b"12345")],
                "main.orig.bin is missing or not the size",
            ),
        ];
        for (name, [rows, orig], line) in cases {
            let (tables, log) = Dir::new(name, rows, orig).load();
            assert!(tables.is_none() && log.contains(line), "{name}: {log}");
        }
    }

    #[test]
    fn a_far_hook_over_a_changed_word_is_written_back() {
        let t = tables();
        for write in [
            &[(0xc, LDR_X17), (0x10, BR_X17), (0x14, 7)][..],
            &[(0x8, 0), (0xc, LDR_X17), (0x10, BR_X17), (0x14, 7)][..],
        ] {
            // the second has a word before the ldr that is no nop: no far hook
            let (refused, view, log) = run(Some(&t), 0, write);
            if write.len() == 3 {
                assert_eq!(
                    (refused, view[3], view[4], view[5]),
                    (3, NOP, 0x1400_0100, NOP)
                );
                assert!(
                    log[0]
                        .starts_with("[RED] hooks: main+0xc refused: a 3-word hook over 1 word(s)")
                );
            } else {
                assert_eq!((refused, view[4]), (0, BR_X17));
            }
            assert_eq!(log.len(), 1);
        }
        let aligned = [(0x20, NOP), (0x24, LDR_X17), (0x28, BR_X17)];
        assert_eq!(run(Some(&t), 0, &aligned).0, 3);
        let free = [(0x30, LDR_X17), (0x34, BR_X17)];
        let (refused, view, log) = run(Some(&t), 0, &free);
        assert_eq!((refused, view[12]), (0, LDR_X17));
        assert_eq!(log, ["hooks: main+0x30 (2 words) written"]);
    }

    #[test]
    fn other_writes_stay_and_are_named() {
        let writes = [(0x0, 1), (0x10, 2), (0x24, 5), (0x40, 6), (0x44, 7)];
        let (refused, view, log) = run(Some(&tables()), 0, &writes);
        assert_eq!(
            (refused, view[0], view[4], view[9], view[17]),
            (0, 1, 2, 5, 7)
        );
        assert_eq!(
            log,
            [
                "hooks: main+0 (1 word) written",
                "hooks: main+0x10 (1 word): on 1 word(s) the rewriter changed in place, which keep working through the rewritten word",
                "[RED] hooks: main+0x24 (1 word): 1 run from a copy the rewriter made (a moved sequence or a spin wait), so what was \
                 written there does not run",
                "hooks: main+0x40: 2 words of data written",
            ]
        );
    }

    #[test]
    fn without_tables_nothing_is_checked() {
        let (refused, view, log) = run(None, 0, &[(0x10, LDR_X17), (0x14, BR_X17), (0x40, 1)]);
        assert_eq!((refused, view[4]), (0, LDR_X17));
        assert_eq!(
            log,
            [
                "[RED] hooks: main+0x10: 2 words written, not checked",
                "hooks: main+0x40: 1 word of data written",
            ]
        );
    }

    #[test]
    fn a_word_past_the_files_bytes_is_no_copy() {
        // a run of 6 bytes ends inside its second word, and runs of over 4 GiB in all place the last past the bytes there are
        for (len, pos) in [(6, 0), (8, u32::MAX - 3)] {
            let t = Tables {
                runs: vec![Run {
                    off: 0x24,
                    len,
                    pos,
                }],
                orig: vec![3, 0, 0, 0, 4, 0],
            };
            let (_, _, log) = run(Some(&t), 0, &[(0x28, 9)]);
            assert!(log[0].contains("changed in place"), "{log:?}");
        }
    }

    #[test]
    fn a_rest_that_is_no_word_is_left_alone() {
        let (mut view, before) = ([1u8; 7], [0u8; 7]);
        let mut lines = 0;
        // SAFETY: two arrays of 7 bytes.
        let refused = unsafe {
            guard(
                None,
                0,
                0,
                view.as_mut_ptr(),
                before.as_ptr(),
                7,
                &mut |_: &[&[u8]]| lines += 1,
            )
        };
        assert_eq!((refused, lines), (0, 1));
    }
}

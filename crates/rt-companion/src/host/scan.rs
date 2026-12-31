// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The scanner that finds a value's place in the game's memory. `$HOME/peanuts/scan.txt` holds one command; a changed file runs
//! it on a thread of its own (never the presenting one) over the guest block and the modules' data. The candidates keep their
//! last value, so the next command can compare against it:
//!
//! - `new <type> <value>`: every address that holds the value (types u8 u16 u32 u64 s32 f32)
//! - `next <op> <value>`: keeps the candidates whose value now is `<op>` value, one of = != < >
//! - `changed` | `unchanged` | `inc` | `dec`: keeps candidates by how their value moved since the last command
//! - `ptr <hex address> [range]`: every 8-byte value in [address - range, address] (0x400 by default): who points at a found
//!   object; hits in a module are static roots
//! - `clear`
//!
//! The results are the snapshot's scan= line and up to 10 cand lines, and `$HOME/peanuts/scan-out.txt` (up to 5000 lines,
//! `<address> <module+offset or -> <value>`).

use super::c;
use super::memory::{GUEST, Mapping, Range, describe, each_mapping};
use super::text::{Text, find, float, general, is_space, lines, signed, unsigned};
use crate::file_revision::{Revision, changed};
use rt_config::log::Hex;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Mutex, MutexGuard, PoisonError, TryLockError};

const MOST_CANDIDATES: usize = 4 << 20;
const MOST_RANGES: usize = 512;
const CHUNK: usize = 1 << 20;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    U8,
    U16,
    U64,
    S32,
    F32,
    /// and everything unknown
    U32,
}

impl Kind {
    fn of(name: &[u8]) -> Self {
        match name {
            b"u8" => Self::U8,
            b"u16" => Self::U16,
            b"u64" => Self::U64,
            b"s32" => Self::S32,
            b"f32" => Self::F32,
            _ => Self::U32,
        }
    }

    fn size(self) -> usize {
        match self {
            Self::U8 => 1,
            Self::U16 => 2,
            Self::U64 => 8,
            _ => 4,
        }
    }

    fn load(self, at: &[u8]) -> u64 {
        let mut value = [0; 8];
        value[..self.size()].copy_from_slice(&at[..self.size()]);
        u64::from_le_bytes(value)
    }

    fn parse(self, text: &[u8]) -> u64 {
        match self {
            Self::F32 => float(text).to_bits().into(),
            Self::S32 => u64::from(signed(text) as u32),
            _ => unsigned(text, 0),
        }
    }

    /// `op` is `=`, `!=`, `<`, and anything else is `>`.
    fn holds(self, now: u64, op: &[u8], want: u64) -> bool {
        fn by<T: PartialOrd>(a: T, op: &[u8], b: T, equal: bool) -> bool {
            match op {
                b"=" => equal,
                b"!=" => !equal,
                b"<" => a < b,
                _ => a > b,
            }
        }
        match self {
            Self::F32 => {
                let (a, b) = (f32::from_bits(now as u32), f32::from_bits(want as u32));
                let (off, tolerance) = ((a - b).abs(), b.abs() * 1e-4 + 1e-3);
                match op {
                    b"!=" => off > tolerance, // (neither for a value that is no number)
                    _ => by(a, op, b, off <= tolerance),
                }
            }
            Self::S32 => by(now as i32, op, want as i32, now as i32 == want as i32),
            _ => by(now, op, want, now == want),
        }
    }
}

#[derive(Clone, Copy)]
struct Candidate {
    at: u64,
    last: u64,
}

struct Scan {
    candidates: Vec<Candidate>,
    kind: Kind,
    state: Text<96>,
    lines: [Text<96>; 10],
    n: usize,
}

static SCAN: Mutex<Scan> = Mutex::new(Scan {
    candidates: Vec::new(),
    kind: Kind::U32,
    state: Text::literal(b"idle"),
    lines: [Text::new(); 10],
    n: 0,
});
/// A command runs. It is cleared after the scan's lock is free again.
static BUSY: AtomicBool = AtomicBool::new(false);

fn scan() -> MutexGuard<'static, Scan> {
    SCAN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The guest block's writable memory and the modules.
fn ranges() -> Vec<Range> {
    let mut ranges = Vec::new();
    each_mapping(|line| {
        if let Some(m) = Mapping::parse(line)
            && m.protection.starts_with(b"rw")
            && find(line, GUEST).is_some()
        {
            ranges.push(m.range);
        }
    });
    let of_the_pack = c::modules().filter(|m| m.is_loaded() && !m.is_nro());
    ranges.extend(of_the_pack.map(|m| Range {
        from: m.base(),
        to: m.end(),
    }));
    ranges.truncate(MOST_RANGES);
    ranges
}

impl Scan {
    /// Every aligned place that holds a value `is` says yes to.
    fn find(&mut self, command: &Text<128>, kind: Kind, is: impl Fn(u64) -> bool) {
        let ranges = ranges();
        self.candidates.clear();
        // room for all of them at once: the pages come with the finds
        let room = self.candidates.try_reserve_exact(MOST_CANDIDATES).is_ok();
        let mut chunk = vec![0; CHUNK];
        let mut scanned = 0;
        for range in ranges.iter().take(if room { ranges.len() } else { 0 }) {
            for at in (range.from..range.to).step_by(CHUNK) {
                if self.candidates.len() == MOST_CANDIDATES {
                    break;
                }
                let part = &mut chunk[..(range.to - at).min(CHUNK as u64) as usize];
                if !c::kernel_read(at, part) {
                    continue; // a guard or reserved page
                }
                scanned += part.len() as u64;
                let values = part.chunks_exact(kind.size()).map(|v| kind.load(v));
                let hits = (at..)
                    .step_by(kind.size())
                    .zip(values)
                    .filter(|(_, v)| is(*v))
                    .map(|(at, last)| Candidate { at, last })
                    .take(MOST_CANDIDATES - self.candidates.len());
                self.candidates.extend(hits);
            }
        }
        self.state = after(command);
        self.state.add(format_args!(
            ": {} candidates ({} MiB in {} ranges)",
            self.candidates.len(),
            scanned >> 20,
            ranges.len()
        ));
    }

    /// Keeps the candidates `is` says yes to, by their value now and the last one.
    fn filter(&mut self, command: &Text<128>, is: impl Fn(u64, u64) -> bool) {
        let kind = self.kind;
        self.candidates.retain_mut(|c| {
            let mut raw = [0; 8];
            if !c::kernel_read(c.at, &mut raw[..kind.size()]) {
                return false;
            }
            let now = kind.load(&raw);
            is(now, std::mem::replace(&mut c.last, now))
        });
        self.state = after(command);
        self.state
            .add(format_args!(": {} candidates", self.candidates.len()));
    }

    fn report(&mut self, path: &Path) {
        let mut file = File::create(path).ok().map(BufWriter::new);
        self.n = 0;
        for candidate in self.candidates.iter().take(5000) {
            let mut line = Text::of(format_args!("{} ", Hex(candidate.at)));
            line.push(describe(candidate.at).bytes());
            if self.kind == Kind::F32 {
                let value = f32::from_bits(candidate.last as u32);
                line.push(b" ");
                line.push(general(value.into()).bytes());
            } else {
                line.add(format_args!(" {}", candidate.last));
            }
            if let Some(file) = &mut file {
                let _ = file.write_all(line.bytes()).and(file.write_all(b"\n"));
            }
            if let Some(to) = self.lines.get_mut(self.n) {
                *to = line;
                self.n += 1;
            }
        }
        if let Some(mut file) = file {
            let state = [b"# ", self.state.bytes(), b"\n"].concat();
            let _ = file.write_all(&state).and(file.flush());
        }
    }

    fn run(&mut self, command: &Text<128>) {
        let mut rest = command.bytes();
        let (what, second, third) = (
            word(&mut rest, 15),
            word(&mut rest, 31),
            word(&mut rest, 31),
        );
        let (has_second, has_third) = (!second.is_empty(), !third.is_empty());
        match what {
            b"new" if has_third => {
                self.kind = Kind::of(second);
                let (kind, want) = (self.kind, self.kind.parse(third));
                self.find(command, kind, |v| kind.holds(v, b"=", want));
            }
            b"next" if has_third => {
                let (kind, want) = (self.kind, self.kind.parse(third));
                self.filter(command, |now, _| kind.holds(now, second, want));
            }
            b"changed" => self.filter(command, |now, last| now != last),
            b"unchanged" => self.filter(command, |now, last| now == last),
            b"inc" | b"dec" => {
                let (kind, op) = (self.kind, if what == b"inc" { b">" } else { b"<" });
                self.filter(command, |now, last| kind.holds(now, op, last));
            }
            b"ptr" if has_second => {
                let to = unsigned(second, 16);
                let range = if has_third { unsigned(third, 0) } else { 0x400 };
                self.kind = Kind::U64;
                let from = to.wrapping_sub(range);
                self.find(command, Kind::U64, |v| v >= from && v <= to);
            }
            b"clear" => {
                self.candidates.clear();
                self.state = Text::from_bytes(b"idle");
            }
            _ => {
                self.state = Text::from_bytes(b"unknown command: ");
                self.state.push(command.bytes());
            }
        }
    }
}

/// A state starts with its command.
fn after(command: &Text<128>) -> Text<96> {
    Text::from_bytes(command.bytes())
}

/// The next word, as `sscanf` reads `%<most>s`: what is over goes to the next one.
fn word<'a>(rest: &mut &'a [u8], most: usize) -> &'a [u8] {
    let gap = rest.iter().take_while(|b| is_space(b)).count();
    let text = &rest[gap..];
    let n = text.iter().take(most).take_while(|b| !is_space(b)).count();
    let (word, after) = text.split_at(n);
    *rest = after;
    word
}

/// The command file as the presenting thread last saw it.
pub struct Command {
    revision: Option<Revision>,
    /// What the snapshot says while the command runs and its lock is taken.
    running: Text<96>,
}

impl Command {
    pub const fn new() -> Self {
        Self {
            revision: None,
            running: Text::new(),
        }
    }

    fn pending(&mut self, path: &Path) -> Option<(Revision, Text<128>)> {
        let (revision, file) = changed(path, &mut self.revision).ok()??;
        let line = lines(&file, 128).next().unwrap_or_default();
        let line = line.split(|b| matches!(b, b'\r' | b'\n')).next();
        let command = Text::<128>::from_bytes(line.unwrap_or_default());
        if command.bytes().is_empty() {
            self.revision = Some(revision);
            return None;
        }
        Some((revision, command))
    }

    /// Starts the command of a changed file, one at a time.
    pub fn poll(&mut self, path: &Path, out: &'static Path) {
        if BUSY.load(SeqCst) {
            return;
        }
        let Some((revision, command)) = self.pending(path) else {
            return;
        };
        BUSY.store(true, SeqCst);
        self.running = after(&command);
        self.running.push(b": running");
        scan().state = self.running; // (nobody holds it: not busy)
        let run = move || {
            let mut scan = scan();
            scan.run(&command);
            scan.report(out);
            drop(scan);
            BUSY.store(false, SeqCst);
        };
        if std::thread::Builder::new().spawn(run).is_err() {
            BUSY.store(false, SeqCst);
            scan().state = Text::from_bytes(b"thread failed");
        } else {
            self.revision = Some(revision);
        }
    }

    /// The snapshot's lines. A running scan keeps its own until it is done.
    pub fn show<const N: usize>(&self, out: &mut Text<N>) {
        let scan = match SCAN.try_lock() {
            Ok(scan) => Some(scan),
            Err(TryLockError::Poisoned(scan)) => Some(scan.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        };
        out.push(b"scan=");
        out.push(scan.as_ref().map_or(&self.running, |s| &s.state).bytes());
        out.push(b"\n");
        let candidates = scan.iter().flat_map(|s| s.lines[..s.n].iter());
        for (i, line) in candidates.enumerate() {
            out.add(format_args!("cand{i}="));
            out.push(line.bytes());
            out.push(b"\n");
        }
    }
}

#[test]
fn empty_commands_are_consumed_without_starting_a_scan() {
    let path = std::env::temp_dir().join(format!("pn-empty-scan-{}", std::process::id()));
    let mut command = Command::new();
    for contents in [b"".as_slice(), b"\r\ninc", b"\0dec"] {
        std::fs::write(&path, contents).unwrap();
        assert!(command.pending(&path).is_none());
        assert!(changed(&path, &mut command.revision).unwrap().is_none());
    }
    std::fs::write(&path, b"inc").unwrap();
    assert_eq!(command.pending(&path).unwrap().1.bytes(), b"inc");
    assert!(command.pending(&path).is_some()); // worker did not start
    std::fs::remove_file(path).unwrap();
}

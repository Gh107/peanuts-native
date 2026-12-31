// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Live values of the running game by pointer chains a text file names: `$HOME/peanuts/chains.tsv` (HOME is the app's files
//! folder, as nxlaunch sets it), one value a line:
//!
//! `<name> <TAB> <type> <TAB> <module>+0x<offset>[,0x<offset>...]`
//!
//! The first element is a module's base plus an offset (no read); every later one reads a 64-bit pointer at the address so far
//! and adds its offset (a DSMod package's convention: three dereferences take four elements). The module "abs" is the address
//! 0 (an address a scan found, for this run only). Types: u8 u16 u32 u64 s8 s16 s32 s64 f32 f64 str (up to 63 bytes). Lines
//! that start with # are comments. The file is read again when it changes: a new chain is an adb push away.

use super::c;
use super::text::{Text, general, is_space, lines, unsigned, until_nul};
use crate::file_revision::{Revision, changed};
use rt_config::log::Hex;
use std::fmt::Write;
use std::path::Path;

const MOST_CHAINS: usize = 64;
const MOST_ELEMENTS: usize = 8;

#[derive(Clone, Copy)]
struct Chain {
    name: Text<32>,
    kind: Text<8>,
    module: Text<16>,
    offsets: [u64; MOST_ELEMENTS],
    n: usize,
    /// It starts with "?" when the chain fails.
    value: Text<72>,
}

impl Chain {
    const EMPTY: Self = Self {
        name: Text::new(),
        kind: Text::new(),
        module: Text::new(),
        offsets: [0; MOST_ELEMENTS],
        n: 0,
        value: Text::new(),
    };

    fn parse(line: &[u8]) -> Option<Self> {
        let mut rest = line;
        let name = field(&mut rest, 31, |b| *b != b'\t')?;
        let kind = field(&mut rest, 7, |b| *b != b'\t')?;
        let spec = field(&mut rest, 255, |b| !matches!(b, b'\r' | b'\n'))?;
        let plus = spec.iter().position(|b| *b == b'+').filter(|at| *at < 16)?;
        let mut chain = Self {
            name: Text::from_bytes(name),
            kind: Text::from_bytes(kind),
            module: Text::from_bytes(&spec[..plus]),
            value: Text::from_bytes(b"?"),
            ..Self::EMPTY
        };
        let offsets = spec[plus + 1..].split(|b| *b == b',');
        for (to, offset) in chain.offsets.iter_mut().zip(offsets) {
            *to = unsigned(offset, 0);
            chain.n += 1;
        }
        Some(chain)
    }

    fn read(&mut self) {
        self.value.clear();
        if let Err(why) = self.follow() {
            self.value = why;
        }
    }

    /// Writes the value, or says why there is none.
    fn follow(&mut self) -> Result<(), Text<72>> {
        let mut at = if self.module.bytes() == b"abs" {
            self.offsets[0]
        } else {
            let Some(module) = c::module(self.module.bytes()) else {
                let mut why = Text::from_bytes(b"?no module ");
                why.push(self.module.bytes());
                return Err(why);
            };
            module.base().wrapping_add(self.offsets[0])
        };
        let unread = |at| Text::of(format_args!("?read {}", Hex(at)));
        for offset in &self.offsets[1..self.n] {
            let mut pointer = [0; 8];
            if !c::kernel_read(at, &mut pointer) {
                return Err(unread(at));
            }
            at = u64::from_ne_bytes(pointer).wrapping_add(*offset);
        }
        let is_text = self.kind.bytes() == b"str";
        let size = match self.kind.bytes() {
            b"u8" | b"s8" => 1,
            b"u16" | b"s16" => 2,
            b"u32" | b"s32" | b"f32" => 4,
            b"str" => 63,
            _ => 8,
        };
        let mut raw = [0; 64];
        // a text may end before a page does: again, shorter
        if !c::kernel_read(at, &mut raw[..size]) && !(is_text && c::kernel_read(at, &mut raw[..16]))
        {
            return Err(unread(at));
        }
        let number: [u8; 8] = std::array::from_fn(|i| raw[i]);
        let number = u64::from_le_bytes(number);
        let value = &mut self.value;
        let _ = match self.kind.bytes() {
            b"u8" | b"u16" | b"u32" | b"u64" => write!(value, "{number}"),
            b"s8" => write!(value, "{}", number as i8),
            b"s16" => write!(value, "{}", number as i16),
            b"s32" => write!(value, "{}", number as i32),
            b"s64" => write!(value, "{}", number as i64),
            b"f32" => {
                value.push(general(f32::from_bits(number as u32).into()).bytes());
                Ok(())
            }
            b"f64" => {
                value.push(general(f64::from_bits(number)).bytes());
                Ok(())
            }
            b"str" => {
                raw.iter_mut()
                    .filter(|b| matches!(b, b'\n' | b'\r'))
                    .for_each(|b| *b = b' ');
                value.push(until_nul(&raw));
                Ok(())
            }
            other => {
                value.push(b"?type ");
                value.push(other);
                Ok(())
            }
        };
        Ok(())
    }
}

/// One field of a chain's line, as `sscanf` reads `%<most>[...]` and a tab after it: at least one byte, then any white space.
fn field<'a>(rest: &mut &'a [u8], most: usize, take: impl Fn(&u8) -> bool) -> Option<&'a [u8]> {
    let n = rest.iter().take(most).take_while(|b| take(b)).count();
    let (field, after) = rest.split_at(n);
    let gap = after.iter().take_while(|b| is_space(b)).count();
    *rest = &after[gap..];
    (n != 0).then_some(field)
}

pub struct Chains {
    list: [Chain; MOST_CHAINS],
    n: usize,
    /// The file's state, for the snapshot.
    pub state: Text<64>,
    revision: Option<Revision>,
}

impl Chains {
    pub const fn new() -> Self {
        Self {
            list: [Chain::EMPTY; MOST_CHAINS],
            n: 0,
            state: Text::literal(b"none"),
            revision: None,
        }
    }

    /// Reads the file again when it changed.
    pub fn load(&mut self, path: &Path) {
        let (revision, file) = match changed(path, &mut self.revision) {
            Ok(Some(update)) => update,
            Ok(None) => return,
            Err(e) => {
                if e.kind() == std::io::ErrorKind::NotFound {
                    self.n = 0;
                    self.state = Text::from_bytes(b"missing");
                } else {
                    self.state = Text::from_bytes(b"unreadable");
                }
                return;
            }
        };
        self.n = 0;
        let mut bad = 0;
        for line in lines(&file, 512) {
            if matches!(line.first(), Some(b'#' | b'\n' | b'\r')) {
                continue;
            }
            match Chain::parse(line) {
                Some(chain) => {
                    self.list[self.n] = chain;
                    self.n += 1;
                    if self.n == MOST_CHAINS {
                        break;
                    }
                }
                None => bad += 1,
            }
        }
        self.revision = Some(revision);
        self.state = Text::of(format_args!("{} chains", self.n));
        if bad != 0 {
            self.state.add(format_args!(", {bad} bad lines"));
        }
    }

    pub fn read(&mut self) {
        self.list[..self.n].iter_mut().for_each(Chain::read);
    }

    /// The names and values.
    pub fn values(&self) -> impl Iterator<Item = (&[u8], &[u8])> {
        let chains = self.list[..self.n].iter();
        chains.map(|c| (c.name.bytes(), c.value.bytes()))
    }
}

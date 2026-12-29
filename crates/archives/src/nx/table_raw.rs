// SPDX-License-Identifier: GPL-3.0-only
//! Build both direct index layouts from the borrowed RomFS metadata. No node
//! or name allocations. Only the table offsets of children need sorting.
/// A name a path can hold, and no longer than a RomFS path may be. A loop: `contains` leaves a call into `core`, which the importer has not
pub(crate) fn name_ok(n: &[u8]) -> bool {
    !n.is_empty()
        && n.len() <= 0x300
        && n.iter().all(|&b| !matches!(b, 0 | b'/'))
        && n != b"."
        && n != b".."
}

// Prepare keeps offsets separate. The host stores them in the first word
// of each file. Both representations are written during the same BFS.
pub(crate) trait Entry {
    fn set_name(&mut self, at: u32, len: u16, dir: bool);
    fn set_file(&mut self, size: u64, off: u64, offsets: &mut [u64], k: usize) -> Option<()>;
    fn set_children(&mut self, first: u64, count: u64);
}

/// Only read inside the file, even for a request spanning EOF. Return a
/// section-relative position. The host requires a full read, Prepare accepts
/// a short read. Neither caller can wrap the offset into the previous file.
pub(crate) fn range(start: u64, size: u64, off: u64, want: usize) -> Option<(u64, usize)> {
    if off >= size || want == 0 {
        return Some((start, 0));
    }
    let n = (size - off).min(want as u64);
    let at = start.checked_add(off)?;
    at.checked_add(n)?;
    Some((at, n as usize))
}

use core::ffi::CStr;

type Result<T> = core::result::Result<T, &'static CStr>;
const BAD: &CStr = c"RomFS table out of range";
const LONG: &CStr = c"RomFS has too many entries";
const DIR: u32 = 1 << 31; // table sizes are limited to 512 MiB
const END: u32 = u32::MAX;

fn word(b: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(
        *b.get(at..).and_then(|s| s.first_chunk()).ok_or(BAD)?,
    ))
}
fn wide(b: &[u8], at: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(
        *b.get(at..).and_then(|s| s.first_chunk()).ok_or(BAD)?,
    ))
}

#[repr(C)]
pub struct Layout {
    pub dm: u64,
    pub dms: u64,
    pub fm: u64,
    pub fms: u64,
    pub data: u64,
    pub end: u64,
}

impl Layout {
    pub fn parse(header: &[u8], start: u64, end: u64) -> Result<Self> {
        if wide(header, 0)? != 0x50 {
            return Err(c"section has no RomFS header (wrong key or base?)");
        }
        let at = |k| {
            start
                .checked_add(wide(header, k)?)
                .filter(|&p| p <= end)
                .ok_or(BAD)
        };
        let l = Self {
            dm: at(0x18)?,
            dms: wide(header, 0x20)?,
            fm: at(0x38)?,
            fms: wide(header, 0x40)?,
            data: at(0x48)?,
            end,
        };
        if l.dms > 512 << 20 || l.fms > 512 << 20 || l.dms > end || l.fms > end {
            return Err(c"RomFS tables too large");
        }
        if l.dms > end - l.dm || l.fms > end - l.fm {
            return Err(BAD);
        }
        Ok(l)
    }
}

pub struct Tables<'a> {
    pub dm: &'a [u8],
    pub fm: &'a [u8],
    pub layout: &'a Layout,
}

#[derive(Default)]
pub struct Plan {
    pub entries: usize,
    pub names: usize,
    pub width: usize,
}

impl Tables<'_> {
    fn record(&self, key: u32) -> Result<(&[u8], &[u8])> {
        let (table, header, error) = if key & DIR != 0 {
            (self.dm, 0x18, c"RomFS directory entry out of range")
        } else {
            (self.fm, 0x20, c"RomFS file entry out of range")
        };
        let (head, tail) = table
            .get((key & !DIR) as usize..)
            .and_then(|b| b.split_at_checked(header))
            .ok_or(error)?;
        let name = tail
            .get(..word(head, header - 4)? as usize)
            .ok_or(c"RomFS name out of range")?;
        Ok((head, name))
    }

    fn filespec(&self, h: &[u8]) -> Result<(u64, u64)> {
        let off = self.layout.data.checked_add(wide(h, 8)?).ok_or(BAD)?;
        let size = wide(h, 16)?;
        if off > self.layout.end || size > self.layout.end - off {
            return Err(c"RomFS file entry out of range");
        }
        Ok((off, size))
    }

    // The decreasing record budgets bound sibling loops and repeated subtrees.
    // The root has no name. Validate ranges before allocating the output.
    pub fn plan(&self) -> Result<Plan> {
        let mut plan = Plan {
            entries: 1,
            ..Plan::default()
        };
        let mut budget = (self.dm.len() / 0x18, self.fm.len() / 0x20);
        self.count(DIR, 0, &mut budget, &mut plan)?;
        Ok(plan)
    }

    fn count(
        &self,
        dir: u32,
        depth: u32,
        budget: &mut (usize, usize),
        plan: &mut Plan,
    ) -> Result<()> {
        if depth > 64 {
            return Err(c"RomFS too deep");
        }
        budget.0 = budget
            .0
            .checked_sub(1)
            .ok_or(c"RomFS has more directories than its table holds")?;
        let (h, _) = self.record(dir)?;
        let mut width = 0;
        for (tag, mut pos) in [(DIR, word(h, 8)?), (0, word(h, 12)?)] {
            while pos != END {
                if pos & DIR != 0 {
                    return Err(BAD);
                }
                let key = tag | pos;
                let (child, name) = self.record(key)?;
                if !name_ok(name) {
                    return Err(c"RomFS contains an invalid entry name");
                }
                plan.entries += 1;
                plan.names += name.len();
                if plan.names > u32::MAX as usize {
                    return Err(LONG);
                }
                width += 1;
                if tag == DIR {
                    self.count(key, depth + 1, budget, plan)?;
                } else {
                    budget.1 = budget
                        .1
                        .checked_sub(1)
                        .ok_or(c"RomFS has more files than its table holds")?;
                    self.filespec(child)?;
                }
                pos = word(child, 4)?;
            }
        }
        plan.width = plan.width.max(width);
        Ok(())
    }

    // Stable merge of offsets. The standalone importer links only a bare
    // object. Library sort would pull in panic handlers from the Rust runtime.
    fn sort(&self, keys: &mut [u32], temp: &mut [u32]) -> Result<()> {
        if keys.len() < 2 {
            return Ok(());
        }
        let n = keys.len();
        let (lo, hi) = keys.split_at_mut_checked(n / 2).ok_or(BAD)?;
        self.sort(lo, temp)?;
        self.sort(hi, temp)?;
        let name = |k: &u32| self.record(*k).map(|(_, s)| s);
        if name(lo.last().ok_or(BAD)?)? < name(hi.first().ok_or(BAD)?)? {
            return Ok(());
        }
        let (mut a, mut b) = (lo.iter().peekable(), hi.iter().peekable());
        let out = temp.get_mut(..n).ok_or(BAD)?;
        for slot in out.iter_mut() {
            let item = match (a.peek(), b.peek()) {
                (Some(x), Some(y)) => match name(x)?.cmp(name(y)?) {
                    core::cmp::Ordering::Equal => return Err(c"repeated name in RomFS"),
                    core::cmp::Ordering::Less => a.next(),
                    core::cmp::Ordering::Greater => b.next(),
                },
                _ => a.next().or_else(|| b.next()),
            };
            *slot = *item.ok_or(BAD)?;
        }
        for (dst, src) in keys.iter_mut().zip(out) {
            *dst = *src;
        }
        Ok(())
    }

    /// The sorted offsets of all children double as the breadth-first queue.
    pub fn fill(
        &self,
        entries: &mut [impl Entry],
        offsets: &mut [u64],
        mut names: &mut [u8],
        scratch: &mut [u32],
    ) -> Result<()> {
        let (keys, temp) = scratch.split_at_mut_checked(entries.len()).ok_or(BAD)?;
        *keys.first_mut().ok_or(BAD)? = DIR;
        entries.first_mut().ok_or(BAD)?.set_name(0, 0, true);
        let mut tail = 1;
        let mut at = 0;
        for i in 0..entries.len() {
            let key = *keys.get(i).ok_or(BAD)?;
            if key & DIR == 0 {
                continue;
            }
            let (h, _) = self.record(key)?;
            let first = tail;
            for (tag, mut pos) in [(DIR, word(h, 8)?), (0, word(h, 12)?)] {
                while pos != END {
                    let child = tag | pos;
                    *keys.get_mut(tail).ok_or(BAD)? = child;
                    tail += 1;
                    pos = word(self.record(child)?.0, 4)?;
                }
            }
            let children = keys.get_mut(first..tail).ok_or(BAD)?;
            self.sort(children, temp)?;
            entries
                .get_mut(i)
                .ok_or(BAD)?
                .set_children(first as u64, children.len() as u64);
            for (j, &child) in children.iter().enumerate() {
                let (head, name) = self.record(child)?;
                let k = first + j;
                let e = entries.get_mut(k).ok_or(BAD)?;
                let (dst, rest) = names.split_at_mut_checked(name.len()).ok_or(BAD)?;
                for (b, &v) in dst.iter_mut().zip(name) {
                    *b = v;
                }
                names = rest;
                e.set_name(at, name.len() as u16, child & DIR != 0);
                at += name.len() as u32;
                if child & DIR == 0 {
                    let (off, size) = self.filespec(head)?;
                    e.set_file(size, off, offsets, k).ok_or(BAD)?;
                }
            }
        }
        if tail != entries.len() || !names.is_empty() {
            return Err(BAD);
        }
        Ok(())
    }
}

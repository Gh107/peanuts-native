// SPDX-License-Identifier: GPL-3.0-only
//! Resolve a direct manifest against the titles in the opened files.
//! The importer links this module with only core, without a panic runtime.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Base,
    Update,
    Addon,
}

#[derive(Clone, Copy)]
pub struct Record<'a, T> {
    pub item: T,
    pub kind: Kind,
    pub title: u64,
    pub app: u64,
    pub version: u32,
    pub content: &'a [u8],
}

/// A title with data beats a placeholder, then the newest version wins.
pub fn addon_rank(content: &[u8], version: u32) -> (bool, u32) {
    (!content.is_empty(), version)
}

impl<T> Record<'_, T> {
    pub fn better_addon_than(&self, old: &Self) -> bool {
        self.kind == Kind::Addon
            && self.app == old.app
            && self.title == old.title
            && addon_rank(self.content, self.version) > addon_rank(old.content, old.version)
    }
}

pub struct Choice<T> {
    pub base: Option<T>,
    pub update: Option<T>,
    pub addon: Option<T>,
}

pub enum Error<T> {
    Invalid,
    WrongApp(T, u64),
    Ambiguous,
    Missing,
    Changed,
}

pub(crate) fn number(bytes: &[u8], radix: u64) -> Option<u64> {
    if bytes.is_empty() {
        return None;
    }
    let mut n = 0u64;
    for &byte in bytes {
        let digit = match byte {
            b'0'..=b'9' => byte - b'0',
            b'A'..=b'F' if radix == 16 => byte - b'A' + 10,
            _ => return None,
        };
        n = n.checked_mul(radix)?.checked_add(digit as u64)?;
    }
    Some(n)
}

/// Program: application/version/base ID/update ID. DLC: application/version/title/data ID.
struct Pick<'a> {
    app: u64,
    version: u32,
    first: &'a [u8],
    second: &'a [u8],
}

impl<'a> Pick<'a> {
    fn parse(s: &'a [u8]) -> Option<Self> {
        let mut parts = s.split(|&b| b == b'/');
        let id = parts.next()?;
        let app = number(id, 16)?;
        let version = u32::try_from(number(parts.next()?, 10)?).ok()?;
        let first = parts.next()?;
        let second = parts.next()?;
        if id.len() != 16 || app == 0 || parts.next().is_some() {
            return None;
        }
        Some(Self {
            app,
            version,
            first,
            second,
        })
    }
}

/// An explicit application can share a container with other applications.
/// Old path-only requests retain their handling of unrelated titles.
pub fn choose<'a, T: Copy>(
    records: impl Iterator<Item = Record<'a, T>> + Clone,
    expected: u64,
    strict: bool,
    index: Option<u32>,
    token: Option<&[u8]>,
) -> Result<Choice<T>, Error<T>> {
    let pick = match token {
        Some(s) => Some(Pick::parse(s).ok_or(Error::Invalid)?),
        None => None,
    };
    let mut app = pick.as_ref().map_or(expected, |p| p.app);
    if expected != 0 && expected != app {
        return Err(Error::Invalid);
    }
    if let Some(idx) = index {
        let mut found: Option<Record<'_, T>> = None;
        for t in records {
            if t.kind != Kind::Addon
                || (t.title & 0xfff) != u64::from(idx)
                || (app != 0 && t.app != app && (pick.is_some() || t.app != 0))
            {
                continue;
            }
            if let Some(p) = &pick {
                if p.version != t.version
                    || p.first.len() != 16
                    || number(p.first, 16) != Some(t.title)
                    || p.second.len() != 32
                    || p.second != t.content
                {
                    continue;
                }
            }
            if found.is_none_or(|old| t.better_addon_than(&old)) {
                found = Some(t);
            }
        }
        return Ok(Choice {
            base: None,
            update: None,
            addon: Some(found.ok_or(Error::Missing)?.item),
        });
    }
    let mut base: Option<Record<'_, T>> = None;
    let mut update: Option<Record<'_, T>> = None;
    for kind in [Kind::Base, Kind::Update] {
        let slot = if kind == Kind::Base {
            &mut base
        } else {
            &mut update
        };
        for t in records.clone().filter(|t| t.kind == kind) {
            if app == 0 && kind == Kind::Base {
                app = t.app;
            }
            if app != 0 && t.app != app {
                if !strict || pick.is_some() {
                    continue;
                }
                return Err(Error::WrongApp(t.item, app));
            }
            if let Some(prev) = slot {
                if pick.is_some()
                    && (kind == Kind::Base || prev.version == t.version)
                    && prev.content != t.content
                {
                    return Err(Error::Ambiguous);
                }
                if kind == Kind::Base || prev.version >= t.version {
                    continue;
                }
            }
            *slot = Some(t);
        }
    }
    if base.is_none() && update.is_none() {
        return Err(Error::Missing);
    }
    if let Some(p) = pick {
        let content = |r: Option<Record<'a, T>>| r.map_or(&b"-"[..], |t| t.content);
        if p.version != update.map_or(0, |t| t.version)
            || p.first != content(base)
            || p.second != content(update)
            || p.first.len() != 32
            || (update.is_some() && p.second.len() != 32)
        {
            return Err(Error::Changed);
        }
    }
    Ok(Choice {
        base: base.map(|t| t.item),
        update: update.map(|t| t.item),
        addon: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pin_selects_one_application_and_checks_both_programs() {
        let base = Record {
            item: 1,
            kind: Kind::Base,
            title: 1,
            app: 1,
            version: 0,
            content: b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        };
        let update = Record {
            item: 2,
            kind: Kind::Update,
            version: 42,
            content: b"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            ..base
        };
        let other = Record {
            item: 3,
            title: 2,
            app: 2,
            ..base
        };
        let token=b"0000000000000001/42/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let rows = [other, base, update];
        let resolve = |rows: [Record<'_, i32>; 3], app| {
            choose(rows.into_iter(), app, true, None, Some(token))
        };
        let c = resolve(rows, 1).ok().unwrap();
        assert_eq!((c.base, c.update), (Some(1), Some(2)));
        assert!(resolve(rows, 2).is_err());
        assert!(
            resolve(
                [
                    base,
                    other,
                    Record {
                        version: 43,
                        ..update
                    }
                ],
                1
            )
            .is_err()
        );
        assert!(
            resolve(
                [
                    other,
                    update,
                    Record {
                        content: update.content,
                        ..base
                    }
                ],
                1
            )
            .is_err()
        );
        assert!(
            resolve(
                [
                    other,
                    base,
                    Record {
                        content: base.content,
                        ..update
                    }
                ],
                1
            )
            .is_err()
        );
    }

    #[test]
    fn an_unpinned_addon_prefers_data_then_version_within_one_title() {
        let dlc = Record {
            item: 1,
            kind: Kind::Addon,
            title: 0x1001,
            app: 1,
            version: 0,
            content: b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        };
        let rows = [
            Record {
                item: 2,
                content: b"",
                ..dlc
            },
            Record {
                item: 3,
                version: 131072,
                content: b"",
                ..dlc
            },
            dlc,
            Record {
                item: 4,
                version: 65536,
                ..dlc
            },
        ];
        for (i, &first) in rows.iter().enumerate() {
            for (j, &second) in rows.iter().enumerate() {
                let other = Record {
                    title: 0x2001,
                    version: u32::MAX,
                    item: 5,
                    ..dlc
                };
                let selected = choose([first, other, second].into_iter(), 0, false, Some(1), None)
                    .ok()
                    .unwrap();
                assert_eq!(selected.addon, Some(rows[i.max(j)].item));
            }
        }
    }

    #[test]
    fn a_dlc_pin_checks_application_index_version_and_data() {
        let dlc = Record {
            item: 1,
            kind: Kind::Addon,
            title: 0x1001,
            app: 1,
            version: 7,
            content: b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        };
        let token = b"0000000000000001/7/0000000000001001/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let select = |r, index| choose([r].into_iter(), 1, true, Some(index), Some(token));
        assert_eq!(select(dlc, 1).ok().unwrap().addon, Some(1));
        let newer = Record {
            item: 2,
            version: 8,
            ..dlc
        };
        for rows in [[dlc, newer], [newer, dlc]] {
            let pinned = choose(rows.into_iter(), 1, true, Some(1), Some(token))
                .ok()
                .unwrap();
            assert_eq!(pinned.addon, Some(1));
        }
        assert!(select(dlc, 2).is_err());
        assert!(select(Record { version: 8, ..dlc }, 1).is_err());
        assert!(
            select(
                Record {
                    title: 0x2001,
                    ..dlc
                },
                1
            )
            .is_err()
        );
        assert!(select(Record { app: 2, ..dlc }, 1).is_err());
        assert!(
            select(
                Record {
                    content: b"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    ..dlc
                },
                1
            )
            .is_err()
        );
    }
}

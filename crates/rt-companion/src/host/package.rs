// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The companion package of the running title.
//!
//! The pack is `<game>/<title ID>-work/android-pack` (the loader's folder), and a package is
//! `<Package>/{package.json,dualscreen/}` in one of the roots it can be installed in. A root holds one active folder per
//! package: the app keeps every other version in a dot folder. The one unsafe window is a process killed in the middle of an
//! install, which leaves a `<Package>.new` (still written) or a `<Package>.old` (the one before, about to be archived) with
//! the same title beside the active folder or in place of it. `.new` is never taken; `.old` only when no root has an active
//! one, since the app itself mends the folders only when it next touches the package.

use super::c::{self, Priority, logcat};
use super::text::{find, hex, unsigned};
use crate::profile;
use rt_config::env_store::companion_env;
use std::ffi::{CStr, OsStr};
use std::fs::File;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

pub struct Package {
    pub dir: PathBuf,
    /// The manifest's.
    pub title: u64,
}

pub fn path(text: &[u8]) -> &Path {
    Path::new(OsStr::from_bytes(text))
}

/// The profile's program ID, which is the title ID in every profile. A profile without one: from the pack folder's name or one
/// of the two above it, `packs/<title ID>[-mod-<hash>]`, `<title ID>-work/android-pack` or `<title ID>/mod-<hash>/pack`. 0 when
/// none says it.
fn running_title(pack: &[u8], of_the_profile: u64) -> u64 {
    if of_the_profile != 0 {
        return of_the_profile;
    }
    let parts = path(pack).ancestors().take(3);
    let mut names = parts.filter_map(|p| p.file_name()).map(OsStr::as_bytes);
    let title = |name: &[u8]| match name.split_at_checked(16)? {
        (digits, b"" | [b'-', ..]) if digits.iter().all(u8::is_ascii_hexdigit) => {
            hex(digits).map(|(title, _)| title)
        }
        _ => None,
    };
    names.find_map(title).unwrap_or(0)
}

/// The title a package's manifest names, 0 when it names none; `None` without a manifest.
fn title_of(package: &Path) -> Option<u64> {
    let manifest = File::open(package.join("dualscreen/manifest.json")).ok()?;
    let mut head = Vec::new();
    let _ = manifest.take(4095).read_to_end(&mut head);
    const KEY: &[u8] = b"\"title_id\"";
    let value = find(&head, KEY).map(|at| &head[at + KEY.len()..]);
    let digits = value.and_then(|v| v.iter().position(|b| *b == b'"').map(|q| &v[q + 1..]));
    Some(digits.map_or(0, |d| {
        unsigned(&d[..d.len().min(32)], 16) // (a number's end is its first other byte)
    }))
}

fn search(root: &Path, want: u64, parked: bool) -> Option<Package> {
    for entry in root.read_dir().ok()?.flatten() {
        let name = entry.file_name();
        let ends = |suffix: &[u8]| name.len() > suffix.len() && name.as_bytes().ends_with(suffix);
        let is_old = ends(b".old");
        if name.as_bytes().starts_with(b".") || ends(b".new") || (is_old && !parked) {
            continue;
        }
        let dir = root.join(&name);
        let Some(title) = title_of(&dir) else {
            continue;
        };
        if want != 0 && title != want {
            logcat(
                Priority::Info,
                format_args!(
                    "companion package {} is for title {title:016x}, not {want:016x}: passed over",
                    dir.display()
                ),
            );
            continue;
        }
        if is_old {
            logcat(
                Priority::Warn,
                format_args!(
                    "no active companion package for title {want:016x}; falling back to the parked previous version {} (a swap was interrupted before it finished)",
                    dir.display()
                ),
            );
        }
        return Some(Package { dir, title });
    }
    None
}

/// Beside the pack, which is the app's `packs/peanuts` for a pack the app owns; beside the normal pack of a code-mod build in
/// the chosen build folder, `<title>/mod-<hash>/pack`; and `<title ID>-work/peanuts` beside the dump, from `DM_ROMFS`.
fn roots(pack: &[u8], romfs: Option<&[u8]>, want: u64) -> Vec<PathBuf> {
    let mut roots = vec![path(&[pack, b"/../peanuts"].concat()).to_owned()];
    let mut parts = pack.rsplit(|b| *b == b'/');
    let (name, variant) = (parts.next(), parts.next().unwrap_or_default());
    let is_digit = |b: &u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
    let is_variant = variant
        .strip_prefix(b"mod-")
        .is_some_and(|hash| hash.len() == 12 && hash.iter().all(is_digit));
    if name == Some(b"pack") && is_variant {
        roots.push(path(&[pack, b"/../../peanuts"].concat()).to_owned());
    }
    if let Some(romfs) = romfs.filter(|_| want != 0) {
        // a dump spec (peanuts_nsp.h): beside its first dump; a .nup or .nx: beside the container
        let file = match romfs.strip_prefix(b"nsp:") {
            Some(dumps) => dumps.split(|b| *b == b'|').next().unwrap_or_default(),
            None => {
                &romfs[..find(romfs, b".nup:")
                    .or_else(|| find(romfs, b".nx:"))
                    .unwrap_or(romfs.len())]
            }
        };
        if let Some(slash) = file.iter().rposition(|b| *b == b'/') {
            let work = format!("/{want:016X}-work/peanuts");
            roots.push(path(&[&file[..slash], work.as_bytes()].concat()).to_owned());
        }
    }
    roots
}

/// The one whose manifest names the running title.
pub fn of_the_running_title() -> Option<Package> {
    let pack = c::module_dir().unwrap_or_default().to_bytes();
    let romfs = companion_env().romfs.map(CStr::to_bytes);
    package_of(pack, romfs, profile::program_id())
}

fn package_of(pack: &[u8], romfs: Option<&[u8]>, of_the_profile: u64) -> Option<Package> {
    let want = running_title(pack, of_the_profile);
    let roots = roots(pack, romfs, want);
    let mut passes = [false, true].into_iter();
    passes.find_map(|parked| roots.iter().find_map(|root| search(root, want, parked)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TITLE: u64 = 0x0100_0000_0000_0002;
    const OTHER: u64 = 0x0100_0000_0000_0001;

    struct Folders(PathBuf);

    impl Folders {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("pn-package-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            Self(root)
        }

        fn package(&self, root: &str, name: &str, title: u64) -> PathBuf {
            let dir = self.0.join(root).join(name);
            std::fs::create_dir_all(dir.join("dualscreen")).unwrap();
            let manifest = format!("{{\"name\": \"x\", \"title_id\": \"{title:016X}\"}}");
            std::fs::write(dir.join("dualscreen/manifest.json"), manifest).unwrap();
            dir
        }

        /// The dump is `builds/<title>/game.nup`.
        fn find(&self, pack: &str, of_the_profile: u64) -> Option<PathBuf> {
            let pack = self.0.join(pack);
            std::fs::create_dir_all(&pack).unwrap();
            let romfs = self.0.join(format!("{HOME}/game.nup:update/393216/romfs"));
            let [pack, romfs] = [&pack, &romfs].map(|p| p.as_os_str().as_bytes());
            let found = package_of(pack, Some(romfs), of_the_profile)?;
            Some(found.dir.canonicalize().unwrap())
        }

        fn is(&self, pack: &str, of_the_profile: u64, dir: &Path) {
            let found = self.find(pack, of_the_profile);
            assert_eq!(found, Some(dir.canonicalize().unwrap()), "{pack}");
        }
    }

    impl Drop for Folders {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const HOME: &str = "builds/0100000000000002";
    const VARIANT: &str = "builds/0100000000000002/mod-86c06ecc5c84/pack";

    #[test]
    fn beside_the_pack() {
        let folders = Folders::new("pack");
        let own = folders.package(&format!("{HOME}/peanuts"), "Own", TITLE);
        folders.is(&format!("{HOME}/pack"), TITLE, &own);
        folders.is(VARIANT, TITLE, &own); // a code-mod build: beside the normal pack
        assert_eq!(
            folders.find("builds/0100000000000002/unrelated/pack", TITLE),
            None
        ); // no other folder in between
        let own = folders.package("app/packs/peanuts", "Own", TITLE);
        folders.is("app/packs/0100000000000002-mod-86c06ecc5c84", TITLE, &own);
    }

    #[test]
    fn beside_the_dump() {
        let folders = Folders::new("dump");
        let own = folders.package(
            &format!("{HOME}/0100000000000002-work/peanuts"),
            "Own",
            TITLE,
        );
        folders.is(VARIANT, TITLE, &own);
        folders.is(VARIANT, 0, &own); // no title in the profile: the pack folder's path names it
    }

    #[test]
    fn another_titles_package() {
        let folders = Folders::new("other");
        let root = format!("{HOME}/peanuts");
        folders.package(&root, "Other", OTHER);
        assert_eq!(folders.find(VARIANT, TITLE), None);
        assert_eq!(folders.find(VARIANT, 0), None);
        let own = folders.package("builds/0100000000000001/peanuts", "Own", TITLE);
        folders.package("builds/0100000000000001/peanuts", "Other", OTHER);
        folders.is("builds/0100000000000001/pack", TITLE, &own); // the profile's title over the folder's name
    }

    #[test]
    fn what_a_killed_install_leaves() {
        let folders = Folders::new("install");
        let root = format!("{HOME}/peanuts");
        folders.package(&root, "Own.new", TITLE);
        folders.package(&root, ".peanuts-versions", TITLE);
        assert_eq!(folders.find(VARIANT, TITLE), None);
        let old = folders.package(&root, "Own.old", TITLE);
        folders.is(VARIANT, TITLE, &old);
        let own = folders.package(&root, "Own", TITLE);
        folders.is(VARIANT, TITLE, &own);
    }

    #[test]
    fn roots_beside_a_dump() {
        let of = |romfs: &str| {
            roots(b"/p/pack", Some(romfs.as_bytes()), TITLE)
                .pop()
                .unwrap()
        };
        for romfs in [
            "/g/a.nx:update/7/romfs",
            "/g/a.nup:base/romfs",
            "nsp:/g/a.nsp|/h/b.nsp",
            "/g/romfs",
        ] {
            assert_eq!(of(romfs), Path::new("/g/0100000000000002-work/peanuts"));
        }
        assert_eq!(of("nsp:fd:7|/h/b.nsp"), Path::new("/p/pack/../peanuts"));
    }
}

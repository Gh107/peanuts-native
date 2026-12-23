// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Smoother next start: the pipelines a game's earlier runs used, as the `.hot` file beside the
//! prewarm list keeps them ([`crate::prewarm::used`]), and the file a driver the game has
//! not run on yet starts from.

use std::path::Path;

/// One entry of the `.hot` file ([`crate::prewarm::used`]).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PnLearnedPipeline {
    /// The prewarm record's hash with bit 0 set.
    pub hash: u64,
    /// The runs since one last used it: 0 is the last run.
    pub age: u8,
    pub pad: [u8; 7],
}

/// For each record: 1 + the runs since it was last used, or 0 when no kept run used it. `None`
/// when memory is short.
pub(crate) fn runs_since(hashes: &[u64], learned: &[PnLearnedPipeline]) -> Option<Vec<u8>> {
    let mut known = Vec::new();
    known.try_reserve_exact(learned.len()).ok()?;
    known.extend(learned.iter().map(|e| (e.hash | 1, e.age)));
    known.sort_unstable();
    let mut runs = Vec::new();
    runs.try_reserve_exact(hashes.len()).ok()?;
    runs.extend(hashes.iter().map(|h| {
        let h = h | 1;
        let at = known.partition_point(|e| e.0 < h);
        known
            .get(at)
            .filter(|e| e.0 == h)
            .map_or(0, |e| e.1.saturating_add(1))
    }));
    Some(runs)
}

/// The newest `<list>.<driver>.hot` beside `list` that is not `own`: a driver this game has not run on yet has none, and
/// its pipeline cache is empty too, so another driver's says what the game uses.
pub(crate) fn other_driver(list: &str, own: &str) -> Option<String> {
    let (dir, base) = list.rsplit_once('/')?;
    let newest = std::fs::read_dir(Path::new(if dir.is_empty() { "/" } else { dir }))
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let tag = name
                .strip_prefix(base)?
                .strip_prefix('.')?
                .strip_suffix(".hot")?;
            let path = format!("{dir}/{name}");
            if tag.is_empty() || path == own {
                return None;
            }
            let made = std::fs::metadata(&path).ok()?.modified().ok()?;
            Some((made, path))
        })
        .max()?;
    Some(newest.1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    #[test]
    fn runs_since_the_last_use_by_hash() {
        let e = |hash, age| PnLearnedPipeline {
            hash,
            age,
            ..Default::default()
        };
        // Bit 0 is reserved in the file, so both forms of a hash name the same record.
        let learned = [
            e(0x305, 24),
            e(0x11, 0),
            e(0x203, 2),
            e(0x203, 5),
            e(0x401, 255),
        ];
        assert_eq!(
            runs_since(&[0x10, 0x11, 0x304, 0x999, 0x203, 0x400], &learned),
            Some(vec![1, 1, 25, 0, 3, 255])
        );
        assert_eq!(runs_since(&[1, 2], &[]), Some(vec![0, 0]));
    }

    #[test]
    fn a_new_driver_starts_from_the_newest_list_of_another() {
        let dir = std::env::temp_dir().join(format!("pn-learned-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.to_str().unwrap().replace('\\', "/");
        let list = format!("{dir}/vk.keys");
        let own = format!("{list}.new.hot");
        assert_eq!(other_driver(&list, &own), None);
        let t0 = SystemTime::now() - Duration::from_secs(100);
        for (name, at) in [
            ("vk.keys.system.hot", 1),
            ("vk.keys.t30.hot", 2),
            ("vk.keys.new.hot", 9),
            ("vk.keys.hot", 9),
            ("vk.keys..hot", 9),
            ("vk.keys.t31.hot.tmp", 9),
            ("vk.keys.t31.tf", 9),
            ("vk.keysx.t31.hot", 9),
            ("other.keys.t31.hot", 9),
        ] {
            let f = std::fs::File::create(format!("{dir}/{name}")).unwrap();
            f.set_modified(t0 + Duration::from_secs(at)).unwrap();
        }
        let want = format!("{list}.t30.hot");
        assert_eq!(other_driver(&list, &own), Some(want));
        assert_eq!(other_driver("vk.keys", &own), None);
        assert_eq!(other_driver(&format!("{dir}/none/vk.keys"), &own), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Identify a stable command or chain file without rereading it every frame.
use std::fs;
use std::io;
use std::path::Path;
use std::time::SystemTime;

#[derive(PartialEq, Eq)]
struct Stamp {
    modified: SystemTime,
    length: u64,
    #[cfg(unix)]
    identity: (u64, u64),
}

fn stamp(meta: &fs::Metadata) -> io::Result<Stamp> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    Ok(Stamp {
        modified: meta.modified()?,
        length: meta.len(),
        #[cfg(unix)]
        identity: (meta.dev(), meta.ino()),
    })
}

pub(crate) struct Revision {
    stamp: Stamp,
    // A chmod can restore access, but must never replay a command we already ran.
    failed_permissions: Option<fs::Permissions>,
}

fn metadata(path: &Path, previous: &mut Option<Revision>) -> io::Result<fs::Metadata> {
    fs::metadata(path).inspect_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            *previous = None;
        }
    })
}

/// The caller commits a successful read only after accepting the contents.
pub(crate) fn changed(
    path: &Path,
    previous: &mut Option<Revision>,
) -> io::Result<Option<(Revision, Vec<u8>)>> {
    let meta = metadata(path, previous)?;
    let mut current = Revision {
        stamp: stamp(&meta)?,
        failed_permissions: None,
    };
    if let Some(seen) = previous {
        let access_changed = seen
            .failed_permissions
            .as_ref()
            .is_some_and(|p| *p != meta.permissions());
        if seen.stamp == current.stamp && !access_changed {
            return Ok(None);
        }
    }

    let data = fs::read(path);
    if stamp(&metadata(path, previous)?)? != current.stamp {
        return Ok(None);
    }
    match data {
        Ok(bytes) if bytes.len() as u64 == current.stamp.length => Ok(Some((current, bytes))),
        Ok(_) => Ok(None),
        Err(e) => {
            current.failed_permissions = Some(meta.permissions());
            *previous = Some(current);
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn same_second_edits_are_not_lost_and_unaccepted_changes_retry() {
        let path = std::env::temp_dir().join(format!("pn-scan-{}", std::process::id()));
        let save = |line: &[u8], millis: u64| {
            fs::write(&path, line).unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_millis(1_700_000_000_000 + millis))
                .unwrap();
        };
        let mut seen = None;
        save(b"clear", 100);
        seen = Some(changed(&path, &mut seen).unwrap().unwrap().0);
        assert!(changed(&path, &mut seen).unwrap().is_none());
        save(b"inc  ", 800);
        let (key, bytes) = changed(&path, &mut seen).unwrap().unwrap();
        assert_eq!(bytes, b"inc  ");
        assert!(changed(&path, &mut seen).unwrap().is_some()); // failed dispatch
        seen = Some(key);
        save(b"", 900);
        assert!(changed(&path, &mut seen).unwrap().unwrap().1.is_empty());
        save(b"changed", 900);
        assert_eq!(changed(&path, &mut seen).unwrap().unwrap().1, b"changed");
        fs::remove_file(&path).unwrap();
        assert!(changed(&path, &mut seen).is_err());
        assert!(seen.is_none());
        save(b"inc  ", 800);
        assert!(changed(&path, &mut seen).unwrap().is_some());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn unreadable_file_is_skipped_until_it_changes() {
        let path = std::env::temp_dir().join(format!("pn-chains-{}", std::process::id()));
        // A directory has metadata but cannot be read as a file, even as root.
        fs::create_dir(&path).unwrap();
        let mut seen = None;
        assert!(changed(&path, &mut seen).is_err());
        assert!(changed(&path, &mut seen).unwrap().is_none());
        fs::remove_dir(&path).unwrap();
        fs::write(&path, b"restored").unwrap();
        assert_eq!(changed(&path, &mut seen).unwrap().unwrap().1, b"restored");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn chmod_does_not_replay_an_accepted_command() {
        let path = std::env::temp_dir().join(format!("pn-chmod-{}", std::process::id()));
        fs::write(&path, b"inc").unwrap();
        let mut seen = None;
        seen = Some(changed(&path, &mut seen).unwrap().unwrap().0);
        let original = fs::metadata(&path).unwrap().permissions();
        let mut readonly = original.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&path, readonly).unwrap();
        assert!(changed(&path, &mut seen).unwrap().is_none());
        fs::set_permissions(&path, original).unwrap();
        fs::remove_file(path).unwrap();
    }
}

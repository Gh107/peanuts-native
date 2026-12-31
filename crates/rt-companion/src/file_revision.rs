// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Identify a stable command or chain file without rereading it every frame.
use std::fs;
use std::io;
use std::path::Path;
use std::time::SystemTime;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Revision {
    modified: SystemTime,
    length: u64,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

fn revision(path: &Path) -> io::Result<Revision> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    let meta = fs::metadata(path)?;
    Ok(Revision {
        modified: meta.modified()?,
        length: meta.len(),
        #[cfg(unix)]
        identity: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
    })
}

/// The caller commits the returned revision only after accepting the contents.
pub(crate) fn changed(
    path: &Path,
    previous: &mut Option<Revision>,
) -> io::Result<Option<(Revision, Vec<u8>)>> {
    let before = match revision(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            *previous = None;
            return Err(e);
        }
        other => other?,
    };
    if Some(before) == *previous {
        return Ok(None);
    }
    let data = fs::read(path)?;
    if data.len() as u64 != before.length || revision(path)? != before {
        return Ok(None);
    }
    Ok(Some((before, data)))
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
}

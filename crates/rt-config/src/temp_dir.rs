// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The folder behind `DM_TEMP` (pipeline cache, prewarm list, guard, learned view formats, ...): the one the launcher
//! names when the process can write there. A folder that exists but takes no file (one a previous installation of the
//! app left with another owner) gives way to `$TMPDIR/pn-temp/<its last folder>`, the app's own cache, with one red
//! line; the system may empty that one when storage runs short. A folder that does not exist yet stays as given (its
//! writers create it).
//!
//! Only files the replay can make again belong under DM_TEMP: the fallback lives in a cache the system may empty.
//! Saves, and anything else that cannot be made again, never go there (they have DM_SAVE).

use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The last answer (for DM_TEMP and TMPDIR), so a refresh of the string table neither probes nor logs again.
static LAST: Mutex<Option<(String, Option<String>, String)>> = Mutex::new(None);

fn writable(dir: &Path) -> std::io::Result<()> {
    let probe = dir.join(format!(".pn-write-probe-{}", std::process::id()));
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&probe)?;
    let _ = std::fs::remove_file(&probe); // created: the folder takes files, whatever the removal says
    Ok(())
}

/// The folder to use for `temp` (`DM_TEMP`), with `tmpdir` (`TMPDIR`) as the way out; probes once per value.
pub fn resolve(temp: &str, tmpdir: Option<&str>) -> String {
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((given, via, chosen)) = last.as_ref()
        && given == temp
        && via.as_deref() == tmpdir
    {
        return chosen.clone();
    }
    let chosen = choose(temp, tmpdir);
    *last = Some((temp.to_owned(), tmpdir.map(str::to_owned), chosen.clone()));
    chosen
}

fn choose(temp: &str, tmpdir: Option<&str>) -> String {
    let tp = Path::new(temp);
    if !tp.is_dir() {
        return temp.to_owned();
    }
    let Err(e) = writable(tp) else {
        return temp.to_owned();
    };
    let fallback: Option<PathBuf> = tmpdir.filter(|d| !d.is_empty()).map(|d| {
        Path::new(d)
            .join("pn-temp")
            .join(tp.file_name().unwrap_or_default())
    });
    if let Some(f) = fallback
        && std::fs::create_dir_all(&f)
            .and_then(|()| writable(&f))
            .is_ok()
    {
        eprintln!(
            "[dm] [RED] DM_TEMP {temp} takes no file ({e}): this run keeps its temp files in {}",
            f.display()
        );
        return f.to_string_lossy().into_owned();
    }
    eprintln!(
        "[dm] [RED] DM_TEMP {temp} takes no file ({e}), and TMPDIR gives no other folder: temp files are lost"
    );
    temp.to_owned()
}

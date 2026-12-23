// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! `DM_FD_LOG=<seconds>`: every that many seconds, one line with the number and kinds of file descriptors the process has
//! open, to see whether a long session runs into the open file limit.
//!
//! A round opens no descriptor of its own, so that it still reports when none is left.

use std::fmt::{self, Display, Formatter, Write as _};
use std::fs::FileType;
use std::io::Write as _;
use std::os::unix::fs::FileTypeExt;

/// The kernel gives out the lowest free number, so this only bounds a round where the limit is huge.
const MAX_FD: u64 = 65_536;
/// Names of other files stop here, in bytes.
const NAMES_LEN: usize = 300;

#[derive(Default)]
struct Open {
    total: u32,
    highest: u64,
    limit: u64,
    romfs: u32,
    save: u32,
    logs: u32,
    cache: u32,
    devices: u32,
    sockets: u32,
    pipes: u32,
    kernel: u32,
    other: u32,
    other_names: String,
    dirs: u32,
}

impl Open {
    fn scan() -> Self {
        let mut open = Self {
            limit: soft_limit(),
            ..Self::default()
        };
        for fd in 0..open.limit.min(MAX_FD) {
            let link = format!("/proc/self/fd/{fd}");
            // Follows the link to the open file itself, as fstat does; an error is a number not in use.
            let Ok(meta) = std::fs::metadata(&link) else {
                continue;
            };
            open.highest = fd;
            let path = std::fs::read_link(&link).unwrap_or_default();
            open.count(meta.file_type(), &path.to_string_lossy());
        }
        open
    }

    fn count(&mut self, kind: FileType, path: &str) {
        self.total += 1;
        let has = |parts: &[&str]| parts.iter().any(|part| path.contains(part));
        let slot = if kind.is_socket() {
            &mut self.sockets
        } else if kind.is_fifo() {
            &mut self.pipes
        } else if kind.is_char_device() || kind.is_block_device() {
            &mut self.devices
        } else if !kind.is_file() && !kind.is_dir() {
            &mut self.kernel // epoll, eventfd, dma-buf and the like have no file type
        } else {
            self.dirs += u32::from(kind.is_dir());
            if has(&["romfs", "RomFS"]) {
                &mut self.romfs
            } else if has(&["/save"]) {
                &mut self.save
            } else if has(&[".log", "boot.txt", ".jsonl", ".tsv"]) {
                &mut self.logs
            } else if has(&["/cache/", "/tmp/"]) {
                &mut self.cache
            } else {
                if self.other_names.len() < NAMES_LEN {
                    let name = path.rsplit('/').next().unwrap_or(path);
                    let _ = write!(self.other_names, " {name}");
                }
                &mut self.other
            }
        };
        *slot += 1;
    }
}

impl Display for Open {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "in use {} (highest {}, soft limit {}): resource archives {}, save data {}, logs {}, cache / temp {}, devices {}, \
             sockets {}, pipes {}, other kernel objects {}, other files {}",
            self.total,
            self.highest,
            self.limit,
            self.romfs,
            self.save,
            self.logs,
            self.cache,
            self.devices,
            self.sockets,
            self.pipes,
            self.kernel,
            self.other
        )?;
        if self.other > 0 {
            write!(f, ":{}", self.other_names)?;
        }
        write!(f, "; of these directories {}", self.dirs)
    }
}

fn soft_limit() -> u64 {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `limit` is writable for the call; on an error it keeps its zeros.
    unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) };
    limit.rlim_cur
}

/// Starts the log, one line every `seconds`; 0 and less start nothing.
#[unsafe(no_mangle)]
pub extern "C" fn pn_mem_fd_log(seconds: i32) {
    let every = match u64::try_from(seconds) {
        Ok(s) if s > 0 => std::time::Duration::from_secs(s),
        _ => return,
    };
    let run = move || {
        let (mut round, mut last) = (0u64, String::new());
        loop {
            round += 1;
            std::thread::sleep(every);
            let line = Open::scan().to_string();
            let same = if line == last {
                " (same as last time)"
            } else {
                ""
            };
            let text = format!("[dm] descriptors round {round} (every {seconds} s) {line}{same}\n");
            let _ = std::io::stderr().write_all(text.as_bytes());
            last = line;
        }
    };
    // Without the thread there is only no log.
    let _ = std::thread::Builder::new().name("fd-log".into()).spawn(run);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(path: &str) -> FileType {
        std::fs::metadata(path).expect(path).file_type()
    }

    #[test]
    fn files_are_told_apart_by_where_they_point() {
        let (file, dir) = (kind("Cargo.toml"), kind("/"));
        let mut open = Open {
            limit: 1024,
            ..Open::default()
        };
        for path in [
            "/data/x/romfs.img",
            "/data/x/save/0/a",
            "/data/x/run.log",
            "/data/x/cache/a",
            "/data/app/base.apk",
        ] {
            open.count(file, path);
        }
        open.count(dir, "/data/x/save");
        open.count(kind("/dev/null"), "/dev/null");
        open.highest = 41;
        assert_eq!(
            open.to_string(),
            "in use 7 (highest 41, soft limit 1024): resource archives 1, save data 2, logs 1, cache / temp 1, devices 1, \
             sockets 0, pipes 0, other kernel objects 0, other files 1: base.apk; of these directories 1"
        );
    }

    #[test]
    fn the_names_of_other_files_are_bounded() {
        let mut open = Open::default();
        for _ in 0..1000 {
            open.count(kind("Cargo.toml"), "/data/app/base.apk");
        }
        assert_eq!(open.other, 1000);
        assert!(open.other_names.len() < NAMES_LEN + " base.apk".len());
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn a_round_sees_what_the_process_has_open() {
        use std::os::fd::AsRawFd;
        let _alone = crate::test_pipes();
        let before = Open::scan();
        let (a, _b) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let (_r, _w) = std::io::pipe().expect("pipe");
        let after = Open::scan();
        assert!(
            after.sockets >= before.sockets + 2 && after.pipes >= before.pipes + 2,
            "{before}\n{after}"
        );
        assert!(after.highest >= a.as_raw_fd() as u64);
        assert!(after.limit > 0);
    }
}

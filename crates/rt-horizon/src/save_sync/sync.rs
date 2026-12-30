// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Port of igawa6's engine/host/save_sync.c.
use super::*;
use bundle::FOLDERS;
use std::sync::Arc;
use std::thread;

/// One line in one write. A log that cannot be written (full storage) is no reason to stop, as `eprintln!` would.
macro_rules! log {
    ($($arg:tt)*) => {{
        let line = format!("{}\n", format_args!($($arg)*));
        let _ = io::stderr().write_all(line.as_bytes());
    }};
}

const FILE: &str = "save.dmsync";
const QUIET: Duration = Duration::from_secs(3);
const FETCH: Duration = Duration::from_secs(10);

fn base(save: &Path) -> Vec<u8> {
    use std::io::{BufRead, BufReader};
    let Ok(file) = File::open(suffix(save, ".sync")) else {
        return Vec::new();
    };
    let mut reader = BufReader::new(file);
    let mut line = Vec::with_capacity(128);
    let mut hash = Vec::new();
    // Match the old 128-byte fgets buffer and keep the last complete hash.
    loop {
        line.clear();
        match reader.by_ref().take(127).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return hash,
            Ok(_) => {}
        }
        if let Some(value) = line.strip_prefix(b"base\t") {
            if value
                .iter()
                .take_while(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
                .count()
                == 32
            {
                hash.clear();
                hash.extend_from_slice(&value[..32]);
            }
        }
    }
}

fn write_base(save: &Path, hash: &[u8]) -> io::Result<()> {
    let dest = suffix(save, ".sync");
    let tmp = suffix(&dest, ".tmp");
    let mut file = File::create(&tmp)?;
    let mut text = concat!(
        "# save sync (engine/host/save_sync.h): the save last known to be the same here and in the cloud\n",
        "base\t"
    ).as_bytes().to_vec();
    text.extend_from_slice(hash);
    text.push(b'\n');
    // Always close, preserving the first error even if cleanup also fails.
    let result = file
        .write_all(&text)
        .and(close(file))
        .and_then(|_| fs::rename(&tmp, dest));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

fn record(save: &Path, hash: &[u8]) {
    if let Err(e) = write_base(save, hash) {
        log!(
            "[RED] save sync: cannot update metadata for {}: {e}",
            save.display()
        );
    }
}

fn has_entries(dir: &Path) -> io::Result<bool> {
    if !dir.try_exists()? {
        return Ok(false);
    }
    for item in fs::read_dir(dir)? {
        if item?.file_name() != ".DS_Store" {
            return Ok(true);
        }
    }
    Ok(false)
}

fn remove(path: &Path) -> io::Result<()> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(m) if m.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(e) => Err(e),
    }
}

fn backup_name(name: &[u8], side: &str) -> bool {
    let pattern = b"0000-00-00 00.00.00 ";
    if name.len() < pattern.len()
        || !pattern.iter().zip(name).all(|(&p, &b)| {
            if p == b'0' {
                b.is_ascii_digit()
            } else {
                b == p
            }
        })
    {
        return false;
    }
    let Some(rest) = name[pattern.len()..].strip_prefix(side.as_bytes()) else {
        return false;
    };
    rest.is_empty()
        || (rest.len() > 1 && rest[0] == b' ' && rest[1..].iter().all(u8::is_ascii_digit))
}

struct Session {
    ops: Platform,
    save: PathBuf,
    title: [u8; 24],
    cloud: PathBuf,
}

// Keep the download alive until the fetch thread and its consumer have both finished.
struct Download(PathBuf);
impl Drop for Download {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn store_file(local: &Path, cloud: &Path) -> io::Result<()> {
    let mut input = File::open(local)?;
    let path = suffix(cloud, &format!(".{}.nosync", std::process::id()));
    // A previous transfer may have left a file. Never remove a directory here.
    match fs::remove_file(&path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut out = File::create_new(&path)?;
    let part = Download(path);
    io::copy(&mut input, &mut out)?;
    out.sync_all()?;
    close(out)?;
    fs::rename(&part.0, cloud)
}

impl Session {
    unsafe fn new(
        save: *const c_char,
        title: *const c_char,
        folder: *const c_char,
        ops: *const Platform,
    ) -> Option<Self> {
        if folder.is_null() || save.is_null() {
            return None;
        }
        let folder = unsafe { path(folder) };
        if folder.as_os_str().is_empty() || folder == Path::new("0") {
            return None;
        }
        if folder == Path::new("icloud") {
            log!("[dm] save sync: set DM_SAVE_SYNC to a folder path on this device");
            return None;
        }
        let save = unsafe { path(save) };
        if save.as_os_str().is_empty() {
            return None;
        }
        let title = title_id(unsafe { CStr::from_ptr(title) }.to_bytes());
        let id = nul(&title);
        if matches!(id, b"" | b"." | b"..") || id.contains(&b'/') {
            return None;
        }
        let mut cloud = folder.to_owned();
        if !folder
            .file_name()
            .is_some_and(|s| s.as_bytes().eq_ignore_ascii_case(id))
        {
            cloud.push(OsStr::from_bytes(id));
        }
        cloud.push(FILE);
        let save = save.components().collect();
        Some(Self {
            save,
            title,
            cloud,
            ops: unsafe { *ops },
        })
    }

    fn backup(&self, side: &str) -> io::Result<PathBuf> {
        let root = suffix(&self.save, "-backups");
        fs::create_dir_all(&root)?;
        let mut stamp = [0; 32];
        unsafe { (self.ops.stamp)(stamp.as_mut_ptr()) };
        let stamp = std::str::from_utf8(nul(&stamp)).map_err(|_| io::ErrorKind::InvalidData)?;
        let name = format!("{stamp} {side}");
        let mut made = root.join(&name);
        for k in 2.. {
            match fs::create_dir(&made) {
                Ok(()) => break,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    made = root.join(format!("{name} {k}"))
                }
                Err(e) => return Err(e),
            }
        }
        let mut old = Vec::new();
        for entry in fs::read_dir(root)? {
            let e = entry?;
            if e.path() != made && backup_name(e.file_name().as_bytes(), side) {
                old.push(e.path());
            }
        }
        old.sort();
        for p in old.iter().take(old.len().saturating_sub(9)) {
            if let Err(e) = remove(p) {
                log!("[RED] save sync: cannot remove {}: {e}", p.display());
            }
        }
        Ok(made)
    }

    fn fetch(&self, tmp: &Path) -> io::Result<Option<Download>> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let cloud = self.cloud.clone();
        let hook = self.ops.fetch;
        let dest = Download(tmp.join(format!(
            "fetch-{}.dmsync",
            NEXT.fetch_add(1, Ordering::Relaxed)
        )));
        // A fresh condition variable also works after fork, where a cached
        // thread parking semaphore from the parent is invalid on Darwin.
        let job = Arc::new((Mutex::new(None), Condvar::new()));
        let worker = job.clone();
        thread::Builder::new().spawn(move || {
            let result = (|| {
                if let Some(f) = hook {
                    match pair(f, &cloud, &dest.0)? {
                        1 => {}
                        0 => return Ok(None),
                        _ => return Err(io::Error::last_os_error()),
                    }
                } else {
                    let mut src = match File::open(cloud) {
                        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                        file => file?,
                    };
                    let mut dst = File::create_new(&dest.0)?;
                    io::copy(&mut src, &mut dst)?;
                    close(dst)?;
                }
                Ok(Some(dest))
            })();
            *worker.0.lock().unwrap() = Some(result);
            worker.1.notify_one();
        })?;
        let (mut result, _) = job
            .1
            .wait_timeout_while(job.0.lock().unwrap(), FETCH, |v| v.is_none())
            .unwrap();
        result.take().ok_or(io::ErrorKind::TimedOut)?
    }

    fn store(&self, local: &Path) -> io::Result<()> {
        fs::create_dir_all(self.cloud.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
        if let Some(f) = self.ops.store {
            return if pair(f, local, &self.cloud)? == 1 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            };
        }
        store_file(local, &self.cloud)
    }

    fn pull(&self, file: &Path, tmp: &Path) -> io::Result<()> {
        let incoming = tmp.join("in");
        let remote = read(&self.ops, file, Some(&incoming))?;
        let mut kept = None;
        for (ext, name) in FOLDERS {
            let here = suffix(&self.save, ext);
            let source = incoming.join(name);
            let fresh = source.try_exists()?;
            let had = has_entries(&here)?;
            if had && kept.is_none() {
                kept = Some(self.backup("local")?);
            }
            if fresh && here.try_exists()? {
                unsafe { (self.ops.recover)(cpath(&here)?.as_ptr()) };
                if suffix(&here, ".pend1").try_exists()? || suffix(&here, ".pend2").try_exists()? {
                    return Err(io::Error::other("pending save journal"));
                }
                if had {
                    if let Some(dir) = &kept {
                        check(pair(self.ops.clone_tree, &here, &dir.join(name))?)?;
                    }
                }
                let new = suffix(&here, ".new");
                remove(&new)?;
                fs::rename(source, &new)?;
                let result = pair(self.ops.swap, &new, &here)?;
                let status = check(result);
                // After the journal marker only platform recovery may remove .new.
                if result != -2 {
                    let _ = remove(&new);
                }
                status?;
            } else if fresh {
                fs::rename(source, here)?;
            } else if had {
                if let Some(dir) = &kept {
                    fs::rename(here, dir.join(name))?;
                }
            }
        }
        record(&self.save, remote.hash());
        log!(
            "[dm] save sync: brought in {} files from {}",
            remote.files,
            self.cloud.display()
        );
        Ok(())
    }

    fn send(&self) -> bool {
        let root = suffix(&self.save, ".sync-tmp");
        let tmp = root.join("out");
        let result = remove(&tmp)
            .and_then(|_| fs::create_dir_all(&tmp))
            .and_then(|_| self.send_from(&tmp));
        let _ = remove(&tmp);
        let _ = fs::remove_dir(root);
        if let Err(e) = result {
            log!(
                "[RED] save sync: cannot send to {}: {e}",
                self.cloud.display()
            );
            return false;
        }
        true
    }

    fn send_from(&self, tmp: &Path) -> io::Result<()> {
        let snap = tmp.join("s");
        for (ext, _) in FOLDERS {
            let from = suffix(&self.save, ext);
            if has_entries(&from)? {
                check(pair(self.ops.committed, &from, &suffix(&snap, ext))?)?;
            }
        }
        let packed = tmp.join(FILE);
        let mine = pack(&self.ops, &snap, nul(&self.title), Some(&packed))?;
        let last = base(&self.save);
        if mine.files == 0 || mine.hash() == last {
            return Ok(());
        }
        if let Some(other) = self.fetch(tmp)? {
            match read(&self.ops, &other.0, None) {
                Ok(remote) if remote.hash() == mine.hash() => {
                    record(&self.save, mine.hash());
                    return Ok(());
                }
                Ok(remote) if remote.files > 0 && remote.hash() != last => {
                    let kept = self.backup("cloud")?;
                    read(&self.ops, &other.0, Some(&kept))?;
                    log!("[dm] save sync: cloud copy kept in {}", kept.display());
                }
                Err(e) => log!("[RED] save sync: replacing damaged cloud save: {e}"),
                _ => {}
            }
        }
        self.store(&packed)?;
        record(&self.save, mine.hash());
        log!(
            "[dm] save sync: sent {} files to {}",
            mine.files,
            self.cloud.display()
        );
        Ok(())
    }

    fn start(&self, tmp: &Path, mine: Meta) -> io::Result<bool> {
        let last = base(&self.save);
        let Some(file) = self.fetch(tmp)? else {
            return Ok(mine.files > 0);
        };
        let other = match read(&self.ops, &file.0, None) {
            Ok(m) => m,
            Err(e) => {
                log!("[RED] save sync: damaged cloud save: {e}");
                return Ok(mine.files > 0);
            }
        };
        if !nul(&other.title).eq_ignore_ascii_case(nul(&self.title)) {
            return Err(io::Error::other("cloud title mismatch"));
        }
        match decide(mine.hash(), &last, other.hash(), mine.saved, other.saved).0 {
            PULL => self.pull(&file.0, tmp)?,
            PUSH => return Ok(true),
            _ if mine.files > 0 => record(&self.save, mine.hash()),
            _ => {}
        }
        Ok(false)
    }
}

#[derive(Default)]
struct State {
    commits: u64,
    sent: u64,
    want: bool,
    busy: bool,
    failed: bool,
}
impl State {
    fn pending(&self) -> bool {
        self.want || self.busy || self.sent != self.commits
    }
}
struct Sender {
    state: Mutex<State>,
    wake: Condvar,
}
static SENDER: OnceLock<Option<Arc<Sender>>> = OnceLock::new();

impl Sender {
    fn run(&self, session: Session) {
        let mut state = self.state.lock().unwrap();
        loop {
            state = self.wake.wait_while(state, |s| !s.pending()).unwrap();
            while !state.want {
                let seen = state.commits;
                state = self
                    .wake
                    .wait_timeout_while(state, QUIET, |s| !s.want && s.commits == seen)
                    .unwrap()
                    .0;
                if state.commits == seen {
                    break;
                }
            }
            let upto = state.commits;
            state.want = false;
            state.busy = true;
            // The clone callback takes the host's commit locks. Never hold state across it.
            drop(state);
            let ok = session.send();
            state = self.state.lock().unwrap();
            state.busy = false;
            state.sent = upto;
            state.failed = !ok;
            self.wake.notify_all();
        }
    }
}

#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn ss_mount_host(
    save: *const c_char,
    title: *const c_char,
    folder: *const c_char,
    ops: *const Platform,
) {
    SENDER.get_or_init(|| {
        let session = unsafe { Session::new(save, title, folder, ops) }?;
        let tmp = suffix(&session.save, ".sync-tmp");
        if let Err(e) = remove(&tmp).and_then(|_| fs::create_dir_all(&tmp)) {
            log!("[RED] save sync: cannot prepare {}: {e}", tmp.display());
            return None;
        }
        let mine = match pack(&session.ops, &session.save, &[], None) {
            Ok(m) => m,
            Err(e) => {
                log!("[RED] save sync: cannot read local save: {e}");
                let _ = remove(&tmp);
                return None;
            }
        };
        let result = session.start(&tmp, mine);
        let _ = remove(&tmp);
        let mut state = State::default();
        match result {
            Ok(want) => state.want = want,
            Err(e) => {
                log!("[RED] save sync: using local save: {e}");
                state.failed = true;
            }
        }
        let sender = Arc::new(Sender {
            state: Mutex::new(state),
            wake: Condvar::new(),
        });
        let worker = sender.clone();
        if let Err(e) = thread::Builder::new().spawn(move || worker.run(session)) {
            log!("[RED] save sync: cannot start sender: {e}");
            return None;
        }
        Some(sender)
    });
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn save_sync_committed() {
    if let Some(Some(sender)) = SENDER.get() {
        sender.state.lock().unwrap().commits += 1;
        sender.wake.notify_all();
    }
}

#[unsafe(no_mangle)]
extern "C" fn save_sync_flush(ms: i32) -> i32 {
    let Some(Some(sender)) = SENDER.get() else {
        return 1;
    };
    let mut state = sender.state.lock().unwrap();
    if state.commits != state.sent || state.failed || state.busy {
        state.want = true;
        sender.wake.notify_all();
    }
    let (state, _) = sender
        .wake
        .wait_timeout_while(state, Duration::from_millis(ms.max(0) as u64), |s| {
            s.pending()
        })
        .unwrap();
    i32::from(!state.pending() && !state.failed)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ss_exit_host(
    save: *const c_char,
    title: *const c_char,
    folder: *const c_char,
    ops: *const Platform,
) -> i32 {
    i32::from(unsafe { Session::new(save, title, folder, ops) }.is_none_or(|s| s.send()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staging_directory_and_previous_cloud_save_survive_a_collision() {
        let dir = std::env::temp_dir().join(format!("pn-sync-part-{}", std::process::id()));
        let cloud = dir.join(FILE);
        let local = dir.join("local");
        let part = suffix(&cloud, &format!(".{}.nosync", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::create_dir(&part).unwrap();
        fs::write(part.join("keep"), b"mine").unwrap();
        fs::write(&local, b"new").unwrap();
        fs::write(&cloud, b"old").unwrap();
        assert!(store_file(&local, &cloud).is_err());
        assert_eq!(fs::read(part.join("keep")).unwrap(), b"mine");
        assert_eq!(fs::read(cloud).unwrap(), b"old");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_own_numbered_backups_are_pruned() {
        assert!(backup_name(b"2000-01-01 12.30.00 local", "local"));
        assert!(backup_name(b"2000-01-01 12.30.00 local 12", "local"));
        for name in [
            "my copy",
            "2000-01-01 12.30.00 cloud",
            "2000-01-01 12.30.00 local ",
            "2000-01-01 12.30.00 local 2x",
        ] {
            assert!(!backup_name(name.as_bytes(), "local"));
        }
    }

    #[test]
    fn decisions_use_the_base_before_dates_and_keep_local_on_a_tie() {
        assert_eq!(decide(b"", b"", b"", 1, 2), (KEEP, false));
        assert_eq!(decide(b"a", b"a", b"b", 3, 2), (PULL, false));
        assert_eq!(decide(b"a", b"b", b"b", 1, 2), (PUSH, false));
        assert_eq!(decide(b"a", b"", b"b", 1, 2), (PULL, true));
        assert_eq!(decide(b"a", b"c", b"b", 2, 2), (PUSH, true));
    }

    #[test]
    fn failed_replacement_preserves_the_previous_base() {
        let dir = std::env::temp_dir().join(format!("pn-sync-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let save = dir.join("save");
        let hash = b"0123456789abcdef0123456789abcdef";
        write_base(&save, hash).unwrap();
        fs::create_dir(suffix(&save, ".sync.tmp")).unwrap();
        assert!(write_base(&save, b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").is_err());
        assert_eq!(base(&save), hash);
        fs::remove_dir_all(dir).unwrap();
    }
}

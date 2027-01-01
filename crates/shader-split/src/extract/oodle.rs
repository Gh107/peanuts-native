// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Oodle decoding subprocess bridge (`DM_OODLE_SERVE` framing protocol):
// - Android: isolated game host worker (`DM_UE_HOST` / `DM_UE_HOST_LIB` / `DM_UE_MODULES`)
// - Desktop: optional `unoodle` executable (`DM_UNOODLE` or sibling next to `current_exe()`)
//
// Framing protocol (little-endian):
//   request:  u64(src.len()), u64(dst.len()), src[..src.len()]
//   reply:    u64(count) (0 = refused while worker stays alive; == dst.len() = decoded),
//             dst[..count] when count == dst.len()

use std::io::{self, Read, Write};
use std::process::Child;

/// Object-safe Oodle block decoder closure matching `UePakReader::set_oodle_decoder`.
pub(super) type OodleDecoder = Box<dyn FnMut(&[u8], &mut [u8]) -> io::Result<usize> + Send + Sync>;

/// RAII guard guaranteeing the child worker is killed and reaped on error or drop.
struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Sends one block request and reads the framed reply.
///
/// Returns:
/// - `Ok(Some(dst.len()))` when decoded cleanly.
/// - `Ok(None)` when the worker explicitly replied `0` (refused this block, pipe stays synced).
/// - `Err(_)` on I/O error, short reply, or wrong decoded length (pipe may be desynced; kill child).
fn block_status(
    mut request: impl Write,
    mut reply: impl Read,
    src: &[u8],
    dst: &mut [u8],
) -> io::Result<Option<usize>> {
    request.write_all(&(src.len() as u64).to_le_bytes())?;
    request.write_all(&(dst.len() as u64).to_le_bytes())?;
    request.write_all(src)?;
    request.flush()?;
    let mut count = [0u8; 8];
    reply.read_exact(&mut count)?;
    let got = u64::from_le_bytes(count);
    if got == 0 {
        return Ok(None);
    }
    if got != dst.len() as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Oodle worker returned wrong length {got} (expected {})",
                dst.len()
            ),
        ));
    }
    reply.read_exact(dst)?;
    Ok(Some(dst.len()))
}

#[cfg(test)]
fn block(request: impl Write, reply: impl Read, src: &[u8], dst: &mut [u8]) -> io::Result<usize> {
    match block_status(request, reply, src, dst)? {
        Some(n) => Ok(n),
        None => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Oodle worker refused block",
        )),
    }
}

/// Stateful subprocess client distinguishing per-block refusal (`Ok(None)`) from worker death.
pub(super) struct OodleClient {
    spawn: Box<dyn FnMut() -> io::Result<Child> + Send + Sync>,
    child: Option<ChildGuard>,
}

impl OodleClient {
    /// Decodes one block, returning `Ok(None)` if the worker refused the stream while staying alive.
    /// Any I/O or framing error kills and reaps the child before returning `Err`.
    pub(super) fn decode_or_refuse(
        &mut self,
        src: &[u8],
        dst: &mut [u8],
    ) -> io::Result<Option<usize>> {
        if self.child.is_none() {
            let spawned = (self.spawn)()?;
            self.child = Some(ChildGuard(spawned));
        }
        let guard = self.child.as_mut().unwrap();
        let (Some(stdin), Some(stdout)) = (guard.0.stdin.as_mut(), guard.0.stdout.as_mut()) else {
            self.child = None;
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "Oodle worker pipes unavailable",
            ));
        };
        let res = block_status(stdin, stdout, src, dst);
        if let Err(e) = res {
            // Drop runs kill + reap immediately so no desynced worker can survive.
            self.child = None;
            return Err(io::Error::new(e.kind(), format!("Oodle worker block: {e}")));
        }
        res
    }

    /// Decodes one block, converting an explicit refusal (`Ok(None)`) into `InvalidData`.
    pub(super) fn decode(&mut self, src: &[u8], dst: &mut [u8]) -> io::Result<usize> {
        match self.decode_or_refuse(src, dst)? {
            Some(n) => Ok(n),
            None => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Oodle worker refused block",
            )),
        }
    }

    /// Converts this client into an [`OodleDecoder`] closure.
    pub(super) fn into_closure(mut self) -> OodleDecoder {
        Box::new(move |src, dst| self.decode(src, dst))
    }
}

#[cfg(any(target_os = "android", test))]
fn profile_path_fallback(
    existing: Option<&std::ffi::OsStr>,
    modules: &str,
) -> Option<std::path::PathBuf> {
    if existing.is_some_and(|v| !v.is_empty()) || modules.is_empty() {
        return None;
    }
    let candidate = std::path::Path::new(modules).join("profile.bin");
    candidate.is_file().then_some(candidate)
}

#[cfg(target_os = "android")]
pub(super) fn new_client() -> Option<OodleClient> {
    use std::{
        env,
        path::Path,
        process::{Command, Stdio},
    };
    let var = |k| env::var(k).unwrap_or_default();
    let command = var("DM_UE_HOST");
    let worker = command
        .strip_prefix("/system/bin/linker64 ")
        .map(str::to_owned)?;
    let lib = var("DM_UE_HOST_LIB");
    let modules = var("DM_UE_MODULES");
    if !Path::new(&worker).is_absolute()
        || !worker.ends_with("/python/bin/nxpack_worker")
        || !lib.starts_with("libnxhost")
        || !lib.ends_with(".so")
        || lib.contains('/')
        || !Path::new(&modules).is_dir()
        || !var("PN_REWRITE_BESIDE_DONE").is_empty()
    {
        return None;
    }
    Some(OodleClient {
        spawn: Box::new(move || {
            // Pass paths as argv, with no shell or source interpolation.
            const LOAD: &str = "import ctypes,sys\nh=ctypes.CDLL(sys.argv[1])\na=(ctypes.c_char_p*3)(b'nxhost',sys.argv[2].encode(),None)\nsys.exit(h.nxhost_main(2,a))";
            let mut cmd = Command::new("/system/bin/linker64");
            cmd.args([&worker, "-I", "-c", LOAD, &lib, &modules])
                .env("DM_OODLE_SERVE", "1");
            if let Some(profile) =
                profile_path_fallback(env::var_os("DM_PROFILE_PATH").as_deref(), &modules)
            {
                cmd.env("DM_PROFILE_PATH", profile);
            }
            cmd.stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| io::Error::new(e.kind(), format!("Oodle host start: {e}")))
        }),
        child: None,
    })
}

#[cfg(not(target_os = "android"))]
fn discover_unoodle_from(
    env_override: Option<&std::ffi::OsStr>,
    current_exe: Option<&std::path::Path>,
) -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    if let Some(raw) = env_override {
        if !raw.is_empty() {
            let p = PathBuf::from(raw);
            return p.is_file().then_some(p);
        }
    }
    let dir = current_exe?.parent()?;
    #[cfg(windows)]
    let candidates = ["unoodle.exe", "unoodle"];
    #[cfg(not(windows))]
    let candidates = ["unoodle", "unoodle.exe"];
    for name in candidates {
        let p = dir.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

#[cfg(not(target_os = "android"))]
pub(super) fn new_client() -> Option<OodleClient> {
    use std::process::{Command, Stdio};
    let env_val = std::env::var_os("DM_UNOODLE");
    let exe_path = std::env::current_exe().ok();
    let bin = discover_unoodle_from(env_val.as_deref(), exe_path.as_deref())?;
    Some(OodleClient {
        spawn: Box::new(move || {
            Command::new(&bin)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| {
                    io::Error::new(e.kind(), format!("unoodle start ({}): {e}", bin.display()))
                })
        }),
        child: None,
    })
}

pub(super) fn new_block_decoder() -> Option<OodleDecoder> {
    new_client().map(OodleClient::into_closure)
}

pub(super) fn attach<R: Read + io::Seek>(pak: &mut archives::uepak::UePakReader<R>) {
    if let Some(decoder) = new_block_decoder() {
        pak.set_oodle_decoder(decoder);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::{Command, Stdio};
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn exact_framing_refusal_and_short_replies() {
        let mut req = Vec::new();
        let mut dst = [0u8; 3];
        let reply = [3u64.to_le_bytes().as_slice(), b"abc"].concat();
        assert_eq!(
            block(&mut req, reply.as_slice(), b"xy", &mut dst).unwrap(),
            3
        );
        assert_eq!(&dst, b"abc");
        assert_eq!(
            req,
            [2u64.to_le_bytes().as_slice(), &3u64.to_le_bytes(), b"xy"].concat()
        );
        // Zero reply is an explicit refusal (pipe remains synced).
        assert_eq!(
            block_status(io::sink(), [0u8; 8].as_slice(), b"xy", &mut dst).unwrap(),
            None
        );
        // Short/wrong replies are errors.
        for bad in [&reply[..7], &reply[..10], &[0u8; 8], &[255; 8]] {
            assert!(block(io::sink(), bad, b"xy", &mut dst).is_err());
        }
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn discover_unoodle_prefers_env_and_checks_sibling() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("pn_unoodle_disc_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        let env_bin = dir.join("custom_unoodle.exe");
        let sib_bin = dir.join(if cfg!(windows) {
            "unoodle.exe"
        } else {
            "unoodle"
        });
        let fake_exe = dir.join("peanuts-pack.exe");
        fs::write(&env_bin, b"stub").unwrap();
        fs::write(&sib_bin, b"stub").unwrap();
        fs::write(&fake_exe, b"stub").unwrap();

        // Explicit env var wins.
        assert_eq!(
            discover_unoodle_from(Some(env_bin.as_os_str()), Some(&fake_exe)),
            Some(env_bin.clone())
        );
        // Explicit env var pointing to a directory or missing path returns None (fail closed).
        assert_eq!(
            discover_unoodle_from(Some(dir.as_os_str()), Some(&fake_exe)),
            None
        );
        assert_eq!(
            discover_unoodle_from(
                Some(std::ffi::OsStr::new("/nonexistent/unoodle_missing_xyz")),
                Some(&fake_exe)
            ),
            None
        );
        // Empty env var falls back to sibling next to current_exe.
        assert_eq!(
            discover_unoodle_from(Some(std::ffi::OsStr::new("")), Some(&fake_exe)),
            Some(sib_bin.clone())
        );
        assert_eq!(discover_unoodle_from(None, Some(&fake_exe)), Some(sib_bin));
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn mock_unoodle_subprocess_protocol_refusal_and_drop() {
        // Minimal mock speaking the exact DM_OODLE_SERVE framing over stdin/stdout:
        // - if src == b"REFUSE": replies u64(0) and stays alive
        // - if src == b"BAD": replies u64(999) (triggers kill + reap)
        // - otherwise: replies u64(dst_len) + reversed src padded/truncated to dst_len
        const MOCK_PY: &str = r#"
import struct, sys
stdin, stdout = sys.stdin.buffer, sys.stdout.buffer
while True:
    hdr = stdin.read(16)
    if len(hdr) < 16:
        break
    sn, dn = struct.unpack('<QQ', hdr)
    src = stdin.read(sn)
    if len(src) < sn:
        break
    if src == b'REFUSE':
        stdout.write(struct.pack('<Q', 0))
    elif src == b'BAD':
        stdout.write(struct.pack('<Q', 999))
    else:
        out = (src[::-1] * ((dn // max(len(src), 1)) + 1))[:dn]
        stdout.write(struct.pack('<Q', len(out)) + out)
    stdout.flush()
"#;
        let py = if Command::new("python")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok()
        {
            "python"
        } else if Command::new("python3")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok()
        {
            "python3"
        } else {
            return;
        };

        let mut client = OodleClient {
            spawn: Box::new(move || {
                Command::new(py)
                    .args(["-u", "-c", MOCK_PY])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
            }),
            child: None,
        };

        // Normal decode.
        let mut dst = [0u8; 4];
        assert_eq!(client.decode_or_refuse(b"abcd", &mut dst).unwrap(), Some(4));
        assert_eq!(&dst, b"dcba");

        // Refusal keeps worker alive for the next request.
        assert_eq!(client.decode_or_refuse(b"REFUSE", &mut dst).unwrap(), None);
        assert_eq!(client.decode_or_refuse(b"1234", &mut dst).unwrap(), Some(4));
        assert_eq!(&dst, b"4321");

        // Bad length kills and reaps the worker; next decode restarts cleanly.
        assert!(client.decode_or_refuse(b"BAD", &mut dst).is_err());
        assert!(client.child.is_none());
        assert_eq!(client.decode_or_refuse(b"wxyz", &mut dst).unwrap(), Some(4));
        assert_eq!(&dst, b"zyxw");
        // Drop kills and reaps without hanging.
        drop(client);
    }

    #[test]
    fn profile_path_fallback_uses_modules_profile_only_when_unset() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("pn_oodle_prof_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        let profile = dir.join("profile.bin");
        let mods = dir.to_str().unwrap();

        assert_eq!(profile_path_fallback(None, mods), None);
        fs::write(&profile, b"RPNP").unwrap();
        assert_eq!(
            profile_path_fallback(None, mods),
            Some(profile.clone())
        );
        assert_eq!(
            profile_path_fallback(Some(std::ffi::OsStr::new("")), mods),
            Some(profile)
        );
        assert_eq!(
            profile_path_fallback(Some(std::ffi::OsStr::new("/custom/p.bin")), mods),
            None
        );
        let _ = fs::remove_dir_all(dir);
    }
}

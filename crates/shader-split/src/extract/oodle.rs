// SPDX-License-Identifier: GPL-3.0-only
//! The Android host's DM_OODLE_SERVE protocol (rt-horizon/decoder_run.rs).
//! Keep the game decoder in its existing isolated worker, never the pack process.
use std::io::{self, Read, Write};

fn block(
    mut request: impl Write,
    mut reply: impl Read,
    src: &[u8],
    dst: &mut [u8],
) -> io::Result<usize> {
    request.write_all(&(src.len() as u64).to_le_bytes())?;
    request.write_all(&(dst.len() as u64).to_le_bytes())?;
    request.write_all(src)?;
    request.flush()?;
    let mut count = [0; 8];
    reply.read_exact(&mut count)?;
    if u64::from_le_bytes(count) != dst.len() as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Oodle host refused block or returned wrong length",
        ));
    }
    reply.read_exact(dst)?;
    Ok(dst.len())
}

#[cfg(target_os = "android")]
pub(super) fn new_block_decoder()
-> Option<Box<dyn FnMut(&[u8], &mut [u8]) -> io::Result<usize> + Send + Sync>> {
    use std::{
        env,
        path::Path,
        process::{Child, Command, Stdio},
    };
    struct Host(Child);
    impl Drop for Host {
        fn drop(&mut self) {
            drop(self.0.stdin.take());
            let _ = self.0.wait();
        }
    }
    // Mirror ue_ondevice.DeviceOodle. Never wait on a concurrent rewrite in
    // this path; Python already coordinates that case using rewrite_wait.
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
    let mut child = None;
    Some(Box::new(move |src, dst| {
        if child.is_none() {
            // Pass paths as argv, with no shell or source interpolation.
            const LOAD: &str = "import ctypes,sys\nh=ctypes.CDLL(sys.argv[1])\na=(ctypes.c_char_p*3)(b'nxhost',sys.argv[2].encode(),None)\nsys.exit(h.nxhost_main(2,a))";
            child = Some(Host(Command::new("/system/bin/linker64")
                .args([&worker, "-I", "-c", LOAD, &lib, &modules])
                .env("DM_OODLE_SERVE", "1")
                .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
                .spawn().map_err(|e| io::Error::new(e.kind(), format!("Oodle host start: {e}")))?));
        }
        let host = &mut child.as_mut().unwrap().0;
        let res = block(host.stdin.as_mut().unwrap(), host.stdout.as_mut().unwrap(), src, dst);
        if let Err(e) = res {
            // An invalid length can leave the worker blocked writing a
            // response we will never read. Clearing `child` drops and reaps it.
            let _ = host.kill();
            child = None;
            return Err(io::Error::new(e.kind(), format!("Oodle host block: {e}")));
        }
        res
    }))
}

#[cfg(target_os = "android")]
pub(super) fn attach<R: Read + io::Seek>(pak: &mut archives::uepak::UePakReader<R>) {
    if let Some(decoder) = new_block_decoder() {
        pak.set_oodle_decoder(decoder);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_framing_and_short_replies() {
        let mut req = Vec::new();
        let mut dst = [0; 3];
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
        for bad in [&reply[..7], &reply[..10], &[0u8; 8], &[255; 8]] {
            assert!(block(io::sink(), bad, b"xy", &mut dst).is_err());
        }
    }
}

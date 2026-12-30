// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Pictures of the frame's textures and of what the GPU drew.

use super::*;

/// Where the pictures go: a folder, the capture's name and the replay's number.
pub(super) struct Pictures<'a> {
    pub(super) folder: &'a OsStr,
    pub(super) name: &'a OsStr,
    pub(super) replay: c_int,
    pub(super) flip: bool,
}

impl Pictures<'_> {
    pub(super) fn path(&self, rest: &str) -> CString {
        let mut p = self.folder.as_bytes().to_vec();
        p.push(b'/');
        p.extend(self.name.as_bytes());
        p.extend(rest.as_bytes());
        CString::new(p).unwrap_or_default()
    }

    /// Level 0 of an image as a PNG; what it was, and its path when there is one.
    ///
    /// # Safety
    ///
    /// `im` is held.
    pub(super) unsafe fn save(
        &self,
        im: *mut PnTexImg,
        rest: &str,
    ) -> (Option<Vec<u8>>, Option<CString>) {
        let path = self.path(&format!(".r{}_{rest}", self.replay));
        // SAFETY: the caller's.
        unsafe {
            let pixels = level_0(im);
            let size = [(*im).w, (*im).h];
            let shown = pixels
                .as_ref()
                .is_some_and(|p| picture(&path, p, size, (*im).f.vk, self.flip));
            (pixels, shown.then_some(path))
        }
    }
}

/// Whether a serial is among `--dump`'s.
pub(super) fn asked(dump: Option<&str>, serial: u64) -> bool {
    let serial = serial.to_string();
    dump.is_some_and(|d| d.split(',').any(|s| s == serial))
}

/// The textures the records name, after the last replay.
pub(super) fn dump_named(s: &State, a: &Args, to: &Pictures) {
    let mut seen = HashSet::new();
    for t in s.textures.iter().filter(|t| t.serial != 0) {
        let serial = t.serial;
        let im = vka_tex_acquire(serial);
        // SAFETY: held until it is dropped below.
        unsafe {
            let Some(i) = im.as_ref() else {
                if a.list {
                    println!("  ser={serial}: no image");
                }
                continue;
            };
            let again = !seen.insert(im.addr());
            if a.list {
                println!(
                    "  ser={serial} {}x{}x{} layers {} levels {} VkFormat {} NVN format {}{}{}{}",
                    i.w,
                    i.h,
                    i.depth,
                    i.layers,
                    i.levels,
                    i.f.vk,
                    Hex(i.d.format as u32 as u64),
                    if i.gpu_owned != 0 { " gpu-written" } else { "" },
                    if i.track != 0 { " tracked" } else { "" },
                    if again { " (same image as above)" } else { "" }
                );
            }
            let target = a.dump_targets && i.gpu_owned != 0 && i.f.kind < 3 && !again;
            if asked(a.dump.as_deref(), serial) || target {
                match to.save(im, &format!("{serial}.png")).1 {
                    Some(p) => println!("  ser={serial} → {}", p.to_string_lossy()),
                    None => println!("  ser={serial}: no picture (VkFormat {})", i.f.vk),
                }
            }
            vka_tex_drop(im);
        }
    }
}

/// Every GPU-written colour image alive after the last replay, and the `--dump` serials among them (an image no record names: one
/// only texture IDs bind).
pub(super) fn dump_live(a: &Args, to: &Pictures) {
    let mut live = vec![null_mut::<PnTexImg>(); 16384];
    // SAFETY: room for them; each is held until it is dropped below.
    unsafe {
        let n = vka_tex_live_refs(live.as_mut_ptr(), live.len() as c_int);
        for im in live.into_iter().take(n.max(0) as usize) {
            let i = &*im;
            let wanted = a.dump_gpu && i.gpu_owned != 0 || asked(a.dump.as_deref(), i.serial);
            if wanted && i.f.kind < 3 && i.w >= 64 && i.h >= 64 {
                let (serial, w, h, format) = (i.serial, i.w, i.h, i.f.vk);
                match to.save(im, &format!("g{serial}_{w}x{h}_f{format}.png")).1 {
                    Some(p) => println!(
                        "  gpu ser={serial} {w}x{h} VkFormat {format} → {}",
                        p.to_string_lossy()
                    ),
                    None => println!("  gpu ser={serial} {w}x{h}: no picture (VkFormat {format})"),
                }
            }
            vka_tex_drop(im);
        }
    }
    // --dump serials by the serial map (a serial whose image another serial made: its serial is that one's)
    for serial in a
        .dump
        .iter()
        .flat_map(|d| d.split(','))
        .map_while(|s| s.trim().parse().ok())
    {
        let im = vka_tex_acquire(serial);
        // SAFETY: held until it is dropped below.
        unsafe {
            let Some(i) = im.as_ref() else {
                println!("  ser={serial}: no image");
                continue;
            };
            let (w, h, format) = (i.w, i.h, i.f.vk);
            let name = format!("s{serial}_{w}x{h}_f{format}");
            let (pixels, path) = if i.f.kind < 3 {
                to.save(im, &format!("{name}.png"))
            } else {
                (None, None)
            };
            match path {
                Some(p) => println!(
                    "  ser={serial} (image of serial {}{}) {w}x{h} VkFormat {format} → {}",
                    i.serial,
                    if i.gpu_owned != 0 {
                        ", gpu-written"
                    } else {
                        ""
                    },
                    p.to_string_lossy()
                ),
                None => println!("  ser={serial}: no picture (VkFormat {format})"),
            }
            if let Some(pixels) = pixels {
                let raw = to.path(&format!(".r{}_{name}.raw", to.replay));
                if std::fs::write(png::path(&raw), &pixels).is_ok() {
                    println!(
                        "  ser={serial} raw level 0 ({} bytes) → {}",
                        pixels.len(),
                        raw.to_string_lossy()
                    );
                }
            }
            vka_tex_drop(im);
        }
    }
}

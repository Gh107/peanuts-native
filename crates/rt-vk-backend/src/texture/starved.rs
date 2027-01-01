// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Textures that went without memory: no image, or an image whose content could not be copied in. Both were for the
//! texture's whole life, a black or a stale surface until the game made it anew. They are tried again a second later, after
//! a prune that measures the memory first.

use super::Tex;
use super::registry::again_without_image;
use super::upload::UploadError;
use rt_texture::cache::PnTexCache;
use rt_texture::image::PnTexImg;
use rt_texture::serial_map::{pn_tex_map_del, pn_tex_map_get};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};

/// Frames until the next try.
const WAIT: u64 = 60;
/// Further interrupted uploads wait on the live images themselves.
const MOST: usize = 1024;

#[derive(Default)]
struct Starved {
    serials: Vec<u64>,
    /// The frame of the next try.
    again: u64,
}

impl Starved {
    fn add(&mut self, serial: u64, frame: u64) -> bool {
        if self.serials.contains(&serial) {
            return true;
        }
        if serial == 0 || self.serials.len() >= MOST {
            return false;
        }
        if self.serials.is_empty() {
            self.again = frame + WAIT;
        }
        self.serials.push(serial);
        true
    }

    /// Those to try again in `frame`.
    fn due(&mut self, frame: u64) -> Vec<u64> {
        if self.serials.is_empty() || frame < self.again {
            return Vec::new();
        }
        std::mem::take(&mut self.serials)
    }
}

static STARVED: Mutex<Starved> = Mutex::new(Starved {
    serials: Vec::new(),
    again: 0,
});

/// Keep the ordinary write scans from retrying a partial copy or publishing its stamp.
const WAITING: u8 = 1;
const INVALID: u8 = 2;
const OVERFLOW: u8 = 3;

impl Tex {
    /// Only a temporary failure goes on the same list as a missing image.
    #[cold]
    pub(super) fn upload_failed(&self, im: &mut PnTexImg, error: UploadError) {
        im.edged = 0;
        im.sb_ok = 0;
        im.upload_blocked = match error {
            UploadError::Invalid => INVALID,
            UploadError::NoMemory | UploadError::Interrupted => {
                if self.starved(im.serial) {
                    WAITING
                } else if im.serial != 0 && im.lk.live_ix != 0 {
                    OVERFLOW
                } else {
                    // Without a serial or a live slot, feed cannot find it to unblock it.
                    0
                }
            }
        };
    }

    /// The texture `serial` got no memory for its image or its content.
    #[cold]
    pub(super) fn starved(&self, serial: u64) -> bool {
        let frame = self.frame();
        let mut list = STARVED.lock().unwrap_or_else(PoisonError::into_inner);
        list.add(serial, frame)
    }

    /// The cache is locked and `im` is live in it.
    unsafe fn retry_upload(&self, c: *mut PnTexCache, im: *mut PnTexImg) {
        // SAFETY: the caller's contract.
        unsafe {
            if !(*im).par.is_null() || (*im).upload_blocked == INVALID {
                return;
            }
            let waiting = (*im).upload_blocked != 0;
            (*im).upload_blocked = 0;
            if (*im).gpu_owned != 0 {
                // Never overwrite GPU content directly. Recheck the fence and dirty pages.
                if waiting {
                    (*im).wbf_waiting = 1;
                    (*c).wbf_wait = 1;
                }
            } else {
                (*c).read_again(im);
                if (*im).cpu_dirty == 0 {
                    // Growing the redo list itself ran out of memory.
                    self.upload_failed(&mut *im, UploadError::NoMemory);
                }
            }
        }
    }

    /// The textures whose time has come are made or filled again at their next use; whether there were any.
    ///
    /// # Safety
    /// The caller holds the cache's lock; `c` is the cache.
    pub(super) unsafe fn feed(&self, c: *mut PnTexCache, frame: u64) -> bool {
        static SAID: AtomicU32 = AtomicU32::new(0);
        let due = STARVED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .due(frame);
        for &serial in &due {
            // SAFETY: the caller's contract; an entry's image is valid.
            unsafe {
                let Some(im) = pn_tex_map_get(&raw mut (*c).images, serial)
                    .as_ref()
                    .map(|e| e.im)
                    .or_else(|| {
                        // A shared image can outlive the serial it was made for.
                        // Only look for it when due and the serial has gone.
                        (*c).live()
                            .iter()
                            .copied()
                            .find(|&im| (*im).serial == serial && (*im).upload_blocked == WAITING)
                    })
                else {
                    continue; // the game let it go
                };
                if im.is_null() {
                    again_without_image(serial);
                    pn_tex_map_del(&raw mut (*c).images, serial);
                    super::lifetime::bump_image_epoch();
                } else {
                    self.retry_upload(c, im);
                }
            }
        }
        let mut count = due.len();
        // Only a full batch can have overflow. Avoid allocating more memory just to wait.
        if due.len() == MOST {
            // SAFETY: the cache is locked. Retrying can grow redo but never changes the live list.
            unsafe {
                for i in 0..(*c).live().len() {
                    let im = (*c).live()[i];
                    if (*im).upload_blocked == OVERFLOW {
                        self.retry_upload(c, im);
                        count += 1;
                    }
                }
            }
        }
        if !due.is_empty() && SAID.fetch_add(1, Relaxed) < 16 {
            self.log(format!(
                "{} textures with missing images or interrupted uploads are tried again (first: serial {})",
                count,
                due[0]
            ));
        }
        !due.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_starved_texture_is_due_once_after_the_wait() {
        let mut s = Starved::default();
        for (serial, frame) in [(0, 5), (7, 5), (7, 6), (8, 40)] {
            s.add(serial, frame);
        }
        assert!(s.due(5 + WAIT - 1).is_empty());
        // the later one does not wait longer: one try, one prune
        assert_eq!(s.due(5 + WAIT), [7, 8]);
        assert!(s.due(9999).is_empty());
        s.add(7, 100);
        assert!(s.due(100).is_empty() && s.due(100 + WAIT) == [7]);
        for i in 0..2 * MOST as u64 {
            s.add(i + 1, 0);
        }
        assert_eq!(s.serials.len(), MOST);
    }
}

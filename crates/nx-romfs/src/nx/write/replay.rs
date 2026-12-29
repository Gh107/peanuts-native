//! Retain encoded blocks until the current NCA header is known. Keep
//! earlier blocks when full, since the digest consumes them first.
use std::collections::HashMap;

const MIB: usize = 1 << 20;
const MAX_BYTES: usize = 128 * MIB;

// Limit the extra working set on phones under memory pressure. Without
// MemAvailable use a modest fixed allowance.
fn budget() -> usize {
    #[cfg(any(target_os = "android", target_os = "linux"))]
    if let Ok(info) = std::fs::read_to_string("/proc/meminfo") {
        if let Some(kib) = info.lines().find_map(|line| {
            line.strip_prefix("MemAvailable:")?
                .split_whitespace()
                .next()?
                .parse::<usize>()
                .ok()
        }) {
            return kib.saturating_mul(1024 / 64).min(MAX_BYTES);
        }
    }
    16 * MIB
}

pub(super) struct Replay {
    limit: usize,
    pages: Vec<Vec<u8>>,
    offsets: HashMap<u32, u32>,
}

impl Replay {
    pub fn new() -> Self {
        // Reserve space for reader buffers and the per-file digest table.
        Self::with_limit(budget().saturating_sub(16 * MIB))
    }

    pub fn with_limit(limit: usize) -> Self {
        Self {
            limit: limit.min(MAX_BYTES),
            pages: Vec::new(),
            offsets: HashMap::new(),
        }
    }

    pub fn get(&self, id: u32, len: usize) -> Option<&[u8]> {
        let at = *self.offsets.get(&id)? as usize;
        let pos = at % MIB;
        Some(&self.pages[at / MIB][pos..pos + len])
    }

    pub fn remember(&mut self, id: u32, encoded: &[u8]) {
        // Pages never move and never split a frame. Account separately
        // for the map so highly compressible data cannot grow it freely.
        let new_page = self
            .pages
            .last()
            .is_none_or(|p| p.len() + encoded.len() > MIB);
        let pages = self.pages.len() + usize::from(new_page);
        if pages * MIB + (self.offsets.len() + 1) * 32 > self.limit
            || self.offsets.try_reserve(1).is_err()
        {
            return;
        }
        if new_page {
            if self.pages.try_reserve(1).is_err() {
                return;
            }
            let mut page = Vec::new();
            if page.try_reserve_exact(MIB).is_err() {
                return;
            }
            self.pages.push(page);
        }
        let page = self.pages.last_mut().unwrap();
        let at = (pages - 1) * MIB + page.len();
        page.extend_from_slice(encoded);
        self.offsets.insert(id, at as u32);
    }

    pub fn clear(&mut self) {
        self.pages.clear();
        self.offsets = HashMap::new();
    }
}

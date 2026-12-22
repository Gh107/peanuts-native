// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Bounded O(1) shader-key-to-shard index with binary sidecar persistence (`<parts>.sidx`)
//! and a shard LRU victim selector exposed across the `pn_pso.h` C ABI.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{CStr, c_char};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

/// 8-byte magic header for `<parts>.sidx` sidecar files (`"PNSHIDX1"`).
pub const PN_PSO_SHARD_IDX_MAGIC: [u8; 8] = *b"PNSHIDX1";
/// Binary format version for `<parts>.sidx` sidecar files.
pub const PN_PSO_SHARD_IDX_VERSION: u32 = 1;
/// Maximum number of `(kind, key) -> shard_idx` entries kept in memory or loaded from disk.
pub const PN_PSO_SHARD_IDX_MAX_ENTRIES: usize = 262_144;
/// Minimum total device RAM (MiB) required for eager shard merging.
pub const PN_PSO_SHARD_MERGE_MIN_RAM_MB: u64 = 12_288;
/// Maximum combined main + shard cache bytes eligible for eager merge into runtime cache (256 MiB).
pub const PN_PSO_SHARD_MERGE_MAX_BYTES: u64 = 256u64 << 20;

const HEADER_BYTES: usize = 16;
const ENTRY_BYTES: usize = 24;

#[derive(Default)]
struct ShardIdxState {
    committed: HashMap<(u8, u64), u16>,
    pending: BTreeMap<u16, HashSet<(u8, u64)>>,
    hits: HashMap<(u8, u64), u16>,
}

fn global_idx() -> &'static RwLock<ShardIdxState> {
    static IDX: OnceLock<RwLock<ShardIdxState>> = OnceLock::new();
    IDX.get_or_init(|| RwLock::new(ShardIdxState::default()))
}

fn record_in(map: &mut HashMap<(u8, u64), u16>, kind: u8, key: u64, shard_idx: u16) {
    let entry_key = (kind, key);
    if let Some(slot) = map.get_mut(&entry_key) {
        *slot = shard_idx;
        return;
    }
    if map.len() >= PN_PSO_SHARD_IDX_MAX_ENTRIES {
        return;
    }
    map.insert(entry_key, shard_idx);
}

fn pending_len(pending: &BTreeMap<u16, HashSet<(u8, u64)>>) -> usize {
    pending.values().map(HashSet::len).sum()
}

fn record_pending(state: &mut ShardIdxState, kind: u8, key: u64, shard_idx: u16) {
    let entry_key = (kind, key);
    if state.pending.get(&shard_idx).is_some_and(|s| s.contains(&entry_key)) {
        return;
    }
    if !state.committed.contains_key(&entry_key)
        && state
            .committed
            .len()
            .saturating_add(pending_len(&state.pending))
            .saturating_add(state.hits.len())
            >= PN_PSO_SHARD_IDX_MAX_ENTRIES
    {
        return;
    }
    state.hits.remove(&entry_key);
    state.pending.entry(shard_idx).or_default().insert(entry_key);
}

fn record_hit_in(state: &mut ShardIdxState, kind: u8, key: u64, shard_idx: u16) {
    let entry_key = (kind, key);
    if state.committed.contains_key(&entry_key)
        || state.pending.values().any(|s| s.contains(&entry_key))
    {
        return;
    }
    if let Some(slot) = state.hits.get_mut(&entry_key) {
        *slot = shard_idx;
        return;
    }
    if state
        .committed
        .len()
        .saturating_add(pending_len(&state.pending))
        .saturating_add(state.hits.len())
        >= PN_PSO_SHARD_IDX_MAX_ENTRIES
    {
        return;
    }
    state.hits.insert(entry_key, shard_idx);
}

fn lookup_in(state: &ShardIdxState, kind: u8, key: u64) -> Option<u16> {
    let entry_key = (kind, key);
    for (&sidx, keys) in state.pending.iter().rev() {
        if keys.contains(&entry_key) {
            return Some(sidx);
        }
    }
    state
        .committed
        .get(&entry_key)
        .or_else(|| state.hits.get(&entry_key))
        .copied()
}

fn count_in(state: &ShardIdxState) -> usize {
    if state.pending.is_empty() && state.hits.is_empty() {
        return state.committed.len();
    }
    let mut extra = HashSet::new();
    for keys in state.pending.values() {
        for &k in keys {
            if !state.committed.contains_key(&k) {
                extra.insert(k);
            }
        }
    }
    for &k in state.hits.keys() {
        if !state.committed.contains_key(&k) {
            extra.insert(k);
        }
    }
    state.committed.len().saturating_add(extra.len())
}

fn commit_up_to(state: &mut ShardIdxState, flushed_idx: u16) {
    let ready: Vec<u16> = state
        .pending
        .range(..=flushed_idx)
        .map(|(&idx, _)| idx)
        .collect();
    for sidx in ready {
        if let Some(keys) = state.pending.remove(&sidx) {
            for (kind, key) in keys {
                state.hits.remove(&(kind, key));
                record_in(&mut state.committed, kind, key, sidx);
            }
        }
    }
}

fn shift_pending(state: &mut ShardIdxState, dropped_idx: u16) {
    state.pending.remove(&dropped_idx);
    let upper = state.pending.split_off(&dropped_idx);
    for (sidx, keys) in upper {
        if sidx == 0 {
            continue;
        }
        state.pending.entry(sidx - 1).or_default().extend(keys);
    }
    state.hits.retain(|_, sidx| {
        if *sidx == dropped_idx {
            return false;
        }
        if *sidx > dropped_idx {
            *sidx -= 1;
        }
        true
    });
}

fn map_shard(remap: &[i32], old_idx: u16) -> Option<u16> {
    let &new_idx = remap.get(usize::from(old_idx))?;
    if new_idx < 0 {
        return None;
    }
    u16::try_from(new_idx).ok()
}

fn remap_state(state: &mut ShardIdxState, remap: &[i32]) {
    if remap.is_empty() {
        state.committed.clear();
        state.pending.clear();
        state.hits.clear();
        return;
    }
    let mut next_committed = HashMap::with_capacity(state.committed.len());
    for (&key, &old_idx) in &state.committed {
        if let Some(new_idx) = map_shard(remap, old_idx) {
            next_committed.insert(key, new_idx);
        }
    }
    state.committed = next_committed;

    let old_pending = std::mem::take(&mut state.pending);
    for (old_idx, keys) in old_pending {
        if let Some(new_idx) = map_shard(remap, old_idx) {
            state.pending.entry(new_idx).or_default().extend(keys);
        }
    }

    let mut next_hits = HashMap::with_capacity(state.hits.len());
    for (&key, &old_idx) in &state.hits {
        if let Some(new_idx) = map_shard(remap, old_idx) {
            next_hits.insert(key, new_idx);
        }
    }
    state.hits = next_hits;
}

fn decode_entries(body: &[u8], count: usize) -> Option<HashMap<(u8, u64), u16>> {
    if body.len() != count.checked_mul(ENTRY_BYTES)? {
        return None;
    }
    let mut map = HashMap::with_capacity(count);
    for chunk in body.chunks_exact(ENTRY_BYTES) {
        if chunk[1..8] != [0u8; 7] || chunk[18..24] != [0u8; 6] {
            return None;
        }
        let kind = chunk[0];
        let key = u64::from_le_bytes(chunk[8..16].try_into().ok()?);
        let shard_idx = u16::from_le_bytes(chunk[16..18].try_into().ok()?);
        map.insert((kind, key), shard_idx);
    }
    Some(map)
}

fn encode_index(map: &HashMap<(u8, u64), u16>) -> Option<Vec<u8>> {
    if map.len() > PN_PSO_SHARD_IDX_MAX_ENTRIES {
        return None;
    }
    let count = map.len() as u32;
    let total = HEADER_BYTES.checked_add(map.len().checked_mul(ENTRY_BYTES)?)?;
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&PN_PSO_SHARD_IDX_MAGIC);
    out.extend_from_slice(&PN_PSO_SHARD_IDX_VERSION.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    for (&(kind, key), &shard_idx) in map {
        let mut rec = [0u8; ENTRY_BYTES];
        rec[0] = kind;
        rec[8..16].copy_from_slice(&key.to_le_bytes());
        rec[16..18].copy_from_slice(&shard_idx.to_le_bytes());
        out.extend_from_slice(&rec);
    }
    Some(out)
}

fn tmp_path_for(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".tmp");
    PathBuf::from(os)
}

/// Loads and validates a `<parts>.sidx` file into a fresh map without mutating global state.
pub fn load_from_path(path: &Path) -> Option<HashMap<(u8, u64), u16>> {
    if path.as_os_str().is_empty() {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    if file_len < HEADER_BYTES as u64 {
        return None;
    }
    let mut hdr = [0u8; HEADER_BYTES];
    file.read_exact(&mut hdr).ok()?;
    if hdr[0..8] != PN_PSO_SHARD_IDX_MAGIC {
        return None;
    }
    let version = u32::from_le_bytes(hdr[8..12].try_into().ok()?);
    if version != PN_PSO_SHARD_IDX_VERSION {
        return None;
    }
    let count = u32::from_le_bytes(hdr[12..16].try_into().ok()?) as usize;
    if count > PN_PSO_SHARD_IDX_MAX_ENTRIES {
        return None;
    }
    let body_len = (count as u64).checked_mul(ENTRY_BYTES as u64)?;
    let expected_len = (HEADER_BYTES as u64).checked_add(body_len)?;
    if file_len != expected_len {
        return None;
    }
    let mut body = vec![0u8; count * ENTRY_BYTES];
    if !body.is_empty() {
        file.read_exact(&mut body).ok()?;
    }
    decode_entries(&body, count)
}

fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> bool {
    if path.as_os_str().is_empty() {
        return false;
    }
    let tmp = tmp_path_for(path);
    let write_ok = (|| -> std::io::Result<()> {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.flush()?;
        f.sync_all()?;
        Ok(())
    })();
    if write_ok.is_err() {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    if fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    true
}

/// Atomically writes `map` to `path` via `<path>.tmp` and rename.
pub fn save_to_path(path: &Path, map: &HashMap<(u8, u64), u16>) -> bool {
    let Some(bytes) = encode_index(map) else {
        return false;
    };
    write_bytes_atomic(path, &bytes)
}

/// Returns the bounded open-shard LRU cap for the given total RAM (MiB) and backend.
///
/// PanVK stays at `2` due to shader/cache RAM pressure. Other backends scale conservatively:
/// `< 8192` -> `2`, `8192..12287` -> `4`, `12288..16383` -> `6`, `>= 16384` -> `8`.
pub fn shard_lru_cap(total_ram_mb: u64, is_panvk: bool) -> u32 {
    if is_panvk {
        return 2;
    }
    if total_ram_mb < 8_192 {
        2
    } else if total_ram_mb < 12_288 {
        4
    } else if total_ram_mb < 16_384 {
        6
    } else {
        8
    }
}

/// Returns whether shards should be eagerly merged into the runtime pipeline cache.
///
/// Disabled on PanVK and devices under `12288` MiB RAM. Uses checked addition against
/// [`PN_PSO_SHARD_MERGE_MAX_BYTES`] (`256 MiB`) to prevent overflow.
pub fn shard_can_merge(
    total_ram_mb: u64,
    is_panvk: bool,
    cur_bytes: u64,
    shard_bytes: u64,
) -> bool {
    if is_panvk || total_ram_mb < PN_PSO_SHARD_MERGE_MIN_RAM_MB {
        return false;
    }
    cur_bytes
        .checked_add(shard_bytes)
        .is_some_and(|total| total <= PN_PSO_SHARD_MERGE_MAX_BYTES)
}

/// C ABI of [`shard_lru_cap`].
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_shard_lru_cap(total_ram_mb: u64, is_panvk: u8) -> u32 {
    shard_lru_cap(total_ram_mb, is_panvk != 0)
}

/// C ABI of [`shard_can_merge`]: returns `1` when merge is allowed, else `0`.
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_shard_can_merge(
    total_ram_mb: u64,
    is_panvk: u8,
    cur_bytes: u64,
    shard_bytes: u64,
) -> u8 {
    u8::from(shard_can_merge(
        total_ram_mb,
        is_panvk != 0,
        cur_bytes,
        shard_bytes,
    ))
}

/// Selects the least-recently-used open shard index to evict when `open_count >= cap`.
///
/// Returns `-1` when no eviction is required or no shard is open.
pub fn pick_victim(last_used: &[u64], is_open: &[u8], cap: u32) -> i32 {
    let n = last_used.len().min(is_open.len());
    let mut open_n: u32 = 0;
    let mut oldest: Option<(u64, usize)> = None;
    for i in 0..n {
        if is_open[i] == 0 {
            continue;
        }
        open_n = open_n.saturating_add(1);
        let lu = last_used[i];
        match oldest {
            None => oldest = Some((lu, i)),
            Some((best_lu, _)) if lu < best_lu => oldest = Some((lu, i)),
            _ => {}
        }
    }
    if open_n >= cap
        && let Some((_, victim)) = oldest
    {
        return i32::try_from(victim).unwrap_or(-1);
    }
    -1
}

/// Plans which cold shards to probe and the maximum number of cold opens allowed.
///
/// When the index is populated, only the indexed shard (if in range) is probed; misses return
/// `None` (zero disk reads). When unindexed and `n_shards > cap`, synchronous frame builds skip
/// cold probing (`None`) and async builds probe at most the 2 newest cold shards.
pub fn plan_cold_scan(
    n_shards: i32,
    cap: i32,
    is_sync_frame: bool,
    kind: u8,
    key: u64,
    map: &HashMap<(u8, u64), u16>,
) -> Option<(i32, i32, i32)> {
    if n_shards <= 0 {
        return None;
    }
    if !map.is_empty() {
        let &idx = map.get(&(kind, key))?;
        let i = i32::from(idx);
        return (i < n_shards).then_some((i, i, 1));
    }
    if n_shards > cap {
        return (!is_sync_frame).then_some((0, n_shards - 1, 2));
    }
    Some((0, n_shards - 1, n_shards))
}

/// Clears all entries from the process-wide shader-key-to-shard index.
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_shard_idx_reset() {
    let _ = std::panic::catch_unwind(|| {
        if let Ok(mut guard) = global_idx().write() {
            guard.committed.clear();
            guard.pending.clear();
            guard.hits.clear();
        }
    });
}

/// Loads a `<parts>.sidx` sidecar file into the process-wide index.
///
/// Returns `false` if `path` is null, invalid, corrupt, truncated, or oversized; on failure the
/// existing in-memory index is left unchanged.
///
/// # Safety
/// `path` must be null or a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_shard_idx_load(path: *const c_char) -> bool {
    if path.is_null() {
        return false;
    }
    // SAFETY: non-null NUL-terminated string per contract.
    let Ok(path_str) = (unsafe { CStr::from_ptr(path) }).to_str() else {
        return false;
    };
    if path_str.is_empty() {
        return false;
    }
    std::panic::catch_unwind(|| {
        let Some(loaded) = load_from_path(Path::new(path_str)) else {
            return false;
        };
        let Ok(mut guard) = global_idx().write() else {
            return false;
        };
        guard.committed = loaded;
        guard.pending.clear();
        guard.hits.clear();
        true
    })
    .unwrap_or(false)
}

/// Atomically saves the committed entries of the process-wide index to `<parts>.sidx` at `path`.
///
/// Encodes under the read lock and performs all file I/O and `sync_all` after releasing the lock.
///
/// # Safety
/// `path` must be null or a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_shard_idx_save(path: *const c_char) -> bool {
    if path.is_null() {
        return false;
    }
    // SAFETY: non-null NUL-terminated string per contract.
    let Ok(path_str) = (unsafe { CStr::from_ptr(path) }).to_str() else {
        return false;
    };
    if path_str.is_empty() {
        return false;
    }
    std::panic::catch_unwind(|| {
        let bytes = {
            let Ok(guard) = global_idx().read() else {
                return None;
            };
            encode_index(&guard.committed)
        }?;
        Some(write_bytes_atomic(Path::new(path_str), &bytes))
    })
    .ok()
    .flatten()
    .unwrap_or(false)
}

/// Records `(kind, key) -> shard_idx` as pending for an active in-flight shard (bounded to
/// [`PN_PSO_SHARD_IDX_MAX_ENTRIES`]). Pending entries are not persisted until their shard is
/// committed via [`pn_pso_shard_idx_op`].
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_shard_idx_record(kind: u8, key: u64, shard_idx: u16) {
    let _ = std::panic::catch_unwind(|| {
        if let Ok(mut guard) = global_idx().write() {
            record_pending(&mut guard, kind, key, shard_idx);
        }
    });
}

/// Records an in-memory lazy cold-probe hit `(kind, key) -> shard_idx` without marking the index
/// authoritative, so other unindexed keys in pre-index caches continue cold scanning.
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_shard_idx_record_hit(kind: u8, key: u64, shard_idx: u16) {
    let _ = std::panic::catch_unwind(|| {
        if let Ok(mut guard) = global_idx().write() {
            record_hit_in(&mut guard, kind, key, shard_idx);
        }
    });
}

/// Drops pending entries for an empty shard `dropped_idx` and shifts higher pending shard indices
/// down by 1 so they match `g_shards[]` after skipping the empty flush.
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_shard_idx_shift_pending(dropped_idx: u16) {
    let _ = std::panic::catch_unwind(|| {
        if let Ok(mut guard) = global_idx().write() {
            shift_pending(&mut guard, dropped_idx);
        }
    });
}

/// Looks up `(kind, key)` in the process-wide index, returning `shard_idx` or `-1` if missing.
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_shard_idx_lookup(kind: u8, key: u64) -> i32 {
    std::panic::catch_unwind(|| {
        let Ok(guard) = global_idx().read() else {
            return -1;
        };
        lookup_in(&guard, kind, key).map(i32::from).unwrap_or(-1)
    })
    .unwrap_or(-1)
}

/// Returns the number of unique entries currently stored in the process-wide index.
#[unsafe(no_mangle)]
pub extern "C" fn pn_pso_shard_idx_count() -> u32 {
    std::panic::catch_unwind(|| {
        let Ok(guard) = global_idx().read() else {
            return 0;
        };
        u32::try_from(count_in(&guard)).unwrap_or(u32::MAX)
    })
    .unwrap_or(0)
}

/// C ABI of [`pick_victim`]: returns the open shard index to evict when `open_count >= cap`,
/// or `-1` when no eviction is needed or pointers are null.
///
/// # Safety
/// When `n > 0`, `last_used` must point to `n` readable `u64` values and `is_open` must point
/// to `n` readable `u8` flags.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_shard_pick_victim(
    last_used: *const u64,
    is_open: *const u8,
    n: u32,
    cap: u32,
) -> i32 {
    if n == 0 || last_used.is_null() || is_open.is_null() {
        return -1;
    }
    let len = n as usize;
    // SAFETY: caller guarantees `n` readable elements for both non-null pointers.
    let (lu, op) = unsafe {
        (
            core::slice::from_raw_parts(last_used, len),
            core::slice::from_raw_parts(is_open, len),
        )
    };
    std::panic::catch_unwind(|| pick_victim(lu, op, cap)).unwrap_or(-1)
}

/// C ABI of [`plan_cold_scan`]: writes the inclusive `[lo, hi]` shard range and returns the max
/// cold-shard probe budget (`0` = skip cold scan completely).
///
/// # Safety
/// `out_lo` and `out_hi` must be valid writable pointers (or null, in which case `0` is returned).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_shard_idx_plan(
    n_shards: i32,
    cap: i32,
    is_sync_frame: bool,
    kind: u8,
    key: u64,
    out_lo: *mut i32,
    out_hi: *mut i32,
) -> i32 {
    if out_lo.is_null() || out_hi.is_null() {
        return 0;
    }
    let res = std::panic::catch_unwind(|| {
        let Ok(guard) = global_idx().read() else {
            return None;
        };
        if n_shards <= 0 {
            return None;
        }
        if let Some(idx) = lookup_in(&guard, kind, key) {
            let i = i32::from(idx);
            return (i < n_shards).then_some((i, i, 1));
        }
        if !guard.committed.is_empty() || !guard.pending.is_empty() {
            return None;
        }
        plan_cold_scan(n_shards, cap, is_sync_frame, kind, key, &guard.committed)
    })
    .unwrap_or(None);
    let Some((lo, hi, budget)) = res else {
        return 0;
    };
    // SAFETY: caller guarantees non-null writable pointers.
    unsafe {
        *out_lo = lo;
        *out_hi = hi;
    }
    budget
}

/// Performs a sidecar operation on `<parts_path>.sidx`: `op < 0` removes the file and resets the
/// index, `op == 0` loads the file outside the lock, and `op >= 1` commits pending entries up to
/// shard `op - 1`, encodes under the lock, and atomically writes outside the lock when non-empty.
///
/// # Safety
/// `parts_path` must be null or a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_shard_idx_op(parts_path: *const c_char, op: i32) {
    if parts_path.is_null() {
        return;
    }
    // SAFETY: non-null NUL-terminated string per contract.
    let Ok(base) = (unsafe { CStr::from_ptr(parts_path) }).to_str() else {
        return;
    };
    if base.is_empty() {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        let path = PathBuf::from(format!("{base}.sidx"));
        if op < 0 {
            let _ = fs::remove_file(&path);
            if let Ok(mut guard) = global_idx().write() {
                guard.committed.clear();
                guard.pending.clear();
                guard.hits.clear();
            }
        } else if op == 0 {
            if let Some(loaded) = load_from_path(&path)
                && let Ok(mut guard) = global_idx().write()
            {
                guard.committed = loaded;
                guard.pending.clear();
                guard.hits.clear();
            }
        } else {
            let flushed_idx = u16::try_from(op - 1).unwrap_or(u16::MAX);
            let bytes = {
                let Ok(mut guard) = global_idx().write() else {
                    return;
                };
                commit_up_to(&mut guard, flushed_idx);
                if guard.committed.is_empty() {
                    return;
                }
                encode_index(&guard.committed)
            };
            if let Some(buf) = bytes {
                let _ = write_bytes_atomic(&path, &buf);
            }
        }
    });
}

/// Remaps shard indices in memory after merged or empty shards are removed and updates
/// `<parts_path>.sidx` outside the lock.
///
/// Entries whose old shard maps to `< 0` (or `>= len`) are dropped. If no committed entries
/// remain, `<parts_path>.sidx` is removed; otherwise the compacted index is written atomically.
///
/// # Safety
/// `parts_path` must be null or a valid NUL-terminated string. When `len > 0`, `remap` must
/// point to `len` readable `i32` entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pso_shard_idx_remap(
    parts_path: *const c_char,
    remap: *const i32,
    len: i32,
) {
    if parts_path.is_null() || (len > 0 && remap.is_null()) || len < 0 {
        return;
    }
    // SAFETY: non-null NUL-terminated string per contract.
    let Ok(base) = (unsafe { CStr::from_ptr(parts_path) }).to_str() else {
        return;
    };
    if base.is_empty() {
        return;
    }
    let slice = if len == 0 {
        &[]
    } else {
        // SAFETY: caller guarantees `len` readable `i32` entries for non-null `remap`.
        unsafe { core::slice::from_raw_parts(remap, len as usize) }
    };
    let _ = std::panic::catch_unwind(|| {
        let path = PathBuf::from(format!("{base}.sidx"));
        let bytes = {
            let Ok(mut guard) = global_idx().write() else {
                return;
            };
            remap_state(&mut guard, slice);
            if guard.committed.is_empty() {
                None
            } else {
                encode_index(&guard.committed)
            }
        };
        if let Some(buf) = bytes {
            let _ = write_bytes_atomic(&path, &buf);
        } else {
            let _ = fs::remove_file(&path);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn unique_temp_path(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "rt_pso_shard_idx_{}_{}_{}.sidx",
            tag,
            std::process::id(),
            n
        ))
    }

    #[test]
    fn insert_lookup_and_overwrite() {
        let mut map = HashMap::new();
        assert_eq!(map.get(&(1, 42)), None);
        record_in(&mut map, 1, 42, 3);
        record_in(&mut map, 2, 42, 7);
        assert_eq!(map.get(&(1, 42)), Some(&3));
        assert_eq!(map.get(&(2, 42)), Some(&7));
        record_in(&mut map, 1, 42, 11);
        assert_eq!(map.get(&(1, 42)), Some(&11));
        assert_eq!(map.len(), 2);
    }

    #[test]
    fn capacity_limit_drops_new_keys_but_allows_overwrite() {
        let mut map = HashMap::with_capacity(PN_PSO_SHARD_IDX_MAX_ENTRIES);
        for i in 0..PN_PSO_SHARD_IDX_MAX_ENTRIES {
            map.insert((1, i as u64), (i % 16) as u16);
        }
        assert_eq!(map.len(), PN_PSO_SHARD_IDX_MAX_ENTRIES);
        record_in(&mut map, 1, PN_PSO_SHARD_IDX_MAX_ENTRIES as u64 + 1, 9);
        assert_eq!(map.len(), PN_PSO_SHARD_IDX_MAX_ENTRIES);
        assert_eq!(
            map.get(&(1, PN_PSO_SHARD_IDX_MAX_ENTRIES as u64 + 1)),
            None
        );
        record_in(&mut map, 1, 5, 99);
        assert_eq!(map.get(&(1, 5)), Some(&99));
    }

    #[test]
    fn atomic_save_and_load_roundtrip() {
        let path = unique_temp_path("roundtrip");
        let tmp = tmp_path_for(&path);
        let mut map = HashMap::new();
        record_in(&mut map, 1, 0x1111_2222_3333_4444, 0);
        record_in(&mut map, 2, 0xdead_beef_cafe_babe, 5);
        record_in(&mut map, 4, 0xffff_ffff_ffff_ffff, 255);

        assert!(save_to_path(&path, &map));
        assert!(!tmp.exists(), "temporary file should be renamed away");
        let loaded = load_from_path(&path).expect("valid sidecar should load");
        assert_eq!(loaded, map);

        // Overwrite existing file atomically with a new map.
        let mut map2 = HashMap::new();
        record_in(&mut map2, 1, 99, 2);
        assert!(save_to_path(&path, &map2));
        assert!(!tmp.exists());
        assert_eq!(load_from_path(&path).expect("overwrite load"), map2);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn rejects_corrupt_truncated_wrong_version_and_oversized_files() {
        let path = unique_temp_path("corrupt");

        // Too short (< 16 bytes)
        fs::write(&path, b"PNSHIDX1").unwrap();
        assert!(load_from_path(&path).is_none());

        // Bad magic
        let mut bad_magic = [0u8; HEADER_BYTES];
        bad_magic[0..8].copy_from_slice(b"BADMAGIC");
        bad_magic[8..12].copy_from_slice(&PN_PSO_SHARD_IDX_VERSION.to_le_bytes());
        fs::write(&path, bad_magic).unwrap();
        assert!(load_from_path(&path).is_none());

        // Wrong version
        let mut bad_ver = [0u8; HEADER_BYTES];
        bad_ver[0..8].copy_from_slice(&PN_PSO_SHARD_IDX_MAGIC);
        bad_ver[8..12].copy_from_slice(&2u32.to_le_bytes());
        fs::write(&path, bad_ver).unwrap();
        assert!(load_from_path(&path).is_none());

        // Oversized entry count
        let mut oversized = [0u8; HEADER_BYTES];
        oversized[0..8].copy_from_slice(&PN_PSO_SHARD_IDX_MAGIC);
        oversized[8..12].copy_from_slice(&PN_PSO_SHARD_IDX_VERSION.to_le_bytes());
        oversized[12..16].copy_from_slice(&((PN_PSO_SHARD_IDX_MAX_ENTRIES as u32) + 1).to_le_bytes());
        fs::write(&path, oversized).unwrap();
        assert!(load_from_path(&path).is_none());

        // Truncated body (claims 2 entries, provides 1)
        let mut trunc = Vec::with_capacity(HEADER_BYTES + ENTRY_BYTES);
        trunc.extend_from_slice(&PN_PSO_SHARD_IDX_MAGIC);
        trunc.extend_from_slice(&PN_PSO_SHARD_IDX_VERSION.to_le_bytes());
        trunc.extend_from_slice(&2u32.to_le_bytes());
        trunc.extend_from_slice(&[0u8; ENTRY_BYTES]);
        fs::write(&path, &trunc).unwrap();
        assert!(load_from_path(&path).is_none());

        // Trailing garbage byte
        let mut trailing = Vec::with_capacity(HEADER_BYTES + ENTRY_BYTES + 1);
        trailing.extend_from_slice(&PN_PSO_SHARD_IDX_MAGIC);
        trailing.extend_from_slice(&PN_PSO_SHARD_IDX_VERSION.to_le_bytes());
        trailing.extend_from_slice(&1u32.to_le_bytes());
        trailing.extend_from_slice(&[0u8; ENTRY_BYTES]);
        trailing.push(0xaa);
        fs::write(&path, &trailing).unwrap();
        assert!(load_from_path(&path).is_none());

        // Non-zero padding byte
        let mut bad_pad = Vec::with_capacity(HEADER_BYTES + ENTRY_BYTES);
        bad_pad.extend_from_slice(&PN_PSO_SHARD_IDX_MAGIC);
        bad_pad.extend_from_slice(&PN_PSO_SHARD_IDX_VERSION.to_le_bytes());
        bad_pad.extend_from_slice(&1u32.to_le_bytes());
        let mut rec = [0u8; ENTRY_BYTES];
        rec[3] = 1;
        bad_pad.extend_from_slice(&rec);
        fs::write(&path, &bad_pad).unwrap();
        assert!(load_from_path(&path).is_none());

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn pick_victim_selects_oldest_open_only_at_or_above_cap() {
        assert_eq!(pick_victim(&[], &[], 2), -1);
        assert_eq!(pick_victim(&[10, 5, 1], &[0, 0, 0], 1), -1);
        assert_eq!(pick_victim(&[10, 5, 1], &[1, 0, 0], 2), -1);
        assert_eq!(pick_victim(&[10, 5, 1], &[1, 1, 0], 2), 1);
        assert_eq!(pick_victim(&[10, 5, 1], &[1, 0, 1], 2), 2);
        // Handles u64::MAX timestamp cleanly and breaks ties by lowest index.
        assert_eq!(pick_victim(&[u64::MAX, u64::MAX], &[1, 1], 2), 0);
        assert_eq!(pick_victim(&[3, 3, 2], &[1, 1, 0], 2), 0);
        assert_eq!(pick_victim(&[10, 20], &[1, 1], 0), 0);
    }

    #[test]
    fn plan_cold_scan_covers_indexed_sync_and_async_modes() {
        let empty = HashMap::new();
        assert_eq!(plan_cold_scan(0, 2, false, 1, 10, &empty), None);
        assert_eq!(plan_cold_scan(2, 2, true, 1, 10, &empty), Some((0, 1, 2)));
        // Unindexed with n_shards > cap: skip sync frame, cap async to 2 newest.
        assert_eq!(plan_cold_scan(8, 2, true, 1, 10, &empty), None);
        assert_eq!(plan_cold_scan(8, 2, false, 1, 10, &empty), Some((0, 7, 2)));

        let mut indexed = HashMap::new();
        record_in(&mut indexed, 1, 10, 5);
        // Hit probes only shard 5; miss skips completely; out-of-range shard skips completely.
        assert_eq!(plan_cold_scan(8, 2, true, 1, 10, &indexed), Some((5, 5, 1)));
        assert_eq!(plan_cold_scan(8, 2, false, 1, 99, &indexed), None);
        assert_eq!(plan_cold_scan(4, 2, false, 1, 10, &indexed), None);
    }

    #[test]
    fn unflushed_pending_excluded_from_commit_and_shift_on_empty() {
        let mut st = ShardIdxState::default();
        record_pending(&mut st, 1, 100, 0);
        record_pending(&mut st, 1, 200, 1);
        record_pending(&mut st, 1, 100, 1); // overlaps key 100 in shard 1 while shard 0 flushes
        assert_eq!(lookup_in(&st, 1, 100), Some(1));
        assert_eq!(count_in(&st), 2);

        // Committing shard 0 must persist key 100 -> 0 and exclude unflushed shard 1 entries.
        commit_up_to(&mut st, 0);
        assert_eq!(st.committed.get(&(1, 100)), Some(&0));
        assert_eq!(st.committed.get(&(1, 200)), None);
        assert_eq!(st.pending.get(&0), None);
        assert!(st.pending.contains_key(&1));

        // Empty shard 1 drops shard 1 and shifts shard 2 down to shard 1.
        let mut st2 = ShardIdxState::default();
        record_pending(&mut st2, 1, 10, 0);
        record_pending(&mut st2, 1, 20, 1);
        record_pending(&mut st2, 1, 30, 2);
        commit_up_to(&mut st2, 0);
        shift_pending(&mut st2, 1);
        assert_eq!(lookup_in(&st2, 1, 20), None);
        assert_eq!(lookup_in(&st2, 1, 30), Some(1));
        commit_up_to(&mut st2, 1);
        assert_eq!(st2.committed.get(&(1, 10)), Some(&0));
        assert_eq!(st2.committed.get(&(1, 30)), Some(&1));
    }

    fn ffi_test_lock() -> std::sync::MutexGuard<'static, ()> {
        static MU: OnceLock<std::sync::Mutex<()>> = OnceLock::new();
        MU.get_or_init(|| std::sync::Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn ffi_roundtrip_and_null_safety() {
        let _guard = ffi_test_lock();
        pn_pso_shard_idx_reset();
        assert_eq!(pn_pso_shard_idx_count(), 0);
        assert_eq!(pn_pso_shard_idx_lookup(1, 100), -1);

        // SAFETY: null pointers are explicitly handled and return false / -1.
        unsafe {
            assert!(!pn_pso_shard_idx_load(core::ptr::null()));
            assert!(!pn_pso_shard_idx_save(core::ptr::null()));
            assert_eq!(pn_pso_shard_pick_victim(core::ptr::null(), core::ptr::null(), 4, 2), -1);
        }

        pn_pso_shard_idx_record(1, 0xabc, 4);
        pn_pso_shard_idx_record(2, 0xdef, 9);
        assert_eq!(pn_pso_shard_idx_count(), 2);
        assert_eq!(pn_pso_shard_idx_lookup(1, 0xabc), 4);
        assert_eq!(pn_pso_shard_idx_lookup(2, 0xdef), 9);

        let base = std::env::temp_dir().join(format!("rt_pso_shard_idx_ffi_{}", std::process::id()));
        let path = PathBuf::from(format!("{}.sidx", base.to_str().unwrap()));
        let cbase = CString::new(base.to_str().unwrap()).unwrap();
        let cpath = CString::new(path.to_str().unwrap()).unwrap();
        // Committing up to shard 4 saves only shard 4 and excludes unflushed shard 9.
        // SAFETY: valid NUL-terminated C strings.
        unsafe {
            pn_pso_shard_idx_op(cbase.as_ptr(), 1 + 4);
        }
        let only_s4 = load_from_path(&path).expect("saved shard 4 sidecar");
        assert_eq!(only_s4.len(), 1);
        assert_eq!(only_s4.get(&(1, 0xabc)), Some(&4));
        assert_eq!(only_s4.get(&(2, 0xdef)), None);

        // Committing up to shard 9 persists both entries.
        // SAFETY: valid NUL-terminated C strings.
        unsafe {
            pn_pso_shard_idx_op(cbase.as_ptr(), 1 + 9);
        }

        pn_pso_shard_idx_reset();
        assert_eq!(pn_pso_shard_idx_count(), 0);
        // SAFETY: valid NUL-terminated C string.
        assert!(unsafe { pn_pso_shard_idx_load(cpath.as_ptr()) });
        assert_eq!(pn_pso_shard_idx_count(), 2);
        assert_eq!(pn_pso_shard_idx_lookup(1, 0xabc), 4);
        assert_eq!(pn_pso_shard_idx_lookup(2, 0xdef), 9);

        // Direct save writes committed entries outside the lock.
        pn_pso_shard_idx_record(1, 0xfff, 10);
        // SAFETY: valid NUL-terminated C string.
        assert!(unsafe { pn_pso_shard_idx_save(cpath.as_ptr()) });
        let saved = load_from_path(&path).expect("direct save excludes pending");
        assert_eq!(saved.len(), 2);
        assert_eq!(saved.get(&(1, 0xfff)), None);

        let lu = [50u64, 10, 30];
        let op = [1u8, 1, 1];
        // SAFETY: slices have length 3 matching `n = 3`.
        assert_eq!(
            unsafe { pn_pso_shard_pick_victim(lu.as_ptr(), op.as_ptr(), 3, 2) },
            1
        );

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn shard_lru_cap_scales_by_ram_and_pins_panvk() {
        // PanVK stays strictly capped at 2 regardless of device RAM.
        assert_eq!(shard_lru_cap(0, true), 2);
        assert_eq!(shard_lru_cap(8_192, true), 2);
        assert_eq!(shard_lru_cap(12_288, true), 2);
        assert_eq!(shard_lru_cap(16_384, true), 2);
        assert_eq!(shard_lru_cap(24_576, true), 2);
        assert_eq!(pn_pso_shard_lru_cap(16_384, 1), 2);

        // Non-PanVK tiers and exact boundaries.
        assert_eq!(shard_lru_cap(0, false), 2);
        assert_eq!(shard_lru_cap(8_191, false), 2);
        assert_eq!(shard_lru_cap(8_192, false), 4);
        assert_eq!(shard_lru_cap(12_287, false), 4);
        assert_eq!(shard_lru_cap(12_288, false), 6);
        assert_eq!(shard_lru_cap(16_383, false), 6);
        assert_eq!(shard_lru_cap(16_384, false), 8);
        assert_eq!(shard_lru_cap(32_768, false), 8);
        assert_eq!(pn_pso_shard_lru_cap(12_288, 0), 6);
        assert_eq!(pn_pso_shard_lru_cap(16_384, 0), 8);
    }

    #[test]
    fn shard_can_merge_enforces_ram_panvk_cap_and_overflow_safety() {
        let mib = 1u64 << 20;
        // Disabled on PanVK and below 12288 MiB RAM.
        assert!(!shard_can_merge(16_384, true, 0, 10 * mib));
        assert!(!shard_can_merge(12_287, false, 0, 10 * mib));
        assert_eq!(pn_pso_shard_can_merge(16_384, 1, 0, mib), 0);
        assert_eq!(pn_pso_shard_can_merge(8_192, 0, 0, mib), 0);

        // Exact 256 MiB boundary allowed (including > 192 MiB medium shards).
        assert!(shard_can_merge(12_288, false, 100 * mib, 156 * mib));
        assert!(shard_can_merge(12_288, false, 200 * mib, 16 * mib));
        assert_eq!(pn_pso_shard_can_merge(12_288, 0, 128 * mib, 128 * mib), 1);

        // Above 256 MiB refused.
        assert!(!shard_can_merge(12_288, false, 256 * mib, 1));
        assert_eq!(pn_pso_shard_can_merge(16_384, 0, 200 * mib, 60 * mib), 0);

        // Checked-add overflow refused cleanly.
        assert!(!shard_can_merge(16_384, false, u64::MAX, 1));
        assert!(!shard_can_merge(16_384, false, u64::MAX - 10, 20));
        assert_eq!(pn_pso_shard_can_merge(16_384, 0, u64::MAX, u64::MAX), 0);
    }

    #[test]
    fn lazy_hits_stay_non_authoritative_and_survive_eviction() {
        let _guard = ffi_test_lock();
        pn_pso_shard_idx_reset();
        pn_pso_shard_idx_record_hit(1, 0x111, 5);
        assert_eq!(pn_pso_shard_idx_count(), 1);
        assert_eq!(pn_pso_shard_idx_lookup(1, 0x111), 5);

        let (mut lo, mut hi) = (-1i32, -1i32);
        // Hit key resolves directly to shard 5 even on a sync frame.
        // SAFETY: valid writable pointers.
        let b_hit = unsafe { pn_pso_shard_idx_plan(8, 2, true, 1, 0x111, &mut lo, &mut hi) };
        assert_eq!((b_hit, lo, hi), (1, 5, 5));

        // Unseen key still falls back to cold scan (async gets 2, sync skips).
        // SAFETY: valid writable pointers.
        let b_async = unsafe { pn_pso_shard_idx_plan(8, 2, false, 1, 0x222, &mut lo, &mut hi) };
        assert_eq!((b_async, lo, hi), (2, 0, 7));
        // SAFETY: valid writable pointers.
        let b_sync = unsafe { pn_pso_shard_idx_plan(8, 2, true, 1, 0x222, &mut lo, &mut hi) };
        assert_eq!(b_sync, 0);

        // Direct save must NOT persist lazy hits as an authoritative complete index.
        let path = unique_temp_path("lazy_hits");
        let cpath = CString::new(path.to_str().unwrap()).unwrap();
        // SAFETY: valid NUL-terminated C string.
        assert!(unsafe { pn_pso_shard_idx_save(cpath.as_ptr()) });
        let saved = load_from_path(&path).expect("empty authoritative sidecar");
        assert!(saved.is_empty());
        let _ = fs::remove_file(&path);
        pn_pso_shard_idx_reset();
    }

    #[test]
    fn remap_drops_merged_shards_and_preserves_unmerged() {
        let mut st = ShardIdxState::default();
        record_in(&mut st.committed, 1, 10, 0); // merged -> drop
        record_in(&mut st.committed, 1, 20, 1); // unmerged -> 0
        record_in(&mut st.committed, 1, 30, 2); // merged -> drop
        record_in(&mut st.committed, 1, 40, 3); // unmerged -> 1
        record_pending(&mut st, 2, 50, 0); // drop
        record_pending(&mut st, 2, 60, 3); // -> 1
        record_hit_in(&mut st, 3, 70, 1); // -> 0
        record_hit_in(&mut st, 3, 80, 2); // drop

        remap_state(&mut st, &[-1, 0, -1, 1]);
        assert_eq!(st.committed.get(&(1, 10)), None);
        assert_eq!(st.committed.get(&(1, 20)), Some(&0));
        assert_eq!(st.committed.get(&(1, 30)), None);
        assert_eq!(st.committed.get(&(1, 40)), Some(&1));
        assert_eq!(lookup_in(&st, 2, 50), None);
        assert_eq!(lookup_in(&st, 2, 60), Some(1));
        assert_eq!(lookup_in(&st, 3, 70), Some(0));
        assert_eq!(lookup_in(&st, 3, 80), None);

        // FFI roundtrip writes compacted sidecar and removes file when all shards dropped.
        let _guard = ffi_test_lock();
        pn_pso_shard_idx_reset();
        pn_pso_shard_idx_record(1, 0xa, 0);
        pn_pso_shard_idx_record(1, 0xb, 1);
        pn_pso_shard_idx_record(1, 0xc, 2);
        let base = std::env::temp_dir().join(format!("rt_pso_shard_idx_remap_{}", std::process::id()));
        let path = PathBuf::from(format!("{}.sidx", base.to_str().unwrap()));
        let cbase = CString::new(base.to_str().unwrap()).unwrap();
        // SAFETY: valid NUL-terminated C string.
        unsafe { pn_pso_shard_idx_op(cbase.as_ptr(), 1 + 2) };
        let remap = [-1i32, 0, -1];
        // SAFETY: valid C string and slice length matching `len`.
        unsafe { pn_pso_shard_idx_remap(cbase.as_ptr(), remap.as_ptr(), 3) };
        let loaded = load_from_path(&path).expect("compacted sidecar should exist");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded.get(&(1, 0xb)), Some(&0));
        assert_eq!(pn_pso_shard_idx_lookup(1, 0xa), -1);
        assert_eq!(pn_pso_shard_idx_lookup(1, 0xb), 0);
        assert_eq!(pn_pso_shard_idx_lookup(1, 0xc), -1);

        // Dropping the last shard deletes the sidecar and resets memory.
        let drop_all = [-1i32];
        // SAFETY: valid C string and slice length matching `len`.
        unsafe { pn_pso_shard_idx_remap(cbase.as_ptr(), drop_all.as_ptr(), 1) };
        assert!(!path.exists());
        assert_eq!(pn_pso_shard_idx_count(), 0);
    }
}

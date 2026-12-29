// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Bounded O(1) shader-key-to-shard index with binary sidecar persistence (`<parts>.sidx`)
//! and a shard LRU victim selector.

use crate::fast_hash::{FastMap as HashMap, FastSet as HashSet};
use std::collections::{BTreeMap, BTreeSet};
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

/// In the file: the entry says that this shard was looked through, not what is in it.
const LOOKED: u8 = u8::MAX;
/// No shard: they are being looked through.
const BEGUN: u16 = u16::MAX;

#[derive(Default)]
struct ShardIdxState {
    committed: HashMap<(u8, u64), u16>,
    /// The shards whose parts are all in `committed`, those today's lists want; [`BEGUN`] with them.
    looked: BTreeSet<u16>,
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
    let looked = std::mem::take(&mut state.looked).into_iter();
    state.looked = looked
        .filter_map(|i| if i == BEGUN { Some(i) } else { map_shard(remap, i) })
        .collect();
    if remap.is_empty() {
        state.committed.clear();
        state.pending.clear();
        state.hits.clear();
        return;
    }
    let mut next_committed = HashMap::with_capacity_and_hasher(state.committed.len(), Default::default());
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

    let mut next_hits = HashMap::with_capacity_and_hasher(state.hits.len(), Default::default());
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
    let mut map = HashMap::with_capacity_and_hasher(count, Default::default());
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

impl ShardIdxState {
    fn is_empty(&self) -> bool {
        self.committed.is_empty() && self.looked.is_empty()
    }

    /// The file, None: too much for one.
    fn encoded(&self) -> Option<Vec<u8>> {
        let looked = self.looked.iter().map(|&i| ((LOOKED, u64::from(i)), i));
        encode_index(&self.committed.iter().map(|(k, i)| (*k, *i)).chain(looked).collect())
    }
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

/// Runs `f` on the index; nothing after a panic in another thread.
fn with(f: impl FnOnce(&mut ShardIdxState)) {
    if let Ok(mut all) = global_idx().write() {
        f(&mut all);
    }
}

fn sidecar(parts: &str) -> PathBuf {
    PathBuf::from(format!("{parts}.sidx"))
}

/// Records `(kind, key) -> shard_idx` as pending for an active in-flight shard (bounded to
/// [`PN_PSO_SHARD_IDX_MAX_ENTRIES`]). Pending entries are not persisted until their shard is [`commit`]ted.
pub fn record(kind: u8, key: u64, shard_idx: u16) {
    with(|all| record_pending(all, kind, key, shard_idx));
}

/// Records an in-memory lazy cold-probe hit `(kind, key) -> shard_idx` without marking the index
/// authoritative, so other unindexed keys in pre-index caches continue cold scanning.
pub fn hit(kind: u8, key: u64, shard_idx: u16) {
    with(|all| record_hit_in(all, kind, key, shard_idx));
}

/// Drops pending entries for an empty shard `dropped_idx` and shifts higher pending shard indices
/// down by 1 so they match the list of shards after skipping the empty flush.
pub fn shift(dropped_idx: u16) {
    with(|all| shift_pending(all, dropped_idx));
}

/// Which closed shards to look in for a part, the first and the last, and how many of them at most ([`plan_cold_scan`]).
pub fn plan(
    n_shards: i32,
    cap: i32,
    is_sync_frame: bool,
    kind: u8,
    key: u64,
) -> Option<(i32, i32, i32)> {
    let all = global_idx().read().ok()?;
    if n_shards <= 0 {
        return None;
    }
    if let Some(idx) = lookup_in(&all, kind, key) {
        let i = i32::from(idx);
        return (i < n_shards).then_some((i, i, 1));
    }
    if !all.committed.is_empty() || !all.pending.is_empty() {
        return None;
    }
    plan_cold_scan(n_shards, cap, is_sync_frame, kind, key, &all.committed)
}

/// Empties the index of the parts' cache `parts` and removes its file.
pub fn clear(parts: &str) {
    if parts.is_empty() {
        return;
    }
    let _ = fs::remove_file(sidecar(parts));
    with(|all| *all = ShardIdxState::default());
}

/// Reads the index's file for `n` shards. A missing or damaged one changes nothing, and one that names others is not of
/// these: a shard that is gone moves those after it.
pub fn load(parts: &str, n: usize) {
    if parts.is_empty() {
        return;
    }
    let of_these = |i: &u16| *i == BEGUN || usize::from(*i) < n;
    if let Some(mut committed) = load_from_path(&sidecar(parts)).filter(|c| c.values().all(of_these)) {
        let mut looked = BTreeSet::new();
        committed.retain(|(kind, _), i| *kind != LOOKED || !looked.insert(*i));
        with(|all| {
            *all = ShardIdxState {
                committed,
                looked,
                ..Default::default()
            }
        });
    }
}

/// The first of `n` shards that were not looked through, None: all were. Those of core-0.1.6, which wrote no index, were not.
pub fn first_unknown(n: usize) -> Option<usize> {
    let mut first = None;
    with(|all| first = (0..n).find(|i| !all.looked.contains(&(*i as u16))));
    first
}

/// The shards are looked through from the first on, or were and that did not come to its end.
pub fn begin() {
    with(|all| all.looked = BTreeSet::from([BEGUN]));
}

/// The shards are not looked through one by one in this run, so nothing is known of those that were not yet.
pub fn forget() {
    with(|all| all.looked.clear());
}

pub fn begun() -> bool {
    global_idx()
        .read()
        .is_ok_and(|all| all.looked.contains(&BEGUN))
}

/// The part is in shard `shard_idx`, which was written before.
pub fn found(kind: u8, key: u64, shard_idx: u16) {
    with(|all| record_in(&mut all.committed, kind, key, shard_idx));
}

/// What these shards hold is in the index.
pub fn looked_through(shards: std::ops::Range<usize>) {
    with(|all| all.looked.extend(shards.map(|i| i as u16)));
}

/// The shards up to `flushed_idx` are written: what they hold is in the index and its file now, false: not in the file.
pub fn commit(parts: &str, flushed_idx: u16) -> bool {
    if parts.is_empty() {
        return true;
    }
    let mut bytes = Some(Vec::new());
    with(|all| {
        commit_up_to(all, flushed_idx);
        if !all.is_empty() {
            bytes = all.encoded();
        }
    });
    bytes.is_some_and(|b| b.is_empty() || write_bytes_atomic(&sidecar(parts), &b))
}

/// Remaps shard indices in memory after merged or empty shards are removed and updates the file.
///
/// Entries whose old shard maps to `< 0` (or is past `to`) are dropped. If none remain, the file is removed.
pub fn remap(parts: &str, to: &[i32]) {
    if parts.is_empty() {
        return;
    }
    let mut bytes = None;
    with(|all| {
        remap_state(all, to);
        if !all.is_empty() {
            bytes = all.encoded();
        }
    });
    let path = sidecar(parts);
    if let Some(bytes) = bytes {
        let _ = write_bytes_atomic(&path, &bytes);
    } else {
        let _ = fs::remove_file(&path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let mut map = HashMap::default();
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
        let mut map = HashMap::with_capacity_and_hasher(PN_PSO_SHARD_IDX_MAX_ENTRIES, Default::default());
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
        let mut map = HashMap::default();
        record_in(&mut map, 1, 0x1111_2222_3333_4444, 0);
        record_in(&mut map, 2, 0xdead_beef_cafe_babe, 5);
        record_in(&mut map, 4, 0xffff_ffff_ffff_ffff, 255);

        assert!(write_bytes_atomic(&path, &encode_index(&map).unwrap()));
        assert!(!tmp.exists(), "temporary file should be renamed away");
        let loaded = load_from_path(&path).expect("valid sidecar should load");
        assert_eq!(loaded, map);

        // Overwrite existing file atomically with a new map.
        let mut map2 = HashMap::default();
        record_in(&mut map2, 1, 99, 2);
        assert!(write_bytes_atomic(&path, &encode_index(&map2).unwrap()));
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
        let empty = HashMap::default();
        assert_eq!(plan_cold_scan(0, 2, false, 1, 10, &empty), None);
        assert_eq!(plan_cold_scan(2, 2, true, 1, 10, &empty), Some((0, 1, 2)));
        // Unindexed with n_shards > cap: skip sync frame, cap async to 2 newest.
        assert_eq!(plan_cold_scan(8, 2, true, 1, 10, &empty), None);
        assert_eq!(plan_cold_scan(8, 2, false, 1, 10, &empty), Some((0, 7, 2)));

        let mut indexed = HashMap::default();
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

    fn reset() {
        *global_idx().write().unwrap() = ShardIdxState::default();
    }

    fn lookup(kind: u8, key: u64) -> Option<u16> {
        lookup_in(&global_idx().read().unwrap(), kind, key)
    }

    fn index_lock() -> std::sync::MutexGuard<'static, ()> {
        static MU: OnceLock<std::sync::Mutex<()>> = OnceLock::new();
        MU.get_or_init(|| std::sync::Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn shards_are_looked_through_once_and_the_file_knows_how_far() {
        let _guard = index_lock();
        reset();
        let base = std::env::temp_dir().join(format!("rt_pso_shard_idx_walk_{}", std::process::id()));
        let base = base.to_str().unwrap();
        load(base, 3);
        assert_eq!((first_unknown(3), begun()), (Some(0), false), "no index");
        begin();
        found(1, 0xdef, 1);
        looked_through(0..1);
        assert!(commit(base, 0));
        reset();
        load(base, 3);
        assert_eq!((first_unknown(3), begun()), (Some(1), true));
        assert_eq!(plan(3, 2, false, 1, 0xdef), Some((1, 1, 1)));
        looked_through(1..3);
        assert_eq!(plan(3, 2, false, 1, 0xabc), None);
        assert!(commit(base, 0));
        reset();
        load(base, 3);
        assert_eq!((first_unknown(3), lookup(1, 0xdef)), (None, Some(1)));
        remap(base, &[-1, 0, 1]);
        reset();
        load(base, 2);
        assert_eq!((first_unknown(2), lookup(1, 0xdef)), (None, Some(0)));
        reset();
        load(base, 1);
        assert_eq!((first_unknown(1), lookup(1, 0xdef)), (Some(0), None), "of other shards");
        found(1, 0xdef, 0);
        assert!(!commit("/nowhere/to/be/found/parts", 9), "the file cannot be written");
        clear(base);
    }

    #[test]
    fn a_shard_is_in_the_file_once_it_is_committed() {
        let _guard = index_lock();
        reset();
        assert_eq!(lookup(1, 100), None);

        record(1, 0xabc, 4);
        record(2, 0xdef, 9);
        assert_eq!(lookup(1, 0xabc), Some(4));
        assert_eq!(lookup(2, 0xdef), Some(9));

        let base = std::env::temp_dir().join(format!("rt_pso_shard_idx_ffi_{}", std::process::id()));
        let path = sidecar(base.to_str().unwrap());
        let base = base.to_str().unwrap();
        // Committing up to shard 4 saves only shard 4 and excludes unflushed shard 9.
        commit(base, 4);
        let only_s4 = load_from_path(&path).expect("saved shard 4 sidecar");
        assert_eq!(only_s4.len(), 1);
        assert_eq!(only_s4.get(&(1, 0xabc)), Some(&4));
        assert_eq!(only_s4.get(&(2, 0xdef)), None);

        // Committing up to shard 9 persists both entries.
        commit(base, 9);

        reset();
        load(base, 10);
        assert_eq!(lookup(1, 0xabc), Some(4));
        assert_eq!(lookup(2, 0xdef), Some(9));

        assert_eq!(pick_victim(&[50, 10, 30], &[1, 1, 1], 2), 1);

        clear(base);
        assert!(!path.exists() && lookup(1, 0xabc).is_none());
    }

    #[test]
    fn shard_lru_cap_scales_by_ram_and_pins_panvk() {
        // PanVK stays strictly capped at 2 regardless of device RAM.
        assert_eq!(shard_lru_cap(0, true), 2);
        assert_eq!(shard_lru_cap(8_192, true), 2);
        assert_eq!(shard_lru_cap(12_288, true), 2);
        assert_eq!(shard_lru_cap(16_384, true), 2);
        assert_eq!(shard_lru_cap(24_576, true), 2);

        // Non-PanVK tiers and exact boundaries.
        assert_eq!(shard_lru_cap(0, false), 2);
        assert_eq!(shard_lru_cap(8_191, false), 2);
        assert_eq!(shard_lru_cap(8_192, false), 4);
        assert_eq!(shard_lru_cap(12_287, false), 4);
        assert_eq!(shard_lru_cap(12_288, false), 6);
        assert_eq!(shard_lru_cap(16_383, false), 6);
        assert_eq!(shard_lru_cap(16_384, false), 8);
        assert_eq!(shard_lru_cap(32_768, false), 8);
    }

    #[test]
    fn shard_can_merge_enforces_ram_panvk_cap_and_overflow_safety() {
        let mib = 1u64 << 20;
        // Disabled on PanVK and below 12288 MiB RAM.
        assert!(!shard_can_merge(16_384, true, 0, 10 * mib));
        assert!(!shard_can_merge(12_287, false, 0, 10 * mib));

        // Exact 256 MiB boundary allowed (including > 192 MiB medium shards).
        assert!(shard_can_merge(12_288, false, 100 * mib, 156 * mib));
        assert!(shard_can_merge(12_288, false, 200 * mib, 16 * mib));

        // Above 256 MiB refused.
        assert!(!shard_can_merge(12_288, false, 256 * mib, 1));

        // Checked-add overflow refused cleanly.
        assert!(!shard_can_merge(16_384, false, u64::MAX, 1));
        assert!(!shard_can_merge(16_384, false, u64::MAX - 10, 20));
    }

    #[test]
    fn lazy_hits_stay_non_authoritative_and_survive_eviction() {
        let _guard = index_lock();
        reset();
        hit(1, 0x111, 5);
        assert_eq!(lookup(1, 0x111), Some(5));

        // Hit key resolves directly to shard 5 even on a sync frame.
        assert_eq!(plan(8, 2, true, 1, 0x111), Some((5, 5, 1)));

        // Unseen key still falls back to cold scan (async gets 2, sync skips).
        assert_eq!(plan(8, 2, false, 1, 0x222), Some((0, 7, 2)));
        assert_eq!(plan(8, 2, true, 1, 0x222), None);
        reset();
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

        // Writes compacted sidecar and removes file when all shards dropped.
        let _guard = index_lock();
        reset();
        record(1, 0xa, 0);
        record(1, 0xb, 1);
        record(1, 0xc, 2);
        let base = std::env::temp_dir().join(format!("rt_pso_shard_idx_remap_{}", std::process::id()));
        let path = sidecar(base.to_str().unwrap());
        let base = base.to_str().unwrap();
        commit(base, 2);
        remap(base, &[-1, 0, -1]);
        let loaded = load_from_path(&path).expect("compacted sidecar should exist");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded.get(&(1, 0xb)), Some(&0));
        assert_eq!(lookup(1, 0xa), None);
        assert_eq!(lookup(1, 0xb), Some(0));
        assert_eq!(lookup(1, 0xc), None);

        // Dropping the last shard deletes the sidecar and resets memory.
        remap(base, &[-1]);
        assert!(!path.exists());
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Host chunks for command memory grants from an empty pool (`engine/gfx/nvn/nvn_cmdmem.c` `cmdarena_grant`, issue #807).
//!
//! A game whose own allocator for command memory comes back empty grants a null pool before it records. Such a recording has
//! no guest bytes the game could give out again, so the host never reclaims it. Each grant gets a room of its own, carved
//! from a shared chunk at the free start, which moves past the whole room at the grant: nothing else is handed those bytes,
//! whoever writes in them. When a recording ends inside the room handed out last in its lane, the room's unused tail goes
//! back: the free start moves back to the recording's end, and the caller cuts the command buffer's segment there. A list
//! then takes its own bytes (Super Mario Odyssey's display lists: about 400 on average) instead of a 4 KB segment each. A
//! recording that outgrows its room JUMPs into a host segment and keeps the whole room (its JUMP is in it).
//!
//! Assumption: only the command buffer object that asked for a room writes in it; a copy of that object that wrote past the
//! END of a room given back would overwrite the next room (on hardware it would be writing into memory the game no longer
//! owns). Odyssey initializes the object again before every grant, which is safe.
//!
//! Only addresses are kept here, no byte of a chunk is read or written.

use std::ptr;

/// A grant made while another room is still open takes its room in another lane, so both can give their tails back (Odyssey
/// grants for a second display list before the first one ends, on the same thread, for about a third of its lists). With
/// every lane's room open, the lane granted longest ago is used again: its open room is kept whole.
pub const PN_NVN_CMD_LANES: usize = 4;

/// One lane's chunk.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnNvnCmdLane {
    /// `cur..end`: the chunk's free bytes. Null: no chunk yet.
    pub cur: *mut u8,
    pub end: *mut u8,
    /// The open room's start. Null: none.
    pub room: *mut u8,
    /// The arena's `seq` at the lane's last grant.
    pub seq: u64,
}

/// One thread's lanes. All zero is the empty arena.
#[repr(C)]
pub struct PnNvnCmdRooms {
    pub lanes: [PnNvnCmdLane; PN_NVN_CMD_LANES],
    pub seq: u64,
}

impl PnNvnCmdRooms {
    /// The lane for the next grant: the first with no open room, else the one granted longest ago.
    fn next_lane(&self) -> usize {
        let free = self.lanes.iter().position(|l| l.room.is_null());
        free.unwrap_or_else(|| {
            let lanes = 0..PN_NVN_CMD_LANES;
            lanes.min_by_key(|&i| self.lanes[i].seq).unwrap_or(0)
        })
    }

    /// A room of `size` bytes at the lane's free start, 8-byte aligned; null when its chunk has too little left.
    fn take(&mut self, lane: usize, size: usize) -> *mut u8 {
        let l = &mut self.lanes[lane];
        let start = l.cur.wrapping_add(l.cur.align_offset(8));
        let left = (l.end as usize).checked_sub(start as usize);
        if l.cur.is_null() || left.is_none_or(|left| left < size) {
            return ptr::null_mut();
        }
        self.seq += 1;
        l.cur = start.wrapping_add(size);
        l.room = start;
        l.seq = self.seq;
        start
    }

    fn end(&mut self, wp: *mut u8, seg_end: *const u8) -> bool {
        let open = self
            .lanes
            .iter_mut()
            .find(|l| !l.room.is_null() && ptr::eq(l.cur, seg_end) && wp >= l.room && wp <= l.cur);
        let Some(lane) = open else {
            return false;
        };
        lane.cur = wp;
        lane.room = ptr::null_mut();
        true
    }

    fn reopen(&mut self, at: *const u8, size: usize) -> *mut u8 {
        let lane = self
            .lanes
            .iter()
            .position(|l| l.room.is_null() && !l.cur.is_null() && ptr::eq(l.cur, at));
        lane.map_or(ptr::null_mut(), |lane| self.take(lane, size))
    }
}

/// A room of `size` bytes for a grant, or null when the chunk of the lane it falls to has too little left: the caller adds
/// one with [`pn_nvn_cmd_room_in`].
///
/// # Safety
/// `rooms` must point to a zeroed or used [`PnNvnCmdRooms`] no other thread uses meanwhile.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_cmd_room(rooms: *mut PnNvnCmdRooms, size: usize) -> *mut u8 {
    // SAFETY: the caller's contract.
    let rooms = unsafe { &mut *rooms };
    rooms.take(rooms.next_lane(), size)
}

/// The same from a new chunk `chunk..chunk + len`. What was left of the lane's old chunk is dropped.
///
/// # Safety
/// `rooms` as for [`pn_nvn_cmd_room`]; `chunk` must be the start of `len` bytes that stay the arena's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_cmd_room_in(
    rooms: *mut PnNvnCmdRooms,
    chunk: *mut u8,
    len: usize,
    size: usize,
) -> *mut u8 {
    // SAFETY: the caller's contract.
    let rooms = unsafe { &mut *rooms };
    let lane = rooms.next_lane();
    rooms.lanes[lane] = PnNvnCmdLane {
        cur: chunk,
        end: chunk.wrapping_add(len),
        room: ptr::null_mut(),
        seq: rooms.lanes[lane].seq,
    };
    rooms.take(lane, size)
}

/// A recording ended at the write pointer `wp`, in the segment that ends at `seg_end`. True: that segment is a lane's open
/// room and its tail after `wp` went back, so the caller ends the command buffer's segment at `wp`.
///
/// # Safety
/// `rooms` as for [`pn_nvn_cmd_room`]. The other pointers are only compared.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_cmd_room_end(
    rooms: *mut PnNvnCmdRooms,
    wp: *mut u8,
    seg_end: *const u8,
) -> bool {
    // SAFETY: the caller's contract.
    unsafe { &mut *rooms }.end(wp, seg_end)
}

/// A new room right at `at`, for a command buffer whose room went back there and that records again without a grant. Null
/// when something took the place meanwhile, or the chunk has too little left.
///
/// # Safety
/// `rooms` as for [`pn_nvn_cmd_room`]. `at` is only compared.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_nvn_cmd_room_reopen(
    rooms: *mut PnNvnCmdRooms,
    at: *const u8,
    size: usize,
) -> *mut u8 {
    // SAFETY: the caller's contract.
    unsafe { &mut *rooms }.reopen(at, size)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHUNK: usize = 256 << 10;
    const ROOM: usize = 4 << 10;
    const JUMP: usize = 16;

    /// A command buffer as `cmd_t` holds it; null pointers after an Initialize.
    #[derive(Clone, Copy)]
    struct Cmd {
        cur: *mut u8,
        end: *mut u8,
    }

    const FRESH: Cmd = Cmd {
        cur: ptr::null_mut(),
        end: ptr::null_mut(),
    };

    /// The arena driven the way `nvn_cmdmem.c` drives it.
    struct Host {
        rooms: PnNvnCmdRooms,
        chunks: Vec<Vec<u64>>,
        back: usize,
    }

    impl Host {
        fn new() -> Self {
            Self {
                // SAFETY: null pointers and zeros, as the C side's thread-local starts.
                rooms: unsafe { std::mem::zeroed() },
                chunks: Vec::new(),
                back: 0,
            }
        }

        fn grant(&mut self, cmd: &mut Cmd) {
            // SAFETY: the arena is this test's own.
            let mut room = unsafe { pn_nvn_cmd_room(&mut self.rooms, ROOM) };
            if room.is_null() {
                self.chunks.push(vec![0; CHUNK / 8]);
                let chunk = self.chunks.last_mut().unwrap().as_mut_ptr().cast();
                // SAFETY: as above; the chunk lives as long as the host.
                room = unsafe { pn_nvn_cmd_room_in(&mut self.rooms, chunk, CHUNK, ROOM) };
            }
            assert!(!room.is_null());
            *cmd = Cmd {
                cur: room,
                end: room.wrapping_add(ROOM),
            };
        }

        /// A record of `n` bytes of `tag`; `JUMP` bytes stay free after it.
        fn record(&mut self, cmd: &mut Cmd, n: usize, tag: u8) -> *mut u8 {
            if cmd.cur == cmd.end {
                // SAFETY: the arena is this test's own.
                let room = unsafe { pn_nvn_cmd_room_reopen(&mut self.rooms, cmd.end, ROOM) };
                assert!(!room.is_null());
                *cmd = Cmd {
                    cur: room,
                    end: room.wrapping_add(ROOM),
                };
            }
            assert!(cmd.cur as usize + n + JUMP <= cmd.end as usize);
            let at = cmd.cur;
            // SAFETY: inside the command buffer's room, which is inside a chunk.
            unsafe { at.write_bytes(tag, n) };
            cmd.cur = at.wrapping_add(n);
            at
        }

        fn end(&mut self, cmd: &mut Cmd) {
            // SAFETY: the arena is this test's own.
            if unsafe { pn_nvn_cmd_room_end(&mut self.rooms, cmd.cur, cmd.end) } {
                cmd.end = cmd.cur;
                self.back += 1;
            }
        }

        fn list(&mut self, cmd: &mut Cmd, n: usize, tag: u8) -> (*mut u8, usize, u8) {
            let at = self.record(cmd, n, tag);
            self.end(cmd);
            (at, n, tag)
        }
    }

    fn intact((at, n, tag): (*mut u8, usize, u8)) -> bool {
        // SAFETY: a list the host above recorded into a live chunk.
        unsafe { std::slice::from_raw_parts(at, n) }
            .iter()
            .all(|&b| b == tag)
    }

    #[test]
    fn a_list_takes_about_its_own_bytes() {
        let (mut host, mut cmd) = (Host::new(), FRESH);
        let lists: Vec<_> = (0..2000)
            .map(|i| {
                host.grant(&mut cmd);
                host.list(&mut cmd, (200 + i * 37 % 400 + 7) & !7, (1 + i % 250) as u8)
            })
            .collect();
        assert!(lists.into_iter().all(intact));
        assert!(host.chunks.len() <= 4, "a room each would take 32");
    }

    #[test]
    fn a_room_a_list_outgrew_is_kept_whole() {
        let (mut host, mut cmd, mut next) = (Host::new(), FRESH, FRESH);
        host.grant(&mut cmd);
        let room = cmd.cur;
        host.record(&mut cmd, 64, 0x31);
        // The next record did not fit: a JUMP in the room, the rest in a host segment, and the END there.
        let mut segment = vec![0u8; 64 << 10];
        let end = segment.as_mut_ptr().wrapping_add(segment.len());
        cmd = Cmd {
            cur: segment.as_mut_ptr(),
            end,
        };
        host.end(&mut cmd);
        assert_eq!(host.back, 0);
        host.grant(&mut next);
        assert!(next.cur as usize >= room as usize + ROOM || next.end <= room);
    }

    #[test]
    fn interleaved_grants_get_rooms_of_their_own() {
        let mut host = Host::new();
        let mut cmds = [FRESH; 80];
        for _ in 0..20 {
            for cmd in &mut cmds {
                host.grant(cmd);
            }
            let lists: Vec<_> = (1..)
                .zip(&mut cmds)
                .map(|(tag, cmd)| host.list(cmd, 300, tag))
                .collect();
            assert!(lists.into_iter().all(intact));
        }
        assert!(host.chunks.len() <= 1600 * ROOM / CHUNK + PN_NVN_CMD_LANES);
    }

    #[test]
    fn a_grant_before_the_last_list_ends_leaves_both_tails_to_give_back() {
        let mut host = Host::new();
        let mut lists = Vec::new();
        for i in 0..2000 {
            let (mut a, mut b) = (FRESH, FRESH);
            host.grant(&mut a);
            host.grant(&mut b);
            lists.push(host.list(&mut a, 400, (1 + i % 125) as u8));
            lists.push(host.list(&mut b, 400, (126 + i % 125) as u8));
        }
        assert!(lists.into_iter().all(intact));
        assert_eq!(host.back, 4000);
        assert!(host.chunks.len() <= 4000 * 400 / CHUNK + 2 * PN_NVN_CMD_LANES);
    }

    #[test]
    fn a_list_without_a_grant_continues_only_where_nothing_else_is() {
        let (mut host, mut f, mut g) = (Host::new(), FRESH, FRESH);
        host.grant(&mut f);
        let first = host.list(&mut f, 400, 0x41);
        let second = host.list(&mut f, 400, 0x42);
        assert_eq!(second.0, first.0.wrapping_add(400));
        host.grant(&mut g);
        // SAFETY: the arena is this test's own.
        assert!(unsafe { pn_nvn_cmd_room_reopen(&mut host.rooms, f.end, ROOM) }.is_null());
        let other = host.list(&mut g, 200, 0x43);
        assert!([first, second, other].into_iter().all(intact));
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! NXVKPW lists use little-endian fields and 8-byte padded keys.
//! The host accepts a complete prefix, while offline tools report truncation.

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PnPwCursor {
    pub offset: usize,
    pub remaining: u32,
    pub key_size: u32,
}

fn word(d: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(d[at..at + 4].try_into().unwrap())
}

pub fn header(d: &[u8]) -> Result<(PnPwCursor, Option<u32>), &'static str> {
    let (offset, layout) = match d.get(..8) {
        Some(b"NXVKPW1\0") if d.len() >= 16 => (16, None),
        Some(b"NXVKPW2\0") if d.len() >= 24 => (24, Some(word(d, 16))),
        _ => return Err("not a prewarm list (NXVKPW1 / NXVKPW2)"),
    };
    Ok((
        PnPwCursor {
            offset,
            remaining: word(d, 12),
            key_size: word(d, 8),
        },
        layout,
    ))
}

impl PnPwCursor {
    pub fn next_record<'a>(&mut self, data: &'a [u8]) -> Result<Option<&'a [u8]>, &'static str> {
        if self.remaining == 0 {
            return Ok(None);
        }
        let tail = data
            .get(self.offset..)
            .filter(|s| s.len() >= 48)
            .ok_or("missing or incomplete header")?;
        let len = word(tail, 4);
        let size = usize::try_from(48 + u64::from(len).next_multiple_of(8)).ok();
        let record = size
            .filter(|_| len <= self.key_size)
            .and_then(|n| tail.get(..n))
            .ok_or("record runs past the file")?;
        self.offset += record.len();
        self.remaining -= 1;
        Ok(Some(record))
    }
}

/// Return VKA_PW_OK, SHORT, FORMAT or LAYOUT as defined in vka_pwlist.h.
/// # Safety
/// data must cover len readable bytes and out must be writable and disjoint.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pw_open(
    data: *const u8,
    len: usize,
    key_size: u32,
    layout: u32,
    out: *mut PnPwCursor,
) -> i32 {
    if data.is_null() || len < 16 {
        return 1;
    }
    // SAFETY: buffer extent is provided by the caller.
    let Ok((cursor, stamp)) = header(unsafe { std::slice::from_raw_parts(data, len) }) else {
        return 2;
    };
    if cursor.key_size != key_size || stamp.is_some_and(|s| s != layout) {
        return 3;
    }
    // SAFETY: out is an exclusive output slot.
    unsafe { out.write(cursor) };
    0
}

/// # Safety
/// Null inputs return null. Otherwise data must cover len readable bytes
/// and cursor must be an exclusive initialized cursor disjoint from data.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_pw_next(
    data: *const u8,
    len: usize,
    cursor: *mut PnPwCursor,
) -> *const u8 {
    if data.is_null() || cursor.is_null() {
        return std::ptr::null();
    }
    // SAFETY: both regions are provided by the caller and do not overlap.
    let (d, c) = unsafe { (std::slice::from_raw_parts(data, len), &mut *cursor) };
    match c.next_record(d) {
        Ok(Some(r)) => r.as_ptr(),
        _ => std::ptr::null(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_padded_records_stop_at_count() {
        let mut data = [0u8; 16 + 56 + 48];
        data[..8].copy_from_slice(b"NXVKPW1\0");
        data[8] = 8;
        data[12] = 1;
        data[20] = 3;
        let (mut c, layout) = header(&data).unwrap();
        assert_eq!(layout, None);
        assert_eq!(c.next_record(&data).unwrap(), Some(&data[16..72]));
        assert_eq!(c.next_record(&data).unwrap(), None);
    }

    #[test]
    fn null_inputs_do_not_advance_the_cursor() {
        let mut data = [0u8; 24 + 48];
        data[..8].copy_from_slice(b"NXVKPW2\0");
        data[12] = 1;
        let (mut cursor, _) = header(&data).unwrap();
        // SAFETY: null inputs are supported and the live objects are disjoint.
        unsafe {
            assert!(pn_pw_next(std::ptr::null(), data.len(), &mut cursor).is_null());
            assert!(pn_pw_next(data.as_ptr(), data.len(), std::ptr::null_mut()).is_null());
            assert_eq!(
                pn_pw_next(data.as_ptr(), data.len(), &mut cursor),
                data[24..].as_ptr()
            );
        }
    }

    #[test]
    fn host_ignores_trailing_v2_records() {
        let mut data = [0u8; 24 + 2 * 48];
        data[..8].copy_from_slice(b"NXVKPW2\0");
        data[12] = 1;
        let mut cursor = PnPwCursor {
            offset: 0,
            remaining: 0,
            key_size: 0,
        };
        // SAFETY: data and cursor are live, disjoint stack objects.
        unsafe {
            assert_eq!(pn_pw_open(data.as_ptr(), data.len(), 0, 0, &mut cursor), 0);
            assert_eq!(
                pn_pw_next(data.as_ptr(), data.len(), &mut cursor),
                data[24..].as_ptr()
            );
            assert!(pn_pw_next(data.as_ptr(), data.len(), &mut cursor).is_null());
        }
    }

    #[test]
    fn oversized_and_unpadded_keys_do_not_advance() {
        let mut data = [0u8; 24 + 48 + 7];
        data[..8].copy_from_slice(b"NXVKPW2\0");
        data[8] = 8;
        data[12] = 1;
        let (mut c, _) = header(&data).unwrap();
        for len in [u32::MAX, 9, 7] {
            data[28..32].copy_from_slice(&len.to_le_bytes());
            assert!(c.next_record(&data).is_err());
            assert_eq!((c.offset, c.remaining), (24, 1));
        }
    }
}

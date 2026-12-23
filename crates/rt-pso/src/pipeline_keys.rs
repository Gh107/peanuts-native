// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! NXVKPW lists use little-endian fields and 8-byte padded keys.
//! The host accepts a complete prefix, while offline tools report truncation.

/// cbindgen:ignore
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
    fn trailing_v2_records_are_ignored() {
        let mut data = [0u8; 24 + 2 * 48];
        data[..8].copy_from_slice(b"NXVKPW2\0");
        data[12] = 1;
        let (mut c, layout) = header(&data).unwrap();
        assert_eq!(layout, Some(0));
        assert_eq!(c.next_record(&data).unwrap(), Some(&data[24..72]));
        assert_eq!(c.next_record(&data).unwrap(), None);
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

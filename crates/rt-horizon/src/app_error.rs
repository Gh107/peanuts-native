// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! What a game's own error screen says (`host_os/offline.rs` ShowApplicationError), for the log: the host shows no applet, and a
//! game that closes after it left no reason behind.

use std::ffi::c_char;

/// The argument as the error applet takes it (libnx `ErrorApplicationArg`): a common header, the game's error number, a
/// language code, the text of the dialog and the one behind its "Details".
const NUMBER: usize = 0x8;
const DIALOG: usize = 0x14;
const DETAILS: usize = 0x814;
const TEXT: usize = 0x800;
/// The size of the whole argument.
const SIZE: usize = DETAILS + TEXT;

/// At most this much of a text goes into the log.
const SHOWN: usize = 400;

/// A text up to its 0 on one line, without control characters.
fn line(text: &[u8]) -> String {
    let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
    let words = String::from_utf8_lossy(&text[..end]);
    let mut out = String::new();
    for word in words.split(|c: char| c.is_whitespace() || c.is_control()) {
        if word.is_empty() {
            continue;
        }
        let room = SHOWN.saturating_sub(out.len());
        if word.len() > room {
            // a text without spaces (Japanese) is one word: as much of it as fits
            let fits = word.char_indices().map(|(at, _)| at);
            let cut = fits.take_while(|&at| at <= room).last().unwrap_or(0);
            if cut > 0 && !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&word[..cut]);
            out.push_str(" ...");
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

fn say(arg: &[u8; SIZE]) -> String {
    let number = u32::from_le_bytes([
        arg[NUMBER],
        arg[NUMBER + 1],
        arg[NUMBER + 2],
        arg[NUMBER + 3],
    ]);
    let (dialog, details) = (line(&arg[DIALOG..DETAILS]), line(&arg[DETAILS..]));
    let mut out = format!("number {number}: \"{dialog}\"");
    if !details.is_empty() {
        out += &format!(", details \"{details}\"");
    }
    out
}

/// The error number and texts of the ApplicationErrorArg at `arg` as one line in `out`, cut to `n` bytes with its 0.
///
/// # Safety
/// `arg` has 0x1014 readable bytes, `out` `n` writable ones.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_app_error_line(arg: *const u8, out: *mut c_char, n: usize) {
    // SAFETY: as the caller promises.
    let mut s = say(unsafe { &*arg.cast() });
    let Some(room) = n.checked_sub(1) else {
        return;
    };
    let mut end = s.len().min(room);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
    // SAFETY: as the caller promises; `end` is less than `n`.
    unsafe {
        out.cast::<u8>().copy_from_nonoverlapping(s.as_ptr(), end);
        *out.add(end) = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    fn shown(arg: &[u8; SIZE], n: usize) -> String {
        let mut out = vec![0x55u8; n];
        // SAFETY: the whole argument, and the buffer's own size.
        unsafe { pn_hz_app_error_line(arg.as_ptr(), out.as_mut_ptr().cast(), n) };
        let text = CStr::from_bytes_until_nul(&out).unwrap();
        text.to_str().unwrap().to_owned()
    }

    #[test]
    fn the_games_words_on_one_line() {
        let mut arg = [0u8; SIZE];
        arg[NUMBER] = 5;
        arg[DIALOG..DIALOG + 24].copy_from_slice(b"Cannot  listen\n\x07on 6969.");
        assert_eq!(shown(&arg, 200), "number 5: \"Cannot listen on 6969.\"");
        arg[DETAILS..DETAILS + 7].copy_from_slice("caf\u{e9} \u{1}".as_bytes());
        let all = "number 5: \"Cannot listen on 6969.\", details \"caf\u{e9}\"";
        assert_eq!(shown(&arg, 200), all);
        assert_eq!(
            shown(&arg, all.len() - 1),
            &all[..all.len() - 3],
            "no half letter"
        );
        assert_eq!(shown(&arg, 1), "");
    }

    #[test]
    fn a_text_without_an_end_or_a_letter_stays_a_short_line() {
        let long = shown(&[b'x'; SIZE], 4000);
        assert!(long.contains("xxx ...") && long.len() < 2 * SHOWN + 100);
        let mut kana = [0u8; SIZE];
        for c in kana[DIALOG..DIALOG + 900].chunks_exact_mut(3) {
            c.copy_from_slice("\u{3042}".as_bytes());
        }
        let long = shown(&kana, 4000);
        assert_eq!(long.matches('\u{3042}').count(), SHOWN / 3, "{long}");
        let mut words = [b'x'; SIZE];
        words.iter_mut().step_by(5).for_each(|c| *c = b' ');
        let long = shown(&words, 4000);
        assert!(
            long.len() < 2 * SHOWN + 100 && long.contains("..."),
            "{long}"
        );
        assert!(shown(&[0xff; SIZE], 4000).len() < 2 * SHOWN + 100);
    }
}

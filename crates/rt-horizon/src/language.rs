// SPDX-License-Identifier: GPL-3.0-only
// The rules are based on igawa6's C implementation in engine/host/hle_oe.c and hle_sdk16.c.
//! The console's languages (`host_os/oe.rs`, `host_os/system.rs`): the list of `nn::settings::Language` with its codes, which of them a
//! language tag in `DM_LANG` asks for, the region that goes with one, and how the SDK compares a language with a code.
//!
//! "A language tag such as fr-FR in DM_LANG gives the game's first language" and "Chinese language aliases in settings
//! comparisons" in `peanuts-docs/reference/services.md` have the story.

use std::ffi::{CStr, c_char};

/// How many languages the console has.
pub const PN_LANGUAGES: usize = 20;

/// American English, which a game gets when `DM_LANG` asks for nothing the console has.
pub const PN_LANGUAGE_DEFAULT: i32 = 1;

/// `nn::settings::Language`'s order, then Polish and Thai: the list SDK 21 holds itself has 18 codes and ends pt-BR, pl, th (at
/// sdk+0xc62b5c in Ocarina of Time). Games use the places as numbers, so both spellings of each Chinese stay.
static CODES: [&CStr; PN_LANGUAGES] = [
    c"ja", c"en-US", c"fr", c"de", c"it", c"es", c"zh-CN", c"ko", c"nl", c"pt", c"ru", c"zh-TW",
    c"en-GB", c"fr-CA", c"es-419", c"zh-Hans", c"zh-Hant", c"pt-BR", c"pl", c"th",
];

fn code(language: i32) -> Option<&'static CStr> {
    CODES.get(usize::try_from(language).ok()?).copied()
}

fn place(code: &CStr) -> i32 {
    CODES
        .iter()
        .position(|&c| c == code)
        .map_or(-1, |i| i as i32)
}

/// The console's code for a tag: one of its codes in any letter case, or a tag as a phone or a player writes it (fr-FR, de_DE,
/// es-MX, zh-Hant-HK): a language, then a script (4 letters) and a region (2 letters or 3 digits), each optional.
fn code_of_tag(tag: &[u8]) -> Option<&'static CStr> {
    // Longer than any tag that means something
    let mut lower = [0; 31];
    let len = tag.len().min(lower.len());
    for (to, from) in lower.iter_mut().zip(tag) {
        *to = if *from == b'_' {
            b'-'
        } else {
            from.to_ascii_lowercase()
        };
    }
    let mut parts = lower[..len].split(|&c| c == b'-');
    let language = parts.next()?;
    let (mut script, mut region) = (&b""[..], &b""[..]);
    for part in parts {
        match part.len() {
            1 => break,
            4 if script.is_empty() && region.is_empty() => script = part,
            2 | 3 if region.is_empty() => region = part,
            _ => {}
        }
    }
    Some(match (language, region) {
        (b"ja", _) => c"ja",
        // Horizon's two: American and British
        (b"en", b"" | b"us" | b"ca" | b"ph") => c"en-US",
        (b"en", _) => c"en-GB",
        (b"fr", b"ca") => c"fr-CA",
        (b"fr", _) => c"fr",
        (b"de", _) => c"de",
        (b"it", _) => c"it",
        // Spain's, else Latin America's (es-MX, es-AR, es-US, es-419 ...)
        (b"es", b"" | b"es") => c"es",
        (b"es", _) => c"es-419",
        (b"nl", _) => c"nl",
        (b"pt", b"br") => c"pt-BR",
        (b"pt", _) => c"pt",
        (b"ru", _) => c"ru",
        (b"ko", _) => c"ko",
        // Polish and Thai: Ocarina of Time and Donkey Kong Bananza (1.1) carry EUpl messages, the latter THth ones too
        (b"pl", _) => c"pl",
        (b"th", _) => c"th",
        // The script decides, else the region: Traditional for Taiwan, Hong Kong and Macao
        (b"zh", _) if script == b"hant" => c"zh-Hant",
        (b"zh", b"tw" | b"hk" | b"mo") if script.is_empty() => c"zh-Hant",
        (b"zh", _) => c"zh-Hans",
        _ => return None,
    })
}

/// The language a tag asks for, its place in the list; -1 when the console has none for it.
///
/// # Safety
/// `tag` must be a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_language_of_tag(tag: *const c_char) -> i32 {
    // SAFETY: a string per contract.
    code_of_tag(unsafe { CStr::from_ptr(tag) }.to_bytes()).map_or(-1, place)
}

/// The code of a language as a string, "" for a place not in the list.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_language_name(language: i32) -> *const c_char {
    code(language).unwrap_or(c"").as_ptr()
}

/// The same as `nn::settings::LanguageCode`, a `char[8]` the SDK returns by value, filled up with zeros.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_language_code(language: i32) -> u64 {
    let mut out = [0; 8];
    let name = code(language).unwrap_or(c"").to_bytes();
    out[..name.len()].copy_from_slice(name);
    u64::from_ne_bytes(out)
}

/// `nn::settings::operator==` of a language and a code (up to 8 bytes; a 0 ends it earlier).
///
/// The real operators compare bytes with the language's own code. Older games (Super Mario Odyssey, SDK 7.3.2) compare
/// GetDesiredLanguage's code for Chinese only with Language::Chinese (6) and Taiwanese (11), so the system must hand them zh-CN /
/// zh-TW, while `DM_LANG` carries zh-Hans / zh-Hant (the NSP script's spelling for the control data's Simplified and Traditional
/// Chinese). Which spelling the system picks for a title is not known: both spellings of one script match here instead, in both
/// operator directions. Do not rewrite GetDesiredLanguage or collapse the list: newer games use the distinct entries and their
/// places (SimplifiedChinese 15 / TraditionalChinese 16).
///
/// # Safety
/// `text` must be readable for 8 bytes or up to its 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_language_is(language: i32, text: *const c_char) -> bool {
    let mut bytes = [0u8; 8];
    for (i, b) in bytes.iter_mut().enumerate() {
        // SAFETY: the bytes before this one were not 0, so this one is there per contract.
        *b = unsafe { text.add(i).read() } as u8;
        if *b == 0 {
            break;
        }
    }
    let other = match language {
        6 => 15,
        15 => 6,
        11 => 16,
        16 => 11,
        _ => language,
    };
    let text = u64::from_ne_bytes(bytes);
    code(language).is_some()
        && (text == pn_hz_language_code(language) || text == pn_hz_language_code(other))
}

/// The region of a console that speaks the language, `nn::settings::system::RegionCode`: 0 Japan, 1 the Americas, 2 Europe, 4 Hong
/// Kong, Taiwan and Korea. 3 (Australia) and 5 (China) are left out: no language points at them alone.
#[unsafe(no_mangle)]
pub extern "C" fn pn_hz_language_region(language: i32) -> i32 {
    match code(language).unwrap_or(c"").to_bytes() {
        b"ja" => 0,
        b"en-US" | b"fr-CA" | b"es-419" | b"pt-BR" => 1,
        c if c == b"ko" || c.starts_with(b"zh") => 4,
        _ => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(tag: &str) -> Option<&'static str> {
        let tag = std::ffi::CString::new(tag).unwrap();
        // SAFETY: a string.
        code(unsafe { pn_hz_language_of_tag(tag.as_ptr()) }).map(|c| c.to_str().unwrap())
    }

    fn is(language: i32, text: &[u8; 8]) -> bool {
        // SAFETY: eight bytes.
        unsafe { pn_hz_language_is(language, text.as_ptr().cast()) }
    }

    #[test]
    fn a_console_code_is_itself_in_any_case() {
        for c in CODES.map(|c| c.to_str().unwrap()) {
            let want = match c {
                "zh-CN" => "zh-Hans",
                "zh-TW" => "zh-Hant",
                _ => c,
            };
            for tag in [
                c.to_owned(),
                c.to_uppercase(),
                c.to_lowercase(),
                c.replace('-', "_"),
            ] {
                assert_eq!(asked(&tag), Some(want), "{tag}");
            }
        }
    }

    /// The launcher's own mapping is held to these too (packer/tests/test_android_gamelanguage.py).
    #[test]
    fn a_phones_tag_is_the_nearest_language() {
        for (tag, want) in [
            ("ja", "ja"),
            ("en-US", "en-US"),
            ("en-GB", "en-GB"),
            ("fr", "fr"),
            ("fr-CA", "fr-CA"),
            ("de", "de"),
            ("it", "it"),
            ("es", "es"),
            ("es-419", "es-419"),
            ("nl", "nl"),
            ("pt", "pt"),
            ("pt-BR", "pt-BR"),
            ("ru", "ru"),
            ("ko", "ko"),
            ("zh-Hans", "zh-Hans"),
            ("zh-Hant", "zh-Hant"),
            ("pl", "pl"),
            ("pl-PL", "pl"),
            ("PL_pl", "pl"),
            ("th", "th"),
            ("th-TH", "th"),
            ("fr-FR", "fr"),
            ("FR-fr", "fr"),
            ("fr_BE", "fr"),
            ("fr-ca", "fr-CA"),
            ("de-DE", "de"),
            ("de-AT", "de"),
            ("it-IT", "it"),
            ("ja-JP", "ja"),
            ("ko-KR", "ko"),
            ("es-ES", "es"),
            ("es-MX", "es-419"),
            ("es-US", "es-419"),
            ("pt-PT", "pt"),
            ("pt-br", "pt-BR"),
            ("nl-BE", "nl"),
            ("ru-RU", "ru"),
            ("en", "en-US"),
            ("en-us", "en-US"),
            ("en-AU", "en-GB"),
            ("en-IE", "en-GB"),
            ("en-CA", "en-US"),
            ("zh", "zh-Hans"),
            ("zh-CN", "zh-Hans"),
            ("zh-TW", "zh-Hant"),
            ("zh-HK", "zh-Hant"),
            ("zh-Hant-HK", "zh-Hant"),
            ("zh-Hans-SG", "zh-Hans"),
        ] {
            assert_eq!(asked(tag), Some(want), "{tag}");
        }
    }

    #[test]
    fn a_tag_with_more_or_less_in_it_is_read_as_far_as_it_goes() {
        for (tag, want) in [
            ("de_DE", "de"),
            ("zh-Hans-TW", "zh-Hans"),
            ("de-1996-CH", "de"),
            ("en--GB", "en-GB"),
            ("ja-", "ja"),
        ] {
            assert_eq!(asked(tag), Some(want), "{tag}");
        }
    }

    #[test]
    fn a_tag_the_console_has_no_language_for_is_none() {
        for tag in [
            "", "e", "xx", "sv-SE", "english", "eng", "-fr", " fr", "fr FR",
        ] {
            assert_eq!(asked(tag), None, "{tag}");
        }
    }

    #[test]
    fn locale_extension() {
        assert_eq!(asked("en-u-ca-gregory"), Some("en-US"));
        assert_eq!(asked("zh-x-hk"), Some("zh-Hans"));
        assert_eq!(asked("fr-CA-u-nu-latn"), Some("fr-CA"));
    }

    #[test]
    fn both_spellings_of_a_chinese_match_and_nothing_else_does() {
        for language in 0..PN_LANGUAGES as i32 {
            for other in 0..PN_LANGUAGES as i32 {
                let twins = matches!((language, other), (6, 15) | (15, 6) | (11, 16) | (16, 11));
                assert_eq!(
                    is(language, &pn_hz_language_code(other).to_ne_bytes()),
                    language == other || twins,
                    "{language} {other}"
                );
            }
        }
        for text in [
            b"\0\0\0\0\0\0\0\0",
            b"zh\0\0\0\0\0\0",
            b"zh-hans\0",
            b"zh-HansX",
            b"zh-CNxyz",
        ] {
            assert!(!is(6, text) && !is(15, text));
        }
        assert!(is(0, b"ja\0Hans\0"), "what is after the 0 does not count");
    }

    #[test]
    fn a_place_not_in_the_list_is_no_language() {
        for language in [-1, PN_LANGUAGES as i32, i32::MIN, i32::MAX] {
            assert_eq!(pn_hz_language_code(language), 0);
            assert!(!is(language, &[0; 8]) && !is(language, b"ja\0\0\0\0\0\0"));
            // SAFETY: always a string.
            assert!(unsafe { CStr::from_ptr(pn_hz_language_name(language)) }.is_empty());
        }
    }

    #[test]
    fn a_language_has_the_region_that_speaks_it() {
        let region = |c| pn_hz_language_region(place(c));
        assert_eq!(code(PN_LANGUAGE_DEFAULT), Some(c"en-US"));
        assert_eq!(
            [c"ja", c"es-419", c"fr-CA", c"pt-BR", c"en-US"].map(region),
            [0, 1, 1, 1, 1]
        );
        assert_eq!(
            [c"en-GB", c"fr", c"es", c"pt", c"pl", c"th"].map(region),
            [2; 6]
        );
        assert_eq!(
            [c"ko", c"zh-Hans", c"zh-Hant", c"zh-CN", c"zh-TW"].map(region),
            [4; 5]
        );
    }
}

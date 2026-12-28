// SPDX-License-Identifier: GPL-3.0-only
//! Version and build strings in the mapped SDK module. The loader owns the mapping and caches the answers.

/// Where `what` starts in `text`, from `from` on.
fn find(text: &[u8], what: &[u8], from: usize) -> Option<usize> {
    let at = text
        .get(from..)?
        .windows(what.len())
        .position(|w| w == what)?;
    Some(from + at)
}

/// The SDK's major version and where its version text starts: `NintendoSDK_nnSdk-10_4_0`, `NintendoSdk_` from SDK 12 on, and a
/// variant's name first on the Switch 2 (`NintendoSdk_nnSdk-Generic_20_5_19`).
fn version(text: &[u8]) -> Option<(i32, usize)> {
    const MARK: &[u8] = b"_nnSdk-";
    const OWNER: &[u8] = b"NintendoSDK";
    let mut from = 0;
    while let Some(at) = find(text, MARK, from) {
        from = at + MARK.len();
        let owned = at
            .checked_sub(OWNER.len())
            .is_some_and(|o| text[o..at].eq_ignore_ascii_case(OWNER));
        if !owned {
            continue;
        }
        let rest = &text[from..];
        let letters = rest.iter().take_while(|c| c.is_ascii_alphabetic()).count();
        let skip = letters + usize::from(letters > 0 && rest.get(letters) == Some(&b'_'));
        let digits = rest[skip..]
            .iter()
            .take_while(|c| c.is_ascii_digit())
            .count();
        let major = std::str::from_utf8(&rest[skip..skip + digits])
            .ok()
            .and_then(|d| d.parse().ok());
        if let Some(major) = major {
            return Some((major, from));
        }
    }
    None
}

/// Offset of the version text (including a possible variant) for the loader's diagnostic.
#[repr(C)]
#[derive(Default)]
pub struct PnSdkVersion {
    pub major: i32,
    pub start: usize,
}

/// First recognized major version, or zero if absent.
///
/// # Safety
/// `text` must be readable for `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_sdk_version(text: *const u8, len: usize) -> PnSdkVersion {
    // SAFETY: the loader supplies the mapped SDK range.
    let bytes = unsafe { std::slice::from_raw_parts(text, len) };
    version(bytes)
        .map(|(major, start)| PnSdkVersion { major, start })
        .unwrap_or_default()
}

/// Whether the file system log format names the Switch 2 build spec.
///
/// # Safety
/// `text` must be readable for `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_sdk_ounce(text: *const u8, len: usize) -> bool {
    // SAFETY: the loader supplies the mapped SDK range.
    let bytes = unsafe { std::slice::from_raw_parts(text, len) };
    find(bytes, b"spec: Ounce", 0).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions_of_both_consoles() {
        assert_eq!(version(b"\0NintendoSDK_nnSdk-10_4_0\0"), Some((10, 19)));
        assert_eq!(version(b"NintendoSdk_nnSdk-12_3_0"), Some((12, 18)));
        assert_eq!(
            version(b"NintendoSdk_nnSdk-Generic_20_5_19"),
            Some((20, 18))
        );
    }

    #[test]
    fn a_version_needs_its_owner_and_a_number() {
        assert_eq!(version(b"_nnSdk-9_0_0"), None);
        assert_eq!(version(b"SomebodySDK_nnSdk-9_0_0"), None);
        assert_eq!(version(b"NintendoSDK_nnSdk-Generic"), None);
        assert_eq!(version(b"NintendoSDK_nnSdk-"), None);
        let second = b"NintendoSDK_nnSdk-None\0NintendoSDK_nnSdk-7_1_0";
        assert_eq!(version(second).map(|v| v.0), Some(7));
    }

    #[test]
    fn bounded_module_strings() {
        let bytes = b"spec: NX, spec: Ounce NintendoSDK_nnSdk-999999999999 NintendoSDK_nnSdk-7";
        // SAFETY: all calls stay within bytes, including the last digit.
        unsafe {
            assert!(!pn_hz_sdk_ounce(bytes.as_ptr(), 20));
            assert!(pn_hz_sdk_ounce(bytes.as_ptr(), bytes.len()));
            assert_eq!(pn_hz_sdk_version(bytes.as_ptr(), bytes.len() - 1).major, 0);
            let v = pn_hz_sdk_version(bytes.as_ptr(), bytes.len());
            assert_eq!((v.major, v.start), (7, bytes.len() - 1));
        }
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// prod.keys and title.keys: "name = hex" lines; the key area keys and
// title keks a file lacks are derived from its master keys and sources as Eden and hactool do. The keys are never written anywhere.

use super::crypto::Aes128Key;
use super::read_at::os_text;
use super::{NxError, Result};
use std::path::Path;

/// The key areas' index in an NCA header (0x207): application, ocean, system
pub const KAEK_NAMES: [&str; 3] = ["application", "ocean", "system"];
const SOURCES: [&str; 6] = [
    "key_area_key_application_source",
    "key_area_key_ocean_source",
    "key_area_key_system_source",
    "aes_kek_generation_source",
    "aes_key_generation_source",
    "titlekek_source",
];

/// One title key of title.keys or of a ticket: the rights id it is for, and the key (still wrapped with the title kek of its generation)
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct TitleKey {
    pub rights: [u8; 16],
    pub key: [u8; 16],
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Keys {
    pub header_key: Option<[u8; 32]>,
    /// [key area][generation]
    pub kaek: [[Option<[u8; 16]>; 32]; 3],
    pub titlekek: [Option<[u8; 16]>; 32],
    pub title_keys: Vec<TitleKey>,
}

fn hex<const N: usize>(s: &str) -> Option<[u8; N]> {
    if s.len() != 2 * N || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; N];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

/// "name = value" lines, names and values trimmed; lines without '=' are passed over
fn pairs(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim(), v.trim()))
}

/// The generation a name ends with: two hex digits after `prefix`
fn generation(name: &str, prefix: &str) -> Option<usize> {
    let g = name.strip_prefix(prefix)?;
    if g.len() != 2 {
        return None;
    }
    usize::from_str_radix(g, 16).ok().filter(|&g| g < 32)
}

fn dec(key: &[u8; 16], block: &[u8; 16]) -> [u8; 16] {
    let mut b = *block;
    Aes128Key::new(key).decrypt_block_in_place(&mut b);
    b
}

impl Keys {
    /// The keys of a prod.keys text (with title keys of a title.keys text, if any)
    pub fn parse(prod_keys: &str, title_keys: Option<&str>) -> Result<Self> {
        let mut k = Keys::default();
        let mut mk: [Option<[u8; 16]>; 32] = [None; 32];
        let mut src: [Option<[u8; 16]>; 6] = [None; 6];
        for (name, v) in pairs(prod_keys) {
            if name == "header_key" {
                if let Some(h) = hex::<32>(v) {
                    k.header_key = Some(h);
                }
                continue;
            }
            for (i, area) in KAEK_NAMES.iter().enumerate() {
                if let (Some(g), Some(h)) = (
                    generation(name, &format!("key_area_key_{area}_")),
                    hex::<16>(v),
                ) {
                    k.kaek[i][g] = Some(h);
                }
            }
            if let (Some(g), Some(h)) = (generation(name, "titlekek_"), hex::<16>(v)) {
                k.titlekek[g] = Some(h);
            }
            if let (Some(g), Some(h)) = (generation(name, "master_key_"), hex::<16>(v)) {
                mk[g] = Some(h);
            }
            for (i, s) in SOURCES.iter().enumerate() {
                if name == *s {
                    if let Some(h) = hex::<16>(v) {
                        src[i] = Some(h);
                    }
                }
            }
        }
        // a file with master_key_<g> but not the keys made from it gets them, as Eden and hactool do (issue #1427); one it has is kept as it is
        for (g, m) in mk.iter().enumerate() {
            let Some(m) = m else { continue };
            if k.titlekek[g].is_none() {
                if let Some(s) = &src[5] {
                    k.titlekek[g] = Some(dec(m, s));
                }
            }
            let (Some(kek_src), Some(key_src)) = (&src[3], &src[4]) else {
                continue;
            };
            let kek = dec(m, kek_src);
            for (kaek_row, src_key) in k.kaek.iter_mut().zip(&src[..3]) {
                if kaek_row[g].is_some() {
                    continue;
                }
                if let Some(s) = src_key {
                    kaek_row[g] = Some(dec(&dec(&kek, s), key_src));
                }
            }
        }
        if let Some(t) = title_keys {
            for (r, v) in pairs(t) {
                if let (Some(rights), Some(key)) = (hex::<16>(r), hex::<16>(v)) {
                    k.title_keys.push(TitleKey { rights, key });
                }
            }
        }
        Ok(k)
    }

    /// prod.keys at `path`, and title.keys beside it when there is one; the file must have header_key and key_area_key_application_00 (directly or derived)
    pub fn load(path: &Path) -> Result<Self> {
        let read = |p: &Path| std::fs::read(p).map(|b| String::from_utf8_lossy(&b).into_owned());
        let text = read(path)
            .map_err(|e| NxError(format!("cannot open {}: {}", path.display(), os_text(&e))))?;
        let titles = path.parent().and_then(|d| read(&d.join("title.keys")).ok());
        let k = Self::parse(&text, titles.as_deref())?;
        if k.header_key.is_none() {
            return Err(NxError(format!("{} has no header_key", path.display())));
        }
        if k.kaek[0][0].is_none() {
            return Err(NxError(format!(
                "{} has no key_area_key_application_00",
                path.display()
            )));
        }
        Ok(k)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(key: &[u8; 16], block: &[u8; 16]) -> [u8; 16] {
        let mut b = *block;
        Aes128Key::new(key).encrypt_block_in_place(&mut b);
        b
    }
    fn h(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn named_keys_and_title_keys() {
        let text = "header_key = 000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f\n\
                    key_area_key_application_00 = 11111111111111111111111111111111\n\
                    key_area_key_system_0a=22222222222222222222222222222222\n\
                    titlekek_01 = 33333333333333333333333333333333\n\
                    key_area_key_ocean_1 = 44444444444444444444444444444444\n\
                    not a key line\n";
        let k = Keys::parse(
            text,
            Some("1111222233334444000000000000000a = 55555555555555555555555555555555\nbad = 00\n"),
        )
        .unwrap();
        assert_eq!(k.header_key.unwrap()[31], 0x1f);
        assert_eq!(k.kaek[0][0], Some([0x11; 16]));
        assert_eq!(k.kaek[2][0x0a], Some([0x22; 16]));
        assert_eq!(k.titlekek[1], Some([0x33; 16]));
        assert!(
            k.kaek[1].iter().all(Option::is_none),
            "a generation of one digit is not read"
        );
        assert_eq!(k.title_keys.len(), 1);
        assert_eq!(k.title_keys[0].key, [0x55; 16]);
    }

    #[test]
    fn derived_from_a_master_key() {
        // build sources so that the derived keys are known: kaek = dec(dec(dec(mk, kek_src), area_src), key_src)
        let mk = [7u8; 16];
        let (kek, area_key, want) = ([1u8; 16], [2u8; 16], [3u8; 16]);
        let kek_src = enc(&mk, &kek);
        let key_src = enc(&area_key, &want);
        let app_src = enc(&kek, &area_key);
        let tk_src = enc(&mk, &[9u8; 16]);
        let text = format!(
            "master_key_05 = {}\naes_kek_generation_source = {}\naes_key_generation_source = {}\nkey_area_key_application_source = {}\ntitlekek_source = {}\n\
             key_area_key_application_00 = 00000000000000000000000000000000\nheader_key = {}\n",
            h(&mk),
            h(&kek_src),
            h(&key_src),
            h(&app_src),
            h(&tk_src),
            h(&[0u8; 32])
        );
        let k = Keys::parse(&text, None).unwrap();
        assert_eq!(k.kaek[0][5], Some(want));
        assert_eq!(k.titlekek[5], Some([9u8; 16]));
        assert!(k.kaek[1][5].is_none(), "no ocean source: no ocean key");
        let p = std::env::temp_dir().join(format!("nx_keys_{}", std::process::id()));
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join("prod.keys"), "header_key = 00\n").unwrap();
        assert!(
            matches!(Keys::load(&p.join("prod.keys")), Err(e) if e.0.ends_with("has no header_key")),
            "no Debug on Keys: keys never reach a log"
        );
        std::fs::write(p.join("prod.keys"), &text).unwrap();
        std::fs::write(
            p.join("title.keys"),
            "1111222233334444000000000000000a=55555555555555555555555555555555\n",
        )
        .unwrap();
        assert_eq!(
            Keys::load(&p.join("prod.keys")).unwrap().title_keys.len(),
            1,
            "title.keys beside prod.keys"
        );
        std::fs::remove_dir_all(&p).unwrap();
    }
}

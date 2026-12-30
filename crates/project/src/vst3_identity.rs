// SPDX-License-Identifier: AGPL-3.0-only

pub struct LegacyVst3<'a> {
    pub name: &'a str,
    uid: u32,
}

/// Split `<format>-<name>-<file hash>-<class number>`, the plug-in identifier of Nota's files.
/// The file hash belongs to the computer that wrote the file, so it identifies nothing here.
pub fn split_identifier<'a>(format: &str, identifier: &'a str) -> Option<(&'a str, u32)> {
    let (prefix, uid) = identifier
        .strip_prefix(format)?
        .strip_prefix('-')?
        .rsplit_once('-')?;
    let (name, hash) = prefix.rsplit_once('-')?;
    if name.trim().is_empty()
        || ![hash, uid].iter().all(|word| {
            (1..=8).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_hexdigit())
        })
    {
        return None;
    }
    Some((name, u32::from_str_radix(uid, 16).ok()?))
}

fn hash(number: u32, value: u32) -> u32 {
    number.wrapping_mul(31).wrapping_add(value)
}

/// The number that JUCE 8.0.14 gives a VST3 class.
pub fn class_number(cid: [u8; 16]) -> u32 {
    let (words, _) = cid.as_chunks::<4>();
    words
        .iter()
        .map(|word| u32::from_be_bytes(*word))
        .fold(0, hash)
}

impl<'a> LegacyVst3<'a> {
    pub fn parse(identifier: &'a str) -> Option<Self> {
        let (name, uid) = split_identifier("VST3", identifier)?;
        Some(Self { name, uid })
    }

    pub fn matches_id(&self, identifier: &str) -> bool {
        let Some(hex) = identifier.strip_prefix("vst3:") else {
            return false;
        };
        if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return false;
        }
        let cid = std::array::from_fn(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap());
        self.matches_class(cid)
    }

    // JUCE 8.0.14 hashes four normalized FUID words. Its older ID hashes the native TUID chars.
    pub fn matches_class(&self, mut cid: [u8; 16]) -> bool {
        if class_number(cid) == self.uid {
            return true;
        }
        if cfg!(windows) {
            cid[..4].reverse();
            cid[4..6].reverse();
            cid[6..8].reverse();
        }
        cid.into_iter()
            .map(|byte| byte as std::ffi::c_char as u32)
            .fold(0, hash)
            == self.uid
    }
}

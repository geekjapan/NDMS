// SPDX-License-Identifier: AGPL-3.0-only

pub struct LegacyVst3<'a> {
    pub name: &'a str,
    uid: u32,
}

impl<'a> LegacyVst3<'a> {
    pub fn parse(identifier: &'a str) -> Option<Self> {
        let (prefix, uid) = identifier.strip_prefix("VST3-")?.rsplit_once('-')?;
        let (name, hash) = prefix.rsplit_once('-')?;
        if name.trim().is_empty()
            || ![hash, uid].iter().all(|word| {
                (1..=8).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_hexdigit())
            })
        {
            return None;
        }
        Some(Self {
            name,
            uid: u32::from_str_radix(uid, 16).ok()?,
        })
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
        let hash = |acc: u32, value| acc.wrapping_mul(31).wrapping_add(value);
        let current = cid
            .chunks_exact(4)
            .map(|word| u32::from_be_bytes(word.try_into().unwrap()))
            .fold(0, hash);
        if current == self.uid {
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

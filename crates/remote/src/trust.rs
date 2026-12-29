// SPDX-License-Identifier: AGPL-3.0-only

//! The saved form of the paired devices.
//!
//! The text carries an HMAC-SHA256 made with a key from another file and the name of the folder
//! it was saved in. An edited list, or one copied from elsewhere, does not open. This does not
//! stop a program that already runs as the user, because it can read the key too.

use std::io;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::{TrustedDevice, pairing::random_bytes};

const CONTEXT: &[u8] = b"ndms-remote-devices-1\0";

pub struct Key([u8; 32]);

impl Key {
    pub fn generate() -> io::Result<Self> {
        random_bytes().map(Self)
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        bytes.try_into().ok().map(Self)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    fn sign(&self, parts: &[&[u8]]) -> [u8; 32] {
        let pad = |byte: u8| {
            let mut block = [byte; 64];
            for (out, key) in block.iter_mut().zip(self.0) {
                *out ^= key;
            }
            Sha256::new().chain_update(block)
        };
        let inner = parts
            .iter()
            .fold(pad(0x36), |hash, part| hash.chain_update(part));
        pad(0x5c).chain_update(inner.finalize()).finalize().into()
    }

    fn seal(&self, folder: &str, devices: &[TrustedDevice]) -> io::Result<[u8; 32]> {
        let list = serde_json::to_vec(devices)?;
        Ok(self.sign(&[CONTEXT, folder.as_bytes(), b"\0", &list]))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    devices: Vec<TrustedDevice>,
    seal: [u8; 32],
}

pub fn write(devices: &[TrustedDevice], key: &Key, folder: &str) -> io::Result<Vec<u8>> {
    Ok(serde_json::to_vec(&Saved {
        devices: devices.to_vec(),
        seal: key.seal(folder, devices)?,
    })?)
}

/// `None` when the list was not written with this key for this folder.
pub fn read(bytes: &[u8], key: &Key, folder: &str) -> Option<Vec<TrustedDevice>> {
    let saved: Saved = serde_json::from_slice(bytes).ok()?;
    let seal = key.seal(folder, &saved.devices).ok()?;
    bool::from(seal.ct_eq(&saved.seal)).then_some(saved.devices)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_match_rfc_4231() {
        let mut key = [0; 32];
        key[..20].fill(0x0b);
        let signature = Key(key).sign(&[b"Hi ", b"There"]);
        let text: String = signature.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(
            text,
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }
}

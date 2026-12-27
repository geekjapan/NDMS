// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeSet;

use ndms_custom::{Kind, ProgramDigest};
use serde::{Deserialize, Serialize};

use super::{BundleIdentity, MAX_APPROVALS};

pub(super) const STORAGE_KEY: &str = "custom_dsp_approvals_v1";
const MAX_STORAGE_BYTES: usize = MAX_APPROVALS * 320 + 2;

#[derive(Clone, Copy, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub(super) struct Key {
    pub(super) binding: [u8; 32],
    pub(super) program: [u8; 32],
}

impl Key {
    pub(super) fn binding(kind: Kind, identity: &BundleIdentity) -> [u8; 32] {
        let mut bytes = Vec::with_capacity(1 + 32 + 32 + 8 * 32);
        bytes.push(kind as u8);
        bytes.extend(identity.source.as_bytes());
        bytes.extend(identity.program);
        if let Some(samples) = &identity.samples {
            bytes.extend(samples.iter().flatten());
        }
        *ProgramDigest::of(&bytes).as_bytes()
    }
}

#[derive(Default)]
pub(super) struct Remembered {
    pub(super) keys: BTreeSet<Key>,
    pub(super) available: bool,
    pub(super) changed: bool,
}

impl Remembered {
    pub(super) fn load(storage: Option<&dyn eframe::Storage>) -> Self {
        let keys = storage
            .and_then(|storage| storage.get_string(STORAGE_KEY))
            .filter(|value| value.len() <= MAX_STORAGE_BYTES)
            .and_then(|value| serde_json::from_str::<Vec<Key>>(&value).ok())
            .filter(|keys| keys.len() <= MAX_APPROVALS)
            .map(|keys| keys.into_iter().collect())
            .unwrap_or_default();
        Self {
            keys,
            available: storage.is_some(),
            changed: false,
        }
    }

    pub(super) fn save(&mut self, storage: &mut dyn eframe::Storage) -> bool {
        if !self.changed {
            return false;
        }
        let encoded = serde_json::to_string(&self.keys).expect("fingerprint keys serialize");
        storage.set_string(STORAGE_KEY, encoded);
        self.changed = false;
        true
    }
}

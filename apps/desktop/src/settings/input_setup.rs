// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub(crate) struct InputSetup {
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) disabled: BTreeSet<u16>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    mono_names: BTreeMap<u16, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    stereo_names: BTreeMap<u16, String>,
}

impl InputSetup {
    pub(crate) fn key(device: &str) -> &str {
        if device.starts_with("asio:")
            && let Some((driver, serial)) = device.rsplit_once(':')
            && driver != "asio"
            && serial.parse::<u64>().is_ok()
        {
            // The ASIO registry appends a new lease number on every connection.
            return driver;
        }
        device
    }

    pub(crate) fn name(&self, first: u16, width: u8) -> Option<&str> {
        self.names(width)
            .get(&first)
            .map(|name| name.trim())
            .filter(|name| !name.is_empty())
    }

    pub(crate) fn edit_name(&self, first: u16, width: u8) -> &str {
        self.names(width).get(&first).map_or("", String::as_str)
    }

    pub(crate) fn set_name(&mut self, first: u16, width: u8, text: &str) {
        let names = if width == 2 {
            &mut self.stereo_names
        } else {
            &mut self.mono_names
        };
        if text.is_empty() {
            names.remove(&first);
        } else {
            names.insert(first, text.to_owned());
        }
    }

    fn names(&self, width: u8) -> &BTreeMap<u16, String> {
        if width == 2 {
            &self.stereo_names
        } else {
            &self.mono_names
        }
    }

    pub(super) fn normalize(&mut self) {
        for names in [&mut self.mono_names, &mut self.stereo_names] {
            names.retain(|_, name| {
                *name = name.trim().to_owned();
                !name.is_empty()
            });
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.disabled.is_empty() && self.mono_names.is_empty() && self.stereo_names.is_empty()
    }
}

pub(crate) fn channels_enabled(disabled: &BTreeSet<u16>, first: u16, width: u8) -> bool {
    (0..u16::from(width)).all(|offset| {
        first
            .checked_add(offset)
            .is_some_and(|channel| !disabled.contains(&channel))
    })
}

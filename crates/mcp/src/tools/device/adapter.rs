// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota AdapterProfile.cs, Copyright (c) 2026 Nota DAW Team and contributors.

use std::{collections::HashMap, sync::LazyLock};

use ndms_session::PluginId;
use serde::Deserialize;

/// Named controls of a hosted instrument, as data. A profile applies to one plug-in class,
/// wherever it is installed, and never to its effect version or to a plug-in of the same name.
#[derive(Debug, Deserialize, PartialEq)]
pub(super) struct Profile {
    identity: Identity,
    controls: Vec<Control>,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Identity {
    format: String,
    name: String,
    uid_suffix: String,
}

#[derive(Debug, Deserialize, PartialEq)]
struct Control {
    id: String,
    name: String,
    category: String,
}

static PROFILES: LazyLock<Vec<Profile>> = LazyLock::new(|| {
    [include_str!("../../../resources/adapters/serum-2.json")]
        .into_iter()
        .map(|text| serde_json::from_str(text).expect("bundled adapter profile"))
        .collect()
});

/// The format and the class number in Nota's catalog names, "<format>-<name>-<hash>-<class>".
fn class(plugin: PluginId) -> Option<(&'static str, u32)> {
    let words = |bytes: &[u8]| -> Vec<u32> {
        bytes
            .chunks_exact(4)
            .map(|word| u32::from_be_bytes(word.try_into().unwrap()))
            .collect()
    };
    match plugin {
        PluginId::Vst2(id) => Some(("VST2", id)),
        // JUCE hashes the four words of the class ID.
        PluginId::Vst3(class) => Some((
            "VST3",
            words(&class)
                .into_iter()
                .fold(0u32, |hash, word| hash.wrapping_mul(31).wrapping_add(word)),
        )),
        _ => {
            let codes = plugin.audio_unit_codes()?;
            Some((
                "AudioUnit",
                words(codes.as_flattened())
                    .into_iter()
                    .fold(0, |all, code| all ^ code),
            ))
        }
    }
}

/// The only profile for this plug-in.
pub(super) fn find(plugin: PluginId, name: &str) -> Option<&'static Profile> {
    let (format, class) = class(plugin)?;
    let mut found = PROFILES.iter().filter(|profile| {
        let identity = &profile.identity;
        identity.format == format
            && identity.name == name
            && u32::from_str_radix(&identity.uid_suffix, 16) == Ok(class)
    });
    let profile = found.next()?;
    found.next().is_none().then_some(profile)
}

impl Profile {
    /// The category of a parameter that is a named control. The live list must agree with the
    /// profile on both the ID and the name.
    pub(super) fn category(&self, id: &str, name: &str) -> Option<&str> {
        self.controls
            .iter()
            .find(|control| control.id == id && control.name == name)
            .map(|control| &*control.category)
    }

    /// The live index of a named control.
    pub(super) fn resolve<'a>(
        &self,
        name: &str,
        live: impl Iterator<Item = (&'a str, &'a str)>,
    ) -> Result<usize, &'static str> {
        let control = self
            .controls
            .iter()
            .find(|control| control.name == name)
            .ok_or("Unknown control for this plug-in profile.")?;
        let mut indices = HashMap::new();
        for (index, (id, label)) in live.enumerate() {
            indices
                .entry(id)
                .and_modify(|found| *found = None)
                .or_insert(Some((index, label)));
        }
        let found = indices
            .get(&*control.id)
            .ok_or("Plug-in control is missing.")?;
        found
            .filter(|(_, label)| *label == control.name)
            .map(|(index, _)| index)
            .ok_or("Ambiguous or changed plug-in control.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A synthetic class ID with the class number of the profile.
    pub(super) const CLASS: PluginId =
        PluginId::Vst3([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xc4, 0x41, 0xd3, 0x8e]);

    #[test]
    fn f2252_a_profile_applies_only_to_its_plugin_class() {
        let profile = find(CLASS, "Serum 2").unwrap();
        assert_eq!(profile.controls.len(), 30);
        assert_eq!(profile.category("1000001", "A Level"), Some("oscillators"));
        assert_eq!(profile.category("1000001", "B Level"), None);
        assert_eq!(find(CLASS, "Serum 2 FX"), None);
        assert_eq!(find(PluginId::Vst3([1; 16]), "Serum 2"), None);
        assert_eq!(find(PluginId::Vst2(0xc441_d38e), "Serum 2"), None);
    }

    #[test]
    fn f2252_a_control_needs_one_live_parameter_with_its_id_and_name() {
        let profile = find(CLASS, "Serum 2").unwrap();
        let level = ("1000001", "A Level");
        let other = ("7", "Gain");
        let resolve = |live: &[(&'static str, &'static str)]| {
            profile.resolve("A Level", live.iter().copied())
        };
        assert_eq!(resolve(&[other, level]), Ok(1));
        assert_eq!(resolve(&[other]), Err("Plug-in control is missing."));
        for live in [&[level, ("1000001", "Copy")][..], &[("1000001", "Renamed")]] {
            assert_eq!(resolve(live), Err("Ambiguous or changed plug-in control."));
        }
        assert!(profile.resolve("a level", [level].into_iter()).is_err());
    }
}

// SPDX-License-Identifier: AGPL-3.0-only
// The identifiers follow Nota DAW SimpleXml.cpp and PluginCatalogImpl.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_plugins::{PluginDescriptor, PluginId};
use ndms_project::vst3_identity::{LegacyVst3, split_identifier};

/// A plug-in as Nota's files name it (SimpleXml.cpp:390-403). VST3 and Audio Unit names hold
/// a hash of the plug-in's class, so only an installed plug-in can tell which class it was.
pub enum NotaPlugin<'a> {
    Vst2(PluginId),
    Vst3(LegacyVst3<'a>),
    AudioUnit { name: &'a str, uid: u32 },
}

impl<'a> NotaPlugin<'a> {
    pub fn parse(identifier: &'a str) -> Option<Self> {
        if let Some(plugin) = LegacyVst3::parse(identifier) {
            return Some(Self::Vst3(plugin));
        }
        if let Some((_, uid)) = split_identifier("VST2", identifier) {
            return Some(Self::Vst2(PluginId::Vst2(uid)));
        }
        let (name, uid) = split_identifier("AudioUnit", identifier)?;
        Some(Self::AudioUnit { name, uid })
    }

    /// PluginCatalogImpl.cpp:186-200. Nota compares the name and the class, not the file hash.
    pub fn matches(&self, plugin: &PluginDescriptor) -> bool {
        match (self, plugin.id) {
            (Self::Vst2(id), found) => *id == found,
            (Self::Vst3(saved), PluginId::Vst3(class)) => {
                saved.name == plugin.name && saved.matches_class(class)
            }
            (Self::AudioUnit { name, uid }, found) => {
                // JUCE keeps the part of the component name after its maker.
                let title = plugin
                    .name
                    .split_once(':')
                    .map_or(&*plugin.name, |(_, n)| n);
                *name == title.trim()
                    && found.audio_unit_codes().is_some_and(|codes| {
                        let word = |code: [u8; 4]| u32::from_be_bytes(code);
                        codes.into_iter().map(word).fold(0, |all, code| all ^ code) == *uid
                    })
            }
            _ => false,
        }
    }

    /// The one approved plug-in with this name, class and role.
    pub fn find(&self, approved: &[PluginDescriptor], instrument: bool) -> Option<PluginId> {
        let mut found = approved
            .iter()
            .filter(|plugin| plugin.instrument == instrument && self.matches(plugin));
        let id = found.next()?.id;
        found.next().is_none().then_some(id)
    }
}

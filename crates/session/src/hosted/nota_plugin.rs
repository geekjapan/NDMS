// SPDX-License-Identifier: AGPL-3.0-only
// The identifiers follow Nota DAW SimpleXml.cpp and PluginCatalogImpl.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_plugins::{PluginDescriptor, PluginId};
use ndms_project::vst3_identity::{LegacyVst3, class_number, split_identifier};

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

    /// The name that Nota gives a plug-in (SimpleXml.cpp:390-403). Nota hashes the file path for
    /// the third part, and finds a plug-in without it (PluginCatalogImpl.cpp:186-200).
    pub fn identifier(plugin: PluginId, name: &str) -> Option<String> {
        let (format, name, number) = match plugin {
            PluginId::Vst2(uid) => ("VST2", name, uid),
            PluginId::Vst3(class) => ("VST3", name, class_number(class)),
            _ => (
                "AudioUnit",
                component_title(name),
                component_number(plugin)?,
            ),
        };
        (!name.trim().is_empty()).then(|| format!("{format}-{name}-0-{number:x}"))
    }

    /// Whether the number in this name belongs to the plug-in. Different plug-ins can share one.
    pub fn numbers(&self, plugin: PluginId) -> bool {
        match (self, plugin) {
            (Self::Vst2(id), found) => *id == found,
            (Self::Vst3(saved), PluginId::Vst3(class)) => saved.matches_class(class),
            (Self::AudioUnit { uid, .. }, found) => component_number(found) == Some(*uid),
            _ => false,
        }
    }

    /// PluginCatalogImpl.cpp:186-200. Nota compares the name and the class, not the file hash.
    pub fn matches(&self, plugin: &PluginDescriptor) -> bool {
        let named = match self {
            Self::Vst2(_) => true,
            Self::Vst3(saved) => saved.name == plugin.name,
            Self::AudioUnit { name, .. } => *name == component_title(&plugin.name),
        };
        named && self.numbers(plugin.id)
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

/// JUCE keeps the part of the component name after its maker.
fn component_title(name: &str) -> &str {
    name.split_once(':').map_or(name, |(_, title)| title).trim()
}

fn component_number(plugin: PluginId) -> Option<u32> {
    let codes = plugin.audio_unit_codes()?;
    let words = codes.into_iter().map(u32::from_be_bytes);
    Some(words.fold(0, |all, code| all ^ code))
}

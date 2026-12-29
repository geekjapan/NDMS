// SPDX-License-Identifier: AGPL-3.0-only

use crate::{ProjectSession, SessionError, Stamp};
use ndms_plugins::{PluginDescriptor, PluginId};
use ndms_project::vst3_identity::LegacyVst3;
use serde_json::Value;

#[derive(Clone, Copy)]
enum Slot {
    Instrument(usize),
    Effect(usize, usize),
    Master(usize),
}

enum Identity<'a> {
    Class(PluginId),
    Nota(LegacyVst3<'a>),
}

pub struct SavedVst3<'a> {
    pub identifier: &'a str,
    pub name: &'a str,
    pub instrument: bool,
    identity: Identity<'a>,
    slot: Slot,
}

impl<'a> SavedVst3<'a> {
    fn read(node: &'a Value, slot: Slot) -> Option<Self> {
        let instrument = matches!(slot, Slot::Instrument(_));
        let kind = if instrument { "kind" } else { "builtinKind" };
        if node[kind].as_i64() != Some(-1) {
            return None;
        }
        let identifier = node["pluginId"].as_str()?;
        let (name, identity) = if let Some(legacy) = LegacyVst3::parse(identifier) {
            (legacy.name, Identity::Nota(legacy))
        } else {
            let id @ PluginId::Vst3(_) = identifier.parse().ok()? else {
                return None;
            };
            (
                node["pluginName"].as_str().unwrap_or_default(),
                Identity::Class(id),
            )
        };
        Some(Self {
            identifier,
            name,
            instrument,
            identity,
            slot,
        })
    }

    pub fn is_legacy(&self) -> bool {
        matches!(self.identity, Identity::Nota(_))
    }

    pub fn unique_match<'b>(
        &self,
        approved: &'b [PluginDescriptor],
    ) -> Option<&'b PluginDescriptor> {
        let mut matches = approved.iter().filter(|plugin| self.matches(plugin));
        let plugin = matches.next()?;
        matches.next().is_none().then_some(plugin)
    }

    pub fn matches(&self, plugin: &PluginDescriptor) -> bool {
        let PluginId::Vst3(cid) = plugin.id else {
            return false;
        };
        if self.instrument != plugin.instrument {
            return false;
        }
        match self.identity {
            Identity::Class(id) => plugin.id == id,
            Identity::Nota(ref legacy) => self.name == plugin.name && legacy.matches_class(cid),
        }
    }
}

impl ProjectSession {
    /// VST3 slots in the project manifest, including unresolved Nota identifiers.
    pub fn saved_vst3s(&self) -> impl Iterator<Item = SavedVst3<'_>> {
        let manifest = self.document().manifest();
        let tracks = manifest["tracks"].as_array().into_iter().flatten();
        let inserts = tracks.enumerate().flat_map(|(track, row)| {
            let instrument = SavedVst3::read(&row["instrument"], Slot::Instrument(track));
            let effects = row["devices"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .filter_map(move |(index, node)| SavedVst3::read(node, Slot::Effect(track, index)));
            instrument.into_iter().chain(effects)
        });
        let master = manifest["master"]["devices"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .filter_map(|(index, node)| SavedVst3::read(node, Slot::Master(index)));
        inserts.chain(master)
    }

    /// Relink matching Nota slots in one edit. The caller owns scan and processing consent.
    pub fn relink_vst3(
        &mut self,
        expected: Stamp,
        identifier: &str,
        approved: &[PluginDescriptor],
    ) -> Result<Stamp, SessionError> {
        self.check_stamp(expected)?;
        let plugin = self
            .saved_vst3s()
            .find(|saved| saved.identifier == identifier && saved.is_legacy())
            .and_then(|saved| saved.unique_match(approved))
            .ok_or(SessionError::InvalidEdit(
                "Expected one matching VST3 class",
            ))?;
        let slots: Vec<_> = self
            .saved_vst3s()
            .filter(|saved| {
                saved.identifier == identifier && saved.is_legacy() && saved.matches(plugin)
            })
            .map(|saved| saved.slot)
            .collect();
        let preview = self.build_preview(
            expected,
            |edit| {
                for slot in slots {
                    let node = match slot {
                        Slot::Instrument(track) => {
                            &mut edit.manifest["tracks"][track]["instrument"]
                        }
                        Slot::Effect(track, index) => {
                            &mut edit.manifest["tracks"][track]["devices"][index]
                        }
                        Slot::Master(index) => &mut edit.manifest["master"]["devices"][index],
                    };
                    if let Some(reference) = node.get("state").filter(|s| !s.is_null()) {
                        let path = reference
                            .as_str()
                            .ok_or(SessionError::MalformedField("state"))?;
                        if !path.is_empty() {
                            super::read_hosted_plugin_state(&edit.document, plugin.id, path)?;
                        }
                    }
                    node["pluginId"] = plugin.id.to_string().into();
                    if node["pluginName"].is_null() {
                        node["pluginName"] = plugin.name.clone().into();
                    }
                }
                Ok(())
            },
            false,
        )?;
        self.commit_preview(preview)
    }
}

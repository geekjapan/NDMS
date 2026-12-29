// SPDX-License-Identifier: AGPL-3.0-only
// Catalog edit contracts adapted from Nota DAW Team and contributors (2026).

use ndms_session::{Command, DeviceKind, PluginId, TrackId, TrackKind, TrackReservation};
use serde::Deserialize;
#[cfg(feature = "worker")]
use serde_json::Value;
use serde_json::json;

use crate::{
    ScriptError,
    arrangement::Arrangement,
    project_view::{Device, ProjectView},
    track_order::resolve_track,
    wire::{Edit, MAX_TRACKS},
};

mod automation;
mod mapping;

pub(crate) use mapping::MacroChild;

pub(crate) const OPERATIONS: &[(&str, &[&str])] = &[
    ("add_plugin_effect", &["trackId", "catalogIndex"]),
    (
        "add_plugin_param_automation",
        &["trackId", "deviceIndex", "paramId"],
    ),
    ("add_plugin_instrument", &["catalogIndex"]),
    ("set_track_instrument_plugin", &["trackId", "catalogIndex"]),
];

#[derive(Clone)]
struct Entry {
    index: i32,
    id: PluginId,
    name: String,
    instrument: bool,
}

#[derive(Deserialize)]
struct SharedRow {
    index: i32,
    id: PluginId,
    description: String,
}

#[derive(Deserialize)]
struct SharedCatalog {
    #[serde(default)]
    plugin_project_edits: bool,
    plugins: Option<Vec<SharedRow>>,
    plugin_automation: Option<automation::Publication>,
    rack_plugins: Option<mapping::Publication>,
}

#[derive(Default)]
pub(crate) struct Catalog {
    entries: Vec<Entry>,
    pub(crate) automation: Option<automation::Publication>,
    rack_plugins: Option<mapping::Publication>,
}

impl Catalog {
    pub(crate) fn decode(snapshot: Option<&str>) -> Result<Self, &'static str> {
        let Some(snapshot) = snapshot else {
            return Ok(Self::default());
        };
        let invalid = "invalid shared plug-in catalog";
        let snapshot: SharedCatalog = serde_json::from_str(snapshot).map_err(|_| invalid)?;
        if !snapshot.plugin_project_edits {
            return Ok(Self {
                automation: snapshot.plugin_automation,
                ..Self::default()
            });
        }
        let entries = snapshot
            .plugins
            .ok_or(invalid)?
            .into_iter()
            .map(|row| {
                let mut fields = row.description.split(" | ");
                let name = fields
                    .next()
                    .filter(|name| !name.trim().is_empty())
                    .ok_or(invalid)?;
                let instrument = match fields.nth(1) {
                    Some("inst") if matches!(row.id, PluginId::Vst3(_)) => true,
                    Some("fx") => false,
                    _ => return Err(invalid),
                };
                Ok(Entry {
                    index: row.index,
                    id: row.id,
                    name: name.into(),
                    instrument,
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            entries,
            automation: snapshot.plugin_automation,
            rack_plugins: snapshot.rack_plugins,
        })
    }

    /// The plug-ins that the owner lets scripts place in this project.
    pub(crate) fn editable(&self) -> std::sync::Arc<[(PluginId, DeviceKind)]> {
        let kind = |entry: &Entry| match entry.instrument {
            true => DeviceKind::Instrument,
            false => DeviceKind::Audio,
        };
        self.entries
            .iter()
            .map(|entry| (entry.id, kind(entry)))
            .collect()
    }

    /// Whether every place that this catalog names was read at `stamp`.
    pub(crate) fn is_current(&self, stamp: ndms_session::Stamp) -> bool {
        let automation = self.automation.as_ref().map(|shared| shared.stamp);
        let rack_plugins = self.rack_plugins.as_ref().map(|shared| shared.stamp);
        [automation, rack_plugins]
            .into_iter()
            .flatten()
            .all(|shared| shared == stamp)
    }

    /// Open the shared plug-ins in the project's racks to macro mappings.
    pub(crate) fn mark_rack_plugins(&self, project: &mut ProjectView) {
        if let Some(shared) = &self.rack_plugins {
            shared.mark(project);
        }
    }

    pub(crate) fn current_automation(
        &self,
        stamp: ndms_session::Stamp,
    ) -> Option<&automation::Publication> {
        self.automation
            .as_ref()
            .filter(|publication| publication.stamp == stamp)
    }

    #[cfg(feature = "worker")]
    pub(crate) fn enables(&self, operation: &str) -> bool {
        if operation == "add_plugin_param_automation" {
            return self
                .automation
                .as_ref()
                .is_some_and(automation::Publication::has_effects);
        }
        let instrument = operation != "add_plugin_effect";
        self.entries
            .iter()
            .any(|entry| entry.instrument == instrument)
    }
}

#[derive(Clone, Copy)]
enum Target {
    Effect(u32),
    NewTrack,
    Instrument(u32),
}

#[derive(Clone, Copy)]
pub(crate) struct Action {
    target: Target,
    index: i32,
}

impl Action {
    pub(crate) fn from_edit(edit: &Edit) -> Option<Self> {
        let (target, index) = match *edit {
            Edit::AddPluginEffect {
                track_id,
                catalog_index,
            } => (Target::Effect(track_id), catalog_index),
            Edit::AddPluginInstrument { catalog_index } => (Target::NewTrack, catalog_index),
            Edit::SetTrackInstrumentPlugin {
                track_id,
                catalog_index,
            } => (Target::Instrument(track_id), catalog_index),
            _ => return None,
        };
        Some(Self { target, index })
    }

    #[cfg(feature = "worker")]
    pub(crate) fn unavailable_result(&self) -> Value {
        match self.target {
            Target::Effect(_) => json!(-1),
            Target::NewTrack => json!(0),
            Target::Instrument(_) => unreachable!("replacement requires a published index"),
        }
    }

    pub(crate) fn stage(
        self,
        catalog: &Catalog,
        project: &mut ProjectView,
        arrangement: &mut Arrangement,
        next_track: impl FnOnce() -> Option<u32>,
    ) -> Result<Option<Staged>, &'static str> {
        let instrument = !matches!(self.target, Target::Effect(_));
        let Some(entry) = catalog
            .entries
            .iter()
            .find(|entry| entry.index == self.index && entry.instrument == instrument)
        else {
            return if matches!(self.target, Target::Instrument(_)) {
                Err("unknown shared instrument plug-in index")
            } else {
                Ok(None)
            };
        };
        let mut node = json!({"pluginId":entry.id,"pluginName":entry.name,"bypassed":true});
        let destination = match self.target {
            Target::Effect(track) => {
                let Some(position) = project.tracks.iter().position(|row| row.id == track) else {
                    return Ok(None);
                };
                project.check_extra_device()?;
                let devices = project.tracks[position]
                    .audio_devices
                    .0
                    .as_mut()
                    .ok_or("audio device list exceeds the script snapshot limit")?;
                let index = devices.len();
                node["builtinKind"] = json!(-1);
                devices.push(Device::capture(&node, "builtinKind"));
                project.sidechains.append_hosted_effect(track, &node);
                Destination::Effect { track, index }
            }
            Target::NewTrack => {
                if project.tracks.len() >= MAX_TRACKS {
                    return Err("track creation exceeds its limit");
                }
                let track = next_track().ok_or("track creation exceeds its limit")?;
                project.add_track(track, TrackKind::Instrument, &entry.name, None);
                arrangement.add_track(track, TrackKind::Instrument);
                set_instrument_view(project, project.tracks.len() - 1, false)?;
                Destination::NewTrack(track)
            }
            Target::Instrument(track) => {
                let index = project
                    .tracks
                    .iter()
                    .position(|row| row.id == track && row.kind == "instrument")
                    .ok_or("plug-in replacement requires an instrument track")?;
                let replaces_existing = project.tracks[index].instrument_kind != -2;
                set_instrument_view(project, index, replaces_existing)?;
                Destination::Instrument(track)
            }
        };
        Ok(Some(Staged {
            destination,
            entry: entry.clone(),
        }))
    }
}

fn set_instrument_view(
    project: &mut ProjectView,
    index: usize,
    replaces_existing: bool,
) -> Result<(), &'static str> {
    let track = project.tracks[index].id;
    project
        .sidechains
        .set_hosted_instrument(track, replaces_existing)?;
    if replaces_existing {
        project.automation.remove_instrument_lanes(track);
    }
    project.clear_instrument_view(track);
    let row = &mut project.tracks[index];
    row.instrument_kind = -1;
    row.instrument_off = true;
    row.external_midi = Default::default();
    row.editable_instrument = false;
    row.groupable_instrument = true;
    row.parameter_instrument = None;
    Ok(())
}

enum Destination {
    Effect { track: u32, index: usize },
    NewTrack(u32),
    Instrument(u32),
}

pub(crate) struct Staged {
    destination: Destination,
    entry: Entry,
}

impl Staged {
    #[cfg(feature = "worker")]
    pub(crate) fn result(&self) -> Value {
        match self.destination {
            Destination::Effect { index, .. } => json!(index),
            Destination::NewTrack(track) => json!(track),
            Destination::Instrument(_) => Value::Null,
        }
    }

    pub(crate) fn append_commands(
        self,
        ids: &mut Vec<(u32, TrackId)>,
        reservation: Option<TrackReservation>,
        commands: &mut Vec<Command>,
    ) -> Result<(), ScriptError> {
        let Entry {
            id: plugin_id,
            name,
            ..
        } = self.entry;
        match self.destination {
            Destination::Effect { track, index } => {
                commands.push(Command::InsertNamedHostedPlugin {
                    track: resolve_track(ids, track)?,
                    index: Some(index),
                    plugin_id,
                    name,
                });
            }
            Destination::NewTrack(public_id) => {
                let reservation =
                    reservation.ok_or(ScriptError::Input("missing track reservation"))?;
                ids.push((public_id, reservation.id()));
                commands.push(Command::CreateReservedHostedInstrumentTrack {
                    reservation,
                    name,
                    plugin_id,
                });
            }
            Destination::Instrument(track) => {
                commands.push(Command::ReplaceNamedHostedInstrument {
                    track: resolve_track(ids, track)?,
                    plugin_id,
                    name,
                });
            }
        }
        Ok(())
    }
}

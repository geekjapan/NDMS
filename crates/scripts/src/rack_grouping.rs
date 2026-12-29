// SPDX-License-Identifier: AGPL-3.0-only
// Rack grouping contracts adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::{
    Command, DeviceKind, PluginId, RackEdit, TrackId,
    rack_layout::{
        Chain, ChainLayout, Child, GroupFamily, GroupPlan, Payload, RackAddress, RackKind,
        RackLayout, RackState, group_chain_name, group_effect_name, plan_runs, remap_group,
        remap_ungroup,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    ScriptError,
    effect_rack::InsertRack,
    project_view::{Device, DeviceChain, ProjectView, Track},
    rack::{self, RackChains},
    track_order,
    wire::Edit,
};

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Family {
    Audio,
    Midi,
    Instrument,
}

pub(crate) enum Grouping {
    Group {
        track_id: u32,
        midi: (i32, i32),
        instrument: bool,
        effects: (i32, i32),
        remote: bool,
    },
    Ungroup {
        track_id: u32,
        family: GroupFamily,
        index: usize,
        remote: bool,
    },
}

impl Grouping {
    fn track_id(&self) -> u32 {
        match *self {
            Self::Group { track_id, .. } | Self::Ungroup { track_id, .. } => track_id,
        }
    }

    /// `remote` is set for a run with plug-ins or Custom effects. The session checks each
    /// plug-in against `approved`, the ones that the owner lets scripts edit.
    pub(crate) fn command(
        self,
        ids: &[(u32, TrackId)],
        approved: impl FnOnce() -> std::sync::Arc<[(PluginId, DeviceKind)]>,
    ) -> Result<Command, ScriptError> {
        let track = |id| {
            (id != 0)
                .then(|| track_order::resolve_track(ids, id))
                .transpose()
        };
        Ok(match self {
            Self::Group {
                track_id,
                midi,
                instrument,
                effects,
                remote,
            } => Command::GroupDevices {
                track: track(track_id)?,
                midi,
                instrument,
                effects,
                approved: remote.then(approved),
            },
            Self::Ungroup {
                track_id,
                family,
                index,
                remote,
            } => Command::UngroupRack {
                track: track(track_id)?,
                family,
                index,
                approved: remote.then(approved),
            },
        })
    }
}

#[derive(Default, Deserialize, Serialize)]
pub(crate) struct Restoration {
    audio: Vec<Device>,
    midi: Vec<Device>,
    instrument: Option<Box<Device>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    drum_chains: Option<RackChains>,
    macros_dropped: bool,
}

/// Devices that only a remote grouping takes: plug-ins and Custom audio effects.
fn is_remote(device: &Device) -> bool {
    device.hosted || device.kind == CUSTOM_EFFECT
}

const CUSTOM_EFFECT: i32 = 28;

impl Restoration {
    fn is_remote(&self) -> bool {
        self.audio.iter().any(is_remote) || self.has_plugin()
    }

    fn has_plugin(&self) -> bool {
        let instrument = self.instrument.as_deref();
        self.audio
            .iter()
            .chain(instrument)
            .any(|device| device.hosted)
    }
}

pub(crate) struct RackBudget {
    pub(crate) reads: ndms_session::RackReadBudget,
    pub(crate) layout: usize,
    pub(crate) inserts: usize,
    macros: usize,
    devices: usize,
    parameters: usize,
    drum_rows: usize,
    drum_macros: usize,
}

impl Default for RackBudget {
    fn default() -> Self {
        Self {
            reads: ndms_session::RackReadBudget::default(),
            layout: crate::rack_reads::MAX_LAYOUT_BYTES,
            inserts: crate::effect_rack::MAX_RACK_SNAPSHOT_ITEMS,
            macros: crate::insert_macros::MAX_INSERT_MACRO_ITEMS,
            devices: 128,
            parameters: 1024,
            drum_rows: 256,
            drum_macros: 16 * 1024,
        }
    }
}

impl RackBudget {
    pub(crate) fn insert(
        &mut self,
        state: &RackState,
        row: &Value,
        id: Option<ndms_session::DeviceId>,
        family: DeviceKind,
    ) -> Option<InsertRack> {
        let mut rack = InsertRack::capture(
            state,
            id,
            family,
            &mut self.inserts,
            &mut self.layout,
            &mut self.macros,
        )?;
        rack.restoration = self.capture(state, row);
        Some(rack)
    }

    /// `row` is the rack's own row, which keeps what its chain cannot hold.
    pub(crate) fn capture(&mut self, rack: &RackState, row: &Value) -> Option<Restoration> {
        let [chain] = rack.chains.as_slice() else {
            return None;
        };
        let instrument = rack.kind == RackKind::Instrument;
        let hosted = |child: &Child| !child.plugin_id.is_empty();
        if rack.kind == RackKind::Audio
            && (!chain.midi.is_empty() || chain.instrument.kind >= 0 || hosted(&chain.instrument))
            || rack.kind == RackKind::Midi && !chain.effects.is_empty()
            || instrument && chain.instrument.kind < 0 && !hosted(&chain.instrument)
        {
            return None;
        }
        // Only a remote ungrouping gives the cards back.
        let remote = (chain.effects.iter())
            .any(|child| hosted(child) || child.kind == CUSTOM_EFFECT)
            || hosted(&chain.instrument);
        let row = if remote { row } else { &Value::Null };
        self.devices = self
            .devices
            .checked_sub(chain.effects.len() + chain.midi.len() + usize::from(instrument))?;
        let audio = chain
            .effects
            .iter()
            .enumerate()
            .map(|(slot, child)| self.device(DeviceKind::Audio, child, row, slot))
            .collect::<Option<_>>()?;
        let midi = chain
            .midi
            .iter()
            .enumerate()
            .map(|(slot, child)| self.device(DeviceKind::Midi, child, row, slot))
            .collect::<Option<_>>()?;
        let child = if instrument {
            let kind = DeviceKind::Instrument;
            Some(Box::new(self.device(kind, &chain.instrument, row, 0)?))
        } else {
            None
        };
        let drum_chains = if let Some(nested) = chain.instrument.payload.rack() {
            if !instrument || chain.instrument.kind != 4 {
                return None;
            }
            Some(RackChains::capture(
                nested,
                &mut self.drum_rows,
                &mut self.drum_macros,
            )?)
        } else {
            None
        };
        Some(Restoration {
            audio,
            midi,
            instrument: child,
            drum_chains,
            macros_dropped: !rack.mappings.is_empty(),
        })
    }

    fn device(
        &mut self,
        family: DeviceKind,
        child: &Child,
        rack: &Value,
        slot: usize,
    ) -> Option<Device> {
        let hosted = !child.plugin_id.is_empty();
        if hosted && family == DeviceKind::Midi
            || matches!(
                (family, child.kind),
                (DeviceKind::Audio, 5)
                    | (DeviceKind::Midi, 6)
                    | (DeviceKind::Instrument, 3 | 19 | 20)
            )
        {
            return None;
        }
        let kind_field = if family == DeviceKind::Audio {
            "builtinKind"
        } else {
            "kind"
        };
        let mut row = json!({kind_field: child.kind, "bypassed": child.bypassed});
        if hosted {
            row["pluginId"] = json!(child.plugin_id);
        }
        ndms_session::restore_grouped_card(rack, family, slot, &mut row);
        let mut device = Device::capture(&row, kind_field);
        if hosted {
            return Some(device);
        }
        if !child.params.is_empty() {
            row["params"] = json!(child.params);
        }
        if self.parameters != 0
            && let Some(values) = family.rack_child_parameters(child, &row)
            && let Some(left) = self.parameters.checked_sub(values.len())
        {
            self.parameters = left;
            device.parameters = Some(values);
        }
        device.capture_preset_tag(&row);
        Some(device)
    }
}

impl Edit {
    /// Whether the edit moves a plug-in into or out of a rack.
    pub(crate) fn regroups_plugin(&self, project: &ProjectView) -> bool {
        let track = |id| project.tracks.iter().find(|track| track.id == id);
        let effects = |id| match id {
            0 => project.master_devices.0.as_ref(),
            _ => track(id).and_then(|track| track.audio_devices.0.as_ref()),
        };
        match *self {
            Self::GroupDevices {
                track_id,
                with_instrument,
                fx_first,
                fx_count,
                ..
            } => {
                let first = usize::try_from(fx_first.unwrap_or(-1)).unwrap_or(usize::MAX);
                let count = usize::try_from(fx_count.unwrap_or(0)).unwrap_or(0);
                effects(track_id).is_some_and(|devices| {
                    (devices.iter().skip(first).take(count)).any(|device| device.hosted)
                }) || with_instrument == Some(true)
                    && track(track_id).is_some_and(Track::has_plugin_instrument)
            }
            Self::UngroupRack {
                track_id,
                chain,
                index,
            } => match chain {
                Family::Audio => effects(track_id)
                    .and_then(|devices| devices.get(usize::try_from(index.unwrap_or(0)).ok()?))
                    .and_then(|device| device.rack.as_ref()?.restoration.as_ref()),
                Family::Midi => None,
                Family::Instrument => project.instrument_restorations.get(&track_id),
            }
            .is_some_and(Restoration::has_plugin),
            _ => false,
        }
    }

    pub(crate) fn stage_rack_grouping(
        &self,
        project: &mut ProjectView,
    ) -> Result<Option<(Grouping, Value)>, &'static str> {
        let (operation, reply) = match *self {
            Self::GroupDevices {
                track_id,
                midi_first,
                midi_count,
                with_instrument,
                fx_first,
                fx_count,
            } => {
                let midi = (midi_first.unwrap_or(-1), midi_count.unwrap_or(0));
                let effects = (fx_first.unwrap_or(-1), fx_count.unwrap_or(0));
                let instrument = with_instrument.unwrap_or(false);
                let (reply, remote) = project.group_rack(track_id, midi, instrument, effects)?;
                (
                    Grouping::Group {
                        track_id,
                        midi,
                        instrument,
                        effects,
                        remote,
                    },
                    reply,
                )
            }
            Self::UngroupRack {
                track_id,
                chain,
                index,
            } => {
                let family = match chain {
                    Family::Audio => GroupFamily::Effect,
                    Family::Midi => GroupFamily::Midi,
                    Family::Instrument => GroupFamily::Instrument,
                };
                let index = if family == GroupFamily::Instrument {
                    0
                } else {
                    usize::try_from(index.unwrap_or(0)).map_err(|_| "invalid rack index")?
                };
                let (reply, remote) = project.ungroup_rack(track_id, family, index)?;
                (
                    Grouping::Ungroup {
                        track_id,
                        family,
                        index,
                        remote,
                    },
                    reply,
                )
            }
            _ => return Ok(None),
        };
        project.master_layout_changed |= operation.track_id() == 0;
        project.sidechains.after_grouping(operation.track_id());
        Ok(Some((operation, reply)))
    }
}

impl ProjectView {
    pub(crate) fn replace_rack_sample(&mut self, id: u32) {
        if let Some(child) = self
            .instrument_restorations
            .get_mut(&id)
            .and_then(|rack| rack.instrument.as_mut())
        {
            // Ungroup restores the new PCM, without the old loop program or sample receipt.
            child.parameters = None;
            self.sample_infos
                .insert(id, crate::sample_info::SampleSnapshot::Unavailable);
        }
    }

    fn group_rack(
        &mut self,
        id: u32,
        midi: (i32, i32),
        instrument: bool,
        effects: (i32, i32),
    ) -> Result<(Value, bool), &'static str> {
        let ranges = self.lane_ranges(id);
        let track = self.tracks.iter_mut().find(|track| track.id == id);
        let (plan, mut restoration, nested_layout) = if id == 0 {
            let fx = devices(&mut self.master_devices)?;
            let plan = plan_runs(midi, effects, instrument, false, 0, fx.len())
                .map_err(|_| "invalid or noncontiguous device run")?;
            let audio = take_run(
                fx,
                plan.effects.first,
                plan.effects.end(),
                DeviceKind::Audio,
            )?;
            (
                plan,
                Restoration {
                    audio,
                    ..Restoration::default()
                },
                None,
            )
        } else {
            let track = track.ok_or("unknown trackId")?;
            let fx = devices(&mut track.audio_devices)?;
            let midi_chain = devices(&mut track.midi_effects)?;
            let plan = plan_runs(
                midi,
                effects,
                instrument,
                track.kind == "instrument",
                midi_chain.len(),
                fx.len(),
            )
            .map_err(|_| "invalid or noncontiguous device run")?;
            let audio = take_run(
                fx,
                plan.effects.first,
                plan.effects.end(),
                DeviceKind::Audio,
            )?;
            let midi = take_run(
                midi_chain,
                plan.midi.first,
                plan.midi.end(),
                DeviceKind::Midi,
            )?;
            let mut restoration = Restoration {
                audio,
                midi,
                ..Restoration::default()
            };
            let nested_layout = if instrument {
                let hosted = track.has_plugin_instrument().then(|| Device {
                    hosted: true,
                    bypassed: track.instrument_off,
                    ..new_device(DeviceKind::Instrument, -1)
                });
                let device = (track.parameter_instrument.take())
                    .filter(|d| !d.hosted && !matches!(d.kind, 3 | 19 | 20))
                    .or(hosted)
                    .filter(|_| track.groupable_instrument)
                    .ok_or("instrument cannot be grouped")?;
                let layout = if device.kind == 4 {
                    let chains = self
                        .rack_chains
                        .remove(&id)
                        .ok_or("Drum Rack chains are unavailable")?;
                    restoration.drum_chains = Some(chains);
                    Some(Box::new(
                        self.rack_layouts
                            .remove(&id)
                            .ok_or("Drum Rack layout is unavailable")?,
                    ))
                } else {
                    None
                };
                restoration.instrument = Some(Box::new(device));
                layout
            } else {
                None
            };
            (plan, restoration, nested_layout)
        };
        let remote = restoration.is_remote();
        restoration.regroup(remote);
        let ProjectView {
            tracks,
            master_devices,
            ..
        } = self;
        let track = tracks.iter_mut().find(|track| track.id == id);
        let state = rack_for_group(plan, &restoration);
        let (rack_type, index) = match plan.family {
            GroupFamily::Instrument => {
                let track = track.ok_or("unknown trackId")?;
                let mut layout = RackLayout::from(&state);
                layout.chains[0].nested_drum = nested_layout;
                let mut chains =
                    RackChains::capture(&state, &mut { rack::MAX_PROJECT_CHAIN_ROWS }, &mut {
                        crate::instrument_macros::MAX_MACRO_SNAPSHOT_BYTES
                    })
                    .ok_or("rack chains exceed the script snapshot limit")?;
                if restoration.drum_chains.is_some() {
                    // shortcut: nested macro targets require their own authored state, enable when that snapshot is available.
                    chains.macros = None;
                }
                self.rack_chains.insert(id, chains);
                self.rack_layouts.insert(id, layout);
                self.racks.insert(id, rack::RackKind::Instrument);
                // Ungrouping recreates the PCM asset without its original preparation receipt.
                if let Some(sample) = self.sample_infos.get_mut(&id) {
                    *sample = crate::sample_info::SampleSnapshot::Unavailable;
                }
                self.instrument_restorations.insert(id, restoration);
                set_instrument(track, Some(new_device(DeviceKind::Instrument, 3)));
                self.rhythms.remove(&id);
                self.twins.remove(&id);
                ("instrument", -1)
            }
            GroupFamily::Effect | GroupFamily::Midi => {
                let (family, kind, chain, name) = match plan.family {
                    GroupFamily::Effect => (
                        DeviceKind::Audio,
                        5,
                        track.map_or(master_devices, |track| &mut track.audio_devices),
                        "audio",
                    ),
                    GroupFamily::Midi => (
                        DeviceKind::Midi,
                        6,
                        &mut track.ok_or("unknown trackId")?.midi_effects,
                        "midi",
                    ),
                    GroupFamily::Instrument => unreachable!(),
                };
                let mut rack = InsertRack::capture(
                    &state,
                    None,
                    family,
                    &mut { crate::effect_rack::MAX_RACK_SNAPSHOT_ITEMS },
                    &mut { crate::rack_reads::MAX_LAYOUT_BYTES },
                    &mut { crate::insert_macros::MAX_INSERT_MACRO_ITEMS },
                )
                .ok_or("rack chains exceed the script snapshot limit")?;
                rack.restoration = Some(restoration);
                devices(chain)?.insert(
                    plan.index,
                    Device {
                        rack: Some(rack),
                        ..new_device(family, kind)
                    },
                );
                (name, plan.index as i32)
            }
        };
        let host = RackAddress::flat(plan.family, plan.index);
        self.automation.remap_rack_grouping(id, &ranges, |address| {
            remap_group(address, host, instrument, plan.midi, plan.effects)
        });
        Ok((json!({"rackType":rack_type,"index":index}), remote))
    }

    fn ungroup_rack(
        &mut self,
        id: u32,
        family: GroupFamily,
        index: usize,
    ) -> Result<(Value, bool), &'static str> {
        let track = self.tracks.iter_mut().find(|track| track.id == id);
        let (restoration, mix, dropped, midi_start) = match family {
            GroupFamily::Instrument => {
                let track = track.ok_or("unknown trackId")?;
                if self.racks.get(&id) != Some(&rack::RackKind::Instrument) {
                    return Err("expected an Instrument Rack");
                }
                let mix = self
                    .rack_layouts
                    .remove(&id)
                    .ok_or("rack layout is unavailable")?;
                let controls = self
                    .rack_chains
                    .remove(&id)
                    .and_then(|chains| chains.macros);
                let restoration = self.instrument_restorations.remove(&id);
                let dropped = controls.as_ref().map(|controls| controls.has_mappings());
                self.racks.remove(&id);
                let midi_start = devices(&mut track.midi_effects)?.len();
                (restoration, mix, dropped, midi_start)
            }
            GroupFamily::Effect | GroupFamily::Midi => {
                let chain = match (track, family) {
                    (None, GroupFamily::Effect) if id == 0 => &mut self.master_devices,
                    (Some(track), GroupFamily::Effect) => &mut track.audio_devices,
                    (Some(track), GroupFamily::Midi) => &mut track.midi_effects,
                    _ => return Err("unknown rack target"),
                };
                let device = devices(chain)?.get_mut(index).ok_or("unknown rack index")?;
                let rack = device
                    .rack
                    .take()
                    .ok_or("expected a built-in insert rack")?;
                let mix = rack.layout.ok_or("rack layout is unavailable")?;
                let dropped = rack.controls.map(|controls| controls.has_mappings());
                (rack.restoration, mix, dropped, index)
            }
        };
        let [chain] = mix.chains.as_slice() else {
            return Err("only a rack with one chain can be ungrouped");
        };
        let remote = restoration.as_ref().is_some_and(Restoration::is_remote);
        let Restoration {
            audio,
            midi,
            instrument,
            drum_chains,
            macros_dropped,
        } = restoration.ok_or(
            "rack children are unavailable after a rack edit or exceed the script snapshot limit",
        )?;
        let macros_dropped = dropped.unwrap_or(macros_dropped);
        let (audio_count, midi_count) = (audio.len(), midi.len());
        let device_count = self
            .tracks
            .iter()
            .flat_map(|track| [&track.audio_devices, &track.midi_effects])
            .chain([&self.master_devices])
            .filter_map(|chain| chain.0.as_ref())
            .map(Vec::len)
            .sum::<usize>();
        if device_count + audio_count + midi_count
            > crate::project_view::MAX_DEVICES + usize::from(family != GroupFamily::Instrument)
        {
            return Err("device list exceeds the script snapshot limit");
        }
        let track = self.tracks.iter_mut().find(|track| track.id == id);
        match family {
            GroupFamily::Effect => {
                let chain =
                    track.map_or(&mut self.master_devices, |track| &mut track.audio_devices);
                devices(chain)?.splice(index..=index, audio);
            }
            GroupFamily::Midi => {
                let track = track.ok_or("unknown trackId")?;
                devices(&mut track.midi_effects)?.splice(index..=index, midi);
            }
            GroupFamily::Instrument => {
                let track = track.ok_or("unknown trackId")?;
                devices(&mut track.audio_devices)?.splice(..0, audio);
                devices(&mut track.midi_effects)?.extend(midi);
                set_instrument(track, instrument.map(|instrument| *instrument));
                self.rhythms.remove(&id);
                self.twins.remove(&id);
                if let (Some(drum), Some(layout)) = (drum_chains, chain.nested_drum.as_deref()) {
                    self.racks.insert(id, rack::RackKind::Drum);
                    self.rack_chains.insert(id, drum);
                    self.rack_layouts.insert(id, layout.clone());
                }
            }
        }
        let chain_mix_dropped = nondefault_mix(chain);
        let restored = audio_count + midi_count + usize::from(family == GroupFamily::Instrument);
        let host = RackAddress::flat(family, index);
        self.automation.remap_rack_grouping(id, &[], |address| {
            remap_ungroup(address, host, midi_start, audio_count, midi_count)
        });
        let reply = json!({"restored":restored,"macrosDropped":macros_dropped,"chainMixDropped":chain_mix_dropped});
        Ok((reply, remote))
    }
}

fn devices(chain: &mut DeviceChain) -> Result<&mut Vec<Device>, &'static str> {
    chain
        .0
        .as_mut()
        .ok_or("device list exceeds the script snapshot limit")
}

fn new_device(family: DeviceKind, kind: i32) -> Device {
    Device {
        id: None,
        kind,
        hosted: false,
        name: None,
        bypassed: false,
        parameters: family.builtin_parameter_defaults(kind),
        preset_tag: None,
        rack: None,
    }
}

fn take_run(
    devices: &mut Vec<Device>,
    start: usize,
    end: usize,
    family: DeviceKind,
) -> Result<Vec<Device>, &'static str> {
    // Nota's rules (EngineRackGrouping.cpp:290-304): no rack, and no Custom MIDI effect.
    if devices[start..end].iter().any(|device| match family {
        DeviceKind::Audio => device.kind == 5,
        DeviceKind::Midi => device.hosted || !(0..=5).contains(&device.kind),
        DeviceKind::Instrument => unreachable!(),
    }) {
        return Err("a rack or a Custom MIDI effect cannot be grouped in this run");
    }
    Ok(devices.drain(start..end).collect())
}

impl Restoration {
    /// What the devices keep on their way through a rack. A remote grouping saves the cards.
    fn regroup(&mut self, remote: bool) {
        let instrument = self.instrument.as_deref_mut();
        for (device, family) in (self.audio.iter_mut().map(|d| (d, DeviceKind::Audio)))
            .chain(self.midi.iter_mut().map(|d| (d, DeviceKind::Midi)))
            .chain(instrument.map(|d| (d, DeviceKind::Instrument)))
        {
            regroup(device, family, remote);
        }
    }
}

fn regroup(device: &mut Device, family: DeviceKind, remote: bool) {
    device.id = None;
    if !device.hosted {
        device.name = None;
    }
    if !remote {
        device.preset_tag = None;
    }
    if family == DeviceKind::Instrument && device.kind == 1 {
        device.parameters = None;
    }
    if family == DeviceKind::Audio
        && let Some(parameters) = &mut device.parameters
    {
        for value in parameters {
            *value = f64::from(*value as f32);
        }
    }
}

fn set_instrument(track: &mut Track, instrument: Option<Device>) {
    // A regrouped plug-in is a new device, as a script sees it after an insertion.
    track.hosted_instrument = None;
    let hosted = instrument.as_ref().is_some_and(|device| device.hosted);
    track.instrument_kind = instrument.as_ref().map_or(-1, |d| d.kind);
    track.instrument_off = instrument.as_ref().is_some_and(|d| d.bypassed);
    track.editable_instrument = instrument.is_some() && !hosted;
    track.groupable_instrument = instrument
        .as_ref()
        .is_some_and(|d| !matches!(d.kind, 3 | 19 | 20));
    track.parameter_instrument = instrument.filter(|_| !hosted);
}

fn rack_for_group(plan: GroupPlan, restoration: &Restoration) -> RackState {
    let child = |device: &Device| Child {
        kind: device.kind,
        // A grouped Custom effect waits bypassed for its approval in the rack.
        bypassed: device.bypassed || device.kind == CUSTOM_EFFECT,
        // The view shows no plug-in's id. This only marks the place as one.
        plugin_id: device.hosted.then(|| "plug-in".into()).unwrap_or_default(),
        ..Child::default()
    };
    let mut rack = RackState::empty(plan.kind);
    let mut chain = Chain {
        midi: restoration.midi.iter().map(child).collect(),
        effects: restoration.audio.iter().map(child).collect(),
        ..Chain::default()
    };
    if let Some(instrument) = &restoration.instrument {
        chain.instrument = child(instrument);
        if instrument.kind == 4 {
            chain.instrument.payload = Payload::Rack(Box::new(RackState::empty(RackKind::Drum)));
        }
    } else if let Some(device) = restoration
        .audio
        .first()
        .or_else(|| restoration.midi.first())
    {
        chain.name = match plan.family {
            GroupFamily::Effect => group_effect_name(device.kind, device.name.as_deref()),
            family => group_chain_name(family, device.kind),
        }
        .into();
    }
    rack.chains.push(chain);
    rack
}

fn nondefault_mix(chain: &ChainLayout) -> bool {
    !((chain.gain - 1.).abs() < 1e-6
        && chain.pan.abs() < 1e-6
        && !chain.mute
        && !chain.solo
        && chain.key == [0, 127]
        && chain.velocity == [0, 127]
        && chain.transpose == 0
        && (chain.velocity_scale - 1.).abs() < 1e-6
        && chain.select == [0, 127])
}

pub(crate) fn observe_rack_edit(restoration: &mut Option<Restoration>, edit: &RackEdit) {
    match *edit {
        RackEdit::DuplicateChain { .. }
        | RackEdit::RemoveChain { .. }
        | RackEdit::AddChild { .. }
        | RackEdit::RemoveChild { .. }
        | RackEdit::MoveChild { .. }
        | RackEdit::SetChainInstrument { .. } => *restoration = None,
        RackEdit::SetChildBypass {
            chain: 0,
            kind: DeviceKind::Midi,
            slot,
            bypassed,
        } => {
            if let Some(child) = restoration
                .as_mut()
                .and_then(|rack| rack.midi.get_mut(slot))
            {
                child.bypassed = bypassed;
            }
        }
        _ => {}
    }
}

pub(crate) fn after_macro_target(restoration: &mut Option<Restoration>, device: i32) {
    if matches!(device, -1 | 0.. | ..=ndms_session::rack_layout::MIDI_BASE) {
        *restoration = None;
    }
}

pub(crate) fn capture_master(
    session: &ndms_session::ProjectSession,
    chain: &mut DeviceChain,
    budget: &mut RackBudget,
) {
    let rows = &session.document().manifest()["master"]["devices"];
    for (index, device) in chain.0.iter_mut().flatten().enumerate() {
        if device.hosted || device.kind != 5 || budget.inserts == 0 {
            continue;
        }
        let reference = match &rows[index]["state"] {
            Value::Null => None,
            reference => {
                let Some(reference) = reference.as_str() else {
                    continue;
                };
                Some(reference)
            }
        };
        let Ok(state) = budget
            .reads
            .read(session.document(), RackKind::Audio, reference)
        else {
            continue;
        };
        device.rack = budget.insert(&state, &rows[index], None, DeviceKind::Audio);
    }
}

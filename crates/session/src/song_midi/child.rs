// SPDX-License-Identifier: AGPL-3.0-only
// Addresses inside a device follow Nota MidiLearn.cs MidiTargetKind at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeMap;

use ndms_plugins::PluginId;
use ndms_project::ProjectDocument;
use ndms_racks::{Child, RackKind, RackState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    DeviceKind, RhythmFx, SessionError, device, identity::DevicePosition, launch_mapping::row_index,
};

const SLOTS: usize = 1024;
const INSTRUMENT: i32 = -1;
const MIDI_BASE: i32 = -1000;
// They run a program, so a row of NDMS adds its binding as NdmsCustom.
const CUSTOM_INSTRUMENT: i32 = 20;
const CUSTOM_EFFECT: i32 = 28;
const CUSTOM_MIDI_EFFECT: i32 = 7;

/// A level or a parameter inside a rack or a Rhythm voice.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum ChildMidiTarget {
    RackVolume,
    Macro {
        index: usize,
    },
    ChainGain {
        chain: usize,
    },
    /// An audio effect, or a MIDI effect when the rack is a MIDI Effect Rack.
    /// `outer` is the chain that holds a nested Drum Rack.
    Effect {
        outer: Option<usize>,
        chain: usize,
        slot: usize,
        parameter: usize,
    },
    Instrument {
        outer: Option<usize>,
        chain: usize,
        parameter: usize,
    },
    VoiceEffect {
        voice: usize,
        slot: usize,
        parameter: usize,
    },
}

pub(super) struct Address {
    pub kind: i64,
    pub device: i64,
    pub parameter: i64,
    pub sub: i64,
}

impl ChildMidiTarget {
    pub(super) fn address(self, host: i32) -> Option<Address> {
        let place = |device: usize| i64::try_from(device).ok();
        let (kind, device, parameter, sub) = match self {
            Self::RackVolume => (11, i64::from(host), None, None),
            // A macro is a plug-in parameter of its rack (RackCardView.cs, `MacroCell`).
            Self::Macro { index } => (1, i64::from(host), Some(index), None),
            Self::ChainGain { chain } => (12, i64::from(host), Some(chain), None),
            Self::Effect {
                outer,
                chain,
                slot,
                parameter,
            } => {
                if slot >= SLOTS {
                    return None;
                }
                let sub = chain.checked_mul(SLOTS)?.checked_add(slot)?;
                match outer {
                    None => (23, i64::from(host), Some(parameter), Some(sub)),
                    Some(outer) if host == INSTRUMENT => {
                        (27, place(outer)?, Some(parameter), Some(sub))
                    }
                    Some(_) => return None,
                }
            }
            Self::Instrument {
                outer,
                chain,
                parameter,
            } => match outer {
                None => (24, i64::from(host), Some(parameter), Some(chain)),
                Some(outer) if host == INSTRUMENT => {
                    (29, place(outer)?, Some(parameter), Some(chain))
                }
                Some(_) => return None,
            },
            Self::VoiceEffect {
                voice,
                slot,
                parameter,
            } if host == INSTRUMENT => (28, place(voice)?, Some(parameter), Some(slot)),
            Self::VoiceEffect { .. } => return None,
        };
        // Nota reads every field as a 32-bit integer.
        let number = |value: Option<usize>| {
            value.map_or(Some(-1), |value| i32::try_from(value).ok().map(i64::from))
        };
        Some(Address {
            kind,
            device,
            parameter: number(parameter)?,
            sub: number(sub)?,
        })
    }

    fn read(row: &Value) -> Option<(i32, Self)> {
        let device = || i32::try_from(row["DeviceIndex"].as_i64()?).ok();
        let holder = || row_index(row, "DeviceIndex");
        let parameter = || row_index(row, "ParamIndex");
        let sub = || row_index(row, "Sub");
        let effect = |outer| {
            Some(Self::Effect {
                outer,
                chain: sub()? / SLOTS,
                slot: sub()? % SLOTS,
                parameter: parameter()?,
            })
        };
        let instrument = |outer| {
            Some(Self::Instrument {
                outer,
                chain: sub()?,
                parameter: parameter()?,
            })
        };
        Some(match row["Kind"].as_u64()? {
            1 => (
                device()?,
                Self::Macro {
                    index: parameter()?,
                },
            ),
            11 => (device()?, Self::RackVolume),
            12 => (
                device()?,
                Self::ChainGain {
                    chain: parameter()?,
                },
            ),
            23 => (device()?, effect(None)?),
            24 => (device()?, instrument(None)?),
            27 => (INSTRUMENT, effect(Some(holder()?))?),
            28 => (
                INSTRUMENT,
                Self::VoiceEffect {
                    voice: holder()?,
                    slot: sub()?,
                    parameter: parameter()?,
                },
            ),
            29 => (INSTRUMENT, instrument(Some(holder()?))?),
            _ => return None,
        })
    }
}

fn host_position(track: usize, host: i32) -> Option<DevicePosition> {
    let (kind, index) = match host {
        INSTRUMENT => (DeviceKind::Instrument, 0),
        0.. => (DeviceKind::Audio, host as usize),
        // Nested Drum Racks take the addresses below these.
        -99_999..=MIDI_BASE => (DeviceKind::Midi, (MIDI_BASE - host) as usize),
        _ => return None,
    };
    Some(DevicePosition { track, kind, index })
}

pub(super) fn position(row: &Value) -> Option<(DevicePosition, ChildMidiTarget)> {
    let (host, target) = ChildMidiTarget::read(row)?;
    Some((host_position(row_index(row, "TrackIndex")?, host)?, target))
}

/// Reads each rack and voice once for all the rows that point into it.
#[derive(Default)]
pub(super) struct Hosts {
    racks: BTreeMap<(usize, i32), Option<RackState>>,
    voices: BTreeMap<(usize, usize), Vec<RhythmFx>>,
}

/// The device a target controls. A level has none.
#[derive(Clone, Copy, Default)]
pub(super) struct Leaf {
    pub code: Option<i64>,
    pub custom: bool,
    pub plugin: Option<PluginId>,
}

impl Leaf {
    fn builtin(code: i64) -> Self {
        Self {
            code: Some(code),
            ..Self::default()
        }
    }
}

impl Hosts {
    pub(super) fn leaf(
        &mut self,
        document: &ProjectDocument,
        manifest: &Value,
        position: DevicePosition,
        target: ChildMidiTarget,
    ) -> Option<Leaf> {
        let node = device::node(manifest, position);
        if let ChildMidiTarget::VoiceEffect { voice, slot, .. } = target {
            if position.kind != DeviceKind::Instrument || node["kind"] != 12 {
                return None;
            }
            let effects = self
                .voices
                .entry((position.track, voice))
                .or_insert_with(|| {
                    u8::try_from(voice)
                        .ok()
                        .and_then(|voice| device::rhythm::read_fx(document, node, voice).ok())
                        .unwrap_or_default()
                });
            return Some(Leaf::builtin(i64::from(effects.get(slot)?.kind)));
        }
        let host = crate::rack_edit::host(position).ok()?;
        let rack = self
            .racks
            .entry((position.track, host))
            .or_insert_with(|| crate::rack_edit::read_at(document, node, position).ok())
            .as_ref()?;
        match target {
            ChildMidiTarget::RackVolume => (rack.kind != RackKind::Midi).then(Leaf::default),
            ChildMidiTarget::Macro { index } => {
                let code = device::code(node, position.kind).ok().map(i64::from);
                (index < rack.macro_values.len()).then_some(Leaf {
                    code,
                    ..Leaf::default()
                })
            }
            ChildMidiTarget::ChainGain { chain } => {
                (rack.kind != RackKind::Midi && chain < rack.chains.len()).then(Leaf::default)
            }
            ChildMidiTarget::Effect {
                outer, chain, slot, ..
            } => {
                let rack = nested(rack, outer)?;
                let chain = rack.chains.get(chain)?;
                let (children, custom) = if rack.kind == RackKind::Midi {
                    (&chain.midi, CUSTOM_MIDI_EFFECT)
                } else {
                    (&chain.effects, CUSTOM_EFFECT)
                };
                leaf(children.get(slot)?, custom)
            }
            ChildMidiTarget::Instrument { outer, chain, .. } => {
                let rack = nested(rack, outer)?;
                if !matches!(rack.kind, RackKind::Instrument | RackKind::Drum) {
                    return None;
                }
                leaf(&rack.chains.get(chain)?.instrument, CUSTOM_INSTRUMENT)
            }
            ChildMidiTarget::VoiceEffect { .. } => None,
        }
    }
}

/// A row of kind 1 is a macro on a rack, and a control of its own on any other instrument.
pub(super) fn is_rack(node: &Value, kind: DeviceKind) -> bool {
    let racks: &[i32] = match kind {
        DeviceKind::Instrument => &[3, 4],
        DeviceKind::Audio => &[5],
        DeviceKind::Midi => &[6],
    };
    device::code(node, kind).is_ok_and(|code| racks.contains(&code))
}

fn nested(rack: &RackState, outer: Option<usize>) -> Option<&RackState> {
    match outer {
        None => Some(rack),
        Some(outer) if rack.kind == RackKind::Instrument => rack
            .chains
            .get(outer)?
            .instrument
            .payload
            .rack()
            .filter(|rack| rack.kind == RackKind::Drum),
        Some(_) => None,
    }
}

fn leaf(child: &Child, custom: i32) -> Option<Leaf> {
    if !child.plugin_id.is_empty() {
        return Some(Leaf {
            plugin: Some(child.plugin_id.parse().ok()?),
            ..Leaf::default()
        });
    }
    (child.kind >= 0 && child.payload.rack().is_none()).then(|| Leaf {
        custom: child.kind == custom,
        ..Leaf::builtin(child.kind.into())
    })
}

/// Which children of one rack an edit moved.
pub(crate) struct RackScope {
    pub track: usize,
    pub host: i32,
    /// The chain that holds the edited rack, when it is a nested Drum Rack.
    pub outer: Option<usize>,
}

impl RackScope {
    /// The part of a target that belongs to this rack, with its chain.
    fn chain(&self, target: ChildMidiTarget) -> Option<usize> {
        let (outer, chain) = match target {
            ChildMidiTarget::RackVolume
            | ChildMidiTarget::Macro { .. }
            | ChildMidiTarget::VoiceEffect { .. } => return None,
            ChildMidiTarget::ChainGain { chain } => (None, chain),
            ChildMidiTarget::Effect { outer, chain, .. }
            | ChildMidiTarget::Instrument { outer, chain, .. } => (outer, chain),
        };
        match self.outer {
            None => Some(outer.unwrap_or(chain)),
            Some(_) => (self.outer == outer).then_some(chain),
        }
    }

    fn set_chain(&self, target: &mut ChildMidiTarget, new: usize) {
        match target {
            ChildMidiTarget::RackVolume
            | ChildMidiTarget::Macro { .. }
            | ChildMidiTarget::VoiceEffect { .. } => {}
            ChildMidiTarget::ChainGain { chain } => *chain = new,
            ChildMidiTarget::Effect { outer, chain, .. }
            | ChildMidiTarget::Instrument { outer, chain, .. } => match outer {
                Some(outer) if self.outer.is_none() => *outer = new,
                _ => *chain = new,
            },
        }
    }

    pub(crate) fn remap_chains(
        &self,
        document: &mut ProjectDocument,
        old_to_new: &[Option<usize>],
    ) -> Result<(), SessionError> {
        self.update(document, |target| {
            let Some(old) = self.chain(*target) else {
                return true;
            };
            let Some(Some(new)) = old_to_new.get(old) else {
                return false;
            };
            self.set_chain(target, *new);
            true
        })
    }

    /// Moves the effects of this rack. `None` removes the rows of a deleted one.
    pub(crate) fn remap_effects(
        &self,
        document: &mut ProjectDocument,
        moved: impl Fn(usize, usize) -> Option<(usize, usize)>,
    ) -> Result<(), SessionError> {
        self.update(document, |target| {
            let ChildMidiTarget::Effect {
                outer, chain, slot, ..
            } = target
            else {
                return true;
            };
            if *outer != self.outer {
                return true;
            }
            let Some((new_chain, new_slot)) = moved(*chain, *slot) else {
                return false;
            };
            (*chain, *slot) = (new_chain, new_slot);
            true
        })
    }

    pub(crate) fn clear_instrument(
        &self,
        document: &mut ProjectDocument,
        chain: usize,
    ) -> Result<(), SessionError> {
        self.update(document, |target| match *target {
            // A nested Drum Rack leaves with the instrument that held it.
            ChildMidiTarget::Effect {
                outer: Some(outer), ..
            }
            | ChildMidiTarget::Instrument {
                outer: Some(outer), ..
            } if self.outer.is_none() => outer != chain,
            ChildMidiTarget::Instrument {
                outer, chain: at, ..
            } => (outer, at) != (self.outer, chain),
            _ => true,
        })
    }

    fn update(
        &self,
        document: &mut ProjectDocument,
        keep: impl FnMut(&mut ChildMidiTarget) -> bool,
    ) -> Result<(), SessionError> {
        update(document, self.track, self.host, keep)
    }
}

/// Moves the rows of a Rhythm voice's effects after one of them left.
pub(crate) fn remove_voice_effect(
    document: &mut ProjectDocument,
    track: usize,
    from: usize,
    removed: usize,
) -> Result<(), SessionError> {
    update(document, track, INSTRUMENT, |target| {
        let ChildMidiTarget::VoiceEffect { voice, slot, .. } = target else {
            return true;
        };
        if *voice == from {
            if *slot == removed {
                return false;
            }
            *slot -= usize::from(*slot > removed);
        }
        true
    })
}

fn update(
    document: &mut ProjectDocument,
    track: usize,
    host: i32,
    mut keep: impl FnMut(&mut ChildMidiTarget) -> bool,
) -> Result<(), SessionError> {
    let read = |row: &Value| {
        (row_index(row, "TrackIndex") == Some(track))
            .then(|| ChildMidiTarget::read(row))
            .flatten()
            .filter(|(at, _)| *at == host)
            .map(|(_, target)| target)
    };
    if !document
        .midi_map_rows()
        .iter()
        .any(|row| read(row).is_some())
    {
        return Ok(());
    }
    crate::launch_mapping::editable(document)?.retain_mut(|row| {
        let Some(mut target) = read(row) else {
            return true;
        };
        if !keep(&mut target) {
            return false;
        }
        if let Some(address) = target.address(host) {
            address.write(row);
        }
        true
    });
    Ok(())
}

impl Address {
    pub(super) fn write(&self, row: &mut Value) {
        row["Kind"] = json!(self.kind);
        row["DeviceIndex"] = json!(self.device);
        row["ParamIndex"] = json!(self.parameter);
        if self.sub >= 0 {
            row["Sub"] = json!(self.sub);
        }
    }
}

/// Follows a rack or Rhythm to its new slot.
pub(super) fn move_host(row: &mut Value, host: i32) -> bool {
    let Some((_, target)) = ChildMidiTarget::read(row) else {
        return false;
    };
    if let Some(address) = target.address(host) {
        address.write(row);
    }
    true
}

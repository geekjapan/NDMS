// SPDX-License-Identifier: AGPL-3.0-only
// Rack readback fields adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use serde::{Deserialize, Serialize};

pub use ndms_racks::{
    Chain, Child, Payload, RackKind, RackState,
    grouping::{
        DRUM_BASE, Family as GroupFamily, GroupPlan, MIDI_BASE, can_group_instrument,
        group_chain_name, group_effect_name,
        paths::{Address as RackAddress, automation_address, set_automation_address},
        plan_runs, remap_group, remap_ungroup,
    },
};

pub fn instrument_supports_mpe(document: &ndms_project::ProjectDocument, track: usize) -> bool {
    fn builtin(kind: i64) -> bool {
        matches!(kind, 0 | 1 | 2 | 5 | 6 | 9 | 14 | 16 | 17 | 18 | 19 | 20)
    }

    fn any_chain(rack: &RackState) -> bool {
        rack.chains.iter().any(|chain| {
            let child = &chain.instrument;
            builtin(i64::from(child.kind)) || child.payload.rack().is_some_and(any_chain)
        })
    }

    let instrument = &document.manifest()["tracks"][track]["instrument"];
    match instrument["kind"].as_i64() {
        Some(3 | 4) => {
            let position = crate::identity::DevicePosition {
                track,
                kind: crate::DeviceKind::Instrument,
                index: 0,
            };
            crate::rack_edit::read_at(document, instrument, position)
                .as_ref()
                .is_ok_and(any_chain)
        }
        Some(kind) => builtin(kind),
        None => false,
    }
}

/// A detached rack layout containing only readback metadata.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RackLayout {
    pub volume: f32,
    pub mono: bool,
    pub glide: f32,
    pub mode: i32,
    pub dry_wet: f32,
    pub selector: f32,
    pub merge: bool,
    pub thru: bool,
    pub chains: Vec<ChainLayout>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChainLayout {
    pub name: String,
    pub instrument_kind: i32,
    pub nested_drum: Option<Box<RackLayout>>,
    pub trigger: i32,
    pub gain: f32,
    pub pan: f32,
    pub mute: bool,
    pub solo: bool,
    pub audio_count: usize,
    pub key: [i32; 2],
    pub velocity: [i32; 2],
    pub select: [i32; 2],
    pub transpose: i32,
    pub velocity_scale: f32,
    pub midi_devices: Vec<MidiDeviceLayout>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MidiDeviceLayout {
    pub kind: i32,
    pub bypassed: bool,
}

impl From<&RackState> for RackLayout {
    fn from(rack: &RackState) -> Self {
        Self {
            volume: rack.volume,
            mono: rack.kind == RackKind::Instrument && rack.mono,
            glide: if rack.kind == RackKind::Instrument {
                rack.glide
            } else {
                0.
            },
            mode: rack.mode,
            dry_wet: rack.dry_wet,
            selector: rack.selector,
            merge: rack.merge,
            thru: rack.thru,
            chains: rack.chains.iter().map(ChainLayout::from).collect(),
        }
    }
}

impl RackLayout {
    /// Replace the names that a file on this device gave to a chain. MCP and scripts read
    /// the numbered label instead.
    pub fn hide_local_names(&mut self, manifest: &serde_json::Value) {
        for chain in &mut self.chains {
            if let Some(label) = shared_label(manifest, &chain.name, chain.trigger) {
                chain.name = label;
            }
            if let Some(nested) = &mut chain.nested_drum {
                nested.hide_local_names(manifest);
            }
        }
    }
}

/// The same for a rack that leaves the song, as a preset does.
pub(crate) fn share_names(rack: &mut RackState, manifest: &serde_json::Value) {
    for chain in &mut rack.chains {
        if let Some(label) = shared_label(manifest, &chain.name, chain.trigger) {
            chain.name = label;
        }
        if let Payload::Rack(nested) = &mut chain.instrument.payload {
            share_names(nested, manifest);
        }
    }
}

/// The label that stands in for a chain name taken from a file on this device.
pub fn shared_label(manifest: &serde_json::Value, name: &str, trigger: i32) -> Option<String> {
    ndms_project::is_local_name(manifest, name).then(|| sample_label(trigger))
}

/// Pads count from the first one, so that two pads read apart.
pub fn sample_label(trigger: i32) -> String {
    const FIRST_PAD: i32 = 36;
    let ordinal = if (FIRST_PAD..128).contains(&trigger) {
        trigger - FIRST_PAD + 1
    } else {
        1
    };
    format!("Sample {ordinal}")
}

impl From<&Chain> for ChainLayout {
    fn from(chain: &Chain) -> Self {
        Self {
            name: chain.name.clone(),
            instrument_kind: chain.instrument_kind(),
            nested_drum: chain
                .instrument
                .payload
                .rack()
                .filter(|rack| chain.instrument.kind == 4 && rack.kind == RackKind::Drum)
                .map(|rack| Box::new(RackLayout::from(rack))),
            trigger: chain.trigger,
            gain: chain.gain,
            pan: chain.pan,
            mute: chain.mute,
            solo: chain.solo,
            audio_count: chain.effects.len(),
            key: chain.key,
            velocity: chain.velocity,
            select: chain.select,
            transpose: chain.transpose,
            velocity_scale: chain.velocity_scale,
            midi_devices: chain
                .midi
                .iter()
                .map(|device| MidiDeviceLayout {
                    kind: device.kind,
                    bypassed: device.bypassed,
                })
                .collect(),
        }
    }
}

impl Default for ChainLayout {
    fn default() -> Self {
        Self::from(&Chain::default())
    }
}

impl RackLayout {
    pub fn empty(kind: RackKind) -> Self {
        Self::from(&RackState::empty(kind))
    }

    pub fn nested(&self, chain: usize) -> Option<&Self> {
        self.chains.get(chain)?.nested_drum.as_deref()
    }

    pub fn apply_macro_target(&mut self, chain: i32, device: i32, parameter: i32, value: f32) {
        match (device, parameter) {
            (-3, 0) => self.selector = value.clamp(0., 1.),
            (-2, 0 | 1) => {
                if let Some(chain) = self.chains.get_mut(chain as usize) {
                    if parameter == 0 {
                        chain.gain = value.clamp(0., 4.);
                    } else {
                        chain.pan = value.clamp(-1., 1.);
                    }
                }
            }
            _ => (),
        }
    }
}

impl crate::DeviceKind {
    /// Capture flattened child controls without saving a temporary device state file.
    pub fn rack_child_parameters(self, child: &Child, row: &serde_json::Value) -> Option<Vec<f64>> {
        if self == Self::Midi && child.payload.bytes().is_some_and(|bytes| !bytes.is_empty()) {
            return None;
        }
        if self != Self::Instrument {
            return self.builtin_parameter_values(&ndms_project::ProjectDocument::new(), row);
        }
        if matches!(child.kind, 1 | 4) {
            return None;
        }
        let bytes = child.payload.bytes()?;
        if bytes.len() > 256 * 1024 {
            return None;
        }
        ndms_instruments::parameter_values(child.kind, (!bytes.is_empty()).then_some(bytes))
            .ok()
            .map(|values| values.into_iter().map(f64::from).collect())
    }
}

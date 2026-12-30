// SPDX-License-Identifier: AGPL-3.0-only
//! Values that a playing MIDI device writes to its own parameters.
//!
//! Scale's Learn and Follow Key write the device itself (MidiScale.cpp 193-200 and 229 at
//! ea4778c2), and a project saves the device. The original shares the device between the
//! states that Undo moves through (EngineHistory.cpp 283-), so no undo step holds these
//! values and none takes them back, except the edit of the same control.
//!
//! They come while the music plays, so they leave the revision alone: a selection, a drag or
//! an import that began before them goes on. An edit that was made on the state before them
//! takes them over when it is committed.

use std::collections::BTreeMap;
use std::sync::Arc;

use ndms_racks::{Child, RackKind, RackState};
use serde_json::Value;

use crate::device::{self, Location};
use crate::edit::Candidate;
use crate::live_mix::LiveMix;
use crate::{
    DeviceId, DeviceKind, EditPreview, History, ProjectSession, SessionError, Snapshot, Stamp,
    rack_edit,
};

/// A MIDI effect on a track, or in a chain of an Instrument or MIDI Rack on that track. The
/// pads of a Drum Rack hold none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MidiEffectAddress {
    pub device: DeviceId,
    pub child: Option<RackMidiEffect>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RackMidiEffect {
    pub chain: usize,
    pub slot: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PlayedParameter {
    device: MidiEffectAddress,
    index: usize,
}

/// The values played into the current state.
#[derive(Debug, Default)]
pub(crate) struct Played {
    /// The revision that `controls` were played at.
    revision: u64,
    controls: Vec<LiveMix>,
    since_save: bool,
}

impl Played {
    pub(crate) fn unsaved(&self) -> bool {
        self.since_save
    }

    pub(crate) fn mark_saved(&mut self) {
        self.since_save = false;
    }
}

/// What a MIDI effect holds in one state of the project.
struct State<'a> {
    node: &'a Value,
    rack: Option<RackState>,
}

impl MidiEffectAddress {
    fn node(self, snapshot: &Snapshot) -> Option<(Location, &Value)> {
        let location = Location::resolve(&snapshot.ids, self.device).ok()?;
        Some((location, location.node(snapshot.document.manifest())))
    }

    fn state(self, snapshot: &Snapshot) -> Option<State<'_>> {
        let (location, node) = self.node(snapshot)?;
        let rack = match self.child {
            Some(_) => Some(rack_edit::read_at(&snapshot.document, node, location).ok()?),
            None => None,
        };
        Some(State { node, rack })
    }

    fn write(self, edit: &mut Candidate<'_>, values: &[(usize, f32)]) -> Result<(), SessionError> {
        let location = Location::resolve(&edit.ids, self.device)?;
        let Some(address) = self.child else {
            for &(index, value) in values {
                device::write_parameter(edit, location, index, f64::from(value))?;
            }
            return Ok(());
        };
        let mut root = rack_edit::read_at(&edit.document, location.node(&edit.manifest), location)?;
        let child = rack_edit::child_at(&mut root, address.chain, DeviceKind::Midi, address.slot)?;
        let mut changed = false;
        for &(index, value) in values {
            changed |= rack_edit::set_parameter(child, DeviceKind::Midi, index, f64::from(value))?;
        }
        if changed {
            rack_edit::stage_with_hosted(edit, location, self.device, &root, None)?;
        }
        Ok(())
    }
}

impl State<'_> {
    fn child(&self, address: RackMidiEffect) -> Option<&Child> {
        let rack = self.rack.as_ref()?;
        rack.chains.get(address.chain)?.midi.get(address.slot)
    }

    fn parameters(&self, address: MidiEffectAddress) -> Option<Vec<f32>> {
        match address.child {
            None => ndms_midi_effects::parameter_values(self.node).ok(),
            Some(child) => {
                let child = self.child(child)?;
                ndms_midi_effects::parameter_values(
                    &serde_json::json!({"kind": child.kind, "params": child.params}),
                )
                .ok()
            }
        }
    }

    /// Whether the same slot still names the same device. A rack addresses its devices by
    /// position, so a moved or removed one changes what the slot means.
    fn same_device(&self, other: &Self, address: MidiEffectAddress) -> bool {
        fn layout(rack: &RackState) -> impl PartialEq + use<> {
            fn chains(rack: &RackState) -> Vec<(String, i32, Vec<i32>)> {
                rack.chains
                    .iter()
                    .map(|chain| {
                        (
                            chain.name.clone(),
                            chain.instrument.kind,
                            chain.midi.iter().map(|child| child.kind).collect(),
                        )
                    })
                    .collect()
            }
            let nested: Vec<_> = rack
                .chains
                .iter()
                .map(|chain| {
                    chain
                        .instrument
                        .payload
                        .rack()
                        .filter(|rack| rack.kind == RackKind::Drum)
                        .map(chains)
                })
                .collect();
            (chains(rack), nested)
        }
        match (address.child, &self.rack, &other.rack) {
            (None, ..) => self.node["kind"] == other.node["kind"],
            (_, Some(a), Some(b)) => layout(a) == layout(b),
            _ => false,
        }
    }
}

/// Mark the undo or redo steps that a value played now also belongs to: those whose edit
/// left the control alone. The edit that changed it owns the value before.
fn carry<'a>(
    device: MidiEffectAddress,
    mut indices: Vec<usize>,
    before: &Snapshot,
    entries: impl Iterator<Item = &'a mut History>,
) {
    let Some(state) = device.state(before) else {
        return;
    };
    let Some(values) = state.parameters(device) else {
        return;
    };
    for entry in entries {
        let History::Snapshot(snapshot, mix, ..) = entry else {
            continue;
        };
        // Most steps edit something else, and then a rack need not be read again.
        let same = device
            .node(snapshot)
            .is_some_and(|(_, node)| node["state"] == state.node["state"])
            && device.child.is_some();
        if !same {
            let Some(other) = device.state(snapshot) else {
                return;
            };
            let Some(other_values) = other.parameters(device) else {
                return;
            };
            if !state.same_device(&other, device) {
                return;
            }
            indices.retain(|&index| values.get(index) == other_values.get(index));
        }
        indices.retain(|&index| {
            let control = LiveMix::Played(PlayedParameter { device, index });
            let fresh = !mix.contains(&control);
            if fresh {
                mix.push(control);
            }
            fresh
        });
        if indices.is_empty() {
            return;
        }
    }
}

impl Snapshot {
    /// Give a restored state the values that were played since.
    pub(crate) fn keep_played(&self, live: &Self, mix: &[LiveMix]) -> Result<Self, SessionError> {
        let mut devices = BTreeMap::<_, Vec<_>>::new();
        for control in mix {
            if let LiveMix::Played(PlayedParameter { device, index }) = *control {
                devices.entry(device).or_default().push(index);
            }
        }
        let mut writes = Vec::new();
        for (device, indices) in devices {
            let (Some(state), Some(restored)) = (device.state(live), device.state(self)) else {
                continue;
            };
            if !state.same_device(&restored, device) {
                continue;
            }
            let Some(values) = state.parameters(device) else {
                continue;
            };
            let values: Vec<_> = indices
                .into_iter()
                .filter_map(|index| Some((index, *values.get(index)?)))
                .collect();
            writes.push((device, values));
        }
        if writes.is_empty() {
            return Ok(self.clone());
        }
        let stamp = Stamp {
            generation: 0,
            revision: 0,
        };
        let edit = |edit: &mut Candidate<'_>| {
            writes
                .iter()
                .try_for_each(|(device, values)| device.write(edit, values))
        };
        Ok(self.build_preview(stamp, edit, false)?.snapshot)
    }
}

impl ProjectSession {
    /// Keep values that MIDI effects wrote to their own parameters while playing. They add no
    /// undo step and no revision, and Undo and Redo of any other control leave them. Returns
    /// whether the project changed.
    pub fn keep_played_parameters(
        &mut self,
        writes: &[(MidiEffectAddress, Vec<(usize, f32)>)],
    ) -> Result<bool, SessionError> {
        let preview = self.build_preview(
            self.stamp,
            |edit| {
                writes
                    .iter()
                    .try_for_each(|(device, values)| device.write(edit, values))
            },
            writes.is_empty(),
        )?;
        if Arc::ptr_eq(&preview.snapshot.document, &self.current.document) {
            return Ok(false);
        }
        self.saved.consolidate(&self.current.document)?;
        let before = std::mem::replace(&mut self.current, preview.snapshot);
        if self.played.revision != self.stamp.revision {
            self.played.revision = self.stamp.revision;
            self.played.controls.clear();
        }
        self.played.since_save = true;
        for (device, values) in writes {
            let indices: Vec<_> = values.iter().map(|&(index, _)| index).collect();
            for &index in &indices {
                let control = LiveMix::Played(PlayedParameter {
                    device: *device,
                    index,
                });
                if !self.played.controls.contains(&control) {
                    self.played.controls.push(control);
                }
            }
            carry(
                *device,
                indices.clone(),
                &before,
                self.undo.iter_mut().rev(),
            );
            carry(*device, indices, &before, self.redo.iter_mut().rev());
        }
        Ok(true)
    }

    /// Give an edit the values that were played after it was made.
    pub(crate) fn follow_played(&self, mut edit: EditPreview) -> Result<EditPreview, SessionError> {
        if Arc::ptr_eq(&edit.base.document, &self.current.document)
            || self.played.revision != self.stamp.revision
        {
            return Ok(edit);
        }
        if Arc::ptr_eq(&edit.snapshot.document, &edit.base.document) {
            edit.snapshot = self.current.clone();
        } else {
            // The edit may set one of these controls itself.
            let controls: Vec<_> = self
                .played
                .controls
                .iter()
                .filter(|control| match control {
                    LiveMix::Played(control) => control.same(&edit.base, &edit.snapshot),
                    _ => false,
                })
                .copied()
                .collect();
            edit.snapshot = edit.snapshot.keep_played(&self.current, &controls)?;
        }
        edit.base = self.current.clone();
        Ok(edit)
    }
}

impl PlayedParameter {
    fn same(self, before: &Snapshot, after: &Snapshot) -> bool {
        let value = |snapshot| {
            let values = self.device.state(snapshot)?.parameters(self.device)?;
            values.get(self.index).copied()
        };
        value(before) == value(after)
    }
}

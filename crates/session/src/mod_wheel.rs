// SPDX-License-Identifier: AGPL-3.0-only
//! The mod wheel of a keyboard writes the Mod Wheel control of the instruments it plays, as in
//! Nota (WavetableParams.cpp:129-134 at ea4778c2 and `controller` of the other instruments).
//! The project saves the value. Like a fader moved on a surface it adds no undo step, and no
//! undo of another edit takes it back.

use ndms_racks::RackReadBudget;
use serde_json::Value;

use crate::{
    Command, DeviceId, DeviceKind, ProjectSession, SessionError, Snapshot, Stamp, TrackId, device,
    live_mix::LiveMix, rack_edit,
};

/// One Mod Wheel control the wheel reaches: the instrument of a track or of a rack chain.
struct Wheel {
    owner: DeviceId,
    chain: Option<usize>,
    kind: i32,
    index: usize,
    value: f32,
}

impl Wheel {
    fn new(
        owner: DeviceId,
        chain: Option<usize>,
        kind: i32,
        values: impl FnOnce() -> Option<Vec<f32>>,
    ) -> Option<Self> {
        let parameters = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|entry| entry.kind == kind)?
            .parameters;
        let index = parameters.iter().position(|p| p.id == "modwheel")?;
        Some(Self {
            owner,
            chain,
            kind,
            index,
            value: *values()?.get(index)?,
        })
    }

    fn set(&self, value: f32) -> Command {
        let (index, value) = (self.index, f64::from(value));
        match self.chain {
            Some(chain) => Command::SetRackDeviceParameter {
                rack: self.owner,
                chain,
                kind: DeviceKind::Instrument,
                slot: 0,
                index,
                value,
            },
            None => Command::SetDeviceParameter {
                device: self.owner,
                index,
                value,
            },
        }
    }
}

fn wheels(snapshot: &Snapshot, track: TrackId) -> Vec<Wheel> {
    find(snapshot, track).unwrap_or_default()
}

fn find(snapshot: &Snapshot, track: TrackId) -> Option<Vec<Wheel>> {
    let document = snapshot.document.as_ref();
    let row = snapshot.ids.track_index(track)?;
    let owner = *(snapshot.ids.0[row].devices(DeviceKind::Instrument)).first()?;
    let node = &document.manifest()["tracks"][row]["instrument"];
    let kind = device::code(node, DeviceKind::Instrument).ok()?;
    if matches!(kind, 3 | 4) {
        let mut budget = RackReadBudget::default();
        let rack = rack_edit::read(document, &snapshot.ids, owner, &mut budget).ok()?;
        let chains = rack.chains.iter().enumerate();
        return Some(
            chains
                .filter(|(_, chain)| chain.instrument.plugin_id.is_empty())
                .filter_map(|(index, chain)| {
                    let child = &chain.instrument;
                    Wheel::new(owner, Some(index), child.kind, || {
                        let state = child.payload.bytes()?;
                        let state = Some(state).filter(|state| !state.is_empty());
                        ndms_instruments::parameter_values(child.kind, state).ok()
                    })
                })
                .collect(),
        );
    }
    let wheel = Wheel::new(owner, None, kind, || {
        instrument_values(snapshot, node, kind)
    });
    Some(wheel.into_iter().collect())
}

fn instrument_values(snapshot: &Snapshot, node: &Value, kind: i32) -> Option<Vec<f32>> {
    let state = device::read_native_state_from(&snapshot.document, node).ok()?;
    let state = state.as_deref().filter(|state| !state.is_empty());
    if kind == 1 {
        ndms_instruments::sampler_controls(&node["sampler"], state).ok()
    } else {
        ndms_instruments::parameter_values(kind, state).ok()
    }
}

fn same_place(a: &Wheel, b: &Wheel) -> bool {
    (a.owner, a.chain, a.kind) == (b.owner, b.chain, b.kind)
}

/// Whether an edit between two states left the wheel alone, so the value may cross it.
pub(crate) fn unchanged(before: &Snapshot, other: &Snapshot, track: TrackId) -> bool {
    let (before, other) = (wheels(before, track), wheels(other, track));
    before.len() == other.len()
        && before
            .iter()
            .zip(&other)
            .all(|(a, b)| same_place(a, b) && a.value == b.value)
}

/// Give an earlier or later state the wheels as they are now.
pub(crate) fn keep(
    mut snapshot: Snapshot,
    live: &Snapshot,
    mix: &[LiveMix],
) -> Result<Snapshot, SessionError> {
    for control in mix {
        let LiveMix::ModWheel(track) = *control else {
            continue;
        };
        let now = wheels(live, track);
        let edits: Vec<_> = wheels(&snapshot, track)
            .iter()
            .filter_map(|wheel| {
                let now = now.iter().find(|now| same_place(now, wheel))?;
                Some(wheel.set(now.value))
            })
            .collect();
        let stamp = Stamp {
            generation: 0,
            revision: 0,
        };
        let edited = snapshot.build_preview(stamp, |edit| edit.apply_all(&edits), edits.is_empty());
        snapshot = edited?.snapshot;
    }
    Ok(snapshot)
}

impl ProjectSession {
    /// Keep where a hand left the mod wheels. A track without the control is passed over.
    pub fn keep_mod_wheels(
        &mut self,
        expected: Stamp,
        moves: &[(TrackId, f32)],
    ) -> Result<Stamp, SessionError> {
        self.check_stamp(expected)?;
        let (mut edits, mut controls) = (Vec::new(), Vec::new());
        for &(track, value) in moves {
            let wheels = wheels(&self.current, track);
            if !wheels.is_empty() {
                edits.extend(wheels.iter().map(|wheel| wheel.set(value)));
                controls.push(LiveMix::ModWheel(track));
            }
        }
        let preview = self.preview(expected, &edits)?;
        self.commit_live_mix(preview, &controls)
    }
}
